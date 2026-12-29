//! Items that get each other's names before the next check.
use super::super::*;

const SERVICES: [Service; 3] = [Service::Google, Service::Dropbox, Service::OneDrive];

async fn synced(service: Service, seed: Seed, mode: Mode) -> Harness {
    let h = Scenario::new("traded-names")
        .service(service)
        .with_timeout(std::time::Duration::from_secs(45))
        .account("a", seed)
        .launch(mode)
        .await;
    h.converge("a").await;
    h
}

/// Every item gets the name of the next one, and the last gets the name of the first.
fn turn(h: &Harness, paths: &[&str]) {
    let local = h.local("a");
    local.rename(paths[paths.len() - 1], "between");
    for pair in paths.windows(2).rev() {
        local.rename(pair[0], pair[1]);
    }
    local.rename("between", paths[0]);
}

/// Turns the names and checks that each item followed its file in the service.
async fn turned(h: &Harness, paths: &[&str], what: &str) {
    let ids: Vec<_> = paths.iter().map(|path| h.remote_id("a", path)).collect();
    turn(h, paths);
    h.converge("a").await;
    for (position, id) in ids.iter().enumerate() {
        let now = paths[(position + 1) % paths.len()];
        assert_eq!(&h.remote_id("a", now), id, "{what}: {now}");
    }
    assert!(h.remote("a").trashed().is_empty(), "{what}");
}

async fn one_gives_way(h: &Harness) {
    h.wait_until("one item gives way", |h| {
        let items = h.remote("a").children(&h.remote_root("a"));
        items
            .iter()
            .any(|(id, name)| id.contains("(DriveSync ") || name.contains("(DriveSync "))
    })
    .await;
}

