use super::super::transfers::{project, Published, INTERFACE};
use super::*;
use drivesync_engine::sync_view::{Action, ActionResult, RootView};
use serde_json::json;

fn key(serial: u64) -> serde_json::Value {
    json!({ "session": 1, "namespace": "Operation", "producer": 1, "generation": 1, "serial": serial })
}

fn item(name: &str) -> serde_json::Value {
    json!({ "item_id": name, "local_path": format!("folder/{name}"), "display_name": null, "remote_id": null })
}

fn action(serial: u64, kind: &str, step: &str, unit: &str, requested: bool) -> Arc<Action> {
    let age = json!({ "secs": 0, "nanos": 0 });
    let quantity = json!({ "unit": unit, "processed": 10, "total": 100 });
    let progress =
        json!({ "coverage": "Determined", "primary": quantity, "quantities": [quantity] });
    Arc::new(
        serde_json::from_value(json!({
            "id": key(serial), "account": "account-a", "root": "root", "session": 1,
            "kind": kind, "item": item(&format!("{serial}.bin")), "item_kind": "Regular",
            "analysis_origin": null, "direction": null, "requested": requested,
            "cancellable": requested, "state": "Running", "started": age, "updated": age,
            "steps": [{
                "id": { "activity": key(serial), "transition": 1 }, "bytes_per_second": 5,
                "kind": step, "state": "Running", "progress": progress, "item": null,
                "started": age, "updated": age,
            }],
            "progress": progress, "last_transfer": null, "related": null,
        }))
        .unwrap(),
    )
}

fn result(serial: u64, kind: &str, outcome: &str, age: u64) -> ActionResult {
    serde_json::from_value(json!({
        "id": key(serial), "kind": kind, "item": item(&format!("{serial}.bin")),
        "requested": true, "finished": { "secs": age, "nanos": 0 }, "outcome": outcome,
    }))
    .unwrap()
}

fn view(actions: Vec<Arc<Action>>, recent: Vec<ActionResult>) -> Arc<EngineView> {
    let mut view = (*view_with_accounts(
        1,
        &["account-a"],
        Summary::Synchronizing,
        Convergence::Pending,
    ))
    .clone();
    let account = view.accounts.values_mut().next().unwrap();
    let mut changed = (**account).clone();
    let root: RootView = serde_json::from_value(json!({
        "updated": { "secs": 0, "nanos": 0 }, "audit_in_progress": false, "account": "account-a",
        "root": "root", "session": 1, "revision": 1,
        "state": serde_json::to_value(&changed.state).unwrap(),
        "actions": [], "featured": null,
        "progress": { "coverage": "Indeterminate", "primary": null, "quantities": [] },
        "initial": null, "pending": [], "unattached_steps": [], "source_waits": [],
        "recent": [], "audit": null,
    }))
    .unwrap();
    changed.root = Some(Arc::new(RootView {
        actions,
        recent,
        ..root
    }));
    *account = Arc::new(changed);
    Arc::new(view)
}

#[test]
fn every_transfer_is_listed_with_its_own_measurement() {
    let view = view(
        vec![
            action(1, "Materialize", "Transfer", "BytesReceived", true),
            action(2, "Upload", "Transfer", "BytesConfirmed", false),
            action(3, "Download", "Prepare", "Files", false),
            action(4, "CheckLocal", "ReadLocal", "Items", false),
        ],
        vec![],
    );
    let transfers = project(&view, true);
    let ids: Vec<_> = transfers.iter().map(|t| t.file_name.as_deref()).collect();
    assert_eq!(ids, [Some("1.bin"), Some("2.bin"), Some("3.bin")]);
    let [requested, upload, preparing] = &transfers[..] else {
        unreachable!()
    };
    assert_eq!(
        (requested.direction, requested.state),
        ("download", "running")
    );
    assert!(requested.requested && requested.cancellable);
    assert_eq!(
        (requested.completed, requested.total),
        (Some(10), Some(100))
    );
    assert_eq!(requested.bytes_per_second, Some(5));
    assert_eq!(upload.direction, "upload");
    assert!(!upload.requested && !upload.cancellable);
    // A stage that moves no content has no byte measurement to show.
    assert_eq!((preparing.completed, preparing.total), (None, None));
    assert!(project(&view, false).iter().all(|t| t.file_name.is_none()));
}

#[test]
fn a_file_brought_down_on_demand_has_its_own_name() {
    let mut materialize = (*action(1, "Materialize", "Transfer", "BytesReceived", true)).clone();
    materialize.item = serde_json::from_value(item("report.pdf.dsync")).unwrap();
    let mut upload = (*action(2, "Upload", "Transfer", "BytesConfirmed", false)).clone();
    upload.item = serde_json::from_value(item("notes.dsync")).unwrap();
    let transfers = project(&view(vec![materialize.into(), upload.into()], vec![]), true);
    let names: Vec<_> = transfers.iter().map(|t| t.file_name.as_deref()).collect();
    assert_eq!(names, [Some("report.pdf"), Some("notes.dsync")]);
}

