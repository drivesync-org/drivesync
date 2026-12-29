//! Pure convergence predicates shared by planning and execution verification.
use crate::{
    inventory::models::{Baseline, BaselineState, LocalState, RemoteState},
    models::*,
};

/// Whether `checksum` is the digest of `bytes` under its own supported algorithm.
pub(crate) fn digest_of(checksum: &Evidence<Checksum>, bytes: &[u8]) -> bool {
    matches!(checksum, Evidence::Known(checksum)
        if crate::providers::ContentStrategy::of(checksum)
            .is_some_and(|strategy| strategy.digest(bytes) == *checksum))
}

/// A managed directory slot can be revalidated after verified Portal admission.
/// This proves logical directory structure, never child content or native inode continuity.
pub(crate) fn portal_directory_slot(
    local: &LocalState,
    previous: &LocalState,
    remote: &RemoteState,
    old_remote: &RemoteState,
) -> bool {
    local.state == FileState::Present
        && previous.state == FileState::Present
        && local.kind == Evidence::Known(FileKind::Directory)
        && previous.kind == local.kind
        && local.path.is_some()
        && local.path == previous.path
        && matches!((&local.name, &previous.name), (Evidence::Known(a), Evidence::Known(b)) if a == b)
        && matches!((&local.parent, &previous.parent), (Evidence::Known(a), Evidence::Known(b)) if a == b)
        && remote.state == FileState::Present
        && crate::conflicts::remote_matches(remote, old_remote)
        && equivalent(local, remote)
}

/// Native references carry the account, root, item and remote IDs in canonical bytes.
/// A transient inode change must not discard this stronger, independently verified binding.
pub(crate) fn portal_reference_slot(
    local: &LocalState,
    remote: &RemoteState,
    baseline: &Baseline,
    identity: &FileIdentity,
) -> bool {
    let (Some(previous), Some(old_remote)) = (&baseline.local, &baseline.remote) else {
        return false;
    };
    previous.state == FileState::Present
        && previous.kind == Evidence::Known(FileKind::Regular)
        && local.path.is_some()
        && local.path == previous.path
        && local.name == previous.name
        && local.parent == previous.parent
        && local.representation == previous.representation
        && local.checksum == previous.checksum
        && local.size == previous.size
        && crate::projections::same_representation(remote, old_remote)
        && crate::projections::equivalent(local, remote)
        && matches!((&local.representation, &remote.mime_type),
            (Evidence::Known(crate::placeholder::LocalRepresentation::NativeReference(actual)), Evidence::Known(mime))
            if crate::providers::native::reference(identity, mime)
                .is_some_and(|expected| crate::placeholder::describes(actual, &expected, Some(baseline))))
}

/// Rebind an unchanged managed placeholder only within its persisted synchronized slot.
/// Callers require verified Portal admission and a complete, unique scope scan.
pub(crate) fn portal_placeholder_slot(
    local: &LocalState,
    remote: &RemoteState,
    baseline: &Baseline,
    identity: &FileIdentity,
) -> bool {
    let (Some(previous), Some(old_remote)) = (&baseline.local, &baseline.remote) else {
        return false;
    };
    previous.state == FileState::Present
        && local.path.is_some()
        && local.path == previous.path
        && local.name == previous.name
        && local.parent == previous.parent
        && local.representation == previous.representation
        && local.checksum == previous.checksum
        && local.size == previous.size
        && crate::conflicts::remote_matches(remote, old_remote)
        && equivalent(local, remote)
        && matches!(&local.representation,
            Evidence::Known(crate::placeholder::LocalRepresentation::Placeholder(descriptor))
            if crate::placeholder::for_item(identity, &descriptor.identity().provider_id)
                .is_some_and(|expected| crate::placeholder::describes(descriptor, &expected, Some(baseline))))
}

