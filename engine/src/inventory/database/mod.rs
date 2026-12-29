//! Private SQLite storage for Inventory snapshots.

mod connection;
mod contents;
mod history;
mod lookup;
mod write;

pub(super) use contents::recorded;

use super::models::{
    InventoryError, InventoryLookup, InventoryLookupResult, InventoryWrite, InventoryWriteResult,
};
use crate::models::AccountId;
use rusqlite::{Connection, OptionalExtension};
use std::path::Path;

use super::models;

/// Account-bound database connection. Consumers receive only typed Inventory methods.
pub(super) struct Database {
    pub(super) account_id: AccountId,
    pub(super) connection: Connection,
    /// Rows this connection changed in the remote checkpoint table. They are left out of
    /// [`Database::version`], which identifies item records only.
    checkpoint_changes: u64,
}

impl Database {
    /// Opens the hashed account database inside a private directory.
    pub(super) fn open(directory: &Path, account_id: &AccountId) -> Result<Self, InventoryError> {
        if !directory.is_absolute() || account_id.0.trim().is_empty() {
            return Err(InventoryError::InvalidConfiguration);
        }
        connection::ensure_private_directory(directory)?;
        let path = connection::database_path(directory, account_id);
        let db = Self::from_connection(connection::open_connection(&path)?, account_id.clone())?;
        Ok(db)
    }

    fn from_connection(
        connection: Connection,
        account_id: AccountId,
    ) -> Result<Self, InventoryError> {
        connection::initialize(&connection, &account_id)?;
        history::compact_stored(&connection).map_err(|_| InventoryError::Unavailable)?;
        #[cfg(test)]
        crate::performance::profile::trace(&connection);
        Ok(Self {
            account_id,
            connection,
            checkpoint_changes: 0,
        })
    }

    /// Additive scope facts: no item conversion or inference from an old baseline is performed.
    pub(super) fn initial_scope(
        &mut self,
        root: &crate::models::SyncRootId,
        identity: &crate::models::LocalIdentity,
        complete: bool,
    ) -> Result<bool, InventoryError> {
        if root.0.is_empty() {
            return Err(InventoryError::InvalidConfiguration);
        }
        let identity =
            serde_json::to_string(identity).map_err(|_| InventoryError::InvalidConfiguration)?;
        let tx = self
            .connection
            .transaction()
            .map_err(|_| InventoryError::Unavailable)?;
        tx.execute(
            "INSERT OR IGNORE INTO inventory_scopes VALUES (?1, ?2, ?3, 0)",
            rusqlite::params![self.account_id.0, root.0, identity],
        )
        .map_err(|_| InventoryError::Unavailable)?;
        let (stored, completed): (String, bool) = tx.query_row("SELECT root_identity, remote_pass_completed FROM inventory_scopes WHERE account_id=?1 AND sync_root_id=?2", rusqlite::params![self.account_id.0, root.0], |r| Ok((r.get(0)?,r.get(1)?))).map_err(|_| InventoryError::Unavailable)?;
        if stored != identity {
            return Err(InventoryError::InvalidConfiguration);
        }
        if complete && !completed {
            tx.execute("UPDATE inventory_scopes SET remote_pass_completed=1 WHERE account_id=?1 AND sync_root_id=?2", rusqlite::params![self.account_id.0, root.0]).map_err(|_| InventoryError::Unavailable)?;
        }
        tx.commit().map_err(|_| InventoryError::Unavailable)?;
        Ok(completed || complete)
    }

    /// Newest confirmed activities of one scope, newest first, without reading its records.
    pub(super) fn recent_activity(
        &self,
        query: &models::InventoryScopeQuery,
        limit: usize,
    ) -> Result<Vec<models::ConfirmedActivity>, InventoryError> {
        if query.account_id != self.account_id {
            return Err(InventoryError::InvalidConfiguration);
        }
        history::recent(
            &self.connection,
            &query.account_id.0,
            &query.sync_root_id.0,
            limit,
        )
        .map_err(|_| InventoryError::Unavailable)
    }

