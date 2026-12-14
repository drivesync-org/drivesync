//! Observes network and power conditions through standard desktop interfaces and
//! applies the resulting automatic pause to the Engine.
//!
//! Sources: GIO's network monitor (portal-backed in Flatpak) for metered networks,
//! UPower's `OnBattery` on the system bus, and the XDG power profile portal.
//! A source that is unavailable reports its condition as absent, never as present.
use crate::services::preferences::{Preferences, SystemConditions};
use adw::gtk::{gio, glib, prelude::*};
use drivesync_engine::Engine;
use std::cell::RefCell;

struct Monitor {
    engine: Engine,
    conditions: SystemConditions,
    // Kept alive for their property notifications.
    _network: gio::NetworkMonitor,
    _proxies: Vec<gio::DBusProxy>,
}

thread_local! {
    static MONITOR: RefCell<Option<Monitor>> = const { RefCell::new(None) };
}

/// Starts observing once per process; later calls only replace the Engine.
pub(crate) fn install(engine: &Engine) {
    let installed = MONITOR.with(|slot| {
        let mut slot = slot.borrow_mut();
        if let Some(monitor) = slot.as_mut() {
            monitor.engine = engine.clone();
            return true;
        }
        let network = gio::NetworkMonitor::default();
        network.connect_network_metered_notify(|network| {
            let metered = network.is_network_metered();
            update(|conditions| conditions.metered_network = metered);
        });
        *slot = Some(Monitor {
            engine: engine.clone(),
            conditions: SystemConditions {
                metered_network: network.is_network_metered(),
                ..Default::default()
            },
            _network: network,
            _proxies: Vec::new(),
        });
        false
    });
    if installed {
        refresh();
        return;
    }
    watch_property(
        gio::BusType::System,
        "org.freedesktop.UPower",
        "/org/freedesktop/UPower",
        "org.freedesktop.UPower",
        "OnBattery",
        |conditions, value| conditions.battery = value,
    );
    watch_property(
        gio::BusType::Session,
        "org.freedesktop.portal.Desktop",
        "/org/freedesktop/portal/desktop",
        "org.freedesktop.portal.PowerProfileMonitor",
        "power-saver-enabled",
        |conditions, value| conditions.power_saver = value,
    );
    refresh();
}

/// Reapplies the pause after a preference change.
pub(crate) fn refresh() {
    update(|_| {});
}

fn update(change: impl FnOnce(&mut SystemConditions)) {
    let applied = MONITOR.with(|slot| {
        let mut slot = slot.borrow_mut();
        let monitor = slot.as_mut()?;
        change(&mut monitor.conditions);
        Some((monitor.engine.clone(), monitor.conditions))
    });
    if let Some((engine, conditions)) = applied {
        engine.set_automatic_pause(Preferences::load().performance.automatic_pause(conditions));
    }
}

fn watch_property(
    bus: gio::BusType,
    name: &'static str,
    path: &'static str,
    interface: &'static str,
    property: &'static str,
    apply: fn(&mut SystemConditions, bool),
) {
    glib::spawn_future_local(async move {
        let Ok(proxy) = gio::DBusProxy::for_bus_future(
            bus,
            gio::DBusProxyFlags::DO_NOT_AUTO_START,
            None,
            name,
            path,
            interface,
        )
        .await
        else {
            return;
        };
        let read = move |proxy: &gio::DBusProxy| {
            let value = proxy
                .cached_property(property)
                .and_then(|value| value.get::<bool>())
                .unwrap_or(false);
            update(|conditions| apply(conditions, value));
        };
        read(&proxy);
        proxy.connect_local("g-properties-changed", false, move |values| {
            if let Some(proxy) = values
                .first()
                .and_then(|value| value.get::<gio::DBusProxy>().ok())
            {
                read(&proxy);
            }
            None
        });
        MONITOR.with(|slot| {
            if let Some(monitor) = slot.borrow_mut().as_mut() {
                monitor._proxies.push(proxy);
            }
        });
    });
}
