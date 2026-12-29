//! Account-isolated persistence for synchronization baselines and operation state.
//!
//! The Inventory stores facts and transaction revisions only. It does not collect observations,
//! analyze synchronization, or execute filesystem or provider operations.

pub(crate) mod activity;
mod database;
pub(crate) mod models;

pub(crate) use activity::{
    ActivityInbox, ActivitySnapshot, LookupOutcome as ActivityLookupOutcome,
    Origin as ActivityOrigin, Persistence as ActivityPersistence, Phase as ActivityPhase,
    Scope as ActivityScope, State as ActivityState,
};

use database::Database;
use models::{
    InventoryError, InventoryLookup, InventoryLookupResult, InventoryWrite, InventoryWriteResult,
    WriteStatus,
};
use std::{
    ops::{Deref, DerefMut},
    path::PathBuf,
    sync::{Mutex, MutexGuard, TryLockError},
};

/// Private storage location and account scope for one Inventory instance.
pub(crate) struct InventoryConfig {
    /// Dedicated private directory in which per-account databases are stored.
    pub directory: PathBuf,
    /// Account whose synchronization records this instance may access.
    pub account_id: crate::models::AccountId,
}

/// What each of `scopes` recorded, whichever account it belonged to. The databases of
/// disconnected accounts are kept, so their scopes are found too; an unreadable database
/// contributes nothing.
pub(crate) fn recorded_contents(
    directory: &std::path::Path,
    scopes: &std::collections::BTreeSet<crate::models::SyncRootId>,
) -> Result<Vec<models::ScopeContents>, InventoryError> {
    database::recorded(directory, scopes)
}

/// Typed persistence facade for one account's synchronization state.
///
/// A database is opened or created beneath the configured directory. Its filename is derived
/// from the opaque account identifier; every SQL operation also filters by account and sync root.
pub(crate) struct Inventory {
    account_id: crate::models::AccountId,
    execution: Mutex<std::sync::Weak<std::fs::File>>,
    database: Mutex<Database>,
    activity: Option<(ActivityInbox, ActivityOrigin)>,
}

struct DatabaseAccess<'a> {
    database: Option<MutexGuard<'a, Database>>,
    activity: Option<activity::Guard>,
}

impl Deref for DatabaseAccess<'_> {
    type Target = Database;

    fn deref(&self) -> &Self::Target {
        self.database.as_deref().expect("database access is held")
    }
}

impl DerefMut for DatabaseAccess<'_> {
    fn deref_mut(&mut self) -> &mut Self::Target {
        self.database
            .as_deref_mut()
            .expect("database access is held")
    }
}

impl Drop for DatabaseAccess<'_> {
    fn drop(&mut self) {
        drop(self.database.take());
        if let Some(activity) = self.activity.take() {
            activity.finish(ActivityState::Complete);
        }
    }
}

impl Inventory {
    /// Opens this account's private database without reading or modifying account credentials.
    pub(crate) fn open(config: InventoryConfig) -> Result<Self, InventoryError> {
        let database = Database::open(&config.directory, &config.account_id)?;
        Ok(Self {
            account_id: config.account_id,
            execution: Mutex::default(),
            database: Mutex::new(database),
            activity: None,
        })
    }

    /// Opens the account database and reports its existing preparation work to the scoped inbox.
    pub(crate) fn open_observed(
        config: InventoryConfig,
        inbox: ActivityInbox,
        origin: ActivityOrigin,
    ) -> Result<Self, InventoryError> {
        let mut activity = inbox.open(origin);
        if let Some(activity) = activity.as_mut() {
            activity.phase(ActivityPhase::Prepare, ActivityState::Running);
        }
        let result = Self::open(config);
        if let Some(activity) = activity {
            activity.finish(if result.is_ok() {
                ActivityState::Complete
            } else {
                ActivityState::Unavailable
            });
        }
        result.map(|mut inventory| {
            inventory.activity = Some((inbox, origin));
            inventory
        })
    }

