//! Starts and reaches the windowed interface, a separate process that connects back
//! to the service. It runs under its own bus name, so a second start presents the
//! window that is already open.
use crate::application::APP_ID;
use adw::{
    gtk::{gio, glib},
    prelude::*,
};
use std::time::{Duration, Instant};

/// How long an action waits for a starting interface to own its name.
const START_WAIT: Duration = Duration::from_secs(15);

/// Bus name and application id of the windowed interface.
pub(crate) fn name() -> String {
    format!("{APP_ID}.Gui")
}

/// Starts the interface with `arguments`; a running one receives them instead.
pub(crate) fn launch(arguments: &[String]) {
    let Ok(executable) = std::env::current_exe() else {
        glib::g_warning!("DriveSync", "Cannot locate the interface executable");
        return;
    };
    let started = std::process::Command::new(executable)
        .args(arguments)
        .spawn();
    match started {
        // The child is reaped in the background so it never lingers as a zombie.
        Ok(mut child) => {
            std::thread::spawn(move || child.wait());
        }
        Err(error) => glib::g_warning!("DriveSync", "Cannot start the interface: {error}"),
    }
}

/// Starts the service from the interface when the session bus cannot start it.
pub(crate) fn start_service() {
    let Ok(executable) = std::env::current_exe() else {
        return;
    };
    match std::process::Command::new(executable)
        .arg(super::SERVICE_ARGUMENT)
        .spawn()
    {
        Ok(mut child) => {
            std::thread::spawn(move || child.wait());
        }
        Err(error) => glib::g_warning!("DriveSync", "Cannot start the service: {error}"),
    }
}

/// Whether the interface is running.
pub(crate) async fn running(connection: &gio::DBusConnection) -> bool {
    connection
        .call_future(
            Some("org.freedesktop.DBus"),
            "/org/freedesktop/DBus",
            "org.freedesktop.DBus",
            "NameHasOwner",
            Some(&(name(),).to_variant()),
            Some(glib::VariantTy::new("(b)").expect("valid reply type")),
            gio::DBusCallFlags::NONE,
            -1,
        )
        .await
        .ok()
        .and_then(|reply| reply.get::<(bool,)>())
        .is_some_and(|(owned,)| owned)
}

/// Starts the interface when needed and activates one of its application actions.
pub(crate) async fn activate_action(action: &str, parameter: Option<glib::Variant>) {
    let Ok(connection) = gio::bus_get_future(gio::BusType::Session).await else {
        return;
    };
    if !running(&connection).await {
        launch(&[]);
        let deadline = Instant::now() + START_WAIT;
        while !running(&connection).await {
            if Instant::now() >= deadline {
                return;
            }
            glib::timeout_future(Duration::from_millis(100)).await;
        }
    }
    let path = format!("/{}", name().replace('.', "/"));
    let parameters: Vec<glib::Variant> = parameter.into_iter().collect();
    let arguments = (action, parameters, glib::VariantDict::new(None).end()).to_variant();
    let _ = connection
        .call_future(
            Some(&name()),
            &path,
            "org.gtk.Actions",
            "Activate",
            Some(&arguments),
            None,
            gio::DBusCallFlags::NONE,
            -1,
        )
        .await;
}
