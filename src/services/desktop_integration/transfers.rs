//! File transfers for a progress surface outside DriveSync, and the user's cancellation.
//!
//! The list follows the Engine's actions: nothing is measured or classified again here.
use super::{
    presenters::Presenters,
    projection::{action_id, item_name},
};
use adw::{gtk::gio, gtk::glib, prelude::*};
use drivesync_engine::{
    models::ItemId,
    sync_view::{
        Action, ActionKind, ActionResult, ActivityState, EngineView, Outcome, StepKind, Unit,
    },
    AccountId, Engine, SynchronizationIssueKind, SynchronizationItem,
};
use std::{
    cell::RefCell,
    collections::{BTreeMap, HashMap},
    path::{Path, PathBuf},
    rc::Rc,
    time::Duration,
};

pub(crate) const INTERFACE: &str = "com.rtosta.DriveSync.Transfers1";
/// A finished transfer stays listed long enough for a coalesced signal to carry its result.
const RESULT_LISTED_FOR: Duration = Duration::from_secs(10);

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Transfer {
    pub id: String,
    /// Same for every attempt to transfer one item.
    pub item: Option<String>,
    pub direction: &'static str,
    pub state: &'static str,
    /// Present only while the user shares synchronization details.
    pub file_name: Option<String>,
    pub requested: bool,
    pub cancellable: bool,
    pub completed: Option<u64>,
    pub total: Option<u64>,
    pub bytes_per_second: Option<u64>,
    /// Why a requested download failed, when the service knows. Never names an item.
    pub message: Option<String>,
    /// Location inside the account's folder; never published.
    path: Option<PathBuf>,
}

impl Transfer {
    fn requested_by(&self, path: &Path) -> bool {
        self.requested && self.path.as_ref().is_some_and(|own| path.ends_with(own))
    }

    fn as_dict(&self) -> HashMap<String, glib::Variant> {
        let mut dict = HashMap::from([
            ("id".to_owned(), self.id.to_variant()),
            ("direction".to_owned(), self.direction.to_variant()),
            ("state".to_owned(), self.state.to_variant()),
            ("requested".to_owned(), self.requested.to_variant()),
            ("cancellable".to_owned(), self.cancellable.to_variant()),
        ]);
        if let Some(item) = &self.item {
            dict.insert("item".to_owned(), item.to_variant());
        }
        if let Some(name) = &self.file_name {
            dict.insert("file_name".to_owned(), name.to_variant());
        }
        if let Some(message) = &self.message {
            dict.insert("message".to_owned(), message.to_variant());
        }
        for (key, value) in [
            ("completed", self.completed),
            ("total", self.total),
            ("bytes_per_second", self.bytes_per_second),
        ] {
            if let Some(value) = value {
                dict.insert(key.to_owned(), value.to_variant());
            }
        }
        dict
    }
}

/// Current transfers and what a cancellation of each one stands for.
#[derive(Default)]
pub(crate) struct Published {
    pub(super) presenters: Presenters,
    transfers: Vec<Transfer>,
    targets: BTreeMap<String, (AccountId, ItemId)>,
    engine: Option<Engine>,
}
pub(crate) type Handle = Rc<RefCell<Published>>;

impl Published {
    pub(super) fn new(engine: Engine) -> Self {
        Self {
            engine: Some(engine),
            ..Default::default()
        }
    }

    /// Returns whether the published list changed.
    pub(super) fn update(&mut self, view: &EngineView, details_shared: bool) -> bool {
        self.targets = view
            .accounts
            .iter()
            .flat_map(|(account, view)| view.actions().iter().map(move |action| (account, action)))
            .filter(|(_, action)| action.cancellable)
            .filter_map(|(account, action)| {
                let item = action.item.as_ref()?.item_id.clone()?;
                Some((action_id(action.id.parts()), (account.clone(), item)))
            })
            .chain(retrying(view).filter_map(|(account, result)| {
                let item = result.item.as_ref()?.item_id.clone()?;
                Some((action_id(result.id.parts()), (account.clone(), item)))
            }))
            .collect();
        let mut transfers = project(view, details_shared);
        for transfer in &mut transfers {
            // The reason lasts as long as the result it explains.
            transfer.message = self
                .transfers
                .iter()
                .find(|known| known.id == transfer.id)
                .and_then(|known| known.message.clone());
        }
        let changed = transfers != self.transfers;
        self.transfers = transfers;
        changed
    }

    /// Whether the download the user requested by opening `path` is listed.
    pub(super) fn lists(&self, path: &Path) -> bool {
        self.transfers
            .iter()
            .any(|transfer| transfer.requested_by(path))
    }

    /// Adds the reason to the listed failure of `path`; false when none is listed.
    pub(super) fn explain(&mut self, path: &Path, message: &str) -> bool {
        let failure = self
            .transfers
            .iter_mut()
            .find(|transfer| transfer.state == "failed" && transfer.requested_by(path));
        match failure {
            Some(failure) => {
                failure.message = Some(message.to_owned());
                true
            }
            None => false,
        }
    }

    pub(super) fn to_variant(&self) -> glib::Variant {
        self.transfers
            .iter()
            .map(Transfer::as_dict)
            .collect::<Vec<_>>()
            .to_variant()
    }
}

