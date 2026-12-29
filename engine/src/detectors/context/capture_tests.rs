use super::tests::{context, local_observation};
use super::*;
use std::collections::BTreeSet;

use crate::{
    detectors::observation::models::{CaptureEntries, ScopeCapture},
    inventory::models::*,
    models::{Id, ItemId, LocalIdentity, RemoteId},
};

pub(super) fn local(path: &str, inode: u64, directory: bool) -> LocalObservation {
    let mut entry = local_observation();
    let path = Path::from(path);
    entry.path = Some(path.clone());
    entry.parent = Evidence::Known(path.parent().unwrap().to_path_buf());
    entry.name = Evidence::Known(path.file_name().unwrap().to_str().unwrap().into());
    entry.identity = Evidence::Known(LocalIdentity {
        device_id: 1,
        inode,
        mount_id: None,
        birth_ns: None,
    });
    entry.kind = Evidence::Known(if directory {
        crate::models::FileKind::Directory
    } else {
        crate::models::FileKind::Regular
    });
    entry
}
pub(super) fn remote(id: &str, name: &str, parent: &str, directory: bool) -> RemoteObservation {
    RemoteObservation {
        scope: super::tests::scope(),
        state: FileState::Present,
        remote_id: Some(RemoteId(id.into())),
        name: Evidence::Known(name.into()),
        parents: Evidence::Known(vec![RemoteId(parent.into())]),
        mime_type: Evidence::Known(
            if directory {
                "application/vnd.google-apps.folder"
            } else {
                "text/plain"
            }
            .into(),
        ),
        size: Evidence::Known(7),
        checksum: local_observation().checksum,
        version: Evidence::Known(1),
        modified_time: Evidence::NotCollected,
        trashed: Evidence::Known(false),
        capabilities: Evidence::NotCollected,
        observed_at: crate::models::DateTime { unix_millis: 10 },
        coverage: ObservationCoverage::Complete,
    }
}

#[test]
fn forest_projection_rejects_cycles_missing_parents_and_accepts_deep_trees() {
    use super::capture::projected_paths;
    let mut entries = vec![
        remote("a", "a", "b", true),
        remote("b", "b", "a", true),
        remote("child", "child", "a", false),
        remote("orphan", "orphan", "missing", false),
        remote("good", "good", "root", false),
    ];
    for i in 0..512 {
        entries.push(remote(
            &format!("d{i}"),
            "d",
            &if i == 0 {
                "root".into()
            } else {
                format!("d{}", i - 1)
            },
            true,
        ));
    }
    let index = entries
        .iter()
        .map(|e| (e.remote_id.clone().unwrap(), e))
        .collect();
    let names = entries
        .iter()
        .map(|e| {
            (
                e.remote_id.clone().unwrap(),
                if let Evidence::Known(n) = &e.name {
                    n.clone()
                } else {
                    unreachable!()
                },
            )
        })
        .collect();
    let paths = projected_paths(&index, &RemoteId("root".into()), &names);
    assert_eq!(paths.len(), 513);
    assert_eq!(paths[&RemoteId("good".into())], Path::from("good"));
    assert_eq!(paths[&RemoteId("d511".into())].components().count(), 512);
}
pub(super) fn round(
    context: &Context,
    generation: u64,
    coverage: ObservationCoverage,
    entries: CaptureEntries,
) -> ScopeCapture {
    ScopeCapture {
        collect_epoch: 0,
        account_id: context.config.account_id.clone(),
        provider_id: context.config.provider_id.clone(),
        sync_root_id: context.config.sync_root_id.clone(),
        local_root: context.config.local_root.0.clone(),
        remote_root_id: context.config.remote_root_id.clone(),
        generation,
        coverage,
        observed_at: crate::models::DateTime { unix_millis: 10 },
        entries,
    }
}
fn seed(context: &Context, local: LocalObservation, remote: RemoteObservation) {
    let projection = if matches!(
        local.representation,
        Evidence::Known(crate::placeholder::LocalRepresentation::Placeholder(_))
    ) {
        ProjectionKind::RemoteOnlyShortcut
    } else if crate::projections::workspace(&remote_state(remote.clone())) {
        ProjectionKind::NativeDocumentShortcut
    } else {
        ProjectionKind::Native
    };
    let item = ItemId(remote.remote_id.as_ref().unwrap().0.clone());
    let identity = FileIdentity {
        account_id: context.config.account_id.clone(),
        sync_root_id: context.config.sync_root_id.clone(),
        item_id: Some(item.clone()),
        remote_id: remote.remote_id.clone(),
        local_identity: local.identity.clone(),
    };
    let baseline = Baseline {
        state: BaselineState::Synced,
        local: Some(local_state(local)),
        remote: Some(remote_state(remote)),
        confirmed_at: Some(crate::models::DateTime { unix_millis: 1 }),
        projection: Some(projection),
        adopted: false,
    };
    let pending = PendingOperation {
        id: Id(item.0.clone()),
        item_id: item.clone(),
        action: OperationAction::Upload,
        state: OperationState::Pending,
        remote_id: identity.remote_id.clone(),
        applied_effect: None,
        idempotency_key: None,
        recovery: None,
        recovery_diagnostic: None,
        created_at: crate::models::DateTime { unix_millis: 1 },
        updated_at: crate::models::DateTime { unix_millis: 1 },
    };
    let mut running = pending.clone();
    running.state = OperationState::Running;
    for (index, effect) in [
        PersistedEffect::Pending(pending),
        PersistedEffect::Pending(running),
        PersistedEffect::OperationApplied(AppliedEffect {
            local: baseline.local.clone(),
            remote: baseline.remote.clone(),
            remote_id: identity.remote_id.clone(),
            verified: true,
        }),
        PersistedEffect::BaselineConfirmed {
            baseline,
            parent: None,
        },
    ]
    .into_iter()
    .enumerate()
    {
        assert_eq!(
            context
                .inventory
                .write(InventoryWrite {
                    operation_id: Id(item.0.clone()),
                    item_id: item.clone(),
                    identity: identity.clone(),
                    expected_revision: Some(index as u64),
                    effect,
                    recorded_at: crate::models::DateTime { unix_millis: 1 }
                })
                .status,
            WriteStatus::Written
        );
    }
}

