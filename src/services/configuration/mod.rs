//! Completed setup choices, atomically persisted only after fresh validation.
mod models;
mod storage;
mod synchronization;
mod validation;
use adw::gtk::{self, gio, prelude::FileExt};
use gettextrs::gettext;
pub(crate) use models::{Configuration, Leftover, LocalFolder, Saved, SelectedFolder, Start};
#[cfg(test)]
use storage::file;
use storage::{file_of, write};
pub(crate) use storage::{load, remove};
use synchronization::apply_synchronization;
pub(crate) use synchronization::restore_synchronization;
/// Rechecks account authorization, local access and the exact remote folder before
/// replacing saved choices. Failure leaves any previously completed record intact. Once
/// they are saved, [`Saved::start`] tells whether their synchronization started.
pub(crate) async fn save_checked(
    engine: &crate::client::EngineClient,
    value: Configuration,
) -> Result<Saved, String> {
    let target = file_of(&value);
    save_checked_to(engine, value, &target, None).await
}
/// Saves `value` without the checks of [`save_checked`]; only the demonstration
/// profile, whose accounts are fictional, may skip them.
pub(crate) async fn store_unchecked(value: &Configuration) -> Result<(), adw::gtk::glib::Error> {
    write(&file_of(value), value).await
}
/// Final setup also applies an optional local nickname through the Accounts API.
pub(crate) async fn save_checked_with_nickname(
    engine: &crate::client::EngineClient,
    value: Configuration,
    nickname: &str,
) -> Result<Saved, String> {
    let target = file_of(&value);
    save_checked_to(engine, value, &target, Some(nickname)).await
}
/// Starts the synchronization of the saved choices again, after a stop that nothing repeats.
pub(crate) async fn restart(
    engine: &crate::client::EngineClient,
    account: &drivesync_engine::AccountId,
) -> Result<(), String> {
    let Ok(Some(value)) = load(account).await else {
        return Err(gettext(
            "Saved configuration could not be read. Your account has been preserved.",
        ));
    };
    engine
        .stop_synchronization(account.clone())
        .await
        .map_err(|error| crate::core::error_messages::engine_error(&error))?;
    match save_checked(engine, value).await?.start {
        Start::Started => Ok(()),
        Start::Retrying => Err(retrying_message()),
        Start::Blocked(cause) => Err(cause),
    }
}
/// Counts what another cloud folder left in the chosen local folders; see
/// [`crate::client::EngineClient::leftover_items`]. Choices that keep the saved pair of
/// folders are not asked about again.
pub(crate) async fn leftover_items(
    engine: &drivesync_engine::Engine,
    value: &Configuration,
) -> usize {
    let Ok(value) = synchronization::reachable(value.clone()).await else {
        return 0;
    };
    let saved = match load(&value.account_id).await {
        Ok(Some(saved)) => saved.pairs(),
        _ => Vec::new(),
    };
    let mut left = 0;
    for pair in value.pairs() {
        let kept = saved.iter().any(|saved| {
            (&saved.local_uri, &saved.remote_id) == (&pair.local_uri, &pair.remote_id)
        });
        if kept {
            continue;
        }
        let Some(request) = synchronization::request(&pair) else {
            continue;
        };
        left += engine
            .items_of_other_remote_folders(request)
            .await
            .unwrap_or_default();
    }
    left
}
/// The chosen local folders that still have something of another cloud folder, each apart.
pub(crate) async fn leftovers(
    engine: &crate::client::EngineClient,
    value: &Configuration,
) -> Vec<Leftover> {
    let mut left = Vec::new();
    for (index, pair) in value.pairs().into_iter().enumerate() {
        let folder = value.folders.get(index);
        let items = engine
            .leftover_items(&Configuration {
                folders: folder.cloned().into_iter().collect(),
                ..value.clone()
            })
            .await;
        if items > 0 {
            left.push(Leftover {
                folder: folder.map(|folder| folder.id.clone()),
                path: pair.local_display_path,
                items,
            });
        }
    }
    left
}
/// Tells that the choices were stored but the user has to solve `cause`.
pub(crate) fn blocked_message(cause: &str) -> String {
    gettext("Your choices were saved, but synchronization has not started. {cause}")
        .replace("{cause}", cause)
}
/// Tells that the choices were stored and the start is being tried again.
pub(crate) fn retrying_message() -> String {
    gettext("Synchronization has not started yet. DriveSync will try again automatically.")
}
/// Creates the local folders of newly selected cloud folders. One that was already saved and is
/// missing is never created again: it would look like everything in it had been deleted.
async fn create_folders(value: &Configuration) -> Result<(), String> {
    let known = match load(&value.account_id).await {
        Ok(Some(saved)) => saved.folders,
        _ => Vec::new(),
    };
    for (folder, pair) in value.folders.iter().zip(value.pairs()) {
        // One that the user chose already exists.
        if folder.local.is_some() || known.iter().any(|known| known.id == folder.id) {
            continue;
        }
        let created = gio::File::for_uri(&pair.local_uri)
            .make_directory_future(gtk::glib::Priority::DEFAULT)
            .await;
        match created {
            Ok(()) => {}
            Err(error) if error.matches(gio::IOErrorEnum::Exists) => {}
            Err(_) => {
                return Err(
                    gettext("The folder {folder} could not be created on this computer.")
                        .replace("{folder}", &pair.local_display_path),
                )
            }
        }
    }
    Ok(())
}
async fn save_checked_to(
    engine: &crate::client::EngineClient,
    mut value: Configuration,
    target: &gio::File,
    nickname: Option<&str>,
) -> Result<Saved, String> {
    if value.local_display_path.is_empty() {
        value.local_display_path = crate::services::local_folder::display(&value.local_uri);
    }
    value = synchronization::reachable(value)
        .await
        .map_err(|_| gettext("The selected folder is unavailable. Choose another folder."))?;
    let saved = load(&value.account_id).await.ok().flatten();
    if saved.is_some_and(|saved| saved.folders.is_empty() != value.folders.is_empty()) {
        // One way of synchronizing cannot take over what the other recorded.
        return Err(gettext("To change how this account synchronizes, disconnect it and add it again with an empty folder."));
    }
    let account = validation::validate(engine, &value).await?;
    create_folders(&value).await?;
    let name = nickname.map(str::trim).filter(|name| !name.is_empty());
    let changed = name.is_some() && name != account.display_name.as_deref();
    if changed {
        super::accounts::rename(engine, value.account_id.clone(), name.map(str::to_owned))
            .await
            .map_err(|e| crate::core::error_messages::engine_error(&e))?;
    }
    if write(target, &value).await.is_err() {
        if changed
            && super::accounts::rename(
                engine,
                value.account_id.clone(),
                account.display_name.clone(),
            )
            .await
            .is_err()
        {
            return Err(gettext("The configuration could not be saved or the previous account name restored. Try again."));
        }
        return Err(gettext("The configuration could not be saved. Try again."));
    }
    let start = apply_synchronization(engine, &value).await;
    Ok(Saved {
        configuration: value,
        start,
    })
}
#[cfg(test)]
pub(crate) use tests::seed as seed_for_test;
#[cfg(test)]
mod tests;
