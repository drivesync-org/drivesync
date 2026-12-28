//! Items that go from one selected folder of an account to another.
//!
//! The folders are synchronized apart, so a move is a new item in one and a deletion in the
//! other. This compares what the sessions already observed: it reads no file and no service.
//! A session asks before it proposes a deletion, and is told to go on, to wait until the item
//! is safe in its new folder, or to keep the item. An item that is only available on demand
//! has no content to move, so its reference goes back to the folder it came from.
use super::{
    selected::{Folder, Selected},
    *,
};
use crate::{
    connection::synchronization::Session,
    detectors::{observation::LocalObservation, File, ItemSelector},
    inventory::models::BaselineState,
    models::{Evidence, FileKind, FileState, LocalIdentity, OperationAction, RemoteId, SyncRootId},
    orchestrator::{
        neighbors::{Departure, Neighbors},
        Source,
    },
    placeholder::{LocalRepresentation, Placeholder},
    SynchronizationScanState,
};
use std::{
    collections::{BTreeMap, HashMap, VecDeque},
    future::Future,
    path::PathBuf,
    pin::Pin,
    sync::Mutex,
    time::{Duration, Instant},
};
use tokio::sync::Notify;

/// How often an unsettled departure is looked at again without other news.
const REVIEW: Duration = Duration::from_millis(500);
/// How long a departure that was not explained is still followed. The other folder may only
/// learn about a move in the service some readings later.
const FOLLOW: Duration = Duration::from_secs(600);
/// How long a folder that cannot be read, such as one deleted in the service, holds the
/// deletions of the others.
const PATIENCE: Duration = Duration::from_secs(20);
/// Moves of the same two folders within this time are told as one.
const TOGETHER: Duration = Duration::from_secs(20);
const RECENT: usize = 16;

/// Follows the departures of one account.
#[derive(Default)]
pub(super) struct Moves {
    wake: Notify,
    reviewing: std::sync::atomic::AtomicBool,
    state: Mutex<State>,
}

#[derive(Default)]
struct State {
    departures: HashMap<(AccountId, ItemId), Watch>,
    /// Latest reading asked of a folder, by who asked, with the asker's own reading number.
    asked: HashMap<(AccountId, AccountId), (u64, Asked)>,
    /// Local readings with which each folder was already searched for references to give back:
    /// its own, and those of the folders where a reference still finds no room.
    searched: HashMap<AccountId, (u64, u64)>,
    /// References that a search of each folder left where they are, such as copies.
    staying: HashMap<AccountId, BTreeSet<Stray>>,
    /// Folders with something that waits for that search.
    held: BTreeSet<AccountId>,
    /// Downloaded items that moved while the rest of their folder went back, which tells both.
    split: BTreeSet<(AccountId, ItemId)>,
    /// References that could not go back.
    stuck: BTreeSet<(AccountId, ItemId)>,
    /// References moved to another file system, which is a copy and a deletion. Their folder
    /// writes them again, and then what was carried is removed.
    carried: BTreeSet<(AccountId, ItemId)>,
    told: VecDeque<Told>,
    next: u64,
}

/// A reference found in another folder, with its device and file numbers.
type Stray = (PathBuf, u64, u64);

/// A reading asked of a folder. It ends with the session that was asked.
#[derive(Clone)]
struct Asked {
    session: std::sync::Weak<Session>,
    epoch: u64,
    /// The folder could not be read for too long, so its silence says nothing.
    given_up: bool,
}

impl Asked {
    fn of(&self, session: &Arc<Session>) -> bool {
        std::ptr::eq(self.session.as_ptr(), Arc::as_ptr(session))
    }
}

struct Watch {
    file: Arc<File>,
    action: OperationAction,
    /// Reading that each other folder needs to have finished for its silence to count.
    since: HashMap<AccountId, Asked>,
    answer: Departure,
    started: Instant,
}

struct Told {
    view: FolderMove,
    items: BTreeSet<ItemId>,
    /// Folder depth of the item that names the move.
    depth: usize,
    at: Instant,
}

/// A session of a selected folder asking about its item.
struct Asker {
    selected: std::sync::Weak<Selected>,
    connection: AccountId,
}

impl Neighbors for Asker {
    fn departure(
        &self,
        file: Arc<File>,
        action: OperationAction,
    ) -> Pin<Box<dyn Future<Output = Departure> + Send>> {
        let selected = self.selected.upgrade();
        let connection = self.connection.clone();
        Box::pin(async move {
            match selected {
                Some(selected) => selected.departure(connection, file, action).await,
                None => Departure::Unrelated,
            }
        })
    }

