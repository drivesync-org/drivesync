//! Localized presentation of the public synchronization contract.
use drivesync_engine::{
    SynchronizationActivity, SynchronizationConfirmedAction, SynchronizationIssueKind,
    SynchronizationState, SynchronizationStatus, SynchronizationVerificationSource,
    SynchronizationWait,
};
use gettextrs::gettext;

/// Idle means this worker has no queued plan; it is never presented as whole-tree convergence.
pub(in crate::ui::dashboard) fn description(status: &SynchronizationStatus) -> String {
    if status.state == SynchronizationState::Stopped {
        return gettext("Synchronization stopped.");
    }
    if status.state == SynchronizationState::Running && status.issue.is_none() {
        let procedure = match status.activity {
            SynchronizationActivity::Scanning => gettext("Checking local files…"),
            SynchronizationActivity::ScanningRemote => gettext("Checking files on Drive…"),
            SynchronizationActivity::Observing => {
                gettext("Checking local files and Drive for changes…")
            }
            SynchronizationActivity::Recovering => {
                gettext("Checking what the interrupted operation changed.")
            }
            SynchronizationActivity::Analyzing => gettext("Analyzing changes…"),
            SynchronizationActivity::Uploading => gettext("Uploading…"),
            SynchronizationActivity::Downloading => gettext("Downloading…"),
            SynchronizationActivity::TrashingLocal | SynchronizationActivity::TrashingRemote => {
                gettext("Moving to trash…")
            }
            SynchronizationActivity::ProjectingWorkspace => {
                match status
                    .current_operation
                    .as_ref()
                    .and_then(|op| op.workspace_shortcut)
                {
                    Some(drivesync_engine::WorkspaceShortcutActivity::Create) => {
                        gettext("Creating Workspace shortcut…")
                    }
                    _ => gettext("Updating Workspace shortcut…"),
                }
            }
            SynchronizationActivity::CreatingDirectory => gettext("Creating folder…"),
            SynchronizationActivity::Renaming => gettext("Renaming…"),
            SynchronizationActivity::Moving => gettext("Moving…"),
            _ => gettext("Applying changes…"),
        };
        return procedure;
    }
    if let Some(issue) = &status.issue {
        return issue_description(
            issue,
            status.activity == SynchronizationActivity::Observing,
            status.verification,
        );
    }
    match status.state {
        SynchronizationState::Idle => gettext("No pending operations."),
        SynchronizationState::Failed => gettext("Synchronization failed."),
        _ if status.activity == SynchronizationActivity::Observing => {
            gettext("Waiting for file checks on the computer and Drive.")
        }
        _ => gettext("Waiting for file checks to finish."),
    }
}

pub(in crate::ui::dashboard) fn issue_description(
    issue: &drivesync_engine::SynchronizationIssue,
    observing: bool,
    verification: Option<drivesync_engine::SynchronizationVerification>,
) -> String {
    match issue.kind {
        SynchronizationIssueKind::Deferred => {
            gettext("DriveSync will check the files before applying changes.")
        }
        SynchronizationIssueKind::DeferredFor(reason) => match reason {
            SynchronizationWait::LocalObservation if observing && issue.retryable => {
                gettext("The computer scan did not finish. DriveSync will try again.")
            }
            SynchronizationWait::RemoteObservation if observing && issue.retryable => {
                gettext("The Drive scan did not finish. DriveSync will try again.")
            }
            SynchronizationWait::LocalObservation => {
                gettext("Waiting for a complete scan of the computer.")
            }
            SynchronizationWait::RemoteObservation => {
                gettext("Waiting for a complete scan on Drive.")
            }
            SynchronizationWait::OtherFolder => gettext(
                "This item is going to another folder of the account. DriveSync will finish when it is synchronized there.",
            ),
            SynchronizationWait::FreshObservations => verification_description(verification),
            SynchronizationWait::CompleteObservations => gettext(
                "Waiting for complete scans of the computer and Drive before applying changes.",
            ),
            SynchronizationWait::ItemVerification {
                source,
                confirmed_action,
            } => item_verification(source, confirmed_action),
        },
        SynchronizationIssueKind::Conflict => {
            gettext("Review the local and Drive versions to resolve the conflict.")
        }
        SynchronizationIssueKind::DeletionConfirmation => {
            gettext("Choose whether to keep the item or move it to the trash.")
        }
        SynchronizationIssueKind::DeletionDeclined => gettext("The file was kept at your request."),
        SynchronizationIssueKind::AdoptionRequired => {
            gettext("Confirm which copies match before DriveSync can sync this item.")
        }
        SynchronizationIssueKind::Unsupported(reason) => projection_message(reason),
        SynchronizationIssueKind::InvalidInput => {
            gettext("File information does not match. Check the files again before continuing.")
        }
        SynchronizationIssueKind::OperationFailed => gettext("A synchronization operation failed."),
        SynchronizationIssueKind::PreconditionFailed => {
            gettext("The item changed before it could be updated. DriveSync will check it again.")
        }
        SynchronizationIssueKind::RecoveryRequired => {
            gettext("DriveSync needs to check the result of the last change before continuing.")
        }
        SynchronizationIssueKind::TrashRefused => {
            gettext("DriveSync could not move the item to trash.")
        }
        SynchronizationIssueKind::TrashRecoveryRequired => {
            gettext("DriveSync needs to verify the result of the move to trash.")
        }
        SynchronizationIssueKind::WorkerFailed => {
            gettext("Synchronization could not continue. Stop and restart it before trying again.")
        }
    }
}

