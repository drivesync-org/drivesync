use super::Database;
use crate::{
    inventory::models::{
        AppliedEffect, Baseline, BaselineState, InventoryLookup, InventoryLookupStatus,
        InventoryScopeQuery, InventoryWrite, LocalState, OperationAction, OperationState,
        PendingOperation, PersistedEffect, ProjectionKind, RemoteState, WriteStatus,
    },
    models::{
        AccountId, DateTime, Evidence, FileIdentity, FileKind, FileState, Id, ItemId,
        LocalCapabilities, LocalIdentity, RemoteCapabilities, RemoteId, SyncRootId,
    },
};
use rusqlite::Connection;

fn database(account: &str) -> Database {
    Database::from_connection(
        Connection::open_in_memory().unwrap(),
        AccountId(account.into()),
    )
    .unwrap()
}

fn timestamp(value: i64) -> DateTime {
    DateTime { unix_millis: value }
}

fn identity(item: &str, remote: &str) -> FileIdentity {
    FileIdentity {
        account_id: AccountId("account-a".into()),
        sync_root_id: SyncRootId("root-a".into()),
        item_id: Some(ItemId(item.into())),
        remote_id: Some(RemoteId(remote.into())),
        local_identity: Evidence::Known(LocalIdentity {
            device_id: 7,
            inode: item.as_bytes()[0] as u64,
            mount_id: Some(2),
            birth_ns: None,
        }),
    }
}

fn pending(item: &str, operation: &str, state: OperationState, at: i64) -> PendingOperation {
    PendingOperation {
        id: Id(operation.into()),
        item_id: ItemId(item.into()),
        action: OperationAction::Upload,
        state,
        remote_id: None,
        applied_effect: None,
        idempotency_key: None,
        recovery: None,
        recovery_diagnostic: None,
        created_at: timestamp(at),
        updated_at: timestamp(at),
    }
}

fn write(
    item: &str,
    remote: &str,
    operation: &str,
    expected_revision: Option<u64>,
    effect: PersistedEffect,
    at: i64,
) -> InventoryWrite {
    InventoryWrite {
        operation_id: Id(operation.into()),
        item_id: ItemId(item.into()),
        identity: identity(item, remote),
        expected_revision,
        effect,
        recorded_at: timestamp(at),
    }
}

fn lookup(item_id: Option<&str>, remote_id: Option<&str>) -> InventoryLookup {
    InventoryLookup {
        account_id: AccountId("account-a".into()),
        sync_root_id: SyncRootId("root-a".into()),
        item_id: item_id.map(|id| ItemId(id.into())),
        remote_id: remote_id.map(|id| RemoteId(id.into())),
        local_identity: Evidence::NotCollected,
        local_path: None,
    }
}

fn insert_pending(db: &mut Database, item: &str, remote: &str) {
    let result = db.write(write(
        item,
        remote,
        &format!("operation-{item}"),
        Some(0),
        PersistedEffect::Pending(pending(
            item,
            &format!("operation-{item}"),
            OperationState::Pending,
            1,
        )),
        1,
    ));
    assert_eq!(result.status, WriteStatus::Written);
}

#[test]
fn lookup_is_scoped_and_requires_consistent_keys() {
    let mut db = database("account-a");
    insert_pending(&mut db, "item-a", "remote-a");
    insert_pending(&mut db, "item-b", "remote-b");

    let result = db.lookup(lookup(Some("item-a"), Some("remote-b")));
    assert_eq!(result.status, InventoryLookupStatus::Ambiguous);
    assert!(result.snapshot.is_none());

    let result = db.lookup(lookup(None, None));
    assert_eq!(result.status, InventoryLookupStatus::Error);

    let mut wrong_account = lookup(Some("item-a"), None);
    wrong_account.account_id = AccountId("account-b".into());
    assert_eq!(
        db.lookup(wrong_account).status,
        InventoryLookupStatus::Unavailable
    );
}

