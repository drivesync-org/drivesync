//! Notices a verification that stopped advancing without any error, and asks for one new
//! complete reading of the account.
//!
//! Failures have their own retries. This covers what they cannot: a session that is neither
//! confirmed nor working, reported no problem and waits for something that will not come.
//! What is measured is the lack of progress, never the total duration: a long listing, a
//! large file being hashed or a queue of transfers keeps changing the sampled state.
//!
//! A new reading only replaces evidence. It answers no review, clears no failed execution
//! and starts no effect; whatever it finds goes through the ordinary analysis, admission and
//! consent. At most one is requested per episode. If the verification stops again, the
//! episode is published as unfinished and waits for the user or for new evidence.
use super::*;
use crate::detectors::activity::{Origin, Phase as DetectorPhase, State as DetectorState};
use std::{
    collections::VecDeque,
    hash::{Hash, Hasher},
    time::{Duration, Instant},
};

/// Shortest time without progress that counts as stopped.
pub(crate) const LIMIT: Duration = Duration::from_secs(5 * 60);
/// Samples taken per limit. The state is not observed between them.
const SAMPLES: u32 = 10;
/// Readings requested without the user within one episode.
const AUTOMATIC: u32 = 1;
/// Occurrences kept for the session.
const RECORDED: usize = 8;
/// Waiting items named in the details.
const NAMED: usize = 5;

/// What the session published about stopped verifications.
#[derive(Clone, Debug, Default, PartialEq, Eq)]
pub(crate) struct Report {
    /// Details of the verification that did not finish, while it does not.
    pub(crate) unfinished: Option<Arc<str>>,
    /// Details of every earlier occurrence answered with a new reading, oldest first.
    pub(crate) repeated: Vec<Arc<str>>,
}

/// One sample of a session that is neither confirmed nor waiting for someone.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Sample {
    /// What is unfinished: the waiting items, sources and pending confirmation.
    subject: u64,
    /// Work done so far, which changes while anything advances.
    progress: u64,
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Condition {
    /// The last audit confirmed the evidence that is still current. Ends the episode.
    Confirmed,
    /// An operation runs or waits for its turn.
    Working,
    /// Paused, or a question, a failure or a retry already explains the wait.
    Explained,
    /// Nothing explains why the verification has not finished yet.
    Unfinished,
}

#[derive(Debug, PartialEq, Eq)]
enum Step {
    Wait,
    ReadAgain,
    Unfinished,
}

#[derive(Default)]
pub(super) struct Watch {
    next: Option<Instant>,
    sampled: Option<(Sample, Instant)>,
    /// Readings requested since the last confirmed verification.
    attempts: u32,
    unfinished: Option<(u64, Arc<str>)>,
    repeated: VecDeque<Arc<str>>,
    /// Items that a one-way or deletion policy keeps waiting on purpose.
    deliberate: BTreeSet<SynchronizationItem>,
}

impl Watch {
    pub(super) fn report(&self) -> Report {
        Report {
            unfinished: self.unfinished.as_ref().map(|(_, details)| details.clone()),
            repeated: self.repeated.iter().cloned().collect(),
        }
    }

    pub(super) fn deliberate(&mut self, item: SynchronizationItem) {
        self.deliberate.insert(item);
    }

    /// Applies a condition that needs no sampling; returns whether the notice was withdrawn.
    fn rest(&mut self, condition: Condition) -> bool {
        self.sampled = None;
        if condition == Condition::Confirmed && std::mem::take(&mut self.attempts) > 0 {
            eprintln!("DriveSync: the verification finished after a new reading");
        }
        // Work on other items does not finish the one that was reported.
        condition != Condition::Working && self.unfinished.take().is_some()
    }

    fn observe(&mut self, sample: Sample, now: Instant, limit: Duration) -> Step {
        // A different unfinished subject is no longer the one that was published; work on
        // other items does not withdraw it.
        if self
            .unfinished
            .as_ref()
            .is_some_and(|(subject, _)| *subject != sample.subject)
        {
            self.unfinished = None;
        }
        let since = match self.sampled {
            Some((previous, since)) if previous == sample => since,
            _ => {
                self.sampled = Some((sample, now));
                return Step::Wait;
            }
        };
        if self.unfinished.is_some() || now.duration_since(since) < limit {
            return Step::Wait;
        }
        self.sampled = Some((sample, now));
        if self.attempts < AUTOMATIC {
            Step::ReadAgain
        } else {
            Step::Unfinished
        }
    }

