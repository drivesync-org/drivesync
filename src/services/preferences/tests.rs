use super::storage::GROUP;
use super::*;
use adw::gtk::glib;

#[test]
fn round_trips_and_falls_back_to_defaults() {
    let value = Preferences {
        theme: Theme::Plasma,
        color_scheme: ColorScheme::Dark,
        activity_sidebar_visible: true,
        show_extensions_banner: false,
        keep_running: false,
        notifications: NotificationPreferences {
            enabled: false,
            background: false,
            sync_errors: false,
            sync_conflicts: false,
            deletion_confirmation: false,
            download_started: false,
            download_completed: true,
            download_failed: false,
            open_failed: false,
            skip_presented: false,
            show_file_names: false,
            show_account_identity: false,
        },
        share_synchronization_details: true,
        show_service_logos: false,
        show_folder_status: false,
        autostart: false,
        start_in_background: false,
        confirm_quit_while_synchronizing: false,
        restore_window_size: false,
        restore_window_state: false,
        restore_last_page: true,
        performance: PerformancePreferences {
            mode: PerformanceMode::Custom,
            local_check_interval: Some(30),
            remote_check_interval: None,
            max_concurrent_operations: Some(8),
            download: TransferLimit {
                enabled: true,
                amount: std::num::NonZeroU64::new(512),
                unit: RateUnit::KiB,
            },
            upload: TransferLimit {
                enabled: false,
                amount: None,
                unit: RateUnit::MiB,
            },
            pause: PausePolicy {
                on_metered_network: true,
                on_battery: false,
                on_power_saver: true,
                allow_explicit_downloads: false,
            },
        },
    };
    assert_eq!(Preferences::from_key_file(&value.to_key_file()), value);
    let invalid = glib::KeyFile::new();
    invalid.set_string(GROUP, "theme", "neon");
    invalid.set_string(GROUP, "color-scheme", "neon");
    invalid.set_string(GROUP, "notify-on-close", "maybe");
    invalid.set_string(GROUP, "keep-running", "maybe");
    invalid.set_string(GROUP, "autostart", "maybe");
    assert_eq!(Preferences::from_key_file(&invalid), Preferences::default());
}

#[test]
fn new_options_preserve_existing_behavior_by_default() {
    let defaults = Preferences::default();
    assert!(defaults.autostart && defaults.start_in_background);
    assert!(defaults.keep_running && defaults.confirm_quit_while_synchronizing);
    assert!(defaults.restore_window_size && defaults.restore_window_state);
    assert!(!defaults.restore_last_page && !defaults.activity_sidebar_visible);
    let notifications = defaults.notifications;
    assert!(notifications.enabled && notifications.background);
    assert!(notifications.sync_errors && notifications.sync_conflicts);
    assert!(notifications.deletion_confirmation && notifications.download_started);
    assert!(notifications.download_failed && notifications.open_failed);
    assert!(notifications.show_file_names && notifications.show_account_identity);
    assert!(notifications.skip_presented);
    // Opening the file already shows completion.
    assert!(!notifications.download_completed);
}

#[test]
fn window_state_round_trips_and_rejects_invalid_sizes() {
    let state = WindowState {
        size: Some((1024, 768)),
        maximized: true,
        last_page: Some("account-id".into()),
    };
    assert_eq!(WindowState::from_key_file(&state.to_key_file()), state);
    let home = WindowState::default();
    assert_eq!(WindowState::from_key_file(&home.to_key_file()), home);
    let invalid = glib::KeyFile::new();
    invalid.set_integer("Window", "width", 0);
    invalid.set_integer("Window", "height", 600);
    assert_eq!(WindowState::from_key_file(&invalid).size, None);
}
