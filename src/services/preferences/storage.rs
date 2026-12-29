//! GKeyFile conversion and atomic preference storage.
use super::{
    ColorScheme, PerformanceMode, PerformancePreferences, Preferences, RateUnit, Theme,
    TransferLimit,
};
use adw::gtk::glib;
use std::path::PathBuf;
pub(super) const GROUP: &str = "Preferences";
const PERFORMANCE: &str = "Performance";
impl ColorScheme {
    fn key(self) -> &'static str {
        match self {
            Self::System => "system",
            Self::Light => "light",
            Self::Dark => "dark",
        }
    }

    fn from_key(key: &str) -> Self {
        Self::ALL
            .into_iter()
            .find(|scheme| scheme.key() == key)
            .unwrap_or_default()
    }
}

impl Theme {
    fn key(self) -> &'static str {
        match self {
            Self::Automatic => "automatic",
            Self::Gnome => "gnome",
            Self::Plasma => "plasma",
            Self::Xfce => "xfce",
            Self::Mint => "mint",
            Self::Macos => "macos",
        }
    }

    fn from_key(key: &str) -> Self {
        Self::ALL
            .into_iter()
            .find(|theme| theme.key() == key)
            .unwrap_or_default()
    }
}

impl Preferences {
    fn path() -> PathBuf {
        glib::user_config_dir()
            .join("drivesync")
            .join("preferences.ini")
    }

    /// Reads the stored preferences; any missing or invalid entry uses its default.
    pub(crate) fn load() -> Self {
        let file = glib::KeyFile::new();
        match file.load_from_file(Self::path(), glib::KeyFileFlags::NONE) {
            Ok(_) => Self::from_key_file(&file),
            Err(_) => Self::default(),
        }
    }

    /// Writes the preferences atomically (temporary file and rename).
    pub(crate) fn save(&self) -> Result<(), glib::Error> {
        let path = Self::path();
        if let Some(parent) = path.parent() {
            std::fs::create_dir_all(parent)
                .map_err(|e| glib::Error::new(glib::FileError::Failed, &e.to_string()))?;
        }
        glib::file_set_contents(path, self.to_key_file().to_data().as_bytes())
    }

    pub(crate) fn from_key_file(file: &glib::KeyFile) -> Self {
        let mut value = Self::default();
        if let Ok(theme) = file.string(GROUP, "theme") {
            value.theme = Theme::from_key(&theme);
        }
        if let Ok(scheme) = file.string(GROUP, "color-scheme") {
            value.color_scheme = ColorScheme::from_key(&scheme);
        }
        for (key, field) in value.switches() {
            if let Ok(stored) = file.boolean(GROUP, key) {
                *field = stored;
            }
        }
        value.performance = PerformancePreferences::read(file);
        value
    }

    pub(crate) fn to_key_file(mut self) -> glib::KeyFile {
        let file = glib::KeyFile::new();
        file.set_string(GROUP, "theme", self.theme.key());
        file.set_string(GROUP, "color-scheme", self.color_scheme.key());
        for (key, field) in self.switches() {
            file.set_boolean(GROUP, key, *field);
        }
        self.performance.write(&file);
        file
    }

