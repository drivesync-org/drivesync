//! Read-only per-item health from current evidence, never from absence of recent activity.
use crate::{
    detectors::{File, ObservationCoverage},
    inventory::models::{BaselineState, OperationState},
    models::{ContentAvailability, Evidence, FileIdentity, FileKind, FileState, SyncRootId},
    synchronization::{
        SynchronizationIssueKind as Issue, SynchronizationItem, SynchronizationPending,
    },
    AccountId,
};
use std::time::Instant;

/// Functional state of one item. Unknown evidence must never produce a synchronized badge.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum ItemState {
    Unverified,
    Waiting,
    Synchronizing,
    Synchronized,
    Conflict,
    Attention,
}
impl ItemState {
    pub fn key(self) -> &'static str {
        match self {
            Self::Unverified => "unverified",
            Self::Waiting => "waiting",
            Self::Synchronizing => "syncing",
            Self::Synchronized => "synced",
            Self::Conflict => "conflict",
            Self::Attention => "attention",
        }
    }
}
/// Explanation independent of the item's compact visual state.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
#[non_exhaustive]
pub enum ItemReason {
    Observation,
    InitialSynchronization,
    Work,
    Confirmation,
    Recovery,
    Conflict,
    Failure,
    Unsupported,
}
/// Identity is scoped; a rename changes the path, not the logical item identity.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ItemView {
    pub identity: FileIdentity,
    pub item: SynchronizationItem,
    pub kind: Option<FileKind>,
    /// Content location, independent of `state`, conflicts, activity and filename suffixes.
    pub availability: ContentAvailability,
    pub state: ItemState,
    pub reason: Option<ItemReason>,
    /// Folder metadata and descendant health are separate facts. None for non-directories.
    pub subtree_state: Option<ItemState>,
    pub inventory_revision: Option<u64>,
}
/// A read-only sample, not a lossless event stream or a fresh provider/filesystem scan.
#[derive(Debug, Clone)]
pub struct ItemCatalog {
    pub account: AccountId,
    pub root: SyncRootId,
    pub session: u64,
    pub capture_revision: u64,
    pub observed: Instant,
    /// False when Inventory changed during collection. No new synchronized claim is made.
    pub stable: bool,
    pub items: Vec<ItemView>,
}

/// Whether both replicas still match the confirmed baseline of `file`.
pub(crate) fn confirmed(file: &File) -> bool {
    if file.baseline.state != BaselineState::Synced || file.baseline.confirmed_at.is_none() {
        return false;
    }
    let (Some(local), Some(remote)) = (&file.baseline.local, &file.baseline.remote) else {
        return false;
    };
    let mut current_local = file.local.clone();
    current_local.modified_at = local.modified_at.clone();
    current_local.changed_at = local.changed_at.clone();
    let mut current_remote = file.remote.clone();
    let revision = matches!((&remote.version, &current_remote.version), (Evidence::Known(old), Evidence::Known(now)) if crate::providers::valid_revision(*old) && !crate::providers::revision_order(*now, *old).is_lt());
    current_remote.version = remote.version.clone();
    revision
        && file.identity.remote_id == remote.id
        && crate::conflicts::local_matches(local, &current_local)
        && crate::conflicts::remote_matches(remote, &current_remote)
        && crate::evidence::equivalent(&file.local, &file.remote)
}

fn availability(
    local: &crate::inventory::models::LocalState,
    remote: &crate::inventory::models::RemoteState,
    projection: Option<crate::inventory::models::ProjectionKind>,
) -> ContentAvailability {
    use crate::inventory::models::ProjectionKind;
    if matches!(
        local.kind,
        Evidence::Known(FileKind::Directory | FileKind::Symlink | FileKind::Unsupported)
    ) {
        return ContentAvailability::NotApplicable;
    }
    if local.state == FileState::Present {
        let reference = matches!(
            local.representation,
            Evidence::Known(crate::placeholder::LocalRepresentation::Placeholder(_))
        ) || match projection {
            Some(ProjectionKind::NativeDocumentShortcut | ProjectionKind::RemoteOnlyShortcut) => {
                true
            }
            Some(ProjectionKind::Native) => false,
            None => {
                crate::projections::workspace(remote)
                    && remote
                        .id
                        .as_ref()
                        .is_some_and(|id| crate::projections::content_matches(local, id))
            }
        };
        if reference {
            return if remote.state == FileState::Present && remote.trashed == Evidence::Known(false)
            {
                ContentAvailability::RemoteOnly
            } else {
                ContentAvailability::Unknown
            };
        }
        if local.kind == Evidence::Known(FileKind::Regular) {
            return ContentAvailability::Local;
        }
    }
    if local.state == FileState::Absent
        && remote.state == FileState::Present
        && remote.trashed == Evidence::Known(false)
    {
        return match &remote.mime_type {
            Evidence::Known(mime)
                if crate::providers::kind(mime) == crate::providers::RemoteKind::Directory =>
            {
                ContentAvailability::NotApplicable
            }
            Evidence::Known(_) => ContentAvailability::RemoteOnly,
            _ => ContentAvailability::Unknown,
        };
    }
    ContentAvailability::Unknown
}

