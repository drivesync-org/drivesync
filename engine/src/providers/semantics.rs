//! Provider-neutral interpretation of remote evidence used by Engine decisions.
//!
//! The Engine never reads provider metadata conventions directly. Each provider claims the
//! MIME types it defines; any type that no provider claims is ordinary file content.
use super::ContentStrategy;
use crate::models::Checksum;

/// What a remote item is, independently of the provider that reported it.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum RemoteKind {
    /// Ordinary file content that can be transferred byte for byte.
    Binary,
    Directory,
    /// A document that exists only in the provider's own editor, without byte content.
    NativeDocument,
    /// A provider pointer to another remote item.
    RemoteShortcut,
    /// A provider type the Engine does not synchronize.
    Unsupported,
}

/// The kind of an item from its provider MIME type.
pub(crate) fn kind(mime: &str) -> RemoteKind {
    super::google::semantics::kind(mime)
        .or_else(|| super::cloud::kind(mime))
        .unwrap_or(RemoteKind::Binary)
}

/// Orders two revisions of the same item.
///
/// A provider revision is a positive number that increases with every change of the item.
/// Providers without such a number must supply one that keeps this order.
pub(crate) fn revision_order(current: u64, baseline: u64) -> std::cmp::Ordering {
    current.cmp(&baseline)
}

/// Whether a reported revision can be compared; zero means no revision.
pub(crate) fn valid_revision(version: u64) -> bool {
    version > 0
}

/// Whether `hash` uses an algorithm the Engine can compute for a local replica, so that a
/// remote and a local digest of the same content compare equal.
pub(crate) fn supported_checksum(hash: &Checksum) -> bool {
    ContentStrategy::of(hash).is_some()
}

/// Whether `checksum` is a supported and well-formed digest.
pub(crate) fn valid_checksum(checksum: &Checksum) -> bool {
    ContentStrategy::of(checksum).is_some_and(|strategy| strategy.valid(&checksum.value))
}