    /// The remote observer's resume point for this scope, when it was stored for the
    /// same remote root.
    pub(super) fn remote_checkpoint(
        &self,
        root: &crate::models::SyncRootId,
        remote_root: &crate::models::RemoteId,
    ) -> Result<Option<String>, InventoryError> {
        self.connection
            .query_row(
                "SELECT payload FROM inventory_remote_checkpoints
                 WHERE account_id=?1 AND sync_root_id=?2 AND remote_root_id=?3",
                rusqlite::params![self.account_id.0, root.0, remote_root.0],
                |row| row.get(0),
            )
            .optional()
            .map_err(|_| InventoryError::Unavailable)
    }

    /// Replaces the remote observer's resume point for this scope.
    pub(super) fn store_remote_checkpoint(
        &mut self,
        root: &crate::models::SyncRootId,
        remote_root: &crate::models::RemoteId,
        payload: &str,
    ) -> Result<(), InventoryError> {
        if root.0.is_empty() || remote_root.0.is_empty() {
            return Err(InventoryError::InvalidConfiguration);
        }
        let before = self.connection.total_changes();
        let result = self
            .connection
            .execute(
                "INSERT INTO inventory_remote_checkpoints VALUES (?1, ?2, ?3, ?4)
                 ON CONFLICT(account_id, sync_root_id)
                 DO UPDATE SET remote_root_id=excluded.remote_root_id, payload=excluded.payload",
                rusqlite::params![self.account_id.0, root.0, remote_root.0, payload],
            )
            .map(|_| ())
            .map_err(|_| InventoryError::Unavailable);
        // A checkpoint is the observer's resume point, not an item fact: storing one
        // does not make an assembled view of the items stale.
        self.checkpoint_changes = self
            .checkpoint_changes
            .saturating_add(self.connection.total_changes().saturating_sub(before));
        result
    }

    /// Refreshes only the session identity after persistent root admission succeeded.
    pub(super) fn rebind_admitted_scope(
        &mut self,
        root: &crate::models::SyncRootId,
        identity: &crate::models::LocalIdentity,
        portal_binding_verified: bool,
    ) -> Result<(), InventoryError> {
        let stored: Option<String> = self.connection.query_row(
            "SELECT root_identity FROM inventory_scopes WHERE account_id=?1 AND sync_root_id=?2",
            rusqlite::params![self.account_id.0, root.0], |row| row.get(0),
        ).optional().map_err(|_| InventoryError::Unavailable)?;
        let Some(stored) = stored else {
            return Ok(());
        };
        let previous: crate::models::LocalIdentity =
            serde_json::from_str(&stored).map_err(|_| InventoryError::InvalidConfiguration)?;
        // The caller reaches this method only after the private root binding
        // proves the same admitted directory. Device and inode values may be
        // regenerated by Document Portal FUSE after a mount/reboot; birth time
        // remains an additional native-filesystem check when both sides expose it.
        if !portal_binding_verified
            && (previous.inode != identity.inode || previous.birth_ns != identity.birth_ns)
        {
            return Err(InventoryError::InvalidConfiguration);
        }
        let tx = self
            .connection
            .transaction()
            .map_err(|_| InventoryError::Unavailable)?;
        if previous != *identity {
            let current = serde_json::to_string(identity)
                .map_err(|_| InventoryError::InvalidConfiguration)?;
            let changed = tx.execute(
                "UPDATE inventory_scopes SET root_identity=?3 WHERE account_id=?1 AND sync_root_id=?2 AND root_identity=?4",
                rusqlite::params![self.account_id.0, root.0, current, stored],
            ).map_err(|_| InventoryError::Unavailable)?;
            if changed != 1 {
                return Err(InventoryError::Unavailable);
            }
        }
        // FUSE reports its own device number for every entry, so under a verified portal
        // root any other number is left over from an earlier mount, including items that
        // an older version had not finished confirming. A native root can contain other
        // mounts, so only its own previous number follows it there.
        let stale = if portal_binding_verified {
            Stale::AnyOther
        } else if previous.device_id != identity.device_id {
            Stale::Device(previous.device_id)
        } else {
            Stale::None
        };
        let renumbered =
            renumber_local_device(&tx, &self.account_id, root, stale, identity.device_id)?;
        tx.commit().map_err(|_| InventoryError::Unavailable)?;
        if renumbered > 0 {
            crate::performance::event("inventory_local_device_renumbered", renumbered);
        }
        Ok(())
    }

