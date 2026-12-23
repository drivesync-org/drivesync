//! Public read-only D-Bus contract and its externally visible value model.
//!
//! The contract contains fields derived from the Engine's public synchronization views
//! and the Home card presentation produced by `services::sync_presentation`. Status
//! values are opaque keys and numbers; card text is already translated. Sensitive
//! account or item details enter only through the privacy-filtered projection.
use adw::{gtk::glib, prelude::*};
use std::collections::HashMap;

/// Version of the property set exposed by this interface.
pub(crate) const API_VERSION: u32 = 0;
/// Stable object path shared by production and Devel profiles.
pub(crate) const OBJECT_PATH: &str = "/com/rtosta/DriveSync/Desktop";
/// Versioned interface name shared by production and Devel profiles.
pub(crate) const INTERFACE: &str = "com.rtosta.DriveSync.Desktop1";
/// Canonical introspection data embedded in the executable.
pub(crate) const INDICATOR_INTERFACE: &str = "com.rtosta.DriveSync.Indicator1";
pub(crate) const INTERFACE_XML: &str = include_str!("interface.xml");
/// Every profile owns a subname of its native application identity.
pub(crate) const BUS_NAME_SUFFIX: &str = ".Desktop";

/// Builds the profile-specific bus name from the native application identity.
pub(crate) fn bus_name(application_id: &str) -> String {
    format!("{application_id}{BUS_NAME_SUFFIX}")
}

/// Overall status shown by panel indicators, read from the Home card.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum PanelStatus {
    Synced,
    Syncing,
    Paused,
    Attention,
}

impl PanelStatus {
    pub(crate) fn of(card: &CardSnapshot) -> Self {
        match card.icon.as_str() {
            "object-select-symbolic" => Self::Synced,
            "view-refresh-symbolic" => Self::Syncing,
            "media-playback-pause-symbolic" => Self::Paused,
            _ => Self::Attention,
        }
    }
}

/// Public metadata needed by the projection. Never contains credentials or provider identities.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AccountMeta {
    pub provider: String,
    pub display_name: Option<String>,
}

/// Snapshot content excluding publication revision and timestamp.
///
/// Semantic comparison uses this type so unchanged Engine updates do not produce signals.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Content {
    pub state: String,
    pub health: String,
    pub progress: String,
    /// Present only while automatic synchronization is paused.
    pub pause_reason: Option<String>,
    pub accounts: Vec<AccountSnapshot>,
    pub active_accounts: u32,
    pub working_accounts: u32,
    pub waiting_accounts: u32,
    pub attention_accounts: u32,
    pub conflict_count: u32,
    pub details_shared: bool,
    pub featured: Option<ActionSnapshot>,
    /// Global Home card, rendered unchanged by desktop consumers.
    pub home_card: CardSnapshot,
    /// One Home account card per entry of `accounts`, in the same order.
    pub account_cards: Vec<AccountCardSnapshot>,
}

impl Content {
    pub(crate) fn indicator_changed(&self, other: &Self) -> bool {
        self.home_card != other.home_card || self.account_cards != other.account_cards
    }

    fn to_variant(&self) -> HashMap<String, glib::Variant> {
        let mut dict = HashMap::new();
        put(&mut dict, "state", self.state.as_str());
        put(&mut dict, "health", self.health.as_str());
        put(&mut dict, "progress", self.progress.as_str());
        if let Some(reason) = &self.pause_reason {
            put(&mut dict, "pause_reason", reason.as_str());
        }
        put(
            &mut dict,
            "accounts",
            self.accounts
                .iter()
                .map(AccountSnapshot::as_dict)
                .collect::<Vec<_>>(),
        );
        put(&mut dict, "active_accounts", self.active_accounts);
        put(&mut dict, "working_accounts", self.working_accounts);
        put(&mut dict, "waiting_accounts", self.waiting_accounts);
        put(&mut dict, "attention_accounts", self.attention_accounts);
        put(&mut dict, "conflict_count", self.conflict_count);
        put(&mut dict, "details_shared", self.details_shared);
        if let Some(featured) = &self.featured {
            put(&mut dict, "featured", featured.as_dict());
        }
        put(&mut dict, "home_card", self.home_card.as_dict());
        put(
            &mut dict,
            "account_cards",
            self.account_cards
                .iter()
                .map(AccountCardSnapshot::as_dict)
                .collect::<Vec<_>>(),
        );
        dict
    }
}

