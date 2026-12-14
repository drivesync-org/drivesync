//! Typed preferences, window state and their GKeyFile persistence.
mod models;
mod storage;
mod window;
pub(crate) use models::{ColorScheme, Preferences};
pub(crate) use window::WindowState;
#[cfg(test)]
mod tests;
