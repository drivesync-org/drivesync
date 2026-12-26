//! Provider-neutral observation envelopes and source-specific evidence.

use crate::models::{
    AccountId, Checksum, DateTime, Evidence, FileKind, FileState, LocalCapabilities, LocalIdentity,
    Path, ProviderId, RemoteCapabilities, RemoteId, SyncRootId,
};
use serde::{Deserialize, Serialize};
use std::sync::Arc;

/// One observation emitted to the Context, preserving local source provenance.
///
/// This value describes observed facts only. A scanner snapshot does not imply item creation,
/// and no observation variant represents an authorized synchronization command.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum Observation {
    /// Evidence collected from the local filesystem.
    Local {
        /// Distinguishes initial scanning from continuous watching.
        source: LocalObservationSource,
        /// Local filesystem evidence.
        data: LocalObservation,
    },
    /// Evidence collected from a configured remote provider.
    Remote(RemoteObservation),
    /// A full scoped round, including an empty or invalidated capture.
    Capture(Box<ScopeCapture>),
}

/// Origin of a local observation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum LocalObservationSource {
    /// Initial or deliberate filesystem scan.
    Scanner,
    /// Continuous filesystem watcher.
    Watcher,
}

/// Completeness of the declared scope examined by an observation producer.
#[derive(Debug, Clone, Copy, PartialEq, Hash, Eq, Serialize, Deserialize)]
pub(crate) enum ObservationCoverage {
    /// The declared scope was examined with sufficient coverage.
    Complete,
    /// Only part of the declared scope was examined.
    Partial,
    /// The declared scope could not be observed.
    Unavailable,
}

/// Local filesystem evidence for one item within a sync root.
///
/// This model contains no baseline, remote state, or synchronization decision. Paths are
/// relative to sync_root_id.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct LocalObservation {
    pub representation: Evidence<crate::placeholder::LocalRepresentation>,
    /// Synchronization root that scopes this local item.
    pub sync_root_id: Arc<SyncRootId>,
    /// Current observability state; only confirmed absence uses Absent.
    pub state: FileState,
    /// Current path relative to the synchronization root, when known.
    pub path: Option<Path>,
    /// Current item name evidence.
    pub name: Evidence<String>,
    /// Parent path relative to the synchronization root.
    pub parent: Evidence<Path>,
    /// Filesystem item kind.
    pub kind: Evidence<FileKind>,
    /// Auxiliary filesystem identity evidence.
    pub identity: Evidence<LocalIdentity>,
    /// File size in bytes when applicable.
    pub size: Evidence<u64>,
    /// Local content modification time (mtime), when available.
    pub modified_at: Evidence<DateTime>,
    /// Local metadata/state change time (ctime), not creation time.
    pub changed_at: Evidence<DateTime>,
    /// Content digest evidence.
    pub checksum: Evidence<Checksum>,
    /// Local operations the filesystem permits, when known.
    pub capabilities: Evidence<LocalCapabilities>,
    /// Time at which this evidence was read.
    pub observed_at: DateTime,
    /// Coverage of the local scope examined for this observation.
    pub coverage: ObservationCoverage,
    /// Paths this file was seen being renamed from, oldest first. A file saved by replacement
    /// and moved at once has a new identity, so only this tells where it belongs.
    #[serde(skip)]
    pub origins: Option<Arc<[Path]>>,
}

/// Isolation boundary that every item of one remote observer belongs to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ObservationScope {
    /// Account that owns the remote synchronization.
    pub account_id: AccountId,
    /// Provider identity selected from the account configuration.
    pub provider_id: ProviderId,
    /// Synchronization root that scopes the remote items.
    pub sync_root_id: SyncRootId,
}

impl ObservationScope {
    /// Matches no configured scope: a stored observation carries none until the observer
    /// that owns the store assigns its own.
    fn unassigned() -> Arc<Self> {
        Arc::new(Self {
            account_id: AccountId(String::new()),
            provider_id: ProviderId(String::new()),
            sync_root_id: SyncRootId(String::new()),
        })
    }
}