    fn record(&mut self, details: Arc<str>) {
        if self.repeated.len() == RECORDED {
            self.repeated.pop_front();
        }
        self.repeated.push_back(details);
    }
}

fn digest(value: impl Hash) -> u64 {
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    value.hash(&mut hasher);
    hasher.finish()
}

fn minutes(duration: Duration) -> String {
    match duration.as_secs() {
        seconds if seconds < 60 => format!("{seconds} s"),
        seconds => format!("{} min", seconds / 60),
    }
}

impl Orchestrator {
    /// A slower routine makes fewer readings, so it is given at least two of them.
    fn stall_limit(&self) -> Duration {
        let limit =
            Duration::from_millis(self.stall_limit.load(std::sync::atomic::Ordering::Relaxed));
        if limit < LIMIT {
            return limit;
        }
        let settings = self.performance.borrow();
        limit.max(settings.remote_check_interval * 2)
    }

    /// When the state must next be sampled; none while nothing is unfinished, so a verified
    /// account is never woken.
    pub(super) fn stall_deadline(&mut self) -> Option<Instant> {
        let condition = self.condition();
        if condition != Condition::Unfinished {
            self.stall.next = None;
            if self.stall.rest(condition) {
                self.coordinator.update(self, None);
            }
            return None;
        }
        let period = self.stall_limit() / SAMPLES;
        Some(
            *self
                .stall
                .next
                .get_or_insert_with(|| Instant::now() + period),
        )
    }

    fn condition(&self) -> Condition {
        if self.audits.detectors.is_none() || self.config.expected_root_identity.is_none() {
            return Condition::Explained;
        }
        if !self.active_items.is_empty() || !self.queued.is_empty() {
            return Condition::Working;
        }
        if self.blockers.is_empty() && self.audits.confirms(self.audit_key()) {
            return Condition::Confirmed;
        }
        // Every issue other than a wait is a question or a failure the user already sees.
        let only_waits = self.blockers.only_kinds(&[
            SynchronizationIssueKind::Deferred,
            SynchronizationIssueKind::DeferredFor(SynchronizationWait::FreshObservations),
            SynchronizationIssueKind::PreconditionFailed,
        ]);
        let failing = self
            .sources
            .iter()
            .any(|(source, issue)| issue.is_some() && !self.scanning_sources.contains(source));
        if self.pause.borrow().is_some() || self.recovery_failed || failing || !only_waits {
            Condition::Explained
        } else {
            Condition::Unfinished
        }
    }

    fn stall_sample(&mut self) -> Option<Sample> {
        let blockers = &self.blockers;
        self.stall
            .deliberate
            .retain(|item| blockers.contains_key(item));
        let detectors = self.audits.detectors.as_ref()?.activity_inbox().snapshot();
        // A reading that keeps failing is retried and explained by its own report.
        if detectors.remote_failure.is_some() {
            return None;
        }
        let waiting: Vec<_> = self
            .blockers
            .iter()
            .filter(|(item, _)| !self.stall.deliberate.contains(*item))
            .map(|(item, (_, issue))| (item, digest(format!("{:?}", issue.kind))))
            .collect();
        let awaiting = self.refresh_after.is_some() || self.affected.pending();
        if waiting.is_empty()
            && !self.stall.deliberate.is_empty()
            && !awaiting
            && self.scanning_sources.is_empty()
        {
            return None;
        }
        let subject = digest((
            &waiting,
            awaiting,
            format!("{:?}", self.scanning_sources),
            self.sources.len(),
        ));
        // Routine polls start and end between samples; only a reading that holds back the
        // account, or a delivery of its results, tells progress.
        let readings: Vec<_> = detectors
            .current
            .iter()
            .filter(|activity| match activity.origin {
                Origin::Local => self.scanning_sources.contains(&Source::Local),
                Origin::Remote => self.scanning_sources.contains(&Source::Remote),
                Origin::Shared => activity.phase != DetectorPhase::ReadInventory,
            } || activity.phase == DetectorPhase::Deliver)
            .filter(|activity| activity.state == DetectorState::Running)
            .map(|activity| {
                format!(
                    "{:?} {:?} {:?}",
                    activity.id, activity.phase, activity.details
                )
            })
            .collect();
        let operations = self.operation_counts;
        let initial = self.initial_sync.progress();
        let progress = digest((
            subject,
            readings,
            (
                operations.admitted,
                operations.dispatched,
                operations.confirmed,
                operations.unconfirmed,
                operations.abandoned_before_dispatch,
            ),
            initial.map(|initial| (initial.assessed, initial.total, initial.listing_complete)),
            self.audits.items(),
        ));
        Some(Sample { subject, progress })
    }

