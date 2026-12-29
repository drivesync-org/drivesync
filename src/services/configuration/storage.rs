//! Existing versioned GKeyFile format and atomic configuration storage.
use super::{Configuration, LocalFolder, SelectedFolder};
use adw::gtk::{gio, glib};
use drivesync_engine::AccountId;
use gio::prelude::*;
pub(super) fn invalid() -> glib::Error {
    glib::Error::new(
        gio::IOErrorEnum::InvalidData,
        "Invalid completed setup configuration",
    )
}
impl Configuration {
    pub(super) fn encode(&self) -> String {
        let key = glib::KeyFile::new();
        key.set_integer("Configuration", "version", 0);
        key.set_boolean("Configuration", "on-demand", self.on_demand);
        key.set_string("Configuration", "account-id", &self.account_id.0);
        key.set_string("Configuration", "local-uri", &self.local_uri);
        key.set_string(
            "Configuration",
            "local-display-path",
            &self.local_display_path,
        );
        if self.folders.is_empty() {
            key.set_string("Configuration", "remote-id", &self.remote_id);
            key.set_string("Configuration", "remote-path", &self.remote_path);
        }
        for (index, folder) in self.folders.iter().enumerate() {
            let group = folder_group(index);
            key.set_string(&group, "id", &folder.id);
            key.set_string(&group, "name", &folder.name);
            key.set_string(&group, "remote-id", &folder.remote_id);
            key.set_string(&group, "remote-path", &folder.remote_path);
            if let Some(local) = &folder.local {
                key.set_string(&group, "local-uri", &local.uri);
                key.set_string(&group, "local-display-path", &local.display_path);
            }
        }
        key.set_string(
            "Synchronization",
            "direction",
            match self.preferences.direction {
                drivesync_engine::SynchronizationDirection::Bidirectional => "bidirectional",
                drivesync_engine::SynchronizationDirection::DownloadOnly => "download",
                drivesync_engine::SynchronizationDirection::UploadOnly => "upload",
            },
        );
        key.set_boolean(
            "Synchronization",
            "propagate-deletions",
            self.preferences.propagate_deletions,
        );
        key.set_boolean(
            "Synchronization",
            "confirm-deletions",
            self.preferences.confirm_deletions,
        );
        key.set_boolean(
            "Synchronization",
            "sync-hidden-folders",
            self.preferences.sync_hidden_folders,
        );
        key.to_data().into()
    }
    pub(super) fn decode(account_id: &AccountId, text: &str) -> Result<Self, glib::Error> {
        let key = glib::KeyFile::new();
        key.load_from_data(text, glib::KeyFileFlags::NONE)?;
        let version = key.integer("Configuration", "version")?;
        if version != 0 || key.string("Configuration", "account-id")?.as_str() != account_id.0 {
            return Err(invalid());
        }
        let mut folders = Vec::new();
        while key.has_group(&folder_group(folders.len())) {
            let group = folder_group(folders.len());
            let local = if key.has_key(&group, "local-uri")? {
                Some(LocalFolder {
                    uri: key.string(&group, "local-uri")?.into(),
                    display_path: key.string(&group, "local-display-path")?.into(),
                })
            } else {
                None
            };
            folders.push(SelectedFolder {
                local,
                id: key.string(&group, "id")?.into(),
                name: key.string(&group, "name")?.into(),
                remote_id: key.string(&group, "remote-id")?.into(),
                remote_path: key.string(&group, "remote-path")?.into(),
            });
        }
        let single = |name| -> Result<String, glib::Error> {
            if folders.is_empty() {
                Ok(key.string("Configuration", name)?.into())
            } else {
                Ok(String::new())
            }
        };
        let value = Self {
            preferences: drivesync_engine::SynchronizationPreferences {
                direction: match key.string("Synchronization", "direction")?.as_str() {
                    "bidirectional" => drivesync_engine::SynchronizationDirection::Bidirectional,
                    "download" => drivesync_engine::SynchronizationDirection::DownloadOnly,
                    "upload" => drivesync_engine::SynchronizationDirection::UploadOnly,
                    _ => return Err(invalid()),
                },
                propagate_deletions: key.boolean("Synchronization", "propagate-deletions")?,
                confirm_deletions: key.boolean("Synchronization", "confirm-deletions")?,
                // Absent from what DriveSync 0.1.7 and earlier saved.
                sync_hidden_folders: key.has_key("Synchronization", "sync-hidden-folders")?
                    && key.boolean("Synchronization", "sync-hidden-folders")?,
            },
            on_demand: key.boolean("Configuration", "on-demand")?,
            account_id: account_id.clone(),
            local_uri: key.string("Configuration", "local-uri")?.into(),
            local_display_path: key.string("Configuration", "local-display-path")?.into(),
            remote_id: single("remote-id")?,
            remote_path: single("remote-path")?,
            folders,
        };
        // The names are checked first, since only a plain one can be joined to the local folder.
        let incomplete = value
            .folders
            .iter()
            .any(|folder| folder.id.is_empty() || !is_folder_name(&folder.name))
            || value.pairs().iter().any(|pair| {
                pair.remote_id.is_empty()
                    || pair.remote_path.is_empty()
                    || !pair.local_uri.starts_with("file://")
                    || gio::File::for_uri(&pair.local_uri).path().is_none()
                    || pair.local_display_path.is_empty()
            });
        if incomplete
            || !value.local_uri.starts_with("file://")
            || gio::File::for_uri(&value.local_uri).path().is_none()
            || value.local_display_path.is_empty()
        {
            return Err(invalid());
        }
        Ok(value)
    }
}
fn folder_group(index: usize) -> String {
    format!("Folder {}", index + 1)
}
/// Whether `name` stays directly inside the folder that it is joined to.
fn is_folder_name(name: &str) -> bool {
    let mut parts = std::path::Path::new(name).components();
    matches!(parts.next(), Some(std::path::Component::Normal(part)) if part == name)
        && parts.next().is_none()
}
fn stored(id: &AccountId, suffix: &str) -> gio::File {
    let name: String = id.0.bytes().map(|b| format!("{b:02x}")).collect();
    gio::File::for_path(
        glib::user_config_dir()
            .join("drivesync/connections")
            .join(format!("{name}{suffix}")),
    )
}
/// Where the choices of an account with a single folder are stored.
pub(super) fn file(id: &AccountId) -> gio::File {
    stored(id, ".ini")
}
/// Where the choices of an account with selected folders are stored. Versions that do not know
/// them must not take one of the folders for the whole account, so they never read this file.
fn folders_file(id: &AccountId) -> gio::File {
    stored(id, ".folders.ini")
}
pub(super) fn file_of(value: &Configuration) -> gio::File {
    if value.folders.is_empty() {
        file(&value.account_id)
    } else {
        folders_file(&value.account_id)
    }
}
pub(super) async fn read(
    file: &gio::File,
    id: &AccountId,
) -> Result<Option<Configuration>, glib::Error> {
    match file.load_contents_future().await {
        Ok((bytes, _)) => {
            Configuration::decode(id, std::str::from_utf8(&bytes).map_err(|_| invalid())?).map(Some)
        }
        Err(error) if error.matches(gio::IOErrorEnum::NotFound) => Ok(None),
        Err(error) => Err(error),
    }
}
/// Absence is incomplete setup; unreadable or malformed settings are never absence.
pub(crate) async fn load(id: &AccountId) -> Result<Option<Configuration>, glib::Error> {
    match read(&folders_file(id), id).await? {
        Some(value) => Ok(Some(value)),
        None => read(&file(id), id).await,
    }
}
pub(super) async fn write(file: &gio::File, value: &Configuration) -> Result<(), glib::Error> {
    use std::os::unix::fs::DirBuilderExt;
    let parent = file.parent().and_then(|p| p.path()).ok_or_else(invalid)?;
    gio::spawn_blocking(move || {
        std::fs::DirBuilder::new()
            .recursive(true)
            .mode(0o700)
            .create(parent)
    })
    .await
    .map_err(|_| invalid())?
    .map_err(|_| {
        glib::Error::new(
            gio::IOErrorEnum::Failed,
            "Could not prepare configuration storage",
        )
    })?;
    file.replace_contents_future(
        value.encode().into_bytes(),
        None,
        false,
        gio::FileCreateFlags::PRIVATE | gio::FileCreateFlags::REPLACE_DESTINATION,
    )
    .await
    .map(|_| ())
    .map_err(|(_, e)| e)
}
/// Called only after the owning account has been disconnected successfully.
pub(crate) async fn remove(id: &AccountId) -> Result<(), glib::Error> {
    crate::services::desktop_integration::configured_root(id, None, &[]);
    for file in [folders_file(id), file(id)] {
        match file.delete_future(glib::Priority::DEFAULT).await {
            Ok(()) => {}
            Err(e) if e.matches(gio::IOErrorEnum::NotFound) => {}
            Err(e) => return Err(e),
        }
    }
    Ok(())
}
