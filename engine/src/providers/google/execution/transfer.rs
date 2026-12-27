//! Resumable upload and verified download execution with explicit byte accounting.
use super::*;
use std::io::Read;

/// Every block but the last must be a multiple of this size.
const UPLOAD_UNIT: u64 = 256 * 1024;
/// Largest block kept in memory by one upload.
const MAX_UPLOAD_BLOCK: u64 = 8 * 1024 * 1024;

/// Size of the block sent after one of `block` bytes took `elapsed`.
///
/// Each block waits for its confirmation, so small blocks leave a fast connection idle. Blocks
/// grow while they are quick and shrink on a slow connection, where a large one would exceed
/// the time limit of a request and lose more when interrupted.
fn next_block(block: u64, elapsed: std::time::Duration) -> u64 {
    match elapsed.as_secs() {
        0..2 => (block * 2).min(MAX_UPLOAD_BLOCK),
        2..10 => block,
        _ => (block / 2).max(UPLOAD_UNIT),
    }
}

impl GoogleOperator {
    pub(super) async fn upload(
        &self,
        session: &GoogleSession,
        r: &ExecuteOperationRequest,
        fs: &Filesystem,
        metadata: GoogleFileWrite,
        etag: Option<&str>,
        journal: Option<&dyn ExecutionJournal>,
    ) -> Result<GoogleFile, OperatorError> {
        let (_, stamp) = fs.source(&r.local)?;
        let total = stamp.2;
        let upload = activity::request(Phase::PrepareUpload, async {
            if r.operation.action == OperationAction::UpdateRemoteContent {
                self.client
                    .start_resumable_update_conditional(
                        session,
                        &FileId(
                            r.operation
                                .remote_id
                                .as_ref()
                                .ok_or_else(filesystem::invalid)?
                                .0
                                .clone(),
                        ),
                        metadata,
                        FileUpdateOptions {
                            fields: Some(FieldMask(FIELDS.into())),
                            supports_all_drives: Some(true),
                            ..Default::default()
                        },
                        Some(total),
                        etag.ok_or_else(filesystem::stale)?,
                    )
                    .await
            } else {
                self.client
                    .start_resumable_create(
                        session,
                        metadata,
                        FileCreateOptions {
                            fields: Some(FieldMask(FIELDS.into())),
                            supports_all_drives: Some(true),
                            ..Default::default()
                        },
                        Some(total),
                    )
                    .await
            }
            .map_err(mutation_error)
        })
        .await?;
        if matches!(
            r.operation.action,
            OperationAction::Upload | OperationAction::UpdateRemoteContent
        ) {
            journal
                .ok_or_else(filesystem::stale)?
                .checkpoint(RecoveryCheckpoint::Transfer(TransferReference {
                    session_uri: upload.session_uri.clone(),
                    total_bytes: total,
                    confirmed_offset: 0,
                }))?;
        }
        self.transfer(
            session,
            r,
            fs,
            UploadCursor {
                session: upload,
                offset: 0,
            },
            etag,
            journal,
        )
        .await
    }
    /// A long upload can outlast the access it started with.
    async fn renew(&self, session: &mut GoogleSession) {
        if !session.expires_at.is_some_and(crate::accounts::expiring) {
            return;
        }
        let account_id = AccountId(session.account_id.clone());
        let renewed = self
            .accounts
            .acquire_session(AcquireSessionRequest { account_id })
            .await;
        // Otherwise the service decides whether the current access is still good.
        if let Ok(renewed) = renewed {
            *session = renewed.session.google();
        }
    }

