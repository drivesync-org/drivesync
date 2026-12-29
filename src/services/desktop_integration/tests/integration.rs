use super::*;

#[test]
fn privacy_changes_update_memory_without_a_bus() {
    let view = view_with_accounts(
        1,
        &["account-a"],
        Summary::Synchronizing,
        Convergence::Pending,
    );
    let mut shared = shared_with(view, metadata_with(&[("account-a", "Work")]), true);
    assert_eq!(
        shared.store.current().content.accounts[0].label.as_deref(),
        Some("Work")
    );

    shared.details_shared = false;
    shared.reproject();
    let snapshot = shared.store.current();
    assert!(!snapshot.content.details_shared);
    assert!(snapshot.content.accounts[0].label.is_none());

    // A delayed metadata completion must project with the current privacy choice.
    let token = shared.begin_metadata_probe().unwrap();
    shared.complete_metadata(token, Some(metadata_with(&[("account-a", "Work")])));
    let snapshot = shared.store.current();
    assert!(!snapshot.content.details_shared);
    assert!(snapshot.content.accounts[0].label.is_none());
}

#[test]
fn stale_metadata_results_are_discarded() {
    let view = view_with_accounts(
        1,
        &["account-a"],
        Summary::Synchronizing,
        Convergence::Pending,
    );
    let mut shared = shared_with(view, BTreeMap::new(), true);

    let older = shared.begin_metadata_probe().unwrap();
    let newer = shared.begin_metadata_probe().unwrap();
    shared.complete_metadata(newer, Some(metadata_with(&[("account-a", "New")])));
    shared.complete_metadata(older, Some(metadata_with(&[("account-a", "Old")])));

    assert_eq!(shared.metadata_applied, newer);
    assert_eq!(
        shared.store.current().content.accounts[0].label.as_deref(),
        Some("New")
    );
}

#[test]
fn roster_refreshes_are_coalesced_and_use_sequence_tokens() {
    let initial = view_with_accounts(0, &["account-b"], Summary::NotStarted, Convergence::Pending);
    let mut shared = shared_with(initial, BTreeMap::new(), false);
    let first = shared.begin_metadata_request().unwrap();
    assert!(shared.begin_metadata_request().is_none());

    let view = view_with_accounts(
        1,
        &["account-a", "account-b"],
        Summary::Synchronizing,
        Convergence::Checking,
    );
    assert!(shared.apply_view(view));

    // The in-flight response predates the new account, so one follow-up is required.
    assert!(
        shared.complete_metadata_request(first, Some(metadata_with(&[("account-b", "Personal")])))
    );
    let second = shared.begin_metadata_request().unwrap();
    assert!(second > first);
    assert!(!shared.complete_metadata_request(
        second,
        Some(metadata_with(&[
            ("account-a", "Work"),
            ("account-b", "Personal")
        ]))
    ));

    let snapshot = shared.store.current();
    assert_eq!(snapshot.content.accounts.len(), 2);
    assert_eq!(
        snapshot.content.accounts[0].provider.as_deref(),
        Some("google")
    );
    assert_eq!(snapshot.content.accounts[0].state, "syncing");
    assert_eq!(snapshot.content.accounts[0].convergence, "checking");
}

#[test]
fn functional_state_is_published_before_optional_metadata() {
    let mut initial = empty_view(Summary::NotStarted);
    initial.revision = 0;
    let mut shared = shared_with(Arc::new(initial), BTreeMap::new(), true);

    let view = view_with_accounts(
        1,
        &["account-a"],
        Summary::Synchronizing,
        Convergence::Checking,
    );
    assert!(shared.apply_view(view));

    let snapshot = shared.store.current();
    assert_eq!(snapshot.content.state, "syncing");
    assert_eq!(snapshot.content.accounts.len(), 1);
    assert!(snapshot.content.accounts[0].label.is_none());
    assert!(snapshot.content.accounts[0].provider.is_none());

    let token = shared.begin_metadata_request().unwrap();
    assert!(!shared.complete_metadata_request(token, Some(metadata_with(&[("account-a", "Work")]))));
    let snapshot = shared.store.current();
    assert_eq!(snapshot.content.accounts[0].label.as_deref(), Some("Work"));
    assert_eq!(
        snapshot.content.accounts[0].provider.as_deref(),
        Some("google")
    );
}

#[test]
fn removed_accounts_are_never_restored_by_pending_metadata() {
    let view = view_with_accounts(
        1,
        &["account-a", "account-b"],
        Summary::Synchronizing,
        Convergence::Pending,
    );
    let metadata = metadata_with(&[("account-a", "Work"), ("account-b", "Personal")]);
    let mut shared = shared_with(view, metadata, true);
    let token = shared.begin_metadata_request().unwrap();

    let view = view_with_accounts(
        2,
        &["account-a"],
        Summary::NeedsAttention,
        Convergence::CannotConfirm,
    );
    assert!(!shared.apply_view(view));
    let snapshot = shared.store.current();
    assert_eq!(snapshot.content.accounts.len(), 1);
    assert_eq!(snapshot.content.accounts[0].id, "account-a");
    assert_eq!(snapshot.content.accounts[0].convergence, "cannot-confirm");
    assert_eq!(snapshot.content.state, "attention");

    assert!(!shared.complete_metadata_request(
        token,
        Some(metadata_with(&[
            ("account-a", "Work"),
            ("account-b", "Personal")
        ]))
    ));
    assert!(!shared.metadata.contains_key(&AccountId("account-b".into())));
    let snapshot = shared.store.current();
    assert_eq!(snapshot.content.accounts.len(), 1);
    assert_eq!(snapshot.content.accounts[0].id, "account-a");
}

