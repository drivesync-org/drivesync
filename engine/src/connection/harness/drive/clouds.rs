//! Dropbox and Microsoft Graph front ends of the simulated remote world.
//!
//! Both serve the same `Drive` as the Google front end, so every scenario, fault and
//! invariant applies to them. They follow the public documentation of each service. What the
//! documentation leaves open was confirmed with a real Dropbox account by
//! `scripts/harness/dropbox-assumptions.py`:
//!
//! - restoring a file keeps its identity;
//! - a file deleted with its folder keeps its revisions and identity when it is restored into
//!   another folder with the same path;
//! - a revision changes when the file moves, and restoring creates a new one;
//! - deleting a folder also reports each path that was inside it;
//! - a letter and its accent, written apart or together, are one name;
//! - changing only the letter case of a name is refused;
//! - finishing an upload again is accepted, and a new part at its start is refused with
//!   another offset.
//!
//! And with a real personal OneDrive account by `scripts/harness/onedrive-assumptions.py`:
//!
//! - deleting a folder also reports what was inside it, but moving it reports only the folder
//!   and keeps the `eTag` of its contents;
//! - the feed reports the root next to other items, without its `eTag`, and never the
//!   Personal Vault, although the root counts it;
//! - the size of a folder is negative after files are moved out of it;
//! - the feed reports the files of a OneNote notebook, without a hash;
//! - an upload session is unknown after its upload is committed, and also after the item it
//!   replaces changed;
//! - an upload session of a new file takes its name at once with an empty file, which the feed
//!   does not report and which stays when the upload is interrupted;
//! - restoring a file or a folder keeps its identity and those of its contents;
//! - a letter and its accent, written apart or together, are one name, and changing only the
//!   letter case of a name is accepted.
//!
//! The rest is an assumption, to be confirmed with the real services.
//!
//! - the offset that a finished Dropbox session reports counts its last part, a part there is
//!   refused because the session is closed, and only the same request finishes it again, under
//!   the same conditions;
//! - the empty file of an upload session has no hash, and leaves when the session is cancelled;
//! - the Graph feed does not report the contents of a folder that was restored;
//! - Dropbox describes a document with the address that opens it, but may leave it out.
use super::*;
use crate::providers::ContentStrategy;
use std::collections::BTreeSet;

/// Longest page of any listing, small enough for scenarios to cross it.
const PAGE: usize = 50;
/// Graph refuses fragments that are not multiples of this, except the last one.
const GRAPH_UNIT: usize = 320 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default)]
pub(crate) enum Service {
    #[default]
    Google,
    Dropbox,
    OneDrive,
}

impl Service {
    pub fn id(self) -> &'static str {
        match self {
            Self::Google => "google",
            Self::Dropbox => "dropbox",
            Self::OneDrive => "onedrive",
        }
    }

    /// The service every scenario uses unless it names one. Setting the variable runs the
    /// suite against another service.
    pub fn selected() -> Self {
        match std::env::var("DRIVESYNC_HARNESS_PROVIDER").as_deref() {
            Ok("dropbox") => Self::Dropbox,
            Ok("onedrive") => Self::OneDrive,
            Ok("google") | Err(_) => Self::Google,
            Ok(other) => panic!("unknown harness provider {other}"),
        }
    }

    pub fn strategy(self) -> ContentStrategy {
        ContentStrategy::for_provider(&crate::ProviderId(self.id().into())).unwrap()
    }

    /// Identity of the folder a new account synchronizes.
    pub fn root(self, subject: &str) -> String {
        match self {
            // The Engine's name for the folder Dropbox has no identity for.
            Self::Dropbox => "root".into(),
            _ => format!("root-{subject}"),
        }
    }
}

impl State {
    pub fn new(service: Service) -> Self {
        Self {
            service,
            ..Self::default()
        }
    }
}

impl Remote {
    /// Makes the service refuse every cursor it gave so far.
    pub fn expire_cursors(&self) {
        self.with(|drive| {
            drive.seq += 1;
            drive.clouds.oldest_cursor = drive.seq;
        });
    }

    /// Makes the service report another content for the documents it receives from now on. In
    /// a work account, OneDrive writes properties in the Office files it receives.
    pub fn alter_received_documents(&self) {
        self.with(|drive| drive.clouds.alters_documents = true);
    }

    /// Makes the service describe a file it already had as one of its documents.
    pub fn become_document(&self, id: &str) {
        self.with(|drive| {
            let node = drive.nodes.get_mut(id).unwrap();
            node.mime = crate::providers::cloud::DOCUMENT.into();
            node.version += 1;
            drive.touch(id);
        });
    }

    /// Makes the service forget every upload in progress.
    pub fn expire_uploads(&self) {
        self.with(|drive| drive.clouds.sessions.clear());
    }
}

/// State only these front ends need.
#[derive(Default)]
pub(super) struct State {
    pub service: Service,
    /// Paths by identity as last reported, and what happened to each path since.
    paths: BTreeMap<String, String>,
    events: Vec<(u64, String)>,
    /// Feed entries that only exist because a folder above them changed.
    derived: BTreeSet<u64>,
    sessions: HashMap<String, Session>,
    /// Empty files that hold the names of uploads that did not end.
    reserved: BTreeSet<String>,
    /// Cursors older than this are refused.
    oldest_cursor: u64,
    /// Documents arrive with a digest that is not the one of the bytes sent.
    alters_documents: bool,
}

struct Session {
    target: Option<Target>,
    total: Option<usize>,
    bytes: Vec<u8>,
    /// What Dropbox stores in a session once its upload was committed, last part included.
    committed: Option<usize>,
}

