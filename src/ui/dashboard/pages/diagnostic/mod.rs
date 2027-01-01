//! Account-scoped synchronization problems and revision-bound content-conflict review.
mod live;
use super::{
    conflicts, duplicate_names,
    remedies::{self, Problem, Remedy, Subject},
};
use crate::services::service_name::named;
use adw::{gtk, prelude::*};
use drivesync_engine::{
    Account, ProviderId, SynchronizationFailureDetail, SynchronizationIssue,
    SynchronizationIssueKind, SynchronizationItem, SynchronizationState, KEYRING_LOCKED,
    REMOTE_READ_FAILURE, VERIFICATION_REPEATED, VERIFICATION_UNFINISHED,
};
use gettextrs::gettext;
use live::{Board, Entry, Section};

pub(in crate::ui::dashboard) fn show(
    navigation: &adw::NavigationView,
    engine: &crate::client::EngineClient,
    account: &Account,
    state: (
        &drivesync_engine::sync_view::AccountView,
        Option<&drivesync_engine::SynchronizationStatus>,
    ),
) {
    if navigation
        .visible_page()
        .is_some_and(|page| page.widget_name() == "synchronization-diagnostic")
    {
        return;
    }
    let (view, status) = state;
    let content = adw::PreferencesPage::new();
    let history = group(gettext("Recent failures"));
    history.set_description(Some(&gettext(
        "These failures were recorded earlier and may already be resolved.",
    )));
    // In the order of `Section`.
    let mut board = Board::new([
        group(gettext("Needs attention")),
        group(gettext("DriveSync can try again automatically")),
        group(gettext("Information")),
        history,
    ]);
    let answer = {
        let (engine, account) = (engine.clone(), account.id.clone());
        move |item: &SynchronizationItem| {
            let path = item.local_path.as_deref()?;
            engine.deletion_answer(&account, path)
        }
    };
    board.update(
        |item| view.root.as_ref().map(|root| live::busy(root, item)),
        entries(engine, account, view, status),
        &answer,
    );

    let conflicts = adw::PreferencesGroup::builder()
        .title(gettext("Synchronization conflicts"))
        .build();
    let body = gtk::Box::new(gtk::Orientation::Vertical, 12);
    conflicts.add(&body);
    content.add(&conflicts);
    for group in &board.groups {
        content.add(group);
    }
    let clear = group(String::new());
    clear.add(
        &adw::StatusPage::builder()
            .icon_name("object-select-symbolic")
            .title(gettext("No synchronization pending items"))
            .description(gettext(
                "No problems or conflicts to review for this account.",
            ))
            .build(),
    );
    clear.set_widget_name("problems-clear");
    content.add(&clear);
    let load_conflicts = {
        let (engine, account) = (engine.clone(), account.clone());
        let navigation = navigation.clone().downgrade();
        move || {
            while let Some(child) = body.first_child() {
                body.remove(&child);
            }
            let feedback = gtk::Label::builder()
                .label(gettext("Loading conflicts…"))
                .wrap(true)
                .xalign(0.0)
                .build();
            body.append(&feedback);
            conflicts::populate(
                &body,
                &feedback,
                engine.clone(),
                account.clone(),
                navigation.upgrade(),
            );
        }
    };
    load_conflicts();
    let toolbar = adw::ToolbarView::new();
    toolbar.add_top_bar(&adw::HeaderBar::new());
    toolbar.set_content(Some(&content));
    let page = adw::NavigationPage::new(&toolbar, &gettext("Synchronization problems"));
    page.set_widget_name("synchronization-diagnostic");
    navigation.push(&page);

    let mut revision = view.revision;
    let mut known_conflicts = view.state.attention.conflicts;
    let (engine, account) = (engine.clone(), account.clone());
    let navigation = navigation.downgrade();
    let mut started = false;
    live::watch(&page, async move || {
        clear.set_visible(board.is_empty() && !conflicts.is_visible());
        let Some(view) = engine.account_synchronization_view(&account.id) else {
            return;
        };
        let answered = board.awaits_answer(&answer);
        if started && view.revision == revision && !board.settling() && !answered {
            return;
        }
        started = true;
        revision = view.revision;
        let status = engine.synchronization_status(account.id.clone()).await.ok();
        board.update(
            |item| view.root.as_ref().map(|root| live::busy(root, item)),
            entries(&engine, &account, &view, status.as_ref()),
            &answer,
        );
        // A review in progress reports to the rows that are already there.
        let reviewing = navigation.upgrade().is_none_or(|navigation| {
            navigation
                .visible_page()
                .is_none_or(|page| page.widget_name() != "synchronization-diagnostic")
        });
        let count = view.state.attention.conflicts;
        if count < known_conflicts || (count > known_conflicts && !reviewing) {
            if count > known_conflicts {
                load_conflicts();
            }
            known_conflicts = count;
        }
        clear.set_visible(board.is_empty() && !conflicts.is_visible());
    });
}

