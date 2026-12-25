//! Starts and reaches the windowed interface, a separate process that connects back
//! to the service. It runs under its own bus name, so a second start presents the
//! window that is already open.
//!
//! The GTK interface is part of the application. Other interfaces are Flatpak
//! extensions mounted under [`EXTENSIONS`]; the service starts one only when the
//! desktop session matches it and the extension implements [`INTERFACE_CONTRACT`],
//! and falls back to GTK when it does not take the interface name in time.
use crate::application::APP_ID;
use adw::{
    gtk::{gio, glib},
    prelude::*,
};
use std::{
    os::unix::process::CommandExt,
    path::{Path, PathBuf},
    process::{Child, Command},
    time::{Duration, Instant},
};

/// How long an action waits for a starting interface to own its name.
const START_WAIT: Duration = Duration::from_secs(15);

/// Mount point of the interface extensions (`com.rtosta.DriveSync.Extension.*`).
const EXTENSIONS: &str = "/app/ui";

/// Version of the contract between the service and its interfaces: the `Engine1`
/// methods they call and the `org.freedesktop.Application` actions they serve. An
/// extension states the version it implements in its `compat` file.
pub(crate) const INTERFACE_CONTRACT: u32 = 1;

/// Set on a GTK interface the service starts after another interface failed, so that
/// it does not hand over to that interface again.
const FALLBACK: &str = "DRIVESYNC_GTK_FALLBACK";

/// Tells an interface started by [`hand_over`] where the GTK interface is, so that it
/// can replace itself with GTK when it cannot load. Nothing else would fall back:
/// the service is not watching that start.
const GTK_INTERFACE: &str = "DRIVESYNC_GTK_INTERFACE";

/// Bus name and application id of the windowed interface.
pub(crate) fn name() -> String {
    format!("{APP_ID}.Gui")
}

/// Command-line option of the Devel profile that fixes the interface for testing.
pub(crate) const INTERFACE_OPTION: &str = "--interface=";

/// Interface fixed in the Devel profile; production always follows the desktop.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Choice {
    Automatic,
    Plasma,
    Gtk,
}

impl Choice {
    fn parse(value: &str) -> Option<Self> {
        match value.trim() {
            "auto" => Some(Self::Automatic),
            "plasma" => Some(Self::Plasma),
            "gtk" => Some(Self::Gtk),
            _ => None,
        }
    }
}

pub(crate) fn devel() -> bool {
    APP_ID.ends_with(".Devel")
}

/// Where the Devel profile keeps its fixed interface, inside its own sandbox.
fn choice_file() -> PathBuf {
    std::env::var_os(super::demo::PROFILE_CONFIG)
        .map_or_else(glib::user_config_dir, PathBuf::from)
        .join("drivesync")
        .join("interface")
}

fn choice() -> Choice {
    if !devel() {
        return Choice::Automatic;
    }
    std::fs::read_to_string(choice_file())
        .ok()
        .and_then(|text| Choice::parse(&text))
        .unwrap_or(Choice::Automatic)
}

/// Stores `--interface=plasma|gtk|auto` in the Devel profile and removes it from
/// `arguments`; the choice applies to every later window until changed. Production
/// leaves the option in place, where the interface rejects it as unknown.
pub(crate) fn take_choice(arguments: &mut Vec<String>) {
    if !devel() {
        return;
    }
    let Some(position) = arguments
        .iter()
        .position(|argument| argument.starts_with(INTERFACE_OPTION))
    else {
        return;
    };
    let value = arguments.remove(position);
    let value = &value[INTERFACE_OPTION.len()..];
    if Choice::parse(value).is_none() {
        eprintln!("Unknown interface {value:?}; use plasma, gtk or auto");
        return;
    }
    let file = choice_file();
    let saved = file
        .parent()
        .map_or(Ok(()), std::fs::create_dir_all)
        .and_then(|()| std::fs::write(&file, value));
    if let Err(error) = saved {
        eprintln!("Cannot save the interface choice: {error}");
    }
}

