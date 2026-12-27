//! Google read-only observation with incremental evidence and scoped recovery.
mod normalize;
use crate::detectors::observation::remote::activity::{
    Collection, Position, Recovery, RemoteActivity, Step,
};
use crate::detectors::observation::remote::{interfaces::*, models::*};
use crate::detectors::observation::{
    models::ObservationScope, ObservationCoverage, RemoteObservation,
};
use crate::{models::*, providers::google::*};
use std::{
    any::Any,
    collections::{BTreeMap, BTreeSet, VecDeque},
    sync::Arc,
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
/// Folders whose contents one request asks for, which keeps its address short.
const FOLDERS_PER_LIST: usize = 40;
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
            scope: config.observation_scope(),
            config,
            client: self.client.clone(),
            state: Mutex::new(State::default()),
        }))
    }
}
/// What a set of changes asks for besides replacing the items it describes.
#[derive(Default)]
struct Plan {
    /// Folders never seen before, whose contents the feed does not report.
    appeared: Vec<RemoteId>,
    /// Items now in the trash.
    gone: BTreeSet<RemoteId>,
}
/// A plan and what the folders that appeared hold.
type Appeared = (Plan, BTreeMap<RemoteId, GoogleFile>);

fn is_folder(item: &RemoteObservation) -> bool {
    matches!(&item.mime_type, Evidence::Known(mime) if mime == FOLDER)
}

fn listable(file: &GoogleFile) -> bool {
    let capabilities = file.capabilities.as_ref();
    capabilities.is_some_and(|c| c.can_list_children == Some(true))
}

/// What is directly inside any of `folders`.
fn inside_any(folders: &BTreeSet<RemoteId>) -> String {
    let clauses: Vec<_> = folders
        .iter()
        .map(|folder| {
            let quoted = folder.0.replace('\\', "\\\\").replace('\'', "\\'");
            format!("'{quoted}' in parents")
        })
        .collect();
    match clauses.as_slice() {
        [only] => format!("{only} and trashed = false"),
        _ => format!("({}) and trashed = false", clauses.join(" or ")),
    }
}

fn listing(query: String, page_token: Option<String>) -> FileListOptions {
    FileListOptions {
        q: Some(query),
        page_token,
        page_size: Some(100),
        supports_all_drives: Some(true),
        include_items_from_all_drives: Some(true),
        fields: Some(FieldMask(format!(
            "files({FIELDS}),nextPageToken,incompleteSearch"
        ))),
        ..Default::default()
    }
}

