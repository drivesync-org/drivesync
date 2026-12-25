//! D-Bus object registration, bus-name ownership and signal emission.
//!
//! Registration never replaces another owner and a bus failure never affects the
//! Engine or the GUI. The object serves only the in-memory snapshot maintained by
//! the publisher; property reads perform no I/O.
//!
//! Resources acquired during registration are guarded until the name is known to be
//! owned. The production connection is private to this adapter, so closing it releases
//! the name without a synchronous round trip to the bus server.
use super::contract::{
    Snapshot, API_VERSION, INDICATOR_INTERFACE, INTERFACE, INTERFACE_XML, OBJECT_PATH,
};
use adw::{
    gtk::{gio, glib},
    prelude::*,
};
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    rc::Rc,
    time::{Duration, Instant},
};

const DBUS: &str = "org.freedesktop.DBus";
const DBUS_PATH: &str = "/org/freedesktop/DBus";
const PROPERTIES: &str = "org.freedesktop.DBus.Properties";
const REQUEST_NAME: &str = "RequestName";
const RELEASE_NAME: &str = "ReleaseName";
const NAME_LOST: &str = "NameLost";
const PRIMARY_OWNER: u32 = 1;
const ALREADY_OWNER: u32 = 4;
const REQUEST_TIMEOUT_MS: i32 = 5_000;
const RELEASE_TIMEOUT_MS: i32 = 1_000;

#[cfg(test)]
thread_local! {
    static BEFORE_REQUEST: RefCell<Option<Box<dyn FnOnce()>>> = const { RefCell::new(None) };
}

#[cfg(test)]
pub(crate) fn set_before_request_hook(hook: Box<dyn FnOnce()>) {
    BEFORE_REQUEST.with(|slot| *slot.borrow_mut() = Some(hook));
}

#[cfg(test)]
fn run_before_request_hook() {
    BEFORE_REQUEST.with(|slot| {
        if let Some(hook) = slot.borrow_mut().take() {
            hook();
        }
    });
}

type Registration = Rc<RefCell<Vec<gio::RegistrationId>>>;

fn unregister(bus: &gio::DBusConnection, registrations: &Registration) {
    for registration in registrations.borrow_mut().drain(..) {
        let _ = bus.unregister_object(registration);
    }
}

/// One registered object and the bus name owned by this process.
pub(crate) struct DbusService {
    bus: gio::DBusConnection,
    registration: Registration,
    name: String,
    owned: Rc<Cell<bool>>,
    available: Rc<Cell<bool>>,
    name_lost: Option<gio::SignalSubscription>,
    dedicated: bool,
    transfers: super::transfers::Handle,
    deletions: super::deletions::Handle,
    snapshot_signal: Rc<CoalescedSignal>,
    transfers_signal: Rc<CoalescedSignal>,
}

/// Engine progress can change the snapshot hundreds of times per second. Property
/// reads always see the newest value; change signals are limited to one per interval,
/// and the last change in a burst is always sent.
const SIGNAL_INTERVAL: Duration = Duration::from_millis(250);

/// Builds a property value only when its signal is sent.
type PendingValue = Box<dyn FnOnce() -> glib::Variant>;

#[derive(Default)]
struct CoalescedSignal {
    last: Cell<Option<Instant>>,
    pending: RefCell<Option<PendingValue>>,
    timer: RefCell<Option<glib::SourceId>>,
}

