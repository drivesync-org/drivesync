//! Documents that exist only in the Dropbox website, such as Paper, and their address there.
use crate::{models::RemoteId, providers::NativeReferenceType};
use reqwest::Url;

/// The website, below which folders are addressed by path.
pub(crate) const HOME: &str = "https://www.dropbox.com/home";

/// The service reports these documents without a stable type, so all share one reference. Its
/// extension is added to names that [`EXTENSIONS`] does not cover.
pub(crate) const REFERENCE: NativeReferenceType = NativeReferenceType {
    extension: "dsdbxdoc",
    local_mime: "application/x-drivesync-dropbox-document",
    icon: "com.rtosta.DriveSync-document",
};

/// Extensions of the service and the one that takes their place in the local reference. Google
/// documents share the extensions of Google accounts, so the desktop shows both alike.
const EXTENSIONS: [(&str, &str); 6] = [
    (".paper", ".dspaper"),
    (".papert", ".dspapert"),
    (".web", ".dsweb"),
    (".gdoc", ".dsgdoc"),
    (".gsheet", ".dsgsheet"),
    (".gslides", ".dsgslides"),
];

/// Name of the local reference of the document `name`. Other letter cases keep the whole
/// name, because the replaced extension could not be told from the reference.
pub(crate) fn link_name(name: &str) -> String {
    EXTENSIONS
        .iter()
        .find_map(|(service, local)| Some(format!("{}{local}", name.strip_suffix(service)?)))
        .unwrap_or_else(|| format!("{name}.{}", REFERENCE.extension))
}

/// The document name that `link` stands for, the inverse of [`link_name`].
pub(crate) fn logical_name(link: &str) -> Option<String> {
    EXTENSIONS
        .iter()
        .find_map(|(service, local)| Some(format!("{}{service}", link.strip_suffix(local)?)))
        .or_else(|| {
            link.strip_suffix(REFERENCE.extension)?
                .strip_suffix('.')
                .map(str::to_owned)
        })
}

/// Whether `name` is a Paper or a Google document. The service has reported some of them as
/// downloadable, although they only open in the website.
pub(super) fn opens_in_website(name: &str) -> bool {
    name.rsplit_once('.').is_some_and(|(_, extension)| {
        ["paper", "papert", "gdoc", "gsheet", "gslides"]
            .iter()
            .any(|known| extension.eq_ignore_ascii_case(known))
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

/// Whether `address`, given by the service, stays in its website.
pub(super) fn in_website(address: &str) -> bool {
    Url::parse(address).is_ok_and(|url| {
        url.origin().ascii_serialization() == "https://www.dropbox.com"
            && url.username().is_empty()
            && url.password().is_none()
    })
}

/// The address that shows the folder of the document at `path` with the document selected. The
/// website does not open every type from it.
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
    fn addresses_of_the_service_stay_in_its_website() {
        assert!(in_website(
            "https://www.dropbox.com/scl/fi/7ruml49/Notas.paper?dl=0"
        ));
        for address in [
            "",
            "/scl/fi/7ruml49/Notas.paper",
            "http://www.dropbox.com/scl/fi/7ruml49/Notas.paper",
            "https://www.dropbox.com.example.org/Notas.paper",
            "https://www.dropbox.com:8443/Notas.paper",
            "https://user@www.dropbox.com/Notas.paper",
            "file:///etc/passwd",
        ] {
            assert!(!in_website(address), "{address:?}");
        }
    }

    #[test]
    fn references_replace_the_extension_of_the_service() {
        for (name, link) in [
            ("Notas.paper", "Notas.dspaper"),
            ("Modelo.papert", "Modelo.dspapert"),
            ("atalho.web", "atalho.dsweb"),
            ("a.b.gdoc", "a.b.dsgdoc"),
            ("planilha.gsheet", "planilha.dsgsheet"),
            ("slides.gslides", "slides.dsgslides"),
            ("Notas.PAPER", "Notas.PAPER.dsdbxdoc"),
            ("sem extensão", "sem extensão.dsdbxdoc"),
        ] {
            assert_eq!(link_name(name), link);
            assert_eq!(logical_name(link).as_deref(), Some(name));
        }
        for link in ["Notas.paper", "Notas", "Notas.dsync", "dsdbxdoc"] {
            assert_eq!(logical_name(link), None, "{link:?}");
        }
    }

    #[test]
    fn documents_are_recognized_by_their_extension_only() {
        for name in ["Notas.paper", "Modelo.papert", "A.b.PAPER", "Plano.gsheet"] {
            assert!(opens_in_website(name), "{name:?}");
        }
        for name in ["paper", "Notas.paper.txt", "Notas.papers", "Notas.web", ""] {
            assert!(!opens_in_website(name), "{name:?}");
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
