//! Bounded history of confirmed operations and compaction of their finished dispatch records.
//!
//! A confirmed operation's recovery record and applied effect describe a dispatch that
//! already finished; recovery reads only unfinished states. Keeping them made up most of
//! every record, and every record kept every operation it ever confirmed. On confirmation
//! the facts shown as recent activity are written to a bounded table instead, and the
//! snapshot keeps only what later decisions read: the newest confirmed operation of each
//! action, without its dispatch record, plus the full record of any confirmed replacement
//! whose staging path may still hold the previous content.

use super::models::{ConfirmedActivity, InventorySnapshot, OperationState, PendingOperation};
use crate::models::{Evidence, OperationAction};
use rusqlite::{params, Connection};

/// Newest confirmed activities kept per account and root.
pub(super) const HISTORY_LIMIT: usize = 200;

pub(super) const SCHEMA: &str = "CREATE TABLE IF NOT EXISTS inventory_confirmed_activity (
        account_id TEXT NOT NULL,
        sync_root_id TEXT NOT NULL,
        operation_id TEXT NOT NULL,
        action TEXT NOT NULL,
        name TEXT NOT NULL,
        size INTEGER,
        confirmed_at INTEGER NOT NULL,
        PRIMARY KEY(account_id, sync_root_id, operation_id)
    );
    CREATE INDEX IF NOT EXISTS inventory_confirmed_activity_order
        ON inventory_confirmed_activity (account_id, sync_root_id, confirmed_at DESC, operation_id);";

/// One user-visible activity taken from a confirmed operation before it is compacted.
pub(super) struct Entry {
    operation_id: String,
    activity: ConfirmedActivity,
}

/// Compacts every confirmed operation of `snapshot` and returns the activities it had
/// not yet reported. Returns `None` when the snapshot was already compact.
pub(super) fn compact(snapshot: &mut InventorySnapshot) -> Option<Vec<Entry>> {
    let mut changed = false;
    let mut entries = Vec::new();
    for operation in &mut snapshot.pending_operations {
        if operation.state != OperationState::Confirmed
            || (operation.applied_effect.is_none() && operation.recovery_diagnostic.is_none())
        {
            continue;
        }
        // Confirmation always follows a verified applied effect, so an effect present
        // here means this operation was not reported yet.
        if operation.applied_effect.is_some() {
            entries.extend(entry(operation));
        }
        if !retains_prior_version(operation) {
            operation.recovery = None;
        }
        operation.applied_effect = None;
        operation.recovery_diagnostic = None;
        changed = true;
    }
    let before = snapshot.pending_operations.len();
    let newest = newest_confirmed(&snapshot.pending_operations);
    let mut index = 0;
    snapshot.pending_operations.retain(|operation| {
        let keep = operation.state != OperationState::Confirmed
            || retains_prior_version(operation)
            || newest.get(&operation.action) == Some(&index);
        index += 1;
        keep
    });
    changed |= snapshot.pending_operations.len() != before;
    changed.then_some(entries)
}

/// Position of the newest confirmed operation of each action, which on-demand waits and
/// verification read; ties keep the later position.
fn newest_confirmed(
    operations: &[PendingOperation],
) -> std::collections::BTreeMap<OperationAction, usize> {
    let mut newest = std::collections::BTreeMap::new();
    for (index, operation) in operations.iter().enumerate() {
        if operation.state != OperationState::Confirmed {
            continue;
        }
        newest
            .entry(operation.action)
            .and_modify(|current: &mut usize| {
                if operations[*current].updated_at.unix_millis <= operation.updated_at.unix_millis {
                    *current = index;
                }
            })
            .or_insert(index);
    }
    newest
}

/// A confirmed replacement exchanges the previous inode into the staging path, and when
/// no trash shares its mount that inode stays there. Its recovery record is the only
/// evidence that the staged entry is a retained prior version rather than an orphan.
fn retains_prior_version(operation: &PendingOperation) -> bool {
    matches!(
        operation.action,
        OperationAction::UpdateLocalContent | OperationAction::Materialize
    ) && operation.recovery.as_ref().is_some_and(|record| {
        record.local.state == crate::models::FileState::Present
            && record.stage_identity.is_some()
            && record.local_trash.is_none()
    })
}

