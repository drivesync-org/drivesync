//! Folders reached through the document portal, which tells no birth time for any file.
use super::super::*;

const SERVICES: [Service; 3] = [Service::Google, Service::Dropbox, Service::OneDrive];

async fn portal(service: Service, seed: Seed) -> Harness {
    crate::models::withhold_births();
    let h = Scenario::new("document-portal")
        .service(service)
        .with_timeout(std::time::Duration::from_secs(45))
        .account("a", seed)
        .launch(Mode::TrashPropagation)
        .await;
    h.converge("a").await;
    h
}

/// What is renamed or moved here is the same item in the service.
#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn a_file_or_folder_that_moves_here_keeps_its_item_suite_regular() {
    run_isolated_trash_test(
        concat!(
            module_path!(),
            "::a_file_or_folder_that_moves_here_keeps_its_item_suite_regular"
        ),
        async {
            for service in SERVICES {
                let seed = Seed::new()
                    .local_file("old.txt", b"content")
                    .local_file("folder/inside.txt", b"inside")
                    .local_dir("other");
                let h = portal(service, seed).await;
                let ids = ["old.txt", "folder", "folder/inside.txt"].map(|p| h.remote_id("a", p));
                let same = |paths: [&str; 3]| {
                    let now = paths.map(|path| h.remote_id("a", path));
                    assert_eq!(now, ids, "{service:?} {paths:?}");
                    assert!(h.remote("a").trashed().is_empty(), "{service:?} {paths:?}");
                };
                h.local("a").rename("old.txt", "new.txt");
                h.converge("a").await;
                same(["new.txt", "folder", "folder/inside.txt"]);
                // A folder that got something since is still the same one.
                h.local("a").write("folder/later.txt", b"later");
                h.converge("a").await;
                h.local("a").rename("folder", "renamed");
                h.converge("a").await;
                same(["new.txt", "renamed", "renamed/inside.txt"]);
                h.local("a").rename("new.txt", "other/new.txt");
                h.converge("a").await;
                same(["other/new.txt", "renamed", "renamed/inside.txt"]);
                h.local("a").rename("renamed", "other/renamed");
                h.converge("a").await;
                same(["other/new.txt", "other/renamed", "other/renamed/inside.txt"]);
                // The name tells that an edited file is the one that was moved.
                h.local("a").write("other/new.txt", b"edited");
                h.local("a").rename("other/new.txt", "new.txt");
                h.converge("a").await;
                same(["new.txt", "other/renamed", "other/renamed/inside.txt"]);
                assert_eq!(h.remote("a").read(&ids[0]), b"edited");
                h.finish().await;
            }
        },
    )
    .await;
}

/// What is renamed or moved in the service is the same file here.
#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn a_file_or_folder_that_moves_in_the_service_keeps_its_file_suite_regular() {
    run_isolated_trash_test(
        concat!(
            module_path!(),
            "::a_file_or_folder_that_moves_in_the_service_keeps_its_file_suite_regular"
        ),
        async {
            for service in SERVICES {
                let seed = Seed::new()
                    .remote_file("old.txt", b"content")
                    .remote_file("folder/inside.txt", b"inside")
                    .remote_dir("other");
                let h = portal(service, seed).await;
                let paths = ["old.txt", "folder", "folder/inside.txt"];
                let [file, folder, _] = paths.map(|path| h.remote_id("a", path));
                let inodes = paths.map(|path| h.local("a").inode(path));
                h.remote("a").rename(&file, "new.txt");
                h.remote("a").rename(&folder, "renamed");
                h.converge("a").await;
                let now = ["new.txt", "renamed", "renamed/inside.txt"];
                assert_eq!(
                    now.map(|path| h.local("a").inode(path)),
                    inodes,
                    "{service:?}"
                );
                let other = h.remote_id("a", "other");
                h.remote("a").move_to(&file, &other);
                h.remote("a").move_to(&folder, &other);
                h.converge("a").await;
                let now = ["other/new.txt", "other/renamed", "other/renamed/inside.txt"];
                assert_eq!(
                    now.map(|path| h.local("a").inode(path)),
                    inodes,
                    "{service:?}"
                );
                h.finish().await;
            }
        },
    )
    .await;
}

/// A file may get the inode of one that was deleted. With another name and other content nothing
/// tells it from the deleted one renamed and edited, and it must not take over what the service
/// shares under that item.
#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn a_later_file_with_the_same_inode_is_another_item_suite_regular() {
    run_isolated_trash_test(
        concat!(
            module_path!(),
            "::a_later_file_with_the_same_inode_is_another_item_suite_regular"
        ),
        async {
            for service in SERVICES {
                let h = portal(service, Seed::new().local_file("d/shared.txt", b"shared")).await;
                let shared = h.remote_id("a", "d/shared.txt");
                let inode = h.local("a").inode("d/shared.txt");
                h.local("a").write("d/shared.txt", b"private notes");
                h.local("a").rename("d/shared.txt", "private.txt");
                assert_eq!(h.local("a").inode("private.txt"), inode);
                h.converge("a").await;
                let private = h.remote_id("a", "private.txt");
                assert_ne!(private, shared, "{service:?}");
                assert!(h.remote("a").is_trashed(&shared), "{service:?}");
                assert_eq!(h.remote("a").read(&private), b"private notes");
                h.local("a").rename("private.txt", "d/private.txt");
                h.converge("a").await;
                assert_eq!(h.remote_id("a", "d/private.txt"), private, "{service:?}");
                // A saved file leaves its inode, which another file gets before the next check.
                let saved = h.remote_id("a", "d/private.txt");
                h.local("a").rename("d/private.txt", "d/next.txt");
                h.local("a").write("d/next.txt", b"next");
                h.local("a").write("d/private.txt", b"saved");
                h.converge("a").await;
                assert_eq!(h.remote_id("a", "d/private.txt"), saved, "{service:?}");
                assert_eq!(h.remote("a").read(&saved), b"saved", "{service:?}");
                assert_ne!(h.remote_id("a", "d/next.txt"), saved, "{service:?}");
                // Several deleted items may have had the same inode.
                for (from, to) in [("d/private.txt", "1.txt"), ("1.txt", "2.txt")] {
                    let former = h.remote_id("a", from);
                    h.local("a").write(from, to.as_bytes());
                    h.local("a").rename(from, to);
                    h.converge("a").await;
                    assert!(h.remote("a").is_trashed(&former), "{service:?} {to}");
                    assert_eq!(h.remote("a").read(&h.remote_id("a", to)), to.as_bytes());
                }
                h.finish().await;
            }
        },
    )
    .await;
}
