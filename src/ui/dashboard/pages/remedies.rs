//! What the user can do about each synchronization problem.
//!
//! Every problem that keeps an item unsynchronized offers a way out in its own row. Trying again
//! is always safe. Comparing again is offered once that failed, because an item that was deleted
//! on one side can come back. Putting the notice aside is the last resort. A problem that this
//! interface does not know follows the same steps.
use crate::{client::EngineClient, services::configuration};
use adw::{gtk, prelude::*};
use drivesync_engine::{
    sync_view::Summary, Account, EngineResult, SynchronizationIssueKind, SynchronizationItem,
    SynchronizationProjectionIssue,
};
use gettextrs::gettext;
use gtk::{gio, glib};
use std::{path::Path, time::Duration};

/// Samples without any activity that end an attempt, and the most that are taken.
const QUIET: u32 = 4;
const PATIENCE: u32 = 300;

/// The main action of a problem.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) enum Remedy {
    /// Reads both sides again and repeats what failed.
    Retry,
    /// Starts the synchronization of the account again.
    Restart,
    /// Asks the system to unlock the keyring that holds the account's access.
    Unlock,
}

pub(super) fn remedy(kind: SynchronizationIssueKind) -> Option<Remedy> {
    use SynchronizationIssueKind as I;
    use SynchronizationProjectionIssue as P;
    match kind {
        I::WorkerFailed => Some(Remedy::Restart),
        // Kept at the user's request, answered elsewhere, or never synchronized by design.
        I::DeletionDeclined
        | I::DeletionConfirmation
        | I::Unsupported(Some(P::SpecialLocalFile | P::DriveShortcut | P::UnsupportedDriveType)) => {
            None
        }
        // Also the way out of every kind that is not foreseen here.
        _ => Some(Remedy::Retry),
    }
}

/// Whether the item has to be changed in the cloud, where DriveSync cannot do it.
pub(super) fn solved_remotely(kind: SynchronizationIssueKind) -> bool {
    use SynchronizationProjectionIssue as P;
    matches!(
        kind,
        SynchronizationIssueKind::Unsupported(Some(
            P::InvalidRemoteName
                | P::DriveShortcut
                | P::UnsupportedDriveType
                | P::MissingRemoteContentEvidence
        ))
    )
}

/// How the page recognizes that a problem is still there.
#[derive(Clone)]
pub(super) enum Subject {
    Item(SynchronizationItem),
    /// A failure detail of the account, by its code.
    Account(String),
    /// Problems that are counted but have no details.
    Attention,
    /// The account does not synchronize at all.
    Start,
}

#[derive(Clone)]
pub(super) struct Problem {
    pub(super) engine: EngineClient,
    pub(super) account: Account,
    pub(super) subject: Subject,
}

enum Outcome {
    Solved,
    Differs,
    Remains,
    Unfinished,
}

/// Whether both name the same item, also after its record was replaced.
pub(super) fn same(a: &SynchronizationItem, b: &SynchronizationItem) -> bool {
    a.item_id.is_some() && a.item_id == b.item_id
        || a.remote_id.is_some() && a.remote_id == b.remote_id
        || a.local_path.is_some() && a.local_path == b.local_path
}

impl Problem {
    /// The problem as it is now, or `None` while DriveSync works on it.
    fn sample(&self) -> Option<Outcome> {
        let view = self.engine.account_synchronization_view(&self.account.id)?;
        if let Subject::Start = self.subject {
            return Some(match view.root {
                Some(_) => Outcome::Solved,
                None => Outcome::Remains,
            });
        }
        let root = view.root.as_ref()?;
        if !root.actions.is_empty()
            || matches!(
                view.state.summary,
                Summary::Starting | Summary::Synchronizing | Summary::Checking | Summary::Stopping
            )
        {
            return None;
        }
        let remains = match &self.subject {
            Subject::Item(item) => {
                let found = root.pending.iter().find(|entry| {
                    super::diagnostic::is_problem(entry.issue.kind)
                        && !entry.skipped()
                        && same(&entry.item, item)
                });
                if found.is_some_and(|entry| entry.issue.kind == SynchronizationIssueKind::Conflict)
                {
                    return Some(Outcome::Differs);
                }
                found.is_some()
            }
            Subject::Account(code) => self
                .engine
                .synchronization_failure_details(&self.account.id)
                .iter()
                .any(|failure| &failure.code == code),
            Subject::Attention => {
                view.state.attention.failures > 0 || view.state.attention.intervention
            }
            Subject::Start => false,
        };
        Some(if remains {
            Outcome::Remains
        } else {
            Outcome::Solved
        })
    }