/// Every problem of the account in this sample, in the order of the page.
fn entries<'a>(
    engine: &'a crate::client::EngineClient,
    account: &'a Account,
    view: &drivesync_engine::sync_view::AccountView,
    status: Option<&drivesync_engine::SynchronizationStatus>,
) -> Vec<Entry<'a>> {
    let mut entries = Vec::new();
    let active = view.state.lifecycle == drivesync_engine::sync_view::Lifecycle::Active
        && status.is_none_or(|s| s.state != SynchronizationState::Stopped);
    let pending = view
        .root
        .as_ref()
        .map_or(&[][..], |root| root.pending.as_slice());
    let mut current = status
        .filter(|s| s.state != SynchronizationState::Stopped)
        .and_then(|s| {
            let issue = s.issue.as_ref()?;
            (issue.kind != SynchronizationIssueKind::Conflict
                && (is_problem(issue.kind) || s.state == SynchronizationState::Failed))
                .then_some((s, issue))
        });
    let provider = &account.provider;
    let status_description = |status: &drivesync_engine::SynchronizationStatus| {
        named(
            crate::ui::dashboard::presentation::synchronization::description(status),
            provider,
        )
    };
    for entry in pending
        .iter()
        .filter(|entry| is_problem(entry.issue.kind) && !entry.skipped())
    {
        let status = current
            .filter(|(s, issue)| {
                *issue == &entry.issue && s.current_item.as_ref() == Some(&entry.item)
            })
            .map(|(s, _)| {
                current = None;
                s
            });
        let name = status
            .and_then(|s| s.current_operation.as_ref())
            .and_then(|op| op.display_name.clone())
            .or_else(|| item_name(&entry.item));
        let pending = entry.clone();
        let description = status.map(status_description);
        entries.push(Entry {
            section: section(disposition(&entry.issue, active)),
            subject: live::Subject::Item(entry.item.clone(), entry.issue.kind),
            name: name.clone(),
            build: Box::new(move || {
                let issue = &pending.issue;
                let description = description
                    .clone()
                    .unwrap_or_else(|| issue_summary(issue, provider));
                let details = format!(
                    "{}\n{}",
                    pending_description(&pending, provider),
                    issue_details(issue)
                );
                issue_row(
                    (engine, account),
                    issue,
                    active,
                    name.clone(),
                    (&description, &details),
                    Some(&pending.item),
                )
            }),
        });
    }
    if let Some((status, issue)) = current {
        let item = status.current_item.clone();
        let name = status
            .current_operation
            .as_ref()
            .and_then(|op| op.display_name.clone())
            .or_else(|| item.as_ref().and_then(item_name));
        let description = status_description(status);
        let issue = issue.clone();
        entries.push(Entry {
            section: section(disposition(&issue, active)),
            subject: match &item {
                Some(item) => live::Subject::Item(item.clone(), issue.kind),
                None => live::Subject::Other(format!("{:?}", issue.kind)),
            },
            name: name.clone(),
            build: Box::new(move || {
                let details = format!("{description}\n{}", issue_details(&issue));
                issue_row(
                    (engine, account),
                    &issue,
                    active,
                    name.clone(),
                    (&description, &details),
                    item.as_ref(),
                )
            }),
        });
    }

    let skipped = pending
        .iter()
        .filter(|entry| entry.skipped())
        .filter_map(|entry| entry.item.local_path.as_ref())
        .map(|path| path.display().to_string())
        .collect::<Vec<_>>()
        .join("\n");
    if !skipped.is_empty() {
        entries.push(Entry {
            section: Section::Information,
            subject: live::Subject::Other("skipped".into()),
            name: None,
            build: Box::new(move || skipped_row(&skipped).upcast()),
        });
    }

    let problem = move |subject| Problem {
        engine: engine.clone(),
        account: account.clone(),
        subject,
    };
    let stopped = view.root.is_none();
    let mut unread = false;
    for failure in engine.synchronization_failure_details(&account.id) {
        let section = match failure.code.as_str() {
            REMOTE_READ_FAILURE => {
                unread = true;
                Section::Automatic
            }
            KEYRING_LOCKED => {
                unread = true;
                Section::Attention
            }
            VERIFICATION_UNFINISHED => Section::Attention,
            VERIFICATION_REPEATED => Section::History,
            _ if stopped => Section::Attention,
            _ => Section::History,
        };
        // Nothing else can be solved before the keyring is unlocked.
        let position = if failure.code == KEYRING_LOCKED {
            0
        } else {
            entries.len()
        };
        let entry = Entry {
            section,
            subject: live::Subject::Other(if failure.code == KEYRING_LOCKED {
                // Every selected folder of the account reports the same keyring.
                failure.code.clone()
            } else {
                format!("{}\n{}\n{:?}", failure.code, failure.message, failure.item)
            }),
            name: None,
            build: Box::new(move || {
                let subject = Subject::Account(failure.code.clone());
                let row = match failure.code.as_str() {
                    REMOTE_READ_FAILURE => {
                        let row = unread_row(&failure, provider);
                        remedies::offer(&row, Remedy::Retry, problem(subject));
                        row
                    }
                    KEYRING_LOCKED => {
                        let row = locked_row(&failure);
                        remedies::offer(&row, Remedy::Unlock, problem(subject));
                        row
                    }
                    VERIFICATION_UNFINISHED => {
                        let row = unfinished_row(&failure);
                        remedies::offer(&row, Remedy::Retry, problem(subject));
                        row
                    }
                    VERIFICATION_REPEATED => repeated_row(&failure),
                    _ => {
                        let row = failure_row(&failure, stopped, provider);
                        if stopped {
                            remedies::offer(&row, Remedy::Restart, problem(Subject::Start));
                        }
                        row
                    }
                };
                row.upcast()
            }),
        };
        entries.insert(position, entry);
    }
    let explained = entries
        .iter()
        .any(|entry| entry.section != Section::Information);
    if !explained && (view.state.attention.failures > 0 || view.state.attention.intervention) {
        entries.push(Entry {
            section: Section::Attention,
            subject: live::Subject::Other("attention".into()),
            name: None,
            build: Box::new(move || {
                let state = adw::StatusPage::builder()
                    .icon_name("network-offline-symbolic")
                    .css_classes(["compact"])
                    .title(gettext("Problem details are unavailable"))
                    .description(gettext("Reopen this page to try again."))
                    .build();
                offer_in(&state, Remedy::Retry, problem(Subject::Attention));
                state.upcast()
            }),
        });
    }
    if !unread && (stopped || !view.state.available) {
        use drivesync_engine::sync_view::Summary;
        let starting = view.state.summary == Summary::Starting;
        let restartable = stopped && view.state.summary != Summary::Stopping;
        entries.push(Entry {
            section: Section::Information,
            subject: live::Subject::Other(format!("unavailable {starting} {restartable}")),
            name: None,
            build: Box::new(move || {
                let state = adw::StatusPage::builder()
                    .icon_name("network-offline-symbolic")
                    .css_classes(["compact"])
                    .title(gettext("Diagnostic details are temporarily unavailable"))
                    .description(gettext("Reopen this page to try again."))
                    .build();
                if starting {
                    state.set_title(&gettext("Loading diagnostics…"));
                    state.set_icon_name(None);
                    state.set_description(None);
                    let spinner = adw::Spinner::new();
                    spinner.set_size_request(24, 24);
                    spinner.set_halign(gtk::Align::Center);
                    state.set_child(Some(&spinner));
                } else if restartable {
                    offer_in(&state, Remedy::Restart, problem(Subject::Start));
                }
                state.upcast()
            }),
        });
    }
    entries
}

