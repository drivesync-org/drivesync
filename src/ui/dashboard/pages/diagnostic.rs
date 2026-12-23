//! Account-scoped synchronization problems and revision-bound content-conflict review.
use super::{conflicts, duplicate_names};
use crate::services::service_name::named;
use adw::{gtk, prelude::*};
use drivesync_engine::{
    Account, AccountId, ProviderId, SynchronizationFailureDetail, SynchronizationIssue,
    SynchronizationIssueKind, SynchronizationItem, SynchronizationState, REMOTE_READ_FAILURE,
    VERIFICATION_REPEATED, VERIFICATION_UNFINISHED,
};
use gettextrs::gettext;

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
    let needs_attention = group(gettext("Needs attention"));
    let automatic = group(gettext("DriveSync can try again automatically"));
    let information = group(gettext("Information"));
    let history = group(gettext("Recent failures"));
    history.set_description(Some(&gettext(
        "These failures were recorded earlier and may already be resolved.",
    )));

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
    let add_issue = |issue: &SynchronizationIssue, name, description: &str, details: &str, item| {
        let disposition = disposition(issue, active);
        let guidance = match issue.kind {
            SynchronizationIssueKind::Unsupported(Some(
                drivesync_engine::SynchronizationProjectionIssue::InvalidLocalName,
            )) => Some(gettext(
                "Rename the item on this computer so DriveSync can try again.",
            )),
            SynchronizationIssueKind::Unsupported(Some(
                drivesync_engine::SynchronizationProjectionIssue::InvalidRemoteName,
            )) => Some(named(
                gettext("Rename the item on Drive so it can be saved on this computer."),
                provider,
            )),
            _ => None,
        };
        let summary = guidance.as_deref().unwrap_or(description);
        let group = match disposition {
            Disposition::Automatic => &automatic,
            Disposition::Recorded => &information,
            Disposition::Review | Disposition::Blocked => &needs_attention,
        };
        add(
            group,
            &problem_row(
                &issue_title(issue.kind),
                name,
                summary,
                details,
                disposition,
                item,
            ),
        );
    };

    for entry in pending.iter().filter(|entry| is_problem(entry.issue.kind)) {
        let status = current
            .filter(|(s, issue)| {
                *issue == &entry.issue && s.current_item.as_ref() == Some(&entry.item)
            })
            .map(|(s, _)| {
                current = None;
                s
            });
        let description =
            status.map_or_else(|| issue_summary(&entry.issue, provider), status_description);
        let details = format!(
            "{}\n{}",
            pending_description(entry, provider),
            issue_details(&entry.issue)
        );
        let name = status
            .and_then(|s| s.current_operation.as_ref())
            .and_then(|op| op.display_name.clone())
            .or_else(|| item_name(&entry.item));
        add_issue(
            &entry.issue,
            name,
            &description,
            &details,
            Some(&entry.item),
        );
    }
    if let Some((status, issue)) = current {
        let item = status.current_item.as_ref();
        let name = status
            .current_operation
            .as_ref()
            .and_then(|op| op.display_name.clone())
            .or_else(|| item.and_then(item_name));
        let description = status_description(status);
        let details = format!("{description}\n{}", issue_details(issue));
        add_issue(issue, name, &description, &details, item);
    }

    let mut unread = false;
    for failure in engine.synchronization_failure_details(&account.id) {
        if failure.code == REMOTE_READ_FAILURE {
            unread = true;
            add(&automatic, &unread_row(&failure, provider));
        } else if failure.code == VERIFICATION_UNFINISHED {
            add(
                &needs_attention,
                &unfinished_row(&failure, engine, &account.id),
            );
        } else if failure.code == VERIFICATION_REPEATED {
            add(&history, &repeated_row(&failure));
        } else if view.root.is_none() {
            add(&needs_attention, &failure_row(&failure, true, provider));
        } else {
            add(&history, &failure_row(&failure, false, provider));
        }
    }
    if !needs_attention.is_visible()
        && !automatic.is_visible()
        && (view.state.attention.failures > 0 || view.state.attention.intervention)
        && !history.is_visible()
    {
        add(
            &needs_attention,
            &adw::StatusPage::builder()
                .icon_name("network-offline-symbolic")
                .css_classes(["compact"])
                .title(gettext("Problem details are unavailable"))
                .description(gettext("Reopen this page to try again."))
                .build(),
        );
    }
    if !unread && (view.root.is_none() || !view.state.available) {
        let state = adw::StatusPage::builder()
            .icon_name("network-offline-symbolic")
            .css_classes(["compact"])
            .title(gettext("Diagnostic details are temporarily unavailable"))
            .description(gettext("Reopen this page to try again."))
            .build();
        if view.state.summary == drivesync_engine::sync_view::Summary::Starting {
            state.set_title(&gettext("Loading diagnostics…"));
            state.set_icon_name(None);
            state.set_description(None);
            let spinner = adw::Spinner::new();
            spinner.set_size_request(24, 24);
            spinner.set_halign(gtk::Align::Center);
            state.set_child(Some(&spinner));
        }
        add(&information, &state);
    }
    let groups = [&needs_attention, &automatic, &information, &history];
    let group = adw::PreferencesGroup::builder()
        .title(gettext("Synchronization conflicts"))
        .build();
    let body = gtk::Box::new(gtk::Orientation::Vertical, 12);
    let feedback = gtk::Label::builder()
        .label(gettext("Loading conflicts…"))
        .wrap(true)
        .xalign(0.0)
        .build();
    body.append(&feedback);
    group.add(&body);
    content.add(&group);
    for group in groups {
        content.add(group);
    }
    conflicts::populate(
        &body,
        &feedback,
        engine.clone(),
        account.clone(),
        Some(navigation.clone()),
        !groups.iter().any(|group| group.is_visible()),
    );
    let toolbar = adw::ToolbarView::new();
    toolbar.add_top_bar(&adw::HeaderBar::new());
    toolbar.set_content(Some(&content));
    let page = adw::NavigationPage::new(&toolbar, &gettext("Synchronization problems"));
    page.set_widget_name("synchronization-diagnostic");
    navigation.push(&page);
}

