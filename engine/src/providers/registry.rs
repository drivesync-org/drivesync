//! Public catalog of provider implementations shipped by this engine.
//!
//! This catalog describes capabilities; it does not create sessions or expose
//! credentials. Provider-specific operations remain in their owning modules.
use crate::ProviderId;

/// Supported authorization entry point for a registered provider.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ConnectionMethod {
    /// Browser authorization through the Engine's sign-in API.
    Browser,
}

/// How the provider's web interface addresses a folder.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum FolderAddress {
    /// This prefix followed by the folder identity, escaped as one URI path segment.
    Identity(&'static str),
    /// Like `Identity` for a personal account, whose identities contain "!". Each organization
    /// has its own website, so the folder of another account is reached from the page `work`.
    Personal {
        prefix: &'static str,
        work: &'static str,
    },
    /// This prefix followed by the names from below the root to the folder, each escaped as
    /// one URI path segment.
    Path(&'static str),
}

/// Presentation metadata and the available connection capability.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RegisteredProvider {
    pub id: ProviderId,
    pub name: String,
    /// Bundled SVG source, independent of filesystem paths and UI toolkits.
    pub icon_svg: &'static str,
    pub connection_method: ConnectionMethod,
    /// Each account needs its own application credentials, with the service's API enabled
    /// in them. Otherwise browser sign-in uses the application registered for everyone.
    pub personal_credentials: bool,
    /// Address of a remote folder in the provider's web interface.
    pub folder_address: FolderAddress,
}

/// Returns the registered implementations, without network or credential I/O.
/// The returned vector is owned by the caller and cannot mutate the registry.
pub fn list_providers() -> Vec<RegisteredProvider> {
    vec![
        super::google::provider_catalog(),
        super::dropbox::catalog(),
        super::onedrive::catalog(),
    ]
}

#[cfg(test)]
mod tests {
    use super::*;
    #[test]
    fn catalog_has_unique_identifiers_and_complete_metadata() {
        let providers = list_providers();
        let mut ids = std::collections::HashSet::new();
        for provider in &providers {
            assert!(!provider.id.0.trim().is_empty());
            assert!(ids.insert(&provider.id));
            assert!(!provider.name.trim().is_empty());
            assert!(provider.icon_svg.contains("<svg"));
            assert!(provider.icon_svg.contains("http://www.w3.org/2000/svg"));
        }
        let mut copy = list_providers();
        copy.clear();
        assert_eq!(list_providers(), providers);
    }
}
