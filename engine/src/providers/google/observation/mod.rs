//! Google read-only observation with incremental file evidence and scoped recovery.
mod normalize;
use crate::detectors::observation::remote::activity::{
    Collection, Position, Recovery, RemoteActivity, Step,
};
use crate::detectors::observation::remote::{interfaces::*, models::*};
use crate::detectors::observation::{ObservationCoverage, RemoteObservation};
use crate::{models::*, providers::google::*};
use std::{
    any::Any,
    collections::{BTreeMap, BTreeSet, VecDeque},
    time::{Duration, Instant, SystemTime},
};
use tokio::sync::Mutex;
const FIELDS: &str =
    "id,name,parents,mimeType,size,sha256Checksum,md5Checksum,headRevisionId,version,modifiedTime,trashed,capabilities";
const FOLDER: &str = "application/vnd.google-apps.folder";
const AUDIT_INTERVAL: Duration = Duration::from_secs(30);
/// A full listing grows with the Drive; audits may use at most a tenth of observation time,
/// so the change feed can confirm operations between them on large accounts.
const AUDIT_COST_RATIO: u32 = 9;
const MAX_AUDIT_INTERVAL: Duration = Duration::from_secs(60 * 60);
/// Initial item capacity of one scope; it doubles as larger scopes are observed.
const INITIAL_ITEMS: usize = 100_000;
/// Most items kept for one scope; a larger scope is reported as incomplete.
const MAX_ITEMS: usize = 1_600_000;
/// Opaque authorized adapter bound to the account that acquired this session through Accounts.
pub(crate) struct GoogleObserverSession {
    pub account_id: AccountId,
    pub provider_id: ProviderId,
    pub session: GoogleSession,
}
impl AuthorizedSession for GoogleObserverSession {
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
/// Factory registration for the Google specialist; no implicit fallback to this provider.
pub(crate) struct GoogleObserverProvider {
    pub client: GoogleDriveClient,
}
impl RemoteObserverProvider for GoogleObserverProvider {
    fn create(
        &self,
        config: RemoteObserverConfig,
    ) -> Result<Box<dyn RemoteObserver>, RemoteObserverError> {
        if config.provider_id.0 != "google" {
            return Err(RemoteObserverError::UnsupportedProvider);
        }
        Ok(Box::new(GoogleObserver {
            config,
            client: self.client.clone(),
            state: Mutex::new(State::default()),
        }))
    }
}
struct GoogleObserver {
    config: RemoteObserverConfig,
    client: GoogleDriveClient,
    state: Mutex<State>,
}
struct State {
    content_required: Option<BTreeSet<RemoteId>>,
    /// Known items that became content-relevant after they were observed.
    content_pending: BTreeSet<RemoteId>,
    item_limit: usize,
    last_full: Option<Instant>,
    /// Wall-clock time of the last full listing, kept in checkpoints across restarts.
    listed_at: Option<SystemTime>,
    audit_interval: Duration,
    known: BTreeMap<RemoteId, RemoteObservation>,
    cursor: Option<String>,
    capture: Option<Capture>,
    feed_token: Option<String>,
    feed_files: Option<BTreeMap<RemoteId, GoogleFile>>,
    feed_seen: BTreeSet<String>,
    feed_progress: FeedProgress,
    has_snapshot: bool,
    /// Advances whenever a fact stored in a checkpoint may have changed, so an
    /// unchanged view is not serialized again.
    revision: u64,
}
impl Default for State {
    fn default() -> Self {
        Self {
            content_required: None,
            content_pending: BTreeSet::new(),
            item_limit: INITIAL_ITEMS,
            last_full: None,
            listed_at: None,
            audit_interval: AUDIT_INTERVAL,
            has_snapshot: false,
            known: BTreeMap::new(),
            capture: None,
            cursor: None,
            feed_token: None,
            feed_files: Some(BTreeMap::new()),
            feed_seen: BTreeSet::new(),
            feed_progress: FeedProgress::default(),
            revision: 0,
        }
    }
}
#[derive(Default)]
struct FeedProgress {
    requested: u64,
    received: u64,
    processed: u64,
}

impl FeedProgress {
    fn position(&self, known: usize, round_pages: u64) -> Position {
        Position {
            path: None,
            displayed_pages: round_pages,
            counts: Collection::Changes {
                requested: self.requested,
                received: self.received,
                processed: self.processed,
                known: known as u64,
            },
        }
    }
}

struct Capture {
    started: Instant,
    checkpoint: String,
    pages_read: usize,
    pages_requested: u64,
    folders: VecDeque<RemoteId>,
    page: Option<String>,
    pages: BTreeSet<(RemoteId, String)>,
    visited: BTreeSet<RemoteId>,
    items: BTreeMap<RemoteId, RemoteObservation>,
}
impl Capture {
    fn position(&self, parent: Option<&RemoteId>, root: &RemoteId) -> Position {
        Position {
            path: parent.and_then(|parent| remote_path(parent, root, &self.items)),
            displayed_pages: self.pages_read as u64,
            counts: Collection::Capture {
                requested: self.pages_requested,
                received: self.pages_read as u64,
                collected: self.items.len() as u64,
                directories_completed: self.visited.len().saturating_sub(self.folders.len()) as u64,
                directories_pending: self.folders.len() as u64,
            },
        }
    }
}
impl RemoteObserver for GoogleObserver {
    fn observe<'a>(
        &'a self,
        request: RemoteObserveRequest,
        session: &'a dyn AuthorizedSession,
        cancel: &'a CancellationToken,
        activity: RemoteActivity<'a>,
    ) -> RemoteObserverFuture<'a> {
        Box::pin(async move {
            if request.scope.account_id != self.config.account_id
                || request.scope.provider_id != self.config.provider_id
                || request.scope.sync_root_id != self.config.sync_root_id
                || request.scope.remote_root_id != self.config.remote_root_id
                || session.account_id() != &self.config.account_id
                || session.provider_id() != &self.config.provider_id
            {
                return Err(RemoteObserverError::AuthorizationRequired.into());
            }
            let session = session
                .as_any()
                .downcast_ref::<GoogleObserverSession>()
                .ok_or(RemoteObserverError::AuthorizationRequired)?;
            if session.session.account_id != self.config.account_id.0 {
                return Err(RemoteObserverError::AuthorizationRequired.into());
            }
            let work = self.round(request, &session.session, activity);
            tokio::pin!(work);
            tokio::select! {biased;_=cancelled(cancel)=>Err(RemoteObserverError::Cancelled.into()),result=&mut work=>result}
        })
    }

    fn checkpoint(&self) -> RemoteCheckpointFuture<'_> {
        Box::pin(async move {
            let state = self.state.lock().await;
            // Only a drained feed holds a complete view that matches its cursor.
            if !state.has_snapshot || state.capture.is_some() || state.feed_token.is_some() {
                return None;
            }
            let checkpoint = Checkpoint {
                version: CHECKPOINT_VERSION,
                remote_root_id: self.config.remote_root_id.clone(),
                cursor: state.cursor.clone()?,
                known: state
                    .known
                    .iter()
                    .map(|(id, value)| (id.clone(), value.clone()))
                    .collect(),
                content_required: state.content_required.clone(),
                content_pending: state.content_pending.clone(),
                listed_at: state
                    .listed_at?
                    .duration_since(SystemTime::UNIX_EPOCH)
                    .ok()?
                    .as_secs(),
                audit_interval: state.audit_interval.as_secs(),
            };
            serde_json::to_string(&checkpoint).ok()
        })
    }

    fn checkpoint_revision(&self) -> RemoteRevisionFuture<'_> {
        Box::pin(async move { Some(self.state.lock().await.revision) })
    }

    fn restore(&self, payload: String) -> RemoteRestoreFuture<'_> {
        Box::pin(async move {
            let Ok(checkpoint) = serde_json::from_str::<Checkpoint>(&payload) else {
                return false;
            };
            let mut state = self.state.lock().await;
            if state.has_snapshot
                || state.cursor.is_some()
                || checkpoint.version != CHECKPOINT_VERSION
                || checkpoint.remote_root_id != self.config.remote_root_id
                || checkpoint.cursor.is_empty()
                || checkpoint
                    .known
                    .iter()
                    .any(|(id, value)| value.remote_id.as_ref() != Some(id))
            {
                return false;
            }
            // A checkpoint larger than the initial capacity is resumed, not relisted.
            let Some(item_limit) = capacity(state.item_limit, checkpoint.known.len()) else {
                return false;
            };
            state.item_limit = item_limit;
            let listed_at = SystemTime::UNIX_EPOCH + Duration::from_secs(checkpoint.listed_at);
            // The change feed replays every change after the cursor, whatever its age, so
            // a restart resumes from it. The periodic listing audit, a safety net against
            // incomplete feed evidence, is scheduled one interval after the resume.
            crate::performance::event("google_checkpoint_restored", checkpoint.known.len());
            state.known = checkpoint.known.into_iter().collect();
            state.cursor = Some(checkpoint.cursor);
            state.content_required = checkpoint.content_required;
            state.content_pending = checkpoint.content_pending;
            state.listed_at = Some(listed_at);
            state.last_full = Some(Instant::now());
            state.audit_interval = Duration::from_secs(checkpoint.audit_interval)
                .clamp(AUDIT_INTERVAL, MAX_AUDIT_INTERVAL);
            state.has_snapshot = true;
            true
        })
    }
}

