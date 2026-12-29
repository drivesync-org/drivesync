//! Analyzer input assembled by Context and the scope needed to construct it.

use crate::{
    detectors::observation::ObservationCoverage,
    inventory::{
        models::{
            Baseline, ConflictState, InventoryLookupStatus, LocalState, PendingOperation,
            RemoteState,
        },
        ActivityInbox,
    },
    models::{AccountId, DateTime, Evidence, Path, ProviderId, RemoteId, SyncRootId},
};
use std::path::PathBuf;

/// Absolute local synchronization root configured for this Context.
#[derive(Debug, Clone, PartialEq, Hash, Eq)]
pub(crate) struct PathRoot(pub PathBuf);

/// Static synchronization scope and environment information used while consolidating items.
pub(crate) struct ContextConfig {
    /// WriterLease verified the persistent Document Portal root binding for this session.
    pub verified_portal_root: bool,
    pub on_demand: bool,
    /// Private directory that contains per-account Inventory data.
    pub inventory_directory: PathBuf,
    /// Shared account/root telemetry sink; Inventory remains the only event producer.
    pub inventory_activity: Option<ActivityInbox>,
    /// Account identity for the configured synchronization.
    pub account_id: AccountId,
    /// Provider selected for the account.
    pub provider_id: ProviderId,
    /// Synchronization root to which all accepted observations must belong.
    pub sync_root_id: SyncRootId,
    /// Configured absolute local synchronization root.
    pub local_root: PathRoot,
    /// Configured remote root identity.
    pub remote_root_id: RemoteId,
    /// Whether the local root is currently accessible.
    pub local_root_available: bool,
    /// Whether the provider can currently be queried.
    pub remote_available: bool,
    /// Explicit authorization to associate an initially untracked item.
    pub initial_association_authorized: bool,
    /// Earlier connections whose descriptors in this root may be associated again.
    pub former: Option<std::sync::Arc<crate::placeholder::FormerConnections>>,
    /// The hidden folders left out, unless this session synchronizes them too.
    pub hidden: Option<std::sync::Arc<crate::hidden::HiddenFolders>>,
    /// Explicit recoverable trash propagation authorization for this session only.
    pub trash_propagation_authorized: bool,
}

impl ContextConfig {
    pub(super) fn environment(&self) -> Environment {
        Environment {
            on_demand: self.on_demand,
            materialize: false,
            restore_deletion: None,
            local_root: self.local_root.clone(),
            remote_root_id: self.remote_root_id.clone(),
            local_root_available: self.local_root_available,
            remote_available: self.remote_available,
            destination_local_parent: Evidence::NotCollected,
            destination_remote_parent_id: Evidence::NotCollected,
            remote_parent_recreated: false,
            remote_move_cycle: Evidence::NotCollected,
            name_trade: None,
            misplaced: false,
            destination_remote_matches: Evidence::NotCollected,
            destination_remote_names: Evidence::NotCollected,
            destination_remote_associations: Evidence::NotCollected,
            destination_local_names: Evidence::NotCollected,
            destination_local_occupied: Evidence::NotCollected,
            local_replacement: Evidence::NotCollected,
            displaced_by: None,
            projection_issue: None,
            trash_propagation_authorized: self.trash_propagation_authorized,
            trash_tree_safe: Evidence::NotCollected,
        }
    }
}

/// Current execution environment facts; unknown destinations remain explicit.
#[derive(Debug, Clone, PartialEq, Hash, Eq)]
pub(crate) struct Environment {
    pub on_demand: bool,
    pub materialize: bool,
    /// Exact account-scoped refusal or its necessary ancestor restoration.
    pub restore_deletion: Option<std::sync::Arc<crate::models::Id>>,
    /// Session-only authorization; a baseline never grants removal permission.
    pub trash_propagation_authorized: bool,
    /// Only fully observed empty directories may be trashed automatically.
    pub trash_tree_safe: Evidence<bool>,
    /// Proven per-item policy refusal, independent of scope completeness.
    pub projection_issue: Option<crate::SynchronizationProjectionIssue>,
    /// A revalidated replacement occupies a synchronized slot; the prior identity is absent.
    /// Directories and native references additionally require verified Portal admission.
    pub local_replacement: Evidence<bool>,
    /// Where the file of this item now is, once it replaced the file of another item and was
    /// confirmed as that one. It then says nothing against the absence of this item.
    pub displaced_by: Option<std::sync::Arc<Path>>,
    /// Configured absolute local synchronization root.
    pub local_root: PathRoot,
    /// Configured remote root identity.
    pub remote_root_id: RemoteId,
    /// Whether the local root is accessible now.
    pub local_root_available: bool,
    /// Whether the remote provider is available now.
    pub remote_available: bool,
    /// Resolved local destination parent, when supplied by a later context source.
    pub destination_local_parent: Evidence<Path>,
    /// Resolved remote destination parent, when known.
    pub destination_remote_parent_id: Evidence<RemoteId>,
    /// The deleted folder recorded for this deleted item was replaced by the resolved remote
    /// destination parent, because the provider does not restore folders.
    pub remote_parent_recreated: bool,
    /// Whether attaching this directory to the resolved remote destination would
    /// create a cycle. This is a captured graph fact, not move authorization.
    pub remote_move_cycle: Evidence<bool>,
    /// Set while another item still has the name that this one gets in the service.
    pub name_trade: Option<NameTrade>,
    /// Whether the record has to follow its file first: another item that left this path is still
    /// recorded here, or the file came back to where it was confirmed.
    pub misplaced: bool,
    /// Known remote destination collisions.
    pub destination_remote_matches: Evidence<Vec<RemoteId>>,
    ///
    /// The three sibling lists below describe a whole directory and are shared by every
    /// item in it, so their cost does not multiply with the directory's size.
    /// Raw names occupied by direct remote siblings.
    pub destination_remote_names: Evidence<std::sync::Arc<[String]>>,
    /// Direct remote siblings with a confirmed Inventory association.
    pub destination_remote_associations: Evidence<std::sync::Arc<[RemoteId]>>,
    /// Names currently occupying the corresponding local parent directory.
    pub destination_local_names: Evidence<std::sync::Arc<[String]>>,
    /// Whether the local destination is occupied, when checked.
    pub destination_local_occupied: Evidence<bool>,
}

