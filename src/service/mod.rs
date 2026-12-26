//! Background synchronization service: the Engine without a toolkit.
//!
//! `drivesync --service` owns the application's bus name, opens the Engine, restores
//! saved scopes and runs the duties that continue with every window closed: desktop
//! integration, system conditions and saved performance settings. Interfaces reach the
//! Engine through [`engine_bus`]. GTK is linked but never initialized here, so no
//! renderer or GPU library is loaded.
mod demo;
pub(crate) mod engine_bus;
mod focus;
pub(crate) mod interface;
mod open;
mod other_profile;
mod tray;

use crate::{
    application::{config, APP_ID},
    client::EngineClient,
    core::i18n,
    services::desktop_integration,
};
use adw::{
    gtk::{gio, glib},
    prelude::*,
};
use drivesync_engine::{Engine, ListAccountsRequest};
use engine_bus::EngineBus;
use std::{cell::RefCell, rc::Rc, time::Duration};
use tokio::sync::watch;

/// Argument selecting the service mode.
pub(crate) const SERVICE_ARGUMENT: &str = "--service";

/// Upper bound for waiting on in-flight operations when the service quits. An
/// operation still uncertain afterwards stays in Inventory for recovery.
const STOP_TIMEOUT: Duration = Duration::from_secs(30);

/// Resources owned while the service runs; dropped in order on shutdown.
#[derive(Default)]
struct Running {
    engine: Option<Engine>,
    /// Files activated before the Engine opened.
    waiting: Vec<(gio::File, gio::AppLaunchContext)>,
    /// Whether every saved account was handed to the Engine.
    restored: watch::Sender<bool>,
    bus: Option<EngineBus>,
    demo: Option<demo::DemoBus>,
    desktop: desktop_integration::Slot,
    tray: Option<tray::Tray>,
    hold: Option<gio::ApplicationHoldGuard>,
}

pub(crate) use demo::{enter as enter_demo, requested as demo_requested};

/// Runs the service until asked to quit or its Engine cannot open.
pub(crate) fn run() -> glib::ExitCode {
    run_with(false)
}

/// Runs the demonstration of the Devel profile instead of the Engine and opens a
/// window; see [`demo`].
pub(crate) fn run_demo() -> glib::ExitCode {
    run_with(true)
}

fn run_with(demonstration: bool) -> glib::ExitCode {
    i18n::init();
    let app = focus::ServiceApplication::new(
        APP_ID,
        gio::ApplicationFlags::HANDLES_OPEN | gio::ApplicationFlags::HANDLES_COMMAND_LINE,
    )
    .upcast::<gio::Application>();
    // Options of other launches forwarded here, so they parse instead of failing.
    for (name, description) in [
        ("service", "Run the synchronization service"),
        ("background", "Start without presenting a window"),
    ] {
        app.add_main_option(
            name,
            glib::Char::from(0),
            glib::OptionFlags::NONE,
            glib::OptionArg::None,
            description,
            None,
        );
    }
    let running: Rc<RefCell<Running>> = Rc::default();
    let started = running.clone();
    app.connect_startup(move |app| {
        started.borrow_mut().hold = Some(app.hold());
        install_actions(app, &started);
        if demonstration {
            glib::spawn_future_local(start_demo(app.clone(), started.clone()));
        } else {
            glib::spawn_future_local(start(app.clone(), started.clone()));
        }
    });
    app.connect_activate(|app| interface::launch(&[], focus::token(app)));
    let opened = running.clone();
    app.connect_open(move |app, files, _| {
        for file in files {
            open_activated(app, &opened, file.clone());
        }
    });
    let commanded = running.clone();
    app.connect_command_line(move |app, command| {
        // This process's own start, or a launch that only asks for the service.
        let options = command.options_dict();
        if !command.is_remote() || options.contains("service") {
            return glib::ExitCode::SUCCESS;
        }
        let arguments: Vec<_> = command
            .arguments()
            .into_iter()
            .skip(1)
            .filter(|argument| argument.to_str().is_some_and(|text| !text.starts_with('-')))
            .map(|argument| command.create_file_for_arg(&argument))
            .collect();
        if arguments.is_empty() {
            if !options.contains("background") {
                app.activate();
            }
            return glib::ExitCode::SUCCESS;
        }
        for file in arguments {
            open_activated(app, &commanded, file);
        }
        glib::ExitCode::SUCCESS
    });
    let stopped = running.clone();
    app.connect_shutdown(move |_| {
        let mut running = stopped.borrow_mut();
        running.bus.take();
        running.demo.take();
        running.tray.take();
        running.desktop.borrow_mut().take();
    });
    app.run_with_args::<&str>(&[])
}

/// Opens a managed file here; anything else, such as a sign-in return address,
/// belongs to the interface.
fn open_activated(app: &gio::Application, running: &Rc<RefCell<Running>>, file: gio::File) {
    let uri = file.uri();
    if uri.starts_with("drivesync:") || uri.starts_with("drivesync-devel:") {
        interface::launch(&[uri.to_string()], focus::token(app));
        return;
    }
    let context = focus::context(app);
    let engine = running.borrow().engine.clone();
    match engine {
        Some(engine) => {
            let restored = running.borrow().restored.subscribe();
            let desktop = running.borrow().desktop.clone();
            glib::spawn_future_local(open::open(
                app.clone(),
                engine,
                desktop,
                file,
                context,
                restored,
            ));
        }
        None => running.borrow_mut().waiting.push((file, context)),
    }
}

