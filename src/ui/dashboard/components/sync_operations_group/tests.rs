use super::*;

#[test]
#[ignore = "requires an isolated GTK display"]
fn first_pass_takes_precedence_and_empty_state_is_explicit() {
    adw::init().unwrap();
    let group = SyncOperationsGroup::new();
    assert!(group.state.is_visible());
    assert!(!group.initial.is_visible() && !group.active.is_visible());
    group.set(None, 3);
    assert!(group.active.is_visible() && !group.state.is_visible());
    assert!(group.active.subtitle().unwrap().contains('3'));
    let progress = InitialProgress {
        assessed: 50,
        total: 100,
        listing_complete: true,
    };
    group.set(Some(progress), 3);
    assert!(group.initial.is_visible() && !group.active.is_visible());
    assert_eq!(group.initial_bar.fraction(), 0.5);
    assert!(group.initial_bar.is_visible());
    group.set(
        Some(InitialProgress {
            assessed: 100,
            ..progress
        }),
        0,
    );
    assert!(group.initial.is_visible() && !group.initial_bar.is_visible());
    group.clear();
    assert!(group.state.is_visible());
    assert_eq!(group.state.label(), gettext("No operations at the moment."));
}

#[test]
fn first_pass_progress_reports_percent_and_what_is_left() {
    let text = initial_progress(
        InitialProgress {
            assessed: 1200,
            total: 4566,
            listing_complete: true,
        },
        &[],
    );
    assert!(text.starts_with("26%"), "{text}");
    assert!(text.contains("3,366") || text.contains("3366") || text.contains("3.366"));
    let finishing = initial_progress(
        InitialProgress {
            assessed: 4566,
            total: 4566,
            listing_complete: true,
        },
        &[],
    );
    assert!(!finishing.contains('%'), "{finishing}");
    let listing = initial_progress(
        InitialProgress {
            assessed: 9,
            total: 5,
            listing_complete: false,
        },
        &[],
    );
    assert!(listing.contains("Listing files on Drive") && listing.contains('5'));
    let accounts = ["dropbox", "google"].map(|provider| Account {
        id: drivesync_engine::AccountId(provider.into()),
        provider: drivesync_engine::ProviderId(provider.into()),
        provider_user_id: "fixture".into(),
        email: None,
        display_name: None,
        state: drivesync_engine::AccountState::Connected,
        created_at: drivesync_engine::models::DateTime { unix_millis: 0 },
        updated_at: drivesync_engine::models::DateTime { unix_millis: 0 },
    });
    let progress = InitialProgress {
        assessed: 0,
        total: 5,
        listing_complete: false,
    };
    assert!(initial_progress(progress, &accounts[..1]).contains("Listing files on Dropbox"));
    assert!(initial_progress(progress, &accounts).contains("Listing files in the cloud"));
}