    fn returning(&self, file: Arc<File>) -> Pin<Box<dyn Future<Output = bool> + Send>> {
        let selected = self.selected.upgrade();
        let connection = self.connection.clone();
        Box::pin(async move {
            match (selected, &file.local.path) {
                (Some(selected), Some(path)) => selected.returning(&connection, path).await,
                _ => false,
            }
        })
    }
}

fn source(action: OperationAction) -> Source {
    match action {
        OperationAction::TrashRemote => Source::Local,
        _ => Source::Remote,
    }
}

/// The reference that stood for the item, when its content was never on this computer.
fn reference(file: &File) -> Option<&Placeholder> {
    file.baseline
        .local
        .as_ref()
        .and_then(crate::placeholder::descriptor)
}

/// Whether the last reading of the folder failed and waits for another attempt.
fn failing(session: &Session, source: Source) -> bool {
    let work = session.orchestrator.status().work;
    let scan = match source {
        Source::Local => work.local,
        Source::Remote => work.remote,
    };
    scan.is_some_and(|scan| {
        matches!(
            scan.state,
            SynchronizationScanState::RetryScheduled | SynchronizationScanState::Failed
        )
    })
}

fn settled(file: &File) -> bool {
    file.baseline.state == BaselineState::Synced && file.baseline.confirmed_at.is_some()
}

impl Moves {
    pub(super) fn wake(&self) {
        self.wake.notify_one();
    }

    pub(super) fn told(&self) -> Vec<FolderMove> {
        let state = self.state.lock().unwrap();
        state.told.iter().map(|told| told.view.clone()).collect()
    }

    pub(super) fn forget(&self, connection: &AccountId) {
        let mut state = self.state.lock().unwrap();
        state.departures.retain(|(from, _), _| from != connection);
        state
            .asked
            .retain(|(from, to), _| from != connection && to != connection);
        state.searched.remove(connection);
        state.staying.remove(connection);
        state.held.remove(connection);
        state.stuck.retain(|(from, _)| from != connection);
        state.carried.retain(|(from, _)| from != connection);
        state.split.retain(|(from, _)| from != connection);
    }

    fn tell(
        &self,
        kind: FolderMoveKind,
        item: &ItemId,
        path: &std::path::Path,
        from: &Folder,
        to: &Folder,
    ) {
        let name = path
            .file_name()
            .map(|name| name.to_string_lossy().into_owned())
            .unwrap_or_default();
        let depth = path.components().count();
        let mut state = self.state.lock().unwrap();
        let known = state.told.iter_mut().find(|told| {
            told.view.kind == kind
                && told.view.from == from.name
                && told.view.to == to.name
                && (told.items.contains(item) || told.at.elapsed() < TOGETHER)
        });
        if let Some(told) = known {
            if told.items.insert(item.clone()) {
                told.view.items += 1;
                told.at = Instant::now();
                if depth < told.depth {
                    told.depth = depth;
                    told.view.name = name;
                }
            }
            return;
        }
        state.next += 1;
        let view = FolderMove {
            id: state.next,
            kind,
            name,
            items: 1,
            from: from.name.clone(),
            to: to.name.clone(),
        };
        if state.told.len() == RECENT {
            state.told.pop_front();
        }
        state.told.push_back(Told {
            view,
            items: BTreeSet::from([item.clone()]),
            depth,
            at: Instant::now(),
        });
    }
}

impl Selected {
    pub(in crate::connection) fn neighbors(
        self: &Arc<Self>,
        connection: &AccountId,
    ) -> Arc<dyn Neighbors> {
        Arc::new(Asker {
            selected: Arc::downgrade(self),
            connection: connection.clone(),
        })
    }

    /// Follows the account until it is disconnected.
    pub(super) fn review_moves(self: &Arc<Self>) {
        use std::sync::atomic::Ordering;
        if self.moves.reviewing.swap(true, Ordering::SeqCst) {
            return;
        }
        let selected = Arc::downgrade(self);
        let mut published = self.inner.upgrade().and_then(|inner| {
            Connections { inner }.subscribe_account_synchronization_view(&self.account)
        });
        tokio::spawn(async move {
            loop {
                let Some(current) = selected.upgrade() else {
                    return;
                };
                if current.inner.strong_count() == 0 {
                    return;
                }
                current.review().await;
                let following = !current.moves.state.lock().unwrap().departures.is_empty();
                let pause = if following { REVIEW } else { FOLLOW };
                let published = async {
                    match &mut published {
                        Some(view) => {
                            view.changed().await;
                        }
                        None => std::future::pending().await,
                    }
                };
                tokio::select! {
                    _ = current.moves.wake.notified() => {}
                    _ = published => {}
                    _ = tokio::time::sleep(pause) => {}
                }
                drop(current);
                // Several folders usually publish at the same time.
                tokio::time::sleep(REVIEW / 5).await;
            }
        });
    }

