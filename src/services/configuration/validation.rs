//! Fresh read-only checks before a configuration transaction.
use super::Configuration;
use drivesync_engine::{Account, AccountState, ListAccountsRequest};
use gettextrs::gettext;
/// Two selected folders cannot share files on this computer.
pub(super) fn check_places(value: &Configuration) -> Result<(), String> {
    let places: Vec<_> = value
        .pairs()
        .iter()
        .map(|pair| {
            crate::services::local_folder::native_path(&pair.local_uri)
                .unwrap_or_else(|| pair.local_display_path.clone().into())
        })
        .collect();
    for (index, place) in places.iter().enumerate() {
        for (other, inside) in places.iter().enumerate() {
            if index != other && inside.starts_with(place) {
                let name = |index: usize| value.folders[index].name.as_str();
                return Err(gettext("“{folder}” and “{other}” cannot use the same folder of this computer, nor one inside the other. Choose another folder for one of them.")
                    .replace("{folder}", name(index))
                    .replace("{other}", name(other)));
            }
        }
    }
    Ok(())
}
pub(super) async fn validate(
    engine: &crate::client::EngineClient,
    value: &Configuration,
) -> Result<Account, String> {
    Configuration::decode(&value.account_id, &value.encode())
        .map_err(|_| gettext("The configuration is incomplete."))?;
    let accounts = engine
        .list_accounts(ListAccountsRequest { provider: None })
        .await
        .map_err(|e| crate::core::error_messages::engine_error(&e))?;
    let Some(account) = accounts
        .accounts
        .iter()
        .find(|a| a.id == value.account_id && a.state == AccountState::Connected)
    else {
        return Err(gettext("Authorize your account before completing setup."));
    };
    let saved = super::load(&value.account_id).await.ok().flatten();
    let unavailable = || gettext("The selected folder is unavailable. Choose another folder.");
    if value.uses_account_folder() {
        crate::services::setup::check_local_folder(&value.local_uri)
            .await
            .map_err(|_| unavailable())?;
    }
    for folder in &value.folders {
        // A folder that already synchronizes must not hold back the others.
        let known = saved
            .as_ref()
            .is_some_and(|saved| saved.folders.iter().any(|known| known.id == folder.id));
        if let Some(local) = folder.local.as_ref().filter(|_| !known) {
            crate::services::setup::check_local_folder(&local.uri)
                .await
                .map_err(|_| format!("{}: {}", folder.name, unavailable()))?;
        }
    }
    check_places(value)?;
    for pair in value.pairs() {
        // A selected folder that is gone from the cloud must not hold back the others.
        let known = saved.as_ref().is_some_and(|saved| {
            saved
                .folders
                .iter()
                .any(|folder| folder.remote_id == pair.remote_id)
        });
        if known && !value.folders.is_empty() {
            continue;
        }
        engine
            .remote_folder(value.account_id.clone(), pair.remote_id)
            .await
            .map_err(|e| {
                crate::services::service_name::account_error(&e, Some(&account.provider))
            })?;
    }
    Ok(account.clone())
}
