//! Background synchronization service: the Engine without a toolkit.
//!
//! `drivesync --service` owns the application's bus name, opens the Engine, restores
//! saved scopes and runs the duties that continue with every window closed: desktop
//! integration, system conditions and saved performance settings. Interfaces reach the
//! Engine through [`engine_bus`]. GTK is linked but never initialized here, so no
//! renderer or GPU library is loaded.
pub(crate) mod engine_bus;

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

/// Argument selecting the service mode.
pub(crate) const SERVICE_ARGUMENT: &str = "--service";

/// Upper bound for waiting on in-flight operations when the service quits. An
/// operation still uncertain afterwards stays in Inventory for recovery.
const STOP_TIMEOUT: Duration = Duration::from_secs(30);

/// Resources owned while the service runs; dropped in order on shutdown.
#[derive(Default)]
struct Running {
    bus: Option<EngineBus>,
    desktop: desktop_integration::Slot,
    hold: Option<gio::ApplicationHoldGuard>,
}

/// Runs the service until asked to quit or its Engine cannot open.
pub(crate) fn run() -> glib::ExitCode {
    i18n::init();
    let app = gio::Application::builder().application_id(APP_ID).build();
    let running: Rc<RefCell<Running>> = Rc::default();
    let started = running.clone();
    app.connect_startup(move |app| {
        started.borrow_mut().hold = Some(app.hold());
        glib::spawn_future_local(start(app.clone(), started.clone()));
    });
    // A second `--service` reaches this one and ends; nothing to present.
    app.connect_activate(|_| {});
    let stopped = running.clone();
    app.connect_shutdown(move |_| {
        let mut running = stopped.borrow_mut();
        running.bus.take();
        running.desktop.borrow_mut().take();
    });
    app.run_with_args::<&str>(&[])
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
    let desktop = running.borrow().desktop.clone();
    desktop_integration::attach(&desktop, &engine, &accounts, APP_ID);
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
        match EngineBus::export(&connection, engine.clone(), quit) {
            Ok(bus) => running.borrow_mut().bus = Some(bus),
            Err(error) => glib::g_warning!("DriveSync", "Cannot export synchronization: {error}"),
        }
    }
    crate::services::configuration::restore_synchronization(
        &EngineClient::in_process(engine),
        &accounts,
    )
    .await;
}

/// Stops admission for every account and waits for current operations, bounded.
pub(crate) async fn stop(engine: &Engine) {
    let accounts: Vec<_> = engine
        .synchronization_view()
        .accounts
        .keys()
        .cloned()
        .collect();
    let stop = async {
        for account in accounts {
            if let Err(error) = engine.stop_synchronization(account).await {
                glib::g_warning!("DriveSync", "Cannot stop synchronization: {error:?}");
            }
        }
    };
    if glib::future_with_timeout(STOP_TIMEOUT, stop).await.is_err() {
        glib::g_warning!("DriveSync", "Synchronization did not stop in time");
    }
}
