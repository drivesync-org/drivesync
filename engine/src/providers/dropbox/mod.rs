//! Dropbox through its HTTP API v2, for personal accounts.
//!
//! See <https://www.dropbox.com/developers/documentation/http/documentation>. Items are
//! addressed by identity, except where the API only accepts a path. Paths are the
//! lowercase form the service reports, so they are compared and never shown.
//!
//! Dropbox reports parents only through paths and has no identity for the account's root
//! folder; [`ROOT`] stands for it and never reaches the service.
pub(crate) mod documents;
mod wire;

use super::{
    cloud::{
        http::{address, Answer, ByteStream, Download, Http},
        Authorization, Call, Change, ChangePage, CloudError, CloudErrorKind as E, CloudProvider,
        CloudResult, Fragment, Item, ItemKind, OAuthApp, Person, Sent, Service, Storage, Target,
    },
    ConnectionMethod, ContentStrategy, FolderAddress, NameRules, RegisteredProvider,
};
use crate::models::{ProviderId, RemoteId};
use reqwest::{header, Method, RequestBuilder, Url};
use serde::de::DeserializeOwned;
use serde_json::{json, Value};
use wire::{Entry, ListFolder};

pub(crate) const ID: &str = "dropbox";
pub(crate) const CONTENT_STRATEGY: ContentStrategy = ContentStrategy::DropboxContentHash;

/// Identity the Engine gives to the root folder of an account.
const ROOT: &str = "root";
/// Public key of the "DriveSync Desktop" application. It is not a secret.
const APP_KEY: &str = "7grkqa4nicmza86";
/// Dropbox compares the whole address, so each port must be registered.
const REDIRECTS: [&str; 3] = [
    "http://localhost:21543/",
    "http://localhost:23543/",
    "http://localhost:25543/",
];
/// Dropbox accepts up to 150 MiB for each request and asks for multiples of 4 MiB.
const FRAGMENT: usize = 4 * 1024 * 1024;

/// Catalog entry, available without an Engine.
pub(crate) fn catalog() -> RegisteredProvider {
    RegisteredProvider {
        id: ProviderId(ID.into()),
        name: "Dropbox".into(),
        icon_svg: include_str!("icon.svg"),
        connection_method: ConnectionMethod::Browser,
        personal_credentials: false,
        folder_address: FolderAddress::Path(documents::HOME),
    }
}

/// Addresses of the service.
#[derive(Clone)]
pub(crate) struct Endpoints {
    pub api: Url,
    pub content: Url,
    pub consent: Url,
    pub token: Url,
}

impl Default for Endpoints {
    fn default() -> Self {
        let url = |value: &str| Url::parse(value).expect("constant address");
        Self {
            api: url("https://api.dropboxapi.com/2"),
            content: url("https://content.dropboxapi.com/2"),
            consent: url("https://www.dropbox.com/oauth2/authorize"),
            token: url("https://api.dropboxapi.com/oauth2/token"),
        }
    }
}

pub(crate) fn provider() -> CloudProvider {
    with_endpoints(
        Endpoints::default(),
        REDIRECTS.map(str::to_owned).into(),
        FRAGMENT,
    )
}

pub(crate) fn with_endpoints(
    endpoints: Endpoints,
    redirect_uris: Vec<String>,
    fragment: usize,
) -> CloudProvider {
    let http = Http::default();
    CloudProvider::new(
        ID,
        Service {
            authorization: Authorization {
                consent: endpoints.consent.clone(),
                token: endpoints.token.clone(),
                scopes: &[
                    "account_info.read",
                    "files.metadata.read",
                    "files.metadata.write",
                    "files.content.read",
                    "files.content.write",
                ],
                parameters: &[("token_access_type", "offline")],
                fixed_ports: true,
            },
            app: Some(OAuthApp {
                client_id: APP_KEY.into(),
                redirect_uris,
            }),
            storage: Box::new(Dropbox {
                http: http.clone(),
                endpoints,
                fragment,
            }),
            http,
        },
    )
}

struct Dropbox {
    http: Http,
    endpoints: Endpoints,
    fragment: usize,
}

fn root() -> Item {
    Item {
        id: RemoteId(ROOT.into()),
        name: "Dropbox".into(),
        parent: None,
        kind: ItemKind::Folder,
        size: None,
        digest: None,
        tag: String::new(),
        modified: None,
        path: Some(String::new()),
        children: None,
        read_only: false,
    }
}

