//! Stable, credential-free synchronization lifecycle and status boundary for applications.
use crate::models::{AccountId, DateTime, ItemId, Path, RemoteId};
use tokio::sync::watch;

/// One account's configured local and remote synchronization roots.
/// Starting activates read-only observation producers and the existing coordination contracts.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct StartSynchronizationRequest {
    /// Defer content retrieval for new remote files; never evict local content.
    pub on_demand: bool,
    pub account_id: AccountId,
    pub local_root: Path,
    pub remote_root_id: RemoteId,
}
/// One cloud folder chosen for an account, synchronized with a folder of its own.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SelectedFolder {
    /// Identifies this choice for as long as the folder stays selected. A folder that is chosen
    /// again after it was removed needs a new one: what its files were before no longer counts,
    /// so files deleted in between are never taken for deletions to repeat on the other side.
    pub id: String,
    /// Plain name, different for each folder of the account. The paths that the account uses for
    /// what is in this folder start with it, whatever the local folder is called.
    pub name: String,
    /// Existing local folder, anywhere on this computer and apart from every other one.
    pub local_root: Path,
    /// The same cloud folder cannot be selected twice.
    pub remote_root_id: RemoteId,
}
/// Every cloud folder chosen for an account. Each one is synchronized apart, with the same
/// preferences. `local_root` is the folder that the account proposes for them. It is not synchronized
/// itself, and a selected folder may be somewhere else.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SelectedFoldersRequest {
    pub account_id: AccountId,
    pub local_root: Path,
    pub on_demand: bool,
    pub folders: Vec<SelectedFolder>,
}
/// Folders that did not start. The others are synchronized regardless of them.
#[derive(Debug, Clone, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub struct SelectedFoldersResult {
    pub failures: Vec<SelectedFolderFailure>,
}
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SelectedFolderFailure {
    pub name: String,
    pub error: crate::EngineError,
}
/// State of each selected folder of an account, which its joined view does not tell apart.
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct SelectedFoldersView {
    pub local_root: Path,
    pub folders: Vec<SelectedFolderView>,
    /// Items that went from one folder to another since the account was configured, oldest first.
    pub moves: Vec<FolderMove>,
}
#[derive(Debug, Clone, serde::Serialize, serde::Deserialize)]
pub struct SelectedFolderView {
    pub id: String,
    pub name: String,
    pub local_root: Path,
    pub remote_root_id: RemoteId,
    pub state: crate::sync_view::State,
}
/// What happened to items that the user, or the service, took to another selected folder.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum FolderMoveKind {
    /// They are in the new folder on both sides, and in the trash of the old one.
    Moved,
    /// They were only available on demand, so they went back. Nothing changed in the cloud.
    Returned,
}
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct FolderMove {
    /// Grows with each move. The same number can come again with more items.
    pub id: u64,
    pub kind: FolderMoveKind,
    /// The outermost item, when there is more than one.
    pub name: String,
    pub items: usize,
    /// Names of the selected folders. A returned item is again in `from`.
    pub from: String,
    pub to: String,
}
/// User-visible effect of a confirmed synchronization operation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum RecentActivityKind {
    Materialize,
    Upload,
    Download,
    Update,
    Rename,
    Move,
    Trash,
    CreateFolder,
    ProjectShortcut,
}

/// Historical facts captured by the operation, scoped to the active synchronization roots.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct RecentActivity {
    pub kind: RecentActivityKind,
    pub name: String,
    pub size: Option<u64>,
    pub confirmed_at: DateTime,
}