#[test]
fn portal_remount_tree_refresh_requires_verified_admission_and_preserves_inventory() {
    for verified in [false, true] {
        for changed_fields in 1..=4 {
            let (mut context, _directory) = context();
            context.config.verified_portal_root = verified;
            let mut locals = vec![
                local("folder", 1, true),
                local("folder/nested", 2, true),
                local("folder/nested/file", 3, false),
            ];
            let mut remotes = vec![
                remote("folder-id", "folder", "drive-root", true),
                remote("nested-id", "nested", "folder-id", true),
                remote("file-id", "file", "nested-id", false),
            ];
            let mut reference = local("folder/nested/Document.dsgdoc", 4, false);
            let mut document = remote("reference-id", "Document", "nested-id", false);
            document.mime_type = Evidence::Known("application/vnd.google-apps.document".into());
            document.checksum = Evidence::NotApplicable;
            document.size = Evidence::NotApplicable;
            let identity = FileIdentity {
                account_id: context.config.account_id.clone(),
                sync_root_id: context.config.sync_root_id.clone(),
                item_id: Some(ItemId("reference-id".into())),
                remote_id: document.remote_id.clone(),
                local_identity: reference.identity.clone(),
            };
            let descriptor = crate::providers::native::reference(
                &identity,
                "application/vnd.google-apps.document",
            )
            .unwrap();
            let bytes = descriptor.encode().unwrap();
            let mut digest = crate::providers::ContentStrategy::Sha256.start();
            digest.update(&bytes);
            reference.size = Evidence::Known(bytes.len() as u64);
            reference.checksum = Evidence::Known(digest.finish());
            reference.representation = Evidence::Known(
                crate::placeholder::LocalRepresentation::NativeReference(Box::new(descriptor)),
            );
            locals.push(reference);
            remotes.push(document);
            let mut placeholder = local("folder/nested/binary.dsync", 5, false);
            let binary = remote("placeholder-id", "binary", "nested-id", false);
            let descriptor = crate::placeholder::Placeholder::new(
                crate::placeholder::PlaceholderIdentity {
                    account_id: context.config.account_id.clone(),
                    provider_id: context.config.provider_id.clone(),
                    sync_root_id: context.config.sync_root_id.clone(),
                    item_id: ItemId("placeholder-id".into()),
                    remote_id: binary.remote_id.clone().unwrap(),
                },
                crate::placeholder::ContentSource::Download,
            )
            .unwrap();
            let bytes = descriptor.encode().unwrap();
            let mut digest = crate::providers::ContentStrategy::Sha256.start();
            digest.update(&bytes);
            placeholder.size = Evidence::Known(bytes.len() as u64);
            placeholder.checksum = Evidence::Known(digest.finish());
            placeholder.representation = Evidence::Known(
                crate::placeholder::LocalRepresentation::Placeholder(Box::new(descriptor)),
            );
            locals.push(placeholder);
            remotes.push(binary);
            for (local, remote) in locals.iter().cloned().zip(remotes.iter().cloned()) {
                seed(&context, local, remote);
            }
            let before = context.snapshots().unwrap();
            context
                .build_capture(round(
                    &context,
                    1,
                    ObservationCoverage::Complete,
                    CaptureEntries::remote(remotes),
                ))
                .unwrap();
            let remounted = locals
                .into_iter()
                .map(|mut entry| {
                    if let Evidence::Known(identity) = &mut entry.identity {
                        if changed_fields == 1 || changed_fields == 4 {
                            identity.device_id = 200;
                        }
                        if changed_fields == 2 || changed_fields == 4 {
                            identity.inode += 1000;
                        }
                        if changed_fields == 3 || changed_fields == 4 {
                            identity.mount_id = Some(300);
                        }
                    }
                    entry
                })
                .collect();
            let files = context
                .build_capture(round(
                    &context,
                    1,
                    ObservationCoverage::Complete,
                    CaptureEntries::local(remounted),
                ))
                .unwrap();
            let associated: Vec<_> = files
                .iter()
                .filter(|file| file.identity.item_id.is_some())
                .collect();
            assert_eq!(associated.len(), 5);
            if verified {
                assert_eq!(
                    files.len(),
                    5,
                    "each revalidated slot has exactly one candidate"
                );
            }
            for file in associated {
                if verified {
                    assert_eq!(file.local.state, FileState::Present);
                    assert_eq!(file.environment.local_replacement, Evidence::Known(true));
                    assert_ne!(file.identity.local_identity, file.local.identity);
                } else if file.baseline.local.as_ref().unwrap().kind
                    == Evidence::Known(crate::models::FileKind::Directory)
                    || file.baseline.projection == Some(ProjectionKind::RemoteOnlyShortcut)
                {
                    assert_eq!(file.local.state, FileState::Unknown);
                }
            }
            // Context proposes metadata verification; it cannot rewrite saved identities or baselines.
            assert_eq!(context.snapshots().unwrap(), before);
        }
    }
}
#[test]
fn empty_captures_resolve_unilateral_destinations_without_assigning_identity() {
    let (context, directory) = context();
    assert!(context
        .build_capture(round(
            &context,
            1,
            ObservationCoverage::Complete,
            CaptureEntries::local(vec![])
        ))
        .unwrap()
        .is_empty());
    let files = context
        .build_capture(round(
            &context,
            1,
            ObservationCoverage::Complete,
            CaptureEntries::remote(vec![remote("r", "file", "drive-root", false)]),
        ))
        .unwrap();
    assert_eq!(files[0].local.state, FileState::Absent);
    assert_eq!(files[0].local.path, Some(Path::from("file")));
    assert_eq!(
        files[0].environment.destination_local_occupied,
        Evidence::Known(false)
    );
    assert!(files[0].identity.item_id.is_none());
    assert_eq!(files[0].baseline.state, BaselineState::NeverSynced);
    let files = context
        .build_capture(round(
            &context,
            2,
            ObservationCoverage::Complete,
            CaptureEntries::local(vec![local("other", 1, false)]),
        ))
        .unwrap();
    let file = files
        .iter()
        .find(|f| f.local.path == Some(Path::from("other")))
        .unwrap();
    assert_eq!(file.remote.state, FileState::Absent);
    assert_eq!(
        file.environment.destination_remote_matches,
        Evidence::Known(vec![])
    );
    std::fs::remove_dir_all(directory).unwrap();
}
#[test]
fn duplicate_names_are_candidates_and_collisions_never_a_persisted_join() {
    let (context, directory) = context();
    context
        .build_capture(round(
            &context,
            1,
            ObservationCoverage::Complete,
            CaptureEntries::local(vec![local("file", 1, false)]),
        ))
        .unwrap();
    let files = context
        .build_capture(round(
            &context,
            1,
            ObservationCoverage::Complete,
            CaptureEntries::remote(vec![
                remote("r1", "file", "drive-root", false),
                remote("r2", "file", "drive-root", false),
            ]),
        ))
        .unwrap();
    let file = files.iter().find(|f| f.remote.id.is_none()).unwrap();
    assert_eq!(file.association_candidates.len(), 2);
    assert_eq!(
        file.environment.destination_remote_matches,
        Evidence::Known(vec![RemoteId("r1".into()), RemoteId("r2".into())])
    );
    assert_eq!(file.remote.state, FileState::Unknown);
    assert!(files
        .iter()
        .all(|f| f.identity.item_id.is_none() && !f.initial_association_authorized));
    assert!(context.snapshots().unwrap().is_empty());
    std::fs::remove_dir_all(directory).unwrap();
}
#[test]
fn nested_associated_parents_resolve_both_destinations_at_three_levels() {
    let (context, directory) = context();
    let locals = vec![
        local("a", 1, true),
        local("a/b", 2, true),
        local("a/b/c", 3, true),
        local("a/b/c/file", 4, false),
    ];
    let remotes = vec![
        remote("a", "a", "drive-root", true),
        remote("b", "b", "a", true),
        remote("c", "c", "b", true),
        remote("file", "file", "c", false),
    ];
    for (l, r) in locals.iter().zip(&remotes) {
        seed(&context, l.clone(), r.clone());
    }
    let before = context.snapshots().unwrap();
    context
        .build_capture(round(
            &context,
            1,
            ObservationCoverage::Complete,
            CaptureEntries::local(locals),
        ))
        .unwrap();
    let files = context
        .build_capture(round(
            &context,
            1,
            ObservationCoverage::Complete,
            CaptureEntries::remote(remotes),
        ))
        .unwrap();
    let file = files
        .iter()
        .find(|f| f.identity.remote_id == Some(RemoteId("file".into())))
        .unwrap();
    assert_eq!(
        file.environment.destination_local_parent,
        Evidence::Known(Path::from("a/b/c"))
    );
    assert_eq!(
        file.environment.destination_remote_parent_id,
        Evidence::Known(RemoteId("c".into()))
    );
    assert_eq!(
        file.environment.destination_local_occupied,
        Evidence::Known(true)
    );
    assert_eq!(context.snapshots().unwrap(), before);
    std::fs::remove_dir_all(directory).unwrap();
}
#[test]
fn reopened_records_are_revisited_and_remote_omission_is_unknown() {
    let (context, directory) = context();
    seed(
        &context,
        local("file", 1, false),
        remote("file", "file", "drive-root", false),
    );
    let before = context.snapshots().unwrap();
    let config = ContextConfig {
        verified_portal_root: false,
        on_demand: false,
        inventory_directory: directory.clone(),
        inventory_activity: None,
        account_id: context.config.account_id.clone(),
        provider_id: context.config.provider_id.clone(),
        sync_root_id: context.config.sync_root_id.clone(),
        local_root: context.config.local_root.clone(),
        remote_root_id: context.config.remote_root_id.clone(),
        local_root_available: true,
        remote_available: true,
        trash_propagation_authorized: false,
        initial_association_authorized: false,
        former: None,
        hidden: None,
    };
    drop(context);
    let context = Context::open(config).unwrap();
    context
        .build_capture(round(
            &context,
            1,
            ObservationCoverage::Complete,
            CaptureEntries::local(vec![]),
        ))
        .unwrap();
    let files = context
        .build_capture(round(
            &context,
            1,
            ObservationCoverage::Complete,
            CaptureEntries::remote(vec![]),
        ))
        .unwrap();
    assert_eq!(files.len(), 1);
    assert_eq!(files[0].local.state, FileState::Absent);
    assert_eq!(files[0].remote.state, FileState::Unknown);
    assert_eq!(files[0].inventory_revision, Some(4));
    let files = context
        .build_capture(round(
            &context,
            2,
            ObservationCoverage::Complete,
            CaptureEntries::local(vec![local("other", 2, false)]),
        ))
        .unwrap();
    let other = files
        .iter()
        .find(|file| file.local.path == Some(Path::from("other")))
        .unwrap();
    assert_eq!(other.remote.state, FileState::Unknown);
    assert_eq!(
        other.environment.destination_remote_matches,
        Evidence::NotCollected
    );
    assert_eq!(context.snapshots().unwrap(), before);
    std::fs::remove_dir_all(directory).unwrap();
}
#[test]
fn partial_and_failed_rounds_invalidate_free_destinations_and_absence() {
    let (context, directory) = context();
    seed(
        &context,
        local("known", 1, false),
        remote("known", "known", "drive-root", false),
    );
    context
        .build_capture(round(
            &context,
            1,
            ObservationCoverage::Complete,
            CaptureEntries::local(vec![]),
        ))
        .unwrap();
    for (generation, coverage) in [
        (2, ObservationCoverage::Partial),
        (3, ObservationCoverage::Unavailable),
    ] {
        let files = context
            .build_capture(round(
                &context,
                generation,
                coverage,
                CaptureEntries::local(vec![]),
            ))
            .unwrap();
        assert_ne!(files[0].local.state, FileState::Absent);
        assert_eq!(
            files[0].environment.destination_local_occupied,
            Evidence::NotCollected
        );
    }
    std::fs::remove_dir_all(directory).unwrap();
}
#[test]
fn captures_reject_crossed_scopes_duplicates_and_stale_generations() {
    let (context, directory) = context();
    let valid = round(
        &context,
        1,
        ObservationCoverage::Complete,
        CaptureEntries::local(vec![]),
    );
    for field in 0..5 {
        let mut invalid = valid.clone();
        match field {
            0 => invalid.account_id.0.push('x'),
            1 => invalid.provider_id.0.push('x'),
            2 => invalid.sync_root_id.0.push('x'),
            3 => invalid.local_root.push("other"),
            _ => invalid.remote_root_id.0.push('x'),
        }
        assert_eq!(
            context.build_capture(invalid),
            Err(ContextError::ScopeMismatch)
        );
    }
    context.build_capture(valid.clone()).unwrap();
    assert_eq!(
        context.build_capture(valid),
        Err(ContextError::InvalidCapture)
    );
    let entry = local("file", 1, false);
    assert_eq!(
        context.build_capture(round(
            &context,
            2,
            ObservationCoverage::Complete,
            CaptureEntries::local(vec![entry.clone(), entry])
        )),
        Err(ContextError::InvalidCapture)
    );
    std::fs::remove_dir_all(directory).unwrap();
}
#[test]
fn moved_inode_or_replaced_path_never_proves_a_logical_items_absence_or_identity() {
    let (context, directory) = context();
    seed(
        &context,
        local("old", 1, false),
        remote("file", "old", "drive-root", false),
    );
    let files = context
        .build_capture(round(
            &context,
            1,
            ObservationCoverage::Complete,
            CaptureEntries::local(vec![local("new", 1, false)]),
        ))
        .unwrap();
    assert!(files
        .iter()
        .filter(|f| f.identity.item_id.is_some())
        .all(|f| f.local.state == FileState::Unknown));
    let files = context
        .build_capture(round(
            &context,
            2,
            ObservationCoverage::Complete,
            CaptureEntries::local(vec![local("old", 99, true)]),
        ))
        .unwrap();
    assert!(files
        .iter()
        .filter(|f| f.identity.item_id.is_some())
        .all(|f| f.local.state == FileState::Unknown));
    let ambiguous = |files: &[File]| {
        files
            .iter()
            .any(|f| f.inventory_lookup == InventoryLookupStatus::Ambiguous)
    };
    // Only the record waits while the remote side has not answered.
    assert!(!ambiguous(&files));
    let files = context
        .build_capture(round(
            &context,
            1,
            ObservationCoverage::Complete,
            CaptureEntries::remote(vec![remote("file", "old", "drive-root", false)]),
        ))
        .unwrap();
    assert!(ambiguous(&files));
    assert!(files
        .iter()
        .filter(|f| f.identity.item_id.is_some())
        .all(|f| f.local.state == FileState::Unknown));
    std::fs::remove_dir_all(directory).unwrap();
}

