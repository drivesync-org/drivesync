//! Engine-owned source tasks. Only normalized observations enter the Context facade.
use super::{
    activity::{
        ActivityGuard, ActivityPublisher, ActivitySession, Details, Origin, Phase, Progress,
        ScanProgress, ScanState, ScanUpdate, Source, State, Unit, Wait,
    },
    observation::models::{CaptureEntries, ScopeCapture},
    observation::{
        local::LocalObserver,
        remote::{
            activity::{RemoteActivity, Step},
            interfaces::*,
            models::*,
        },
        scanner::{ScanError, Scanner},
        Observation, ObservationCoverage,
    },
    Detectors,
};
use crate::{
    accounts::{Accounts, AcquireSessionRequest},
    activity::CorrelationReference,
    models::*,
    orchestrator::{OrchestratorConfig, OrchestratorHandle},
    synchronization::{SynchronizationIssue, SynchronizationIssueKind, SynchronizationWait},
};
use std::{
    future::{poll_fn, Future},
    sync::{Arc, Mutex},
    time::Duration,
};
use tokio::{sync::RwLock, task::JoinHandle};
/// Stopping cancels collection and queue admission before waiting for active Operations.
pub(crate) struct SourceTasks {
    cancel: CancellationToken,
    tasks: Mutex<Vec<JoinHandle<()>>>,
}
impl Drop for SourceTasks {
    fn drop(&mut self) {
        self.cancel.cancel();
    }
}
impl SourceTasks {
    pub(crate) async fn stop(&self) {
        self.cancel.cancel();
        let tasks = self.tasks.lock().unwrap().drain(..).collect::<Vec<_>>();
        for task in tasks {
            let _ = task.await;
        }
    }
}
/// Starts separate read-only local and remote loops on the Engine executor.
pub(crate) fn start(
    config: OrchestratorConfig,
    detectors: Arc<Detectors>,
    orchestrator: Arc<OrchestratorHandle>,
    accounts: Accounts,
    providers: crate::providers::Providers,
    ownership: Arc<RwLock<()>>,
) -> SourceTasks {
    let cancel = CancellationToken::new();
    let local_session = detectors.activities.open(Source::Local);
    let remote_session = detectors.activities.open(Source::Remote);
    let worker = Arc::new(SourceWorker {
        config,
        detectors,
        handle: orchestrator,
        cancel: cancel.clone(),
        local: local_session.publisher(),
        remote: remote_session.publisher(),
        local_mailbox: tokio::sync::watch::channel(Mailbox::default()).0,
        remote_mailbox: tokio::sync::watch::channel(Mailbox::default()).0,
    });
    let local_delivery = supervise_delivery(
        tokio::spawn(delivery_loop(
            worker.clone(),
            Source::Local,
            worker.local_mailbox.subscribe(),
        )),
        worker.clone(),
        Source::Local,
    );
    let remote_delivery = supervise_delivery(
        tokio::spawn(delivery_loop(
            worker.clone(),
            Source::Remote,
            worker.remote_mailbox.subscribe(),
        )),
        worker.clone(),
        Source::Remote,
    );
    let local_worker = tokio::spawn(local(worker.clone()));
    let remote_worker = tokio::spawn(remote(worker.clone(), accounts, providers, ownership));
    let rest = tokio::spawn(rest(worker.clone()));
    let local = supervise(local_worker, worker.clone(), Source::Local, local_session);
    let remote = supervise(remote_worker, worker, Source::Remote, remote_session);
    SourceTasks {
        cancel,
        tasks: Mutex::new(vec![local, remote, local_delivery, remote_delivery, rest]),
    }
}

/// How long the assembled view stays unused before it is released.
const REST_AFTER: Duration = Duration::from_secs(60);

/// Releases the Context's assembled view while the scope rests. A round or a reader that
/// needs it later assembles it again, so a quiet scope holds no File per item.
async fn rest(worker: Arc<SourceWorker>) {
    while !worker.cancel.is_cancelled() && !worker.handle.is_finished() {
        sleep(REST_AFTER / 2, &worker.cancel).await;
        let detectors = worker.detectors.clone();
        let released =
            tokio::task::spawn_blocking(move || detectors.release_idle_view(REST_AFTER)).await;
        if matches!(released, Ok(true)) {
            crate::performance::event("context_view_released", ());
            crate::observability::memory::release_free_heap();
        }
    }
}
struct SourceWorker {
    config: OrchestratorConfig,
    detectors: Arc<Detectors>,
    handle: Arc<OrchestratorHandle>,
    cancel: CancellationToken,
    local: ActivityPublisher,
    remote: ActivityPublisher,
    local_mailbox: tokio::sync::watch::Sender<Mailbox>,
    remote_mailbox: tokio::sync::watch::Sender<Mailbox>,
}

impl SourceWorker {
    fn publisher(&self, source: Source) -> &ActivityPublisher {
        match source {
            Source::Local => &self.local,
            Source::Remote => &self.remote,
        }
    }

    fn begin(&self, source: Source, phase: Phase, state: State) -> ActivityGuard {
        self.publisher(source)
            .begin(source.origin(), None, phase, state, Details::default())
    }

    fn scan_state(&self, source: Source, state: ScanState, items: Option<u64>) {
        self.publisher(source).scan(ScanUpdate::State(state, items));
    }