/// JSON for a header: everything outside ASCII is escaped, as the API requires.
fn header_json(value: &Value) -> String {
    let mut text = String::new();
    for unit in value.to_string().encode_utf16() {
        match u8::try_from(unit) {
            Ok(byte) if byte < 0x7f => text.push(byte.into()),
            _ => text.push_str(&format!("\\u{unit:04x}")),
        }
    }
    text
}

/// Every tag inside an endpoint error, from the outside in.
fn tags(value: &Value) -> Vec<&str> {
    let mut found = Vec::new();
    let mut next = Some(value);
    while let Some(tag) = next
        .and_then(|value| value.get(".tag"))
        .and_then(Value::as_str)
    {
        found.push(tag);
        next = next.and_then(|value| value.get(tag)).or_else(|| {
            next.and_then(Value::as_object)
                .and_then(|fields| fields.values().find(|field| field.is_object()))
        });
    }
    found
}

fn failure(answer: &Answer) -> CloudError {
    let body = answer.json().unwrap_or_default();
    // A rate limit is described one level deeper than the errors of a request.
    let error = &body["error"];
    let tags = tags(error.get("reason").unwrap_or(error));
    let has = |names: &[&str]| tags.iter().any(|tag| names.contains(tag));
    let kind = match answer.status {
        401 if has(&["missing_scope"]) => E::PermissionDenied,
        401 => E::AuthorizationRequired,
        403 => E::PermissionDenied,
        409 if has(&["reset"]) => E::CursorExpired,
        409 if has(&["insufficient_space"]) => E::QuotaExceeded,
        409 if has(&["conflict"]) => E::Conflict,
        409 if has(&["not_found"]) => E::NotFound,
        409 if has(&["no_write_permission", "access_error", "restricted_content"]) => {
            E::PermissionDenied
        }
        409 if has(&["unsupported_file", "unsupported_content_type"]) => E::Unsupported,
        409 if has(&["too_many_write_operations", "internal_error"]) => E::Unavailable,
        429 | 500..=599 => E::Unavailable,
        _ => E::InvalidRequest,
    };
    answer.failure(kind, tags.last().copied())
}

fn path(item: &Item) -> CloudResult<&str> {
    item.path
        .as_deref()
        .ok_or_else(|| CloudError::new(E::InvalidRequest))
}

fn inside(parent: &Item, name: &str) -> CloudResult<String> {
    Ok(format!("{}/{name}", path(parent)?))
}

impl Dropbox {
    fn request(&self, base: &Url, route: &str, token: &str) -> CloudResult<RequestBuilder> {
        let segments: Vec<_> = route.split('/').collect();
        self.http
            .authorized(Method::POST, address(base, &segments), token)
    }

    /// The latest revision of a deleted item at `path` with the content it is known to have
    /// had, for an item recorded without its revision.
    async fn last_revision(&self, token: &str, item: &Item, path: &str) -> CloudResult<String> {
        let revisions: wire::Revisions = self
            .call(
                token,
                "files/list_revisions",
                json!({ "path": path, "mode": "path", "limit": 100 }),
            )
            .await?;
        revisions
            .entries
            .into_iter()
            .filter_map(|entry| entry.file().ok())
            .find(|revision| {
                revision.id == item.id
                    && revision.kind == item.kind
                    && revision.digest == item.digest
                    && !revision.tag.is_empty()
            })
            .map(|revision| revision.tag)
            .ok_or_else(|| CloudError::new(E::Unsupported))
    }

    async fn call<T: DeserializeOwned>(
        &self,
        token: &str,
        route: &str,
        arguments: Value,
    ) -> CloudResult<T> {
        let request = self
            .request(&self.endpoints.api, route, token)?
            .header(header::CONTENT_TYPE, "application/json")
            .body(arguments.to_string());
        decode(&self.http.send(request).await?)
    }

    fn content(&self, token: &str, route: &str, arguments: &Value) -> CloudResult<RequestBuilder> {
        Ok(self
            .request(&self.endpoints.content, route, token)?
            .header("Dropbox-API-Arg", header_json(arguments)))
    }

    async fn upload(
        &self,
        token: &str,
        route: &str,
        arguments: &Value,
        bytes: Vec<u8>,
    ) -> CloudResult<Answer> {
        let request = self
            .content(token, route, arguments)?
            .header(header::CONTENT_TYPE, "application/octet-stream");
        self.http.upload(request, bytes).await
    }