fn segments(request: &Request) -> Vec<&str> {
    request.path.split('/').filter(|s| !s.is_empty()).collect()
}

pub(super) fn owns(request: &Request) -> bool {
    matches!(
        segments(request).first(),
        Some(&("dropbox" | "onedrive" | "onedrive-content"))
    )
}

/// The account named by a pre-authenticated address.
pub(super) fn subject(request: &Request) -> Option<String> {
    match segments(request).as_slice() {
        ["onedrive-content", subject, ..] => Some((*subject).into()),
        _ => None,
    }
}

fn arguments(request: &Request) -> Value {
    let text = request
        .header("dropbox-api-arg")
        .map(|value| value.as_bytes().to_vec())
        .unwrap_or_else(|| request.body.clone());
    serde_json::from_slice(&text).unwrap_or_default()
}

pub(super) fn endpoint(request: &Request) -> Endpoint {
    let path = segments(request);
    match (path.as_slice(), request.method.as_str()) {
        (["dropbox", _, route @ ..], _) => match route.join("/").as_str() {
            "users/get_current_account" => Endpoint::UserInfo,
            "files/get_metadata" => Endpoint::Metadata,
            "files/list_folder" => Endpoint::List,
            "files/list_folder/continue" => Endpoint::Changes,
            "files/download" => Endpoint::Download,
            "files/create_folder_v2" => Endpoint::Create,
            "files/move_v2" | "files/delete_v2" | "files/restore" => Endpoint::Update,
            "files/upload_session/start" => Endpoint::UploadStart,
            "files/upload_session/append_v2" | "files/upload_session/finish" => {
                Endpoint::UploadChunk
            }
            _ => Endpoint::Other,
        },
        (["onedrive-content", _, "upload", _], _) => Endpoint::UploadChunk,
        (["onedrive-content", _, "download", _], _) => Endpoint::Download,
        (["onedrive", _, "me"], _) => Endpoint::UserInfo,
        (["onedrive", _, "me", "drive", "root", "delta"], _) => {
            if request.param("token").is_some() {
                Endpoint::Changes
            } else {
                Endpoint::List
            }
        }
        (["onedrive", .., "createUploadSession"], "POST") => Endpoint::UploadStart,
        (["onedrive", .., "content"], "PUT") => Endpoint::UploadChunk,
        (["onedrive", .., "content"], _) => Endpoint::Other,
        (["onedrive", .., "children"], "POST") => Endpoint::Create,
        (["onedrive", .., "children"], _) => Endpoint::List,
        (["onedrive", .., "restore"], "POST") => Endpoint::Update,
        (["onedrive", ..], "PATCH" | "DELETE") => Endpoint::Update,
        (["onedrive", ..], "GET") => Endpoint::Metadata,
        _ => Endpoint::Other,
    }
}

pub(super) fn file_id(request: &Request) -> Option<String> {
    let path = segments(request);
    match path.as_slice() {
        ["dropbox", ..] => {
            let arguments = arguments(request);
            ["path", "from_path"]
                .iter()
                .find_map(|key| arguments[key].as_str())
                .or_else(|| arguments["commit"]["path"].as_str())
                .filter(|path| path.starts_with("id:"))
                .map(str::to_owned)
        }
        ["onedrive-content", _, "download", id] => Some((*id).into()),
        ["onedrive", _, "me", "drive", "items", id, ..] if !id.ends_with(':') => Some((*id).into()),
        _ => None,
    }
}

/// The form in which the services compare names. One accent stands for all of them.
fn compared(name: &str) -> String {
    name.to_lowercase().replace("e\u{301}", "\u{e9}")
}

impl Drive {
    /// The displayed path of an item that exists below the account's root folder.
    fn path(&self, id: &str) -> Option<String> {
        let mut path = String::new();
        let mut next = id.to_owned();
        for _ in 0..64 {
            let node = self.nodes.get(&next).filter(|node| !node.trashed)?;
            match node.parents.first() {
                None => return Some(path),
                Some(parent) => {
                    path = format!("/{}{path}", node.name);
                    next = parent.clone();
                }
            }
        }
        None
    }

    fn occupant(&self, parent: &str, name: &str) -> Option<String> {
        let name = compared(name);
        self.nodes
            .values()
            .find(|node| {
                !node.trashed
                    && node.parents.iter().any(|p| p == parent)
                    && compared(&node.name) == name
            })
            .map(|node| node.id.clone())
    }

    /// Records the paths that `id` left and reached. `derived` marks an item that did not
    /// change itself.
    pub(super) fn track(&mut self, id: &str, derived: bool) {
        if derived {
            self.clouds.derived.insert(self.seq);
        }
        if self.clouds.service != Service::Dropbox {
            return;
        }
        let path = self
            .path(id)
            .map(|path| path.to_lowercase())
            .filter(|path| !path.is_empty());
        let old = match &path {
            Some(path) => self.clouds.paths.insert(id.into(), path.clone()),
            None => self.clouds.paths.remove(id),
        };
        let seq = self.seq;
        self.clouds.events.extend(
            old.filter(|old| Some(old) != path.as_ref())
                .into_iter()
                .chain(path)
                .map(|path| (seq, path)),
        );
    }

    fn relocate(&mut self, id: &str, parent: &str, name: &str) {
        let old = self.nodes[id].parents.clone();
        let (add, remove) = if old == [parent.to_owned()] {
            (Vec::new(), Vec::new())
        } else {
            (vec![parent.to_owned()], old)
        };
        self.update(id, &json!({ "name": name }), false, &add, &remove);
    }