    fn mailbox(&self, source: Source) -> &tokio::sync::watch::Sender<Mailbox> {
        match source {
            Source::Local => &self.local_mailbox,
            Source::Remote => &self.remote_mailbox,
        }
    }
    async fn health(&self, source: Source, scanning: bool, problem: bool) {
        self.scan_state(
            source,
            if scanning {
                ScanState::Reading
            } else if problem {
                ScanState::RetryScheduled
            } else {
                ScanState::Complete
            },
            None,
        );
        self.mailbox(source).send_modify(|m| {
            m.scanning = scanning;
            m.problem = problem;
        });
    }

    /// Publishes why the remote folder could not be read and logs each distinct reason once.
    fn retrying(&self, failure: &RemoteObserveFailure, logged: &mut String, delay: Duration) {
        let reason = failure.describe();
        if *logged != reason {
            eprintln!("DriveSync: the remote folder could not be read: {reason}");
            logged.clone_from(&reason);
        }
        let failure = super::activity::ReadFailure {
            keyring_locked: failure.keyring_locked(),
            reason,
        };
        self.remote.scan(ScanUpdate::Retry(failure, delay));
    }

    async fn failed(&self, source: Source) {
        self.scan_state(source, ScanState::Failed, None);
        report_failure(&self.handle, source, &self.cancel).await;
    }
}

fn supervise_delivery(
    task: JoinHandle<()>,
    worker: Arc<SourceWorker>,
    source: Source,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        let _ = task.await;
        if !worker.cancel.is_cancelled() && !worker.handle.is_finished() {
            report_failure(&worker.handle, source, &worker.cancel).await;
        }
    })
}

fn supervise(
    task: JoinHandle<()>,
    worker: Arc<SourceWorker>,
    source: Source,
    session: ActivitySession,
) -> JoinHandle<()> {
    tokio::spawn(async move {
        let unexpected = task.await.is_err() && !worker.cancel.is_cancelled();
        if unexpected {
            session.fail();
        }
        drop(session);
        if unexpected {
            report_failure(&worker.handle, source, &worker.cancel).await;
        }
    })
}

async fn report_failure(handle: &OrchestratorHandle, source: Source, cancel: &CancellationToken) {
    tokio::select! {biased;_=cancelled(cancel)=>{},_=handle.source_status(source,false,Some(SynchronizationIssue {kind:SynchronizationIssueKind::WorkerFailed,retryable:false}))=>{}}
}
fn issue(source: Source) -> SynchronizationIssue {
    SynchronizationIssue {
        kind: SynchronizationIssueKind::DeferredFor(match source {
            Source::Local => SynchronizationWait::LocalObservation,
            Source::Remote => SynchronizationWait::RemoteObservation,
        }),
        retryable: true,
    }
}
/// Coalesced full captures keep collection independent of a busy functional queue. A
/// skipped generation is replaced by newer complete evidence, never replayed as old events.
#[derive(Clone, Default)]
struct Mailbox {
    capture: Option<ScopeCapture>,
    scanning: bool,
    problem: bool,
}
async fn delivery_loop(
    worker: Arc<SourceWorker>,
    source: Source,
    mut input: tokio::sync::watch::Receiver<Mailbox>,
) {
    let mut delivered = 0;
    while !worker.cancel.is_cancelled() && !worker.handle.is_finished() {
        tokio::select! { biased;
            _ = cancelled(&worker.cancel) => break,
            changed = input.changed() => if changed.is_err() { break; },
        }
        // Only the flags are copied. The capture is moved out of the mailbox, which keeps no
        // copy of a delivered round: the Context retains the one copy it needs.
        let (scanning, problem) = {
            let next = input.borrow_and_update();
            (next.scanning, next.problem)
        };
        let mut pending = None;
        worker.mailbox(source).send_if_modified(|mailbox| {
            pending = mailbox.capture.take();
            false
        });
        tokio::select! { biased;
            _ = cancelled(&worker.cancel) => break,
            result = worker.handle.source_status(source, scanning, problem.then(|| issue(source))) => if result.is_err() { break; },
        }
        if let Some(capture) = pending.filter(|c| c.generation > delivered) {
            delivered = capture.generation;
            let activity = worker.begin(source, Phase::Deliver, State::Running);
            if !deliver_now(
                &worker,
                vec![Observation::Capture(Box::new(capture))],
                &activity,
            )
            .await
            {
                break;
            }
            activity.finish(State::Complete);
            // Delivering a round briefly holds a File per item; return what it freed.
            crate::observability::memory::release_free_heap();
        }
    }
}
async fn deliver(
    worker: &SourceWorker,
    observations: Vec<Observation>,
    _round: &ActivityGuard,
) -> bool {
    for observation in observations {
        let Observation::Capture(capture) = observation else {
            return false;
        };
        worker.handle.observations.capture(&capture);
        let source = match &capture.entries {
            CaptureEntries::Local(_) => Source::Local,
            CaptureEntries::Remote(_) => Source::Remote,
        };
        worker
            .mailbox(source)
            .send_modify(|m| m.capture = Some(*capture));
    }
    !worker.cancel.is_cancelled() && !worker.handle.is_finished()
}