impl CoalescedSignal {
    /// Emits at once after a quiet interval; within a burst only the newest value is
    /// sent, when the interval ends.
    fn emit(
        self: &Rc<Self>,
        target: SignalTarget,
        interface: &'static str,
        property: &'static str,
        value: PendingValue,
    ) -> Result<(), glib::Error> {
        let now = Instant::now();
        let elapsed = self.last.get().map(|last| now.duration_since(last));
        if self.timer.borrow().is_none() && elapsed.is_none_or(|elapsed| elapsed >= SIGNAL_INTERVAL)
        {
            self.last.set(Some(now));
            return target.emit(interface, property, value);
        }
        *self.pending.borrow_mut() = Some(value);
        if self.timer.borrow().is_some() {
            return Ok(());
        }
        let delay = SIGNAL_INTERVAL.saturating_sub(elapsed.unwrap_or_default());
        let weak = Rc::downgrade(self);
        let timer = glib::timeout_add_local_once(delay, move || {
            let Some(signal) = weak.upgrade() else {
                return;
            };
            signal.timer.borrow_mut().take();
            signal.last.set(Some(Instant::now()));
            let pending = signal.pending.borrow_mut().take();
            if let Some(value) = pending {
                if target.emit(interface, property, value).is_err() {
                    glib::g_debug!(
                        "DriveSync",
                        "Desktop integration could not publish a change"
                    );
                }
            }
        });
        *self.timer.borrow_mut() = Some(timer);
        Ok(())
    }
}

impl Drop for CoalescedSignal {
    fn drop(&mut self) {
        if let Some(timer) = self.timer.get_mut().take() {
            timer.remove();
        }
    }
}

#[derive(Clone)]
struct SignalTarget {
    bus: gio::DBusConnection,
    registration: Registration,
    owned: Rc<Cell<bool>>,
    available: Rc<Cell<bool>>,
}

impl SignalTarget {
    fn is_available(&self) -> bool {
        if self.bus.is_closed() {
            self.owned.set(false);
            self.available.set(false);
            return false;
        }
        self.owned.get() && self.available.get() && !self.registration.borrow().is_empty()
    }

    fn emit(
        &self,
        interface: &str,
        property: &str,
        value: impl FnOnce() -> glib::Variant,
    ) -> Result<(), glib::Error> {
        if !self.is_available() {
            return Ok(());
        }
        let changed = HashMap::from([(property.to_owned(), value())]);
        let invalidated: Vec<String> = Vec::new();
        let parameters = (interface, changed, invalidated).to_variant();
        let result = self.bus.emit_signal(
            None,
            OBJECT_PATH,
            PROPERTIES,
            "PropertiesChanged",
            Some(&parameters),
        );
        if result.is_err() {
            // A closed connection cannot serve the object any more. Invalidate without
            // attempting reconnection; a restart restores the interface.
            self.available.set(false);
        }
        result
    }
}

impl DbusService {
    /// Connects a private session-bus connection, exports the interface and requests
    /// the profile name.
    #[cfg(test)]
    pub(crate) async fn connect(
        snapshot: Rc<RefCell<Snapshot>>,
        name: String,
        reconcile: impl FnOnce(),
    ) -> Result<Self, glib::Error> {
        Self::connect_with(
            snapshot,
            super::files::empty(),
            Default::default(),
            Default::default(),
            name,
            reconcile,
        )
        .await
    }

    pub(crate) async fn connect_with(
        snapshot: Rc<RefCell<Snapshot>>,
        roots: super::files::Roots,
        transfers: super::transfers::Handle,
        deletions: super::deletions::Handle,
        name: String,
        reconcile: impl FnOnce(),
    ) -> Result<Self, glib::Error> {
        let address =
            gio::dbus_address_get_for_bus_sync(gio::BusType::Session, None::<&gio::Cancellable>)?;
        let bus = gio::DBusConnection::for_address_future(
            &address,
            gio::DBusConnectionFlags::AUTHENTICATION_CLIENT
                | gio::DBusConnectionFlags::MESSAGE_BUS_CONNECTION,
            None::<&gio::DBusAuthObserver>,
        )
        .await?;
        // No await separates reconciliation from registration. The registration
        // guard takes over before the next cancellation point (RequestName).
        reconcile();
        Self::register_on(bus, snapshot, roots, transfers, deletions, name, true).await
    }

    /// Exports the interface on an existing bus connection and requests the profile name.
    #[cfg(test)]
    pub(crate) async fn register(
        bus: gio::DBusConnection,
        snapshot: Rc<RefCell<Snapshot>>,
        name: String,
    ) -> Result<Self, glib::Error> {
        Self::register_on(
            bus,
            snapshot,
            super::files::empty(),
            Default::default(),
            Default::default(),
            name,
            false,
        )
        .await
    }

