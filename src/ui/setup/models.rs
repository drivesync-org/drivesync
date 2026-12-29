//! Setup navigation and operation state, independent of widget structure.
use crate::services::configuration::SelectedFolder;
use crate::services::setup::{RegisteredProvider, SetupDraft};
use crate::ui::components::remote_folder_picker::{RemoteFolderLocation, RemoteFolderPickerResult};
use drivesync_engine::{Account, AccountState, SignInId};

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(super) enum Step {
    #[default]
    Provider,
    Credentials,
    Connection,
    Activation,
    Mode,
    Folders,
    Preferences,
    Review,
}
impl Step {
    pub(super) fn name(self) -> &'static str {
        match self {
            Self::Provider => "provider",
            Self::Credentials => "credentials",
            Self::Connection => "connection",
            Self::Activation => "activation",
            Self::Mode => "mode",
            Self::Folders => "folders",
            Self::Preferences => "preferences",
            Self::Review => "review",
        }
    }
    fn personal_credentials_title(self) -> String {
        match self {
            Self::Provider => gettextrs::gettext("1 of 8 · Choose provider"),
            Self::Credentials => gettextrs::gettext("2 of 8 · Personal credentials"),
            Self::Connection => gettextrs::gettext("3 of 8 · Authenticate Google account"),
            Self::Activation => gettextrs::gettext("4 of 8 · Enable Google Drive API"),
            Self::Mode => gettextrs::gettext("5 of 8 · Choose how to synchronize"),
            Self::Folders => gettextrs::gettext("6 of 8 · Choose folders"),
            Self::Preferences => gettextrs::gettext("7 of 8 · Account preferences"),
            Self::Review => gettextrs::gettext("8 of 8 · Review configuration"),
        }
    }
    fn browser_title(self) -> String {
        match self {
            Self::Provider => gettextrs::gettext("1 of 6 · Choose provider"),
            Self::Credentials | Self::Connection | Self::Activation => {
                gettextrs::gettext("2 of 6 · Sign in")
            }
            Self::Mode => gettextrs::gettext("3 of 6 · Choose how to synchronize"),
            Self::Folders => gettextrs::gettext("4 of 6 · Choose folders"),
            Self::Preferences => gettextrs::gettext("5 of 6 · Account preferences"),
            Self::Review => gettextrs::gettext("6 of 6 · Review configuration"),
        }
    }
}
/// Steps when each account needs its own credentials.
const PERSONAL_CREDENTIALS_STEPS: &[Step] = &[
    Step::Provider,
    Step::Credentials,
    Step::Connection,
    Step::Activation,
    Step::Mode,
    Step::Folders,
    Step::Preferences,
    Step::Review,
];
/// Steps when browser sign-in is all an account needs.
const BROWSER_STEPS: &[Step] = &[
    Step::Provider,
    Step::Connection,
    Step::Mode,
    Step::Folders,
    Step::Preferences,
    Step::Review,
];
fn path(location: &RemoteFolderLocation) -> String {
    let names: Vec<_> = location
        .path
        .iter()
        .map(|folder| folder.name.as_str())
        .collect();
    names.join(" / ")
}
/// One account's setup state. Provider changes cannot reuse another identity.
#[derive(Default)]
pub(super) struct SetupState {
    pub(crate) step: Step,
    pub(crate) folders_only: bool,
    pub(crate) configuration_unavailable: bool,
    pub(crate) saved_configuration: Option<crate::services::configuration::Configuration>,
    pub(crate) credential_file: Option<std::path::PathBuf>,
    pub(crate) activation_url: Option<String>,
    pub(crate) on_demand: bool,
    pub(crate) preferences: drivesync_engine::SynchronizationPreferences,
    pub(crate) provider: Option<RegisteredProvider>,
    /// The last provider chosen, whose credentials and choices are still here even after it
    /// is unselected.
    pub(crate) last_provider: Option<drivesync_engine::ProviderId>,
    pub(crate) account: Option<Account>,
    pub(crate) draft: SetupDraft,
    /// Empty keeps the current local display name; edits remain in memory until completion.
    pub(crate) account_nickname: String,
    /// Current setup only; folder selection is account configuration only.
    pub(crate) remote_folder: Option<RemoteFolderLocation>,
    /// Folders are selected one by one instead of synchronizing a single one.
    pub(crate) select_folders: bool,
    pub(crate) folders: Vec<SelectedFolder>,
    /// The selected folder whose remote folder is being chosen again.
    pub(crate) replaced_folder: Option<String>,
    pub(crate) remote_authorization_required: bool,
    pub(crate) busy: bool,
    pub(crate) signing_in: bool,
    pub(crate) cancelling_sign_in: bool,
    pub(crate) closed: bool,
    pub(crate) closing: bool,
    pub(crate) attempt: Option<SignInId>,
    pub(crate) authorization_url: Option<String>,
    pub(crate) feedback: String,
    /// Invalidates asynchronous results after cancellation or a newer operation.
    pub(crate) generation: u64,
}
impl SetupState {
    pub(crate) fn personal_credentials(&self) -> bool {
        self.provider
            .as_ref()
            .is_none_or(|provider| provider.personal_credentials)
    }
    fn steps(&self) -> &'static [Step] {
        if self.personal_credentials() {
            PERSONAL_CREDENTIALS_STEPS
        } else {
            BROWSER_STEPS
        }
    }
    fn position(&self) -> usize {
        self.steps()
            .iter()
            .position(|step| *step == self.step)
            .unwrap_or(0)
    }
    pub(crate) fn next_step(&self) -> Step {
        let steps = self.steps();
        steps[(self.position() + 1).min(steps.len() - 1)]
    }
    pub(crate) fn progress(&self) -> f64 {
        (self.position() + 1) as f64 / self.steps().len() as f64
    }
    pub(crate) fn title(&self) -> String {
        if self.personal_credentials() {
            self.step.personal_credentials_title()
        } else {
            self.step.browser_title()
        }
    }
    /// The provider of the account being set up: the saved account's, or the one chosen.
    pub(crate) fn provider_id(&self) -> Option<drivesync_engine::ProviderId> {
        self.account
            .as_ref()
            .map(|account| account.provider.clone())
            .or_else(|| self.provider.as_ref().map(|provider| provider.id.clone()))
    }
    pub(crate) fn select_provider(&mut self, provider: RegisteredProvider) {
        let last = self.last_provider.replace(provider.id.clone());
        let last = self.provider.as_ref().map(|old| old.id.clone()).or(last);
        if last.is_some_and(|last| last != provider.id)
            || self
                .account
                .as_ref()
                .is_some_and(|account| account.provider != provider.id)
        {
            self.account = None;
            self.credential_file = None;
            self.activation_url = None;
            self.draft = SetupDraft::default();
            self.on_demand = false;
            self.preferences = Default::default();
            self.account_nickname.clear();
            self.remote_folder = None;
            self.select_folders = false;
            self.folders.clear();
            self.remote_authorization_required = false;
            self.generation += 1;
        }
        self.provider = Some(provider);
    }
    pub(crate) fn can_continue(&self) -> bool {
        !self.busy
            && !self.closed
            && !self.closing
            && self.provider.is_some()
            && match self.step {
                Step::Provider => self.provider.is_some(),
                Step::Credentials => {
                    self.credential_file.is_some()
                        || crate::application::config().google_oauth_file.is_some()
                        || self.authorized()
                }
                Step::Connection | Step::Activation => self.authorized(),
                Step::Mode => self.authorized(),
                Step::Folders | Step::Preferences => self.authorized() && self.folders_chosen(),
                Step::Review => false,
            }
    }
    /// Applies only a response for the still-active account and operation.
    /// Cancellation keeps the previous selection; closing invalidates the result.
    pub(crate) fn finish_remote_choice(
        &mut self,
        generation: u64,
        account_id: &drivesync_engine::AccountId,
        result: RemoteFolderPickerResult,
    ) {
        if !self.remote_response_is_current(generation, account_id) {
            return;
        }
        self.busy = false;
        if let RemoteFolderPickerResult::Selected(location) = result {
            if self.select_folders {
                self.add_folder(&location);
                return;
            }
            self.remote_folder = Some(location);
            self.feedback.clear();
        }
    }
    /// The local folder chosen for a single folder says nothing about where to suggest the
    /// selected ones, and the other way around, so each mode starts with the default place.
    pub(crate) fn choose_mode(&mut self, select_folders: bool) {
        if self.select_folders != select_folders {
            self.select_folders = select_folders;
            self.draft.local_uri = None;
        }
    }
    fn add_folder(&mut self, location: &RemoteFolderLocation) {
        let replaced = self.replaced_folder.take();
        let id = location.folder.id.0.clone();
        if SelectedFolder::choose(&mut self.folders, replaced.as_deref(), id, path(location)) {
            self.feedback.clear();
        } else {
            self.feedback = gettextrs::gettext("This folder is already in the list.");
        }
    }
    pub(crate) fn remote_response_is_current(
        &self,
        generation: u64,
        account_id: &drivesync_engine::AccountId,
    ) -> bool {
        !self.closed
            && !self.closing
            && self.generation == generation
            && self.account.as_ref().map(|account| &account.id) == Some(account_id)
    }
    /// Existing identity-only registrations must explicitly grant Drive metadata access.
    pub(crate) fn require_remote_authorization(&mut self) {
        if self.folders_only {
            self.feedback = gettextrs::gettext("Sign in again");
            return;
        }
        self.remote_authorization_required = true;
        self.remote_folder = None;
        self.step = Step::Connection;
        let text = gettextrs::gettext("Authorize Drive access again to browse your folders.");
        self.feedback = match self.provider_id() {
            Some(provider) => crate::services::service_name::named(text, &provider),
            None => text,
        };
    }
    pub(crate) fn remote_path(&self) -> Option<String> {
        if self.select_folders {
            let paths: Vec<_> = self
                .folders
                .iter()
                .map(|f| f.remote_path.as_str())
                .collect();
            return (!paths.is_empty()).then(|| paths.join("\n"));
        }
        self.remote_folder.as_ref().map(path)
    }
    pub(crate) fn can_finish(&self) -> bool {
        (self.step == Step::Review || (self.folders_only && self.step == Step::Folders))
            && !self.configuration_unavailable
            && !self.busy
            && !self.closed
            && !self.closing
            && self.authorized()
            && self.folders_chosen()
    }
    fn folders_chosen(&self) -> bool {
        self.draft.local_uri.is_some()
            && if self.select_folders {
                !self.folders.is_empty()
            } else {
                self.remote_folder.is_some()
            }
    }
    pub(crate) fn authorized(&self) -> bool {
        !self.remote_authorization_required
            && self.account.as_ref().is_some_and(|account| {
                account.state == AccountState::Connected
                    && self
                        .provider
                        .as_ref()
                        .is_some_and(|provider| provider.id == account.provider)
            })
    }
    /// Advance only after an authenticated Drive request succeeds.
    pub(crate) fn finish_api_check(
        &mut self,
        result: drivesync_engine::EngineResult<drivesync_engine::RemoteFolder>,
    ) {
        match result {
            Ok(_) => {
                self.step = Step::Mode;
                self.feedback.clear();
            }
            Err(error) => {
                if crate::ui::components::remote_folder_picker::engine_source::needs_authorization(
                    &error,
                ) {
                    self.require_remote_authorization();
                } else {
                    self.activation_url = error
                        .recovery_url
                        .as_deref()
                        .map(|url| url.as_str().to_owned());
                    self.feedback = if error.kind
                        == drivesync_engine::EngineErrorKind::RemoteFolder(
                            drivesync_engine::RemoteFolderErrorKind::ApiDisabled,
                        ) {
                        gettextrs::gettext("Google Drive API is not active yet. Click Enable in Google Cloud, wait a few minutes, then try again.")
                    } else {
                        crate::core::error_messages::engine_error(&error)
                    };
                }
            }
        }
    }
    pub(crate) fn back(&mut self) {
        if self.busy || self.folders_only {
            return;
        }
        self.step = self.steps()[self.position().saturating_sub(1)];
        self.feedback.clear();
    }
}
#[cfg(test)]
mod tests {
    use super::*;
    use drivesync_engine::ProviderId;
    #[test]
    fn activation_requires_success_and_back_preserves_credentials_and_choices() {
        let mut state = SetupState {
            step: Step::Activation,
            credential_file: Some("/tmp/credentials.json".into()),
            account_nickname: "Work".into(),
            ..Default::default()
        };
        for kind in [
            drivesync_engine::RemoteFolderErrorKind::ApiDisabled,
            drivesync_engine::RemoteFolderErrorKind::Unavailable,
        ] {
            state.finish_api_check(Err(drivesync_engine::EngineError {
                kind: drivesync_engine::EngineErrorKind::RemoteFolder(kind),
                retryable: false,
                message: "ignored".into(),
                recovery_url: None,
            }));
            assert_eq!(state.step, Step::Activation);
            assert!(!state.feedback.is_empty());
        }
        state.back();
        assert_eq!(state.step, Step::Connection);
        state.back();
        assert_eq!(state.step, Step::Credentials);
        assert!(state.credential_file.is_some());
        assert_eq!(state.account_nickname, "Work");
        state.step = Step::Activation;
        state.finish_api_check(Ok(drivesync_engine::RemoteFolder {
            id: "root".into(),
            name: "Drive".into(),
            parent_id: None,
        }));
        assert_eq!(state.step, Step::Mode);
    }
    #[test]
    fn folder_editor_never_navigates_to_account_setup() {
        let mut state = SetupState {
            folders_only: true,
            step: Step::Folders,
            ..Default::default()
        };
        state.back();
        assert_eq!(state.step, Step::Folders);
        state.require_remote_authorization();
        assert_eq!(state.step, Step::Folders);
        assert!(!state.remote_authorization_required);
        assert!(!state.feedback.is_empty());
    }
    #[test]
    fn changing_provider_discards_dependent_choices() {
        let mut state = SetupState::default();
        let provider = crate::services::setup::list_providers().remove(0);
        state.select_provider(provider.clone());
        state.draft.local_uri = Some("file:///tmp/old".into());
        let root = crate::ui::components::remote_folder_picker::MockFolderSource::default().root();
        state.remote_folder = Some(RemoteFolderLocation {
            folder: root.clone(),
            path: vec![root],
        });
        state.account_nickname = "Work".into();
        state.select_provider(provider.clone());
        assert_eq!(state.account_nickname, "Work");
        assert!(state.draft.local_uri.is_some());
        assert!(state.remote_folder.is_some());
        let mut other = provider;
        other.id = ProviderId("fixture-other".into());
        state.select_provider(other);
        assert!(state.draft.local_uri.is_none());
        assert!(state.remote_folder.is_none());
        assert!(state.account_nickname.is_empty());
        assert_eq!(state.generation, 1);
    }
    #[test]
    fn authorization_and_matching_provider_are_required_before_configuration() {
        let provider = crate::services::setup::list_providers().remove(0);
        let mut state = SetupState {
            provider: Some(provider.clone()),
            step: Step::Connection,
            ..Default::default()
        };
        assert!(!state.can_continue());
        state.account = Some(Account {
            id: drivesync_engine::AccountId("fixture".into()),
            provider: provider.id,
            provider_user_id: "subject".into(),
            email: None,
            display_name: None,
            state: AccountState::ReauthorizationRequired,
            created_at: drivesync_engine::Timestamp { unix_millis: 0 },
            updated_at: drivesync_engine::Timestamp { unix_millis: 0 },
        });
        assert!(!state.can_continue());
        state.account.as_mut().unwrap().state = AccountState::Connected;
        assert!(state.can_continue());
        state.step = Step::Folders;
        assert!(!state.can_continue());
        state.draft.local_uri = Some("file:///tmp/fixture".into());
        assert!(!state.can_continue());
        let root = crate::ui::components::remote_folder_picker::MockFolderSource::default().root();
        state.remote_folder = Some(RemoteFolderLocation {
            folder: root.clone(),
            path: vec![root],
        });
        assert!(state.can_continue());
        state.step = Step::Review;
        assert!(state.can_finish());
        state.busy = true;
        assert!(!state.can_finish());
        state.busy = false;
        state.closed = true;
        assert!(!state.can_continue());
        assert!(!state.can_finish());
    }
    #[test]
    fn unselecting_a_provider_does_not_hand_its_credentials_to_another() {
        let providers = crate::services::setup::list_providers();
        let mut state = SetupState::default();
        state.select_provider(providers[0].clone());
        state.credential_file = Some("/tmp/desktop.json".into());
        state.draft.local_uri = Some("file:///tmp/selected".into());
        state.provider = None;
        state.select_provider(providers[0].clone());
        assert!(state.credential_file.is_some());
        state.provider = None;
        state.select_provider(providers[1].clone());
        assert!(state.credential_file.is_none());
        assert!(state.draft.local_uri.is_none());
    }
    #[test]
    fn returning_through_all_steps_preserves_nondefault_sync_choices() {
        let provider = crate::services::setup::list_providers().remove(0);
        let mut state = SetupState {
            step: Step::Review,
            account_nickname: "Personal drive".into(),
            credential_file: Some("/tmp/desktop.json".into()),
            on_demand: true,
            preferences: drivesync_engine::SynchronizationPreferences {
                direction: drivesync_engine::SynchronizationDirection::DownloadOnly,
                propagate_deletions: false,
                confirm_deletions: false,
                sync_hidden_folders: true,
            },
            ..Default::default()
        };
        state.select_provider(provider.clone());
        state.draft.local_uri = Some("file:///tmp/selected".into());
        for number in (1..8).rev() {
            state.back();
            assert_eq!(state.position() + 1, number);
        }
        state.select_provider(provider);
        assert_eq!(state.account_nickname, "Personal drive");
        assert_eq!(state.credential_file, Some("/tmp/desktop.json".into()));
        assert_eq!(
            state.draft.local_uri.as_deref(),
            Some("file:///tmp/selected")
        );
        assert!(state.on_demand);
        assert_eq!(
            state.preferences.direction,
            drivesync_engine::SynchronizationDirection::DownloadOnly
        );
        assert!(!state.preferences.propagate_deletions);
        assert!(!state.preferences.confirm_deletions);
        assert!(state.preferences.sync_hidden_folders);
    }
    #[test]
    fn browser_sign_in_skips_the_credential_and_activation_steps() {
        let mut provider = crate::services::setup::list_providers().remove(0);
        provider.personal_credentials = false;
        let mut state = SetupState::default();
        state.select_provider(provider);
        let mut visited = vec![state.step];
        while state.step != Step::Review {
            state.step = state.next_step();
            visited.push(state.step);
        }
        assert_eq!(visited, BROWSER_STEPS);
        assert_eq!(state.progress(), 1.0);
        for step in BROWSER_STEPS.iter().rev().skip(1) {
            state.back();
            assert_eq!(state.step, *step);
        }
    }
    #[test]
    fn busy_operations_block_navigation_and_back_keeps_choices() {
        let mut state = SetupState {
            step: Step::Review,
            busy: true,
            ..Default::default()
        };
        state.back();
        assert_eq!(state.step, Step::Review);
        assert!(!state.can_continue());
        state.busy = false;
        state.draft.local_uri = Some("file:///tmp/choice".into());
        state.back();
        assert_eq!(state.step, Step::Preferences);
        assert!(state.draft.local_uri.is_some());
    }
}