/// Account-facing lifecycle, independent of any provider or GUI toolkit.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum SynchronizationState {
    Idle,
    Running,
    Waiting,
    Stopped,
    Failed,
}
/// Actual current work, including the functional initial local scan.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum SynchronizationActivity {
    None,
    Observing,
    Scanning,
    /// Reading a full or paginated inventory from the remote provider.
    ScanningRemote,
    Analyzing,
    /// Checking a durable operation against current evidence after an interruption.
    Recovering,
    Uploading,
    Downloading,
    Applying,
    /// Applying a name-only change to an existing replica.
    Renaming,
    /// Applying a parent change to an existing replica.
    Moving,
    /// Creating a directory replica.
    CreatingDirectory,
    /// Creating or updating a derived Workspace shortcut on the computer.
    ProjectingWorkspace,
    /// Moving an associated replica to recoverable trash.
    TrashingLocal,
    TrashingRemote,
}
/// Display-safe identity; paths retain platform-native bytes.
#[derive(
    Debug, Clone, PartialEq, Eq, PartialOrd, Ord, serde::Serialize, serde::Deserialize, Hash,
)]
pub struct SynchronizationItem {
    pub item_id: Option<ItemId>,
    pub local_path: Option<Path>,
    /// Observed name when a local path is unavailable.
    pub display_name: Option<String>,
    pub remote_id: Option<RemoteId>,
}
/// Completed, durably confirmed steps within the current item's plan, not transfer bytes.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SynchronizationProgress {
    pub completed: u64,
    pub total: u64,
}
/// Stable blocker categories; callers should localize these rather than backend diagnostics.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum SynchronizationIssueKind {
    Deferred,
    DeferredFor(SynchronizationWait),
    Conflict,
    AdoptionRequired,
    DeletionConfirmation,
    DeletionDeclined,
    Unsupported(Option<SynchronizationProjectionIssue>),
    InvalidInput,
    OperationFailed,
    PreconditionFailed,
    RecoveryRequired,
    WorkerFailed,
    TrashRefused,
    TrashRecoveryRequired,
}
/// Evidence the worker needs before it can continue.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum SynchronizationWait {
    LocalObservation,
    RemoteObservation,
    FreshObservations,
    CompleteObservations,
    /// The item left one selected folder for another of the same account, which does not hold
    /// it on both sides yet. Nothing is removed until it does.
    OtherFolder,
    /// A confirmed item is awaiting enough current evidence to verify its state.
    ItemVerification {
        source: SynchronizationVerificationSource,
        confirmed_action: Option<SynchronizationConfirmedAction>,
    },
}

/// Side whose current evidence is insufficient for verification.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum SynchronizationVerificationSource {
    Local,
    Remote,
    Both,
    Unspecified,
}

/// The last confirmed operation when it was a file transfer or folder creation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum SynchronizationConfirmedAction {
    Download,
    Upload,
    CreateLocalDirectory,
    CreateRemoteDirectory,
}

/// Why a file could not be represented or verified for synchronization.
#[derive(Debug, Clone, Copy, PartialEq, Hash, Eq, serde::Serialize, serde::Deserialize)]
pub enum SynchronizationProjectionIssue {
    SpecialLocalFile,
    InvalidLocalName,
    InvalidRemoteName,
    DriveShortcut,
    UnsupportedDriveType,
    NameCollision,
    OccupiedWorkspacePath,
    MissingRemoteContentEvidence,
}