/// Provider-neutral remote evidence for one item within an account and sync root.
///
/// Provider-specific API models do not cross this boundary. A missing remote identifier stays
/// explicit.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct RemoteObservation {
    /// Scope shared by every item of the observer.
    #[serde(skip, default = "ObservationScope::unassigned")]
    pub scope: Arc<ObservationScope>,
    /// Remote item observability state.
    pub state: FileState,
    /// Provider item identifier when supplied.
    pub remote_id: Option<RemoteId>,
    /// Remote item name evidence.
    pub name: Evidence<String>,
    /// Parent provider identifiers.
    pub parents: Evidence<Vec<RemoteId>>,
    /// Provider MIME type evidence.
    pub mime_type: Evidence<String>,
    /// Item size in bytes when applicable.
    pub size: Evidence<u64>,
    /// Content digest evidence when supported by the provider.
    pub checksum: Evidence<Checksum>,
    /// Provider item version evidence.
    pub version: Evidence<u64>,
    /// Remote content modification time.
    pub modified_time: Evidence<DateTime>,
    /// Whether the provider reports the item in its trash.
    pub trashed: Evidence<bool>,
    /// Remote operations the provider permits, when known.
    pub capabilities: Evidence<RemoteCapabilities>,
    /// Time at which this evidence was read.
    pub observed_at: DateTime,
    /// Coverage of the remote scope relevant to this observation.
    pub coverage: ObservationCoverage,
}

impl LocalObservation {
    /// Whether two reads carry the same evidence. Collection times are not evidence: they
    /// change on every read. Compares by reference, without allocating.
    pub(crate) fn same_evidence(&self, other: &Self) -> bool {
        let Self {
            representation,
            sync_root_id,
            state,
            path,
            name,
            parent,
            kind,
            identity,
            size,
            modified_at,
            changed_at,
            checksum,
            capabilities,
            observed_at: _,
            coverage,
            origins,
        } = self;
        *representation == other.representation
            && *sync_root_id == other.sync_root_id
            && *state == other.state
            && *path == other.path
            && *name == other.name
            && *parent == other.parent
            && *kind == other.kind
            && *identity == other.identity
            && *size == other.size
            && *modified_at == other.modified_at
            && *changed_at == other.changed_at
            && *checksum == other.checksum
            && *capabilities == other.capabilities
            && *coverage == other.coverage
            && *origins == other.origins
    }
}

impl RemoteObservation {
    /// Whether two reads carry the same evidence. Collection times are not evidence:
    /// they change on every read. Compares by reference, without allocating.
    pub(crate) fn same_evidence(&self, other: &Self) -> bool {
        let Self {
            scope,
            state,
            remote_id,
            name,
            parents,
            mime_type,
            size,
            checksum,
            version,
            modified_time,
            trashed,
            capabilities,
            observed_at: _,
            coverage,
        } = self;
        *scope == other.scope
            && *state == other.state
            && *remote_id == other.remote_id
            && *name == other.name
            && *parents == other.parents
            && *mime_type == other.mime_type
            && *size == other.size
            && *checksum == other.checksum
            && *version == other.version
            && *modified_time == other.modified_time
            && *trashed == other.trashed
            && *capabilities == other.capabilities
            && *coverage == other.coverage
    }
}

/// A round is ordered by a source-local generation, never by wall-clock time.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct ScopeCapture {
    /// Engine invalidation epoch captured before collection starts.
    pub collect_epoch: u64,
    /// All configured identities and roots must match the receiving Context.
    pub account_id: AccountId,
    pub provider_id: ProviderId,
    pub sync_root_id: SyncRootId,
    /// Absolute configured local root, unlike item-relative paths.
    pub local_root: Path,
    pub remote_root_id: RemoteId,
    /// Strictly increasing for this source within a Context lifetime.
    pub generation: u64,
    /// Partial/unavailable captures replace prior evidence without proving absence.
    pub coverage: ObservationCoverage,
    /// Diagnostic completion time, never used to order generations.
    pub observed_at: DateTime,
    pub entries: CaptureEntries,
}

/// Source-specific snapshots; remote departures are explicit per-item probe results. The
/// observer that read an item keeps the same allocation as the base of its next round.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum CaptureEntries {
    Local(Arc<Vec<Arc<LocalObservation>>>),
    Remote(Arc<Vec<Arc<RemoteObservation>>>),
}

#[cfg(test)]
impl CaptureEntries {
    pub(crate) fn local(entries: Vec<LocalObservation>) -> Self {
        Self::Local(Arc::new(entries.into_iter().map(Arc::new).collect()))
    }
    pub(crate) fn remote(entries: Vec<RemoteObservation>) -> Self {
        Self::Remote(Arc::new(entries.into_iter().map(Arc::new).collect()))
    }
}