#[test]
fn unresolved_remote_identity_blocks_absence_even_when_the_listing_is_complete() {
    let (context, directory) = context();
    context
        .build_capture(round(
            &context,
            1,
            ObservationCoverage::Complete,
            CaptureEntries::local(vec![local("file", 1, false)]),
        ))
        .unwrap();
    let mut unknown = remote("inaccessible", "old-name", "drive-root", false);
    unknown.state = FileState::Unknown;
    unknown.name = Evidence::NotCollected;
    unknown.parents = Evidence::NotCollected;
    let files = context
        .build_capture(round(
            &context,
            1,
            ObservationCoverage::Complete,
            CaptureEntries::remote(vec![unknown]),
        ))
        .unwrap();
    let file = files
        .iter()
        .find(|f| f.local.path == Some(Path::from("file")))
        .unwrap();
    assert_eq!(file.remote.state, FileState::Unknown);
    assert_eq!(
        file.environment.destination_remote_matches,
        Evidence::NotCollected
    );
    std::fs::remove_dir_all(directory).unwrap();
}

#[test]
fn three_level_unassociated_tree_gathers_candidates_but_keeps_nested_destinations_unresolved() {
    let (context, directory) = context();
    let locals = vec![
        local("a", 1, true),
        local("a/b", 2, true),
        local("a/b/c", 3, true),
        local("a/b/c/file", 4, false),
    ];
    context
        .build_capture(round(
            &context,
            1,
            ObservationCoverage::Complete,
            CaptureEntries::local(locals),
        ))
        .unwrap();
    let remotes = vec![
        remote("a", "a", "drive-root", true),
        remote("b", "b", "a", true),
        remote("c", "c", "b", true),
        remote("file", "file", "c", false),
    ];
    let files = context
        .build_capture(round(
            &context,
            1,
            ObservationCoverage::Complete,
            CaptureEntries::remote(remotes),
        ))
        .unwrap();
    let file = files
        .iter()
        .find(|f| f.remote.id == Some(RemoteId("file".into())))
        .unwrap();
    assert_eq!(file.association_candidates.len(), 1);
    assert_eq!(
        file.environment.destination_local_parent,
        Evidence::NotCollected
    );
    assert_eq!(file.local.state, FileState::Unknown);
    assert!(file.identity.item_id.is_none());
    assert!(context.snapshots().unwrap().is_empty());
    std::fs::remove_dir_all(directory).unwrap();
}

#[test]
fn duplicate_remote_targets_never_resolve_a_free_local_destination() {
    let (context, directory) = context();
    context
        .build_capture(round(
            &context,
            1,
            ObservationCoverage::Complete,
            CaptureEntries::local(vec![]),
        ))
        .unwrap();
    let files = context
        .build_capture(round(
            &context,
            1,
            ObservationCoverage::Complete,
            CaptureEntries::remote(vec![
                remote("one", "same", "drive-root", false),
                remote("two", "same", "drive-root", false),
            ]),
        ))
        .unwrap();
    assert_eq!(files.len(), 2);
    for file in files {
        assert_eq!(file.local.state, FileState::Unknown);
        assert!(file.local.path.is_none());
        assert_eq!(
            file.environment.destination_local_occupied,
            Evidence::NotCollected
        );
        assert_eq!(
            file.environment.destination_local_parent,
            Evidence::Known(Path::new())
        );
        assert_eq!(
            file.environment.destination_remote_matches,
            Evidence::Known(vec![RemoteId("one".into()), RemoteId("two".into())])
        );
    }
    std::fs::remove_dir_all(directory).unwrap();
}