async fn deliver_now(
    worker: &SourceWorker,
    observations: Vec<Observation>,
    round: &ActivityGuard,
) -> bool {
    let SourceWorker {
        detectors,
        handle,
        cancel,
        ..
    } = worker;
    let total = observations.len();
    let delivery = round.child(
        Phase::Deliver,
        State::Running,
        Details::count(Progress::new(Unit::Observations, 0, Some(total))),
    );
    for (received, observation) in observations.into_iter().enumerate() {
        delivery.report(|| {
            Details::count(Progress::new(Unit::Observations, received + 1, Some(total)))
        });
        if cancel.is_cancelled() || handle.is_finished() {
            return false;
        }
        let capture = match &observation {
            Observation::Capture(capture) => {
                let source = match &capture.entries {
                    CaptureEntries::Local(_) => Source::Local,
                    CaptureEntries::Remote(_) => Source::Remote,
                };
                let complete_epoch = (capture.coverage == ObservationCoverage::Complete)
                    .then_some(capture.collect_epoch);
                Some((source, complete_epoch))
            }
            _ => None,
        };
        let super::Round {
            files,
            members,
            view,
        } = match detectors
            .clone()
            .contextualize_batch(observation, handle.owed(), Some(&delivery))
            .await
        {
            Ok(round) => round,
            Err(_) => {
                delivery.finish(State::Failed);
                worker.health(Source::Local, false, true).await;
                worker.health(Source::Remote, false, true).await;
                return true;
            }
        };
        if let Some((source, complete_epoch)) = capture {
            tokio::select! {
                biased;
                _ = cancelled(cancel) => return false,
                result = handle.source_capture(source, complete_epoch) => {
                    if result.is_err() {
                        return false;
                    }
                }
            }
        }
        if !deliver_files(handle, files, cancel, &delivery).await {
            return false;
        }
        if let Some((source, epoch)) = capture {
            let round = crate::orchestrator::pending::CompletedRound {
                source,
                epoch,
                members,
                view,
            };
            tokio::select! {
                biased;
                _ = cancelled(cancel) => return false,
                result = handle.complete_round(round) => { if result.is_err() { return false; } }
            }
        }
    }
    delivery.transition(State::Running, || {
        Details::count(Progress::new(Unit::Observations, total, Some(total)))
    });
    delivery.finish(State::Complete);
    true
}

async fn deliver_files(
    handle: &OrchestratorHandle,
    mut files: Vec<Arc<super::context::File>>,
    cancel: &CancellationToken,
    delivery: &ActivityGuard,
) -> bool {
    // Stable ordering keeps each finite capture ordered within both classes.
    // The worker still validates evidence and enforces conflict ordering/fairness.
    files.sort_by_cached_key(|file| !handle.requested(file.identity.item_id.as_ref()));
    let total = files.len();
    let progress = |sent| Details::count(Progress::new(Unit::Files, sent, Some(total)));
    let batch = delivery.child(Phase::Deliver, State::Running, progress(0));
    let correlation = batch.reference().map(CorrelationReference);
    for (sent, file) in files.into_iter().enumerate() {
        let submit = track_admission(handle.submit_correlated(file, correlation.clone()), || {
            batch.transition(State::Waiting(Wait::Queue), || progress(sent));
        });
        let (result, waited) = tokio::select! {
            biased;
            _ = cancelled(cancel) => return false,
            result = submit => result,
        };
        if result.is_err() {
            batch.finish(State::Failed);
            return false;
        }
        if waited {
            batch.transition(State::Running, || progress(sent + 1));
        } else {
            batch.report(|| progress(sent + 1));
        }
    }
    batch.transition(State::Running, || progress(total));
    batch.finish(State::Complete);
    true
}
async fn track_admission<T>(request: impl Future<Output = T>, on_wait: impl FnOnce()) -> (T, bool) {
    let mut request = std::pin::pin!(request);
    let mut on_wait = Some(on_wait);
    let result = poll_fn(|cx| {
        let result = request.as_mut().poll(cx);
        if result.is_pending() {
            if let Some(wait) = on_wait.take() {
                wait();
            }
        }
        result
    })
    .await;
    (result, on_wait.is_none())
}

