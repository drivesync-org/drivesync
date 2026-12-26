//! Starts and reaches the windowed interface, a separate process that connects back
//! to the service. It runs under its own bus name, so a second start presents the
//! window that is already open.
use crate::application::APP_ID;
use adw::{
    gtk::{gio, glib},
    prelude::*,
};
use std::{
    process::{Child, Command},
    time::{Duration, Instant},
};

/// How long an action waits for a starting interface to own its name.
const START_WAIT: Duration = Duration::from_secs(15);

/// Version of the `Engine1` methods and of the `org.freedesktop.Application` actions
/// that an interface serves.
pub(crate) const INTERFACE_CONTRACT: u32 = 1;

/// Bus name and application id of the windowed interface.
pub(crate) fn name() -> String {
    format!("{APP_ID}.Gui")
}

/// Reaps `child` in the background so it never lingers as a zombie.
fn release(mut child: Child) {
    std::thread::spawn(move || child.wait());
}

/// Lets the window that `command` opens come to the front. The toolkits read the token of a
/// request from these variables.
fn pass_focus(command: &mut Command, token: Option<&str>) {
    for variable in ["XDG_ACTIVATION_TOKEN", "DESKTOP_STARTUP_ID"] {
        match token {
            Some(token) => command.env(variable, token),
            None => command.env_remove(variable),
        };
    }
}

/// Presents the running interface, or starts it, with the return
/// addresses in `uris`. `token` is the activation token of the request behind the launch;
/// without it the desktop only announces that the window is ready.
pub(crate) fn launch(uris: &[String], token: Option<String>) {
    let uris = uris.to_vec();
    glib::spawn_future_local(async move {
        if !present(&uris, token.as_deref()).await {
            start(&uris, token.as_deref());
        }
    });
}

/// Reaches the running interface directly: a second process would have to pass the token on,
/// which GTK does not do. Returns whether an interface took the request.
async fn present(uris: &[String], token: Option<&str>) -> bool {
    let Ok(connection) = gio::bus_get_future(gio::BusType::Session).await else {
        return false;
    };
    if !running(&connection).await {
        return false;
    }
    let data = platform_data(token);
    let (method, parameters) = if uris.is_empty() {
        ("Activate", glib::Variant::tuple_from_iter([data]))
    } else {
        (
            "Open",
            glib::Variant::tuple_from_iter([uris.to_variant(), data]),
        )
    };
    call(&connection, method, &parameters).await.is_ok()
}

/// Starts the interface, part of this executable.
fn start(arguments: &[String], token: Option<&str>) {
    let Ok(executable) = std::env::current_exe() else {
        glib::g_warning!("DriveSync", "Cannot locate the interface executable");
        return;
    };
    let mut command = Command::new(executable);
    command.args(arguments);
    pass_focus(&mut command, token);
    match command.spawn() {
        Ok(child) => release(child),
        Err(error) => glib::g_warning!("DriveSync", "Cannot start the interface: {error}"),
    }
}

/// Platform data of an `org.freedesktop.Application` call, as the desktop sends it.
fn platform_data(token: Option<&str>) -> glib::Variant {
    let data = glib::VariantDict::new(None);
    if let Some(token) = token {
        data.insert("activation-token", token);
    }
    data.end()
}

/// Calls a method of `org.freedesktop.Application` on the running interface.
async fn call(
    connection: &gio::DBusConnection,
    method: &str,
    parameters: &glib::Variant,
) -> Result<glib::Variant, glib::Error> {
    connection
        .call_future(
            Some(&name()),
            &format!("/{}", name().replace('.', "/")),
            "org.freedesktop.Application",
            method,
            Some(parameters),
            None,
            gio::DBusCallFlags::NONE,
            -1,
        )
        .await
}

/// Starts the service from the interface when the session bus cannot start it.
pub(crate) fn start_service() {
    let Ok(executable) = std::env::current_exe() else {
        return;
    };
    match Command::new(executable)
        .arg(super::SERVICE_ARGUMENT)
        .spawn()
    {
        Ok(child) => release(child),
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
/// `token` works once: a new window uses it when it opens, an open one with the action.
pub(crate) async fn activate_action(
    action: &str,
    parameter: Option<glib::Variant>,
    mut token: Option<String>,
) {
    let Ok(connection) = gio::bus_get_future(gio::BusType::Session).await else {
        return;
    };
    if !running(&connection).await {
        launch(&[], token.take());
        let deadline = Instant::now() + START_WAIT;
        while !running(&connection).await {
            if Instant::now() >= deadline {
                return;
            }
            glib::timeout_future(Duration::from_millis(100)).await;
        }
    }
    let arguments = action_arguments(action, parameter, token.as_deref());
    if let Err(error) = call(&connection, "ActivateAction", &arguments).await {
        glib::g_warning!("DriveSync", "The interface refused {action}: {error}");
    }
}

/// Arguments of `ActivateAction`. Converting a tuple would wrap the platform data in another
/// variant, which the interface refuses.
fn action_arguments(
    action: &str,
    parameter: Option<glib::Variant>,
    token: Option<&str>,
) -> glib::Variant {
    let parameters: Vec<glib::Variant> = parameter.into_iter().collect();
    glib::Variant::tuple_from_iter([
        action.to_variant(),
        parameters.to_variant(),
        platform_data(token),
    ])
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_launched_interface_receives_the_token_of_its_request() {
        let variables = |token| {
            let mut command = Command::new("true");
            pass_focus(&mut command, token);
            command
                .get_envs()
                .map(|(name, value)| (name.to_owned(), value.map(ToOwned::to_owned)))
                .collect::<Vec<_>>()
        };
        assert_eq!(
            variables(Some("token-1")),
            [
                ("DESKTOP_STARTUP_ID".into(), Some("token-1".into())),
                ("XDG_ACTIVATION_TOKEN".into(), Some("token-1".into())),
            ]
        );
        // A token the service itself was started with belongs to an older request.
        assert!(variables(None).iter().all(|(_, value)| value.is_none()));
    }

    #[test]
    fn an_action_has_the_signature_the_interface_accepts() {
        for (parameter, token) in [
            (None, None),
            (Some("account".to_variant()), Some("token-1")),
        ] {
            let arguments = action_arguments("show", parameter, token);
            assert_eq!(arguments.type_().as_str(), "(sava{sv})");
        }
    }
}