    async fn metadata(&self, token: &str, path: &str) -> CloudResult<Item> {
        self.call::<Entry>(token, "files/get_metadata", json!({ "path": path }))
            .await?
            .item()
    }

    /// Names the parent of an item, which its metadata only gives as a path.
    async fn placed(&self, token: &str, mut item: Item) -> CloudResult<Item> {
        let parent = path(&item)?
            .rsplit_once('/')
            .ok_or_else(|| CloudError::new(E::InvalidResponse))?
            .0;
        item.parent = Some(if parent.is_empty() {
            RemoteId(ROOT.into())
        } else {
            self.metadata(token, parent).await?.id
        });
        Ok(item)
    }

    async fn list(
        &self,
        token: &str,
        cursor: Option<&str>,
        first: Value,
    ) -> CloudResult<ListFolder> {
        match cursor {
            Some(cursor) => {
                self.call(
                    token,
                    "files/list_folder/continue",
                    json!({ "cursor": cursor }),
                )
                .await
            }
            None => self.call(token, "files/list_folder", first).await,
        }
    }
}

fn decode<T: DeserializeOwned>(answer: &Answer) -> CloudResult<T> {
    if !answer.success() {
        return Err(failure(answer));
    }
    serde_json::from_slice(&answer.body).map_err(|_| answer.failure(E::InvalidResponse, None))
}

impl Storage for Dropbox {
    fn names(&self) -> NameRules {
        NameRules::Dropbox
    }

    fn fragment(&self) -> usize {
        self.fragment
    }

    fn person<'a>(&'a self, token: &'a str) -> Call<'a, Person> {
        Box::pin(async move {
            let account: wire::Account = self
                .call(token, "users/get_current_account", Value::Null)
                .await?;
            Ok(Person {
                subject: account.account_id,
                email: account.email_verified.then_some(account.email),
                name: Some(account.name.display_name),
            })
        })
    }

    fn root<'a>(&'a self, _: &'a str) -> Call<'a, Item> {
        Box::pin(async { Ok(root()) })
    }

