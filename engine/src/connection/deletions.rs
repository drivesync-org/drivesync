//! Account-scoped review of current deletion proposals; no UI or credentials cross this API.
use super::*;
use crate::{AccountId, DeletionRequest, EngineResult, SynchronizationErrorKind};
impl Connections {
    pub(super) async fn pending_deletions(
        &self,
        account_id: AccountId,
    ) -> EngineResult<Vec<DeletionRequest>> {
        let inner = self.inner.clone();
        self.runtime()
            .spawn(async move {
                let session = inner.session(&account_id).await.ok_or_else(|| {
                    super::synchronization::error(SynchronizationErrorKind::Stopped)
                })?;
                Ok(session.orchestrator.consent.pending())
            })
            .await
            .map_err(|_| super::synchronization::error(SynchronizationErrorKind::Stopped))?
    }
    pub(super) async fn answer_deletions(
        &self,
        account_id: AccountId,
        ids: Vec<String>,
        allow: bool,
    ) -> EngineResult<bool> {
        let inner = self.inner.clone();
        self.runtime()
            .spawn(async move {
                let session = inner.session(&account_id).await.ok_or_else(|| {
                    super::synchronization::error(SynchronizationErrorKind::Stopped)
                })?;
                Ok(session.orchestrator.answer_deletions(&ids, allow))
            })
            .await
            .map_err(|_| super::synchronization::error(SynchronizationErrorKind::Stopped))?
    }
}
