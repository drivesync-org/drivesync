//! Symbolic links and special files are never synchronized. They are reported, and nothing waits
//! for them. One that stands in the way of a synchronized item is still a problem of that item.
use super::super::*;

const SERVICES: [Service; 3] = [Service::Google, Service::Dropbox, Service::OneDrive];

async fn launch(service: Service, seed: Seed) -> Harness {
    Scenario::new("links")
        .service(service)
        .account("a", seed)
        .launch(Mode::Policy(Default::default()))
        .await
}

/// The links that the account reports, once nothing else is pending.
fn reported(h: &Harness) -> Vec<String> {
    let view = h.view("a").unwrap();
    assert!(!view.state.attention.required(), "{:?}", view.state);
    assert_eq!(view.state.attention.pending, 0);
    let root = view.root.as_ref().unwrap();
    assert!(root.pending.iter().all(|pending| pending.skipped()));
    let paths = root.pending.iter();
    let mut paths: Vec<_> = paths
        .map(|pending| pending.item.local_path.as_ref().unwrap())
        .map(|path| path.to_string_lossy().into_owned())
        .collect();
    paths.sort();
    paths
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn links_do_not_hold_the_account_back_suite_regular() {
    for service in SERVICES {
        let seed = Seed::new()
            .local_file("d/a.txt", b"a")
            .remote_file("r/b.txt", b"b");
        let mut h = Scenario::new("links")
            .service(service)
            .account("a", seed)
            .prepare()
            .await;
        h.local("a").link("a.txt", "d/to-file");
        h.local("a").link("missing", "d/dangling");
        h.local("a").link("d", "to-folder");
        h.local("a").link("/usr", "outside");
        let fifo = std::process::Command::new("mkfifo")
            .arg(h.local("a").path("d/fifo"))
            .status();
        assert!(fifo.unwrap().success());
        h.start("a", Mode::Policy(Default::default())).await;
        h.converge("a").await;
        let mut links = vec!["d/dangling", "d/fifo", "d/to-file", "outside", "to-folder"];
        assert_eq!(reported(&h), links);
        for link in &links {
            assert!(!h.remote_has("a", link), "{link}");
        }
        // Around them everything keeps synchronizing, and a link that goes is forgotten.
        h.local("a").link("a.txt", "d/later");
        h.local("a").write("d/a.txt", b"a 2");
        std::fs::remove_file(h.local("a").path("d/dangling")).unwrap();
        h.converge("a").await;
        h.wait_until("the links are reported as they are", |h| {
            let view = h.view("a").unwrap();
            let root = view.root.as_ref().unwrap();
            let has = |name: &str| {
                let mut paths = root.pending.iter().map(|p| p.item.local_path.as_ref());
                paths.any(|path| path.is_some_and(|path| path.ends_with(name)))
            };
            has("later") && !has("dangling")
        })
        .await;
        h.restart_engine().await;
        h.converge("a").await;
        links[0] = "d/later";
        links.sort_unstable();
        assert_eq!(reported(&h), links);
        assert_eq!(h.remote("a").read(&h.remote_id("a", "d/a.txt")), b"a 2");
        assert!(h.remote("a").trashed().is_empty());
        h.finish().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn a_link_that_becomes_a_file_is_synchronized_suite_regular() {
    for service in SERVICES {
        let h = launch(service, Seed::new().local_file("a.txt", b"a")).await;
        h.converge("a").await;
        h.local("a").link("a.txt", "b.txt");
        h.local("a").link("a.txt", "d/c.txt");
        h.converge("a").await;
        std::fs::remove_file(h.local("a").path("b.txt")).unwrap();
        h.local("a").write("b.txt", b"b");
        h.local("a").rename("d", "e");
        h.converge("a").await;
        assert_eq!(h.remote("a").read(&h.remote_id("a", "b.txt")), b"b");
        assert!(h.remote_has("a", "e") && !h.remote_has("a", "e/c.txt"));
        h.finish().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn a_link_in_the_place_of_an_item_still_needs_attention_suite_regular() {
    for service in SERVICES {
        let h = launch(service, Seed::new().local_file("a.txt", b"a")).await;
        h.converge("a").await;
        let root = h.remote_root("a");
        h.local("a").link("a.txt", "b.txt");
        h.converge("a").await;
        let id = h
            .remote("a")
            .create_file(&root, "b.txt", b"from the service");
        h.wait_until("the occupied name is a problem", |h| {
            let view = h.view("a").unwrap();
            view.state.attention.required()
        })
        .await;
        h.observe_cycles("a", 2).await;
        assert!(h.local("a").path("b.txt").is_symlink());
        assert_eq!(h.remote("a").read(&id), b"from the service");
        // The user is asked which of them stays.
        assert_eq!(h.unresolved_conflicts("a").len(), 1);
        h.stop("a").await;
        h.finish().await;
    }
}