    fn add(&mut self, parent: &str, name: &str, content: Option<Vec<u8>>) -> Option<String> {
        let mime = if content.is_some() { BINARY } else { FOLDER };
        let id = create(
            self,
            &json!({ "name": name, "parents": [parent], "mimeType": mime }),
        )
        .ok()?;
        if let Some(content) = content.filter(|content| !content.is_empty()) {
            self.set_content(&id, content);
        }
        Some(id)
    }

    /// The path of an item, deleted or not. Dropbox keeps the revisions of a file by path.
    fn last_path(&self, id: &str) -> String {
        let node = &self.nodes[id];
        match node.parents.first() {
            None => String::new(),
            Some(parent) => format!("{}/{}", self.last_path(parent), compared(&node.name)),
        }
    }

    fn was_in(&self, node: &Node, parent: &str) -> bool {
        node.parents
            .first()
            .is_some_and(|old| self.last_path(old) == self.last_path(parent))
    }

    fn live_children(&self, id: &str) -> impl Iterator<Item = &Node> {
        let id = id.to_owned();
        self.nodes
            .values()
            .filter(move |node| !node.trashed && node.parents.contains(&id))
    }
}

pub(super) fn route(drive: &mut Drive, request: &Request, base: &str, session: u64) -> Reply {
    let path = segments(request);
    match path.as_slice() {
        ["dropbox", _, route @ ..] => {
            dropbox(drive, request, &route.join("/"), session).unwrap_or_else(|refusal| refusal)
        }
        ["onedrive-content", _, "upload", id] => graph_fragment(drive, request, id),
        ["onedrive-content", _, "download", id] => download(drive, request, id),
        ["onedrive", _, "me", resource @ ..] => {
            graph(drive, request, resource, base, session).unwrap_or_else(|refusal| refusal)
        }
        _ => Reply::error(404),
    }
}

// Dropbox

/// An endpoint error such as `path/conflict/file`.
fn refused(tags: &str) -> Reply {
    let error = tags
        .rsplit('/')
        .fold(None, |inner: Option<(String, Value)>, tag| {
            let mut value = json!({ ".tag": tag });
            if let Some((name, inner)) = inner {
                value[name] = inner;
            }
            Some((tag.to_owned(), value))
        })
        .map(|(_, value)| value);
    Reply::json(
        409,
        json!({ "error_summary": format!("{tags}/."), "error": error }),
    )
}

/// A folder path and a name, creating the folders the path is missing as Dropbox does.
fn destination(drive: &mut Drive, path: &str) -> Result<(String, String), Reply> {
    let mut parent = "root".to_owned();
    let mut names: Vec<_> = path
        .strip_prefix('/')
        .ok_or_else(|| refused("path/malformed_path"))?
        .split('/')
        .collect();
    let name = names.pop().unwrap_or_default();
    if name.is_empty() || name.ends_with([' ', '.']) || name.contains('\\') {
        return Err(refused("path/disallowed_name"));
    }
    for folder in names {
        parent = match drive.occupant(&parent, folder) {
            Some(id) if drive.nodes[&id].folder() => id,
            Some(_) => return Err(refused("path/conflict/file_ancestor")),
            None => drive
                .add(&parent, folder, None)
                .ok_or_else(|| refused("path/no_write_permission"))?,
        };
    }
    if drive.nodes[&parent].read_only {
        return Err(refused("path/no_write_permission"));
    }
    Ok((parent, name.into()))
}

fn located(drive: &Drive, path: &Value) -> Option<String> {
    let path = path.as_str()?;
    if path.starts_with("id:") {
        return drive.path(path).map(|_| path.to_owned());
    }
    path.split('/')
        .filter(|name| !name.is_empty())
        .try_fold("root".to_owned(), |parent, name| {
            drive.occupant(&parent, name)
        })
}

fn rev(node: &Node) -> String {
    format!("{:09x}", node.version)
}

/// The revision a deleted file had. The simulated deletion also counts as a change of the file
/// itself, unless a folder took it along.
fn last_rev(node: &Node) -> String {
    format!("{:09x}", node.version - u64::from(node.trashed))
}

fn dropbox_entry(drive: &Drive, id: &str, tagged: bool) -> Value {
    let node = &drive.nodes[id];
    let path = drive.path(id).expect("only existing items are described");
    let mut entry = json!({
        "id": id, "name": node.name, "path_display": path, "path_lower": path.to_lowercase(),
        "sharing_info": { "read_only": node.read_only },
    });
    let fields = entry.as_object_mut().unwrap();
    if tagged {
        fields.insert(
            ".tag".into(),
            json!(if node.folder() { "folder" } else { "file" }),
        );
    }
    if !node.folder() {
        let time = timestamp(node.modified).replace(".000Z", "Z");
        fields.extend([
            ("rev".into(), json!(rev(node))),
            ("size".into(), json!(node.content.len())),
            ("content_hash".into(), json!(node.digest)),
            ("client_modified".into(), json!(time)),
            ("server_modified".into(), json!(time)),
            // The real service has reported some Paper files as downloadable.
            (
                "is_downloadable".into(),
                json!(node.mime == BINARY || node.name.ends_with(".papert")),
            ),
        ]);
        // The address of the document itself is optional in the documentation.
        if node.mime != BINARY && !node.name.ends_with(".papert") {
            let mut url = reqwest::Url::parse("https://www.dropbox.com/scl/fi?dl=0").unwrap();
            url.path_segments_mut()
                .unwrap()
                .extend([id.trim_start_matches("id:"), &node.name]);
            fields.insert("preview_url".into(), json!(url.as_str()));
        }
    }
    entry
}

fn below(path: &str, scope: &str) -> bool {
    path.strip_prefix(scope)
        .is_some_and(|rest| rest.is_empty() || rest.starts_with('/'))
}

