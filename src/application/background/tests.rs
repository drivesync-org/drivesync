//! Isolated native lifecycle fixtures; no account or filesystem engine access.
use super::*;
use std::time::Duration;
/// Closing the window with "keep running" ends this process; the service is not
/// involved. Runs only inside an explicitly selected desktop sandbox.
#[test]
#[ignore = "requires an isolated desktop sandbox"]
fn closing_the_window_ends_the_interface_process() {
    assert_eq!(
        std::env::var("DRIVESYNC_BACKGROUND_TEST").as_deref(),
        Ok("1")
    );
    let app = adw::Application::builder()
        .application_id("com.rtosta.DriveSync.CloseFixture")
        .flags(gio::ApplicationFlags::NON_UNIQUE)
        .build();
    let started = std::time::Instant::now();
    app.connect_startup(move |app| {
        let window = adw::ApplicationWindow::builder()
            .application(app)
            .title("DriveSync close test")
            .build();
        install(app, &window);
        window.present();
        let weak = window.downgrade();
        glib::timeout_add_local_once(Duration::from_millis(300), move || {
            if let Some(window) = weak.upgrade() {
                window.close();
            }
        });
        // Fails the test instead of hanging when closing does not end the process.
        let app = app.downgrade();
        glib::timeout_add_local_once(Duration::from_secs(10), move || {
            if let Some(app) = app.upgrade() {
                app.quit();
            }
        });
    });
    app.run_with_args::<&str>(&[]);
    assert!(
        started.elapsed() < Duration::from_secs(5),
        "closing the window must end the interface"
    );
}

/// Exercise the actual exported Open method on a private session bus, without OAuth.
#[test]
#[ignore = "requires an isolated GTK display and session bus"]
fn oauth_return_open_presents_existing_setup_and_preserves_file_routing() {
    adw::init().unwrap();
    let app = adw::Application::builder()
        .application_id("com.rtosta.DriveSync.ReturnFixture")
        .build();
    configure_application(&app);
    app.register(None::<&gio::Cancellable>).unwrap();
    let toasts = adw::ToastOverlay::new();
    let main = adw::ApplicationWindow::builder()
        .application(&app)
        .content(&toasts)
        .build();
    main.set_widget_name("drivesync-dashboard");
    let setup = adw::Window::builder()
        .application(&app)
        .transient_for(&main)
        .build();
    setup.set_widget_name("drivesync-account-setup");
    install(&app, &main);
    install_startup(&app, &main, &toasts);
    setup.present();
    let received = Rc::new(std::cell::RefCell::new(Vec::<String>::new()));
    let capture = received.clone();
    let files = gio::SimpleAction::new(
        "open-managed-files",
        Some(&Vec::<String>::static_variant_type()),
    );
    files.connect_activate(move |_, value| *capture.borrow_mut() = value.unwrap().get().unwrap());
    app.add_action(&files);
    let connection = app.dbus_connection().unwrap();
    let open = |uri: &str| {
        let parameters = (
            vec![uri.to_string()],
            std::collections::HashMap::<String, glib::Variant>::new(),
        )
            .to_variant();
        glib::MainContext::default()
            .block_on(connection.call_future(
                Some("com.rtosta.DriveSync.ReturnFixture"),
                "/com/rtosta/DriveSync/ReturnFixture",
                "org.freedesktop.Application",
                "Open",
                Some(&parameters),
                None,
                gio::DBusCallFlags::NONE,
                5000,
            ))
            .unwrap();
    };
    for uri in ["drivesync://return", "drivesync-devel://return"] {
        open(uri);
        assert!(setup.is_visible());
        assert!(
            !main.is_visible(),
            "return must not present the dashboard behind setup"
        );
        assert!(
            received.borrow().is_empty(),
            "return must not enter the file or OAuth paths"
        );
        assert_eq!(app.windows().len(), 2);
    }
    open("file:///tmp/synthetic.dsgdoc");
    assert_eq!(*received.borrow(), ["file:///tmp/synthetic.dsgdoc"]);
    setup.destroy();
    open("drivesync://return");
    assert!(
        main.is_visible(),
        "a hidden primary must reopen when setup no longer exists"
    );
    assert_eq!(app.windows().len(), 1);
    main.destroy();
}

/// Launched by an isolated session bus service to verify DesktopAppInfo activation.
#[test]
#[ignore = "requires an isolated desktop service launcher and session bus"]
fn oauth_return_service_fixture() {
    assert_eq!(
        std::env::var("DRIVESYNC_RETURN_SERVICE_TEST").as_deref(),
        Ok("1")
    );
    let output = std::path::PathBuf::from(std::env::var("XDG_DATA_HOME").unwrap());
    assert!(output
        .to_string_lossy()
        .starts_with("/tmp/drivesync-return-service-"));
    let app = adw::Application::builder()
        .application_id("com.rtosta.DriveSync.ReturnServiceFixture")
        .build();
    configure_application(&app);
    let completed = Rc::new(Cell::new(false));
    let seen = completed.clone();
    app.connect_startup(move |app| {
        let toasts = adw::ToastOverlay::new();
        let main = adw::ApplicationWindow::builder()
            .application(app)
            .content(&toasts)
            .build();
        let setup = adw::Window::builder()
            .application(app)
            .transient_for(&main)
            .build();
        setup.set_widget_name("drivesync-account-setup");
        install(app, &main);
        install_startup(app, &main, &toasts);
        setup.present();
        let output = output.clone();
        let seen = seen.clone();
        app.connect_activate(move |app| {
            assert!(setup.is_visible() && !main.is_visible());
            assert_eq!(app.windows().len(), 2);
            seen.set(true);
            std::fs::write(output.join("activated"), "existing-setup-presented").unwrap();
            app.quit();
        });
        let app = app.clone();
        glib::timeout_add_local_once(Duration::from_secs(3), move || {
            app.quit();
        });
    });
    app.run_with_args(&["return-service-fixture", "--gapplication-service"]);
    assert!(
        completed.get(),
        "desktop service never received return activation"
    );
}
