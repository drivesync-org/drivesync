//! Desktop integration over the Engine's public synchronization views.
//!
//! The service is an adapter: it subscribes once to the global Engine view, projects
//! the latest immutable sample into the versioned D-Bus contract and publishes only
//! semantic changes. It never starts workers, requests audits or queries providers;
//! the only control it forwards is the cancellation of a download the user requested.
mod contract;
mod dbus;
mod file_states;
mod files;
mod lifecycle;
pub(crate) use files::configured as configured_root;
mod metadata;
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
use drivesync_engine::{sync_view::EngineView, Account, AccountId, Engine};
use publisher::SnapshotStore;
use std::{
    cell::RefCell,
    collections::{BTreeMap, BTreeSet},
    rc::Rc,
    sync::Arc,
};

/// What panel indicators show: the overall status and the translated Home card text.
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) struct Indicator {
    pub status: PanelStatus,
    pub title: String,
    pub description: String,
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
    metadata: BTreeMap<AccountId, AccountMeta>,
    details_shared: bool,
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

impl Shared {
    fn indicator(&self) -> Indicator {
        let home = self.store.current().content.home_card;
        Indicator {
            status: PanelStatus::of(&home),
            title: home.title,
            description: home.description,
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