#[test]
fn atomic_slot_replacement_requires_unchanged_remote_and_absent_old_inode() {
    let (context, directory) = context();
    let old = local("file", 1, false);
    let r = remote("r", "file", "drive-root", false);
    seed(&context, old.clone(), r.clone());
    context
        .consolidate(Observation::Capture(Box::new(round(
            &context,
            1,
            ObservationCoverage::Complete,
            CaptureEntries::remote(vec![r.clone()]),
        ))))
        .unwrap();
    let replacement = local("file", 2, false);
    let files = context
        .consolidate(Observation::Capture(Box::new(round(
            &context,
            1,
            ObservationCoverage::Complete,
            CaptureEntries::local(vec![replacement.clone()]),
        ))))
        .unwrap();
    let item = files.iter().find(|f| f.identity.item_id.is_some()).unwrap();
    assert_eq!(item.environment.local_replacement, Evidence::Known(true));
    assert_eq!(item.identity.local_identity, old.identity);
    assert_eq!(item.local.identity, replacement.identity);
    let moved = local("elsewhere", 1, false);
    let files = context
        .consolidate(Observation::Capture(Box::new(round(
            &context,
            2,
            ObservationCoverage::Complete,
            CaptureEntries::local(vec![replacement.clone(), moved]),
        ))))
        .unwrap();
    let item = files.iter().find(|f| f.identity.item_id.is_some()).unwrap();
    assert_ne!(item.environment.local_replacement, Evidence::Known(true));
    assert_eq!(item.local.state, FileState::Unknown);
    let mut changed = r;
    changed.version = Evidence::Known(2);
    changed.checksum = Evidence::Known(crate::models::Checksum {
        algorithm: "sha256".into(),
        value: "changed".into(),
    });
    context
        .consolidate(Observation::Capture(Box::new(round(
            &context,
            2,
            ObservationCoverage::Complete,
            CaptureEntries::remote(vec![changed]),
        ))))
        .unwrap();
    let files = context
        .consolidate(Observation::Capture(Box::new(round(
            &context,
            3,
            ObservationCoverage::Complete,
            CaptureEntries::local(vec![replacement]),
        ))))
        .unwrap();
    let item = files.iter().find(|f| f.identity.item_id.is_some()).unwrap();
    assert_ne!(item.environment.local_replacement, Evidence::Known(true));
    std::fs::remove_dir_all(directory).unwrap();
}

#[test]
fn atomic_divergent_slot_becomes_conflict_evidence_without_automatic_overwrite() {
    let (context, directory) = context();
    let old = local("file", 1, false);
    let original = remote("r", "file", "drive-root", false);
    seed(&context, old.clone(), original.clone());
    let mut changed = original;
    changed.version = Evidence::Known(2);
    changed.checksum = Evidence::Known(crate::models::Checksum {
        algorithm: "sha256".into(),
        value: "remote-edit".into(),
    });
    context
        .build_capture(round(
            &context,
            1,
            ObservationCoverage::Complete,
            CaptureEntries::remote(vec![changed]),
        ))
        .unwrap();
    let mut replacement = local("file", 2, false);
    replacement.checksum = Evidence::Known(crate::models::Checksum {
        algorithm: "sha256".into(),
        value: "local-edit".into(),
    });
    let files = context
        .build_capture(round(
            &context,
            1,
            ObservationCoverage::Complete,
            CaptureEntries::local(vec![replacement.clone()]),
        ))
        .unwrap();
    let item = files.iter().find(|f| f.identity.item_id.is_some()).unwrap();
    assert_eq!(item.local.identity, replacement.identity);
    assert_eq!(item.identity.local_identity, old.identity);
    assert_eq!(item.environment.local_replacement, Evidence::Known(true));
    std::fs::remove_dir_all(directory).unwrap();
}

#[test]
fn moved_incarnations_follow_trees_but_recycled_or_aliased_inodes_do_not() {
    for scenario in [
        "tree", "recycled", "replaced", "hardlink", "partial", "outside",
    ] {
        let (context, _directory) = context();
        let mut parent = local("a", 501, true);
        let mut child = local("a/file", 502, false);
        for entry in [&mut parent, &mut child] {
            if let Evidence::Known(i) = &mut entry.identity {
                i.birth_ns = Some(700);
            }
        }
        seed(
            &context,
            parent.clone(),
            remote("folder", "a", "remote-root", true),
        );
        seed(
            &context,
            child.clone(),
            remote("child", "file", "folder", false),
        );
        let mut moved_parent = parent.clone();
        moved_parent.path = Some("b".into());
        moved_parent.name = Evidence::Known("b".into());
        let mut moved_child = child.clone();
        moved_child.path = Some("b/file".into());
        moved_child.parent = Evidence::Known("b".into());
        if ["recycled", "replaced"].contains(&scenario) {
            if let Evidence::Known(i) = &mut moved_child.identity {
                i.birth_ns = Some(701);
            }
        }
        if scenario == "recycled" {
            moved_child.path = Some("b/other".into());
            moved_child.name = Evidence::Known("other".into());
        }
        let mut entries = vec![moved_parent, moved_child.clone()];
        if scenario == "hardlink" {
            let mut alias = moved_child;
            alias.path = Some("alias".into());
            alias.parent = Evidence::Known(Path::new());
            entries.push(alias);
        }
        if scenario == "outside" {
            entries.clear();
        }
        context
            .build_capture(round(
                &context,
                1,
                if scenario == "partial" {
                    ObservationCoverage::Partial
                } else {
                    ObservationCoverage::Complete
                },
                CaptureEntries::local(entries),
            ))
            .unwrap();
        let files = context
            .build_capture(round(
                &context,
                1,
                ObservationCoverage::Complete,
                CaptureEntries::remote(vec![
                    remote("folder", "a", "remote-root", true),
                    remote("child", "file", "folder", false),
                ]),
            ))
            .unwrap();
        let file = files
            .iter()
            .find(|f| f.identity.item_id == Some(ItemId("child".into())))
            .unwrap();
        if scenario == "tree" {
            assert_eq!(file.local.path, Some("b/file".into()));
            let parent_index = files
                .iter()
                .position(|f| f.identity.item_id == Some(ItemId("folder".into())))
                .unwrap();
            let child_index = files
                .iter()
                .position(|f| f.identity.item_id == Some(ItemId("child".into())))
                .unwrap();
            assert!(parent_index < child_index);
            assert_eq!(file.identity.remote_id, Some(RemoteId("child".into())));
            assert_eq!(
                file.environment.destination_remote_parent_id,
                Evidence::Known(RemoteId("folder".into()))
            );
        } else if scenario == "replaced" {
            // The moved folder holds another file in the place of the item, as after a save.
            assert_eq!(file.local.path, Some("b/file".into()));
            assert_eq!(file.environment.local_replacement, Evidence::Known(true));
            let there = files
                .iter()
                .filter(|other| other.local.path == file.local.path);
            assert_eq!(there.count(), 1);
        } else {
            assert_ne!(file.local.state, FileState::Present, "{scenario}");
        }
    }
}