fn section(disposition: Disposition) -> Section {
    match disposition {
        Disposition::Automatic => Section::Automatic,
        Disposition::Recorded => Section::Information,
        Disposition::Review | Disposition::Blocked => Section::Attention,
    }
}

fn issue_row(
    (engine, account): (&crate::client::EngineClient, &Account),
    issue: &SynchronizationIssue,
    active: bool,
    name: Option<String>,
    (description, details): (&str, &str),
    item: Option<&SynchronizationItem>,
) -> gtk::Widget {
    use drivesync_engine::SynchronizationProjectionIssue as Projection;
    let guidance = match issue.kind {
        SynchronizationIssueKind::Unsupported(Some(Projection::InvalidLocalName)) => Some(gettext(
            "Rename the item on this computer so DriveSync can try again.",
        )),
        SynchronizationIssueKind::Unsupported(Some(Projection::InvalidRemoteName)) => Some(named(
            gettext("Rename the item on Drive so it can be saved on this computer."),
            &account.provider,
        )),
        _ => None,
    };
    let row = problem_row(
        &issue_title(issue.kind),
        name,
        guidance.as_deref().unwrap_or(description),
        details,
        disposition(issue, active),
        item,
        remedies::places(
            account,
            remedies::solved_remotely(issue.kind),
            item.and_then(|item| item.local_path.as_deref()),
        ),
    );
    if let Some(remedy) = remedies::remedy(issue.kind) {
        let subject = match (remedy, item) {
            (Remedy::Restart, _) | (_, None) => Subject::Start,
            (Remedy::Retry | Remedy::Unlock, Some(item)) => Subject::Item(item.clone()),
        };
        remedies::offer(
            &row,
            remedy,
            Problem {
                engine: engine.clone(),
                account: account.clone(),
                subject,
            },
        );
    }
    row.upcast()
}