const CHECKPOINT_VERSION: u32 = 1;

/// A complete remote view with the change-feed position it is current at. Google page
/// tokens do not expire; an invalid one is recovered by a full listing.
#[derive(serde::Serialize, serde::Deserialize)]
struct Checkpoint {
    version: u32,
    remote_root_id: RemoteId,
    cursor: String,
    known: Vec<(RemoteId, RemoteObservation)>,
    content_required: Option<BTreeSet<RemoteId>>,
    content_pending: BTreeSet<RemoteId>,
    listed_at: u64,
    audit_interval: u64,
}
impl GoogleObserver {
    async fn root(
        &self,
        session: &GoogleSession,
        activity: RemoteActivity<'_>,
    ) -> Result<(), RemoteObserveFailure> {
        let file = activity
            .response(
                Step::ValidateAccess,
                self.client.files_get(
                    session,
                    &FileId(self.config.remote_root_id.0.clone()),
                    FileGetOptions {
                        fields: Some(FieldMask(FIELDS.into())),
                        supports_all_drives: Some(true),
                        ..Default::default()
                    },
                ),
            )
            .await
            .map_err(|error| failure(Step::ValidateAccess, error))?;
        let validation = activity.verifying(Step::ValidateAccess, None);
        if file.id.as_ref().map(|id| id.0.as_str()) != Some(self.config.remote_root_id.0.as_str())
            || file.mime_type.as_ref().map(|m| m.0.as_str()) != Some(FOLDER)
            || file.trashed != Some(false)
        {
            validation.finish(false);
            return Err(RemoteObserverError::IncompleteCoverage.into());
        }
        if !file
            .capabilities
            .as_ref()
            .is_some_and(|c| c.can_list_children == Some(true))
        {
            validation.finish(false);
            return Err(RemoteObserverError::PermissionDenied.into());
        }
        validation.finish(true);
        Ok(())
    }
    async fn begin(
        &self,
        session: &GoogleSession,
        activity: RemoteActivity<'_>,
    ) -> Result<Capture, RemoteObserveFailure> {
        let _sample = crate::performance::Sample::begin("google_full_capture_start");
        let started = Instant::now();
        // The checkpoint precedes listing so changes during capture cannot fall into a gap.
        let checkpoint = activity
            .response(
                Step::Checkpoint,
                self.client.changes_get_start_page_token(
                    session,
                    ChangeScopeOptions {
                        supports_all_drives: Some(true),
                        ..Default::default()
                    },
                ),
            )
            .await
            .map_err(|error| failure(Step::Checkpoint, error))?
            .start_page_token;
        if checkpoint.is_empty() {
            return Err(RemoteObserverError::InvalidCursor.into());
        }
        self.root(session, activity).await?;
        Ok(Capture {
            started,
            checkpoint,
            pages_read: 0,
            pages_requested: 0,
            folders: VecDeque::from([self.config.remote_root_id.clone()]),
            page: None,
            pages: BTreeSet::new(),
            visited: BTreeSet::from([self.config.remote_root_id.clone()]),
            items: BTreeMap::new(),
        })
    }
    async fn round(
        &self,
        request: RemoteObserveRequest,
        session: &GoogleSession,
        activity: RemoteActivity<'_>,
    ) -> Result<RemoteObserveResult, RemoteObserveFailure> {
        let waiting = activity.state_lock();
        let mut state = self.state.lock().await;
        waiting.finish(true);
        match capacity(state.item_limit, request.known_remote_ids.len()) {
            Some(limit) => state.item_limit = limit,
            None => {
                activity
                    .verifying(Step::Recover(Recovery::Budget), None)
                    .finish(false);
                return Err(RemoteObserverError::IncompleteCoverage.into());
            }
        }
        let budget = request.page_budget.unwrap_or(16).min(64);
        if budget == 0 {
            return Err(RemoteObserverError::IncompleteCoverage.into());
        }
        // On-demand content requirements grow as items are projected. Only the
        // newly required items need checksums: fetch them instead of relisting.
        let (reset, added) = match (&state.content_required, &request.content_required) {
            (old, new) if old == new => (None, Vec::new()),
            (Some(old), Some(new)) => (None, new.difference(old).cloned().collect()),
            _ => (Some("content_policy"), Vec::new()),
        };
        if !added.is_empty() || state.content_required != request.content_required {
            state.revision += 1;
        }
        state.content_pending.extend(added);
        let reset = reset.or(match request.mode {
            RemoteObserveMode::Initial => Some("initial"),
            RemoteObserveMode::Recovery => Some("recovery"),
            RemoteObserveMode::Incremental => None,
        });
        state.content_required = request.content_required.clone();
        if let Some(reason) = reset {
            crate::performance::event("google_full_capture_reason", reason);
            state.revision += 1;
            state.content_pending.clear();
            state.capture = None;
            state.cursor = None;
            state.feed_token = None;
            state.feed_files = Some(BTreeMap::new());
            state.feed_seen.clear();
        }
        if state.capture.is_none() && state.cursor.is_none() {
            state.capture = Some(self.begin(session, activity).await?);
        }
        let mut item_limit = state.item_limit;
        let mut pages = 0;
        let mut last_read_parent = None;
        if state.capture.is_none() {
            self.root(session, activity).await?;
            if state.feed_token.is_none() {
                state.feed_progress = FeedProgress::default();
            }
            let mut updated = BTreeSet::new();
            while pages < budget {
                state.feed_progress.requested += 1;
                activity.position(pages == 0, || {
                    state.feed_progress.position(state.known.len(), pages)
                });
                let _sample = crate::performance::Sample::begin("google_changes_page");
                let token = state
                    .feed_token
                    .clone()
                    .or_else(|| state.cursor.clone())
                    .ok_or(RemoteObserverError::InvalidCursor)?;
                let response = activity.response(Step::Changes, self.client.changes_list(
                    session,
                    ChangeListOptions {
                        page_token: token.clone(),
                        page_size: Some(100),
                        include_removed: Some(true),
                        include_corpus_removals: Some(true),
                        include_items_from_all_drives: Some(true),
                        supports_all_drives: Some(true),
                        fields: Some(FieldMask(format!("changes(fileId,removed,changeType,file({FIELDS})),nextPageToken,newStartPageToken"))),
                        ..Default::default()
                    },
                )).await;
                let response = match response {
                    Ok(response) => response,
                    Err(error) => {
                        if error.kind == GoogleApiError::ExpiredCursor {
                            activity
                                .verifying(Step::Recover(Recovery::InvalidContinuation), None)
                                .finish(false);
                            state.revision += 1;
                            state.cursor = None;
                            state.feed_token = None;
                            state.feed_seen.clear();
                        }
                        return Err(RemoteObserveFailure {
                            pages_read: pages,
                            ..failure(Step::Changes, error)
                        });
                    }
                };
                pages += 1;
                state.feed_progress.received += 1;
                let processing = activity.verifying(Step::Changes, Some(response.changes.len()));
                let mut processed = 0;
                for change in response.changes {
                    // The feed covers the whole Drive. Changes that never touched this
                    // scope cannot change its listing and must not force a recapture.
                    if self.outside_scope(&change, &state.known) {
                        processed += 1;
                        state.feed_progress.processed += 1;
                        processing.advance(processed);
                        continue;
                    }
                    let Some(files) = &mut state.feed_files else {
                        break;
                    };
                    let accepted = match (
                        change.change_type.as_deref(),
                        change.removed,
                        change.file_id,
                        change.file,
                    ) {
                        (Some("file"), Some(false), Some(id), Some(file))
                            if !id.0.is_empty()
                                && file.id.as_ref() == Some(&id)
                                && files.len() < item_limit =>
                        {
                            files.insert(RemoteId(id.0), file).is_none()
                        }
                        _ => false,
                    };
                    if !accepted {
                        state.feed_files = None;
                    }
                    processed += 1;
                    state.feed_progress.processed += 1;
                    processing.advance(processed);
                }
                processing.complete(processed);
                if let Some(next) = response.next_page_token {
                    if state.feed_seen.len() >= 100_000
                        || next.is_empty()
                        || next == token
                        || !state.feed_seen.insert(next.clone())
                        || response.new_start_page_token.is_some()
                    {
                        activity
                            .verifying(Step::Recover(Recovery::InvalidContinuation), None)
                            .finish(false);
                        return Err(RemoteObserverError::InvalidCursor.into());
                    }
                    state.feed_token = Some(next);
                } else {
                    let next = response
                        .new_start_page_token
                        .filter(|s| !s.is_empty())
                        .ok_or(RemoteObserverError::InvalidCursor)?;
                    let files = state.feed_files.take();
                    if state
                        .last_full
                        .is_none_or(|last| last.elapsed() >= state.audit_interval)
                        || files.as_ref().is_none_or(|files| {
                            state.known.len().saturating_add(
                                files
                                    .keys()
                                    .filter(|id| !state.known.contains_key(*id))
                                    .count(),
                            ) > item_limit
                                || !files
                                    .iter()
                                    .all(|(id, file)| self.leaf_change(id, file, &state.known))
                        })
                    {
                        // Missing or structural change evidence requires a scoped listing.
                        crate::performance::event(
                            "google_full_capture_reason",
                            match &files {
                                None => "feed_unclassified",
                                Some(files) => files
                                    .iter()
                                    .find_map(|(id, file)| {
                                        self.structural_change(id, file, &state.known)
                                    })
                                    .unwrap_or("audit_or_limit"),
                            },
                        );
                        let recovery =
                            activity.verifying(Step::Recover(Recovery::CaptureRequired), None);
                        let capture = self.begin(session, activity).await;
                        recovery.finish(capture.is_ok());
                        state.capture = Some(capture?);
                    } else {
                        let files = files.unwrap_or_default();
                        if !files.is_empty() || state.cursor.as_ref() != Some(&next) {
                            state.revision += 1;
                        }
                        let total = files.len();
                        let normalizing = activity.verifying(Step::Normalize, Some(total));
                        for (index, (id, mut file)) in files.into_iter().enumerate() {
                            let previous = state.known.get(&id);
                            self.fill_sha256(
                                session,
                                &mut file,
                                previous,
                                request.content_required.as_ref(),
                                activity,
                            )
                            .await;
                            let mut value = normalize::observation(
                                file,
                                &self.config,
                                ObservationCoverage::Complete,
                            )?;
                            value.event.as_mut().unwrap().kind = observation_kind(previous, &value);
                            state.known.insert(id.clone(), value);
                            updated.insert(id);
                            normalizing.advance(index + 1);
                        }
                        normalizing.complete(total);
                        state.cursor = Some(next);
                    }
                    state.feed_token = None;
                    state.feed_files = Some(BTreeMap::new());
                    state.feed_seen.clear();
                    break;
                }
            }
            if state.capture.is_none() && state.feed_token.is_none() {
                let pending = std::mem::take(&mut state.content_pending);
                if !pending.is_empty() {
                    state.revision += 1;
                }
                let mut remaining = pending.iter();
                while let Some(id) = remaining.next() {
                    let Some(previous) = state.known.get(id).cloned() else {
                        continue;
                    };
                    if matches!(&previous.mime_type, Evidence::Known(mime) if mime == FOLDER)
                        || request
                            .content_required
                            .as_ref()
                            .is_some_and(|ids| !ids.contains(id))
                    {
                        continue;
                    }
                    let value = match self
                        .refresh_content(session, id, &previous, &request, activity)
                        .await
                    {
                        Ok(value) => value,
                        Err(error) => {
                            state.content_pending.insert(id.clone());
                            state.content_pending.extend(remaining.cloned());
                            return Err(error);
                        }
                    };
                    state.known.insert(id.clone(), value);
                    updated.insert(id.clone());
                }
            }
            if state.capture.is_none() {
                // Nothing changed since the view the caller holds: the feed is drained, no
                // item was updated, the revision is the held one and no persisted identity
                // needs a probe. Materializing the view again would only be discarded.
                let quiet = state.feed_token.is_none()
                    && updated.is_empty()
                    && request.known_remote_ids.iter().all(|id| {
                        state.known.contains_key(id) || id == &self.config.remote_root_id
                    });
                if quiet && request.held_revision == Some(state.revision) {
                    crate::performance::event("google_view_held", state.revision);
                    activity.position(true, || {
                        state.feed_progress.position(state.known.len(), pages)
                    });
                    let mut result = self.result(
                        Vec::new(),
                        ObservationCoverage::Complete,
                        state.cursor.clone(),
                        false,
                        activity,
                    );
                    result.quiet_revision = Some(state.revision);
                    result.unchanged = true;
                    return Ok(result);
                }
                let mut observations: Vec<RemoteObservation> = if state.feed_token.is_none() {
                    let total = state.known.len();
                    let materializing = activity.verifying(Step::Normalize, Some(total));
                    let observations = state
                        .known
                        .values()
                        .cloned()
                        .enumerate()
                        .map(|(index, mut value)| {
                            // A drained change feed proves unchanged known metadata up to this checkpoint.
                            value.observed_at = crate::detectors::observation::scanner::now();
                            value.page_token = state.cursor.clone();
                            value.event.as_mut().unwrap().observed_at = value.observed_at;
                            if value
                                .remote_id
                                .as_ref()
                                .is_none_or(|id| !updated.contains(id))
                            {
                                value.event.as_mut().unwrap().kind = ObservationKind::Snapshot;
                            }
                            materializing.advance(index + 1);
                            value
                        })
                        .collect();
                    materializing.complete(total);
                    observations
                } else {
                    Vec::new()
                };
                if state.feed_token.is_none() {
                    let total = request.known_remote_ids.len();
                    let verifying = activity.verifying(Step::VerifyKnown, Some(total));
                    for (index, id) in request.known_remote_ids.iter().enumerate() {
                        if !state.known.contains_key(id) && id != &self.config.remote_root_id {
                            observations.push(
                                self.probe(session, id.clone(), &state.known, activity)
                                    .await,
                            );
                        }
                        verifying.advance(index + 1);
                    }
                    verifying.complete(total);
                }
                activity.position(true, || {
                    state.feed_progress.position(state.known.len(), pages)
                });
                let mut result = self.result(
                    observations,
                    if state.feed_token.is_some() {
                        ObservationCoverage::Partial
                    } else {
                        ObservationCoverage::Complete
                    },
                    state.feed_token.clone().or(state.cursor.clone()),
                    state.feed_token.is_some(),
                    activity,
                );
                result.quiet_revision = quiet.then_some(state.revision);
                return Ok(result);
            }
        }
        let mut first_full_page = true;
        while pages < budget {
            let State { capture, known, .. } = &mut *state;
            let capture = capture
                .as_mut()
                .ok_or(RemoteObserverError::IncompleteCoverage)?;
            let Some(parent) = capture.folders.front().cloned() else {
                break;
            };
            last_read_parent = Some(parent.clone());
            if capture.pages_read >= 100_000 {
                return Err(RemoteObserverError::IncompleteCoverage.into());
            }
            capture.pages_requested += 1;
            activity.position(std::mem::take(&mut first_full_page), || {
                capture.position(Some(&parent), &self.config.remote_root_id)
            });
            let _sample = crate::performance::Sample::begin("google_full_capture_page");
            let quote = parent.0.replace('\\', "\\\\").replace('\'', "\\'");
            let response = activity
                .response(
                    Step::List,
                    self.client.files_list(
                        session,
                        FileListOptions {
                            q: Some(format!("'{quote}' in parents and trashed = false")),
                            page_token: capture.page.clone(),
                            page_size: Some(100),
                            supports_all_drives: Some(true),
                            include_items_from_all_drives: Some(true),
                            fields: Some(FieldMask(format!(
                                "files({FIELDS}),nextPageToken,incompleteSearch"
                            ))),
                            ..Default::default()
                        },
                    ),
                )
                .await
                .map_err(|error| RemoteObserveFailure {
                    pages_read: pages,
                    ..failure(Step::List, error)
                })?;
            pages += 1;
            capture.pages_read += 1;
            if response.incomplete_search != Some(false) {
                activity
                    .verifying(Step::Recover(Recovery::Coverage), None)
                    .finish(false);
                state.revision += 1;
                state.capture = None;
                state.cursor = None;
                return Err(RemoteObserverError::IncompleteCoverage.into());
            }
            // Validate a page completely before advancing its continuation or staged identities.
            let total = response.files.len();
            let validating = activity.verifying(Step::ValidateItems, Some(total));
            let validated = (|| -> Result<_, RemoteObserverError> {
                let mut items = Vec::new();
                let mut ids = BTreeSet::new();
                for (index, file) in response.files.into_iter().enumerate() {
                    let id = file
                        .id
                        .as_ref()
                        .map(|id| RemoteId(id.0.clone()))
                        .filter(|id| !id.0.is_empty())
                        .ok_or(RemoteObserverError::IncompleteCoverage)?;
                    if id == self.config.remote_root_id
                        || !ids.insert(id.clone())
                        || capture.items.contains_key(&id)
                        || !file
                            .parents
                            .as_ref()
                            .is_some_and(|parents| parents.len() == 1 && parents[0].0 == parent.0)
                        || file.trashed != Some(false)
                    {
                        return Err(RemoteObserverError::IncompleteCoverage);
                    }
                    if file.mime_type.as_ref().map(|m| m.0.as_str()) == Some(FOLDER)
                        && capture.visited.contains(&id)
                    {
                        return Err(RemoteObserverError::IncompleteCoverage);
                    }
                    if file.mime_type.as_ref().map(|m| m.0.as_str()) == Some(FOLDER)
                        && !file
                            .capabilities
                            .as_ref()
                            .is_some_and(|c| c.can_list_children == Some(true))
                    {
                        return Err(RemoteObserverError::IncompleteCoverage);
                    }
                    items.push((id, file));
                    validating.advance(index + 1);
                }
                Ok(items)
            })();
            let items = match validated {
                Ok(items) => {
                    validating.complete(total);
                    items
                }
                Err(error) => {
                    validating.finish(false);
                    return Err(error.into());
                }
            };
            // Grow in place: discarding the pages read so far would only repeat them.
            match capacity(item_limit, capture.items.len() + items.len()) {
                Some(limit) => item_limit = limit,
                None => {
                    activity
                        .verifying(Step::Recover(Recovery::Budget), None)
                        .finish(false);
                    state.revision += 1;
                    state.capture = None;
                    state.cursor = None;
                    return Err(RemoteObserverError::IncompleteCoverage.into());
                }
            }
            if let Some(next) = &response.next_page_token {
                if next.is_empty()
                    || capture.page.as_ref() == Some(next)
                    || !capture.pages.insert((parent.clone(), next.clone()))
                {
                    activity
                        .verifying(Step::Recover(Recovery::InvalidContinuation), None)
                        .finish(false);
                    return Err(RemoteObserverError::InvalidCursor.into());
                }
            }
            let normalizing = activity.verifying(Step::Normalize, Some(total));
            for (index, (id, mut file)) in items.into_iter().enumerate() {
                self.fill_sha256(
                    session,
                    &mut file,
                    known.get(&id),
                    request.content_required.as_ref(),
                    activity,
                )
                .await;
                if file.mime_type.as_ref().map(|m| m.0.as_str()) == Some(FOLDER) {
                    capture.visited.insert(id.clone());
                    capture.folders.push_back(id.clone());
                }
                capture.items.insert(
                    id,
                    normalize::observation(file, &self.config, ObservationCoverage::Partial)?,
                );
                normalizing.advance(index + 1);
            }
            normalizing.complete(total);
            if let Some(next) = response.next_page_token {
                capture.page = Some(next);
            } else {
                capture.folders.pop_front();
                capture.page = None;
            }
            if capture.folders.is_empty() {
                break;
            }
        }
        state.item_limit = item_limit;
        let capture = state
            .capture
            .as_ref()
            .ok_or(RemoteObserverError::IncompleteCoverage)?;
        activity.position(true, || {
            capture.position(last_read_parent.as_ref(), &self.config.remote_root_id)
        });
        if !capture.folders.is_empty() {
            return Ok(self.result(
                Vec::new(),
                ObservationCoverage::Partial,
                Some(capture.checkpoint.clone()),
                true,
                activity,
            ));
        }
        // A missing listing entry does not distinguish trash, loss of access or a move.
        self.root(session, activity).await?;
        let capture = state.capture.take().unwrap();
        let capture_duration = capture.started.elapsed();
        let ids: BTreeSet<_> = state
            .known
            .keys()
            .cloned()
            .chain(request.known_remote_ids)
            .collect();
        match capacity(state.item_limit, ids.len()) {
            Some(limit) => state.item_limit = limit,
            None => {
                activity
                    .verifying(Step::Recover(Recovery::Budget), None)
                    .finish(false);
                return Err(RemoteObserverError::IncompleteCoverage.into());
            }
        }
        let mut observations = Vec::new();
        let total = ids.len();
        let verifying = activity.verifying(Step::VerifyKnown, Some(total));
        for (index, id) in ids.into_iter().enumerate() {
            if !capture.items.contains_key(&id) && id != self.config.remote_root_id {
                observations.push(self.probe(session, id, &capture.items, activity).await);
            }
            verifying.advance(index + 1);
        }
        verifying.complete(total);
        let mut next = capture.items;
        let total = next.len();
        let building = activity.verifying(Step::Normalize, Some(total.saturating_mul(2)));
        for (index, (id, value)) in next.iter_mut().enumerate() {
            value.coverage = ObservationCoverage::Complete;
            value.page_token = Some(capture.checkpoint.clone());
            value.event.as_mut().unwrap().kind = if !state.has_snapshot {
                ObservationKind::Snapshot
            } else {
                observation_kind(state.known.get(id), value)
            };
            building.advance(index + 1);
        }
        // Publish a complete initial/recovery view, so every item receives the final coverage.
        observations.extend(next.values().cloned().enumerate().map(|(index, value)| {
            building.advance(total + index + 1);
            value
        }));
        building.complete(total * 2);
        state.revision += 1;
        state.known = next;
        state.has_snapshot = true;
        state.last_full = Some(Instant::now());
        state.listed_at = Some(SystemTime::now());
        state.audit_interval = audit_interval(capture_duration);
        state.cursor = Some(capture.checkpoint);
        Ok(self.result(
            observations,
            ObservationCoverage::Complete,
            state.cursor.clone(),
            false,
            activity,
        ))
    }
    /// Fast path for a leaf with a known parent and no change to its observed ancestry.
    /// Reads one known item again to fill a checksum that became required.
    async fn refresh_content(
        &self,
        session: &GoogleSession,
        id: &RemoteId,
        previous: &RemoteObservation,
        request: &RemoteObserveRequest,
        activity: RemoteActivity<'_>,
    ) -> Result<RemoteObservation, RemoteObserveFailure> {
        let mut file = activity
            .response(
                Step::Metadata,
                self.client.files_get(
                    session,
                    &FileId(id.0.clone()),
                    FileGetOptions {
                        fields: Some(FieldMask(FIELDS.into())),
                        supports_all_drives: Some(true),
                        ..Default::default()
                    },
                ),
            )
            .await
            .map_err(|error| failure(Step::Metadata, error))?;
        if file.id.as_ref().is_none_or(|value| value.0 != id.0) {
            return Err(RemoteObserverError::IncompleteCoverage.into());
        }
        self.fill_sha256(
            session,
            &mut file,
            Some(previous),
            request.content_required.as_ref(),
            activity,
        )
        .await;
        let mut value = normalize::observation(file, &self.config, ObservationCoverage::Complete)?;
        value.event.as_mut().unwrap().kind = observation_kind(Some(previous), &value);
        Ok(value)
    }