    async fn session(&self, connection: &AccountId) -> Option<Arc<Session>> {
        let inner = self.inner.upgrade()?;
        let sessions = inner.synchronizations.lock().await;
        sessions
            .get(connection)
            .filter(|session| !session.orchestrator.stopping())
            .cloned()
    }

    async fn departure(
        self: &Arc<Self>,
        from: AccountId,
        file: Arc<File>,
        action: OperationAction,
    ) -> Departure {
        let Some(item) = file.identity.item_id.clone() else {
            return Departure::Unrelated;
        };
        let folders = self.folders();
        if folders.len() < 2 {
            return Departure::Unrelated;
        }
        let key = (from.clone(), item.clone());
        let known = {
            let state = self.moves.state.lock().unwrap();
            state
                .departures
                .get(&key)
                .filter(|watch| watch.action == action)
                .map(|watch| (watch.since.clone(), watch.started))
        };
        let (since, started) = known.unwrap_or_else(|| (HashMap::new(), Instant::now()));
        let mut since = self
            .ask_readings(&from, source(action), &folders, since)
            .await;
        let (answer, to) = self
            .answer(&from, &file, action, &mut since, started, &folders)
            .await;
        if answer == Departure::Moved {
            if let (Some(origin), Some(to)) =
                (folders.iter().find(|folder| folder.connection == from), to)
            {
                let path = file.local.path.clone().unwrap_or_default();
                let split = self.moves.state.lock().unwrap().split.remove(&key);
                if !split {
                    self.moves
                        .tell(FolderMoveKind::Moved, &item, &path, origin, &to);
                    self.announce();
                }
            }
        }
        let mut state = self.moves.state.lock().unwrap();
        if answer == Departure::Keep && reference(&file).is_some() {
            state.carried.insert(key.clone());
        }
        if matches!(answer, Departure::Moved | Departure::Keep) {
            state.departures.remove(&key);
        } else {
            state.departures.insert(
                key,
                Watch {
                    file,
                    action,
                    since,
                    answer,
                    started,
                },
            );
        }
        drop(state);
        self.moves.wake();
        answer
    }

    /// Whether the folder at `path` holds references that may still go back to another folder.
    async fn returning(self: &Arc<Self>, holder: &AccountId, path: &std::path::Path) -> bool {
        let folders = self.folders();
        let Some(session) = self.session(holder).await else {
            return false;
        };
        let (_, entries) = session.orchestrator.observations.local_entries();
        let strays: Vec<_> = entries
            .iter()
            .filter(|entry| {
                entry
                    .path
                    .as_ref()
                    .is_some_and(|inside| inside.starts_with(path))
            })
            .filter_map(|entry| {
                let origin = foreign(&entry.representation)?;
                Some((origin.clone(), stray(entry)?))
            })
            .collect();
        if strays.is_empty() {
            return false;
        }
        let mut origins = BTreeSet::new();
        for folder in folders.iter().filter(|folder| folder.connection != *holder) {
            match self.session(&folder.connection).await {
                Some(session) => {
                    origins.insert(session.orchestrator.config().sync_root_id.clone());
                }
                // Its references are not known yet.
                None if self.opening(&folder.connection) => return true,
                None => {}
            }
        }
        let mut state = self.moves.state.lock().unwrap();
        let staying = state.staying.get(holder);
        let returning = strays.iter().any(|(origin, stray)| {
            origins.contains(origin) && !staying.is_some_and(|known| known.contains(stray))
        });
        if returning {
            state.held.insert(holder.clone());
            // The search may have ended just before this question.
            state.searched.remove(holder);
        }
        drop(state);
        if returning {
            self.moves.wake();
        }
        returning
    }

    /// Publishes the account again, so that who follows it reads the new moves.
    fn announce(&self) {
        if let Some(inner) = self.inner.upgrade() {
            inner.views.refresh(&self.account);
        }
    }

