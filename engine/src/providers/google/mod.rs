//! Google Drive v3, desktop OAuth, OpenID Connect and Google-specific Engine adapters.
//!
//! The public client maps individual protocol operations. Private observation and browsing
//! adapters consume that client. Accounts and Operations compile the access and execution
//! sources in this directory within their respective privacy boundaries.
//! Permanent deletion is disabled locally. Network operations use bounded async HTTP on Tokio.

mod client;
pub use client::*;

mod documents;
pub use documents::{GoogleDocumentExport, GoogleDocumentRepresentations};

pub(crate) mod folders;
pub(crate) mod observation;
mod provider;
#[cfg(test)]
pub(crate) use provider::oauth_client;
pub(crate) use provider::{
    catalog as provider_catalog, oauth_config, tokens, GoogleProvider, CONTENT_STRATEGY, ID,
};
pub(crate) mod semantics;
pub(crate) mod workspace;