    pub(super) async fn transfer(
        &self,
        session: &GoogleSession,
        r: &ExecuteOperationRequest,
        fs: &Filesystem,
        cursor: UploadCursor,
        etag: Option<&str>,
        journal: Option<&dyn ExecutionJournal>,
    ) -> Result<GoogleFile, OperatorError> {
        let _sample = crate::performance::Sample::begin("upload_transfer");
        use std::io::{Seek, SeekFrom};
        let (mut input, stamp) = fs.source(&r.local).map_err(OperatorError::uncertain)?;
        let total = stamp.2;
        let upload = cursor.session;
        let mut offset = cursor.offset;
        if upload.total_bytes != Some(total) || offset > total {
            return Err(filesystem::stale().uncertain());
        }
        input
            .seek(SeekFrom::Start(offset))
            .map_err(filesystem::error)?;
        let mut span = Span::start(Phase::Upload, State::Running);
        let mut metrics = Bytes {
            total: Some(total),
            read: Some(0),
            submitted: Some(offset),
            submitted_this_attempt: Some(0),
            confirmed: Some(offset),
            ..Bytes::default()
        };
        span.progress(Progress::Bytes(metrics), true);
        let mut checkpoint_failed = false;
        let result = span
            .within(async {
                let mut block = UPLOAD_UNIT;
                let mut session = session.clone();
                loop {
                    self.renew(&mut session).await;
                    let remaining = (total - offset).min(block) as usize;
                    let mut bytes = vec![0; remaining];
                    input
                        .read_exact(&mut bytes)
                        .map_err(|e| filesystem::error(e).uncertain())?;
                    metrics.read = Some(metrics.read.unwrap_or(0) + remaining as u64);
                    if filesystem::stamp(&input.metadata().map_err(filesystem::error)?) != stamp {
                        return Err(filesystem::stale().uncertain());
                    }
                    let chunk = GoogleUploadChunk {
                        start: offset,
                        bytes,
                        total_bytes: Some(total),
                    };
                    metrics.submitted = Some(offset + remaining as u64);
                    metrics.submitted_this_attempt = metrics.read;
                    span.progress(Progress::Bytes(metrics), false);
                    let sent = tokio::time::Instant::now();
                    let progress = span
                        .response(Phase::Upload, async {
                            if let Some(etag) = etag {
                                self.client
                                    .upload_chunk_conditional(&session, &upload, chunk, etag)
                                    .await
                            } else {
                                self.client.upload_chunk(&session, &upload, chunk).await
                            }
                        })
                        .await
                        .map_err(mutation_error)?;
                    if filesystem::stamp(&input.metadata().map_err(filesystem::error)?) != stamp {
                        return Err(filesystem::stale().uncertain());
                    }
                    block = next_block(block, sent.elapsed());
                    let start = offset;
                    offset += remaining as u64;
                    match progress {
                        GoogleUploadProgress::Complete { file } if offset == total => {
                            metrics.confirmed = Some(offset);
                            return Ok(file);
                        }
                        GoogleUploadProgress::Incomplete {
                            received_range: Some(range),
                        } if range.start == 0
                            && range.end_inclusive.is_some_and(|end| {
                                (start..offset).contains(&end)
                                    && end + 1 < total
                                    && (end + 1).is_multiple_of(UPLOAD_UNIT)
                            }) =>
                        {
                            // The service may keep only the beginning of a block.
                            let confirmed = range.end_inclusive.map_or(offset, |end| end + 1);
                            if confirmed < offset {
                                input
                                    .seek(SeekFrom::Start(confirmed))
                                    .map_err(|e| filesystem::error(e).uncertain())?;
                                offset = confirmed;
                            }
                            metrics.confirmed = Some(offset);
                            span.progress(Progress::Bytes(metrics), false);
                            if matches!(
                                r.operation.action,
                                OperationAction::Upload | OperationAction::UpdateRemoteContent
                            ) {
                                let checkpoint = journal.ok_or_else(filesystem::stale)?.checkpoint(
                                    RecoveryCheckpoint::Transfer(TransferReference {
                                        session_uri: upload.session_uri.clone(),
                                        total_bytes: total,
                                        confirmed_offset: offset,
                                    }),
                                );
                                checkpoint_failed = checkpoint.is_err();
                                checkpoint?;
                            }
                        }
                        _ => return Err(filesystem::stale().uncertain()),
                    }
                }
            })
            .await;
        span.progress(Progress::Bytes(metrics), true);
        if checkpoint_failed {
            span.finish(Outcome::Unconfirmed);
        } else {
            if result.is_ok() {
                span.effect(Effect::Applied, false);
            }
            span.result(&result);
        }
        let file = result?;
        if matches!(
            r.operation.action,
            OperationAction::Upload | OperationAction::UpdateRemoteContent
        ) {
            journal
                .ok_or_else(filesystem::stale)?
                .checkpoint(RecoveryCheckpoint::Transfer(TransferReference {
                    session_uri: upload.session_uri,
                    total_bytes: total,
                    confirmed_offset: offset,
                }))?;
        }
        Ok(file)
    }
}

