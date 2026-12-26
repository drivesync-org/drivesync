//! Typed preferences, window state and their GKeyFile persistence.
mod models;
mod performance;
mod storage;
mod window;
pub(crate) use models::{ColorScheme, NotificationPreferences, Preferences, Theme};
pub(crate) use performance::{
    PausePolicy, PerformanceMode, PerformancePreferences, RateUnit, SystemConditions, TransferLimit,
};
pub(crate) use window::WindowState;
#[cfg(test)]
mod tests;