    /// Asks every other folder for a reading that starts now. The departures of one reading of
    /// `from` share it, so removing many files does not restart the others for each one. What
    /// `since` already asked of a session counts; a folder that started later is asked now.
    async fn ask_readings(
        &self,
        from: &AccountId,
        source: Source,
        folders: &[Folder],
        mut since: HashMap<AccountId, Asked>,
    ) -> HashMap<AccountId, Asked> {
        let Some(own) = self.session(from).await else {
            return since;
        };
        let reading = own.orchestrator.observations.generation(source);
        for folder in folders.iter().filter(|folder| folder.connection != *from) {
            let Some(session) = self.session(&folder.connection).await else {
                continue;
            };
            if since
                .get(&folder.connection)
                .is_some_and(|asked| asked.of(&session))
            {
                continue;
            }
            let key = (from.clone(), folder.connection.clone());
            let mut state = self.moves.state.lock().unwrap();
            let asked = match state.asked.get(&key) {
                Some((at, asked)) if *at == reading && asked.of(&session) => asked.clone(),
                _ => {
                    session.orchestrator.request_refresh();
                    let asked = Asked {
                        session: Arc::downgrade(&session),
                        epoch: session.orchestrator.collection_epoch(),
                        given_up: false,
                    };
                    state.asked.insert(key, (reading, asked.clone()));
                    asked
                }
            };
            since.insert(folder.connection.clone(), asked);
        }
        since
    }

    async fn answer(
        &self,
        from: &AccountId,
        file: &Arc<File>,
        action: OperationAction,
        since: &mut HashMap<AccountId, Asked>,
        started: Instant,
        folders: &[Folder],
    ) -> (Departure, Option<Folder>) {
        let item = file.identity.item_id.as_ref();
        let stuck = item.is_some_and(|item| {
            let state = self.moves.state.lock().unwrap();
            state.stuck.contains(&(from.clone(), item.clone()))
        });
        let mut unsettled = false;
        for folder in folders.iter().filter(|folder| folder.connection != *from) {
            let Some(session) = self.session(&folder.connection).await else {
                unsettled |= self.opening(&folder.connection);
                continue;
            };
            // An older reading may still show what was deleted since.
            let asked = since.get_mut(&folder.connection);
            let Some(asked) = asked.filter(|asked| asked.of(&session)) else {
                unsettled = true;
                continue;
            };
            let observations = &session.orchestrator.observations;
            if !observations.read_since(source(action), asked.epoch) {
                asked.given_up |= started.elapsed() > PATIENCE && failing(&session, source(action));
                unsettled |= !asked.given_up;
                continue;
            }
            let seen = if action == OperationAction::TrashRemote {
                self.seen_here(&session, file, stuck).await
            } else {
                self.seen_in_service(from, &session, file).await
            };
            match seen {
                Some(Departure::Unsettled) => unsettled = true,
                Some(answer) => return (answer, Some(folder.clone())),
                None => {}
            }
        }
        if unsettled {
            (Departure::Unsettled, None)
        } else {
            (Departure::Unrelated, None)
        }
    }

    /// Looks for the file that left the other folder, by its identity on this computer.
    async fn seen_here(
        &self,
        session: &Arc<Session>,
        file: &Arc<File>,
        stuck: bool,
    ) -> Option<Departure> {
        let Evidence::Known(identity) = &file.baseline.local.as_ref()?.identity else {
            return None;
        };
        let (_, entries) = session.orchestrator.observations.local_entries();
        let origin = &file.identity.sync_root_id;
        let directory = file.baseline.local.as_ref()?.kind == Evidence::Known(FileKind::Directory);
        if directory
            && entries
                .iter()
                .any(|entry| foreign(&entry.representation).is_some_and(|scope| scope == origin))
        {
            // Something that was inside still has to come back.
            return Some(Departure::Unsettled);
        }
        if reference(file).is_some() {
            if entries
                .iter()
                .any(|entry| same_file(&entry.identity, identity))
            {
                return (!stuck).then_some(Departure::Unsettled);
            }
            let carried = entries.iter().any(|entry| {
                written(&entry.representation).map(Placeholder::identity)
                    == reference(file).map(Placeholder::identity)
                    && on_another_device(&entry.identity, identity)
            });
            return carried.then_some(Departure::Keep);
        }
        let entry = entries
            .iter()
            .find(|entry| same_file(&entry.identity, identity))?;
        let there = current(
            session,
            ItemSelector::Path(entry.path.clone().unwrap_or_default()),
        )
        .await;
        let Some(there) = there else {
            return Some(Departure::Unsettled);
        };
        if there.identity.remote_id.is_some() && there.identity.remote_id == file.identity.remote_id
        {
            return Some(Departure::Keep);
        }
        let arrived = settled(&there)
            && there.identity.remote_id.is_some()
            && there
                .baseline
                .local
                .as_ref()
                .is_some_and(|local| same_file(&local.identity, identity));
        Some(if arrived {
            Departure::Moved
        } else {
            Departure::Unsettled
        })
    }

