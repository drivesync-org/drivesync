//! Engine-wide performance parameters shared by every synchronization session.
use std::{
    num::{NonZeroU64, NonZeroUsize},
    time::Duration,
};

/// Seconds accepted for the periodic local check. Filesystem events and explicit
/// refresh requests still wake the local detector immediately.
pub const LOCAL_CHECK_INTERVALS: [u64; 6] = [2, 5, 10, 15, 30, 60];
/// Seconds accepted between routine remote change queries. Pagination,
/// recovery retries and explicit refresh requests keep their own timing.
pub const REMOTE_CHECK_INTERVALS: [u64; 7] = [5, 10, 15, 30, 60, 120, 300];
/// Accepted per-account limits for simultaneous synchronization effects.
pub const CONCURRENT_OPERATION_LIMITS: [usize; 4] = [1, 2, 4, 8];
/// Smallest accepted transfer limit, in bytes per second.
pub const MIN_TRANSFER_LIMIT: u64 = 16 * 1024;
/// Largest accepted transfer limit, in bytes per second.
pub const MAX_TRANSFER_LIMIT: u64 = 10 * 1024 * 1024 * 1024;

/// Operational parameters owned by the Engine. `Default` is the Engine's
/// reference behavior; clients should not duplicate these values.
///
/// Changes apply to running sessions without restarting them: a lower operation
/// limit only delays new admissions, and transfers in progress are never interrupted.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct PerformanceSettings {
    /// Wait between routine local scans when no filesystem event arrives.
    pub local_check_interval: Duration,
    /// Wait between routine remote change queries after a complete round.
    pub remote_check_interval: Duration,
    /// Maximum simultaneous effects in each account session; not a thread count.
    pub max_concurrent_operations: NonZeroUsize,
    /// Aggregate download rate across all accounts, in bytes per second.
    /// `None` is unlimited. Metadata and authentication requests are never limited.
    pub download_limit: Option<NonZeroU64>,
    /// Aggregate upload rate across all accounts, in bytes per second.
    pub upload_limit: Option<NonZeroU64>,
}

impl Default for PerformanceSettings {
    fn default() -> Self {
        Self {
            local_check_interval: Duration::from_secs(2),
            remote_check_interval: Duration::from_secs(15),
            max_concurrent_operations: NonZeroUsize::new(4).unwrap(),
            download_limit: None,
            upload_limit: None,
        }
    }
}

impl PerformanceSettings {
    /// Whether every value belongs to its accepted set or range.
    pub fn is_valid(&self) -> bool {
        let seconds = |value: Duration| (value.subsec_nanos() == 0).then_some(value.as_secs());
        let rate = |limit: Option<NonZeroU64>| {
            limit.is_none_or(|value| {
                (MIN_TRANSFER_LIMIT..=MAX_TRANSFER_LIMIT).contains(&value.get())
            })
        };
        seconds(self.local_check_interval).is_some_and(|s| LOCAL_CHECK_INTERVALS.contains(&s))
            && seconds(self.remote_check_interval)
                .is_some_and(|s| REMOTE_CHECK_INTERVALS.contains(&s))
            && CONCURRENT_OPERATION_LIMITS.contains(&self.max_concurrent_operations.get())
            && rate(self.download_limit)
            && rate(self.upload_limit)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn default_is_valid_and_matches_reference_behavior() {
        let value = PerformanceSettings::default();
        assert!(value.is_valid());
        assert_eq!(value.local_check_interval, Duration::from_secs(2));
        assert_eq!(value.remote_check_interval, Duration::from_secs(15));
        assert_eq!(value.max_concurrent_operations.get(), 4);
        assert_eq!((value.download_limit, value.upload_limit), (None, None));
    }

    #[test]
    fn rejects_values_outside_accepted_sets() {
        let base = PerformanceSettings::default();
        for invalid in [
            PerformanceSettings {
                local_check_interval: Duration::from_secs(3),
                ..base
            },
            PerformanceSettings {
                local_check_interval: Duration::from_millis(2500),
                ..base
            },
            PerformanceSettings {
                remote_check_interval: Duration::from_secs(1),
                ..base
            },
            PerformanceSettings {
                max_concurrent_operations: NonZeroUsize::new(3).unwrap(),
                ..base
            },
            PerformanceSettings {
                download_limit: NonZeroU64::new(MIN_TRANSFER_LIMIT - 1),
                ..base
            },
            PerformanceSettings {
                upload_limit: NonZeroU64::new(MAX_TRANSFER_LIMIT + 1),
                ..base
            },
        ] {
            assert!(!invalid.is_valid(), "{invalid:?}");
        }
        assert!(PerformanceSettings {
            download_limit: NonZeroU64::new(MIN_TRANSFER_LIMIT),
            upload_limit: NonZeroU64::new(MAX_TRANSFER_LIMIT),
            ..base
        }
        .is_valid());
    }
}