    /// Maps every boolean preference to its stable GKeyFile key.
    fn switches(&mut self) -> [(&'static str, &mut bool); 24] {
        [
            (
                "activity-sidebar-visible",
                &mut self.activity_sidebar_visible,
            ),
            ("show-extensions-banner", &mut self.show_extensions_banner),
            ("keep-running", &mut self.keep_running),
            ("notify-on-close", &mut self.notifications.background),
            ("notifications-enabled", &mut self.notifications.enabled),
            ("notify-sync-errors", &mut self.notifications.sync_errors),
            (
                "notify-sync-conflicts",
                &mut self.notifications.sync_conflicts,
            ),
            (
                "notify-deletion-confirmation",
                &mut self.notifications.deletion_confirmation,
            ),
            (
                "notify-download-started",
                &mut self.notifications.download_started,
            ),
            (
                "notify-download-completed",
                &mut self.notifications.download_completed,
            ),
            (
                "notify-download-failed",
                &mut self.notifications.download_failed,
            ),
            ("notify-open-failed", &mut self.notifications.open_failed),
            (
                "notifications-skip-presented",
                &mut self.notifications.skip_presented,
            ),
            (
                "notifications-show-file-names",
                &mut self.notifications.show_file_names,
            ),
            (
                "notifications-show-account-identity",
                &mut self.notifications.show_account_identity,
            ),
            (
                "share-synchronization-details",
                &mut self.share_synchronization_details,
            ),
            ("show-service-logos", &mut self.show_service_logos),
            ("show-folder-status", &mut self.show_folder_status),
            ("autostart", &mut self.autostart),
            ("start-in-background", &mut self.start_in_background),
            (
                "confirm-quit-while-synchronizing",
                &mut self.confirm_quit_while_synchronizing,
            ),
            ("restore-window-size", &mut self.restore_window_size),
            ("restore-window-state", &mut self.restore_window_state),
            ("restore-last-page", &mut self.restore_last_page),
        ]
    }
}

impl PerformancePreferences {
    fn read(file: &glib::KeyFile) -> Self {
        let number = |key: &str| file.uint64(PERFORMANCE, key).ok();
        let limit = |prefix: &str| TransferLimit {
            enabled: file
                .boolean(PERFORMANCE, &format!("{prefix}-limit-enabled"))
                .unwrap_or_default(),
            amount: number(&format!("{prefix}-limit")).and_then(std::num::NonZeroU64::new),
            unit: match file
                .string(PERFORMANCE, &format!("{prefix}-limit-unit"))
                .as_deref()
            {
                Ok("KiB") => RateUnit::KiB,
                _ => RateUnit::MiB,
            },
        };
        Self {
            mode: match file.string(PERFORMANCE, "mode").as_deref() {
                Ok("custom") => PerformanceMode::Custom,
                _ => PerformanceMode::Automatic,
            },
            local_check_interval: number("local-check-interval"),
            remote_check_interval: number("remote-check-interval"),
            max_concurrent_operations: number("concurrent-operations")
                .and_then(|value| usize::try_from(value).ok()),
            download: limit("download"),
            upload: limit("upload"),
            pause: {
                let mut pause = super::PausePolicy::default();
                for (key, field) in pause.switches() {
                    if let Ok(stored) = file.boolean(PERFORMANCE, key) {
                        *field = stored;
                    }
                }
                pause
            },
        }
    }

    /// Unchosen values are omitted, so Engine defaults keep applying to them.
    fn write(&self, file: &glib::KeyFile) {
        file.set_string(
            PERFORMANCE,
            "mode",
            match self.mode {
                PerformanceMode::Automatic => "automatic",
                PerformanceMode::Custom => "custom",
            },
        );
        let numbers = [
            ("local-check-interval", self.local_check_interval),
            ("remote-check-interval", self.remote_check_interval),
            (
                "concurrent-operations",
                self.max_concurrent_operations.map(|value| value as u64),
            ),
            ("download-limit", self.download.amount.map(|v| v.get())),
            ("upload-limit", self.upload.amount.map(|v| v.get())),
        ];
        for (key, value) in numbers {
            if let Some(value) = value {
                file.set_uint64(PERFORMANCE, key, value);
            }
        }
        let mut pause = self.pause;
        for (key, field) in pause.switches() {
            file.set_boolean(PERFORMANCE, key, *field);
        }
        for (prefix, limit) in [("download", self.download), ("upload", self.upload)] {
            file.set_boolean(
                PERFORMANCE,
                &format!("{prefix}-limit-enabled"),
                limit.enabled,
            );
            file.set_string(
                PERFORMANCE,
                &format!("{prefix}-limit-unit"),
                match limit.unit {
                    RateUnit::KiB => "KiB",
                    RateUnit::MiB => "MiB",
                },
            );
        }
    }
}

impl super::PausePolicy {
    fn switches(&mut self) -> [(&'static str, &mut bool); 4] {
        [
            ("pause-on-metered-network", &mut self.on_metered_network),
            ("pause-on-battery", &mut self.on_battery),
            ("pause-on-power-saver", &mut self.on_power_saver),
            (
                "pause-allows-explicit-downloads",
                &mut self.allow_explicit_downloads,
            ),
        ]
    }
}
