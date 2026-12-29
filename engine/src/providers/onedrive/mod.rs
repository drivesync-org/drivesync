//! Personal OneDrive through Microsoft Graph v1.0.
//!
//! See <https://learn.microsoft.com/graph/api/resources/onedrive>. Every change of an item
//! is conditional on its `eTag`. Changes are read from the feed of the whole drive, because
//! only that one is documented for every kind of account.
pub(crate) mod notebooks;
mod wire;

use super::{
    cloud::{
        http::{address, Answer, ByteStream, Download, Http},
        Authorization, Call, Change, ChangePage, CloudError, CloudErrorKind as E, CloudProvider,
        CloudResult, Fragment, Item, OAuthApp, Person, Sent, Service, Storage, Target,
    },
    ConnectionMethod, ContentStrategy, FolderAddress, NameRules, RegisteredProvider,
};
use crate::models::{ProviderId, RemoteId};
use reqwest::{header, Method, RequestBuilder, Url};
use serde::de::DeserializeOwned;
use serde_json::{json, Value};
use wire::{DriveItem, Page, UploadState};

pub(crate) const ID: &str = "onedrive";
/// Also names the root folder, which the service calls "root".
const NAME: &str = "OneDrive";
pub(crate) const CONTENT_STRATEGY: ContentStrategy = ContentStrategy::QuickXor;

/// Public identifier of the "DriveSync" application. It is not a secret.
const CLIENT_ID: &str = "d8ca1aff-b996-4f82-b34a-32d5e0319cc7";
/// Microsoft ignores the port of a registered `http://localhost`, and accepts it followed by
/// a slash.
const REDIRECT: &str = "http://localhost";
/// Fragments must be multiples of 320 KiB and smaller than 60 MiB.
const FRAGMENT: usize = 10 * 320 * 1024;
/// Stands for the session of a file sent whole in one request. Upload sessions do not take
/// empty files, and leave an empty file in the place of a new one when they are interrupted.
const WHOLE: &str = "whole";
const FIELDS: &str = "id,name,eTag,size,file,folder,package,remoteItem,root,parentReference,\
                      deleted,lastModifiedDateTime";
/// First letters of the extensions of Word, Excel and PowerPoint files. In work and school
/// accounts the service writes properties in these files as soon as they arrive.
const OFFICE: [&str; 6] = ["doc", "dot", "xls", "xlt", "ppt", "pot"];
const CONFLICT: &str = "@microsoft.graph.conflictBehavior";

/// Catalog entry, available without an Engine.
pub(crate) fn catalog() -> RegisteredProvider {
    RegisteredProvider {
        id: ProviderId(ID.into()),
        name: NAME.into(),
        icon_svg: include_str!("icon.svg"),
        connection_method: ConnectionMethod::Browser,
        personal_credentials: false,
        folder_address: FolderAddress::Personal {
            prefix: notebooks::HOME,
            work: "https://onedrive.cloud.microsoft/",
        },
    }
}

/// Addresses of the service.
#[derive(Clone)]
pub(crate) struct Endpoints {
    pub graph: Url,
    pub consent: Url,
    pub token: Url,
}

impl Default for Endpoints {
    fn default() -> Self {
        let url = |value: &str| Url::parse(value).expect("constant address");
        Self {
            graph: url("https://graph.microsoft.com/v1.0"),
            consent: url("https://login.microsoftonline.com/common/oauth2/v2.0/authorize"),
            token: url("https://login.microsoftonline.com/common/oauth2/v2.0/token"),
        }
    }
}

pub(crate) fn provider() -> CloudProvider {
    with_endpoints(Endpoints::default(), CLIENT_ID, FRAGMENT)
}

