//! Observation of one scope through a change feed.
//!
//! The first round reads the whole feed, which starts with every current item. Later rounds
//! read only what changed. A round applies its changes once the feed is drained, so an
//! interrupted round never publishes half of a move.
//!
//! The feed says that an item left the scope but not why. Identities the Engine still tracks
//! are therefore read once more: an item the service no longer has was deleted, and any
//! other one now lives outside the scope.
use super::{
    provider::{Ledgers, Service},
    Change, CloudError, CloudErrorKind, Item, ItemKind, Ledger, Seen, Superseded, Ticket,
};
use crate::{
    detectors::observation::{
        remote::{
            activity::{Collection, Position, Recovery, RemoteActivity, Step},
            interfaces::*,
            models::*,
        },
        ObservationCoverage, RemoteObservation,
    },
    inventory::models::RemoteState,
    models::*,
};
use std::{
    any::Any,
    collections::{BTreeMap, BTreeSet},
    sync::Arc,
};
use tokio::sync::Mutex;

/// Most items kept for one scope; a larger scope is reported as incomplete.
const MAX_ITEMS: usize = 1_600_000;
/// Deepest folder chain followed when deciding whether an item is inside the scope.
const MAX_DEPTH: usize = 512;

/// Opaque authorized session of one cloud account.
pub(crate) struct CloudSession {
    pub account_id: AccountId,
    pub provider_id: ProviderId,
    pub token: String,
}

impl AuthorizedSession for CloudSession {
    fn account_id(&self) -> &AccountId {
        &self.account_id
    }
    fn provider_id(&self) -> &ProviderId {
        &self.provider_id
    }
    fn as_any(&self) -> &dyn Any {
        self
    }
}

pub(crate) struct CloudObserverProvider {
    pub provider: ProviderId,
    pub service: Arc<Service>,
    pub ledgers: Ledgers,
}

impl RemoteObserverProvider for CloudObserverProvider {
    fn create(
        &self,
        config: RemoteObserverConfig,
    ) -> Result<Box<dyn RemoteObserver>, RemoteObserverError> {
        if config.provider_id != self.provider {
            return Err(RemoteObserverError::UnsupportedProvider);
        }
        Ok(Box::new(CloudObserver {
            ledger: self.ledgers.account(&config.account_id),
            service: self.service.clone(),
            config,
            state: Mutex::default(),
        }))
    }
}

struct CloudObserver {
    config: RemoteObserverConfig,
    service: Arc<Service>,
    ledger: Arc<Ledger>,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    /// The scope at the last drained feed; None until a feed was drained.
    view: Option<View>,
    /// A feed not drained yet.
    feed: Option<Feed>,
    /// Tracked identities that were answered as deleted in the published view.
    deleted: BTreeSet<RemoteId>,
    /// Advances whenever the published view or its resume point may have changed.
    revision: u64,
}

struct View {
    /// Folder the scope is bound to, whose path the feed depends on.
    root: Item,
    cursor: String,
    seen: BTreeMap<RemoteId, Arc<Seen>>,
}

struct Feed {
    root: Item,
    /// Whether this feed reports the whole scope instead of changes to the view.
    complete: bool,
    cursor: Option<String>,
    changes: Vec<Change>,
    tree: Tree,
    /// Taken before the last page was requested.
    ticket: Ticket,
    pages: u64,
    received: u64,
}

/// Items by identity and, for a service that reports paths, by path.
#[derive(Default)]
struct Tree {
    items: BTreeMap<RemoteId, Item>,
    paths: BTreeMap<String, RemoteId>,
}

impl Tree {
    fn insert(&mut self, item: Item) {
        if let Some(path) = &item.path {
            if let Some(old) = self.items.get(&item.id).and_then(|old| old.path.clone()) {
                if old != *path && self.paths.get(&old) == Some(&item.id) {
                    self.paths.remove(&old);
                }
            }
            if let Some(occupant) = self.paths.insert(path.clone(), item.id.clone()) {
                if occupant != item.id {
                    self.items.remove(&occupant);
                }
            }
            // A file cannot keep the children of the folder it replaced.
            if item.kind != ItemKind::Folder {
                self.remove_below(path);
            }
        }
        self.items.insert(item.id.clone(), item);
    }

