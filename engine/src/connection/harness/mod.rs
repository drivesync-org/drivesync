//! Engine Test Harness: integrated, isolated scenarios against the real Engine.
//!
//! The harness composes the real Engine, Accounts, Google client, Detectors, Analyzer,
//! Orchestrator, Operations and Inventory. Only the outside world is simulated: a Drive
//! simulator behind loopback HTTP, a shared in-memory credential vault and temporary
//! directories. It lives under `connection` so it can reach the same private composition
//! seams as the connection tests, without widening any production visibility. It is
//! compiled for tests only. See `docs/ENGINE_TEST_HARNESS.md`.
pub(crate) mod drive;
mod invariants;
mod local;
mod observation;
mod report;
#[cfg(test)]
mod scenarios;

use super::*;
use crate::{
    accounts::tests::{use_shared_vault, FakeVault},
    sync_view::{AccountView, ActionKind, Convergence, Outcome},
    StartSynchronizationRequest, SynchronizationState,
};
use drive::{DriveSim, Entry, Remote};
pub(crate) use drive::{Endpoint, Fault, Gate, Service};
pub(crate) use invariants::Violation;
pub(crate) use local::Local;
use std::os::unix::process::CommandExt;
use std::{
    future::Future,
    os::unix::ffi::OsStrExt,
    path::PathBuf,
    process::Command,
    sync::atomic::{AtomicU64, Ordering},
    time::Duration,
};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

/// Upper bound for one condition wait; each wait is also bounded by its scenario deadline.
pub(crate) const TIMEOUT: Duration = Duration::from_secs(90);
/// Maximum duration for one complete scenario, including setup, recovery and shutdown.
/// Ten minutes leaves room for multiple real Engine monitoring/recovery cycles while keeping
/// a wedged test bounded. Individual waits retain their stricter 90-second limit.
const SCENARIO_TIMEOUT: Duration = Duration::from_secs(10 * 60);
const SHUTDOWN_TIMEOUT: Duration = Duration::from_secs(10);
/// Re-evaluation cadence of a wait whose wake-up source is the filesystem, which has no subscription.
const HEARTBEAT: Duration = Duration::from_millis(100);

/// How a synchronization worker is started; mirrors the public lifecycle entry points.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum Mode {
    Configured,
    Policy(crate::SynchronizationPreferences),
    OnDemand,
    OnDemandTrash,
    Plain,
    InitialAssociation,
    TrashPropagation,
}

/// Initial local and remote content of one account, applied before the Engine starts.
#[derive(Default, Clone)]
pub(crate) struct Seed {
    local_dirs: Vec<String>,
    local_files: Vec<(String, Vec<u8>)>,
    remote_dirs: Vec<String>,
    remote_files: Vec<(String, Vec<u8>)>,
    native_files: Vec<(String, String)>,
}
impl Seed {
    pub fn new() -> Self {
        Self::default()
    }
    pub fn local_dir(mut self, path: &str) -> Self {
        self.local_dirs.push(path.into());
        self
    }
    pub fn local_file(mut self, path: &str, bytes: &[u8]) -> Self {
        self.local_files.push((path.into(), bytes.to_vec()));
        self
    }
    pub fn remote_dir(mut self, path: &str) -> Self {
        self.remote_dirs.push(path.into());
        self
    }
    pub fn native_file(mut self, path: &str, mime: &str) -> Self {
        self.native_files.push((path.into(), mime.into()));
        self
    }
    pub fn remote_file(mut self, path: &str, bytes: &[u8]) -> Self {
        self.remote_files.push((path.into(), bytes.to_vec()));
        self
    }
}

pub(crate) struct Acct {
    pub label: String,
    /// Provider identity. Unique per harness: the writer lease is a host-wide exclusion by subject.
    pub subject: String,
    pub account: Account,
    pub local: Local,
    pub remote: Remote,
    pub remote_root: String,
    /// The selected folder this is, for an account whose folders were selected one by one. All
    /// the folders of an account share its subject, sign-in and remote.
    pub choice: Option<Choice>,
    /// Descriptor bytes by remote ID, written by the connection before `Harness::reconnect`.
    pub former_descriptors: std::collections::BTreeMap<String, Vec<u8>>,
}
/// One selected folder. Its account keeps every folder in one local folder.
#[derive(Clone, Debug)]
pub(crate) struct Choice {
    pub base: PathBuf,
    pub id: String,
    pub name: String,
    /// Whether the account synchronizes it now.
    pub active: bool,
}
impl Choice {
    fn new(base: PathBuf, name: &str) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        Self {
            base,
            id: format!("choice-{}", NEXT.fetch_add(1, Ordering::Relaxed)),
            name: name.into(),
            active: true,
        }
    }
}

/// How many folders every account selects: `DRIVESYNC_HARNESS_FOLDERS=3` runs any scenario in
/// the first of three selected folders, with the others beside it. Unset, each account
/// synchronizes a single folder.
fn selected_by_default() -> usize {
    std::env::var("DRIVESYNC_HARNESS_FOLDERS")
        .ok()
        .map_or(0, |count| count.parse().expect("a number of folders"))
}

/// Whether a scenario that is only about the entry points or places of a single folder has nothing
/// to say here, because this run selects folders.
pub(crate) fn only_for_a_single_folder() -> bool {
    selected_by_default() > 0
}

/// Whether a scenario that counts the requests of one folder would count those of others too.
pub(crate) fn counts_other_folders() -> bool {
    selected_by_default() > 1
}

/// Marks the folders that a scenario did not ask for and that nothing may ever reach.
const BESIDE: char = '~';

impl Acct {
    /// Identity of the connection, which the sessions and the Inventory belong to.
    pub fn connection(&self) -> crate::AccountId {
        match &self.choice {
            Some(choice) => self.account.id.folder(&choice.id),
            None => self.account.id.clone(),
        }
    }
    pub fn request(&self) -> StartSynchronizationRequest {
        StartSynchronizationRequest {
            on_demand: false,
            account_id: self.account.id.clone(),
            local_root: self.local.root.clone(),
            remote_root_id: crate::models::RemoteId(self.remote_root.clone()),
        }
    }
}

/// Scenario builder: declares accounts and their initial state, then launches the Engine.
pub(crate) struct Scenario {
    name: &'static str,
    service: Service,
    max_concurrent_operations: std::num::NonZeroUsize,
    accounts: Vec<(String, Seed)>,
    selected: Vec<(String, Vec<(String, Seed)>)>,
    apart: Vec<&'static str>,
    deadline: tokio::time::Instant,
    started: tokio::time::Instant,
    limit: Duration,
}
impl Scenario {
    pub fn new(name: &'static str) -> Self {
        let started = tokio::time::Instant::now();
        Self {
            name,
            service: Service::selected(),
            accounts: Vec::new(),
            selected: Vec::new(),
            apart: Vec::new(),
            max_concurrent_operations: std::num::NonZeroUsize::MIN,
            deadline: started + SCENARIO_TIMEOUT,
            started,
            limit: SCENARIO_TIMEOUT,
        }
    }
    /// Service of every account of this scenario.
    pub fn service(mut self, service: Service) -> Self {
        self.service = service;
        self
    }
    pub fn concurrency(mut self, operations: usize) -> Self {
        self.max_concurrent_operations =
            std::num::NonZeroUsize::new(operations).expect("positive concurrency");
        self
    }
    pub fn account(mut self, label: &str, seed: Seed) -> Self {
        self.accounts.push((label.into(), seed));
        self
    }
    /// An account whose `folders` were selected one by one, each with its own label. Their cloud
    /// folders have the same names and lie together at the top of the account.
    pub fn selected(mut self, account: &str, folders: &[(&str, Seed)]) -> Self {
        let folders = folders
            .iter()
            .map(|(label, seed)| (label.to_string(), seed.clone()))
            .collect();
        self.selected.push((account.into(), folders));
        self
    }
    /// Puts the local folder of a selected one outside of the account's, under another name and in
    /// another file system, as a folder of the user can be.
    pub fn apart(mut self, label: &'static str) -> Self {
        self.apart.push(label);
        self
    }
    /// Overrides the default scenario limit for a deliberately long-running case.
    #[allow(dead_code)]
    pub fn with_timeout(mut self, timeout: Duration) -> Self {
        self.limit = timeout;
        self.deadline = self.started + timeout;
        self
    }
    /// Signs every account in, applies initial state and starts all workers in `mode`.
    pub async fn launch(self, mode: Mode) -> Harness {
        let mut harness = self.prepare().await;
        for label in harness.labels() {
            harness.start(&label, mode).await;
        }
        harness
    }
    /// Same as `launch`, without starting any worker.
    pub async fn prepare(self) -> Harness {
        let mut harness = Harness::new(self.name, self.deadline, self.limit).await;
        harness.max_concurrent_operations = self.max_concurrent_operations;
        harness.service = self.service;
        for (label, seed) in self.accounts {
            harness.add_account(&label, seed).await;
        }
        for (account, folders) in self.selected {
            harness.add_selected(&account, folders, &self.apart).await;
        }
        harness
    }
}

pub(crate) struct Harness {
    name: &'static str,
    /// Service of the accounts added next.
    pub service: Service,
    max_concurrent_operations: std::num::NonZeroUsize,
    unique: String,
    pub directory: PathBuf,
    elsewhere: Option<PathBuf>,
    pub sim: DriveSim,
    vault: Arc<FakeVault>,
    pub engine: Engine,
    pub accounts: Vec<Acct>,
    trace: Arc<report::Trace>,
    recorders: Vec<tokio::task::JoinHandle<()>>,
    started: Vec<(String, Mode)>,
    passed: bool,
    reported: std::sync::atomic::AtomicBool,
    deadline: tokio::time::Instant,
    limit: Duration,
    stage: std::sync::Mutex<String>,
}

