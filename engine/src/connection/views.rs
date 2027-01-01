//! One account projection per root revision, shared by account and global watch channels.
use super::{
    synchronization::{AccountSnapshot, SynchronizationSnapshots},
    *,
};
use crate::{orchestrator::OrchestratorHandle, sync_view::*};
use std::collections::BTreeMap;
use tokio::sync::watch;

struct Publications {
    /// Selected folders by account, with the connection of each one, and the latest view of
    /// every connection. The account is published as the union of them.
    folders: BTreeMap<AccountId, Vec<(String, AccountId)>>,
    parts: BTreeMap<AccountId, Arc<AccountView>>,
    inputs: SynchronizationSnapshots,
    startup_failures: BTreeMap<AccountId, crate::SynchronizationFailureDetail>,
    accounts: BTreeMap<AccountId, watch::Sender<Arc<AccountView>>>,
    global: watch::Sender<Arc<EngineView>>,
}

pub(super) struct Views(Mutex<Publications>);
impl Views {
    pub(super) fn new(accounts: Vec<Account>) -> Self {
        let accounts: BTreeMap<_, _> = accounts
            .into_iter()
            .map(|a| {
                let view = Arc::new(AccountView {
                    account: a.id.clone(),
                    revision: 0,
                    state: inactive(a.state == AccountState::Connected),
                    root: None,
                });
                (a.id, watch::channel(view).0)
            })
            .collect();
        let initial = compose(
            0,
            accounts
                .iter()
                .map(|(id, s)| (id.clone(), s.borrow().clone()))
                .collect(),
            None,
        );
        Self(Mutex::new(Publications {
            folders: BTreeMap::new(),
            parts: BTreeMap::new(),
            inputs: SynchronizationSnapshots {
                accounts: BTreeMap::new(),
            },
            accounts,
            startup_failures: BTreeMap::new(),
            global: watch::channel(Arc::new(initial)).0,
        }))
    }
    pub(super) fn register(&self, account: &Account) {
        let mut p = self.0.lock().unwrap();
        if p.folders.contains_key(&account.id) {
            // Its folders tell the state of the account.
            return;
        }
        if let Some(s) = p.accounts.get(&account.id) {
            let view = s.borrow();
            if view.root.is_some()
                || view.state.available == (account.state == AccountState::Connected)
            {
                return;
            }
        }
        p.inactive(account.id.clone(), account.state == AccountState::Connected);
    }
    pub(super) fn failed(&self, id: &AccountId, error: &EngineError, root: &std::path::Path) {
        let mut p = self.0.lock().unwrap();
        p.startup_failures.insert(
            id.clone(),
            crate::SynchronizationFailureDetail {
                item: crate::SynchronizationItem {
                    local_path: Some(root.into()),
                    item_id: None,
                    remote_id: None,
                    display_name: None,
                },
                code: format!("{:?}", error.kind),
                message: format!("Session initialization: {}", error.message),
            },
        );
        if p.accounts.contains_key(&id.owner()) {
            p.inputs.accounts.remove(id);
            p.inactive(id.clone(), false);
        }
    }
    pub(super) fn remove(&self, id: &AccountId) {
        let mut p = self.0.lock().unwrap();
        p.inputs.accounts.remove(id);
        p.startup_failures.remove(id);
        p.folders.remove(id);
        p.parts.remove(id);
        if p.accounts.remove(id).is_some() {
            p.publish_global();
        }
    }
    /// Sets the folders that make up the account, in the order they are shown.
    pub(super) fn arrange(&self, account: &AccountId, folders: Vec<(String, AccountId)>) {
        let mut p = self.0.lock().unwrap();
        for (_, connection) in &folders {
            if !p.parts.contains_key(connection) {
                let view = p.absent(connection.clone(), true);
                p.parts.insert(connection.clone(), Arc::new(view));
            }
        }
        p.folders.insert(account.clone(), folders);
        p.publish_joined(account);
    }
    /// Publishes an account of selected folders again.
    pub(super) fn refresh(&self, account: &AccountId) {
        self.0.lock().unwrap().publish_joined(account);
    }
    /// Latest view of one connection, which can be a selected folder.
    pub(super) fn part(&self, connection: &AccountId) -> Option<Arc<AccountView>> {
        self.0.lock().unwrap().part(connection)
    }
    pub(super) fn bind(self: &Arc<Self>, worker: &OrchestratorHandle) {
        let views = Arc::downgrade(self);
        worker.coordinator.bind_publication(
            || {
                self.publish(
                    AccountSnapshot {
                        root: worker.snapshot(),
                    },
                    true,
                )
            },
            move |root| {
                if let Some(views) = views.upgrade() {
                    views.publish(AccountSnapshot { root }, false);
                }
            },
        );
    }
    pub(super) fn final_root(&self, worker: &OrchestratorHandle) {
        self.publish(
            AccountSnapshot {
                root: worker.snapshot(),
            },
            false,
        );
    }
    pub(super) fn publish(&self, input: AccountSnapshot, bind: bool) {
        let id = &input.root.scope.account;
        let snapshot = &input.root;
        let previous = {
            let p = self.0.lock().unwrap();
            if !bind && !p.accepts(&input) {
                return;
            }
            p.part(id)
                .and_then(|view| view.root.clone())
                .filter(|old| old.session == snapshot.session)
        };
        let root = Arc::new(project_root(snapshot, previous.as_deref()));
        let mut p = self.0.lock().unwrap();
        if !bind && !p.accepts(&input) {
            return;
        }
        p.startup_failures.remove(id);
        let revision = p.global.borrow().revision + 1;
        let view = AccountView {
            account: id.clone(),
            revision,
            state: root.state.clone(),
            root: Some(root),
        };
        p.inputs.accounts.insert(id.clone(), input);
        p.publish_account(view);
    }
    #[cfg(test)]
    pub(super) fn inputs(&self) -> SynchronizationSnapshots {
        self.0.lock().unwrap().inputs.clone()
    }
}
impl Publications {
    fn accepts(&self, input: &AccountSnapshot) -> bool {
        self.inputs
            .accounts
            .get(&input.root.scope.account)
            .is_some_and(|old| {
                old.root.session == input.root.session && old.root.revision < input.root.revision
            })
    }
    fn inactive(&mut self, account: AccountId, available: bool) {
        self.publish_account(self.absent(account, available));
    }
    fn absent(&self, account: AccountId, available: bool) -> AccountView {
        AccountView {
            account,
            revision: self.global.borrow().revision + 1,
            state: inactive(available),
            root: None,
        }
    }
    fn part(&self, connection: &AccountId) -> Option<Arc<AccountView>> {
        if connection.is_folder() {
            return self.parts.get(connection).cloned();
        }
        self.accounts.get(connection).map(|s| s.borrow().clone())
    }
    fn publish_account(&mut self, view: AccountView) {
        if view.account.is_folder() {
            let owner = view.account.owner();
            self.parts.insert(view.account.clone(), Arc::new(view));
            self.publish_joined(&owner);
            return;
        }
        let id = view.account.clone();
        let value = Arc::new(view);
        if let Some(sender) = self.accounts.get(&id) {
            sender.send_replace(value);
        } else {
            self.accounts.insert(id, watch::channel(value).0);
        }
        self.publish_global();
    }
    /// Publishes an account from its selected folders. A connection that is not one of them
    /// any more no longer counts.
    fn publish_joined(&mut self, account: &AccountId) {
        let Some(folders) = self.folders.get(account) else {
            return;
        };
        let parts: Vec<_> = folders
            .iter()
            .filter_map(|(name, id)| Some((name.clone(), self.parts.get(id)?.clone())))
            .collect();
        let previous = self.part(account);
        let revision = self.global.borrow().revision + 1;
        self.publish_account(manager::account_view(
            account,
            &parts,
            previous.as_deref(),
            revision,
        ));
    }
    fn publish_global(&self) {
        let old = self.global.borrow().clone();
        let accounts = self
            .accounts
            .iter()
            .map(|(id, s)| (id.clone(), s.borrow().clone()))
            .collect();
        self.global.send_replace(Arc::new(compose(
            old.revision + 1,
            accounts,
            old.featured.as_ref().map(|a| a.id),
        )));
    }
}

