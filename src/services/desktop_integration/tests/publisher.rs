use super::*;

#[test]
fn publication_ignores_redundant_updates_and_keeps_revisions_monotonic() {
    let content = sample_content(false);
    let mut store = publisher_impl::SnapshotStore::new(content.clone());
    assert_eq!(store.current().revision, 1);
    assert!(store.replace(content.clone()).is_none());
    assert_eq!(store.current().revision, 1);

    let mut changed = content.clone();
    changed.state = "synced".into();
    let published = store.replace(changed.clone()).unwrap();
    assert_eq!(published.revision, 2);
    assert!(published.updated_at_ms > 0);
    assert!(store.replace(changed).is_none());
    assert_eq!(store.current().revision, 2);
}

#[test]
fn health_only_change_advances_publication() {
    let mut content = sample_content(false);
    let mut store = publisher_impl::SnapshotStore::new(content.clone());
    content.health = "healthy".into();
    content.accounts[0].health = "healthy".into();
    assert_eq!(store.replace(content.clone()).unwrap().revision, 2);
    assert!(store.replace(content).is_none());
}

#[test]
fn indicator_changes_only_when_visible_cards_change() {
    let original = sample_content(false);
    let mut changed = original.clone();
    changed.state = "checking".into();
    changed.accounts[0].attention.pending += 1;
    assert!(!original.indicator_changed(&changed));
    changed.account_cards[0].status.title = "Changed".into();
    assert!(original.indicator_changed(&changed));
    changed = original.clone();
    changed.home_card.icon = "changed-symbolic".into();
    assert!(original.indicator_changed(&changed));
}
