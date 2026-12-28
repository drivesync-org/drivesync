//! Per-file details for file managers: answered on request, then pushed only when they change.
//!
//! A consumer queries the paths it displays. Those paths become observed; after an Engine
//! view change the adapter samples them again and emits `FileStatesChanged` with only the
//! entries whose presented value differs from the last one delivered. Queries and samples run
//! one at a time, so a reply never overtakes a newer change on the same connection. When the
//! last consumer leaves the bus, nothing is observed any more.
use super::files;
use adw::gtk::{gio, glib};
use adw::prelude::*;
use drivesync_engine::Engine;
use std::{
    cell::RefCell,
    collections::{BTreeSet, HashMap, HashSet, VecDeque},
    path::Path,
    time::Duration,
};

/// Wire tuple: path, Engine item state, content availability and transfer fraction.
pub(super) type FileState = (String, String, String, f64);
/// Presented value of one path; `None` when the Engine has no details for it.
type Presented = Option<(String, String, f64)>;

/// Bounds the observed set above the consumer cache, so displayed items stay observed.
const OBSERVED_LIMIT: usize = 16_384;
/// Coalesces bursts of Engine view changes, such as transfer progress, into one sample.
const COALESCE: Duration = Duration::from_millis(250);

/// Last value delivered for each path a consumer asked about, in first-asked order.
#[derive(Default)]
struct Observed {
    last: HashMap<String, Presented>,
    order: VecDeque<String>,
    revision: u64,
}

impl Observed {
    fn record(&mut self, path: &str, value: Presented) {
        if self.last.insert(path.to_owned(), value).is_none() {
            self.order.push_back(path.to_owned());
            while self.order.len() > OBSERVED_LIMIT {
                if let Some(oldest) = self.order.pop_front() {
                    self.last.remove(&oldest);
                }
            }
        }
    }

    fn paths(&self) -> HashSet<String> {
        self.order.iter().cloned().collect()
    }

    /// Updates the delivered values from a fresh sample and returns only what changed.
    /// A path that lost its details is reported with empty state and availability.
    fn diff(&mut self, sampled: &[FileState]) -> Vec<FileState> {
        let current: HashMap<&str, (String, String, f64)> = sampled
            .iter()
            .map(|(path, state, availability, progress)| {
                (
                    path.as_str(),
                    (state.clone(), availability.clone(), *progress),
                )
            })
            .collect();
        let mut changes = Vec::new();
        for path in &self.order {
            let next = current.get(path.as_str()).cloned();
            let Some(last) = self.last.get_mut(path) else {
                continue;
            };
            if *last != next {
                let (state, availability, progress) =
                    next.clone().unwrap_or((String::new(), String::new(), -1.0));
                changes.push((path.clone(), state, availability, progress));
                *last = next;
            }
        }
        changes
    }
}

/// Watches one consumer's unique bus name until dropped.
struct Consumer(Option<Box<dyn FnOnce()>>);

impl Drop for Consumer {
    fn drop(&mut self) {
        if let Some(unwatch) = self.0.take() {
            unwatch();
        }
    }
}

enum Job {
    Request(Vec<String>, gio::DBusMethodInvocation),
    Sample,
}

#[derive(Default)]
struct Worker {
    engine: Option<Engine>,
    observed: Observed,
    /// Processes that asked about files and are still on the bus, by unique name.
    consumers: HashMap<String, Consumer>,
    requests: VecDeque<(Vec<String>, gio::DBusMethodInvocation)>,
    /// An Engine view changed since the last sample of the observed paths.
    dirty: bool,
    running: bool,
}

thread_local! {
    static WORKER: RefCell<Worker> = RefCell::new(Worker::default());
}

pub(super) fn attach_engine(engine: Engine) {
    WORKER.with(|worker| worker.borrow_mut().engine = Some(engine));
}

pub(super) fn detach_engine() {
    let consumers = WORKER.with(|worker| {
        let mut worker = worker.borrow_mut();
        worker.engine = None;
        worker.observed = Observed::default();
        worker.dirty = false;
        std::mem::take(&mut worker.consumers)
    });
    drop(consumers);
}

/// Views of the selected folders of an account, by name.
pub(super) fn folder_views(
    account: &drivesync_engine::AccountId,
) -> Vec<(
    String,
    std::sync::Arc<drivesync_engine::sync_view::AccountView>,
)> {
    WORKER.with(|worker| {
        let worker = worker.borrow();
        let views = worker
            .engine
            .as_ref()
            .and_then(|engine| engine.selected_folder_views(account));
        views.unwrap_or_default()
    })
}

