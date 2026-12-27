//! Execution on services described by [`Storage`].
//!
//! The rules are those of every provider: evidence is read again before an effect, effects
//! are conditional, and a lost answer is uncertain until recovery reads the result. Two
//! properties of these services shape how the rules are met. Creation by name replaces the
//! reserved identity, because a second item with that name is always refused. And there is
//! no place on an item for an execution marker, so recovery relies on conditional requests:
//! only this operation could have turned the recorded state into the intended one.
//!
//! Requests without a server condition, such as Dropbox moves, are sent right after the
//! item was read again. A change by someone else inside that interval is not detected by
//! the service, but moves and removals keep content recoverable.
mod checks;
mod conflicts;
mod recovery;
mod transfer;

use super::activity::{
    self, Algorithm, Bytes, Effect, HashProgress, Outcome, Phase, Progress, Span, State, Unit, Wait,
};
use super::{
    filesystem::{self, downloads::ReceivedContent, Filesystem},
    interfaces::{EffectFuture, RemoteExecutor},
    journal::ExecutionJournal,
    models::*,
};
use crate::{
    accounts::{Accounts, AcquireSessionRequest, ProviderSessionHandle},
    inventory::models::{
        RecoveryCheckpoint, RecoveryIssue, RecoveryRecord, RemoteState, TransferReference,
    },
    models::*,
    providers::cloud::{
        CloudError, CloudErrorKind, CloudProvider, Fragment, Item, ItemKind, Ledger, Ledgers, Sent,
        Service, Storage, Target,
    },
};
use checks::Current;
use std::{collections::BTreeMap, future::Future, io::Write, pin::Pin, sync::Arc};

pub(super) struct CloudOperator {
    accounts: Accounts,
    service: Arc<Service>,
    ledgers: Ledgers,
}

/// One operation with its session and scope.
struct Operation<'a> {
    storage: &'a dyn Storage,
    accounts: &'a Accounts,
    session: tokio::sync::Mutex<ProviderSessionHandle>,
    ledger: Arc<Ledger>,
    config: &'a OperatorConfig,
    fs: &'a Filesystem,
}

type Assessment<'a> = Pin<Box<dyn Future<Output = RecoveryAssessment> + Send + 'a>>;

impl CloudOperator {
    pub(super) fn new(accounts: Accounts, provider: &CloudProvider) -> Self {
        Self {
            accounts,
            service: provider.service(),
            ledgers: provider.ledgers(),
        }
    }

    async fn open<'a>(
        &'a self,
        config: &'a OperatorConfig,
        fs: &'a Filesystem,
    ) -> Result<Operation<'a>, OperatorError> {
        let session = activity::waiting(
            Phase::AcquireSession,
            Wait::Authorization,
            self.accounts.acquire_session(AcquireSessionRequest {
                account_id: config.account_id.clone(),
            }),
        )
        .await
        .map_err(|_| OperatorError::new(OperatorErrorKind::PermissionDenied))?;
        Ok(Operation {
            storage: self.service.storage.as_ref(),
            accounts: &self.accounts,
            session: session.session.into(),
            ledger: self.ledgers.account(&config.account_id),
            config,
            fs,
        })
    }
}

