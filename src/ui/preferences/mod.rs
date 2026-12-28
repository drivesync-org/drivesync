//! Presentation and application action for global preferences.
pub(crate) use crate::services::preferences::{ColorScheme, Preferences, Theme};
mod desktop;
mod dialog;
mod folder_access;
mod performance;
#[cfg(test)]
pub(crate) use dialog::build as test_build;
pub(crate) use dialog::{install, show_account};
pub(crate) use folder_access::limited_folders;
/// Maps persisted appearance to the native presentation API.
fn appearance(scheme: ColorScheme) -> adw::ColorScheme {
    match scheme {
        ColorScheme::System => adw::ColorScheme::Default,
        ColorScheme::Light => adw::ColorScheme::ForceLight,
        ColorScheme::Dark => adw::ColorScheme::ForceDark,
    }
}

mod configuration;