/// Completes when Engine performance settings change; never if the Engine dropped them.
async fn settings_changed(settings: &mut tokio::sync::watch::Receiver<crate::PerformanceSettings>) {
    if settings.changed().await.is_err() {
        std::future::pending::<()>().await;
    }
}
/// Completes when the automatic pause changes; never if the Engine dropped it.
async fn pause_changed(pause: &mut tokio::sync::watch::Receiver<Option<crate::AutomaticPause>>) {
    if pause.changed().await.is_err() {
        std::future::pending::<()>().await;
    }
}
async fn sleep(duration: Duration, cancel: &CancellationToken) {
    tokio::select! {_=cancelled(cancel)=>{},_=tokio::time::sleep(duration)=>{}}
}
async fn local(worker: Arc<SourceWorker>) {
    let SourceWorker {
        config,
        handle,
        cancel,
        local,
        detectors,
        ..
    } = worker.as_ref();
    let mut observer: Option<Arc<Mutex<LocalObserver>>> = None;
    let mut initial = true;
    let mut generation = 0;
    // Consecutive polls that found the tree unchanged; they lengthen the polling interval.
    let mut idle_polls = 0u32;
    while !cancel.is_cancelled() && !handle.is_finished() {
        let activity = worker.begin(Source::Local, Phase::Prepare, State::Running);
        let epoch = handle.collection_epoch();
        if handle.take_reread(Source::Local) {
            observer = None;
            initial = true;
            idle_polls = 0;
        }
        if observer.is_none() {
            let path = config.roots.local_root.clone();
            let root_id = config.sync_root_id.clone();
            let provider = config.provider_id.clone();
            let hidden = config.hidden.clone();
            let initialization = activity.child(
                Phase::Initialize,
                State::Waiting(Wait::Worker),
                Details::default(),
            );
            let scanner = tokio::task::spawn_blocking(move || {
                initialization.transition(State::Running, Details::default);
                let result = Scanner::open(path, root_id, &provider)
                    .map(|scanner| scanner.leaving_out(hidden));
                initialization.finish(if result.is_ok() {
                    State::Complete
                } else {
                    State::Failed
                });
                result
            })
            .await;
            if let Ok(Ok(scanner)) = scanner {
                observer = Some(Arc::new(Mutex::new(LocalObserver::new(scanner))));
            }
        }
        let Some(current) = observer.clone() else {
            worker.health(Source::Local, false, true).await;
            generation += 1;
            if !deliver(
                &worker,
                vec![capture(
                    config,
                    generation,
                    epoch,
                    ObservationCoverage::Unavailable,
                    CaptureEntries::Local(std::sync::Arc::new(Vec::new())),
                )],
                &activity,
            )
            .await
            {
                break;
            }
            let wait = activity.child(Phase::Idle, State::Waiting(Wait::Retry), Details::default());
            sleep(Duration::from_secs(2), cancel).await;
            wait.finish(if cancel.is_cancelled() {
                State::Cancelled
            } else {
                State::Complete
            });
            activity.finish(State::Failed);
            continue;
        };
        if initial {
            worker.health(Source::Local, true, true).await;
        }
        local.scan(ScanUpdate::Progress(ScanProgress {
            path: Some(Path::new()),
            items: 0,
            pages: 0,
        }));
        let token = cancel.clone();
        let hidden = config.hidden.clone();
        let observing = activity.child(
            Phase::Observe,
            State::Waiting(Wait::Worker),
            Details::default(),
        );
        let round = tokio::task::spawn_blocking(move || {
            let mut observer = current.lock().unwrap();
            observing.transition(State::Running, Details::default);
            let read = observer
                .poll(&token, Some(&observing))
                .and_then(|coverage| {
                    let snapshot = observer.snapshot(&observing);
                    if let Some(hidden) = hidden
                        .as_ref()
                        .filter(|_| coverage == ObservationCoverage::Complete)
                    {
                        hidden
                            .admit_local(&snapshot)
                            .map_err(|_| ScanError::Unavailable)?;
                    }
                    Ok((snapshot, coverage))
                });
            match read {
                Ok((snapshot, coverage)) => {
                    observing.transition(State::Running, || {
                        Details::count(Progress::new(
                            Unit::Observations,
                            snapshot.len(),
                            Some(snapshot.len()),
                        ))
                    });
                    observing.finish(State::Complete);
                    Ok((snapshot, coverage, observer.retrying(), observer.progress()))
                }
                Err(error) => {
                    observing.finish(if matches!(error, ScanError::Cancelled) {
                        State::Cancelled
                    } else {
                        State::Failed
                    });
                    Err(error)
                }
            }
        })
        .await;
        generation += 1;
        match round {
            Ok(Ok((observations, coverage, retrying, progress))) => {
                // Retain the final scan totals on the source action during delivery
                // and idle; the completed traversal child can vanish between UI frames.
                activity.transition(State::Running, || progress);
                worker.scan_state(
                    Source::Local,
                    if coverage == ObservationCoverage::Complete {
                        ScanState::Complete
                    } else {
                        ScanState::RetryScheduled
                    },
                    Some(observations.len() as u64),
                );
                // A read disturbed by concurrent changes, including the Engine's own transfers,
                // continues as a source read; only inaccessible evidence is a failed read.
                worker
                    .health(
                        Source::Local,
                        retrying,
                        coverage != ObservationCoverage::Complete,
                    )
                    .await;
                // A complete read identical to the one the Context holds for the same
                // collection epoch carries no new evidence, so it is not delivered again; on
                // a polled tree this avoids rebuilding and analyzing every item every interval.
                let unchanged = coverage == ObservationCoverage::Complete
                    && detectors.holds_local_capture(epoch, &observations);
                if unchanged {
                    crate::performance::event("local_capture_unchanged", observations.len());
                    idle_polls = idle_polls.saturating_add(1);
                    // The discarded read was as large as the scope; return its pages.
                    drop(observations);
                    crate::observability::memory::release_free_heap();
                } else {
                    idle_polls = 0;
                    if !deliver(
                        &worker,
                        vec![capture(
                            config,
                            generation,
                            epoch,
                            coverage,
                            CaptureEntries::Local(std::sync::Arc::new(observations)),
                        )],
                        &activity,
                    )
                    .await
                    {
                        break;
                    }
                }
                initial = false;
            }
            Ok(Err(ScanError::Cancelled)) => break,
            Ok(Err(_)) => {
                idle_polls = 0;
                observer = None;
                initial = true;
                worker.health(Source::Local, false, true).await;
                if !deliver(
                    &worker,
                    vec![capture(
                        config,
                        generation,
                        epoch,
                        ObservationCoverage::Unavailable,
                        CaptureEntries::Local(std::sync::Arc::new(Vec::new())),
                    )],
                    &activity,
                )
                .await
                {
                    break;
                }
                worker.health(Source::Local, false, true).await;
            }
            Err(_) => {
                worker.health(Source::Local, false, true).await;
                break;
            }
        }
        let event_fd = observer
            .as_ref()
            .and_then(|observer| observer.lock().ok()?.event_fd())
            .and_then(|fd| {
                // AsyncFd owns this duplicate and its raw descriptor stays valid until drop.
                unsafe {
                    tokio::io::unix::AsyncFd::register_with_interest(
                        fd,
                        tokio::io::Interest::READABLE,
                    )
                    .ok()
                }
            });
        let waiting = activity.child(
            Phase::Idle,
            State::Waiting(Wait::Refresh),
            Details::default(),
        );
        let mut settings = handle.performance.clone();
        let interval = settings.borrow_and_update().local_check_interval;
        let mut pause = handle.pause.clone();
        let paused = pause.borrow_and_update().is_some();
        let wake = tokio::select! {
            _ = cancelled(cancel) => "cancelled",
            _ = handle.local_refresh() => "refresh",
            _ = settings_changed(&mut settings) => "settings",
            _ = pause_changed(&mut pause) => "pause",
            _ = async {
                match &event_fd {
                    Some(fd) => { let _ = fd.readable().await; }
                    None => std::future::pending::<()>().await,
                }
            } => "filesystem",
            // With native notifications the tree is read again only when something
            // happened in it, when asked, or for the periodic audit; polling is the
            // fallback for trees that cannot be watched.
            _ = tokio::time::sleep(if event_fd.is_some() {
                super::observation::scanner::HASH_AUDIT_INTERVAL
            } else {
                poll_interval(interval, idle_polls)
            }), if !paused => "interval",
        };
        crate::performance::event("local_wake", wake);
        waiting.finish(if cancel.is_cancelled() {
            State::Cancelled
        } else {
            State::Complete
        });
        activity.finish(if cancel.is_cancelled() {
            State::Cancelled
        } else {
            State::Complete
        });
    }
    if !cancel.is_cancelled() && !handle.is_finished() {
        worker.failed(Source::Local).await;
    }
}
async fn remote(
    worker: Arc<SourceWorker>,
    accounts: Accounts,
    providers: crate::providers::Providers,
    ownership: Arc<RwLock<()>>,
) {
    let SourceWorker {
        config,
        detectors,
        handle,
        cancel,
        ..
    } = worker.as_ref();
    let initialization = worker.begin(Source::Remote, Phase::Initialize, State::Running);
    let Some(provider) = providers.get(&config.provider_id) else {
        initialization.finish(State::Failed);
        worker.health(Source::Remote, false, true).await;
        return;
    };
    let mut factory = ProviderRemoteObserverFactory::new();
    factory.register(config.provider_id.clone(), provider.observer());
    let observer = match factory.create(RemoteObserverConfig {
        account_id: config.roots.account_id.clone(),
        provider_id: config.provider_id.clone(),
        sync_root_id: config.sync_root_id.clone(),
        remote_root_id: config.roots.remote_root_id.clone(),
    }) {
        Ok(observer) => observer,
        Err(_) => {
            initialization.finish(State::Failed);
            worker.health(Source::Remote, false, true).await;
            return;
        }
    };
    // Resume from the stored change-feed position instead of relisting the whole scope.
    // Without a usable checkpoint the first round is a full listing, as before.
    let stored = {
        let scoped = detectors.clone();
        tokio::task::spawn_blocking(move || scoped.remote_checkpoint())
            .await
            .ok()
            .and_then(Result::ok)
            .flatten()
    };
    let resumed = match stored.clone() {
        Some(payload) => observer.restore(payload).await,
        None => false,
    };
    if observer.forgets_deletions() {
        // The stored resume point can be missing or older than a recorded deletion.
        let scoped = detectors.clone();
        let deletions = tokio::task::spawn_blocking(move || scoped.recorded_deletions()).await;
        match deletions {
            Ok(Ok(deletions)) => observer.recall_deletions(deletions),
            _ => eprintln!("DriveSync: recorded remote deletions could not be read"),
        }
    }
    let mut checkpointed = stored.filter(|_| resumed).as_deref().map(digest);
    // The observer revision whose payload is stored; an unchanged revision is not rebuilt.
    let mut checkpointed_revision = if resumed {
        observer.checkpoint_revision().await
    } else {
        None
    };
    initialization.finish(State::Complete);
    let mut mode = if resumed {
        RemoteObserveMode::Incremental
    } else {
        RemoteObserveMode::Initial
    };
    let mut invalidated = false;
    let mut logged = String::new();
    // Consecutive failed rounds; `retrying` stays set until a round succeeds.
    let mut stalled = 0u32;
    let mut retrying = false;
    // The observer's quiet view the Context holds: (collection epoch, capture generation,
    // observer revision). It lets an unchanged round skip materializing the whole view.
    let mut held: Option<(u64, u64, u64)> = None;
    let mut generation = 0;
    let mut collection_epoch = None;
    let mut collection: Option<ActivityGuard> = None;
    while !cancel.is_cancelled() && !handle.is_finished() {
        let activity = worker.begin(Source::Remote, Phase::Prepare, State::Running);
        if handle.take_reread(Source::Remote) {
            mode = RemoteObserveMode::Recovery;
            held = None;
            collection_epoch = None;
            if let Some(collection) = collection.take() {
                collection.finish(State::Cancelled);
            }
        }
        if retrying
            || matches!(
                mode,
                RemoteObserveMode::Initial | RemoteObserveMode::Recovery
            )
        {
            worker.health(Source::Remote, true, true).await;
        }
        // A paginated traversal may have started before a concurrent operation. Keep
        // the original epoch until every page has been collected or the traversal restarts.
        let epoch = *collection_epoch.get_or_insert_with(|| handle.collection_epoch());
        worker.scan_state(Source::Remote, ScanState::Reading, None);
        let collecting = collection
            .get_or_insert_with(|| worker.begin(Source::Remote, Phase::Collect, State::Running));
        collecting.set_state(State::Running);
        let observing = collecting.child(
            Phase::Observe,
            State::Waiting(Wait::Worker),
            Details::default(),
        );
        let held_revision = held
            .filter(|(held_epoch, held_generation, _)| {
                *held_epoch == epoch
                    && detectors
                        .remote_capture_generation(epoch)
                        .is_some_and(|(generation, _)| generation == *held_generation)
            })
            .map(|(_, _, revision)| revision);
        let round = async {
            let scoped = detectors.clone();
            let listing = observing.child_from(
                Origin::Shared,
                Phase::ReadInventory,
                State::Waiting(Wait::Worker),
                Details::default(),
            );
            let inputs = tokio::task::spawn_blocking(move || scoped.remote_round_inputs(listing))
                .await
                .map_err(|_| RemoteObserverError::Unavailable)?
                .map_err(|_| RemoteObserverError::Unavailable)?;
            observing.transition(State::Waiting(Wait::Ownership), Details::default);
            let _lease = tokio::select! {biased;_=cancelled(cancel)=>return Err(RemoteObserverError::Cancelled.into()),lease=ownership.clone().read_owned()=>lease};
            observing.transition(State::Waiting(Wait::Authorization), Details::default);
            let session = accounts
                .acquire_session(AcquireSessionRequest {
                    account_id: config.roots.account_id.clone(),
                })
                .await
                .map_err(|error| session_failure(error, mode))?;
            let session = provider.observer_session(&config.roots.account_id, &session.session);
            observing.transition(State::Running, Details::default);
            observer
                .observe(
                    RemoteObserveRequest {
                        content_required: inputs.content_required,
                        scope: RemoteScope {
                            account_id: config.roots.account_id.clone(),
                            provider_id: config.provider_id.clone(),
                            sync_root_id: config.sync_root_id.clone(),
                            remote_root_id: config.roots.remote_root_id.clone(),
                        },
                        mode,
                        known_remote_ids: inputs.known_remote_ids,
                        page_budget: Some(16),
                        held_revision,
                    },
                    session.as_ref(),
                    cancel,
                    RemoteActivity::new(collecting),
                )
                .await
        };
        // Session acquisition can commit refreshed credentials: retain the ownership lease
        // and await its real completion before allowing a disconnect to remove the account.
        let result = {
            let _sample = crate::performance::Sample::begin(match mode {
                RemoteObserveMode::Initial | RemoteObserveMode::Recovery => {
                    "remote_full_mode_round"
                }
                RemoteObserveMode::Incremental => "remote_incremental_mode_round",
            });
            let mut result = round.await;
            if let (Ok(read), Some(hidden)) = (&mut result, &config.hidden) {
                if read.coverage == ObservationCoverage::Complete
                    && !read.has_more
                    && !read.unchanged
                {
                    let hidden = hidden.clone();
                    let mut entries = std::mem::take(&mut read.observations);
                    let filtered = tokio::task::spawn_blocking(move || {
                        hidden.filter_remote(&mut entries).map(|()| entries)
                    })
                    .await;
                    match filtered {
                        Ok(Ok(entries)) => read.observations = entries,
                        _ => result = Err(RemoteObserverError::Unavailable.into()),
                    }
                }
            }
            result
        };
        if let Ok(result) = &result {
            let count = result.observations.len();
            observing.transition(State::Running, || {
                Details::count(Progress::new(Unit::Observations, count, Some(count)))
            });
        }
        observing.finish(match result {
            Ok(_) => State::Complete,
            Err(ref failure) if failure.kind == RemoteObserverError::Cancelled => State::Cancelled,
            Err(_) => State::Failed,
        });
        generation += 1;
        let mut settings = handle.performance.clone();
        let routine = settings.borrow_and_update().remote_check_interval;
        let mut pause = handle.pause.clone();
        let paused = pause.borrow_and_update().is_some();
        let delay = match result {
            Ok(mut result) => {
                let complete = result.coverage == ObservationCoverage::Complete && !result.has_more;
                if complete {
                    if let Some(collection) = collection.take() {
                        collection.finish(State::Complete);
                    }
                    // A held view was not read again: report the size of the one held.
                    let items = if result.unchanged {
                        detectors
                            .remote_capture_generation(epoch)
                            .map_or(0, |(_, items)| items)
                    } else {
                        result.observations.len()
                    };
                    worker.scan_state(Source::Remote, ScanState::Complete, Some(items as u64));
                }
                // A paginated round owns its partial data until it can publish a complete scope.
                worker
                    .health(Source::Remote, result.has_more, !complete)
                    .await;
                mode = RemoteObserveMode::Incremental;
                retrying = false;
                stalled = 0;
                if complete {
                    collection_epoch = None;
                    // As for local reads, a complete listing identical to the one the Context
                    // holds for the same collection epoch carries no new evidence; at rest this
                    // spares rebuilding and analyzing every item at each poll.
                    if result.unchanged {
                        crate::performance::event("remote_view_held", ());
                    } else if detectors.holds_remote_capture(epoch, &result.observations) {
                        crate::performance::event(
                            "remote_capture_unchanged",
                            result.observations.len(),
                        );
                        held = result.quiet_revision.and_then(|revision| {
                            detectors
                                .remote_capture_generation(epoch)
                                .map(|(held, _)| (epoch, held, revision))
                        });
                        // The discarded read was as large as the scope; return its pages.
                        drop(std::mem::take(&mut result.observations));
                        crate::observability::memory::release_free_heap();
                    } else {
                        // Only a quiet view is remembered; any other delivery forgets the last.
                        held = result
                            .quiet_revision
                            .map(|revision| (epoch, generation, revision));
                        if !deliver(
                            &worker,
                            vec![capture(
                                config,
                                generation,
                                epoch,
                                result.coverage,
                                CaptureEntries::Remote(std::sync::Arc::new(result.observations)),
                            )],
                            &activity,
                        )
                        .await
                        {
                            break;
                        }
                    }
                    invalidated = false;
                    logged.clear();
                    // Sampled before the payload: a change in between only makes the next
                    // round build it again.
                    let revision = observer.checkpoint_revision().await;
                    if revision.is_none() || revision != checkpointed_revision {
                        if let Some(payload) = observer.checkpoint().await {
                            let current = digest(&payload);
                            let mut stored = checkpointed == Some(current);
                            if !stored {
                                let scoped = detectors.clone();
                                stored = tokio::task::spawn_blocking(move || {
                                    scoped.store_remote_checkpoint(&payload)
                                })
                                .await
                                .is_ok_and(|result| result.is_ok());
                                if stored {
                                    checkpointed = Some(current);
                                }
                            }
                            if stored {
                                checkpointed_revision = revision;
                            }
                        }
                    }
                    // Effects that left the remote replica unchanged need no new round.
                    if handle.remote_collection_epoch() > epoch {
                        Duration::ZERO
                    } else {
                        routine
                    }
                } else {
                    if let Some(collection) = &collection {
                        collection.set_state(State::Waiting(Wait::Continuation));
                    }
                    Duration::from_millis(50)
                }
            }
            Err(failure) if failure.kind == RemoteObserverError::Cancelled => break,
            Err(failure) => {
                crate::performance::event("remote_round_error", failure.kind);
                if failure.resumable {
                    // The observer kept every page it read. The epoch stays with them.
                    if let Some(collection) = &collection {
                        collection.set_state(State::Waiting(Wait::Retry));
                    }
                } else {
                    if let Some(collection) = collection.take() {
                        collection.finish(State::Failed);
                    }
                    collection_epoch = None;
                }
                held = None;
                worker.health(Source::Remote, false, true).await;
                if !invalidated {
                    if !deliver(
                        &worker,
                        vec![capture(
                            config,
                            generation,
                            epoch,
                            ObservationCoverage::Unavailable,
                            CaptureEntries::Remote(std::sync::Arc::new(Vec::new())),
                        )],
                        &activity,
                    )
                    .await
                    {
                        break;
                    }
                    invalidated = true;
                }
                worker.health(Source::Remote, false, true).await;
                mode = if failure.resumable {
                    RemoteObserveMode::Incremental
                } else {
                    RemoteObserveMode::Recovery
                };
                retrying = true;
                stalled = if failure.pages_read > 0 {
                    1
                } else {
                    stalled + 1
                };
                let delay = retry_delay(&failure, stalled);
                worker.retrying(&failure, &mut logged, delay);
                delay
            }
        };
        let reason = if retrying { Wait::Retry } else { Wait::Refresh };
        let waiting = activity.child(Phase::Idle, State::Waiting(reason), Details::default());
        tokio::select! {
            _ = cancelled(cancel) => {},
            _ = handle.remote_refresh() => {},
            // Only a routine wait follows the configured interval.
            _ = settings_changed(&mut settings), if !retrying && delay == routine => {},
            _ = pause_changed(&mut pause), if !retrying && delay == routine => {},
            // A pause suspends routine queries only; pagination and recovery continue.
            _ = tokio::time::sleep(delay), if !(paused && delay == routine && !retrying) => {},
        }
        waiting.finish(if cancel.is_cancelled() {
            State::Cancelled
        } else {
            State::Complete
        });
        activity.finish(if cancel.is_cancelled() {
            State::Cancelled
        } else {
            State::Complete
        });
    }
    if !cancel.is_cancelled() && !handle.is_finished() {
        worker.failed(Source::Remote).await;
    }
}

