//! What people do with files one step after another, without looking at the synchronization.
//!
//! Every sequence runs in each service, with files saved in place and replaced as editors do, and
//! with the steps at different distances: at once, shortly after, while the first effect is being
//! sent, once everything is synchronized, and with the computer turned off right after the last
//! one. The person answers the deletions that are proposed only at the end, and both sides must
//! then hold what the sequence left.
use super::super::*;
use std::collections::{BTreeMap, BTreeSet};

const SERVICES: [Service; 3] = [Service::Google, Service::Dropbox, Service::OneDrive];

#[derive(Clone, Copy, Debug, PartialEq)]
enum Step {
    Save(&'static str, &'static str),
    /// Also renames, and replaces what is at the destination.
    Move(&'static str, &'static str),
    Copy(&'static str, &'static str),
    /// Leaves the synchronized folder, for the trash or for another place.
    Take(&'static str),
    /// Brings back what the last `Take` took from this path.
    Return(&'static str),
    Folder(&'static str),
    /// Somebody moves or renames it in the service.
    MoveThere(&'static str, &'static str),
}
use Step::*;

/// Distance between one step and the next.
#[derive(Clone, Copy, Debug, PartialEq)]
enum Pace {
    After(u64),
    /// The first effect reaches the service only after the last step.
    Sending,
    /// The service applied the first effect, whose answer arrives only after the last step.
    Sent,
    Synchronized,
    /// All steps at once, and the computer turns off this long after them.
    TurnedOff(u64),
}

/// The pauses between 40 and 130 ms reach what happens between noticing a file and sending it.
const PACES: [Pace; 11] = [
    Pace::After(0),
    Pace::After(40),
    Pace::After(70),
    Pace::After(100),
    Pace::After(130),
    Pace::After(400),
    Pace::Sending,
    Pace::Sent,
    Pace::Synchronized,
    Pace::TurnedOff(0),
    Pace::TurnedOff(90),
];

#[derive(Clone, Copy, Debug, PartialEq)]
enum Saving {
    InPlace,
    Replacing,
}

struct Case {
    name: &'static str,
    steps: &'static [Step],
    /// Items that remain the same in the service, from their former path to the last one.
    same: &'static [(&'static str, &'static str)],
    /// Paths whose deletion may be proposed, each one once.
    asks: &'static [&'static str],
}

/// The content of every file, by path.
type Files = BTreeMap<String, String>;

/// Files both sides hold before each sequence.
fn before(steps: &[Step]) -> Files {
    let mut files: Files = [
        ("doc.txt", "outer"),
        ("d/doc.txt", "inner"),
        ("d/keep.txt", "keep"),
        ("t/other.txt", "other"),
    ]
    .map(|(path, content)| (path.into(), content.into()))
    .into();
    if steps.iter().any(|step| matches!(step, Copy("many", _))) {
        files.extend((0..12).map(|i| (format!("many/{i}.txt"), format!("content {i}"))));
    }
    files
}

/// What the steps leave, as any file manager would.
fn after(steps: &[Step]) -> Files {
    fn under<'a>(path: &'a str, top: &str) -> Option<&'a str> {
        let rest = path.strip_prefix(top)?;
        (rest.is_empty() || rest.starts_with('/')).then_some(rest)
    }
    fn select(files: &Files, top: &str, to: &str) -> Files {
        let found = files.iter().filter_map(|(path, content)| {
            Some((format!("{to}{}", under(path, top)?), content.clone()))
        });
        found.collect()
    }
    let mut files = before(steps);
    let mut taken = Files::new();
    for step in steps {
        match *step {
            Save(path, content) => {
                files.insert(path.into(), content.into());
            }
            Copy(from, to) => files.extend(select(&files, from, to)),
            Move(from, to) | MoveThere(from, to) => {
                let moved = select(&files, from, to);
                files.retain(|path, _| under(path, from).is_none());
                files.extend(moved);
            }
            Take(path) => {
                taken = select(&files, path, path);
                files.retain(|other, _| under(other, path).is_none());
            }
            Return(_) => files.extend(std::mem::take(&mut taken)),
            Folder(_) => {}
        }
    }
    files
}