    /// Reads one snapshot without treating SQL failures as confirmed absence.
    pub(super) fn lookup(&self, request: InventoryLookup) -> InventoryLookupResult {
        self.lookup_observed(request, &mut None)
    }

    pub(super) fn lookup_observed(
        &self,
        request: InventoryLookup,
        sqlite_failure: &mut Option<super::activity::SqliteFailure>,
    ) -> InventoryLookupResult {
        lookup::lookup(self, request, sqlite_failure)
    }

    /// Identifies the committed state this connection can read. `PRAGMA data_version`
    /// changes when another connection commits (<https://sqlite.org/pragma.html#pragma_data_version>);
    /// `total_changes` counts rows this connection itself modified, including writes later
    /// rolled back, so an unchanged token proves unchanged item records and a changed one
    /// only suggests a change. Checkpoints written by another connection also change
    /// `data_version`; that only costs a reassembly.
    pub(super) fn version(&self) -> Result<models::InventoryVersion, InventoryError> {
        let data_version: i64 = self
            .connection
            .query_row("PRAGMA data_version", [], |row| row.get(0))
            .map_err(|_| InventoryError::Unavailable)?;
        Ok(models::InventoryVersion {
            data_version,
            own_changes: self
                .connection
                .total_changes()
                .saturating_sub(self.checkpoint_changes),
        })
    }

    /// Enumerates a consistent scoped view, including unseen and pending items.
    #[cfg(test)]
    pub(super) fn enumerate(
        &self,
        query: models::InventoryScopeQuery,
    ) -> Result<Vec<models::InventorySnapshot>, models::InventoryError> {
        let mut result = Vec::new();
        self.visit_observed(query, None, &mut None, &mut |snapshot| {
            result.push(snapshot)
        })?;
        Ok(result)
    }