#[test]
fn only_recent_deliveries_and_failures_are_results() {
    let view = view(
        vec![action(1, "Materialize", "Transfer", "BytesReceived", true)],
        vec![
            result(1, "Materialize", "Confirmed", 0),
            result(2, "Materialize", "Confirmed", 0),
            result(3, "Materialize", "Failed", 0),
            result(4, "Materialize", "Interrupted", 0),
            result(5, "Materialize", "Confirmed", 60),
            result(6, "Verify", "Completed", 0),
        ],
    );
    let transfers = project(&view, true);
    let states: Vec<_> = transfers
        .iter()
        .map(|t| (t.file_name.as_deref().unwrap(), t.state))
        .collect();
    assert_eq!(
        states,
        [("1.bin", "running"), ("2.bin", "done"), ("3.bin", "failed")]
    );
}

#[test]
fn the_published_value_matches_the_declared_interface() {
    let node = gio::DBusNodeInfo::for_xml(contract_impl::INTERFACE_XML).unwrap();
    let interface = node.lookup_interface(INTERFACE).unwrap();
    assert!(interface.lookup_property("Transfers").is_some());
    assert!(interface.lookup_method("Cancel").is_some());
    assert!(contract_impl::INTERFACE_XML.contains(r#"name="Transfers" type="aa{sv}""#));
    let mut published = Published::default();
    assert_eq!(published.to_variant().type_().as_str(), "aa{sv}");
    let view = view(
        vec![action(1, "Materialize", "Transfer", "BytesReceived", true)],
        vec![],
    );
    assert!(published.update(&view, true));
    assert!(!published.update(&view, true), "nothing changed");
    assert!(published.update(&view, false), "names are withdrawn");
    let value = published.to_variant();
    assert_eq!(value.type_().as_str(), "aa{sv}");
    let transfer = &value.get::<Vec<HashMap<String, glib::Variant>>>().unwrap()[0];
    assert_eq!(transfer["item"].get::<String>().as_deref(), Some("1.bin"));
    assert_eq!(transfer["completed"].get::<u64>(), Some(10));
    assert_eq!(transfer["cancellable"].get::<bool>(), Some(true));
    assert!(!transfer.contains_key("file_name"));
}

#[test]
fn a_listed_failure_carries_its_reason_until_it_leaves() {
    let path = std::path::Path::new("/home/user/Drive/folder/3.bin");
    let failed = view(
        vec![],
        vec![
            result(2, "Materialize", "Confirmed", 0),
            result(3, "Materialize", "Failed", 0),
        ],
    );
    let mut published = Published::default();
    assert!(!published.lists(path) && !published.explain(path, "No space left."));
    assert!(published.update(&failed, false));
    assert!(published.lists(path));
    let delivered = std::path::Path::new("/home/user/Drive/folder/2.bin");
    assert!(!published.explain(delivered, "No space left."));
    assert!(published.explain(path, "No space left."));
    assert!(!published.update(&failed, false), "the reason is kept");
    let messages = |published: &Published| {
        let listed = published.to_variant();
        let listed = listed.get::<Vec<HashMap<String, glib::Variant>>>().unwrap();
        listed
            .iter()
            .filter_map(|transfer| transfer.get("message")?.get::<String>())
            .collect::<Vec<_>>()
    };
    assert_eq!(messages(&published), ["No space left."]);
    published.update(&view(vec![], vec![]), false);
    published.update(&failed, false);
    assert!(messages(&published).is_empty());
}

#[test]
fn automatic_transfers_do_not_stand_for_an_opened_file() {
    let view = view(
        vec![action(1, "Download", "Transfer", "BytesReceived", false)],
        vec![],
    );
    let mut published = Published::default();
    published.update(&view, true);
    assert!(!published.lists(std::path::Path::new("/home/user/Drive/folder/1.bin")));
}

#[test]
fn an_interrupted_download_that_is_repeated_can_be_given_up() {
    let with = |actions, outcome, retryable: bool| {
        let mut view = (*view(actions, vec![result(1, "Materialize", outcome, 40)])).clone();
        let account = view.accounts.values_mut().next().unwrap();
        let mut changed = (**account).clone();
        let mut root = (**changed.root.as_ref().unwrap()).clone();
        root.pending = vec![serde_json::from_value(json!({
            "item": item("1.bin"), "since": { "unix_millis": 1 }, "missing": [],
            "issue": { "kind": "OperationFailed", "retryable": retryable },
        }))
        .unwrap()];
        changed.root = Some(Arc::new(root));
        *account = Arc::new(changed);
        view
    };
    let transfers = project(&with(vec![], "Interrupted", true), true);
    let [retrying] = &transfers[..] else {
        panic!("{transfers:?}")
    };
    assert_eq!(retrying.state, "retrying");
    assert!(retrying.requested && retrying.cancellable);
    // The next attempt takes its place, and nothing repeats a definitive failure.
    let mut next = (*action(2, "Materialize", "Transfer", "BytesReceived", true)).clone();
    next.item = serde_json::from_value(item("1.bin")).unwrap();
    let transfers = project(&with(vec![next.into()], "Interrupted", true), true);
    assert_eq!(transfers.len(), 1);
    assert_eq!(transfers[0].state, "running");
    assert!(project(&with(vec![], "Failed", false), true).is_empty());
}
