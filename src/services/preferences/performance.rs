//! Performance choices and their translation to Engine settings.
use drivesync_engine::{AutomaticPause, PauseReason, PerformanceSettings};
use std::num::{NonZeroU64, NonZeroUsize};
use std::time::Duration;

/// `Automatic` always uses the Engine defaults; custom values are kept meanwhile.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) enum PerformanceMode {
    #[default]
    Automatic,
    Custom,
}

#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) enum RateUnit {
    KiB,
    #[default]
    MiB,
}

impl RateUnit {
    pub(crate) const ALL: [RateUnit; 2] = [Self::KiB, Self::MiB];

    pub(crate) fn bytes(self) -> u64 {
        match self {
            Self::KiB => 1024,
            Self::MiB => 1024 * 1024,
        }
    }

    pub(crate) fn label(self) -> &'static str {
        match self {
            Self::KiB => "KiB/s",
            Self::MiB => "MiB/s",
        }
    }

    /// Accepted amounts in this unit, derived from the Engine range.
    pub(crate) fn range(self) -> (u64, u64) {
        (
            drivesync_engine::MIN_TRANSFER_LIMIT.div_ceil(self.bytes()),
            drivesync_engine::MAX_TRANSFER_LIMIT / self.bytes(),
        )
    }
}

/// One direction's limit. The amount is kept while the limit is off.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct TransferLimit {
    pub enabled: bool,
    /// Amount in `unit`; `None` until the user chooses one.
    pub amount: Option<NonZeroU64>,
    pub unit: RateUnit,
}

/// Amount shown before the user chooses one. Presentation only: no limit applies
/// until the user enables it.
pub(crate) const INITIAL_TRANSFER_AMOUNT: u64 = 1;

impl TransferLimit {
    pub(crate) fn amount_or_initial(&self) -> u64 {
        self.amount
            .map_or(INITIAL_TRANSFER_AMOUNT, NonZeroU64::get)
            .clamp(self.unit.range().0, self.unit.range().1)
    }

    fn bytes_per_second(&self) -> Option<NonZeroU64> {
        self.enabled
            .then(|| NonZeroU64::new(self.amount_or_initial().checked_mul(self.unit.bytes())?))
            .flatten()
    }
}

/// System conditions that suspend automatic synchronization when enabled.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct PausePolicy {
    pub on_metered_network: bool,
    pub on_battery: bool,
    pub on_power_saver: bool,
    /// Explicit on-demand downloads are served during an automatic pause.
    pub allow_explicit_downloads: bool,
}

impl Default for PausePolicy {
    fn default() -> Self {
        Self {
            on_metered_network: false,
            on_battery: false,
            on_power_saver: false,
            allow_explicit_downloads: true,
        }
    }
}

/// Current system conditions; an unknown condition is reported as absent.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub(crate) struct SystemConditions {
    pub metered_network: bool,
    pub battery: bool,
    pub power_saver: bool,
}

/// Custom values are `None` until chosen, so the Engine remains the authority
/// over defaults.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub(crate) struct PerformancePreferences {
    pub mode: PerformanceMode,
    /// Seconds between routine local checks.
    pub local_check_interval: Option<u64>,
    /// Seconds between routine remote queries.
    pub remote_check_interval: Option<u64>,
    pub max_concurrent_operations: Option<usize>,
    pub download: TransferLimit,
    pub upload: TransferLimit,
    pub pause: PausePolicy,
}

impl PerformancePreferences {
    /// The policy in force: Automatic mode never pauses.
    pub(crate) fn pause_policy(&self) -> PausePolicy {
        match self.mode {
            PerformanceMode::Automatic => PausePolicy::default(),
            PerformanceMode::Custom => self.pause,
        }
    }

    /// The first enabled condition that is present, in a fixed order.
    pub(crate) fn automatic_pause(&self, conditions: SystemConditions) -> Option<AutomaticPause> {
        let policy = self.pause_policy();
        [
            (
                policy.on_metered_network && conditions.metered_network,
                PauseReason::MeteredNetwork,
            ),
            (
                policy.on_battery && conditions.battery,
                PauseReason::Battery,
            ),
            (
                policy.on_power_saver && conditions.power_saver,
                PauseReason::PowerSaver,
            ),
        ]
        .into_iter()
        .find_map(|(active, reason)| {
            active.then_some(AutomaticPause {
                reason,
                allow_explicit_downloads: policy.allow_explicit_downloads,
            })
        })
    }

