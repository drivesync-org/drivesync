use super::*;

fn account() -> AccountId {
    AccountId("fixture".into())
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
}
