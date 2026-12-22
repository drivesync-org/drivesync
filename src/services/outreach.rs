//! One-time contacts with the user about the project: website and donations.
//! Kept apart from preferences, which other processes rewrite as a whole.
use adw::gtk::glib;
use std::{
    path::PathBuf,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

const GROUP: &str = "Outreach";

/// Use with everything synchronized before donations are mentioned.
const DONATION_DELAY: Duration = Duration::from_secs(7 * 24 * 60 * 60);

/// What has already been shown; a missing file describes a new user.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct Outreach {
    /// The first start was handled, whether or not it opened the website.
    pub website_handled: bool,
    /// Unix seconds when synchronization was first seen healthy.
    pub first_healthy: Option<u64>,
    /// The user answered the donation suggestion; it never returns.
    pub donation_answered: bool,
}

impl Outreach {
    fn path() -> PathBuf {
        glib::user_config_dir()
            .join("drivesync")
            .join("outreach.ini")
    }

    /// Reads the stored state; missing or invalid entries use their defaults.
    pub(crate) fn load() -> Self {
        let file = glib::KeyFile::new();
        match file.load_from_file(Self::path(), glib::KeyFileFlags::NONE) {
            Ok(_) => Self::from_key_file(&file),
            Err(_) => Self::default(),
        }
    }

    /// Writes the state atomically and reports whether it was stored.
    pub(crate) fn save(&self) -> bool {
        let path = Self::path();
        let result = path
            .parent()
            .map_or(Ok(()), std::fs::create_dir_all)
            .map_err(|error| error.to_string())
            .and_then(|()| {
                glib::file_set_contents(path, self.to_key_file().to_data().as_bytes())
                    .map_err(|error| error.to_string())
            });
        if let Err(error) = &result {
            glib::g_warning!("DriveSync", "Cannot save outreach state: {error}");
        }
        result.is_ok()
    }

    /// Handles a start of the interface. Only the first one, without accounts, opens
    /// the website; a state that cannot be stored would open it again every time.
    pub(crate) fn take_website(&mut self, has_accounts: bool) -> bool {
        if std::mem::replace(&mut self.website_handled, true) {
            return false;
        }
        self.save() && !has_accounts
    }

    /// Records the first healthy synchronization and tells whether donations may
    /// be mentioned now.
    pub(crate) fn donation_due(&mut self, now: SystemTime) -> bool {
        if self.donation_answered {
            return false;
        }
        let now = now.duration_since(UNIX_EPOCH).unwrap_or_default().as_secs();
        match self.first_healthy {
            Some(first) => now.saturating_sub(first) >= DONATION_DELAY.as_secs(),
            None => {
                self.first_healthy = Some(now);
                self.save();
                false
            }
        }
    }

    fn from_key_file(file: &glib::KeyFile) -> Self {
        let flag = |key| file.boolean(GROUP, key).unwrap_or(false);
        Self {
            website_handled: flag("website-handled"),
            first_healthy: file.uint64(GROUP, "first-healthy").ok(),
            donation_answered: flag("donation-answered"),
        }
    }

    fn to_key_file(self) -> glib::KeyFile {
        let file = glib::KeyFile::new();
        file.set_boolean(GROUP, "website-handled", self.website_handled);
        if let Some(first) = self.first_healthy {
            file.set_uint64(GROUP, "first-healthy", first);
        }
        file.set_boolean(GROUP, "donation-answered", self.donation_answered);
        file
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn round_trips_and_defaults_to_a_new_user() {
        let value = Outreach {
            website_handled: true,
            first_healthy: Some(1_700_000_000),
            donation_answered: true,
        };
        assert_eq!(Outreach::from_key_file(&value.to_key_file()), value);
        assert_eq!(
            Outreach::from_key_file(&glib::KeyFile::new()),
            Outreach::default()
        );
    }

    #[test]
    fn donation_waits_for_a_week_and_never_returns_once_answered() {
        let start = UNIX_EPOCH + Duration::from_secs(1_700_000_000);
        let mut value = Outreach {
            first_healthy: Some(1_700_000_000),
            ..Default::default()
        };
        assert!(!value.donation_due(start));
        assert!(!value.donation_due(start + DONATION_DELAY - Duration::from_secs(1)));
        assert!(value.donation_due(start + DONATION_DELAY));
        // A clock set back must not bring the suggestion forward.
        assert!(!value.donation_due(start - DONATION_DELAY));
        value.donation_answered = true;
        assert!(!value.donation_due(start + DONATION_DELAY));
    }
}