    /// Looks for the item that left the other folder in the service, by its identity there.
    async fn seen_in_service(
        &self,
        from: &AccountId,
        session: &Arc<Session>,
        file: &Arc<File>,
    ) -> Option<Departure> {
        let remote: &RemoteId = file.identity.remote_id.as_ref()?;
        if file.remote.state != FileState::Absent {
            // One of the folders may contain the other, and then both show the same items.
            let origin = self.session(from).await?;
            let inner = &origin.orchestrator.config().roots.remote_root_id;
            let outer = &session.orchestrator.config().roots.remote_root_id;
            let holder = &session.orchestrator.observations;
            if inner == outer
                || holder.holds_remote_inside(remote, inner)
                || origin.orchestrator.observations.holds_remote(outer)
            {
                return None;
            }
        }
        if !session.orchestrator.observations.holds_remote(remote) {
            return None;
        }
        let there = current(session, ItemSelector::Remote(remote.clone())).await;
        Some(if there.is_some_and(|there| settled(&there)) {
            Departure::Moved
        } else {
            Departure::Unsettled
        })
    }

    /// Gives references back and looks again at the departures that wait.
    async fn review(self: &Arc<Self>) {
        let folders = self.folders();
        if folders.len() < 2 {
            return;
        }
        self.give_back(&folders).await;
        let waiting: Vec<_> = {
            let mut state = self.moves.state.lock().unwrap();
            state.departures.retain(|_, watch| {
                watch.answer == Departure::Unsettled || watch.started.elapsed() < FOLLOW
            });
            state
                .departures
                .iter()
                .map(|(key, watch)| {
                    (
                        key.clone(),
                        watch.file.clone(),
                        watch.action,
                        watch.since.clone(),
                        watch.started,
                        watch.answer,
                    )
                })
                .collect()
        };
        let mut changed = BTreeSet::new();
        for ((from, item), file, action, since, started, before) in waiting {
            let mut since = self
                .ask_readings(&from, source(action), &folders, since)
                .await;
            let (answer, _) = self
                .answer(&from, &file, action, &mut since, started, &folders)
                .await;
            if answer != before {
                changed.insert(from.clone());
            }
            let mut state = self.moves.state.lock().unwrap();
            state.departures.entry((from, item)).and_modify(|watch| {
                watch.since = since;
                watch.answer = answer;
            });
        }
        for from in changed {
            // The session decides again with evidence of its own.
            if let Some(session) = self.session(&from).await {
                session.orchestrator.request_refresh();
            }
        }
    }