macro_rules! scenario {
    ($(#[$doc:meta])* $name:ident, $body:expr) => {
        $(#[$doc])*
        #[tokio::test(flavor = "multi_thread", worker_threads = 1)]
        async fn $name() {
            run_isolated_trash_test(concat!(module_path!(), "::", stringify!($name)), $body).await;
        }
    };
}

scenario!(
    /// Files and folders keep their items, with and without birth times.
    items_that_trade_their_names_keep_their_items_suite_regular,
    async {
        for (withheld, service) in [false, true]
            .into_iter()
            .flat_map(|withheld| SERVICES.map(|service| (withheld, service)))
        {
            if withheld {
                crate::models::withhold_births();
            }
            let what = format!("{service:?}, births withheld: {withheld}");
            let seed = Seed::new()
                .local_file("a.txt", b"first")
                .local_file("b.txt", b"second")
                .local_file("x/one.txt", b"one")
                .local_file("x/same.txt", b"same in x")
                .local_file("y/two.txt", b"two")
                .local_file("y/same.txt", b"same in y");
            let h = synced(service, seed, Mode::TrashPropagation).await;
            turned(&h, &["a.txt", "b.txt"], &what).await;
            let inside = h.remote_id("a", "x/same.txt");
            turned(&h, &["x", "y"], &what).await;
            assert_eq!(h.remote_id("a", "y/same.txt"), inside, "{what}");
            h.finish().await;
        }
    }
);

scenario!(
    three_items_that_turn_their_names_keep_their_items_suite_regular,
    async {
        for service in SERVICES {
            let seed = Seed::new()
                .local_file("a.txt", b"first")
                .local_file("b.txt", b"second")
                .local_file("c.txt", b"third");
            let h = synced(service, seed, Mode::TrashPropagation).await;
            turned(&h, &["a.txt", "b.txt", "c.txt"], &format!("{service:?}")).await;
            h.finish().await;
        }
    }
);

scenario!(
    /// The name that a file leaves for a free one may go to another file.
    a_name_that_is_passed_on_is_free_for_the_next_item_suite_regular,
    async {
        for service in SERVICES {
            let seed = Seed::new()
                .local_file("a.txt", b"first")
                .local_file("b.txt", b"second");
            let h = synced(service, seed, Mode::TrashPropagation).await;
            let ids = ["a.txt", "b.txt"].map(|path| h.remote_id("a", path));
            h.local("a").rename("b.txt", "c.txt");
            h.local("a").rename("a.txt", "b.txt");
            h.converge("a").await;
            let now = ["b.txt", "c.txt"].map(|path| h.remote_id("a", path));
            assert_eq!(now, ids, "{service:?}");
            assert!(h.remote("a").trashed().is_empty(), "{service:?}");
            h.finish().await;
        }
    }
);

scenario!(
    /// A file that is edited too, or renamed back before the service was asked, is not lost.
    edited_and_undone_trades_settle_suite_regular,
    async {
        for service in SERVICES {
            let seed = Seed::new()
                .local_file("a.txt", b"first")
                .local_file("b.txt", b"second");
            let h = synced(service, seed, Mode::TrashPropagation).await;
            let ids = ["a.txt", "b.txt"].map(|path| h.remote_id("a", path));
            turn(&h, &["a.txt", "b.txt"]);
            h.local("a").append("b.txt", b" edited");
            h.converge("a").await;
            let edited = h.remote_id("a", "b.txt");
            assert_eq!(h.remote("a").read(&edited), b"first edited", "{service:?}");
            // Without birth times nothing tells the edited file from a new one that got the
            // inode. Each name then keeps its item, as when both files are saved again.
            if std::env::var_os("DRIVESYNC_HARNESS_NO_BIRTH_TIMES").is_none() {
                assert_eq!(edited, ids[0], "{service:?}");
            }
            turn(&h, &["a.txt", "b.txt"]);
            one_gives_way(&h).await;
            turn(&h, &["a.txt", "b.txt"]);
            h.converge("a").await;
            assert!(h.remote("a").trashed().is_empty(), "{service:?}");
            let mut now = ["a.txt", "b.txt"].map(|path| h.remote_id("a", path));
            let mut before = ids;
            now.sort();
            before.sort();
            assert_eq!(now, before, "{service:?}");
            h.finish().await;
        }
    }
);

scenario!(
    /// The service may have the temporary name when the application stops.
    an_interrupted_trade_is_finished_suite_regular,
    async {
        for service in SERVICES {
            let seed = Seed::new()
                .local_file("a.txt", b"first")
                .local_file("b.txt", b"second");
            let mut h = synced(service, seed, Mode::TrashPropagation).await;
            let ids = ["a.txt", "b.txt"].map(|path| h.remote_id("a", path));
            turn(&h, &["a.txt", "b.txt"]);
            one_gives_way(&h).await;
            h.crash_engine().await;
            h.converge("a").await;
            let now = ["b.txt", "a.txt"].map(|path| h.remote_id("a", path));
            assert_eq!(now, ids, "{service:?}");
            assert!(h.remote("a").trashed().is_empty(), "{service:?}");
            h.finish().await;
        }
    }
);

scenario!(
    /// Files that are only in the service trade their names here too.
    files_that_were_not_downloaded_trade_their_names_suite_regular,
    async {
        for service in SERVICES {
            let seed = Seed::new()
                .remote_file("a.txt", b"first")
                .remote_file("b.txt", b"second");
            let h = synced(service, seed, Mode::OnDemand).await;
            let ids = ["a.txt", "b.txt"].map(|path| h.remote_id("a", path));
            turn(&h, &["a.txt.dsync", "b.txt.dsync"]);
            h.converge("a").await;
            let now = ["b.txt", "a.txt"].map(|path| h.remote_id("a", path));
            assert_eq!(now, ids, "{service:?}");
            h.finish().await;
        }
    }
);

scenario!(
    /// Two folders have a file with the same name, and each gets the file of the other.
    files_that_trade_their_folders_keep_their_items_suite_regular,
    async {
        for service in SERVICES {
            let seed = Seed::new()
                .local_file("x/same.txt", b"first")
                .local_file("y/same.txt", b"second");
            let h = synced(service, seed, Mode::TrashPropagation).await;
            turned(&h, &["x/same.txt", "y/same.txt"], &format!("{service:?}")).await;
            h.finish().await;
        }
    }
);

scenario!(
    /// Whichever file is deleted meanwhile, only its own item goes to the trash of the service.
    a_file_deleted_during_a_trade_is_the_only_one_removed_suite_regular,
    async {
        for (service, deleted) in SERVICES
            .into_iter()
            .flat_map(|service| [0, 1].map(|deleted| (service, deleted)))
        {
            let what = format!("{service:?} {deleted}");
            let seed = Seed::new()
                .local_file("a.txt", b"first")
                .local_file("b.txt", b"second");
            let h = synced(service, seed, Mode::TrashPropagation).await;
            let ids = ["b.txt", "a.txt"].map(|path| h.remote_id("a", path));
            turn(&h, &["a.txt", "b.txt"]);
            one_gives_way(&h).await;
            let names = ["a.txt", "b.txt"];
            h.local("a").remove(names[deleted]);
            h.converge("a").await;
            assert_eq!(
                h.remote_id("a", names[1 - deleted]),
                ids[1 - deleted],
                "{what}"
            );
            assert!(!h.remote_has("a", names[deleted]), "{what}");
            assert!(h.remote("a").is_trashed(&ids[deleted]), "{what}");
            assert!(!h.remote("a").is_trashed(&ids[1 - deleted]), "{what}");
            h.finish().await;
        }
    }
);

scenario!(
    /// A file takes the place of another one, and a new file gets the name it had. Each name keeps
    /// its item, as when a file is saved by replacement.
    a_name_that_is_used_again_after_a_replacement_settles_suite_regular,
    async {
        for (withheld, service) in [false, true]
            .into_iter()
            .flat_map(|withheld| SERVICES.map(|service| (withheld, service)))
        {
            if withheld {
                crate::models::withhold_births();
            }
            let what = format!("{service:?}, births withheld: {withheld}");
            let seed = Seed::new()
                .local_file("a.txt", b"first")
                .local_file("b.txt", b"second");
            let h = synced(service, seed, Mode::TrashPropagation).await;
            let ids = ["a.txt", "b.txt"].map(|path| h.remote_id("a", path));
            h.local("a").rename("a.txt", "kept");
            h.local("a").rename("b.txt", "a.txt");
            h.local("a").remove("kept");
            h.local("a").write("b.txt", b"third");
            h.converge("a").await;
            let now = ["a.txt", "b.txt"].map(|path| h.remote_id("a", path));
            assert_eq!(now, ids, "{what}");
            assert_eq!(h.remote("a").read(&ids[0]), b"second", "{what}");
            assert_eq!(h.remote("a").read(&ids[1]), b"third", "{what}");
            h.finish().await;
        }
    }
);