#[test]
fn revisions_prevent_lost_updates_and_baselines_require_verified_effects() {
    let mut db = database("account-a");
    let operation_id = "operation-item-a";
    let item_id = "item-a";

    let unscoped_create = db.write(write(
        item_id,
        "remote-a",
        operation_id,
        None,
        PersistedEffect::Pending(pending(item_id, operation_id, OperationState::Pending, 1)),
        1,
    ));
    assert_eq!(unscoped_create.status, WriteStatus::Rejected);

    let created = db.write(write(
        item_id,
        "remote-a",
        operation_id,
        Some(0),
        PersistedEffect::Pending(pending(item_id, operation_id, OperationState::Pending, 1)),
        1,
    ));
    assert_eq!(created.status, WriteStatus::Written);
    assert_eq!(created.revision, Some(1));

    let stale = db.write(write(
        item_id,
        "remote-a",
        operation_id,
        Some(0),
        PersistedEffect::Pending(pending(item_id, operation_id, OperationState::Running, 2)),
        2,
    ));
    assert_eq!(stale.status, WriteStatus::RevisionConflict);
    assert_eq!(stale.revision, Some(1));

    let running = db.write(write(
        item_id,
        "remote-a",
        operation_id,
        Some(1),
        PersistedEffect::Pending(pending(item_id, operation_id, OperationState::Running, 2)),
        2,
    ));
    assert_eq!(running.status, WriteStatus::Written);
    assert_eq!(running.revision, Some(2));

    let unverified = db.write(write(
        item_id,
        "remote-a",
        operation_id,
        Some(2),
        PersistedEffect::OperationApplied(AppliedEffect {
            local: None,
            remote: None,
            remote_id: Some(RemoteId("remote-a".into())),
            verified: false,
        }),
        3,
    ));
    assert_eq!(unverified.status, WriteStatus::Written);

    let baseline = Baseline {
        state: BaselineState::Synced,
        local: Some(local_state()),
        remote: Some(remote_state()),
        confirmed_at: Some(timestamp(4)),
        projection: Some(ProjectionKind::Native),
        adopted: false,
    };
    let rejected_confirmation = db.write(write(
        item_id,
        "remote-a",
        operation_id,
        unverified.revision,
        PersistedEffect::BaselineConfirmed {
            baseline: baseline.clone(),
            parent: None,
        },
        4,
    ));
    assert_eq!(rejected_confirmation.status, WriteStatus::Rejected);

    let verified = db.write(write(
        item_id,
        "remote-a",
        operation_id,
        rejected_confirmation.revision,
        PersistedEffect::OperationApplied(AppliedEffect {
            local: Some(local_state()),
            remote: Some(remote_state()),
            remote_id: Some(RemoteId("remote-a".into())),
            verified: true,
        }),
        5,
    ));
    assert_eq!(verified.status, WriteStatus::Rejected);
}

#[test]
fn verified_operation_can_confirm_a_baseline() {
    let mut db = database("account-a");
    let operation_id = "operation-item-a";
    let item_id = "item-a";
    insert_pending(&mut db, item_id, "remote-a");

    let running = db.write(write(
        item_id,
        "remote-a",
        operation_id,
        Some(1),
        PersistedEffect::Pending(pending(item_id, operation_id, OperationState::Running, 2)),
        2,
    ));
    let applied = db.write(write(
        item_id,
        "remote-a",
        operation_id,
        running.revision,
        PersistedEffect::OperationApplied(AppliedEffect {
            local: Some(local_state()),
            remote: Some(remote_state()),
            remote_id: Some(RemoteId("remote-a".into())),
            verified: true,
        }),
        3,
    ));
    assert_eq!(applied.status, WriteStatus::Written);

    let confirmed = db.write(write(
        item_id,
        "remote-a",
        operation_id,
        applied.revision,
        PersistedEffect::BaselineConfirmed {
            baseline: Baseline {
                state: BaselineState::Synced,
                local: Some(local_state()),
                remote: Some(remote_state()),
                confirmed_at: Some(timestamp(4)),
                projection: Some(ProjectionKind::Native),
                adopted: false,
            },
            parent: None,
        },
        4,
    ));
    assert_eq!(confirmed.status, WriteStatus::Written);

    let found = db.lookup(lookup(Some(item_id), Some("remote-a")));
    assert_eq!(found.status, InventoryLookupStatus::Found);
    let snapshot = found.snapshot.unwrap();
    assert_eq!(snapshot.revision, confirmed.revision.unwrap());
    assert_eq!(snapshot.baseline.state, BaselineState::Synced);
    assert_eq!(
        snapshot.pending_operations[0].state,
        OperationState::Confirmed
    );
    // The finished dispatch is compacted and its user-visible facts move to the history.
    assert!(snapshot.pending_operations[0].applied_effect.is_none());
    let scope = InventoryScopeQuery {
        account_id: AccountId("account-a".into()),
        sync_root_id: SyncRootId("root-a".into()),
    };
    let history = db.recent_activity(&scope, 10).unwrap();
    assert_eq!(history.len(), 1);
    assert_eq!(history[0].action, OperationAction::Upload);
    assert_eq!(history[0].name, "file.txt");
    assert_eq!(history[0].size, Some(12));
    assert_eq!(history[0].confirmed_at, timestamp(4));
}