    /// Finds references that one folder wrote inside another and moves them back.
    async fn give_back(self: &Arc<Self>, folders: &[Folder]) {
        let mut sessions: BTreeMap<SyncRootId, (Folder, Arc<Session>)> = BTreeMap::new();
        for folder in folders {
            if let Some(session) = self.session(&folder.connection).await {
                let scope = session.orchestrator.config().sync_root_id.clone();
                sessions.insert(scope, (folder.clone(), session));
            }
        }
        for (scope, (to, holder)) in &sessions {
            let (reading, entries) = holder.orchestrator.observations.local_entries();
            let reading = {
                let state = self.moves.state.lock().unwrap();
                let waiting = sessions.values().filter(|(folder, _)| {
                    let mut waiting = state.stuck.iter().chain(&state.carried);
                    waiting.any(|(from, _)| *from == folder.connection)
                });
                let others = waiting
                    .map(|(_, owner)| owner.orchestrator.observations.generation(Source::Local))
                    .sum();
                (reading, others)
            };
            {
                let state = self.moves.state.lock().unwrap();
                if state.searched.get(&to.connection) == Some(&reading) {
                    continue;
                }
            }
            let mut strays: BTreeMap<SyncRootId, Vec<(PathBuf, LocalIdentity)>> = BTreeMap::new();
            for entry in entries.iter() {
                let Some(origin) = foreign(&entry.representation).filter(|origin| *origin != scope)
                else {
                    continue;
                };
                if let (true, Some(path), Evidence::Known(identity)) =
                    (sessions.contains_key(origin), &entry.path, &entry.identity)
                {
                    let known = strays.entry(origin.clone()).or_default();
                    known.push((path.clone(), identity.clone()));
                }
            }
            let mut carried = BTreeSet::new();
            for (origin, strays) in strays {
                let (from, owner) = &sessions[&origin];
                carried.extend(
                    self.give_back_to(from, owner, to, holder, &entries, strays)
                        .await,
                );
            }
            let staying = entries
                .iter()
                .filter(|entry| foreign(&entry.representation).is_some())
                .filter_map(|entry| stray(entry))
                .filter(|(path, _, _)| !carried.contains(path))
                .filter(|(path, _, _)| {
                    let root = &holder.orchestrator.config().roots.local_root;
                    root.join(path).symlink_metadata().is_ok()
                })
                .collect();
            let held = {
                let mut state = self.moves.state.lock().unwrap();
                state.searched.insert(to.connection.clone(), reading);
                state.staying.insert(to.connection.clone(), staying);
                state.held.remove(&to.connection)
            };
            if held {
                holder.orchestrator.request_refresh();
            }
        }
    }

    /// Returns the references that are only here until their folder writes them again.
    async fn give_back_to(
        self: &Arc<Self>,
        from: &Folder,
        owner: &Arc<Session>,
        to: &Folder,
        holder: &Arc<Session>,
        entries: &[Arc<LocalObservation>],
        strays: Vec<(PathBuf, LocalIdentity)>,
    ) -> Vec<PathBuf> {
        let detectors = owner.detectors.clone();
        let Ok(Ok((_, _, files))) =
            tokio::task::spawn_blocking(move || detectors.current_files()).await
        else {
            return Vec::new();
        };
        // Where each item of the origin was, by its identity on this computer.
        let mut origins: HashMap<(u64, u64), (&LocalIdentity, &Arc<File>)> = HashMap::new();
        for file in &files {
            let known = file.baseline.local.as_ref();
            if let Some(Evidence::Known(identity)) = known
                .filter(|local| local.state == FileState::Present)
                .map(|local| &local.identity)
            {
                origins.insert((identity.device_id, identity.inode), (identity, file));
            }
        }
        let origin_of = |identity: &LocalIdentity| {
            let (known, file) = origins.get(&(identity.device_id, identity.inode))?;
            let path = file.baseline.local.as_ref()?.path.clone()?;
            let item = file.identity.item_id.clone()?;
            same_identity(known, identity).then_some((path, item))
        };
        let target_root = owner.orchestrator.config().roots.local_root.clone();
        let written_by: HashMap<_, _> = files
            .iter()
            .filter_map(|file| Some((reference(file)?.identity(), file)))
            .collect();
        // Between file systems a move is a copy, which is only told by what the reference says.
        // While the original is in its place, it is just another copy.
        let carried = |path: &PathBuf, identity: &LocalIdentity| {
            let entry = entries
                .iter()
                .find(|entry| entry.path.as_ref() == Some(path))?;
            let file = written_by.get(written(&entry.representation)?.identity())?;
            let known = file.baseline.local.as_ref()?;
            let origin = known.path.clone()?;
            on_another_device(&known.identity, identity)
                .then_some((origin, file.identity.item_id.clone()?))
        };
        let source_root = holder.orchestrator.config().roots.local_root.clone();
        let mut plan: BTreeMap<PathBuf, (PathBuf, LocalIdentity, Vec<ItemId>)> = BTreeMap::new();
        let mut waiting = Vec::new();
        let mut returned = false;
        for (path, identity) in &strays {
            // A copy of a reference has another identity, and its original is still in place.
            let Some((origin, item)) = origin_of(identity) else {
                let Some((origin, item)) = carried(path, identity) else {
                    continue;
                };
                let key = (from.connection.clone(), item.clone());
                if !target_root.join(&origin).exists() {
                    self.moves.state.lock().unwrap().carried.insert(key);
                    waiting.push(path.clone());
                } else if self.moves.state.lock().unwrap().carried.remove(&key)
                    && remove_carried(&source_root, path, identity)
                {
                    self.moves
                        .tell(FolderMoveKind::Returned, &item, &origin, from, to);
                    returned = true;
                    self.leave_carried_folders(holder, &source_root, path, &origin)
                        .await;
                }
                continue;
            };
            let mut target = (path.clone(), origin, identity.clone());
            // Its folder goes back with it, and what was downloaded inside goes on afterwards.
            for ancestor in path.ancestors().skip(1) {
                let folder = entries
                    .iter()
                    .find(|entry| entry.path.as_deref() == Some(ancestor))
                    .map(|entry| &entry.identity);
                let Some(Evidence::Known(folder)) = folder else {
                    break;
                };
                match origin_of(folder) {
                    Some((origin, _)) if !target_root.join(&origin).exists() => {
                        target = (ancestor.to_owned(), origin, folder.clone());
                    }
                    _ => break,
                }
            }
            let (source, origin, identity) = target;
            plan.entry(source)
                .or_insert_with(|| (origin, identity, Vec::new()))
                .2
                .push(item);
        }
        for (source, (origin, identity, items)) in plan {
            // What was downloaded in a folder that goes back still belongs to its new place.
            let going_on: Vec<_> = going_on(&source, entries)
                .into_iter()
                .map(|(path, identity)| {
                    let place = origin.join(path.strip_prefix(&source).unwrap_or(&path));
                    (target_root.join(place), identity, path)
                })
                .collect();
            let split: Vec<_> = entries
                .iter()
                .filter(|entry| {
                    let inside = entry.path.as_ref();
                    going_on
                        .iter()
                        .any(|(_, _, path)| inside.is_some_and(|inside| inside.starts_with(path)))
                })
                .filter_map(|entry| match &entry.identity {
                    Evidence::Known(identity) => origin_of(identity).map(|(_, item)| item),
                    _ => None,
                })
                .collect();
            let (holder_root, root, place) =
                (source_root.clone(), target_root.clone(), origin.clone());
            let moved = tokio::task::spawn_blocking(move || {
                put_back(&holder_root.join(source), &identity, &root, &place)?;
                for (now, identity, path) in going_on {
                    // Failing, the file is where it was before the user moved it.
                    let _ = put_back(&now, &identity, &holder_root, &path);
                }
                std::io::Result::Ok(())
            })
            .await
            .is_ok_and(|result| result.is_ok());
            if moved {
                let mut state = self.moves.state.lock().unwrap();
                let split = split
                    .into_iter()
                    .map(|item| (from.connection.clone(), item));
                state.split.extend(split);
                for item in &items {
                    state.stuck.remove(&(from.connection.clone(), item.clone()));
                }
            }
            let mut stuck = Vec::new();
            for item in items {
                if moved {
                    self.moves
                        .tell(FolderMoveKind::Returned, &item, &origin, from, to);
                } else {
                    stuck.push((from.connection.clone(), item));
                }
            }
            returned |= moved;
            self.moves.state.lock().unwrap().stuck.extend(stuck);
        }
        if returned {
            owner.orchestrator.request_refresh();
            holder.orchestrator.request_refresh();
            self.announce();
        }
        waiting
    }