pub(crate) fn project(view: &EngineView, details_shared: bool) -> Vec<Transfer> {
    let mut transfers: Vec<_> = view
        .accounts
        .values()
        .flat_map(|account| account.actions())
        .filter_map(|action| active(action, details_shared))
        .collect();
    let waiting: Vec<_> = retrying(view)
        .map(|(_, result)| Transfer {
            cancellable: true,
            ..finished(result, "download", "retrying", details_shared)
        })
        .collect();
    transfers.extend(waiting);
    let results = view
        .accounts
        .values()
        .filter_map(|account| account.root.as_ref())
        .flat_map(|root| &root.recent)
        .filter(|result| result.finished.elapsed() < RESULT_LISTED_FOR);
    for result in results {
        let Some(direction) = direction(result.kind) else {
            continue;
        };
        let state = match result.outcome {
            Outcome::Completed | Outcome::Confirmed => "done",
            Outcome::Failed => "failed",
            // Neither a delivered file nor a failure: cancelled or planned again.
            _ => continue,
        };
        let id = action_id(result.id.parts());
        if transfers.iter().any(|transfer| transfer.id == id) {
            continue;
        }
        transfers.push(finished(result, direction, state, details_shared));
    }
    transfers
}

fn finished(
    result: &ActionResult,
    direction: &'static str,
    state: &'static str,
    details_shared: bool,
) -> Transfer {
    let item = result.item.as_ref();
    Transfer {
        id: action_id(result.id.parts()),
        item: item.and_then(item_key),
        direction,
        state,
        file_name: item
            .filter(|_| details_shared)
            .and_then(|item| file_name(result.kind, item)),
        requested: result.requested,
        cancellable: false,
        completed: None,
        total: None,
        bytes_per_second: None,
        message: None,
        path: item.and_then(|item| item.local_path.clone()),
    }
}

/// The last attempt of each requested download that failed and will be repeated by itself,
/// as after a lost connection, until the next attempt is in progress.
fn retrying(view: &EngineView) -> impl Iterator<Item = (&AccountId, &ActionResult)> {
    view.accounts.iter().flat_map(|(account, view)| {
        let root = view.root.as_deref();
        root.into_iter()
            .flat_map(|root| &root.pending)
            .filter(|pending| {
                pending.issue.kind == SynchronizationIssueKind::OperationFailed
                    && pending.issue.retryable
            })
            .filter_map(move |pending| {
                let root = root?;
                let id = pending.item.item_id.as_ref()?;
                let same = |item: &Option<SynchronizationItem>| {
                    item.as_ref().and_then(|item| item.item_id.as_ref()) == Some(id)
                };
                let running = root
                    .actions
                    .iter()
                    .any(|action| direction(action.kind).is_some() && same(&action.item));
                root.recent
                    .iter()
                    .filter(|result| {
                        result.kind == ActionKind::Materialize
                            && result.requested
                            && same(&result.item)
                    })
                    .max_by_key(|result| result.finished)
                    .filter(|result| !running && result.outcome == Outcome::Interrupted)
            })
            .map(move |result| (account, result))
    })
}

fn item_key(item: &SynchronizationItem) -> Option<String> {
    item.item_id.as_ref().map(|id| id.0.clone())
}

/// The name the user knows: a file being brought down on demand is still a placeholder.
fn file_name(kind: ActionKind, item: &SynchronizationItem) -> Option<String> {
    let name = item_name(item)?;
    Some(match name.strip_suffix(".dsync") {
        Some(original) if kind == ActionKind::Materialize => original.to_owned(),
        _ => name,
    })
}

fn direction(kind: ActionKind) -> Option<&'static str> {
    match kind {
        ActionKind::Download | ActionKind::Materialize => Some("download"),
        ActionKind::Upload => Some("upload"),
        _ => None,
    }
}

fn active(action: &Action, details_shared: bool) -> Option<Transfer> {
    let direction = direction(action.kind)?;
    let current = action
        .steps
        .iter()
        .find(|step| step.kind == StepKind::Transfer);
    // Verification follows the last byte: the measurement of the finished transfer remains.
    let measured = current
        .or(action.last_transfer.as_ref().map(|last| &last.step))
        .and_then(|step| step.progress.primary)
        .filter(|quantity| {
            matches!(
                quantity.unit,
                Unit::BytesReceived
                    | Unit::BytesConfirmed
                    | Unit::BytesSubmitted
                    | Unit::BytesSubmittedThisAttempt
            )
        });
    Some(Transfer {
        id: action_id(action.id.parts()),
        item: action.item.as_ref().and_then(item_key),
        direction,
        state: if matches!(action.state, ActivityState::Waiting(_)) {
            "waiting"
        } else {
            "running"
        },
        file_name: details_shared
            .then(|| {
                action
                    .item
                    .as_ref()
                    .and_then(|item| file_name(action.kind, item))
            })
            .flatten(),
        requested: action.requested,
        cancellable: action.cancellable,
        completed: measured.map(|quantity| quantity.processed),
        total: measured.and_then(|quantity| quantity.total),
        bytes_per_second: current.and_then(|step| step.bytes_per_second),
        message: None,
        path: action
            .item
            .as_ref()
            .and_then(|item| item.local_path.clone()),
    })
}

/// Answers `Cancel`: true when the download was still running and now ends.
pub(super) fn cancel(
    parameters: &glib::Variant,
    published: &Handle,
    invocation: gio::DBusMethodInvocation,
) {
    let target = parameters.get::<(String,)>().and_then(|(id,)| {
        let published = published.borrow();
        let (account, item) = published.targets.get(&id)?.clone();
        Some((published.engine.clone()?, account, item))
    });
    let Some((engine, account, item)) = target else {
        invocation.return_value(Some(&(false,).to_variant()));
        return;
    };
    glib::spawn_future_local(async move {
        match engine.cancel_materialization(account, item).await {
            Ok(cancelled) => invocation.return_value(Some(&(cancelled,).to_variant())),
            Err(_) => invocation.return_dbus_error(
                "com.rtosta.DriveSync.Unavailable",
                "Synchronization is unavailable",
            ),
        }
    });
}