    /// Persists the initial remote-priority pass for an exact account/root incarnation.
    /// Missing scope facts initialize this policy, including on an existing item database;
    /// they never imply that its historical baselines were unsynchronized.
    pub(crate) fn initial_scope(
        &self,
        root: &crate::models::SyncRootId,
        identity: &crate::models::LocalIdentity,
        complete: bool,
    ) -> Result<bool, InventoryError> {
        self.database()
            .map_err(|_| InventoryError::Unavailable)?
            .initial_scope(root, identity, complete)
    }

    /// The remote observer's stored resume point for one scope and remote root.
    pub(crate) fn remote_checkpoint(
        &self,
        root: &crate::models::SyncRootId,
        remote_root: &crate::models::RemoteId,
    ) -> Result<Option<String>, InventoryError> {
        self.database()
            .map_err(|_| InventoryError::Unavailable)?
            .remote_checkpoint(root, remote_root)
    }

    /// Stores the remote observer's resume point for one scope and remote root.
    pub(crate) fn store_remote_checkpoint(
        &self,
        root: &crate::models::SyncRootId,
        remote_root: &crate::models::RemoteId,
        payload: &str,
    ) -> Result<(), InventoryError> {
        self.database()
            .map_err(|_| InventoryError::Unavailable)?
            .store_remote_checkpoint(root, remote_root, payload)
    }

    /// Refreshes volatile mount identity only after WriterLease verified the durable
    /// scope binding and private root marker. Item identities only follow a new device
    /// number of the same root; pass completion and every other item fact stay unchanged.
    pub(crate) fn rebind_admitted_scope(
        &self,
        root: &crate::models::SyncRootId,
        identity: &crate::models::LocalIdentity,
        portal_binding_verified: bool,
    ) -> Result<(), InventoryError> {
        self.database()
            .map_err(|_| InventoryError::Unavailable)?
            .rebind_admitted_scope(root, identity, portal_binding_verified)
    }

    /// Holds an exclusive OS lease on this account database during effects/recovery.
    /// Concurrent effects through this Inventory share one open file description;
    /// independent Inventory instances (including audits) and other processes are
    /// excluded until the last owner drops. The short weak-reference mutex is never
    /// held during effects. Cancellation releases this RAII ownership without replay.
    pub(crate) fn execution_lease(&self) -> Result<std::sync::Arc<std::fs::File>, InventoryError> {
        self.execution_lease_with_context(None)
    }