fn rank(state: ItemState) -> u8 {
    match state {
        ItemState::Synchronized => 0,
        ItemState::Unverified => 1,
        ItemState::Waiting => 2,
        ItemState::Synchronizing => 3,
        ItemState::Attention => 4,
        ItemState::Conflict => 5,
    }
}

/// Projects each File with its remote collection epoch as settled by the caller.
pub(crate) fn project_items<'a>(
    files: impl IntoIterator<Item = (&'a File, Option<u64>)>,
    pending: &crate::orchestrator::ItemMap<SynchronizationPending>,
    active: bool,
    epoch: u64,
    stable: bool,
) -> Vec<ItemView> {
    // A link or special file that is not synchronized has no state to show.
    let synchronizable = |file: &File| {
        file.identity.remote_id.is_some()
            || file.remote.id.is_some()
            || file.environment.projection_issue
                != Some(crate::SynchronizationProjectionIssue::SpecialLocalFile)
    };
    let mut items = files.into_iter().filter(|(file, _)| synchronizable(file)).map(|(file, remote_epoch)| {
        let item = SynchronizationItem {
            item_id: file.identity.item_id.clone(), remote_id: file.identity.remote_id.clone(),
            local_path: file.local.path.clone(),
            display_name: match (&file.local.name, &file.remote.name) { (Evidence::Known(name), _) | (_, Evidence::Known(name)) => Some(name.clone()), _ => None },
        };
        let blocker = pending.matching(&item).next();
        let conflict = file.prior_conflict.as_ref().is_some_and(|c| !c.resolved) || blocker.is_some_and(|p| p.issue.kind == Issue::Conflict);
        let unconfirmed = file.pending_operations.iter().any(|p| p.state == OperationState::AppliedUnconfirmed);
        let (state, reason) = if conflict { (ItemState::Conflict, Some(ItemReason::Conflict)) }
        else if unconfirmed { (ItemState::Attention, Some(ItemReason::Recovery)) }
        else if let Some(p) = blocker {
            match p.issue.kind {
                Issue::Deferred | Issue::DeferredFor(_) | Issue::PreconditionFailed => (ItemState::Waiting, Some(ItemReason::Observation)),
                Issue::RecoveryRequired | Issue::TrashRecoveryRequired => (ItemState::Attention, Some(ItemReason::Recovery)),
                Issue::Unsupported(_) => (ItemState::Attention, Some(ItemReason::Unsupported)),
                _ => (ItemState::Attention, Some(ItemReason::Failure)),
            }
        }
        else if !active { (ItemState::Unverified, Some(ItemReason::Observation)) }
        else if file.pending_operations.iter().any(|p| p.state == OperationState::Running) { (ItemState::Synchronizing, Some(ItemReason::Work)) }
        else if file.pending_operations.iter().any(|p| p.state == OperationState::Pending) { (ItemState::Waiting, Some(ItemReason::Work)) }
        else if !stable || file.observations.local_coverage != ObservationCoverage::Complete || file.observations.remote_coverage != ObservationCoverage::Complete || !matches!((file.observations.local_epoch, remote_epoch), (Some(l),Some(r)) if l >= epoch && r >= epoch) { (ItemState::Unverified, Some(ItemReason::Observation)) }
        else if confirmed(file) { (ItemState::Synchronized, None) }
        else if file.environment.projection_issue.is_some() { (ItemState::Attention, Some(ItemReason::Unsupported)) }
        else { (ItemState::Waiting, Some(ItemReason::Confirmation)) };
        let kind = match file.local.kind { Evidence::Known(kind) => Some(kind), _ => None };
        let availability = availability(&file.local, &file.remote, file.baseline.projection);
        ItemView { identity: file.identity.clone(), item, kind, availability, state, reason, subtree_state: None, inventory_revision: file.inventory_revision }
    }).collect::<Vec<_>>();
    aggregate_folders(&mut items);
    items
}