/// Translated status of one Home card.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct CardSnapshot {
    pub title: String,
    pub description: String,
    /// Themed symbolic icon name.
    pub icon: String,
    pub tone: String,
}

impl CardSnapshot {
    fn insert(&self, dict: &mut HashMap<String, glib::Variant>) {
        put(dict, "title", self.title.as_str());
        put(dict, "description", self.description.as_str());
        put(dict, "icon", self.icon.as_str());
        put(dict, "tone", self.tone.as_str());
    }

    pub(super) fn as_dict(&self) -> HashMap<String, glib::Variant> {
        let mut dict = HashMap::new();
        self.insert(&mut dict);
        dict
    }
}

/// Home card of one account. `name` is privacy-filtered by the projection.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AccountCardSnapshot {
    pub id: String,
    pub name: String,
    pub provider_name: Option<String>,
    pub status: CardSnapshot,
}

impl AccountCardSnapshot {
    pub(super) fn as_dict(&self) -> HashMap<String, glib::Variant> {
        let mut dict = HashMap::new();
        put(&mut dict, "id", self.id.as_str());
        put(&mut dict, "name", self.name.as_str());
        if let Some(provider) = &self.provider_name {
            put(&mut dict, "provider_name", provider.as_str());
        }
        self.status.insert(&mut dict);
        dict
    }
}

/// One atomic publication. Revision increases only when `Content` changes.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct Snapshot {
    pub revision: u64,
    pub updated_at_ms: u64,
    pub content: Content,
}

impl Snapshot {
    /// Presentation consumed by the Shell indicator, independent of progress details.
    pub(crate) fn indicator_variant(&self) -> glib::Variant {
        let mut dict = HashMap::new();
        put(&mut dict, "revision", self.revision);
        put(&mut dict, "home_card", self.content.home_card.as_dict());
        let panel_icon = match PanelStatus::of(&self.content.home_card) {
            PanelStatus::Synced => "drivesync-synced-symbolic",
            PanelStatus::Syncing => "drivesync-syncing-symbolic",
            PanelStatus::Paused => "drivesync-paused-symbolic",
            PanelStatus::Attention => "drivesync-error-symbolic",
        };
        put(&mut dict, "panel_icon", panel_icon);
        put(
            &mut dict,
            "account_cards",
            self.content
                .account_cards
                .iter()
                .map(AccountCardSnapshot::as_dict)
                .collect::<Vec<_>>(),
        );
        dict.to_variant()
    }

