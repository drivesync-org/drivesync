use super::*;

impl Controller {
    pub(super) fn disconnect(self: &Rc<Self>) {
        let Some(account) = self.state.borrow().account.clone() else {
            return;
        };
        let Some(window) = self.view.window() else {
            return;
        };
        self.state.borrow_mut().busy = true;
        self.render();
        let owner = self.clone();
        crate::application::accounts::disconnect(
            &self.context,
            window.upcast_ref(),
            &account,
            Rc::new(move |event| {
                use crate::application::accounts::DisconnectEvent;
                let mut state = owner.state.borrow_mut();
                if let DisconnectEvent::Waiting(message) = event {
                    state.feedback = message;
                    drop(state);
                    if !owner.state.borrow().closed {
                        owner.render();
                    }
                    return;
                }
                state.busy = false;
                match event {
                    DisconnectEvent::Waiting(_) => (),
                    DisconnectEvent::Cancelled => (),
                    DisconnectEvent::Failed(message) => state.feedback = message,
                    DisconnectEvent::Disconnected { draft_removed } => {
                        if draft_removed {
                            let closing = state.closing;
                            *state = SetupState {
                                closing,
                                ..Default::default()
                            };
                        }
                        state.feedback = if draft_removed {
                            gettext("Account disconnected.")
                        } else {
                            gettext(
                                "Account disconnected. The saved setup draft could not be removed.",
                            )
                        };
                    }
                }
                let closing = state.closing;
                drop(state);
                if closing {
                    owner.finish_close_if_idle();
                } else if !owner.state.borrow().closed {
                    owner.render();
                }
            }),
        );
    }
    pub(super) fn cancel_sign_in(&self) {
        let Some(engine) = self.engine() else {
            return;
        };
        let attempt = self.state.borrow().attempt.clone();
        if let Some(id) = attempt {
            if !accounts::cancel(&engine, id) {
                self.state.borrow_mut().cancelling_sign_in = true;
                self.state.borrow_mut().feedback =
                    gettext("Your account is being saved. Please wait.");
                self.render();
                return;
            }
        }
        let mut state = self.state.borrow_mut();
        state.generation += 1;
        state.authorization_url = None;
        state.cancelling_sign_in = true;
        state.feedback = gettext("Cancelling sign-in…");
        drop(state);
        self.render();
    }
    /// Normal close and app Quit wait for sign-in cancellation before closing.
    pub(super) fn request_close(self: &Rc<Self>) {
        if self.finishing.get() {
            self.state.borrow_mut().closing = true;
            return;
        }
        {
            let mut state = self.state.borrow_mut();
            if state.closed || state.closing {
                return;
            }
            state.closing = true;
            state.busy = true;
            state.generation += 1;
            state.authorization_url = None;
            state.feedback = gettext("Finishing sign-in before closing…");
            if let (Some(engine), Some(id)) = (self.engine(), state.attempt.clone()) {
                accounts::cancel(&engine, id);
            }
        }
        if let Some(task) = self.remote_open_task.borrow_mut().take() {
            task.abort();
        }
        let picker = self.remote_picker.borrow_mut().take();
        if let Some(picker) = picker {
            picker.cancel();
        }
        if self.hold.borrow().is_none() {
            if let Some(app) = self.view.window().and_then(|window| window.application()) {
                *self.hold.borrow_mut() = Some(app.hold());
            }
        }
        self.render();
        self.finish_close_if_idle();
    }
    pub(super) fn finish_close_if_idle(self: &Rc<Self>) {
        if !self.state.borrow().closing || self.finishing.get() || self.state.borrow().signing_in {
            return;
        }
        *self.state.borrow_mut() = SetupState {
            closed: true,
            ..Default::default()
        };
        if let Some(window) = self.view.window() {
            let app = window.application();
            window.destroy();
            if !self.separate_window {
                // Setup in the main window means no account is configured yet, so
                // closing it ends DriveSync completely, background service included.
                if let Some(app) = app {
                    let engine = self.engine();
                    let hold = app.hold();
                    gtk::glib::spawn_future_local(async move {
                        if let Some(engine) = engine {
                            engine.quit_service().await;
                        }
                        drop(hold);
                        app.quit();
                    });
                }
            }
        }
        self.hold.borrow_mut().take();
    }
    pub(super) fn create_credentials(self: &Rc<Self>) {
        self.state.borrow_mut().busy = true;
        self.state.borrow_mut().feedback = gettext("Opening Google Cloud…");
        self.render();
        let owner = self.clone();
        gtk::glib::spawn_future_local(async move {
            let result = accounts::open_personal_credentials().await;
            if owner.state.borrow().closed || owner.state.borrow().closing {
                return;
            }
            owner.state.borrow_mut().busy = false;
            if result.is_err() {
                owner.state.borrow_mut().feedback = gettext("Could not open the browser. Visit console.cloud.google.com/auth/overview/personal, create a Desktop client and enable Google Drive API. Download its JSON and import it here.");
            } else {
                owner.state.borrow_mut().feedback = gettext("Create credentials with the Google account you want to sync. Download the Desktop JSON before closing Google's dialog, then import it here. If the page is unavailable, open Google Auth Platform, create a Personal project and Desktop client, and enable Google Drive API.");
            }
            if !owner.state.borrow().closed {
                owner.render();
            }
        });
    }
    pub(super) fn import_credentials(self: &Rc<Self>) {
        let Some(window) = self.view.window() else {
            return;
        };
        let Some(engine) = self.engine() else {
            self.state.borrow_mut().feedback =
                gettext("The account service is unavailable. Try again.");
            self.render();
            return;
        };
        let picker = gtk::FileDialog::builder()
            .title(gettext("Import personal Google credentials"))
            .modal(true)
            .build();
        let filter = gtk::FileFilter::new();
        filter.set_name(Some(&gettext("JSON credentials")));
        filter.add_pattern("*.json");
        let filters = gtk::gio::ListStore::new::<gtk::FileFilter>();
        filters.append(&filter);
        picker.set_filters(Some(&filters));
        self.state.borrow_mut().busy = true;
        let generation = self.state.borrow().generation;
        self.render();
        let owner = self.clone();
        gtk::glib::spawn_future_local(async move {
            let selected = picker.open_future(Some(&window)).await;
            if owner.state.borrow().closed
                || owner.state.borrow().closing
                || owner.state.borrow().generation != generation
            {
                return;
            }
            owner.state.borrow_mut().busy = false;
            match selected {
                Ok(file) => match file.path() {
                    Some(path) => {
                        owner.state.borrow_mut().busy = true;
                        owner.state.borrow_mut().feedback = gettext("Checking credentials…");
                        owner.render();
                        let provider = owner.state.borrow().provider_id();
                        let result = match provider {
                            Some(provider) => {
                                accounts::check_personal_credentials(
                                    &engine,
                                    provider,
                                    path.clone(),
                                )
                                .await
                            }
                            None => Err(drivesync_engine::EngineError {
                                kind: drivesync_engine::EngineErrorKind::InvalidConfiguration,
                                retryable: false,
                                message: "Engine request failed: no provider selected".into(),
                                recovery_url: None,
                            }),
                        };
                        if owner.state.borrow().closed
                            || owner.state.borrow().closing
                            || owner.state.borrow().generation != generation
                        {
                            return;
                        }
                        owner.state.borrow_mut().busy = false;
                        if result.is_err() {
                            owner.state.borrow_mut().feedback = gettext("Invalid credentials. Import the Desktop app JSON downloaded from Google Cloud. Your previous selection is preserved.");
                            owner.render();
                            return;
                        }
                        {
                            let mut state = owner.state.borrow_mut();
                            state.credential_file = Some(path);
                            state.activation_url = None;
                            state.remote_authorization_required = state.account.is_some();
                            state.step = Step::Connection;
                        }
                        owner.state.borrow_mut().feedback =
                            gettext("Credentials selected. Sign in with Google, then return here.");
                        owner.render();
                        return;
                    }
                    None => {
                        owner.state.borrow_mut().feedback =
                            gettext("Select a local Desktop OAuth JSON file.")
                    }
                },
                Err(error)
                    if error.matches(gtk::DialogError::Dismissed)
                        || error.matches(gtk::DialogError::Cancelled) => {}
                Err(_) => {
                    owner.state.borrow_mut().feedback =
                        gettext("The credentials file could not be opened. Try again.")
                }
            }
            owner.render();
        });
    }
    pub(super) fn connect(self: &Rc<Self>) {
        let file = self.state.borrow().credential_file.clone();
        self.connect_with_file(file);
    }
    fn connect_with_file(self: &Rc<Self>, file: Option<std::path::PathBuf>) {
        let Some(engine) = self.engine() else {
            return;
        };
        let method = self
            .state
            .borrow()
            .provider
            .as_ref()
            .map(|v| v.connection_method);
        if method != Some(ConnectionMethod::Browser) {
            return;
        }
        let generation = {
            let mut state = self.state.borrow_mut();
            state.busy = true;
            state.signing_in = true;
            state.feedback = gettext("Preparing secure sign-in…");
            state.generation += 1;
            state.generation
        };
        self.render();
        let owner = self.clone();
        let account_id = self
            .state
            .borrow()
            .account
            .as_ref()
            .map(|account| account.id.clone());
        gtk::glib::spawn_future_local(async move {
            let provider = owner.state.borrow().provider_id();
            let begin = match (provider, file) {
                (None, _) => Err(drivesync_engine::EngineError {
                    kind: drivesync_engine::EngineErrorKind::InvalidConfiguration,
                    retryable: false,
                    message: "Engine request failed: no provider selected".into(),
                    recovery_url: None,
                }),
                (Some(provider), Some(path)) => {
                    accounts::begin_personal(&engine, provider, account_id, path).await
                }
                (Some(provider), None) => accounts::begin(&engine, provider, account_id).await,
            };
            let result = match begin {
                Ok(begin) => {
                    let id = begin.connection_id;
                    let cancelled = {
                        let mut state = owner.state.borrow_mut();
                        state.attempt = Some(id.clone());
                        state.closed || state.closing || state.generation != generation
                    };
                    if cancelled {
                        accounts::cancel(&engine, id.clone());
                    } else {
                        *owner.context.pending.borrow_mut() = Some(id.clone());
                        owner.state.borrow_mut().authorization_url =
                            Some(begin.authorization_url.clone());
                        owner.state.borrow_mut().feedback =
                            gettext("Complete sign-in in your browser, then return here.");
                        owner.render();
                        let launching = Rc::downgrade(&owner);
                        gtk::glib::spawn_future_local(async move {
                            if accounts::open_authorization_url(&begin.authorization_url)
                                .await
                                .is_err()
                            {
                                if let Some(owner) = launching.upgrade() {
                                    if !owner.state.borrow().closed && !owner.state.borrow().closing
                                    {
                                        owner.state.borrow_mut().feedback = gettext("Could not open the browser. Copy the link to continue.");
                                        owner.render();
                                    }
                                }
                            }
                        });
                    }
                    let result = accounts::finish(&engine, id.clone()).await;
                    if owner.context.pending.borrow().as_ref() == Some(&id) {
                        owner.context.pending.borrow_mut().take();
                    }
                    result
                }
                Err(error) => Err(error),
            };
            if owner.preserve_completed_account(&result).await {
                return;
            }
            owner.finish_connection(result, generation);
            owner.propose_default_local_folder();
            if owner.state.borrow().closing {
                owner.finish_close_if_idle();
            } else if !owner.state.borrow().closed {
                owner.render();
            }
        });
    }
    /// Records a late durable account before close releases the setup state.
    pub(super) fn finish_connection(
        &self,
        result: drivesync_engine::EngineResult<drivesync_engine::FinishSignInResult>,
        generation: u64,
    ) {
        let mut state = self.state.borrow_mut();
        state.busy = false;
        state.signing_in = false;
        state.cancelling_sign_in = false;
        state.attempt = None;
        state.authorization_url = None;
        match result {
            Ok(result) => {
                // A commit can win cancellation. Track it before close cleanup.
                if state
                    .account
                    .as_ref()
                    .is_some_and(|account| account.id != result.account.id)
                {
                    state.draft = setup::SetupDraft::default();
                    state.remote_folder = None;
                    state.folders.clear();
                }
                state.activation_url = None;
                state.remote_authorization_required = false;
                state.account = Some(result.account);
                state.step = Step::Connection;
                state.step = state.next_step();
                state.feedback.clear();
            }
            Err(error) if state.generation == generation => {
                state.feedback = crate::services::service_name::account_error(
                    &error,
                    state.provider_id().as_ref(),
                )
            }
            Err(_) => state.feedback = gettext("Sign-in cancelled."),
        }
    }
}