/// Current blocker without credentials, raw server text, or observation payloads.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SynchronizationIssue {
    pub kind: SynchronizationIssueKind,
    pub retryable: bool,
}
/// Public identity of the operation currently dispatched to the executor.
/// This does not imply byte telemetry or a lossless sequence of operation events.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SynchronizationOperation {
    pub id: String,
    pub item_id: ItemId,
    pub display_name: Option<String>,
    /// This download follows a verified registration of a newly observed remote identity.
    pub newly_observed_remote: bool,
    /// This upload follows a verified registration of a newly observed local identity.
    pub newly_observed_local: bool,
    /// The operation replaces the content of an existing local replica.
    /// Downloading covers transfer and verification. Applying denotes a verified,
    /// persisted update while observations are refreshed.
    pub updates_local_content: bool,
    /// Replaces an existing Drive replica. Applying denotes a verified, persisted update.
    pub updates_remote_content: bool,
    /// Name change on the destination replica. Applying denotes a verified, persisted rename.
    pub rename: Option<SynchronizationRename>,
    /// Parent change on the destination replica. Applying denotes a verified, persisted move.
    pub movement: Option<SynchronizationMove>,
    /// Derived Workspace shortcut action. Applying denotes a verified, persisted operation.
    pub workspace_shortcut: Option<WorkspaceShortcutActivity>,
    /// Directory creation destination. Applying denotes a verified, persisted creation.
    pub directory_creation: Option<SynchronizationDirectoryDestination>,
    /// Trash destination. Applying denotes a verified, persisted trash operation.
    pub trash: Option<SynchronizationTrashDestination>,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum WorkspaceShortcutActivity {
    Create,
    Update,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum SynchronizationTrashDestination {
    Local,
    Remote,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum SynchronizationDirectoryDestination {
    Local,
    Remote,
}
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SynchronizationMove {
    pub origin: SynchronizationMoveOrigin,
    /// Source directory relative to the synchronized root.
    pub source_parent: std::path::PathBuf,
    /// Destination directory relative to the synchronized root.
    pub destination_parent: std::path::PathBuf,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum SynchronizationMoveOrigin {
    Local,
    Remote,
}
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SynchronizationRename {
    pub origin: SynchronizationRenameOrigin,
    pub previous_name: String,
    pub new_name: String,
}
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum SynchronizationRenameOrigin {
    Local,
    Remote,
}
/// Complete source readings collected after the effects awaiting verification.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SynchronizationVerification {
    pub local_read: bool,
    pub remote_read: bool,
}
/// Read-only collection stage, independent of operations awaiting confirmation.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum SynchronizationScanState {
    Reading,
    Complete,
    RetryScheduled,
    Failed,
}
/// Latest source position; counts describe collection, never synchronized items.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SynchronizationScan {
    pub state: SynchronizationScanState,
    /// Relative folder or item path, when resolved by the source.
    pub path: Option<Path>,
    pub items: u64,
    pub pages: u64,
    pub retry_at: Option<DateTime>,
}
/// Last item actually passed to the pure Analyzer; not necessarily still executing.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SynchronizationAnalysis {
    pub item: SynchronizationItem,
    pub kind: Option<crate::models::FileKind>,
    pub origin: crate::models::ObservationOrigin,
    pub analyzed_items: u64,
}
/// Independent, coalescing source and analysis telemetry for this account only.
#[derive(Debug, Clone, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub struct SynchronizationWork {
    pub local: Option<SynchronizationScan>,
    pub remote: Option<SynchronizationScan>,
    pub analysis: Option<SynchronizationAnalysis>,
}
/// Attribute whose current evidence still prevents an item from being verified.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum SynchronizationAttribute {
    Existence,
    Kind,
    Content,
    Name,
    Parent,
    Trashed,
}
/// One missing comparison, without exposing internal diagnostics or provider payloads.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SynchronizationMissingEvidence {
    pub source: SynchronizationVerificationSource,
    pub attribute: SynchronizationAttribute,
}
/// An unresolved item, tracked independently of transient source and analysis states.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SynchronizationPending {
    pub item: SynchronizationItem,
    pub issue: SynchronizationIssue,
    /// First publication of this item's current wait reason, not the latest refresh time.
    pub since: DateTime,
    pub missing: Vec<SynchronizationMissingEvidence>,
    /// What was interrupted, while its result is not known.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub interruption: Option<SynchronizationInterruption>,
}
/// An operation whose result is not known.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SynchronizationInterruption {
    pub activity: SynchronizationActivity,
    /// `None` until the result was checked once.
    pub reason: Option<SynchronizationUncertainty>,
}
/// Why the result of an interrupted operation could not be established.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum SynchronizationUncertainty {
    /// The service did not tell whether it has the change.
    Unconfirmed,
    /// The item changed after the operation started.
    ItemChanged,
    /// Something else is where the result should be.
    DestinationChanged,
    /// The folder of the item changed.
    FolderChanged,
    /// The record of the operation does not match the current configuration.
    RecordMismatch,
}
impl SynchronizationPending {
    /// Whether the item is only reported: DriveSync never synchronizes it and waits for nothing.
    pub fn skipped(&self) -> bool {
        skipped(&self.item, &self.issue)
    }
}
/// A symbolic link or special file that stands for nothing in the service. One that took the place
/// of a synchronized item is a problem of that item.
pub(crate) fn skipped(item: &SynchronizationItem, issue: &SynchronizationIssue) -> bool {
    item.remote_id.is_none()
        && issue.kind
            == SynchronizationIssueKind::Unsupported(Some(
                SynchronizationProjectionIssue::SpecialLocalFile,
            ))
}
/// Latest account-scoped synchronization state. Idle does not assert whole-tree convergence.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SynchronizationStatus {
    pub account_id: AccountId,
    pub work: SynchronizationWork,
    pub pending: Option<SynchronizationPending>,
    pub state: SynchronizationState,
    pub activity: SynchronizationActivity,
    pub current_item: Option<SynchronizationItem>,
    pub current_operation: Option<SynchronizationOperation>,
    pub progress: Option<SynchronizationProgress>,
    /// Readings for the current post-operation check, independent of transfer progress.
    pub verification: Option<SynchronizationVerification>,
    pub issue: Option<SynchronizationIssue>,
    pub updated_at: DateTime,
}
impl SynchronizationStatus {
    pub(crate) fn new(account_id: AccountId, state: SynchronizationState) -> Self {
        Self {
            account_id,
            work: SynchronizationWork::default(),
            pending: None,
            state,
            activity: SynchronizationActivity::None,
            current_item: None,
            current_operation: None,
            progress: None,
            verification: None,
            issue: None,
            updated_at: crate::orchestrator::timestamp(),
        }
    }
}
/// Coalescing latest-state subscription. Awaiting changes does not require a caller Tokio runtime.
/// Dropping a subscription stops listening without stopping the account's worker.
pub struct SynchronizationSubscription {
    pub(crate) receiver: watch::Receiver<SynchronizationStatus>,
}
impl SynchronizationSubscription {
    /// Reads the latest state and marks it observed by this subscriber.
    pub fn current(&mut self) -> SynchronizationStatus {
        self.receiver.borrow_and_update().clone()
    }
    /// Waits for a newer snapshot; None means the worker's publication channel has closed.
    pub async fn changed(&mut self) -> Option<SynchronizationStatus> {
        self.receiver.changed().await.ok()?;
        Some(self.current())
    }
}
/// Lifecycle failures without provider or storage implementation details.
#[derive(Debug, Clone, Copy, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub enum SynchronizationErrorKind {
    InvalidConfiguration,
    AccountUnavailable,
    UnsupportedProvider,
    InventoryUnavailable,
    LocalRootUnavailable,
    LocalRootIdentityChanged,
    AlreadyRunning,
    RootInUse,
    NotStarted,
    Stopped,
    InvalidObservation,
    MaterializationFailed,
    /// The user cancelled the requested download.
    MaterializationCancelled,
    /// An operation on the item runs or was interrupted and has to be settled first.
    ChangeUnfinished,
}

