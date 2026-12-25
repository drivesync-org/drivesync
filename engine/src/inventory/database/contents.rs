//! Read-only summary of recorded scopes across every account database.

use super::models::{InventoryError, ScopeContents};
use crate::models::{AccountId, Path, RemoteId, SyncRootId};
use rusqlite::{params, Connection, OpenFlags, OptionalExtension};
use std::{collections::BTreeSet, ffi::OsString, os::unix::ffi::OsStringExt, time::Duration};

pub(in crate::inventory) fn recorded(
    directory: &std::path::Path,
    scopes: &BTreeSet<SyncRootId>,
) -> Result<Vec<ScopeContents>, InventoryError> {
    if scopes.is_empty() {
        return Ok(Vec::new());
    }
    Ok(std::fs::read_dir(directory)
        .map_err(|_| InventoryError::Unavailable)?
        .filter_map(|entry| Some(entry.ok()?.path()))
        .filter(|path| path.extension().is_some_and(|kind| kind == "sqlite3"))
        .filter_map(|path| read(&path, scopes).ok())
        .flatten()
        .collect())
}

fn read(
    path: &std::path::Path,
    scopes: &BTreeSet<SyncRootId>,
) -> rusqlite::Result<Vec<ScopeContents>> {
    let connection = Connection::open_with_flags(
        path,
        OpenFlags::SQLITE_OPEN_READ_ONLY
            | OpenFlags::SQLITE_OPEN_NO_MUTEX
            | OpenFlags::SQLITE_OPEN_NOFOLLOW,
    )?;
    connection.busy_timeout(Duration::from_secs(5))?;
    let account: String =
        connection.query_row("SELECT account_id FROM inventory_meta", [], |row| {
            row.get(0)
        })?;
    // The path index covers this query, so no record is decoded.
    let mut entries = connection.prepare(
        "SELECT local_path FROM inventory_items
         WHERE account_id = ?1 AND sync_root_id = ?2
           AND local_path IS NOT NULL AND instr(local_path, x'2f') = 0",
    )?;
    let mut found = Vec::new();
    for scope in scopes {
        let entries = entries
            .query_map(params![account, scope.0], |row| {
                Ok(Path::from(OsString::from_vec(row.get(0)?)))
            })?
            .collect::<rusqlite::Result<BTreeSet<Path>>>()?;
        if entries.is_empty() {
            continue;
        }
        let remote_root = connection
            .query_row(
                "SELECT remote_root_id FROM inventory_remote_checkpoints
                 WHERE account_id = ?1 AND sync_root_id = ?2",
                params![account, scope.0],
                |row| row.get(0),
            )
            .optional()?;
        found.push(ScopeContents {
            account_id: AccountId(account.clone()),
            sync_root_id: scope.clone(),
            remote_root: remote_root.map(RemoteId),
            entries,
        });
    }
    Ok(found)
}