    fn remove_below(&mut self, path: &str) {
        let prefix = format!("{path}/");
        let below: Vec<_> = self
            .paths
            .range(prefix.clone()..)
            .take_while(|(path, _)| path.starts_with(&prefix))
            .map(|(path, id)| (path.clone(), id.clone()))
            .collect();
        for (path, id) in below {
            self.paths.remove(&path);
            self.items.remove(&id);
        }
    }

    fn apply(&mut self, change: Change) {
        match change {
            Change::Present(item) => self.insert(item),
            Change::Removed(id) => {
                self.items.remove(&id);
            }
            Change::RemovedPath(path) => {
                if let Some(id) = self.paths.remove(&path) {
                    self.items.remove(&id);
                }
                self.remove_below(&path);
            }
        }
    }

    /// Whether a folder that just arrived contains more than was reported. A folder moved
    /// into the scope or restored brings contents the feed does not repeat.
    fn misses_children(&self, arrived: &[&RemoteId]) -> bool {
        let mut expected: BTreeMap<_, _> = arrived
            .iter()
            .filter_map(|id| Some((*id, self.items.get(id)?.children?)))
            .filter(|(_, count)| *count > 0)
            .collect();
        if !expected.is_empty() {
            for parent in self.items.values().filter_map(|item| item.parent.as_ref()) {
                if let Some(count) = expected.get_mut(parent) {
                    *count = count.saturating_sub(1);
                }
            }
        }
        expected.values().any(|count| *count > 0)
    }

    /// Names each parent by identity and drops what is not below `root`. None when an item
    /// was reported without a folder that contains it.
    fn within(mut self, root: &Item) -> Option<BTreeMap<RemoteId, Item>> {
        self.items.remove(&root.id);
        if let Some(base) = &root.path {
            for item in self.items.values_mut() {
                let (parent, _) = item.path.as_deref()?.rsplit_once('/')?;
                item.parent = Some(if parent == base {
                    root.id.clone()
                } else {
                    self.paths.get(parent)?.clone()
                });
            }
        }
        let mut inside: BTreeMap<RemoteId, bool> = BTreeMap::from([(root.id.clone(), true)]);
        for id in self.items.keys() {
            let mut chain = Vec::new();
            let mut next = Some(id);
            let mut found = false;
            while let Some(current) = next {
                if let Some(known) = inside.get(current) {
                    found = *known;
                    break;
                }
                if chain.len() >= MAX_DEPTH || chain.contains(&current) {
                    break;
                }
                chain.push(current);
                next = self
                    .items
                    .get(current)
                    .and_then(|item| item.parent.as_ref());
            }
            inside.extend(chain.into_iter().map(|id| (id.clone(), found)));
        }
        self.items.retain(|id, _| inside.get(id) == Some(&true));
        Some(self.items)
    }
}

impl View {
    fn tree(&self) -> Tree {
        let items: BTreeMap<_, _> = self
            .seen
            .iter()
            .map(|(id, seen)| (id.clone(), seen.item.clone()))
            .collect();
        Tree {
            paths: items
                .values()
                .filter_map(|item| Some((item.path.clone()?, item.id.clone())))
                .collect(),
            items,
        }
    }
}

fn failure(step: Step, error: CloudError) -> RemoteObserveFailure {
    RemoteObserveFailure {
        kind: match error.kind {
            CloudErrorKind::AuthorizationRequired => RemoteObserverError::AuthorizationRequired,
            CloudErrorKind::PermissionDenied => RemoteObserverError::PermissionDenied,
            CloudErrorKind::CursorExpired => RemoteObserverError::InvalidCursor,
            CloudErrorKind::Unavailable | CloudErrorKind::QuotaExceeded => {
                RemoteObserverError::Unavailable
            }
            _ => RemoteObserverError::IncompleteCoverage,
        },
        // The feed stays where the last accepted page left it.
        resumable: error.retryable() || error.kind == CloudErrorKind::AuthorizationRequired,
        pages_read: 0,
        provider: Some(Box::new(ProviderFailure {
            category: format!("{:?}", error.kind),
            step,
            http_status: error.status,
            reason: error.reason,
            retry_after_seconds: error.retry_after_seconds,
        })),
    }
}