pub(crate) fn aggregate_folders(items: &mut [ItemView]) {
    // Each item raises the state of every ancestor once: O(items × depth), not
    // O(folders × items), which dominated large trees on every view update.
    let mut descendants: std::collections::HashMap<&std::path::Path, ItemState> =
        std::collections::HashMap::new();
    for child in items.iter() {
        let Some(path) = &child.item.local_path else {
            continue;
        };
        for ancestor in path.ancestors().skip(1) {
            descendants
                .entry(ancestor)
                .and_modify(|state| {
                    if rank(child.state) > rank(*state) {
                        *state = child.state;
                    }
                })
                .or_insert(child.state);
        }
    }
    let states: Vec<Option<ItemState>> = items
        .iter()
        .map(|item| {
            if item.kind != Some(FileKind::Directory) {
                return None;
            }
            let Some(path) = &item.item.local_path else {
                return Some(ItemState::Unverified);
            };
            let own = item.state;
            Some(match descendants.get(path.as_path()) {
                Some(state) if rank(*state) > rank(own) => *state,
                _ => own,
            })
        })
        .collect();
    for (item, state) in items.iter_mut().zip(states) {
        if state.is_some() {
            item.subtree_state = state;
        }
    }
}

#[cfg(test)]
mod availability_tests {
    use super::*;
    use crate::inventory::models::{LocalState, ProjectionKind, RemoteState};

    fn local() -> LocalState {
        LocalState {
            representation: crate::models::Evidence::Known(
                crate::placeholder::LocalRepresentation::Content,
            ),
            state: FileState::Present,
            path: Some("file.dsync".into()),
            name: Evidence::Known("file.dsync".into()),
            parent: Evidence::Known("".into()),
            kind: Evidence::Known(FileKind::Regular),
            identity: Evidence::NotCollected,
            size: Evidence::NotCollected,
            modified_at: Evidence::NotCollected,
            changed_at: Evidence::NotCollected,
            checksum: Evidence::NotCollected,
            capabilities: Evidence::NotCollected,
        }
    }
    fn remote() -> RemoteState {
        RemoteState {
            state: FileState::Present,
            id: Some(crate::models::RemoteId("remote".into())),
            name: Evidence::Known("file".into()),
            parents: Evidence::NotCollected,
            mime_type: Evidence::Known("application/pdf".into()),
            size: Evidence::NotCollected,
            checksum: Evidence::NotCollected,
            version: Evidence::NotCollected,
            modified_time: Evidence::NotCollected,
            trashed: Evidence::Known(false),
            capabilities: Evidence::NotCollected,
        }
    }

    #[test]
    fn references_do_not_claim_local_content_and_native_replicas_remain_local() {
        let mut remote = remote();
        remote.mime_type = Evidence::Known("application/vnd.google-apps.document".into());
        for projection in [
            ProjectionKind::NativeDocumentShortcut,
            ProjectionKind::RemoteOnlyShortcut,
        ] {
            assert_eq!(
                availability(&local(), &remote, Some(projection)),
                ContentAvailability::RemoteOnly
            );
        }
        assert_eq!(
            availability(&local(), &remote, Some(ProjectionKind::Native)),
            ContentAvailability::Local
        );
        // A nearby Workspace object does not establish an unassociated local reference.
        assert_eq!(
            availability(&local(), &remote, None),
            ContentAvailability::Local
        );
        remote.state = FileState::Unavailable;
        assert_eq!(
            availability(
                &local(),
                &remote,
                Some(ProjectionKind::NativeDocumentShortcut)
            ),
            ContentAvailability::Unknown
        );
    }

    #[test]
    fn missing_and_unavailable_local_evidence_are_distinct() {
        let mut local = local();
        let mut remote = remote();
        local.state = FileState::Absent;
        assert_eq!(
            availability(&local, &remote, None),
            ContentAvailability::RemoteOnly
        );
        local.state = FileState::Unavailable;
        assert_eq!(
            availability(&local, &remote, None),
            ContentAvailability::Unknown
        );
        local.state = FileState::Absent;
        remote.trashed = Evidence::Known(true);
        assert_eq!(
            availability(&local, &remote, None),
            ContentAvailability::Unknown
        );
        local.state = FileState::Present;
        assert_eq!(
            availability(&local, &remote, None),
            ContentAvailability::Local
        );
        local.kind = Evidence::Known(FileKind::Directory);
        assert_eq!(
            availability(&local, &remote, None),
            ContentAvailability::NotApplicable
        );
    }
}
