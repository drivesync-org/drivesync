//! Completed account configuration values.
use drivesync_engine::AccountId;
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct Configuration {
    pub on_demand: bool,
    pub preferences: drivesync_engine::SynchronizationPreferences,
    pub account_id: AccountId,
    /// URI whose path is accessible to the Engine inside the sandbox.
    pub local_uri: String,
    /// Native path retained for user-facing presentation only.
    pub local_display_path: String,
    /// The cloud folder of an account that synchronizes a single one; empty otherwise.
    pub remote_id: String,
    pub remote_path: String,
    /// The folders of an account with selected folders, each inside `local_uri` unless it was
    /// given another place; empty for an account with a single folder.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub folders: Vec<SelectedFolder>,
}

/// A folder of this computer: see the fields of [`Configuration`].
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct LocalFolder {
    pub uri: String,
    pub display_path: String,
}

/// One cloud folder of an account with selected folders.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct SelectedFolder {
    /// Identifies this choice; a folder that is chosen again gets a new one.
    pub id: String,
    /// Tells it from the others, and names its folder inside the account's local folder.
    pub name: String,
    pub remote_id: String,
    pub remote_path: String,
    /// The folder that the user chose for it, if not the one named after it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub local: Option<LocalFolder>,
}

impl SelectedFolder {
    /// A new choice, named after the cloud folder and unlike the others.
    pub(crate) fn new(remote_id: String, remote_path: String, others: &[Self]) -> Self {
        let last = remote_path.rsplit(" / ").next().unwrap_or_default();
        let base = crate::services::local_folder::default_folder_name(last)
            .unwrap_or_else(|| "DriveSync".into());
        let used = |name: &str| {
            others
                .iter()
                .any(|other| other.name.to_lowercase() == name.to_lowercase())
        };
        let name = std::iter::once(base.clone())
            .chain((2..).map(|number| format!("{base} ({number})")))
            .find(|name| !used(name))
            .expect("an unused number always exists");
        Self {
            id: adw::gtk::glib::uuid_string_random().into(),
            name,
            remote_id,
            remote_path,
            local: None,
        }
    }

    /// Adds a cloud folder to `folders`, or puts it in the place of the one identified by
    /// `replaced`, which keeps the local folder that the user chose. That is a new choice too.
    /// Returns `false` when another folder of the list already holds it.
    pub(crate) fn choose(
        folders: &mut Vec<Self>,
        replaced: Option<&str>,
        remote_id: String,
        remote_path: String,
    ) -> bool {
        let position = folders
            .iter()
            .position(|folder| Some(folder.id.as_str()) == replaced);
        if let Some(same) = folders.iter().position(|f| f.remote_id == remote_id) {
            return Some(same) == position;
        }
        let Some(position) = position else {
            folders.push(Self::new(remote_id, remote_path, folders));
            return true;
        };
        let old = folders.remove(position);
        let mut folder = Self::new(remote_id, remote_path, folders);
        folder.local = old.local;
        folders.insert(position, folder);
        true
    }

    /// Where its files are kept, for the user. `root` is the account's local folder.
    pub(crate) fn display_path(&self, root: &str) -> String {
        match &self.local {
            Some(local) => local.display_path.clone(),
            None => format!("{}/{}", root.trim_end_matches('/'), self.name),
        }
    }

    /// Keeps its files in another folder from now on. That is a new choice, which starts by
    /// comparing both sides: what is missing in the new place was never deleted there.
    pub(crate) fn keep_in(&mut self, local: LocalFolder) {
        if self.local.as_ref() != Some(&local) {
            self.local = Some(local);
            self.id = adw::gtk::glib::uuid_string_random().into();
        }
    }
}

impl Configuration {
    /// Each pair of folders that is synchronized, as if it were the only one.
    pub(crate) fn pairs(&self) -> Vec<Self> {
        if self.folders.is_empty() {
            return vec![self.clone()];
        }
        self.folders
            .iter()
            .map(|folder| self.pair(folder))
            .collect()
    }

    fn pair(&self, folder: &SelectedFolder) -> Self {
        use adw::gtk::{gio, prelude::FileExt};
        Self {
            local_uri: match &folder.local {
                Some(local) => local.uri.clone(),
                None => gio::File::for_uri(&self.local_uri)
                    .child(&folder.name)
                    .uri()
                    .into(),
            },
            local_display_path: folder.display_path(&self.local_display_path),
            remote_id: folder.remote_id.clone(),
            remote_path: folder.remote_path.clone(),
            folders: Vec::new(),
            ..self.clone()
        }
    }

    /// The pair that holds `path`, given in full or as the Engine names the items of an account:
    /// starting with the name of the selected folder. Without a path it is only known when there
    /// is a single one.
    pub(crate) fn pair_of(&self, path: Option<&std::path::Path>) -> Option<Self> {
        if self.folders.len() < 2 {
            return self.pairs().pop();
        }
        let path = path?;
        if path.is_absolute() {
            let mut pairs = self.pairs().into_iter();
            return pairs.find(|pair| path.starts_with(&pair.local_display_path));
        }
        self.folder_of(path).map(|(folder, _)| self.pair(folder))
    }

    /// The selected folder of an item, and the path of the item inside it.
    fn folder_of<'a>(
        &self,
        path: &'a std::path::Path,
    ) -> Option<(&SelectedFolder, &'a std::path::Path)> {
        self.folders
            .iter()
            .find_map(|folder| Some((folder, path.strip_prefix(&folder.name).ok()?)))
    }

    /// The file of an item, whose path is given as in [`Self::pair_of`].
    pub(crate) fn file_of(&self, path: &std::path::Path) -> Option<adw::gtk::gio::File> {
        use adw::gtk::{gio, prelude::FileExt};
        if path.is_absolute() {
            return Some(gio::File::for_path(path));
        }
        let (root, path) = if self.folders.is_empty() {
            (self.local_uri.clone(), path)
        } else {
            let (folder, path) = self.folder_of(path)?;
            (self.pair(folder).local_uri, path)
        };
        let root = gio::File::for_uri(&root);
        Some(if path.as_os_str().is_empty() {
            root
        } else {
            root.resolve_relative_path(path)
        })
    }

    /// Whether some files are kept inside the account's local folder.
    pub(crate) fn uses_account_folder(&self) -> bool {
        self.folders.is_empty() || self.folders.iter().any(|folder| folder.local.is_none())
    }
}

/// What happened to the synchronization of choices that were already saved.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) enum Start {
    Started,
    /// It did not start for a passing reason and is being tried again automatically.
    Retrying,
    /// It needs the user; carries the translated cause.
    Blocked(String),
}

/// Choices that were checked and stored, whether or not they are synchronizing.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct Saved {
    #[serde(flatten)]
    pub configuration: Configuration,
    pub start: Start,
}

/// What another cloud folder left in a chosen local folder.
pub(crate) struct Leftover {
    /// The selected folder that is kept there, unless the account has a single one.
    pub folder: Option<String>,
    /// The local folder, for the user.
    pub path: String,
    pub items: usize,
}