#[test]
fn older_engine_revisions_never_replace_newer_ones() {
    let newer = view_with_accounts(
        2,
        &["account-a"],
        Summary::Synchronized,
        Convergence::Confirmed,
    );
    let mut shared = shared_with(newer, BTreeMap::new(), false);
    let older = view_with_accounts(
        1,
        &["account-a"],
        Summary::Synchronizing,
        Convergence::Pending,
    );
    assert!(!shared.apply_view(older));
    assert_eq!(shared.view.revision, 2);
    let snapshot = shared.store.current();
    assert_eq!(snapshot.content.state, "synced");
    assert_eq!(snapshot.content.accounts[0].convergence, "confirmed");
}

#[test]
fn engine_updates_during_privacy_changes_stay_private() {
    let view = view_with_accounts(
        1,
        &["account-a"],
        Summary::Synchronizing,
        Convergence::Pending,
    );
    let mut shared = shared_with(view, metadata_with(&[("account-a", "Work")]), true);
    shared.details_shared = false;

    let view = view_with_accounts(2, &["account-a"], Summary::Checking, Convergence::Checking);
    assert!(!shared.apply_view(view));
    let snapshot = shared.store.current();
    assert_eq!(snapshot.content.state, "checking");
    assert!(!snapshot.content.details_shared);
    assert!(snapshot.content.accounts[0].label.is_none());
}

#[test]
#[ignore = "requires an isolated session bus"]
fn occupied_name_leaves_no_registration_behind() {
    let bus = gio::TestDBus::new(gio::TestDBusFlags::NONE);
    bus.up();
    let context = glib::MainContext::default();
    let _guard = context.acquire().unwrap();
    let address = bus.bus_address().expect("isolated bus address");
    let server = isolated_connection(&address);
    let client = isolated_connection(&address);
    let name = "com.rtosta.DriveSync.Test.Occupied.Desktop";
    let snapshot = std::rc::Rc::new(std::cell::RefCell::new(sample_snapshot()));

    let first = context
        .block_on(dbus::DbusService::register(
            server.clone(),
            snapshot.clone(),
            name.into(),
        ))
        .unwrap();
    assert!(first.is_owned());
    assert!(name_has_owner(&context, &client, name));

    let second_connection = isolated_connection(&address);
    let second = context.block_on(dbus::DbusService::register(
        second_connection.clone(),
        snapshot,
        name.into(),
    ));
    assert!(second.is_err());
    assert!(first.is_owned());
    assert!(name_has_owner(&context, &client, name));

    let unique = second_connection.unique_name().expect("unique name");
    assert!(property_get(&context, &second_connection, &unique, "ApiVersion").is_err());
    assert!(property_get(&context, &client, name, "ApiVersion").is_ok());

    let _ = server.close_sync(None::<&gio::Cancellable>);
    let _ = second_connection.close_sync(None::<&gio::Cancellable>);
    let _ = client.close_sync(None::<&gio::Cancellable>);
    drain(&context);
    bus.down();
}

#[test]
#[ignore = "requires an isolated session bus"]
fn losing_the_well_known_name_unregisters_the_object() {
    let bus = gio::TestDBus::new(gio::TestDBusFlags::NONE);
    bus.up();
    let context = glib::MainContext::default();
    let _guard = context.acquire().unwrap();
    let address = bus.bus_address().expect("isolated bus address");
    let server = isolated_connection(&address);
    let client = isolated_connection(&address);
    let name = "com.rtosta.DriveSync.Test.Lost.Desktop";
    let snapshot = std::rc::Rc::new(std::cell::RefCell::new(sample_snapshot()));

    let service = context
        .block_on(dbus::DbusService::register(
            server.clone(),
            snapshot,
            name.into(),
        ))
        .unwrap();
    assert!(service.is_owned());
    let unique = service.unique_name().expect("unique name").to_string();
    assert!(property_get(&context, &client, &unique, "ApiVersion").is_ok());

    let reply = context
        .block_on(server.call_future(
            Some(DBUS_SERVICE),
            DBUS_OBJECT,
            DBUS_SERVICE,
            "ReleaseName",
            Some(&(name,).to_variant()),
            Some(glib::VariantTy::new("(u)").expect("valid signature")),
            gio::DBusCallFlags::NONE,
            5_000,
        ))
        .unwrap();
    reply.get::<(u32,)>().unwrap();

    assert!(pump_until(&context, || !service.is_owned()));
    assert!(!name_has_owner(&context, &client, name));
    assert!(property_get(&context, &client, &unique, "ApiVersion").is_err());
    assert!(property_get(&context, &client, name, "ApiVersion").is_err());

    let _ = server.close_sync(None::<&gio::Cancellable>);
    let _ = client.close_sync(None::<&gio::Cancellable>);
    drain(&context);
    bus.down();
}

