//! Documents that exist only in the Dropbox website, such as Paper, and their address there.
use crate::{models::RemoteId, providers::NativeReferenceType};
use reqwest::Url;

/// The website, below which folders are addressed by path.
pub(crate) const HOME: &str = "https://www.dropbox.com/home";

/// The service reports these documents without a stable type, so all share one reference.
pub(crate) const REFERENCE: NativeReferenceType = NativeReferenceType {
    extension: "dsdbxdoc",
    local_mime: "application/x-drivesync-dropbox-document",
    icon: "com.rtosta.DriveSync-document",
};

/// Whether `name` is a Paper document or template. The service has reported some of them as
/// downloadable, although they only open in the website.
pub(super) fn is_paper(name: &str) -> bool {
    name.rsplit_once('.').is_some_and(|(_, extension)| {
        ["paper", "papert"]
            .iter()
            .any(|paper| extension.eq_ignore_ascii_case(paper))
    })
}

/// Whether `id` can be the opaque identity of a document.
pub(crate) fn valid_id(id: &RemoteId) -> bool {
    id.0.strip_prefix("id:").is_some_and(|id| {
        !id.is_empty()
            && id.len() <= 2048
            && id
                .bytes()
                .all(|b| b.is_ascii_alphanumeric() || b"-_".contains(&b))
    })
}

/// The address that shows the document at `path`. The website offers none by identity.
pub(super) fn address(path: &str) -> Option<String> {
    let (folder, name) = path.strip_prefix('/').map(|_| path.rsplit_once('/'))??;
    if name.is_empty() {
        return None;
    }
    let mut url = Url::parse(HOME).ok()?;
    url.path_segments_mut()
        .ok()?
        .extend(folder.split('/').filter(|segment| !segment.is_empty()));
    url.query_pairs_mut().append_pair("preview", name);
    // A plus sign in the name is already escaped, so the ones left are spaces.
    let query = url.query()?.replace('+', "%20");
    url.set_query(Some(&query));
    Some(url.into())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn addresses_have_a_fixed_origin_and_escape_every_name() {
        assert_eq!(
            address("/Notas.paper").unwrap(),
            "https://www.dropbox.com/home?preview=Notas.paper"
        );
        assert_eq!(
            address("/a b/ação?#%/1 + 1&x=y.paper").unwrap(),
            "https://www.dropbox.com/home/a%20b/a%C3%A7%C3%A3o%3F%23%25?preview=1%20%2B%201%26x%3Dy.paper"
        );
        for path in ["", "Notas.paper", "/", "/folder/"] {
            assert_eq!(address(path), None, "{path:?}");
        }
    }

    #[test]
    fn paper_is_recognized_by_its_extension_only() {
        for name in ["Notas.paper", "Modelo.papert", "A.b.PAPER"] {
            assert!(is_paper(name), "{name:?}");
        }
        for name in ["paper", "Notas.paper.txt", "Notas.papers", "Notas.web", ""] {
            assert!(!is_paper(name), "{name:?}");
        }
    }

    #[test]
    fn identities_are_opaque_tokens_of_the_service() {
        assert!(valid_id(&RemoteId("id:a4ayc_80_OEAAAAAAAAAXw".into())));
        for id in ["", "id:", "root", "/path", "id:a/b", "id:a?b", "id:a\nb"] {
            assert!(!valid_id(&RemoteId(id.into())), "{id:?}");
        }
    }
}
