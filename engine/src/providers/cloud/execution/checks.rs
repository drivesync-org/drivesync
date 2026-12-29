//! Current evidence that an effect is still allowed, read from the service.
use super::*;
use crate::inventory::models::LocalState;
use std::collections::BTreeSet;

/// An item as read now. A deleted item keeps its last known metadata.
pub(super) struct Current {
    pub item: Item,
    pub state: RemoteState,
}

pub(super) fn is_folder(state: &RemoteState) -> bool {
    matches!(&state.mime_type, Evidence::Known(mime)
        if crate::providers::kind(mime) == crate::providers::RemoteKind::Directory)
}

fn later(current: &RemoteState, before: &RemoteState) -> bool {
    matches!((&current.version, &before.version), (Evidence::Known(a), Evidence::Known(b)) if a > b)
}

/// Whether `current` is `before` after its deletion.
pub(super) fn deleted_from(current: &RemoteState, before: &RemoteState) -> bool {
    let expected = RemoteState {
        state: FileState::Absent,
        trashed: Evidence::Known(true),
        version: current.version.clone(),
        ..before.clone()
    };
    later(current, before) && crate::conflicts::remote_matches(current, &expected)
}

/// Whether `current` is the deleted item `before` after its return to `parent`, or the folder
/// that took the place of a deleted one the service cannot restore.
pub(super) fn restored_from(
    current: &RemoteState,
    before: &RemoteState,
    parent: &RemoteId,
) -> bool {
    if current.id != before.id {
        return is_folder(before)
            && is_folder(current)
            && current.trashed == Evidence::Known(false)
            && current.name == before.name
            && current.parents == Evidence::Known(vec![parent.clone()]);
    }
    let expected = RemoteState {
        state: FileState::Present,
        trashed: Evidence::Known(false),
        version: current.version.clone(),
        parents: Evidence::Known(vec![parent.clone()]),
        ..before.clone()
    };
    later(current, before) && crate::conflicts::remote_matches(current, &expected)
}

fn count(span: &Span, completed: usize, total: Option<usize>, last: bool) {
    span.progress(
        Progress::Count {
            unit: Unit::Ancestors,
            completed: completed as u64,
            total: total.map(|total| total as u64),
        },
        last,
    );
}