/// A listing first walks the existing items by path, then what happened since it started.
fn list_folder(drive: &Drive, cursor: Value) -> Reply {
    let scope = cursor["scope"].as_str().unwrap_or_default().to_owned();
    let recursive = cursor["recursive"] == true;
    let limit = cursor["limit"].as_u64().unwrap_or(2000).min(PAGE as u64) as usize;
    let mut next = cursor.clone();
    let covered = |path: &str| {
        !path.is_empty()
            && below(path, &scope)
            && (recursive
                || path
                    .rsplit_once('/')
                    .is_some_and(|(parent, _)| parent == scope))
    };
    let mut entries = Vec::new();
    let more;
    if let Some(after) = cursor["after"].as_str() {
        let mut found: Vec<_> = drive
            .clouds
            .paths
            .iter()
            .filter(|(_, path)| covered(path) && path.as_str() > after)
            .collect();
        found.sort_by_key(|(_, path)| *path);
        let last = found.len() <= limit;
        found.truncate(limit);
        next["after"] = match (last, found.last()) {
            (false, Some((_, path))) => json!(path),
            _ => Value::Null,
        };
        entries.extend(found.iter().map(|(id, _)| dropbox_entry(drive, id, true)));
        more = !last;
    } else {
        let from = cursor["seq"].as_u64().unwrap_or(0);
        let mut latest: BTreeMap<&str, u64> = BTreeMap::new();
        for (seq, path) in drive.clouds.events.iter().filter(|(seq, _)| *seq > from) {
            if covered(path) {
                latest.insert(path, *seq);
            }
        }
        // Folders are created before their contents, and one sequence covers one item.
        let mut ordered: Vec<_> = latest.into_iter().map(|(path, seq)| (seq, path)).collect();
        ordered.sort();
        let mut taken = ordered.len().min(limit);
        while taken > 0 && taken < ordered.len() && ordered[taken].0 == ordered[taken - 1].0 {
            taken += 1;
        }
        more = taken < ordered.len();
        ordered.truncate(taken);
        next["seq"] = json!(if more {
            ordered.last().map_or(from, |(seq, _)| *seq)
        } else {
            drive.seq
        });
        for (_, path) in ordered {
            entries.push(match located(drive, &json!(path)) {
                Some(id) => dropbox_entry(drive, &id, true),
                None => json!({
                    ".tag": "deleted", "name": path.rsplit('/').next(),
                    "path_lower": path, "path_display": path,
                }),
            });
        }
    }
    Reply::json(
        200,
        json!({ "entries": entries, "cursor": next.to_string(), "has_more": more }),
    )
}