pub(crate) fn equivalent(local: &LocalState, remote: &RemoteState) -> bool {
    if local.state == FileState::Absent
        && remote.state == FileState::Absent
        && remote.trashed == Evidence::Known(true)
    {
        let mut present_local = local.clone();
        present_local.state = FileState::Present;
        let mut present_remote = remote.clone();
        present_remote.state = FileState::Present;
        present_remote.trashed = Evidence::Known(false);
        return equivalent(&present_local, &present_remote);
    }
    if crate::projections::workspace(remote) {
        return crate::projections::equivalent(local, remote);
    }
    if matches!(
        local.representation,
        Evidence::Known(crate::placeholder::LocalRepresentation::Placeholder(_))
    ) {
        return crate::placeholder::matches(local, remote)
            && matches!((&local.name, &remote.name), (Evidence::Known(a), Evidence::Known(b)) if a == &format!("{b}.dsync"));
    }
    if local.state != FileState::Present
        || remote.state != FileState::Present
        || remote.trashed != Evidence::Known(false)
        || !matches!(local.identity, Evidence::Known(_))
        || !matches!((&local.name,&remote.name),(Evidence::Known(a),Evidence::Known(b)) if a == b)
        || local.path.as_ref().is_none_or(|path| {
            path.is_absolute()
                || path
                    .file_name()
                    .and_then(|name| name.to_str())
                    .map(|name| Evidence::Known(name.to_owned()))
                    != Some(local.name.clone())
        })
    {
        return false;
    }
    match (&local.kind, &remote.mime_type) {
        (Evidence::Known(FileKind::Directory), Evidence::Known(mime))
            if crate::providers::kind(mime) == crate::providers::RemoteKind::Directory =>
        {
            true
        }
        (Evidence::Known(FileKind::Regular), Evidence::Known(mime))
            if crate::providers::kind(mime) == crate::providers::RemoteKind::Binary =>
        {
            matches!((&local.size,&remote.size),(Evidence::Known(a),Evidence::Known(b)) if a == b)
                && matches!((&local.checksum,&remote.checksum),(Evidence::Known(a),Evidence::Known(b)) if a == b && crate::providers::supported_checksum(a) && !a.value.is_empty())
        }
        _ => false,
    }
}

/// Trash comparison for an already bound incarnation. Directory timestamps describe
/// child-list changes, not file content. Callers must independently establish an empty,
/// protected tree and recheck it before effects; all identity/location fields remain exact.
/// A regular file restored from desktop trash can have a new ctime with the same
/// incarnation, mtime and verified digest. That metadata change is not a content edit.
pub(crate) fn trash_local_matches(current: &LocalState, previous: &LocalState) -> bool {
    let mut comparable = current.clone();
    if current.kind == Evidence::Known(FileKind::Directory) && current.kind == previous.kind {
        comparable.modified_at = previous.modified_at.clone();
        comparable.changed_at = previous.changed_at.clone();
    } else if current.kind == Evidence::Known(FileKind::Regular)
        && current.kind == previous.kind
        && matches!((&current.checksum, &previous.checksum), (Evidence::Known(a), Evidence::Known(b)) if a == b && crate::providers::supported_checksum(a) && !a.value.is_empty())
    {
        comparable.changed_at = previous.changed_at.clone();
    }
    crate::conflicts::local_matches(&comparable, previous)
}

/// The provider now describes as a document of its own an item that was confirmed as an ordinary
/// file. The same item can no longer be read or written as a file, only opened by reference.
pub(crate) fn became_document(remote: &RemoteState, baseline: &Baseline) -> bool {
    baseline.state == BaselineState::Synced
        && baseline.projection
            != Some(crate::inventory::models::ProjectionKind::NativeDocumentShortcut)
        && crate::projections::workspace(remote)
        && remote.state == FileState::Present
        && remote.trashed == Evidence::Known(false)
        && baseline.remote.as_ref().is_some_and(|old| {
            old.id == remote.id
                && matches!(&old.mime_type, Evidence::Known(mime)
                    if crate::providers::kind(mime) == crate::providers::RemoteKind::Binary)
        })
}

/// The remote item still is as it was confirmed. Its revision may advance, for example with its
/// folder. A provider without a digest of its own for some files leaves it out,
/// and the content of a file in the trash cannot be read to compute it: a digest that is missing
/// does not tell of a change.
pub(crate) fn confirmed_remote_matches(current: &RemoteState, confirmed: &RemoteState) -> bool {
    if !matches!((&current.version, &confirmed.version), (Evidence::Known(now), Evidence::Known(before))
        if crate::providers::valid_revision(*before)
            && !crate::providers::revision_order(*now, *before).is_lt())
    {
        return false;
    }
    let mut comparable = current.clone();
    comparable.version = confirmed.version.clone();
    if current.state == FileState::Absent
        && current.trashed == Evidence::Known(true)
        && !matches!(current.checksum, Evidence::Known(_))
    {
        comparable.checksum = confirmed.checksum.clone();
    }
    crate::conflicts::remote_matches(&comparable, confirmed)
}