fn base() -> PathBuf {
    static BASE: std::sync::OnceLock<PathBuf> = std::sync::OnceLock::new();
    BASE.get_or_init(|| {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let path =
            std::env::temp_dir().join(format!("drivesync-harness-{}-{nanos}", std::process::id()));
        std::fs::create_dir_all(&path).unwrap();
        path
    })
    .clone()
}

/// Runs a filesystem-trash scenario in a dedicated test process with private XDG and HOME paths.
pub(crate) async fn run_isolated_trash_test(
    test_name: &'static str,
    scenario: impl Future<Output = ()>,
) {
    const CHILD: &str = "DRIVESYNC_HARNESS_TRASH_CHILD";
    if std::env::var_os(CHILD).is_some() {
        scenario.await;
        return;
    }

    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .unwrap()
        .as_nanos();
    let environment = std::env::temp_dir().join(format!(
        "drivesync-harness-trash-{}-{nanos}",
        std::process::id()
    ));
    let data_home = environment.join("data");
    let home = environment.join("home");
    std::fs::create_dir_all(&data_home).unwrap();
    std::fs::create_dir_all(&home).unwrap();

    let xdg_before = std::env::var_os("XDG_DATA_HOME");
    let home_before = std::env::var_os("HOME");
    let filter = test_name
        .strip_prefix(concat!(env!("CARGO_CRATE_NAME"), "::"))
        .unwrap_or(test_name);
    child_diagnostic(
        &environment,
        test_name,
        "child initialization; completion not yet observed",
    );
    let mut child = OwnedChild(
        Command::new(std::env::current_exe().expect("test executable path"))
            .arg("--include-ignored")
            .arg("--exact")
            .arg(filter)
            .arg("--format=terse")
            .env(CHILD, "1")
            .env("XDG_DATA_HOME", &data_home)
            .env("HOME", &home)
            .env("TMPDIR", &environment)
            .process_group(0)
            .stdout(child_log(&environment))
            .stderr(child_log(&environment))
            .spawn()
            .unwrap_or_else(|error| {
                child_diagnostic(
                    &environment,
                    test_name,
                    &format!("Harness infrastructure: child spawn failed: {error}"),
                );
                panic!(
                    "isolated scenario spawn failed: {error}; diagnostics: {}",
                    environment.display()
                );
            }),
    );
    let status = supervise_child(
        &mut child,
        tokio::time::Instant::now() + SCENARIO_TIMEOUT + SHUTDOWN_TIMEOUT,
    )
    .await
    .unwrap_or_else(|reason| {
        child_diagnostic(&environment, test_name, &reason);
        panic!(
            "isolated scenario {test_name}: {reason}; diagnostics retained at {}",
            environment.display()
        )
    });
    let output = std::fs::read_to_string(environment.join("child.log")).expect("read child output");
    if !status.success() || !output.contains("test result: ok. 1 passed; 0 failed") {
        child_diagnostic(
            &environment,
            test_name,
            &format!("child status={status}; captured stdout:\n{output}"),
        );
    }
    assert_eq!(std::env::var_os("XDG_DATA_HOME"), xdg_before);
    assert_eq!(std::env::var_os("HOME"), home_before);
    if status.success() {
        assert_child_ran_test(&output, test_name);
        std::fs::remove_dir_all(environment).expect("successful scenario environment is removed");
    } else {
        panic!(
            "isolated scenario {test_name} failed; diagnostics retained at {}",
            environment.display()
        );
    }
}