fn dropbox(
    drive: &mut Drive,
    request: &Request,
    route: &str,
    session: u64,
) -> Result<Reply, Reply> {
    if request.method != "POST" {
        return Err(Reply::error(400));
    }
    let arguments = arguments(request);
    let ok = |value: Value| Ok(Reply::json(200, value));
    let find = |drive: &Drive, key: &str, error: &str| {
        located(drive, &arguments[key]).ok_or_else(|| refused(error))
    };
    match route {
        "files/get_metadata" => {
            let id = find(drive, "path", "path/not_found")?;
            if id == "root" {
                return Err(Reply::error(400));
            }
            ok(dropbox_entry(drive, &id, true))
        }
        "files/list_folder" => {
            let id = find(drive, "path", "path/not_found")?;
            if !drive.nodes[&id].folder() {
                return Err(refused("path/not_folder"));
            }
            let scope = drive.path(&id).unwrap().to_lowercase();
            Ok(list_folder(
                drive,
                json!({
                    "scope": scope, "after": "", "seq": drive.seq,
                    "recursive": arguments["recursive"], "limit": arguments["limit"],
                }),
            ))
        }
        "files/list_folder/continue" => match arguments["cursor"]
            .as_str()
            .and_then(|cursor| serde_json::from_str::<Value>(cursor).ok())
            .filter(|cursor| cursor["seq"].as_u64() >= Some(drive.clouds.oldest_cursor))
        {
            Some(cursor) => Ok(list_folder(drive, cursor)),
            None => Err(refused("reset")),
        },
        "files/download" => {
            let id = find(drive, "path", "path/not_found")?;
            if drive.nodes[&id].mime != BINARY {
                return Err(refused("unsupported_file"));
            }
            Ok(download(drive, request, &id))
        }
        "files/create_folder_v2" => {
            let path = arguments["path"].as_str().unwrap_or_default();
            let (parent, name) = destination(drive, path)?;
            if drive.occupant(&parent, &name).is_some() {
                return Err(refused("path/conflict/folder"));
            }
            let id = drive
                .add(&parent, &name, None)
                .ok_or_else(|| refused("path/no_write_permission"))?;
            ok(json!({ "metadata": dropbox_entry(drive, &id, false) }))
        }
        "files/move_v2" => {
            let id = find(drive, "from_path", "from_lookup/not_found")?;
            if drive.nodes[&id].read_only {
                return Err(refused("from_write/no_write_permission"));
            }
            let path = arguments["to_path"].as_str().unwrap_or_default();
            let (parent, name) = destination(drive, path)?;
            // Also when it is the item itself: only changing letter case is not supported.
            if drive.occupant(&parent, &name).is_some() {
                return Err(refused("to/conflict/file"));
            }
            if parent == id || drive.descendants(&id).contains(&parent) {
                return Err(refused("cant_move_folder_into_itself"));
            }
            drive.relocate(&id, &parent, &name);
            ok(json!({ "metadata": dropbox_entry(drive, &id, true) }))
        }
        "files/delete_v2" => {
            let id = find(drive, "path", "path_lookup/not_found")?;
            let node = &drive.nodes[&id];
            if node.read_only {
                return Err(refused("path_write/no_write_permission"));
            }
            if arguments["parent_rev"]
                .as_str()
                .is_some_and(|expected| node.folder() || expected != rev(node))
            {
                return Err(refused("path_write/conflict/file"));
            }
            let entry = dropbox_entry(drive, &id, true);
            drive.update(&id, &json!({ "trashed": true }), false, &[], &[]);
            ok(json!({ "metadata": entry }))
        }
        "files/list_revisions" => {
            let (parent, name) =
                destination(drive, arguments["path"].as_str().unwrap_or_default())?;
            let node = drive
                .nodes
                .values()
                .find(|node| !node.folder() && node.name == name && drive.was_in(node, &parent))
                .ok_or_else(|| refused("path/not_found"))?;
            let mut entry = dropbox_entry(drive, &node.id, true);
            let deleted = drive.effectively_trashed(&node.id);
            if deleted {
                entry["rev"] = json!(last_rev(node));
                entry["path_lower"] = json!(arguments["path"]);
                entry["path_display"] = json!(arguments["path"]);
            }
            ok(json!({ "entries": [entry], "is_deleted": deleted, "has_more": false }))
        }
        "files/restore" => {
            let path = arguments["path"].as_str().unwrap_or_default();
            let (parent, name) = destination(drive, path)?;
            let id = drive
                .nodes
                .values()
                .find(|node| {
                    drive.effectively_trashed(&node.id)
                        && !node.folder()
                        && node.name == name
                        && drive.was_in(node, &parent)
                        && arguments["rev"] == json!(last_rev(node))
                })
                .map(|node| node.id.clone())
                .ok_or_else(|| refused("invalid_revision"))?;
            if drive.occupant(&parent, &name).is_some() {
                return Err(refused("path_write/conflict/file"));
            }
            let old = drive.nodes[&id].parents.clone();
            let (add, remove) = if old == [parent.clone()] {
                (Vec::new(), Vec::new())
            } else {
                (vec![parent], old)
            };
            drive.update(&id, &json!({ "trashed": false }), false, &add, &remove);
            ok(dropbox_entry(drive, &id, false))
        }
        "files/upload_session/start" => {
            let id = format!("session-{session}");
            drive.clouds.sessions.insert(
                id.clone(),
                Session {
                    target: None,
                    total: None,
                    bytes: request.body.clone(),
                    committed: None,
                },
            );
            ok(json!({ "session_id": id }))
        }
        "files/upload_session/append_v2" | "files/upload_session/finish" => {
            let finish = route.ends_with("finish");
            let error = |tag: &str, extra: Value| {
                let mut error = json!({ ".tag": tag });
                if let (Some(error), Value::Object(extra)) = (error.as_object_mut(), extra) {
                    error.extend(extra);
                }
                if finish {
                    error = json!({ ".tag": "lookup_failed", "lookup_failed": error });
                }
                Reply::json(409, json!({ "error_summary": tag, "error": error }))
            };
            let id = arguments["cursor"]["session_id"]
                .as_str()
                .unwrap_or_default();
            let stored = drive
                .clouds
                .sessions
                .get_mut(id)
                .ok_or_else(|| error("not_found", json!({})))?;
            // Only the request that committed the upload may be repeated.
            if let Some(total) = stored.committed {
                let offset = arguments["cursor"]["offset"].as_u64();
                if !finish && offset != Some(total as u64) {
                    return Err(error(
                        "incorrect_offset",
                        json!({ "correct_offset": total }),
                    ));
                }
                if !finish || offset != Some(stored.bytes.len() as u64) {
                    return Err(error("closed", json!({})));
                }
            }
            if arguments["cursor"]["offset"].as_u64() != Some(stored.bytes.len() as u64) {
                return Err(error(
                    "incorrect_offset",
                    json!({ "correct_offset": stored.bytes.len() }),
                ));
            }
            if !finish {
                stored.bytes.extend_from_slice(&request.body);
                return ok(Value::Null);
            }
            let mut bytes = stored.bytes.clone();
            bytes.extend_from_slice(&request.body);
            let total = bytes.len();
            let written = commit(drive, &arguments["commit"], bytes)?;
            drive.clouds.sessions.get_mut(id).unwrap().committed = Some(total);
            ok(dropbox_entry(drive, &written, false))
        }
        _ => Err(Reply::error(404)),
    }
}

fn commit(drive: &mut Drive, commit: &Value, bytes: Vec<u8>) -> Result<String, Reply> {
    if let Some(expected) = commit["mode"]["update"].as_str() {
        let id = located(drive, &commit["path"]).ok_or_else(|| refused("path/conflict/file"))?;
        let node = &drive.nodes[&id];
        if node.read_only {
            return Err(refused("path/no_write_permission"));
        }
        if node.folder() || rev(node) != expected {
            return Err(refused("path/conflict/file"));
        }
        if node.content != bytes {
            drive.set_content(&id, bytes);
        }
        return Ok(id);
    }
    if commit["mode"] != "add" {
        return Err(Reply::error(400));
    }
    let path = commit["path"].as_str().unwrap_or_default();
    let (parent, name) = destination(drive, path)?;
    match drive.occupant(&parent, &name) {
        Some(id) if !drive.nodes[&id].folder() && drive.nodes[&id].content == bytes => Ok(id),
        Some(_) => Err(refused("path/conflict/file")),
        None => {
            let id = drive
                .add(&parent, &name, Some(bytes))
                .ok_or_else(|| refused("path/no_write_permission"))?;
            // The real service turns such a file into a document as soon as it arrives.
            if [".web", ".paper", ".gdoc", ".gsheet", ".gslides"]
                .iter()
                .any(|extension| name.ends_with(extension))
            {
                let altered = drive.clouds.alters_documents;
                let node = drive.nodes.get_mut(&id).unwrap();
                node.mime = crate::providers::cloud::DOCUMENT.into();
                if altered {
                    node.digest = "0".repeat(64);
                }
            }
            Ok(id)
        }
    }
}

