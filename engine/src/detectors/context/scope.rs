//! Private, disposable inventory image for a single capture horizon.
//! Only the join columns stay on the heap. Histories and conflict payloads are
//! fetched by ordinal only for items missing from both observation streams.
use super::*;
use crate::inventory::models::{
    BaselineState, InventorySnapshot, InventoryVersion, OperationState, ProjectionKind,
};
use crate::models::{FileKind, RemoteId};
use rusqlite::{params, Connection};

pub(super) struct ScopeRows {
    db: Connection,
    pub rows: Vec<JoinRow>,
    /// Inventory version read before the enumeration that filled this image.
    pub version: InventoryVersion,
}

pub(super) struct JoinRow {
    pub identity: FileIdentity,
    pub local_path: Option<Path>,
    pub state: BaselineState,
    pub projection: Option<ProjectionKind>,
    pub directory: bool,
    pub busy: bool,
    pub associated: bool,
    pub parents: Vec<RemoteId>,
    pub tombstone: Option<Box<RemoteState>>,
}

impl From<InventorySnapshot> for JoinRow {
    fn from(row: InventorySnapshot) -> Self {
        let retired = row.confirmed_trash_tombstone();
        let directory = row.baseline.local.as_ref().is_some_and(|l| {
            l.state == FileState::Present
                && l.kind == Evidence::Known(FileKind::Directory)
                && l.identity == row.identity.local_identity
        });
        let associated = row.baseline.state == BaselineState::Synced
            && row.baseline.local.is_some()
            && row
                .baseline
                .remote
                .as_ref()
                .is_some_and(|r| r.id == row.identity.remote_id)
            && matches!(row.identity.local_identity, Evidence::Known(_));
        let parents = match row.baseline.remote.as_ref().map(|r| &r.parents) {
            Some(Evidence::Known(ids)) => ids.clone(),
            _ => Vec::new(),
        };
        Self {
            directory,
            associated,
            parents,
            identity: row.identity,
            local_path: row.local_path,
            state: row.baseline.state,
            projection: row.baseline.projection,
            busy: row.pending_operations.iter().any(|op| {
                matches!(
                    op.state,
                    OperationState::Pending
                        | OperationState::Running
                        | OperationState::AppliedUnconfirmed
                )
            }),
            tombstone: if retired {
                row.baseline.remote.map(Box::new)
            } else {
                None
            },
        }
    }
}

fn unavailable(_: rusqlite::Error) -> ContextError {
    ContextError::InventoryUnavailable
}

impl ScopeRows {
    fn new(version: InventoryVersion) -> Result<Self, ContextError> {
        // An empty filename requests a private SQLite temporary database. Never
        // modify the durable Inventory connection's cache or transaction settings.
        let db = Connection::open("").map_err(unavailable)?;
        db.execute_batch("PRAGMA cache_size=-1024;
            CREATE TABLE image (ordinal INTEGER PRIMARY KEY, revision INTEGER NOT NULL, payload TEXT NOT NULL);
            BEGIN").map_err(unavailable)?;
        Ok(Self {
            db,
            rows: Vec::new(),
            version,
        })
    }

    fn push(&mut self, row: InventorySnapshot, json: &str) -> Result<(), ContextError> {
        self.db
            .prepare_cached("INSERT INTO image VALUES (?1,?2,?3)")
            .map_err(unavailable)?
            .execute(params![self.rows.len(), row.revision, json])
            .map_err(unavailable)?;
        self.rows.push(row.into());
        Ok(())
    }

    pub fn read(&self, ordinal: usize) -> Result<InventorySnapshot, ContextError> {
        let (revision, json): (u64, String) = self
            .db
            .prepare_cached("SELECT revision,payload FROM image WHERE ordinal=?1")
            .map_err(unavailable)?
            .query_row([ordinal], |r| Ok((r.get(0)?, r.get(1)?)))
            .map_err(unavailable)?;
        let mut row: InventorySnapshot =
            serde_json::from_str(&json).map_err(|_| ContextError::InventoryUnavailable)?;
        row.revision = revision;
        Ok(row)
    }
}

impl Context {
    /// Version of the Inventory as this Context reads it. Equal versions mean no record
    /// changed, so work derived from an enumeration at that version is still current.
    pub(super) fn inventory_version(&self) -> Result<InventoryVersion, ContextError> {
        self.inventory
            .version()
            .map_err(|_| ContextError::InventoryUnavailable)
    }

    pub(super) fn scope_rows(&self, trace: Trace<'_>) -> Result<ScopeRows, ContextError> {
        // Read before enumerating: an image stored under this version can only be older
        // than the records, never newer, because a write in between changes the next version.
        let mut image = ScopeRows::new(self.inventory_version()?)?;
        self.visit_encoded(trace, |row, json| image.push(row, json))?;
        image.db.execute_batch("COMMIT").map_err(unavailable)?;
        Ok(image)
    }

    /// Whether the Inventory is still at the version `image` was read from. Every committed
    /// write advances the version, a Portal remount that keeps revisions included, so the
    /// check needs no enumeration. A write outside this scope only causes a spare rebuild.
    pub(super) fn matches_inventory(&self, image: &ScopeRows) -> Result<bool, ContextError> {
        Ok(self.inventory_version()? == image.version)
    }
}