    pub(crate) fn execution_lease_with_context(
        &self,
        context: Option<&crate::activity::ActivityContext>,
    ) -> Result<std::sync::Arc<std::fs::File>, InventoryError> {
        use std::os::{
            fd::AsRawFd,
            unix::fs::{MetadataExt, OpenOptionsExt},
        };
        let activity = self
            .activity
            .as_ref()
            .and_then(|(inbox, origin)| inbox.lease(*origin, context));
        let result = (|| {
            let mut shared = self
                .execution
                .lock()
                .map_err(|_| InventoryError::Unavailable)?;
            if let Some(lease) = shared.upgrade() {
                return Ok(lease);
            }
            let database = self.database().map_err(|_| InventoryError::Unavailable)?;
            let path = database
                .connection
                .path()
                .ok_or(InventoryError::Unavailable)?;
            let file = std::fs::OpenOptions::new()
                .read(true)
                .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC)
                .open(path)
                .map_err(|_| InventoryError::Unavailable)?;
            let meta = file.metadata().map_err(|_| InventoryError::Unavailable)?;
            if !meta.is_file()
                || meta.uid() != unsafe { libc::geteuid() }
                || meta.nlink() != 1
                || unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } != 0
            {
                return Err(InventoryError::Unavailable);
            }
            let file = std::sync::Arc::new(file);
            *shared = std::sync::Arc::downgrade(&file);
            Ok(file)
        })();
        if let Some(mut activity) = activity {
            if result.is_ok() {
                activity.phase(ActivityPhase::Lease, ActivityState::Complete);
                activity.finish(ActivityState::Complete);
            } else {
                activity.finish(ActivityState::Unavailable);
            }
        }
        result
    }

    /// Returns a conclusive result only when the database and scope were readable.
    pub(crate) fn lookup(&self, request: InventoryLookup) -> InventoryLookupResult {
        self.lookup_with_context(request, None)
    }

    /// Like [`Self::lookup`], without recording an activity: for a status reader that runs
    /// after view changes, whose own activity must not cause the next one.
    pub(crate) fn lookup_unrecorded(&self, request: InventoryLookup) -> InventoryLookupResult {
        match self.database() {
            Ok(database) => database.lookup_observed(request, &mut None),
            Err(()) => InventoryLookupResult::unavailable("Inventory is unavailable."),
        }
    }

    pub(crate) fn lookup_with_context(
        &self,
        request: InventoryLookup,
        context: Option<&crate::activity::ActivityContext>,
    ) -> InventoryLookupResult {
        let mut lookup = self
            .activity
            .as_ref()
            .and_then(|(inbox, origin)| inbox.begin_lookup_with_context(*origin, context));
        let mut sqlite_failure = None;
        let result = if request.account_id != self.account_id {
            InventoryLookupResult::unavailable("Requested account is outside this Inventory scope.")
        } else {
            match self.database() {
                Ok(database) => database.lookup_observed(request, &mut sqlite_failure),
                Err(()) => InventoryLookupResult::unavailable("Inventory is unavailable."),
            }
        };
        if let Some((inbox, _)) = &self.activity {
            let outcome = if sqlite_failure.is_some() {
                ActivityLookupOutcome::SqliteFailure
            } else {
                match result.status {
                    models::InventoryLookupStatus::Found => ActivityLookupOutcome::Found,
                    models::InventoryLookupStatus::NotFound => ActivityLookupOutcome::NotFound,
                    models::InventoryLookupStatus::Unavailable => {
                        ActivityLookupOutcome::Unavailable
                    }
                    models::InventoryLookupStatus::Ambiguous
                    | models::InventoryLookupStatus::Error => ActivityLookupOutcome::Rejected,
                }
            };
            if let Some(lookup) = lookup.take() {
                lookup.finish(outcome, sqlite_failure);
            } else if let Some(failure) = sqlite_failure {
                inbox.record_lookup_failure(failure);
            } else {
                inbox.record_lookup(outcome);
            }
        }
        result
    }

    /// Version of the committed state this instance reads; see [`models::InventoryVersion`].
    /// Reading it costs one pragma, so callers can skip a scope enumeration when it is unchanged.
    pub(crate) fn version(&self) -> Result<models::InventoryVersion, InventoryError> {
        match self.database() {
            Ok(database) => database.version(),
            Err(()) => Err(InventoryError::Unavailable),
        }
    }

    /// Reads all facts in one account/root, failing rather than returning a partial view.
    pub(crate) fn enumerate(
        &self,
        query: models::InventoryScopeQuery,
    ) -> Result<Vec<models::InventorySnapshot>, InventoryError> {
        self.enumerate_with_context(query, None)
    }

    pub(crate) fn enumerate_with_context(
        &self,
        query: models::InventoryScopeQuery,
        context: Option<&crate::activity::ActivityContext>,
    ) -> Result<Vec<models::InventorySnapshot>, InventoryError> {
        let mut result = Vec::new();
        self.visit_with_context(query, context, |snapshot| result.push(snapshot))?;
        Ok(result)
    }

    /// Like [`Self::enumerate_with_context`], but hands each record to `visit` as it is
    /// read instead of holding the whole scope at once.
    pub(crate) fn visit_with_context(
        &self,
        query: models::InventoryScopeQuery,
        context: Option<&crate::activity::ActivityContext>,
        mut visit: impl FnMut(models::InventorySnapshot),
    ) -> Result<(), InventoryError> {
        if query.account_id != self.account_id {
            return Err(InventoryError::InvalidConfiguration);
        }
        let mut activity = self
            .activity
            .as_ref()
            .and_then(|(inbox, origin)| inbox.enumerate(*origin, context));
        let mut sqlite_failure = None;
        let result = match self.database() {
            Ok(database) => {
                database.visit_observed(query, activity.as_mut(), &mut sqlite_failure, &mut visit)
            }
            Err(()) => Err(InventoryError::Unavailable),
        };
        if let Some(activity) = activity {
            activity.finish_with_sqlite_failure(
                if result.is_ok() {
                    ActivityState::Complete
                } else {
                    ActivityState::Unavailable
                },
                sqlite_failure,
            );
        }
        result
    }

    /// Revision of every record of one account/root, in item order, without reading the records.
    pub(crate) fn revisions(
        &self,
        query: &models::InventoryScopeQuery,
    ) -> Result<Vec<(crate::models::ItemId, u64)>, InventoryError> {
        self.database()
            .map_err(|()| InventoryError::Unavailable)?
            .revisions(query)
    }

    /// Reads the records of `items`; an item without a record is left out.
    pub(crate) fn records(
        &self,
        query: &models::InventoryScopeQuery,
        items: impl IntoIterator<Item = crate::models::ItemId>,
    ) -> Result<Vec<models::InventorySnapshot>, InventoryError> {
        let database = self.database().map_err(|()| InventoryError::Unavailable)?;
        items
            .into_iter()
            .filter_map(|item| database.record(query, &item).transpose())
            .collect()
    }

    /// Deletes the given records, all or none, if each is still at the revision that was read.
    /// The confirmed activity history is kept.
    pub(crate) fn forget(
        &self,
        query: &models::InventoryScopeQuery,
        records: &[(crate::models::ItemId, u64)],
    ) -> Result<(), InventoryError> {
        self.database()
            .map_err(|()| InventoryError::Unavailable)?
            .forget(query, records)
    }

    /// Moves records to the paths where their files were found, all of them or none. Only the
    /// revisions that were read are moved, and what was confirmed about the items stays.
    pub(crate) fn follow(
        &self,
        query: &models::InventoryScopeQuery,
        records: &[(crate::models::ItemId, u64, crate::models::Path)],
    ) -> Result<(), InventoryError> {
        self.database()
            .map_err(|()| InventoryError::Unavailable)?
            .follow(query, records)
    }

    /// Newest confirmed user-visible activities of one account/root, newest first.
    pub(crate) fn recent_activity(
        &self,
        query: models::InventoryScopeQuery,
        limit: usize,
    ) -> Result<Vec<models::ConfirmedActivity>, InventoryError> {
        match self.database() {
            Ok(database) => database.recent_activity(&query, limit),
            Err(()) => Err(InventoryError::Unavailable),
        }
    }

    /// Atomically records a typed operation effect with optional optimistic revision checking.
    pub(crate) fn write(&self, request: InventoryWrite) -> InventoryWriteResult {
        self.write_with_context(request, None)
    }

    pub(crate) fn write_with_context(
        &self,
        request: InventoryWrite,
        context: Option<&crate::activity::ActivityContext>,
    ) -> InventoryWriteResult {
        let _sample = crate::performance::Sample::begin("inventory_write");
        let mut activity = self.activity.as_ref().and_then(|(inbox, origin)| {
            let persistence = match &request.effect {
                models::PersistedEffect::ItemRegistered { .. } => ActivityPersistence::Identity,
                models::PersistedEffect::ConvergenceConfirmed { .. }
                | models::PersistedEffect::BaselineConfirmed { .. } => {
                    ActivityPersistence::Baseline
                }
                models::PersistedEffect::Pending(_) => ActivityPersistence::PendingOperation,
                models::PersistedEffect::RecoveryCheckpoint(_) => {
                    ActivityPersistence::RecoveryCheckpoint
                }
                models::PersistedEffect::RecoveryObserved { .. } => {
                    ActivityPersistence::RecoveryAssessment
                }
                models::PersistedEffect::OperationApplied(_) => {
                    ActivityPersistence::OperationEffect
                }
                models::PersistedEffect::OperationConfirmed => {
                    ActivityPersistence::OperationConfirmation
                }
                models::PersistedEffect::OperationFailed => ActivityPersistence::OperationFailure,
                models::PersistedEffect::ConflictUpdated(_)
                | models::PersistedEffect::DeletionAccepted { .. } => ActivityPersistence::Conflict,
            };
            inbox.write(*origin, persistence, context)
        });
        if request.identity.account_id != self.account_id {
            let result =
                InventoryWriteResult::new(WriteStatus::Rejected, None, request.recorded_at);
            if let Some(activity) = activity {
                activity.finish(ActivityState::Rejected);
            }
            return result;
        }
        let recorded_at = request.recorded_at;
        let mut rolled_back = false;
        let mut sqlite_failure = None;
        let result = match self.database() {
            Ok(mut database) => {
                let (result, transaction_rolled_back) =
                    database.write_observed(request, activity.as_mut(), &mut sqlite_failure);
                rolled_back = transaction_rolled_back;
                result
            }
            Err(()) => InventoryWriteResult::new(WriteStatus::Unavailable, None, recorded_at),
        };
        if let Some(mut activity) = activity {
            if rolled_back {
                activity.phase(ActivityPhase::Rollback, ActivityState::RolledBack);
            }
            activity.finish_with_sqlite_failure(
                match result.status {
                    WriteStatus::Written => ActivityState::Complete,
                    WriteStatus::RevisionConflict | WriteStatus::Rejected => {
                        ActivityState::Rejected
                    }
                    WriteStatus::Unavailable if rolled_back => ActivityState::RolledBack,
                    WriteStatus::Unavailable => ActivityState::Unavailable,
                },
                sqlite_failure,
            );
        }
        result
    }

    fn database(&self) -> Result<DatabaseAccess<'_>, ()> {
        if self.activity.is_none() {
            return self
                .database
                .lock()
                .map(|database| DatabaseAccess {
                    database: Some(database),
                    activity: None,
                })
                .map_err(|_| ());
        }
        let mut activity = None;
        let database = match self.database.try_lock() {
            Ok(database) => database,
            Err(TryLockError::Poisoned(_)) => {
                if let Some((inbox, origin)) = &self.activity {
                    if let Some(activity) = inbox.waiting_for_mutex(*origin) {
                        activity.finish(ActivityState::Failed);
                    }
                }
                return Err(());
            }
            Err(TryLockError::WouldBlock) => {
                let Some((inbox, origin)) = &self.activity else {
                    return self
                        .database
                        .lock()
                        .map(|database| DatabaseAccess {
                            database: Some(database),
                            activity: None,
                        })
                        .map_err(|_| ());
                };
                let mut waiting = inbox.waiting_for_mutex(*origin);
                let database = match self.database.lock() {
                    Ok(database) => database,
                    Err(_) => {
                        if let Some(waiting) = waiting.take() {
                            waiting.finish(ActivityState::Failed);
                        }
                        return Err(());
                    }
                };
                if let Some(waiting) = waiting.as_mut() {
                    waiting.phase(ActivityPhase::Access, ActivityState::Running);
                }
                activity = waiting;
                database
            }
        };
        Ok(DatabaseAccess {
            database: Some(database),
            activity,
        })
    }
}

