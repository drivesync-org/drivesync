//! Decides what an interrupted operation did, from current evidence only.
//!
//! Without a marker on the item, three facts make the answer safe. A creation cannot happen
//! twice, because the name is taken by the first. A content replacement is conditional on
//! the replaced state, so an old request and its repetition cannot both succeed. Any other
//! change ends in exactly the state this operation intended, whoever sent the request.
use super::super::recovery::{later, published_before_change};
use super::*;

fn applied(
    local: Option<crate::inventory::models::LocalState>,
    remote: RemoteState,
) -> RecoveryAssessment {
    RecoveryAssessment {
        outcome: ExecutionEffect::Applied,
        issue: None,
        effect: Some(AppliedEffect {
            local,
            remote_id: remote.id.clone(),
            remote: Some(remote),
            verified: true,
        }),
    }
}

fn not_applied() -> RecoveryAssessment {
    RecoveryAssessment {
        outcome: ExecutionEffect::NotApplied,
        issue: Some(RecoveryIssue::NotDispatched),
        effect: None,
    }
}

use RecoveryAssessment as Answer;

/// An early `Err` is the answer itself, not a failure.
type Found<T> = Result<T, Box<RecoveryAssessment>>;

fn unknown(issue: RecoveryIssue) -> Box<RecoveryAssessment> {
    Box::new(Answer::unknown(issue))
}

fn or<T, E>(result: Result<T, E>, issue: RecoveryIssue) -> Found<T> {
    result.map_err(|_| unknown(issue))
}

/// The intended change may still be applied by the interrupted request. Repeating it under
/// the recorded revision is safe, because the change is the same.
fn pending(record: &RecoveryRecord) -> RecoveryAssessment {
    let conditional = matches!(&record.remote.version, Evidence::Known(version)
        if crate::providers::valid_revision(*version)
            && record.command.preconditions.as_ref()
                .is_some_and(|pre| pre.observed_remote_version == Some(*version)));
    Answer::unknown(if conditional {
        RecoveryIssue::ConditionalWritePending
    } else {
        RecoveryIssue::RemoteInconclusive
    })
}

