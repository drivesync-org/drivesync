//! Client of the synchronization service over D-Bus.
//!
//! Views are mirrored locally: the service announces which scope changed, the client
//! reads that view once and republishes it, so the interface keeps reading views without
//! waiting and keeps its subscriptions.
use super::contract::{self, decode, encode};
use adw::{
    gtk::{gio, glib},
    prelude::*,
};
use drivesync_engine::{
    sync_view::{AccountView, EngineView, ViewPublisher, ViewSubscription},
    AccountId, SynchronizationFailureDetail,
};
use serde::{de::DeserializeOwned, Serialize};
use std::{cell::RefCell, collections::BTreeMap, rc::Rc, sync::Arc};

struct Account {
    view: ViewPublisher<AccountView>,
    failures: Vec<SynchronizationFailureDetail>,
}

pub(super) struct Bus {
    connection: gio::DBusConnection,
    name: String,
    engine: ViewPublisher<EngineView>,
    accounts: RefCell<BTreeMap<AccountId, Account>>,
    signal: RefCell<Option<gio::SignalSubscriptionId>>,
}

impl Drop for Bus {
    fn drop(&mut self) {
        if let Some(signal) = self.signal.take() {
            #[allow(deprecated)]
            self.connection.signal_unsubscribe(signal);
        }
    }
}

impl Bus {
    /// Connects to the service owning `name` on `connection` and mirrors its views.
    pub(super) async fn connect(connection: gio::DBusConnection, name: &str) -> Option<Rc<Self>> {
        let view: Arc<EngineView> = request(&connection, name, "SynchronizationView", &()).await?;
        let bus = Rc::new(Self {
            connection,
            name: name.to_owned(),
            engine: ViewPublisher::new(view),
            accounts: RefCell::default(),
            signal: RefCell::default(),
        });
        bus.refresh_accounts().await;
        let weak = Rc::downgrade(&bus);
        #[allow(deprecated)]
        let signal = bus.connection.signal_subscribe(
            Some(name),
            Some(contract::INTERFACE),
            Some(contract::VIEW_CHANGED),
            Some(contract::PATH),
            None,
            gio::DBusSignalFlags::NONE,
            move |_connection, _sender, _path, _interface, _signal, parameters| {
                let Some((scope,)) = parameters.get::<(String,)>() else {
                    return;
                };
                let Some(bus) = weak.upgrade() else { return };
                glib::spawn_future_local(async move { bus.changed(&scope).await });
            },
        );
        bus.signal.replace(Some(signal));
        Some(bus)
    }

    /// Calls `method` with `arguments`; `None` when the service cannot be reached.
    pub(super) async fn call<A: Serialize, T: DeserializeOwned>(
        &self,
        method: &str,
        arguments: &A,
    ) -> Option<T> {
        request(&self.connection, &self.name, method, arguments).await
    }

    /// Sends a call whose answer nobody waits for.
    pub(super) fn notify<A: Serialize + 'static>(
        self: &Rc<Self>,
        method: &'static str,
        arguments: A,
    ) {
        let bus = self.clone();
        glib::spawn_future_local(async move {
            let _: Option<serde_json::Value> = bus.call(method, &arguments).await;
        });
    }

    pub(super) fn engine_view(&self) -> Arc<EngineView> {
        self.engine.current()
    }

    pub(super) fn subscribe_engine_view(&self) -> ViewSubscription<EngineView> {
        self.engine.subscribe()
    }

    pub(super) fn account_view(&self, id: &AccountId) -> Option<Arc<AccountView>> {
        self.accounts
            .borrow()
            .get(id)
            .map(|account| account.view.current())
    }

    pub(super) fn subscribe_account_view(
        &self,
        id: &AccountId,
    ) -> Option<ViewSubscription<AccountView>> {
        self.accounts
            .borrow()
            .get(id)
            .map(|account| account.view.subscribe())
    }

    pub(super) fn failures(&self, id: &AccountId) -> Vec<SynchronizationFailureDetail> {
        self.accounts
            .borrow()
            .get(id)
            .map(|account| account.failures.clone())
            .unwrap_or_default()
    }

    async fn changed(&self, scope: &str) {
        if scope.is_empty() {
            if let Some(view) = self
                .call::<_, Arc<EngineView>>("SynchronizationView", &())
                .await
            {
                self.engine.publish(view);
            }
            self.refresh_accounts().await;
        } else {
            self.refresh_account(AccountId(scope.to_owned())).await;
        }
    }

    /// Follows the accounts the Engine view lists and forgets the others.
    async fn refresh_accounts(&self) {
        let listed: Vec<AccountId> = self.engine.current().accounts.keys().cloned().collect();
        self.accounts
            .borrow_mut()
            .retain(|id, _| listed.contains(id));
        for id in listed {
            if !self.accounts.borrow().contains_key(&id) {
                self.refresh_account(id).await;
            }
        }
    }

    async fn refresh_account(&self, id: AccountId) {
        let Some(view): Option<Option<Arc<AccountView>>> = self
            .call("AccountSynchronizationView", &(id.clone(),))
            .await
        else {
            return;
        };
        let failures: Vec<SynchronizationFailureDetail> = self
            .call("SynchronizationFailureDetails", &(id.clone(),))
            .await
            .unwrap_or_default();
        let mut accounts = self.accounts.borrow_mut();
        match view {
            Some(view) => match accounts.get_mut(&id) {
                Some(account) => {
                    account.view.publish(view);
                    account.failures = failures;
                }
                None => {
                    accounts.insert(
                        id,
                        Account {
                            view: ViewPublisher::new(view),
                            failures,
                        },
                    );
                }
            },
            // Dropping the publisher closes the account's subscriptions, as in process.
            None => {
                accounts.remove(&id);
            }
        }
    }
}

async fn request<A: Serialize, T: DeserializeOwned>(
    connection: &gio::DBusConnection,
    name: &str,
    method: &str,
    arguments: &A,
) -> Option<T> {
    let reply = connection
        .call_future(
            Some(name),
            contract::PATH,
            contract::INTERFACE,
            method,
            Some(&(encode(arguments)?,).to_variant()),
            Some(glib::VariantTy::new("(s)").expect("valid reply type")),
            gio::DBusCallFlags::NONE,
            // Sign-in waits for the browser; the service bounds its own operations.
            i32::MAX,
        )
        .await
        .ok()?;
    let (result,) = reply.get::<(String,)>()?;
    decode(&result)
}
