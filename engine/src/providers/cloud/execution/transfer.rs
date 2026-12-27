//! Resumable uploads and verified downloads.
use super::*;
use crate::providers::ContentStrategy;
use std::io::{Read, Seek, SeekFrom};

impl Operation<'_> {
    pub(super) async fn upload(
        &self,
        r: &ExecuteOperationRequest,
        target: &Target,
        journal: &dyn ExecutionJournal,
    ) -> Result<Item, OperatorError> {
        self.fs.check(&r.local)?;
        let Evidence::Known(total) = r.local.size else {
            return Err(filesystem::stale());
        };
        let transfer = self
            .open_session(target, total)
            .await
            .map_err(mutation_error)?;
        journal.checkpoint(RecoveryCheckpoint::Transfer(transfer.clone()))?;
        let session = transfer.session_uri.clone();
        let result = self.transfer(r, target, transfer, journal).await;
        if matches!(&result, Err(error) if error.effect == ExecutionEffect::NotApplied) {
            // Nothing resumes it. Without this answer, the next attempt finds what it left.
            let _ = self.storage.cancel_upload(&session).await;
        }
        result
    }

    pub(super) async fn open_session(
        &self,
        target: &Target,
        total: u64,
    ) -> Result<TransferReference, CloudError> {
        let session_uri = activity::request(
            Phase::PrepareUpload,
            self.storage
                .start_upload(&self.token().await, target, total),
        )
        .await?;
        Ok(TransferReference {
            session_uri,
            total_bytes: total,
            confirmed_offset: 0,
        })
    }

    /// Sends the rest of the file from the confirmed offset. The local file must stay the
    /// one that was compared, and its last part is what publishes it.
    pub(super) async fn transfer(
        &self,
        r: &ExecuteOperationRequest,
        target: &Target,
        mut transfer: TransferReference,
        journal: &dyn ExecutionJournal,
    ) -> Result<Item, OperatorError> {
        let _sample = crate::performance::Sample::begin("upload_transfer");
        let (mut input, source) = self.fs.source(&r.local).map_err(OperatorError::uncertain)?;
        let stamp = |input: &std::fs::File| {
            input
                .metadata()
                .map(|metadata| filesystem::stamp(&metadata))
                .map_err(filesystem::error)
        };
        let total = source.2;
        if transfer.total_bytes != total || transfer.confirmed_offset > total {
            return Err(filesystem::stale().uncertain());
        }
        let mut offset = transfer.confirmed_offset;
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
                loop {
                    let length = (total - offset).min(self.storage.fragment() as u64);
                    let mut bytes = vec![0; length as usize];
                    input
                        .read_exact(&mut bytes)
                        .map_err(|error| filesystem::error(error).uncertain())?;
                    if stamp(&input)? != source {
                        return Err(filesystem::stale().uncertain());
                    }
                    let fragment = Fragment {
                        offset,
                        bytes,
                        total,
                    };
                    let last = fragment.last();
                    match target {
                        // A session may only compare the replaced state when it starts.
                        Target::Replace(expected) if last => {
                            let current = self.read(&expected.id, None).await?;
                            if !current.item.same_state(expected) {
                                return Err(filesystem::stale());
                            }
                        }
                        // A service addressed by path would create again a folder that left
                        // its place while the earlier parts were sent.
                        Target::Create { parent, .. } if last && offset > 0 => {
                            let current = self.read(&parent.id, None).await?;
                            if current.state.trashed != Evidence::Known(false)
                                || current.item.path != parent.path
                            {
                                return Err(OperatorError::new(
                                    OperatorErrorKind::ObservationInvalidated,
                                ));
                            }
                        }
                        _ => {}
                    }
                    metrics.read = metrics.read.map(|read| read + length);
                    metrics.submitted = Some(offset + length);
                    metrics.submitted_this_attempt = metrics.read;
                    span.progress(Progress::Bytes(metrics), false);
                    let sent = span
                        .response(
                            Phase::Upload,
                            self.storage.send(
                                &self.token().await,
                                &transfer.session_uri,
                                target,
                                fragment,
                            ),
                        )
                        .await
                        .map_err(mutation_error)?;
                    if stamp(&input)? != source {
                        return Err(filesystem::stale().uncertain());
                    }
                    offset += length;
                    match sent {
                        Sent::Done(item) if last => {
                            metrics.confirmed = Some(offset);
                            return Ok(*item);
                        }
                        Sent::More(next) if next == offset && !last => {
                            metrics.confirmed = Some(offset);
                            span.progress(Progress::Bytes(metrics), false);
                            transfer.confirmed_offset = offset;
                            let checkpoint =
                                journal.checkpoint(RecoveryCheckpoint::Transfer(transfer.clone()));
                            checkpoint_failed = checkpoint.is_err();
                            checkpoint?;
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
        let item = result?;
        transfer.confirmed_offset = offset;
        journal.checkpoint(RecoveryCheckpoint::Transfer(transfer))?;
        Ok(item)
    }

    /// Requests and receives what `content` still lacks. It may only be used once its size and
    /// digest were compared with those the service reported.
    pub(super) async fn download(
        &self,
        item: &Item,
        state: &RemoteState,
        content: &mut ReceivedContent,
    ) -> Result<(), OperatorError> {
        let (Evidence::Known(size), Evidence::Known(expected)) = (&state.size, &state.checksum)
        else {
            return Err(filesystem::stale());
        };
        let strategy = ContentStrategy::of(expected).ok_or_else(filesystem::stale)?;
        let start = content.received();
        if start > 0 && start == *size {
            return if content.matches(*size, expected) {
                Ok(())
            } else {
                Err(filesystem::stale())
            };
        }
        let mut stream = activity::request(
            Phase::DownloadHeaders,
            self.storage.download(&self.token().await, item, start),
        )
        .await
        .map_err(read_error)?;
        if stream.start() != start {
            content.restart()?;
        }
        let _sample = crate::performance::Sample::begin("download_transfer_and_verification");
        let mut download = Span::start(Phase::Download, State::Running);
        let mut writing = Span::start(Phase::WriteLocal, State::Running);
        let mut hash =
            HashProgress::new(Phase::VerifyContent, Some(*size), Algorithm::from(strategy));
        let mut metrics = Bytes {
            total: Some(*size),
            received: Some(content.received()),
            written: Some(content.received()),
            ..Bytes::default()
        };
        let result = async {
            while let Some(bytes) = download
                .response(Phase::Download, stream.next_chunk())
                .await
                .map_err(read_error)?
            {
                let count = content.received() + bytes.len() as u64;
                metrics.received = Some(count);
                if count > *size {
                    return Err(filesystem::stale());
                }
                content.append(&bytes)?;
                metrics.written = Some(count);
                hash.processed(bytes.len());
                download.progress(Progress::Bytes(metrics), false);
            }
            if content.matches(*size, expected) {
                Ok(())
            } else {
                Err(filesystem::stale())
            }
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
        writing.result(&result);
        download.result(&result);
        hash.result(&result);
        result
    }
}