impl RemoteObserver for CloudObserver {
    fn observe<'a>(
        &'a self,
        request: RemoteObserveRequest,
        session: &'a dyn AuthorizedSession,
        cancel: &'a CancellationToken,
        activity: RemoteActivity<'a>,
    ) -> RemoteObserverFuture<'a> {
        Box::pin(async move {
            let session = session
                .as_any()
                .downcast_ref::<CloudSession>()
                .ok_or(RemoteObserverError::AuthorizationRequired)?;
            let work = self.round(request, &session.token, activity);
            tokio::pin!(work);
            tokio::select! {
                biased;
                _ = cancelled(cancel) => Err(RemoteObserverError::Cancelled.into()),
                result = &mut work => result,
            }
        })
    }

    fn checkpoint(&self) -> RemoteCheckpointFuture<'_> {
        Box::pin(async move {
            let state = self.state.lock().await;
            let view = state.view.as_ref().filter(|_| state.feed.is_none())?;
            serde_json::to_string(&Checkpoint {
                version: CHECKPOINT_VERSION,
                root: view.root.clone(),
                cursor: view.cursor.clone(),
                present: view.seen.values().map(|seen| (**seen).clone()).collect(),
                deleted: state
                    .deleted
                    .iter()
                    .filter_map(|id| self.ledger.deleted(id))
                    .map(|seen| (*seen).clone())
                    .collect(),
            })
            .ok()
        })
    }

    fn checkpoint_revision(&self) -> RemoteRevisionFuture<'_> {
        Box::pin(async move { Some(self.state.lock().await.revision) })
    }

    fn forgets_deletions(&self) -> bool {
        true
    }

    fn recall_deletions(&self, deletions: Vec<RemoteState>) {
        self.ledger.recall(&deletions);
    }

    fn restore(&self, payload: String) -> RemoteRestoreFuture<'_> {
        Box::pin(async move {
            let Ok(checkpoint) = serde_json::from_str::<Checkpoint>(&payload) else {
                return false;
            };
            let mut state = self.state.lock().await;
            if state.view.is_some()
                || state.feed.is_some()
                || checkpoint.version != CHECKPOINT_VERSION
                || checkpoint.root.id != self.config.remote_root_id
                || checkpoint.cursor.is_empty()
            {
                return false;
            }
            state.deleted = checkpoint
                .deleted
                .iter()
                .map(|seen| seen.item.id.clone())
                .collect();
            state.view = Some(View {
                root: checkpoint.root,
                cursor: checkpoint.cursor,
                seen: self
                    .ledger
                    .restore(checkpoint.present, checkpoint.deleted)
                    .into_iter()
                    .map(|seen| (seen.item.id.clone(), seen))
                    .collect(),
            });
            true
        })
    }
}

/// Changes when the same answers of the service are described differently, so that everything
/// is read again. In version 1, documents of the service were unsupported items.
const CHECKPOINT_VERSION: u32 = 2;

/// A drained view with the feed position it is current at, and the last known metadata of
/// the deleted items the Engine still tracks, which the service no longer reports.
#[derive(serde::Serialize, serde::Deserialize)]
struct Checkpoint {
    version: u32,
    root: Item,
    cursor: String,
    present: Vec<Seen>,
    deleted: Vec<Seen>,
}

impl CloudObserver {
    async fn root(
        &self,
        token: &str,
        activity: RemoteActivity<'_>,
    ) -> Result<Item, RemoteObserveFailure> {
        let root = activity
            .response(
                Step::ValidateAccess,
                self.service
                    .storage
                    .item(token, &self.config.remote_root_id),
            )
            .await
            .map_err(|error| failure(Step::ValidateAccess, error))?;
        if root.kind != ItemKind::Folder {
            return Err(RemoteObserverError::IncompleteCoverage.into());
        }
        Ok(root)
    }

