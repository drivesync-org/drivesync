//! Undo a deletion, refused or already confirmed, without overwriting either replica or inventing
//! convergence.
use super::*;

/// The local file is back after its deletion was confirmed on both sides.
pub(super) fn returned(file: &File) -> bool {
    file.baseline.state == BaselineState::Synced
        && matches!((&file.baseline.local, &file.baseline.remote), (Some(local), Some(remote))
            if crate::evidence::returned_after_deletion(&file.local, &file.remote, local, remote))
}

/// Takes the same item out of the provider trash, once its parent is there to receive it.
pub(super) fn analyze_returned(
    file: &File,
    validation: Validation,
    changeset: Changeset,
) -> Decision {
    if complete(file) && parents_correspond(file) {
        return metadata_plan(
            file,
            &file.local,
            &file.remote,
            OperationAction::RestoreRemote,
            validation,
            changeset,
        );
    }
    decision(
        DecisionStatus::Defer,
        "A file put back after its deletion waits for complete replicas and its parent.",
        validation,
        changeset,
        vec![],
        ExecutionStatus::NotExecutable,
        vec![],
    )
    .with_cause(Reason::Parent)
}

pub(super) fn analyze(file: &File, validation: Validation, changeset: Changeset) -> Decision {
    if complete(file) && file.baseline.state == BaselineState::Synced {
        if let (Some(local), Some(remote)) = (&file.baseline.local, &file.baseline.remote) {
            if file.local.state == FileState::Absent
                && crate::evidence::trash_source_matches(&file.remote, remote)
            {
                let mut original_replica = file.clone();
                original_replica.environment.on_demand = file.baseline.projection
                    == Some(crate::inventory::models::ProjectionKind::RemoteOnlyShortcut);
                if let Some(plan) =
                    initial_remote_plan(&original_replica, validation.clone(), changeset.clone())
                {
                    return plan;
                }
            }
            if file.local.state == FileState::Present
                && file.remote.state == FileState::Absent
                && file.remote.trashed == Evidence::Known(true)
                && crate::evidence::trash_local_matches(&file.local, local)
                && parents_correspond(file)
            {
                let mut retained = file.remote.clone();
                retained.state = FileState::Present;
                retained.trashed = Evidence::Known(false);
                if crate::evidence::returnable_source_matches(&retained, remote) {
                    return metadata_plan(
                        file,
                        &file.local,
                        &file.remote,
                        OperationAction::RestoreRemote,
                        validation,
                        changeset,
                    );
                }
            }
        }
    }
    if complete(file) {
        let dimensions = conflicts::dimensions(file, &changeset);
        if !dimensions.is_empty() {
            return decision(
                DecisionStatus::Conflict,
                "Changed replicas require conflict review before deletion undo.",
                validation,
                changeset,
                vec![],
                ExecutionStatus::NotExecutable,
                vec![],
            )
            .with_dimensions(dimensions);
        }
    }
    decision(DecisionStatus::Defer, "Restoration waits for complete unchanged replicas, a free destination and restored parents.", validation, changeset, vec![], ExecutionStatus::NotExecutable, vec![]).with_cause(Reason::Parent)
}