impl RemoteExecutor for CloudOperator {
    fn reserve<'a>(
        &'a self,
        _: &'a OperatorConfig,
        _: &'a ExecuteOperationRequest,
    ) -> Pin<Box<dyn Future<Output = Result<Option<RemoteId>, OperatorError>> + Send + 'a>> {
        Box::pin(async { Ok(None) })
    }

    fn resume_upload<'a>(
        &'a self,
        config: &'a OperatorConfig,
        record: &'a RecoveryRecord,
        fs: &'a Filesystem,
        journal: &'a dyn ExecutionJournal,
    ) -> Assessment<'a> {
        Box::pin(async move {
            match self.open(config, fs).await {
                Ok(operation) => operation.continue_upload(record, journal).await,
                Err(_) => RecoveryAssessment::unknown(RecoveryIssue::RemoteInconclusive),
            }
        })
    }

    fn reconcile<'a>(
        &'a self,
        config: &'a OperatorConfig,
        record: &'a RecoveryRecord,
        fs: &'a Filesystem,
    ) -> Assessment<'a> {
        Box::pin(async move {
            match self.open(config, fs).await {
                Ok(operation) => operation.assess(record).await,
                Err(_) => RecoveryAssessment::unknown(RecoveryIssue::RemoteInconclusive),
            }
        })
    }

    fn execute<'a>(
        &'a self,
        config: &'a OperatorConfig,
        r: &'a ExecuteOperationRequest,
        fs: &'a Filesystem,
        journal: Option<&'a dyn ExecutionJournal>,
    ) -> EffectFuture<'a> {
        Box::pin(async move {
            let account = self
                .accounts
                .get(crate::accounts::GetAccountRequest {
                    account_id: config.account_id.clone(),
                })
                .map_err(|_| OperatorError::new(OperatorErrorKind::PermissionDenied))?
                .account;
            if account.provider != config.provider_id {
                return Err(OperatorError::new(OperatorErrorKind::PermissionDenied));
            }
            let operation = self.open(config, fs).await?;
            if r.operation.action == OperationAction::RestoreRemote {
                Box::pin(operation.restore(r, journal)).await
            } else {
                Box::pin(operation.run(r, journal)).await
            }
        })
    }
}

fn read_error(error: CloudError) -> OperatorError {
    // The code alone does not tell which answer it stands for.
    let detail = error.status.map(|status| {
        let reason = error.reason.as_deref().unwrap_or("not reported");
        format!("{:?}, HTTP {status}, reason: {reason}", error.kind)
    });
    OperatorError {
        code: match error.kind {
            CloudErrorKind::PermissionDenied | CloudErrorKind::AuthorizationRequired => {
                OperatorErrorKind::PermissionDenied
            }
            CloudErrorKind::Conflict => OperatorErrorKind::PreconditionFailed,
            CloudErrorKind::Unsupported => OperatorErrorKind::UnsupportedOperation,
            _ => OperatorErrorKind::Unavailable,
        },
        detail,
        // The next attempt starts with renewed access.
        retryable: error.retryable() || error.kind == CloudErrorKind::AuthorizationRequired,
        effect: ExecutionEffect::NotApplied,
    }
}

fn mutation_error(error: CloudError) -> OperatorError {
    let refused = error.refused();
    let error = read_error(error);
    if refused {
        error
    } else {
        error.uncertain()
    }
}

/// Operations whose only effect is a local projection of an unchanged remote item, or the
/// record of its identity. Their remote evidence was current when admitted, so the item and
/// its ancestors are not read again for every file.
fn projects_observed(r: &ExecuteOperationRequest) -> bool {
    match r.operation.action {
        OperationAction::CreatePlaceholder | OperationAction::CreateLocalDirectory => true,
        OperationAction::Adopt => {
            crate::placeholder::descriptor(&r.local).is_some()
                || (r.local.kind == Evidence::Known(FileKind::Directory)
                    && checks::is_folder(&r.remote))
        }
        OperationAction::RegisterIdentity => {
            r.operation.remote_id.is_some() && r.remote.state == FileState::Present
        }
        _ => false,
    }
}

fn granted(
    state: &RemoteState,
    permission: impl Fn(&RemoteCapabilities) -> &Evidence<bool>,
) -> Result<(), OperatorError> {
    match &state.capabilities {
        Evidence::Known(capabilities)
            if *permission(capabilities) == Evidence::Known(true)
                && state.trashed == Evidence::Known(false) =>
        {
            Ok(())
        }
        _ => Err(filesystem::stale()),
    }
}

fn only_parent(state: &RemoteState) -> Result<&RemoteId, OperatorError> {
    match &state.parents {
        Evidence::Known(parents) if parents.len() == 1 => Ok(&parents[0]),
        _ => Err(filesystem::stale()),
    }
}

