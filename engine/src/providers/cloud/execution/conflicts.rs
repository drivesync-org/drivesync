//! Preserves both versions of a file before an explicit conflict choice discards one.
use super::*;
use crate::providers::ContentStrategy;
use std::io::{Seek, SeekFrom};

impl Operation<'_> {
    pub(super) async fn preserve_conflict(
        &self,
        r: &ExecuteOperationRequest,
    ) -> Result<(), OperatorError> {
        let Some(id) = &r.operation.conflict_id else {
            return Ok(());
        };
        let mut span = Span::start(Phase::ArchiveConflict, State::Running);
        let result = span.within(self.archive(id, r)).await;
        span.result(&result);
        result
    }

    async fn archive(&self, id: &Id, r: &ExecuteOperationRequest) -> Result<(), OperatorError> {
        let fs = self.fs;
        if fs.conflict_archived(id)? {
            return Ok(());
        }
        if !crate::conflicts::resolvable(&r.local, &r.remote) {
            return Err(filesystem::stale());
        }
        let remote_id = r
            .operation
            .remote_id
            .as_ref()
            .ok_or_else(filesystem::stale)?;
        let before = self.verify(remote_id).await?;
        if !crate::conflicts::remote_matches(&before.state, &r.remote) {
            return Err(filesystem::stale());
        }
        fs.check(&r.local)?;
        if r.local.kind == Evidence::Known(FileKind::Directory)
            || crate::placeholder::matches(&r.local, &r.remote)
            || (crate::projections::workspace(&r.remote)
                && crate::projections::content_matches(&r.local, remote_id))
        {
            fs.archive_location(id, &r.execution_id, &r.local, &r.remote)?;
            return self.unchanged(r, remote_id, &before).await;
        }
        let (
            Evidence::Known(local_hash),
            Evidence::Known(remote_hash),
            Evidence::Known(local_size),
            Evidence::Known(remote_size),
        ) = (
            &r.local.checksum,
            &r.remote.checksum,
            &r.local.size,
            &r.remote.size,
        )
        else {
            return Err(filesystem::stale());
        };
        let mut source = fs.read(r.local.path.as_deref().ok_or_else(filesystem::stale)?)?;
        fs.archive_bytes(
            id,
            &r.execution_id,
            "local.bin",
            &mut source,
            *local_size,
            local_hash,
        )?;
        let mut temp = ReceivedContent::anonymous(
            fs.temporary()?,
            ContentStrategy::of(remote_hash).ok_or_else(filesystem::stale)?,
        );
        self.download(&before.item, &before.state, &mut temp)
            .await?;
        let temp = temp.file();
        temp.seek(SeekFrom::Start(0)).map_err(filesystem::error)?;
        fs.archive_bytes(
            id,
            &r.execution_id,
            "remote.bin",
            temp,
            *remote_size,
            remote_hash,
        )?;
        self.unchanged(r, remote_id, &before).await?;
        fs.seal_conflict(
            id,
            &r.execution_id,
            filesystem::conflicts::ArchiveManifest {
                id: id.0.clone(),
                local: r.local.clone(),
                remote: r.remote.clone(),
                local_hash: local_hash.value.clone(),
                local_size: *local_size,
                remote_hash: remote_hash.value.clone(),
                remote_size: *remote_size,
            },
        )
    }

    async fn unchanged(
        &self,
        r: &ExecuteOperationRequest,
        id: &RemoteId,
        before: &Current,
    ) -> Result<(), OperatorError> {
        if self.verify(id).await?.state.version != before.state.version {
            return Err(filesystem::stale());
        }
        self.fs.check(&r.local).map(|_| ())
    }
}
