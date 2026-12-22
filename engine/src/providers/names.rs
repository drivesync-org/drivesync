//! Name rules of provider folders, where they are stricter than those of a Linux folder.
//!
//! A local name a provider cannot hold is reported as a problem of that item. The Engine
//! never invents another name for it.
use crate::ProviderId;

/// How a provider compares and restricts the names inside one folder.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum NameRules {
    /// Names differing only in letter case are distinct, and any name is accepted.
    CaseSensitive,
    /// Case is preserved but not compared, and an item cannot change only its letter case.
    /// See <https://www.dropbox.com/developers/documentation/http/documentation#files-move>.
    Dropbox,
    /// Case is preserved but not compared, and Windows-reserved names are refused.
    /// See <https://support.microsoft.com/office/64883a5d-228e-48f5-b3d2-eb39e07630fa>.
    OneDrive,
}

impl NameRules {
    /// The rules of the provider `id`; a provider without its own behaves like Linux.
    pub(crate) fn for_provider(id: &ProviderId) -> Self {
        match id.0.as_str() {
            super::dropbox::ID => Self::Dropbox,
            super::onedrive::ID => Self::OneDrive,
            _ => Self::CaseSensitive,
        }
    }

    pub(crate) fn case_sensitive(self) -> bool {
        self == Self::CaseSensitive
    }

    /// The form under which two names of one folder are the same name.
    pub(crate) fn folded(self, name: &str) -> String {
        if self.case_sensitive() {
            name.to_owned()
        } else {
            name.to_lowercase()
        }
    }

    /// Whether a folder of the provider can hold an item called `name`.
    pub(crate) fn accepts(self, name: &str) -> bool {
        match self {
            Self::CaseSensitive => true,
            Self::Dropbox => {
                name.len() <= 255 && !name.contains('\\') && !name.ends_with([' ', '.'])
            }
            Self::OneDrive => {
                let lower = name.to_lowercase();
                let stem = lower.split('.').next().unwrap_or_default();
                let device = matches!(stem, "con" | "prn" | "aux" | "nul")
                    || ["com", "lpt"].iter().any(|port| {
                        stem.strip_prefix(port)
                            .is_some_and(|n| n.len() == 1 && n.as_bytes()[0].is_ascii_digit())
                    });
                !name.contains(['"', '*', ':', '<', '>', '?', '/', '\\', '|'])
                    && !name.starts_with([' '])
                    && !name.ends_with([' ', '.'])
                    && !name.starts_with("~$")
                    && !lower.contains("_vti_")
                    && !matches!(lower.as_str(), ".lock" | "desktop.ini")
                    && !device
            }
        }
    }

    /// Whether an existing item can be renamed from `current` to `name`.
    pub(crate) fn renames(self, current: &str, name: &str) -> bool {
        self.accepts(name)
            && (self != Self::Dropbox
                || current == name
                || self.folded(current) != self.folded(name))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn onedrive_refuses_windows_reserved_names_only() {
        let rules = NameRules::OneDrive;
        for name in [
            "a:b",
            "what?",
            "back\\slash",
            "CON",
            "con.txt",
            "LPT1",
            " lead",
            "trail ",
            "dot.",
            "~$draft.docx",
            "desktop.ini",
            "a_vti_b",
            ".lock",
        ] {
            assert!(!rules.accepts(name), "{name}");
        }
        for name in [
            "report.pdf",
            "console.log",
            "com10",
            "ação.txt",
            ".hidden",
            "a#b%c",
        ] {
            assert!(rules.accepts(name), "{name}");
        }
    }

    #[test]
    fn dropbox_cannot_change_only_letter_case() {
        assert!(!NameRules::Dropbox.renames("Foo", "foo"));
        assert!(NameRules::Dropbox.renames("Foo", "bar"));
        assert!(NameRules::OneDrive.renames("Foo", "foo"));
        assert!(NameRules::CaseSensitive.renames("Foo", "foo"));
        assert_eq!(NameRules::Dropbox.folded("AÇÃO"), "ação");
        assert_eq!(NameRules::CaseSensitive.folded("Foo"), "Foo");
    }
}