    async fn outcome(&self) -> Outcome {
        let mut quiet = 0;
        for _ in 0..PATIENCE {
            glib::timeout_future(Duration::from_secs(1)).await;
            let Some(outcome) = self.sample() else {
                quiet = 0;
                continue;
            };
            quiet += 1;
            if quiet >= QUIET {
                return outcome;
            }
        }
        Outcome::Unfinished
    }

    async fn apply(&self, remedy: Remedy) -> Result<(), String> {
        match remedy {
            Remedy::Retry => explained(
                self.engine
                    .retry_verification(self.account.id.clone())
                    .await,
            ),
            Remedy::Unlock => explained(
                self.engine
                    .unlock_credentials(self.account.id.clone())
                    .await,
            ),
            Remedy::Restart => configuration::restart(&self.engine, &self.account.id).await,
        }
    }
}

fn explained(result: EngineResult<()>) -> Result<(), String> {
    result.map_err(|error| crate::core::error_messages::engine_error(&error))
}

fn button(label: String) -> gtk::Button {
    gtk::Button::builder()
        .label(label)
        .valign(gtk::Align::Center)
        .build()
}

/// The outcome of what was tried and the next way out, above the details of the row.
fn outcome_row(row: &adw::ExpanderRow, text: &gtk::Label, buttons: &[&gtk::Button]) {
    let content = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(12)
        .margin_top(12)
        .margin_bottom(12)
        .margin_start(12)
        .margin_end(12)
        .build();
    content.append(text);
    for button in buttons {
        button.set_halign(gtk::Align::Start);
        content.append(*button);
    }
    let outcome = gtk::ListBoxRow::builder()
        .activatable(false)
        .selectable(false)
        .visible(false)
        .child(&content)
        .build();
    text.connect_label_notify({
        let outcome = outcome.downgrade();
        move |text| {
            if let Some(outcome) = outcome.upgrade() {
                outcome.set_visible(!text.label().is_empty());
            }
        }
    });
    // Rows can only be appended to an expander, and the details are already there.
    row.add_row(&outcome);
    if let Some(list) = outcome.parent().and_downcast::<gtk::ListBox>() {
        list.remove(&outcome);
        list.prepend(&outcome);
    }
}