impl Operation<'_> {
    pub(super) async fn assess(&self, record: &RecoveryRecord) -> RecoveryAssessment {
        if let Some(id) = &record.command.conflict_id {
            if record.conflict_archive.as_ref() != Some(id) {
                return not_applied();
            }
            if !self.fs.conflict_archived(id).unwrap_or(false) {
                return Answer::unknown(RecoveryIssue::DestinationChanged);
            }
        }
        let result = match record.command.action {
            OperationAction::TrashRemote | OperationAction::RemoveLocal => {
                Box::pin(self.assess_removal(record)).await
            }
            OperationAction::RestoreRemote => Box::pin(self.assess_restoration(record)).await,
            OperationAction::RenameRemote | OperationAction::MoveRemote => {
                Box::pin(self.assess_relocation(record)).await
            }
            OperationAction::RenameLocal
            | OperationAction::MoveLocal
            | OperationAction::CreateLocalDirectory
            | OperationAction::CreateLocalShortcut
            | OperationAction::CreatePlaceholder
            | OperationAction::Materialize
            | OperationAction::Download
            | OperationAction::UpdateLocalContent => {
                Box::pin(self.assess_local_effect(record)).await
            }
            OperationAction::CreateRemoteDirectory | OperationAction::Upload => {
                Box::pin(self.assess_creation(record)).await
            }
            OperationAction::UpdateRemoteContent => Box::pin(self.assess_replacement(record)).await,
            _ => Err(unknown(RecoveryIssue::UnsupportedAction)),
        };
        result.unwrap_or_else(|assessment| *assessment)
    }

    /// The recorded item as it is now, still inside the scope.
    async fn recorded(&self, record: &RecoveryRecord) -> Found<RemoteState> {
        let id = record
            .command
            .remote_id
            .as_ref()
            .ok_or_else(|| unknown(RecoveryIssue::MissingCommand))?;
        let (current, _) = or(
            self.within(
                id,
                Some(&record.remote),
                or(
                    removed_from(&record.command, &record.remote),
                    RecoveryIssue::MissingCommand,
                )?,
            )
            .await,
            RecoveryIssue::RemoteInconclusive,
        )?;
        Ok(current.state)
    }

    /// Confirms that nothing moved since `remote` was read.
    async fn settled(&self, record: &RecoveryRecord, remote: &RemoteState) -> Found<()> {
        if self.recorded(record).await?.version != remote.version {
            return Err(unknown(RecoveryIssue::SourceChanged));
        }
        if let Some(ancestors) = &record.remote_ancestry {
            or(
                self.check_ancestry(ancestors).await,
                RecoveryIssue::ParentChanged,
            )?;
        }
        Ok(())
    }

    async fn dispatched(&self, record: &RecoveryRecord) -> Found<()> {
        let Some(ancestors) = &record.remote_ancestry else {
            return Err(Box::new(not_applied()));
        };
        or(
            self.check_ancestry(ancestors).await,
            RecoveryIssue::ParentChanged,
        )
    }

    async fn assess_relocation(&self, record: &RecoveryRecord) -> Found<RecoveryAssessment> {
        self.dispatched(record).await?;
        let remote = self.recorded(record).await?;
        let remote_only = record.command.local_path.is_none()
            && record.local.path.is_none()
            && record.local.state != FileState::Present
            && record
                .command
                .preconditions
                .as_ref()
                .is_some_and(|pre| pre.local_unchanged == Evidence::NotApplicable);
        if crate::conflicts::remote_matches(&remote, &record.remote) {
            // Only the place the item still has here is worth asking for again.
            return Ok(if remote_only || self.fs.check(&record.local).is_ok() {
                pending(record)
            } else {
                not_applied()
            });
        }
        let mut expected = RemoteState {
            version: remote.version.clone(),
            ..record.remote.clone()
        };
        if record.command.action == OperationAction::RenameRemote {
            expected.name = Evidence::Known(record.command.name.clone().unwrap_or_default());
        } else {
            expected.parents = Evidence::Known(record.command.parent_id.iter().cloned().collect());
        }
        if !later(&remote, &record.remote) {
            return Err(unknown(RecoveryIssue::DestinationChanged));
        }
        if !crate::conflicts::remote_matches(&remote, &expected) {
            // Another change came first, or followed. Current evidence decides what is left.
            return Ok(not_applied());
        }
        self.settled(record, &remote).await?;
        let local =
            (!remote_only).then(|| self.fs.sent_source(record.command.action, &record.local));
        Ok(applied(local, remote))
    }

    async fn assess_local_effect(&self, record: &RecoveryRecord) -> Found<RecoveryAssessment> {
        let action = record.command.action;
        let moves = matches!(
            action,
            OperationAction::RenameLocal | OperationAction::MoveLocal
        );
        if moves {
            self.dispatched(record).await?;
        }
        if action == OperationAction::Materialize
            && self.fs.check(&record.local).is_ok()
            && Filesystem::materialization_target(&record.command)
                .is_ok_and(|path| self.fs.check_absent(&path).is_ok())
        {
            return Ok(not_applied());
        }
        if Filesystem::unpublished(record) || moves && matches!(self.fs.moved(record), Ok(None)) {
            return Ok(not_applied());
        }
        let remote = self.recorded(record).await?;
        if action == OperationAction::UpdateLocalContent
            && crate::projections::workspace(&record.remote)
        {
            let trashed = match &record.local_trash {
                Some(_) => self.fs.trashed(record),
                None => Ok(None),
            };
            return match trashed {
                Ok(Some(absent)) => Ok(applied(Some(absent), remote)),
                Ok(None) => Ok(not_applied()),
                Err(_) => Err(unknown(RecoveryIssue::DestinationChanged)),
            };
        }
        let same = if action == OperationAction::UpdateLocalContent {
            crate::evidence::unchanged_binary(&remote, &record.remote)
        } else {
            crate::conflicts::remote_matches(&remote, &record.remote)
        };
        let found = || {
            if moves {
                self.fs.moved(record)
            } else if action == OperationAction::Materialize {
                self.fs.materialized(record)
            } else {
                self.fs.published(record)
            }
        };
        if !same {
            return if later(&remote, &record.remote) {
                Ok(published_before_change(record, found().ok().flatten()))
            } else {
                Err(unknown(RecoveryIssue::SourceChanged))
            };
        }
        let find = || match found() {
            Ok(None) => Err(Box::new(not_applied())),
            Ok(Some(local)) if moves || crate::evidence::equivalent(&local, &remote) => Ok(local),
            _ => Err(unknown(RecoveryIssue::DestinationChanged)),
        };
        let local = find()?;
        self.settled(record, &remote).await?;
        if !find().is_ok_and(|current| current == local) {
            return Err(unknown(RecoveryIssue::DestinationChanged));
        }
        Ok(applied(Some(local), remote))
    }

    async fn assess_removal(&self, record: &RecoveryRecord) -> Found<RecoveryAssessment> {
        self.dispatched(record).await?;
        or(self.scope_folder().await, RecoveryIssue::RootChanged)?;
        let changed = || unknown(RecoveryIssue::SourceChanged);
        let remote = self.recorded(record).await?;
        let absent = || {
            self.fs.confirm_deleted_source(
                &record.local,
                &self.config.sync_root_id,
                &self.config.provider_id,
            )
        };
        let local = if record.command.action == OperationAction::TrashRemote {
            if crate::conflicts::remote_matches(&remote, &record.remote) {
                return Ok(if absent().is_ok() {
                    pending(record)
                } else {
                    not_applied()
                });
            }
            // A local item that came back since is a change after this deletion.
            if !checks::deleted_from(&remote, &record.remote) {
                return Err(changed());
            }
            record.local.clone()
        } else {
            if !crate::conflicts::remote_matches(&remote, &record.remote) {
                return Err(changed());
            }
            if record.local_trash.is_none() {
                return if self.fs.check(&record.local).is_ok() {
                    Ok(not_applied())
                } else {
                    Err(changed())
                };
            }
            match self.fs.trashed(record) {
                Ok(Some(local)) => local,
                Ok(None) => return Ok(not_applied()),
                Err(_) => return Err(unknown(RecoveryIssue::DestinationChanged)),
            }
        };
        self.settled(record, &remote).await?;
        or(self.scope_folder().await, RecoveryIssue::RootChanged)?;
        if record.command.action == OperationAction::RemoveLocal
            && self.fs.trashed(record).ok().flatten().as_ref() != Some(&local)
        {
            return Err(unknown(RecoveryIssue::DestinationChanged));
        }
        Ok(applied(Some(local), remote))
    }

    async fn assess_restoration(&self, record: &RecoveryRecord) -> Found<RecoveryAssessment> {
        let local = or(
            self.retained_local(&record.local),
            RecoveryIssue::SourceChanged,
        )?;
        let (Some(id), Some(parent)) = (&record.command.remote_id, &record.command.parent_id)
        else {
            return Err(unknown(RecoveryIssue::MissingCommand));
        };
        let inconclusive = RecoveryIssue::RemoteInconclusive;
        let mut remote = or(self.read(id, Some(&record.remote)).await, inconclusive)?.state;
        if crate::conflicts::remote_matches(&remote, &record.remote) {
            if crate::providers::restores_folders(&self.config.provider_id)
                || !checks::is_folder(&record.remote)
            {
                return Ok(pending(record));
            }
            // The folder that takes its place has another identity, so only its name tells.
            match self.created(record).await? {
                Some(folder) => remote = folder,
                None => return Ok(pending(record)),
            }
        }
        or(self.within(parent, None, None).await, inconclusive)?;
        if checks::restored_from(&remote, &record.remote, parent) {
            Ok(applied(Some(local), remote))
        } else {
            Err(unknown(RecoveryIssue::SourceChanged))
        }
    }

    /// The item that now holds the name this operation wanted to create, unless it is the empty
    /// file that the interrupted upload left there.
    async fn created(&self, record: &RecoveryRecord) -> Found<Option<RemoteState>> {
        let (Some(parent), Some(name)) = (&record.command.parent_id, &record.command.name) else {
            return Err(unknown(RecoveryIssue::MissingCommand));
        };
        let (folder, _) = or(
            self.within(parent, None, None).await,
            RecoveryIssue::RemoteInconclusive,
        )?;
        if folder.state.trashed != Evidence::Known(false) {
            return Err(unknown(RecoveryIssue::ParentChanged));
        }
        let found = or(
            activity::request(
                Phase::CheckDestination,
                self.storage.child(&self.token().await, &folder.item, name),
            )
            .await,
            RecoveryIssue::RemoteInconclusive,
        )?;
        match found.filter(|item| !self.reserved(&record.local.size, item)) {
            Some(item) => or(
                self.read(&item.id, None).await,
                RecoveryIssue::RemoteInconclusive,
            )
            .map(|current| Some(current.state)),
            None => Ok(None),
        }
    }

    /// Decides whether an interrupted creation reached the service, with the content that was
    /// sent. An item that was edited, moved or deleted here since leaves nothing to resume.
    async fn assess_creation(&self, record: &RecoveryRecord) -> Found<RecoveryAssessment> {
        // The sent file had already given way to the document it became.
        if record.local_trash.is_some() {
            if let Ok(Some(absent)) = self.fs.trashed(record) {
                return match self.created(record).await? {
                    Some(remote) if crate::projections::workspace(&remote) => {
                        Ok(applied(Some(absent), remote))
                    }
                    _ => Err(unknown(RecoveryIssue::RemoteInconclusive)),
                };
            }
        }
        let action = record.command.action;
        match self.created(record).await? {
            Some(remote) if crate::evidence::equivalent(&record.local, &remote) => Ok(applied(
                Some(self.fs.sent_source(action, &record.local)),
                remote,
            )),
            // Someone else holds the name, so this operation can no longer create it.
            Some(_) => Ok(self.abandoned(record).await),
            None if record.transfer.is_some()
                && self.fs.check_remote_source(action, &record.local).is_ok() =>
            {
                Ok(Answer::unknown(RecoveryIssue::TransferIncomplete))
            }
            None => Ok(self.abandoned(record).await),
        }
    }

    /// The creation will not continue: the file changed or left. Its session would keep the name
    /// that it took in the service.
    async fn abandoned(&self, record: &RecoveryRecord) -> RecoveryAssessment {
        if let Some(transfer) = &record.transfer {
            let _ = self.storage.cancel_upload(&transfer.session_uri).await;
        }
        not_applied()
    }

    /// Decides whether an interrupted content replacement reached the service. Every request of a
    /// replacement is conditional, so a new plan from current evidence is always safe.
    async fn assess_replacement(&self, record: &RecoveryRecord) -> Found<RecoveryAssessment> {
        let remote = self.recorded(record).await?;
        if crate::conflicts::remote_matches(&remote, &record.remote) {
            return Ok(not_applied());
        }
        if !later(&remote, &record.remote) {
            return Err(unknown(RecoveryIssue::RemoteInconclusive));
        }
        if remote.parents != record.remote.parents
            || !crate::evidence::equivalent(&record.local, &remote)
        {
            // Another change came first, or followed. Current evidence decides what is left.
            return Ok(not_applied());
        }
        self.settled(record, &remote).await?;
        // The file may have been edited here since; the edit is then a change after this one.
        let local = self
            .fs
            .reconcile_source(&record.local)
            .unwrap_or_else(|_| record.local.clone());
        Ok(applied(Some(local), remote))
    }

    /// Continues an interrupted creation from what its session already stored.
    pub(super) async fn continue_upload(
        &self,
        record: &RecoveryRecord,
        journal: &dyn ExecutionJournal,
    ) -> RecoveryAssessment {
        self.resume(record, journal)
            .await
            .unwrap_or_else(|assessment| *assessment)
    }

    async fn restart(
        &self,
        target: Target,
        total: u64,
    ) -> Found<(Target, TransferReference, RecoveryCheckpoint)> {
        let transfer = or(
            self.open_session(&target, total).await,
            RecoveryIssue::RemoteInconclusive,
        )?;
        let checkpoint = RecoveryCheckpoint::RestartTransfer(transfer.clone());
        Ok((target, transfer, checkpoint))
    }

    async fn resume(
        &self,
        record: &RecoveryRecord,
        journal: &dyn ExecutionJournal,
    ) -> Found<RecoveryAssessment> {
        let missing = || unknown(RecoveryIssue::MissingCommand);
        if record.command.action != OperationAction::Upload {
            return Err(missing());
        }
        let (Some(parent), Some(name), Some(path), Some(transfer)) = (
            &record.command.parent_id,
            &record.command.name,
            &record.command.local_path,
            &record.transfer,
        ) else {
            return Err(missing());
        };
        or(self.fs.check(&record.local), RecoveryIssue::SourceChanged)?;
        if record.local.size != Evidence::Known(transfer.total_bytes) {
            return Err(unknown(RecoveryIssue::SourceChanged));
        }
        let (folder, occupant) = or(
            self.place(parent, name, true).await,
            RecoveryIssue::DestinationChanged,
        )?;
        if occupant
            .as_ref()
            .is_some_and(|item| !self.reserved(&record.local.size, item))
        {
            return Err(unknown(RecoveryIssue::DestinationChanged));
        }
        if self.fs.root_identity().ok().as_ref() != Some(&record.root_identity)
            || self.fs.parent_identity(path).ok() != record.parent_identity
        {
            return Err(unknown(RecoveryIssue::ParentChanged));
        }
        let create = Target::Create {
            parent: folder,
            name: name.clone(),
        };
        let stored = activity::request(
            Phase::Resume,
            self.storage.upload_offset(
                &self.token().await,
                &transfer.session_uri,
                transfer.confirmed_offset,
            ),
        )
        .await;
        let expired = matches!(&stored, Err(error) if error.kind == CloudErrorKind::SessionExpired);
        let (target, transfer, checkpoint) = match (stored, occupant) {
            // A session that stored nothing yet is not worth more than the name it took.
            (Ok(0), Some(item)) if transfer.confirmed_offset == 0 => {
                self.restart(Target::Replace(item), transfer.total_bytes)
                    .await?
            }
            (_, occupant) if expired => {
                let target = occupant.map_or(create, Target::Replace);
                self.restart(target, transfer.total_bytes).await?
            }
            (Ok(offset), _)
                if (transfer.confirmed_offset..=transfer.total_bytes).contains(&offset) =>
            {
                let transfer = TransferReference {
                    confirmed_offset: offset,
                    ..transfer.clone()
                };
                (
                    create,
                    transfer.clone(),
                    RecoveryCheckpoint::Transfer(transfer),
                )
            }
            _ => return Err(unknown(RecoveryIssue::RemoteInconclusive)),
        };
        let mut resumed = Span::start(Phase::Resume, State::Running);
        resumed.progress(
            Progress::Bytes(Bytes {
                confirmed: Some(transfer.confirmed_offset),
                total: Some(transfer.total_bytes),
                ..Bytes::default()
            }),
            true,
        );
        resumed.finish(Outcome::Complete);
        or(
            journal.checkpoint(checkpoint),
            RecoveryIssue::InventoryConflict,
        )?;
        let request = ExecuteOperationRequest {
            operation: record.command.clone(),
            execution_id: record.execution_id.clone(),
            expected_revision: Some(record.expected_revision.unwrap_or(0)),
            identity: record.identity.clone(),
            local: record.local.clone(),
            remote: record.remote.clone(),
            completed_steps: record.completed_steps.clone(),
        };
        // Whether it succeeded, failed or lost its answer, the name tells the result.
        let _ = self.transfer(&request, &target, transfer, journal).await;
        self.assess_creation(&journal.record()).await
    }
}
