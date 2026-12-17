use super::EngineClient;
use crate::service::engine_bus::EngineBus;
use adw::gtk::{gio, glib};
use drivesync_engine::{
    Account, AccountId, AccountState, Engine, EngineConfig, ListAccountsRequest, ProviderId,
    Timestamp, UpdateAccountRequest,
};

fn fixture_engine() -> (Engine, Account) {
    use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
    let account = Account {
        id: AccountId("bus-fixture".into()),
        provider: ProviderId("google".into()),
        provider_user_id: "fixture".into(),
        display_name: Some("Fixture".into()),
        email: None,
        state: AccountState::Connected,
        created_at: Timestamp { unix_millis: 0 },
        updated_at: Timestamp { unix_millis: 0 },
    };
    let directory =
        std::env::temp_dir().join(format!("drivesync-bus-{}", glib::uuid_string_random()));
    std::fs::DirBuilder::new()
        .mode(0o700)
        .create(&directory)
        .unwrap();
    let file = std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(directory.join("accounts.json"))
        .unwrap();
    serde_json::to_writer(
        file,
        &serde_json::json!({
            "version": 0,
            "application": "com.rtosta.DriveSync.BusFixture",
            "records": {account.id.0.clone(): {"account": account, "key": "google:bus-fixture:fixture"}},
            "intent": null,
        }),
    )
    .unwrap();
    let engine = glib::MainContext::default()
        .block_on(Engine::open(EngineConfig {
            data_directory: directory,
            application_id: "com.rtosta.DriveSync.BusFixture".into(),
            google_oauth_file: None,
        }))
        .unwrap();
    (engine, account)
}

fn isolated_connection(address: &str) -> gio::DBusConnection {
    gio::DBusConnection::for_address_sync(
        address,
        gio::DBusConnectionFlags::AUTHENTICATION_CLIENT
            | gio::DBusConnectionFlags::MESSAGE_BUS_CONNECTION,
        None::<&gio::DBusAuthObserver>,
        None::<&gio::Cancellable>,
    )
    .unwrap()
}

#[test]
#[ignore = "requires an isolated session bus"]
fn bus_client_matches_the_engine_and_follows_its_views() {
    let bus = gio::TestDBus::new(gio::TestDBusFlags::NONE);
    bus.up();
    let context = glib::MainContext::default();
    let _guard = context.acquire().unwrap();
    let address = bus.bus_address().expect("isolated bus address");
    let server = isolated_connection(&address);
    let (engine, account) = fixture_engine();
    let exported = EngineBus::export(
        &server,
        engine.clone(),
        std::rc::Rc::default(),
        std::rc::Rc::new(|| {}),
    )
    .unwrap();
    let name = server.unique_name().expect("unique name").to_string();

    let client = context
        .block_on(EngineClient::connect_on(
            isolated_connection(&address),
            &name,
        ))
        .expect("service answers");
    let local = EngineClient::in_process(engine.clone());
    let request = || ListAccountsRequest { provider: None };
    assert_eq!(
        context
            .block_on(client.list_accounts(request()))
            .unwrap()
            .accounts,
        context
            .block_on(local.list_accounts(request()))
            .unwrap()
            .accounts
    );
    assert_eq!(
        client
            .synchronization_view()
            .accounts
            .keys()
            .collect::<Vec<_>>(),
        engine
            .synchronization_view()
            .accounts
            .keys()
            .collect::<Vec<_>>()
    );
    // Results and error kinds cross the bus unchanged; `updated_at` is the time of
    // each answer, so it is left out.
    let missing = AccountId("missing".into());
    let status =
        |result: drivesync_engine::EngineResult<drivesync_engine::SynchronizationStatus>| {
            result
                .map(|mut status| {
                    status.updated_at = drivesync_engine::Timestamp { unix_millis: 0 };
                    status
                })
                .map_err(|error| error.kind)
        };
    assert_eq!(
        status(context.block_on(client.synchronization_status(missing.clone()))),
        status(context.block_on(local.synchronization_status(missing)))
    );

    let renamed = context
        .block_on(client.update_account(UpdateAccountRequest {
            account_id: account.id.clone(),
            display_name: Some("Renamed".into()),
        }))
        .unwrap();
    assert_eq!(renamed.account.display_name.as_deref(), Some("Renamed"));

    assert_eq!(
        client.account_synchronization_view(&account.id).is_some(),
        engine.account_synchronization_view(&account.id).is_some()
    );
    // Account removal needs the Secret Service, which the isolated bus lacks.

    drop(client);
    drop(exported);
    let _ = server.close_sync(None::<&gio::Cancellable>);
    bus.down();
}
