//! Response bodies of Microsoft Graph.
use crate::{
    models::RemoteId,
    providers::{
        cloud::{CloudError, CloudErrorKind, CloudResult, Item, ItemKind},
        time::timestamp,
    },
};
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
    child_count: Option<u64>,
}

#[derive(Deserialize, Default)]
struct File {
    #[serde(default)]
    hashes: Hashes,
}

#[derive(Deserialize)]
#[serde(rename_all = "camelCase")]
pub(super) struct DriveItem {
    id: String,
    name: Option<String>,
    e_tag: Option<String>,
    size: Option<u64>,
    file: Option<File>,
    folder: Option<Folder>,
    package: Option<Value>,
    remote_item: Option<Value>,
    root: Option<Value>,
    deleted: Option<Value>,
    parent_reference: Option<Parent>,
    last_modified_date_time: Option<String>,
}

impl DriveItem {
    pub(super) fn id(&self) -> RemoteId {
        RemoteId(self.id.clone())
    }

    pub(super) fn is_deleted(&self) -> bool {
        self.deleted.is_some()
    }

    pub(super) fn is_folder(&self) -> bool {
        self.folder.is_some() && self.package.is_none() && self.remote_item.is_none()
    }

    pub(super) fn item(self) -> CloudResult<Item> {
        let invalid = || CloudError::new(CloudErrorKind::InvalidResponse);
        // OneNote notebooks are packages, and items shared by others live in another drive.
        let kind = if self.is_folder() || self.root.is_some() {
            ItemKind::Folder
        } else if self.file.is_some() && self.package.is_none() && self.remote_item.is_none() {
            ItemKind::File
        } else {
            ItemKind::Unsupported
        };
        let file = kind == ItemKind::File;
        if self.id.is_empty() || (file && self.size.is_none()) {
            return Err(invalid());
        }
        Ok(Item {
            id: RemoteId(self.id),
            name: match self.root {
                Some(_) => super::NAME.into(),
                None => self
                    .name
                    .filter(|name| !name.is_empty())
                    .ok_or_else(invalid)?,
            },
            parent: match self.root {
                Some(_) => None,
                None => self
                    .parent_reference
                    .and_then(|parent| parent.id)
                    .map(RemoteId),
            },
            kind,
            size: self.size.filter(|_| file),
            // The service computes the hash after an upload and may omit it at first.
            digest: self
                .file
                .filter(|_| file)
                .and_then(|file| file.hashes.quick_xor_hash)
                .map(|hash| super::CONTENT_STRATEGY.checksum(&hash).ok_or_else(invalid))
                .transpose()?,
            tag: self.e_tag.unwrap_or_default(),
            modified: self.last_modified_date_time.as_deref().and_then(timestamp),
            path: None,
            children: self.folder.and_then(|folder| folder.child_count),
            read_only: false,
        })
    }
}
