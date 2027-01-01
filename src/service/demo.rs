//! Demonstration service of the Devel profile, for exploring the interface.
//!
//! `flatpak run com.rtosta.DriveSync.Devel --demo` stops the profile's service, moves
//! this process into a separate home and configuration ([`enter`]) and serves
//! [`contract::INTERFACE`] from the fictional accounts below instead of the Engine.
//! Nothing reaches Google, the Engine database or the user's folders: every action
//! answers as if it succeeded and changes only this process's memory, which quitting
//! discards. Production builds ignore `--demo`.
use super::interface;
use crate::{
    application::APP_ID,
    client::contract::{self, decode, encode},
    services::{
        configuration::{self, Configuration},
        local_folder,
        preferences::Preferences,
    },
};
use adw::{
    gtk::{gio, glib},
    prelude::*,
};
use drivesync_engine::{AccountId, SynchronizationPreferences};
use serde_json::{json, Value};
use std::{
    cell::RefCell,
    path::PathBuf,
    rc::Rc,
    time::{Duration, Instant, SystemTime, UNIX_EPOCH},
};

/// Command-line option of the Devel profile that starts the demonstration.
pub(crate) const DEMO_ARGUMENT: &str = "--demo";

/// How long a fictional sign-in takes, so that the waiting screens can be seen.
const SIGN_IN_DELAY: Duration = Duration::from_secs(3);

/// Removes [`DEMO_ARGUMENT`] from `arguments`; true when the Devel profile asked for it.
pub(crate) fn requested(arguments: &mut Vec<String>) -> bool {
    if !APP_ID.ends_with(".Devel") {
        return false;
    }
    let before = arguments.len();
    arguments.retain(|argument| argument != DEMO_ARGUMENT);
    arguments.len() != before
}

fn variable_directory(name: &str, fallback: &str) -> PathBuf {
    std::env::var_os(name)
        .filter(|value| !value.is_empty())
        .map(PathBuf::from)
        .unwrap_or_else(|| {
            PathBuf::from(std::env::var_os("HOME").unwrap_or_default()).join(fallback)
        })
}

/// Stops the profile's service and gives this process, and the interface it
/// starts, a home and configuration of their own. Must run before anything reads
/// the user directories, which GLib remembers on first use.
pub(crate) fn enter() {
    let configuration = variable_directory("XDG_CONFIG_HOME", ".config");
    let profile = variable_directory("XDG_CACHE_HOME", ".cache").join("drivesync-demo");
    stop_profile_service();
    for (name, directory) in [
        ("HOME", profile.clone()),
        ("XDG_CONFIG_HOME", profile.join(".config")),
        ("XDG_DATA_HOME", profile.join(".local/share")),
        ("XDG_STATE_HOME", profile.join(".local/state")),
    ] {
        if let Err(error) = std::fs::create_dir_all(&directory) {
            eprintln!("Cannot prepare {}: {error}", directory.display());
        }
        std::env::set_var(name, directory);
    }
    // Desktop settings such as the color scheme still come from the real profile.
    let directories = std::env::var("XDG_CONFIG_DIRS").unwrap_or_else(|_| "/etc/xdg".into());
    std::env::set_var(
        "XDG_CONFIG_DIRS",
        format!("{}:{directories}", configuration.display()),
    );
    eprintln!("DriveSync demonstration: fictional accounts, nothing is synchronized.");
}

/// Asks a running service of this profile to quit and waits until its name is free.
fn stop_profile_service() {
    let Ok(bus) = gio::bus_get_sync(gio::BusType::Session, gio::Cancellable::NONE) else {
        return;
    };
    let owned = || {
        bus.call_sync(
            Some("org.freedesktop.DBus"),
            "/org/freedesktop/DBus",
            "org.freedesktop.DBus",
            "NameHasOwner",
            Some(&(APP_ID,).to_variant()),
            Some(glib::VariantTy::new("(b)").expect("valid type")),
            gio::DBusCallFlags::NONE,
            -1,
            gio::Cancellable::NONE,
        )
        .ok()
        .and_then(|reply| reply.get::<(bool,)>())
        .is_some_and(|(owned,)| owned)
    };
    if !owned() {
        return;
    }
    eprintln!("Stopping the running DriveSync service for the demonstration…");
    let _ = bus.call_sync(
        Some(APP_ID),
        contract::PATH,
        contract::INTERFACE,
        contract::QUIT,
        Some(&("[]",).to_variant()),
        None,
        gio::DBusCallFlags::NONE,
        5_000,
        gio::Cancellable::NONE,
    );
    // The service may wait for current operations, bounded by its stop timeout.
    let deadline = Instant::now() + Duration::from_secs(40);
    while owned() && Instant::now() < deadline {
        std::thread::sleep(Duration::from_millis(200));
    }
}

/// Fictional texts follow the interface language, Portuguese or English.
fn text(english: &'static str, portuguese: &'static str) -> &'static str {
    let portuguese_locale = ["LANGUAGE", "LC_ALL", "LC_MESSAGES", "LANG"]
        .iter()
        .filter_map(|name| std::env::var(name).ok())
        .find(|value| !value.is_empty())
        .is_some_and(|value| value.starts_with("pt"));
    if portuguese_locale {
        portuguese
    } else {
        english
    }
}

fn now_millis() -> i64 {
    SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map_or(0, |age| age.as_millis() as i64)
}

fn stamp(minutes_ago: i64) -> Value {
    json!({ "unix_millis": now_millis() - minutes_ago * 60_000 })
}