/// A record written before confirmations were compacted, with two finished uploads.
fn legacy_snapshot(item: &str, at: i64) -> crate::inventory::models::InventorySnapshot {
    let effect = AppliedEffect {
        local: Some(local_state()),
        remote: Some(remote_state()),
        remote_id: Some(RemoteId(format!("remote-{item}"))),
        verified: true,
    };
    let confirmed = |operation: &str, at: i64| PendingOperation {
        applied_effect: Some(effect.clone()),
        ..pending(item, operation, OperationState::Confirmed, at)
    };
    crate::inventory::models::InventorySnapshot {
        identity: identity(item, &format!("remote-{item}")),
        baseline: Baseline::never_synced(),
        local_path: None,
        pending_operations: vec![
            confirmed(&format!("{item}-old"), at),
            confirmed(&format!("{item}-new"), at + 1),
            pending(item, &format!("{item}-failed"), OperationState::Failed, at),
        ],
        prior_conflict: None,
        revision: 3,
    }
}

#[test]
fn opening_compacts_stored_confirmations_once_and_keeps_their_history() {
    let connection = Connection::open_in_memory().unwrap();
    super::connection::initialize(&connection, &AccountId("account-a".into())).unwrap();
    for (record, item) in ["item-a", "item-b"].iter().enumerate() {
        let snapshot = legacy_snapshot(item, 10 * record as i64);
        connection
            .execute(
                "INSERT INTO inventory_items (account_id, sync_root_id, item_id, remote_id, snapshot_json, revision)
                 VALUES ('account-a', 'root-a', ?1, ?2, ?3, 3)",
                rusqlite::params![item, format!("remote-{item}"), serde_json::to_string(&snapshot).unwrap()],
            )
            .unwrap();
    }
    let db = Database::from_connection(connection, AccountId("account-a".into())).unwrap();
    let scope = InventoryScopeQuery {
        account_id: AccountId("account-a".into()),
        sync_root_id: SyncRootId("root-a".into()),
    };
    let records = db.enumerate(scope.clone()).unwrap();
    for record in &records {
        // The newest confirmation of each action stays, without its dispatch record;
        // other states are untouched.
        let states: Vec<_> = record
            .pending_operations
            .iter()
            .map(|operation| (operation.id.0.as_str(), operation.state))
            .collect();
        let item = record.identity.item_id.as_ref().unwrap().0.as_str();
        assert_eq!(
            states,
            [
                (format!("{item}-new").as_str(), OperationState::Confirmed),
                (format!("{item}-failed").as_str(), OperationState::Failed),
            ]
        );
        assert!(record.pending_operations[0].applied_effect.is_none());
        // Readers holding the old revision see that the record changed.
        assert_eq!(record.revision, 4);
    }
    let history = db.recent_activity(&scope, 10).unwrap();
    let order: Vec<_> = history
        .iter()
        .map(|activity| activity.confirmed_at.unix_millis)
        .collect();
    assert_eq!(order, [11, 10, 1, 0]);
    let version: i64 = db
        .connection
        .query_row("PRAGMA user_version", [], |row| row.get(0))
        .unwrap();
    assert_eq!(version, 1);
    // Already compacted: opening again rewrites nothing.
    let before = db.connection.total_changes();
    super::history::compact_stored(&db.connection).unwrap();
    assert_eq!(db.connection.total_changes(), before);
}

