//! Native Background portal transport shared by startup, close and preference
//! requests. Every request carries the stored startup choice, so closing a window
//! never silently changes the desktop registration. Requests are coalesced in flight.
const PORTAL: &str = "org.freedesktop.portal.Desktop";
const PATH: &str = "/org/freedesktop/portal/desktop";
const INTERFACE: &str = "org.freedesktop.portal.Background";
use adw::{
    gtk::{gio, glib},
    prelude::*,
};
use std::{cell::RefCell, collections::HashMap, rc::Rc, time::Duration};

use super::{Grant, Startup};
pub(super) fn options(token: &str, startup: Startup) -> HashMap<&str, glib::Variant> {
    let mut commandline = vec!["drivesync"];
    if startup.hidden {
        commandline.push("--background");
    }
    HashMap::from([
        ("handle_token", token.to_variant()),
        (
            "reason",
            "Start DriveSync at login and keep it running when its window is closed".to_variant(),
        ),
        ("autostart", startup.autostart.to_variant()),
        ("commandline", commandline.to_variant()),
        ("dbus-activatable", false.to_variant()),
    ])
}

/// Transport errors, cancellation and malformed responses fail closed. Background
/// permission does not imply that the desktop enabled automatic session startup.
pub(super) fn decode(value: &glib::Variant) -> Grant {
    let Some((0, values)) = value.get::<(u32, HashMap<String, glib::Variant>)>() else {
        return Grant::default();
    };
    let background = values.get("background").and_then(|v| v.get::<bool>()) == Some(true);
    Grant {
        background,
        autostart: background
            && values.get("autostart").and_then(|v| v.get::<bool>()) == Some(true),
    }
}

/// Requests permission and waits for the portal response, subscribing before
/// sending the request to avoid a fast-response race. Timeout closes the request.
pub(super) async fn request_portal(startup: Startup) -> Grant {
    let Ok(bus) = gio::bus_get_future(gio::BusType::Session).await else {
        return Grant::default();
    };
    let Some(sender) = bus.unique_name() else {
        return Grant::default();
    };
    let token = format!("drivesync{}", glib::monotonic_time());
    let handle = format!(
        "/org/freedesktop/portal/desktop/request/{}/{}",
        sender.trim_start_matches(':').replace('.', "_"),
        token
    );
    let response = Rc::new(RefCell::new(None));
    let received = response.clone();
    let _subscription = bus.subscribe_to_signal(
        Some(PORTAL),
        Some("org.freedesktop.portal.Request"),
        Some("Response"),
        Some(&handle),
        None,
        gio::DBusSignalFlags::NONE,
        move |signal| {
            *received.borrow_mut() = Some(decode(signal.parameters));
        },
    );
    let options = options(&token, startup);
    if bus
        .call_future(
            Some(PORTAL),
            PATH,
            INTERFACE,
            "RequestBackground",
            Some(&("", options).to_variant()),
            None,
            gio::DBusCallFlags::NONE,
            10_000,
        )
        .await
        .is_err()
    {
        return Grant::default();
    }
    for _ in 0..600 {
        if let Some(allowed) = *response.borrow() {
            return allowed;
        }
        glib::timeout_future(Duration::from_millis(100)).await;
    }
    let _ = bus
        .call_future(
            Some(PORTAL),
            &handle,
            "org.freedesktop.portal.Request",
            "Close",
            None,
            None,
            gio::DBusCallFlags::NONE,
            2_000,
        )
        .await;
    Grant::default()
}

pub(crate) fn publish_status() {
    glib::spawn_future_local(async move {
        let Ok(bus) = gio::bus_get_future(gio::BusType::Session).await else {
            return;
        };
        let message = "Manage connected accounts";
        let options = HashMap::from([("message", message.to_variant())]);
        let _ = bus
            .call_future(
                Some(PORTAL),
                PATH,
                INTERFACE,
                "SetStatus",
                Some(&(options,).to_variant()),
                None,
                gio::DBusCallFlags::NONE,
                2_000,
            )
            .await;
    });
}