/// Digest of a file that went to the provider's trash without one, as described in
/// [`confirmed_remote_matches`]. Deleting a file does not change when its content was modified, so
/// a file last modified before its synchronization was confirmed still has the content of then.
pub(crate) fn deleted_content(
    remote: &RemoteState,
    baseline: &Baseline,
) -> Option<Evidence<Checksum>> {
    let confirmed = baseline.remote.as_ref()?;
    (baseline.state == BaselineState::Synced
        && remote.state == FileState::Absent
        && remote.trashed == Evidence::Known(true)
        && !matches!(remote.checksum, Evidence::Known(_) | Evidence::NotApplicable)
        && confirmed.state == FileState::Present
        && matches!(confirmed.checksum, Evidence::Known(_))
        && confirmed.id == remote.id
        && confirmed.mime_type == remote.mime_type
        && matches!(remote.size, Evidence::Known(_))
        && confirmed.size == remote.size
        && matches!((&remote.modified_time, &baseline.confirmed_at), (Evidence::Known(modified), Some(at))
            if modified.unix_millis < at.unix_millis))
    .then(|| confirmed.checksum.clone())
}

/// An item both replicas had confirmed is now gone from both: the user removed it here and in the
/// provider. Nothing is left to propagate, whatever its last changes were. Callers establish that
/// both absences come from complete observations.
pub(crate) fn deleted_on_both_sides(
    local: &LocalState,
    remote: &RemoteState,
    baseline: &Baseline,
) -> bool {
    baseline.state == BaselineState::Synced
        && local.state == FileState::Absent
        && local.path.is_some()
        && remote.state == FileState::Absent
        && remote.trashed == Evidence::Known(true)
        && remote.id.is_some()
        && matches!((&baseline.local, &baseline.remote), (Some(old_local), Some(old_remote))
            if old_local.state == FileState::Present
                && old_remote.state == FileState::Present
                // Its last path may be a later one than the confirmed.
                && old_local.identity == local.identity
                && old_remote.id == remote.id)
}

/// The user put back, unchanged, a local file whose deletion both replicas had confirmed, while
/// the provider still keeps the same item in its trash.
pub(crate) fn returned_after_deletion(
    local: &LocalState,
    remote: &RemoteState,
    baseline_local: &LocalState,
    baseline_remote: &RemoteState,
) -> bool {
    if local.state != FileState::Present
        || baseline_local.state != FileState::Absent
        || [remote, baseline_remote]
            .into_iter()
            .any(|r| r.state != FileState::Absent || r.trashed != Evidence::Known(true))
        // Deleted on both sides while they still differed: neither is the other's copy.
        || !equivalent(baseline_local, baseline_remote)
    {
        return false;
    }
    let mut deleted = baseline_local.clone();
    deleted.state = FileState::Present;
    let [current, previous] = [remote, baseline_remote].map(|trashed| {
        let mut kept = trashed.clone();
        kept.state = FileState::Present;
        kept.trashed = Evidence::Known(false);
        kept
    });
    trash_local_matches(local, &deleted) && trash_source_matches(&current, &previous)
}

/// The remote item as it was named before it gave way in a trade of names. None if the name it
/// has is not the temporary one.
pub(crate) fn before_giving_way(
    current: &RemoteState,
    previous: &RemoteState,
) -> Option<RemoteState> {
    let (Evidence::Known(name), Evidence::Known(confirmed), Some(id)) =
        (&current.name, &previous.name, &current.id)
    else {
        return None;
    };
    (crate::projections::aside_name(confirmed, id).as_ref() == Some(name)).then(|| {
        let mut before = current.clone();
        before.name = previous.name.clone();
        before
    })
}

/// Later metadata-only revisions are safe only with the same proven native representation.
pub(crate) fn trash_source_matches(current: &RemoteState, previous: &RemoteState) -> bool {
    let before = before_giving_way(current, previous);
    let current = before.as_ref().unwrap_or(current);
    if matches!(current.version, Evidence::Known(version) if crate::providers::valid_revision(version))
        && current.state == FileState::Present
        && current.trashed == Evidence::Known(false)
        && crate::conflicts::remote_matches(current, previous)
    {
        return true;
    }
    if crate::evidence::unchanged_binary(current, previous) {
        return true;
    }
    if current.state != FileState::Present
        || previous.state != FileState::Present
        || current.trashed != Evidence::Known(false)
        || !matches!(&current.mime_type, Evidence::Known(mime) if crate::providers::kind(mime) == crate::providers::RemoteKind::Directory)
        || !matches!((&current.version,&previous.version),(Evidence::Known(a),Evidence::Known(b)) if !crate::providers::revision_order(*a,*b).is_lt() && crate::providers::valid_revision(*b))
    {
        return false;
    }
    let mut comparable = current.clone();
    comparable.version = previous.version.clone();
    crate::conflicts::remote_matches(&comparable, previous)
}

