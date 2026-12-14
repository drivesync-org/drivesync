//! Preference values and defaults.
/// Preferred application color scheme. `System` follows the desktop setting.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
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

/// Persisted application preferences.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Preferences {
    pub color_scheme: ColorScheme,
    pub activity_sidebar_visible: bool,
    /// Shows the extensions suggestion in the Home footer.
    pub show_extensions_banner: bool,
    /// Keeps DriveSync running when the window is closed; otherwise closing quits.
    pub keep_running: bool,
    /// Posts a notification when the window is hidden and DriveSync keeps running.
    pub notify_on_close: bool,
    /// Shares item names and account labels through the read-only desktop interface.
    pub share_synchronization_details: bool,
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
}

impl Default for Preferences {
    fn default() -> Self {
        Self {
            color_scheme: ColorScheme::default(),
            activity_sidebar_visible: false,
            show_extensions_banner: true,
            keep_running: true,
            notify_on_close: true,
            share_synchronization_details: false,
            autostart: true,
            start_in_background: true,
            confirm_quit_while_synchronizing: true,
            restore_window_size: true,
            restore_window_state: true,
            restore_last_page: false,
        }
    }
}