#[cfg(test)]
mod access_tests {
    use super::*;
    use crate::models::SyncRootId;
    use std::{
        sync::Arc,
        time::{Duration, Instant},
    };

    fn observed_inventory() -> (Arc<Inventory>, ActivityInbox, PathBuf) {
        let path = std::env::temp_dir().join(format!(
            "drivesync-inventory-access-{}-{}",
            std::process::id(),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        ));
        let account_id = crate::models::AccountId("access-test-account".into());
        let inbox = ActivityInbox::new(ActivityScope {
            account: account_id.clone(),
            root: Some(SyncRootId("access-test-root".into())),
        });
        let inventory = Inventory::open_observed(
            InventoryConfig {
                directory: path.clone(),
                account_id,
            },
            inbox.clone(),
            ActivityOrigin::Detectors,
        )
        .unwrap();
        (Arc::new(inventory), inbox, path)
    }

    #[test]
    fn admitted_root_refresh_preserves_scope_completion_and_other_scopes() {
        let (inventory, _, _) = observed_inventory();
        let root = SyncRootId("root".into());
        let other = SyncRootId("other".into());
        let old = crate::models::LocalIdentity {
            device_id: 164,
            inode: 42,
            mount_id: None,
            birth_ns: None,
        };
        let current = crate::models::LocalIdentity {
            device_id: 116,
            ..old.clone()
        };
        assert!(inventory.initial_scope(&root, &old, true).unwrap());
        assert!(!inventory.initial_scope(&other, &old, false).unwrap());
        assert!(inventory.initial_scope(&root, &current, false).is_err());
        let replacement = crate::models::LocalIdentity {
            inode: 43,
            ..current.clone()
        };
        assert!(inventory
            .rebind_admitted_scope(&root, &replacement, false)
            .is_err());
        assert!(inventory.initial_scope(&root, &old, false).unwrap());
        inventory
            .rebind_admitted_scope(&root, &current, false)
            .unwrap();
        assert!(inventory.initial_scope(&root, &current, false).unwrap());
        assert!(!inventory.initial_scope(&other, &old, false).unwrap());
        assert!(inventory.initial_scope(&other, &current, false).is_err());
    }

