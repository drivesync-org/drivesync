//! Public synchronization contracts and immutable views for application consumers.
//! Functional convergence is distinct from worker activity; idle does not prove synchronization.

mod contracts;
pub(crate) use contracts::skipped;
pub use contracts::*;
pub mod sync_view;

mod preferences;
pub use preferences::*;

mod performance;
pub use performance::*;

mod pause;
pub use pause::*;
