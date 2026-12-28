//! Tells whether a local folder still holds what another provider folder left in it.
use super::*;
use crate::{inventory::models::ScopeContents, models::SyncRootId, StartSynchronizationRequest};
use std::collections::BTreeSet;

impl Engine {
    /// Counts the entries directly inside the chosen local folder that DriveSync put or
    /// synchronized there for another provider folder, or for another account.
    ///
    /// Synchronizing the chosen pair would treat them as new local files: ordinary ones are
    /// sent to the provider again, in another place, and references lose their document.
    /// What the same pair already synchronized before does not count, and neither do files
    /// DriveSync never knew. Reads only; nothing is configured or refused.
    pub async fn items_of_other_remote_folders(
        &self,
        request: StartSynchronizationRequest,
    ) -> EngineResult<usize> {
        synchronization::validate(&request)?;
        let inner = self.inner.clone();
        self.runtime()
            .spawn_blocking(move || {
                let storage = &inner.synchronization_directory;
                if !storage.exists() {
                    return Ok(0);
                }
                let scopes = scope::proven_scopes_at(&request.local_root, storage)?;
                let recorded =
                    crate::inventory::recorded_contents(storage, &scopes).map_err(|_| {
                        synchronization::error(
                            crate::SynchronizationErrorKind::InventoryUnavailable,
                        )
                    })?;
                let accounts = inner
                    .accounts
                    .list(ListAccountsRequest { provider: None })?
                    .accounts;
                let (same, others): (Vec<_>, Vec<_>) = recorded
                    .into_iter()
                    .partition(|contents| same_remote_folder(contents, &request, &accounts));
                let known: BTreeSet<_> = same.iter().flat_map(|c| &c.entries).collect();
                Ok(others
                    .iter()
                    .flat_map(|contents| &contents.entries)
                    .collect::<BTreeSet<_>>()
                    .difference(&known)
                    .filter(|entry| request.local_root.join(entry).symlink_metadata().is_ok())
                    .count())
            })
            .await
            .map_err(|_| EngineError::new(EngineErrorKind::Internal))?
    }
}

/// A root identifier can be the same for every account of a provider, so a scope whose
/// account is still registered must also belong to the same provider identity.
fn same_remote_folder(
    contents: &ScopeContents,
    request: &StartSynchronizationRequest,
    accounts: &[Account],
) -> bool {
    let account = |id: &AccountId| accounts.iter().find(|account| account.id == id.owner());
    if let (Some(owner), Some(chosen)) =
        (account(&contents.account_id), account(&request.account_id))
    {
        if owner.provider != chosen.provider || owner.provider_user_id != chosen.provider_user_id {
            return false;
        }
    }
    match &contents.remote_root {
        Some(root) => root == &request.remote_root_id,
        // Its first remote round never finished; the scope identity still tells the pair.
        None => {
            contents.sync_root_id
                == SyncRootId::of_connection(
                    &contents.account_id,
                    &request.remote_root_id,
                    &request.local_root,
                )
        }
    }
}