    async fn round(
        &self,
        request: RemoteObserveRequest,
        token: &str,
        activity: RemoteActivity<'_>,
    ) -> Result<RemoteObserveResult, RemoteObserveFailure> {
        let waiting = activity.state_lock();
        let mut state = self.state.lock().await;
        waiting.finish(true);
        let budget = request.page_budget.unwrap_or(16).min(64);
        if budget == 0 {
            return Err(RemoteObserverError::IncompleteCoverage.into());
        }
        if request.mode != RemoteObserveMode::Incremental {
            state.revision += 1;
            state.feed = None;
        }
        let root = self.root(token, activity).await?;
        // A feed bound to a path is not valid for the folder's next path.
        if state
            .feed
            .as_ref()
            .is_some_and(|feed| feed.root.path != root.path)
        {
            state.feed = None;
        }
        let mut feed = match state.feed.take() {
            Some(feed) => feed,
            None => {
                let view = state.view.as_ref().filter(|view| {
                    request.mode == RemoteObserveMode::Incremental && view.root.path == root.path
                });
                Feed {
                    root: root.clone(),
                    complete: view.is_none(),
                    cursor: view.map(|view| view.cursor.clone()),
                    changes: Vec::new(),
                    tree: Tree::default(),
                    ticket: Ticket::default(),
                    pages: 0,
                    received: 0,
                }
            }
        };
        let step = if feed.complete {
            Step::List
        } else {
            Step::Changes
        };
        let mut pages = 0;
        let drained = loop {
            if pages == budget {
                break false;
            }
            let known = state.view.as_ref().map_or(0, |view| view.seen.len());
            activity.position(pages == 0, || feed.position(known, pages));
            feed.ticket = self.ledger.ticket();
            let page = activity
                .response(
                    step,
                    self.service
                        .storage
                        .changes(token, &root, feed.cursor.as_deref()),
                )
                .await;
            let page = match page {
                Ok(page) => page,
                Err(error) => {
                    if error.kind == CloudErrorKind::CursorExpired {
                        // The next round reads the whole scope again. The ledger keeps every
                        // revision, so only real differences are published.
                        activity
                            .verifying(Step::Recover(Recovery::InvalidContinuation), None)
                            .finish(false);
                        state.revision += 1;
                        state.view = None;
                    } else {
                        state.feed = Some(feed);
                    }
                    return Err(RemoteObserveFailure {
                        pages_read: pages,
                        ..failure(step, error)
                    });
                }
            };
            if page.cursor.is_empty() || (page.more && feed.cursor.as_ref() == Some(&page.cursor)) {
                return Err(RemoteObserverError::InvalidCursor.into());
            }
            pages += 1;
            feed.pages += 1;
            feed.received += page.changes.len() as u64;
            if feed.complete {
                page.changes
                    .into_iter()
                    .for_each(|change| feed.tree.apply(change));
            } else {
                feed.changes.extend(page.changes);
            }
            if feed.tree.items.len().max(feed.changes.len()) > MAX_ITEMS {
                activity
                    .verifying(Step::Recover(Recovery::Budget), None)
                    .finish(false);
                return Err(RemoteObserverError::IncompleteCoverage.into());
            }
            feed.cursor = Some(page.cursor);
            if !page.more {
                break true;
            }
        };
        let known = state.view.as_ref().map_or(0, |view| view.seen.len());
        activity.position(true, || feed.position(known, pages));
        // An operation read a changed item while the last page was on its way. Which of the
        // two states is newer is only known after the feed is asked once more.
        if !drained || feed.disagrees(&self.ledger) {
            state.feed = Some(feed);
            return Ok(self.result(Vec::new(), ObservationCoverage::Partial, true));
        }
        let changed = match self.publish(&mut state, feed, activity) {
            Ok(changed) => changed,
            Err(recovery) => {
                activity
                    .verifying(Step::Recover(recovery), None)
                    .finish(false);
                state.revision += 1;
                state.view = None;
                return Err(RemoteObserverError::IncompleteCoverage.into());
            }
        };
        self.deliver(&mut state, request, changed, token, activity)
            .await
    }

