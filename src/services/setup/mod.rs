//! In-memory setup choices.
//! New setup does not persist incomplete choices or grant dashboard readiness.
mod draft;
mod validation;
pub(crate) use draft::SetupDraft;
use drivesync_engine::providers;
pub(crate) use providers::{ConnectionMethod, RegisteredProvider};
pub(crate) use validation::check_local_folder;
/// Reads the owning provider catalog, without a second UI registry. Only the Devel profile,
/// whose accounts are separate, also offers providers not yet validated with real accounts.
pub(crate) fn list_providers() -> Vec<RegisteredProvider> {
    let mut offered = providers::list_providers();
    if crate::service::interface::devel() {
        offered.extend(providers::preview_providers());
    }
    offered
}

/// Human-readable path; the stored URI preserves non-UTF-8 filename bytes.
pub(crate) fn display_path(uri: &str) -> String {
    super::local_folder::display(uri)
}

/// Whether the folder is read directly, with native change notifications.
pub(crate) fn is_direct_folder(uri: &str) -> bool {
    super::local_folder::is_direct_uri(uri)
}

#[cfg(test)]
mod tests;