/// Starts two identical trash scenarios at once, each with independent filesystem state.
pub(crate) async fn run_parallel_isolated_trash_tests(test_name: &'static str) {
    const CHILD: &str = "DRIVESYNC_HARNESS_TRASH_CHILD";
    let filter = test_name
        .strip_prefix(concat!(env!("CARGO_CRATE_NAME"), "::"))
        .unwrap_or(test_name);
    let executable = std::env::current_exe().expect("test executable path");
    let mut environments = Vec::new();
    let mut children = Vec::new();
    for index in 0..2 {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .unwrap()
            .as_nanos();
        let environment = std::env::temp_dir().join(format!(
            "drivesync-harness-trash-{}-{nanos}-{index}",
            std::process::id()
        ));
        let data_home = environment.join("data");
        let home = environment.join("home");
        std::fs::create_dir_all(&data_home).unwrap();
        std::fs::create_dir_all(&home).unwrap();
        child_diagnostic(
            &environment,
            test_name,
            "parallel child initialization; completion not yet observed",
        );
        environments.push(environment);
        children.push(OwnedChild(
            Command::new(&executable)
                .arg("--include-ignored")
                .arg("--exact")
                .arg(filter)
                .arg("--format=terse")
                .env(CHILD, "1")
                .env("XDG_DATA_HOME", data_home)
                .env("HOME", home)
                .env("TMPDIR", environments.last().unwrap())
                .process_group(0)
                .stdout(child_log(environments.last().unwrap()))
                .stderr(child_log(environments.last().unwrap()))
                .spawn()
                .expect("parallel trash scenario starts"),
        ));
    }
    let deadline = tokio::time::Instant::now() + SCENARIO_TIMEOUT + SHUTDOWN_TIMEOUT;
    loop {
        let mut all_done = true;
        let mut failed = false;
        for child in &mut children {
            match child.try_wait() {
                Ok(Some(status)) => failed |= !status.success(),
                Ok(None) => all_done = false,
                Err(_) => failed = true,
            }
        }
        if failed || tokio::time::Instant::now() >= deadline {
            for environment in &environments {
                child_diagnostic(environment, test_name, "Harness infrastructure: parallel child failed or group deadline expired; children killed and reaped");
            }
            for child in &mut children {
                let _ = child.kill();
                let _ = child.wait();
            }
            panic!(
                "parallel trash child failed or timed out; diagnostics retained in {:?}",
                environments
            );
        }
        if all_done {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    for (mut child, environment) in children.into_iter().zip(environments) {
        let status = child
            .try_wait()
            .expect("child status is available")
            .expect("child completed");
        if status.success() {
            let output =
                std::fs::read_to_string(environment.join("child.log")).expect("read child output");
            assert_child_ran_test(&output, test_name);
            std::fs::remove_dir_all(environment).expect("successful trash fixture is removed");
        } else {
            panic!(
                "parallel trash child failed; diagnostics retained at {}",
                environment.display()
            );
        }
    }
}

/// The supervisor can fail before any child Harness exists.
fn child_diagnostic(directory: &std::path::Path, scenario: &str, reason: &str) {
    let diagnostics = directory.join("diagnostics");
    let _ = std::fs::create_dir_all(&diagnostics);
    let _ = std::fs::write(diagnostics.join("report.txt"), format!("scenario={scenario}\nexecution={}\nSupervisor observation at {:?}\n{reason}\nPartial report: child Engine evidence may be unavailable; inspect retained child directories.\n", directory.display(), std::time::SystemTime::now()));
}

fn assert_child_ran_test(output: &str, test_name: &str) {
    assert!(
        output.contains("running 1 test")
            && output.contains("test result: ok. 1 passed; 0 failed"),
        "subprocess did not successfully execute exactly one requested test {test_name} (possibly zero tests); output: {output}"
    );
}

/// The private process group is retired on every exit path, including panic and cancellation.
struct OwnedChild(std::process::Child);
impl std::ops::Deref for OwnedChild {
    type Target = std::process::Child;
    fn deref(&self) -> &Self::Target {
        &self.0
    }
}
impl std::ops::DerefMut for OwnedChild {
    fn deref_mut(&mut self) -> &mut Self::Target {
        &mut self.0
    }
}
impl Drop for OwnedChild {
    fn drop(&mut self) {
        // The group was created by this child and is never the caller's process group.
        unsafe {
            libc::kill(-(self.0.id() as i32), libc::SIGKILL);
        }
        let _ = self.0.wait();
    }
}
fn child_log(directory: &std::path::Path) -> std::process::Stdio {
    std::fs::OpenOptions::new()
        .create(true)
        .append(true)
        .open(directory.join("child.log"))
        .expect("incremental child stdout/stderr log")
        .into()
}

async fn supervise_child(
    child: &mut std::process::Child,
    deadline: tokio::time::Instant,
) -> Result<std::process::ExitStatus, String> {
    loop {
        if let Some(status) = child
            .try_wait()
            .map_err(|e| format!("cannot inspect subprocess: {e}"))?
        {
            return Ok(status);
        }
        if tokio::time::Instant::now() >= deadline {
            child
                .kill()
                .map_err(|e| format!("subprocess timeout; kill failed: {e}"))?;
            let _ = child.wait();
            return Err(format!(
                "subprocess exceeded global limit {SCENARIO_TIMEOUT:?} and was killed"
            ));
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
}

/// Where recoverable local trash lands in this isolated scenario process.
pub(crate) fn trash_files() -> PathBuf {
    std::env::var_os("XDG_DATA_HOME")
        .map(PathBuf::from)
        .expect("trash scenarios provide an isolated XDG_DATA_HOME")
        .join("Trash/files")
}

impl Harness {
    async fn new(name: &'static str, deadline: tokio::time::Instant, limit: Duration) -> Self {
        static NEXT: AtomicU64 = AtomicU64::new(0);
        let unique = format!(
            "{}-{}-{}",
            std::process::id(),
            NEXT.fetch_add(1, Ordering::Relaxed),
            std::time::SystemTime::now()
                .duration_since(std::time::UNIX_EPOCH)
                .unwrap()
                .as_nanos()
        );
        let directory = base().join(format!("{name}-{unique}"));
        std::fs::create_dir_all(&directory).unwrap();
        let bootstrap = directory.join("diagnostics");
        let _ = std::fs::create_dir_all(&bootstrap);
        let _ = std::fs::write(bootstrap.join("report.txt"), format!("scenario={name} execution={unique} stage=initialization limit={limit:?} started={:?}\nPartial initialization diagnostic; Engine and accounts not yet available. See original panic for failure.\n", std::time::SystemTime::now()));
        let sim = DriveSim::start();
        let vault = Arc::new(FakeVault::default());
        let trace = Arc::new(report::Trace::default());
        let engine = match tokio::time::timeout_at(
            deadline,
            Self::open_engine(&directory, &sim, &vault),
        )
        .await
        {
            Ok(Ok(engine)) => engine,
            failure => {
                let reason = match failure {
                    Ok(Err(error)) => format!("Engine initialization failed: {error}"),
                    _ => "global deadline expired during Engine initialization".into(),
                };
                let diagnostics = directory.join("diagnostics");
                let _ = std::fs::create_dir_all(&diagnostics);
                let _ = std::fs::write(diagnostics.join("report.txt"), format!("scenario={name} execution={unique} stage=initialization limit={limit:?}\n{reason}\nPartial evidence: Harness not yet constructed"));
                panic!("{reason}; diagnostics: {}", diagnostics.display());
            }
        };
        let _ = std::fs::remove_dir_all(&bootstrap);
        Self {
            name,
            service: Service::selected(),
            unique,
            directory,
            elsewhere: None,
            sim,
            vault,
            engine,
            accounts: Vec::new(),
            max_concurrent_operations: std::num::NonZeroUsize::MIN,
            trace,
            recorders: Vec::new(),
            started: Vec::new(),
            passed: false,
            reported: std::sync::atomic::AtomicBool::new(false),
            deadline,
            limit,
            stage: std::sync::Mutex::new("initialization".into()),
        }
    }

    fn stage(&self, stage: impl Into<String>) {
        *self.stage.lock().unwrap() = stage.into();
    }
    fn remaining(&self) -> Duration {
        self.deadline
            .saturating_duration_since(tokio::time::Instant::now())
    }
    fn check_deadline(&self) {
        if tokio::time::Instant::now() >= self.deadline {
            self.fail(&format!(
                "global scenario deadline of {:?} expired during {}",
                self.limit,
                self.stage.lock().unwrap()
            ));
        }
    }

    async fn open_engine(
        directory: &std::path::Path,
        sim: &DriveSim,
        vault: &Arc<FakeVault>,
    ) -> EngineResult<Engine> {
        let oauth = directory.join("oauth.json");
        std::fs::write(
            &oauth,
            r#"{"installed":{"client_id":"synthetic-client","redirect_uris":["http://127.0.0.1/"]}}"#,
        )
        .unwrap();
        let client = GoogleDriveClient::with_base_urls(
            format!("{}/drive/v3", sim.base),
            format!("{}/upload/drive/v3", sim.base),
        )
        .unwrap()
        .with_oauth_base(&sim.base)
        .unwrap();
        let url = |path: &str| reqwest::Url::parse(&format!("{}/{path}", sim.base)).unwrap();
        // Small fragments let short files span several requests, as with Google.
        let dropbox = crate::providers::dropbox::with_endpoints(
            crate::providers::dropbox::Endpoints {
                api: url("dropbox/2"),
                content: url("dropbox/2"),
                consent: url("consent"),
                token: url("token"),
            },
            free_ports()
                .map(|port| format!("http://localhost:{port}/"))
                .collect(),
            256 * 1024,
        );
        let onedrive = crate::providers::onedrive::with_endpoints(
            crate::providers::onedrive::Endpoints {
                graph: url("onedrive/v1.0"),
                consent: url("consent"),
                token: url("token"),
            },
            "synthetic-client",
            320 * 1024,
        );
        let mut engine = Engine::open_with_providers(
            EngineConfig {
                data_directory: directory.join("accounts"),
                application_id: "test.harness".into(),
                google_oauth_file: Some(oauth),
            },
            Some(client),
            [dropbox, onedrive],
        )
        .await?;
        let inner = Arc::get_mut(&mut engine.inner).expect("fresh Engine is uniquely owned");
        use_shared_vault(&mut inner.accounts, vault.clone());
        inner.sources_enabled = true;
        Ok(engine)
    }

    pub fn labels(&self) -> Vec<String> {
        let labels = self.accounts.iter().map(|a| &a.label);
        labels
            .filter(|label| !label.contains(BESIDE))
            .cloned()
            .collect()
    }
    pub fn acct(&self, label: &str) -> &Acct {
        self.accounts
            .iter()
            .find(|a| a.label == label)
            .expect("known account label")
    }
    pub fn local(&self, label: &str) -> Local {
        self.acct(label).local.clone()
    }
    pub fn remote(&self, label: &str) -> Remote {
        self.acct(label).remote.clone()
    }
    pub fn remote_root(&self, label: &str) -> String {
        self.acct(label).remote_root.clone()
    }
    /// Chooses another folder of the service for the next start of this account.
    pub fn set_remote_root(&mut self, label: &str, id: &str) {
        let account = self.accounts.iter_mut().find(|a| a.label == label);
        account.expect("declared account").remote_root = id.into();
    }
    /// Remote identity of the item at `path`, failing the scenario if it does not exist.
    pub fn remote_id(&self, label: &str, path: &str) -> String {
        let acct = self.acct(label);
        acct.remote
            .index(&acct.remote_root)
            .into_iter()
            .find(|(p, _)| p == path)
            .unwrap_or_else(|| self.fail(&format!("no remote item at {path}")))
            .1
    }
    pub fn remote_has(&self, label: &str, path: &str) -> bool {
        let acct = self.acct(label);
        acct.remote
            .index(&acct.remote_root)
            .iter()
            .any(|(p, _)| p == path)
    }
    /// Whether trash retains only this content, with a receipt for its original local path.
    pub fn in_local_trash(&self, label: &str, source: &str, content: &[u8]) -> bool {
        let entries =
            |path: &std::path::Path| std::fs::read_dir(path).map_or(0, |entries| entries.count());
        let files = trash_files();
        entries(&files) == 1
            && entries(&files.parent().unwrap().join("info")) == 1
            && self.among_local_trash(label, source, content)
    }
    /// Whether trash retains this content, among others, with a receipt for its original path.
    pub fn among_local_trash(&self, label: &str, source: &str, content: &[u8]) -> bool {
        let files_path = trash_files();
        let info_path = files_path.parent().unwrap().join("info");
        let original = self.acct(label).local.path(source);
        let encoded: String = original
            .as_os_str()
            .as_bytes()
            .iter()
            .map(|byte| {
                if byte.is_ascii_alphanumeric() || b"/-_.~".contains(byte) {
                    (*byte as char).to_string()
                } else {
                    format!("%{byte:02X}")
                }
            })
            .collect();
        let Ok(files) = std::fs::read_dir(&files_path) else {
            return false;
        };
        files.filter_map(Result::ok).any(|entry| {
            let info = format!("{}.trashinfo", entry.file_name().to_string_lossy());
            std::fs::read(entry.path()).is_ok_and(|bytes| bytes == content)
                && std::fs::read_to_string(info_path.join(info)).is_ok_and(|receipt| {
                    receipt
                        .lines()
                        .any(|line| line == format!("Path={encoded}"))
                })
        })
    }
    pub fn note(&self, what: impl Into<String>) {
        self.trace.action(what.into());
    }

    /// Signs one account in through the real OAuth flow against the simulator and seeds its state.
    async fn sign_in(&self, label: &str, subject: &str) -> Account {
        let begin = tokio::time::timeout_at(
            self.deadline,
            self.engine.begin_sign_in(BeginSignInRequest {
                provider: crate::ProviderId(self.service.id().into()),
                account_id: None,
            }),
        )
        .await
        .unwrap_or_else(|_| self.fail("global deadline expired during OAuth initialization"))
        .unwrap();
        let engine = self.engine.clone();
        let id = begin.connection_id.clone();
        let finish = tokio::spawn(async move {
            engine
                .finish_sign_in(FinishSignInRequest { connection_id: id })
                .await
        });
        tokio::time::timeout_at(self.deadline, callback(&begin, subject))
            .await
            .unwrap_or_else(|_| {
                self.fail(&format!(
                    "global deadline expired during OAuth callback for {label}"
                ))
            });
        tokio::time::timeout_at(self.deadline, finish)
            .await
            .unwrap_or_else(|_| {
                self.fail(&format!(
                    "global deadline expired during OAuth completion for {label}"
                ))
            })
            .unwrap()
            .unwrap()
            .account
    }

    /// Whether any provider still keeps the ledger of this account.
    pub fn provider_remembers(&self, account: &crate::AccountId) -> bool {
        self.engine.inner.providers.iter().any(|provider| {
            provider
                .as_any()
                .downcast_ref::<crate::providers::cloud::CloudProvider>()
                .is_some_and(|cloud| cloud.ledgers().holds(account))
        })
    }

    /// Disconnects the account and signs the same provider identity in again over the same
    /// folder, without starting it. Descriptors keep the bytes the former connection wrote.
    pub async fn reconnect(&mut self, label: &str) {
        self.stage(format!("reconnecting {label}"));
        let index = self.accounts.iter().position(|a| a.label == label).unwrap();
        let former = self.accounts[index].account.id.clone();
        let local = self.local(label);
        let descriptors = local
            .tree()
            .into_iter()
            .filter_map(|entry| {
                let bytes = std::fs::read(local.path(&entry.path)).ok()?;
                let descriptor = crate::placeholder::Placeholder::decode(&bytes).ok()?;
                Some((descriptor.identity().remote_id.0.clone(), bytes))
            })
            .collect();
        self.engine
            .disconnect_account(crate::RemoveAccountRequest {
                account_id: former.clone(),
            })
            .await
            .unwrap();
        assert!(!self.provider_remembers(&former));
        let subject = self.accounts[index].subject.clone();
        let account = self.sign_in(label, &subject).await;
        assert_ne!(account.id, former, "a reconnection receives a new identity");
        for folder in self.accounts.iter_mut().filter(|a| a.subject == subject) {
            folder.account = account.clone();
        }
        self.accounts[index].former_descriptors = descriptors;
        self.started.retain(|(started, _)| started != label);
    }

    pub async fn add_account(&mut self, label: &str, seed: Seed) {
        self.stage(format!("preparing account {label}"));
        let subject = format!("{label}-{}", self.unique);
        let remote_root = self.service.root(&subject);
        self.sim.add_account(self.service, &subject, &remote_root);
        let remote = self.sim.account(&subject);
        let account = self.sign_in(label, &subject).await;
        // Keep Inventory and reports native while exercising a separately granted mount.
        let local_root = match std::env::var_os("DRIVESYNC_HARNESS_LOCAL_ROOT") {
            Some(base) => {
                PathBuf::from(base).join(format!("{}-{}-local-{label}", self.name, self.unique))
            }
            None => self.directory.join(format!("local-{label}")),
        };
        let count = selected_by_default();
        if count == 0 {
            self.place(
                label,
                subject,
                account,
                remote_root,
                (local_root, None),
                seed,
            );
            return;
        }
        let mut seed = Some(seed);
        for number in 1..=count {
            let name = format!("Folder {number}");
            let folder = remote.create_folder(&remote_root, &name);
            let label = match number {
                1 => label.to_owned(),
                _ => format!("{label}{BESIDE}{number}"),
            };
            let place = local_root.join(&name);
            let choice = Choice::new(local_root.clone(), &name);
            self.place(
                &label,
                subject.clone(),
                account.clone(),
                folder,
                (place, Some(choice)),
                seed.take().unwrap_or_default(),
            );
        }
    }

    /// Signs one account in and selects `folders` of it, each label naming its own folder.
    pub async fn add_selected(
        &mut self,
        account: &str,
        folders: Vec<(String, Seed)>,
        apart: &[&str],
    ) {
        self.stage(format!("preparing account {account}"));
        let subject = format!("{account}-{}", self.unique);
        let root = self.service.root(&subject);
        self.sim.add_account(self.service, &subject, &root);
        let signed = self.sign_in(account, &subject).await;
        let base = self.directory.join(format!("local-{account}"));
        for (label, seed) in folders {
            let folder = self.sim.account(&subject).create_folder(&root, &label);
            let root = if apart.contains(&label.as_str()) {
                self.elsewhere(&label)
            } else {
                base.join(&label)
            };
            let place = (root, Some(Choice::new(base.clone(), &label)));
            self.place(&label, subject.clone(), signed.clone(), folder, place, seed);
        }
    }

    /// A folder in memory, which is another file system than the one of the scenario.
    fn elsewhere(&mut self, label: &str) -> PathBuf {
        let name = format!("drivesync-harness-{}-{}", std::process::id(), self.unique);
        let root = PathBuf::from("/dev/shm").join(name);
        self.elsewhere = Some(root.clone());
        root.join(format!("My {label}"))
    }

    /// Selects one more folder of the account of `beside`; takes effect at the next start.
    /// The cloud folder may be anywhere in the account, also inside another selected one.
    pub fn select(&mut self, beside: &str, label: &str, remote_root: &str) {
        let acct = self.acct(beside);
        let base = acct.choice.as_ref().expect("selected folders").base.clone();
        let (subject, account) = (acct.subject.clone(), acct.account.clone());
        let place = (base.join(label), Some(Choice::new(base, label)));
        self.accounts.retain(|acct| acct.label != label);
        let seed = Seed::new();
        self.place(label, subject, account, remote_root.into(), place, seed);
    }

    /// Takes a folder off the list of its account; takes effect at the next start of another.
    pub fn unselect(&mut self, label: &str) {
        let acct = self.accounts.iter_mut().find(|a| a.label == label).unwrap();
        acct.choice.as_mut().expect("a selected folder").active = false;
        self.started.retain(|(started, _)| started != label);
    }

    fn place(
        &mut self,
        label: &str,
        subject: String,
        account: Account,
        remote_root: String,
        place: (PathBuf, Option<Choice>),
        seed: Seed,
    ) {
        let remote = self.sim.account(&subject);
        let local = Local::new(place.0, self.service.strategy());
        local.mkdir("");
        for dir in &seed.local_dirs {
            local.mkdir(dir);
        }
        for (path, bytes) in &seed.local_files {
            local.write(path, bytes);
        }
        for dir in &seed.remote_dirs {
            ensure_remote_dir(&remote, &remote_root, dir);
        }
        for (path, bytes) in &seed.remote_files {
            let (parent, name) = path.rsplit_once('/').unwrap_or(("", path));
            let parent = ensure_remote_dir(&remote, &remote_root, parent);
            remote.create_file(&parent, name, bytes);
        }
        for (path, mime) in &seed.native_files {
            let (parent, name) = path.rsplit_once('/').unwrap_or(("", path));
            let parent = ensure_remote_dir(&remote, &remote_root, parent);
            remote.create_native(&parent, name, mime);
        }
        self.trace.action(format!(
            "initial[{label}]: local dirs={:?} files={:?}; remote dirs={:?} files={:?}",
            seed.local_dirs,
            seed.local_files
                .iter()
                .map(|(p, b)| (p.as_str(), b.len()))
                .collect::<Vec<_>>(),
            seed.remote_dirs,
            seed.remote_files
                .iter()
                .map(|(p, b)| (p.as_str(), b.len()))
                .collect::<Vec<_>>(),
        ));
        self.trace.action(format!(
            "initial material[{label}]: local={:?}; remote={:?}; remote identities={:?}",
            local.tree(),
            remote.tree(&remote_root),
            remote.index(&remote_root)
        ));
        self.accounts.push(Acct {
            label: label.into(),
            subject,
            account,
            local,
            remote,
            remote_root,
            choice: place.1,
            former_descriptors: Default::default(),
        });
    }

    /// Scenario concurrency is an Engine-wide setting, reapplied to each Engine instance.
    fn apply_concurrency(&self) {
        self.engine
            .set_performance(crate::PerformanceSettings {
                max_concurrent_operations: self.max_concurrent_operations,
                ..self.engine.performance()
            })
            .expect("scenario concurrency is an accepted limit");
    }

    /// The folders that the account of `label` selects now.
    pub fn selection(&self, label: &str) -> Option<crate::SelectedFoldersRequest> {
        let acct = self.acct(label);
        let folders = self
            .accounts
            .iter()
            .filter(|other| other.subject == acct.subject)
            .filter_map(|other| {
                let choice = other.choice.as_ref().filter(|choice| choice.active)?;
                Some(crate::SelectedFolder {
                    id: choice.id.clone(),
                    name: choice.name.clone(),
                    local_root: other.local.root.clone(),
                    remote_root_id: crate::models::RemoteId(other.remote_root.clone()),
                })
            })
            .collect();
        Some(crate::SelectedFoldersRequest {
            account_id: acct.account.id.clone(),
            local_root: acct.choice.as_ref()?.base.clone(),
            on_demand: false,
            folders,
        })
    }

    /// Starts the account of `label` through the entry point that `mode` names. Selected
    /// folders have a single one, so each mode gives it the preferences that come closest.
    async fn open(&self, label: &str, mode: Mode) -> EngineResult<()> {
        let acct = self.acct(label);
        let mut request = acct.request();
        request.on_demand = matches!(mode, Mode::OnDemand | Mode::OnDemandTrash);
        if acct.choice.is_none() {
            let engine = &self.engine;
            return match mode {
                Mode::Policy(policy) => {
                    engine
                        .configure_synchronization_with_preferences(request, policy)
                        .await
                }
                Mode::Configured => engine.configure_synchronization(request).await,
                Mode::Plain | Mode::OnDemand => engine.start_synchronization(request).await,
                Mode::InitialAssociation => {
                    engine
                        .start_synchronization_with_initial_association(request)
                        .await
                }
                Mode::TrashPropagation | Mode::OnDemandTrash => {
                    engine
                        .start_synchronization_with_trash_propagation(request)
                        .await
                }
            }
            .map(|_| ());
        }
        let preferences = match mode {
            Mode::Policy(policy) => policy,
            Mode::Configured => Default::default(),
            _ => crate::SynchronizationPreferences {
                propagate_deletions: matches!(mode, Mode::TrashPropagation | Mode::OnDemandTrash),
                confirm_deletions: false,
                ..Default::default()
            },
        };
        let on_demand = request.on_demand;
        let request = crate::SelectedFoldersRequest {
            on_demand,
            ..self.selection(label).expect("selected folders")
        };
        let result = self
            .engine
            .configure_selected_folders(request, preferences)
            .await?;
        match result.failures.into_iter().next() {
            Some(failure) => Err(failure.error),
            None => Ok(()),
        }
    }

    pub async fn start(&mut self, label: &str, mode: Mode) {
        self.stage(format!("starting Engine for {label}"));
        self.check_deadline();
        self.apply_concurrency();
        self.trace.action(format!("start[{label}] {mode:?}"));
        let result = tokio::time::timeout_at(self.deadline, self.open(label, mode))
            .await
            .unwrap_or_else(|_| {
                self.fail(&format!(
                    "global deadline expired during Engine start for {label}"
                ))
            });
        result.expect("synchronization starts");
        self.started.retain(|(l, _)| l != label);
        self.started.push((label.into(), mode));
        self.record(label).await;
    }

    pub async fn stop(&self, label: &str) {
        self.stage(format!("stopping Engine for {label}"));
        let scenario_expired = tokio::time::Instant::now() >= self.deadline;
        self.trace.action(format!("stop[{label}]"));
        tokio::time::timeout_at(
            tokio::time::Instant::now() + SHUTDOWN_TIMEOUT,
            self.engine
                .stop_synchronization(self.acct(label).account.id.clone()),
        )
        .await
        .unwrap_or_else(|_| {
            self.fail(&format!(
                "global deadline expired during Engine shutdown for {label}"
            ))
        })
        .unwrap();
        if scenario_expired {
            self.fail(&format!(
                "global deadline expired before Engine shutdown for {label}; controlled shutdown completed"
            ));
        }
    }

    /// Joins this account's observers; restart the Engine to create new producers afterward.
    pub async fn stop_sources(&self, label: &str) {
        self.stage(format!("joining source observers for {label}"));
        self.trace.action(format!("stop sources[{label}]"));
        let id = self.acct(label).connection();
        tokio::time::timeout_at(self.deadline, async {
            let sessions = self.engine.inner.synchronizations.lock().await;
            sessions
                .get(&id)
                .expect("started fixture account")
                .stop_sources_for_test()
                .await;
        })
        .await
        .unwrap_or_else(|_| self.fail("global deadline expired joining source observers"));
    }

    /// Stops every worker, drops the Engine and opens a new one over the same data, vault and roots.
    pub async fn restart_engine(&mut self) {
        self.trace.action("restart engine (graceful stop)".into());
        for label in self.labels() {
            self.stop(&label).await;
        }
        self.reopen().await;
    }

    /// Drops the Engine without stopping its workers, as a crash would, then reopens it.
    /// Operations in flight keep whatever durable state they had reached.
    pub async fn crash_engine(&mut self) {
        self.trace.action("crash engine (no stop)".into());
        self.reopen().await;
    }

    async fn reopen(&mut self) {
        for handle in self.recorders.drain(..) {
            handle.abort();
        }
        // The data directory admits one Engine; park a scratch one while the old is dropped.
        std::fs::create_dir_all(self.directory.join("scratch")).unwrap();
        let scratch = tokio::time::timeout_at(
            self.deadline,
            Self::open_engine(&self.directory.join("scratch"), &self.sim, &self.vault),
        )
        .await
        .unwrap_or_else(|_| self.fail("global deadline expired opening scratch Engine for restart"))
        .expect("scratch Engine opens");
        drop(std::mem::replace(&mut self.engine, scratch));
        let engine = loop {
            self.check_deadline();
            match tokio::time::timeout_at(
                self.deadline,
                Self::open_engine(&self.directory, &self.sim, &self.vault),
            )
            .await
            {
                Err(_) => self.fail("global deadline expired while reopening the Engine"),
                Ok(Ok(engine)) => break engine,
                Ok(Err(error))
                    if error.retryable && tokio::time::Instant::now() < self.deadline =>
                {
                    tokio::time::sleep(HEARTBEAT).await
                }
                Ok(Err(error)) => self.fail(&format!("Engine could not be reopened: {error:?}")),
            }
        };
        self.engine = engine;
        for (label, mode) in self.started.clone() {
            self.start_retrying(&label, mode).await;
        }
    }

    /// A dropped Engine releases its writer lease asynchronously; wait until the new one can take it.
    async fn start_retrying(&mut self, label: &str, mode: Mode) {
        let deadline = self.deadline;
        loop {
            self.apply_concurrency();
            let result = tokio::time::timeout_at(self.deadline, self.open(label, mode))
                .await
                .unwrap_or_else(|_| {
                    self.fail(&format!("global deadline expired restarting {label}"))
                });
            match result {
                Ok(_) => break,
                Err(error)
                    if matches!(
                        error.kind,
                        EngineErrorKind::Synchronization(
                            crate::SynchronizationErrorKind::RootInUse
                        )
                    ) && tokio::time::Instant::now() < deadline =>
                {
                    tokio::time::sleep(HEARTBEAT).await;
                }
                Err(error) => self.fail(&format!("restart could not start {label}: {error:?}")),
            }
        }
        self.trace
            .action(format!("start[{label}] {mode:?} (after reopen)"));
        self.record(label).await;
    }

    /// Starts the Engine's own recorders: public status stream and public activity view.
    async fn record(&mut self, label: &str) {
        let id = self.acct(label).account.id.clone();
        if let Ok(mut status) = self.engine.subscribe_synchronization(id.clone()).await {
            let trace = self.trace.clone();
            let label = label.to_owned();
            self.recorders.push(tokio::spawn(async move {
                trace.status(&label, &status.current());
                while let Some(next) = status.changed().await {
                    trace.status(&label, &next);
                }
            }));
        }
        if let Some(mut view) = self.engine.subscribe_account_synchronization_view(&id) {
            let trace = self.trace.clone();
            let label = label.to_owned();
            self.recorders.push(tokio::spawn(async move {
                trace.view(&label, &view.current());
                while let Some(next) = view.changed().await {
                    trace.view(&label, &next);
                }
            }));
        }
    }

    /// Asks the Engine to collect both sources now, as it does itself after confirmed effects.
    /// Without it, remote-originated changes wait for the provider's 15 s refresh interval.
    pub async fn refresh(&self, label: &str) {
        self.check_deadline();
        let id = self.acct(label).connection();
        let sessions =
            tokio::time::timeout_at(self.deadline, self.engine.inner.synchronizations.lock())
                .await
                .unwrap_or_else(|_| {
                    self.fail(&format!(
                        "global deadline expired requesting refresh for {label}"
                    ))
                });
        if let Some(session) = sessions.get(&id) {
            session.orchestrator.request_refresh();
        }
    }

    /// How the account names `path` of a folder: inside its own folder when several share it.
    pub fn told_path(&self, label: &str, path: &std::path::Path) -> PathBuf {
        match &self.acct(label).choice {
            Some(choice) => PathBuf::from(&choice.name).join(path),
            None => path.to_owned(),
        }
    }
    /// The path inside its folder of what the account names, in a scenario that was written for
    /// a single folder and runs in several.
    pub fn own_path(&self, path: &std::path::Path) -> PathBuf {
        let inside = (selected_by_default() > 0)
            .then(|| path.components().next())
            .flatten();
        match inside {
            Some(name) => path.strip_prefix(name).unwrap().to_owned(),
            None => path.to_owned(),
        }
    }
    /// Changes the preferences of a started account, through the entry point that it has.
    pub async fn configure(
        &self,
        label: &str,
        request: StartSynchronizationRequest,
        policy: crate::SynchronizationPreferences,
    ) -> EngineResult<()> {
        let Some(mut selection) = self.selection(label) else {
            let configured = self
                .engine
                .configure_synchronization_with_preferences(request, policy);
            return configured.await.map(|_| ());
        };
        selection.on_demand = request.on_demand;
        self.engine
            .configure_selected_folders(selection, policy)
            .await
            .map(|_| ())
    }
    pub fn view(&self, label: &str) -> Option<Arc<AccountView>> {
        let acct = self.acct(label);
        match &acct.choice {
            Some(_) => self.engine.inner.views.part(&acct.connection()),
            None => self.engine.account_synchronization_view(&acct.account.id),
        }
    }

    /// Waits until `condition` holds, re-evaluating on provider activity, published status
    /// and a heartbeat for filesystem-only changes. Fails the scenario with a full report on timeout.
    pub async fn wait_until(&self, what: &str, mut condition: impl FnMut(&Self) -> bool) {
        self.stage(format!("waiting for {what}"));
        self.try_wait(what, &mut condition)
            .await
            .unwrap_or_else(|why| self.fail(&why));
    }
    /// Waits for a scripted provider gate without outliving this scenario's deadline.
    pub async fn wait_gate(&self, gate: &Gate) {
        self.stage("waiting for provider Gate");
        let deadline = self.deadline.min(tokio::time::Instant::now() + TIMEOUT);
        if tokio::time::Instant::now() >= deadline {
            self.fail("scenario deadline expired before provider Gate wait");
        }
        tokio::time::timeout_at(deadline, gate.held())
            .await
            .unwrap_or_else(|_| self.fail("condition deadline expired waiting for provider Gate"));
        if tokio::time::Instant::now() >= deadline {
            self.fail("condition deadline expired during provider Gate wait");
        }
    }
    pub async fn try_wait(
        &self,
        what: &str,
        condition: &mut impl FnMut(&Self) -> bool,
    ) -> Result<(), String> {
        let mut provider = self.sim.activity();
        let mut published = self.trace.changes();
        let deadline = self.deadline.min(tokio::time::Instant::now() + TIMEOUT);
        loop {
            if tokio::time::Instant::now() >= deadline {
                let kind = if tokio::time::Instant::now() >= self.deadline {
                    "global scenario deadline"
                } else {
                    "individual condition timeout"
                };
                return Err(format!(
                    "{kind} expired while waiting for: {what}; scenario limit {:?}, elapsed {:?}",
                    self.limit,
                    self.limit.saturating_sub(self.remaining())
                ));
            }
            let satisfied = observation::blocking(|| condition(self));
            if tokio::time::Instant::now() >= deadline {
                return Err(format!(
                    "condition deadline expired while evaluating: {what}"
                ));
            }
            if satisfied {
                return Ok(());
            }
            // Ready watch notifications must not monopolize an outer deadline or another task.
            tokio::task::yield_now().await;
            tokio::select! {
                biased;
                _ = tokio::time::sleep_until(deadline) => {
                    let kind = if tokio::time::Instant::now() >= self.deadline { "global scenario deadline" } else { "individual condition timeout" };
                    return Err(format!("{kind} expired while waiting for: {what}; scenario limit {:?}, elapsed {:?}", self.limit, self.limit.saturating_sub(self.remaining())));
                }
                _ = provider.changed() => {}
                _ = published.changed() => {}
                _ = tokio::time::sleep(HEARTBEAT) => {}

            }
        }
    }

    /// True when the real trees agree and the Inventory holds no unfinished operation.
    /// Independent of anything the Engine publishes.
    pub fn data_converged(&self, label: &str) -> bool {
        observation::blocking(|| self.audit(label).is_ok_and(|a| a.data_converged()))
    }

    /// Material convergence, invariant integrity and a stable published proof with no active work.
    pub fn converged(&self, label: &str) -> bool {
        observation::blocking(|| self.audit(label).is_ok_and(|a| a.converged()))
    }

    /// Waits for two coherent, inactive observations across a causally subsequent provider cycle.
    /// A blocked account may settle without being converged.
    pub async fn settle(&self, label: &str) {
        self.stage(format!("settling account {label}"));
        let deadline = self.deadline.min(tokio::time::Instant::now() + TIMEOUT);
        let settled = tokio::time::timeout_at(deadline, async {
            let mut previous = None;
            loop {
                if tokio::time::Instant::now() >= deadline {
                    return false;
                }
                self.observe_cycles(label, 1).await;
                let mut current = None;
                self.wait_until("coherent inactive observation after monitoring", |h| {
                    if let Ok(audit) = h.audit(label) {
                        if audit.observation.inactive()
                            && !audit
                                .violations
                                .iter()
                                .any(|v| v.invariant == "observation-raced")
                        {
                            current = Some(audit.observation.rest_signature());
                            return true;
                        }
                    }
                    false
                })
                .await;
                if tokio::time::Instant::now() >= deadline {
                    return false;
                }
                if previous == current {
                    return true;
                }
                previous = current;
            }
        })
        .await;
        if !matches!(settled, Ok(true)) {
            self.fail(&format!("timeout settling account {label}"));
        }
    }

    /// Paths of items whose Inventory records an unresolved conflict.
    pub fn unresolved_conflicts(&self, label: &str) -> Vec<String> {
        let root = self.acct(label).local.root.clone();
        self.inventory(label)
            .iter()
            .filter(|i| i.prior_conflict.as_ref().is_some_and(|c| !c.resolved))
            .map(|i| {
                i.local_path
                    .as_ref()
                    .map(|p| p.strip_prefix(&root).unwrap_or(p).display().to_string())
                    .unwrap_or_default()
            })
            .collect()
    }
    /// A published pending item whose path no longer exists locally and that the Inventory does
    /// not know: nothing can ever resolve it.
    pub fn stale_pending(&self, label: &str) -> Option<String> {
        let path = self.status(label)?.pending?.item.local_path?;
        let known = self
            .inventory(label)
            .iter()
            .any(|i| i.local_path.as_ref() == Some(&path));
        (!self.acct(label).local.exists(&path.to_string_lossy()) && !known)
            .then(|| path.display().to_string())
    }
    /// The blocker category the Engine currently publishes for the account.
    pub fn blocker(&self, label: &str) -> Option<crate::SynchronizationIssueKind> {
        self.status(label).and_then(|s| s.issue.map(|i| i.kind))
    }

    /// Human-readable state of the whole scenario, for diagnosis and exploratory runs.
    pub fn dump(&self) -> String {
        report::render(self, "state dump")
    }

    /// Waits until convergence and every applicable invariant are observed in the same condition check.
    pub async fn converge(&self, label: &str) {
        self.refresh(label).await;
        let label = label.to_owned();
        self.wait_until(&format!("convergence of account {label}"), |h| {
            h.converged(&label)
        })
        .await;
    }
    /// Waits for material equality, no unfinished work and every invariant in one coherent audit,
    /// without requiring the Engine's published convergence proof.
    pub async fn converge_data(&self, label: &str) {
        self.refresh(label).await;
        let label = label.to_owned();
        self.wait_until(&format!("invariants of account {label} to hold"), |h| {
            h.data_converged(&label)
        })
        .await;
    }

    /// Waits for a provider poll and full convergence without requesting an Engine refresh.
    /// The caller captures the completed request count before the mutation and supplies its
    /// causal marker and resulting feed revision. A successful poll must start afterward and
    /// observe at least that revision.
    pub async fn converge_autonomously(
        &self,
        label: &str,
        changes_before: usize,
        remote_change_marker: u64,
        expected_revision: u64,
    ) {
        let label = label.to_owned();
        self.wait_until(
            &format!("successful autonomous changes poll after remote edit for {label}"),
            |h| {
                h.requests(&label, Endpoint::Changes) > changes_before
                    && h.sim.log().iter().any(|request| {
                        request.subject.as_deref() == Some(&h.acct(&label).subject)
                            && request.endpoint == Endpoint::Changes
                            && (200..300).contains(&request.status)
                            && request.started_causal > remote_change_marker
                            && request
                                .observed_revision
                                .is_some_and(|revision| revision >= expected_revision)
                    })
            },
        )
        .await;
        self.wait_until(&format!("autonomous convergence of account {label}"), |h| {
            h.converged(&label)
        })
        .await;
    }
    pub async fn converge_all(&self) {
        for label in self.labels() {
            self.converge(&label).await;
        }
    }

    pub fn violations(&self, label: &str) -> Vec<Violation> {
        observation::blocking(|| match self.audit(label) {
            Ok(audit) => audit.violations,
            Err(error) => vec![Violation {
                invariant: if error.contains("Inventory") {
                    "inventory-observation-unavailable"
                } else {
                    "observation-unavailable"
                },
                detail: error,
            }],
        })
    }

    /// Reads the account's persisted Inventory without going through the production open path,
    /// which prepares the schema with a write transaction and would contend with the Engine.
    pub fn inventory(&self, label: &str) -> Vec<crate::inventory::models::InventorySnapshot> {
        self.try_inventory(label).unwrap_or_else(|error| {
            self.fail(&format!("Inventory read failed for {label}: {error}"))
        })
    }

    /// Unavailable evidence never satisfies a condition; retain its cause for diagnostics.
    fn observe_inventory(
        &self,
        label: &str,
    ) -> Result<Vec<crate::inventory::models::InventorySnapshot>, String> {
        let observed = observation::blocking(|| self.read_inventory(label, Duration::ZERO));
        if let Err(error) = &observed {
            self.trace.finding(format!(
                "[{label}] Inventory observation unavailable: {error}"
            ));
        }
        observed
    }

    fn try_inventory(
        &self,
        label: &str,
    ) -> Result<Vec<crate::inventory::models::InventorySnapshot>, String> {
        observation::blocking(|| self.read_inventory(label, Duration::from_millis(100)))
    }

    fn read_inventory(
        &self,
        label: &str,
        busy: Duration,
    ) -> Result<Vec<crate::inventory::models::InventorySnapshot>, String> {
        use sha2::{Digest, Sha256};
        let acct = self.acct(label);
        let scope = synchronization::root_id(&StartSynchronizationRequest {
            account_id: acct.connection(),
            ..acct.request()
        });
        let file = format!(
            "{:x}.sqlite3",
            Sha256::digest(acct.connection().0.as_bytes())
        );
        let path = self.engine.inner.synchronization_directory.join(file);
        let read = || -> Result<_, Box<dyn std::error::Error>> {
            let connection = rusqlite::Connection::open_with_flags(
                &path,
                rusqlite::OpenFlags::SQLITE_OPEN_READ_ONLY,
            )?;
            connection.busy_timeout(busy)?;
            let mut statement = connection.prepare("SELECT snapshot_json FROM inventory_items WHERE account_id = ?1 AND sync_root_id = ?2 ORDER BY record_id")?;
            let rows = statement
                .query_map(rusqlite::params![acct.connection().0, scope.0], |row| {
                    row.get::<_, String>(0)
                })?;
            let mut snapshots = Vec::new();
            for row in rows {
                snapshots.push(serde_json::from_str(&row?)?);
            }
            Ok(snapshots)
        };
        read().map_err(|error| format!("Inventory {}: {error}", path.display()))
    }

    pub fn status(&self, label: &str) -> Option<crate::SynchronizationStatus> {
        let sessions = self.engine.inner.synchronizations.try_lock().ok()?;
        sessions
            .get(&self.acct(label).connection())
            .map(|s| s.orchestrator.status())
    }

    /// Items the Engine publishes as unresolved for the account.
    pub fn view_pending(&self, label: &str) -> usize {
        self.view(label)
            .and_then(|v| v.root.as_ref().map(|r| r.pending.len()))
            .unwrap_or(0)
    }
    /// Confirmed Engine actions seen through the public activity view, by kind.
    pub fn completed(&self, label: &str, kind: ActionKind) -> usize {
        self.trace.completed(label, kind, Some(Outcome::Confirmed))
    }
    /// Operations the provider applied on behalf of the Engine.
    pub fn api_mutations(&self, label: &str) -> Vec<drive::Mutation> {
        self.sim.mutations(&self.acct(label).subject)
    }
    /// Provider requests served for the account's endpoint class.
    pub fn requests(&self, label: &str, endpoint: Endpoint) -> usize {
        self.sim.count(&self.acct(label).subject, endpoint)
    }
    /// Requests of this account that were answered with an injected fault.
    pub fn faults_hit(&self, label: &str) -> usize {
        let subject = &self.acct(label).subject;
        self.sim
            .log()
            .iter()
            .filter(|l| l.subject.as_deref() == Some(subject) && l.fault.is_some())
            .count()
    }
    /// Injects a fault into this account's provider traffic only.
    pub fn inject(&self, label: &str, endpoint: Endpoint, fault: Fault, times: Option<usize>) {
        self.trace
            .action(format!("inject[{label}] {endpoint:?} {times:?}"));
        self.sim.inject(
            Some(&self.acct(label).subject),
            Some(endpoint),
            fault,
            times,
        );
    }
    /// Injects a fault into this account's traffic for one remote item only.
    pub fn inject_for(
        &self,
        label: &str,
        endpoint: Endpoint,
        remote_id: &str,
        fault: Fault,
        times: Option<usize>,
    ) {
        self.trace.action(format!(
            "inject[{label}] {endpoint:?} on {remote_id} {times:?}"
        ));
        self.sim.inject_for(
            Some(&self.acct(label).subject),
            Some(endpoint),
            Some(remote_id),
            fault,
            times,
        );
    }
    pub fn clear_faults(&self) {
        self.trace.action("clear faults".into());
        self.sim.clear_faults();
    }
    /// Ends the current access of the account and limits how long each new one lasts.
    pub fn limit_access(&self, label: &str, lifetime: Duration) {
        self.trace
            .action(format!("access limited[{label}]={lifetime:?}"));
        self.sim.limit_access(&self.acct(label).subject, lifetime);
        self.vault.expire();
    }
    pub fn set_unavailable(&self, label: &str, unavailable: bool) {
        self.trace
            .action(format!("provider unavailable[{label}]={unavailable}"));
        self.sim
            .set_unavailable(&self.acct(label).subject, unavailable);
    }

    /// Waits for `count` further monitoring cycles of the account. A cycle is observed as a changes
    /// poll served by the provider, or, while the provider refuses service, as a refused request.
    /// Each cycle is requested through the Engine's own refresh path.
    pub async fn observe_cycles(&self, label: &str, count: usize) {
        self.stage(format!("observing {count} monitoring cycles for {label}"));
        for _ in 0..count {
            let marker = self.sim.causal_marker();
            self.refresh(label).await;
            self.wait_until("a causally subsequent monitoring cycle", |h| {
                let subject = &h.acct(label).subject;
                h.sim.log().iter().any(|l| {
                    l.subject.as_deref() == Some(subject)
                        && l.started_causal > marker
                        && (l.endpoint == Endpoint::Changes || l.status >= 500 || l.fault.is_some())
                })
            })
            .await;
        }
    }

    /// How many folders of the account poll its service.
    fn folders_of(&self, label: &str) -> usize {
        let subject = &self.acct(label).subject;
        self.accounts
            .iter()
            .filter(|a| &a.subject == subject && a.choice.as_ref().is_none_or(|c| c.active))
            .count()
    }

    /// Observes real provider polling cycles without nudging the Engine.
    pub async fn observe_autonomous_cycles(&self, label: &str, count: usize) {
        self.stage(format!(
            "observing {count} autonomous monitoring cycles for {label}"
        ));
        for _ in 0..count {
            let subject = self.acct(label).subject.clone();
            let seen = self
                .sim
                .log()
                .iter()
                .filter(|r| {
                    r.subject.as_deref() == Some(&subject)
                        && r.endpoint == Endpoint::Changes
                        && (200..300).contains(&r.status)
                })
                .count();
            self.wait_until("an autonomous monitoring poll", |h| {
                h.sim
                    .log()
                    .iter()
                    .filter(|r| {
                        r.subject.as_deref() == Some(&subject)
                            && r.endpoint == Endpoint::Changes
                            && (200..300).contains(&r.status)
                    })
                    .count()
                    >= seen + self.folders_of(label)
            })
            .await;
        }
    }

    /// Observes failed autonomous provider requests without treating them as healthy cycles.
    pub async fn observe_autonomous_failures(&self, label: &str, count: usize) {
        self.stage(format!(
            "observing {count} failed autonomous monitoring attempts for {label}"
        ));
        let subject = self.acct(label).subject.clone();
        for _ in 0..count {
            let seen = self
                .sim
                .log()
                .iter()
                .filter(|r| {
                    r.subject.as_deref() == Some(&subject) && !(200..300).contains(&r.status)
                })
                .count();
            self.wait_until("a failed autonomous provider request", |h| {
                h.sim
                    .log()
                    .iter()
                    .filter(|r| {
                        r.subject.as_deref() == Some(&subject) && !(200..300).contains(&r.status)
                    })
                    .count()
                    >= seen + self.folders_of(label)
            })
            .await;
        }
    }

    pub fn fail(&self, why: &str) -> ! {
        let complete = report::persist(self, why);
        self.sim.clear_faults();
        panic!(
            "scenario {} failed: {}; full diagnostics: {}",
            self.name,
            if complete {
                why.chars().take(400).collect::<String>()
            } else {
                why.to_owned()
            },
            self.directory.join("diagnostics").display()
        );
    }

    /// Marks the scenario successful; the report is only produced for failures.
    pub async fn finish(mut self) {
        self.stage("finishing scenario");
        let scenario_expired = tokio::time::Instant::now() >= self.deadline;
        let shutdown_deadline = tokio::time::Instant::now() + SHUTDOWN_TIMEOUT;
        let beside = self.accounts.iter().filter(|a| a.label.contains(BESIDE));
        for folder in beside {
            let remote = folder.remote.tree(&folder.remote_root);
            if !folder.local.tree().is_empty() || !remote.is_empty() {
                self.fail(&format!("something reached {}", folder.label));
            }
        }
        for label in self.labels() {
            self.stage(format!("controlled shutdown for {label}"));
            let result = tokio::time::timeout_at(
                shutdown_deadline,
                self.engine
                    .stop_synchronization(self.acct(&label).account.id.clone()),
            )
            .await;
            if result.is_err() {
                self.fail(&format!("shutdown timeout after {SHUTDOWN_TIMEOUT:?} for {label}; diagnostics preserved"));
            }
            result.unwrap().unwrap();
        }
        for handle in self.recorders.drain(..) {
            handle.abort();
        }
        if scenario_expired {
            self.fail(&format!(
                "global scenario deadline of {:?} expired before finish; controlled shutdown completed",
                self.limit
            ));
        }
        self.passed = true;
    }
}

impl Drop for Harness {
    fn drop(&mut self) {
        if !self.passed && !self.reported.load(Ordering::Relaxed) {
            report::persist(
                self,
                if std::thread::panicking() {
                    "scenario panic or direct assertion; original panic remains authoritative"
                } else {
                    "scenario abandoned without finish"
                },
            );
        }
        self.sim.clear_faults();
        for handle in self.recorders.drain(..) {
            handle.abort();
        }
        if self.passed {
            for account in &self.accounts {
                let base = account.choice.as_ref().map(|choice| &choice.base);
                let _ = std::fs::remove_dir_all(base.unwrap_or(&account.local.root));
            }
            let _ = std::fs::remove_dir_all(&self.directory);
            if let Some(elsewhere) = &self.elsewhere {
                let _ = std::fs::remove_dir_all(elsewhere);
            }
        }
    }
}

fn ensure_remote_dir(remote: &Remote, root: &str, path: &str) -> String {
    let mut parent = root.to_owned();
    for part in path.split('/').filter(|p| !p.is_empty()) {
        parent = remote
            .find(&parent, part)
            .unwrap_or_else(|| remote.create_folder(&parent, part));
    }
    parent
}

/// Ports nobody listens on now. Several, because another process may take one before use.
fn free_ports() -> impl Iterator<Item = u16> {
    let listeners: Vec<_> = (0..4)
        .map(|_| std::net::TcpListener::bind("127.0.0.1:0").expect("loopback port"))
        .collect();
    listeners
        .into_iter()
        .map(|listener| listener.local_addr().unwrap().port())
}

async fn callback(begin: &BeginSignInResult, subject: &str) {
    let url = reqwest::Url::parse(&begin.authorization_url).unwrap();
    let values: HashMap<_, _> = url.query_pairs().into_owned().collect();
    let redirect = reqwest::Url::parse(&values["redirect_uri"]).unwrap();
    let mut stream = tokio::net::TcpStream::connect(("127.0.0.1", redirect.port().unwrap()))
        .await
        .unwrap();
    let request = format!(
        "GET {}?state={}&code=code-{subject} HTTP/1.1\r\nHost: 127.0.0.1\r\nConnection: close\r\n\r\n",
        redirect.path(),
        values["state"]
    );
    stream.write_all(request.as_bytes()).await.unwrap();
    let mut bytes = Vec::new();
    stream.read_to_end(&mut bytes).await.unwrap();
}

#[allow(dead_code)]
fn _state(_: SynchronizationState, _: &Entry) {}

/// The cursor contract uses DriveSim routing rather than a global FIFO of HTTP replies:
/// metadata verification and independent source polling have no shared request order.
pub(super) async fn download_cursor_contract() {
    let bytes = "download fixture";
    let mut h = Scenario::new("download-cursor-contract")
        .account("a", Seed::new().remote_file("file", bytes.as_bytes()))
        .prepare()
        .await;
    let account = h.acct("a").account.id.clone();
    let initial = h.remote("a").revision() + 1;
    h.start("a", Mode::Plain).await;
    let worker = h.engine.inner.synchronizations.lock().await[&account]
        .orchestrator
        .clone();
    let mut updates = worker.subscribe_snapshots();
    let confirmed = tokio::time::timeout(
        std::time::Duration::from_secs(3).min(h.remaining()),
        async {
            let mut snapshot = updates.latest();
            loop {
                if snapshot.queued_commands == Some(0)
                    && snapshot
                        .audit
                        .as_ref()
                        .is_some_and(|proof| proof.audit.initial_complete)
                {
                    break snapshot;
                }
                snapshot = updates.changed().await.unwrap();
            }
        },
    )
    .await
    .expect("positive audit was not consolidated");
    assert_eq!(confirmed.audit.as_ref().unwrap().audit.converged_items, 1);
    let mut views = h.engine.subscribe_synchronization_view();
    tokio::time::timeout(
        std::time::Duration::from_secs(3).min(h.remaining()),
        async {
            while views.current().state.convergence != crate::sync_view::Convergence::Confirmed {
                views.changed().await.unwrap();
            }
        },
    )
    .await
    .expect("consumer did not receive the audited horizon");
    assert_eq!(
        views.current().accounts[&account]
            .root
            .as_ref()
            .unwrap()
            .audit
            .as_ref()
            .unwrap()
            .converged_items,
        1
    );
    let mut stale = (*worker.snapshot()).clone();
    stale.horizon += 1;
    let stale_view = crate::sync_view::project_root(&stale, None);
    assert_eq!(
        stale_view.state.convergence,
        crate::sync_view::Convergence::Stale
    );
    let proof = stale_view.audit.unwrap();
    assert!(proof.complete && !proof.current);
    stale.audit_running = true;
    assert_eq!(
        crate::sync_view::project_root(&stale, None)
            .state
            .convergence,
        crate::sync_view::Convergence::Checking
    );
    // A current audit that found the scope incomplete waits while a source still reads
    // it, and only then reports that synchronization cannot be confirmed.
    let mut partial = (*worker.snapshot()).clone();
    let mut evidence = crate::orchestrator::consolidation::AuditEvidence {
        audit: partial.audit.as_ref().unwrap().audit.clone(),
        requested: partial.audit.as_ref().unwrap().requested,
        horizon: partial.audit.as_ref().unwrap().horizon,
    };
    evidence.audit.initial_complete = false;
    evidence.audit.coverage_complete = false;
    partial.audit = Some(std::sync::Arc::new(evidence));
    // Idle functional state: nothing queued, no issue and no source reading.
    partial.work = std::sync::Arc::new(crate::orchestrator::consolidation::Functional::default());
    assert_eq!(
        crate::sync_view::project_root(&partial, None)
            .state
            .convergence,
        crate::sync_view::Convergence::CannotConfirm
    );
    let mut reading = crate::orchestrator::consolidation::Functional::default();
    reading
        .reading_sources
        .insert(crate::orchestrator::Source::Remote);
    partial.work = std::sync::Arc::new(reading);
    assert_eq!(
        crate::sync_view::project_root(&partial, None)
            .state
            .convergence,
        crate::sync_view::Convergence::Checking
    );
    // Observe a genuine changes poll; a repeated capture can satisfy an audit before
    // the next provider request. Polling must retain the original cursor.
    h.observe_autonomous_cycles("a", 1).await;
    h.engine
        .stop_synchronization(account.clone())
        .await
        .unwrap();

    let requests = h.sim.log();
    assert!(
        confirmed
            .audit
            .as_ref()
            .is_some_and(|proof| proof.audit.converged_items == 1),
        "{requests:?}"
    );
    assert_eq!(h.local("a").read("file"), bytes.as_bytes());
    assert_eq!(h.requests("a", Endpoint::StartToken), 1);
    assert!(requests
        .iter()
        .any(|r| r.endpoint == Endpoint::Changes && r.requested_cursor == Some(initial)));
    h.finish().await;
}

impl Harness {
    /// Compare descriptors with remote identities independently of their remote content bytes.
    fn projected_remote_tree(
        &self,
        label: &str,
        inventory: &[crate::inventory::models::InventorySnapshot],
        remote: &drive::RemoteObservation,
    ) -> Vec<drive::Entry> {
        let acct = self.acct(label);
        let mut tree = remote.tree(&acct.remote_root);
        let index = remote.index(&acct.remote_root);
        for item in inventory.iter().filter(|item| {
            item.baseline.projection
                == Some(crate::inventory::models::ProjectionKind::RemoteOnlyShortcut)
        }) {
            let Some(id) = &item.identity.remote_id else {
                continue;
            };
            // An item that became a document owes its reference, even while it is still
            // recorded as an ordinary placeholder.
            if native_suffix(remote.mime(&id.0)).is_some() {
                continue;
            }
            let Some((path, _)) = index.iter().find(|(_, remote)| remote == &id.0) else {
                continue;
            };
            let Some(entry) = tree.iter_mut().find(|entry| &entry.path == path) else {
                continue;
            };
            let descriptor =
                crate::placeholder::for_item(&item.identity, &acct.account.provider).unwrap();
            let bytes = match acct.former_descriptors.get(&id.0) {
                Some(former) => former.clone(),
                None => descriptor.encode().unwrap(),
            };
            entry.path = format!("{path}.dsync");
            entry.size = Some(bytes.len() as u64);
            entry.sha256 = Some(drive::sha256_hex(&bytes));
        }
        // Native content has no local content digest. Independently assemble the exact wire
        // contract from simulator identity and test Inventory keys, not Analyzer decisions.
        for (path, id) in &index {
            let mime = remote.mime(id);
            let Some(suffix) = native_suffix(mime) else {
                continue;
            };
            let Some(item) = inventory
                .iter()
                .find(|item| item.identity.remote_id.as_ref().is_some_and(|r| &r.0 == id))
            else {
                continue;
            };
            let Some(entry) = tree.iter_mut().find(|entry| &entry.path == path) else {
                continue;
            };
            let bytes = match acct.former_descriptors.get(id) {
                Some(former) => former.clone(),
                None => expected_native_bytes(&item.identity, mime),
            };
            entry.path = native_path(path, suffix);
            entry.size = Some(bytes.len() as u64);
            entry.sha256 = Some(drive::sha256_hex(&bytes));
        }
        tree.sort();
        tree
    }
}

/// Independent native-reference oracle: changing production mappings cannot change expectations.
fn native_suffix(mime: &str) -> Option<&'static str> {
    Some(match mime {
        "application/vnd.google-apps.document" => "dsgdoc",
        "application/vnd.google-apps.spreadsheet" => "dsgsheet",
        "application/vnd.google-apps.presentation" => "dsgslides",
        "application/vnd.google-apps.form" => "dsgform",
        "application/vnd.google-apps.drawing" => "dsgdraw",
        "application/vnd.drivesync.document" => "dsdbxdoc",
        "application/vnd.drivesync.notebook" => "dsone",
        _ => return None,
    })
}
fn native_path(path: &str, suffix: &str) -> String {
    if suffix == "dsdbxdoc" {
        for (service, local) in [
            ("paper", "dspaper"),
            ("papert", "dspapert"),
            ("web", "dsweb"),
            ("gdoc", "dsgdoc"),
            ("gsheet", "dsgsheet"),
            ("gslides", "dsgslides"),
        ] {
            if let Some((stem, extension)) = path.rsplit_once('.') {
                if extension == service {
                    return format!("{stem}.{local}");
                }
            }
        }
    }
    format!("{path}.{suffix}")
}
fn expected_native_bytes(identity: &crate::models::FileIdentity, mime: &str) -> Vec<u8> {
    let quote = |text: &str| serde_json::to_string(text).unwrap();
    format!("DriveSync native reference\n{{\"version\":0,\"identity\":{{\"account_id\":{},\"provider_id\":{},\"sync_root_id\":{},\"item_id\":{},\"remote_id\":{}}},\"source\":{{\"method\":\"OpenRemote\",\"mime_type\":{}}}}}\n",
        quote(&identity.account_id.0), quote(match mime { "application/vnd.drivesync.document" => "dropbox", "application/vnd.drivesync.notebook" => "onedrive", _ => "google" }), quote(&identity.sync_root_id.0), quote(&identity.item_id.as_ref().unwrap().0), quote(&identity.remote_id.as_ref().unwrap().0), quote(mime)).into_bytes()
}
