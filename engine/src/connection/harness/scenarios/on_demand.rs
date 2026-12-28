//! Real Engine demand policies and transitions, with no GUI or desktop dependency.
use super::super::*;
use crate::{models::ContentAvailability, placeholder::Placeholder, sync_view::ItemState};

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn on_demand_initial_sync_is_remote_only_without_media_requests_suite_regular() {
    let h = Scenario::new("on-demand-initial")
        .account(
            "a",
            Seed::new()
                .remote_file("d/report.pdf", b"remote content")
                .local_file("existing.txt", b"local"),
        )
        .launch(Mode::OnDemand)
        .await;
    h.converge("a").await;
    let descriptor = Placeholder::decode(&h.local("a").read("d/report.pdf.dsync")).unwrap();
    assert_eq!(
        descriptor.identity().remote_id.0,
        h.remote_id("a", "d/report.pdf")
    );
    assert!(!h.local("a").exists("d/report.pdf"));
    assert!(h
        .sim
        .log()
        .iter()
        .all(|entry| entry.endpoint != Endpoint::Download));
    let catalog = h
        .engine
        .item_synchronization_states(h.acct("a").account.id.clone())
        .await
        .unwrap()
        .unwrap();
    let item = catalog
        .items
        .iter()
        .find(|item| item.identity.item_id.as_ref() == Some(&descriptor.identity().item_id))
        .unwrap();
    assert_eq!(item.availability, ContentAvailability::RemoteOnly);
    assert_eq!(item.state, ItemState::Synchronized);
    h.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn on_demand_materialization_coalesces_and_then_syncs_conventionally_suite_regular() {
    let h = Scenario::new("on-demand-materialize")
        .account(
            "a",
            Seed::new().remote_file("report.pdf", b"remote content"),
        )
        .launch(Mode::OnDemand)
        .await;
    h.converge("a").await;
    let descriptor = Placeholder::decode(&h.local("a").read("report.pdf.dsync")).unwrap();
    let account = h.acct("a").account.id.clone();
    let item = descriptor.identity().item_id.clone();
    let (first, second) = tokio::time::timeout(
        std::time::Duration::from_secs(30).min(h.remaining()),
        async {
            tokio::join!(
                h.engine.materialize(account.clone(), item.clone()),
                h.engine.materialize(account.clone(), item.clone())
            )
        },
    )
    .await
    .unwrap_or_else(|_| h.fail("materialization requests did not complete"));
    assert_eq!(first.unwrap(), h.local("a").path("report.pdf"));
    assert_eq!(second.unwrap(), h.local("a").path("report.pdf"));
    h.converge("a").await;
    assert!(!h.local("a").exists("report.pdf.dsync"));
    assert_eq!(h.local("a").read("report.pdf"), b"remote content");
    let id = h.remote_id("a", "report.pdf");
    h.local("a").write("report.pdf", b"local edit");
    h.converge("a").await;
    assert_eq!(h.remote("a").read(&id), b"local edit");
    h.remote("a").modify(&id, b"remote edit");
    h.converge("a").await;
    assert_eq!(h.local("a").read("report.pdf"), b"remote edit");
    h.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn on_demand_policy_changes_preserve_local_content_and_materialize_remaining_items_suite_regular(
) {
    let h = Scenario::new("on-demand-policy")
        .account("a", Seed::new().remote_file("first.txt", b"first"))
        .launch(Mode::Plain)
        .await;
    h.converge("a").await;
    let account = h.acct("a").account.id.clone();
    let session = h
        .engine
        .account_synchronization_view(&account)
        .unwrap()
        .root
        .as_ref()
        .unwrap()
        .session;
    h.engine.set_on_demand(account.clone(), true).await.unwrap();
    h.remote("a")
        .create_file(&h.remote_root("a"), "second.txt", b"second");
    h.converge("a").await;
    assert_eq!(h.local("a").read("first.txt"), b"first");
    assert!(h.local("a").exists("second.txt.dsync"));
    h.engine
        .set_on_demand(account.clone(), false)
        .await
        .unwrap();
    h.wait_until(
        "the remaining placeholder is automatically materialized",
        |h| h.local("a").exists("second.txt"),
    )
    .await;
    h.converge("a").await;
    assert_eq!(h.local("a").read("second.txt"), b"second");
    assert!(!h.local("a").exists("second.txt.dsync"));
    assert_eq!(
        h.engine
            .account_synchronization_view(&account)
            .unwrap()
            .root
            .as_ref()
            .unwrap()
            .session,
        session
    );
    h.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn on_demand_weak_metadata_and_remote_changes_never_fetch_deferred_content_suite_regular() {
    let mut h = Scenario::new("on-demand-weak-metadata")
        .account("a", Seed::new().remote_file("source.txt", b"first"))
        .prepare()
        .await;
    let id = h.remote_id("a", "source.txt");
    h.remote("a").omit_sha256(&id);
    h.start("a", Mode::OnDemand).await;
    h.converge("a").await;
    h.remote("a").modify(&id, b"changed remote content");
    h.remote("a").rename(&id, "renamed.txt");
    h.converge("a").await;
    let descriptor = Placeholder::decode(&h.local("a").read("renamed.txt.dsync")).unwrap();
    assert_eq!(descriptor.identity().remote_id.0, id);
    assert_eq!(h.requests("a", Endpoint::Download), 0);
    assert!(h.api_mutations("a").is_empty());
    h.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn on_demand_copies_and_destination_collisions_preserve_user_data_suite_regular() {
    let h = Scenario::new("on-demand-copy-collision")
        .account("a", Seed::new().remote_file("source.txt", b"remote"))
        .launch(Mode::OnDemand)
        .await;
    h.converge("a").await;
    let bytes = h.local("a").read("source.txt.dsync");
    h.local("a").write("copy.dsync", &bytes);
    h.local("a").write("source.txt", b"user destination");
    h.settle("a").await;
    let descriptor = Placeholder::decode(&bytes).unwrap();
    assert!(h
        .engine
        .materialize(
            h.acct("a").account.id.clone(),
            descriptor.identity().item_id.clone()
        )
        .await
        .is_err());
    assert_eq!(h.local("a").read("source.txt"), b"user destination");
    assert_eq!(h.local("a").read("source.txt.dsync"), bytes);
    assert_eq!(
        h.remote("a").read(&descriptor.identity().remote_id.0),
        b"remote"
    );
    assert_eq!(h.remote("a").children(&h.remote_root("a")).len(), 1);
    assert!(h.api_mutations("a").is_empty());
    h.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn on_demand_local_location_edits_preserve_remote_identity_without_upload_suite_regular() {
    let h = Scenario::new("on-demand-location")
        .account(
            "a",
            Seed::new()
                .remote_file("source.txt", b"remote")
                .remote_dir("folder"),
        )
        .launch(Mode::OnDemand)
        .await;
    h.converge("a").await;
    let id = h.remote_id("a", "source.txt");
    h.local("a").rename("source.txt.dsync", "renamed.txt.dsync");
    h.converge("a").await;
    assert_eq!(h.remote_id("a", "renamed.txt"), id);
    h.local("a")
        .rename("renamed.txt.dsync", "folder/renamed.txt.dsync");
    h.converge("a").await;
    assert_eq!(h.remote_id("a", "folder/renamed.txt"), id);
    assert_eq!(h.requests("a", Endpoint::Download), 0);
    assert_eq!(h.requests("a", Endpoint::UploadChunk), 0);
    h.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn on_demand_interrupted_materialization_recovers_the_durable_request_suite_regular() {
    let mut h = Scenario::new("on-demand-recovery")
        .account(
            "a",
            Seed::new().remote_file("source.bin", b"recoverable content"),
        )
        .launch(Mode::OnDemand)
        .await;
    h.converge("a").await;
    let descriptor = Placeholder::decode(&h.local("a").read("source.bin.dsync")).unwrap();
    let gate = Gate::new();
    h.inject("a", Endpoint::Download, Fault::Hold(gate.clone()), Some(1));
    // Poll the real public request until its transfer reaches the provider barrier,
    // then drop the caller as a desktop process would during shutdown.
    let engine = h.engine.clone();
    {
        let demand = engine.materialize(
            h.acct("a").account.id.clone(),
            descriptor.identity().item_id.clone(),
        );
        tokio::pin!(demand);
        tokio::select! {
            result = &mut demand => panic!("request finished before its held transfer: {result:?}"),
            _ = h.wait_gate(&gate) => {},
        }
    }
    drop(engine);
    assert!(h.local("a").exists("source.bin.dsync"));
    h.crash_engine().await;
    gate.release();
    h.wait_until("durable materialization completes after reopening", |h| {
        h.local("a").exists("source.bin")
    })
    .await;
    h.converge("a").await;
    assert_eq!(h.local("a").read("source.bin"), b"recoverable content");
    assert!(!h.local("a").exists("source.bin.dsync"));
    assert!(h.api_mutations("a").is_empty());
    h.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn on_demand_deletions_use_the_existing_recoverable_trash_policy_suite_regular() {
    super::super::run_isolated_trash_test(
        concat!(
            module_path!(),
            "::on_demand_deletions_use_the_existing_recoverable_trash_policy_suite_regular"
        ),
        async {
            let h = Scenario::new("on-demand-trash")
                .account(
                    "a",
                    Seed::new()
                        .remote_file("local-delete.txt", b"kept remotely")
                        .remote_file("remote-delete.txt", b"kept in trash"),
                )
                .launch(Mode::OnDemandTrash)
                .await;
            h.converge("a").await;
            let first = h.remote_id("a", "local-delete.txt");
            h.local("a").trash("local-delete.txt.dsync");
            h.converge("a").await;
            assert!(h.remote("a").is_trashed(&first));
            assert_eq!(h.remote("a").read(&first), b"kept remotely");
            let second = h.remote_id("a", "remote-delete.txt");
            h.remote("a").trash(&second);
            h.converge("a").await;
            assert!(!h.local("a").exists("remote-delete.txt.dsync"));
            assert!(h.remote("a").exists(&second));
            assert_eq!(h.requests("a", Endpoint::Download), 0);
            h.finish().await;
        },
    )
    .await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn on_demand_location_conflicts_use_existing_choices_without_fetching_content_suite_regular()
{
    use crate::conflicts::{ConflictChoice, ResolveConflictRequest};
    for choice in [ConflictChoice::KeepLocal, ConflictChoice::KeepRemote] {
        let mut h = Scenario::new("on-demand-conflict-choice")
            .account(
                "a",
                Seed::new().remote_file("source.txt", b"remote content"),
            )
            .launch(Mode::OnDemand)
            .await;
        h.converge("a").await;
        let id = h.remote_id("a", "source.txt");
        h.stop("a").await;
        h.local("a").rename("source.txt.dsync", "local.txt.dsync");
        h.remote("a").rename(&id, "remote.txt");
        h.start("a", Mode::OnDemand).await;
        h.settle("a").await;
        let account = h.acct("a").account.id.clone();
        let conflicts = h.engine.list_conflicts(account.clone()).await.unwrap();
        assert_eq!(conflicts.len(), 1);
        let conflict = &conflicts[0];
        assert!(conflict.can_resolve);
        h.engine
            .resolve_conflict(ResolveConflictRequest {
                account_id: account,
                conflict_id: conflict.id.clone(),
                expected_revision: conflict.revision,
                choice,
            })
            .await
            .unwrap();
        h.converge("a").await;
        let name = if choice == ConflictChoice::KeepLocal {
            "local.txt"
        } else {
            "remote.txt"
        };
        assert_eq!(h.remote_id("a", name), id);
        assert!(h.local("a").exists(&format!("{name}.dsync")));
        assert!(conflict.archive_path.join("location.json").is_file());
        assert_eq!(h.requests("a", Endpoint::Download), 0);
        assert_eq!(h.requests("a", Endpoint::UploadChunk), 0);
        h.finish().await;
    }
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn on_demand_cold_activation_waits_for_scoped_identity_after_restart_suite_regular() {
    let mut h = Scenario::new("on-demand-cold-activation")
        .account("a", Seed::new().remote_file("source.txt", b"content"))
        .launch(Mode::OnDemand)
        .await;
    h.converge("a").await;
    h.restart_engine().await;
    let target = tokio::time::timeout(
        std::time::Duration::from_secs(30).min(h.remaining()),
        h.engine
            .materialize_path(h.local("a").path("source.txt.dsync")),
    )
    .await
    .unwrap()
    .unwrap();
    assert_eq!(target, h.local("a").path("source.txt"));
    h.converge("a").await;
    assert_eq!(h.local("a").read("source.txt"), b"content");
    assert!(h
        .engine
        .materialize_path(h.directory.join("outside.dsync"))
        .await
        .is_err());
    h.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn on_demand_initial_collision_never_creates_a_second_representation_suite_regular() {
    let h = Scenario::new("on-demand-existing-content")
        .account(
            "a",
            Seed::new()
                .remote_file("source.txt", b"remote")
                .local_file("source.txt", b"preexisting local"),
        )
        .launch(Mode::OnDemand)
        .await;
    h.settle("a").await;
    assert_eq!(h.local("a").read("source.txt"), b"preexisting local");
    assert!(!h.local("a").exists("source.txt.dsync"));
    assert!(h.api_mutations("a").is_empty());
    assert_eq!(h.requests("a", Endpoint::Download), 0);
    h.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn on_demand_duplicate_names_keep_the_representation_suffix_local_only_suite_regular() {
    let h = Scenario::new("on-demand-duplicate-names")
        .account(
            "a",
            Seed::new()
                .remote_file("photo.jpg", b"first")
                .remote_file("photo.jpg", b"second"),
        )
        .launch(Mode::OnDemand)
        .await;
    let original_ids: std::collections::BTreeSet<_> = h
        .remote("a")
        .children(&h.remote_root("a"))
        .into_iter()
        .filter(|(name, _)| name == "photo.jpg")
        .map(|(_, id)| id)
        .collect();
    h.converge("a").await;
    assert!(h.local("a").exists("photo.jpg.dsync"));
    assert!(h.local("a").exists("photo (1).jpg.dsync"));
    assert_eq!(h.requests("a", Endpoint::Download), 0);
    let items = h.remote("a").children(&h.remote_root("a"));
    let names: std::collections::BTreeSet<_> = items
        .iter()
        .filter(|(_, id)| original_ids.contains(id))
        .map(|(name, _)| name.clone())
        .collect();
    assert_eq!(
        names,
        ["photo.jpg".to_owned(), "photo (1).jpg".to_owned()]
            .into_iter()
            .collect()
    );
    assert_eq!(h.blocker("a"), None);
    h.finish().await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 1)]
async fn on_demand_names_with_line_breaks_are_repaired_on_the_provider_suite_regular() {
    let h = Scenario::new("on-demand-line-break-names")
        .account(
            "a",
            Seed::new()
                .remote_file("IV SIMPOSIO\nCULTURAL.pdf", b"first")
                .remote_file("Report:\n  Part.pdf", b"second")
                .remote_file("Report: Part.pdf", b"occupied"),
        )
        .launch(Mode::OnDemand)
        .await;
    let ids: std::collections::BTreeMap<_, _> = h
        .remote("a")
        .children(&h.remote_root("a"))
        .into_iter()
        .collect();
    h.converge("a").await;
    assert!(h.local("a").exists("IV SIMPOSIO CULTURAL.pdf.dsync"));
    assert!(h.local("a").exists("Report: Part.pdf.dsync"));
    assert!(h.local("a").exists("Report: Part (1).pdf.dsync"));
    assert_eq!(h.requests("a", Endpoint::Download), 0);
    let renamed: std::collections::BTreeMap<_, _> = h
        .remote("a")
        .children(&h.remote_root("a"))
        .into_iter()
        .map(|(name, id)| (id, name))
        .collect();
    // The same identities now carry the repaired names; no item was replaced.
    assert_eq!(
        renamed[&ids["IV SIMPOSIO\nCULTURAL.pdf"]],
        "IV SIMPOSIO CULTURAL.pdf"
    );
    assert_eq!(renamed[&ids["Report:\n  Part.pdf"]], "Report: Part (1).pdf");
    assert_eq!(renamed[&ids["Report: Part.pdf"]], "Report: Part.pdf");
    assert_eq!(h.blocker("a"), None);
    h.finish().await;
}

/// Opening one small TXT while its download is in flight must not rebuild the
/// account's view or enumerate its Inventory: the wait reads that item alone, so its
/// cost does not grow with the number of other items the account holds.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn on_demand_wait_reads_only_the_requested_item_suite_regular() {
    let seed = (0..48).fold(
        Seed::new().remote_file("notes.txt", b"hello"),
        |seed, index| seed.remote_file(&format!("tree/{}/file-{index}.bin", index % 4), b"other"),
    );
    let h = Scenario::new("on-demand-item-wait")
        .account("a", seed)
        .launch(Mode::OnDemand)
        .await;
    h.converge("a").await;
    let target = h.remote_id("a", "notes.txt");
    let download = Gate::new();
    h.inject_for(
        "a",
        Endpoint::Download,
        &target,
        Fault::Hold(download.clone()),
        Some(1),
    );
    let scope_work = || async {
        let sessions = h.engine.inner.synchronizations.lock().await;
        sessions[&h.acct("a").connection()].detectors.scope_work()
    };
    let engine = h.engine.clone();
    let descriptor = h.local("a").path("notes.txt.dsync");
    let request = tokio::spawn(async move { engine.materialize_path(descriptor).await });
    h.wait_gate(&download).await;
    // The round that records the started transfer may still be in flight when the
    // gate opens; it rebuilds the view once because the Inventory did change. Start
    // counting once the view has settled.
    let mut before = scope_work().await;
    loop {
        tokio::time::sleep(std::time::Duration::from_millis(300)).await;
        let now = scope_work().await;
        if now == before {
            break;
        }
        before = now;
    }
    // While the transfer is held nothing else changes, so the waiting demand is the
    // only reader. Before item reads it rebuilt the whole view every 200 ms.
    tokio::time::sleep(std::time::Duration::from_millis(1200)).await;
    assert_eq!(
        scope_work().await,
        before,
        "(assemblies, enumerations) while waiting"
    );
    assert!(!request.is_finished());
    download.release();
    let target = request.await.unwrap().unwrap();
    assert_eq!(target, h.local("a").path("notes.txt"));
    h.converge("a").await;
    assert_eq!(h.local("a").read("notes.txt"), b"hello");
    h.finish().await;
}

/// The wait reads capture facts from the last round and persisted facts from Inventory.
/// Right after its own confirmation, a round taken while the target was being published
/// still reports that target as a collision. That stale view is not a refusal.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn on_demand_confirmed_materialization_awaits_a_stale_capture_suite_regular() {
    let h = Scenario::new("on-demand-stale-capture")
        .account("a", Seed::new().remote_file("notes.txt", b"hello"))
        .launch(Mode::OnDemand)
        .await;
    h.converge("a").await;
    let descriptor = Placeholder::decode(&h.local("a").read("notes.txt.dsync")).unwrap();
    let item = descriptor.identity().item_id.clone();
    let download = Gate::new();
    h.inject_for(
        "a",
        Endpoint::Download,
        &h.remote_id("a", "notes.txt"),
        Fault::Hold(download.clone()),
        Some(1),
    );
    let detectors = {
        let sessions = h.engine.inner.synchronizations.lock().await;
        sessions[&h.acct("a").connection()].detectors.clone()
    };
    let engine = h.engine.clone();
    let account = h.acct("a").account.id.clone();
    let requested = item.clone();
    let request = tokio::spawn(async move { engine.materialize(account, requested).await });
    h.wait_gate(&download).await;
    let stale = |file: &mut crate::detectors::File| {
        file.environment.projection_issue =
            Some(crate::SynchronizationProjectionIssue::NameCollision);
    };
    detectors.retain_capture(&item, stale);
    download.release();
    // Keep every read stale until well after the confirmation wakes the wait.
    let until = std::time::Instant::now() + std::time::Duration::from_millis(1500);
    while std::time::Instant::now() < until && !request.is_finished() {
        detectors.retain_capture(&item, stale);
        tokio::time::sleep(std::time::Duration::from_millis(1)).await;
    }
    let target = tokio::time::timeout(std::time::Duration::from_secs(30), request)
        .await
        .unwrap_or_else(|_| h.fail("materialization did not complete"))
        .unwrap()
        .unwrap();
    assert_eq!(target, h.local("a").path("notes.txt"));
    // A round with unchanged evidence reuses the retained view, so the last stale write can
    // outlive every later round. Real rounds never retain facts older than their evidence.
    detectors.discard_retained_capture();
    h.converge("a").await;
    assert_eq!(h.local("a").read("notes.txt"), b"hello");
    h.finish().await;
}

/// Cancelling a requested download ends the transfer and its callers, leaves the item on
/// demand and does not prevent a later request.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn on_demand_cancelled_download_stays_on_demand_until_requested_again_suite_regular() {
    let mut h = Scenario::new("on-demand-cancel")
        .account("a", Seed::new().remote_file("notes.txt", b"hello"))
        .launch(Mode::OnDemand)
        .await;
    h.converge("a").await;
    let descriptor = h.local("a").path("notes.txt.dsync");
    let before = h.local("a").read("notes.txt.dsync");
    let item = Placeholder::decode(&before)
        .unwrap()
        .identity()
        .item_id
        .clone();
    let account = h.acct("a").account.id.clone();
    let remote = h.remote_id("a", "notes.txt");
    let cancel = || {
        h.engine
            .cancel_materialization(account.clone(), item.clone())
    };
    assert!(!cancel().await.unwrap(), "nothing is running yet");
    let download = Gate::new();
    h.inject_for(
        "a",
        Endpoint::Download,
        &remote,
        Fault::Hold(download.clone()),
        Some(1),
    );
    let request = |engine: crate::Engine, path: crate::models::Path| {
        tokio::spawn(async move { engine.materialize_path(path).await })
    };
    let first = request(h.engine.clone(), descriptor.clone());
    let second = request(h.engine.clone(), descriptor.clone());
    h.wait_gate(&download).await;
    h.wait_until("the view offers the download for cancellation", |h| {
        h.engine
            .synchronization_view()
            .accounts
            .values()
            .flat_map(|view| view.actions())
            .any(|action| {
                action.kind == crate::sync_view::ActionKind::Materialize
                    && action.requested
                    && action.cancellable
            })
    })
    .await;
    assert!(cancel().await.unwrap());
    for request in [first, second] {
        let error = tokio::time::timeout(std::time::Duration::from_secs(10), request)
            .await
            .expect("the callers end with the download")
            .unwrap()
            .unwrap_err();
        assert_eq!(
            error.kind,
            crate::EngineErrorKind::Synchronization(
                crate::SynchronizationErrorKind::MaterializationCancelled
            )
        );
    }
    download.release();
    h.converge("a").await;
    // Neither fresh rounds nor a restart plan the withdrawn request again.
    let count = h.requests("a", Endpoint::Download);
    h.refresh("a").await;
    h.converge("a").await;
    assert!(!cancel().await.unwrap());
    h.restart_engine().await;
    h.start("a", Mode::OnDemand).await;
    h.converge("a").await;
    assert_eq!(h.requests("a", Endpoint::Download), count);
    assert_eq!(h.local("a").read("notes.txt.dsync"), before);
    assert!(!h.local("a").exists("notes.txt"));
    let target = h.engine.materialize_path(descriptor).await.unwrap();
    assert_eq!(target, h.local("a").path("notes.txt"));
    h.converge("a").await;
    assert_eq!(h.local("a").read("notes.txt"), b"hello");
    h.finish().await;
}

/// Every effect running at the same time is a visible action with its own progress.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn on_demand_simultaneous_downloads_are_all_visible_suite_regular() {
    let names = ["one.txt", "two.txt", "three.txt"];
    let seed = names
        .iter()
        .fold(Seed::new(), |seed, name| seed.remote_file(name, b"hello"));
    let h = Scenario::new("on-demand-simultaneous")
        .concurrency(4)
        .account("a", seed)
        .launch(Mode::OnDemand)
        .await;
    h.converge("a").await;
    let gate = Gate::new();
    h.inject("a", Endpoint::Download, Fault::Hold(gate.clone()), Some(3));
    let requests: Vec<_> = names
        .iter()
        .map(|name| {
            let engine = h.engine.clone();
            let path = h.local("a").path(&format!("{name}.dsync"));
            tokio::spawn(async move { engine.materialize_path(path).await })
        })
        .collect();
    h.wait_until("three downloads in the view", |h| {
        let view = h.engine.synchronization_view();
        let visible: std::collections::BTreeSet<_> = view
            .accounts
            .values()
            .flat_map(|view| view.actions())
            .filter(|action| action.kind == crate::sync_view::ActionKind::Materialize)
            .filter_map(|action| action.item.as_ref()?.item_id.clone())
            .collect();
        gate.arrivals() == 3 && visible.len() == 3
    })
    .await;
    gate.release();
    for request in requests {
        request.await.unwrap().unwrap();
    }
    h.converge("a").await;
    h.finish().await;
}