    /// An item never observed in scope whose parents are all outside it. Known
    /// items and anything placed directly under a known folder stay in scope, so
    /// moves into or out of it are still captured.
    fn outside_scope(
        &self,
        change: &GoogleChange,
        known: &BTreeMap<RemoteId, RemoteObservation>,
    ) -> bool {
        let root = &self.config.remote_root_id;
        if change.change_type.as_deref() == Some("drive") {
            return change
                .drive_id
                .as_ref()
                .is_some_and(|drive| drive.0 != root.0);
        }
        let Some(id) = change.file_id.as_ref().filter(|id| !id.0.is_empty()) else {
            return false;
        };
        let id = RemoteId(id.0.clone());
        if &id == root || known.contains_key(&id) || change.change_type.as_deref() != Some("file") {
            return false;
        }
        if change.removed == Some(true) {
            return true;
        }
        let Some(file) = &change.file else {
            return false;
        };
        let Some(parents) = &file.parents else {
            return false;
        };
        !parents.is_empty()
            && parents.iter().all(|parent| {
                let parent = RemoteId(parent.0.clone());
                &parent != root
                    && !known.get(&parent).is_some_and(|folder| {
                        matches!(&folder.mime_type, Evidence::Known(mime) if mime == FOLDER)
                    })
            })
    }