    async fn register_on(
        bus: gio::DBusConnection,
        snapshot: Rc<RefCell<Snapshot>>,
        roots: super::files::Roots,
        transfers: super::transfers::Handle,
        deletions: super::deletions::Handle,
        name: String,
        dedicated: bool,
    ) -> Result<Self, glib::Error> {
        let node = gio::DBusNodeInfo::for_xml(INTERFACE_XML)?;
        let interface = node.lookup_interface(INTERFACE).ok_or_else(|| {
            glib::Error::new(gio::IOErrorEnum::InvalidData, "missing desktop interface")
        })?;
        let current = snapshot.clone();
        let registration = Rc::new(RefCell::new(vec![bus
            .register_object(OBJECT_PATH, &interface)
            .property(move |_bus, _sender, _path, interface_name, property_name| {
                if interface_name != INTERFACE {
                    return false.to_variant();
                }
                match property_name {
                    "ApiVersion" => API_VERSION.to_variant(),
                    "Snapshot" => current.borrow().to_variant(),
                    _ => false.to_variant(),
                }
            })
            .build()?]));
        let indicator_registration = (|| {
            let interface = node.lookup_interface(INDICATOR_INTERFACE).ok_or_else(|| {
                glib::Error::new(gio::IOErrorEnum::InvalidData, "missing indicator interface")
            })?;
            let current = snapshot.clone();
            bus.register_object(OBJECT_PATH, &interface)
                .property(
                    move |_bus, _sender, _path, _interface, property| match property {
                        "ApiVersion" => API_VERSION.to_variant(),
                        "Presentation" => current.borrow().indicator_variant(),
                        _ => false.to_variant(),
                    },
                )
                .build()
        })();
        match indicator_registration {
            Ok(id) => registration.borrow_mut().push(id),
            Err(error) => {
                unregister(&bus, &registration);
                return Err(error);
            }
        }
        let transfers_registration = (|| {
            let interface = node
                .lookup_interface(super::transfers::INTERFACE)
                .ok_or_else(|| {
                    glib::Error::new(gio::IOErrorEnum::InvalidData, "missing transfers interface")
                })?;
            let current = transfers.clone();
            let targets = transfers.clone();
            bus.register_object(OBJECT_PATH, &interface)
                .property(
                    move |_bus, _sender, _path, _interface, property| match property {
                        "ApiVersion" => API_VERSION.to_variant(),
                        "Transfers" => current.borrow().to_variant(),
                        _ => false.to_variant(),
                    },
                )
                .method_call(
                    move |_bus, _sender, _path, _interface, method, parameters, invocation| {
                        if method == "Cancel" {
                            super::transfers::cancel(&parameters, &targets, invocation);
                        } else if method == "Present" {
                            let presenters = targets.borrow().presenters.clone();
                            presenters.present(&parameters, invocation);
                        } else {
                            invocation.return_dbus_error(
                                "org.freedesktop.DBus.Error.UnknownMethod",
                                "Unknown method",
                            );
                        }
                    },
                )
                .build()
        })();
        match transfers_registration {
            Ok(id) => registration.borrow_mut().push(id),
            Err(error) => {
                unregister(&bus, &registration);
                return Err(error);
            }
        }
        let deletions_registration = (|| {
            let interface = node
                .lookup_interface(super::deletions::INTERFACE)
                .ok_or_else(|| {
                    glib::Error::new(gio::IOErrorEnum::InvalidData, "missing deletions interface")
                })?;
            let current = deletions.clone();
            let reviews = deletions.clone();
            bus.register_object(OBJECT_PATH, &interface)
                .property(
                    move |_bus, _sender, _path, _interface, property| match property {
                        "ApiVersion" => API_VERSION.to_variant(),
                        "Reviews" => current.borrow().to_variant(),
                        _ => false.to_variant(),
                    },
                )
                .method_call(
                    move |_bus, _sender, _path, _interface, method, parameters, invocation| {
                        if method == "Answer" {
                            super::deletions::answer(&parameters, &reviews, invocation);
                        } else if method == "Present" {
                            let presenters = reviews.borrow().presenters.clone();
                            presenters.present(&parameters, invocation);
                        } else {
                            invocation.return_dbus_error(
                                "org.freedesktop.DBus.Error.UnknownMethod",
                                "Unknown method",
                            );
                        }
                    },
                )
                .build()
        })();
        match deletions_registration {
            Ok(id) => registration.borrow_mut().push(id),
            Err(error) => {
                unregister(&bus, &registration);
                return Err(error);
            }
        }
        let files_registration = (|| {
            let node = gio::DBusNodeInfo::for_xml(super::files::XML)?;
            let interface = node
                .lookup_interface(super::files::INTERFACE)
                .ok_or_else(|| {
                    glib::Error::new(gio::IOErrorEnum::InvalidData, "missing files interface")
                })?;
            bus.register_object(super::files::PATH, &interface)
                .method_call(
                    move |_bus, _sender, _path, _interface, method, parameters, invocation| {
                        if method == "GetSyncRoots" {
                            invocation.return_value(Some(&roots.borrow().paths.to_variant()));
                        } else if method == "GetRootStates" {
                            invocation.return_value(Some(&roots.borrow().states.to_variant()));
                        } else if method == "GetRootProviders" {
                            invocation.return_value(Some(&roots.borrow().providers.to_variant()));
                        } else if method == "OpenRoot" {
                            super::files::open_root(&parameters, &roots, invocation);
                        } else if method == "GetFileStates" {
                            super::file_states::file_states(&parameters, invocation);
                        } else {
                            invocation.return_dbus_error(
                                "org.freedesktop.DBus.Error.UnknownMethod",
                                "Unknown method",
                            );
                        }
                    },
                )
                .build()
        })();
        match files_registration {
            Ok(id) => registration.borrow_mut().push(id),
            Err(error) => {
                unregister(&bus, &registration);
                return Err(error);
            }
        }
        let owned = Rc::new(Cell::new(false));
        let available = Rc::new(Cell::new(false));

        // Subscribe before requesting the name so a loss immediately after acquisition
        // is never missed. The callback owns only the registration cell, not this service.
        let lost_registration = registration.clone();
        let lost_owned = owned.clone();
        let lost_available = available.clone();
        let lost_bus = bus.clone();
        let name_lost = bus.subscribe_to_signal(
            Some(DBUS),
            Some(DBUS),
            Some(NAME_LOST),
            Some(DBUS_PATH),
            Some(&name),
            gio::DBusSignalFlags::NONE,
            move |_signal| {
                lost_owned.set(false);
                lost_available.set(false);
                unregister(&lost_bus, &lost_registration);
                if dedicated {
                    // Closing the private connection also prevents access through
                    // its unique name once the well-known name is gone.
                    close_connection(&lost_bus);
                }
                glib::g_debug!("DriveSync", "Desktop integration lost its bus name");
            },
        );

        let mut guard = RegistrationGuard {
            bus: bus.clone(),
            name: name.clone(),
            registration: registration.clone(),
            owned: owned.clone(),
            available: available.clone(),
            name_lost: Some(name_lost),
            request_sent: false,
            may_own: false,
            dedicated,
            committed: false,
        };

        // If this future is cancelled after the request reaches the bus but before the
        // reply is processed, ownership is uncertain and the guard still releases the
        // name defensively. A definitive negative reply clears that uncertainty below.
        guard.request_sent = true;
        guard.may_own = true;
        #[cfg(test)]
        run_before_request_hook();
        let reply = bus
            .call_future(
                Some(DBUS),
                DBUS_PATH,
                DBUS,
                REQUEST_NAME,
                Some(&(name.as_str(), gio::BusNameOwnerFlags::DO_NOT_QUEUE.bits()).to_variant()),
                Some(glib::VariantTy::new("(u)").expect("valid D-Bus signature")),
                gio::DBusCallFlags::NONE,
                REQUEST_TIMEOUT_MS,
            )
            .await?;
        let code = reply.get::<(u32,)>().map_or(0, |(code,)| code);
        if code != PRIMARY_OWNER && code != ALREADY_OWNER {
            // The bus gave a definitive answer: this connection never became the
            // owner, so no release request should ever be sent for it.
            guard.may_own = false;
            return Err(glib::Error::new(
                gio::IOErrorEnum::Exists,
                "desktop bus name is owned by another process",
            ));
        }
        if registration.borrow().is_empty() {
            return Err(glib::Error::new(
                gio::IOErrorEnum::Failed,
                "desktop bus name was lost during registration",
            ));
        }

        owned.set(true);
        available.set(true);
        guard.committed = true;
        let name_lost = guard.name_lost.take();
        drop(guard);
        Ok(Self {
            bus,
            registration,
            name,
            owned,
            available,
            name_lost,
            dedicated,
            transfers,
            deletions,
            snapshot_signal: Rc::default(),
            transfers_signal: Rc::default(),
        })
    }