    /// Builds the `a{sv}` value returned by the `Snapshot` property.
    pub(crate) fn to_variant(&self) -> glib::Variant {
        let mut dict = HashMap::new();
        put(&mut dict, "revision", self.revision);
        put(&mut dict, "updated_at_ms", self.updated_at_ms);
        dict.extend(self.content.to_variant());
        dict.to_variant()
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AccountSnapshot {
    pub id: String,
    pub label: Option<String>,
    pub provider: Option<String>,
    pub configured: bool,
    pub state: String,
    pub health: String,
    pub convergence: String,
    pub pause_reason: Option<String>,
    pub featured: Option<ActionSnapshot>,
    pub actions: Vec<ActionSnapshot>,
    pub attention: AttentionSnapshot,
}

impl AccountSnapshot {
    fn as_dict(&self) -> HashMap<String, glib::Variant> {
        let mut dict = HashMap::new();
        put(&mut dict, "id", self.id.as_str());
        if let Some(label) = &self.label {
            put(&mut dict, "label", label.as_str());
        }
        if let Some(provider) = &self.provider {
            put(&mut dict, "provider", provider.as_str());
        }
        put(&mut dict, "configured", self.configured);
        put(&mut dict, "state", self.state.as_str());
        put(&mut dict, "health", self.health.as_str());
        put(&mut dict, "convergence", self.convergence.as_str());
        if let Some(reason) = &self.pause_reason {
            put(&mut dict, "pause_reason", reason.as_str());
        }
        if let Some(featured) = &self.featured {
            put(&mut dict, "featured", featured.as_dict());
        }
        put(
            &mut dict,
            "actions",
            self.actions
                .iter()
                .map(ActionSnapshot::as_dict)
                .collect::<Vec<_>>(),
        );
        put(&mut dict, "attention", self.attention.as_dict());
        dict
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ActionSnapshot {
    pub id: String,
    pub kind: String,
    pub direction: Option<String>,
    pub file_name: Option<String>,
    pub state: String,
    pub current_step: Option<StepSnapshot>,
    pub progress: ProgressSnapshot,
}

impl ActionSnapshot {
    fn as_dict(&self) -> HashMap<String, glib::Variant> {
        let mut dict = HashMap::new();
        put(&mut dict, "id", self.id.as_str());
        put(&mut dict, "kind", self.kind.as_str());
        if let Some(direction) = &self.direction {
            put(&mut dict, "direction", direction.as_str());
        }
        if let Some(file_name) = &self.file_name {
            put(&mut dict, "file_name", file_name.as_str());
        }
        put(&mut dict, "state", self.state.as_str());
        if let Some(step) = &self.current_step {
            put(&mut dict, "current_step", step.as_dict());
        }
        put(&mut dict, "progress", self.progress.as_dict());
        dict
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct StepSnapshot {
    pub id: String,
    pub kind: String,
    pub state: String,
    pub progress: ProgressSnapshot,
}

impl StepSnapshot {
    fn as_dict(&self) -> HashMap<String, glib::Variant> {
        let mut dict = HashMap::new();
        put(&mut dict, "id", self.id.as_str());
        put(&mut dict, "kind", self.kind.as_str());
        put(&mut dict, "state", self.state.as_str());
        put(&mut dict, "progress", self.progress.as_dict());
        dict
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct ProgressSnapshot {
    pub kind: String,
    pub unit: Option<String>,
    pub completed: Option<u64>,
    pub total: Option<u64>,
    pub bytes_per_second: Option<u64>,
}

impl ProgressSnapshot {
    fn as_dict(&self) -> HashMap<String, glib::Variant> {
        let mut dict = HashMap::new();
        put(&mut dict, "kind", self.kind.as_str());
        if let Some(unit) = &self.unit {
            put(&mut dict, "unit", unit.as_str());
        }
        if let Some(completed) = self.completed {
            put(&mut dict, "completed", completed);
        }
        if let Some(total) = self.total {
            put(&mut dict, "total", total);
        }
        if let Some(speed) = self.bytes_per_second {
            put(&mut dict, "bytes_per_second", speed);
        }
        dict
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct AttentionSnapshot {
    pub conflicts: u32,
    pub failures: u32,
    pub pending: u32,
    pub intervention: bool,
    pub unconfirmed_effects: bool,
    pub stalled: bool,
}

impl AttentionSnapshot {
    fn as_dict(&self) -> HashMap<String, glib::Variant> {
        let mut dict = HashMap::new();
        put(&mut dict, "conflicts", self.conflicts);
        put(&mut dict, "failures", self.failures);
        put(&mut dict, "pending", self.pending);
        put(&mut dict, "intervention", self.intervention);
        put(&mut dict, "unconfirmed_effects", self.unconfirmed_effects);
        put(&mut dict, "stalled", self.stalled);
        dict
    }
}

fn put<T: ToVariant>(dict: &mut HashMap<String, glib::Variant>, key: &str, value: T) {
    dict.insert(key.to_owned(), value.to_variant());
}