/// Follows the caller until it leaves the bus; a caller already followed is left as is.
fn follow(invocation: &gio::DBusMethodInvocation) {
    let Some(name) = invocation.sender().map(|name| name.to_string()) else {
        return;
    };
    let new = WORKER.with(|worker| {
        let mut worker = worker.borrow_mut();
        let new = !worker.consumers.contains_key(&name);
        if new {
            worker.consumers.insert(name.clone(), Consumer(None));
        }
        new
    });
    if !new {
        return;
    }
    let watcher = gio::bus_watch_name_on_connection(
        &invocation.connection(),
        &name,
        gio::BusNameWatcherFlags::NONE,
        |_, _, _| {},
        |_, name| forget(name),
    );
    WORKER.with(|worker| {
        if let Some(consumer) = worker.borrow_mut().consumers.get_mut(&name) {
            consumer.0 = Some(Box::new(move || gio::bus_unwatch_name(watcher)));
        }
    });
}

/// Stops observing once no consumer is left to receive changes.
fn forget(name: &str) {
    let (consumer, unused) = WORKER.with(|worker| {
        let mut worker = worker.borrow_mut();
        let consumer = worker.consumers.remove(name);
        (consumer, worker.consumers.is_empty())
    });
    drop(consumer);
    if unused {
        reset();
    }
}

fn followed(invocation: &gio::DBusMethodInvocation) -> bool {
    invocation.sender().is_some_and(|name| {
        WORKER.with(|worker| worker.borrow().consumers.contains_key(name.as_str()))
    })
}

/// Number of paths sampled after each Engine view change.
#[cfg(test)]
pub(super) fn observed_count() -> usize {
    WORKER.with(|worker| worker.borrow().observed.order.len())
}

/// Forgets observed paths after a root or privacy change, when consumers ask again, or
/// once no consumer is left.
pub(super) fn reset() {
    WORKER.with(|worker| {
        let mut worker = worker.borrow_mut();
        let revision = worker.observed.revision;
        worker.observed = Observed {
            revision,
            ..Observed::default()
        };
        worker.dirty = false;
    });
}

/// Called for every newer Engine view; does nothing while no path is observed.
pub(super) fn engine_changed() {
    let start = WORKER.with(|worker| {
        let mut worker = worker.borrow_mut();
        if worker.observed.order.is_empty() {
            return false;
        }
        worker.dirty = true;
        !worker.running
    });
    if start {
        spawn();
    }
}

/// Caller-supplied paths bound the response; collection stays entirely inside the Engine.
pub(super) fn file_states(parameters: &glib::Variant, invocation: gio::DBusMethodInvocation) {
    if !files::file_details_shared() {
        invocation.return_value(Some(&(Vec::<FileState>::new(),).to_variant()));
        return;
    }
    let Some((paths,)) = parameters
        .get::<(Vec<String>,)>()
        .filter(|(paths,)| paths.len() <= 256)
    else {
        invocation.return_dbus_error(
            "org.freedesktop.DBus.Error.InvalidArgs",
            "At most 256 paths are accepted",
        );
        return;
    };
    if WORKER.with(|worker| worker.borrow().engine.is_none()) {
        invocation.return_dbus_error("com.rtosta.DriveSync.Unavailable", "Engine unavailable");
        return;
    }
    follow(&invocation);
    let start = WORKER.with(|worker| {
        let mut worker = worker.borrow_mut();
        worker.requests.push_back((paths, invocation));
        !worker.running
    });
    if start {
        spawn();
    }
}

fn spawn() {
    WORKER.with(|worker| worker.borrow_mut().running = true);
    glib::spawn_future_local(run());
}

fn next_job() -> Option<(Job, Option<Engine>)> {
    WORKER.with(|worker| {
        let mut worker = worker.borrow_mut();
        let engine = worker.engine.clone();
        if let Some((paths, invocation)) = worker.requests.pop_front() {
            return Some((Job::Request(paths, invocation), engine));
        }
        if worker.dirty && engine.is_some() {
            worker.dirty = false;
            return Some((Job::Sample, engine));
        }
        worker.running = false;
        None
    })
}

