//! Completed setup choices, atomically persisted only after fresh validation.
mod models;
mod storage;
mod synchronization;
mod validation;
use adw::gtk::gio;
use gettextrs::gettext;
pub(crate) use models::{Configuration, Saved, Start};
use storage::{file, write};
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
    let target = file(&value.account_id);
    save_checked_to(engine, value, &target, None).await
}
/// Saves `value` without the checks of [`save_checked`]; only the demonstration
/// profile, whose accounts are fictional, may skip them.
pub(crate) async fn store_unchecked(value: &Configuration) -> Result<(), adw::gtk::glib::Error> {
    write(&file(&value.account_id), value).await
}
/// Final setup also applies an optional local nickname through the Accounts API.
pub(crate) async fn save_checked_with_nickname(
    engine: &crate::client::EngineClient,
    value: Configuration,
    nickname: &str,
) -> Result<Saved, String> {
    let target = file(&value.account_id);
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
/// Counts what another cloud folder left in the chosen local folder; see
/// [`crate::client::EngineClient::leftover_items`]. Choices that keep the saved pair of
/// folders are not asked about again.
pub(crate) async fn leftover_items(
    engine: &drivesync_engine::Engine,
    value: &Configuration,
) -> usize {
    let mut value = value.clone();
    let Ok(uri) = crate::services::local_folder::operational_uri(&value.local_uri).await else {
        return 0;
    };
    value.local_uri = uri;
    if let Ok(Some(saved)) = load(&value.account_id).await {
        if (&saved.local_uri, &saved.remote_id) == (&value.local_uri, &value.remote_id) {
            return 0;
        }
    }
    let Some(request) = synchronization::request(&value) else {
        return 0;
    };
    engine
        .items_of_other_remote_folders(request)
        .await
        .unwrap_or_default()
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
async fn save_checked_to(
    engine: &crate::client::EngineClient,
    mut value: Configuration,
    target: &gio::File,
    nickname: Option<&str>,
) -> Result<Saved, String> {
    if value.local_display_path.is_empty() {
        value.local_display_path = crate::services::local_folder::display(&value.local_uri);
    }
    value.local_uri = crate::services::local_folder::operational_uri(&value.local_uri)
        .await
        .map_err(|_| gettext("The selected folder is unavailable. Choose another folder."))?;
    let account = validation::validate(engine, &value).await?;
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