fn is_problem(kind: SynchronizationIssueKind) -> bool {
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

fn group(title: String) -> adw::PreferencesGroup {
    adw::PreferencesGroup::builder()
        .title(title)
        .visible(false)
        .build()
}

fn add(group: &adw::PreferencesGroup, row: &impl IsA<gtk::Widget>) {
    group.add(row);
    group.set_visible(true);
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
        gettext("Retryable"),
        if issue.retryable {
            gettext("Yes")
        } else {
            gettext("No")
        }
    )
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
    )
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
    )
}

/// The verification stopped again after a new reading; only the user starts another one.
fn unfinished_row(
    failure: &SynchronizationFailureDetail,
    engine: &crate::client::EngineClient,
    account: &AccountId,
) -> adw::ExpanderRow {
    let row = problem_row(
        &gettext("Verification did not finish"),
        None,
        &gettext("DriveSync read the account again and still could not confirm it. No file was changed because of this."),
        &failure.message,
        Disposition::Review,
        None,
    );
    let retry = gtk::Button::builder()
        .label(gettext("Try Again"))
        .valign(gtk::Align::Center)
        .build();
    row.add_suffix(&retry);
    let (engine, account) = (engine.clone(), account.clone());
    let shown = row.downgrade();
    retry.connect_clicked(move |retry| {
        retry.set_sensitive(false);
        let (engine, account) = (engine.clone(), account.clone());
        let (retry, shown) = (retry.downgrade(), shown.clone());
        gtk::glib::spawn_future_local(async move {
            let result = engine.retry_verification(account).await;
            let (Some(retry), Some(row)) = (retry.upgrade(), shown.upgrade()) else {
                return;
            };
            match result {
                Ok(()) => {
                    retry.set_visible(false);
                    row.set_subtitle(&gettext("Reading the account again…"));
                }
                Err(error) => {
                    retry.set_sensitive(true);
                    row.set_subtitle(&crate::core::error_messages::engine_error(&error));
                }
            }
        });
    });
    row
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
    if let Some(path) = path.filter(|path| {
        matches!(disposition, Disposition::Review | Disposition::Blocked)
            && path.is_absolute()
            && path.file_name().is_some()
    }) {
        let button = gtk::Button::with_label(&gettext("Show in Files"));
        button.set_halign(gtk::Align::Start);
        let file = gtk::gio::File::for_path(path);
        button.connect_clicked(move |button| {
            let parent = button.root().and_downcast::<gtk::Window>();
            let launcher = gtk::FileLauncher::new(Some(&file));
            let button = button.downgrade();
            gtk::glib::spawn_future_local(async move {
                if launcher
                    .open_containing_folder_future(parent.as_ref())
                    .await
                    .is_err()
                {
                    if let Some(button) = button.upgrade() {
                        button.set_label(&gettext("Could not show the item in Files"));
                    }
                }
            });
        });
        panel.prepend(&button);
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