/// The items that are gone with everything the folders among them held.
fn departed(
    gone: BTreeSet<RemoteId>,
    known: &BTreeMap<RemoteId, Arc<RemoteObservation>>,
) -> BTreeSet<RemoteId> {
    let mut found: BTreeSet<_> = gone
        .into_iter()
        .filter(|id| known.contains_key(id))
        .collect();
    if !found.iter().any(|id| is_folder(&known[id])) {
        return found;
    }
    let mut held: BTreeMap<&RemoteId, Vec<&RemoteId>> = BTreeMap::new();
    for (id, item) in known {
        if let Evidence::Known(parents) = &item.parents {
            for parent in parents {
                held.entry(parent).or_default().push(id);
            }
        }
    }
    let mut folders: Vec<_> = found.iter().cloned().collect();
    while let Some(folder) = folders.pop() {
        for id in held.get(&folder).into_iter().flatten() {
            if found.insert((*id).clone()) {
                folders.push((*id).clone());
            }
        }
    }
    found
}
struct GoogleObserver {
    config: RemoteObserverConfig,
    scope: Arc<ObservationScope>,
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
    /// Shared with the rounds delivered from it, so the caller that retains the last one
    /// adds no copy of its items.
    known: BTreeMap<RemoteId, Arc<RemoteObservation>>,
    /// Recorded items that the service answered to be in the trash or not to have. The feed
    /// reports when one of them returns, so they are not read again in every round.
    deleted: BTreeMap<RemoteId, Arc<RemoteObservation>>,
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
impl State {
    /// A change says that a deleted item may be back. What a folder held in the trash returns
    /// with it, and only the folder is reported.
    fn returned(&mut self, id: &RemoteId) {
        if self.deleted.remove(id).is_some_and(|item| is_folder(&item)) {
            self.deleted.clear();
        }
    }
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
            deleted: BTreeMap::new(),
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
    /// How many of the first folders the current request reads together.
    reading: usize,
    page: Option<String>,
    pages: BTreeSet<(RemoteId, String)>,
    visited: BTreeSet<RemoteId>,
    items: BTreeMap<RemoteId, Arc<RemoteObservation>>,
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
                deleted: state
                    .deleted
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
                    .chain(&checkpoint.deleted)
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
            let scoped = |(id, mut value): (RemoteId, Arc<RemoteObservation>)| {
                // Checkpoints are stored under this scope and do not repeat it per item.
                Arc::make_mut(&mut value).scope = self.scope.clone();
                (id, value)
            };
            state.known = checkpoint.known.into_iter().map(scoped).collect();
            state.deleted = checkpoint.deleted.into_iter().map(scoped).collect();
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

const CHECKPOINT_VERSION: u32 = 2;

/// A complete remote view with the change-feed position it is current at. Google page
/// tokens do not expire; an invalid one is recovered by a full listing.
#[derive(serde::Serialize, serde::Deserialize)]
struct Checkpoint {
    version: u32,
    remote_root_id: RemoteId,
    cursor: String,
    known: Vec<(RemoteId, Arc<RemoteObservation>)>,
    deleted: Vec<(RemoteId, Arc<RemoteObservation>)>,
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
            reading: 0,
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
            state.deleted.clear();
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
                            state.deleted.clear();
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
                    // Leaving the trash for good changes nothing about a deleted item.
                    if let Some(id) = change
                        .file_id
                        .as_ref()
                        .filter(|_| change.removed != Some(true))
                    {
                        state.returned(&RemoteId(id.0.clone()));
                    }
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
                    state.feed_token = None;
                    state.feed_files = Some(BTreeMap::new());
                    state.feed_seen.clear();
                    let audit = state
                        .last_full
                        .is_none_or(|last| last.elapsed() >= state.audit_interval);
                    let plan = match &files {
                        None => Err("feed_unclassified"),
                        Some(_) if audit => Err("audit"),
                        Some(files) => self.plan(files, &state.known),
                    };
                    // Until the folders that appeared are read, the cursor stays where it was: a
                    // failure repeats the same changes.
                    let plan = match plan {
                        Ok(plan) => self
                            .appeared(
                                session,
                                plan,
                                &state.known,
                                budget.saturating_sub(pages),
                                activity,
                            )
                            .await
                            .map_err(|error| RemoteObserveFailure {
                                pages_read: pages,
                                ..error
                            })?,
                        Err(reason) => Err(reason),
                    };
                    let plan = plan.and_then(|(plan, inside)| {
                        let mut files = files.unwrap_or_default();
                        files.retain(|id, _| !plan.gone.contains(id));
                        files.extend(inside);
                        let added = files.keys().filter(|id| !state.known.contains_key(*id));
                        if state.known.len().saturating_add(added.count()) > item_limit {
                            return Err("limit");
                        }
                        Ok((plan, files))
                    });
                    match plan {
                        Err(reason) => {
                            // Missing or unexplained evidence requires a scoped listing.
                            crate::performance::event("google_full_capture_reason", reason);
                            // An audit follows a feed that explained every change so far.
                            if reason != "audit" {
                                state.deleted.clear();
                            }
                            let recovery =
                                activity.verifying(Step::Recover(Recovery::CaptureRequired), None);
                            let capture = self.begin(session, activity).await;
                            recovery.finish(capture.is_ok());
                            state.capture = Some(capture?);
                        }
                        Ok((plan, files)) => {
                            if !files.is_empty()
                                || !plan.gone.is_empty()
                                || state.cursor.as_ref() != Some(&next)
                            {
                                state.revision += 1;
                            }
                            let total = files.len();
                            let normalizing = activity.verifying(Step::Normalize, Some(total));
                            for (index, (id, mut file)) in files.into_iter().enumerate() {
                                let previous = state.known.get(&id).map(|value| &**value);
                                self.fill_sha256(
                                    session,
                                    &mut file,
                                    previous,
                                    request.content_required.as_ref(),
                                    activity,
                                )
                                .await;
                                let value = normalize::observation(
                                    file,
                                    &self.scope,
                                    ObservationCoverage::Complete,
                                )?;
                                state.known.insert(id.clone(), Arc::new(value));
                                updated.insert(id);
                                normalizing.advance(index + 1);
                            }
                            normalizing.complete(total);
                            // What left with its folder is asked for one by one below, as after a
                            // listing: its absence here does not say where it went.
                            for id in departed(plan.gone, &state.known) {
                                state.known.remove(&id);
                                updated.insert(id);
                            }
                            state.cursor = Some(next);
                        }
                    }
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
                    state.known.insert(id.clone(), Arc::new(value));
                    updated.insert(id.clone());
                }
            }
            if state.capture.is_none() {
                // Nothing changed since the view the caller holds: the feed is drained, no
                // item was updated, the revision is the held one and no persisted identity
                // needs a probe. Materializing the view again would only be discarded.
                let missing: BTreeSet<_> = request
                    .known_remote_ids
                    .iter()
                    .filter(|id| {
                        !state.known.contains_key(id) && **id != self.config.remote_root_id
                    })
                    .cloned()
                    .collect();
                if state.deleted.keys().any(|id| !missing.contains(id)) {
                    state.deleted.retain(|id, _| missing.contains(id));
                    state.revision += 1;
                }
                let quiet = state.feed_token.is_none()
                    && updated.is_empty()
                    && state.deleted.len() == missing.len();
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
                let mut observations: Vec<Arc<RemoteObservation>> = if state.feed_token.is_none() {
                    let total = state.known.len();
                    let materializing = activity.verifying(Step::Normalize, Some(total));
                    let observations = state
                        .known
                        .values()
                        .cloned()
                        .enumerate()
                        .map(|(index, value)| {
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
                    let held = state.deleted.len();
                    let total = missing.len();
                    let verifying = activity.verifying(Step::VerifyKnown, Some(total));
                    for (index, id) in missing.into_iter().enumerate() {
                        let state = &mut *state;
                        observations.push(
                            self.missing(session, id, &state.known, &mut state.deleted, activity)
                                .await,
                        );
                        verifying.advance(index + 1);
                    }
                    verifying.complete(total);
                    if state.deleted.len() != held {
                        state.revision += 1;
                    }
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
            // The pages of one request belong to the folders it began with.
            if capture.page.is_none() {
                capture.reading = capture.folders.len().min(FOLDERS_PER_LIST);
            }
            let parents: BTreeSet<_> = capture.folders.range(..capture.reading).cloned().collect();
            if capture.pages_read >= 100_000 {
                return Err(RemoteObserverError::IncompleteCoverage.into());
            }
            capture.pages_requested += 1;
            activity.position(std::mem::take(&mut first_full_page), || {
                capture.position(Some(&parent), &self.config.remote_root_id)
            });
            let _sample = crate::performance::Sample::begin("google_full_capture_page");
            let response = activity
                .response(
                    Step::List,
                    self.client
                        .files_list(session, listing(inside_any(&parents), capture.page.clone())),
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
                        || !matches!(file.parents.as_deref(), Some([parent])
                            if parents.contains(&RemoteId(parent.0.clone())))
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
                    known.get(&id).map(|value| &**value),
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
                    Arc::new(normalize::observation(
                        file,
                        &self.scope,
                        ObservationCoverage::Partial,
                    )?),
                );
                normalizing.advance(index + 1);
            }
            normalizing.complete(total);
            if let Some(next) = response.next_page_token {
                capture.page = Some(next);
            } else {
                capture.folders.drain(..capture.reading);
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
                observations.push(
                    self.missing(session, id, &capture.items, &mut state.deleted, activity)
                        .await,
                );
            }
            verifying.advance(index + 1);
        }
        verifying.complete(total);
        let mut next = capture.items;
        let total = next.len();
        let building = activity.verifying(Step::Normalize, Some(total.saturating_mul(2)));
        for (index, (id, value)) in next.iter_mut().enumerate() {
            Arc::make_mut(value).coverage = ObservationCoverage::Complete;
            // An item listed again without a change stays shared with the retained round.
            if let Some(held) = state.known.get(id).filter(|held| held.same_evidence(value)) {
                *value = held.clone();
            }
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
        let mut file = self
            .metadata(session, id, activity)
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
        Ok(normalize::observation(
            file,
            &self.scope,
            ObservationCoverage::Complete,
        )?)
    }

    /// An item never observed in scope whose parents are all outside it. Known
    /// items and anything placed directly under a known folder stay in scope, so
    /// moves into or out of it are still captured.
    fn outside_scope(
        &self,
        change: &GoogleChange,
        known: &BTreeMap<RemoteId, Arc<RemoteObservation>>,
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

    /// What the changes ask for besides replacing the items they describe, or why they need a
    /// scoped listing. Items name their folder by identity, so what a known folder holds stays
    /// valid when the folder is renamed or moved.
    fn plan(
        &self,
        files: &BTreeMap<RemoteId, GoogleFile>,
        known: &BTreeMap<RemoteId, Arc<RemoteObservation>>,
    ) -> Result<Plan, &'static str> {
        let mut plan = Plan::default();
        for (id, file) in files {
            if id == &self.config.remote_root_id {
                return Err("root");
            }
            match file.trashed {
                Some(false) => {}
                Some(true) => {
                    plan.gone.insert(id.clone());
                    continue;
                }
                None => return Err("trashed"),
            }
            if file.name.is_none() {
                return Err("unnamed");
            }
            let folder = match &file.mime_type {
                Some(mime) => mime.0 == FOLDER,
                None => return Err("kind"),
            };
            if folder && !listable(file) {
                return Err("folder");
            }
            match known.get(id) {
                Some(previous) if is_folder(previous) != folder => return Err("kind"),
                None if folder => plan.appeared.push(id.clone()),
                _ => {}
            }
            let Some([parent]) = file.parents.as_deref() else {
                return Err("parents");
            };
            let parent = RemoteId(parent.0.clone());
            let held = match files.get(&parent) {
                Some(changed) => {
                    changed.trashed == Some(false)
                        && changed
                            .mime_type
                            .as_ref()
                            .is_some_and(|mime| mime.0 == FOLDER)
                }
                None => known.get(&parent).is_some_and(|folder| is_folder(folder)),
            };
            if parent != self.config.remote_root_id && !held {
                return Err("unknown_parent");
            }
        }
        Ok(plan)
    }

    /// Reads what the folders that appeared hold. The feed does not report it when a folder comes
    /// with its contents, from the trash or from outside the scope.
    async fn appeared(
        &self,
        session: &GoogleSession,
        plan: Plan,
        known: &BTreeMap<RemoteId, Arc<RemoteObservation>>,
        budget: u64,
        activity: RemoteActivity<'_>,
    ) -> Result<Result<Appeared, &'static str>, RemoteObserveFailure> {
        let mut inside = BTreeMap::new();
        let mut visited: BTreeSet<_> = plan.appeared.iter().cloned().collect();
        let mut folders = VecDeque::from(plan.appeared.clone());
        let mut pages = 0;
        while !folders.is_empty() {
            let count = folders.len().min(FOLDERS_PER_LIST);
            let parents: BTreeSet<_> = folders.drain(..count).collect();
            let mut page = None;
            loop {
                if pages >= budget {
                    return Ok(Err("large_folder"));
                }
                pages += 1;
                let query = inside_any(&parents);
                let listing = self
                    .client
                    .files_list(session, listing(query, page.clone()));
                let response = activity
                    .response(Step::List, listing)
                    .await
                    .map_err(|error| failure(Step::List, error))?;
                if response.incomplete_search != Some(false) {
                    return Ok(Err("incomplete_folder"));
                }
                for file in response.files {
                    let id = file.id.as_ref().map(|id| RemoteId(id.0.clone()));
                    let folder = file.mime_type.as_ref().is_some_and(|mime| mime.0 == FOLDER);
                    let Some(id) = id.filter(|id| {
                        !id.0.is_empty()
                            && id != &self.config.remote_root_id
                            && !plan.gone.contains(id)
                            && file.trashed == Some(false)
                            && (!folder || listable(&file))
                            && known.get(id).is_none_or(|old| is_folder(old) == folder)
                            && matches!(file.parents.as_deref(), Some([parent])
                                if parents.contains(&RemoteId(parent.0.clone())))
                    }) else {
                        return Ok(Err("contradictory_folder"));
                    };
                    if folder && !known.contains_key(&id) && visited.insert(id.clone()) {
                        folders.push_back(id.clone());
                    }
                    inside.insert(id, file);
                }
                match response.next_page_token {
                    Some(next) if next.is_empty() || page.as_ref() == Some(&next) => {
                        return Ok(Err("contradictory_folder"));
                    }
                    Some(next) => page = Some(next),
                    None => break,
                }
            }
        }
        Ok(Ok((plan, inside)))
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

    async fn metadata(
        &self,
        session: &GoogleSession,
        id: &RemoteId,
        activity: RemoteActivity<'_>,
    ) -> Result<GoogleFile, GoogleApiFailure> {
        activity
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
    }

    /// Why a recorded item is not in the scope, asked once for an item that the service deleted.
    async fn missing(
        &self,
        session: &GoogleSession,
        id: RemoteId,
        captured: &BTreeMap<RemoteId, Arc<RemoteObservation>>,
        deleted: &mut BTreeMap<RemoteId, Arc<RemoteObservation>>,
        activity: RemoteActivity<'_>,
    ) -> Arc<RemoteObservation> {
        if let Some(held) = deleted.get(&id) {
            return held.clone();
        }
        let reply = self.metadata(session, &id, activity).await;
        let unknown = matches!(&reply, Err(error)
            if error.kind == GoogleApiError::NotFoundOrInaccessible);
        let found = self
            .probe(session, id.clone(), reply, captured, activity)
            .await;
        let trashed = found.state == FileState::Absent && found.trashed == Evidence::Known(true);
        let found = Arc::new(found);
        if unknown || trashed {
            deleted.insert(id, found.clone());
        }
        found
    }

    /// A failed specific read is never evidence of deletion. Ancestry must reach an
    /// observed external root before an item can be classified as outside scope.
    async fn probe(
        &self,
        session: &GoogleSession,
        id: RemoteId,
        reply: Result<GoogleFile, GoogleApiFailure>,
        captured: &BTreeMap<RemoteId, Arc<RemoteObservation>>,
        activity: RemoteActivity<'_>,
    ) -> RemoteObservation {
        let unavailable = |permission: bool| {
            let mut value = normalize::missing(id.clone(), &self.scope);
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
        let file = match reply {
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
            match normalize::observation(file, &self.scope, ObservationCoverage::Complete) {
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
                let parent = match self.metadata(session, &ids[0], activity).await {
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
        observations: Vec<Arc<RemoteObservation>>,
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
    items: &BTreeMap<RemoteId, Arc<RemoteObservation>>,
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