    #[test]
    fn verified_portal_binding_allows_transient_identity_refresh_without_touching_inventory() {
        let (inventory, _, _) = observed_inventory();
        let root = SyncRootId("portal-root".into());
        let admitted = crate::models::LocalIdentity {
            device_id: 164,
            inode: 42,
            mount_id: Some(9),
            birth_ns: Some(700),
        };
        let remounted = crate::models::LocalIdentity {
            device_id: 901,
            inode: 8801,
            mount_id: Some(44),
            birth_ns: Some(9900),
        };
        assert!(inventory.initial_scope(&root, &admitted, true).unwrap());
        assert!(inventory.initial_scope(&root, &remounted, false).is_err());
        inventory
            .rebind_admitted_scope(&root, &remounted, true)
            .unwrap();
        assert!(inventory.initial_scope(&root, &remounted, false).unwrap());
        let connection = inventory.database().unwrap();
        let (identity, complete): (String, bool) = connection
            .connection
            .query_row(
                "SELECT root_identity, remote_pass_completed FROM inventory_scopes WHERE sync_root_id=?1",
                [root.0.as_str()],
                |row| Ok((row.get(0)?, row.get(1)?)),
            )
            .unwrap();
        let saved: crate::models::LocalIdentity = serde_json::from_str(&identity).unwrap();
        assert_eq!(saved, remounted);
        assert!(complete);
    }