#[test]
fn invalid_names_shortcuts_collisions_and_special_locals_are_per_item_refusals() {
    let (context, _directory) = context();
    let mut invalid = remote("bad", "bad/name", "drive-root", false);
    let mut doc = remote("doc", "Report", "drive-root", false);
    doc.mime_type = Evidence::Known("application/vnd.google-apps.document".into());
    doc.size = Evidence::NotApplicable;
    doc.checksum = Evidence::NotApplicable;
    let mut shortcut = remote("shortcut", "shortcut", "drive-root", false);
    shortcut.mime_type = Evidence::Known("application/vnd.google-apps.shortcut".into());
    invalid.checksum = Evidence::Unavailable;
    context
        .build_capture(round(
            &context,
            1,
            ObservationCoverage::Complete,
            CaptureEntries::local(vec![]),
        ))
        .unwrap();
    let files = context
        .build_capture(round(
            &context,
            1,
            ObservationCoverage::Complete,
            CaptureEntries::remote(vec![invalid, doc.clone(), shortcut]),
        ))
        .unwrap();
    assert!(files
        .iter()
        .find(|f| f.remote.id == Some(RemoteId("bad".into())))
        .unwrap()
        .environment
        .projection_issue
        .is_some());
    assert!(files
        .iter()
        .find(|f| f.remote.id == Some(RemoteId("shortcut".into())))
        .unwrap()
        .environment
        .projection_issue
        .is_some());
    let f = files
        .iter()
        .find(|f| f.remote.id == Some(RemoteId("doc".into())))
        .unwrap();
    assert_eq!(f.local.path, Some("Report.dsgdoc".into()));
    assert_eq!(f.local.state, FileState::Absent);
    assert!(f.environment.projection_issue.is_none());
    assert_eq!(
        f.environment.destination_remote_matches,
        Evidence::Known(vec![RemoteId("doc".into())])
    );
    let mut blob = remote("blob", "Report.dsgdoc", "drive-root", false);
    blob.checksum = Evidence::Known(crate::models::Checksum {
        algorithm: "sha256".into(),
        value: "a".repeat(64),
    });
    let files = context
        .build_capture(round(
            &context,
            2,
            ObservationCoverage::Complete,
            CaptureEntries::remote(vec![doc, blob]),
        ))
        .unwrap();
    assert!(files
        .iter()
        .filter(|f| f.remote.id.is_some())
        .all(|f| f.environment.projection_issue.is_some()));
    let duplicate_a = remote("dup-a", "duplicate", "drive-root", false);
    let duplicate_b = remote("dup-b", "duplicate", "drive-root", false);
    let mut no_hash = remote("no-hash", "no-hash", "drive-root", false);
    no_hash.checksum = Evidence::Unavailable;
    let files = context
        .build_capture(round(
            &context,
            3,
            ObservationCoverage::Complete,
            CaptureEntries::remote(vec![duplicate_a, duplicate_b, no_hash]),
        ))
        .unwrap();
    assert!(files
        .iter()
        .filter(|f| f.remote.id.is_some())
        .all(|f| f.environment.projection_issue.is_some()));
    let mut link = local("link", 88, false);
    link.kind = Evidence::Known(crate::models::FileKind::Symlink);
    let mut fifo = local("fifo", 89, false);
    fifo.kind = Evidence::Known(crate::models::FileKind::Unsupported);
    let mut nonutf = local("bytes", 90, false);
    nonutf.name = Evidence::Unsupported;
    let files = context
        .build_capture(round(
            &context,
            2,
            ObservationCoverage::Complete,
            CaptureEntries::local(vec![link, fifo, nonutf]),
        ))
        .unwrap();
    for path in ["link", "fifo", "bytes"] {
        assert!(files
            .iter()
            .find(|f| f.local.path == Some(path.into()))
            .unwrap()
            .environment
            .projection_issue
            .is_some());
    }
}

#[test]
fn folder_trash_evidence_requires_complete_empty_captures_and_no_registered_descendant() {
    let (context, _directory) = context();
    let folder = local("folder", 41, true);
    seed(
        &context,
        folder.clone(),
        remote("folder", "folder", "drive-root", true),
    );
    context
        .build_capture(round(
            &context,
            1,
            ObservationCoverage::Complete,
            CaptureEntries::local(vec![folder.clone()]),
        ))
        .unwrap();
    let files = context
        .build_capture(round(
            &context,
            1,
            ObservationCoverage::Complete,
            CaptureEntries::remote(vec![remote("folder", "folder", "drive-root", true)]),
        ))
        .unwrap();
    let parent = files
        .iter()
        .find(|f| f.identity.remote_id == Some(RemoteId("folder".into())))
        .unwrap();
    assert_eq!(parent.environment.trash_tree_safe, Evidence::Known(true));
    seed(
        &context,
        local("folder/child", 42, false),
        remote("child", "child", "folder", false),
    );
    let files = context
        .build_capture(round(
            &context,
            2,
            ObservationCoverage::Complete,
            CaptureEntries::local(vec![folder.clone()]),
        ))
        .unwrap();
    let parent = files
        .iter()
        .find(|f| f.identity.remote_id == Some(RemoteId("folder".into())))
        .unwrap();
    assert_eq!(parent.environment.trash_tree_safe, Evidence::NotCollected);
    let mut removed_child = remote("child", "child", "folder", false);
    removed_child.state = FileState::Absent;
    removed_child.trashed = Evidence::Known(true);
    let files = context
        .build_capture(round(
            &context,
            2,
            ObservationCoverage::Complete,
            CaptureEntries::remote(vec![
                remote("folder", "folder", "drive-root", true),
                removed_child,
            ]),
        ))
        .unwrap();
    let parent = files
        .iter()
        .find(|f| f.identity.remote_id == Some(RemoteId("folder".into())))
        .unwrap();
    assert_eq!(parent.environment.trash_tree_safe, Evidence::Known(false));
    let files = context
        .build_capture(round(
            &context,
            3,
            ObservationCoverage::Partial,
            CaptureEntries::local(vec![folder]),
        ))
        .unwrap();
    let parent = files
        .iter()
        .find(|f| f.identity.remote_id == Some(RemoteId("folder".into())))
        .unwrap();
    assert_eq!(parent.environment.trash_tree_safe, Evidence::NotCollected);
}

#[test]
fn trashed_remote_retains_parent_correspondence_without_claiming_a_free_destination() {
    let (mut context, _directory) = context();
    context.config.trash_propagation_authorized = true;
    let entry = local("file", 43, false);
    let mut source = remote("file", "file", "drive-root", false);
    seed(&context, entry.clone(), source.clone());
    context
        .build_capture(round(
            &context,
            1,
            ObservationCoverage::Complete,
            CaptureEntries::local(vec![entry]),
        ))
        .unwrap();
    source.state = FileState::Absent;
    source.trashed = Evidence::Known(true);
    source.version = Evidence::Known(2);
    let mut inaccessible = remote("inaccessible", "inaccessible", "drive-root", false);
    inaccessible.state = FileState::Unknown;
    let files = context
        .build_capture(round(
            &context,
            1,
            ObservationCoverage::Complete,
            CaptureEntries::remote(vec![source, inaccessible]),
        ))
        .unwrap();
    let file = files
        .iter()
        .find(|f| f.identity.item_id == Some(ItemId("file".into())))
        .unwrap();
    assert_eq!(
        file.environment.destination_local_parent,
        Evidence::Known(Path::new())
    );
    assert_eq!(
        file.environment.destination_remote_parent_id,
        Evidence::Known(RemoteId("drive-root".into()))
    );
    assert_ne!(
        file.environment.destination_local_occupied,
        Evidence::Known(false)
    );
}

#[test]
fn completion_requires_registered_convergence_current_epochs_and_no_unresolved_items() {
    use std::os::unix::fs::MetadataExt;
    let (mut context, directory) = context();
    let root = directory.join("audit-root");
    std::fs::create_dir(&root).unwrap();
    context.config.local_root = PathRoot(root.clone());
    let m = std::fs::metadata(root).unwrap();
    let expected = LocalIdentity {
        device_id: m.dev(),
        inode: m.ino(),
        mount_id: None,
        birth_ns: crate::models::birth_ns(&m),
    };
    context
        .build_capture(round(
            &context,
            1,
            ObservationCoverage::Complete,
            CaptureEntries::local(vec![]),
        ))
        .unwrap();
    context
        .build_capture(round(
            &context,
            1,
            ObservationCoverage::Complete,
            CaptureEntries::remote(vec![]),
        ))
        .unwrap();
    assert!(context.audit(0, &expected).unwrap().initial_complete);
    assert!(!context.audit(1, &expected).unwrap().initial_complete);
    let mut item = local("file", 4, false);
    item.checksum = Evidence::Known(crate::models::Checksum {
        algorithm: "sha256".into(),
        value: "a".repeat(64),
    });
    let mut source = remote("file", "file", "drive-root", false);
    source.checksum = item.checksum.clone();
    context
        .build_capture(round(
            &context,
            2,
            ObservationCoverage::Complete,
            CaptureEntries::local(vec![item.clone()]),
        ))
        .unwrap();
    context
        .build_capture(round(
            &context,
            2,
            ObservationCoverage::Complete,
            CaptureEntries::remote(vec![source.clone()]),
        ))
        .unwrap();
    assert!(!context.audit(0, &expected).unwrap().initial_complete);
    seed(&context, item, source);
    assert!(context.audit(0, &expected).unwrap().initial_complete);
    let mut edited = local("file", 4, false);
    edited.size = Evidence::Known(8);
    context
        .build_capture(round(
            &context,
            3,
            ObservationCoverage::Complete,
            CaptureEntries::local(vec![edited]),
        ))
        .unwrap();
    assert!(!context.audit(0, &expected).unwrap().initial_complete);
    std::fs::remove_dir_all(directory).unwrap();
}