pub(crate) fn with_endpoints(
    endpoints: Endpoints,
    client_id: &str,
    fragment: usize,
) -> CloudProvider {
    let http = Http::default();
    CloudProvider::new(
        ID,
        Service {
            authorization: Authorization {
                consent: endpoints.consent.clone(),
                token: endpoints.token.clone(),
                scopes: &["User.Read", "Files.ReadWrite", "offline_access"],
                parameters: &[("response_mode", "query")],
                fixed_ports: false,
            },
            app: Some(OAuthApp {
                client_id: client_id.into(),
                redirect_uris: vec![REDIRECT.into()],
            }),
            storage: Box::new(OneDrive {
                http: http.clone(),
                graph: endpoints.graph,
                fragment,
            }),
            http,
        },
    )
}

struct OneDrive {
    http: Http,
    graph: Url,
    fragment: usize,
}

fn failure(answer: &Answer) -> CloudError {
    let body = answer.json().unwrap_or_default();
    let code = body["error"]["code"].as_str();
    let kind = match answer.status {
        401 => E::AuthorizationRequired,
        403 if code == Some("quotaLimitReached") => E::QuotaExceeded,
        403 => E::PermissionDenied,
        404 => E::NotFound,
        // Another item holds the name, or the item is not in the state of the eTag.
        409 | 412 => E::Conflict,
        410 => E::CursorExpired,
        423 | 429 | 500..=506 | 508..=599 => E::Unavailable,
        507 => E::QuotaExceeded,
        _ => E::InvalidRequest,
    };
    answer.failure(kind, code)
}

/// The address belongs to an upload session, which no longer exists.
fn session_failure(answer: &Answer) -> CloudError {
    match answer.status {
        404 | 410 => answer.failure(E::SessionExpired, None),
        _ => failure(answer),
    }
}

fn decode<T: DeserializeOwned>(answer: &Answer) -> CloudResult<T> {
    if !answer.success() {
        return Err(failure(answer));
    }
    serde_json::from_slice(&answer.body).map_err(|error| {
        let field = refused_field(&answer.body, &error).unwrap_or("json");
        answer.failure(E::InvalidResponse, Some(field))
    })
}

/// The last field name before the point where the body stopped being understood. File names
/// cannot be taken for one, because the service accepts neither quotes nor colons in them.
fn refused_field<'a>(body: &'a [u8], error: &serde_json::Error) -> Option<&'a str> {
    let line = body
        .split(|byte| *byte == b'\n')
        .nth(error.line().checked_sub(1)?)?;
    let read = std::str::from_utf8(line.get(..error.column().min(line.len()))?).ok()?;
    let before = &read[..read.rfind("\":")?];
    Some(&before[before.rfind('"')? + 1..])
}

/// An answer whose `field` has an unexpected form.
fn invalid(field: &str) -> CloudError {
    CloudError {
        reason: Some(field.into()),
        ..CloudError::new(E::InvalidResponse)
    }
}

impl OneDrive {
    fn url(&self, segments: &[&str]) -> Url {
        address(&address(&self.graph, &["me", "drive"]), segments)
    }

    fn fields(&self, segments: &[&str]) -> Url {
        let mut url = self.url(segments);
        url.query_pairs_mut().append_pair("$select", FIELDS);
        url
    }

    fn request(&self, method: Method, url: Url, token: &str) -> CloudResult<RequestBuilder> {
        self.http.authorized(method, url, token)
    }

    /// A page address given by the service. The token is only sent back to Graph.
    fn page(&self, value: &str) -> CloudResult<Url> {
        Url::parse(value)
            .ok()
            .filter(|url| {
                url.origin() == self.graph.origin() && url.path().starts_with(self.graph.path())
            })
            .ok_or_else(|| invalid("pageAddress"))
    }

    /// An address the service authorized by itself, for one transfer.
    fn transfer(&self, value: &str) -> CloudResult<Url> {
        Url::parse(value)
            .ok()
            .filter(|url| url.scheme() == "https" || url.origin() == self.graph.origin())
            .ok_or_else(|| invalid("transferAddress"))
    }

