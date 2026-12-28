use super::*;
use crate::services::configuration::{Saved, Start};

impl Controller {
    pub(super) fn finish_setup(self: &Rc<Self>) {
        if !self.state.borrow().can_finish() {
            return;
        }
        let Some(engine) = self.engine() else {
            self.state.borrow_mut().feedback =
                gettext("The account service is unavailable. Try again.");
            self.render();
            return;
        };
        let value = {
            let state = self.state.borrow();
            let remote = state
                .remote_folder
                .as_ref()
                .filter(|_| !state.select_folders);
            crate::services::configuration::Configuration {
                on_demand: state.on_demand,
                preferences: state.preferences,
                account_id: state.account.as_ref().unwrap().id.clone(),
                local_uri: state.draft.local_uri.clone().unwrap(),
                local_display_path: state
                    .saved_configuration
                    .as_ref()
                    .filter(|saved| {
                        Some(saved.local_uri.as_str()) == state.draft.local_uri.as_deref()
                    })
                    .map(|saved| saved.local_display_path.clone())
                    .unwrap_or_else(|| {
                        setup::display_path(state.draft.local_uri.as_deref().unwrap())
                    }),
                remote_id: remote
                    .map(|folder| folder.folder.id.0.clone())
                    .unwrap_or_default(),
                remote_path: remote.and(state.remote_path()).unwrap_or_default(),
                folders: if state.select_folders {
                    state.folders.clone()
                } else {
                    Vec::new()
                },
            }
        };
        let nickname = self.state.borrow().account_nickname.clone();
        let folders_only = self.state.borrow().folders_only;
        self.finishing.set(true);
        self.state.borrow_mut().busy = true;
        self.state.borrow_mut().feedback = gettext("Checking and saving configuration…");
        self.render();
        let owner = self.clone();
        gtk::glib::spawn_future_local(async move {
            #[cfg(test)]
            let left = match owner.leftover_fixture.take() {
                0 if owner.remote_fixture.get() => Vec::new(),
                0 => crate::services::configuration::leftovers(&engine, &value).await,
                items => vec![crate::services::configuration::Leftover {
                    folder: None,
                    path: value.local_display_path.clone(),
                    items,
                }],
            };
            #[cfg(not(test))]
            let left = crate::services::configuration::leftovers(&engine, &value).await;
            for left in left {
                if !owner.accepts_mixed_folders(left).await {
                    return;
                }
            }
            #[cfg(test)]
            let result = if owner.remote_fixture.get() {
                match setup::check_local_folder(&value.local_uri).await {
                    Ok(()) => {
                        crate::services::configuration::seed_for_test(&value).await;
                        Ok(Saved {
                            configuration: value,
                            start: owner.start_fixture.replace(Start::Started),
                        })
                    }
                    Err(_) => Err(gettext(
                        "The selected folder is unavailable. Choose another folder.",
                    )),
                }
            } else if folders_only {
                crate::services::configuration::save_checked(&engine, value).await
            } else {
                crate::services::configuration::save_checked_with_nickname(
                    &engine, value, &nickname,
                )
                .await
            };
            #[cfg(not(test))]
            let result = if folders_only {
                crate::services::configuration::save_checked(&engine, value).await
            } else {
                crate::services::configuration::save_checked_with_nickname(
                    &engine, value, &nickname,
                )
                .await
            };
            owner.finishing.set(false);
            match result {
                Ok(Saved {
                    start: Start::Blocked(cause),
                    ..
                }) => {
                    // The choices are kept, but leaving now would announce a working account.
                    engine.accounts_changed(&owner.context.desktop).await;
                    let _ = owner.navigation.activate_action("dashboard.refresh", None);
                    owner.keep_editing(crate::services::configuration::blocked_message(&cause));
                }
                Ok(Saved { start, .. }) => {
                    engine.accounts_changed(&owner.context.desktop).await;
                    let close = owner.state.borrow().closing;
                    owner.state.borrow_mut().closed = true;
                    owner
                        .context
                        .navigation_generation
                        .set(owner.context.navigation_generation.get().wrapping_add(1));
                    if owner.separate_window {
                        let _ = owner.navigation.activate_action("dashboard.refresh", None);
                    } else {
                        crate::application::navigation::show_dashboard(
                            &owner.context,
                            &owner.navigation,
                            &owner.toasts,
                        );
                    }
                    if start == Start::Retrying {
                        owner.toasts.add_toast(adw::Toast::new(
                            &crate::services::configuration::retrying_message(),
                        ));
                    }
                    if close || owner.separate_window {
                        if let Some(window) = owner.view.window() {
                            window.close();
                        }
                    }
                }
                Err(message) => owner.keep_editing(message),
            }
        });
    }
    /// Asks before mixing two cloud folders; unless accepted, the choices stay editable.
    async fn accepts_mixed_folders(
        self: &Rc<Self>,
        left: crate::services::configuration::Leftover,
    ) -> bool {
        use crate::ui::components::confirmation::{mixed_folders, MixedFolders};
        let answer = if self.state.borrow().closing {
            MixedFolders::Cancel
        } else {
            mixed_folders(self.view.widget(), &left.path, left.items).await
        };
        if answer == MixedFolders::UseAnyway && !self.state.borrow().closing {
            return true;
        }
        self.finishing.set(false);
        self.keep_editing(String::new());
        let editable = !self.state.borrow().closed && !self.state.borrow().closing;
        if answer == MixedFolders::ChooseAnother && editable {
            self.state.borrow_mut().step = Step::Folders;
            self.render();
            match left.folder {
                Some(folder) => self.choose_place(folder),
                None => self.choose_local(),
            }
        }
        false
    }
    /// Shows why the setup is not finished, or completes a close that was waiting for it.
    fn keep_editing(self: &Rc<Self>, message: String) {
        {
            let mut state = self.state.borrow_mut();
            state.busy = false;
            state.feedback = message;
        }
        if self.state.borrow().closing {
            self.finish_close_if_idle();
        } else {
            self.render();
        }
    }
    pub(super) fn review(self: &Rc<Self>) {
        let Some(uri) = self.state.borrow().draft.local_uri.clone() else {
            return;
        };
        self.state.borrow_mut().busy = true;
        self.state.borrow_mut().feedback = gettext("Checking folder access…");
        self.render();
        let owner = self.clone();
        gtk::glib::spawn_future_local(async move {
            if setup::check_local_folder(&uri).await.is_err() {
                owner.state.borrow_mut().feedback =
                    gettext("The selected folder is unavailable. Choose another folder.");
            } else if !owner.state.borrow().closed && !owner.state.borrow().closing {
                owner.state.borrow_mut().step = Step::Review;
                owner.state.borrow_mut().feedback.clear();
            }
            owner.state.borrow_mut().busy = false;
            if !owner.state.borrow().closed && !owner.state.borrow().closing {
                owner.render();
            }
        });
    }
}