pub(super) fn is_problem(kind: SynchronizationIssueKind) -> bool {
    !matches!(
        kind,
        SynchronizationIssueKind::Deferred
            | SynchronizationIssueKind::DeferredFor(_)
            | SynchronizationIssueKind::PreconditionFailed
    )
}

fn pending_description(
    pending: &drivesync_engine::SynchronizationPending,
    provider: &ProviderId,
) -> String {
    use drivesync_engine::{
        SynchronizationAttribute as Attribute, SynchronizationVerificationSource as Source,
    };
    let name = pending
        .item
        .local_path
        .as_ref()
        .map(|p| p.to_string_lossy().into_owned())
        .or_else(|| pending.item.display_name.clone())
        .unwrap_or_else(|| gettext("Unidentified item"));
    let mut description = gettext("Pending verification: {name}").replace("{name}", &name);
    description.push('\n');
    description.push_str(&issue_summary(&pending.issue, provider));
    if let Some(interruption) = pending.interruption {
        description.push('\n');
        description.push_str(&interruption_details(interruption, provider));
    }
    if !pending.missing.is_empty() {
        let missing = pending
            .missing
            .iter()
            .map(|e| {
                let attribute = gettext(match e.attribute {
                    Attribute::Existence => "Presence",
                    Attribute::Kind => "Item type",
                    Attribute::Content => "Content",
                    Attribute::Name => "Name",
                    Attribute::Parent => "Parent folder",
                    Attribute::Trashed => "Trash state",
                });
                let source = gettext(match e.source {
                    Source::Local => "Computer",
                    Source::Remote => "Drive",
                    Source::Both => "Computer and Drive",
                    Source::Unspecified => "Unknown source",
                });
                format!("{attribute} ({})", named(source, provider))
            })
            .collect::<Vec<_>>()
            .join(", ");
        description.push('\n');
        description.push_str(&gettext("Still missing: {evidence}").replace("{evidence}", &missing));
    }
    description
}