    fn item<'a>(&'a self, token: &'a str, id: &'a RemoteId) -> Call<'a, Item> {
        Box::pin(async move {
            if id.0 == ROOT {
                return Ok(root());
            }
            let item = self.metadata(token, &id.0).await?;
            self.placed(token, item).await
        })
    }

    fn child<'a>(
        &'a self,
        token: &'a str,
        parent: &'a Item,
        name: &'a str,
    ) -> Call<'a, Option<Item>> {
        Box::pin(async move {
            match self.metadata(token, &inside(parent, name)?).await {
                Ok(item) => Ok(Some(Item {
                    parent: Some(parent.id.clone()),
                    ..item
                })),
                Err(error) if error.kind == E::NotFound => Ok(None),
                Err(error) => Err(error),
            }
        })
    }

    fn has_children<'a>(
        &'a self,
        token: &'a str,
        folder: &'a Item,
        except_hidden: bool,
    ) -> Call<'a, bool> {
        Box::pin(async move {
            let mut cursor: Option<String> = None;
            loop {
                let first = json!({
                    "path": path(folder)?,
                    "include_non_downloadable_files": true,
                    "limit": if except_hidden { 100 } else { 1 },
                });
                let page = self.list(token, cursor.as_deref(), first).await?;
                let mut entries = page.entries.iter();
                if entries.any(|entry| !(except_hidden && entry.is_hidden_folder())) {
                    return Ok(true);
                }
                if !page.has_more {
                    return Ok(false);
                }
                cursor = Some(page.cursor);
            }
        })
    }

    fn folders<'a>(
        &'a self,
        token: &'a str,
        parent: &'a RemoteId,
        page: Option<String>,
    ) -> Call<'a, (Vec<Item>, Option<String>)> {
        Box::pin(async move {
            let path = if parent.0 == ROOT { "" } else { &parent.0 };
            let page = self
                .list(token, page.as_deref(), json!({ "path": path }))
                .await?;
            let mut folders = Vec::new();
            for entry in page.entries {
                if entry.is_folder() {
                    folders.push(Item {
                        parent: Some(parent.clone()),
                        ..entry.item()?
                    });
                }
            }
            Ok((folders, page.has_more.then_some(page.cursor)))
        })
    }

    fn changes<'a>(
        &'a self,
        token: &'a str,
        scope: &'a Item,
        cursor: Option<&'a str>,
    ) -> Call<'a, ChangePage> {
        Box::pin(async move {
            let first = json!({
                "path": path(scope)?,
                "recursive": true,
                "include_non_downloadable_files": true,
                "limit": 2000,
            });
            let page = self.list(token, cursor, first).await?;
            Ok(ChangePage {
                changes: page
                    .entries
                    .into_iter()
                    .map(|entry| match entry.deleted() {
                        Some(path) => Ok(Change::RemovedPath(path)),
                        None => entry.item().map(Change::Present),
                    })
                    .collect::<CloudResult<_>>()?,
                cursor: page.cursor,
                more: page.has_more,
            })
        })
    }

    fn download<'a>(&'a self, token: &'a str, item: &'a Item, from: u64) -> Call<'a, ByteStream> {
        Box::pin(async move {
            let request = self.content(token, "files/download", &json!({ "path": item.id.0 }))?;
            match self.http.download(request, from).await? {
                Download::Content(stream) => Ok(stream),
                Download::Other(answer, _) => Err(failure(&answer)),
            }
        })
    }

    fn create_folder<'a>(
        &'a self,
        token: &'a str,
        parent: &'a Item,
        name: &'a str,
    ) -> Call<'a, Item> {
        Box::pin(async move {
            let created: wire::Metadata = self
                .call(
                    token,
                    "files/create_folder_v2",
                    json!({ "path": inside(parent, name)?, "autorename": false }),
                )
                .await?;
            Ok(Item {
                parent: Some(parent.id.clone()),
                ..created.metadata.folder()?
            })
        })
    }

    /// The destination is only given to the last request, so a session has no target.
    fn start_upload<'a>(&'a self, token: &'a str, _: &'a Target, _: u64) -> Call<'a, String> {
        Box::pin(async move {
            let answer = self
                .upload(
                    token,
                    "files/upload_session/start",
                    &json!({ "close": false }),
                    Vec::new(),
                )
                .await?;
            Ok(decode::<wire::Session>(&answer)?.session_id)
        })
    }

    /// Dropbox has no request for the state of a session. An empty part at the wrong offset
    /// is refused together with the right one. A session closed because its file was already
    /// committed takes no more parts, so whoever continues it needs another one.
    fn upload_offset<'a>(
        &'a self,
        token: &'a str,
        session: &'a str,
        confirmed: u64,
    ) -> Call<'a, u64> {
        Box::pin(async move {
            let arguments = json!({
                "cursor": { "session_id": session, "offset": confirmed },
                "close": false,
            });
            let answer = self
                .upload(
                    token,
                    "files/upload_session/append_v2",
                    &arguments,
                    Vec::new(),
                )
                .await?;
            if answer.success() {
                return Ok(confirmed);
            }
            let error = failure(&answer);
            let body = answer.json().unwrap_or_default();
            if error.kind == E::NotFound || body["error"][".tag"] == "closed" {
                return Err(answer.failure(E::SessionExpired, tags(&body["error"]).last().copied()));
            }
            wire::correct_offset(&body["error"]).ok_or(error)
        })
    }

    fn send<'a>(
        &'a self,
        token: &'a str,
        session: &'a str,
        target: &'a Target,
        fragment: Fragment,
    ) -> Call<'a, Sent> {
        Box::pin(async move {
            let cursor = json!({ "session_id": session, "offset": fragment.offset });
            if !fragment.last() {
                let next = fragment.offset + fragment.bytes.len() as u64;
                let answer = self
                    .upload(
                        token,
                        "files/upload_session/append_v2",
                        &json!({ "cursor": cursor, "close": false }),
                        fragment.bytes,
                    )
                    .await?;
                return if answer.success() {
                    Ok(Sent::More(next))
                } else {
                    Err(session_failure(&answer))
                };
            }
            // A new file with the content already there is the intended result, so only a
            // replacement asks for a conflict in that case too.
            let commit = match target {
                Target::Create { parent, name } => json!({
                    "path": inside(parent, name)?,
                    "mode": "add",
                    "autorename": false,
                    "mute": true,
                }),
                Target::Replace(item) => json!({
                    "path": item.id.0,
                    "mode": { ".tag": "update", "update": item.tag },
                    "autorename": false,
                    "mute": true,
                    "strict_conflict": true,
                }),
            };
            let answer = self
                .upload(
                    token,
                    "files/upload_session/finish",
                    &json!({ "cursor": cursor, "commit": commit }),
                    fragment.bytes,
                )
                .await?;
            if !answer.success() {
                return Err(session_failure(&answer));
            }
            let parent = match target {
                Target::Create { parent, .. } => Some(parent.id.clone()),
                Target::Replace(item) => item.parent.clone(),
            };
            Ok(Sent::Done(Box::new(Item {
                parent,
                ..decode::<Entry>(&answer)?.sent()?
            })))
        })
    }

    /// The service offers no condition for a move, and cannot change only the case of a name.
    fn relocate<'a>(
        &'a self,
        token: &'a str,
        item: &'a Item,
        parent: &'a Item,
        name: &'a str,
    ) -> Call<'a, Item> {
        Box::pin(async move {
            let moved: wire::Metadata = self
                .call(
                    token,
                    "files/move_v2",
                    json!({
                        "from_path": item.id.0,
                        "to_path": inside(parent, name)?,
                        "autorename": false,
                    }),
                )
                .await?;
            Ok(Item {
                parent: Some(parent.id.clone()),
                ..moved.metadata.item()?
            })
        })
    }

    /// Deleted items stay recoverable for the period of the account's plan. Permanent
    /// deletion is another request, which this client does not have.
    fn trash<'a>(&'a self, token: &'a str, item: &'a Item) -> Call<'a, ()> {
        Box::pin(async move {
            let mut arguments = json!({ "path": item.id.0 });
            if item.kind == ItemKind::File {
                arguments["parent_rev"] = json!(item.tag);
            }
            self.call::<Value>(token, "files/delete_v2", arguments)
                .await
                .map(drop)
        })
    }

    /// Files are restored from the revision they had. A folder has no revision: the service only
    /// offers to create another one with its name.
    fn restore<'a>(&'a self, token: &'a str, item: &'a Item, parent: &'a Item) -> Call<'a, Item> {
        Box::pin(async move {
            match item.kind {
                ItemKind::File | ItemKind::Document | ItemKind::Notebook => {}
                ItemKind::Folder => return self.create_folder(token, parent, &item.name).await,
                ItemKind::Unsupported => return Err(CloudError::new(E::Unsupported)),
            }
            let path = inside(parent, &item.name)?;
            let revision = if item.tag.is_empty() {
                self.last_revision(token, item, &path).await?
            } else {
                item.tag.clone()
            };
            let entry: Entry = self
                .call(
                    token,
                    "files/restore",
                    json!({ "path": path, "rev": revision }),
                )
                .await?;
            Ok(Item {
                parent: Some(parent.id.clone()),
                ..entry.file()?
            })
        })
    }

    fn document_address<'a>(&'a self, token: &'a str, id: &'a RemoteId) -> Call<'a, String> {
        Box::pin(async move {
            let entry: Entry = self
                .call(token, "files/get_metadata", json!({ "path": id.0 }))
                .await?;
            entry.document_address()
        })
    }
}

/// An unknown session is not an unknown file.
fn session_failure(answer: &Answer) -> CloudError {
    let error = failure(answer);
    let session = answer.json().is_ok_and(|body| {
        let error = &body["error"];
        error[".tag"] == "not_found" || error[".tag"] == "lookup_failed"
    });
    if session && error.kind == E::NotFound {
        CloudError {
            kind: E::SessionExpired,
            ..error
        }
    } else {
        error
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn header_arguments_are_ascii_and_keep_their_value() {
        let value = json!({ "path": "/ação 😀\u{7f}" });
        let text = header_json(&value);
        assert!(text.is_ascii() && !text.contains('\u{7f}'));
        assert_eq!(serde_json::from_str::<Value>(&text).unwrap(), value);
    }

    #[test]
    fn nested_error_tags_are_read_whatever_field_holds_them() {
        let error = json!({
            ".tag": "path",
            "reason": { ".tag": "conflict", "conflict": { ".tag": "file" } },
            "upload_session_id": "x",
        });
        assert_eq!(tags(&error), ["path", "conflict", "file"]);
        assert_eq!(
            tags(&json!({ ".tag": "path_lookup", "path_lookup": { ".tag": "not_found" } })),
            ["path_lookup", "not_found"]
        );
    }
}