/// The folder that an operation removing a deleted item locally places it in.
fn removed_from<'a>(
    op: &'a crate::models::Operation,
    remote: &'a RemoteState,
) -> Result<Option<&'a RemoteId>, OperatorError> {
    if op.action != OperationAction::RemoveLocal {
        return Ok(None);
    }
    match &op.parent_id {
        Some(parent) => Ok(Some(parent)),
        None => only_parent(remote).map(Some),
    }
}

fn name(state: &RemoteState) -> Result<&str, OperatorError> {
    match &state.name {
        Evidence::Known(name) => Ok(name),
        _ => Err(filesystem::stale()),
    }
}

fn placed(state: &RemoteState, parent: &RemoteId, name: &str) -> bool {
    state.parents == Evidence::Known(vec![parent.clone()])
        && state.name == Evidence::Known(name.into())
}

impl Operation<'_> {
    /// Access for the next request. A long transfer can outlast the one it started with.
    async fn token(&self) -> String {
        let mut session = self.session.lock().await;
        if session.expiring() {
            let account_id = session.account_id.clone();
            let renewed = self
                .accounts
                .acquire_session(AcquireSessionRequest { account_id })
                .await;
            // Otherwise the service decides whether the current access is still good.
            if let Ok(renewed) = renewed {
                *session = renewed.session;
            }
        }
        session.access_token.clone()
    }

    async fn run(
        &self,
        r: &ExecuteOperationRequest,
        journal: Option<&dyn ExecutionJournal>,
    ) -> Result<AppliedEffect, OperatorError> {
        let op = &r.operation;
        let fs = self.fs;
        let version = op
            .preconditions
            .as_ref()
            .ok_or_else(filesystem::stale)?
            .observed_remote_version;
        let observed = projects_observed(r);
        let mut ancestors = BTreeMap::new();
        let mut item = None;
        let before = match &op.remote_id {
            None => None,
            Some(id) if observed => Some(r.remote.clone()).filter(|s| s.id.as_ref() == Some(id)),
            Some(id) => {
                let removal = removed_from(op, &r.remote)?;
                let (current, read) = self.within(id, Some(&r.remote), removal).await?;
                ancestors = read;
                item = Some(current.item);
                Some(current.state)
            }
        };
        if let Some(state) = &before {
            if version.is_none()
                || state.version != version.map_or(Evidence::NotCollected, Evidence::Known)
            {
                return Err(filesystem::stale());
            }
            if matches!(&state.mime_type, Evidence::Known(mime)
                if matches!(crate::providers::kind(mime),
                    crate::providers::RemoteKind::RemoteShortcut
                        | crate::providers::RemoteKind::Unsupported))
            {
                return Err(OperatorError::new(OperatorErrorKind::UnsupportedOperation));
            }
            if (state.trashed != Evidence::Known(false))
                != (op.action == OperationAction::RemoveLocal)
            {
                return Err(filesystem::stale());
            }
        } else if op.remote_id.is_some() {
            return Err(filesystem::stale());
        }
        let ancestry = self.admit_ancestry(r, &ancestors, journal).await?;
        let mut local = if r.local.state == FileState::Present {
            Some(fs.check_remote_source(op.action, &r.local)?)
        } else {
            None
        };
        if r.local.state == FileState::Absent && !r.remote_only() {
            fs.check_absent(
                op.local_path
                    .as_deref()
                    .or(r.local.path.as_deref())
                    .ok_or_else(filesystem::stale)?,
            )?;
            local = Some(r.local.clone());
        }
        if matches!(
            op.action,
            OperationAction::TrashRemote | OperationAction::RemoveLocal
        ) {
            self.trash_guard(r).await?;
        }
        if let Some(journal) = journal {
            journal.check_current()?;
        }
        Box::pin(self.preserve_conflict(r)).await?;
        if let Some(journal) = journal {
            if let Some(id) = &op.conflict_id {
                journal.checkpoint(RecoveryCheckpoint::ConflictArchive(id.clone()))?;
            }
            journal.check_current()?;
        }
        let known = || before.as_ref().ok_or_else(filesystem::stale);
        let source = || item.as_ref().ok_or_else(filesystem::stale);
        let id = || op.remote_id.as_ref().ok_or_else(filesystem::stale);
        let remote = match op.action {
            OperationAction::RegisterIdentity
                if r.local.state == FileState::Present && r.remote.state == FileState::Absent =>
            {
                let Evidence::Known(name) = &r.local.name else {
                    return Err(filesystem::stale());
                };
                self.destination(
                    op.parent_id.as_ref().ok_or_else(filesystem::stale)?,
                    name,
                    None,
                    false,
                )
                .await?;
                return Ok(AppliedEffect {
                    local: Some(fs.check(&r.local)?),
                    remote: Some(r.remote.clone()),
                    remote_id: None,
                    verified: true,
                });
            }
            OperationAction::RegisterIdentity
            | OperationAction::Adopt
            | OperationAction::ConfirmBaseline => {
                let before = known()?;
                if !observed {
                    if op.action != OperationAction::RegisterIdentity {
                        self.destination(only_parent(before)?, name(before)?, Some(id()?), false)
                            .await?;
                    }
                    if self.verify(id()?).await?.state.version != before.version {
                        return Err(filesystem::stale());
                    }
                }
                return Ok(AppliedEffect {
                    local,
                    remote: Some(before.clone()),
                    remote_id: op.remote_id.clone(),
                    verified: true,
                });
            }
            OperationAction::RenameLocal
            | OperationAction::MoveLocal
            | OperationAction::RemoveLocal
            | OperationAction::CreateLocalDirectory => {
                let before = known()?;
                if op.action == OperationAction::CreateLocalDirectory && !checks::is_folder(before)
                {
                    return Err(filesystem::stale());
                }
                self.check_ancestry(&ancestry).await?;
                if op.action == OperationAction::RemoveLocal {
                    self.trash_guard(r).await?;
                }
                let mut effect = fs.execute(r, journal)?;
                self.check_ancestry(&ancestry)
                    .await
                    .map_err(OperatorError::uncertain)?;
                if !observed
                    && self
                        .verify(id()?)
                        .await
                        .map_err(OperatorError::uncertain)?
                        .state
                        .version
                        != before.version
                {
                    return Err(filesystem::stale().uncertain());
                }
                if op.action == OperationAction::RemoveLocal {
                    self.scope_folder()
                        .await
                        .map_err(OperatorError::uncertain)?;
                    effect.local = Some(
                        fs.trashed(&journal.ok_or_else(filesystem::stale)?.record())
                            .map_err(OperatorError::uncertain)?
                            .ok_or_else(|| filesystem::stale().uncertain())?,
                    );
                }
                effect.remote = Some(before.clone());
                return Ok(effect);
            }
            OperationAction::Upload | OperationAction::CreateRemoteDirectory => {
                if local.is_none() || op.remote_id.is_some() || r.remote.state != FileState::Absent
                {
                    return Err(filesystem::stale());
                }
                let parent = op.parent_id.as_ref().ok_or_else(filesystem::invalid)?;
                let new = op.name.as_deref().ok_or_else(filesystem::invalid)?;
                let created = if op.action == OperationAction::CreateRemoteDirectory {
                    let folder = self.destination(parent, new, None, true).await?;
                    if r.local.kind != Evidence::Known(FileKind::Directory) {
                        return Err(filesystem::stale());
                    }
                    activity::mutation(
                        Phase::Dispatch,
                        self.storage
                            .create_folder(&self.token().await, &folder, new),
                    )
                    .await
                    .map_err(mutation_error)?
                } else {
                    let target = self.creation(parent, new, &r.local.size).await?;
                    self.upload(r, &target, journal.ok_or_else(filesystem::stale)?)
                        .await?
                };
                let after = self
                    .verify(&created.id)
                    .await
                    .map_err(OperatorError::uncertain)?
                    .state;
                if !placed(&after, parent, new)
                    || after.trashed != Evidence::Known(false)
                    || checks::is_folder(&after)
                        != (op.action == OperationAction::CreateRemoteDirectory)
                {
                    return Err(filesystem::stale().uncertain());
                }
                let after = self.as_sent(r, after);
                if let Some(absent) = self.give_way(r, &created, &after, journal) {
                    return Ok(AppliedEffect {
                        remote_id: after.id.clone(),
                        local: Some(absent),
                        remote: Some(after),
                        verified: true,
                    });
                }
                after
            }
            OperationAction::RenameRemote | OperationAction::MoveRemote => {
                let (before, source) = (known()?, source()?);
                let (parent, new) = if op.action == OperationAction::RenameRemote {
                    granted(before, |c| &c.can_rename)?;
                    (
                        only_parent(before)?,
                        op.name.as_deref().ok_or_else(filesystem::invalid)?,
                    )
                } else {
                    granted(before, |c| &c.can_move)?;
                    (
                        op.parent_id.as_ref().ok_or_else(filesystem::invalid)?,
                        name(before)?,
                    )
                };
                if !self.storage.names().renames(name(before)?, new)
                    && op.action == OperationAction::RenameRemote
                {
                    return Err(OperatorError::new(OperatorErrorKind::UnsupportedOperation));
                }
                let folder = self.destination(parent, new, Some(id()?), true).await?;
                let source = self
                    .dispatchable(r, &ancestry, source, before, journal)
                    .await?;
                activity::mutation(
                    Phase::Dispatch,
                    self.storage
                        .relocate(&self.token().await, &source, &folder, new),
                )
                .await
                .map_err(mutation_error)?;
                let after = self
                    .verify(id()?)
                    .await
                    .map_err(OperatorError::uncertain)?
                    .state;
                self.check_ancestry(&ancestry)
                    .await
                    .map_err(OperatorError::uncertain)?;
                if !placed(&after, parent, new) {
                    return Err(filesystem::stale().uncertain());
                }
                after
            }
            OperationAction::TrashRemote => {
                let (before, source) = (known()?, source()?);
                granted(before, |c| &c.can_trash)?;
                let source = self
                    .dispatchable(r, &ancestry, source, before, journal)
                    .await?;
                self.trash_guard(r).await?;
                activity::mutation(
                    Phase::Trash,
                    self.storage.trash(&self.token().await, &source),
                )
                .await
                .map_err(mutation_error)?;
                let after = self
                    .verify(id()?)
                    .await
                    .map_err(OperatorError::uncertain)?
                    .state;
                self.check_ancestry(&ancestry)
                    .await
                    .map_err(OperatorError::uncertain)?;
                self.scope_folder()
                    .await
                    .map_err(OperatorError::uncertain)?;
                if !checks::deleted_from(&after, before) {
                    return Err(filesystem::stale().uncertain());
                }
                fs.confirm_deleted_source(
                    &r.local,
                    &self.config.sync_root_id,
                    &self.config.provider_id,
                )
                .map_err(OperatorError::uncertain)?;
                after
            }
            OperationAction::UpdateRemoteContent => {
                granted(known()?, |c| &c.can_modify_content)?;
                self.upload(
                    r,
                    &Target::Replace(source()?.clone()),
                    journal.ok_or_else(filesystem::stale)?,
                )
                .await?;
                let after = self
                    .verify(id()?)
                    .await
                    .map_err(OperatorError::uncertain)?
                    .state;
                self.as_sent(r, after)
            }
            // The file became a document, whose reference takes the place of the local copy.
            OperationAction::UpdateLocalContent if crate::projections::workspace(known()?) => {
                return Ok(AppliedEffect {
                    remote_id: op.remote_id.clone(),
                    local: Some(fs.remove_to_trash(r, journal)?),
                    remote: Some(known()?.clone()),
                    verified: true,
                });
            }
            OperationAction::Download
            | OperationAction::UpdateLocalContent
            | OperationAction::Materialize => {
                let before = known()?;
                granted(before, |c| &c.can_download)?;
                let read = async {
                    let (Evidence::Known(size), Evidence::Known(checksum)) =
                        (&before.size, &before.checksum)
                    else {
                        return Err(filesystem::stale());
                    };
                    let mut content = fs.download(id()?, *size, checksum).await?;
                    while let Err(failure) = self.download(source()?, before, &mut content).await {
                        content.recover(failure)?;
                    }
                    let after = activity::waiting(
                        Phase::ValidateVersion,
                        Wait::Provider,
                        self.read(id()?, None),
                    )
                    .await?;
                    if after.state != *before {
                        return Err(filesystem::stale());
                    }
                    Ok::<_, OperatorError>(content)
                };
                let mut content = if let Some(guard) = journal.and_then(|j| j.observation_guard()) {
                    tokio::select! { biased;
                        _ = guard.invalidated() => {
                            return Err(OperatorError::new(OperatorErrorKind::ObservationInvalidated))
                        }
                        result = read => result?,
                    }
                } else {
                    read.await?
                };
                if let Some(journal) = journal {
                    journal.check_current()?;
                }
                local = Some(fs.install(r, content.file(), journal)?);
                content.discard();
                before.clone()
            }
            OperationAction::CreatePlaceholder => {
                let before = known()?;
                if checks::is_folder(before) {
                    return Err(filesystem::stale());
                }
                let descriptor =
                    crate::placeholder::for_item(&r.identity, &self.config.provider_id)
                        .ok_or_else(filesystem::stale)?;
                let mut temp = fs.temporary()?;
                temp.write_all(&descriptor.encode().map_err(|_| filesystem::invalid())?)
                    .map_err(filesystem::error)?;
                local = Some(fs.install(r, &mut temp, journal)?);
                before.clone()
            }
            OperationAction::CreateLocalShortcut => {
                let before = known()?;
                let (Evidence::Known(remote_name), Evidence::Known(mime)) =
                    (&before.name, &before.mime_type)
                else {
                    return Err(filesystem::stale());
                };
                let expected = crate::projections::local_name(remote_name, mime);
                if !crate::projections::workspace(before)
                    || before.trashed != Evidence::Known(false)
                    || op.local_path.as_ref().and_then(|path| path.file_name())
                        != expected.as_deref().map(std::ffi::OsStr::new)
                {
                    return Err(filesystem::stale());
                }
                let descriptor = crate::providers::native::reference(&r.identity, mime)
                    .ok_or_else(filesystem::stale)?;
                let mut temp = fs.temporary()?;
                temp.write_all(&descriptor.encode().map_err(|_| filesystem::invalid())?)
                    .map_err(filesystem::error)?;
                local = Some(fs.install(r, &mut temp, journal)?);
                before.clone()
            }
            OperationAction::RestoreRemote => unreachable!("restoration is dispatched separately"),
        };
        if r.local.state == FileState::Present
            && !matches!(
                op.action,
                OperationAction::Download
                    | OperationAction::UpdateLocalContent
                    | OperationAction::CreateLocalShortcut
                    | OperationAction::CreatePlaceholder
                    | OperationAction::Materialize
            )
        {
            local = Some(
                fs.check_remote_source(op.action, &r.local)
                    .map_err(OperatorError::uncertain)?,
            );
        }
        let mut verification = Span::start(Phase::VerifyEffect, State::Running);
        let verified = !matches!(
            op.action,
            OperationAction::Upload | OperationAction::UpdateRemoteContent
        ) || local
            .as_ref()
            .is_some_and(|local| crate::evidence::equivalent(local, &remote));
        verification.effect(
            if verified {
                Effect::Verified
            } else {
                Effect::Applied
            },
            false,
        );
        verification.finish(if verified {
            Outcome::Complete
        } else {
            Outcome::Unconfirmed
        });
        Ok(AppliedEffect {
            remote_id: remote.id.clone(),
            local,
            remote: Some(remote),
            verified,
        })
    }

    /// The state that a finished upload produced. When the service altered the file as it
    /// arrived, that is the sent content, one revision before what the service has now, so the
    /// altered content reaches the computer as a later remote change instead of a conflict.
    fn as_sent(&self, r: &ExecuteOperationRequest, after: RemoteState) -> RemoteState {
        let altered = matches!(&after.name, Evidence::Known(name) if self.storage.alters(name))
            && matches!(&after.checksum, Evidence::Known(_))
            && !crate::evidence::equivalent(&r.local, &after);
        match after.version {
            Evidence::Known(version) if altered => RemoteState {
                size: r.local.size.clone(),
                checksum: r.local.checksum.clone(),
                version: Evidence::Known(version - 1),
                ..after
            },
            _ => after,
        }
    }

    /// Moves the sent file to the trash when the service turned it into a document, whose
    /// reference then takes its place. The service must have received the same content, and
    /// the file stays, reported, whenever it cannot be replaced.
    fn give_way(
        &self,
        r: &ExecuteOperationRequest,
        sent: &Item,
        remote: &RemoteState,
        journal: Option<&dyn ExecutionJournal>,
    ) -> Option<crate::inventory::models::LocalState> {
        let received = sent.digest.as_ref()?;
        (crate::projections::workspace(remote)
            && self.config.preferences.direction == crate::SynchronizationDirection::Bidirectional
            && Some(&sent.id) == remote.id.as_ref()
            && matches!(&r.local.checksum, Evidence::Known(local) if local == received))
        .then(|| self.fs.remove_to_trash(r, journal).ok())
        .flatten()
    }

    /// Returns a deleted item to its place after the user refused its deletion.
    async fn restore(
        &self,
        r: &ExecuteOperationRequest,
        journal: Option<&dyn ExecutionJournal>,
    ) -> Result<AppliedEffect, OperatorError> {
        let id = r
            .operation
            .remote_id
            .as_ref()
            .ok_or_else(filesystem::stale)?;
        if r.local.state != FileState::Present
            || r.remote.state != FileState::Absent
            || r.remote.trashed != Evidence::Known(true)
        {
            return Err(filesystem::stale());
        }
        self.retained_local(&r.local)?;
        let before = self.read(id, Some(&r.remote)).await?;
        self.scope_folder().await?;
        if !crate::conflicts::remote_matches(&before.state, &r.remote)
            || r.operation
                .preconditions
                .as_ref()
                .and_then(|pre| pre.observed_remote_version)
                .map(Evidence::Known)
                .as_ref()
                != Some(&before.state.version)
        {
            return Err(filesystem::stale());
        }
        let parent = r
            .operation
            .parent_id
            .as_ref()
            .ok_or_else(filesystem::stale)?;
        let folder = self
            .destination(parent, name(&before.state)?, None, true)
            .await?;
        let journal = journal.ok_or_else(filesystem::stale)?;
        journal.check_current()?;
        let record = journal.record();
        if record.root_identity != self.fs.root_identity()?
            || record.parent_identity != self.fs.operation_parent_identity(&r.operation)?
        {
            return Err(filesystem::stale());
        }
        self.retained_local(&r.local)?;
        let restored = activity::mutation(
            Phase::Dispatch,
            self.storage
                .restore(&self.token().await, &before.item, &folder),
        )
        .await
        .map_err(mutation_error)?;
        let (after, _) = self
            .within(&restored.id, None, None)
            .await
            .map_err(OperatorError::uncertain)?;
        if !checks::restored_from(&after.state, &before.state, parent) {
            return Err(filesystem::stale().uncertain());
        }
        let local = self
            .retained_local(&r.local)
            .map_err(OperatorError::uncertain)?;
        Ok(AppliedEffect {
            local: Some(local),
            remote_id: after.state.id.clone(),
            remote: Some(after.state),
            verified: true,
        })
    }
}
