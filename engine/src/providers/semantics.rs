//! Provider-neutral interpretation of remote evidence used by Engine decisions.
//!
//! The Engine never reads provider metadata conventions directly. Each provider claims the
//! MIME types it defines; any type that no provider claims is ordinary file content.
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
    super::google::semantics::kind(mime).unwrap_or(RemoteKind::Binary)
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

/// Digest algorithm the Engine computes for local replicas.
const SHA256: &str = "sha256";

/// Whether `hash` uses an algorithm the Engine can compute for a local replica, so that a
/// remote and a local digest of the same content compare equal.
pub(crate) fn supported_checksum(hash: &Checksum) -> bool {
    hash.algorithm == SHA256
}

/// Whether `value` is a well-formed SHA-256 digest in lowercase or uppercase hexadecimal.
pub(crate) fn valid_digest(value: &str) -> bool {
    value.len() == 64 && value.bytes().all(|byte| byte.is_ascii_hexdigit())
}

/// Whether `checksum` is a supported and well-formed digest.
pub(crate) fn valid_checksum(checksum: &Checksum) -> bool {
    supported_checksum(checksum) && valid_digest(&checksum.value)
}

/// Streaming digest of a local replica, comparable with the provider's content digest.
pub(crate) struct ContentDigest(sha2::Sha256);

impl ContentDigest {
    pub(crate) fn start() -> Self {
        use sha2::Digest;
        Self(sha2::Sha256::new())
    }

    pub(crate) fn update(&mut self, bytes: &[u8]) {
        use sha2::Digest;
        self.0.update(bytes);
    }

    pub(crate) fn finish(self) -> Checksum {
        use sha2::Digest;
        Checksum {
            algorithm: SHA256.into(),
            value: format!("{:x}", self.0.finalize()),
        }
    }
}
