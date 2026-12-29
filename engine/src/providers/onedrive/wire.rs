//! Response bodies of Microsoft Graph.
use super::invalid;
use crate::{
    models::{Checksum, RemoteId},
    providers::{
        cloud::{CloudError, CloudErrorKind, CloudResult, Item, ItemKind},
        digest::hex,
        time::timestamp,
    },
};
use base64::{engine::general_purpose::STANDARD, Engine as _};
use serde::Deserialize;
use serde_json::Value;

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct User {
    pub id: String,
    pub display_name: Option<String>,
    pub mail: Option<String>,
    pub user_principal_name: Option<String>,
}

#[derive(Deserialize)]
pub(super) struct Page<T> {
    pub value: Vec<T>,
    #[serde(rename = "@odata.nextLink")]
    pub next: Option<String>,
    #[serde(rename = "@odata.deltaLink")]
    pub delta: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct UploadSession {
    pub upload_url: String,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct UploadState {
    next_expected_ranges: Vec<String>,
}

impl UploadState {
    /// The first byte still missing. Fragments are sent in order, so nothing follows it.
    pub(super) fn offset(&self) -> Option<u64> {
        self.next_expected_ranges
            .first()?
            .split('-')
            .next()?
            .parse()
            .ok()
    }
}

#[derive(Deserialize, Default)]
struct Parent {
    id: Option<String>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct Hashes {
    quick_xor_hash: Option<String>,
}

#[derive(Deserialize, Default)]
#[serde(rename_all = "camelCase")]
struct Folder {
    child_count: Option<i64>,
}

#[derive(Deserialize, Default)]
struct File {
    #[serde(default)]
    hashes: Hashes,
}

#[derive(Deserialize)]
struct Package {
    #[serde(rename = "type")]
    kind: Option<String>,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct DriveItem {
    id: String,
    name: Option<String>,
    e_tag: Option<String>,
    /// The service recounts folders later, and one that lost files can have a negative size.
    size: Option<i64>,
    file: Option<File>,
    folder: Option<Folder>,
    package: Option<Package>,
    remote_item: Option<Value>,
    root: Option<Value>,
    deleted: Option<Value>,
    parent_reference: Option<Parent>,
    last_modified_date_time: Option<String>,
    web_url: Option<String>,
}

/// The service writes the hash in Base64, and the Engine stores every digest in hexadecimal.
fn checksum(hash: &str) -> CloudResult<Checksum> {
    STANDARD
        .decode(hash)
        .ok()
        .and_then(|bytes| super::CONTENT_STRATEGY.checksum(&hex(&bytes)))
        .ok_or_else(|| invalid("quickXorHash"))
}

impl DriveItem {
    pub(super) fn id(&self) -> RemoteId {
        RemoteId(self.id.clone())
    }

    pub(super) fn is_deleted(&self) -> bool {
        self.deleted.is_some()
    }

    pub(super) fn is_hidden_folder(&self) -> bool {
        let name = self.name.as_deref();
        self.is_folder() && name.is_some_and(|name| crate::hidden::hidden_name(name.as_ref()))
    }

    pub(super) fn is_folder(&self) -> bool {
        self.folder.is_some() && self.package.is_none() && self.remote_item.is_none()
    }

    fn is_notebook(&self) -> bool {
        self.remote_item.is_none()
            && self
                .package
                .as_ref()
                .and_then(|package| package.kind.as_deref())
                .is_some_and(|kind| kind.eq_ignore_ascii_case("oneNote"))
    }

    pub(super) fn notebook_address(self) -> CloudResult<String> {
        if !self.is_notebook() {
            return Err(CloudError::new(CloudErrorKind::InvalidRequest));
        }
        Ok(super::notebooks::address(&self.id(), self.web_url))
    }

    pub(super) fn item(self) -> CloudResult<Item> {
        // Other packages have no content, and items shared by others live in another drive.
        let kind = if self.is_folder() || self.root.is_some() {
            ItemKind::Folder
        } else if self.is_notebook() {
            ItemKind::Notebook
        } else if self.file.is_some() && self.package.is_none() && self.remote_item.is_none() {
            ItemKind::File
        } else {
            ItemKind::Unsupported
        };
        let file = kind == ItemKind::File;
        if self.id.is_empty() {
            return Err(invalid("id"));
        }
        let size = self.size.and_then(|size| u64::try_from(size).ok());
        if file && size.is_none() {
            return Err(invalid("size"));
        }
        Ok(Item {
            id: RemoteId(self.id),
            name: match self.root {
                Some(_) => super::NAME.into(),
                None => self
                    .name
                    .filter(|name| !name.is_empty())
                    .ok_or_else(|| invalid("name"))?,
            },
            parent: match self.root {
                Some(_) => None,
                None => self
                    .parent_reference
                    .and_then(|parent| parent.id)
                    .map(RemoteId),
            },
            kind,
            size: size.filter(|_| file),
            // The service computes the hash after an upload and may omit it at first. It is
            // known without the service for a file that has nothing.
            digest: match self.file.filter(|_| file) {
                Some(file) => match file.hashes.quick_xor_hash {
                    Some(hash) => Some(checksum(&hash)?),
                    None if size == Some(0) => Some(super::CONTENT_STRATEGY.digest(&[])),
                    None => None,
                },
                None => None,
            },
            tag: self.e_tag.unwrap_or_default(),
            modified: self.last_modified_date_time.as_deref().and_then(timestamp),
            path: None,
            children: self
                .folder
                .filter(|_| kind == ItemKind::Folder)
                .and_then(|folder| u64::try_from(folder.child_count?).ok()),
            read_only: false,
        })
    }
}