    async fn get<T: DeserializeOwned>(&self, token: &str, url: Url) -> CloudResult<T> {
        decode(
            &self
                .http
                .send(self.request(Method::GET, url, token)?)
                .await?,
        )
    }

    async fn submit(&self, request: RequestBuilder, body: Value) -> CloudResult<Answer> {
        self.http
            .send(
                request
                    .header(header::CONTENT_TYPE, "application/json")
                    .body(body.to_string()),
            )
            .await
    }
}

/// Path segments of a target followed by one of its resources.
fn target_segments(target: &Target, resource: &str) -> Vec<String> {
    let segments = match target {
        Target::Create { parent, name } => vec![format!("{}:", parent.id.0), format!("{name}:")],
        Target::Replace(item) => vec![item.id.0.clone()],
    };
    ["items".to_owned()]
        .into_iter()
        .chain(segments)
        .chain([resource.to_owned()])
        .collect()
}

fn conditional(request: RequestBuilder, item: &Item) -> CloudResult<RequestBuilder> {
    if item.tag.is_empty() {
        return Err(CloudError::new(E::InvalidRequest));
    }
    Ok(request.header(header::IF_MATCH, &item.tag))
}

impl Storage for OneDrive {
    fn names(&self) -> NameRules {
        NameRules::OneDrive
    }

    fn fragment(&self) -> usize {
        self.fragment
    }

    fn alters(&self, name: &str) -> bool {
        name.rsplit_once('.').is_some_and(|(_, extension)| {
            let extension = extension.to_ascii_lowercase();
            OFFICE
                .iter()
                .any(|family| extension.starts_with(family) && extension.len() <= 4)
        })
    }

    fn reserves_names(&self) -> bool {
        true
    }

    fn person<'a>(&'a self, token: &'a str) -> Call<'a, Person> {
        Box::pin(async move {
            let user: wire::User = self.get(token, address(&self.graph, &["me"])).await?;
            Ok(Person {
                subject: user.id,
                email: user.mail.or(user.user_principal_name),
                name: user.display_name,
            })
        })
    }

    fn root<'a>(&'a self, token: &'a str) -> Call<'a, Item> {
        Box::pin(async move {
            self.get::<DriveItem>(token, self.fields(&["root"]))
                .await?
                .item()
        })
    }