    /// Samples the state at its deadline and acts when it stopped changing.
    pub(super) fn sample_stall(&mut self) {
        self.stall.next = None;
        if self.condition() != Condition::Unfinished {
            return;
        }
        let Some(sample) = self.stall_sample() else {
            if self.stall.rest(Condition::Explained) {
                self.coordinator.update(self, None);
            }
            return;
        };
        let limit = self.stall_limit();
        match self.stall.observe(sample, Instant::now(), limit) {
            Step::Wait => {}
            Step::ReadAgain => {
                let (summary, details) = self.stall_details(limit);
                eprintln!(
                    "DriveSync: the verification stopped; reading the account again: {summary}"
                );
                self.stall.record(details);
                self.read_again();
            }
            Step::Unfinished => {
                let (summary, details) = self.stall_details(limit);
                eprintln!("DriveSync: the verification did not finish: {summary}");
                self.stall.unfinished = Some((sample.subject, details));
            }
        }
        self.coordinator.update(self, None);
    }

    /// The user asked to try again: one more reading, with the same limits as the first, and one
    /// more attempt at every item that failed. Analysis, policy and consent decide as always.
    pub(super) fn retry_verification(&mut self) {
        eprintln!("DriveSync: verifying again at the user's request");
        self.stall.rest(Condition::Explained);
        self.retries.clear();
        self.read_again();
        self.coordinator.update(self, None);
    }

    /// The user gave up on what is recorded about an item. The records end; both replicas stay as
    /// they are and are read again, and the ordinary analysis decides what new items need.
    pub(super) async fn compare_again(
        &mut self,
        item: &SynchronizationItem,
    ) -> Result<(), SynchronizationErrorKind> {
        let inside = |other: &SynchronizationItem| {
            same_item(other, item)
                || matches!((&item.local_path, &other.local_path), (Some(folder), Some(path))
                    if !folder.as_os_str().is_empty() && path.starts_with(folder))
        };
        if self.active_items.iter().any(inside) {
            return Err(SynchronizationErrorKind::ChangeUnfinished);
        }
        self.forgotten.extend(self.operator.forget(item).await?);
        eprintln!("DriveSync: comparing an item again at the user's request");
        self.blockers.retain(|_, (blocked, _)| !inside(blocked));
        self.pending().retain(|_, pending| !inside(&pending.item));
        self.retry_verification();
        Ok(())
    }

    /// Discards what earlier readings concluded and asks both sources for complete ones.
    /// Failed executions keep their limits, so nothing is sent or removed because of it.
    fn read_again(&mut self) {
        self.stall.attempts = self.stall.attempts.saturating_add(1);
        self.stall.sampled = None;
        self.unchanged.clear();
        self.audits.last = None;
        self.ledger.reopen();
        for source in &self.reread {
            source.store(true, std::sync::atomic::Ordering::SeqCst);
        }
        if let Some(detectors) = self.audits.detectors.clone() {
            tokio::task::spawn_blocking(move || detectors.release_idle_view(Duration::ZERO));
        }
        epochs::advance(&self.capture_epoch, &self.remote_epoch, true);
        self.local_refresh.notify_one();
        self.remote_refresh.notify_one();
    }