    fn target(&self) -> SignalTarget {
        SignalTarget {
            bus: self.bus.clone(),
            registration: self.registration.clone(),
            owned: self.owned.clone(),
            available: self.available.clone(),
        }
    }

    /// Emits the complete snapshot through the standard PropertiesChanged signal.
    pub(crate) fn emit(&self, snapshot: &Snapshot) -> Result<(), glib::Error> {
        self.target()
            .emit(INTERFACE, "Snapshot", || snapshot.to_variant())
    }

    /// Emits a snapshot change at once after a quiet interval; within a burst only
    /// the newest snapshot is sent when the interval ends.
    pub(crate) fn emit_coalesced(&self, snapshot: &Snapshot) -> Result<(), glib::Error> {
        let snapshot = snapshot.clone();
        self.snapshot_signal.emit(
            self.target(),
            INTERFACE,
            "Snapshot",
            Box::new(move || snapshot.to_variant()),
        )
    }

    /// Emits the newest transfers, coalesced like the snapshot.
    pub(super) fn emit_transfers(&self) -> Result<(), glib::Error> {
        let transfers = self.transfers.clone();
        self.transfers_signal.emit(
            self.target(),
            super::transfers::INTERFACE,
            "Transfers",
            Box::new(move || transfers.borrow().to_variant()),
        )
    }

