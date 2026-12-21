//! Native documents: items that exist only in a provider's own editor. They are projected
//! locally as inert references that open the document in that editor, never as content.
use crate::{
    models::{FileIdentity, ProviderId, RemoteId},
    placeholder::{ContentSource, Placeholder, PlaceholderIdentity},
};

/// Local reference file of one native document type.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct NativeReferenceType {
    /// DriveSync-owned extension appended to the document name.
    pub extension: &'static str,
    /// Shared MIME type registered for that extension.
    pub local_mime: &'static str,
    /// Icon name of the reference file.
    pub icon: &'static str,
}

/// The provider that defines `mime` as a native document, with its reference type.
fn claim(mime: &str) -> Option<(&'static str, NativeReferenceType)> {
    super::google::workspace::reference_type(mime).map(|kind| (super::google::ID, kind))
}

/// The local reference type of a native document MIME type, if any provider defines one.
pub fn reference_type(mime: &str) -> Option<NativeReferenceType> {
    claim(mime).map(|(_, kind)| kind)
}

/// Local name of the reference of the native document `name`.
pub(crate) fn link_name(name: &str, mime: &str) -> Option<String> {
    Some(format!("{name}.{}", reference_type(mime)?.extension))
}

/// Remove exactly the managed suffix; logical extensions remain the user's choice.
pub(crate) fn logical_name<'a>(name: &'a str, mime: &str) -> Option<&'a str> {
    let name = name.strip_suffix(&format!(".{}", reference_type(mime)?.extension))?;
    crate::projections::valid_name(name).then_some(name)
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

/// The official address that opens a native document of `provider`, built from fixed
/// origins only; None when `provider` does not define `mime` or the identity is unsafe.
pub(crate) fn open_url(provider: &ProviderId, id: &RemoteId, mime: &str) -> Option<String> {
    match claim(mime)? {
        (super::google::ID, _) if provider.0 == super::google::ID => {
            super::google::workspace::open_url(id, mime)
        }
        _ => None,
    }
}