    /// A summary without file names for the log, and the complete text for the user.
    fn stall_details(&self, limit: Duration) -> (String, Arc<str>) {
        let mut kinds = BTreeMap::<String, usize>::new();
        for (_, issue) in self.blockers.values() {
            *kinds.entry(format!("{:?}", issue.kind)).or_default() += 1;
        }
        let source = |source| {
            if self.scanning_sources.contains(&source) {
                "reading".to_owned()
            } else {
                self.complete_captures
                    .get(&source)
                    .map_or("not read".into(), |epoch| format!("read at {epoch}"))
            }
        };
        let epoch = self.capture_epoch.load(std::sync::atomic::Ordering::SeqCst);
        let mut summary = format!(
            "no progress for {}; earlier attempts: {}; provider: {}; waiting items: {} {kinds:?}; \
             computer: {}; service: {}; current: {epoch}; awaiting confirmation: {}; audit: {}",
            minutes(limit),
            self.stall.attempts,
            self.config.provider_id.0,
            self.blockers.len(),
            source(Source::Local),
            source(Source::Remote),
            self.refresh_after.is_some() || self.affected.pending(),
            self.audits.describe(),
        );
        if let Some(initial) = self.initial_sync.progress() {
            summary.push_str(&format!(
                "; first pass: {} of {}",
                initial.assessed, initial.total
            ));
        }
        let mut details = summary.replace("; ", "\n");
        for (item, _) in self.blockers.values().take(NAMED) {
            let name = item
                .local_path
                .as_ref()
                .map(|path| path.display().to_string())
                .or_else(|| item.display_name.clone())
                .unwrap_or_else(|| "unnamed item".into());
            details.push_str(&format!("\n- {name}"));
        }
        (summary, details.into())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    const fn sample(subject: u64, progress: u64) -> Sample {
        Sample { subject, progress }
    }

    /// Feeds one sample per tenth of the limit and returns the steps other than waiting.
    fn run(watch: &mut Watch, start: Instant, samples: &[Sample]) -> Vec<(usize, Step)> {
        samples
            .iter()
            .enumerate()
            .filter_map(|(index, sample)| {
                let now = start + LIMIT / SAMPLES * index as u32;
                match watch.observe(*sample, now, LIMIT) {
                    Step::Wait => None,
                    step => {
                        match step {
                            Step::ReadAgain => watch.attempts += 1,
                            _ => watch.unfinished = Some((sample.subject, "details".into())),
                        }
                        Some((index, step))
                    }
                }
            })
            .collect()
    }

    #[test]
    fn slow_work_that_advances_is_never_taken_for_a_stop() {
        // Each step takes most of the limit, for many times the limit in total.
        let samples: Vec<_> = (0..500).map(|index| sample(1, index / 9)).collect();
        assert_eq!(run(&mut Watch::default(), Instant::now(), &samples), []);
    }

    #[test]
    fn one_reading_is_requested_and_a_second_stop_is_published_once() {
        let mut watch = Watch::default();
        let steps = run(&mut watch, Instant::now(), &[sample(1, 1); 500]);
        assert_eq!(steps, [(10, Step::ReadAgain), (20, Step::Unfinished)]);
        assert!(watch.report().unfinished.is_some());
    }

    #[test]
    fn other_work_keeps_the_notice_and_never_earns_another_reading() {
        let mut watch = Watch::default();
        run(&mut watch, Instant::now(), &[sample(1, 1); 30]);
        // Another file is transferred while the same item stays unfinished.
        run(&mut watch, Instant::now(), &[sample(1, 2); 3]);
        watch.rest(Condition::Working);
        assert!(watch.report().unfinished.is_some());
        // The unfinished item changed: the notice leaves, the attempts do not start over.
        let steps = run(&mut watch, Instant::now(), &[sample(2, 3); 30]);
        assert_eq!(steps, [(10, Step::Unfinished)]);
        // Only a confirmed verification ends the episode.
        watch.rest(Condition::Confirmed);
        assert_eq!(watch.report(), Report::default());
        let steps = run(&mut watch, Instant::now(), &[sample(2, 3); 15]);
        assert_eq!(steps, [(10, Step::ReadAgain)]);
    }

    #[test]
    fn a_pause_or_a_question_restarts_the_count() {
        let mut watch = Watch::default();
        let start = Instant::now();
        assert_eq!(run(&mut watch, start, &[sample(1, 1); 10]), []);
        watch.rest(Condition::Explained);
        assert_eq!(run(&mut watch, start + LIMIT, &[sample(1, 1); 10]), []);
    }

    #[test]
    fn recorded_occurrences_are_bounded() {
        let mut watch = Watch::default();
        for index in 0..RECORDED + 3 {
            watch.record(index.to_string().into());
        }
        let repeated = watch.report().repeated;
        assert_eq!(repeated.len(), RECORDED);
        assert_eq!(&*repeated[0], "3");
    }
}
