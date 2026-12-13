//! Adapt immutable Engine snapshots to independent operation presentations.
pub(in crate::ui::dashboard) mod format;
mod labels;
use drivesync_engine::{sync_view::*, Account, AccountId};
use format::{name, number, quantity};
use gettextrs::gettext;
use std::collections::HashSet;

#[derive(Clone, PartialEq, Eq, Hash)]
pub(in crate::ui::dashboard) struct OperationId(
    pub(in crate::ui::dashboard) AccountId,
    pub(in crate::ui::dashboard) ActivityKey,
);

#[derive(Clone, PartialEq)]
pub(in crate::ui::dashboard) struct OperationData {
    pub(in crate::ui::dashboard) item: String,
    pub(in crate::ui::dashboard) description: String,
    pub(in crate::ui::dashboard) icon: &'static str,
    pub(in crate::ui::dashboard) fraction: Option<f64>,
    pub(in crate::ui::dashboard) measurement: String,
    pub(in crate::ui::dashboard) percent: String,
    pub(in crate::ui::dashboard) transfer_active: bool,
    pub(in crate::ui::dashboard) speed: String,
    pub(in crate::ui::dashboard) detail: String,
}

#[derive(Clone, PartialEq)]
pub(in crate::ui::dashboard) struct Operation {
    pub(in crate::ui::dashboard) id: OperationId,
    pub(in crate::ui::dashboard) data: OperationData,
}

fn is_operation(kind: ActionKind) -> bool {
    matches!(
        kind,
        ActionKind::Download
            | ActionKind::Upload
            | ActionKind::Materialize
            | ActionKind::Verify
            | ActionKind::CheckLocal
            | ActionKind::CheckRemote
            | ActionKind::Rename
            | ActionKind::Move
            | ActionKind::Trash
            | ActionKind::CreateFolder
            | ActionKind::ProjectShortcut
    )
}

fn icon(kind: ActionKind) -> &'static str {
    match kind {
        ActionKind::Download => "go-down-symbolic",
        ActionKind::Upload => "go-up-symbolic",
        ActionKind::Materialize => "folder-download-symbolic",
        ActionKind::Verify | ActionKind::CheckLocal | ActionKind::CheckRemote => {
            "system-search-symbolic"
        }
        ActionKind::Rename => "document-edit-symbolic",
        ActionKind::Move => "folder-symbolic",
        ActionKind::Trash => "user-trash-symbolic",
        ActionKind::CreateFolder => "folder-new-symbolic",
        ActionKind::ProjectShortcut => "insert-link-symbolic",
        _ => "view-refresh-symbolic",
    }
}

fn stage(kind: StepKind) -> String {
    gettext(match kind {
        StepKind::Hash => "Hashing file",
        StepKind::VerifyIntegrity => "Verifying integrity",
        StepKind::Apply => "Applying change",
        StepKind::Publish => "Publishing",
        StepKind::Persist => "Saving information",
        StepKind::Confirm | StepKind::AwaitConfirmation => "Confirming change",
        StepKind::Transfer => "Transferring file",
        _ => "Collecting information",
    })
}

fn transfer_quantity(kind: ActionKind, progress: &Progress) -> Option<Quantity> {
    progress
        .primary
        .into_iter()
        .chain(progress.quantities.iter().copied())
        .filter(|q| match kind {
            ActionKind::Download | ActionKind::Materialize => q.unit == Unit::BytesReceived,
            ActionKind::Upload => matches!(
                q.unit,
                Unit::BytesSubmitted | Unit::BytesSubmittedThisAttempt
            ),
            _ => false,
        })
        .min_by_key(|q| {
            !q.total
                .is_some_and(|total| total > 0 && q.processed <= total)
        })
}

fn fraction(q: Quantity) -> Option<f64> {
    q.total
        .filter(|&total| total > 0 && q.processed <= total)
        .map(|total| q.processed as f64 / total as f64)
}

fn relevant(kind: ActionKind, state: ActivityState) -> bool {
    if !is_operation(kind) {
        return false;
    }
    match state {
        ActivityState::Running => true,
        ActivityState::Waiting(WaitReason::Queue | WaitReason::NextObservation)
        | ActivityState::Finished(_) => false,
        ActivityState::Waiting(_) => true,
    }
}

fn description(kind: ActionKind, account_name: Option<&str>) -> String {
    let title = labels::action(kind);
    account_name.map_or_else(|| title.clone(), |account| format!("{title} · {account}"))
}