#[test]
fn equivalent_complete_capture_refreshes_provenance_without_rebuilding_items() {
    let (context, directory) = context();
    let file = local("file", 8, false);
    let submit = |capture| {
        context
            .consolidate(Observation::Capture(Box::new(capture)))
            .unwrap()
    };
    submit(round(
        &context,
        1,
        ObservationCoverage::Complete,
        CaptureEntries::remote(vec![]),
    ));
    let first = submit(round(
        &context,
        1,
        ObservationCoverage::Complete,
        CaptureEntries::local(vec![file.clone()]),
    ));
    assert!(first[0].registration_id.is_some());

    let mut updated = file.clone();
    updated.observed_at.unix_millis += 100;
    let mut capture = round(
        &context,
        2,
        ObservationCoverage::Complete,
        CaptureEntries::local(vec![updated]),
    );
    capture.collect_epoch = 3;
    let second = submit(capture);
    assert_eq!(second[0].registration_id, first[0].registration_id);
    assert_eq!(second[0].observations.local_epoch, Some(3));
    assert_eq!(second[0].observations.local_generation, Some(2));

    let mut changed = file;
    changed.size = Evidence::Known(123);
    let third = submit(round(
        &context,
        3,
        ObservationCoverage::Complete,
        CaptureEntries::local(vec![changed]),
    ));
    assert_eq!(third[0].local.size, Evidence::Known(123));
    assert_ne!(third[0].registration_id, second[0].registration_id);
    std::fs::remove_dir_all(directory).unwrap();
}

#[test]
fn large_context_batch_reports_real_progress_and_keeps_file_evidence() {
    use crate::detectors::activity::{ActivityChannel, Details, Origin, Phase, Scope, State};
    let (context, directory) = context();
    let total = 1024;
    let entries = (0..total)
        .map(|index| local(&format!("private-entry-{index:04}"), index + 2000, true))
        .collect();
    let capture = round(
        &context,
        1,
        ObservationCoverage::Complete,
        CaptureEntries::local(entries),
    );
    let channel = ActivityChannel::with_diagnostics(
        Scope {
            account: context.config.account_id.clone(),
            root: context.config.sync_root_id.clone(),
        },
        true,
    );
    let scope = channel.shared().begin(
        Origin::Shared,
        None,
        Phase::Contextualize,
        State::Running,
        Details::default(),
    );
    let files = context
        .consolidate_observed(
            Observation::Capture(Box::new(capture)),
            &Owed::Everything,
            &scope,
        )
        .unwrap()
        .files;
    assert_eq!(files.len(), total as usize);
    assert!(files.iter().all(|file| {
        file.observations.local_coverage == ObservationCoverage::Complete
            && file.observations.remote_coverage == ObservationCoverage::Unavailable
            && matches!(file.local.identity, Evidence::Known(_))
    }));
    let log = channel.inbox().test_diagnostics();
    assert!(log.lines().any(|line| line
        .contains("phase=Contextualize event=Finished state=Complete")
        && line.contains("Observations=1024/1024")));
    assert!(!log.contains("private-entry-"));
    scope.finish(State::Complete);
    assert!(channel.inbox().current().is_empty());
    std::fs::remove_dir_all(directory).unwrap();
}

#[test]
fn unassociated_workspace_link_is_an_occupied_slot_not_duplicate_names() {
    let (context, _directory) = context();
    let mut doc = remote("doc", "Checklist", "drive-root", false);
    doc.mime_type = Evidence::Known("application/vnd.google-apps.document".into());
    doc.size = Evidence::NotApplicable;
    doc.checksum = Evidence::NotApplicable;
    context
        .build_capture(round(
            &context,
            1,
            ObservationCoverage::Complete,
            CaptureEntries::remote(vec![doc.clone()]),
        ))
        .unwrap();
    let files = context
        .build_capture(round(
            &context,
            1,
            ObservationCoverage::Complete,
            CaptureEntries::local(vec![local("Checklist.dsgdoc", 7, false)]),
        ))
        .unwrap();
    let unassociated = files
        .iter()
        .find(|file| {
            file.local.path.as_deref() == Some(std::path::Path::new("Checklist.dsgdoc"))
                && file.identity.remote_id.is_none()
        })
        .unwrap();
    assert_eq!(
        unassociated.environment.projection_issue,
        Some(crate::SynchronizationProjectionIssue::OccupiedWorkspacePath)
    );
    assert!(unassociated.identity.item_id.is_none());
    let mut other = doc.clone();
    other.remote_id = Some(RemoteId("other-doc".into()));
    let files = context
        .build_capture(round(
            &context,
            2,
            ObservationCoverage::Complete,
            CaptureEntries::remote(vec![doc, other]),
        ))
        .unwrap();
    assert!(files
        .iter()
        .filter(|file| file.remote.id.is_some())
        .all(|file| file.environment.projection_issue
            == Some(crate::SynchronizationProjectionIssue::NameCollision)));
}

#[test]
fn confirmed_trash_history_is_not_an_active_descendant() {
    for case in [
        "retired",
        "metadata-revision",
        "older-revision",
        "changed-content",
        "changed-parent",
        "reused-path",
        "restored-remote",
        "pending",
        "conflict",
    ] {
        let (context, _directory) = context();
        let folder = local("folder", 41, true);
        let parent = remote("folder", "folder", "drive-root", true);
        seed(&context, folder.clone(), parent.clone());
        let mut child = local("folder/child", 42, false);
        child.state = FileState::Absent;
        let mut tombstone = remote("child", "child", "folder", false);
        tombstone.state = FileState::Absent;
        tombstone.trashed = Evidence::Known(true);
        seed(&context, child, tombstone.clone());
        if case == "pending" {
            let rows = context.snapshots_with(Trace::default()).unwrap();
            let row = rows
                .iter()
                .find(|s| s.identity.remote_id == Some(RemoteId("child".into())))
                .unwrap();
            assert!(row.confirmed_trash_tombstone());
            for state in [
                OperationState::Pending,
                OperationState::Running,
                OperationState::AppliedUnconfirmed,
            ] {
                let mut unresolved = row.clone();
                unresolved.pending_operations[0].state = state;
                assert!(!unresolved.confirmed_trash_tombstone());
            }
            let mut pending = row.pending_operations[0].clone();
            pending.id = Id("unfinished-child".into());
            pending.applied_effect = None;
            pending.state = OperationState::Pending;
            assert_eq!(
                context
                    .inventory
                    .write(InventoryWrite {
                        operation_id: pending.id.clone(),
                        item_id: pending.item_id.clone(),
                        identity: row.identity.clone(),
                        expected_revision: Some(row.revision),
                        recorded_at: crate::models::DateTime { unix_millis: 20 },
                        effect: PersistedEffect::Pending(pending),
                    })
                    .status,
                WriteStatus::Written
            );
        }
        if case == "conflict" {
            let rows = context.snapshots_with(Trace::default()).unwrap();
            let row = rows
                .iter()
                .find(|s| s.identity.remote_id == Some(RemoteId("child".into())))
                .unwrap();
            assert_eq!(
                context
                    .inventory
                    .write(InventoryWrite {
                        operation_id: Id("conflict-child".into()),
                        item_id: row.identity.item_id.clone().unwrap(),
                        identity: row.identity.clone(),
                        expected_revision: Some(row.revision),
                        recorded_at: crate::models::DateTime { unix_millis: 20 },
                        effect: PersistedEffect::ConflictUpdated(Some(ConflictState {
                            id: Id("conflict-child".into()),
                            item_id: row.identity.item_id.clone().unwrap(),
                            reason: "unresolved evidence".into(),
                            resolved: false,
                            resolution: None,
                            local: row.baseline.local.clone().unwrap(),
                            remote: row.baseline.remote.clone().unwrap(),
                            observed_revision: row.revision,
                            updated_at: crate::models::DateTime { unix_millis: 20 },
                        })),
                    })
                    .status,
                WriteStatus::Written
            );
        }
        let mut locals = vec![folder];
        if case == "reused-path" {
            locals.push(local("folder/child", 99, false));
        }
        context
            .build_capture(round(
                &context,
                1,
                ObservationCoverage::Complete,
                CaptureEntries::local(locals),
            ))
            .unwrap();
        if case == "restored-remote" {
            tombstone.state = FileState::Present;
            tombstone.trashed = Evidence::Known(false);
        }
        match case {
            "metadata-revision" => tombstone.version = Evidence::Known(2),
            "older-revision" => tombstone.version = Evidence::Known(0),
            "changed-content" => {
                tombstone.version = Evidence::Known(2);
                tombstone.size = Evidence::Known(999);
            }
            "changed-parent" => {
                tombstone.version = Evidence::Known(2);
                tombstone.parents = Evidence::Known(vec![RemoteId("other".into())]);
            }
            _ => {}
        }
        let files = context
            .build_capture(round(
                &context,
                1,
                ObservationCoverage::Complete,
                CaptureEntries::remote(vec![parent, tombstone]),
            ))
            .unwrap();
        let folder = files
            .iter()
            .find(|f| f.identity.remote_id == Some(RemoteId("folder".into())))
            .unwrap();
        assert_eq!(
            folder.environment.trash_tree_safe,
            Evidence::Known(matches!(case, "retired" | "metadata-revision")),
            "{case}"
        );
    }
}