// Microsoft Graph

fn graph_error(status: u16, code: &str) -> Reply {
    Reply::json(
        status,
        json!({ "error": { "code": code, "message": "simulated" } }),
    )
}

/// The tag of a folder also changes with what it contains.
fn graph_tag(drive: &Drive, id: &str) -> String {
    let contents: u64 = drive.live_children(id).map(|node| node.version + 1).sum();
    format!("\"{id},{}.{contents}\"", drive.nodes[id].version)
}

/// A digest as Graph writes it.
fn base64_of(hex: &str) -> String {
    use base64::{engine::general_purpose::STANDARD, Engine as _};
    let bytes = |at| u8::from_str_radix(&hex[at..at + 2], 16).unwrap();
    STANDARD.encode((0..hex.len()).step_by(2).map(bytes).collect::<Vec<_>>())
}

fn drive_item(drive: &Drive, id: &str) -> Option<Value> {
    drive.path(id)?;
    let node = &drive.nodes[id];
    let mut item = json!({
        "id": id, "name": node.name, "eTag": graph_tag(drive, id),
        "size": node.content.len(), "lastModifiedDateTime": timestamp(node.modified),
    });
    match node.parents.first() {
        Some(parent) => item["parentReference"] = json!({ "id": parent, "driveId": "sim-drive" }),
        None => item["root"] = json!({}),
    }
    if node.folder() {
        // The root also counts the Personal Vault, which the feed never reports.
        let hidden = usize::from(node.parents.is_empty());
        item["size"] = json!(-1);
        item["folder"] = json!({ "childCount": drive.live_children(id).count() + hidden });
    } else if drive.clouds.reserved.contains(id) {
        item["file"] = json!({ "mimeType": BINARY });
    } else if node.mime == BINARY {
        item["file"] = json!({
            "mimeType": BINARY, "hashes": { "quickXorHash": base64_of(&node.digest) },
        });
    } else {
        item["size"] = json!(0);
        item["folder"] = json!({ "childCount": 1 });
        item["package"] = json!({ "type": "oneNote" });
        item["webUrl"] = json!(format!("https://onedrive.live.com/doc.aspx?resid={id}"));
    }
    Some(item)
}

/// An item as the feed reports it. A notebook brings its section, a file without a hash.
fn reported(drive: &Drive, id: &str) -> Vec<Value> {
    let Some(item) = drive_item(drive, id) else {
        return Vec::new();
    };
    let section = item.get("package").map(|_| {
        json!({
            "id": format!("{id}-section"), "name": "Section.one", "eTag": item["eTag"],
            "size": 7, "file": { "hashes": {} }, "parentReference": { "id": id },
        })
    });
    [item].into_iter().chain(section).collect()
}

fn delta(drive: &Drive, request: &Request, base: &str) -> Reply {
    let link = |token: String| {
        format!("{base}/onedrive/v1.0/me/drive/root/delta?%24select=id&token={token}")
    };
    let token = request.param("token").unwrap_or("0");
    // "<sequence>" continues the feed, "<sequence>-<count>" continues the first listing.
    let mut parts = token.split('-').map(|part| part.parse::<u64>().ok());
    let (Some(Some(from)), skip) = (parts.next(), parts.next().flatten()) else {
        return graph_error(410, "resyncChangesApplyDifferences");
    };
    if from != 0 && from < drive.clouds.oldest_cursor {
        return graph_error(410, "resyncChangesApplyDifferences");
    }
    let (value, next, delta) = if from == 0 || skip.is_some() {
        let from = if skip.is_some() { from } else { drive.seq };
        let skip = skip.unwrap_or(0) as usize;
        let mut all: Vec<_> = drive
            .nodes
            .keys()
            .filter_map(|id| drive.path(id).map(|path| (path, id)))
            .collect();
        all.sort();
        let items: Vec<_> = all
            .iter()
            .skip(skip)
            .take(PAGE)
            .flat_map(|(_, id)| reported(drive, id))
            .collect();
        let end = skip + PAGE;
        (
            items,
            (end < all.len()).then(|| link(format!("{from}-{end}"))),
            link(from.to_string()),
        )
    } else {
        let mut latest: BTreeMap<&str, u64> = BTreeMap::new();
        for (seq, id) in &drive.changes {
            let own = !drive.clouds.derived.contains(seq);
            if *seq > from && (own || drive.path(id).is_none()) {
                latest.insert(id, *seq);
            }
        }
        let mut ordered: Vec<_> = latest.into_iter().map(|(id, seq)| (seq, id)).collect();
        ordered.sort();
        let more = ordered.len() > PAGE;
        ordered.truncate(PAGE);
        let last = ordered.last().map_or(from, |(seq, _)| *seq);
        // Any change also reports the root.
        let root = (!ordered.is_empty())
            .then(|| drive.nodes.values().find(|node| node.parents.is_empty()))
            .flatten()
            .and_then(|node| drive_item(drive, &node.id));
        (
            root.into_iter()
                .chain(ordered.iter().flat_map(|(_, id)| {
                    let items = reported(drive, id);
                    if items.is_empty() {
                        vec![json!({ "id": id, "deleted": { "state": "deleted" } })]
                    } else {
                        items
                    }
                }))
                .collect(),
            more.then(|| link(last.to_string())),
            link(drive.seq.to_string()),
        )
    };
    Reply::json(
        200,
        match next {
            Some(next) => json!({ "value": value, "@odata.nextLink": next }),
            None => json!({ "value": value, "@odata.deltaLink": delta }),
        },
    )
}

