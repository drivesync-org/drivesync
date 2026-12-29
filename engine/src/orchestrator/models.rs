//! Private coordination scope and outcomes. No alternate synchronization file model.
use super::{analyzer::DecisionStatus, operations::models::OperationResult};
use crate::{
    models::{ProviderId, SyncRootId},
    synchronization::StartSynchronizationRequest,
};
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct OrchestratorConfig {
    pub verified_portal_root: bool,
    pub preferences: crate::SynchronizationPreferences,
    pub expected_root_identity: Option<crate::models::LocalIdentity>,
    pub trash_propagation_authorized: bool,
    pub initial_association_authorized: bool,
    /// Earlier connections whose descriptors in this root may be associated again.
    pub former: Option<std::sync::Arc<crate::placeholder::FormerConnections>>,
    /// The hidden folders left out, unless this session synchronizes them too.
    pub hidden: Option<std::sync::Arc<crate::hidden::HiddenFolders>>,
    pub roots: StartSynchronizationRequest,
    pub sync_root_id: SyncRootId,
    pub provider_id: ProviderId,
}
/// Retained only for an individual processing call, not a second persistent queue.
#[derive(Debug)]
pub(super) struct ProcessingOutcome {
    pub decision: DecisionStatus,
    pub results: Vec<OperationResult>,
}