/// Whether `XDG_CURRENT_DESKTOP`, a colon-separated list, names KDE Plasma.
fn plasma_session(desktop: Option<&str>) -> bool {
    desktop.is_some_and(|value| {
        value
            .split(':')
            .any(|name| name.eq_ignore_ascii_case("KDE"))
    })
}

/// Whether an extension's `compat` file declares the contract this service serves.
fn compatible(declared: Option<&str>) -> bool {
    declared.and_then(|text| text.trim().parse::<u32>().ok()) == Some(INTERFACE_CONTRACT)
}

/// The Plasma interface executable when this session should use it.
fn plasma_interface(extensions: &Path, desktop: Option<&str>) -> Option<PathBuf> {
    plasma_chosen(choice(), extensions, desktop)
}

fn plasma_chosen(choice: Choice, extensions: &Path, desktop: Option<&str>) -> Option<PathBuf> {
    let wanted = match choice {
        Choice::Automatic => plasma_session(desktop),
        Choice::Plasma => true,
        Choice::Gtk => false,
    };
    if !wanted {
        return None;
    }
    // Flatpak mounts the extension com.rtosta.DriveSync.Extension.Plasma at /app/ui/Plasma.
    let root = extensions.join("Plasma");
    let executable = root.join("bin/drivesync-plasma");
    let declared = std::fs::read_to_string(root.join("compat")).ok();
    (compatible(declared.as_deref()) && executable.is_file()).then_some(executable)
}

