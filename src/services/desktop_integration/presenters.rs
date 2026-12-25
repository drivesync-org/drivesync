//! Surfaces outside DriveSync that show what the service would otherwise notify.
//!
//! A surface declares itself with `Present(true)` and stays declared until it withdraws or
//! its process leaves the bus, so notifications return by themselves when it is gone.
use adw::gtk::{gio, glib};
use std::{cell::RefCell, collections::HashMap, rc::Rc};

/// Surfaces of one interface, by unique bus name.
#[derive(Clone, Default)]
pub(super) struct Presenters(Rc<RefCell<HashMap<String, Presenter>>>);

/// Watches one surface's unique bus name until dropped.
struct Presenter(Option<Box<dyn FnOnce()>>);

impl Drop for Presenter {
    fn drop(&mut self) {
        if let Some(unwatch) = self.0.take() {
            unwatch();
        }
    }
}

impl Presenters {
    pub(super) fn any(&self) -> bool {
        !self.0.borrow().is_empty()
    }

    /// Answers `Present`.
    pub(super) fn present(
        &self,
        parameters: &glib::Variant,
        invocation: gio::DBusMethodInvocation,
    ) {
        let (Some((active,)), Some(name)) = (parameters.get::<(bool,)>(), invocation.sender())
        else {
            invocation.return_dbus_error(
                "org.freedesktop.DBus.Error.InvalidArgs",
                "Expected a boolean",
            );
            return;
        };
        if active {
            self.follow(&invocation.connection(), &name);
        } else {
            self.forget(&name);
        }
        invocation.return_value(None);
    }

    fn follow(&self, bus: &gio::DBusConnection, name: &str) {
        if self.0.borrow().contains_key(name) {
            return;
        }
        let presenters = Rc::downgrade(&self.0);
        let watcher = gio::bus_watch_name_on_connection(
            bus,
            name,
            gio::BusNameWatcherFlags::NONE,
            |_, _, _| {},
            move |_, name| {
                if let Some(presenters) = presenters.upgrade() {
                    Self(presenters).forget(name);
                }
            },
        );
        self.0.borrow_mut().insert(
            name.to_owned(),
            Presenter(Some(Box::new(move || gio::bus_unwatch_name(watcher)))),
        );
    }

    fn forget(&self, name: &str) {
        // Unwatching happens after the map is released.
        let presenter = self.0.borrow_mut().remove(name);
        drop(presenter);
    }
}