fn act(h: &Harness, saving: Saving, step: Step) {
    let local = h.local("a");
    let outside = |path: &str| h.directory.join("outside").join(path.replace('/', "-"));
    match step {
        Save(path, content) if saving == Saving::InPlace => local.write(path, content.as_bytes()),
        Save(path, content) => local.write_atomic(path, content.as_bytes()),
        Move(from, to) => local.rename(from, to),
        Copy(from, to) if local.path(from).is_dir() => {
            for entry in std::fs::read_dir(local.path(from)).unwrap() {
                let name = entry.unwrap().file_name().into_string().unwrap();
                local.write(
                    &format!("{to}/{name}"),
                    &local.read(&format!("{from}/{name}")),
                );
            }
        }
        Copy(from, to) => local.write(to, &local.read(from)),
        Take(path) => {
            std::fs::create_dir_all(h.directory.join("outside")).unwrap();
            std::fs::rename(local.path(path), outside(path)).unwrap();
        }
        Return(path) => std::fs::rename(outside(path), local.path(path)).unwrap(),
        Folder(path) => local.mkdir(path),
        MoveThere(from, to) => {
            let id = h.remote_id("a", from);
            let (parent, name) = to.rsplit_once('/').unwrap();
            h.remote("a").move_to(&id, &h.remote_id("a", parent));
            h.remote("a").rename(&id, name);
        }
    }
}

