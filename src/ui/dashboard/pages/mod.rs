//! Complete dashboard destinations and their private elements.
mod conflicts;
pub(in crate::ui::dashboard) mod diagnostic;
mod duplicate_names;
pub(in crate::ui::dashboard) mod home;
mod remedies;
pub(in crate::ui::dashboard) mod synchronization;

#[cfg(test)]
pub(super) use conflicts::screenshot_conflicts;
