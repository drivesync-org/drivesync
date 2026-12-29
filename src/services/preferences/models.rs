//! Preference values and defaults.
/// Preferred application color scheme. `System` follows the desktop setting.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) enum ColorScheme {
    #[default]
    System,
    Light,
    Dark,
}

impl ColorScheme {
    pub(crate) const ALL: [ColorScheme; 3] = [Self::System, Self::Light, Self::Dark];

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::System => "Follow System",
            Self::Light => "Light",
            Self::Dark => "Dark",
        }
    }
}

/// Appearance of the widgets. `Automatic` follows the desktop.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) enum Theme {
    #[default]
    Automatic,
    Gnome,
    Plasma,
    Xfce,
    Mint,
    Macos,
}

impl Theme {
    pub(crate) const ALL: [Theme; 6] = [
        Self::Automatic,
        Self::Gnome,
        Self::Plasma,
        Self::Xfce,
        Self::Mint,
        Self::Macos,
    ];

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::Automatic => "Follow Desktop",
            Self::Gnome => "GNOME",
            Self::Plasma => "KDE Plasma",
            Self::Xfce => "Xfce",
            Self::Mint => "Linux Mint",
            Self::Macos => "macOS Style",
        }
    }
}

/// Persisted application preferences.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct Preferences {
    pub theme: Theme,
    pub color_scheme: ColorScheme,
    pub activity_sidebar_visible: bool,
    /// Shows the extensions suggestion in the Home footer.
    pub show_extensions_banner: bool,
    /// Keeps DriveSync running when the window is closed; otherwise closing quits.
    pub keep_running: bool,
    pub notifications: NotificationPreferences,
    /// Shares item names and account labels through the read-only desktop interface.
    pub share_synchronization_details: bool,
    /// Lets file managers show the logo of the service on synchronized folders. Takes effect
    /// only while synchronization details are shared.
    pub show_service_logos: bool,
    /// Lets file managers show the synchronization status on synchronized folders themselves.
    /// What is inside them is not affected.
    pub show_folder_status: bool,
    /// Asks the Background portal to start DriveSync when the user session starts.
    pub autostart: bool,
    /// Registers the session-start command with `--background`. Manual launches
    /// always present the window.
    pub start_in_background: bool,
    /// Asks before an explicit quit while synchronization operations are in progress.
    pub confirm_quit_while_synchronizing: bool,
    pub restore_window_size: bool,
    /// Restores the maximized or normal window state.
    pub restore_window_state: bool,
    /// Reopens the last dashboard page instead of Home.
    pub restore_last_page: bool,
    pub performance: super::PerformancePreferences,
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            theme: Theme::default(),
            color_scheme: ColorScheme::default(),
            activity_sidebar_visible: false,
            show_extensions_banner: true,
            keep_running: true,
            notifications: NotificationPreferences::default(),
            share_synchronization_details: false,
            show_service_logos: true,
            show_folder_status: true,
            autostart: true,
            start_in_background: true,
            confirm_quit_while_synchronizing: true,
            restore_window_size: true,
            restore_window_state: true,
            restore_last_page: false,
            performance: Default::default(),
        }
    }
}

/// Which events reach the desktop notification server. These choices never
/// affect the Engine, the dashboard, dialogs or the desktop interface.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct NotificationPreferences {
    /// Master switch; individual choices are kept while it is off.
    pub enabled: bool,
    /// The window was hidden and DriveSync keeps running.
    pub background: bool,
    /// Failures that prevent files or folders from synchronizing.
    pub sync_errors: bool,
    /// Conflicts that need the user's decision.
    pub sync_conflicts: bool,
    /// Deletions are waiting for the user's approval.
    pub deletion_confirmation: bool,
    pub download_started: bool,
    pub download_completed: bool,
    pub download_failed: bool,
    /// A downloaded or native file could not be launched.
    pub open_failed: bool,
    /// Leaves out what a surface outside DriveSync, such as the GNOME Shell extension,
    /// already shows.
    pub skip_presented: bool,
    /// Allows bodies that can contain file or folder names.
    pub show_file_names: bool,
    /// Allows the account email or display name.
    pub show_account_identity: bool,
}

impl Default for NotificationPreferences {
    fn default() -> Self {
        Self {
            enabled: true,
            background: true,
            sync_errors: true,
            sync_conflicts: true,
            deletion_confirmation: true,
            download_started: true,
            download_completed: false,
            download_failed: true,
            open_failed: true,
            skip_presented: true,
            show_file_names: true,
            show_account_identity: true,
        }
    }
}