/// Wait after a failure that needs a new traversal, and the longest wait of a resumed one.
const RETRY_INTERVAL: Duration = Duration::from_secs(15);
/// A provider may ask for a longer wait, up to this limit.
const MAX_RETRY_INTERVAL: Duration = Duration::from_secs(5 * 60);

/// A traversal that keeps advancing between refusals retries after a second, doubling up to
/// [`RETRY_INTERVAL`] while no page is accepted. A wait requested by the provider wins.
fn retry_delay(failure: &RemoteObserveFailure, stalled: u32) -> Duration {
    let delay = if failure.resumable {
        Duration::from_secs(1 << stalled.saturating_sub(1).min(4)).min(RETRY_INTERVAL)
    } else {
        RETRY_INTERVAL
    };
    let requested = failure
        .provider
        .as_ref()
        .and_then(|provider| provider.retry_after_seconds)
        .map_or(Duration::ZERO, Duration::from_secs);
    delay.max(requested.min(MAX_RETRY_INTERVAL))
}

/// A session that Accounts could not provide, named by its sanitized category. The observer
/// was not reached, so a pending restart of its traversal remains pending.
fn session_failure(
    error: crate::accounts::AccountsFailure,
    mode: RemoteObserveMode,
) -> RemoteObserveFailure {
    RemoteObserveFailure {
        kind: RemoteObserverError::AuthorizationRequired,
        resumable: mode == RemoteObserveMode::Incremental,
        pages_read: 0,
        provider: Some(Box::new(ProviderFailure {
            category: format!("{:?}", error.kind),
            step: Step::Session,
            http_status: None,
            reason: None,
            retry_after_seconds: None,
        })),
    }
}