    fn item<'a>(&'a self, token: &'a str, id: &'a RemoteId) -> Call<'a, Item> {
        Box::pin(async move {
            let item: DriveItem = self.get(token, self.fields(&["items", &id.0])).await?;
            if item.is_deleted() {
                return Err(CloudError::new(E::NotFound));
            }
            item.item()
        })
    }

    fn child<'a>(
        &'a self,
        token: &'a str,
        parent: &'a Item,
        name: &'a str,
    ) -> Call<'a, Option<Item>> {
        Box::pin(async move {
            let url = self.fields(&["items", &format!("{}:", parent.id.0), name]);
            match self.get::<DriveItem>(token, url).await {
                Ok(item) => item.item().map(Some),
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
            if except_hidden {
                let mut url = self.fields(&["items", &folder.id.0, "children"]);
                loop {
                    let page: Page<DriveItem> = self.get(token, url).await?;
                    if !page.value.iter().all(DriveItem::is_hidden_folder) {
                        return Ok(true);
                    }
                    let Some(next) = page.next else {
                        return Ok(false);
                    };
                    url = self.page(&next)?;
                }
            }
            let mut url = self.url(&["items", &folder.id.0, "children"]);
            url.query_pairs_mut()
                .append_pair("$select", "id")
                .append_pair("$top", "1");
            let page: Page<Value> = self.get(token, url).await?;
            Ok(!page.value.is_empty() || page.next.is_some())
        })
    }

    fn folders<'a>(
        &'a self,
        token: &'a str,
        parent: &'a RemoteId,
        page: Option<String>,
    ) -> Call<'a, (Vec<Item>, Option<String>)> {
        Box::pin(async move {
            let url = match page {
                Some(page) => self.page(&page)?,
                None => self.fields(&["items", &parent.0, "children"]),
            };
            let page: Page<DriveItem> = self.get(token, url).await?;
            let folders = page
                .value
                .into_iter()
                .filter(DriveItem::is_folder)
                .map(DriveItem::item)
                .collect::<CloudResult<_>>()?;
            Ok((folders, page.next))
        })
    }

    fn changes<'a>(
        &'a self,
        token: &'a str,
        _: &'a Item,
        cursor: Option<&'a str>,
    ) -> Call<'a, ChangePage> {
        Box::pin(async move {
            let url = match cursor {
                Some(cursor) => self.page(cursor)?,
                None => self.fields(&["root", "delta"]),
            };
            let page: Page<DriveItem> = self.get(token, url).await?;
            let more = page.next.is_some();
            Ok(ChangePage {
                changes: page
                    .value
                    .into_iter()
                    .map(|item| {
                        if item.is_deleted() {
                            Ok(Change::Removed(item.id()))
                        } else {
                            item.item().map(Change::Present)
                        }
                    })
                    .collect::<CloudResult<_>>()?,
                cursor: page
                    .next
                    .or(page.delta)
                    .ok_or_else(|| invalid("deltaLink"))?,
                more,
            })
        })
    }

    /// The content is served by another address, authorized by itself.
    fn download<'a>(&'a self, token: &'a str, item: &'a Item, from: u64) -> Call<'a, ByteStream> {
        Box::pin(async move {
            let url = self.url(&["items", &item.id.0, "content"]);
            let first = self
                .http
                .download(self.request(Method::GET, url, token)?, from)
                .await?;
            let location = match first {
                Download::Content(stream) => return Ok(stream),
                Download::Other(answer, Some(location)) if answer.status == 302 => location,
                Download::Other(answer, _) => return Err(failure(&answer)),
            };
            let request = self
                .http
                .request(Method::GET, self.transfer(location.as_str())?)?;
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
            let url = self.url(&["items", &parent.id.0, "children"]);
            let body = json!({ "name": name, "folder": {}, CONFLICT: "fail" });
            let answer = self
                .submit(self.request(Method::POST, url, token)?, body)
                .await?;
            decode::<DriveItem>(&answer)?.item()
        })
    }

    fn start_upload<'a>(
        &'a self,
        token: &'a str,
        target: &'a Target,
        total: u64,
    ) -> Call<'a, String> {
        Box::pin(async move {
            if total <= self.fragment as u64 {
                return Ok(WHOLE.into());
            }
            let segments = target_segments(target, "createUploadSession");
            let url = self.url(&segments.iter().map(String::as_str).collect::<Vec<_>>());
            let request = self.request(Method::POST, url, token)?;
            let (request, item) = match target {
                Target::Create { .. } => (request, json!({ CONFLICT: "fail" })),
                Target::Replace(item) => {
                    (conditional(request, item)?, json!({ CONFLICT: "replace" }))
                }
            };
            let answer = self.submit(request, json!({ "item": item })).await?;
            let session: wire::UploadSession = decode(&answer)?;
            self.transfer(&session.upload_url)?;
            Ok(session.upload_url)
        })
    }

    fn upload_offset<'a>(&'a self, _: &'a str, session: &'a str, _: u64) -> Call<'a, u64> {
        Box::pin(async move {
            if session == WHOLE {
                return Ok(0);
            }
            let request = self.http.request(Method::GET, self.transfer(session)?)?;
            let answer = self.http.send(request).await?;
            if !answer.success() {
                return Err(session_failure(&answer));
            }
            decode::<UploadState>(&answer)?
                .offset()
                .ok_or_else(|| invalid("nextExpectedRanges"))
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
            if session == WHOLE {
                let segments = target_segments(target, "content");
                let mut url = self.url(&segments.iter().map(String::as_str).collect::<Vec<_>>());
                if matches!(target, Target::Create { .. }) {
                    url.query_pairs_mut().append_pair(CONFLICT, "fail");
                }
                let mut request = self
                    .request(Method::PUT, url, token)?
                    .header(header::CONTENT_TYPE, "application/octet-stream");
                if let Target::Replace(item) = target {
                    request = conditional(request, item)?;
                }
                let answer = self.http.upload(request, fragment.bytes).await?;
                return decode::<DriveItem>(&answer)?
                    .item()
                    .map(|item| Sent::Done(Box::new(item)));
            }
            let end = (fragment.offset + fragment.bytes.len() as u64)
                .checked_sub(1)
                .ok_or_else(|| CloudError::new(E::InvalidRequest))?;
            let request = self
                .http
                .request(Method::PUT, self.transfer(session)?)?
                .header(
                    header::CONTENT_RANGE,
                    format!("bytes {}-{end}/{}", fragment.offset, fragment.total),
                );
            let answer = self.http.upload(request, fragment.bytes).await?;
            match answer.status {
                202 => decode::<UploadState>(&answer)?
                    .offset()
                    .map(Sent::More)
                    .ok_or_else(|| invalid("nextExpectedRanges")),
                200 | 201 => decode::<DriveItem>(&answer)?
                    .item()
                    .map(|item| Sent::Done(Box::new(item))),
                _ => Err(session_failure(&answer)),
            }
        })
    }

    fn cancel_upload<'a>(&'a self, session: &'a str) -> Call<'a, ()> {
        Box::pin(async move {
            if session == WHOLE {
                return Ok(());
            }
            let request = self.http.request(Method::DELETE, self.transfer(session)?)?;
            let answer = self.http.send(request).await?;
            if answer.success() {
                Ok(())
            } else {
                Err(session_failure(&answer))
            }
        })
    }

    fn relocate<'a>(
        &'a self,
        token: &'a str,
        item: &'a Item,
        parent: &'a Item,
        name: &'a str,
    ) -> Call<'a, Item> {
        Box::pin(async move {
            let request = self.request(Method::PATCH, self.url(&["items", &item.id.0]), token)?;
            let mut body = json!({ "name": name });
            if item.parent.as_ref() != Some(&parent.id) {
                body["parentReference"] = json!({ "id": parent.id.0 });
            }
            decode::<DriveItem>(&self.submit(conditional(request, item)?, body).await?)?.item()
        })
    }

    /// Moves the item to the recycle bin. Permanent deletion is another request, which this
    /// client does not have.
    fn trash<'a>(&'a self, token: &'a str, item: &'a Item) -> Call<'a, ()> {
        Box::pin(async move {
            let request = self.request(Method::DELETE, self.url(&["items", &item.id.0]), token)?;
            let answer = self.http.send(conditional(request, item)?).await?;
            if answer.success() {
                Ok(())
            } else {
                Err(failure(&answer))
            }
        })
    }

    fn document_address<'a>(&'a self, token: &'a str, id: &'a RemoteId) -> Call<'a, String> {
        Box::pin(async move {
            let mut url = self.url(&["items", &id.0]);
            url.query_pairs_mut()
                .append_pair("$select", &format!("{FIELDS},webUrl"));
            let answer = self
                .http
                .send(self.request(Method::GET, url, token)?)
                .await?;
            decode::<DriveItem>(&answer)?.notebook_address()
        })
    }

    /// Available for personal accounts only.
    fn restore<'a>(&'a self, token: &'a str, item: &'a Item, parent: &'a Item) -> Call<'a, Item> {
        Box::pin(async move {
            let url = self.url(&["items", &item.id.0, "restore"]);
            let body = json!({ "parentReference": { "id": parent.id.0 }, "name": item.name });
            let answer = self
                .submit(self.request(Method::POST, url, token)?, body)
                .await?;
            decode::<DriveItem>(&answer)?.item()
        })
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_refused_answer_names_the_field_that_was_not_understood() {
        let reason = |body: &str| {
            let error = serde_json::from_str::<DriveItem>(body).err().unwrap();
            refused_field(body.as_bytes(), &error).map(str::to_owned)
        };
        assert_eq!(
            reason(r#"{"id":"1","name":"a.txt","size":"many","file":{}}"#).as_deref(),
            Some("size")
        );
        assert_eq!(reason(""), None);
        assert_eq!(reason("<html>"), None);
    }

    #[test]
    fn an_empty_file_has_a_digest_although_the_service_omits_it() {
        let digest = |size: u64| {
            let body = json!({ "id": "1", "name": "a", "size": size, "file": { "hashes": {} } });
            let item: DriveItem = serde_json::from_value(body).unwrap();
            item.item().unwrap().digest
        };
        let nothing = CONTENT_STRATEGY.digest(&[]);
        assert_eq!(digest(0), Some(nothing));
        assert_eq!(digest(1), None);
    }

    #[test]
    fn tokens_and_content_only_go_to_addresses_of_the_service() {
        let drive = OneDrive {
            http: Http::default(),
            graph: Endpoints::default().graph,
            fragment: FRAGMENT,
        };
        assert!(drive
            .page("https://graph.microsoft.com/v1.0/me/drive/root/delta?token=x")
            .is_ok());
        for other in [
            "https://example.com/v1.0/me/drive/root/delta",
            "http://graph.microsoft.com/v1.0/me",
            "https://graph.microsoft.com/beta/me",
            "not an address",
        ] {
            assert!(drive.page(other).is_err(), "{other}");
        }
        assert!(drive.transfer("https://content.example.com/part").is_ok());
        assert!(drive.transfer("http://content.example.com/part").is_err());
    }

    #[test]
    fn the_root_folder_has_the_name_of_the_service() {
        let root: DriveItem = serde_json::from_value(json!({
            "id": "A!1", "name": "root", "eTag": "e", "folder": {}, "root": {}
        }))
        .unwrap();
        assert_eq!(root.item().unwrap().name, NAME);
    }

    #[test]
    fn the_hash_of_a_file_is_read_as_the_service_writes_it() {
        let file = |hash: &str| -> CloudResult<Item> {
            let item: DriveItem = serde_json::from_value(json!({
                "id": "A!2", "name": "f", "eTag": "e", "size": 27,
                "file": { "hashes": { "quickXorHash": hash } }
            }))
            .unwrap();
            item.item()
        };
        // What a real account reported for this content.
        let hash = "4pVjqoFZYgcHoYGDFqGTa2KHMrQ=";
        let content = "criado na nuvem, versão 1\n";
        assert_eq!(
            file(hash).unwrap().digest,
            Some(CONTENT_STRATEGY.digest(content.as_bytes()))
        );
        for other in ["YRAz", "0000000000000000000000000000000000000000"] {
            assert_eq!(
                file(other).unwrap_err().reason.as_deref(),
                Some("quickXorHash")
            );
        }
    }

    #[test]
    fn names_are_encoded_inside_the_colon_syntax() {
        let folder: DriveItem = serde_json::from_value(json!({
            "id": "A!1", "name": "f", "eTag": "e", "folder": {}
        }))
        .unwrap();
        let target = Target::Create {
            parent: folder.item().unwrap(),
            name: "a#b %é.txt".into(),
        };
        let segments = target_segments(&target, "content");
        let url = address(
            &Endpoints::default().graph,
            &segments.iter().map(String::as_str).collect::<Vec<_>>(),
        );
        assert_eq!(
            url.path(),
            "/v1.0/items/A!1:/a%23b%20%25%C3%A9.txt:/content"
        );
    }
}
