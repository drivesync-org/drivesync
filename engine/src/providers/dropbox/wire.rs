//! Response bodies of the Dropbox API.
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
pub(super) struct Account {
    pub account_id: String,
    pub email: String,
    #[serde(default)]
    pub email_verified: bool,
    pub name: Name,
}

#[derive(Deserialize)]
pub(super) struct Name {
    pub display_name: String,
}

#[derive(Deserialize)]
pub(super) struct Session {
    pub session_id: String,
}

#[derive(Deserialize)]
pub(super) struct ListFolder {
    pub entries: Vec<Entry>,
    pub cursor: String,
    pub has_more: bool,
}

#[derive(Deserialize)]
pub(super) struct Metadata {
    pub metadata: Entry,
}

#[derive(Deserialize)]
pub(super) struct Revisions {
    pub entries: Vec<Entry>,
}

#[derive(Deserialize, Default)]
struct Sharing {
    #[serde(default)]
    read_only: bool,
    #[serde(default)]
    traverse_only: bool,
    #[serde(default)]
    no_access: bool,
}

/// A file, a folder or, only in listings, a deleted path.
#[derive(Deserialize)]
pub(super) struct Entry {
    #[serde(rename = ".tag", default)]
    tag: String,
    #[serde(default)]
    id: String,
    #[serde(default)]
    name: String,
    path_lower: Option<String>,
    path_display: Option<String>,
    preview_url: Option<String>,
    #[serde(default)]
    rev: String,
    size: Option<u64>,
    content_hash: Option<String>,
    server_modified: Option<String>,
    is_downloadable: Option<bool>,
    symlink_info: Option<Value>,
    sharing_info: Option<Sharing>,
}

fn invalid() -> CloudError {
    CloudError::new(CloudErrorKind::InvalidResponse)
}

impl Entry {
    pub(super) fn is_folder(&self) -> bool {
        self.tag == "folder"
    }

    pub(super) fn is_hidden_folder(&self) -> bool {
        self.is_folder() && crate::hidden::hidden_name(self.name.as_ref())
    }

    /// The path of a deleted entry, which has no identity.
    pub(super) fn deleted(&self) -> Option<String> {
        self.path_lower.clone().filter(|_| self.tag == "deleted")
    }

    /// The item without its parent. An entry outside every mounted folder has no path, and
    /// therefore no place the Engine could describe.
    pub(super) fn item(self) -> CloudResult<Item> {
        match self.tag.as_str() {
            "file" => self.file(),
            "folder" => self.folder(),
            _ => Err(invalid()),
        }
    }

    pub(super) fn folder(self) -> CloudResult<Item> {
        self.normalize(ItemKind::Folder)
    }

    pub(super) fn file(self) -> CloudResult<Item> {
        // Neither symbolic links nor documents, such as Paper, have bytes to compare.
        let kind = if self.symlink_info.is_some() {
            ItemKind::Unsupported
        } else if self.is_downloadable == Some(false)
            || super::documents::opens_in_website(&self.name)
        {
            ItemKind::Document
        } else {
            ItemKind::File
        };
        self.normalize(kind)
    }

    /// The file just sent. Even when it became a document, the digest of what arrived is kept,
    /// to compare with the file on the computer.
    pub(super) fn sent(self) -> CloudResult<Item> {
        let digest = self.content_hash.clone();
        let item = self.file()?;
        Ok(Item {
            digest: digest
                .map(|hash| super::CONTENT_STRATEGY.checksum(&hash).ok_or_else(invalid))
                .transpose()?,
            ..item
        })
    }

    /// The address that opens this document in the website. The service may leave out its own,
    /// and then the document is shown from its folder.
    pub(super) fn document_address(self) -> CloudResult<String> {
        let preview = self
            .preview_url
            .clone()
            .filter(|url| super::documents::in_website(url));
        let path = self.path_display.clone();
        if self.item()?.kind != ItemKind::Document {
            return Err(CloudError::new(CloudErrorKind::InvalidRequest));
        }
        preview
            .or_else(|| super::documents::address(&path?))
            .ok_or_else(invalid)
    }

    fn normalize(self, kind: ItemKind) -> CloudResult<Item> {
        let sharing = self.sharing_info.unwrap_or_default();
        let file = kind == ItemKind::File;
        if self.id.is_empty()
            || self.name.is_empty()
            || (file && (self.rev.is_empty() || self.size.is_none()))
        {
            return Err(invalid());
        }
        Ok(Item {
            id: RemoteId(self.id),
            name: self.name,
            parent: None,
            kind,
            size: self.size.filter(|_| file),
            digest: self
                .content_hash
                .filter(|_| file)
                .map(|hash| super::CONTENT_STRATEGY.checksum(&hash).ok_or_else(invalid))
                .transpose()?,
            tag: self.rev,
            modified: self.server_modified.as_deref().and_then(timestamp),
            path: Some(self.path_lower.ok_or_else(invalid)?),
            children: None,
            read_only: sharing.read_only || sharing.traverse_only || sharing.no_access,
        })
    }
}

/// The offset a session expects, from the error that refused another one.
pub(super) fn correct_offset(error: &Value) -> Option<u64> {
    error["correct_offset"]
        .as_u64()
        .or_else(|| error["lookup_failed"]["correct_offset"].as_u64())
        .filter(|_| {
            error[".tag"] == "incorrect_offset"
                || error["lookup_failed"][".tag"] == "incorrect_offset"
        })
}