/// How an item gets a name that another one is about to leave.
#[derive(Debug, Clone, PartialEq, Eq, Hash)]
pub(crate) enum NameTrade {
    /// The other item moves first.
    Wait,
    /// The other item moves first, and this one has its temporary name meanwhile.
    Hold,
    /// The items wait for each other, and this one gives way with a temporary name.
    Aside(String),
    /// This one has its temporary name, and the name it is meant to have is free.
    Take(String),
}

/// Provenance and coverage retained for the most recent observation.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Observations {
    /// Epoch sampled before the local capture started, never at delivery time.
    pub local_epoch: Option<u64>,
    /// Epoch sampled before the remote capture started, never at delivery time.
    pub remote_epoch: Option<u64>,
    /// Remote capture sequence, independent of provider cursors and wall-clock time.
    pub remote_generation: Option<u64>,
    /// Source of the observation most recently consolidated.
    pub latest_origin: crate::models::ObservationOrigin,
    /// Local scope coverage of the most recent observation.
    pub local_coverage: ObservationCoverage,
    /// Remote scope coverage of the most recent observation.
    pub remote_coverage: ObservationCoverage,
    /// Local scan generation when a producer supplies one.
    pub local_generation: Option<u64>,
    /// Time of the consolidated observation.
    pub observed_at: DateTime,
}

/// Complete, provider-neutral facts for one logical item, ready for pure analysis.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct File {
    /// Account, sync root, and known item identities.
    pub identity: crate::models::FileIdentity,
    /// Opaque proposed ID for an initial Operations write; not a persisted identity.
    pub registration_id: Option<crate::models::ItemId>,
    /// Current local observation; unobserved attributes stay explicit.
    pub local: LocalState,
    /// Current remote observation; unobserved attributes stay explicit.
    pub remote: RemoteState,
    /// Last baseline confirmed by an operation, or explicit availability state.
    pub baseline: Baseline,
    /// Observation provenance and scope coverage.
    pub observations: Observations,
    /// Current configured execution environment.
    pub environment: Environment,
    /// Explicit result of the account/root-scoped Inventory lookup.
    pub inventory_lookup: InventoryLookupStatus,
    /// Persisted operations relevant to recovery and analysis.
    pub pending_operations: Vec<PendingOperation>,
    /// Previously recorded unresolved conflict, if any.
    pub prior_conflict: Option<ConflictState>,
    /// Whether policy explicitly allows an initial association.
    pub initial_association_authorized: bool,
    /// Inventory revision used for future optimistic writes.
    pub inventory_revision: Option<u64>,
    /// Possible initial counterparts, never proof of a persisted identity or authorization.
    pub association_candidates: Vec<AssociationCandidate>,
}

/// Location correspondence gathered from current captures, without assigning identity.
#[derive(Debug, Clone, PartialEq, Hash, Eq)]
pub(crate) struct AssociationCandidate {
    pub local: LocalState,
    pub remote: RemoteState,
    /// Directory associations, not projected names alone, establish corresponding parents.
    pub parents_correspond: Evidence<bool>,
    /// The local side is the intact descriptor that a proven former connection wrote for
    /// this remote item, which no Inventory record holds yet.
    pub former: bool,
}

/// Selects one item of the current view.
pub(crate) enum ItemSelector {
    /// Logical identity assigned by Inventory.
    Item(crate::models::ItemId),
    /// Current relative local path.
    Path(crate::models::Path),
    /// Provider identity.
    Remote(crate::models::RemoteId),
}
