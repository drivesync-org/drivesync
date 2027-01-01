//! Read-only provider reconciliation by reserved ID, execution marker and current content evidence.
use super::super::recovery::{later, published_before_change};
use super::*;
use crate::inventory::models::RecoveryIssue;
impl GoogleOperator {
    /// An unchanged snapshot is not proof that a timed-out conditional write cannot
    /// still apply. Only this provider's original, known revision authorizes retry;
    /// the caller must retain the prepared execution identity and checkpoints.
    pub(super) fn pending_conditional_write(record: &RecoveryRecord) -> RecoveryAssessment {
        let conditional = matches!(&record.remote.version, Evidence::Known(version)
            if crate::providers::valid_revision(*version)
                && record.command.preconditions.as_ref().is_some_and(|p| p.observed_remote_version == Some(*version)));
        RecoveryAssessment::unknown(if conditional {
            RecoveryIssue::ConditionalWritePending
        } else {
            RecoveryIssue::RemoteInconclusive
        })
    }
    pub(super) async fn probe_recovery(
        &self,
        config: &OperatorConfig,
        record: &RecoveryRecord,
        fs: &Filesystem,
        session: &GoogleSession,
    ) -> RecoveryAssessment {
        if let Some(id) = &record.command.conflict_id {
            if record.conflict_archive.as_ref() != Some(id) {
                return RecoveryAssessment {
                    outcome: ExecutionEffect::NotApplied,
                    issue: Some(RecoveryIssue::NotDispatched),
                    effect: None,
                };
            }
            if !fs.conflict_archived(id).unwrap_or(false) {
                return RecoveryAssessment::unknown(RecoveryIssue::DestinationChanged);
            }
        }
        if matches!(
            record.command.action,
            OperationAction::TrashRemote | OperationAction::RemoveLocal
        ) {
            return self.recover_trash(config, record, fs, session).await;
        }
        if record.command.action == OperationAction::Materialize
            && fs.check(&record.local).is_ok()
            && Filesystem::materialization_target(&record.command)
                .is_ok_and(|path| fs.check_absent(&path).is_ok())
        {
            return RecoveryAssessment {
                outcome: ExecutionEffect::NotApplied,
                issue: Some(RecoveryIssue::NotDispatched),
                effect: None,
            };
        }
        if Filesystem::unpublished(record) {
            return RecoveryAssessment {
                outcome: ExecutionEffect::NotApplied,
                issue: Some(RecoveryIssue::NotDispatched),
                effect: None,
            };
        }
        match record.command.action {
            OperationAction::RestoreRemote => {
                return Box::pin(self.recover_restoration(config, record, fs, session)).await;
            }
            OperationAction::RenameLocal
            | OperationAction::MoveLocal
            | OperationAction::RenameRemote
            | OperationAction::MoveRemote => {
                let Some(ancestors) = &record.remote_ancestry else {
                    return RecoveryAssessment {
                        outcome: ExecutionEffect::NotApplied,
                        issue: Some(RecoveryIssue::NotDispatched),
                        effect: None,
                    };
                };
                let local_action = matches!(
                    record.command.action,
                    OperationAction::RenameLocal | OperationAction::MoveLocal
                );
                let not_applied = || RecoveryAssessment {
                    outcome: ExecutionEffect::NotApplied,
                    issue: Some(RecoveryIssue::NotDispatched),
                    effect: None,
                };
                // What did not move here is decided again, whatever the service holds by now.
                if local_action && matches!(fs.moved(record), Ok(None)) {
                    return not_applied();
                }
                if self.check_ancestry(session, ancestors).await.is_err() {
                    return RecoveryAssessment::unknown(RecoveryIssue::ParentChanged);
                }
                let Some(id) = record.command.remote_id.as_ref() else {
                    return RecoveryAssessment::unknown(RecoveryIssue::MissingCommand);
                };
                if self
                    .within(session, id, &config.remote_root_id)
                    .await
                    .is_err()
                {
                    return RecoveryAssessment::unknown(RecoveryIssue::RemoteInconclusive);
                }
                let snapshot = match self.snapshot(session, id).await {
                    Ok(v) => v,
                    Err(_) => {
                        return RecoveryAssessment::unknown(RecoveryIssue::RemoteInconclusive)
                    }
                };
                let remote = normalize(&snapshot.file);
                let remote_only = record.command.action == OperationAction::RenameRemote
                    && record.command.local_path.is_none()
                    && record.local.path.is_none()
                    && record.local.state != FileState::Present
                    && record
                        .command
                        .preconditions
                        .as_ref()
                        .is_some_and(|pre| pre.local_unchanged == Evidence::NotApplicable);
                let local = if local_action {
                    if !(crate::projections::same_representation(&remote, &record.remote)
                        || crate::conflicts::remote_matches(&remote, &record.remote))
                    {
                        if later(&remote, &record.remote) {
                            return published_before_change(
                                record,
                                fs.moved(record).ok().flatten(),
                            );
                        }
                        return RecoveryAssessment::unknown(RecoveryIssue::SourceChanged);
                    }
                    match fs.moved(record) {
                        Ok(Some(local)) => local,
                        Ok(None) => return not_applied(),
                        Err(_) => {
                            return RecoveryAssessment::unknown(RecoveryIssue::DestinationChanged)
                        }
                    }
                } else {
                    let mut expected = record.remote.clone();
                    if record.command.action == OperationAction::RenameRemote {
                        expected.name =
                            Evidence::Known(record.command.name.clone().unwrap_or_default());
                    } else {
                        expected.parents =
                            Evidence::Known(record.command.parent_id.iter().cloned().collect());
                    }
                    if remote.version == record.remote.version
                        && remote.name == record.remote.name
                        && remote.parents == record.remote.parents
                        && remote.checksum == record.remote.checksum
                    {
                        // The old HTTP request may still be running. Google can
                        // fence it by executing this same intent under its original
                        // If-Match revision: at most one such mutation can succeed.
                        // Only the place the item still has here is worth asking for again.
                        return if remote_only || fs.check(&record.local).is_ok() {
                            Self::pending_conditional_write(record)
                        } else {
                            not_applied()
                        };
                    }
                    if !later(&remote, &record.remote) {
                        return RecoveryAssessment::unknown(RecoveryIssue::DestinationChanged);
                    }
                    let landed = snapshot
                        .file
                        .app_properties
                        .as_ref()
                        .and_then(|p| p.get("drivesyncExecution"))
                        == Some(&record.execution_id.0);
                    if !landed
                        || remote.name != expected.name
                        || remote.parents != expected.parents
                        || remote.checksum != expected.checksum
                        || remote.size != expected.size
                        || remote.mime_type != expected.mime_type
                        || remote.trashed != expected.trashed
                    {
                        // Another change followed this one, or came first, and then the conditional
                        // request can no longer apply: current evidence decides what is left.
                        let sent = (landed && !remote_only)
                            .then(|| before_change(record, expected, &remote))
                            .flatten()
                            .filter(|sent| later(sent, &record.remote));
                        return match sent {
                            Some(sent) => RecoveryAssessment {
                                outcome: ExecutionEffect::Applied,
                                issue: None,
                                effect: Some(AppliedEffect {
                                    local: Some(
                                        fs.sent_source(record.command.action, &record.local),
                                    ),
                                    remote: Some(sent),
                                    remote_id: Some(id.clone()),
                                    verified: true,
                                }),
                            },
                            None => not_applied(),
                        };
                    }
                    if remote_only {
                        record.local.clone()
                    } else {
                        fs.sent_source(record.command.action, &record.local)
                    }
                };
                if self
                    .snapshot(session, id)
                    .await
                    .map(|v| normalize(&v.file).version)
                    .ok()
                    != Some(remote.version.clone())
                {
                    return RecoveryAssessment::unknown(RecoveryIssue::SourceChanged);
                }
                if self.check_ancestry(session, ancestors).await.is_err() {
                    return RecoveryAssessment::unknown(RecoveryIssue::ParentChanged);
                }
                if local_action
                    && !matches!(fs.moved(record), Ok(Some(current)) if current == local)
                {
                    return RecoveryAssessment::unknown(RecoveryIssue::SourceChanged);
                }
                RecoveryAssessment {
                    outcome: ExecutionEffect::Applied,
                    issue: None,
                    effect: Some(AppliedEffect {
                        local: (!remote_only).then_some(local),
                        remote: Some(remote),
                        remote_id: Some(id.clone()),
                        verified: true,
                    }),
                }
            }
            OperationAction::CreateLocalDirectory
            | OperationAction::CreateLocalShortcut
            | OperationAction::CreatePlaceholder
            | OperationAction::Materialize
            | OperationAction::Download
            | OperationAction::UpdateLocalContent => {
                let Some(id) = record.command.remote_id.as_ref() else {
                    return RecoveryAssessment::unknown(RecoveryIssue::MissingCommand);
                };
                if self
                    .within(session, id, &config.remote_root_id)
                    .await
                    .is_err()
                {
                    return RecoveryAssessment::unknown(RecoveryIssue::RemoteInconclusive);
                }
                let remote = match if record.command.action == OperationAction::CreatePlaceholder {
                    self.snapshot_metadata(session, id).await
                } else {
                    self.snapshot(session, id).await
                } {
                    Ok(snapshot) => normalize(&snapshot.file),
                    Err(_) => {
                        return RecoveryAssessment::unknown(RecoveryIssue::RemoteInconclusive)
                    }
                };
                if (matches!(record.command.action, OperationAction::CreateLocalShortcut)
                    && !crate::projections::same_representation(&remote, &record.remote))
                    || !matches!(remote.version, Evidence::Known(_))
                    || (!matches!(record.command.action, OperationAction::CreateLocalShortcut)
                        && record.command.action != OperationAction::UpdateLocalContent
                        && remote.version != record.remote.version)
                    || (record.command.action == OperationAction::UpdateLocalContent
                        && !crate::evidence::unchanged_binary(&remote, &record.remote))
                    || remote.name != record.remote.name
                    || remote.parents != record.remote.parents
                    || remote.trashed != Evidence::Known(false)
                    || (matches!(
                        record.command.action,
                        OperationAction::Download | OperationAction::UpdateLocalContent
                    ) && (remote.checksum != record.remote.checksum
                        || remote.size != record.remote.size))
                    || (!matches!(record.command.action, OperationAction::CreateLocalShortcut)
                        && remote.mime_type != record.remote.mime_type)
                {
                    if later(&remote, &record.remote) {
                        let found = if record.command.action == OperationAction::Materialize {
                            fs.materialized(record)
                        } else {
                            fs.published(record)
                        };
                        return published_before_change(record, found.ok().flatten());
                    }
                    return RecoveryAssessment::unknown(RecoveryIssue::SourceChanged);
                }
                if record.command.action == OperationAction::UpdateLocalContent
                    && record.stage_identity.is_none()
                    && fs.check(&record.local).is_ok()
                {
                    return RecoveryAssessment {
                        outcome: ExecutionEffect::NotApplied,
                        issue: Some(RecoveryIssue::NotDispatched),
                        effect: None,
                    };
                }
                if crate::projections::workspace(&remote)
                    && self
                        .projection_destination(config, session, &remote, false)
                        .await
                        .is_err()
                {
                    return RecoveryAssessment::unknown(RecoveryIssue::DestinationChanged);
                }
                match if record.command.action == OperationAction::Materialize {
                    fs.materialized(record)
                } else {
                    fs.published(record)
                } {
                    Ok(None) => RecoveryAssessment {
                        outcome: ExecutionEffect::NotApplied,
                        issue: Some(RecoveryIssue::NotDispatched),
                        effect: None,
                    },
                    Ok(Some(local)) if crate::evidence::equivalent(&local, &remote) => {
                        let after =
                            match if record.command.action == OperationAction::CreatePlaceholder {
                                self.snapshot_metadata(session, id).await
                            } else {
                                self.snapshot(session, id).await
                            } {
                                Ok(after) => after,
                                Err(_) => {
                                    return RecoveryAssessment::unknown(
                                        RecoveryIssue::RemoteInconclusive,
                                    )
                                }
                            };
                        if normalize(&after.file).version != remote.version {
                            return RecoveryAssessment::unknown(RecoveryIssue::SourceChanged);
                        }
                        let local = match if record.command.action == OperationAction::Materialize {
                            fs.materialized(record)
                        } else {
                            fs.published(record)
                        } {
                            Ok(Some(local)) if crate::evidence::equivalent(&local, &remote) => {
                                local
                            }
                            _ => {
                                return RecoveryAssessment::unknown(
                                    RecoveryIssue::DestinationChanged,
                                )
                            }
                        };
                        RecoveryAssessment {
                            outcome: ExecutionEffect::Applied,
                            issue: None,
                            effect: Some(AppliedEffect {
                                local: Some(local),
                                remote: Some(remote),
                                remote_id: Some(id.clone()),
                                verified: true,
                            }),
                        }
                    }
                    _ => RecoveryAssessment::unknown(RecoveryIssue::DestinationChanged),
                }
            }
            OperationAction::UpdateRemoteContent => {
                Box::pin(self.recover_replacement(config, record, fs, session)).await
            }
            OperationAction::CreateRemoteDirectory | OperationAction::Upload => {
                let Some(id) = record
                    .reserved_remote_id
                    .as_ref()
                    .or(record.command.remote_id.as_ref())
                else {
                    return RecoveryAssessment::unknown(RecoveryIssue::MissingCommand);
                };
                let not_applied = || RecoveryAssessment {
                    outcome: ExecutionEffect::NotApplied,
                    issue: Some(RecoveryIssue::NotDispatched),
                    effect: None,
                };
                if let Ok(snapshot) = self.snapshot(session, id).await {
                    let file = &snapshot.file;
                    let remote = normalize(file);
                    let marker = file
                        .app_properties
                        .as_ref()
                        .and_then(|values| values.get("drivesyncExecution"));
                    if marker == Some(&record.execution_id.0)
                        && file.name == record.command.name
                        && remote.parents
                            == Evidence::Known(record.command.parent_id.iter().cloned().collect())
                        && matches!(remote.version,Evidence::Known(version) if version > 0)
                        && crate::evidence::equivalent(&record.local, &remote)
                        && self
                            .within(session, id, &config.remote_root_id)
                            .await
                            .is_ok()
                    {
                        if let Ok(after) = self.snapshot(session, id).await {
                            if normalize(&after.file).version == remote.version {
                                let local = fs.sent_source(record.command.action, &record.local);
                                return RecoveryAssessment {
                                    outcome: ExecutionEffect::Applied,
                                    issue: None,
                                    effect: Some(AppliedEffect {
                                        local: Some(local),
                                        remote: Some(remote),
                                        remote_id: Some(id.clone()),
                                        verified: true,
                                    }),
                                };
                            }
                        }
                    }
                    if marker == Some(&record.execution_id.0) {
                        let intended = RemoteState {
                            state: FileState::Present,
                            trashed: Evidence::Known(false),
                            name: Evidence::Known(record.command.name.clone().unwrap_or_default()),
                            parents: Evidence::Known(
                                record.command.parent_id.iter().cloned().collect(),
                            ),
                            size: record.local.size.clone(),
                            checksum: record.local.checksum.clone(),
                            ..remote.clone()
                        };
                        if let Some(sent) = before_change(record, intended, &remote) {
                            return RecoveryAssessment {
                                outcome: ExecutionEffect::Applied,
                                issue: None,
                                effect: Some(AppliedEffect {
                                    local: Some(
                                        fs.sent_source(record.command.action, &record.local),
                                    ),
                                    remote: Some(sent),
                                    remote_id: Some(id.clone()),
                                    verified: true,
                                }),
                            };
                        }
                    }
                }
                // An item that was edited, moved or deleted here since leaves nothing to resume.
                let resumable = fs
                    .check_remote_source(record.command.action, &record.local)
                    .is_ok();
                // Content is sent only after its session is recorded, so nothing was sent.
                if !resumable
                    && record.command.action == OperationAction::Upload
                    && record.transfer.is_none()
                {
                    return not_applied();
                }
                if let Some(transfer) = &record.transfer {
                    if transfer.total_bytes
                        != match record.local.size {
                            Evidence::Known(size) => size,
                            _ => return RecoveryAssessment::unknown(RecoveryIssue::SourceChanged),
                        }
                    {
                        return RecoveryAssessment::unknown(RecoveryIssue::SourceChanged);
                    }
                    let upload = GoogleUploadSession {
                        session_uri: transfer.session_uri.clone(),
                        total_bytes: Some(transfer.total_bytes),
                    };
                    match activity::request(
                        Phase::Resume,
                        self.client.query_upload_progress(session, &upload),
                    )
                    .await
                    {
                        Ok(GoogleUploadProgress::Incomplete { .. }) if !resumable => {
                            return not_applied()
                        }
                        Err(error)
                            if error.kind == GoogleApiError::ExpiredUploadSession && !resumable =>
                        {
                            return not_applied()
                        }
                        Ok(GoogleUploadProgress::Incomplete { .. }) => {
                            return RecoveryAssessment::unknown(RecoveryIssue::TransferIncomplete)
                        }
                        Err(error) if error.kind == GoogleApiError::ExpiredUploadSession => {
                            return RecoveryAssessment::unknown(RecoveryIssue::TransferExpired)
                        }
                        _ => {}
                    }
                }
                if record.transfer.is_none() && record.reserved_remote_id.is_some() {
                    // A 404 is absence OR lost access, never proof of NotApplied. It only
                    // admits an initial-create continuation under the same reserved ID;
                    // that identity, source checks and destination checks prevent duplicates
                    // and overwrites even if an older unrecorded session still exists.
                    let probe = activity::request(
                        Phase::ReadMetadata,
                        self.client.files_get_snapshot(
                            session,
                            &FileId(id.0.clone()),
                            FileGetOptions {
                                fields: Some(FieldMask("id".into())),
                                supports_all_drives: Some(true),
                                ..Default::default()
                            },
                        ),
                    )
                    .await;
                    if matches!(probe, Err(error) if error.kind == GoogleApiError::NotFoundOrInaccessible)
                    {
                        return RecoveryAssessment::unknown(
                            if record.command.action == OperationAction::Upload {
                                RecoveryIssue::TransferIncomplete
                            } else {
                                RecoveryIssue::ConditionalWritePending
                            },
                        );
                    }
                }
                RecoveryAssessment::unknown(RecoveryIssue::RemoteInconclusive)
            }
            _ => RecoveryAssessment::unknown(RecoveryIssue::UnsupportedAction),
        }
    }