    /// Custom values over Engine defaults. A stored value the Engine does not accept
    /// keeps its default rather than invalidating the other choices.
    pub(crate) fn settings(&self) -> PerformanceSettings {
        let defaults = PerformanceSettings::default();
        if self.mode == PerformanceMode::Automatic {
            return defaults;
        }
        let mut value = defaults;
        let mut choose = |change: &dyn Fn(&mut PerformanceSettings)| {
            let mut candidate = value;
            change(&mut candidate);
            if candidate.is_valid() {
                value = candidate;
            }
        };
        if let Some(seconds) = self.local_check_interval {
            choose(&|v| v.local_check_interval = Duration::from_secs(seconds));
        }
        if let Some(seconds) = self.remote_check_interval {
            choose(&|v| v.remote_check_interval = Duration::from_secs(seconds));
        }
        if let Some(limit) = self.max_concurrent_operations.and_then(NonZeroUsize::new) {
            choose(&|v| v.max_concurrent_operations = limit);
        }
        let download = self.download.bytes_per_second();
        choose(&|v| v.download_limit = download);
        let upload = self.upload.bytes_per_second();
        choose(&|v| v.upload_limit = upload);
        value
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn automatic_mode_uses_engine_defaults_and_keeps_custom_values() {
        let custom = PerformancePreferences {
            mode: PerformanceMode::Automatic,
            local_check_interval: Some(30),
            max_concurrent_operations: Some(8),
            download: TransferLimit {
                enabled: true,
                amount: NonZeroU64::new(2),
                unit: RateUnit::MiB,
            },
            ..Default::default()
        };
        assert_eq!(custom.settings(), PerformanceSettings::default());
        let applied = PerformancePreferences {
            mode: PerformanceMode::Custom,
            ..custom
        }
        .settings();
        assert_eq!(applied.local_check_interval, Duration::from_secs(30));
        assert_eq!(applied.max_concurrent_operations.get(), 8);
        assert_eq!(applied.download_limit, NonZeroU64::new(2 * 1024 * 1024));
        assert_eq!(applied.upload_limit, None);
    }

    #[test]
    fn rejected_values_fall_back_individually() {
        let value = PerformancePreferences {
            mode: PerformanceMode::Custom,
            local_check_interval: Some(7),
            remote_check_interval: Some(60),
            max_concurrent_operations: Some(3),
            ..Default::default()
        }
        .settings();
        let defaults = PerformanceSettings::default();
        assert_eq!(value.local_check_interval, defaults.local_check_interval);
        assert_eq!(value.remote_check_interval, Duration::from_secs(60));
        assert_eq!(
            value.max_concurrent_operations,
            defaults.max_concurrent_operations
        );
        assert!(value.is_valid());
    }

    #[test]
    fn pause_requires_custom_mode_an_enabled_rule_and_a_present_condition() {
        let all = SystemConditions {
            metered_network: true,
            battery: true,
            power_saver: true,
        };
        let mut value = PerformancePreferences {
            pause: PausePolicy {
                on_battery: true,
                on_power_saver: true,
                allow_explicit_downloads: false,
                ..Default::default()
            },
            ..Default::default()
        };
        assert_eq!(value.automatic_pause(all), None);
        value.mode = PerformanceMode::Custom;
        assert_eq!(
            value.automatic_pause(all),
            Some(AutomaticPause {
                reason: PauseReason::Battery,
                allow_explicit_downloads: false,
            })
        );
        let saver = SystemConditions {
            power_saver: true,
            ..Default::default()
        };
        assert_eq!(
            value.automatic_pause(saver).map(|pause| pause.reason),
            Some(PauseReason::PowerSaver)
        );
        assert_eq!(value.automatic_pause(SystemConditions::default()), None);
    }

    #[test]
    fn unit_ranges_follow_the_engine_limits() {
        assert_eq!(RateUnit::KiB.range().0, 16);
        assert_eq!(RateUnit::MiB.range(), (1, 10 * 1024));
    }
}