    /// Removes the folders that were copied together with the reference that was at `path`,
    /// unless the service has them or they hold something else.
    async fn leave_carried_folders(
        &self,
        holder: &Arc<Session>,
        root: &std::path::Path,
        path: &std::path::Path,
        origin: &std::path::Path,
    ) {
        for (here, there) in path.ancestors().zip(origin.ancestors()).skip(1) {
            if here.file_name().is_none() || here.file_name() != there.file_name() {
                break;
            }
            let known = current(holder, ItemSelector::Path(here.to_owned())).await;
            if known.is_some_and(|folder| folder.identity.remote_id.is_some())
                || std::fs::remove_dir(root.join(here)).is_err()
            {
                break;
            }
        }
    }
}

/// The largest parts of the folder at `source` that hold no reference of another folder, when
/// the folder holds one.
fn going_on(
    source: &std::path::Path,
    entries: &[Arc<LocalObservation>],
) -> Vec<(PathBuf, LocalIdentity)> {
    let inside: Vec<_> = entries
        .iter()
        .filter_map(|entry| Some((entry.path.as_deref()?, entry)))
        .filter(|(path, _)| *path != source && path.starts_with(source))
        .collect();
    let staying: BTreeSet<_> = inside
        .iter()
        .filter(|(_, entry)| foreign(&entry.representation).is_some())
        .flat_map(|(path, _)| path.ancestors())
        .collect();
    inside
        .iter()
        .filter(|(path, _)| !staying.contains(path))
        .filter(|(path, _)| path.parent().is_some_and(|above| staying.contains(above)))
        .filter_map(|(path, entry)| match &entry.identity {
            Evidence::Known(identity) => Some((path.to_path_buf(), identity.clone())),
            _ => None,
        })
        .collect()
}