    /// Replaces the view with the result of a drained feed. Returns the changed identities
    /// with the kind of change, or None after a complete reading of a scope never seen.
    fn publish(
        &self,
        state: &mut State,
        feed: Feed,
        activity: RemoteActivity<'_>,
    ) -> Result<BTreeMap<RemoteId, ObservationKind>, Recovery> {
        let Feed {
            root,
            complete,
            cursor,
            changes,
            tree,
            ticket,
            ..
        } = feed;
        let cursor = cursor.ok_or(Recovery::InvalidContinuation)?;
        let delivered: BTreeSet<_> = changes
            .iter()
            .filter_map(|change| match change {
                Change::Present(item) => Some(item.id.clone()),
                _ => None,
            })
            .collect();
        let items = if complete {
            tree.within(&root)
        } else {
            let view = state.view.as_mut().ok_or(Recovery::CaptureRequired)?;
            if changes.is_empty() {
                if view.cursor != cursor {
                    view.cursor = cursor;
                    state.revision += 1;
                }
                return Ok(BTreeMap::new());
            }
            let mut tree = view.tree();
            changes.into_iter().for_each(|change| tree.apply(change));
            let arrived: Vec<_> = delivered
                .iter()
                .filter(|id| !view.seen.contains_key(id))
                .collect();
            if tree.misses_children(&arrived) {
                return Err(Recovery::CaptureRequired);
            }
            tree.within(&root)
        }
        .ok_or(Recovery::Coverage)?;
        let total = items.len();
        let normalizing = activity.verifying(Step::Normalize, Some(total));
        let previous = state.view.take();
        let mut changed = BTreeMap::new();
        let mut seen = BTreeMap::new();
        for (index, (id, item)) in items.into_iter().enumerate() {
            let old = previous.as_ref().and_then(|view| view.seen.get(&id));
            let current = match old {
                Some(old) if !complete && !delivered.contains(&id) => old.clone(),
                _ => {
                    let current = match self.ledger.observe(item, None, ticket) {
                        Ok(current) => current,
                        // Read directly in the meantime; the feed reports that change next.
                        Err(Superseded) => match self.ledger.present(&id) {
                            Some(current) => current,
                            None => continue,
                        },
                    };
                    if old.is_none_or(|old| old.version != current.version) && previous.is_some() {
                        changed.insert(id.clone(), observation_kind(old, &current));
                    }
                    current
                }
            };
            seen.insert(id, current);
            normalizing.advance(index + 1);
        }
        normalizing.complete(total);
        state.revision += 1;
        state.view = Some(View { root, cursor, seen });
        Ok(changed)
    }

    /// Answers a round from the published view and every tracked identity missing from it.
    async fn deliver(
        &self,
        state: &mut State,
        request: RemoteObserveRequest,
        changed: BTreeMap<RemoteId, ObservationKind>,
        token: &str,
        activity: RemoteActivity<'_>,
    ) -> Result<RemoteObserveResult, RemoteObserveFailure> {
        let view = state
            .view
            .as_ref()
            .ok_or(RemoteObserverError::IncompleteCoverage)?;
        let missing: Vec<_> = request
            .known_remote_ids
            .iter()
            .filter(|id| !view.seen.contains_key(id) && **id != self.config.remote_root_id)
            .collect();
        let deleted: BTreeSet<_> = missing
            .iter()
            .filter(|id| self.ledger.deleted(id).is_some())
            .map(|id| (*id).clone())
            .collect();
        let quiet =
            changed.is_empty() && deleted.len() == missing.len() && deleted == state.deleted;
        if quiet && request.held_revision == Some(state.revision) {
            let mut result = self.result(Vec::new(), ObservationCoverage::Complete, false);
            result.quiet_revision = Some(state.revision);
            result.unchanged = true;
            return Ok(result);
        }
        let mut observations: Vec<_> = view
            .seen
            .iter()
            .map(|(id, seen)| {
                self.observation(
                    seen,
                    FileState::Present,
                    changed
                        .get(id)
                        .copied()
                        .unwrap_or(ObservationKind::Snapshot),
                )
            })
            .collect();
        let verifying = activity.verifying(Step::VerifyKnown, Some(missing.len()));
        let mut answered = BTreeSet::new();
        for (index, id) in missing.iter().enumerate() {
            let observation = self.probe(token, id, view, activity).await;
            if observation.state == FileState::Absent {
                answered.insert((*id).clone());
            }
            observations.push(observation);
            verifying.advance(index + 1);
        }
        verifying.complete(missing.len());
        if state.deleted != answered {
            state.deleted = answered;
            state.revision += 1;
        }
        let mut result = self.result(observations, ObservationCoverage::Complete, false);
        result.quiet_revision = quiet.then_some(state.revision);
        Ok(result)
    }