fn graph(
    drive: &mut Drive,
    request: &Request,
    resource: &[&str],
    base: &str,
    session: u64,
) -> Result<Reply, Reply> {
    let method = request.method.as_str();
    let missing = || graph_error(404, "itemNotFound");
    let taken = || graph_error(409, "nameAlreadyExists");
    let denied = || graph_error(403, "accessDenied");
    let body: Value = serde_json::from_slice(&request.body).unwrap_or_default();
    let item = |drive: &Drive, id: &str| drive_item(drive, id).ok_or_else(missing);
    let current = |drive: &Drive, id: &str| -> Result<(), Reply> {
        item(drive, id)?;
        if request
            .header("if-match")
            .is_some_and(|tag| tag != graph_tag(drive, id))
        {
            return Err(graph_error(412, "resourceModified"));
        }
        if method != "GET" && drive.nodes[id].read_only {
            return Err(denied());
        }
        Ok(())
    };
    // `{id}:` and `{name}:` address a child by name.
    let named = |drive: &Drive, parent: &str, name: &str| {
        let parent = parent.trim_end_matches(':').to_owned();
        item(drive, &parent).map(|_| (parent, name.trim_end_matches(':').to_owned()))
    };
    let ok = |value: Value| Ok(Reply::json(200, value));
    match (method, resource) {
        ("GET", ["drive", "root", "delta"]) => Ok(delta(drive, request, base)),
        ("GET", ["drive", "root"]) => {
            let root = drive
                .nodes
                .values()
                .find(|node| node.parents.is_empty())
                .map(|node| node.id.clone())
                .ok_or_else(missing)?;
            ok(item(drive, &root)?)
        }
        ("GET", ["drive", "items", id]) => ok(item(drive, id)?),
        ("GET", ["drive", "items", id, "content"]) => {
            item(drive, id)?;
            let subject = request.subject().unwrap_or_default();
            let mut reply = Reply::json(302, json!({}));
            reply.headers.push((
                "Location".into(),
                format!("{base}/onedrive-content/{subject}/download/{id}"),
            ));
            Ok(reply)
        }
        ("GET", ["drive", "items", id, "children"]) => {
            item(drive, id)?;
            let skip: usize = request
                .param("skip")
                .and_then(|value| value.parse().ok())
                .unwrap_or(0);
            let children: Vec<_> = drive.live_children(id).collect();
            let value: Vec<_> = children
                .iter()
                .skip(skip)
                .take(PAGE)
                .filter_map(|node| drive_item(drive, &node.id))
                .collect();
            let mut page = json!({ "value": value });
            if skip + PAGE < children.len() {
                page["@odata.nextLink"] = json!(format!(
                    "{base}/onedrive/v1.0/me/drive/items/{id}/children?skip={}",
                    skip + PAGE
                ));
            }
            ok(page)
        }
        ("GET", ["drive", "items", parent, name]) if parent.ends_with(':') => {
            let (parent, name) = named(drive, parent, name)?;
            let id = drive.occupant(&parent, &name).ok_or_else(missing)?;
            ok(item(drive, &id)?)
        }
        ("POST", ["drive", "items", id, "children"]) => {
            current(drive, id)?;
            let name = body["name"].as_str().unwrap_or_default();
            if drive.occupant(id, name).is_some() {
                return Err(taken());
            }
            let created = drive.add(id, name, None).ok_or_else(denied)?;
            Ok(Reply::json(201, item(drive, &created)?))
        }
        ("PATCH", ["drive", "items", id]) => {
            current(drive, id)?;
            let node = &drive.nodes[*id];
            let name = body["name"].as_str().unwrap_or(&node.name).to_owned();
            let parent = body["parentReference"]["id"]
                .as_str()
                .map(str::to_owned)
                .or_else(|| node.parents.first().cloned())
                .ok_or_else(denied)?;
            item(drive, &parent)?;
            if drive
                .occupant(&parent, &name)
                .is_some_and(|other| other != *id)
            {
                return Err(taken());
            }
            if parent == *id || drive.descendants(id).contains(&parent) {
                return Err(graph_error(400, "invalidRequest"));
            }
            drive.relocate(id, &parent, &name);
            ok(item(drive, id)?)
        }
        ("DELETE", ["drive", "items", id]) => {
            current(drive, id)?;
            drive.update(id, &json!({ "trashed": true }), false, &[], &[]);
            let mut reply = Reply::json(204, Value::Null);
            reply.body.clear();
            Ok(reply)
        }
        ("POST", ["drive", "items", id, "restore"]) => {
            let node = drive
                .nodes
                .get(*id)
                .filter(|node| node.trashed)
                .ok_or_else(missing)?;
            let name = body["name"].as_str().unwrap_or(&node.name).to_owned();
            let parent = body["parentReference"]["id"]
                .as_str()
                .map(str::to_owned)
                .or_else(|| node.parents.first().cloned())
                .ok_or_else(missing)?;
            item(drive, &parent)?;
            if drive.occupant(&parent, &name).is_some() {
                return Err(taken());
            }
            drive.update(id, &json!({ "trashed": false }), false, &[], &[]);
            ok(item(drive, id)?)
        }
        ("POST", ["drive", "items", target @ .., "createUploadSession"])
        | ("PUT", ["drive", "items", target @ .., "content"]) => {
            let target = match target {
                [id] => {
                    current(drive, id)?;
                    Target::Update {
                        id: (*id).into(),
                        if_match: Some(graph_tag(drive, id)),
                        meta: Value::Null,
                    }
                }
                [parent, name] => {
                    let (parent, name) = named(drive, parent, name)?;
                    current(drive, &parent)?;
                    if drive.occupant(&parent, &name).is_some() {
                        return Err(taken());
                    }
                    Target::Create {
                        id: String::new(),
                        meta: json!({ "name": name, "parent": parent }),
                    }
                }
                _ => return Err(missing()),
            };
            if method == "PUT" {
                if request.header("content-length").is_none() {
                    return Err(Reply::error(411));
                }
                return graph_commit(drive, target, request.body.clone());
            }
            let target = match target {
                Target::Create { mut meta, .. } => {
                    let text = |field: &str| meta[field].as_str().unwrap_or_default().to_owned();
                    let id = drive
                        .add(&text("parent"), &text("name"), Some(Vec::new()))
                        .ok_or_else(denied)?;
                    drive.clouds.derived.insert(drive.seq);
                    drive.clouds.reserved.insert(id.clone());
                    meta["reserved"] = json!(id);
                    Target::Create {
                        id: String::new(),
                        meta,
                    }
                }
                replaced => replaced,
            };
            let id = format!("session-{session}");
            let subject = request.subject().unwrap_or_default();
            let url = format!("{base}/onedrive-content/{subject}/upload/{id}");
            drive.clouds.sessions.insert(
                id,
                Session {
                    target: Some(target),
                    total: None,
                    bytes: Vec::new(),
                    committed: None,
                },
            );
            ok(json!({ "uploadUrl": url, "expirationDateTime": timestamp(drive.clock + 86_400) }))
        }
        _ => Err(graph_error(400, "invalidRequest")),
    }
}