    /// Decides whether an interrupted content replacement reached the service.
    ///
    /// The session of a replacement is never resumed: a new plan takes current evidence and
    /// writes under a fresh precondition. Every part of the old session carries the entity tag
    /// it started with, so a request still in transit can only change a remote file that no
    /// later write has changed, and is then observed like any other remote change.
    async fn recover_replacement(
        &self,
        config: &OperatorConfig,
        record: &RecoveryRecord,
        fs: &Filesystem,
        session: &GoogleSession,
    ) -> RecoveryAssessment {
        let unknown = RecoveryAssessment::unknown;
        let not_applied = || RecoveryAssessment {
            outcome: ExecutionEffect::NotApplied,
            issue: Some(RecoveryIssue::NotDispatched),
            effect: None,
        };
        let Some(id) = &record.command.remote_id else {
            return unknown(RecoveryIssue::MissingCommand);
        };
        let Ok(snapshot) = self.snapshot(session, id).await else {
            return unknown(RecoveryIssue::RemoteInconclusive);
        };
        let remote = normalize(&snapshot.file);
        let (Evidence::Known(after), Evidence::Known(before)) =
            (&remote.version, &record.remote.version)
        else {
            return unknown(RecoveryIssue::RemoteInconclusive);
        };
        if after < before {
            return unknown(RecoveryIssue::RemoteInconclusive);
        }
        if after == before {
            let Some(transfer) = &record.transfer else {
                return not_applied();
            };
            let upload = GoogleUploadSession {
                session_uri: transfer.session_uri.clone(),
                total_bytes: Some(transfer.total_bytes),
            };
            let progress = activity::request(
                Phase::Resume,
                self.client.query_upload_progress(session, &upload),
            )
            .await;
            return match progress {
                Ok(GoogleUploadProgress::Incomplete { .. }) => not_applied(),
                Err(error) if error.kind == GoogleApiError::ExpiredUploadSession => not_applied(),
                // A finished session shows its new revision in a later read.
                _ => unknown(RecoveryIssue::RemoteInconclusive),
            };
        }
        let marker = snapshot
            .file
            .app_properties
            .as_ref()
            .and_then(|values| values.get("drivesyncExecution"));
        // The file may have been edited here since. What the service holds is still the content
        // recorded for this execution, and the edit is then a change after it.
        if marker != Some(&record.execution_id.0)
            || remote.name != record.remote.name
            || remote.parents != record.remote.parents
            || !crate::evidence::equivalent(&record.local, &remote)
        {
            // Another change came first, or followed. Current evidence decides what is left to do.
            return not_applied();
        }
        if self
            .within(session, id, &config.remote_root_id)
            .await
            .is_err()
        {
            return unknown(RecoveryIssue::RemoteInconclusive);
        }
        match self.snapshot(session, id).await {
            Ok(settled) if normalize(&settled.file).version == remote.version => {}
            _ => return unknown(RecoveryIssue::RemoteInconclusive),
        }
        let local = fs
            .reconcile_source(&record.local)
            .unwrap_or_else(|_| record.local.clone());
        RecoveryAssessment {
            outcome: ExecutionEffect::Applied,
            issue: None,
            effect: Some(AppliedEffect {
                local: Some(local),
                remote: Some(remote),
                remote_id: Some(id.clone()),
                verified: true,
            }),
        }
    }
}

/// The item as this operation left it, when it was renamed, moved, edited or deleted in Google
/// Drive since. Only this operation has its marker, and any later change has a newer version, so
/// `current` is then observed like any other remote change.
fn before_change(
    record: &RecoveryRecord,
    intended: RemoteState,
    current: &RemoteState,
) -> Option<RemoteState> {
    let Evidence::Known(version) = current.version else {
        return None;
    };
    let sent = RemoteState {
        version: Evidence::Known(version.checked_sub(1).filter(|version| *version > 0)?),
        ..intended
    };
    crate::evidence::equivalent(&record.local, &sent).then_some(sent)
}