pub(in crate::ui::dashboard) fn verification_description(
    verification: Option<drivesync_engine::SynchronizationVerification>,
) -> String {
    use drivesync_engine::SynchronizationVerification as Verification;
    gettext(match verification {
        Some(Verification {
            local_read: true,
            remote_read: false,
        }) => "Computer scan complete. Checking Drive…",
        Some(Verification {
            local_read: false,
            remote_read: true,
        }) => "Drive scan complete. Checking the computer…",
        Some(Verification {
            local_read: true,
            remote_read: true,
        }) => "Scans complete. Checking the result of the last operation…",
        _ => "Checking the computer and Drive again after the last operation.",
    })
}

fn item_verification(
    source: SynchronizationVerificationSource,
    confirmed_action: Option<SynchronizationConfirmedAction>,
) -> String {
    use SynchronizationConfirmedAction as Action;
    use SynchronizationVerificationSource as Source;
    let verification = gettext(match source {
        Source::Local => "Waiting to check the copy on the computer.",
        Source::Remote => "Waiting to check the copy on Drive.",
        Source::Both => "Waiting to check the copies on the computer and on Drive.",
        Source::Unspecified => "Waiting to verify the item.",
    });
    let Some(action) = confirmed_action else {
        return verification;
    };
    let completed = gettext(match action {
        Action::Download => "Download confirmed.",
        Action::Upload => "Upload confirmed.",
        Action::CreateLocalDirectory => "Folder created on the computer.",
        Action::CreateRemoteDirectory => "Folder created on Drive.",
    });
    format!("{completed} {verification}")
}

fn projection_message(reason: Option<drivesync_engine::SynchronizationProjectionIssue>) -> String {
    use drivesync_engine::SynchronizationProjectionIssue::*;
    match reason {
        Some(SpecialLocalFile) => gettext("Symbolic links and special files are skipped."),
        Some(InvalidLocalName) => gettext("This local file name cannot be used for synchronization."),
        Some(InvalidRemoteName) => gettext("This Drive file name cannot be represented on this computer."),
        Some(DriveShortcut) => gettext("Drive shortcuts are skipped."),
        Some(UnsupportedDriveType) => gettext("This Google Drive file type cannot be synchronized."),
        Some(NameCollision) => gettext("DriveSync is resolving duplicate names automatically while preserving each file."),
        Some(OccupiedWorkspacePath) => gettext("An existing local file occupies the Google Workspace shortcut path."),
        Some(MissingRemoteContentEvidence) => gettext("Drive did not provide the information needed to verify a download. The local file was kept."),
        None => gettext("DriveSync cannot apply this change. Existing copies were kept."),
    }
}

#[cfg(test)]
mod tests;