    /// Emits the deletions waiting for the user.
    pub(super) fn emit_deletions(&self) -> Result<(), glib::Error> {
        self.target()
            .emit(super::deletions::INTERFACE, "Reviews", || {
                self.deletions.borrow().to_variant()
            })
    }

    /// Emits only the indicator presentation when its visible content changes.
    pub(crate) fn emit_indicator(&self, snapshot: &Snapshot) -> Result<(), glib::Error> {
        if !self.is_available() {
            return Ok(());
        }
        let changed = HashMap::from([("Presentation".to_owned(), snapshot.indicator_variant())]);
        let parameters = (INDICATOR_INTERFACE, changed, Vec::<String>::new()).to_variant();
        self.bus.emit_signal(
            None,
            OBJECT_PATH,
            PROPERTIES,
            "PropertiesChanged",
            Some(&parameters),
        )
    }

    pub(super) fn emit_roots(&self, parameters: &glib::Variant) {
        if self.is_available()
            && self
                .bus
                .emit_signal(
                    None,
                    super::files::PATH,
                    super::files::INTERFACE,
                    "SyncRootsChanged",
                    Some(parameters),
                )
                .is_err()
        {
            glib::g_debug!("DriveSync", "Could not publish synchronization roots");
        }
    }

    pub(super) fn emit_root_states(&self, parameters: &glib::Variant) {
        if self.is_available() {
            let _ = self.bus.emit_signal(
                None,
                super::files::PATH,
                super::files::INTERFACE,
                "RootStatesChanged",
                Some(parameters),
            );
        }
    }

    pub(super) fn emit_root_providers(&self, parameters: &glib::Variant) {
        if self.is_available() {
            let _ = self.bus.emit_signal(
                None,
                super::files::PATH,
                super::files::INTERFACE,
                "RootProvidersChanged",
                Some(parameters),
            );
        }
    }