/// Offers the action where no row describes the problem.
fn offer_in(state: &adw::StatusPage, remedy: Remedy, problem: Problem) {
    let page = state.downgrade();
    let action = remedies::action(remedy, problem, move |text| {
        if let Some(page) = page.upgrade() {
            page.set_description(Some(text));
        }
    });
    state.set_child(Some(&action));
}

fn group(title: String) -> adw::PreferencesGroup {
    adw::PreferencesGroup::builder()
        .title(title)
        .visible(false)
        .build()
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Disposition {
    Blocked,
    Review,
    Automatic,
    Recorded,
}

fn disposition(issue: &SynchronizationIssue, active: bool) -> Disposition {
    use SynchronizationIssueKind as I;
    if active && (issue.retryable || duplicate_names::is_duplicate(issue.kind)) {
        return Disposition::Automatic;
    }
    match issue.kind {
        I::WorkerFailed
        | I::OperationFailed
        | I::RecoveryRequired
        | I::TrashRecoveryRequired
        | I::Deferred
        | I::DeferredFor(_)
        | I::PreconditionFailed => Disposition::Blocked,
        I::DeletionDeclined => Disposition::Recorded,
        _ => Disposition::Review,
    }
}

fn issue_title(kind: SynchronizationIssueKind) -> String {
    use SynchronizationIssueKind as I;
    gettext(match kind {
        kind if duplicate_names::is_duplicate(kind) => "Files share the same name",
        I::Conflict => "Your copies differ",
        I::AdoptionRequired => "Matching copies need confirmation",
        I::DeletionConfirmation => "Deletion needs confirmation",
        I::DeletionDeclined => "Item kept",
        I::Unsupported(_) => "Item could not be synchronized",
        I::InvalidInput => "File information does not match",
        I::OperationFailed => "A change could not be synchronized",
        I::WorkerFailed => "Synchronization was interrupted",
        I::TrashRefused => "Item could not be moved to the trash",
        I::RecoveryRequired => "An interrupted change needs checking",
        I::TrashRecoveryRequired => "A move to the trash needs checking",
        I::Deferred | I::DeferredFor(_) | I::PreconditionFailed => "File checks are incomplete",
    })
}

fn issue_summary(issue: &SynchronizationIssue, provider: &ProviderId) -> String {
    named(
        crate::ui::dashboard::presentation::synchronization::issue_description(issue, false, None),
        provider,
    )
}

fn issue_details(issue: &SynchronizationIssue) -> String {
    format!(
        "{}: {:?}\n{}: {}",
        gettext("Issue type"),
        issue.kind,
        gettext("Retried automatically"),
        if issue.retryable {
            gettext("Yes")
        } else {
            gettext("No")
        }
    )
}

/// Which operation stopped and, once it was checked, why its result is not known.
fn interruption_details(
    interruption: drivesync_engine::SynchronizationInterruption,
    provider: &ProviderId,
) -> String {
    use drivesync_engine::{
        SynchronizationActivity as Activity, SynchronizationUncertainty as Why,
    };
    let operation = match interruption.activity {
        Activity::Uploading => gettext("Upload"),
        Activity::Downloading => gettext("Download"),
        Activity::Renaming => gettext("Renaming"),
        Activity::Moving => gettext("Moving"),
        Activity::CreatingDirectory => gettext("Folder creation"),
        Activity::TrashingLocal | Activity::TrashingRemote => gettext("Move to the trash"),
        _ => gettext("Local update"),
    };
    let mut details =
        gettext("Interrupted operation: {operation}").replace("{operation}", &operation);
    if let Some(reason) = interruption.reason {
        let reason = match reason {
            Why::Unconfirmed => named(
                gettext("Google Drive did not confirm whether it has the change."),
                provider,
            ),
            Why::ItemChanged => gettext("The item changed after the operation started."),
            Why::DestinationChanged => gettext("Another item or version is now in its place."),
            Why::FolderChanged => gettext("Its folder was moved or replaced."),
            Why::RecordMismatch => {
                gettext("What DriveSync recorded does not match the current settings.")
            }
        };
        details.push('\n');
        details.push_str(&gettext("Reason: {reason}").replace("{reason}", &reason));
    }
    details
}

fn item_name(item: &SynchronizationItem) -> Option<String> {
    item.local_path
        .as_ref()
        .and_then(|path| path.file_name())
        .map(|name| name.to_string_lossy().into_owned())
        .or_else(|| item.display_name.clone())
}

fn failure_row(
    failure: &SynchronizationFailureDetail,
    startup: bool,
    provider: &ProviderId,
) -> adw::ExpanderRow {
    let (title, description, disposition) = if startup {
        (
            gettext("Synchronization could not start"),
            named(startup_failure_description(failure), provider),
            Disposition::Blocked,
        )
    } else {
        (
            gettext("A change could not be synchronized"),
            gettext("Open the details to see what happened during this attempt."),
            Disposition::Recorded,
        )
    };
    problem_row(
        &title,
        Some(item_name(&failure.item).unwrap_or_else(|| gettext("Unidentified item"))),
        &description,
        &format!("{}: {}", failure.code, failure.message),
        disposition,
        Some(&failure.item),
        Vec::new(),
    )
}

/// One line for every link, since there is nothing to do about any of them.
fn skipped_row(paths: &str) -> adw::ExpanderRow {
    let row = problem_row(
        &gettext("Links are not synchronized"),
        None,
        &gettext("Symbolic links and special files stay only on this computer."),
        paths,
        Disposition::Recorded,
        None,
        Vec::new(),
    );
    row.set_widget_name("problems-skipped");
    row
}

/// The remote folder is being read again; the details name what the service reported.
fn unread_row(failure: &SynchronizationFailureDetail, provider: &ProviderId) -> adw::ExpanderRow {
    problem_row(
        &named(gettext("Google Drive could not be read"), provider),
        None,
        &named(
            gettext("DriveSync keeps trying automatically. Open the details to see the reason Google gave."),
            provider,
        ),
        &failure.message,
        Disposition::Automatic,
        None,
        Vec::new(),
    )
}

/// The access to the account is in the system keyring, which only the user can unlock.
fn locked_row(failure: &SynchronizationFailureDetail) -> adw::ExpanderRow {
    problem_row(
        &gettext("Unlock the keyring"),
        None,
        &gettext("The system keyring keeps the access to your account and is locked. Synchronization continues once you unlock it."),
        &failure.message,
        Disposition::Blocked,
        None,
        Vec::new(),
    )
}

/// The verification stopped again after a new reading; only the user starts another one.
fn unfinished_row(failure: &SynchronizationFailureDetail) -> adw::ExpanderRow {
    problem_row(
        &gettext("Verification did not finish"),
        None,
        &gettext("DriveSync read the account again and still could not confirm it. No file was changed because of this."),
        &failure.message,
        Disposition::Review,
        None,
        Vec::new(),
    )
}

/// An earlier stop that was already answered with a new reading.
fn repeated_row(failure: &SynchronizationFailureDetail) -> adw::ExpanderRow {
    problem_row(
        &gettext("The verification stopped and was started again"),
        None,
        &gettext("DriveSync read the account again. The details help to find the cause."),
        &failure.message,
        Disposition::Recorded,
        None,
        Vec::new(),
    )
}

/// Startup failure codes are the engine's `Debug` rendering of its error kind.
fn startup_failure_description(failure: &SynchronizationFailureDetail) -> String {
    let root_in_use = format!(
        "{:?}",
        drivesync_engine::EngineErrorKind::Synchronization(
            drivesync_engine::SynchronizationErrorKind::RootInUse
        )
    );
    if failure.code == root_in_use {
        gettext("This account or folder is already being synchronized by another DriveSync instance or account. Stop the other synchronization and try again.")
    } else {
        gettext("Check that the synchronization folder and your Drive account are accessible.")
    }
}

fn problem_row(
    title: &str,
    name: Option<String>,
    description: &str,
    details: &str,
    disposition: Disposition,
    item: Option<&SynchronizationItem>,
    places: Vec<gtk::Button>,
) -> adw::ExpanderRow {
    let subtitle = match name.as_ref() {
        Some(name) => format!("{name}\n{description}"),
        None => description.to_owned(),
    };
    let row = adw::ExpanderRow::builder().use_markup(false).build();
    row.set_title(title);
    row.set_subtitle(&subtitle);
    let (icon, style) = match disposition {
        Disposition::Blocked => ("dialog-error-symbolic", "error"),
        Disposition::Review => ("dialog-warning-symbolic", "warning"),
        Disposition::Automatic => ("emblem-synchronizing-symbolic", "accent"),
        Disposition::Recorded => ("dialog-information-symbolic", "dim-label"),
    };
    let icon = gtk::Image::from_icon_name(icon);
    icon.add_css_class(style);
    row.add_prefix(&icon);
    let details_label = gtk::Label::builder()
        .label(gettext("Details"))
        .css_classes(["dim-label", "caption"])
        .build();
    row.add_suffix(&details_label);
    let path = item
        .and_then(|item| item.local_path.as_deref())
        .filter(|path| !path.as_os_str().is_empty());
    let details = match (path, name) {
        (Some(path), _) => format!("{}\n{details}", path.display()),
        (None, Some(name)) => format!("{name}\n{details}"),
        _ => details.to_owned(),
    };
    let panel = details_panel(&details);
    if !places.is_empty() {
        let buttons = gtk::Box::new(gtk::Orientation::Horizontal, 6);
        for place in &places {
            buttons.append(place);
        }
        panel.prepend(&buttons);
    }
    row.add_row(&panel);
    row
}

pub(super) fn details_panel(details: &str) -> gtk::Box {
    let panel = gtk::Box::builder()
        .orientation(gtk::Orientation::Vertical)
        .spacing(8)
        .margin_top(12)
        .margin_bottom(12)
        .margin_start(12)
        .margin_end(12)
        .build();
    panel.append(
        &gtk::Label::builder()
            .label(gettext("Technical details"))
            .xalign(0.0)
            .css_classes(["heading"])
            .build(),
    );
    panel.append(
        &gtk::Label::builder()
            .label(details)
            .xalign(0.0)
            .wrap(true)
            .wrap_mode(gtk::pango::WrapMode::WordChar)
            .selectable(true)
            .css_classes(["monospace"])
            .build(),
    );
    let copy = gtk::Button::with_label(&gettext("Copy details"));
    copy.set_halign(gtk::Align::Start);
    let details = details.to_owned();
    copy.connect_clicked(move |button| {
        button.clipboard().set_text(&details);
        button.set_label(&gettext("Details copied"));
    });
    panel.append(&copy);
    panel
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_interrupted_operation_names_itself_and_its_reason() {
        use drivesync_engine::{
            SynchronizationActivity, SynchronizationInterruption, SynchronizationUncertainty,
        };
        let details = |reason| {
            interruption_details(
                SynchronizationInterruption {
                    activity: SynchronizationActivity::Downloading,
                    reason,
                },
                &ProviderId("dropbox".into()),
            )
        };
        assert_eq!(details(None), "Interrupted operation: Download");
        assert_eq!(
            details(Some(SynchronizationUncertainty::Unconfirmed)),
            "Interrupted operation: Download\nReason: Dropbox did not confirm whether it has the change."
        );
    }

    #[test]
    fn verification_waits_are_not_problems() {
        use drivesync_engine::{SynchronizationVerificationSource, SynchronizationWait};
        assert!(!is_problem(SynchronizationIssueKind::DeferredFor(
            SynchronizationWait::ItemVerification {
                source: SynchronizationVerificationSource::Remote,
                confirmed_action: None,
            }
        )));
        assert!(!is_problem(SynchronizationIssueKind::PreconditionFailed));
        assert!(is_problem(SynchronizationIssueKind::OperationFailed));
    }
    #[test]
    fn only_active_retryable_issues_are_presented_as_automatic() {
        let retry = SynchronizationIssue {
            kind: SynchronizationIssueKind::OperationFailed,
            retryable: true,
        };
        assert_eq!(disposition(&retry, true), Disposition::Automatic);
        assert_eq!(disposition(&retry, false), Disposition::Blocked);
        let collision = SynchronizationIssue {
            kind: SynchronizationIssueKind::Unsupported(Some(
                drivesync_engine::SynchronizationProjectionIssue::NameCollision,
            )),
            retryable: false,
        };
        assert_eq!(disposition(&collision, true), Disposition::Automatic);
        let recovery = SynchronizationIssue {
            kind: SynchronizationIssueKind::RecoveryRequired,
            retryable: false,
        };
        assert_eq!(disposition(&recovery, true), Disposition::Blocked);
    }

    #[test]
    #[ignore = "Requires an isolated GTK display"]
    fn an_unread_drive_is_explained_without_naming_an_item() {
        adw::init().unwrap();
        let row = unread_row(
            &drivesync_engine::SynchronizationFailureDetail {
                item: drivesync_engine::SynchronizationItem {
                    local_path: None,
                    item_id: None,
                    remote_id: None,
                    display_name: None,
                },
                code: REMOTE_READ_FAILURE.into(),
                message: "PermissionDenied during List, HTTP 403, reason: forbidden".into(),
            },
            &ProviderId("google".into()),
        );
        assert_eq!(row.title(), "Google Drive could not be read");
        assert!(!row.subtitle().contains("403"));
        assert!(!row.subtitle().contains("Unidentified item"));
    }

    #[test]
    #[ignore = "Requires an isolated GTK display"]
    fn synchronization_failure_row_exposes_errno_and_literal_item() {
        adw::init().unwrap();
        let row = failure_row(
            &drivesync_engine::SynchronizationFailureDetail {
                item: drivesync_engine::SynchronizationItem {
                    local_path: Some("folder/<literal>&.txt".into()),
                    item_id: None,
                    remote_id: None,
                    display_name: None,
                },
                code: "Unavailable".into(),
                message: "openat(O_TMPFILE): Operation not supported (os error 95)".into(),
            },
            false,
            &ProviderId("google".into()),
        );
        assert!(row.subtitle().contains("<literal>&.txt"));
        assert!(!row.subtitle().contains("Unavailable"));
        assert!(!row.is_expanded());
        assert!(!row.uses_markup());
        fn find_copy(widget: &gtk::Widget) -> Option<gtk::Button> {
            if let Some(button) = widget.downcast_ref::<gtk::Button>() {
                if button.label().as_deref() == Some("Copy details") {
                    return Some(button.clone());
                }
            }
            let mut child = widget.first_child();
            while let Some(node) = child {
                child = node.next_sibling();
                if let Some(button) = find_copy(&node) {
                    return Some(button);
                }
            }
            None
        }
        row.set_expanded(true);
        let copy = find_copy(row.upcast_ref()).unwrap();
        copy.emit_clicked();
        let text = gtk::glib::MainContext::default()
            .block_on(copy.clipboard().read_text_future())
            .unwrap()
            .unwrap();
        assert_eq!(
            text,
            "folder/<literal>&.txt\nUnavailable: openat(O_TMPFILE): Operation not supported (os error 95)"
        );
    }
}
