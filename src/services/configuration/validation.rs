//! Fresh read-only checks before a configuration transaction.
use super::Configuration;
use drivesync_engine::{Account, AccountState, ListAccountsRequest};
use gettextrs::gettext;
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
    crate::services::setup::check_local_folder(&value.local_uri)
        .await
        .map_err(|_| gettext("The selected folder is unavailable. Choose another folder."))?;
    let saved = super::load(&value.account_id).await.ok().flatten();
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