#[test]
#[ignore = "requires an isolated session bus"]
fn explicit_shutdown_is_idempotent_and_releases_the_name() {
    let bus = gio::TestDBus::new(gio::TestDBusFlags::NONE);
    bus.up();
    let context = glib::MainContext::default();
    let _guard = context.acquire().unwrap();
    let address = bus.bus_address().expect("isolated bus address");
    let server = isolated_connection(&address);
    let client = isolated_connection(&address);
    let name = "com.rtosta.DriveSync.Test.Shutdown.Desktop";
    let snapshot = std::rc::Rc::new(std::cell::RefCell::new(sample_snapshot()));

    let mut service = context
        .block_on(dbus::DbusService::register(
            server.clone(),
            snapshot,
            name.into(),
        ))
        .unwrap();
    let unique = service.unique_name().expect("unique name").to_string();
    assert!(name_has_owner(&context, &client, name));

    context.block_on(service.shutdown());
    assert!(!service.is_owned());
    assert!(!name_has_owner(&context, &client, name));
    assert!(property_get(&context, &client, &unique, "ApiVersion").is_err());

    context.block_on(service.shutdown());
    assert!(!service.is_owned());

    let _ = server.close_sync(None::<&gio::Cancellable>);
    let _ = client.close_sync(None::<&gio::Cancellable>);
    drain(&context);
    bus.down();
}

#[test]
#[ignore = "requires an isolated session bus"]
fn dropping_a_private_connection_releases_its_name_without_blocking() {
    let bus = gio::TestDBus::new(gio::TestDBusFlags::NONE);
    bus.up();
    let context = glib::MainContext::default();
    let _guard = context.acquire().unwrap();
    let address = bus.bus_address().expect("isolated bus address");
    let client = isolated_connection(&address);
    let name = "com.rtosta.DriveSync.Test.Private.Desktop";
    let snapshot = std::rc::Rc::new(std::cell::RefCell::new(sample_snapshot()));

    let service = context
        .block_on(dbus::DbusService::connect(snapshot, name.into(), || {}))
        .unwrap();
    assert!(name_has_owner(&context, &client, name));
    drop(service);
    assert!(pump_until(&context, || !name_has_owner(
        &context, &client, name
    )));

    let _ = client.close_sync(None::<&gio::Cancellable>);
    drain(&context);
    bus.down();
}

#[test]
#[ignore = "requires an isolated session bus"]
fn cancelling_registration_releases_the_object_and_name() {
    let bus = gio::TestDBus::new(gio::TestDBusFlags::NONE);
    bus.up();
    let context = glib::MainContext::default();
    let _guard = context.acquire().unwrap();
    let address = bus.bus_address().expect("isolated bus address");
    let server = isolated_connection(&address);
    let client = isolated_connection(&address);
    let name = "com.rtosta.DriveSync.Test.Cancelled.Desktop";
    let snapshot = std::rc::Rc::new(std::cell::RefCell::new(sample_snapshot()));
    let reached = std::rc::Rc::new(std::cell::Cell::new(false));
    let observed = reached.clone();
    dbus::set_before_request_hook(Box::new(move || observed.set(true)));

    let task = glib::spawn_future_local(dbus::DbusService::register(
        server.clone(),
        snapshot,
        name.into(),
    ));
    assert!(pump_until(&context, || reached.get()));
    task.abort();
    drop(task);

    assert!(pump_until(&context, || !name_has_owner(
        &context, &client, name
    )));
    let unique = server.unique_name().expect("unique name");
    assert!(property_get(&context, &server, &unique, "ApiVersion").is_err());

    let _ = server.close_sync(None::<&gio::Cancellable>);
    let _ = client.close_sync(None::<&gio::Cancellable>);
    drain(&context);
    bus.down();
}

#[test]
fn automatic_metadata_queries_stop_after_failure_empty_or_partial_response() {
    let context = glib::MainContext::new();
    for response in [
        None,
        Some(BTreeMap::new()),
        Some(metadata_with(&[("account-a", "Work")])),
    ] {
        let shared = missing_metadata_shared();
        let mut queries = 0;
        for revision in 2..102 {
            shared.borrow_mut().apply_view(view_with_accounts(
                revision,
                &["account-a", "account-b"],
                Summary::Synchronizing,
                Convergence::Pending,
            ));
            context.block_on(super::refresh_metadata(&shared, || {
                queries += 1;
                assert!(
                    queries <= 2,
                    "automatic refresh repeated without a roster event"
                );
                std::future::ready(response.clone())
            }));
        }
        assert_eq!(queries, 1);
        assert_eq!(shared.borrow().store.current().content.accounts.len(), 2);
        // An explicit request remains available even after the automatic attempt failed.
        let token = shared.borrow_mut().begin_metadata_probe().unwrap();
        queries += 1;
        shared.borrow_mut().complete_metadata(
            token,
            Some(metadata_with(&[
                ("account-a", "Work"),
                ("account-b", "Personal"),
            ])),
        );
        assert_eq!(queries, 2);
        assert!(!shared.borrow().needs_metadata());
    }
}

#[test]
fn roster_events_reenable_queries_but_each_task_is_bounded() {
    let context = glib::MainContext::new();
    let shared = missing_metadata_shared();
    let mut queries = 0;
    context.block_on(super::refresh_metadata(&shared, || {
        queries += 1;
        std::future::ready(None)
    }));
    assert_eq!(queries, 1);
    shared.borrow_mut().apply_view(view_with_accounts(
        2,
        &["account-a", "account-b", "account-c"],
        Summary::Synchronizing,
        Convergence::Pending,
    ));
    context.block_on(super::refresh_metadata(&shared, || {
        queries += 1;
        let ids = if queries == 2 {
            vec!["account-a", "account-d"]
        } else {
            vec!["account-a", "account-e"]
        };
        shared.borrow_mut().apply_view(view_with_accounts(
            queries,
            &ids,
            Summary::Synchronizing,
            Convergence::Pending,
        ));
        assert!(shared.borrow_mut().begin_metadata_request().is_none());
        std::future::ready(Some(metadata_with(&[("account-a", "Work")])))
    }));
    assert_eq!(queries, 3); // One failed task plus one task with a single complement.
    context.block_on(super::refresh_metadata(&shared, || {
        queries += 1;
        std::future::ready(None)
    }));
    assert_eq!(queries, 3);
    assert!(!shared
        .borrow()
        .metadata
        .contains_key(&AccountId("account-b".into())));
}

