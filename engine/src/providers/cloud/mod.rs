//! Shared behavior of providers that keep one item per name and address content by tag.
//!
//! Dropbox and OneDrive differ in requests and wire formats, but offer the Engine the same
//! storage model: a change feed, a tag that identifies one state of an item, creation by
//! name and a recoverable trash. This module turns that model into the evidence and effects
//! the Engine requires. Each service implements only [`Storage`].
//!
//! Neither service numbers the revisions of an item. The [`Ledger`] supplies the increasing
//! revision, and retains what the Engine last knew about an item the service stopped
//! reporting after its deletion.
pub(crate) mod http;
mod ledger;
mod oauth;
pub(crate) mod observation;
mod provider;
pub(crate) use ledger::{Ledger, Seen, Superseded, Ticket};
pub(crate) use oauth::{oauth_app, Authorization, OAuthApp};
pub(crate) use provider::{CloudProvider, Ledgers, Service};

use super::NameRules;
use crate::models::{Checksum, DateTime, RemoteId};
use http::ByteStream;
use serde::{Deserialize, Serialize};
use std::{future::Future, pin::Pin};

/// MIME type of every folder, which neither service declares.
pub(crate) const FOLDER: &str = "application/vnd.drivesync.folder";
/// MIME type of documents without transferable content that the service's website opens.
/// Only Dropbox reports them, so `providers::native` attributes the type to it.
pub(crate) const DOCUMENT: &str = "application/vnd.drivesync.document";
/// MIME type of OneNote notebooks, which only OneDrive reports.
pub(crate) const NOTEBOOK: &str = "application/vnd.drivesync.notebook";
/// MIME type of other items without transferable content, such as symbolic links.
pub(crate) const UNSUPPORTED: &str = "application/vnd.drivesync.unsupported";
/// MIME type of every file. The declared type depends on the name, so it is not evidence.
pub(crate) const FILE: &str = "application/octet-stream";

/// The kind of the MIME types defined here; None for any other type.
pub(crate) fn kind(mime: &str) -> Option<super::RemoteKind> {
    match mime {
        FOLDER => Some(super::RemoteKind::Directory),
        DOCUMENT | NOTEBOOK => Some(super::RemoteKind::NativeDocument),
        UNSUPPORTED => Some(super::RemoteKind::Unsupported),
        _ => None,
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum ItemKind {
    File,
    Folder,
    Document,
    Notebook,
    Unsupported,
}

/// One item as the service last reported it.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct Item {
    pub id: RemoteId,
    pub name: String,
    /// None for the root folder, and in a feed that identifies parents only by path.
    pub parent: Option<RemoteId>,
    pub kind: ItemKind,
    pub size: Option<u64>,
    pub digest: Option<Checksum>,
    /// Identifies this state of the item in conditional requests. Empty when the service
    /// offers none, as for Dropbox folders.
    pub tag: String,
    pub modified: Option<DateTime>,
    /// Normalized path, for a service that addresses names by path. Empty for its root.
    pub path: Option<String>,
    /// Items the service counts inside a folder. Not part of the folder's state.
    pub children: Option<u64>,
    pub read_only: bool,
}

impl Item {
    /// Whether both describe the same name, place and content.
    pub(crate) fn same_state(&self, other: &Self) -> bool {
        self.id == other.id
            && self.name == other.name
            && self.parent == other.parent
            && self.kind == other.kind
            && self.size == other.size
            && self.digest == other.digest
            // The tag of a folder also changes with its children, and a notebook is one.
            && (matches!(self.kind, ItemKind::Folder | ItemKind::Notebook)
                || self.tag == other.tag)
    }
}

/// One entry of a change feed, in feed order.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Change {
    Present(Item),
    Removed(RemoteId),
    /// Whatever the path held is gone, including everything below it.
    RemovedPath(String),
}

#[derive(Debug)]
pub(crate) struct ChangePage {
    pub changes: Vec<Change>,
    pub cursor: String,
    /// Whether more entries are available now from `cursor`.
    pub more: bool,
}

/// Destination of an upload, and the state it may replace.
#[derive(Debug, Clone)]
pub(crate) enum Target {
    /// A new file, refused while the name is taken.
    Create { parent: Item, name: String },
    /// New content for exactly this state of the file.
    Replace(Item),
}

/// One contiguous part of an upload.
pub(crate) struct Fragment {
    pub offset: u64,
    pub bytes: Vec<u8>,
    pub total: u64,
}

impl Fragment {
    pub(crate) fn last(&self) -> bool {
        self.offset + self.bytes.len() as u64 == self.total
    }
}

pub(crate) enum Sent {
    /// Every byte before this offset is stored by the session.
    More(u64),
    Done(Box<Item>),
}

/// The person who owns the storage.
pub(crate) struct Person {
    pub subject: String,
    pub email: Option<String>,
    pub name: Option<String>,
}

/// Failure categories the shared behavior distinguishes.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum CloudErrorKind {
    AuthorizationRequired,
    PermissionDenied,
    NotFound,
    /// The name is taken, or the item is no longer in the state named by its tag.
    Conflict,
    CursorExpired,
    SessionExpired,
    InvalidRequest,
    Unsupported,
    QuotaExceeded,
    /// Network failure, rate limit or service error. Except for a rate limit, the request may
    /// have been applied.
    Unavailable,
    InvalidResponse,
}