    fn leaf_change(
        &self,
        id: &RemoteId,
        file: &GoogleFile,
        known: &BTreeMap<RemoteId, RemoteObservation>,
    ) -> bool {
        self.structural_change(id, file, known).is_none()
    }

    /// Why a change needs a scoped listing, or None for a leaf change in scope.
    fn structural_change(
        &self,
        id: &RemoteId,
        file: &GoogleFile,
        known: &BTreeMap<RemoteId, RemoteObservation>,
    ) -> Option<&'static str> {
        if id == &self.config.remote_root_id {
            return Some("root");
        }
        if file.trashed != Some(false) {
            return Some("trashed");
        }
        if file.name.is_none() {
            return Some("unnamed");
        }
        if file.mime_type.as_ref().is_none_or(|mime| mime.0 == FOLDER) {
            return Some("folder");
        }
        let Some([parent]) = file.parents.as_deref() else {
            return Some("parents");
        };
        let parent = RemoteId(parent.0.clone());
        if parent != self.config.remote_root_id
            && !known.get(&parent).is_some_and(
                |folder| matches!(&folder.mime_type, Evidence::Known(mime) if mime == FOLDER),
            )
        {
            return Some("unknown_parent");
        }
        let moved = known.get(id).is_some_and(|previous| {
            previous.parents != Evidence::Known(vec![parent])
                || !matches!((&previous.mime_type, &file.mime_type),
                    (Evidence::Known(previous), Some(current)) if *previous == current.0)
        });
        moved.then_some("moved")
    }

    async fn fill_sha256(
        &self,
        session: &GoogleSession,
        file: &mut GoogleFile,
        previous: Option<&RemoteObservation>,
        content_required: Option<&BTreeSet<RemoteId>>,
        activity: RemoteActivity<'_>,
    ) {
        if content_required.is_some_and(|ids| {
            file.id
                .as_ref()
                .is_none_or(|id| !ids.contains(&RemoteId(id.0.clone())))
        }) {
            return;
        }
        if file
            .name
            .as_deref()
            .is_some_and(|name| crate::projections::libreoffice_lock_name(name.as_ref()))
        {
            return;
        }
        let cached = previous.and_then(|old| {
            let (Evidence::Known(version), Evidence::Known(size), Evidence::Known(checksum)) =
                (&old.version, &old.size, &old.checksum)
            else {
                return None;
            };
            (file.version.as_deref()?.parse::<u64>().ok()? == *version
                && file.size.as_deref()?.parse::<u64>().ok()? == *size
                && checksum.algorithm == "sha256")
                .then_some(checksum.value.as_str())
        });
        // Metadata remains available for diagnostics even when media verification fails.
        let _ = activity
            .response(
                Step::VerifyContent,
                self.client.fill_content_sha256(session, file, cached),
            )
            .await;
    }

    /// A failed specific read is never evidence of deletion. Ancestry must reach an
    /// observed external root before an item can be classified as outside scope.
    async fn probe(
        &self,
        session: &GoogleSession,
        id: RemoteId,
        captured: &BTreeMap<RemoteId, RemoteObservation>,
        activity: RemoteActivity<'_>,
    ) -> RemoteObservation {
        let unavailable = |permission: bool| {
            let mut value = normalize::missing(id.clone(), &self.config);
            value.state = if permission {
                FileState::Unavailable
            } else {
                FileState::Unknown
            };
            if permission {
                value.capabilities = Evidence::PermissionDenied;
            }
            value
        };
        let get = |id: RemoteId| async move {
            activity
                .response(
                    Step::Metadata,
                    self.client.files_get(
                        session,
                        &FileId(id.0),
                        FileGetOptions {
                            fields: Some(FieldMask(FIELDS.into())),
                            supports_all_drives: Some(true),
                            ..Default::default()
                        },
                    ),
                )
                .await
        };
        let file = match get(id.clone()).await {
            Ok(file) if file.id.as_ref().is_some_and(|value| value.0 == id.0) => file,
            Ok(_) => return unavailable(false),
            Err(error) => {
                let mut value = unavailable(error.kind == GoogleApiError::PermissionDenied);
                if error.kind != GoogleApiError::NotFoundOrInaccessible {
                    value.state = FileState::Unavailable;
                }
                return value;
            }
        };
        let mut value =
            match normalize::observation(file, &self.config, ObservationCoverage::Complete) {
                Ok(value) => value,
                Err(_) => return unavailable(false),
            };
        if value.trashed == Evidence::Known(true) {
            value.state = FileState::Absent;
            return value;
        }
        if value.trashed != Evidence::Known(false) {
            return unavailable(false);
        }
        let mut parents = value.parents.clone();
        let mut visited = BTreeSet::from([id.clone()]);
        let ancestry = activity.verifying(Step::Ancestry, None);
        let mut resolved = 0;
        let result = async {
            for _ in 0..128 {
                let Evidence::Known(ids) = parents else {
                    return unavailable(false);
                };
                if ids.is_empty() {
                    value.state = FileState::OutsideScope;
                    return value;
                }
                if ids.len() != 1
                    || ids[0] == self.config.remote_root_id
                    || captured.contains_key(&ids[0])
                    || !visited.insert(ids[0].clone())
                {
                    return unavailable(false);
                }
                let parent = match get(ids[0].clone()).await {
                    Ok(parent)
                        if parent.id.as_ref().is_some_and(|value| value.0 == ids[0].0)
                            && parent.trashed == Some(false) =>
                    {
                        parent
                    }
                    Err(error) => {
                        return unavailable(error.kind == GoogleApiError::PermissionDenied)
                    }
                    _ => return unavailable(false),
                };
                resolved += 1;
                ancestry.advance(resolved);
                parents = parent
                    .parents
                    .map(|ids| Evidence::Known(ids.into_iter().map(|id| RemoteId(id.0)).collect()))
                    .unwrap_or(Evidence::NotCollected);
            }
            unavailable(false)
        }
        .await;
        if result.state == FileState::OutsideScope {
            ancestry.complete(resolved);
        } else {
            ancestry.finish(false);
        }
        result
    }
    fn result(
        &self,
        observations: Vec<RemoteObservation>,
        coverage: ObservationCoverage,
        cursor: Option<String>,
        has_more: bool,
        activity: RemoteActivity<'_>,
    ) -> RemoteObserveResult {
        let total = observations.len();
        let filtering = activity.verifying(Step::ValidateItems, Some(total));
        let observations = observations.into_iter().enumerate().filter_map(|(index, item)| {
            let keep = !matches!(&item.name, Evidence::Known(name) if crate::projections::libreoffice_lock_name(name.as_ref()));
            filtering.advance(index + 1);
            keep.then_some(item)
        }).collect();
        filtering.complete(total);
        RemoteObserveResult {
            observations,
            coverage,
            continuation: cursor.map(|value| ProviderCursor {
                provider_id: self.config.provider_id.clone(),
                value,
            }),
            has_more,
            quiet_revision: None,
            unchanged: false,
        }
    }
}
fn observation_kind(
    previous: Option<&RemoteObservation>,
    current: &RemoteObservation,
) -> ObservationKind {
    match previous {
        None => ObservationKind::Created,
        Some(old) if old.parents != current.parents => ObservationKind::Moved,
        Some(old) if old.name != current.name => ObservationKind::Renamed,
        Some(old) if old.checksum != current.checksum || old.size != current.size => {
            ObservationKind::Modified
        }
        Some(old) if old.version != current.version || old.capabilities != current.capabilities => {
            ObservationKind::MetadataChanged
        }
        _ => ObservationKind::Snapshot,
    }
}

