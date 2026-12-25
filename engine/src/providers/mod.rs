//! Technical mappings of external service APIs.
//!
//! Each submodule exposes the operations of a single provider. The Engine reaches them
//! only through the `Provider` contract and the `Providers` registry.

pub(crate) mod bandwidth;
mod contract;
pub(crate) use contract::{OAuthSignIn, Provider, ProviderCapabilities, Providers};
pub(crate) mod cloud;
pub(crate) mod dropbox;
pub mod google;
pub(crate) mod onedrive;
#[cfg(test)]
pub(crate) mod stub;
pub(crate) mod time;

mod registry;
pub use registry::{list_providers, ConnectionMethod, FolderAddress, RegisteredProvider};

pub(crate) mod native;
pub use native::{reference_type as native_reference_type, NativeReferenceType};
mod digest;
pub(crate) use digest::{ContentDigest, ContentStrategy};
mod names;
pub(crate) use names::NameRules;

/// Whether a deleted folder comes back from the trash of the provider `id` as the same item.
/// Otherwise its return is a new folder in the same place, and the items recorded in the old
/// one return to the new one.
pub(crate) fn restores_folders(id: &crate::ProviderId) -> bool {
    id.0 != dropbox::ID
}

mod semantics;
pub(crate) use semantics::{
    kind, revision_order, supported_checksum, valid_checksum, valid_revision, RemoteKind,
};