#[test]
fn confirmed_history_keeps_only_the_newest_activities() {
    let connection = Connection::open_in_memory().unwrap();
    super::connection::initialize(&connection, &AccountId("account-a".into())).unwrap();
    let limit = super::history::HISTORY_LIMIT;
    for index in 0..=limit / 2 {
        let item = format!("item-{index}");
        let snapshot = legacy_snapshot(&item, 10 * index as i64);
        connection
            .execute(
                "INSERT INTO inventory_items (account_id, sync_root_id, item_id, remote_id, snapshot_json, revision)
                 VALUES ('account-a', 'root-a', ?1, ?2, ?3, 3)",
                rusqlite::params![item, format!("remote-{item}"), serde_json::to_string(&snapshot).unwrap()],
            )
            .unwrap();
    }
    let db = Database::from_connection(connection, AccountId("account-a".into())).unwrap();
    let scope = InventoryScopeQuery {
        account_id: AccountId("account-a".into()),
        sync_root_id: SyncRootId("root-a".into()),
    };
    let history = db.recent_activity(&scope, usize::MAX).unwrap();
    assert_eq!(history.len(), limit);
    assert_eq!(
        history[0].confirmed_at.unix_millis,
        10 * (limit / 2) as i64 + 1
    );
    // Two activities per item: the oldest item's both fell out of the bounded history.
    assert!(history
        .iter()
        .all(|activity| activity.confirmed_at.unix_millis >= 10));
}

fn local_state() -> LocalState {
    LocalState {
        representation: crate::models::Evidence::Known(
            crate::placeholder::LocalRepresentation::Content,
        ),
        state: FileState::Present,
        path: Some("folder/file.txt".into()),
        name: Evidence::Known("file.txt".into()),
        parent: Evidence::Known("folder".into()),
        kind: Evidence::Known(FileKind::Regular),
        identity: Evidence::Known(LocalIdentity {
            device_id: 7,
            inode: 97,
            mount_id: Some(2),
            birth_ns: None,
        }),
        size: Evidence::Known(12),
        modified_at: Evidence::Known(timestamp(3)),
        changed_at: Evidence::NotCollected,
        checksum: Evidence::NotCollected,
        capabilities: Evidence::Known(LocalCapabilities {
            can_read: Evidence::Known(true),
            can_write: Evidence::Known(true),
            can_rename: Evidence::Known(true),
            can_delete: Evidence::Known(true),
        }),
    }
}

fn remote_state() -> RemoteState {
    RemoteState {
        state: FileState::Present,
        id: Some(RemoteId("remote-a".into())),
        name: Evidence::Known("file.txt".into()),
        parents: Evidence::Known(vec![RemoteId("parent-a".into())]),
        mime_type: Evidence::Known("text/plain".into()),
        size: Evidence::Known(12),
        checksum: Evidence::NotCollected,
        version: Evidence::Known(1),
        modified_time: Evidence::Known(timestamp(3)),
        trashed: Evidence::Known(false),
        capabilities: Evidence::Known(RemoteCapabilities {
            can_download: Evidence::Known(true),
            can_modify_content: Evidence::Known(true),
            can_rename: Evidence::Known(true),
            can_move: Evidence::Known(true),
            can_trash: Evidence::Known(true),
        }),
    }
}

#[test]
fn scoped_enumeration_includes_pending_and_fails_on_corruption_without_partial_results() {
    let mut db = database("account-a");
    insert_pending(&mut db, "item-a", "remote-a");
    insert_pending(&mut db, "item-b", "remote-b");
    let query = || InventoryScopeQuery {
        account_id: AccountId("account-a".into()),
        sync_root_id: SyncRootId("root-a".into()),
    };
    let mut other_root = write(
        "other-item",
        "other-remote",
        "other-operation",
        Some(0),
        PersistedEffect::Pending(pending(
            "other-item",
            "other-operation",
            OperationState::Pending,
            1,
        )),
        1,
    );
    other_root.identity.sync_root_id = SyncRootId("other".into());
    assert_eq!(db.write(other_root).status, WriteStatus::Written);
    let rows = db.enumerate(query()).unwrap();
    assert_eq!(rows.len(), 2);
    assert!(rows
        .iter()
        .all(|row| row.revision == 1 && row.pending_operations.len() == 1));
    let mut wrong = query();
    wrong.account_id = AccountId("account-b".into());
    assert!(db.enumerate(wrong).is_err());
    let mut other = query();
    other.sync_root_id = SyncRootId("other".into());
    assert_eq!(db.enumerate(other).unwrap().len(), 1);
    db.connection
        .execute(
            "UPDATE inventory_items SET snapshot_json = 'invalid' WHERE item_id = 'item-b'",
            [],
        )
        .unwrap();
    assert!(db.enumerate(query()).is_err());
}