fn spawn(mut command: Command) -> Option<Child> {
    let executable = PathBuf::from(command.get_program());
    match command.spawn() {
        Ok(child) => Some(child),
        Err(error) => {
            glib::g_warning!(
                "DriveSync",
                "Cannot start {}: {error}",
                executable.display()
            );
            None
        }
    }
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

/// Starts the GTK interface, part of this executable.
fn launch_default(arguments: &[String], token: Option<&str>) {
    let Ok(executable) = std::env::current_exe() else {
        glib::g_warning!("DriveSync", "Cannot locate the interface executable");
        return;
    };
    let mut command = Command::new(executable);
    command.args(arguments).env(FALLBACK, "1");
    pass_focus(&mut command, token);
    if let Some(child) = spawn(command) {
        release(child);
    }
}

/// A start of the executable that did not come from the service, such as
/// `flatpak run` or an `Exec` line, becomes the interface the service would choose.
/// Returns only when that interface is GTK or cannot be started.
pub(crate) fn hand_over(arguments: &[String]) {
    if std::env::var_os(FALLBACK).is_some() {
        return;
    }
    let desktop = std::env::var("XDG_CURRENT_DESKTOP").ok();
    if let Some(executable) = plasma_interface(Path::new(EXTENSIONS), desktop.as_deref()) {
        let mut command = Command::new(&executable);
        command.args(arguments);
        if let Ok(gtk) = std::env::current_exe() {
            command.env(GTK_INTERFACE, gtk);
        }
        let error = command.exec();
        glib::g_warning!(
            "DriveSync",
            "Cannot start {}: {error}; using the GTK interface",
            executable.display()
        );
    }
}

/// Presents the running interface, or starts the one for this desktop, with the return
/// addresses in `uris`. `token` is the activation token of the request behind the launch;
/// without it the desktop only announces that the window is ready.
pub(crate) fn launch(uris: &[String], token: Option<String>) {
    let uris = uris.to_vec();
    glib::spawn_future_local(async move {
        if !present(&uris, token.as_deref()).await {
            start(&uris, token.as_deref()).await;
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

/// Starts the interface for this desktop.
async fn start(arguments: &[String], token: Option<&str>) {
    let desktop = std::env::var("XDG_CURRENT_DESKTOP").ok();
    let Some(executable) = plasma_interface(Path::new(EXTENSIONS), desktop.as_deref()) else {
        launch_default(arguments, token);
        return;
    };
    let mut command = Command::new(executable);
    command.args(arguments);
    pass_focus(&mut command, token);
    let Some(child) = spawn(command) else {
        launch_default(arguments, token);
        return;
    };
    if !await_interface(child).await {
        glib::g_warning!(
            "DriveSync",
            "The Plasma interface did not start; using the GTK interface"
        );
        launch_default(arguments, token);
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

/// Waits until an alternative interface owns the interface name. Returns `false`
/// when it exits or misses the deadline; a late process is stopped so that two
/// interfaces never run together.
async fn await_interface(mut child: Child) -> bool {
    let connection = gio::bus_get_future(gio::BusType::Session).await.ok();
    let deadline = Instant::now() + START_WAIT;
    loop {
        if let Some(connection) = &connection {
            if running(connection).await {
                release(child);
                return true;
            }
        }
        match child.try_wait() {
            Ok(None) if Instant::now() < deadline => {
                glib::timeout_future(Duration::from_millis(100)).await;
            }
            Ok(None) => {
                let _ = child.kill();
                release(child);
                return false;
            }
            // A second launch hands its arguments to the running interface and exits.
            Ok(Some(_)) | Err(_) => {
                return match &connection {
                    Some(connection) => running(connection).await,
                    None => false,
                }
            }
        }
    }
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
    let parameters: Vec<glib::Variant> = parameter.into_iter().collect();
    let arguments = (action, parameters, platform_data(token.as_deref())).to_variant();
    let _ = call(&connection, "ActivateAction", &arguments).await;
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn plasma_is_recognized_in_composite_desktop_names() {
        assert!(plasma_session(Some("KDE")));
        assert!(plasma_session(Some("ubuntu:KDE")));
        assert!(!plasma_session(Some("GNOME")));
        assert!(!plasma_session(Some("ubuntu:GNOME")));
        assert!(!plasma_session(None));
    }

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
    fn only_the_served_contract_is_compatible() {
        assert!(compatible(Some("1\n")));
        assert!(!compatible(Some("2")));
        assert!(!compatible(Some("")));
        assert!(!compatible(None));
    }

    #[test]
    fn a_fixed_choice_overrides_the_desktop_but_still_needs_the_extension() {
        let extensions =
            std::env::temp_dir().join(format!("drivesync-choice-{}", std::process::id()));
        let root = extensions.join("Plasma");
        assert_eq!(
            plasma_chosen(Choice::Plasma, &extensions, Some("GNOME")),
            None
        );
        std::fs::create_dir_all(root.join("bin")).unwrap();
        std::fs::write(root.join("bin/drivesync-plasma"), "").unwrap();
        std::fs::write(root.join("compat"), "1").unwrap();
        assert!(plasma_chosen(Choice::Plasma, &extensions, Some("GNOME")).is_some());
        assert_eq!(plasma_chosen(Choice::Gtk, &extensions, Some("KDE")), None);
        assert!(plasma_chosen(Choice::Automatic, &extensions, Some("KDE")).is_some());
        std::fs::remove_dir_all(extensions).unwrap();
    }

    #[test]
    fn interface_choices_are_parsed_strictly() {
        assert_eq!(Choice::parse("plasma\n"), Some(Choice::Plasma));
        assert_eq!(Choice::parse("gtk"), Some(Choice::Gtk));
        assert_eq!(Choice::parse("auto"), Some(Choice::Automatic));
        assert_eq!(Choice::parse("qt"), None);
    }

    #[test]
    fn the_plasma_extension_is_chosen_only_when_present_compatible_and_in_plasma() {
        let extensions = std::env::temp_dir().join(format!("drivesync-ui-{}", std::process::id()));
        let root = extensions.join("Plasma");
        std::fs::create_dir_all(root.join("bin")).unwrap();
        assert_eq!(plasma_interface(&extensions, Some("KDE")), None);
        std::fs::write(root.join("bin/drivesync-plasma"), "").unwrap();
        assert_eq!(plasma_interface(&extensions, Some("KDE")), None);
        std::fs::write(root.join("compat"), "2").unwrap();
        assert_eq!(plasma_interface(&extensions, Some("KDE")), None);
        std::fs::write(root.join("compat"), "1").unwrap();
        assert_eq!(
            plasma_interface(&extensions, Some("KDE")),
            Some(root.join("bin/drivesync-plasma"))
        );
        assert_eq!(plasma_interface(&extensions, Some("GNOME")), None);
        std::fs::remove_dir_all(extensions).unwrap();
    }
}