#[test]
fn failure_during_roster_change_stops_and_shutdown_discards_completion() {
    let context = glib::MainContext::new();
    for stopped in [false, true] {
        let shared = missing_metadata_shared();
        let mut queries = 0;
        context.block_on(super::refresh_metadata(&shared, || {
            queries += 1;
            shared.borrow_mut().apply_view(view_with_accounts(
                2,
                &["account-c"],
                Summary::Synchronizing,
                Convergence::Pending,
            ));
            shared.borrow_mut().stopped = stopped;
            std::future::ready(if stopped {
                Some(metadata_with(&[("account-c", "Late")]))
            } else {
                None
            })
        }));
        assert_eq!(queries, 1);
        assert!(shared.borrow().metadata.is_empty());
        assert!(shared.borrow_mut().begin_metadata_request().is_none());
    }
}

#[test]
#[ignore = "requires an isolated session bus"]
fn startup_reconciles_before_export_and_after_name_acquisition() {
    let bus = gio::TestDBus::new(gio::TestDBusFlags::NONE);
    bus.up();
    let context = glib::MainContext::default();
    let _guard = context.acquire().unwrap();
    let client = isolated_connection(&bus.bus_address().unwrap());
    let shared = missing_metadata_shared();
    let snapshot = shared.borrow().store.handle();
    let latest = std::rc::Rc::new(std::cell::RefCell::new(shared.borrow().view.clone()));
    let connecting = latest.clone();
    glib::idle_add_local_once(move || {
        *connecting.borrow_mut() =
            view_with_accounts(2, &["account-c"], Summary::Waiting, Convergence::Pending);
    });
    let observed = shared.clone();
    let changed = latest.clone();
    dbus::set_before_request_hook(Box::new(move || {
        // The view changed while connecting and must already be projected at export.
        assert_eq!(observed.borrow().view.revision, 2);
        assert_eq!(
            observed.borrow().store.current().content.accounts[0].id,
            "account-c"
        );
        // Run after RequestName first yields, ahead of dispatch of its reply.
        glib::idle_add_local_full(glib::Priority::HIGH, move || {
            *changed.borrow_mut() = view_with_accounts(
                3,
                &["account-d"],
                Summary::Synchronizing,
                Convergence::Pending,
            );
            observed.borrow_mut().details_shared = false;
            observed.borrow_mut().reproject();
            glib::ControlFlow::Break
        });
    }));
    let name = "com.rtosta.DriveSync.Test.Reconciled.Desktop";
    let mut reads = 0;
    context
        .block_on(super::initialize(&shared, snapshot, name.into(), || {
            reads += 1;
            latest.borrow().clone()
        }))
        .unwrap();
    assert_eq!(reads, 2);
    assert_eq!(shared.borrow().view.revision, 3);
    let reply = property_get(&context, &client, name, "Snapshot").unwrap();
    let actual = reply.child_value(0).as_variant().unwrap();
    let actual = actual.get::<HashMap<String, glib::Variant>>().unwrap();
    assert_eq!(
        actual["revision"].get::<u64>().unwrap(),
        shared.borrow().store.current().revision
    );
    assert_eq!(actual["details_shared"].get::<bool>(), Some(false));
    let accounts = actual["accounts"]
        .get::<Vec<HashMap<String, glib::Variant>>>()
        .unwrap();
    assert_eq!(
        accounts[0]["id"].get::<String>().as_deref(),
        Some("account-d")
    );
    assert!(!shared.borrow().store.current().content.details_shared);
    let revision = shared.borrow().store.current().revision;
    assert!(!shared.borrow_mut().apply_view(view_with_accounts(
        2,
        &["old"],
        Summary::Waiting,
        Convergence::Pending
    )));
    assert_eq!(shared.borrow().store.current().revision, revision);
    drop(shared.borrow_mut().dbus.take());
    let _ = client.close_sync(None::<&gio::Cancellable>);
    drain(&context);
    bus.down();
}

#[test]
fn no_progress_during_roster_change_does_not_retry() {
    let context = glib::MainContext::new();
    let shared = missing_metadata_shared();
    let mut queries = 0;
    context.block_on(super::refresh_metadata(&shared, || {
        queries += 1;
        shared.borrow_mut().apply_view(view_with_accounts(
            2,
            &["account-c"],
            Summary::Waiting,
            Convergence::Pending,
        ));
        std::future::ready(Some(BTreeMap::new()))
    }));
    assert_eq!(queries, 1);
    assert!(shared.borrow_mut().begin_metadata_request().is_none());
}

#[test]
fn dropping_adapter_aborts_pending_metadata_query() {
    let context = glib::MainContext::new();
    context
        .with_thread_default(|| {
            let shared = missing_metadata_shared();
            let queries = std::rc::Rc::new(std::cell::Cell::new(0));
            let observed = queries.clone();
            let pending = shared.clone();
            let task = glib::spawn_future_local(async move {
                super::refresh_metadata(&pending, || {
                    observed.set(observed.get() + 1);
                    std::future::pending()
                })
                .await;
            });
            let service = super::DesktopIntegration {
                shared: shared.clone(),
                task: std::cell::RefCell::new(None),
                metadata_task: std::rc::Rc::new(std::cell::RefCell::new(Some(task))),
            };
            assert!(pump_until(&context, || queries.get() == 1));
            let weak = std::rc::Rc::downgrade(&shared);
            drop(service);
            assert!(shared.borrow().stopped);
            drop(shared);
            assert!(pump_until(&context, || weak.upgrade().is_none()));
            assert_eq!(queries.get(), 1);
        })
        .unwrap();
}