/// Name and size as the user knows them, derived from the operation's effect and inputs.
fn entry(operation: &PendingOperation) -> Option<Entry> {
    use OperationAction as Action;
    if matches!(
        operation.action,
        Action::RegisterIdentity | Action::Adopt | Action::ConfirmBaseline
    ) {
        return None;
    }
    let effect = operation.applied_effect.as_ref()?;
    let record = operation.recovery.as_deref();
    let path_name = |path: &std::path::Path| {
        path.file_name()
            .map(|name| name.to_string_lossy().into_owned())
    };
    let local_name = effect
        .local
        .as_ref()
        .and_then(|local| local.path.as_deref())
        .and_then(path_name);
    let remote_name = effect
        .remote
        .as_ref()
        .and_then(|remote| match &remote.name {
            Evidence::Known(name) => Some(name.clone()),
            _ => None,
        });
    let name = match operation.action {
        Action::RenameRemote => {
            let previous = record.and_then(|record| match &record.remote.name {
                Evidence::Known(name) => Some(name.as_str()),
                _ => None,
            });
            match (previous, remote_name.as_deref()) {
                (Some(previous), Some(current)) => Some(format!("{previous} → {current}")),
                _ => remote_name.or(local_name),
            }
        }
        _ => local_name.or(remote_name),
    }
    .or_else(|| record.and_then(|record| record.command.name.clone()))
    .or_else(|| {
        record
            .and_then(|record| record.command.local_path.as_deref())
            .and_then(path_name)
    })?;
    let size = match operation.action {
        Action::Upload | Action::UpdateRemoteContent => {
            effect.remote.as_ref().map(|remote| &remote.size)
        }
        Action::Download | Action::UpdateLocalContent | Action::Materialize => {
            effect.local.as_ref().map(|local| &local.size)
        }
        _ => None,
    };
    Some(Entry {
        operation_id: operation.id.0.clone(),
        activity: ConfirmedActivity {
            action: operation.action,
            name,
            size: match size {
                Some(Evidence::Known(bytes)) => Some(*bytes),
                _ => None,
            },
            confirmed_at: operation.updated_at,
        },
    })
}

/// Records `entries` for the snapshot's scope and drops activities past the limit.
pub(super) fn record(
    connection: &Connection,
    snapshot: &InventorySnapshot,
    entries: &[Entry],
) -> rusqlite::Result<()> {
    if entries.is_empty() {
        return Ok(());
    }
    let account = &snapshot.identity.account_id.0;
    let root = &snapshot.identity.sync_root_id.0;
    let mut insert = connection.prepare_cached(
        "INSERT OR IGNORE INTO inventory_confirmed_activity
         (account_id, sync_root_id, operation_id, action, name, size, confirmed_at)
         VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7)",
    )?;
    for entry in entries {
        let action = serde_json::to_value(entry.activity.action)
            .ok()
            .and_then(|value| value.as_str().map(str::to_owned))
            .ok_or(rusqlite::Error::InvalidQuery)?;
        insert.execute(params![
            account,
            root,
            entry.operation_id,
            action,
            entry.activity.name,
            entry
                .activity
                .size
                .map(|size| i64::try_from(size).unwrap_or(i64::MAX)),
            entry.activity.confirmed_at.unix_millis,
        ])?;
    }
    connection.execute(
        "DELETE FROM inventory_confirmed_activity
         WHERE account_id = ?1 AND sync_root_id = ?2 AND operation_id NOT IN (
             SELECT operation_id FROM inventory_confirmed_activity
             WHERE account_id = ?1 AND sync_root_id = ?2
             ORDER BY confirmed_at DESC, operation_id LIMIT ?3)",
        params![account, root, HISTORY_LIMIT as i64],
    )?;
    Ok(())
}