/// Waiting on one demand must read that item alone, and a materialization request must
/// update only that item's derived fact, whatever the size of the scope. Both reads stay
/// equal to a complete reassembly of the same evidence.
#[test]
fn one_item_reads_and_materialization_requests_do_no_scope_wide_work() {
    let (context, directory) = context();
    let count = 24;
    let (mut locals, mut remotes) = (Vec::new(), Vec::new());
    for index in 0..count {
        let name = format!("file-{index}.txt");
        let (local, remote) = (
            local(&name, 100 + index, false),
            remote(&format!("r{index}"), &name, "drive-root", false),
        );
        seed(&context, local.clone(), remote.clone());
        locals.push(local);
        remotes.push(remote);
    }
    context
        .build_capture(round(
            &context,
            1,
            ObservationCoverage::Complete,
            CaptureEntries::local(locals),
        ))
        .unwrap();
    context
        .build_capture(round(
            &context,
            1,
            ObservationCoverage::Complete,
            CaptureEntries::remote(remotes),
        ))
        .unwrap();
    let reassembled = |context: &Context, item: &ItemId| {
        context.captures.lock().unwrap().consolidated = None;
        let (_, stable, files) = context.current_files().unwrap();
        assert!(stable);
        files
            .into_iter()
            .find(|file| file.identity.item_id.as_ref() == Some(item))
            .map(std::sync::Arc::unwrap_or_clone)
            .unwrap()
    };
    let target = ItemId("r7".into());
    let before = context.scope_work.counts();
    let by_item = context
        .current_item(&ItemSelector::Item(target.clone()))
        .unwrap()
        .unwrap();
    let by_path = context
        .current_item(&ItemSelector::Path(Path::from("file-7.txt")))
        .unwrap()
        .unwrap();
    assert!(context
        .current_item(&ItemSelector::Path(Path::from("missing.txt")))
        .unwrap()
        .is_none());
    assert_eq!(context.scope_work.counts(), before);
    assert_eq!(by_item, by_path);
    assert!(!by_item.environment.materialize);
    assert_eq!(by_item, reassembled(&context, &target));

    // The reassembly above was retained; requesting one item keeps it for the scope.
    let before = context.scope_work.counts();
    context.request_materialization(target.clone());
    let requested = context
        .current_item(&ItemSelector::Item(target.clone()))
        .unwrap()
        .unwrap();
    assert!(context.captures.lock().unwrap().consolidated.is_some());
    assert_eq!(context.scope_work.counts(), before);
    assert!(requested.environment.materialize);
    assert_eq!(requested, reassembled(&context, &target));
    let other = ItemId("r8".into());
    assert!(
        !context
            .current_item(&ItemSelector::Item(other.clone()))
            .unwrap()
            .unwrap()
            .environment
            .materialize
    );
    std::fs::remove_dir_all(directory).unwrap();
}

#[test]
fn a_held_local_capture_answers_for_identical_reads_of_its_epoch_only() {
    let (context, _directory) = context();
    let entries = vec![local("folder", 1, true), local("folder/file.txt", 2, false)];
    let holds = |epoch, read: &[LocalObservation]| {
        let read: Vec<_> = read.iter().cloned().map(std::sync::Arc::new).collect();
        context.holds_local_capture(epoch, &read)
    };
    assert!(!holds(0, &entries));
    context
        .build_capture(round(
            &context,
            1,
            ObservationCoverage::Complete,
            CaptureEntries::local(entries.clone()),
        ))
        .unwrap();
    // A later read that differs only in when it was collected carries nothing new.
    let mut later = entries.clone();
    for entry in &mut later {
        entry.observed_at = crate::models::DateTime { unix_millis: 99 };
    }
    assert!(holds(0, &later));
    // A new collection epoch, changed evidence or a missing item must be delivered.
    assert!(!holds(1, &later));
    let mut grown = later.clone();
    grown[1].size = Evidence::Known(42);
    assert!(!holds(0, &grown));
    assert!(!holds(0, &later[..1]));
    // A partial capture never stands in for a complete read.
    context
        .build_capture(round(
            &context,
            2,
            ObservationCoverage::Partial,
            CaptureEntries::local(later[..1].to_vec()),
        ))
        .unwrap();
    assert!(!holds(0, &later));
}

#[test]
#[ignore = "manual allocation measurement; run alone with --nocapture"]
fn assembly_cost_by_scope_size() {
    let sizes: Vec<usize> = std::env::var("DRIVESYNC_ASSEMBLY_SIZES")
        .map(|v| v.split(',').map(|n| n.parse().unwrap()).collect())
        .unwrap_or_else(|_| vec![100, 200, 400, 800]);
    for size in sizes {
        let (context, _directory) = context();
        let root = context.config.remote_root_id.0.clone();
        let mut locals = vec![local("folder", 1, true)];
        let mut remotes = vec![remote("folder", "folder", &root, true)];
        seed(&context, locals[0].clone(), remotes[0].clone());
        for index in 0..size {
            let name = format!("file-{index}.txt");
            let l = local(&format!("folder/{name}"), 10 + index as u64, false);
            let r = remote(&format!("r{index}"), &name, "folder", false);
            seed(&context, l.clone(), r.clone());
            locals.push(l);
            remotes.push(r);
        }
        context
            .build_capture(round(
                &context,
                1,
                ObservationCoverage::Complete,
                CaptureEntries::local(locals),
            ))
            .unwrap();
        context
            .build_capture(round(
                &context,
                1,
                ObservationCoverage::Complete,
                CaptureEntries::remote(remotes),
            ))
            .unwrap();
        context.captures.lock().unwrap().consolidated = None;
        crate::performance::profile::begin();
        let live_before = crate::performance::profile::live_bytes();
        let (_, _, files) = context.current_files().unwrap();
        let counts = crate::performance::profile::end();
        let with_files = crate::performance::profile::live_bytes();
        let count = files.len();
        drop(files);
        let retained = crate::performance::profile::live_bytes();
        eprintln!(
            "retained items={} returned_copy_per_item={} retained_per_item={} size_of_file={}",
            count,
            with_files.saturating_sub(retained) / count.max(1) as u64,
            retained.saturating_sub(live_before) / count.max(1) as u64,
            std::mem::size_of::<File>()
        );
        eprintln!(
            "assembly files={} requested_bytes={} per_file={} allocations={} peak_growth={}",
            count,
            counts.requested_bytes,
            counts.requested_bytes / count.max(1) as u64,
            counts.allocations,
            counts.peak_heap_growth_bytes
        );
    }
}

