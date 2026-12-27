//! Names the service of an account in messages written for Google Drive.
//!
//! Every translation of those messages keeps the product name as it is, so the name can be
//! replaced after translation. Messages for Google Drive accounts are returned unchanged.
use super::setup::{list_providers, RegisteredProvider};
use drivesync_engine::{Account, ProviderId};
use gettextrs::gettext;

/// The service those messages were written for.
const WRITTEN_FOR: &str = "google";
/// Longest first, so that a longer name is never replaced in parts.
const WRITTEN: [&str; 4] = ["Google Workspace", "Google Drive", "Google", "Drive"];

/// The catalog entry of `provider`, unless the messages were written for it.
fn other(provider: &ProviderId) -> Option<RegisteredProvider> {
    list_providers()
        .into_iter()
        .find(|p| &p.id == provider && p.id.0 != WRITTEN_FOR)
}

/// `text`, already translated, for an account of `provider`. Pass only the message itself:
/// the name of a file must not be changed.
pub(crate) fn named(text: String, provider: &ProviderId) -> String {
    match other(provider) {
        Some(provider) => replace(&text, &provider.name),
        None => text,
    }
}

/// `text` for the only service of `accounts`, or `several` when they use more than one.
pub(crate) fn shared(text: String, several: String, accounts: &[Account]) -> String {
    let mut providers = accounts.iter().map(|account| &account.provider);
    match providers.next() {
        Some(first) if providers.all(|provider| provider == first) => named(text, first),
        Some(_) => several,
        None => text,
    }
}

/// A failure of an account, in the terms of its service.
pub(crate) fn account_error(
    error: &drivesync_engine::EngineError,
    provider: Option<&ProviderId>,
) -> String {
    use drivesync_engine::{AccountsError as A, EngineErrorKind as E};
    let general = crate::core::error_messages::engine_error(error);
    let Some(provider) = provider else {
        return general;
    };
    if other(provider).is_none() {
        return general;
    }
    match error.kind {
        E::AuthorizationDenied
        | E::AuthorizationUnavailable
        | E::InvalidConfiguration
        | E::OAuthAccountMismatch
        | E::Accounts(A::AuthorizationFailed | A::CredentialMissing) => {
            gettext("Authorization was not completed. Sign in again.")
        }
        _ => named(general, provider),
    }
}

/// Replaces whole names only: "DriveSync" contains one of them.
fn replace(text: &str, name: &str) -> String {
    let mut result = String::with_capacity(text.len());
    let mut rest = text;
    while let Some(next) = rest.chars().next() {
        let starts = !result.ends_with(char::is_alphanumeric);
        let found = WRITTEN.iter().find(|written| {
            starts
                && rest
                    .strip_prefix(**written)
                    .is_some_and(|after| !after.starts_with(char::is_alphanumeric))
        });
        if let Some(written) = found {
            result.push_str(name);
            rest = &rest[written.len()..];
        } else {
            result.push(next);
            rest = &rest[next.len_utf8()..];
        }
    }
    result
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_messages_of_other_services_change() {
        let text = "O DriveSync não sincroniza este tipo de arquivo do Google Drive.";
        assert_eq!(named(text.into(), &ProviderId("google".into())), text);
        assert_eq!(
            named(text.into(), &ProviderId("dropbox".into())),
            "O DriveSync não sincroniza este tipo de arquivo do Dropbox."
        );
    }

    #[test]
    fn a_name_that_contains_another_one_is_written_once() {
        assert_eq!(
            named(
                "Google Drive e Drive".into(),
                &ProviderId("onedrive".into())
            ),
            "OneDrive e OneDrive"
        );
    }

    #[test]
    fn whole_names_are_replaced_wherever_they_stand() {
        assert_eq!(replace("Drive", "Dropbox"), "Dropbox");
        assert_eq!(
            replace("Scan complete. Checking Drive…", "Dropbox"),
            "Scan complete. Checking Dropbox…"
        );
        assert_eq!(
            replace("Google could not be reached.", "Dropbox"),
            "Dropbox could not be reached."
        );
        assert_eq!(
            replace("atalho do Google Workspace.", "Dropbox"),
            "atalho do Dropbox."
        );
        assert_eq!(
            replace("DriveSync, OneDrive", "Dropbox"),
            "DriveSync, OneDrive"
        );
    }
}
