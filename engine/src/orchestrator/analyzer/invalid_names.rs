//! Automatic, identity-preserving repair of remote names this computer cannot store.
//!
//! Like a duplicate name, a name with line breaks, other control characters or slashes
//! is resolved by renaming the item on the provider, so both replicas keep one name.
use super::*;
use crate::{inventory::models::ProjectionKind, providers::RemoteKind};
use std::collections::BTreeSet;

/// Plan one remote rename to the repaired name, or the first free numbered variant.
/// None when the name cannot be repaired, leaving the item unsupported as before.
pub(super) fn analyze(
    file: &File,
    validation: Validation,
    changeset: Changeset,
) -> Option<Decision> {
    if file.environment.projection_issue
        != Some(crate::SynchronizationProjectionIssue::InvalidRemoteName)
        || file.remote.state != FileState::Present
    {
        return None;
    }
    let (Some(_), Evidence::Known(name), Evidence::Known(mime)) = (
        &file.identity.remote_id,
        &file.remote.name,
        &file.remote.mime_type,
    ) else {
        return None;
    };
    let repaired = crate::projections::repaired_name(name)?;
    if !matches!(
        crate::providers::kind(mime),
        RemoteKind::Binary | RemoteKind::NativeDocument | RemoteKind::Directory
    ) {
        return None;
    }
    let (Evidence::Known(remote_names), Evidence::Known(local_names)) = (
        &file.environment.destination_remote_names,
        &file.environment.destination_local_names,
    ) else {
        return Some(name_collisions::blocked(
            validation,
            changeset,
            "Name repair waits for complete local and remote sibling evidence.",
        ));
    };
    if validation.status != ValidationStatus::Valid {
        return Some(name_collisions::blocked(
            validation,
            changeset,
            "Name repair waits for valid Inventory and identity evidence.",
        ));
    }
    let Some(item) = file
        .identity
        .item_id
        .clone()
        .or_else(|| file.registration_id.clone())
    else {
        return Some(name_collisions::blocked(
            validation,
            changeset,
            "The remote item is not yet represented in Inventory.",
        ));
    };
    let deferred = file.environment.on_demand
        && (file.baseline.state != crate::inventory::models::BaselineState::Synced
            || file.baseline.projection == Some(ProjectionKind::RemoteOnlyShortcut));
    let remote: BTreeSet<String> = remote_names.iter().cloned().collect();
    let local: BTreeSet<String> = local_names.iter().cloned().collect();
    let Some(target) = free_name(&repaired, mime, deferred, &remote, &local) else {
        return Some(name_collisions::blocked(
            validation,
            changeset,
            "No available repaired name fits the local filesystem constraints.",
        ));
    };
    Some(name_collisions::remote_rename(
        file,
        item,
        target,
        validation,
        changeset,
        "Rename this remote item to a name this computer can store.",
    ))
}

/// The repaired name when both replicas leave it free, otherwise the first free
/// numbered variant, never reusing a sibling's remote or projected local name.
fn free_name(
    repaired: &str,
    mime: &str,
    deferred: bool,
    remote: &BTreeSet<String>,
    local: &BTreeSet<String>,
) -> Option<String> {
    let free = |candidate: &str| {
        !remote.contains(candidate)
            && crate::placeholder::local_name(candidate, mime, deferred)
                .is_some_and(|projected| !local.contains(&projected))
    };
    if free(repaired) {
        return Some(repaired.to_owned());
    }
    let mut occupied = remote.clone();
    occupied.insert(repaired.to_owned());
    for _ in 0..=local.len() {
        let candidate = crate::projections::collision_name(repaired, &occupied)?;
        if free(&candidate) {
            return Some(candidate);
        }
        occupied.insert(candidate);
    }
    None
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_taken_repaired_name_moves_to_the_first_free_variant() {
        let set = |names: &[&str]| names.iter().map(|n| (*n).to_owned()).collect();
        let mime = "application/pdf";
        assert_eq!(
            free_name("a b.pdf", mime, false, &set(&[]), &set(&[])).as_deref(),
            Some("a b.pdf")
        );
        assert_eq!(
            free_name("a b.pdf", mime, false, &set(&["a b.pdf"]), &set(&[])).as_deref(),
            Some("a b (1).pdf")
        );
        assert_eq!(
            free_name(
                "a b.pdf",
                mime,
                false,
                &set(&["a b.pdf"]),
                &set(&["a b (1).pdf"])
            )
            .as_deref(),
            Some("a b (2).pdf")
        );
    }
}
