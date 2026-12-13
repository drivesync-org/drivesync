use super::*;

fn item(name: &str) -> OperationData {
    OperationData {
        item: name.into(),
        description: "Downloading file".into(),
        icon: "go-down-symbolic",
        fraction: None,
        measurement: String::new(),
        percent: String::new(),
        transfer_active: false,
        speed: String::new(),
        detail: "Collecting information".into(),
    }
}

#[test]
#[ignore = "requires an isolated GTK display"]
fn concurrent_rows_keep_identity_and_order() {
    adw::init().unwrap();
    let group = SyncOperationsGroup::new();
    assert!(group.widget.is_visible());
    assert!(group.state.is_visible());
    assert!(!group.list.is_visible());
    let mut current = HashMap::new();
    present(
        &group.list,
        &group.state,
        &mut current,
        vec![('a', item("first")), ('b', item("second"))],
    );
    let first = current[&'a'].widget.clone();
    let second = current[&'b'].widget.clone();
    present(
        &group.list,
        &group.state,
        &mut current,
        vec![('b', item("second")), ('a', item("changed"))],
    );
    assert_eq!(group.list.row_at_index(0), Some(first));
    assert_eq!(current[&'a'].item_text(), "changed");
    present(
        &group.list,
        &group.state,
        &mut current,
        vec![('b', item("second"))],
    );
    assert_eq!(group.list.row_at_index(0), Some(second));
    present(&group.list, &group.state, &mut current, vec![]);
    assert!(group.list.first_child().is_none());
    assert!(!group.list.is_visible());
    assert!(group.state.is_visible());
    assert_eq!(group.state.label(), gettext("No operations at the moment."));
    assert!(group.widget.is_visible());
}
