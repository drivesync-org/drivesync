//! Native application startup and shutdown, focused on account connections.
use super::{background, Context};
use crate::ui::{components::main_menu, dashboard::restoration};
use crate::{core::i18n, ui::preferences};
use adw::prelude::*;
use drivesync_engine::{CancelGoogleSignInRequest, EngineConfig};
/// Each installed profile has its own native application identity.
pub(crate) const APP_ID: &str = match option_env!("DRIVESYNC_APP_ID") {
    Some(id) => id,
    None => "com.rtosta.DriveSync.Devel",
};
pub(crate) fn config() -> EngineConfig {
    EngineConfig {
        data_directory: adw::gtk::glib::user_data_dir()
            .join("drivesync")
            .join("accounts"),
        application_id: APP_ID.into(),
        google_oauth_file: None,
    }
}
/// Whether the interface uses the Engine of a running `--service` instead of opening
/// its own. Experimental until the launcher starts the service by itself.
fn separate_engine() -> bool {
    std::env::var_os(crate::service::interface::SEPARATE_ENGINE).is_some()
}

/// How long the interface waits for a service that is still starting.
const SERVICE_WAIT: std::time::Duration = std::time::Duration::from_secs(15);

/// Launches the account interface. All disk/network engine operations are async.
pub(crate) fn run() -> adw::gtk::glib::ExitCode {
    i18n::init();
    // The service owns the application's bus name; a separate interface runs under
    // its own, so that starting it again presents the open window.
    let id = if separate_engine() {
        crate::service::interface::name()
    } else {
        APP_ID.to_owned()
    };
    let app = adw::Application::builder().application_id(id).build();
    background::configure_application(&app);
    app.connect_startup(|app| {
        super::diagnostics::measure_main_context();
        let navigation = adw::NavigationView::new();
        let toasts = adw::ToastOverlay::new();
        toasts.set_child(Some(&navigation));
        let context = Context::default();
        navigation.add(&restoration::build(
            config(),
            &context,
            &navigation,
            &toasts,
        ));
        let window = crate::ui::dashboard::window::build(app, &toasts);
        super::diagnostics::install(app, &window, &context);
        super::deletions::install(app, window.upcast_ref(), &context);
        super::problems::install(app, &context);
        let shutdown_context = context.clone();
        app.connect_shutdown(move |_| {
            if let (Some(engine), Some(id)) = (
                shutdown_context.engine.borrow().as_ref(),
                shutdown_context.pending.borrow_mut().take(),
            ) {
                engine.cancel_google_sign_in(CancelGoogleSignInRequest { connection_id: id });
            }
            shutdown_context.desktop.borrow_mut().take();
        });
        super::shutdown::install(app, &window, &context);
        background::install(app, &window);
        background::install_startup(app, &window, &toasts);
        super::activation::install(app, &context);
        main_menu::install(app, &window);
        preferences::install(app, &navigation, &toasts, &context);
    });
    app.run()
}

/// Restores completed synchronization scopes before presenting the saved accounts.
pub(crate) async fn restore_engine(
    config: drivesync_engine::EngineConfig,
    context: &Context,
) -> drivesync_engine::EngineResult<Vec<drivesync_engine::Account>> {
    while context.initializing.get() {
        adw::gtk::glib::timeout_future(std::time::Duration::from_millis(50)).await;
    }
    struct Initialization(std::rc::Rc<std::cell::Cell<bool>>);
    impl Drop for Initialization {
        fn drop(&mut self) {
            self.0.set(false);
        }
    }
    context.initializing.set(true);
    let _initialization = Initialization(context.initializing.clone());
    let current = context.engine.borrow().clone();
    let restore_scopes = current.is_none();
    let engine = match current {
        Some(engine) => engine,
        None if separate_engine() => connect_service().await?,
        None => {
            crate::client::EngineClient::in_process(drivesync_engine::Engine::open(config).await?)
        }
    };
    let result = engine
        .list_accounts(drivesync_engine::ListAccountsRequest { provider: None })
        .await?;
    if let Some(service) = engine.service_engine() {
        crate::services::desktop_integration::attach(
            &context.desktop,
            service,
            &result.accounts,
            APP_ID,
        );
    }
    // File activation can arrive after startup or while another activation is waiting.
    // Existing sessions and recovery tasks belong to startup, not to each file open.
    // Saved choices were validated when stored; a rejected set keeps Engine defaults.
    let _ = engine.set_performance(
        crate::services::preferences::Preferences::load()
            .performance
            .settings(),
    );
    if let Some(service) = engine.service_engine() {
        crate::services::system_conditions::install(service);
    }
    // A separate service restores its own scopes.
    if restore_scopes && engine.service_engine().is_some() {
        crate::services::configuration::restore_synchronization(&engine, &result.accounts).await;
    }
    *context.engine.borrow_mut() = Some(engine);
    Ok(result.accounts)
}

/// Connects to the service, waiting while it starts.
async fn connect_service() -> drivesync_engine::EngineResult<crate::client::EngineClient> {
    let deadline = std::time::Instant::now() + SERVICE_WAIT;
    loop {
        if let Some(client) = crate::client::EngineClient::connect(APP_ID).await {
            return Ok(client);
        }
        if std::time::Instant::now() >= deadline {
            return Err(crate::client::unavailable());
        }
        adw::gtk::glib::timeout_future(std::time::Duration::from_millis(250)).await;
    }
}
