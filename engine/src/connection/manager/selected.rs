//! Accounts whose folders were selected one by one. Each folder is one connection.
use super::{moves::Moves, *};
use crate::models::RemoteId;
use std::{
    os::unix::net::UnixListener,
    path::PathBuf,
    sync::{Mutex, Weak},
};

/// One selected folder and the connection that synchronizes it.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(super) struct Folder {
    /// First part of the paths that the account uses for what is in this folder.
    pub(super) name: String,
    pub(super) local_root: PathBuf,
    pub(super) choice: String,
    pub(super) connection: AccountId,
    pub(super) remote_root: RemoteId,
}

#[derive(Default)]
struct List {
    root: PathBuf,
    folders: Vec<Folder>,
    /// Connections that are being opened, so nothing is known about their contents yet.
    opening: BTreeSet<AccountId>,
}

/// The selected folders of one account, for as long as it is connected.
pub(in crate::connection) struct Selected {
    pub(super) account: AccountId,
    pub(super) inner: Weak<Inner>,
    /// Held while folders are added or removed.
    pub(super) transition: tokio::sync::Mutex<()>,
    list: Mutex<List>,
    pub(in crate::connection) lease: Mutex<Weak<UnixListener>>,
    pub(super) moves: Moves,
}

impl Selected {
    pub(super) fn new(account: AccountId, inner: &Arc<Inner>) -> Arc<Self> {
        Arc::new(Self {
            account,
            inner: Arc::downgrade(inner),
            transition: Default::default(),
            list: Default::default(),
            lease: Default::default(),
            moves: Default::default(),
        })
    }

    pub(super) fn root(&self) -> PathBuf {
        self.list.lock().unwrap().root.clone()
    }

    pub(super) fn folders(&self) -> Vec<Folder> {
        self.list.lock().unwrap().folders.clone()
    }

    pub(super) fn connections(&self) -> Vec<AccountId> {
        self.folders().into_iter().map(|f| f.connection).collect()
    }

    pub(super) fn opening(&self, connection: &AccountId) -> bool {
        self.list.lock().unwrap().opening.contains(connection)
    }

    fn opened(&self, connection: &AccountId) {
        self.list.lock().unwrap().opening.remove(connection);
    }

    /// Brings the list to `request`. Folders that did not change keep their session.
    pub(super) async fn configure(
        self: &Arc<Self>,
        engine: &Engine,
        request: SelectedFoldersRequest,
        preferences: SynchronizationPreferences,
    ) -> SelectedFoldersResult {
        let _transition = self.transition.lock().await;
        let folders: Vec<_> = request
            .folders
            .iter()
            .map(|folder| Folder {
                name: folder.name.clone(),
                local_root: folder.local_root.clone(),
                choice: folder.id.clone(),
                connection: self.account.folder(&folder.id),
                remote_root: folder.remote_root_id.clone(),
            })
            .collect();
        let removed: Vec<_> = self
            .connections()
            .into_iter()
            .filter(|old| folders.iter().all(|new| new.connection != *old))
            .collect();
        *self.list.lock().unwrap() = List {
            root: request.local_root.clone(),
            opening: folders.iter().map(|f| f.connection.clone()).collect(),
            folders: folders.clone(),
        };
        engine.inner.views.arrange(
            &self.account,
            folders
                .iter()
                .map(|f| (f.name.clone(), f.connection.clone()))
                .collect(),
        );
        for connection in removed {
            engine.release(&connection).await;
        }
        let mut failures = Vec::new();
        for folder in &folders {
            let opened = engine
                .connections()
                .configure_synchronization_with_preferences(
                    StartSynchronizationRequest {
                        account_id: folder.connection.clone(),
                        local_root: folder.local_root.clone(),
                        remote_root_id: folder.remote_root.clone(),
                        on_demand: request.on_demand,
                    },
                    preferences,
                )
                .await;
            self.opened(&folder.connection);
            if let Err(error) = opened {
                failures.push(SelectedFolderFailure {
                    name: folder.name.clone(),
                    error,
                });
            }
        }
        self.moves.wake();
        SelectedFoldersResult { failures }
    }

    /// Finds the folder of `item` from its path, and the item as that folder knows it. Items
    /// without a path are only known by identity, which every folder is asked about.
    pub(super) fn locate(
        &self,
        item: &SynchronizationItem,
    ) -> Option<(AccountId, SynchronizationItem)> {
        let path = item.local_path.as_ref()?;
        let (connection, inside) = self.folders().into_iter().find_map(|folder| {
            // A full path names its place on this computer, wherever the folder is.
            let start = if path.is_absolute() {
                &folder.local_root
            } else {
                std::path::Path::new(&folder.name)
            };
            let inside = path.strip_prefix(start).ok()?.to_owned();
            Some((folder.connection, inside))
        })?;
        Some((
            connection,
            SynchronizationItem {
                local_path: Some(inside),
                ..item.clone()
            },
        ))
    }
}

/// Every folder needs an identifier, a plain name, and folders of its own on both sides. That no
/// other synchronization uses the local one is checked when it starts.
pub(super) fn validate(request: &SelectedFoldersRequest) -> EngineResult<()> {
    let mut names = BTreeSet::new();
    let mut choices = BTreeSet::new();
    let mut remotes = BTreeSet::new();
    let mut places = BTreeSet::new();
    let valid = !request.account_id.is_folder()
        && request.local_root.is_absolute()
        && request.folders.iter().all(|folder| {
            let path = std::path::Path::new(&folder.name);
            let mut parts = path.components();
            matches!(parts.next(), Some(std::path::Component::Normal(name)) if name == path.as_os_str())
                && parts.next().is_none()
                && !folder.name.starts_with(".drivesync")
                && folder.local_root.is_absolute()
                && !folder.id.is_empty()
                && !folder.remote_root_id.0.trim().is_empty()
                && choices.insert(folder.id.clone())
                && names.insert(folder.name.clone())
                && places.insert(folder.local_root.clone())
                && remotes.insert(folder.remote_root_id.0.clone())
        });
    if valid {
        Ok(())
    } else {
        Err(super::super::synchronization::error(
            SynchronizationErrorKind::InvalidConfiguration,
        ))
    }
}