/// Notification actions reach the service, which owns the application id; they are
/// carried out by the interface.
fn install_actions(app: &gio::Application, running: &Rc<RefCell<Running>>) {
    let show = gio::SimpleAction::new("show", None);
    let weak = app.downgrade();
    show.connect_activate(move |_, _| {
        let token = weak.upgrade().as_ref().and_then(focus::token);
        glib::spawn_future_local(interface::activate_action("show", None, token));
    });
    app.add_action(&show);
    for name in ["show-account", "show-problems"] {
        let page = gio::SimpleAction::new(name, Some(glib::VariantTy::STRING));
        let weak = app.downgrade();
        page.connect_activate(move |_, parameter| {
            let parameter = parameter.cloned();
            let token = weak.upgrade().as_ref().and_then(focus::token);
            glib::spawn_future_local(interface::activate_action(name, parameter, token));
        });
        app.add_action(&page);
    }
    // An open interface confirms and quits both processes; otherwise stop here.
    let quit = gio::SimpleAction::new("quit", None);
    let weak = app.downgrade();
    let running = running.clone();
    quit.connect_activate(move |_, _| {
        let Some(app) = weak.upgrade() else { return };
        let engine = running.borrow().engine.clone();
        glib::spawn_future_local(async move {
            let Ok(connection) = gio::bus_get_future(gio::BusType::Session).await else {
                return;
            };
            if interface::running(&connection).await {
                interface::activate_action("quit", None, None).await;
            } else {
                if let Some(engine) = engine {
                    stop(&engine).await;
                }
                app.quit();
            }
        });
    });
    app.add_action(&quit);
}

async fn start(app: gio::Application, running: Rc<RefCell<Running>>) {
    let engine = match Engine::open(config()).await {
        Ok(engine) => engine,
        Err(error) => {
            glib::g_warning!("DriveSync", "Cannot open synchronization: {error:?}");
            running.borrow_mut().hold.take();
            return;
        }
    };
    let accounts = match engine
        .list_accounts(ListAccountsRequest { provider: None })
        .await
    {
        Ok(result) => result.accounts,
        Err(error) => {
            glib::g_warning!("DriveSync", "Cannot list accounts: {error:?}");
            Vec::new()
        }
    };
    running.borrow_mut().engine = Some(engine.clone());
    let waiting = std::mem::take(&mut running.borrow_mut().waiting);
    for (file, context) in waiting {
        let restored = running.borrow().restored.subscribe();
        glib::spawn_future_local(open::open(
            app.clone(),
            engine.clone(),
            running.borrow().desktop.clone(),
            file,
            context,
            restored,
        ));
    }
    let desktop = running.borrow().desktop.clone();
    desktop_integration::attach(&desktop, &engine, &accounts, APP_ID);
    running.borrow_mut().tray = tray::install(&app, &desktop);
    // Saved choices were validated when stored; a rejected set keeps Engine defaults.
    let _ = engine.set_performance(
        crate::services::preferences::Preferences::load()
            .performance
            .settings(),
    );
    crate::services::system_conditions::install(&engine);
    // Export before restoring scopes so an interface can follow restoration.
    if let Some(connection) = app.dbus_connection() {
        let weak = app.downgrade();
        let stopping = engine.clone();
        let quit = Rc::new(move || {
            let Some(app) = weak.upgrade() else { return };
            let engine = stopping.clone();
            glib::spawn_future_local(async move {
                stop(&engine).await;
                app.quit();
            });
        });
        match EngineBus::export(&connection, engine.clone(), desktop.clone(), quit) {
            Ok(bus) => running.borrow_mut().bus = Some(bus),
            Err(error) => glib::g_warning!("DriveSync", "Cannot export synchronization: {error}"),
        }
    }
    let client = EngineClient::in_process(engine);
    glib::spawn_future_local(crate::application::problems::monitor(
        app.clone(),
        client.clone(),
    ));
    glib::spawn_future_local(crate::application::deletions::monitor(
        app.clone(),
        client.clone(),
        desktop.clone(),
    ));
    // Running without a window needs the Background permission; the request also
    // keeps the session startup registration in line with the stored choice.
    glib::spawn_future_local(async {
        if crate::services::background::request().await.background {
            crate::services::background::publish_status();
        }
    });
    crate::services::configuration::restore_synchronization(&client, &accounts).await;
    running.borrow().restored.send_replace(true);
}

async fn start_demo(app: gio::Application, running: Rc<RefCell<Running>>) {
    let Some(connection) = app.dbus_connection() else {
        running.borrow_mut().hold.take();
        return;
    };
    let weak = app.downgrade();
    let quit = Rc::new(move || {
        if let Some(app) = weak.upgrade() {
            app.quit();
        }
    });
    match demo::export(&connection, quit).await {
        Ok(bus) => {
            running.borrow_mut().demo = Some(bus);
            interface::launch(&[], None);
        }
        Err(error) => {
            glib::g_warning!("DriveSync", "Cannot export the demonstration: {error}");
            running.borrow_mut().hold.take();
        }
    }
}

/// Stops admission for every account and waits for current operations, bounded.
pub(crate) async fn stop(engine: &Engine) {
    let accounts: Vec<_> = engine
        .synchronization_view()
        .accounts
        .keys()
        .cloned()
        .collect();
    // Together, so that a long transfer leaves every other account its whole time to stop.
    let stops: Vec<_> = accounts
        .into_iter()
        .map(|account| {
            let engine = engine.clone();
            glib::spawn_future_local(async move {
                if let Err(error) = engine.stop_synchronization(account).await {
                    glib::g_warning!("DriveSync", "Cannot stop synchronization: {error:?}");
                }
            })
        })
        .collect();
    let stop = async {
        for pending in stops {
            let _ = pending.await;
        }
    };
    if glib::future_with_timeout(STOP_TIMEOUT, stop).await.is_err() {
        glib::g_warning!("DriveSync", "Synchronization did not stop in time");
    }
}