    #[test]
    fn remote_checkpoints_are_kept_per_scope_and_remote_root() {
        let (inventory, _, _) = observed_inventory();
        let root = crate::models::SyncRootId("root".into());
        let remote = crate::models::RemoteId("drive".into());
        let other = crate::models::RemoteId("other".into());
        assert_eq!(inventory.remote_checkpoint(&root, &remote).unwrap(), None);
        inventory
            .store_remote_checkpoint(&root, &remote, "first")
            .unwrap();
        inventory
            .store_remote_checkpoint(&root, &remote, "second")
            .unwrap();
        assert_eq!(
            inventory
                .remote_checkpoint(&root, &remote)
                .unwrap()
                .as_deref(),
            Some("second")
        );
        // A checkpoint of another remote root never resumes this one.
        assert_eq!(inventory.remote_checkpoint(&root, &other).unwrap(), None);
        inventory
            .store_remote_checkpoint(&root, &other, "third")
            .unwrap();
        assert_eq!(inventory.remote_checkpoint(&root, &remote).unwrap(), None);
    }

    #[test]
    fn mutex_wait_is_published_before_access_and_finished_after_release() {
        let (inventory, inbox, path) = observed_inventory();
        let held = inventory.database.lock().unwrap();
        let worker_inventory = inventory.clone();
        let (started_tx, started_rx) = std::sync::mpsc::channel();
        let worker = std::thread::spawn(move || {
            started_tx.send(()).unwrap();
            drop(worker_inventory.database().unwrap());
        });
        started_rx.recv().unwrap();

        let deadline = Instant::now() + Duration::from_secs(2);
        let waiting = loop {
            if let Some(activity) = inbox.current().into_iter().find(|activity| {
                activity.kind == activity::Kind::Access
                    && activity.state == ActivityState::WaitingForMutex
            }) {
                break activity;
            }
            assert!(Instant::now() < deadline, "mutex wait was not published");
            std::thread::yield_now();
        };
        assert_eq!(waiting.origin, ActivityOrigin::Detectors);

        drop(held);
        worker.join().unwrap();
        assert!(inbox.current().is_empty());
        assert!(inbox.recent().iter().any(|activity| {
            activity.id == waiting.id
                && activity.phase == ActivityPhase::Access
                && activity.state == ActivityState::Complete
        }));
        drop(inventory);
        std::fs::remove_dir_all(path).unwrap();
    }

