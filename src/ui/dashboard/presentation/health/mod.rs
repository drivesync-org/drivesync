//! Dashboard presentation of the public synchronization view.
pub(in crate::ui::dashboard) mod models;
use drivesync_engine::sync_view::{EngineView, State, Summary};
use drivesync_engine::Account;
use models::AccountHealthData;

pub(in crate::ui::dashboard) fn can_review(state: &State) -> bool {
    state.attention.has_problem() || state.summary == Summary::NeedsAttention
}

/// Join the linked account roster with the latest public synchronization view.
pub(in crate::ui::dashboard) fn accounts(
    roster: &[Account],
    view: Option<&EngineView>,
) -> Vec<AccountHealthData> {
    let fallback = match view {
        Some(view) if view.state.available => Summary::NotStarted,
        Some(_) => Summary::Unavailable,
        None => Summary::Unverified,
    };
    let providers = crate::services::setup::list_providers();
    roster
        .iter()
        .map(|account| {
            let provider = providers
                .iter()
                .find(|provider| provider.id == account.provider);
            AccountHealthData {
                id: account.id.0.clone(),
                display_name: account
                    .display_name
                    .as_deref()
                    .filter(|name| !name.trim().is_empty())
                    .or(account
                        .email
                        .as_deref()
                        .filter(|email| !email.trim().is_empty()))
                    .unwrap_or(&account.provider_user_id)
                    .to_string(),
                provider_name: provider
                    .map(|provider| provider.name.clone())
                    .unwrap_or_else(|| account.provider.0.clone()),
                provider_icon_svg: provider.map(|provider| provider.icon_svg.to_string()),
                summary: view
                    .and_then(|view| view.accounts.get(&account.id))
                    .map_or(fallback, |account| account.state.summary),
                storage: None,
            }
        })
        .collect()
}

#[cfg(test)]
mod tests;
