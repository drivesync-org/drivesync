//! Received content kept until it is complete, so that an interrupted download continues.
//!
//! Large content is received in the private metadata directory of the root, under a name
//! derived from the remote item and its digest. The name only locates bytes that may be
//! reused: they are hashed again before the transfer continues, and nothing is published
//! before the whole content matches the digest the provider reported. Bytes damaged by a
//! power loss therefore cost one more transfer, never a wrong file.
use super::*;
use crate::providers::ContentDigest;
use std::{
    io::Seek,
    time::{Duration, SystemTime},
};

/// Smaller content is received again faster than it is worth keeping.
const KEPT_FROM: u64 = 8 * 1024 * 1024;
/// How long an interrupted download may wait to be continued.
const KEPT_FOR: Duration = Duration::from_secs(7 * 24 * 60 * 60);
const DIRECTORY: [&str; 2] = [".drivesync", "downloads"];

/// Content being received. Its bytes, their count and their digest always agree.
pub(in crate::orchestrator::operations) struct ReceivedContent {
    file: File,
    digest: ContentDigest,
    strategy: ContentStrategy,
    received: u64,
    /// Whether part of the content came from an earlier attempt.
    continued: bool,
    /// Where the bytes are kept; None for an anonymous file.
    kept: Option<Entry>,
}

impl ReceivedContent {
    /// Receives into `file` from the beginning, without keeping an incomplete result.
    pub fn anonymous(file: File, strategy: ContentStrategy) -> Self {
        Self {
            file,
            digest: strategy.start(),
            strategy,
            received: 0,
            continued: false,
            kept: None,
        }
    }
    pub fn received(&self) -> u64 {
        self.received
    }
    pub fn file(&mut self) -> &mut File {
        &mut self.file
    }
    pub fn append(&mut self, bytes: &[u8]) -> Result<(), OperatorError> {
        self.file.write_all(bytes).map_err(error)?;
        self.digest.update(bytes);
        self.received += bytes.len() as u64;
        Ok(())
    }
    /// Whether the received bytes are exactly the expected content.
    pub fn matches(&mut self, size: u64, expected: &Checksum) -> bool {
        self.received == size
            && std::mem::replace(&mut self.digest, self.strategy.start()).finish() == *expected
    }
    /// Discards every byte, to receive the content from the beginning.
    pub fn restart(&mut self) -> Result<(), OperatorError> {
        self.file.set_len(0).map_err(error)?;
        self.file.rewind().map_err(error)?;
        self.digest = self.strategy.start();
        self.received = 0;
        self.continued = false;
        Ok(())
    }
    /// Decides what a failed attempt leaves behind. A lost connection or authorization keeps
    /// the bytes and reports `failure`. Any other failure may come from the bytes of an earlier
    /// attempt: they are discarded and the caller receives the content once more from the
    /// beginning. Without such bytes the failure is final and nothing is kept.
    pub fn recover(&mut self, failure: OperatorError) -> Result<(), OperatorError> {
        if failure.retryable || failure.code == OperatorErrorKind::PermissionDenied {
            return Err(failure);
        }
        if self.continued {
            return self.restart();
        }
        self.discard();
        Err(failure)
    }
    /// Removes the kept bytes, after their publication or a final failure.
    pub fn discard(&mut self) {
        if let Some(kept) = self.kept.take() {
            unsafe { libc::unlinkat(kept.parent.as_raw_fd(), kept.name.as_ptr(), 0) };
        }
    }
    /// Hashes the bytes of an earlier attempt, leaving the file ready to be continued.
    async fn load(&mut self, size: u64) -> Result<(), OperatorError> {
        let length = self.file.metadata().map_err(error)?.len();
        if length == 0 || length > size {
            return self.restart();
        }
        let mut progress = HashProgress::new(Phase::Checksum, Some(length), self.strategy.into());
        let mut buffer = vec![0; 1024 * 1024];
        let result = async {
            loop {
                let count = self.file.read(&mut buffer).map_err(error)?;
                if count == 0 {
                    return Ok(());
                }
                self.digest.update(&buffer[..count]);
                self.received += count as u64;
                progress.processed(count);
                // Other transfers share this thread.
                tokio::task::yield_now().await;
            }
        }
        .await;
        progress.result(&result);
        self.continued = true;
        result
    }
}

impl Filesystem {
    /// Opens the destination of a download, with the bytes an earlier attempt already received.
    /// Bytes of another version of the same item are removed.
    pub async fn download(
        &self,
        id: &RemoteId,
        size: u64,
        checksum: &Checksum,
    ) -> Result<ReceivedContent, OperatorError> {
        let strategy = ContentStrategy::of(checksum).ok_or_else(stale)?;
        if size >= KEPT_FROM {
            // Without a private directory the download still works, but cannot be continued.
            if let Ok((file, kept)) = self.kept_download(id, checksum) {
                let mut content = ReceivedContent {
                    kept: Some(kept),
                    ..ReceivedContent::anonymous(file, strategy)
                };
                if content.load(size).await.is_err() {
                    content.restart()?;
                }
                return Ok(content);
            }
        }
        Ok(ReceivedContent::anonymous(self.temporary()?, strategy))
    }
    fn kept_download(
        &self,
        id: &RemoteId,
        checksum: &Checksum,
    ) -> Result<(File, Entry), OperatorError> {
        activity::measured(Phase::PrepareLocal, State::Waiting(Wait::LocalIo), || {
            let parent = self.private_directory(&DIRECTORY)?;
            let item = format!("{:x}-", Sha256::digest(id.0.as_bytes()));
            let name = format!("{item}{}", checksum.value);
            remove_downloads(&parent, |other, _| {
                other != name.as_str() && other.starts_with(&item)
            });
            let entry = Entry {
                parent,
                name: CString::new(name).map_err(|_| invalid())?,
            };
            let file = OpenOptions::new()
                .read(true)
                .write(true)
                .create(true)
                .truncate(false)
                .mode(0o600)
                .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
                .open(entry.anchored())
                .map_err(error)?;
            let meta = file.metadata().map_err(error)?;
            if !meta.is_file() || meta.nlink() != 1 || meta.uid() != unsafe { libc::geteuid() } {
                return Err(stale());
            }
            Ok((file, entry))
        })
    }
    /// Removes interrupted downloads that nothing continued, such as those of deleted items.
    pub fn remove_abandoned_downloads(&self) {
        let Ok(parent) = self.entry_directory(&DIRECTORY) else {
            return;
        };
        let now = SystemTime::now();
        remove_downloads(&parent, |_, meta| {
            meta.modified()
                .ok()
                .and_then(|modified| now.duration_since(modified).ok())
                .is_some_and(|age| age > KEPT_FOR)
        });
    }
}

/// Removes the regular files of the downloads directory selected by `obsolete`.
fn remove_downloads(parent: &File, obsolete: impl Fn(&str, &std::fs::Metadata) -> bool) {
    let Ok(entries) = std::fs::read_dir(format!("/proc/self/fd/{}", parent.as_raw_fd())) else {
        return;
    };
    for entry in entries.flatten() {
        let name = entry.file_name();
        let selected = name.to_str().is_some_and(|name| {
            entry
                .metadata()
                .is_ok_and(|meta| meta.is_file() && obsolete(name, &meta))
        });
        if let (true, Ok(name)) = (selected, CString::new(name.as_bytes())) {
            unsafe { libc::unlinkat(parent.as_raw_fd(), name.as_ptr(), 0) };
        }
    }
}
