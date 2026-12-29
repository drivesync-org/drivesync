//! Desktop integration over the Engine's public synchronization views.
//!
//! The service is an adapter: it subscribes once to the global Engine view, projects
//! the latest immutable sample into the versioned D-Bus contract and publishes only
//! semantic changes. It never starts workers, requests audits or queries providers;
//! the only controls it forwards are the cancellation of a download the user requested
//! and the answer to deletions waiting for the user.
mod contract;
mod dbus;
mod deletions;
mod file_states;
mod files;
mod lifecycle;
pub(crate) use files::configured as configured_root;
mod metadata;
mod presenters;
mod projection;
mod publisher;
mod subscription;
mod transfers;
pub(crate) use contract::PanelStatus;
pub(crate) use metadata::refresh_accounts;
#[cfg(test)]
mod tests;

use adw::gtk::glib;
use contract::AccountMeta;
use dbus::DbusService;
use drivesync_engine::{sync_view::EngineView, Account, AccountId, DeletionRequest, Engine};
use publisher::SnapshotStore;
use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet},
    path::Path,
    rc::Rc,
    sync::Arc,
};

/// What panel indicators show: the overall status and the translated Home card text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Indicator {
    pub status: PanelStatus,
    pub title: String,
    pub description: String,
    /// Every account, in the order of the Home page.
    pub accounts: Vec<IndicatorAccount>,
}

/// One account of an indicator. The name follows the choice of sharing details.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct IndicatorAccount {
    pub id: String,
    pub name: String,
    pub status: PanelStatus,
    /// Translated status.
    pub title: String,
}

/// Receives the current indicator and then every change of it.
pub(crate) type IndicatorObserver = Rc<dyn Fn(&Indicator)>;

/// Shared application slot that keeps the service alive for the process lifetime.
pub(crate) type Slot = Rc<RefCell<Option<DesktopIntegration>>>;

type MetadataTask = Rc<RefCell<Option<glib::JoinHandle<()>>>>;

/// Process-local owner of the D-Bus subscription and its current snapshot.
pub(crate) struct DesktopIntegration {
    shared: Rc<RefCell<Shared>>,
    task: RefCell<Option<glib::JoinHandle<()>>>,
    metadata_task: MetadataTask,
}

struct Shared {
    store: SnapshotStore,
    roots: files::Roots,
    transfers: transfers::Handle,
    deletions: deletions::Handle,
    metadata: BTreeMap<AccountId, AccountMeta>,
    details_shared: bool,
    /// Whether file managers are told the provider of each root.
    service_logos: bool,
    /// Whether file managers show the state of each root on the folder itself.
    folder_status: bool,
    dbus: Option<DbusService>,
    view: Arc<EngineView>,
    /// Sequence assigned when a metadata request starts.
    metadata_request: u64,
    /// Highest sequence whose result was applied. Older results are discarded.
    metadata_applied: u64,
    /// Coalesces the adapter's own roster refreshes; explicit refreshes may overlap.
    metadata_in_flight: bool,
    /// Roster examined by the automatic refresh; reset only by a roster change.
    metadata_examined: Option<BTreeSet<AccountId>>,
    /// Set before teardown so late completions never publish again.
    stopped: bool,
    indicator_observer: Option<IndicatorObserver>,
}

/// Starts the service once per process and refreshes local account metadata afterwards.
pub(crate) fn attach(slot: &Slot, engine: &Engine, accounts: &[Account], application_id: &str) {
    if let Some(service) = slot.borrow().as_ref() {
        service.update_accounts(accounts);
        return;
    }
    let service = DesktopIntegration::start(engine.clone(), accounts, application_id);
    *slot.borrow_mut() = Some(service);
}

/// Lets a panel indicator in this process follow the Home status.
pub(crate) fn observe_indicator(slot: &Slot, observer: IndicatorObserver) {
    let Some(service) = slot.borrow().as_ref().map(|service| service.shared.clone()) else {
        return;
    };
    let indicator = service.borrow().indicator();
    observer(&indicator);
    service.borrow_mut().indicator_observer = Some(observer);
}

/// Applies the persisted privacy choice immediately to the published snapshot.
pub(crate) fn set_share_details(slot: &Slot, value: bool) {
    if let Some(service) = slot.borrow().as_ref() {
        service.set_share_details(value);
    }
}

/// Applies the persisted choice of showing the service's logo on synchronized folders.
pub(crate) fn set_service_logos(slot: &Slot, value: bool) {
    if let Some(service) = slot.borrow().as_ref() {
        let mut shared = service.shared.borrow_mut();
        shared.service_logos = value;
        shared.publish_roots();
    }
}

/// Applies the persisted choice of showing the state on synchronized folders.
pub(crate) fn set_folder_status(slot: &Slot, value: bool) {
    if let Some(service) = slot.borrow().as_ref() {
        let mut shared = service.shared.borrow_mut();
        shared.folder_status = value;
        shared.publish_roots();
    }
}

/// Publishes the deletions waiting for the user in each account.
pub(crate) fn publish_deletions(slot: &Slot, pending: Vec<(Account, Vec<DeletionRequest>)>) {
    if let Some(service) = slot.borrow().as_ref() {
        let shared = service.shared.borrow();
        let changed = shared.deletions.borrow_mut().update(pending);
        if changed {
            shared.emit_deletions();
        }
    }
}

/// Whether a surface outside DriveSync shows the published deletions.
pub(crate) fn presents_deletions(slot: &Slot) -> bool {
    slot.borrow().as_ref().is_some_and(|service| {
        let shared = service.shared.borrow();
        let presented = shared.available() && shared.deletions.borrow().presenters.any();
        presented
    })
}

/// Whether a surface outside DriveSync shows the published transfers.
pub(crate) fn presents_transfers(slot: &Slot) -> bool {
    slot.borrow().as_ref().is_some_and(|service| {
        let shared = service.shared.borrow();
        let presented = shared.available() && shared.transfers.borrow().presenters.any();
        presented
    })
}

/// Whether the download requested by opening `path` is among the published transfers.
pub(crate) fn lists_download(slot: &Slot, path: &Path) -> bool {
    slot.borrow()
        .as_ref()
        .is_some_and(|service| service.shared.borrow().transfers.borrow().lists(path))
}

/// Publishes why the download of `path` failed; false when its failure is not listed.
pub(crate) fn explain_failure(slot: &Slot, path: &Path, message: &str) -> bool {
    slot.borrow().as_ref().is_some_and(|service| {
        let shared = service.shared.borrow();
        let explained = shared.transfers.borrow_mut().explain(path, message);
        if explained {
            shared.emit_transfers();
        }
        explained
    })
}

impl Shared {
    fn available(&self) -> bool {
        self.dbus.as_ref().is_some_and(DbusService::is_available)
    }

    fn indicator(&self) -> Indicator {
        let content = self.store.current().content;
        let home = content.home_card;
        Indicator {
            status: PanelStatus::of(&home),
            title: home.title,
            description: home.description,
            accounts: content
                .account_cards
                .into_iter()
                .map(|card| IndicatorAccount {
                    status: PanelStatus::of(&card.status),
                    id: card.id,
                    name: card.name,
                    title: card.status.title,
                })
                .collect(),
        }
    }
}

impl DesktopIntegration {
    fn set_share_details(&self, value: bool) {
        let mut shared = self.shared.borrow_mut();
        if shared.details_shared == value {
            return;
        }
        shared.details_shared = value;
        shared.reproject();
    }
}
