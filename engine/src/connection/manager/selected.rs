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
    /// Folder directly inside the account's local folder.
    pub(super) name: String,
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
                        local_root: request.local_root.join(&folder.name),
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
        let relative = path.strip_prefix(self.root()).unwrap_or(path);
        let mut parts = relative.components();
        let name = parts.next()?.as_os_str().to_owned();
        let folder = self
            .folders()
            .into_iter()
            .find(|folder| *folder.name == *name)?;
        Some((
            folder.connection,
            SynchronizationItem {
                local_path: Some(parts.as_path().to_owned()),
                ..item.clone()
            },
        ))
    }
}

/// Every folder needs an identifier, a name directly inside the account's folder and a cloud
/// folder of its own.
pub(super) fn validate(request: &SelectedFoldersRequest) -> EngineResult<()> {
    let mut names = BTreeSet::new();
    let mut choices = BTreeSet::new();
    let mut remotes = BTreeSet::new();
    let valid = !request.account_id.is_folder()
        && request.local_root.is_absolute()
        && request.folders.iter().all(|folder| {
            let path = std::path::Path::new(&folder.name);
            let mut parts = path.components();
            matches!(parts.next(), Some(std::path::Component::Normal(name)) if name == path.as_os_str())
                && parts.next().is_none()
                && !folder.name.starts_with(".drivesync")
                && !folder.id.is_empty()
                && !folder.remote_root_id.0.trim().is_empty()
                && choices.insert(folder.id.clone())
                && names.insert(folder.name.clone())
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