#[test]
#[ignore = "requires an isolated session bus"]
fn cancelling_private_startup_releases_resources() {
    let bus = gio::TestDBus::new(gio::TestDBusFlags::NONE);
    bus.up();
    let context = glib::MainContext::default();
    let _guard = context.acquire().unwrap();
    let client = isolated_connection(&bus.bus_address().unwrap());
    let name = "com.rtosta.DriveSync.Test.PrivateCancelled.Desktop";
    let shared = missing_metadata_shared();
    let snapshot = shared.borrow().store.handle();
    let reached = std::rc::Rc::new(std::cell::Cell::new(false));
    let observed = reached.clone();
    dbus::set_before_request_hook(Box::new(move || observed.set(true)));
    let pending = shared.clone();
    let view = shared.borrow().view.clone();
    let task = glib::spawn_future_local(async move {
        super::initialize(&pending, snapshot, name.into(), || view.clone()).await
    });
    assert!(pump_until(&context, || reached.get()));
    task.abort();
    drop(task);
    assert!(pump_until(&context, || std::rc::Rc::strong_count(&shared) == 1));
    assert!(shared.borrow().dbus.is_none());
    assert!(pump_until(&context, || !name_has_owner(
        &context, &client, name
    )));
    let _ = client.close_sync(None::<&gio::Cancellable>);
    drain(&context);
    bus.down();
}