#[test]
fn confirmed_current_location_is_indexed_without_replacing_historical_baseline() {
    let mut db = database("account-a");
    let baseline = Baseline {
        state: BaselineState::Synced,
        local: Some(local_state()),
        remote: Some(remote_state()),
        confirmed_at: Some(timestamp(1)),
        projection: Some(ProjectionKind::Native),
        adopted: false,
    };
    let initial_effect = AppliedEffect {
        local: baseline.local.clone(),
        remote: baseline.remote.clone(),
        remote_id: Some(RemoteId("remote-a".into())),
        verified: true,
    };
    assert_eq!(
        db.write(write(
            "item-a",
            "remote-a",
            "seed",
            Some(0),
            PersistedEffect::ConvergenceConfirmed {
                baseline: baseline.clone(),
                effect: Box::new(initial_effect),
                parent: None
            },
            1
        ))
        .status,
        WriteStatus::Written
    );
    let mut local = local_state();
    local.path = Some(crate::models::Path::from("new-location"));
    let mut registered = pending("item-a", "move", OperationState::Pending, 2);
    for (revision, effect) in [
        PersistedEffect::Pending(registered.clone()),
        {
            registered.state = OperationState::Running;
            PersistedEffect::Pending(registered)
        },
        PersistedEffect::OperationApplied(AppliedEffect {
            local: Some(local.clone()),
            remote: Some(remote_state()),
            remote_id: Some(RemoteId("remote-a".into())),
            verified: true,
        }),
    ]
    .into_iter()
    .enumerate()
    {
        assert_eq!(
            db.write(write(
                "item-a",
                "remote-a",
                "move",
                Some(revision as u64 + 1),
                effect,
                2
            ))
            .status,
            WriteStatus::Written
        );
    }
    let mut query = lookup(Some("item-a"), Some("remote-a"));
    query.local_path = local.path.clone();
    let snapshot = db.lookup(query).snapshot.unwrap();
    assert_eq!(snapshot.local_path, local.path);
    assert_eq!(snapshot.baseline, baseline);
}

#[test]
fn confirmed_trash_releases_only_the_live_path_index_and_keeps_history() {
    let mut db = database("account-a");
    let mut local = local_state();
    local.state = FileState::Absent;
    let mut remote = remote_state();
    remote.state = FileState::Absent;
    remote.trashed = Evidence::Known(true);
    let baseline = Baseline {
        state: BaselineState::Synced,
        local: Some(local.clone()),
        remote: Some(remote.clone()),
        confirmed_at: Some(timestamp(1)),
        projection: Some(ProjectionKind::Native),
        adopted: false,
    };
    let mut request = write(
        "item-a",
        "remote-a",
        "trash",
        Some(0),
        PersistedEffect::ConvergenceConfirmed {
            baseline: baseline.clone(),
            effect: Box::new(AppliedEffect {
                local: Some(local.clone()),
                remote: Some(remote),
                remote_id: Some(RemoteId("remote-a".into())),
                verified: true,
            }),
            parent: None,
        },
        1,
    );
    request.identity.local_identity = local.identity.clone();
    assert_eq!(db.write(request).status, WriteStatus::Written);
    let old = db
        .lookup(lookup(Some("item-a"), Some("remote-a")))
        .snapshot
        .unwrap();
    assert!(old.confirmed_trash_tombstone());
    assert_eq!(old.baseline, baseline);
    assert_eq!(old.local_path, local.path);
    let mut path = lookup(None, None);
    path.local_path = local.path.clone();
    assert_eq!(
        db.lookup(path.clone()).status,
        InventoryLookupStatus::NotFound
    );
    let mut create = write(
        "new-item",
        "new-remote",
        "register",
        Some(0),
        PersistedEffect::ItemRegistered {
            local_path: local.path,
        },
        2,
    );
    create.identity.local_identity = Evidence::Known(LocalIdentity {
        device_id: 7,
        inode: 999,
        mount_id: Some(2),
        birth_ns: Some(2),
    });
    assert_eq!(db.write(create).status, WriteStatus::Written);
    assert_eq!(
        db.lookup(path).snapshot.unwrap().identity.item_id,
        Some(ItemId("new-item".into()))
    );
    assert!(db
        .lookup(lookup(Some("item-a"), None))
        .snapshot
        .unwrap()
        .confirmed_trash_tombstone());
}