/// Newest recorded activities of one scope, newest first.
pub(super) fn recent(
    connection: &Connection,
    account: &str,
    root: &str,
    limit: usize,
) -> rusqlite::Result<Vec<ConfirmedActivity>> {
    let mut statement = connection.prepare(
        "SELECT action, name, size, confirmed_at FROM inventory_confirmed_activity
         WHERE account_id = ?1 AND sync_root_id = ?2
         ORDER BY confirmed_at DESC, operation_id LIMIT ?3",
    )?;
    let rows = statement.query_map(
        params![account, root, i64::try_from(limit).unwrap_or(i64::MAX)],
        |row| {
            let action: String = row.get(0)?;
            let size: Option<i64> = row.get(2)?;
            Ok((
                action,
                row.get::<_, String>(1)?,
                size,
                row.get::<_, i64>(3)?,
            ))
        },
    )?;
    let mut result = Vec::new();
    for row in rows {
        let (action, name, size, confirmed_at) = row?;
        // An action this build does not know is skipped rather than failing the list.
        let Ok(action) = serde_json::from_value(serde_json::Value::String(action)) else {
            continue;
        };
        result.push(ConfirmedActivity {
            action,
            name,
            size: size.and_then(|size| u64::try_from(size).ok()),
            confirmed_at: crate::models::DateTime {
                unix_millis: confirmed_at,
            },
        });
    }
    Ok(result)
}

/// `PRAGMA user_version` once every stored record was compacted. Builds that predate it
/// ignore the pragma and still read compacted records, whose removed fields are null.
const COMPACTED_VERSION: i64 = 1;
/// Records rewritten per transaction while compacting an existing database.
const BATCH: i64 = 256;

/// Compacts records written before confirmation compacted them, one batch per
/// transaction so the write-ahead log stays small. Each batch is re-read under its
/// own write lock, so another connection compacting at the same time only repeats
/// no-op work.
pub(super) fn compact_stored(connection: &Connection) -> rusqlite::Result<()> {
    let version: i64 = connection.query_row("PRAGMA user_version", [], |row| row.get(0))?;
    if version >= COMPACTED_VERSION {
        return Ok(());
    }
    let mut after = 0_i64;
    loop {
        let transaction = rusqlite::Transaction::new_unchecked(
            connection,
            rusqlite::TransactionBehavior::Immediate,
        )?;
        let batch = {
            let mut statement = transaction.prepare(
                "SELECT record_id, snapshot_json, revision FROM inventory_items
                 WHERE record_id > ?1 ORDER BY record_id LIMIT ?2",
            )?;
            let rows = statement.query_map(params![after, BATCH], |row| {
                Ok((
                    row.get::<_, i64>(0)?,
                    row.get::<_, String>(1)?,
                    row.get::<_, i64>(2)?,
                ))
            })?;
            rows.collect::<rusqlite::Result<Vec<_>>>()?
        };
        let Some(last) = batch.last().map(|(record_id, ..)| *record_id) else {
            transaction.execute_batch(&format!("PRAGMA user_version = {COMPACTED_VERSION}"))?;
            return transaction.commit();
        };
        for (record_id, json, revision) in batch {
            // An unreadable record is left as it is: enumeration reports it, and
            // compaction never turns it into a different fact.
            let Ok(mut snapshot) = serde_json::from_str::<InventorySnapshot>(&json) else {
                continue;
            };
            let Some(entries) = compact(&mut snapshot) else {
                continue;
            };
            // A new revision tells every reader holding the old one that it changed.
            let revision = revision.saturating_add(1);
            snapshot.revision = u64::try_from(revision).unwrap_or(u64::MAX);
            let Ok(payload) = serde_json::to_string(&snapshot) else {
                continue;
            };
            transaction.execute(
                "UPDATE inventory_items SET snapshot_json = ?1, revision = ?2 WHERE record_id = ?3",
                params![payload, revision, record_id],
            )?;
            record(&transaction, &snapshot, &entries)?;
        }
        transaction.commit()?;
        after = last;
    }
}