impl Connections {
    pub(super) fn synchronization_failure_details(
        &self,
        id: &AccountId,
    ) -> Vec<crate::SynchronizationFailureDetail> {
        let publications = self.inner.views.0.lock().unwrap();
        if let Some(failure) = publications.startup_failures.get(id) {
            return vec![failure.clone()];
        }
        let Some(account) = publications.inputs.accounts.get(id) else {
            return Vec::new();
        };
        let unread = account
            .root
            .detectors
            .value
            .remote_failure
            .iter()
            .map(|failure| crate::SynchronizationFailureDetail {
                item: crate::SynchronizationItem {
                    local_path: None,
                    item_id: None,
                    remote_id: None,
                    display_name: None,
                },
                code: if failure.keyring_locked {
                    crate::KEYRING_LOCKED.into()
                } else {
                    crate::REMOTE_READ_FAILURE.into()
                },
                message: failure.reason.clone(),
            });
        let results = &account.root.results;
        let executed = results.iter().enumerate().filter_map(|(index, record)| {
            let dispatch = record.dispatch.as_ref()?;
            let failure = dispatch.failure.as_ref()?;
            // The next attempts already did what this one could not.
            let solved = results[index + 1..].iter().any(|later| {
                later.dispatch.as_ref().is_some_and(|later| {
                    later.outcome == Some(crate::orchestrator::DispatchStatus::Succeeded)
                        && crate::orchestrator::same_item(&later.item, &dispatch.item)
                })
            });
            if solved {
                return None;
            }
            // A precondition rejected or outdated before dispatch is a refresh wait, with no
            // applied effect.
            if dispatch.outcome == Some(crate::orchestrator::DispatchStatus::Skipped)
                && ["PreconditionFailed", "ObservationInvalidated"].contains(&failure.code.as_str())
            {
                return None;
            }
            Some(crate::SynchronizationFailureDetail {
                item: dispatch.item.clone(),
                code: failure.code.clone(),
                message: failure.message.clone(),
            })
        });
        let stalls = &account.root.work.stalls;
        let stopped = stalls
            .unfinished
            .iter()
            .map(|details| (crate::VERIFICATION_UNFINISHED, details))
            .chain(
                stalls
                    .repeated
                    .iter()
                    .map(|details| (crate::VERIFICATION_REPEATED, details)),
            )
            .map(|(code, details)| crate::SynchronizationFailureDetail {
                item: crate::SynchronizationItem {
                    local_path: None,
                    item_id: None,
                    remote_id: None,
                    display_name: None,
                },
                code: code.into(),
                message: details.to_string(),
            });
        unread.chain(stopped).chain(executed).collect()
    }

    pub(super) fn account_synchronization_view(&self, id: &AccountId) -> Option<Arc<AccountView>> {
        self.inner
            .views
            .0
            .lock()
            .unwrap()
            .accounts
            .get(id)
            .map(|s| s.borrow().clone())
    }
    pub(super) fn subscribe_account_synchronization_view(
        &self,
        id: &AccountId,
    ) -> Option<ViewSubscription<AccountView>> {
        Some(ViewSubscription(
            self.inner
                .views
                .0
                .lock()
                .unwrap()
                .accounts
                .get(id)?
                .subscribe(),
        ))
    }
}

impl Engine {
    /// Latest Engine-wide state, including accounts without a running scope.
    pub fn synchronization_view(&self) -> Arc<EngineView> {
        self.inner.views.0.lock().unwrap().global.borrow().clone()
    }
    /// Coalescing global notifications include roster changes.
    pub fn subscribe_synchronization_view(&self) -> ViewSubscription<EngineView> {
        ViewSubscription(self.inner.views.0.lock().unwrap().global.subscribe())
    }
}