#[test]
fn reused_inode_is_disambiguated_only_by_known_incarnation_evidence() {
    let mut db = database("account-a");
    let identity = LocalIdentity {
        device_id: 7,
        inode: 123,
        mount_id: Some(2),
        birth_ns: Some(1),
    };
    for (item, remote, birth) in [("old", "old-remote", 1), ("new", "new-remote", 2)] {
        let mut request = write(
            item,
            remote,
            item,
            Some(0),
            PersistedEffect::ItemRegistered { local_path: None },
            1,
        );
        request.identity.local_identity = Evidence::Known(LocalIdentity {
            birth_ns: Some(birth),
            ..identity.clone()
        });
        assert_eq!(db.write(request).status, WriteStatus::Written);
    }
    for (birth, expected) in [(1, "old"), (2, "new")] {
        let mut query = lookup(None, None);
        query.local_identity = Evidence::Known(LocalIdentity {
            birth_ns: Some(birth),
            ..identity.clone()
        });
        assert_eq!(
            db.lookup(query).snapshot.unwrap().identity.item_id,
            Some(ItemId(expected.into()))
        );
    }
    let mut query = lookup(None, None);
    query.local_identity = Evidence::Known(LocalIdentity {
        birth_ns: None,
        ..identity
    });
    assert_eq!(db.lookup(query).status, InventoryLookupStatus::Ambiguous);
}

#[test]
fn initial_scope_completion_is_durable_and_bound_to_the_root_incarnation() {
    let mut db = database("account-a");
    let root = SyncRootId("root-a".into());
    let id = LocalIdentity {
        device_id: 7,
        inode: 3,
        mount_id: Some(2),
        birth_ns: None,
    };
    insert_pending(&mut db, "item", "remote");
    let before = db.lookup(lookup(Some("item"), None));
    assert!(!db.initial_scope(&root, &id, false).unwrap());
    assert!(db.initial_scope(&root, &id, true).unwrap());
    let connection = db.connection;
    let mut reopened =
        Database::from_connection(connection, AccountId("account-a".into())).unwrap();
    assert!(reopened.initial_scope(&root, &id, false).unwrap());
    assert!(!reopened
        .initial_scope(&SyncRootId("root-b".into()), &id, false)
        .unwrap());
    let changed = LocalIdentity {
        inode: 4,
        ..id.clone()
    };
    assert!(reopened.initial_scope(&root, &changed, false).is_err());
    assert_eq!(reopened.lookup(lookup(Some("item"), None)), before);
    let pending_root = SyncRootId("root-c".into());
    assert!(!reopened.initial_scope(&pending_root, &id, false).unwrap());
    reopened
        .connection
        .execute_batch("PRAGMA query_only=ON")
        .unwrap();
    assert!(reopened.initial_scope(&pending_root, &id, true).is_err());
    reopened
        .connection
        .execute_batch("PRAGMA query_only=OFF")
        .unwrap();
    assert!(!reopened.initial_scope(&pending_root, &id, false).unwrap());
    let mut other = database("account-b");
    assert!(!other.initial_scope(&root, &id, false).unwrap());
}

#[test]
fn a_held_remote_id_rejects_another_item_through_its_index() {
    let mut db = database("account-a");
    insert_pending(&mut db, "item-a", "remote-a");
    let result = db.write(write(
        "item-b",
        "remote-a",
        "operation-b",
        Some(0),
        PersistedEffect::Pending(pending("item-b", "operation-b", OperationState::Pending, 1)),
        1,
    ));
    assert_eq!(result.status, WriteStatus::RevisionConflict);
    insert_pending(&mut db, "item-b", "remote-b");

    // Every operation writes several times; a plan that walks the scope made the
    // first synchronization of a large Drive quadratic in its item count.
    let plan = db
        .connection
        .prepare(&format!(
            "EXPLAIN QUERY PLAN {}",
            super::write::COLLISION_QUERY
        ))
        .unwrap()
        .query_map(
            rusqlite::params![
                "account-a",
                "root-a",
                "item-a",
                "remote-a",
                b"path".to_vec()
            ],
            |row| row.get::<_, String>(3),
        )
        .unwrap()
        .collect::<Result<Vec<_>, _>>()
        .unwrap();
    let searches = plan
        .iter()
        .filter(|step| step.starts_with("SEARCH"))
        .collect::<Vec<_>>();
    assert_eq!(searches.len(), 2, "{plan:?}");
    assert!(
        searches.iter().any(|step| step.contains("remote_id=?")),
        "{plan:?}"
    );
    assert!(
        searches.iter().any(|step| step.contains("local_path=?")),
        "{plan:?}"
    );
}

