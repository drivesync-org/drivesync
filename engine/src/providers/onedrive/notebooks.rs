//! OneNote notebooks, which open in the website, and their address there.
use crate::{models::RemoteId, providers::NativeReferenceType};
use reqwest::Url;

/// The website, which shows the item given by identity.
pub(super) const HOME: &str = "https://onedrive.live.com/?id=";

pub(crate) const REFERENCE: NativeReferenceType = NativeReferenceType {
    extension: "dsone",
    local_mime: "application/x-drivesync-onenote-notebook",
    icon: "com.rtosta.DriveSync-document",
};

/// Whether `id` can be the opaque identity of an item.
pub(crate) fn valid_id(id: &RemoteId) -> bool {
    (1..=2048).contains(&id.0.len())
        && id
            .0
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || b"!-_".contains(&b))
}

/// Whether `address`, given by the service, stays in a website of Microsoft that opens
/// notebooks. Work accounts have a SharePoint site of their own.
fn in_website(address: &str) -> bool {
    Url::parse(address).is_ok_and(|url| {
        url.scheme() == "https"
            && url.port().is_none()
            && url.username().is_empty()
            && url.password().is_none()
            && url.host_str().is_some_and(|host| {
                ["onedrive.live.com", "www.onenote.com"].contains(&host)
                    || host.ends_with(".sharepoint.com")
            })
    })
}

/// The address that opens the notebook, or shows it in its folder when the service gave none.
pub(super) fn address(id: &RemoteId, given: Option<String>) -> String {
    given
        .filter(|address| in_website(address))
        .unwrap_or_else(|| format!("{HOME}{}", id.0.replace('!', "%21")))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn notebooks_only_open_in_websites_of_the_service() {
        let id = RemoteId("1B86!sbbd5".into());
        for given in [
            "https://onedrive.live.com/personal/1b86/_layouts/15/doc.aspx?resid=bbd5",
            "https://example-my.sharepoint.com/personal/x/_layouts/15/Doc.aspx?sourcedoc=1",
            "https://www.onenote.com/",
        ] {
            assert_eq!(address(&id, Some(given.into())), given);
        }
        for given in [
            "",
            "http://onedrive.live.com/x",
            "https://onedrive.live.com.example.org/x",
            "https://sharepoint.com.example.org/x",
            "https://onedrive.live.com:8443/x",
            "https://user@onedrive.live.com/x",
            "file:///etc/passwd",
        ] {
            assert_eq!(
                address(&id, Some(given.into())),
                "https://onedrive.live.com/?id=1B86%21sbbd5",
                "{given:?}"
            );
        }
    }

    #[test]
    fn identities_are_opaque_tokens_of_the_service() {
        assert!(valid_id(&RemoteId("1B864148FEDFC6C2!s0e931f".into())));
        for id in ["", "a/b", "a?b", "a#b", "a\nb", "a b"] {
            assert!(!valid_id(&RemoteId(id.into())), "{id:?}");
        }
    }
}
