//! GKeyFile conversion and atomic preference storage.
use super::{ColorScheme, Preferences};
use adw::gtk::glib;
use std::path::PathBuf;
pub(super) const GROUP: &str = "Preferences";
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
        if let Ok(scheme) = file.string(GROUP, "color-scheme") {
            value.color_scheme = ColorScheme::from_key(&scheme);
        }
        for (key, field) in value.switches() {
            if let Ok(stored) = file.boolean(GROUP, key) {
                *field = stored;
            }
        }
        value
    }

    pub(crate) fn to_key_file(mut self) -> glib::KeyFile {
        let file = glib::KeyFile::new();
        file.set_string(GROUP, "color-scheme", self.color_scheme.key());
        for (key, field) in self.switches() {
            file.set_boolean(GROUP, key, *field);
        }
        file
    }

    /// Maps every boolean preference to its stable GKeyFile key.
    fn switches(&mut self) -> [(&'static str, &mut bool); 21] {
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