    #[test]
    fn uncontended_access_does_not_create_an_activity() {
        let (inventory, inbox, path) = observed_inventory();
        drop(inventory.database().unwrap());
        assert!(inbox.current().is_empty());
        assert!(!inbox
            .recent()
            .iter()
            .any(|activity| activity.kind == activity::Kind::Access));
        drop(inventory);
        std::fs::remove_dir_all(path).unwrap();
    }

    #[test]
    fn poisoned_mutex_acquisition_is_reported_as_failed() {
        let (inventory, inbox, path) = observed_inventory();
        let _ = std::panic::catch_unwind(|| {
            let _database = inventory.database.lock().unwrap();
            panic!("poison inventory mutex for the controlled test");
        });
        assert!(inventory.database().is_err());
        assert!(inbox.recent().iter().any(|activity| {
            activity.kind == activity::Kind::Access && activity.state == ActivityState::Failed
        }));
        drop(inventory);
        std::fs::remove_dir_all(path).unwrap();
    }

    #[test]
    fn concurrent_effect_owners_share_one_lease_and_exclude_other_inventory_instances() {
        let (inventory, _inbox, path) = observed_inventory();
        let other = Inventory::open(InventoryConfig {
            directory: path.clone(),
            account_id: inventory.account_id.clone(),
        })
        .unwrap();
        let first = inventory.execution_lease().unwrap();
        let second = inventory.execution_lease().unwrap();
        assert!(std::sync::Arc::ptr_eq(&first, &second));
        assert!(other.execution_lease().is_err());
        drop(first);
        assert!(other.execution_lease().is_err());
        drop(second);
        assert!(other.execution_lease().is_ok());
        drop(other);
        drop(inventory);
        std::fs::remove_dir_all(path).unwrap();
    }

    #[test]
    fn sqlite_busy_during_lookup_is_counted_without_changing_the_result() {
        use crate::models::{Evidence, RemoteId};
        use models::{InventoryLookup, InventoryLookupStatus};

        let (inventory, inbox, path) = observed_inventory();
        let database_path = {
            let database = inventory.database().unwrap();
            // The write-ahead log lets readers proceed beside a writer; a rollback
            // journal still lets an exclusive transaction keep them out.
            database
                .connection
                .execute_batch("PRAGMA journal_mode=DELETE")
                .unwrap();
            database.connection.path().unwrap().to_owned()
        };
        let locker = rusqlite::Connection::open(database_path).unwrap();
        locker.execute_batch("BEGIN EXCLUSIVE").unwrap();
        let result = inventory.lookup(InventoryLookup {
            account_id: inventory.account_id.clone(),
            sync_root_id: SyncRootId("access-test-root".into()),
            item_id: None,
            remote_id: Some(RemoteId("locked-record".into())),
            local_identity: Evidence::NotCollected,
            local_path: None,
        });
        locker.execute_batch("ROLLBACK").unwrap();
        assert_eq!(result.status, InventoryLookupStatus::Error);
        assert_eq!(result.reason.as_deref(), Some("Inventory lookup failed."));
        assert_eq!(inbox.lookup_summary().sqlite_busy, 1);
        drop(inventory);
        std::fs::remove_dir_all(path).unwrap();
    }
}
