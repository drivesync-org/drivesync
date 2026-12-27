//! Native documents: items that exist only in a provider's own editor. They are projected
//! locally as inert references that open the document in that editor, never as content.
use crate::{
    models::{FileIdentity, ProviderId, RemoteId},
    placeholder::{ContentSource, Placeholder, PlaceholderIdentity},
};

/// Local reference file of one native document type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NativeReferenceType {
    /// DriveSync-owned extension of the reference.
    pub extension: &'static str,
    /// Shared MIME type registered for that extension.
    pub local_mime: &'static str,
    /// Icon name of the reference file.
    pub icon: &'static str,
}

/// The provider that defines `mime` as a native document, with its reference type.
fn claim(mime: &str) -> Option<(&'static str, NativeReferenceType)> {
    if mime == super::cloud::DOCUMENT {
        return Some((super::dropbox::ID, super::dropbox::documents::REFERENCE));
    }
    if mime == super::cloud::NOTEBOOK {
        return Some((super::onedrive::ID, super::onedrive::notebooks::REFERENCE));
    }
    super::google::workspace::reference_type(mime).map(|kind| (super::google::ID, kind))
}

/// The local reference type of a native document MIME type, if any provider defines one.
pub fn reference_type(mime: &str) -> Option<NativeReferenceType> {
    claim(mime).map(|(_, kind)| kind)
}

/// Local name of the reference of the native document `name`.
pub(crate) fn link_name(name: &str, mime: &str) -> Option<String> {
    if mime == super::cloud::DOCUMENT {
        return Some(super::dropbox::documents::link_name(name));
    }
    Some(format!("{name}.{}", reference_type(mime)?.extension))
}

/// Undo exactly the managed suffix; logical extensions remain the user's choice.
pub(crate) fn logical_name(name: &str, mime: &str) -> Option<String> {
    let name = if mime == super::cloud::DOCUMENT {
        super::dropbox::documents::logical_name(name)?
    } else {
        name.strip_suffix(&format!(".{}", reference_type(mime)?.extension))?
            .to_owned()
    };
    crate::projections::valid_name(&name).then_some(name)
}

/// The inert reference descriptor expected for a native document of the given identity.
pub(crate) fn reference(identity: &FileIdentity, mime: &str) -> Option<Placeholder> {
    let (provider, _) = claim(mime)?;
    Placeholder::new(
        PlaceholderIdentity {
            account_id: identity.account_id.clone(),
            provider_id: ProviderId(provider.into()),
            sync_root_id: identity.sync_root_id.clone(),
            item_id: identity.item_id.clone()?,
            remote_id: identity.remote_id.clone()?,
        },
        ContentSource::OpenRemote {
            mime_type: mime.into(),
        },
    )
    .ok()
}

/// Where a native document opens.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) enum Destination {
    /// The official address, built from fixed origins only.
    Address(String),
    /// The provider must be asked for the current address of this document.
    Lookup(RemoteId),
}

/// Where a native document of `provider` opens; None when `provider` does not define `mime`
/// or the identity is unsafe.
pub(crate) fn destination(provider: &ProviderId, id: &RemoteId, mime: &str) -> Option<Destination> {
    match claim(mime)?.0 {
        owner if provider.0 != owner => None,
        super::google::ID => super::google::workspace::open_url(id, mime).map(Destination::Address),
        super::dropbox::ID if super::dropbox::documents::valid_id(id) => {
            Some(Destination::Lookup(id.clone()))
        }
        super::onedrive::ID if super::onedrive::notebooks::valid_id(id) => {
            Some(Destination::Lookup(id.clone()))
        }
        _ => None,
    }
}