    /// Why a tracked item is not in the scope. A failed read is never evidence of deletion.
    async fn probe(
        &self,
        token: &str,
        id: &RemoteId,
        view: &View,
        activity: RemoteActivity<'_>,
    ) -> RemoteObservation {
        if let Some(seen) = self.ledger.deleted(id) {
            return self.observation(&seen, FileState::Absent, ObservationKind::Removed);
        }
        let read = |id: RemoteId| async move {
            activity
                .response(Step::Metadata, self.service.storage.item(token, &id))
                .await
        };
        let ticket = self.ledger.ticket();
        let item = match read(id.clone()).await {
            Ok(item) => item,
            Err(error) if error.kind == CloudErrorKind::NotFound => {
                return match self.ledger.remove(id, None, ticket) {
                    Ok(Some(seen)) => {
                        self.observation(&seen, FileState::Absent, ObservationKind::Removed)
                    }
                    // The service keeps no metadata of deleted items to describe this one.
                    Ok(None) => self.unidentified(id, FileState::Absent),
                    Err(Superseded) => self.unidentified(id, FileState::Unknown),
                };
            }
            Err(error) => {
                let mut value = self.unidentified(id, FileState::Unavailable);
                if error.kind == CloudErrorKind::PermissionDenied {
                    value.capabilities = Evidence::PermissionDenied;
                }
                return value;
            }
        };
        let Ok(seen) = self.ledger.observe(item, None, ticket) else {
            return self.unidentified(id, FileState::Unknown);
        };
        let mut parent = seen.item.parent.clone();
        for _ in 0..MAX_DEPTH {
            let Some(next) = parent else {
                return self.observation(&seen, FileState::OutsideScope, ObservationKind::Moved);
            };
            // Created or restored after the feed was read, which reports it next.
            if next == self.config.remote_root_id || view.seen.contains_key(&next) {
                return self.observation(&seen, FileState::Present, ObservationKind::Snapshot);
            }
            match read(next).await {
                Ok(folder) => parent = folder.parent,
                Err(_) => break,
            }
        }
        self.unidentified(id, FileState::Unknown)
    }

    fn observation(
        &self,
        seen: &Seen,
        state: FileState,
        kind: ObservationKind,
    ) -> RemoteObservation {
        let observed_at = crate::detectors::observation::scanner::now();
        let evidence = seen.state(state != FileState::Absent);
        RemoteObservation {
            account_id: self.config.account_id.clone(),
            provider_id: self.config.provider_id.clone(),
            sync_root_id: self.config.sync_root_id.clone(),
            state,
            remote_id: evidence.id.clone(),
            name: evidence.name,
            parents: evidence.parents,
            mime_type: evidence.mime_type,
            size: evidence.size,
            checksum: evidence.checksum,
            version: evidence.version,
            modified_time: seen
                .item
                .modified
                .map_or(Evidence::NotCollected, Evidence::Known),
            trashed: evidence.trashed,
            capabilities: evidence.capabilities,
            observed_at,
            coverage: ObservationCoverage::Complete,
            page_token: None,
            event: Some(ObservationEvent {
                origin: ObservationOrigin::Remote,
                kind,
                observed_at,
                old_path: None,
                new_path: None,
                remote_id: evidence.id,
                move_cookie: None,
            }),
        }
    }

    fn unidentified(&self, id: &RemoteId, state: FileState) -> RemoteObservation {
        RemoteObservation {
            account_id: self.config.account_id.clone(),
            provider_id: self.config.provider_id.clone(),
            sync_root_id: self.config.sync_root_id.clone(),
            state,
            remote_id: Some(id.clone()),
            name: Evidence::NotCollected,
            parents: Evidence::NotCollected,
            mime_type: Evidence::NotCollected,
            size: Evidence::NotCollected,
            checksum: Evidence::NotCollected,
            version: Evidence::NotCollected,
            modified_time: Evidence::NotCollected,
            trashed: Evidence::NotCollected,
            capabilities: Evidence::Unavailable,
            observed_at: crate::detectors::observation::scanner::now(),
            coverage: ObservationCoverage::Complete,
            page_token: None,
            event: None,
        }
    }

    fn result(
        &self,
        mut observations: Vec<RemoteObservation>,
        coverage: ObservationCoverage,
        has_more: bool,
    ) -> RemoteObserveResult {
        observations.retain(|item| {
            !matches!(&item.name, Evidence::Known(name)
                if crate::projections::libreoffice_lock_name(name.as_ref()))
        });
        RemoteObserveResult {
            observations,
            coverage,
            continuation: None,
            has_more,
            quiet_revision: None,
            unchanged: false,
        }
    }
}

impl Feed {
    /// Whether an item last reported by this feed was recorded differently since the last
    /// page was requested.
    fn disagrees(&self, ledger: &Ledger) -> bool {
        let mut last = BTreeMap::new();
        for change in &self.changes {
            match change {
                Change::Present(item) => last.insert(&item.id, item),
                Change::Removed(id) => last.remove(id),
                Change::RemovedPath(_) => None,
            };
        }
        last.into_values()
            .chain(self.tree.items.values())
            .any(|item| ledger.supersedes(item, self.ticket))
    }

