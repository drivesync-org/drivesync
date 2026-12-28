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
    /// The folders of an account with selected folders, each inside `local_uri`; empty for an
    /// account with a single folder.
    #[serde(default, skip_serializing_if = "Vec::is_empty")]
    pub folders: Vec<SelectedFolder>,
}

impl Configuration {
    /// Names of the selected folders, inside the account's local folder.
    pub(crate) fn folder_names(&self) -> Vec<String> {
        self.folders
            .iter()
            .map(|folder| folder.name.clone())
            .collect()
    }
}

/// One cloud folder of an account with selected folders.
#[derive(Clone, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct SelectedFolder {
    /// Identifies this choice; a folder that is chosen again gets a new one.
    pub id: String,
    /// Name of its folder inside the account's local folder.
    pub name: String,
    pub remote_id: String,
    pub remote_path: String,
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
            local_uri: gio::File::for_uri(&self.local_uri)
                .child(&folder.name)
                .uri()
                .into(),
            local_display_path: format!(
                "{}/{}",
                self.local_display_path.trim_end_matches('/'),
                folder.name
            ),
            remote_id: folder.remote_id.clone(),
            remote_path: folder.remote_path.clone(),
            folders: Vec::new(),
            ..self.clone()
        }
    }

    /// The pair that holds `path`, given from the account's local folder or in full. Without a
    /// path it is only known when there is a single one.
    pub(crate) fn pair_of(&self, path: Option<&std::path::Path>) -> Option<Self> {
        if self.folders.len() < 2 {
            return self.pairs().pop();
        }
        let path = path?;
        let root = std::path::Path::new(&self.local_display_path);
        let first = path
            .strip_prefix(root)
            .unwrap_or(path)
            .components()
            .next()?;
        self.folders
            .iter()
            .find(|folder| std::ffi::OsStr::new(&folder.name) == first.as_os_str())
            .map(|folder| self.pair(folder))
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
