//! Google Drive metadata conventions, interpreted for provider-neutral evidence.
use super::GoogleFileCapabilities;
use crate::models::{Evidence, RemoteCapabilities};
use crate::providers::RemoteKind;

/// Missing capability flags are uncollected evidence, not explicit denials.
pub(crate) fn capabilities(value: Option<&GoogleFileCapabilities>) -> Evidence<RemoteCapabilities> {
    let Some(c) = value else {
        return Evidence::NotCollected;
    };
    let flag = |value: Option<bool>| value.map(Evidence::Known).unwrap_or(Evidence::NotCollected);
    Evidence::Known(RemoteCapabilities {
        can_download: flag(c.can_download),
        can_modify_content: flag(c.can_edit),
        can_rename: flag(c.can_rename),
        can_move: flag(c.can_move_item_within_drive),
        can_trash: flag(c.can_trash),
    })
}

/// The kind of the Google-defined MIME types; None for any other type.
pub(crate) fn kind(mime: &str) -> Option<RemoteKind> {
    Some(match mime {
        "application/vnd.google-apps.folder" => RemoteKind::Directory,
        "application/vnd.google-apps.shortcut" => RemoteKind::RemoteShortcut,
        "application/vnd.google-apps.document"
        | "application/vnd.google-apps.spreadsheet"
        | "application/vnd.google-apps.presentation"
        | "application/vnd.google-apps.drawing"
        | "application/vnd.google-apps.form" => RemoteKind::NativeDocument,
        m if m.starts_with("application/vnd.google-apps.") => RemoteKind::Unsupported,
        _ => return None,
    })
}
