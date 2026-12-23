//! Announces versions published on GitHub Releases to installations that no store
//! updates. Only the project's own bundles enable it, through the environment set by
//! `scripts/packaging/prepare-flatpak-manifest.py`; other builds never make the request.
use adw::gtk::{gio, glib};
use std::{
    path::PathBuf,
    time::{Duration, SystemTime, UNIX_EPOCH},
};

const ENABLED: bool = option_env!("DRIVESYNC_RELEASE_NOTICE").is_some();

/// Newest stable release; GitHub leaves drafts and prereleases out of it.
const LATEST_RELEASE: &str = "https://api.github.com/repos/drivesync-org/drivesync/releases/latest";

const GROUP: &str = "Updates";
const CHECK_INTERVAL: Duration = Duration::from_secs(24 * 60 * 60);
const TIMEOUT: Duration = Duration::from_secs(20);

/// A stable release, ordered by its numeric components.
#[derive(Clone, Copy, Debug, PartialEq, Eq, PartialOrd, Ord)]
pub(crate) struct Version(u64, u64, u64);

impl Version {
    pub(crate) fn parse(text: &str) -> Option<Self> {
        let mut parts = text.split('.').map(|part| part.parse().ok());
        let version = Self(parts.next()??, parts.next()??, parts.next()??);
        parts.next().is_none().then_some(version)
    }

    /// Whether this release replaces `running`, which may be a prerelease of it.
    fn replaces(self, running: &str) -> bool {
        let (number, prerelease) = match running.split_once('-') {
            Some((number, _)) => (number, true),
            None => (running, false),
        };
        Self::parse(number).is_some_and(|running| self > running || (prerelease && self == running))
    }
}

impl std::fmt::Display for Version {
    fn fmt(&self, formatter: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(formatter, "{}.{}.{}", self.0, self.1, self.2)
    }
}

/// Last answer from GitHub, kept so that opening the window again does not repeat it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Checked {
    /// Unix seconds of the answer.
    at: u64,
    latest: Version,
}

impl Checked {
    fn path() -> PathBuf {
        glib::user_cache_dir().join("drivesync").join("updates.ini")
    }

    fn load() -> Option<Self> {
        let file = glib::KeyFile::new();
        file.load_from_file(Self::path(), glib::KeyFileFlags::NONE)
            .ok()?;
        Self::from_key_file(&file)
    }

    fn save(&self) {
        let path = Self::path();
        let result = path
            .parent()
            .map_or(Ok(()), std::fs::create_dir_all)
            .map_err(|error| error.to_string())
            .and_then(|()| {
                glib::file_set_contents(path, self.to_key_file().to_data().as_bytes())
                    .map_err(|error| error.to_string())
            });
        if let Err(error) = result {
            glib::g_warning!("DriveSync", "Cannot save the last update check: {error}");
        }
    }

    fn from_key_file(file: &glib::KeyFile) -> Option<Self> {
        Some(Self {
            at: file.uint64(GROUP, "checked").ok()?,
            latest: Version::parse(&file.string(GROUP, "latest").ok()?)?,
        })
    }

    fn to_key_file(self) -> glib::KeyFile {
        let file = glib::KeyFile::new();
        file.set_uint64(GROUP, "checked", self.at);
        file.set_string(GROUP, "latest", &self.latest.to_string());
        file
    }

    /// A clock set back makes the answer look like it came from the future; ask again.
    fn is_recent(&self, now: u64) -> bool {
        now.checked_sub(self.at)
            .is_some_and(|age| age < CHECK_INTERVAL.as_secs())
    }
}

/// Published version that replaces the running one. Asks GitHub at most once a day;
/// without a connection, the previous answer still applies.
pub(crate) async fn available() -> Option<Version> {
    if !ENABLED {
        return None;
    }
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .unwrap_or_default()
        .as_secs();
    let mut checked = Checked::load();
    if !checked.is_some_and(|checked| checked.is_recent(now)) {
        match gio::spawn_blocking(fetch).await {
            Ok(Ok(latest)) => {
                let answer = Checked { at: now, latest };
                answer.save();
                checked = Some(answer);
            }
            Ok(Err(error)) => {
                glib::g_info!("DriveSync", "Cannot check for a new version: {error}")
            }
            Err(_) => glib::g_warning!("DriveSync", "The update check stopped unexpectedly"),
        }
    }
    checked
        .map(|checked| checked.latest)
        .filter(|latest| latest.replaces(env!("CARGO_PKG_VERSION")))
}

/// Runs on a worker thread: the interface has no asynchronous network runtime.
fn fetch() -> Result<Version, String> {
    let request = async {
        let response = reqwest::Client::builder()
            .user_agent("DriveSync")
            .timeout(TIMEOUT)
            .build()?
            .get(LATEST_RELEASE)
            .header("Accept", "application/vnd.github+json")
            .send()
            .await?
            .error_for_status()?;
        response.bytes().await
    };
    let body = tokio::runtime::Builder::new_current_thread()
        .enable_all()
        .build()
        .map_err(|error| error.to_string())?
        .block_on(request)
        .map_err(|error| error.to_string())?;
    release_version(&body)
}

fn release_version(body: &[u8]) -> Result<Version, String> {
    #[derive(serde::Deserialize)]
    struct Release {
        tag_name: String,
    }
    let release: Release = serde_json::from_slice(body).map_err(|error| error.to_string())?;
    release
        .tag_name
        .strip_prefix('v')
        .and_then(Version::parse)
        .ok_or_else(|| format!("unexpected release tag {:?}", release.tag_name))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn only_a_newer_release_replaces_the_running_version() {
        let latest = Version::parse("0.10.0").unwrap();
        for older in ["0.1.0", "0.9.9", "0.10.0-beta", "0.10.0-rc.1"] {
            assert!(latest.replaces(older), "{older}");
        }
        for current in ["0.10.0", "0.10.1", "0.11.0-alpha", "1.0.0", "unknown"] {
            assert!(!latest.replaces(current), "{current}");
        }
    }

    #[test]
    fn reads_the_tag_of_the_release_and_refuses_other_answers() {
        assert_eq!(
            release_version(br#"{"tag_name": "v0.1.1", "name": "DriveSync 0.1.1"}"#),
            Ok(Version(0, 1, 1))
        );
        for body in [
            r#"{"tag_name": "v0.2.0-beta"}"#,
            r#"{"tag_name": "nightly"}"#,
            r#"{"message": "API rate limit exceeded"}"#,
            "<html>",
        ] {
            assert!(release_version(body.as_bytes()).is_err(), "{body}");
        }
    }

    #[test]
    fn an_answer_lasts_a_day_and_survives_storage() {
        let checked = Checked {
            at: 1_700_000_000,
            latest: Version(0, 1, 1),
        };
        assert_eq!(
            Checked::from_key_file(&checked.to_key_file()),
            Some(checked)
        );
        assert_eq!(Checked::from_key_file(&glib::KeyFile::new()), None);
        let day = CHECK_INTERVAL.as_secs();
        assert!(checked.is_recent(checked.at));
        assert!(checked.is_recent(checked.at + day - 1));
        assert!(!checked.is_recent(checked.at + day));
        assert!(!checked.is_recent(checked.at - 1));
    }
}
