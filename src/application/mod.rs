//! Application composition; all engine requests use its public root API.
pub(crate) mod accounts;
pub(crate) mod activation;
mod background;
mod context;
pub(crate) mod deletions;
mod diagnostics;
mod lifecycle;
pub(crate) mod navigation;
pub(crate) mod problems;
mod shutdown;
pub(crate) use context::Context;
pub(crate) use lifecycle::{config, restore_engine, run, APP_ID};
#[cfg(test)]
mod tests;

#[cfg(test)]
pub(crate) use deletions::screenshot_dialogs;