/// Sanitized failure of one request. Never holds credentials, bodies or service messages.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CloudError {
    pub kind: CloudErrorKind,
    pub status: Option<u16>,
    /// Service error code, kept only when it is a plain identifier.
    pub reason: Option<String>,
    pub retry_after_seconds: Option<u64>,
}

pub(crate) type CloudResult<T> = Result<T, CloudError>;

impl CloudError {
    pub(crate) fn new(kind: CloudErrorKind) -> Self {
        Self {
            kind,
            status: None,
            reason: None,
            retry_after_seconds: None,
        }
    }

    pub(crate) fn retryable(&self) -> bool {
        self.kind == CloudErrorKind::Unavailable
    }

    /// Whether the service refused the request, so it had no effect.
    pub(crate) fn refused(&self) -> bool {
        self.status == Some(429)
            || self.reason.as_deref() == Some("too_many_write_operations")
            || !matches!(
                self.kind,
                CloudErrorKind::Unavailable | CloudErrorKind::InvalidResponse
            )
    }
}

pub(crate) type Call<'a, T> = Pin<Box<dyn Future<Output = CloudResult<T>> + Send + 'a>>;

/// The requests of one storage service, authorized by `token`.
///
/// Implementations send one request per call unless the service needs more to answer it.
/// They only repeat a request the service was too busy to take, and report a lost answer as
/// [`CloudErrorKind::Unavailable`].
pub(crate) trait Storage: Send + Sync {
    fn names(&self) -> NameRules;
    /// Bytes sent by every upload request except the last one of a file.
    fn fragment(&self) -> usize;
    /// Whether the service may change the content of a file with this name when it arrives.
    fn alters(&self, _name: &str) -> bool {
        false
    }

    /// Whether an upload session takes the name of a new file at once, with an empty file that
    /// stays when the upload is interrupted.
    fn reserves_names(&self) -> bool {
        false
    }

    fn person<'a>(&'a self, token: &'a str) -> Call<'a, Person>;
    fn root<'a>(&'a self, token: &'a str) -> Call<'a, Item>;
    /// The current state of an item. A deleted item is `NotFound`.
    fn item<'a>(&'a self, token: &'a str, id: &'a RemoteId) -> Call<'a, Item>;
    /// The item that occupies `name` in `parent`, compared like the service does.
    fn child<'a>(
        &'a self,
        token: &'a str,
        parent: &'a Item,
        name: &'a str,
    ) -> Call<'a, Option<Item>>;
    /// Whether something is inside `folder`, hidden folders aside if `except_hidden`.
    fn has_children<'a>(
        &'a self,
        token: &'a str,
        folder: &'a Item,
        except_hidden: bool,
    ) -> Call<'a, bool>;
    /// One page of the folders inside `parent`, and the token of the next page.
    fn folders<'a>(
        &'a self,
        token: &'a str,
        parent: &'a RemoteId,
        page: Option<String>,
    ) -> Call<'a, (Vec<Item>, Option<String>)>;
    /// One page of the feed that covers `scope`. Without a cursor, the feed first reports
    /// every current item. The feed may also cover items outside the scope.
    fn changes<'a>(
        &'a self,
        token: &'a str,
        scope: &'a Item,
        cursor: Option<&'a str>,
    ) -> Call<'a, ChangePage>;

    /// Content of `item` from the offset `from`. A service may answer from the beginning
    /// instead; [`ByteStream::start`] tells where the answer begins.
    fn download<'a>(&'a self, token: &'a str, item: &'a Item, from: u64) -> Call<'a, ByteStream>;
    fn create_folder<'a>(
        &'a self,
        token: &'a str,
        parent: &'a Item,
        name: &'a str,
    ) -> Call<'a, Item>;
    /// Opens an upload session and returns the reference that resumes it.
    fn start_upload<'a>(
        &'a self,
        token: &'a str,
        target: &'a Target,
        total: u64,
    ) -> Call<'a, String>;
    /// The offset the session expects next. `confirmed` is the last one it acknowledged.
    fn upload_offset<'a>(
        &'a self,
        token: &'a str,
        session: &'a str,
        confirmed: u64,
    ) -> Call<'a, u64>;
    /// Sends one part. The last part publishes the file at `target`.
    fn send<'a>(
        &'a self,
        token: &'a str,
        session: &'a str,
        target: &'a Target,
        fragment: Fragment,
    ) -> Call<'a, Sent>;
    /// Gives up a session whose upload was refused, with the name it may have taken.
    fn cancel_upload<'a>(&'a self, _session: &'a str) -> Call<'a, ()> {
        Box::pin(async { Ok(()) })
    }
    /// Renames and moves an item in one request.
    fn relocate<'a>(
        &'a self,
        token: &'a str,
        item: &'a Item,
        parent: &'a Item,
        name: &'a str,
    ) -> Call<'a, Item>;
    /// Moves an item to the recoverable trash of the service.
    fn trash<'a>(&'a self, token: &'a str, item: &'a Item) -> Call<'a, ()>;
    /// Returns a trashed item, in its last known state, to its name in `parent`. Only a folder
    /// of a service that does not restore folders comes back with another identity.
    fn restore<'a>(&'a self, token: &'a str, item: &'a Item, parent: &'a Item) -> Call<'a, Item>;
    /// The current web address of a document, for a service that reports documents.
    fn document_address<'a>(&'a self, _: &'a str, _: &'a RemoteId) -> Call<'a, String> {
        Box::pin(async { Err(CloudError::new(CloudErrorKind::Unsupported)) })
    }
}