#[test]
fn a_renumbered_root_device_moves_settled_item_identities_with_it() {
    let mut db = database("account-a");
    let root = SyncRootId("root-a".into());
    let admitted = LocalIdentity {
        device_id: 7,
        inode: 3,
        mount_id: None,
        birth_ns: None,
    };
    let baseline = Baseline {
        state: BaselineState::Synced,
        local: Some(local_state()),
        remote: Some(remote_state()),
        confirmed_at: Some(timestamp(1)),
        projection: Some(ProjectionKind::Native),
        adopted: false,
    };
    let settled = db.write(write(
        "item-a",
        "remote-a",
        "seed",
        Some(0),
        PersistedEffect::ConvergenceConfirmed {
            baseline: baseline.clone(),
            effect: Box::new(AppliedEffect {
                local: baseline.local.clone(),
                remote: baseline.remote.clone(),
                remote_id: Some(RemoteId("remote-a".into())),
                verified: true,
            }),
            parent: None,
        },
        1,
    ));
    assert_eq!(settled.status, WriteStatus::Written);
    insert_pending(&mut db, "item-p", "remote-p");
    // The first page ends on unsettled records which must be skipped, not retried.
    for index in 0..256 {
        insert_pending(
            &mut db,
            &format!("pending-{index}"),
            &format!("remote-{index}"),
        );
    }
    let mut elsewhere = write(
        "item-x",
        "remote-x",
        "item-x",
        Some(0),
        PersistedEffect::ItemRegistered { local_path: None },
        1,
    );
    elsewhere.identity.local_identity = Evidence::Known(LocalIdentity {
        device_id: 9,
        inode: 120,
        mount_id: Some(2),
        birth_ns: None,
    });
    assert_eq!(db.write(elsewhere).status, WriteStatus::Written);
    assert!(db.initial_scope(&root, &admitted, true).unwrap());

    // The admitted root comes back with a new device number after a reboot.
    let remounted = LocalIdentity {
        device_id: 8,
        ..admitted
    };
    db.rebind_admitted_scope(&root, &remounted, false).unwrap();
    assert!(db.initial_scope(&root, &remounted, false).unwrap());

    let device = |item: &str, db: &Database| {
        let snapshot = db.lookup(lookup(Some(item), None)).snapshot.unwrap();
        let Evidence::Known(identity) = &snapshot.identity.local_identity else {
            panic!("identity is known");
        };
        (identity.device_id, snapshot)
    };
    let (settled_device, snapshot) = device("item-a", &db);
    assert_eq!(settled_device, 8);
    assert_eq!(snapshot.revision, settled.revision.unwrap());
    let Some(Evidence::Known(baseline_identity)) =
        snapshot.baseline.local.as_ref().map(|l| &l.identity)
    else {
        panic!("baseline identity is known");
    };
    assert_eq!(baseline_identity.device_id, 8);
    assert_eq!(baseline_identity.inode, 97);
    let mut by_identity = lookup(None, None);
    by_identity.local_identity = snapshot.identity.local_identity.clone();
    assert_eq!(
        db.lookup(by_identity).snapshot.unwrap().identity.item_id,
        Some(ItemId("item-a".into()))
    );
    // Unfinished work keeps its recorded evidence; a native root may hold other mounts.
    assert_eq!(device("item-p", &db).0, 7);
    assert_eq!(device("item-x", &db).0, 9);

    // Under Document Portal FUSE every entry has the mount's device number, so any other
    // number is left over from an earlier mount, even when the root itself is unchanged.
    db.rebind_admitted_scope(&root, &remounted, true).unwrap();
    assert_eq!(device("item-x", &db).0, 8);
    assert_eq!(device("item-p", &db).0, 7);
    assert_eq!(device("item-a", &db).0, 8);
}
