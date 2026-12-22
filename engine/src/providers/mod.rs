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
pub use registry::{list_providers, preview_providers, ConnectionMethod, RegisteredProvider};

pub(crate) mod native;
pub use native::{reference_type as native_reference_type, NativeReferenceType};
mod digest;
pub(crate) use digest::ContentStrategy;
mod names;
pub(crate) use names::NameRules;
mod semantics;
pub(crate) use semantics::{
    kind, revision_order, supported_checksum, valid_checksum, valid_revision, RemoteKind,
};