    pub(super) fn emit_file_states(&self, parameters: &glib::Variant) {
        if self.is_available() {
            let _ = self.bus.emit_signal(
                None,
                super::files::PATH,
                super::files::INTERFACE,
                "FileStatesChanged",
                Some(parameters),
            );
        }
    }

    /// Whether this process currently owns the profile bus name and can serve it.
    #[cfg(test)]
    pub(crate) fn is_owned(&self) -> bool {
        self.is_available()
    }

    pub(super) fn is_available(&self) -> bool {
        self.target().is_available()
    }

    /// Releases the object, signal subscription and acquired name without blocking.
    ///
    /// The daemon path closes a private connection, which releases the well-known name
    /// at the bus server even if the GLib context stops before an asynchronous callback
    /// runs. Callers using a borrowed connection can await this method explicitly.
    #[cfg(test)]
    pub(crate) async fn shutdown(&mut self) {
        self.available.set(false);
        self.name_lost.take();
        unregister(&self.bus, &self.registration);
        if !self.owned.get() {
            return;
        }
        if self.dedicated {
            let _ = self.bus.close_future().await;
        } else {
            let released = self
                .bus
                .call_future(
                    Some(DBUS),
                    DBUS_PATH,
                    DBUS,
                    RELEASE_NAME,
                    Some(&(self.name.as_str(),).to_variant()),
                    Some(glib::VariantTy::new("(u)").expect("valid D-Bus signature")),
                    gio::DBusCallFlags::NONE,
                    RELEASE_TIMEOUT_MS,
                )
                .await;
            if released.is_err() {
                return;
            }
        }
        self.owned.set(false);
    }

    #[cfg(test)]
    pub(crate) fn unique_name(&self) -> Option<glib::GString> {
        self.bus.unique_name()
    }
}

impl Drop for DbusService {
    fn drop(&mut self) {
        self.available.set(false);
        self.name_lost.take();
        unregister(&self.bus, &self.registration);
        if !self.owned.replace(false) {
            return;
        }
        if self.dedicated {
            // Non-blocking request; the connection itself is released afterwards and
            // the bus server then drops every name owned by it.
            close_connection(&self.bus);
        } else {
            release_name(&self.bus, &self.name);
        }
    }
}

/// Owns resources acquired before the bus name is confirmed.
struct RegistrationGuard {
    bus: gio::DBusConnection,
    name: String,
    registration: Registration,
    owned: Rc<Cell<bool>>,
    available: Rc<Cell<bool>>,
    name_lost: Option<gio::SignalSubscription>,
    request_sent: bool,
    /// Whether this connection might currently hold the name, so the drop path must
    /// defensively release it. Cleared as soon as the bus gives a definitive refusal.
    may_own: bool,
    dedicated: bool,
    committed: bool,
}

impl Drop for RegistrationGuard {
    fn drop(&mut self) {
        if self.committed {
            return;
        }
        self.owned.set(false);
        self.available.set(false);
        self.name_lost.take();
        unregister(&self.bus, &self.registration);
        if !self.request_sent || !self.may_own {
            return;
        }
        if self.dedicated {
            close_connection(&self.bus);
        } else {
            release_name(&self.bus, &self.name);
        }
    }
}

/// Starts an asynchronous release without waiting for its reply.
fn release_name(bus: &gio::DBusConnection, name: &str) {
    let bus = bus.clone();
    let name = name.to_owned();
    let context = glib::MainContext::ref_thread_default();
    context.invoke(move || {
        bus.call(
            Some(DBUS),
            DBUS_PATH,
            DBUS,
            RELEASE_NAME,
            Some(&(name.as_str(),).to_variant()),
            Some(glib::VariantTy::new("(u)").expect("valid D-Bus signature")),
            gio::DBusCallFlags::NONE,
            RELEASE_TIMEOUT_MS,
            None::<&gio::Cancellable>,
            |_| {},
        );
    });
}

/// Requests a non-blocking close of a connection owned by this adapter.
fn close_connection(bus: &gio::DBusConnection) {
    let bus = bus.clone();
    let context = glib::MainContext::ref_thread_default();
    context.invoke(move || {
        bus.close(None::<&gio::Cancellable>, |_| {});
    });
}