/// Adds the main action to the row, visible without opening its details. What follows a failed
/// attempt needs an explanation, so it opens the row.
pub(super) fn offer(row: &adw::ExpanderRow, remedy: Remedy, problem: Problem) {
    let retry = button(match remedy {
        Remedy::Retry => gettext("Try Again"),
        Remedy::Restart => gettext("Restart Synchronization"),
        Remedy::Unlock => gettext("Unlock"),
    });
    retry.set_widget_name("problem-retry");
    let compare = button(gettext("Compare Again"));
    compare.set_widget_name("problem-compare");
    compare.set_visible(false);
    let dismiss = button(gettext("Dismiss"));
    dismiss.set_widget_name("problem-dismiss");
    dismiss.set_visible(false);
    row.add_suffix(&retry);
    let explanation = gtk::Label::builder().xalign(0.0).wrap(true).build();
    outcome_row(row, &explanation, &[&compare, &dismiss]);
    let attempt = {
        let (row, retry, compare) = (row.downgrade(), retry.downgrade(), compare.downgrade());
        let (dismiss, explanation) = (dismiss.downgrade(), explanation.downgrade());
        let problem = problem.clone();
        move |comparing: bool| {
            let (row, retry, compare) = (row.clone(), retry.clone(), compare.clone());
            let (dismiss, explanation) = (dismiss.clone(), explanation.clone());
            let problem = problem.clone();
            glib::spawn_future_local(async move {
                let show = |text: String, again: bool| {
                    let (Some(row), Some(retry), Some(compare), Some(explanation)) = (
                        row.upgrade(),
                        retry.upgrade(),
                        compare.upgrade(),
                        explanation.upgrade(),
                    ) else {
                        return;
                    };
                    explanation.set_label(&text);
                    row.set_expanded(true);
                    retry.set_sensitive(again);
                    compare.set_sensitive(again);
                };
                show(
                    match remedy {
                        _ if comparing => gettext("Comparing the copies again…"),
                        Remedy::Retry => gettext("Trying again…"),
                        Remedy::Restart => gettext("Starting synchronization…"),
                        Remedy::Unlock => gettext("Waiting for the keyring to be unlocked…"),
                    },
                    false,
                );
                let started = match (&problem.subject, comparing) {
                    (Subject::Item(item), true) => explained(
                        problem
                            .engine
                            .compare_again(problem.account.id.clone(), item.clone())
                            .await,
                    ),
                    _ => problem.apply(remedy).await,
                };
                if let Err(message) = started {
                    show(message, true);
                    if let Some(dismiss) = dismiss.upgrade() {
                        dismiss.set_visible(comparing);
                    }
                    return;
                }
                let outcome = problem.outcome().await;
                let finished = matches!(outcome, Outcome::Solved | Outcome::Differs);
                let comparable = matches!(problem.subject, Subject::Item(_))
                    && remedy == Remedy::Retry
                    && matches!(outcome, Outcome::Remains);
                let dismissible = comparable && comparing;
                show(
                    match outcome {
                        Outcome::Solved => gettext("Solved."),
                        Outcome::Differs => gettext(
                            "The copies are different. Reopen this page to choose which version to use.",
                        ),
                        Outcome::Unfinished => gettext(
                            "DriveSync is still working on it. You can close this page.",
                        ),
                        Outcome::Remains if comparable && !comparing => gettext(
                            "It did not work. DriveSync can forget what it recorded about this item and compare both copies as if they were new. No version is discarded, but an item deleted on one side can come back.",
                        ),
                        Outcome::Remains if comparing => gettext(
                            "It did not work either. You can dismiss this notice. The item stays unsynchronized, and the notice returns if something changes or DriveSync starts again.",
                        ),
                        Outcome::Remains => gettext("It did not work. Try again later."),
                    },
                    true,
                );
                if let (Some(retry), Some(compare), Some(dismiss)) =
                    (retry.upgrade(), compare.upgrade(), dismiss.upgrade())
                {
                    retry.set_visible(!finished);
                    compare.set_visible(comparable && !dismissible);
                    dismiss.set_visible(dismissible);
                }
            });
        }
    };
    retry.connect_clicked({
        let attempt = attempt.clone();
        move |_| attempt(false)
    });
    compare.connect_clicked(move |_| attempt(true));
    let (row, explanation) = (row.downgrade(), explanation.downgrade());
    dismiss.connect_clicked(move |button| {
        let Subject::Item(item) = problem.subject.clone() else {
            return;
        };
        button.set_sensitive(false);
        let (problem, row, button) = (problem.clone(), row.clone(), button.downgrade());
        let explanation = explanation.clone();
        glib::spawn_future_local(async move {
            let result = problem
                .engine
                .dismiss_problem(problem.account.id.clone(), item)
                .await;
            let (Some(row), Some(button), Some(explanation)) =
                (row.upgrade(), button.upgrade(), explanation.upgrade())
            else {
                return;
            };
            match result {
                // Without a notice left there is nothing to keep showing either.
                Ok(_) => row.set_visible(false),
                Err(error) => {
                    button.set_sensitive(true);
                    explanation.set_label(&crate::core::error_messages::engine_error(&error));
                }
            }
        });
    });
}

/// The main action where no row holds the problem; `report` receives what happened.
pub(super) fn action(
    remedy: Remedy,
    problem: Problem,
    report: impl Fn(&str) + Clone + 'static,
) -> gtk::Button {
    let action = button(match remedy {
        Remedy::Retry => gettext("Try Again"),
        Remedy::Restart => gettext("Restart Synchronization"),
        Remedy::Unlock => gettext("Unlock"),
    });
    action.set_halign(gtk::Align::Center);
    action.set_widget_name("problem-retry");
    action.connect_clicked(move |button| {
        button.set_sensitive(false);
        report(&gettext("Trying again…"));
        let (button, problem, report) = (button.downgrade(), problem.clone(), report.clone());
        glib::spawn_future_local(async move {
            let text = match problem.apply(remedy).await {
                Err(message) => message,
                Ok(()) => match problem.outcome().await {
                    Outcome::Solved => gettext("Solved."),
                    Outcome::Unfinished => {
                        gettext("DriveSync is still working on it. You can close this page.")
                    }
                    Outcome::Differs | Outcome::Remains => {
                        gettext("It did not work. Try again later.")
                    }
                },
            };
            report(&text);
            if let Some(button) = button.upgrade() {
                button.set_sensitive(true);
            }
        });
    });
    action
}