#[cfg(test)]
mod remote_choice_tests {
    use super::*;
    #[test]
    fn cancellation_and_stale_responses_preserve_the_current_selection() {
        let provider = crate::services::setup::list_providers().remove(0);
        let account = Account {
            id: drivesync_engine::AccountId("fixture".into()),
            provider: provider.id.clone(),
            provider_user_id: "subject".into(),
            email: None,
            display_name: None,
            state: AccountState::Connected,
            created_at: drivesync_engine::Timestamp { unix_millis: 0 },
            updated_at: drivesync_engine::Timestamp { unix_millis: 0 },
        };
        let root = crate::ui::components::remote_folder_picker::MockFolderSource::default().root();
        let selected = RemoteFolderLocation {
            folder: root.clone(),
            path: vec![root],
        };
        let mut state = SetupState {
            provider: Some(provider),
            account: Some(account.clone()),
            generation: 3,
            busy: true,
            ..Default::default()
        };
        state.finish_remote_choice(
            3,
            &account.id,
            RemoteFolderPickerResult::Selected(selected.clone()),
        );
        assert!(!state.busy);
        assert_eq!(state.remote_folder, Some(selected.clone()));
        state.require_remote_authorization();
        assert!(!state.can_continue());
        assert!(!state.authorized());
        assert_eq!(state.step, Step::Connection);
        assert!(state.remote_folder.is_none());
        state.remote_authorization_required = false;
        assert!(state.authorized());
        state.remote_folder = Some(selected.clone());
        state.busy = true;
        state.finish_remote_choice(3, &account.id, RemoteFolderPickerResult::Cancelled);
        assert!(!state.busy);
        assert_eq!(state.remote_folder, Some(selected.clone()));
        state.busy = true;
        state.finish_remote_choice(2, &account.id, RemoteFolderPickerResult::Cancelled);
        assert!(state.busy);
        state.finish_remote_choice(
            3,
            &drivesync_engine::AccountId("other-account".into()),
            RemoteFolderPickerResult::Cancelled,
        );
        assert!(state.busy);
        state.closing = true;
        state.finish_remote_choice(3, &account.id, RemoteFolderPickerResult::Cancelled);
        assert!(state.busy);
        assert_eq!(state.remote_folder, Some(selected));
    }

    #[test]
    fn a_local_folder_chosen_in_one_mode_is_not_suggested_in_the_other() {
        let mut state = SetupState::default();
        state.draft.local_uri = Some("file:///home/alex/Documents".into());
        state.choose_mode(false);
        assert!(state.draft.local_uri.is_some());
        state.choose_mode(true);
        assert!(state.draft.local_uri.is_none());
    }
}
