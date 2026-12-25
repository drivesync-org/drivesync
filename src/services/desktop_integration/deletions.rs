//! Deletions waiting for the user, for a surface outside DriveSync that can answer them.
//!
//! An answer names one published review and therefore covers exactly the items it listed.
//! A changed set is a new review, and the Engine rejects an answer to expired requests.
use super::presenters::Presenters;
use crate::services::sync_presentation::provider_name;
use adw::{
    gtk::{gio, glib},
    prelude::*,
};
use drivesync_engine::{Account, AccountId, DeletionRequest, DeletionTarget, Engine};
use std::{cell::RefCell, collections::HashMap, rc::Rc};

pub(crate) const INTERFACE: &str = "com.rtosta.DriveSync.Deletions1";
/// Names published for one review; `count` always tells how many items it covers.
const NAMES: usize = 20;
/// Items of one review, as in the window's confirmation.
const ITEMS: usize = 1000;

struct Review {
    id: String,
    account: AccountId,
    provider: String,
    /// Email or display name, published only while details are shared.
    identity: Option<String>,
    requests: Vec<DeletionRequest>,
}

impl Review {
    fn as_dict(&self, details_shared: bool) -> HashMap<String, glib::Variant> {
        let target = match self.requests[0].target {
            DeletionTarget::Computer => "computer",
            DeletionTarget::Remote => "remote",
        };
        let mut dict = HashMap::from([
            ("id".to_owned(), self.id.to_variant()),
            ("target".to_owned(), target.to_variant()),
            ("provider_name".to_owned(), self.provider.to_variant()),
            (
                "count".to_owned(),
                (self.requests.len() as u32).to_variant(),
            ),
        ]);
        if details_shared {
            let items: Vec<_> = self
                .requests
                .iter()
                .take(NAMES)
                .map(|request| (request.display_name.clone(), request.is_directory))
                .collect();
            dict.insert("items".to_owned(), items.to_variant());
            if let Some(identity) = &self.identity {
                dict.insert("account_name".to_owned(), identity.to_variant());
            }
        }
        dict
    }
}

#[derive(Default)]
pub(crate) struct Reviews {
    pub(super) presenters: Presenters,
    reviews: Vec<Review>,
    serial: u64,
    details_shared: bool,
    engine: Option<Engine>,
}
pub(crate) type Handle = Rc<RefCell<Reviews>>;

impl Reviews {
    pub(super) fn new(engine: Engine) -> Self {
        Self {
            engine: Some(engine),
            ..Default::default()
        }
    }

    /// Returns whether the published list changed.
    pub(super) fn share_details(&mut self, value: bool) -> bool {
        std::mem::replace(&mut self.details_shared, value) != value && !self.reviews.is_empty()
    }

    /// Replaces the reviews with the current requests of each account. A review with the
    /// same requests keeps its identity. Returns whether the published list changed.
    pub(super) fn update(&mut self, pending: Vec<(Account, Vec<DeletionRequest>)>) -> bool {
        let mut previous = std::mem::take(&mut self.reviews);
        let count = previous.len();
        let mut changed = false;
        for (account, requests) in pending {
            for target in [DeletionTarget::Computer, DeletionTarget::Remote] {
                let requests: Vec<_> = requests
                    .iter()
                    .filter(|request| request.target == target)
                    .take(ITEMS)
                    .cloned()
                    .collect();
                if requests.is_empty() {
                    continue;
                }
                let known = previous
                    .iter()
                    .position(|review| review.account == account.id && review.requests == requests);
                if let Some(known) = known {
                    self.reviews.push(previous.remove(known));
                    continue;
                }
                changed = true;
                self.serial += 1;
                self.reviews.push(Review {
                    id: self.serial.to_string(),
                    provider: provider_name(&account.provider.0),
                    identity: account.email.clone().or(account.display_name.clone()),
                    account: account.id.clone(),
                    requests,
                });
            }
        }
        changed || self.reviews.len() != count
    }

    pub(super) fn to_variant(&self) -> glib::Variant {
        self.reviews
            .iter()
            .map(|review| review.as_dict(self.details_shared))
            .collect::<Vec<_>>()
            .to_variant()
    }

    /// The account and requests that an answer to review `id` stands for.
    pub(super) fn covered(&self, id: &str) -> Option<(AccountId, Vec<String>)> {
        let review = self.reviews.iter().find(|review| review.id == id)?;
        let requests = review.requests.iter().map(|request| request.id.clone());
        Some((review.account.clone(), requests.collect()))
    }
}

/// Answers `Answer`: true when the answer was accepted for every item of the review.
pub(super) fn answer(
    parameters: &glib::Variant,
    reviews: &Handle,
    invocation: gio::DBusMethodInvocation,
) {
    let covered = parameters.get::<(String, bool)>().and_then(|(id, trash)| {
        let reviews = reviews.borrow();
        let (account, requests) = reviews.covered(&id)?;
        Some((reviews.engine.clone()?, account, requests, trash))
    });
    let Some((engine, account, requests, trash)) = covered else {
        invocation.return_value(Some(&(false,).to_variant()));
        return;
    };
    glib::spawn_future_local(async move {
        match engine.answer_deletions(account, requests, trash).await {
            Ok(accepted) => invocation.return_value(Some(&(accepted,).to_variant())),
            Err(_) => invocation.return_dbus_error(
                "com.rtosta.DriveSync.Unavailable",
                "Synchronization is unavailable",
            ),
        }
    });
}