impl GoogleOperator {
    /// Requests and receives what `content` still lacks.
    pub(super) async fn receive(
        &self,
        session: &GoogleSession,
        id: &RemoteId,
        content: &mut ReceivedContent,
        size: u64,
        expected: &Checksum,
    ) -> Result<(), OperatorError> {
        let start = content.received();
        if start > 0 && start == size {
            return if content.matches(size, expected) {
                Ok(())
            } else {
                Err(filesystem::stale())
            };
        }
        let mut stream = activity::request(
            Phase::DownloadHeaders,
            self.client.get_file_bytes(
                session,
                &FileId(id.0.clone()),
                (start > 0).then_some(GoogleByteRange {
                    start,
                    end_inclusive: None,
                }),
            ),
        )
        .await
        .map_err(read_error)?;
        receive_verified(&mut stream.body, content, size, expected).await
    }
}

/// Receives the rest of `content`. Its bytes may only be used once they match `expected`.
pub(super) async fn receive_verified(
    stream: &mut GoogleByteStream,
    content: &mut ReceivedContent,
    size: u64,
    expected: &Checksum,
) -> Result<(), OperatorError> {
    let _sample = crate::performance::Sample::begin("download_transfer_and_verification");
    let mut download = Span::start(Phase::Download, State::Running);
    let mut metrics = Bytes {
        total: Some(size),
        received: Some(content.received()),
        written: Some(content.received()),
        ..Bytes::default()
    };
    let mut writing = Span::start(Phase::WriteLocal, State::Running);
    let mut hash = HashProgress::new(Phase::VerifyContent, Some(size), Algorithm::Sha256);
    let mut exceeded = false;
    let mut write_failed = false;
    let transfer = async {
        while let Some(bytes) = download
            .response(Phase::Download, stream.next_chunk())
            .await
            .map_err(interrupted)?
        {
            let count = content
                .received()
                .checked_add(bytes.len() as u64)
                .ok_or_else(filesystem::stale)?;
            metrics.received = Some(count);
            if count > size {
                exceeded = true;
                return Err(filesystem::stale());
            }
            let written = content.append(&bytes);
            write_failed = written.is_err();
            written?;
            metrics.written = Some(count);
            hash.processed(bytes.len());
            download.progress(Progress::Bytes(metrics), false);
        }
        Ok(())
    }
    .await;
    download.progress(Progress::Bytes(metrics), true);
    writing.progress(
        Progress::Bytes(Bytes {
            total: metrics.total,
            written: metrics.written,
            ..Bytes::default()
        }),
        true,
    );
    writing.finish(if write_failed {
        Outcome::Failed
    } else if transfer.is_ok() {
        Outcome::Complete
    } else {
        Outcome::Cancelled
    });
    if exceeded || write_failed {
        download.finish(Outcome::Cancelled);
    } else {
        download.result(&transfer);
    }
    if exceeded {
        hash.finish(Outcome::Failed);
        return transfer;
    }
    if transfer.is_err() {
        hash.finish(Outcome::Cancelled);
        return transfer;
    }
    let verified = if content.matches(size, expected) {
        Ok(())
    } else {
        Err(filesystem::stale())
    };
    hash.result(&verified);
    verified
}

/// A connection closed early is as temporary as a lost one, and the next attempt continues.
fn interrupted(error: GoogleApiFailure) -> OperatorError {
    let closed = error.kind == GoogleApiError::IncompleteTransfer;
    let mut failure = read_error(error);
    failure.retryable |= closed;
    failure
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::time::Duration;

    #[test]
    fn upload_blocks_follow_the_speed_of_the_connection() {
        let mut block = UPLOAD_UNIT;
        for _ in 0..10 {
            block = next_block(block, Duration::from_millis(300));
            assert!(block.is_multiple_of(UPLOAD_UNIT));
        }
        assert_eq!(block, MAX_UPLOAD_BLOCK);
        assert_eq!(next_block(block, Duration::from_secs(5)), block);
        for _ in 0..10 {
            block = next_block(block, Duration::from_secs(20));
            assert!(block.is_multiple_of(UPLOAD_UNIT));
        }
        assert_eq!(block, UPLOAD_UNIT);
    }
}