async fn run() {
    while let Some((job, engine)) = next_job() {
        match job {
            Job::Request(paths, invocation) => {
                let Some(engine) = engine else {
                    invocation.return_dbus_error(
                        "com.rtosta.DriveSync.Unavailable",
                        "Engine unavailable",
                    );
                    continue;
                };
                let requested: HashSet<String> = paths.iter().cloned().collect();
                let states = collect(&engine, &requested).await;
                // A caller that left while its answer was collected has nothing to follow.
                let followed = followed(&invocation);
                WORKER.with(|worker| {
                    if !followed {
                        return;
                    }
                    let observed = &mut worker.borrow_mut().observed;
                    let by_path: HashMap<&str, &FileState> = states
                        .iter()
                        .map(|entry| (entry.0.as_str(), entry))
                        .collect();
                    for path in &paths {
                        let value =
                            by_path
                                .get(path.as_str())
                                .map(|(_, state, availability, progress)| {
                                    (state.clone(), availability.clone(), *progress)
                                });
                        observed.record(path, value);
                    }
                });
                invocation.return_value(Some(&(states,).to_variant()));
            }
            Job::Sample => {
                glib::timeout_future(COALESCE).await;
                let Some(engine) = engine else {
                    continue;
                };
                let paths = WORKER.with(|worker| worker.borrow().observed.paths());
                if paths.is_empty() {
                    continue;
                }
                let states = collect(&engine, &paths).await;
                let changes = WORKER.with(|worker| {
                    let observed = &mut worker.borrow_mut().observed;
                    let changes = observed.diff(&states);
                    if !changes.is_empty() {
                        observed.revision = observed.revision.saturating_add(1);
                    }
                    (observed.revision, changes)
                });
                if !changes.1.is_empty() {
                    files::emit_file_states(&changes.to_variant());
                }
            }
        }
    }
}

/// Samples public Engine item views for the requested native paths only.
async fn collect(engine: &Engine, requested: &HashSet<String>) -> Vec<FileState> {
    use drivesync_engine::{models::ContentAvailability, ListAccountsRequest};
    let mut states = Vec::new();
    if !files::file_details_shared() {
        return states;
    }
    if let Ok(accounts) = engine
        .list_accounts(ListAccountsRequest { provider: None })
        .await
    {
        for account in accounts.accounts {
            let Some(configured) = files::local_root(&account.id) else {
                continue;
            };
            let relative: BTreeSet<_> = requested
                .iter()
                .filter_map(|path| Path::new(path).strip_prefix(&configured).ok())
                .filter(|path| !path.as_os_str().is_empty())
                .map(Path::to_path_buf)
                .collect();
            if relative.is_empty() {
                continue;
            }
            let Ok(Some(catalog)) = engine
                .path_synchronization_states(account.id.clone(), relative)
                .await
            else {
                continue;
            };
            let root = engine
                .account_synchronization_view(&account.id)
                .and_then(|view| view.root.clone());
            if files::local_root(&account.id).as_ref() != Some(&configured) {
                continue;
            }
            for item in catalog.items {
                let Some(relative) = &item.item.local_path else {
                    continue;
                };
                let Some(absolute) = native_item_path(Path::new(&configured), relative) else {
                    continue;
                };
                let Some(path) = absolute.to_str().filter(|path| requested.contains(*path)) else {
                    continue;
                };
                let progress = root
                    .as_ref()
                    .and_then(|root| {
                        root.actions.iter().find(|action| {
                            action
                                .item
                                .as_ref()
                                .is_some_and(|active| active.item_id == item.item.item_id)
                        })
                    })
                    .map_or(-1.0, |action| transfer_fraction(&action.progress));
                let availability = match item.availability {
                    ContentAvailability::Local => "local",
                    ContentAvailability::RemoteOnly => "remote-only",
                    ContentAvailability::Unknown => "unknown",
                    ContentAvailability::NotApplicable => "not-applicable",
                };
                states.push((
                    path.into(),
                    item.state.key().into(),
                    availability.into(),
                    progress,
                ));
            }
        }
    }
    // Sharing can be revoked while the Engine query is suspended.
    if !files::file_details_shared() {
        states.clear();
    }
    states.retain(|(path, _, _, _)| files::within_configured_root(path));
    states
}