/// Longest wait between polls of a tree that cannot be watched and keeps unchanged.
const IDLE_POLL_INTERVAL: Duration = Duration::from_secs(30);

/// Polling interval for a tree without change notifications, such as the Flatpak
/// document portal, whose FUSE mount delivers no inotify events. Each unchanged read
/// doubles the configured interval up to IDLE_POLL_INTERVAL; any change, failure or
/// refresh request returns to it. The Engine's own operations request a refresh, so
/// only changes made by other programs wait for the longer interval.
fn poll_interval(configured: Duration, idle_polls: u32) -> Duration {
    let ceiling = IDLE_POLL_INTERVAL.max(configured);
    configured
        .checked_mul(1u32 << idle_polls.min(8))
        .map_or(ceiling, |interval| interval.min(ceiling))
}

/// Identifies a stored checkpoint without keeping a copy of it.
fn digest(payload: &str) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    payload.hash(&mut hasher);
    hasher.finish()
}

fn capture(
    config: &OrchestratorConfig,
    generation: u64,
    collect_epoch: u64,
    coverage: ObservationCoverage,
    entries: CaptureEntries,
) -> Observation {
    Observation::Capture(Box::new(ScopeCapture {
        account_id: config.roots.account_id.clone(),
        provider_id: config.provider_id.clone(),
        sync_root_id: config.sync_root_id.clone(),
        local_root: config.roots.local_root.clone(),
        remote_root_id: config.roots.remote_root_id.clone(),
        generation,
        collect_epoch,
        coverage,
        observed_at: super::observation::scanner::now(),
        entries,
    }))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn an_unchanged_tree_is_polled_less_often_up_to_a_ceiling() {
        let base = Duration::from_secs(2);
        assert_eq!(poll_interval(base, 0), base);
        assert_eq!(poll_interval(base, 1), Duration::from_secs(4));
        assert_eq!(poll_interval(base, 3), Duration::from_secs(16));
        assert_eq!(poll_interval(base, 4), IDLE_POLL_INTERVAL);
        assert_eq!(poll_interval(base, u32::MAX), IDLE_POLL_INTERVAL);
        // A configured interval above the ceiling is kept.
        let slow = Duration::from_secs(120);
        assert_eq!(poll_interval(slow, 5), slow);
    }

    #[test]
    fn a_resumed_traversal_backs_off_only_while_it_does_not_advance() {
        let failure = |resumable, retry_after_seconds| RemoteObserveFailure {
            kind: RemoteObserverError::Unavailable,
            resumable,
            pages_read: 0,
            provider: Some(Box::new(ProviderFailure {
                category: "RateLimited".into(),
                step: Step::List,
                http_status: Some(429),
                reason: None,
                retry_after_seconds,
            })),
        };
        let seconds = |stalled| retry_delay(&failure(true, None), stalled).as_secs();
        assert_eq!([1, 2, 3, 4, 5, u32::MAX].map(seconds), [1, 2, 4, 8, 15, 15]);
        assert_eq!(retry_delay(&failure(false, None), 1), RETRY_INTERVAL);
        assert_eq!(
            retry_delay(&failure(true, Some(40)), 1),
            Duration::from_secs(40)
        );
        assert_eq!(
            retry_delay(&failure(true, Some(u64::MAX)), 1),
            MAX_RETRY_INTERVAL
        );
    }

    #[test]
    fn reads_that_differ_only_in_read_time_are_the_same_evidence() {
        let first = crate::detectors::context::tests::local_observation();
        let mut later = first.clone();
        later.observed_at = crate::detectors::observation::scanner::now();
        assert!(first.same_evidence(&later));
        let mut grown = later.clone();
        grown.size = crate::models::Evidence::Known(42);
        assert!(!first.same_evidence(&grown));
    }
    use crate::detectors::activity::{ActivityChannel, Scope};

    #[tokio::test]
    async fn delivery_reports_real_queue_backpressure_and_cancellation_drops_admission() {
        let channel = ActivityChannel::with_diagnostics(
            Scope {
                account: AccountId("account".into()),
                root: SyncRootId("root".into()),
            },
            true,
        );
        let session = channel.open(Source::Local);
        let batch = session.publisher().begin(
            Source::Local.origin(),
            None,
            Phase::Deliver,
            State::Running,
            Details::default(),
        );
        let (sender, mut receiver) = tokio::sync::mpsc::channel(1);
        sender.try_send("already queued").unwrap();
        let mut admission = Box::pin(track_admission(sender.send("pending"), || {
            batch.transition(State::Waiting(Wait::Queue), || {
                Details::count(Progress::new(Unit::Files, 1, Some(2)))
            });
        }));
        tokio::select! {
            biased;
            _ = &mut admission => panic!("full queue unexpectedly admitted work"),
            _ = std::future::ready(()) => {},
        }
        let active = channel.inbox().current().pop().unwrap();
        assert_eq!(active.state, State::Waiting(Wait::Queue));
        assert_eq!(active.details.progress[0].unwrap().completed, 1);
        assert_eq!(active.details.progress[0].unwrap().total, Some(2));

        drop(admission);
        drop(batch);
        assert_eq!(receiver.recv().await, Some("already queued"));
        assert!(receiver.try_recv().is_err());
        assert!(channel.inbox().current().is_empty());
        let log = channel.inbox().test_diagnostics();
        assert!(log.contains("event=Transition state=Waiting(Queue)"));
        assert!(log.contains("event=Finished state=Cancelled"));
    }
}