impl Operation<'_> {
    /// Reads an item, or the last known metadata of a deleted one. `recorded` identifies the
    /// revision of a state this process has not seen yet.
    pub(super) async fn read(
        &self,
        id: &RemoteId,
        recorded: Option<&RemoteState>,
    ) -> Result<Current, OperatorError> {
        self.find(id, recorded).await?.ok_or_else(filesystem::stale)
    }

    /// Like [`Self::read`]; None when the service has no such item and nothing is known about it.
    async fn find(
        &self,
        id: &RemoteId,
        recorded: Option<&RemoteState>,
    ) -> Result<Option<Current>, OperatorError> {
        // Another operation or the observer may read the same item meanwhile.
        for _ in 0..4 {
            let ticket = self.ledger.ticket();
            let read = activity::request(
                Phase::ReadMetadata,
                self.storage.item(&self.token().await, id),
            )
            .await;
            let (seen, present) = match read {
                Ok(item) if item.id == *id => {
                    (self.ledger.observe(item, recorded, ticket).map(Some), true)
                }
                Ok(_) => return Err(filesystem::stale()),
                Err(error) if error.kind == CloudErrorKind::NotFound => {
                    (self.ledger.remove(id, recorded, ticket), false)
                }
                Err(error) => return Err(read_error(error)),
            };
            // Superseded by a newer state: read again.
            if let Ok(seen) = seen {
                return Ok(seen.map(|seen| Current {
                    state: seen.state(present),
                    item: seen.item.clone(),
                }));
            }
        }
        Err(filesystem::stale())
    }

    /// Reads the folder `id` above an item. None ends the chain of a deleted item at a folder that
    /// another one replaced: no record keeps it, and it was inside the scope when it had one.
    async fn above(&self, id: &RemoteId, removal: bool) -> Result<Option<Current>, OperatorError> {
        let folder = self.find(id, None).await?;
        if folder.is_none()
            && !(removal && !crate::providers::restores_folders(&self.config.provider_id))
        {
            return Err(filesystem::stale());
        }
        Ok(folder)
    }

    pub(super) async fn verify(&self, id: &RemoteId) -> Result<Current, OperatorError> {
        activity::waiting(Phase::VerifyEffect, Wait::Provider, self.read(id, None)).await
    }

    /// Reads an item and every folder up to the synchronized one, following identities. An
    /// ancestor that is deleted, or a chain that never reaches the scope, is stale.
    ///
    /// `removal` is the folder a deleted item counts as being in, and accepts deleted ancestors
    /// of it. The service deletes a folder together with its content, so the local copies must be
    /// removable in that state.
    pub(super) async fn within(
        &self,
        id: &RemoteId,
        recorded: Option<&RemoteState>,
        removal: Option<&RemoteId>,
    ) -> Result<(Current, BTreeMap<RemoteId, RemoteState>), OperatorError> {
        let mut span = Span::start(Phase::ResolveAncestors, State::Running);
        let mut ancestors = BTreeMap::new();
        let result = span
            .within(async {
                let item = self.read(id, recorded).await?;
                if *id == self.config.remote_root_id {
                    return Ok(item);
                }
                let removal = removal.filter(|_| item.state.trashed == Evidence::Known(true));
                let mut next = match removal {
                    Some(parent) => parent.clone(),
                    None => only_parent(&item.state)?.clone(),
                };
                while next != self.config.remote_root_id {
                    if next == *id || ancestors.contains_key(&next) {
                        return Err(filesystem::stale());
                    }
                    let Some(folder) = self.above(&next, removal.is_some()).await? else {
                        break;
                    };
                    let folder = folder.state;
                    let removed = removal.is_some() && folder.trashed == Evidence::Known(true);
                    if folder.trashed != Evidence::Known(false) && !removed {
                        return Err(filesystem::stale());
                    }
                    let parent = only_parent(&folder)?.clone();
                    ancestors.insert(next, folder);
                    count(&span, ancestors.len() + 1, None, false);
                    next = parent;
                }
                Ok(item)
            })
            .await;
        count(&span, ancestors.len() + 1, None, true);
        span.result(&result);
        result.map(|item| (item, ancestors))
    }

    /// Confirms a destination folder and that nothing but `except` holds `name` in it.
    ///
    /// The service may take two spellings for one name that the Engine tells apart, such as
    /// accents written in two ways. Without a write that does not stop the item from being
    /// recorded, and its creation is then refused once instead of being planned again forever.
    pub(super) async fn destination(
        &self,
        parent: &RemoteId,
        name: &str,
        except: Option<&RemoteId>,
        writes: bool,
    ) -> Result<Item, OperatorError> {
        let (folder, occupant) = self.place(parent, name, writes).await?;
        let occupant = occupant.filter(|item| writes || except.is_some() || item.name == name);
        match (occupant.map(|item| item.id), except) {
            (None, None) => Ok(folder),
            (None, Some(_)) if writes => Ok(folder),
            (Some(found), Some(expected)) if found == *expected => Ok(folder),
            _ => Err(filesystem::stale()),
        }
    }

    /// Where a new file of `size` bytes goes. The empty file that an interrupted upload left
    /// with its name receives the content.
    pub(super) async fn creation(
        &self,
        parent: &RemoteId,
        name: &str,
        size: &Evidence<u64>,
    ) -> Result<Target, OperatorError> {
        match self.place(parent, name, true).await? {
            (parent, None) => Ok(Target::Create {
                parent,
                name: name.into(),
            }),
            (_, Some(item)) if self.reserved(size, &item) => Ok(Target::Replace(item)),
            _ => Err(filesystem::stale()),
        }
    }

    /// Whether `item` only holds the name for a file of `size` bytes. There is no content in it
    /// to lose, whoever created it.
    pub(super) fn reserved(&self, size: &Evidence<u64>, item: &Item) -> bool {
        self.storage.reserves_names()
            && matches!(size, Evidence::Known(size) if *size > 0)
            && item.kind == ItemKind::File
            && item.size == Some(0)
    }

    /// The folder `parent`, able to receive `name`, and the item that already has that name.
    pub(super) async fn place(
        &self,
        parent: &RemoteId,
        name: &str,
        writes: bool,
    ) -> Result<(Item, Option<Item>), OperatorError> {
        let (folder, _) = self.within(parent, None, None).await?;
        if folder.item.kind != ItemKind::Folder
            || folder.state.trashed != Evidence::Known(false)
            || (writes && folder.item.read_only)
        {
            return Err(filesystem::stale());
        }
        let occupant = activity::page(
            self.storage.child(&self.token().await, &folder.item, name),
            |found| usize::from(found.is_some()),
        )
        .await
        .map_err(read_error)?;
        Ok((folder.item, occupant))
    }

    /// Folders whose place an effect on the tree depends on, recorded before its dispatch.
    /// A recovered operation keeps its first record and checks it instead of replacing it.
    pub(super) async fn admit_ancestry(
        &self,
        r: &ExecuteOperationRequest,
        read: &BTreeMap<RemoteId, RemoteState>,
        journal: Option<&dyn ExecutionJournal>,
    ) -> Result<Vec<RemoteState>, OperatorError> {
        let op = &r.operation;
        if !matches!(
            op.action,
            OperationAction::RenameLocal
                | OperationAction::MoveLocal
                | OperationAction::RenameRemote
                | OperationAction::MoveRemote
                | OperationAction::TrashRemote
                | OperationAction::RemoveLocal
        ) {
            return Ok(Vec::new());
        }
        let Evidence::Known(parents) = &r.remote.parents else {
            return Err(filesystem::stale());
        };
        // `within` proved that the item of a removal is deleted too.
        let removal = op.action == OperationAction::RemoveLocal;
        let mut seen = BTreeSet::new();
        let mut ancestors = Vec::new();
        // The folder a deleted item was in may have been replaced since by the one in `op`.
        let recorded = parents
            .iter()
            .filter(|_| !removal || op.parent_id.is_none());
        for start in recorded.chain(&op.parent_id) {
            let mut next = start.clone();
            while next != self.config.remote_root_id && seen.insert(next.clone()) {
                let state = match read.get(&next) {
                    Some(state) => state.clone(),
                    None => match self.above(&next, removal).await? {
                        Some(folder) => folder.state,
                        None => break,
                    },
                };
                // Two chains may share folders, but a chain cannot contain the moved item.
                let removed = removal && state.trashed == Evidence::Known(true);
                if (state.trashed != Evidence::Known(false) && !removed)
                    || !is_folder(&state)
                    || (op.action == OperationAction::MoveRemote && state.id == r.remote.id)
                {
                    return Err(filesystem::stale());
                }
                next = only_parent(&state)?.clone();
                ancestors.push(state);
            }
        }
        if let Some(journal) = journal {
            let prepared = journal.record().remote_ancestry;
            if let Some(prepared) = prepared {
                self.check_ancestry(&prepared).await?;
            } else {
                journal.checkpoint(RecoveryCheckpoint::RemoteAncestry(ancestors.clone()))?;
            }
        }
        Ok(ancestors)
    }

    pub(super) async fn check_ancestry(
        &self,
        ancestors: &[RemoteState],
    ) -> Result<(), OperatorError> {
        let mut span = Span::start(Phase::ResolveAncestors, State::Running);
        let mut checked = 0;
        let result = span
            .within(async {
                for expected in ancestors {
                    let id = expected.id.as_ref().ok_or_else(filesystem::stale)?;
                    let current = self.read(id, Some(expected)).await?.state;
                    checked += 1;
                    count(&span, checked, Some(ancestors.len()), false);
                    if current.name != expected.name
                        || current.parents != expected.parents
                        || current.mime_type != expected.mime_type
                        || current.trashed != expected.trashed
                    {
                        return Err(filesystem::stale());
                    }
                }
                Ok(())
            })
            .await;
        count(&span, checked, Some(ancestors.len()), true);
        span.result(&result);
        result
    }

    /// The last checks before a change of an existing item. Returns the item with the tag
    /// it has now, because the tag of a folder also changes with its children.
    pub(super) async fn dispatchable(
        &self,
        r: &ExecuteOperationRequest,
        ancestry: &[RemoteState],
        source: &Item,
        before: &RemoteState,
        journal: Option<&dyn ExecutionJournal>,
    ) -> Result<Item, OperatorError> {
        self.check_ancestry(ancestry).await?;
        if r.local.state == FileState::Present {
            self.fs.check(&r.local)?;
        }
        if let Some(journal) = journal {
            if journal.record().parent_identity
                != self.fs.operation_parent_identity(&r.operation)?
                || (r.operation.local_path.is_none() && !r.remote_only())
            {
                return Err(filesystem::stale());
            }
        }
        let current = self.read(&source.id, None).await?;
        if current.state.version != before.version {
            return Err(filesystem::stale());
        }
        Ok(current.item)
    }

    /// The synchronized folder still exists, so an absence inside it is meaningful.
    pub(super) async fn scope_folder(&self) -> Result<(), OperatorError> {
        let root = self.read(&self.config.remote_root_id, None).await?;
        if root.state.trashed != Evidence::Known(false) || root.item.kind != ItemKind::Folder {
            return Err(filesystem::stale());
        }
        Ok(())
    }

    /// Revalidates that a removal is authorized, wanted by the other replica and never
    /// takes along something the folder still contains.
    pub(super) async fn trash_guard(
        &self,
        r: &ExecuteOperationRequest,
    ) -> Result<(), OperatorError> {
        if !self.config.trash_propagation_authorized {
            return Err(filesystem::stale());
        }
        self.scope_folder().await?;
        if r.operation.action == OperationAction::TrashRemote {
            self.fs.confirm_scope_absence(
                &r.local,
                &self.config.sync_root_id,
                &self.config.provider_id,
            )?;
        } else {
            self.fs.check(&r.local)?;
        }
        if r.local.kind == Evidence::Known(FileKind::Directory) {
            if r.local.state == FileState::Present {
                self.fs
                    .require_empty(r.local.path.as_ref().ok_or_else(filesystem::stale)?)?;
            }
            if r.operation.action == OperationAction::TrashRemote {
                let id = r.remote.id.as_ref().ok_or_else(filesystem::stale)?;
                let folder = self.read(id, None).await?;
                let occupied = activity::page(
                    self.storage.has_children(
                        &self.token().await,
                        &folder.item,
                        self.fs.leaves_out_hidden(),
                    ),
                    |occupied| usize::from(*occupied),
                )
                .await
                .map_err(read_error)?;
                if folder.state.trashed != Evidence::Known(false) || occupied {
                    return Err(filesystem::stale());
                }
            }
        }
        Ok(())
    }

    pub(super) fn retained_local(&self, local: &LocalState) -> Result<LocalState, OperatorError> {
        if local.kind == Evidence::Known(FileKind::Directory) {
            self.fs
                .check_remote_source(OperationAction::CreateRemoteDirectory, local)
        } else {
            self.fs.check(local)
        }
    }
}
