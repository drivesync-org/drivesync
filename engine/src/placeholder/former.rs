//! Descriptors left in a synchronized folder by an earlier connection of the same account.
use super::{LocalRepresentation, Placeholder};
use crate::{
    inventory::models::{Baseline, LocalState},
    models::{Evidence, Path, ProviderId, RemoteId, SyncRootId},
};
use std::collections::BTreeSet;

/// Earlier connections proven to have synchronized this exact folder with this exact
/// provider root. Every connection receives a new account identity, so disconnecting and
/// reconnecting one account leaves descriptors that name a scope that no longer exists.
///
/// The proof comes from the root binding, never from a descriptor. A descriptor only says
/// which of these connections wrote it, and its claim must reproduce the proven scope.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct FormerConnections {
    provider: ProviderId,
    remote_root: RemoteId,
    local_root: Path,
    scopes: BTreeSet<SyncRootId>,
}
impl FormerConnections {
    pub(crate) fn new(
        provider: ProviderId,
        remote_root: RemoteId,
        local_root: Path,
        scopes: BTreeSet<SyncRootId>,
    ) -> Self {
        Self {
            provider,
            remote_root,
            local_root,
            scopes,
        }
    }

    pub(crate) fn is_empty(&self) -> bool {
        self.scopes.is_empty()
    }

    /// Whether one of the proven connections names itself in `descriptor`. This is no proof
    /// of an association: the caller still compares the item with current remote evidence.
    pub(crate) fn wrote(&self, descriptor: &Placeholder) -> bool {
        let identity = descriptor.identity();
        identity.provider_id == self.provider
            && self.scopes.contains(&identity.sync_root_id)
            && SyncRootId::of_connection(&identity.account_id, &self.remote_root, &self.local_root)
                == identity.sync_root_id
    }
}

/// The descriptor held by `local`, deferred content and native references alike.
pub(crate) fn descriptor(local: &LocalState) -> Option<&Placeholder> {
    match &local.representation {
        Evidence::Known(
            LocalRepresentation::Placeholder(descriptor)
            | LocalRepresentation::NativeReference(descriptor),
        ) => Some(descriptor),
        _ => None,
    }
}

/// Whether both descriptors name one item and one way to obtain it, whichever connection
/// wrote them.
pub(crate) fn same_item(actual: &Placeholder, expected: &Placeholder) -> bool {
    let (a, b) = (actual.identity(), expected.identity());
    actual.source() == expected.source()
        && a.provider_id == b.provider_id
        && a.item_id == b.item_id
        && a.remote_id == b.remote_id
}

/// Whether `actual` describes the item that `expected` was built for. A descriptor of the
/// current scope matches exactly. An adopted one keeps the scope of the connection that
/// wrote it, and only the `baseline` that adopted those same bytes vouches for it.
pub(crate) fn describes(
    actual: &Placeholder,
    expected: &Placeholder,
    baseline: Option<&Baseline>,
) -> bool {
    actual == expected
        || (same_item(actual, expected)
            && baseline.is_some_and(|baseline| {
                baseline.adopted && baseline.local.as_ref().and_then(descriptor) == Some(actual)
            }))
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::{
        models::{AccountId, ItemId},
        placeholder::{ContentSource, PlaceholderIdentity},
    };

    fn scope(account: &str, remote: &str, local: &str) -> SyncRootId {
        SyncRootId::of_connection(
            &AccountId(account.into()),
            &RemoteId(remote.into()),
            std::path::Path::new(local),
        )
    }
    fn written_by(account: &str, scope: SyncRootId) -> Placeholder {
        Placeholder::new(
            PlaceholderIdentity {
                account_id: AccountId(account.into()),
                provider_id: ProviderId("google".into()),
                sync_root_id: scope,
                item_id: ItemId("item".into()),
                remote_id: RemoteId("file".into()),
            },
            ContentSource::Download,
        )
        .unwrap()
    }
    fn proven(scopes: impl IntoIterator<Item = SyncRootId>) -> FormerConnections {
        FormerConnections::new(
            ProviderId("google".into()),
            RemoteId("drive".into()),
            "/sync".into(),
            scopes.into_iter().collect(),
        )
    }

    #[test]
    fn only_a_proven_connection_of_this_folder_and_drive_is_recognized() {
        let former = scope("old", "drive", "/sync");
        let connections = proven([former.clone()]);
        assert!(connections.wrote(&written_by("old", former.clone())));
        // The claimed account must reproduce the proven scope.
        assert!(!connections.wrote(&written_by("other", former.clone())));
        // An unproven scope is not recognized, however consistent the descriptor is.
        assert!(!proven([]).wrote(&written_by("old", former)));
        // A binding of this folder with another Drive, or of another path, is not this pair.
        for elsewhere in [
            scope("old", "other-drive", "/sync"),
            scope("old", "drive", "/other"),
        ] {
            assert!(!proven([elsewhere.clone()]).wrote(&written_by("old", elsewhere)));
        }
    }
}