/// Places where the user can look at the item or change it. `cloud` also offers the folder of
/// the account in its service.
pub(super) fn places(account: &Account, cloud: bool, path: Option<&Path>) -> Vec<gtk::Button> {
    let mut places = Vec::new();
    if let Some(path) = path.filter(|path| path.file_name().is_some()) {
        let button = button(gettext("Show in Files"));
        let (path, account) = (path.to_owned(), account.id.clone());
        launch(
            &button,
            gettext("Could not show the item in Files"),
            move |parent| {
                let (path, account) = (path.clone(), account.clone());
                async move {
                    let saved = configuration::load(&account).await.ok().flatten();
                    let file = match saved.and_then(|saved| saved.file_of(&path)) {
                        Some(file) => file,
                        None if path.is_absolute() => gio::File::for_path(&path),
                        None => return false,
                    };
                    gtk::FileLauncher::new(Some(&file))
                        .open_containing_folder_future(parent.as_ref())
                        .await
                        .is_ok()
                }
            },
        );
        places.push(button);
    }
    if cloud {
        let button = button(crate::services::service_name::named(
            gettext("Open Google Drive"),
            &account.provider,
        ));
        let account = account.clone();
        let path = path.map(Path::to_owned);
        launch(
            &button,
            gettext("Could not open the folder"),
            move |parent| {
                let (account, path) = (account.clone(), path.clone());
                async move {
                    let saved = configuration::load(&account.id).await.ok().flatten();
                    let pair = saved.and_then(|saved| saved.pair_of(path.as_deref()));
                    let Some(url) = pair.and_then(|saved| {
                        crate::ui::components::folder_shortcuts::remote_folder(
                            &account.provider,
                            &saved,
                        )
                    }) else {
                        return false;
                    };
                    gtk::UriLauncher::new(&url)
                        .launch_future(parent.as_ref())
                        .await
                        .is_ok()
                }
            },
        );
        places.push(button);
    }
    places
}

/// Runs `open` on each click and names the failure in the button itself.
fn launch<F>(
    button: &gtk::Button,
    failed: String,
    open: impl Fn(Option<gtk::Window>) -> F + 'static,
) where
    F: std::future::Future<Output = bool> + 'static,
{
    button.connect_clicked(move |button| {
        let opened = open(button.root().and_downcast::<gtk::Window>());
        let (button, failed) = (button.downgrade(), failed.clone());
        glib::spawn_future_local(async move {
            if !opened.await {
                if let Some(button) = button.upgrade() {
                    button.set_label(&failed);
                }
            }
        });
    });
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn every_problem_that_blocks_an_item_has_an_action() {
        use SynchronizationIssueKind as I;
        for kind in [
            I::Conflict,
            I::AdoptionRequired,
            I::InvalidInput,
            I::OperationFailed,
            I::RecoveryRequired,
            I::TrashRefused,
            I::TrashRecoveryRequired,
            I::Unsupported(None),
            I::Unsupported(Some(SynchronizationProjectionIssue::InvalidLocalName)),
            I::Unsupported(Some(SynchronizationProjectionIssue::InvalidRemoteName)),
        ] {
            assert_eq!(remedy(kind), Some(Remedy::Retry), "{kind:?}");
        }
        assert_eq!(remedy(I::WorkerFailed), Some(Remedy::Restart));
    }

    #[test]
    fn an_item_is_recognized_after_its_record_was_replaced() {
        let item = |id: &str, path: &str| SynchronizationItem {
            item_id: Some(drivesync_engine::models::ItemId(id.into())),
            remote_id: None,
            local_path: Some(path.into()),
            display_name: None,
        };
        assert!(same(&item("old", "a.txt"), &item("new", "a.txt")));
        assert!(!same(&item("old", "a.txt"), &item("new", "b.txt")));
    }
}