/// Answers what is asked until both sides rest, and fails instead of waiting for the scenario's
/// own deadline, so that every failing combination is reported.
async fn wait_for_rest(h: &Harness, asked: &mut Vec<String>) -> Result<(), String> {
    let account = h.acct("a").account.id.clone();
    let mut answered = BTreeSet::new();
    let start = std::time::Instant::now();
    while !h.converged("a") {
        let pending = h.engine.pending_deletions(account.clone()).await.unwrap();
        for request in pending {
            if answered.insert(request.id.clone()) {
                asked.push(h.own_path(&request.path).to_string_lossy().into_owned());
                let _ = h
                    .engine
                    .answer_deletions(account.clone(), vec![request.id], true)
                    .await;
            }
        }
        if start.elapsed() > Duration::from_secs(30) {
            return Err(format!(
                "never at rest: blocker={:?} violations={:?}",
                h.blocker("a"),
                h.violations("a")
            ));
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    Ok(())
}

/// Both sides hold exactly these files, and nothing is left to do or to show.
async fn expect(h: &Harness, expected: &Files, asked: &mut Vec<String>) -> Result<(), String> {
    wait_for_rest(h, asked).await?;
    // Nothing else may appear later, such as a second copy or a repeated question.
    h.observe_cycles("a", 1).await;
    wait_for_rest(h, asked).await?;
    let expected: BTreeMap<_, _> = expected
        .iter()
        .map(|(path, content)| (path.clone(), Some(drive::sha256_hex(content.as_bytes()))))
        .collect();
    let files = |tree: Vec<Entry>| -> BTreeMap<_, _> {
        let files = tree.into_iter().filter(|entry| !entry.directory);
        files.map(|entry| (entry.path, entry.sha256)).collect()
    };
    let computer = files(h.local("a").tree());
    let service = files(h.remote("a").tree(&h.remote_root("a")));
    if computer != expected || service != expected {
        return Err(format!(
            "another result: computer={:?} service={:?}",
            computer.keys(),
            service.keys()
        ));
    }
    if h.view_pending("a") > 0 || h.blocker("a").is_some() || h.stale_pending("a").is_some() {
        return Err(format!("something stays on screen: {:?}", h.blocker("a")));
    }
    Ok(())
}

async fn run(case: &Case, service: Service, saving: Saving, pace: Pace) -> Result<(), String> {
    let seed = before(case.steps)
        .iter()
        .fold(Seed::new(), |seed, (path, content)| {
            seed.local_file(path, content.as_bytes())
        });
    let mut h = Scenario::new("daily-use")
        .service(service)
        .account("a", seed)
        .launch(Mode::Configured)
        .await;
    h.converge("a").await;
    let ids: Vec<_> = case
        .same
        .iter()
        .map(|(from, _)| h.remote_id("a", from))
        .collect();
    let gate = Gate::new();
    let first = match case.steps[0] {
        Folder(_) => Endpoint::Create,
        // What is replaced receives the content, instead of leaving its place.
        Move(_, to) if !before(case.steps).contains_key(to) => Endpoint::Update,
        _ => Endpoint::UploadChunk,
    };
    match pace {
        Pace::Sending => h.inject("a", first, Fault::Hold(gate.clone()), Some(1)),
        Pace::Sent => h.inject("a", first, Fault::HoldAfterApply(gate.clone()), Some(1)),
        _ => {}
    }
    let mut asked = Vec::new();
    for (index, step) in case.steps.iter().enumerate() {
        act(&h, saving, *step);
        match pace {
            Pace::After(pause) => tokio::time::sleep(Duration::from_millis(pause)).await,
            Pace::Sending | Pace::Sent if index == 0 => h.wait_gate(&gate).await,
            Pace::Synchronized => wait_for_rest(&h, &mut asked).await?,
            _ => {}
        }
    }
    match pace {
        Pace::Sending | Pace::Sent => {
            tokio::time::sleep(Duration::from_millis(300)).await;
            gate.release();
        }
        Pace::TurnedOff(pause) => {
            tokio::time::sleep(Duration::from_millis(pause)).await;
            h.crash_engine().await;
        }
        _ => {}
    }
    expect(&h, &after(case.steps), &mut asked).await?;
    // What an editor replaced and the person moved while nobody was watching cannot be told
    // from another file, so it may become a new item in place of the deleted one.
    let unseen = matches!(pace, Pace::TurnedOff(_)) && saving == Saving::Replacing;
    if !unseen {
        for ((from, to), id) in case.same.iter().zip(ids) {
            if h.remote_id("a", to) != id {
                return Err(format!("{from} became another item at {to}"));
            }
        }
        if pace == Pace::Synchronized {
            // Every step had its own answer, so a path may leave more than once.
            asked.dedup();
        }
        let twice = asked.iter().collect::<BTreeSet<_>>().len() != asked.len();
        if twice || asked.iter().any(|path| !case.asks.contains(&&**path)) {
            return Err(format!("unexpected questions: {asked:?}"));
        }
    }
    h.finish().await;
    Ok(())
}

/// Runs every combination and reports all that fail.
async fn check_all<F>(runs: Vec<(String, F)>)
where
    F: std::future::Future<Output = Result<(), String>> + Send + 'static,
{
    // All sequences share the user's inotify instance limit. A separate pool per
    // test can exhaust it and silently run rename cases without event coverage.
    static SLOTS: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(12);
    let mut set = tokio::task::JoinSet::new();
    for (name, run) in runs {
        set.spawn(async move {
            let _slot = SLOTS.acquire().await.unwrap();
            let result = tokio::spawn(run).await;
            result
                .unwrap_or_else(|panic| Err(panic.to_string()))
                .map_err(|why| format!("{name}: {why}"))
        });
    }
    let mut failures = Vec::new();
    while let Some(result) = set.join_next().await {
        failures.extend(result.unwrap().err());
    }
    failures.sort();
    assert!(failures.is_empty(), "{}", failures.join("\n"));
}

async fn check(case: Case) {
    let case = Arc::new(case);
    let saves = case.steps.iter().any(|step| matches!(step, Save(..)));
    let sends = !matches!(case.steps[0], Take(_));
    let mut runs = Vec::new();
    for service in SERVICES {
        for saving in [Saving::InPlace, Saving::Replacing] {
            for pace in PACES {
                if (saving == Saving::Replacing && !saves)
                    || (matches!(pace, Pace::Sending | Pace::Sent) && !sends)
                {
                    continue;
                }
                let case = case.clone();
                runs.push((
                    format!("{} {service:?} {saving:?} {pace:?}", case.name),
                    async move { run(&case, service, saving, pace).await },
                ));
            }
        }
    }
    check_all(runs).await;
}

macro_rules! sequences {
    ($($test:ident: $steps:expr, same $same:expr, asks $asks:expr;)*) => {$(
        #[tokio::test(flavor = "multi_thread", worker_threads = 4)]
        async fn $test() {
            check(Case {
                name: stringify!($test),
                steps: &$steps,
                same: &$same,
                asks: &$asks,
            })
            .await;
        }
    )*};
}

sequences! {
    a_new_file_is_moved_suite_regular:
        [Save("d/new.txt", "new"), Move("d/new.txt", "t/new.txt")],
        same [], asks [];
    a_new_file_is_renamed_suite_regular:
        [Save("d/new.txt", "new"), Move("d/new.txt", "d/named.txt")],
        same [], asks [];
    a_new_file_is_edited_suite_regular:
        [Save("d/new.txt", "new"), Save("d/new.txt", "edited")],
        same [], asks [];
    a_new_file_is_deleted_suite_regular:
        [Save("d/new.txt", "new"), Take("d/new.txt")],
        same [], asks ["d/new.txt"];
    an_edited_file_is_moved_suite_regular:
        [Save("d/doc.txt", "edited"), Move("d/doc.txt", "t/doc.txt")],
        same [("d/doc.txt", "t/doc.txt")], asks [];
    an_edited_file_is_renamed_suite_regular:
        [Save("d/doc.txt", "edited"), Move("d/doc.txt", "d/named.txt")],
        same [("d/doc.txt", "d/named.txt")], asks [];
    an_edited_file_is_deleted_suite_regular:
        [Save("d/doc.txt", "edited"), Take("d/doc.txt")],
        same [], asks ["d/doc.txt"];
    a_new_file_is_edited_then_deleted_suite_regular:
        [Save("d/new.txt", "new"), Save("d/new.txt", "edited"), Take("d/new.txt")],
        same [], asks ["d/new.txt"];
    a_file_is_saved_five_times_suite_regular:
        [Save("d/doc.txt", "1"), Save("d/doc.txt", "2"), Save("d/doc.txt", "3"),
         Save("d/doc.txt", "4"), Save("d/doc.txt", "5")],
        same [("d/doc.txt", "d/doc.txt")], asks [];
    an_edited_file_is_renamed_then_moved_suite_regular:
        [Save("d/doc.txt", "edited"), Move("d/doc.txt", "d/named.txt"),
         Move("d/named.txt", "t/named.txt")],
        same [("d/doc.txt", "t/named.txt")], asks [];
    a_file_is_moved_and_brought_back_suite_regular:
        [Move("d/doc.txt", "t/doc.txt"), Move("t/doc.txt", "d/doc.txt")],
        same [("d/doc.txt", "d/doc.txt")], asks [];
    a_deleted_file_gives_its_name_to_another_suite_regular:
        [Take("d/doc.txt"), Save("d/doc.txt", "another")],
        same [], asks ["d/doc.txt"];
    a_file_leaves_and_returns_suite_regular:
        [Take("d/doc.txt"), Return("d/doc.txt")],
        same [], asks ["d/doc.txt"];
    a_file_replaces_another_suite_regular:
        [Move("doc.txt", "d/doc.txt")],
        same [], asks ["doc.txt"];
    a_file_replaces_another_and_returns_suite_regular:
        [Move("doc.txt", "d/doc.txt"), Move("d/doc.txt", "doc.txt")],
        same [], asks ["doc.txt", "d/doc.txt"];
    a_file_replaces_another_returns_and_is_deleted_suite_regular:
        [Move("doc.txt", "d/doc.txt"), Move("d/doc.txt", "doc.txt"), Take("doc.txt")],
        same [], asks ["doc.txt", "d/doc.txt"];
    a_copy_is_edited_suite_regular:
        [Copy("d/doc.txt", "t/doc.txt"), Save("t/doc.txt", "edited")],
        same [("d/doc.txt", "d/doc.txt")], asks [];
    a_new_folder_is_filled_and_renamed_suite_regular:
        [Folder("new"), Save("new/1.txt", "one"), Save("new/2.txt", "two"), Move("new", "named")],
        same [], asks [];
    the_folder_of_an_edited_file_is_moved_suite_regular:
        [Save("d/doc.txt", "edited"), Move("d", "t/d")],
        same [("d", "t/d"), ("d/doc.txt", "t/d/doc.txt")], asks [];
    the_folder_of_an_edited_file_is_deleted_suite_regular:
        [Save("d/doc.txt", "edited"), Take("d")],
        same [], asks ["d", "d/doc.txt", "d/keep.txt"];
    a_copied_folder_is_moved_suite_regular:
        [Copy("many", "t/copy"), Move("t/copy", "d/copy")],
        same [("many", "many")], asks [];
    a_folder_leaves_and_returns_suite_regular:
        [Take("d"), Return("d")],
        same [], asks ["d", "d/doc.txt", "d/keep.txt"];
    an_edited_file_is_moved_in_the_service_suite_regular:
        [Save("d/doc.txt", "edited"), MoveThere("d/doc.txt", "t/named.txt")],
        same [("d/doc.txt", "t/named.txt")], asks [];
}

/// Files that are only in the service until somebody opens them.
async fn on_demand(service: Service) -> Harness {
    let h = Scenario::new("daily-use-on-demand")
        .service(service)
        .account(
            "a",
            Seed::new()
                .remote_file("d/doc.txt", b"inner")
                .remote_file("t/other.txt", b"other"),
        )
        .launch(Mode::OnDemandTrash)
        .await;
    h.converge("a").await;
    h
}

/// Opens it as the desktop does, and answers when the content is there.
async fn open(h: &Harness, path: &str) -> Result<std::path::PathBuf, String> {
    let descriptor = h.local("a").path(&format!("{path}.dsync"));
    let opened = tokio::time::timeout(
        Duration::from_secs(30),
        h.engine.materialize_path(descriptor),
    );
    let opened = opened.await.map_err(|_| "it never answered".to_owned())?;
    opened.map_err(|error| format!("it did not open: {error:?}"))
}

/// The names on the computer, where a file that is only in the service has a descriptor.
fn names(h: &Harness) -> Vec<String> {
    let files = h.local("a").tree().into_iter();
    files
        .filter(|entry| !entry.directory)
        .map(|entry| entry.path)
        .collect()
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_unopened_file_is_renamed_and_moved_suite_regular() {
    let mut runs = Vec::new();
    for service in SERVICES {
        for pause in [0, 40, 100, 400] {
            runs.push((format!("{service:?} {pause}"), async move {
                let h = on_demand(service).await;
                let id = h.remote_id("a", "d/doc.txt");
                h.local("a").rename("d/doc.txt.dsync", "d/named.txt.dsync");
                tokio::time::sleep(Duration::from_millis(pause)).await;
                h.local("a")
                    .rename("d/named.txt.dsync", "t/named.txt.dsync");
                let mut asked = Vec::new();
                wait_for_rest(&h, &mut asked).await?;
                h.observe_cycles("a", 1).await;
                wait_for_rest(&h, &mut asked).await?;
                let here = names(&h);
                if here != ["t/named.txt.dsync", "t/other.txt.dsync"]
                    || h.remote_id("a", "t/named.txt") != id
                    || h.requests("a", Endpoint::Download) > 0
                    || !asked.is_empty()
                {
                    return Err(format!("another result: {here:?}, asked {asked:?}"));
                }
                h.finish().await;
                Ok(())
            }));
        }
    }
    check_all(runs).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_file_is_opened_edited_and_moved_suite_regular() {
    let mut runs = Vec::new();
    for service in SERVICES {
        for saving in [Saving::InPlace, Saving::Replacing] {
            for pause in [0, 40, 100, 400] {
                runs.push((format!("{service:?} {saving:?} {pause}"), async move {
                    let h = on_demand(service).await;
                    let id = h.remote_id("a", "d/doc.txt");
                    open(&h, "d/doc.txt").await?;
                    act(&h, saving, Save("d/doc.txt", "edited"));
                    tokio::time::sleep(Duration::from_millis(pause)).await;
                    act(&h, saving, Move("d/doc.txt", "t/doc.txt"));
                    let mut asked = Vec::new();
                    wait_for_rest(&h, &mut asked).await?;
                    h.observe_cycles("a", 1).await;
                    wait_for_rest(&h, &mut asked).await?;
                    let here = names(&h);
                    if here != ["t/doc.txt", "t/other.txt.dsync"]
                        || h.local("a").read("t/doc.txt") != b"edited"
                        || h.remote_id("a", "t/doc.txt") != id
                        || h.remote("a").read(&id) != b"edited"
                        || !asked.is_empty()
                    {
                        return Err(format!("another result: {here:?}, asked {asked:?}"));
                    }
                    h.finish().await;
                    Ok(())
                }));
            }
        }
    }
    check_all(runs).await;
}

#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_file_is_deleted_while_it_opens_suite_regular() {
    let mut runs = Vec::new();
    for service in SERVICES {
        for sent in [false, true] {
            runs.push((format!("{service:?} {sent}"), async move {
                let h = on_demand(service).await;
                let gate = Gate::new();
                let hold = if sent {
                    Fault::HoldAfterApply(gate.clone())
                } else {
                    Fault::Hold(gate.clone())
                };
                h.inject("a", Endpoint::Download, hold, Some(1));
                let (opened, ()) = tokio::join!(open(&h, "d/doc.txt"), async {
                    h.wait_gate(&gate).await;
                    act(&h, Saving::InPlace, Take("d/doc.txt.dsync"));
                    tokio::time::sleep(Duration::from_millis(300)).await;
                    gate.release();
                });
                // The person already deleted it, so there is nothing to wait for.
                if !matches!(&opened, Err(why) if why.contains("MaterializationCancelled")) {
                    return Err(format!("the deleted file was still awaited: {opened:?}"));
                }
                let mut asked = Vec::new();
                wait_for_rest(&h, &mut asked).await?;
                h.observe_cycles("a", 1).await;
                wait_for_rest(&h, &mut asked).await?;
                let here = names(&h);
                if here != ["t/other.txt.dsync"]
                    || h.remote_has("a", "d/doc.txt")
                    || asked.len() > 1
                {
                    return Err(format!("another result: {here:?}, asked {asked:?}"));
                }
                h.finish().await;
                Ok(())
            }));
        }
    }
    check_all(runs).await;
}

/// Somebody deletes in the service what is being edited here. The edit is never lost: it is
/// still on the computer, or it reached the service and went to its trash with the file.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn an_edited_file_is_deleted_in_the_service_suite_regular() {
    let mut runs = Vec::new();
    for service in SERVICES {
        for saving in [Saving::InPlace, Saving::Replacing] {
            for pace in PACES {
                runs.push((format!("{service:?} {saving:?} {pace:?}"), async move {
                    let seed = before(&[])
                        .iter()
                        .fold(Seed::new(), |seed, (path, content)| {
                            seed.local_file(path, content.as_bytes())
                        });
                    let mut h = Scenario::new("daily-use")
                        .service(service)
                        .account("a", seed)
                        .launch(Mode::Configured)
                        .await;
                    h.converge("a").await;
                    let id = h.remote_id("a", "d/doc.txt");
                    let gate = Gate::new();
                    let hold = match pace {
                        Pace::Sending => Some(Fault::Hold(gate.clone())),
                        Pace::Sent => Some(Fault::HoldAfterApply(gate.clone())),
                        _ => None,
                    };
                    if let Some(fault) = hold {
                        h.inject("a", Endpoint::UploadChunk, fault, Some(1));
                    }
                    act(&h, saving, Save("d/doc.txt", "edited"));
                    match pace {
                        Pace::After(pause) => {
                            tokio::time::sleep(Duration::from_millis(pause)).await
                        }
                        Pace::Sending | Pace::Sent => h.wait_gate(&gate).await,
                        Pace::Synchronized => wait_for_rest(&h, &mut Vec::new()).await?,
                        Pace::TurnedOff(_) => {}
                    }
                    h.remote("a").trash(&id);
                    match pace {
                        Pace::TurnedOff(pause) => {
                            tokio::time::sleep(Duration::from_millis(pause)).await;
                            h.crash_engine().await;
                        }
                        _ => gate.release(),
                    }
                    let waits = |h: &Harness| {
                        use crate::SynchronizationIssueKind::*;
                        matches!(h.blocker("a"), Some(Conflict | DeletionConfirmation))
                    };
                    for _ in 0..2 {
                        let start = std::time::Instant::now();
                        while !h.converged("a") && !waits(&h) {
                            if start.elapsed() > Duration::from_secs(30) {
                                return Err(format!("never at rest: {:?}", h.blocker("a")));
                            }
                            tokio::time::sleep(Duration::from_millis(50)).await;
                        }
                        h.observe_cycles("a", 1).await;
                    }
                    let asks = waits(&h);
                    let kept = h.local("a").exists("d/doc.txt")
                        && h.local("a").read("d/doc.txt") == b"edited";
                    let arrived = h.remote("a").read(&id) == b"edited";
                    if (asks && !kept) || (!kept && !arrived) {
                        return Err(format!("the edit was lost: asks={asks}"));
                    }
                    if !asks {
                        h.finish().await;
                    }
                    Ok(())
                }));
            }
        }
    }
    check_all(runs).await;
}

/// The person changes their mind while a deletion they confirmed is being sent.
#[tokio::test(flavor = "multi_thread", worker_threads = 4)]
async fn a_file_returns_while_its_deletion_is_sent_suite_regular() {
    let mut runs = Vec::new();
    for service in SERVICES {
        for applied in [false, true] {
            runs.push((format!("{service:?} {applied}"), async move {
                let seed = Seed::new().local_file("d/doc.txt", b"inner");
                let h = Scenario::new("daily-use")
                    .service(service)
                    .account("a", seed)
                    .launch(Mode::Configured)
                    .await;
                h.converge("a").await;
                let gate = Gate::new();
                let hold = if applied {
                    Fault::HoldAfterApply(gate.clone())
                } else {
                    Fault::Hold(gate.clone())
                };
                h.inject("a", Endpoint::Update, hold, Some(1));
                act(&h, Saving::InPlace, Take("d/doc.txt"));
                let account = h.acct("a").account.id.clone();
                let mut asked = Vec::new();
                while asked.is_empty() {
                    tokio::time::sleep(Duration::from_millis(20)).await;
                    asked = h.engine.pending_deletions(account.clone()).await.unwrap();
                }
                let ids = asked.into_iter().map(|request| request.id).collect();
                let _ = h.engine.answer_deletions(account, ids, true).await;
                h.wait_gate(&gate).await;
                act(&h, Saving::InPlace, Return("d/doc.txt"));
                tokio::time::sleep(Duration::from_millis(300)).await;
                gate.release();
                let kept = Files::from([("d/doc.txt".into(), "inner".into())]);
                expect(&h, &kept, &mut Vec::new()).await?;
                h.finish().await;
                Ok(())
            }));
        }
    }
    check_all(runs).await;
}

/// The local side is read before the service answers. What was done while the engine was off
/// waits for that answer and is not shown as a conflict that nobody can find.
#[tokio::test(flavor = "multi_thread", worker_threads = 2)]
async fn a_change_made_while_off_is_not_a_conflict_on_return_suite_regular() {
    let cases: [&[Step]; 3] = [
        &[Take("d/doc.txt"), Save("d/doc.txt", "another")],
        &[Move("doc.txt", "d/doc.txt")],
        &[Save("d/doc.txt", "edited"), Move("d/doc.txt", "t/doc.txt")],
    ];
    for service in SERVICES {
        for steps in cases {
            let seed = before(steps)
                .iter()
                .fold(Seed::new(), |seed, (path, content)| {
                    seed.local_file(path, content.as_bytes())
                });
            let mut h = Scenario::new("changed-while-off")
                .service(service)
                .account("a", seed)
                .launch(Mode::Configured)
                .await;
            h.converge("a").await;
            h.stop("a").await;
            for step in steps {
                act(&h, Saving::InPlace, *step);
            }
            for endpoint in [Endpoint::Metadata, Endpoint::List, Endpoint::Changes] {
                let slow = Fault::Delay(Duration::from_millis(300));
                h.inject("a", endpoint, slow, None);
            }
            h.crash_engine().await;
            let conflict = async {
                while h.blocker("a") != Some(crate::SynchronizationIssueKind::Conflict) {
                    tokio::time::sleep(Duration::from_millis(2)).await;
                }
            };
            let shown = tokio::time::timeout(Duration::from_secs(3), conflict).await;
            assert!(shown.is_err(), "{service:?} {steps:?}: {}", h.dump());
            expect(&h, &after(steps), &mut Vec::new()).await.unwrap();
            h.finish().await;
        }
    }
}