fn stray(entry: &LocalObservation) -> Option<Stray> {
    match (&entry.path, &entry.identity) {
        (Some(path), Evidence::Known(identity)) => {
            Some((path.clone(), identity.device_id, identity.inode))
        }
        _ => None,
    }
}

fn same_identity(a: &LocalIdentity, b: &LocalIdentity) -> bool {
    a.device_id == b.device_id && a.inode == b.inode && a.birth_ns == b.birth_ns
}

fn same_file(evidence: &Evidence<LocalIdentity>, identity: &LocalIdentity) -> bool {
    matches!(evidence, Evidence::Known(known) if same_identity(known, identity))
}

fn on_another_device(evidence: &Evidence<LocalIdentity>, identity: &LocalIdentity) -> bool {
    matches!(evidence, Evidence::Known(known) if known.device_id != identity.device_id)
}

/// The reference held by an observed file.
fn written(representation: &Evidence<LocalRepresentation>) -> Option<&Placeholder> {
    match representation {
        Evidence::Known(
            LocalRepresentation::Placeholder(descriptor)
            | LocalRepresentation::NativeReference(descriptor),
        ) => Some(descriptor),
        _ => None,
    }
}

/// The scope that wrote the reference held by an observed file.
fn foreign(representation: &Evidence<LocalRepresentation>) -> Option<&SyncRootId> {
    written(representation).map(|descriptor| &descriptor.identity().sync_root_id)
}

async fn current(session: &Arc<Session>, selector: ItemSelector) -> Option<File> {
    let detectors = session.detectors.clone();
    tokio::task::spawn_blocking(move || detectors.current_item(&selector))
        .await
        .ok()?
        .ok()?
}

/// Removes what a move to another file system left, provided that it still is the observed file.
fn remove_carried(
    root: &std::path::Path,
    path: &std::path::Path,
    identity: &LocalIdentity,
) -> bool {
    use std::os::unix::fs::MetadataExt;
    let path = root.join(path);
    std::fs::symlink_metadata(&path).is_ok_and(|observed| {
        observed.is_file()
            && (observed.dev(), observed.ino()) == (identity.device_id, identity.inode)
    }) && std::fs::remove_file(&path).is_ok()
}

/// Moves `source` to `place` inside `root` without replacing anything, provided that it still
/// is the file that was observed. Missing folders of the origin are created again.
fn put_back(
    source: &std::path::Path,
    identity: &LocalIdentity,
    root: &std::path::Path,
    place: &std::path::Path,
) -> std::io::Result<()> {
    use std::os::unix::{ffi::OsStrExt, fs::MetadataExt};
    let changed = || std::io::Error::from(std::io::ErrorKind::InvalidData);
    let observed = std::fs::symlink_metadata(source)?;
    if (observed.dev(), observed.ino()) != (identity.device_id, identity.inode) {
        return Err(changed());
    }
    let mut parent = root.to_owned();
    if !std::fs::symlink_metadata(&parent)?.is_dir() {
        return Err(changed());
    }
    for part in place
        .parent()
        .into_iter()
        .flat_map(|path| path.components())
    {
        let std::path::Component::Normal(name) = part else {
            return Err(changed());
        };
        parent.push(name);
        match std::fs::symlink_metadata(&parent) {
            Ok(known) if known.is_dir() => {}
            Ok(_) => return Err(changed()),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => {
                std::fs::create_dir(&parent)?
            }
            Err(error) => return Err(error),
        }
    }
    let path = |path: &std::path::Path| {
        std::ffi::CString::new(path.as_os_str().as_bytes()).map_err(|_| changed())
    };
    let (from, to) = (path(source)?, path(&root.join(place))?);
    // SAFETY: both strings live through the call, which only reads them.
    let result = unsafe {
        libc::renameat2(
            libc::AT_FDCWD,
            from.as_ptr(),
            libc::AT_FDCWD,
            to.as_ptr(),
            libc::RENAME_NOREPLACE,
        )
    };
    if result == 0 {
        Ok(())
    } else {
        Err(std::io::Error::last_os_error())
    }
}