fn transfer_measurement(
    kind: ActionKind,
    active: Option<(&Progress, ActivityState, Option<u64>)>,
    last: Option<&Progress>,
) -> (Option<f64>, String, String) {
    let active_quantity = active.and_then(|(progress, _, _)| transfer_quantity(kind, progress));
    let last_quantity = last.and_then(|progress| transfer_quantity(kind, progress));
    let fraction = active_quantity.and_then(fraction);
    let measurement = active_quantity
        .or_else(|| active.is_none().then_some(last_quantity).flatten())
        .map(|mut q| {
            q.total = q.total.filter(|&total| total > 0 && q.processed <= total);
            quantity(q)
        })
        .unwrap_or_default();
    let speed = active
        .filter(|(_, state, _)| *state == ActivityState::Running)
        .filter(|_| active_quantity.is_some_and(|q| q.processed > 0))
        .and_then(|(_, _, speed)| speed)
        .map(|speed| gettext("{size}/s").replace("{size}", &gtk::glib::format_size(speed)))
        .unwrap_or_default();
    (fraction, measurement, speed)
}

fn from_action(action: &Action, account_name: Option<&str>) -> Operation {
    let transfer = action
        .steps
        .iter()
        .filter(|_| {
            matches!(
                action.kind,
                ActionKind::Download | ActionKind::Materialize | ActionKind::Upload
            )
        })
        .find(|step| {
            step.kind == StepKind::Transfer && !matches!(step.state, ActivityState::Finished(_))
        });
    let current = transfer.or_else(|| {
        action
            .steps
            .iter()
            .find(|step| !matches!(step.state, ActivityState::Finished(_)))
    });
    let (transfer_fraction, transfer_amount, speed) = transfer_measurement(
        action.kind,
        transfer.map(|step| (&step.progress, step.state, step.bytes_per_second)),
        action
            .last_transfer
            .as_ref()
            .map(|last| &last.step.progress),
    );
    let (fraction, measurement) = match action.kind {
        ActionKind::Verify | ActionKind::CheckLocal | ActionKind::CheckRemote => {
            let measured = current
                .and_then(|step| step.progress.primary)
                .or(action.progress.primary);
            (
                measured.and_then(fraction),
                measured.map(quantity).unwrap_or_default(),
            )
        }
        _ => (transfer_fraction, transfer_amount),
    };
    let item = name(action.item.as_ref());
    let percent = fraction
        .map(|value| {
            gettext("{percent}%").replace("{percent}", &number((value * 100.0).round() as u64))
        })
        .unwrap_or_default();
    Operation {
        id: OperationId(action.account.clone(), action.id),
        data: OperationData {
            item,
            description: description(action.kind, account_name),
            icon: icon(action.kind),
            fraction,
            measurement,
            percent,
            transfer_active: transfer.is_some(),
            speed,
            detail: current.map_or_else(
                || gettext("Collecting information"),
                |step| stage(step.kind),
            ),
        },
    }
}

/// Only actions in the selected account's root are eligible; nested steps never become rows.
pub(in crate::ui::dashboard) fn account(
    view: &AccountView,
    account_name: Option<&str>,
) -> Vec<Operation> {
    let Some(root) = view
        .root
        .as_ref()
        .filter(|root| root.account == view.account)
    else {
        return Vec::new();
    };
    let mut seen = HashSet::new();
    let mut actions: Vec<_> = root
        .featured
        .iter()
        .chain(root.actions.iter())
        .filter(|action| {
            action.account == view.account
                && action.root == root.root
                && action.session == root.session
                && relevant(action.kind, action.state)
                && seen.insert(action.id)
        })
        .collect();
    actions.sort_by_key(|action| (action.started, action.id));
    actions
        .into_iter()
        .map(|action| from_action(action, account_name))
        .collect()
}

pub(in crate::ui::dashboard) fn global(view: &EngineView, roster: &[Account]) -> Vec<Operation> {
    view.accounts
        .iter()
        .filter(|(id, account_view)| *id == &account_view.account)
        .flat_map(|(_, account_view)| {
            let id = &account_view.account;
            let display = roster
                .iter()
                .find(|account| &account.id == id)
                .map(|account| {
                    account
                        .display_name
                        .as_deref()
                        .filter(|s| !s.trim().is_empty())
                        .or(account.email.as_deref().filter(|s| !s.trim().is_empty()))
                        .unwrap_or(&account.provider_user_id)
                })
                .unwrap_or(&id.0);
            account(account_view, Some(display))
        })
        .collect()
}

#[cfg(test)]
mod tests;