    /// Hands each scoped record to `visit` in item order, one at a time, under one read.
    pub(super) fn visit_observed(
        &self,
        query: models::InventoryScopeQuery,
        mut activity: Option<&mut super::activity::Guard>,
        sqlite_failure: &mut Option<super::activity::SqliteFailure>,
        visit: &mut dyn FnMut(models::InventorySnapshot),
    ) -> Result<(), models::InventoryError> {
        if query.account_id != self.account_id || query.sync_root_id.0.trim().is_empty() {
            return Err(models::InventoryError::InvalidConfiguration);
        }
        let mut statement = match self.connection.prepare(
            "SELECT snapshot_json, revision, item_id FROM inventory_items WHERE account_id = ?1 AND sync_root_id = ?2 ORDER BY item_id"
        ) {
            Ok(statement) => statement,
            Err(error) => {
                *sqlite_failure = super::activity::SqliteFailure::classify(&error);
                return Err(models::InventoryError::Unavailable);
            }
        };
        let rows = match statement.query_map(
            rusqlite::params![query.account_id.0, query.sync_root_id.0],
            |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, i64>(1)?,
                    row.get::<_, String>(2)?,
                ))
            },
        ) {
            Ok(rows) => rows,
            Err(error) => {
                *sqlite_failure = super::activity::SqliteFailure::classify(&error);
                return Err(models::InventoryError::Unavailable);
            }
        };
        let mut processed = 0u64;
        for row in rows {
            let (json, revision, item_id) = match row {
                Ok(record) => record,
                Err(error) => {
                    *sqlite_failure = super::activity::SqliteFailure::classify(&error);
                    return Err(models::InventoryError::Unavailable);
                }
            };
            let mut snapshot: models::InventorySnapshot =
                serde_json::from_str(&json).map_err(|_| models::InventoryError::Unavailable)?;
            if snapshot.identity.account_id != query.account_id
                || snapshot.identity.sync_root_id != query.sync_root_id
                || snapshot.identity.item_id.as_ref().map(|id| &id.0) != Some(&item_id)
                || revision <= 0
            {
                return Err(models::InventoryError::Unavailable);
            }
            snapshot.revision = revision as u64;
            visit(snapshot);
            processed = processed.saturating_add(1);
            if let Some(activity) = activity.as_deref_mut() {
                activity.progress(processed, None);
            }
        }
        Ok(())
    }

    /// Revision of every record of the scope, in item order, read from its index alone. Every
    /// write to a record raises its revision.
    pub(super) fn revisions(
        &self,
        query: &models::InventoryScopeQuery,
    ) -> Result<Vec<(crate::models::ItemId, u64)>, InventoryError> {
        let read = || {
            self.connection
                .prepare_cached(
                    "SELECT item_id, revision FROM inventory_items WHERE account_id = ?1 AND sync_root_id = ?2 ORDER BY item_id",
                )?
                .query_map(
                    rusqlite::params![query.account_id.0, query.sync_root_id.0],
                    |row| Ok((crate::models::ItemId(row.get(0)?), row.get::<_, u64>(1)?)),
                )?
                .collect::<rusqlite::Result<Vec<_>>>()
        };
        read().map_err(|_| InventoryError::Unavailable)
    }

    /// The record of one item, or `None` when the scope has none.
    pub(super) fn record(
        &self,
        query: &models::InventoryScopeQuery,
        item: &crate::models::ItemId,
    ) -> Result<Option<models::InventorySnapshot>, InventoryError> {
        let read = || {
            self.connection
                .prepare_cached(
                    "SELECT snapshot_json, revision FROM inventory_items WHERE account_id = ?1 AND sync_root_id = ?2 AND item_id = ?3",
                )?
                .query_row(
                    rusqlite::params![query.account_id.0, query.sync_root_id.0, item.0],
                    |row| Ok((row.get::<_, String>(0)?, row.get::<_, u64>(1)?)),
                )
                .optional()
        };
        let Some((json, revision)) = read().map_err(|_| InventoryError::Unavailable)? else {
            return Ok(None);
        };
        let mut record: models::InventorySnapshot =
            serde_json::from_str(&json).map_err(|_| InventoryError::Unavailable)?;
        if record.identity.account_id != query.account_id
            || record.identity.sync_root_id != query.sync_root_id
            || record.identity.item_id.as_ref() != Some(item)
        {
            return Err(InventoryError::Unavailable);
        }
        record.revision = revision;
        Ok(Some(record))
    }

    pub(super) fn forget(
        &mut self,
        query: &models::InventoryScopeQuery,
        records: &[(crate::models::ItemId, u64)],
    ) -> Result<(), InventoryError> {
        let unavailable = |_| InventoryError::Unavailable;
        let transaction = self.connection.transaction().map_err(unavailable)?;
        for (item, revision) in records {
            let deleted = transaction
                .execute(
                    "DELETE FROM inventory_items WHERE account_id = ?1 AND sync_root_id = ?2 AND item_id = ?3 AND revision = ?4",
                    rusqlite::params![query.account_id.0, query.sync_root_id.0, item.0, revision],
                )
                .map_err(unavailable)?;
            if deleted != 1 {
                return Err(InventoryError::Unavailable);
            }
        }
        transaction.commit().map_err(unavailable)
    }

    /// Every record names its item, the revision that was read and its new path.
    pub(super) fn follow(
        &mut self,
        query: &models::InventoryScopeQuery,
        records: &[(crate::models::ItemId, u64, crate::models::Path)],
    ) -> Result<(), InventoryError> {
        let transaction = self
            .connection
            .transaction()
            .map_err(|_| InventoryError::Unavailable)?;
        write::follow(&transaction, query, records).map_err(|()| InventoryError::Unavailable)?;
        transaction
            .commit()
            .map_err(|_| InventoryError::Unavailable)
    }

    /// Applies one write in an immediate SQLite transaction.
    #[cfg(test)]
    pub(super) fn write(&mut self, request: InventoryWrite) -> InventoryWriteResult {
        write::write(self, request)
    }

    pub(super) fn write_observed(
        &mut self,
        request: InventoryWrite,
        activity: Option<&mut super::activity::Guard>,
        sqlite_failure: &mut Option<super::activity::SqliteFailure>,
    ) -> (InventoryWriteResult, bool) {
        let mut rolled_back = false;
        let result =
            write::write_observed(self, request, activity, &mut rolled_back, sqlite_failure);
        (result, rolled_back)
    }
}

