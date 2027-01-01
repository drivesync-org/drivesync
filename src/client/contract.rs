//! D-Bus contract between the synchronization service and its interfaces.
//!
//! Every method takes one string, the JSON array of its arguments, and returns one
//! string, the JSON of its result. Results that can fail carry the Engine's sanitized
//! error inside that JSON, so clients keep the same error kinds as in process. Views are
//! not pushed: `ViewChanged` names the scope that changed and clients read it when they
//! want it, so a slow or closed interface costs the service nothing.
use serde::{de::DeserializeOwned, Serialize};

/// Object path of the Engine service, under the application's own bus name.
pub(crate) const PATH: &str = "/com/rtosta/DriveSync/Engine";
/// Versioned interface name; incompatible changes get a new number.
pub(crate) const INTERFACE: &str = "com.rtosta.DriveSync.Engine1";
/// Signal carrying the scope of a changed view: empty for the whole Engine, otherwise
/// the account id.
pub(crate) const VIEW_CHANGED: &str = "ViewChanged";

/// Stops synchronization safely and ends the service; answered before it stops.
pub(crate) const QUIT: &str = "Quit";

/// Desktop duties of the service that the interface changes: the folder published for
/// an account, the privacy of the indicator, the logos on folders and the account metadata.
pub(crate) const PUBLISH_ROOT: &str = "PublishRoot";
pub(crate) const SHARE_DETAILS: &str = "ShareDetails";
pub(crate) const SHOW_SERVICE_LOGOS: &str = "ShowServiceLogos";
pub(crate) const SHOW_FOLDER_STATUS: &str = "ShowFolderStatus";
pub(crate) const ACCOUNTS_CHANGED: &str = "AccountsChanged";

/// Application duties of the service that every interface shares, so that no
/// interface keeps its own copy of the saved choices: the contract version, the
/// stored preferences and each account's completed configuration.
pub(crate) const CAPABILITIES: &str = "Capabilities";
pub(crate) const PREFERENCES: &str = "Preferences";
pub(crate) const SET_PREFERENCES: &str = "SetPreferences";
pub(crate) const SAVED_CONFIGURATION: &str = "SavedConfiguration";
pub(crate) const SAVE_CONFIGURATION: &str = "SaveConfiguration";
pub(crate) const LEFTOVER_ITEMS: &str = "LeftoverItems";
pub(crate) const REMOVE_CONFIGURATION: &str = "RemoveConfiguration";
pub(crate) const PREPARE_DEFAULT_FOLDER: &str = "PrepareDefaultFolder";
/// Published version that replaces the running one, or null.
pub(crate) const AVAILABLE_VERSION: &str = "AvailableVersion";
pub(crate) const APPLICATION_METHODS: &[&str] = &[
    CAPABILITIES,
    PREFERENCES,
    SET_PREFERENCES,
    SAVED_CONFIGURATION,
    SAVE_CONFIGURATION,
    LEFTOVER_ITEMS,
    REMOVE_CONFIGURATION,
    PREPARE_DEFAULT_FOLDER,
    AVAILABLE_VERSION,
];

/// Methods served by the service, with their D-Bus names.
pub(crate) const METHODS: &[&str] = &[
    QUIT,
    PUBLISH_ROOT,
    SHARE_DETAILS,
    SHOW_SERVICE_LOGOS,
    SHOW_FOLDER_STATUS,
    ACCOUNTS_CHANGED,
    CAPABILITIES,
    PREFERENCES,
    SET_PREFERENCES,
    SAVED_CONFIGURATION,
    SAVE_CONFIGURATION,
    LEFTOVER_ITEMS,
    REMOVE_CONFIGURATION,
    PREPARE_DEFAULT_FOLDER,
    AVAILABLE_VERSION,
    "ListAccounts",
    "UpdateAccount",
    "DisconnectAccount",
    "BeginSignIn",
    "BeginSignInWithCredentials",
    "ValidateCredentials",
    "FinishSignIn",
    "CancelSignIn",
    "RemoteFolder",
    "RemoteFolderRoot",
    "ListRemoteFolders",
    "ConfigureSynchronization",
    "ConfigureSelectedFolders",
    "SelectedFolders",
    "StopSynchronization",
    "SynchronizationStatus",
    "SetPerformance",
    "SynchronizationView",
    "AccountSynchronizationView",
    "SynchronizationFailureDetails",
    "RetryVerification",
    "UnlockCredentials",
    "CompareAgain",
    "DismissProblem",
    "RecentSynchronizationActivity",
    "ListConflicts",
    "ConflictResolutionStatus",
    "ResolveConflict",
    "PendingDeletions",
    "AnswerDeletions",
    "MaterializePath",
    "NativeReferenceUrl",
];

/// Introspection data for [`INTERFACE`].
pub(crate) fn xml() -> String {
    let methods: String = METHODS
        .iter()
        .map(|name| {
            format!(
                "<method name='{name}'><arg type='s' name='arguments' direction='in'/>\
                 <arg type='s' name='result' direction='out'/></method>"
            )
        })
        .collect();
    format!(
        "<node><interface name='{INTERFACE}'>{methods}\
         <signal name='{VIEW_CHANGED}'><arg type='s' name='scope'/></signal>\
         </interface></node>"
    )
}

pub(crate) fn encode<T: Serialize>(value: &T) -> Option<String> {
    serde_json::to_string(value).ok()
}

pub(crate) fn decode<T: DeserializeOwned>(json: &str) -> Option<T> {
    serde_json::from_str(json).ok()
}