#[test]
#[ignore = "requires an isolated session bus"]
fn serves_properties_and_publishes_changes_on_an_isolated_bus() {
    let bus = gio::TestDBus::new(gio::TestDBusFlags::NONE);
    bus.up();
    let context = glib::MainContext::default();
    let _guard = context.acquire().unwrap();
    let name = "com.rtosta.DriveSync.Test.Desktop";
    let snapshot = std::rc::Rc::new(std::cell::RefCell::new(sample_snapshot()));
    let shared_snapshot = snapshot.clone();
    let address = bus.bus_address().expect("isolated bus address");
    let flags = gio::DBusConnectionFlags::AUTHENTICATION_CLIENT
        | gio::DBusConnectionFlags::MESSAGE_BUS_CONNECTION;
    let server = gio::DBusConnection::for_address_sync(
        &address,
        flags,
        None::<&gio::DBusAuthObserver>,
        None::<&gio::Cancellable>,
    )
    .unwrap();
    let client = gio::DBusConnection::for_address_sync(
        &address,
        flags,
        None::<&gio::DBusAuthObserver>,
        None::<&gio::Cancellable>,
    )
    .unwrap();
    let service = context
        .block_on(dbus::DbusService::register(
            server.clone(),
            snapshot,
            name.into(),
        ))
        .unwrap();
    assert!(service.is_owned());

    let reply = context
        .block_on(client.call_future(
            Some(name),
            contract_impl::OBJECT_PATH,
            "org.freedesktop.DBus.Properties",
            "Get",
            Some(&(contract_impl::INTERFACE, "ApiVersion").to_variant()),
            Some(glib::VariantTy::new("(v)").expect("valid signature")),
            gio::DBusCallFlags::NONE,
            5_000,
        ))
        .unwrap();
    let (version,) = reply.get::<(glib::Variant,)>().unwrap();
    assert_eq!(version.get::<u32>(), Some(0));

    let reply = context
        .block_on(client.call_future(
            Some(name),
            contract_impl::OBJECT_PATH,
            "org.freedesktop.DBus.Properties",
            "GetAll",
            Some(&(contract_impl::INTERFACE,).to_variant()),
            Some(glib::VariantTy::new("(a{sv})").expect("valid signature")),
            gio::DBusCallFlags::NONE,
            5_000,
        ))
        .unwrap();
    let (properties,) = reply.get::<(HashMap<String, glib::Variant>,)>().unwrap();
    assert_eq!(properties["ApiVersion"].get::<u32>(), Some(0));
    assert_eq!(properties["Snapshot"].type_().as_str(), "a{sv}");

    let reply = context
        .block_on(client.call_future(
            Some(name),
            contract_impl::OBJECT_PATH,
            "org.freedesktop.DBus.Properties",
            "GetAll",
            Some(&(contract_impl::INDICATOR_INTERFACE,).to_variant()),
            Some(glib::VariantTy::new("(a{sv})").unwrap()),
            gio::DBusCallFlags::NONE,
            5_000,
        ))
        .unwrap();
    let (indicator,) = reply.get::<(HashMap<String, glib::Variant>,)>().unwrap();
    let presentation = indicator["Presentation"]
        .get::<HashMap<String, glib::Variant>>()
        .unwrap();
    assert!(presentation.contains_key("home_card"));
    assert!(presentation.contains_key("account_cards"));
    assert!(!presentation.contains_key("accounts"));

    let reply = context
        .block_on(client.call_future(
            Some(name),
            contract_impl::OBJECT_PATH,
            "org.freedesktop.DBus.Introspectable",
            "Introspect",
            None,
            Some(glib::VariantTy::new("(s)").expect("valid signature")),
            gio::DBusCallFlags::NONE,
            5_000,
        ))
        .unwrap();
    let (xml,) = reply.get::<(String,)>().unwrap();
    assert!(xml.contains(contract_impl::INTERFACE));
    assert!(xml.contains("ApiVersion"));
    assert!(xml.contains("Snapshot"));

    let received = std::rc::Rc::new(std::cell::Cell::new(false));
    let observed = received.clone();
    let subscription = client.subscribe_to_signal(
        None,
        Some("org.freedesktop.DBus.Properties"),
        Some("PropertiesChanged"),
        Some(contract_impl::OBJECT_PATH),
        None,
        gio::DBusSignalFlags::NONE,
        move |signal| {
            let Some((interface, changed, _invalidated)) =
                signal
                    .parameters
                    .get::<(String, HashMap<String, glib::Variant>, Vec<String>)>()
            else {
                return;
            };
            if interface != contract_impl::INTERFACE {
                return;
            }
            let Some(value) = changed.get("Snapshot") else {
                return;
            };
            let Some(dict) = value.get::<HashMap<String, glib::Variant>>() else {
                return;
            };
            if dict.get("revision").and_then(|value| value.get::<u64>()) == Some(4) {
                observed.set(true);
            }
        },
    );
    // Let the bus install the match rule before emitting.
    context.block_on(glib::timeout_future(std::time::Duration::from_millis(100)));
    let mut changed = sample_snapshot();
    changed.revision = 4;
    changed.content.state = "synced".into();
    *shared_snapshot.borrow_mut() = changed.clone();
    service.emit(&changed).unwrap();
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    while !received.get() && std::time::Instant::now() < deadline {
        context.iteration(false);
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    assert!(received.get(), "PropertiesChanged was not observed");
    drop(subscription);

    // A burst publishes its first change at once and then only the newest one.
    let revisions = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let observed = revisions.clone();
    let subscription = client.subscribe_to_signal(
        None,
        Some("org.freedesktop.DBus.Properties"),
        Some("PropertiesChanged"),
        Some(contract_impl::OBJECT_PATH),
        None,
        gio::DBusSignalFlags::NONE,
        move |signal| {
            let revision = signal
                .parameters
                .get::<(String, HashMap<String, glib::Variant>, Vec<String>)>()
                .filter(|(interface, _, _)| interface == contract_impl::INTERFACE)
                .and_then(|(_, changed, _)| changed.get("Snapshot").cloned())
                .and_then(|value| value.get::<HashMap<String, glib::Variant>>())
                .and_then(|dict| dict.get("revision").and_then(|value| value.get::<u64>()));
            if let Some(revision) = revision {
                observed.borrow_mut().push(revision);
            }
        },
    );
    context.block_on(glib::timeout_future(std::time::Duration::from_millis(100)));
    for revision in 5..=24 {
        let mut burst = sample_snapshot();
        burst.revision = revision;
        service.emit_coalesced(&burst).unwrap();
    }
    let deadline = std::time::Instant::now() + std::time::Duration::from_secs(2);
    while revisions.borrow().last() != Some(&24) && std::time::Instant::now() < deadline {
        context.iteration(false);
        std::thread::sleep(std::time::Duration::from_millis(10));
    }
    context.block_on(glib::timeout_future(std::time::Duration::from_millis(400)));
    while context.iteration(false) {}
    assert_eq!(*revisions.borrow(), vec![5, 24]);
    drop(subscription);

    let reply = context
        .block_on(client.call_future(
            Some(name),
            contract_impl::OBJECT_PATH,
            "org.freedesktop.DBus.Properties",
            "Get",
            Some(&(contract_impl::INTERFACE, "Snapshot").to_variant()),
            Some(glib::VariantTy::new("(v)").expect("valid signature")),
            gio::DBusCallFlags::NONE,
            5_000,
        ))
        .unwrap();
    let (value,) = reply.get::<(glib::Variant,)>().unwrap();
    let dict = value
        .get::<HashMap<String, glib::Variant>>()
        .expect("snapshot dictionary");
    assert_eq!(dict["revision"].get::<u64>(), Some(4));

    drop(service);
    let _ = server.close_sync(None::<&gio::Cancellable>);
    let _ = client.close_sync(None::<&gio::Cancellable>);
    drain(&context);
    bus.down();
}

#[test]
fn files_snapshots_share_native_paths_across_configuration_and_privacy_changes() {
    use crate::services::desktop_integration::files;
    let id = AccountId("files-snapshot-test".into());
    let view = view_with_accounts(1, &[&id.0], Summary::NotStarted, Convergence::Pending);
    let shared = std::rc::Rc::new(std::cell::RefCell::new(shared_with(
        view,
        BTreeMap::new(),
        true,
    )));
    files::attach(&shared);
    files::configured(&id, Some(std::path::Path::new("/home/user/Drive")), &[]);
    {
        let shared = shared.borrow();
        let roots = shared.roots.borrow();
        assert_eq!(roots.paths.1, vec!["/home/user/Drive"]);
        assert_eq!(
            roots.states.1.keys().cloned().collect::<Vec<_>>(),
            roots.paths.1
        );
    }
    let revision = shared.borrow().roots.borrow().paths.0;
    files::configured(&id, Some(std::path::Path::new("/home/user/Drive")), &[]);
    assert_eq!(shared.borrow().roots.borrow().paths.0, revision);
    files::configured(&id, Some(std::path::Path::new("/home/user/Other")), &[]);
    assert_eq!(
        shared.borrow().roots.borrow().paths.1,
        vec!["/home/user/Other"]
    );
    assert!(!shared
        .borrow()
        .roots
        .borrow()
        .states
        .1
        .contains_key("/home/user/Drive"));
    shared.borrow_mut().details_shared = false;
    shared.borrow_mut().reproject();
    assert!(shared.borrow().roots.borrow().paths.1.is_empty());
    assert!(shared.borrow().roots.borrow().states.1.is_empty());
    shared.borrow_mut().details_shared = true;
    shared.borrow_mut().reproject();
    assert_eq!(
        shared.borrow().roots.borrow().paths.1,
        vec!["/home/user/Other"]
    );
    files::configured(&id, None, &[]);
    assert!(shared.borrow().roots.borrow().states.1.is_empty());
}

#[test]
fn selected_folders_are_published_instead_of_the_one_that_groups_them() {
    use crate::services::desktop_integration::files;
    let id = AccountId("files-selected-test".into());
    let shared = std::rc::Rc::new(std::cell::RefCell::new(shared_with(
        view_with_accounts(1, &[&id.0], Summary::NotStarted, Convergence::Pending),
        metadata_with(&[(&id.0, "Work")]),
        true,
    )));
    files::attach(&shared);
    let local = std::path::Path::new("/home/user/Drive");
    let folders = |places: &[(&str, &str)]| -> Vec<(String, std::path::PathBuf)> {
        let places = places.iter();
        places
            .map(|(name, path)| (name.to_string(), path.into()))
            .collect()
    };
    let documents = ("Reports", "/home/user/Documents");
    let published = || {
        let shared = shared.borrow();
        let roots = shared.roots.borrow();
        let paths = roots.paths.1.clone();
        assert_eq!(roots.states.1.keys().cloned().collect::<Vec<_>>(), paths);
        assert_eq!(roots.providers.1.keys().cloned().collect::<Vec<_>>(), paths);
        assert!(roots.providers.1.values().all(|value| value == "google"));
        paths
    };
    files::configured(
        &id,
        None,
        &folders(&[("Pictures", "/home/user/Drive/Pictures"), documents]),
    );
    assert_eq!(
        published(),
        ["/home/user/Documents", "/home/user/Drive/Pictures"]
    );
    // A file beside the selected folders is not synchronized.
    assert!(files::within_configured_root("/home/user/Documents/a"));
    for outside in [
        "/home/user/Drive",
        "/home/user/Drive/a",
        "/home/user/Documents 2",
    ] {
        assert!(!files::within_configured_root(outside));
    }
    files::configured(&id, None, &folders(&[documents]));
    assert_eq!(published(), ["/home/user/Documents"]);
    files::configured(&id, Some(local), &[]);
    assert_eq!(published(), ["/home/user/Drive"]);
    files::configured(&id, None, &[]);
}

#[test]
#[ignore = "requires an isolated session bus"]
fn files_methods_and_signals_use_the_same_native_namespace() {
    use crate::services::desktop_integration::files;
    let bus = gio::TestDBus::new(gio::TestDBusFlags::NONE);
    bus.up();
    let context = glib::MainContext::default();
    let _guard = context.acquire().unwrap();
    let client = isolated_connection(&bus.bus_address().unwrap());
    let id = AccountId("files-bus-test".into());
    let shared = std::rc::Rc::new(std::cell::RefCell::new(shared_with(
        view_with_accounts(1, &[&id.0], Summary::NotStarted, Convergence::Pending),
        BTreeMap::new(),
        true,
    )));
    files::attach(&shared);
    files::configured(&id, Some(std::path::Path::new("/home/user/Drive")), &[]);
    let provider =
        |value: &str| BTreeMap::from([(String::from("/home/user/Drive"), String::from(value))]);
    // The provider is not known before the account metadata arrives.
    assert_eq!(shared.borrow().roots.borrow().providers.1, provider(""));
    shared.borrow_mut().metadata = metadata_with(&[(&id.0, "Work")]);
    shared.borrow_mut().reproject();
    let roots = shared.borrow().roots.clone();
    let service = context
        .block_on(dbus::DbusService::connect_with(
            shared.borrow().store.handle(),
            roots.clone(),
            Default::default(),
            Default::default(),
            "com.rtosta.DriveSync.Test.Files.Desktop".into(),
            || {},
        ))
        .unwrap();
    let name = service.unique_name().unwrap();
    let call = |method: &str, parameters: Option<&glib::Variant>| {
        context.block_on(client.call_future(
            Some(&name),
            files::PATH,
            files::INTERFACE,
            method,
            parameters,
            None,
            gio::DBusCallFlags::NONE,
            2000,
        ))
    };
    assert_eq!(
        call("GetSyncRoots", None)
            .unwrap()
            .get::<(u64, Vec<String>)>()
            .unwrap()
            .1,
        vec!["/home/user/Drive"]
    );
    assert_eq!(
        call("GetRootStates", None)
            .unwrap()
            .get::<(u64, BTreeMap<String, String>)>()
            .unwrap()
            .1
            .keys()
            .cloned()
            .collect::<Vec<_>>(),
        vec!["/home/user/Drive"]
    );
    assert_eq!(
        call("GetRootProviders", None)
            .unwrap()
            .get::<(u64, BTreeMap<String, String>)>()
            .unwrap()
            .1,
        provider("google")
    );
    assert!(call(
        "OpenRoot",
        Some(
            &(
                String::from("/run/flatpak/doc/grant/Drive"),
                String::from("open")
            )
                .to_variant()
        )
    )
    .is_err());
    assert!(call(
        "OpenRoot",
        Some(&(String::from("/home/user/Drive"), String::from("invalid")).to_variant())
    )
    .is_err());
    let signals = std::rc::Rc::new(std::cell::RefCell::new(Vec::new()));
    let observed = signals.clone();
    let subscription = client.subscribe_to_signal(
        Some(&name),
        Some(files::INTERFACE),
        None,
        Some(files::PATH),
        None,
        gio::DBusSignalFlags::NONE,
        move |signal| {
            observed
                .borrow_mut()
                .push((signal.signal_name.to_string(), signal.parameters.clone()))
        },
    );
    shared.borrow_mut().dbus = Some(service);
    files::configured(&id, Some(std::path::Path::new("/home/user/Other")), &[]);
    assert!(pump_until(&context, || signals.borrow().len() == 3));
    for (signal, parameters) in signals.borrow().iter() {
        if signal == "SyncRootsChanged" {
            assert_eq!(
                parameters.get::<(u64, Vec<String>)>().unwrap().1,
                vec!["/home/user/Other"]
            );
        } else {
            assert!(["RootStatesChanged", "RootProvidersChanged"].contains(&signal.as_str()));
            assert_eq!(
                parameters
                    .get::<(u64, BTreeMap<String, String>)>()
                    .unwrap()
                    .1
                    .keys()
                    .cloned()
                    .collect::<Vec<_>>(),
                vec!["/home/user/Other"]
            );
        }
    }
    shared.borrow_mut().service_logos = false;
    shared.borrow_mut().reproject();
    assert!(shared.borrow().roots.borrow().providers.1.is_empty());
    assert_eq!(shared.borrow().roots.borrow().paths.1.len(), 1);
    shared.borrow_mut().service_logos = true;
    shared.borrow_mut().folder_status = false;
    shared.borrow_mut().reproject();
    let hidden = BTreeMap::from([(String::from("/home/user/Other"), String::from("hidden"))]);
    assert_eq!(shared.borrow().roots.borrow().states.1, hidden);
    shared.borrow_mut().folder_status = true;
    shared.borrow_mut().details_shared = false;
    shared.borrow_mut().reproject();
    assert!(shared.borrow().roots.borrow().providers.1.is_empty());
    assert!(call(
        "GetFileStates",
        Some(&(vec![String::from("/home/user/Other/file")],).to_variant())
    )
    .unwrap()
    .get::<(Vec<(String, String, String, f64)>,)>()
    .unwrap()
    .0
    .is_empty());
    drop(subscription);
    files::configured(&id, None, &[]);
    shared.borrow_mut().dbus.take();
    drop(client);
    drain(&context);
    bus.down();
}

#[test]
#[ignore = "requires an isolated session bus"]
fn observed_files_are_forgotten_when_the_last_consumer_leaves_the_bus() {
    use crate::services::desktop_integration::{file_states, files};
    use std::os::unix::fs::DirBuilderExt;
    let bus = gio::TestDBus::new(gio::TestDBusFlags::NONE);
    bus.up();
    let context = glib::MainContext::default();
    let _guard = context.acquire().unwrap();
    let address = bus.bus_address().unwrap();
    let directory =
        std::env::temp_dir().join(format!("drivesync-files-{}", glib::uuid_string_random()));
    std::fs::DirBuilder::new()
        .mode(0o700)
        .create(&directory)
        .unwrap();
    let engine = context
        .block_on(drivesync_engine::Engine::open(
            drivesync_engine::EngineConfig {
                data_directory: directory.clone(),
                application_id: "com.rtosta.DriveSync.FilesFixture".into(),
                google_oauth_file: None,
            },
        ))
        .unwrap();
    let shared = std::rc::Rc::new(std::cell::RefCell::new(shared_with(
        view_with_accounts(1, &[], Summary::NotStarted, Convergence::Pending),
        BTreeMap::new(),
        true,
    )));
    files::attach(&shared);
    file_states::attach_engine(engine);
    let service = context
        .block_on(dbus::DbusService::connect_with(
            shared.borrow().store.handle(),
            shared.borrow().roots.clone(),
            Default::default(),
            Default::default(),
            "com.rtosta.DriveSync.Test.Observed.Desktop".into(),
            || {},
        ))
        .unwrap();
    let name = service.unique_name().unwrap();
    let query = |client: &gio::DBusConnection, path: &str| {
        context
            .block_on(client.call_future(
                Some(&name),
                files::PATH,
                files::INTERFACE,
                "GetFileStates",
                Some(&(vec![path.to_owned()],).to_variant()),
                None,
                gio::DBusCallFlags::NONE,
                2000,
            ))
            .unwrap();
    };
    let (first, second) = (isolated_connection(&address), isolated_connection(&address));
    query(&first, "/home/user/Drive/a");
    query(&first, "/home/user/Drive/b");
    query(&second, "/home/user/Drive/c");
    assert_eq!(file_states::observed_count(), 3);

    context.block_on(first.close_future()).unwrap();
    assert!(!pump_until(&context, || file_states::observed_count() != 3));
    context.block_on(second.close_future()).unwrap();
    assert!(pump_until(&context, || file_states::observed_count() == 0));

    // A consumer that starts again is followed again.
    let third = isolated_connection(&address);
    query(&third, "/home/user/Drive/a");
    assert_eq!(file_states::observed_count(), 1);
    file_states::detach_engine();
    drop(service);
    drop(third);
    drain(&context);
    bus.down();
    std::fs::remove_dir_all(directory).unwrap();
}
