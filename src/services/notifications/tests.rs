use super::*;

fn account() -> AccountId {
    AccountId("fixture".into())
}

fn problems(account: &AccountId) -> Problems<'_> {
    Problems {
        account,
        identity: "fixture@example.invalid",
        count: 2,
    }
}

#[test]
fn problems_open_their_account_and_respect_identity_choice() {
    let account = account();
    let shown = Event::SyncConflicts(problems(&account))
        .content(&NotificationPreferences::default())
        .unwrap();
    assert!(shown.body.unwrap().starts_with("fixture@example.invalid"));
    let review = shown.default_action.unwrap();
    assert_eq!(review.name, "app.show-problems");
    assert_eq!(review.target.as_deref(), Some("fixture"));
    let hidden = NotificationPreferences {
        show_account_identity: false,
        ..Default::default()
    };
    let body = Event::SyncErrors(problems(&account))
        .content(&hidden)
        .unwrap()
        .body
        .unwrap();
    assert!(!body.contains("fixture@example.invalid") && body.contains('2'));
    let disabled = NotificationPreferences {
        sync_errors: false,
        ..Default::default()
    };
    assert!(Event::SyncErrors(problems(&account))
        .content(&disabled)
        .is_none());
    assert!(Event::SyncConflicts(problems(&account))
        .content(&disabled)
        .is_some());
}

#[test]
fn defaults_preserve_existing_notifications() {
    let preferences = NotificationPreferences::default();
    let account = account();
    let detail = Detail {
        message: "error",
        names_items: true,
    };
    for event in [
        Event::Background,
        Event::DownloadStarted,
        Event::DownloadFailed(detail),
        Event::OpenFailed(detail),
        Event::DeletionsPending {
            account: &account,
            identity: "fixture@example.invalid",
        },
        Event::DeletionsChanged(&account),
        Event::SyncErrors(problems(&account)),
        Event::SyncConflicts(problems(&account)),
    ] {
        assert!(event.content(&preferences).is_some(), "{event:?}");
    }
    assert!(Event::DownloadCompleted.content(&preferences).is_none());
}

#[test]
fn master_switch_suppresses_every_event_and_keeps_choices() {
    let preferences = NotificationPreferences {
        enabled: false,
        download_completed: true,
        ..Default::default()
    };
    assert!(Event::Background.content(&preferences).is_none());
    assert!(Event::DownloadCompleted.content(&preferences).is_none());
    let preferences = NotificationPreferences {
        enabled: true,
        ..preferences
    };
    assert!(Event::DownloadCompleted.content(&preferences).is_some());
}

#[test]
fn privacy_choices_use_generic_text() {
    let account = account();
    let preferences = NotificationPreferences {
        show_file_names: false,
        show_account_identity: false,
        ..Default::default()
    };
    let pending = Event::DeletionsPending {
        account: &account,
        identity: "fixture@example.invalid",
    }
    .content(&preferences)
    .unwrap();
    assert!(!pending.body.unwrap().contains("fixture@example.invalid"));
    let named = Detail {
        message: "/home/user/Private.txt",
        names_items: true,
    };
    assert_eq!(
        Event::OpenFailed(named).content(&preferences).unwrap().body,
        None
    );
    let sanitized = Detail {
        message: "Google could not be reached.",
        names_items: false,
    };
    assert_eq!(
        Event::DownloadFailed(sanitized)
            .content(&preferences)
            .unwrap()
            .body
            .as_deref(),
        Some("Google could not be reached.")
    );
}

#[test]
fn events_keep_their_replaceable_identifiers() {
    let account = account();
    assert_eq!(Event::Background.topic().id(), "background");
    assert_eq!(Event::DownloadCompleted.topic().id(), "materialization");
    assert_eq!(
        Event::DeletionsChanged(&account).topic().id(),
        "deletions-fixture"
    );
    assert_eq!(
        Event::SyncErrors(problems(&account)).topic().id(),
        "sync-errors-fixture"
    );
    assert_eq!(
        Event::SyncConflicts(problems(&account)).topic().id(),
        "sync-conflicts-fixture"
    );
}

#[test]
fn a_move_between_folders_names_items_only_when_allowed() {
    use drivesync_engine::{FolderMove, FolderMoveKind};
    let moved = |kind, items| FolderMove {
        id: 7,
        kind,
        name: "Report.odt".into(),
        items,
        from: "Work".into(),
        to: "Archive".into(),
    };
    let account = AccountId("one".into());
    let event = moved(FolderMoveKind::Moved, 1);
    let event = Event::FolderMove(&account, &event);
    assert_eq!(event.topic().id(), "folder-move-one-7");
    let (_, body) = folder_move(&moved(FolderMoveKind::Moved, 1), true);
    let body = body.unwrap();
    assert!(["Report.odt", "Work", "Archive"]
        .iter()
        .all(|w| body.contains(w)));
    let (_, body) = folder_move(&moved(FolderMoveKind::Returned, 12), true);
    assert!(body.unwrap().contains("12"));
    assert_eq!(folder_move(&moved(FolderMoveKind::Moved, 1), false).1, None);
    let (_, body) = folder_move(&moved(FolderMoveKind::Returned, 1), false);
    assert!(!body.unwrap().contains("Report.odt"));
}