impl Controller {
    pub(super) fn open_api_activation(self: &Rc<Self>) {
        let Some(engine) = self.engine() else {
            return;
        };
        let (account, generation) = {
            let mut state = self.state.borrow_mut();
            let Some(account) = state.account.clone() else {
                return;
            };
            state.busy = true;
            state.feedback = gettext("Opening Google Cloud…");
            state.generation += 1;
            (account, state.generation)
        };
        self.render();
        let owner = self.clone();
        gtk::glib::spawn_future_local(async move {
            let result = engine.remote_folder_root(account.id.clone()).await;
            if !owner
                .state
                .borrow()
                .remote_response_is_current(generation, &account.id)
            {
                return;
            }
            let url = {
                let mut state = owner.state.borrow_mut();
                if let Err(error) = result {
                    if let Some(url) = error.recovery_url {
                        state.activation_url = Some(url.as_str().to_owned());
                    }
                }
                state.activation_url.clone().unwrap_or_else(|| {
                    "https://console.cloud.google.com/apis/library/drive.googleapis.com".into()
                })
            };
            let result = accounts::open_drive_api_activation(&url).await;
            if !owner
                .state
                .borrow()
                .remote_response_is_current(generation, &account.id)
            {
                return;
            }
            let mut state = owner.state.borrow_mut();
            state.busy = false;
            state.feedback = if result.is_ok() {
                gettext("The Google Cloud page is open. Enable the API there, then return here to verify.")
            } else {
                format!("{}\n{url}", gettext("Open this link in your browser to enable Google Drive API, then return here:"))
            };
            drop(state);
            owner.render();
        });
    }
    pub(super) fn verify_api(self: &Rc<Self>) {
        let Some(engine) = self.engine() else {
            return;
        };
        let (account, generation) = {
            let mut state = self.state.borrow_mut();
            let Some(account) = state.account.clone() else {
                return;
            };
            state.busy = true;
            state.generation += 1;
            state.feedback = gettext("Checking Google Drive API activation…");
            (account, state.generation)
        };
        self.render();
        let owner = self.clone();
        gtk::glib::spawn_future_local(async move {
            let result = engine.remote_folder_root(account.id.clone()).await;
            if !owner
                .state
                .borrow()
                .remote_response_is_current(generation, &account.id)
            {
                return;
            }
            let mut state = owner.state.borrow_mut();
            state.busy = false;
            state.finish_api_check(result);
            drop(state);
            owner.propose_default_local_folder();
            owner.render();
        });
    }
}
