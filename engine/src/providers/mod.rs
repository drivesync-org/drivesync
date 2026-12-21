//! Technical mappings of external service APIs.
//!
//! Each submodule exposes the operations of a single provider. The Engine reaches them
//! only through the [`Provider`] contract and the [`Providers`] registry.

mod contract;
pub(crate) use contract::{OAuthSignIn, Provider, ProviderCapabilities, Providers};
pub mod google;
#[cfg(test)]
pub(crate) mod stub;

mod registry;
pub use registry::{list_providers, ConnectionMethod, RegisteredProvider};

pub(crate) mod native;
pub use native::{reference_type as native_reference_type, NativeReferenceType};
mod semantics;
pub(crate) use semantics::{
    kind, revision_order, supported_checksum, valid_checksum, valid_digest, valid_revision,
    ContentDigest, RemoteKind,
};

/// Local content digest of a provider, selected once when opening a scanner for an
/// admitted synchronization root.
#[derive(Clone, Copy)]
pub(crate) enum ContentStrategy {
    Sha256,
}

impl ContentStrategy {
    /// The digest comparable with the content digests of the provider `id`; None for an
    /// unregistered provider.
    pub(crate) fn for_provider(id: &crate::ProviderId) -> Option<Self> {
        match id.0.as_str() {
            google::ID => Some(google::CONTENT_STRATEGY),
            _ => None,
        }
    }

    pub(crate) fn start(self) -> ContentDigest {
        match self {
            Self::Sha256 => ContentDigest::start(),
        }
    }
}