    fn position(&self, known: usize, round_pages: u64) -> Position {
        Position {
            path: None,
            displayed_pages: round_pages,
            counts: if self.complete {
                Collection::Capture {
                    requested: self.pages + 1,
                    received: self.pages,
                    collected: self.tree.items.len() as u64,
                    directories_completed: 0,
                    directories_pending: 0,
                }
            } else {
                Collection::Changes {
                    requested: self.pages + 1,
                    received: self.pages,
                    processed: self.received,
                    known: known as u64,
                }
            },
        }
    }
}

fn observation_kind(previous: Option<&Arc<Seen>>, current: &Seen) -> ObservationKind {
    let Some(old) = previous.map(|seen| &seen.item) else {
        return ObservationKind::Created;
    };
    let new = &current.item;
    if old.parent != new.parent {
        ObservationKind::Moved
    } else if old.name != new.name {
        ObservationKind::Renamed
    } else if old.digest != new.digest || old.size != new.size {
        ObservationKind::Modified
    } else {
        ObservationKind::MetadataChanged
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn item(id: &str, path: &str, kind: ItemKind) -> Item {
        Item {
            id: RemoteId(id.into()),
            name: path.rsplit('/').next().unwrap().into(),
            parent: None,
            kind,
            size: None,
            digest: None,
            tag: String::new(),
            modified: None,
            path: Some(path.into()),
            children: None,
            read_only: false,
        }
    }

    fn placed(tree: Tree) -> Vec<(String, String)> {
        tree.within(&item("root", "", ItemKind::Folder))
            .expect("every folder is known")
            .into_values()
            .map(|item| (item.id.0, item.parent.unwrap().0))
            .collect()
    }

    fn pairs(values: &[(&str, &str)]) -> Vec<(String, String)> {
        values
            .iter()
            .map(|(id, parent)| ((*id).into(), (*parent).into()))
            .collect()
    }

    #[test]
    fn a_folder_moved_by_path_keeps_its_children_and_their_identities() {
        let mut tree = Tree::default();
        for change in [
            Change::Present(item("a", "/a", ItemKind::Folder)),
            Change::Present(item("f", "/a/f", ItemKind::File)),
            Change::Present(item("ab", "/ab", ItemKind::File)),
            Change::RemovedPath("/a".into()),
            Change::Present(item("a", "/b", ItemKind::Folder)),
            Change::Present(item("f", "/b/f", ItemKind::File)),
        ] {
            tree.apply(change);
        }
        assert_eq!(
            placed(tree),
            pairs(&[("a", "root"), ("ab", "root"), ("f", "a")])
        );
    }

    #[test]
    fn a_late_removal_of_the_old_path_does_not_remove_the_moved_item() {
        let mut tree = Tree::default();
        tree.apply(Change::Present(item("f", "/old", ItemKind::File)));
        tree.apply(Change::Present(item("f", "/new", ItemKind::File)));
        tree.apply(Change::RemovedPath("/old".into()));
        assert_eq!(placed(tree), pairs(&[("f", "root")]));
    }

    #[test]
    fn a_file_replaces_a_folder_and_everything_below_it() {
        let mut tree = Tree::default();
        tree.apply(Change::Present(item("d", "/x", ItemKind::Folder)));
        tree.apply(Change::Present(item("f", "/x/f", ItemKind::File)));
        tree.apply(Change::Present(item("n", "/x", ItemKind::File)));
        assert_eq!(placed(tree), pairs(&[("n", "root")]));
    }

    #[test]
    fn identities_outside_the_root_are_dropped_and_missing_folders_are_reported() {
        let by_id = |id: &str, parent: &str| Item {
            parent: Some(RemoteId(parent.into())),
            path: None,
            ..item(id, id, ItemKind::Folder)
        };
        let mut tree = Tree::default();
        for value in [
            by_id("in", "scope"),
            by_id("deep", "in"),
            by_id("out", "drive"),
            by_id("loop", "loop"),
        ] {
            tree.apply(Change::Present(value));
        }
        let kept = tree.within(&by_id("scope", "drive")).unwrap();
        assert_eq!(kept.len(), 2);

        let mut orphan = Tree::default();
        orphan.apply(Change::Present(item("f", "/missing/f", ItemKind::File)));
        assert!(orphan.within(&item("root", "", ItemKind::Folder)).is_none());
    }
}