/// Whole percent, the precision consumers present; finer steps are not changes.
fn transfer_fraction(progress: &drivesync_engine::sync_view::Progress) -> f64 {
    use drivesync_engine::sync_view::Unit;
    [
        Unit::BytesConfirmed,
        Unit::BytesReceived,
        Unit::BytesSubmitted,
    ]
    .into_iter()
    .find_map(|unit| {
        progress
            .quantities
            .iter()
            .find(|quantity| quantity.unit == unit && quantity.total.is_some_and(|total| total > 0))
    })
    .map_or(-1.0, |quantity| {
        let fraction = (quantity.processed as f64 / quantity.total.unwrap() as f64).clamp(0.0, 1.0);
        (fraction * 100.0).floor() / 100.0
    })
}

fn native_item_path(root: &Path, relative: &Path) -> Option<std::path::PathBuf> {
    if relative.is_absolute()
        || relative
            .components()
            .any(|part| matches!(part, std::path::Component::ParentDir))
    {
        return None;
    }
    crate::services::local_folder::validated_native_path(&root.join(relative))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn entry(path: &str, state: &str, progress: f64) -> FileState {
        (path.into(), state.into(), "local".into(), progress)
    }

    #[test]
    fn observed_paths_report_only_changed_presentation() {
        let mut observed = Observed::default();
        observed.record("/r/a", Some(("synced".into(), "local".into(), -1.0)));
        observed.record("/r/b", None);
        let unchanged = [entry("/r/a", "synced", -1.0)];
        assert!(observed.diff(&unchanged).is_empty());
        assert!(observed.diff(&unchanged).is_empty());
        let changed = [
            entry("/r/a", "syncing", 0.25),
            entry("/r/b", "waiting", -1.0),
        ];
        assert_eq!(
            observed.diff(&changed),
            vec![
                entry("/r/a", "syncing", 0.25),
                entry("/r/b", "waiting", -1.0)
            ]
        );
        assert!(observed.diff(&changed).is_empty());
        assert_eq!(
            observed.diff(&[entry("/r/b", "waiting", -1.0)]),
            vec![(String::from("/r/a"), String::new(), String::new(), -1.0)]
        );
    }

    #[test]
    fn unobserved_paths_are_never_reported() {
        let mut observed = Observed::default();
        observed.record("/r/a", None);
        assert!(observed
            .diff(&[entry("/r/other", "synced", -1.0)])
            .is_empty());
    }

    #[test]
    fn observed_set_is_bounded_oldest_first() {
        let mut observed = Observed::default();
        for index in 0..=OBSERVED_LIMIT {
            observed.record(&format!("/r/{index}"), None);
        }
        assert_eq!(observed.order.len(), OBSERVED_LIMIT);
        assert!(!observed.last.contains_key("/r/0"));
        assert!(observed.last.contains_key(&format!("/r/{OBSERVED_LIMIT}")));
        observed.record("/r/1", None);
        assert_eq!(observed.order.len(), OBSERVED_LIMIT);
    }

    #[test]
    fn file_transfer_progress_preserves_download_and_upload_measurements() {
        use drivesync_engine::sync_view::{Coverage, Progress, Quantity, Unit};
        for unit in [
            Unit::BytesReceived,
            Unit::BytesSubmitted,
            Unit::BytesConfirmed,
        ] {
            let mut progress = Progress {
                coverage: Coverage::Determined,
                primary: None,
                quantities: vec![Quantity {
                    unit,
                    processed: 25,
                    total: Some(100),
                }],
            };
            assert_eq!(transfer_fraction(&progress), 0.25);
            progress.quantities[0].processed = 25_999;
            progress.quantities[0].total = Some(100_000);
            assert_eq!(transfer_fraction(&progress), 0.25);
            progress.quantities[0].processed = 200;
            progress.quantities[0].total = Some(100);
            assert_eq!(transfer_fraction(&progress), 1.0);
            progress.quantities[0].total = Some(0);
            assert_eq!(transfer_fraction(&progress), -1.0);
            progress.quantities[0].total = None;
            assert_eq!(transfer_fraction(&progress), -1.0);
        }
    }

    #[test]
    fn item_paths_use_only_native_roots_and_cannot_escape() {
        assert_eq!(
            native_item_path(Path::new("/home/user/Drive"), Path::new("nested/file.txt")),
            Some("/home/user/Drive/nested/file.txt".into())
        );
        for relative in ["/etc/passwd", "../outside", "nested/../../outside"] {
            assert!(native_item_path(Path::new("/home/user/Drive"), Path::new(relative)).is_none());
        }
        assert!(
            native_item_path(Path::new("/run/flatpak/doc/grant/Drive"), Path::new("file"))
                .is_none()
        );
    }
}