fn graph_commit(drive: &mut Drive, target: Target, mut bytes: Vec<u8>) -> Result<Reply, Reply> {
    if drive.clouds.alters_documents {
        bytes.extend_from_slice(b" with properties");
    }
    let (status, id) = match target {
        Target::Update { id, .. } => {
            drive_item(drive, &id).ok_or_else(|| graph_error(404, "itemNotFound"))?;
            drive.clouds.reserved.remove(&id);
            drive.set_content(&id, bytes);
            (200, id)
        }
        Target::Create { meta, .. } => {
            let (name, parent) = (
                meta["name"].as_str().unwrap_or_default(),
                meta["parent"].as_str().unwrap_or_default(),
            );
            drive_item(drive, parent).ok_or_else(|| graph_error(404, "itemNotFound"))?;
            match drive.occupant(parent, name) {
                Some(id) if meta["reserved"] == id && drive.clouds.reserved.remove(&id) => {
                    drive.set_content(&id, bytes);
                    (201, id)
                }
                Some(_) => return Err(graph_error(409, "nameAlreadyExists")),
                None => {
                    let id = drive
                        .add(parent, name, Some(bytes))
                        .ok_or_else(|| graph_error(403, "accessDenied"))?;
                    (201, id)
                }
            }
        }
    };
    Ok(Reply::json(status, drive_item(drive, &id).unwrap()))
}

fn graph_fragment(drive: &mut Drive, request: &Request, id: &str) -> Reply {
    if request.header("authorization").is_some() {
        return graph_error(401, "unauthenticated");
    }
    let replaced = drive
        .clouds
        .sessions
        .get(id)
        .is_some_and(|session| match &session.target {
            Some(Target::Update { id, if_match, .. }) => {
                drive.path(id).is_none() || *if_match != Some(graph_tag(drive, id))
            }
            _ => false,
        });
    if replaced {
        drive.clouds.sessions.remove(id);
    }
    let Some(session) = drive.clouds.sessions.get_mut(id) else {
        return graph_error(404, "itemNotFound");
    };
    if request.method == "DELETE" {
        let session = drive.clouds.sessions.remove(id);
        if let Some(Target::Create { meta, .. }) = session.and_then(|session| session.target) {
            let reserved = meta["reserved"].as_str().unwrap_or_default();
            if drive.clouds.reserved.remove(reserved) {
                drive.nodes.remove(reserved);
            }
        }
        let mut reply = Reply::json(204, Value::Null);
        reply.body.clear();
        return reply;
    }
    let state =
        |session: &Session| json!({ "nextExpectedRanges": [format!("{}-", session.bytes.len())] });
    if request.method == "GET" {
        return Reply::json(200, state(session));
    }
    let Some((start, end, total)) = request.header("content-range").and_then(|range| {
        let (range, total) = range.strip_prefix("bytes ")?.split_once('/')?;
        let (start, end) = range.split_once('-')?;
        Some((
            start.parse::<usize>().ok()?,
            end.parse::<usize>().ok()?,
            total.parse::<usize>().ok()?,
        ))
    }) else {
        return graph_error(400, "invalidRequest");
    };
    let last = end + 1 == total;
    if request.body.len() != end + 1 - start
        || session.total.is_some_and(|known| known != total)
        || (!last && !request.body.len().is_multiple_of(GRAPH_UNIT))
    {
        return graph_error(400, "invalidRequest");
    }
    if start != session.bytes.len() {
        return graph_error(416, "invalidRange");
    }
    session.total = Some(total);
    session.bytes.extend_from_slice(&request.body);
    if !last {
        return Reply::json(202, state(session));
    }
    let session = drive.clouds.sessions.remove(id).unwrap();
    graph_commit(drive, session.target.unwrap(), session.bytes).unwrap_or_else(|refusal| refusal)
}