/// A refused request leaves the traversal where it was: the same page is requested again.
/// An answer that rejects the request itself, such as an expired page token, or that
/// contradicts what was already read, needs a new traversal.
fn failure(step: Step, error: GoogleApiFailure) -> RemoteObserveFailure {
    let kind = match error.kind {
        GoogleApiError::AuthenticationRequired
        | GoogleApiError::ReauthorizationRequired
        | GoogleApiError::InvalidGrant
        | GoogleApiError::InsufficientScope => RemoteObserverError::AuthorizationRequired,
        GoogleApiError::PermissionDenied => RemoteObserverError::PermissionDenied,
        GoogleApiError::NotFoundOrInaccessible => RemoteObserverError::IncompleteCoverage,
        GoogleApiError::ExpiredCursor | GoogleApiError::InvalidArgument => {
            RemoteObserverError::InvalidCursor
        }
        _ => RemoteObserverError::Unavailable,
    };
    RemoteObserveFailure {
        kind,
        resumable: matches!(
            kind,
            RemoteObserverError::Unavailable
                | RemoteObserverError::PermissionDenied
                | RemoteObserverError::AuthorizationRequired
        ),
        pages_read: 0,
        provider: Some(Box::new(ProviderFailure {
            category: format!("{:?}", error.kind),
            step,
            http_status: error.http_status,
            reason: error.provider_reason,
            retry_after_seconds: error.retry_after_seconds,
        })),
    }
}
/// The doubled capacity that fits `needed` items, or None beyond [`MAX_ITEMS`].
fn capacity(current: usize, needed: usize) -> Option<usize> {
    if needed > MAX_ITEMS {
        return None;
    }
    let mut limit = current.max(1);
    while limit < needed {
        limit = limit.saturating_mul(2);
    }
    Some(limit.min(MAX_ITEMS))
}
fn audit_interval(capture: Duration) -> Duration {
    capture
        .saturating_mul(AUDIT_COST_RATIO)
        .clamp(AUDIT_INTERVAL, MAX_AUDIT_INTERVAL)
}

#[cfg(test)]
mod tests;

/// Resolve only observed parent chains; provider identities are never shown as paths.
fn remote_path(
    id: &RemoteId,
    root: &RemoteId,
    items: &BTreeMap<RemoteId, RemoteObservation>,
) -> Option<Path> {
    let mut id = id.clone();
    let mut names = Vec::new();
    for _ in 0..=128 {
        if &id == root {
            return Some(names.into_iter().rev().collect());
        }
        let item = items.get(&id)?;
        let Evidence::Known(name) = &item.name else {
            return None;
        };
        if name.is_empty()
            || std::path::Path::new(name).components().count() != 1
            || !std::path::Path::new(name)
                .components()
                .all(|c| matches!(c, std::path::Component::Normal(_)))
        {
            return None;
        }
        names.push(name.clone());
        let Evidence::Known(parents) = &item.parents else {
            return None;
        };
        if parents.len() != 1 {
            return None;
        }
        id = parents[0].clone();
    }
    None
}