#[cfg(test)]
mod tests;

/// Which stored device numbers belong to an earlier mount of the admitted root.
enum Stale {
    None,
    Device(u64),
    AnyOther,
}

impl Stale {
    fn matches(&self, device: u64, current: u64) -> bool {
        match self {
            Self::None => false,
            Self::Device(previous) => device == *previous,
            Self::AnyOther => device != current,
        }
    }
}

/// Moves item identities from an earlier device number of the root to the current one.
///
/// Document Portal FUSE receives a new device number on every mount, so after a reboot no
/// stored local identity matched its unchanged file and every item had to be confirmed again
/// one by one, keeping the scope unverified for hours on large accounts. The admitted root
/// binding already proved the same directory, so only the device number is renumbered: inode
/// and birth time must still match the observation. Items with unfinished operations or an
/// unresolved conflict keep their recorded evidence for the normal recovery path.
fn renumber_local_device(
    tx: &rusqlite::Transaction<'_>,
    account: &AccountId,
    root: &crate::models::SyncRootId,
    stale: Stale,
    current: u64,
) -> Result<usize, InventoryError> {
    use crate::models::Evidence;
    use models::OperationState;
    let (query, device) = match stale {
        Stale::None => return Ok(0),
        Stale::Device(previous) => ("local_device_id=?3", previous),
        Stale::AnyOther => (
            "local_device_id IS NOT NULL AND local_device_id<>?3",
            current,
        ),
    };
    let renumber = |identity: &mut Evidence<crate::models::LocalIdentity>| {
        if let Evidence::Known(identity) = identity {
            if stale.matches(identity.device_id, current) {
                identity.device_id = current;
            }
        }
    };
    // Advance by immutable row ID even when a conflict or unfinished operation
    // leaves a row matching the stale-device predicate. Keep the original transaction.
    let mut select = tx
        .prepare(&format!(
            "SELECT record_id, snapshot_json FROM inventory_items
         WHERE account_id=?1 AND sync_root_id=?2 AND {query} AND record_id>=?4
         ORDER BY record_id LIMIT 256"
        ))
        .map_err(|_| InventoryError::Unavailable)?;
    let mut start = i64::MIN;
    let mut update = tx
        .prepare(
            "UPDATE inventory_items SET local_device_id=?2, snapshot_json=?3 WHERE record_id=?1",
        )
        .map_err(|_| InventoryError::Unavailable)?;
    let mut renumbered = 0;
    loop {
        let records = select
            .query_map(
                rusqlite::params![account.0, root.0, device.to_string(), start],
                |row| Ok((row.get::<_, i64>(0)?, row.get::<_, String>(1)?)),
            )
            .and_then(|rows| rows.collect::<Result<Vec<_>, _>>())
            .map_err(|_| InventoryError::Unavailable)?;
        let Some((last, _)) = records.last() else {
            break;
        };
        let next = last.checked_add(1);
        for (record, json) in records {
            let mut snapshot: models::InventorySnapshot =
                serde_json::from_str(&json).map_err(|_| InventoryError::Unavailable)?;
            let unfinished = snapshot.pending_operations.iter().any(|operation| {
                matches!(
                    operation.state,
                    OperationState::Pending
                        | OperationState::Running
                        | OperationState::AppliedUnconfirmed
                )
            });
            let conflicted = snapshot
                .prior_conflict
                .as_ref()
                .is_some_and(|conflict| !conflict.resolved);
            if unfinished || conflicted {
                continue;
            }
            renumber(&mut snapshot.identity.local_identity);
            if let Some(local) = snapshot.baseline.local.as_mut() {
                renumber(&mut local.identity);
            }
            let payload =
                serde_json::to_string(&snapshot).map_err(|_| InventoryError::Unavailable)?;
            update
                .execute(rusqlite::params![record, current.to_string(), payload])
                .map_err(|_| InventoryError::Unavailable)?;
            renumbered += 1;
        }
        let Some(next) = next else {
            break;
        };
        start = next;
    }
    Ok(renumbered)
}
