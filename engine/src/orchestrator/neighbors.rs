//! What a session of a selected folder asks about the other folders of its account.
//!
//! Every folder is analyzed alone, so an item that the user moves to another selected folder
//! looks deleted here and new there. Before such a deletion is proposed, the account manager
//! tells whether the item is safe in the other folder. A session that is the only one of its
//! account has nobody to ask.
use crate::{detectors::File, models::OperationAction};
use std::{future::Future, pin::Pin, sync::Arc};

/// Where an item that left this folder is now.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum Departure {
    /// Not in another folder, as far as it can be told: the usual deletion rules apply.
    Unrelated,
    /// Another folder holds it on both sides, so this deletion loses nothing.
    Moved,
    /// It is, or may be, on its way to another folder. Nothing is decided yet.
    Unsettled,
    /// Another folder shows the same remote item, which the deletion would take from it.
    Keep,
}

/// Filled before the session starts reading, and empty for a folder without neighbors.
pub(crate) type Slot = Arc<std::sync::OnceLock<Arc<dyn Neighbors>>>;

pub(crate) trait Neighbors: Send + Sync {
    /// Where the item of `file` went, for a deletion planned as `action`.
    fn departure(
        &self,
        file: Arc<File>,
        action: OperationAction,
    ) -> Pin<Box<dyn Future<Output = Departure> + Send>>;

    /// Whether the new folder of `file` waits for references inside it to return to the folder
    /// that they came from, so that the service does not get a folder that only passes by.
    fn returning(&self, file: Arc<File>) -> Pin<Box<dyn Future<Output = bool> + Send>>;
}