fn age(seconds: u64) -> Value {
    json!({ "secs": seconds, "nanos": 0 })
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Scenario {
    Synchronizing,
    Attention,
    Synchronized,
    Paused,
    Reauthorize,
}

struct Transfer {
    kind: &'static str,
    direction: &'static str,
    name: &'static str,
    total: u64,
    start: u64,
    rate: u64,
}

struct DemoAccount {
    id: String,
    provider: String,
    email: String,
    name: Option<String>,
    scenario: Scenario,
    on_demand: bool,
    direction: &'static str,
    remote: (&'static str, String),
    transfers: Vec<Transfer>,
    conflicts: Vec<(String, &'static str)>,
    failures: Vec<(&'static str, &'static str)>,
    deletions: Vec<(String, &'static str, bool)>,
    /// Answered deletions, applied one per tick.
    answered: Vec<(String, &'static str, bool)>,
    activity: Vec<(&'static str, &'static str, Option<u64>, i64)>,
}

impl DemoAccount {
    fn folder(&self) -> PathBuf {
        local_folder::default_root().join(&self.email)
    }

    fn root(&self) -> String {
        format!("{}-root", self.id)
    }

    fn json(&self) -> Value {
        let state = if self.scenario == Scenario::Reauthorize {
            "ReauthorizationRequired"
        } else {
            "Connected"
        };
        json!({
            "id": self.id,
            "provider": self.provider,
            "provider_user_id": format!("demo-{}", self.id),
            "email": self.email,
            "display_name": self.name,
            "state": state,
            "created_at": stamp(60 * 24 * 90),
            "updated_at": stamp(60),
        })
    }

    fn configuration(&self) -> Configuration {
        let local_uri = gio::File::for_path(self.folder()).uri().to_string();
        Configuration {
            on_demand: self.on_demand,
            preferences: serde_json::from_value(json!({
                "direction": self.direction,
                "propagate_deletions": true,
                "confirm_deletions": true,
                "sync_hidden_folders": false,
            }))
            .unwrap_or_default(),
            account_id: AccountId(self.id.clone()),
            local_display_path: display(&local_uri),
            local_uri,
            remote_id: self.remote.0.to_owned(),
            remote_path: self.remote.1.clone(),
            folders: Vec::new(),
        }
    }

    fn preferences(&self) -> Value {
        json!({
            "direction": self.direction,
            "propagate_deletions": true,
            "confirm_deletions": true,
            "sync_hidden_folders": false,
        })
    }

    fn item(&self, name: &str) -> Value {
        json!({
            "item_id": null,
            "local_path": self.folder().join(name),
            "display_name": null,
            "remote_id": null,
        })
    }

    fn actions(&self, tick: u64) -> Vec<Value> {
        if self.scenario != Scenario::Synchronizing {
            return Vec::new();
        }
        self.transfers
            .iter()
            .enumerate()
            .map(|(index, transfer)| {
                let done = (transfer.start + tick * transfer.rate) % transfer.total;
                let progress = bytes(done, transfer.total);
                let key = json!({
                    "session": 1, "namespace": "Operation", "producer": 1,
                    "generation": 1, "serial": index + 1,
                });
                let step = json!({
                    "id": { "activity": key, "transition": 1 },
                    "bytes_per_second": transfer.rate,
                    "kind": "Transfer",
                    "state": "Running",
                    "progress": progress,
                    "item": self.item(transfer.name),
                    "started": age(done / transfer.rate),
                    "updated": age(0),
                });
                json!({
                    "id": key,
                    "account": self.id,
                    "root": self.root(),
                    "session": 1,
                    "kind": transfer.kind,
                    "item": self.item(transfer.name),
                    "item_kind": "Regular",
                    "analysis_origin": null,
                    "direction": transfer.direction,
                    "requested": false,
                    "cancellable": false,
                    "state": "Running",
                    "started": age(done / transfer.rate),
                    "updated": age(0),
                    "steps": [step],
                    "progress": progress,
                    "last_transfer": null,
                    "related": null,
                })
            })
            .collect()
    }

    fn summary(&self) -> (&'static str, Option<&'static str>) {
        match self.scenario {
            Scenario::Synchronizing => ("Synchronizing", None),
            Scenario::Attention if !self.conflicts.is_empty() || !self.failures.is_empty() => {
                ("NeedsAttention", None)
            }
            Scenario::Attention | Scenario::Synchronized => ("Synchronized", None),
            Scenario::Paused => ("Paused", Some("MeteredNetwork")),
            Scenario::Reauthorize => ("Unavailable", None),
        }
    }

    fn state(&self) -> Value {
        let (summary, paused) = self.summary();
        state(
            summary,
            paused,
            self.conflicts.len(),
            self.failures.len(),
            self.scenario == Scenario::Reauthorize,
        )
    }

    fn view(&self, tick: u64, revision: u64) -> Value {
        let state = self.state();
        let root = (self.scenario != Scenario::Reauthorize).then(|| {
            let actions = self.actions(tick);
            let (done, total) = actions.iter().fold((0, 0), |(done, total), action| {
                let primary = &action["progress"]["primary"];
                (
                    done + primary["processed"].as_u64().unwrap_or(0),
                    total + primary["total"].as_u64().unwrap_or(0),
                )
            });
            let progress = if actions.is_empty() {
                json!({ "coverage": "Unavailable", "primary": null, "quantities": [] })
            } else {
                bytes(done, total)
            };
            json!({
                "updated": age(0),
                "audit_in_progress": false,
                "root": self.root(),
                "account": self.id,
                "session": 1,
                "revision": revision,
                "state": state,
                "featured": actions.first(),
                "actions": actions,
                "progress": progress,
                "initial": null,
                "pending": self.pending(),
                "source_waits": [],
                "unattached_steps": [],
                "recent": [],
                "audit": {
                    "current": self.scenario != Scenario::Synchronizing,
                    "epoch": 1,
                    "capture_revision": 1,
                    "checked": age(240),
                    "complete": true,
                    "coverage_complete": true,
                    "converged_items": 1248,
                    "ignored_items": 0,
                    "preferences": self.preferences(),
                    "inventory_items": 1248 + self.conflicts.len(),
                    "unresolved_conflicts": self.conflicts.len(),
                    "unconfirmed_operations": 0,
                },
            })
        });
        json!({ "account": self.id, "revision": revision, "state": state, "root": root })
    }

    fn conflicts(&self) -> Vec<Value> {
        let archive = glib::user_data_dir().join("demo-recovery");
        self.conflicts
            .iter()
            .map(|(id, name)| {
                json!({
                    "id": id,
                    "item_id": format!("{id}-item"),
                    "revision": 1,
                    "local_path": self.folder().join(name),
                    "reason": "Content",
                    "local": {
                        "size": 182_400, "checksum": null,
                        "modified_at": stamp(35), "provider_version": null,
                    },
                    "remote": {
                        "size": 190_100, "checksum": null,
                        "modified_at": stamp(20), "provider_version": 7,
                    },
                    "archive_path": archive,
                    "can_resolve": true,
                    "resolution_pending": false,
                })
            })
            .collect()
    }

    /// The items of `failures` and `deletions` as the Engine lists what each one waits for.
    fn pending(&self) -> Vec<Value> {
        let failures = self
            .failures
            .iter()
            .map(|(name, _)| (*name, "OperationFailed", true));
        self.deletions
            .iter()
            .chain(&self.answered)
            .map(|(_, name, _)| (*name, "DeletionConfirmation", false))
            .chain(failures)
            .map(|(name, kind, retryable)| {
                json!({
                    "item": self.item(name),
                    "issue": { "kind": kind, "retryable": retryable },
                    "since": stamp(12),
                    "missing": [],
                })
            })
            .collect()
    }

    fn failures(&self) -> Vec<Value> {
        self.failures
            .iter()
            .map(|(name, message)| {
                json!({ "item": self.item(name), "code": "demo", "message": message })
            })
            .collect()
    }

    fn deletions(&self) -> Vec<Value> {
        self.deletions
            .iter()
            .map(|(id, name, directory)| {
                json!({
                    "id": id,
                    "path": self.folder().join(name),
                    "target": "Remote",
                    "display_name": name,
                    "is_directory": directory,
                })
            })
            .collect()
    }

    fn activity(&self, limit: usize) -> Vec<Value> {
        self.activity
            .iter()
            .take(limit)
            .map(|(kind, name, size, minutes)| {
                json!({ "kind": kind, "name": name, "size": size, "confirmed_at": stamp(*minutes) })
            })
            .collect()
    }
}

/// Folders of the demonstration home read as if they were in the user's home.
fn display(uri: &str) -> String {
    let file = gio::File::for_uri(uri);
    match file.path() {
        Some(path) => match path.strip_prefix(glib::home_dir()) {
            Ok(relative) => format!("~/{}", relative.display()),
            Err(_) => local_folder::display(uri),
        },
        None => local_folder::display(uri),
    }
}

fn bytes(processed: u64, total: u64) -> Value {
    let quantity = json!({ "unit": "Bytes", "processed": processed, "total": total });
    json!({ "coverage": "Determined", "primary": quantity, "quantities": [quantity] })
}

fn state(
    summary: &str,
    paused: Option<&str>,
    conflicts: usize,
    failures: usize,
    intervention: bool,
) -> Value {
    let (functional, lifecycle, operational, convergence, available) = match summary {
        "Synchronizing" => ("Synchronizing", "Active", "Working", "Pending", true),
        "NeedsAttention" => ("Converged", "Active", "Idle", "CannotConfirm", true),
        "Paused" => ("Converged", "Active", "Waiting", "Pending", true),
        "Unavailable" => ("Unavailable", "NotStarted", "Idle", "Unverified", false),
        _ => ("Converged", "Active", "Idle", "Confirmed", true),
    };
    json!({
        "functional": functional,
        "lifecycle": lifecycle,
        "operational": operational,
        "convergence": convergence,
        "available": available,
        "attention": {
            "conflicts": conflicts,
            "failures": failures,
            "pending": 0,
            "intervention": intervention,
            "unconfirmed_effects": false,
            "stalled": false,
        },
        "paused": paused,
        "summary": summary,
    })
}

fn accounts() -> Vec<DemoAccount> {
    let my_drive = text("My Drive", "Meu Drive");
    vec![
        DemoAccount {
            id: "demo-work".into(),
            provider: "google".into(),
            email: "ana.souza@example.com".into(),
            name: Some(text("Work", "Trabalho").into()),
            scenario: Scenario::Synchronizing,
            on_demand: false,
            direction: "Bidirectional",
            remote: ("root", my_drive.into()),
            transfers: vec![
                Transfer {
                    kind: "Download",
                    direction: "ToLocal",
                    name: text("Annual report 2026.pdf", "Relatório anual 2026.pdf"),
                    total: 42_000_000,
                    start: 9_000_000,
                    rate: 2_400_000,
                },
                Transfer {
                    kind: "Upload",
                    direction: "ToRemote",
                    name: text("Trip photos.zip", "Fotos da viagem.zip"),
                    total: 120_000_000,
                    start: 31_000_000,
                    rate: 850_000,
                },
            ],
            conflicts: Vec::new(),
            failures: Vec::new(),
            answered: Vec::new(),
            deletions: Vec::new(),
            activity: vec![
                (
                    "Download",
                    text("Budget 2027.ods", "Orçamento 2027.ods"),
                    Some(84_000),
                    2,
                ),
                (
                    "Upload",
                    text("Client presentation.odp", "Apresentação cliente.odp"),
                    Some(3_400_000),
                    7,
                ),
                (
                    "Update",
                    text("meeting-notes.md", "notas-reunião.md"),
                    Some(2_100),
                    15,
                ),
                (
                    "Rename",
                    text("Contract v2.pdf", "Contrato v2.pdf"),
                    None,
                    28,
                ),
                (
                    "Trash",
                    text("old draft.txt", "rascunho antigo.txt"),
                    None,
                    42,
                ),
                ("CreateFolder", text("Contracts", "Contratos"), None, 90),
            ],
        },
        DemoAccount {
            id: "demo-personal".into(),
            provider: "google".into(),
            email: "ana.pessoal@example.com".into(),
            name: Some(text("Personal", "Pessoal").into()),
            scenario: Scenario::Attention,
            on_demand: false,
            direction: "Bidirectional",
            remote: (
                "personal",
                format!("{my_drive}/{}", text("Personal", "Pessoal")),
            ),
            transfers: Vec::new(),
            conflicts: vec![
                (
                    "demo-conflict-1".into(),
                    text("December expenses.ods", "gastos-dezembro.ods"),
                ),
                (
                    "demo-conflict-2".into(),
                    text("Wedding speech.odt", "Discurso do casamento.odt"),
                ),
            ],
            failures: vec![
                (
                    text("Notes/shopping:list?.txt", "Notas/lista:compras?.txt"),
                    "The name contains characters the destination does not accept.",
                ),
                (
                    text("Videos/birthday.mov", "Vídeos/aniversário.mov"),
                    "There is not enough space on Google Drive.",
                ),
            ],
            answered: Vec::new(),
            deletions: vec![
                (
                    "demo-deletion-1".into(),
                    text("Photos 2019", "Fotos 2019"),
                    true,
                ),
                (
                    "demo-deletion-2".into(),
                    text("letters.odt", "cartas.odt"),
                    false,
                ),
                (
                    "demo-deletion-3".into(),
                    text("Scans", "Digitalizações"),
                    true,
                ),
            ],
            activity: vec![
                (
                    "Download",
                    text("Recipes.pdf", "Receitas.pdf"),
                    Some(1_200_000),
                    12,
                ),
                ("Move", text("Insurance.pdf", "Seguro.pdf"), None, 55),
            ],
        },
        DemoAccount {
            id: "demo-studies".into(),
            provider: "google".into(),
            email: "ana.estudos@example.com".into(),
            name: Some(text("Studies", "Estudos").into()),
            scenario: Scenario::Synchronized,
            on_demand: true,
            direction: "DownloadOnly",
            remote: (
                "courses",
                format!("{my_drive}/{}", text("Courses", "Cursos")),
            ),
            transfers: Vec::new(),
            conflicts: Vec::new(),
            failures: Vec::new(),
            answered: Vec::new(),
            deletions: Vec::new(),
            activity: vec![
                (
                    "Materialize",
                    text("Lecture 12.pdf", "Aula 12.pdf"),
                    Some(5_800_000),
                    30,
                ),
                (
                    "ProjectShortcut",
                    text("Shared class notes", "Notas compartilhadas"),
                    None,
                    240,
                ),
            ],
        },
        DemoAccount {
            id: "demo-family".into(),
            provider: "google".into(),
            email: "familia.souza@example.com".into(),
            name: Some(text("Family", "Família").into()),
            scenario: Scenario::Paused,
            on_demand: true,
            direction: "Bidirectional",
            remote: ("root", my_drive.into()),
            transfers: Vec::new(),
            conflicts: Vec::new(),
            failures: Vec::new(),
            answered: Vec::new(),
            deletions: Vec::new(),
            activity: Vec::new(),
        },
        DemoAccount {
            id: "demo-archive".into(),
            provider: "google".into(),
            email: "ana.arquivo@example.com".into(),
            name: None,
            scenario: Scenario::Reauthorize,
            on_demand: false,
            direction: "UploadOnly",
            remote: ("backup", format!("{my_drive}/Backup")),
            transfers: Vec::new(),
            conflicts: Vec::new(),
            failures: Vec::new(),
            answered: Vec::new(),
            deletions: Vec::new(),
            activity: Vec::new(),
        },
    ]
}

/// Fictional Drive folders: `(id, name, parent)`.
fn folders() -> Vec<(&'static str, &'static str, &'static str)> {
    vec![
        ("documents", text("Documents", "Documentos"), "root"),
        ("photos", text("Photos", "Fotos"), "root"),
        ("projects", text("Projects", "Projetos"), "root"),
        ("personal", text("Personal", "Pessoal"), "root"),
        ("courses", text("Courses", "Cursos"), "root"),
        ("backup", "Backup", "root"),
        ("contracts", text("Contracts", "Contratos"), "documents"),
        ("invoices", text("Invoices", "Notas fiscais"), "documents"),
        ("photos-2025", "2025", "photos"),
        ("photos-2026", "2026", "photos"),
        ("website", text("New website", "Site novo"), "projects"),
        ("mobile", text("Mobile app", "App móvel"), "projects"),
    ]
}

fn root_name(provider: &str) -> &'static str {
    match provider {
        "dropbox" => "Dropbox",
        "onedrive" => "OneDrive",
        _ => text("My Drive", "Meu Drive"),
    }
}

fn remote_folder(provider: &str, id: &str) -> Option<Value> {
    if id == "root" {
        return Some(json!({ "id": "root", "name": root_name(provider), "parent_id": null }));
    }
    folders()
        .into_iter()
        .find(|folder| folder.0 == id)
        .map(|(id, name, parent)| json!({ "id": id, "name": name, "parent_id": parent }))
}

fn ok(value: impl serde::Serialize) -> Option<String> {
    encode(&json!({ "Ok": value }))
}

fn error(kind: &str, message: &str) -> Option<String> {
    encode(&json!({ "Err": {
        "kind": kind, "retryable": false, "message": message, "recovery_url": null,
    }}))
}

fn status(account: &str, state: &str) -> Value {
    json!({
        "account_id": account,
        "work": { "local": null, "remote": null, "analysis": null },
        "pending": null,
        "state": state,
        "activity": "None",
        "current_item": null,
        "current_operation": null,
        "progress": null,
        "verification": null,
        "issue": null,
        "updated_at": stamp(0),
    })
}

#[derive(Default)]
struct State {
    accounts: Vec<DemoAccount>,
    tick: u64,
    revision: u64,
    sign_ins: u64,
    /// Sign-ins in progress: connection id and the account being reauthorized.
    /// Connection, provider and, when authorizing again, the account of each sign-in.
    pending: Vec<(String, String, Option<String>)>,
}

impl State {
    fn account(&self, id: &str) -> Option<&DemoAccount> {
        self.accounts.iter().find(|account| account.id == id)
    }

    fn provider(&self, id: &str) -> String {
        self.account(id)
            .map_or_else(String::new, |account| account.provider.clone())
    }

    fn account_mut(&mut self, id: &str) -> Option<&mut DemoAccount> {
        self.accounts.iter_mut().find(|account| account.id == id)
    }

    fn engine_view(&self) -> Value {
        let views: serde_json::Map<String, Value> = self
            .accounts
            .iter()
            .map(|account| (account.id.clone(), account.view(self.tick, self.revision)))
            .collect();
        let actions: Vec<Value> = self
            .accounts
            .iter()
            .flat_map(|account| account.actions(self.tick))
            .collect();
        let count = |summary: &str| {
            self.accounts
                .iter()
                .filter(|account| account.summary().0 == summary)
                .count()
        };
        let summary = if count("Synchronizing") > 0 {
            "Synchronizing"
        } else if count("NeedsAttention") + count("Unavailable") > 0 {
            "NeedsAttention"
        } else {
            "Synchronized"
        };
        let conflicts = self.accounts.iter().map(|a| a.conflicts.len()).sum();
        let failures = self.accounts.iter().map(|a| a.failures.len()).sum();
        let intervention = count("Unavailable") > 0;
        json!({
            "revision": self.revision,
            "state": state(summary, None, conflicts, failures, intervention),
            "accounts": views,
            "active_accounts": self.accounts.len() - count("Unavailable"),
            "working_accounts": count("Synchronizing"),
            "waiting_accounts": count("Paused"),
            "attention_accounts": count("NeedsAttention") + count("Unavailable"),
            "featured": actions.first(),
            "progress": if actions.is_empty() { "Unavailable" } else { "Determined" },
            "actions": actions,
        })
    }
}

/// The fictional service; cheap to clone.
#[derive(Clone)]
struct Demo {
    state: Rc<RefCell<State>>,
    bus: gio::DBusConnection,
}

impl Demo {
    fn changed(&self) {
        let ids: Vec<String> = {
            let mut state = self.state.borrow_mut();
            state.revision += 1;
            state
                .accounts
                .iter()
                .map(|account| account.id.clone())
                .collect()
        };
        for scope in std::iter::once(String::new()).chain(ids) {
            let _ = self.bus.emit_signal(
                None,
                contract::PATH,
                contract::INTERFACE,
                contract::VIEW_CHANGED,
                Some(&(scope,).to_variant()),
            );
        }
    }

    /// Answers one method; `None` for an unknown method or bad input.
    async fn answer(&self, method: &str, arguments: &str) -> Option<String> {
        macro_rules! args {
            ($($type:ty),*) => {{
                let value: ($($type,)*) = decode(arguments)?;
                value
            }};
        }
        let id = |value: &Value| value["account_id"].as_str().map(str::to_owned);
        let answer = match method {
            contract::CAPABILITIES => encode(&json!({
                "interface_contract": interface::INTERFACE_CONTRACT,
                "methods": contract::METHODS,
            })),
            contract::PREFERENCES => encode(&Preferences::load()),
            contract::AVAILABLE_VERSION => encode(
                &crate::services::updates::available()
                    .await
                    .map(|version| version.to_string()),
            ),
            contract::SET_PREFERENCES => {
                let (value,) = args!(Preferences);
                match value.save() {
                    Ok(()) => ok(()),
                    Err(_) => encode(&json!({ "Err": "Storage" })),
                }
            }
            contract::SAVED_CONFIGURATION => {
                let (account,) = args!(AccountId);
                match configuration::load(&account).await {
                    Ok(value) => ok(value),
                    Err(_) => encode(&json!({ "Err": "Storage" })),
                }
            }
            contract::SAVE_CONFIGURATION => {
                let (mut value, nickname) = args!(Configuration, Option<String>);
                // As the checked save does, an interface may leave the display path to us.
                if value.local_display_path.is_empty() {
                    value.local_display_path = display(&value.local_uri);
                }
                if let Some(account) = self.state.borrow_mut().account_mut(&value.account_id.0) {
                    if let Some(nickname) = nickname.map(|name| name.trim().to_owned()) {
                        account.name = (!nickname.is_empty()).then_some(nickname);
                    }
                    account.on_demand = value.on_demand;
                }
                let stored = configuration::store_unchecked(&value).await;
                self.changed();
                match stored {
                    Ok(()) => ok(configuration::Saved {
                        configuration: value,
                        start: configuration::Start::Started,
                    }),
                    Err(problem) => encode(&json!({ "Err": problem.to_string() })),
                }
            }
            // The fictional folders were never synchronized with anything else.
            contract::LEFTOVER_ITEMS => encode(&0),
            contract::REMOVE_CONFIGURATION => {
                let (account,) = args!(AccountId);
                let _ = configuration::remove(&account).await;
                ok(())
            }
            contract::PREPARE_DEFAULT_FOLDER => {
                let (label,) = args!(String);
                encode(&local_folder::prepare_default_folder(&label))
            }
            contract::PUBLISH_ROOT
            | contract::SHARE_DETAILS
            | contract::SHOW_SERVICE_LOGOS
            | contract::SHOW_FOLDER_STATUS
            | contract::ACCOUNTS_CHANGED => encode(&()),
            "ListAccounts" => {
                let accounts: Vec<Value> = self
                    .state
                    .borrow()
                    .accounts
                    .iter()
                    .map(DemoAccount::json)
                    .collect();
                ok(json!({ "accounts": accounts }))
            }
            "UpdateAccount" => {
                let (request,) = args!(Value);
                let mut state = self.state.borrow_mut();
                let account = state.account_mut(&id(&request)?)?;
                account.name = request["display_name"].as_str().map(str::to_owned);
                let answer = ok(json!({ "account": account.json() }));
                drop(state);
                self.changed();
                answer
            }
            "DisconnectAccount" => {
                let (request,) = args!(Value);
                let account = id(&request)?;
                let removed = {
                    let mut state = self.state.borrow_mut();
                    let before = state.accounts.len();
                    state.accounts.retain(|known| known.id != account);
                    state.accounts.len() != before
                };
                self.changed();
                ok(json!({ "removed": removed }))
            }
            "BeginSignIn" | "BeginSignInWithCredentials" => {
                let request: Value = match method {
                    "BeginSignIn" => args!(Value).0,
                    _ => args!(Value, PathBuf).0,
                };
                let mut state = self.state.borrow_mut();
                state.sign_ins += 1;
                let connection = format!("demo-sign-in-{}", state.sign_ins);
                let provider = request["provider"].as_str()?.to_owned();
                state
                    .pending
                    .push((connection.clone(), provider, id(&request)));
                // Stands in for the provider's page; nothing is signed in there.
                ok(json!({
                    "connection_id": connection,
                    "authorization_url": "https://drivesync-org.github.io/",
                }))
            }
            "ValidateCredentials" => ok(()),
            "FinishSignIn" => {
                let (request,) = args!(Value);
                let connection = request["connection_id"].as_str()?.to_owned();
                glib::timeout_future(SIGN_IN_DELAY).await;
                let finished = self.finish_sign_in(&connection);
                self.changed();
                finished
            }
            "CancelSignIn" => {
                let (request,) = args!(Value);
                let connection = request["connection_id"].as_str()?;
                let mut state = self.state.borrow_mut();
                let before = state.pending.len();
                state.pending.retain(|(known, ..)| known != connection);
                encode(&json!({ "cancelled": state.pending.len() != before }))
            }
            "RemoteFolder" => {
                let (account, folder) = args!(String, String);
                let provider = self.state.borrow().provider(&account);
                match remote_folder(&provider, &folder) {
                    Some(value) => ok(value),
                    None => error("RemoteFolder", "The remote folder no longer exists."),
                }
            }
            "RemoteFolderRoot" => {
                let (account,) = args!(String);
                let provider = self.state.borrow().provider(&account);
                ok(remote_folder(&provider, "root"))
            }
            "ListRemoteFolders" => {
                let (request,) = args!(Value);
                let parent = request["parent_id"].as_str()?;
                let children: Vec<Value> = folders()
                    .into_iter()
                    .filter(|folder| folder.2 == parent)
                    .map(
                        |(id, name, parent)| json!({ "id": id, "name": name, "parent_id": parent }),
                    )
                    .collect();
                ok(json!({ "folders": children, "next_page_token": null }))
            }
            "ConfigureSynchronization" | "ConfigureSelectedFolders" => {
                let (request, preferences) = args!(Value, SynchronizationPreferences);
                let account = id(&request)?;
                if let Some(known) = self.state.borrow_mut().account_mut(&account) {
                    known.on_demand = request["on_demand"].as_bool().unwrap_or(known.on_demand);
                    known.direction =
                        match serde_json::to_value(preferences.direction).ok()?.as_str()? {
                            "DownloadOnly" => "DownloadOnly",
                            "UploadOnly" => "UploadOnly",
                            _ => "Bidirectional",
                        };
                }
                self.changed();
                if method == "ConfigureSelectedFolders" {
                    ok(drivesync_engine::SelectedFoldersResult::default())
                } else {
                    ok(status(&account, "Idle"))
                }
            }
            "SelectedFolders" => {
                let (account,) = args!(AccountId);
                let saved = configuration::load(&account).await.ok().flatten();
                let state = self.state.borrow();
                let view = state.account(&account.0)?.view(state.tick, state.revision);
                let folders = saved
                    .filter(|saved| !saved.folders.is_empty())
                    .map(|saved| {
                        let folders: Vec<Value> = saved
                            .folders
                            .iter()
                            .map(|folder| {
                                json!({
                                    "id": folder.id,
                                    "name": folder.name,
                                    "local_root": folder.display_path(&saved.local_display_path),
                                    "remote_root_id": folder.remote_id,
                                    "state": view["state"],
                                })
                            })
                            .collect();
                        json!({
                            "local_root": saved.local_display_path,
                            "folders": folders,
                            "moves": [],
                        })
                    });
                encode(&folders)
            }
            "StopSynchronization" => {
                let (account,) = args!(String);
                ok(status(&account, "Stopped"))
            }
            "SynchronizationStatus" => {
                let (account,) = args!(String);
                ok(status(&account, "Idle"))
            }
            "SetPerformance" => ok(()),
            "SynchronizationView" => encode(&self.state.borrow().engine_view()),
            "AccountSynchronizationView" => {
                let (account,) = args!(String);
                let state = self.state.borrow();
                encode(
                    &state
                        .account(&account)
                        .map(|known| known.view(state.tick, state.revision)),
                )
            }
            "SynchronizationFailureDetails" => {
                let (account,) = args!(String);
                encode(
                    &self
                        .state
                        .borrow()
                        .account(&account)
                        .map_or_else(Vec::new, DemoAccount::failures),
                )
            }
            "RecentSynchronizationActivity" => {
                let (account, limit) = args!(String, usize);
                ok(self
                    .state
                    .borrow()
                    .account(&account)
                    .map_or_else(Vec::new, |known| known.activity(limit)))
            }
            "ListConflicts" => {
                let (account,) = args!(String);
                ok(self
                    .state
                    .borrow()
                    .account(&account)
                    .map_or_else(Vec::new, DemoAccount::conflicts))
            }
            "ConflictResolutionStatus" => ok("Resolved"),
            "ResolveConflict" => {
                let (request,) = args!(Value);
                let conflict = request["conflict_id"].as_str()?.to_owned();
                if let Some(known) = self.state.borrow_mut().account_mut(&id(&request)?) {
                    known.conflicts.retain(|(known, _)| *known != conflict);
                }
                self.changed();
                ok(())
            }
            "PendingDeletions" => {
                let (account,) = args!(String);
                ok(self
                    .state
                    .borrow()
                    .account(&account)
                    .map_or_else(Vec::new, DemoAccount::deletions))
            }
            "AnswerDeletions" => {
                let (account, ids, _allow) = args!(String, Vec<String>, bool);
                if let Some(known) = self.state.borrow_mut().account_mut(&account) {
                    let (answered, waiting): (Vec<_>, Vec<_>) =
                        std::mem::take(&mut known.deletions)
                            .into_iter()
                            .partition(|(id, _, _)| ids.contains(id));
                    known.deletions = waiting;
                    known.answered.extend(answered);
                }
                self.changed();
                ok(true)
            }
            // Neither helps with the fictional problems, so every way out can be seen.
            "RetryVerification" | "UnlockCredentials" | "CompareAgain" => {
                self.changed();
                ok(())
            }
            "DismissProblem" => {
                let (account, item) = args!(String, Value);
                let mut dismissed = false;
                if let Some(known) = self.state.borrow_mut().account_mut(&account) {
                    let before = known.failures.len();
                    let folder = known.folder();
                    known
                        .failures
                        .retain(|(name, _)| json!(folder.join(name)) != item["local_path"]);
                    dismissed = known.failures.len() < before;
                }
                self.changed();
                ok(dismissed)
            }
            "MaterializePath" => {
                let (path,) = args!(PathBuf);
                ok(path)
            }
            "NativeReferenceUrl" => ok("https://drive.google.com/"),
            _ => None,
        };
        answer
    }

    fn finish_sign_in(&self, connection: &str) -> Option<String> {
        let mut state = self.state.borrow_mut();
        let Some(position) = state
            .pending
            .iter()
            .position(|(known, ..)| known == connection)
        else {
            return error("Cancelled", "The sign-in was cancelled.");
        };
        let (_, provider, reauthorized) = state.pending.remove(position);
        if let Some(account) = reauthorized.and_then(|id| state.account_mut(&id)) {
            account.scenario = Scenario::Synchronized;
            return ok(json!({ "account": account.json(), "created": false }));
        }
        let number = state.sign_ins;
        let account = DemoAccount {
            id: format!("demo-new-{number}"),
            email: format!("nova.conta{number}@example.com"),
            name: None,
            scenario: Scenario::Synchronized,
            on_demand: false,
            direction: "Bidirectional",
            remote: ("root", root_name(&provider).into()),
            provider,
            transfers: Vec::new(),
            conflicts: Vec::new(),
            failures: Vec::new(),
            answered: Vec::new(),
            deletions: Vec::new(),
            activity: Vec::new(),
        };
        let answer = ok(json!({ "account": account.json(), "created": true }));
        state.accounts.push(account);
        answer
    }
}

/// Keeps the demonstration exported while alive.
pub(crate) struct DemoBus {
    bus: gio::DBusConnection,
    registration: Option<gio::RegistrationId>,
    ticks: glib::JoinHandle<()>,
}

impl Drop for DemoBus {
    fn drop(&mut self) {
        if let Some(registration) = self.registration.take() {
            let _ = self.bus.unregister_object(registration);
        }
        self.ticks.abort();
    }
}

/// Creates the fictional folders and saved configurations, then serves the
/// demonstration on `bus` until dropped. `quit` runs after a `Quit` call.
pub(crate) async fn export(
    bus: &gio::DBusConnection,
    quit: Rc<dyn Fn()>,
) -> Result<DemoBus, glib::Error> {
    let accounts = accounts();
    for account in &accounts {
        prepare_folder(account);
        if let Err(error) = configuration::store_unchecked(&account.configuration()).await {
            glib::g_warning!("DriveSync", "Cannot save the demonstration setup: {error}");
        }
    }
    let demo = Demo {
        state: Rc::new(RefCell::new(State {
            accounts,
            ..State::default()
        })),
        bus: bus.clone(),
    };
    let node = gio::DBusNodeInfo::for_xml(&contract::xml())?;
    let interface = node.lookup_interface(contract::INTERFACE).ok_or_else(|| {
        glib::Error::new(gio::IOErrorEnum::InvalidData, "missing engine interface")
    })?;
    let served = demo.clone();
    let registration = bus
        .register_object(contract::PATH, &interface)
        .method_call(
            move |_bus, _sender, _path, _interface, method, parameters, invocation| {
                let Some((arguments,)) = parameters.get::<(String,)>() else {
                    invocation.return_dbus_error(
                        "org.freedesktop.DBus.Error.InvalidArgs",
                        "Expected one JSON string",
                    );
                    return;
                };
                if method == contract::QUIT {
                    invocation.return_value(Some(&("null",).to_variant()));
                    quit();
                    return;
                }
                let (demo, method) = (served.clone(), method.to_owned());
                glib::spawn_future_local(async move {
                    match demo.answer(&method, &arguments).await {
                        Some(result) => invocation.return_value(Some(&(result,).to_variant())),
                        None => invocation.return_dbus_error(
                            "org.freedesktop.DBus.Error.InvalidArgs",
                            "Unknown method or invalid arguments",
                        ),
                    }
                });
            },
        )
        .build()?;
    // Transfers move once a second so that progress can be seen.
    let ticking = demo.clone();
    let ticks = glib::spawn_future_local(async move {
        loop {
            glib::timeout_future(Duration::from_secs(1)).await;
            {
                let mut state = ticking.state.borrow_mut();
                state.tick += 1;
                for account in &mut state.accounts {
                    if !account.answered.is_empty() {
                        account.answered.remove(0);
                    }
                }
            }
            ticking.changed();
        }
    });
    Ok(DemoBus {
        bus: bus.clone(),
        registration: Some(registration),
        ticks,
    })
}

/// A folder with a few files, so that opening the account folder shows something.
fn prepare_folder(account: &DemoAccount) {
    let folder = account.folder();
    if let Err(error) = std::fs::create_dir_all(&folder) {
        glib::g_warning!("DriveSync", "Cannot create {}: {error}", folder.display());
        return;
    }
    for (name, content) in [
        (
            text("Read me.txt", "Leia-me.txt"),
            text(
                "Demonstration folder: nothing here is synchronized.\n",
                "Pasta de demonstração: nada aqui é sincronizado.\n",
            ),
        ),
        (text("Shopping list.txt", "Lista de compras.txt"), "…\n"),
    ] {
        let file = folder.join(name);
        if !file.exists() {
            let _ = std::fs::write(file, content);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use drivesync_engine::{
        conflicts::ConflictSummary,
        sync_view::{AccountView, EngineView},
        DeletionRequest, ListAccountsResult, RecentActivity, RemoteFolder, RemoteFolderPage,
        SynchronizationFailureDetail, SynchronizationStatus,
    };
    use serde::de::DeserializeOwned;

    fn read<T: DeserializeOwned>(value: Value) -> T {
        let text = value.to_string();
        serde_json::from_str(&text).unwrap_or_else(|error| panic!("{error}: {text}"))
    }

    fn result<T: DeserializeOwned>(value: Option<String>) -> T {
        let value: Value = serde_json::from_str(&value.expect("an answer")).unwrap();
        read(value["Ok"].clone())
    }

    #[test]
    fn the_fictional_data_matches_the_engine_types() {
        let state = State {
            accounts: accounts(),
            tick: 7,
            ..State::default()
        };
        let view: EngineView = read(state.engine_view());
        assert_eq!(view.accounts.len(), 5);
        assert_eq!(view.working_accounts, 1);
        assert!(view.featured.is_some());
        for account in &state.accounts {
            let _: AccountView = read(account.view(state.tick, 1));
            let _: Vec<ConflictSummary> = read(Value::Array(account.conflicts()));
            let _: Vec<SynchronizationFailureDetail> = read(Value::Array(account.failures()));
            let _: Vec<DeletionRequest> = read(Value::Array(account.deletions()));
            let _: Vec<RecentActivity> = read(Value::Array(account.activity(20)));
            let _: drivesync_engine::Account = read(account.json());
            let _: SynchronizationStatus = read(status(&account.id, "Idle"));
            let _: SynchronizationPreferences = read(account.preferences());
        }
        let _: ListAccountsResult = read(json!({
            "accounts": state.accounts.iter().map(DemoAccount::json).collect::<Vec<_>>(),
        }));
        let _: RemoteFolder = result(ok(remote_folder("google", "root")));
        let _: RemoteFolderPage = read(json!({
            "folders": folders().into_iter()
                .map(|(id, name, parent)| json!({ "id": id, "name": name, "parent_id": parent }))
                .collect::<Vec<_>>(),
            "next_page_token": null,
        }));
        let failure: Value = serde_json::from_str(&error("Cancelled", "x").unwrap()).unwrap();
        let _: drivesync_engine::EngineError = read(failure["Err"].clone());
    }

    #[test]
    fn transfers_advance_and_wrap_within_their_size() {
        let account = accounts().remove(0);
        for tick in [0, 1, 50, 10_000] {
            for action in account.actions(tick) {
                let primary = &action["progress"]["primary"];
                assert!(primary["processed"].as_u64() < primary["total"].as_u64());
            }
        }
    }
}