/// The deleted item `current`, seen as it was before, is still the one in `previous`. A document has
/// no content to compare, but its local reference has none to lose either, so a later revision of
/// the same document can return. This never allows removing one.
pub(crate) fn returnable_source_matches(current: &RemoteState, previous: &RemoteState) -> bool {
    if trash_source_matches(current, previous) {
        return true;
    }
    let mut comparable = current.clone();
    comparable.version = previous.version.clone();
    crate::projections::workspace(current)
        && matches!((&current.version, &previous.version), (Evidence::Known(now), Evidence::Known(before))
            if crate::providers::valid_revision(*before)
                && !crate::providers::revision_order(*now, *before).is_lt())
        && crate::conflicts::remote_matches(&comparable, previous)
}

/// Current binary content still matches the baseline; later metadata-only versions are allowed.
/// This is evidence for an already bound slot, never permission to associate new items.
pub(crate) fn unchanged_binary(current: &RemoteState, previous: &RemoteState) -> bool {
    unmodified_binary(current, previous)
        && current.name == previous.name
        && current.parents == previous.parents
}

/// As [`unchanged_binary`], for an item that may have been renamed or moved in the service.
pub(crate) fn unmodified_binary(current: &RemoteState, previous: &RemoteState) -> bool {
    current.id.is_some()
        && current.id == previous.id
        && current.state == FileState::Present
        && previous.state == FileState::Present
        && current.trashed == Evidence::Known(false)
        && current.mime_type == previous.mime_type
        && matches!(&current.mime_type,Evidence::Known(mime) if crate::providers::kind(mime) == crate::providers::RemoteKind::Binary)
        && matches!((&current.version,&previous.version),(Evidence::Known(now),Evidence::Known(before)) if !crate::providers::revision_order(*now,*before).is_lt())
        && matches!((&current.size,&previous.size),(Evidence::Known(now),Evidence::Known(before)) if now == before)
        && matches!((&current.checksum,&previous.checksum),(Evidence::Known(now),Evidence::Known(before)) if now == before && crate::providers::supported_checksum(now) && !now.value.is_empty())
}

/// Whether what is at the path of an absent item is certainly not that item: both births are known
/// and differ, or the item gave its file up to the one it replaced before it was deleted. Without
/// births, as in the document portal, another inode is enough: the item was confirmed as deleted.
pub(crate) fn another_incarnation(
    current: &Evidence<crate::models::LocalIdentity>,
    absent: &Evidence<crate::models::LocalIdentity>,
) -> bool {
    match (current, absent) {
        (Evidence::Known(now), Evidence::Known(old)) => {
            if now.birth_ns.is_some() && old.birth_ns.is_some() {
                now != old
            } else {
                (now.device_id, now.inode) != (old.device_id, old.inode)
            }
        }
        (Evidence::Known(_), Evidence::NotCollected) => true,
        _ => false,
    }
}

/// Whether a file that has the inode of an item is certainly another one. The document portal
/// tells no birth time, so there the inode alone follows a file that is renamed or moved, and a
/// later file may get the inode of a deleted one. That file is of another kind, or it has neither
/// the path, the name nor the content of the item. A folder is followed to another folder, since
/// its content says nothing about it.
pub(crate) fn recycled(now: &LocalState, old: &LocalState) -> bool {
    fn differ<T: PartialEq>(now: &Evidence<T>, old: &Evidence<T>) -> bool {
        matches!((now, old), (Evidence::Known(now), Evidence::Known(old)) if now != old)
    }
    let unborn = |state: &LocalState| matches!(&state.identity, Evidence::Known(identity) if identity.birth_ns.is_none());
    (unborn(now) || unborn(old))
        && now.path != old.path
        && (differ(&now.kind, &old.kind)
            || now.kind == Evidence::Known(FileKind::Regular)
                && differ(&now.name, &old.name)
                && (differ(&now.checksum, &old.checksum)
                    || differ(&now.representation, &old.representation)))
}