#[test]
fn sibling_lists_are_shared_by_every_item_of_a_directory() {
    let (context, _directory) = context();
    let root = context.config.remote_root_id.0.clone();
    let mut locals = vec![local("folder", 1, true)];
    let mut remotes = vec![remote("folder", "folder", &root, true)];
    seed(&context, locals[0].clone(), remotes[0].clone());
    for index in 0..40 {
        let name = format!("file-{index}.txt");
        let l = local(&format!("folder/{name}"), 10 + index as u64, false);
        let r = remote(&format!("r{index}"), &name, "folder", false);
        seed(&context, l.clone(), r.clone());
        locals.push(l);
        remotes.push(r);
    }
    for (generation, entries) in [
        (1, CaptureEntries::local(locals)),
        (1, CaptureEntries::remote(remotes)),
    ] {
        context
            .build_capture(round(
                &context,
                generation,
                ObservationCoverage::Complete,
                entries,
            ))
            .unwrap();
    }
    let (_, _, files) = context.current_files().unwrap();
    let children: Vec<_> = files
        .iter()
        .filter(|file| {
            file.local
                .path
                .as_ref()
                .is_some_and(|path| path.starts_with("folder/"))
        })
        .collect();
    assert!(children.len() >= 40);
    // Per-item copies of a directory's lists would make a directory of N items cost N * N.
    let distinct = |pick: fn(&File) -> Option<(*const (), usize)>| {
        let lists: std::collections::BTreeSet<_> = children
            .iter()
            .filter_map(|file| pick(file))
            .filter(|(_, len)| *len >= 40)
            .map(|(pointer, len)| (pointer as usize, len))
            .collect();
        let holders = children
            .iter()
            .filter_map(|file| pick(file))
            .filter(|(_, len)| *len >= 40)
            .count();
        (lists.len(), holders)
    };
    let (lists, holders) = distinct(|file| match &file.environment.destination_remote_names {
        Evidence::Known(names) => Some((names.as_ptr().cast(), names.len())),
        _ => None,
    });
    assert_eq!((lists, holders >= 40), (1, true));
    let (lists, holders) = distinct(|file| match &file.environment.destination_local_names {
        Evidence::Known(names) => Some((names.as_ptr().cast(), names.len())),
        _ => None,
    });
    assert_eq!((lists, holders >= 40), (1, true));
}

/// A resting scope releases its assembled view only once nothing used it for the idle
/// period, and a later reader assembles the same view again from the retained captures.
#[test]
fn an_idle_view_is_released_and_assembled_again_on_demand() {
    let (context, directory) = context();
    let (mut locals, mut remotes) = (Vec::new(), Vec::new());
    for index in 0..4 {
        let name = format!("file-{index}.txt");
        let (local, remote) = (
            local(&name, 100 + index, false),
            remote(&format!("r{index}"), &name, "drive-root", false),
        );
        seed(&context, local.clone(), remote.clone());
        locals.push(local);
        remotes.push(remote);
    }
    context
        .build_capture(round(
            &context,
            1,
            ObservationCoverage::Complete,
            CaptureEntries::local(locals),
        ))
        .unwrap();
    context
        .build_capture(round(
            &context,
            1,
            ObservationCoverage::Complete,
            CaptureEntries::remote(remotes),
        ))
        .unwrap();
    let (_, _, before) = context.current_files().unwrap();

    assert!(!context.release_idle_view(std::time::Duration::from_secs(3600)));
    assert!(context.captures.lock().unwrap().consolidated.is_some());

    assert!(context.release_idle_view(std::time::Duration::ZERO));
    assert!(context.captures.lock().unwrap().consolidated.is_none());
    assert!(!context.release_idle_view(std::time::Duration::ZERO));

    let (assemblies, _) = context.scope_work.counts();
    let (_, stable, after) = context.current_files().unwrap();
    assert!(stable);
    assert_eq!(context.scope_work.counts().0, assemblies + 1);
    assert_eq!(before, after);
    assert!(context.captures.lock().unwrap().consolidated.is_some());
    std::fs::remove_dir_all(directory).unwrap();
}

#[test]
fn followed_paths_match_the_full_view_without_retaining_it() {
    let (context, directory) = context();
    let (mut locals, mut remotes) = (Vec::new(), Vec::new());
    for index in 0..24 {
        let name = format!("file-{index}.txt");
        let (local, remote) = (
            local(&name, 100 + index, false),
            remote(&format!("r{index}"), &name, "drive-root", false),
        );
        seed(&context, local.clone(), remote.clone());
        locals.push(local);
        remotes.push(remote);
    }
    // One edited file, one only local, one replaced at the same path, one moved, one gone
    // from this folder and one not received yet.
    locals[3].size = Evidence::Known(99);
    locals.push(local("new.txt", 500, false));
    locals[5].identity = local("file-5.txt", 900, false).identity;
    locals[8] = local("moved.txt", 108, false);
    locals.remove(9);
    remotes.push(remote("r-new", "incoming.txt", "drive-root", false));
    for entries in [
        CaptureEntries::local(locals),
        CaptureEntries::remote(remotes),
    ] {
        context
            .build_capture(round(&context, 1, ObservationCoverage::Complete, entries))
            .unwrap();
    }
    let (horizon, _, whole) = context.current_files().unwrap();
    let paths = |names: &[&str]| -> BTreeSet<Path> { names.iter().map(Path::from).collect() };
    let facts = |files: &[std::sync::Arc<File>], paths: &BTreeSet<Path>| {
        let mut facts: Vec<_> = files
            .iter()
            .filter(|file| file.local.path.as_ref().is_some_and(|p| paths.contains(p)))
            .map(|file| {
                (
                    file.local.path.clone(),
                    format!(
                        "{:?} {:?} {:?} {:?} {:?} {:?} {:?} {:?}",
                        file.identity,
                        file.local,
                        file.remote,
                        file.baseline,
                        file.pending_operations,
                        file.prior_conflict,
                        file.inventory_revision,
                        file.observations.remote_epoch
                    ),
                )
            })
            .collect();
        facts.sort();
        facts
    };
    let settled = paths(&["file-0.txt", "file-7.txt"]);
    let mixed = paths(&[
        "file-1.txt",
        "file-3.txt",
        "file-5.txt",
        "new.txt",
        "missing.txt",
        "file-8.txt",
        "moved.txt",
        "file-9.txt",
        "incoming.txt",
    ]);
    assert!(facts(&whole, &mixed).len() >= 7);

    // A current view is read as it is, and following paths does not postpone its release.
    let used = context.captures.lock().unwrap().used;
    let (_, _, held) = context.current_paths(&mixed).unwrap();
    assert_eq!(facts(&held, &mixed), facts(&whole, &mixed));
    assert_eq!(context.captures.lock().unwrap().used, used);
    assert!(context.release_idle_view(std::time::Duration::ZERO));

    // Synchronized items need no scope-wide work.
    let before = context.scope_work.counts();
    let (at, stable, files) = context.current_paths(&settled).unwrap();
    assert!(stable);
    assert_eq!(at, horizon);
    assert_eq!(files.len(), 2);
    assert_eq!(facts(&files, &settled), facts(&whole, &settled));
    assert_eq!(context.scope_work.counts(), before);

    // Every other path gives the Files of the whole view, also when asked about alone.
    for path in &mixed {
        let alone = BTreeSet::from([path.clone()]);
        let (_, _, files) = context.current_paths(&alone).unwrap();
        assert_eq!(facts(&files, &alone), facts(&whole, &alone), "{path:?}");
    }
    // What was found is kept while other paths are followed.
    let asked = context.scope_work.counts();
    context.current_paths(&settled).unwrap();
    context.current_paths(&mixed).unwrap();
    assert_eq!(context.scope_work.counts(), asked);
    assert!(context.release_idle_view(std::time::Duration::ZERO));
    let before = context.scope_work.counts();

    // They are resolved from one read of the scope, whose view is not kept.
    for _ in 0..3 {
        let (_, _, files) = context.current_paths(&mixed).unwrap();
        assert_eq!(facts(&files, &mixed), facts(&whole, &mixed));
        assert_eq!(context.scope_work.counts().0, before.0 + 1);
        assert!(context.captures.lock().unwrap().consolidated.is_none());
    }
    assert!(!context.release_idle_view(std::time::Duration::from_secs(3600)));
    assert!(context.release_idle_view(std::time::Duration::ZERO));
    assert!(context.captures.lock().unwrap().unsettled.is_none());

    // New evidence outdates what was kept.
    context.current_paths(&mixed).unwrap();
    context.set_on_demand(true);
    context.current_paths(&mixed).unwrap();
    assert_eq!(context.scope_work.counts().0, before.0 + 3);
    std::fs::remove_dir_all(directory).unwrap();
}