/// Convergence proof for complete captured source rounds at a specific effect epoch.
/// This is not a promise that external files cannot change after the captured horizon.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct SynchronizationAudit {
    /// Exact configured scope whose captured horizon was audited.
    pub roots: StartSynchronizationRequest,
    pub initial_complete: bool,
    pub coverage_complete: bool,
    pub epoch: u64,
    pub local_entries: usize,
    pub remote_entries: usize,
    pub inventory_items: usize,
    pub converged_items: usize,
    /// Records deliberately preserved by the selected one-way or deletion policy.
    pub ignored_items: usize,
    pub preferences: crate::SynchronizationPreferences,
    pub unconfirmed_operations: usize,
    pub unresolved_conflicts: usize,
}

/// Code of the [`SynchronizationFailureDetail`] that explains why reading the remote folder
/// is being retried. It is present only until a complete reading succeeds.
pub const REMOTE_READ_FAILURE: &str = "RemoteReadFailed";

/// Code of the [`SynchronizationFailureDetail`] that takes the place of
/// [`REMOTE_READ_FAILURE`] while the keyring that holds the account's credentials is locked.
/// [`crate::Engine::unlock_credentials`] lets the user unlock it.
pub const KEYRING_LOCKED: &str = "KeyringLocked";

/// Code of the [`SynchronizationFailureDetail`] of a verification that stopped without an
/// error, also after reading everything again. It is present until the verification finishes
/// or [`crate::Engine::retry_verification`] starts another one.
pub const VERIFICATION_UNFINISHED: &str = "VerificationUnfinished";

/// Code of the [`SynchronizationFailureDetail`] that records a verification which stopped
/// earlier in this session and was started again automatically.
pub const VERIFICATION_REPEATED: &str = "VerificationRepeated";

/// A session initialization failure or bounded recent execution failure. Execution
/// history may already be resolved; initialization failure lasts until admission succeeds.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SynchronizationFailureDetail {
    pub item: SynchronizationItem,
    pub code: String,
    /// Engine-generated context; never includes credentials or provider response bodies.
    pub message: String,
}
