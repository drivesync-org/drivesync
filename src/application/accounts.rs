//! Shared account action coordination, independent of component internals.
use super::Context;
use adw::gtk;
use drivesync_engine::Account;
use std::rc::Rc;
/// Confirmation and execution outcome, safe for direct presentation.
pub(crate) enum DisconnectEvent {
    Cancelled,
    /// Confirmed, but transfers already in progress end first. The outcome still follows.
    Waiting(String),
    Disconnected {
        draft_removed: bool,
    },
    Failed(String),
}
/// Requests confirmation and then invokes the nonvisual disconnection service.
/// The caller owns its busy state and decides how to refresh its presentation.
pub(crate) fn disconnect(
    context: &Context,
    parent: &gtk::Window,
    account: &Account,
    completed: Rc<dyn Fn(DisconnectEvent)>,
) {
    let context = context.clone();
    let id = account.id.clone();
    let identity = account
        .email
        .as_deref()
        .or(account.display_name.as_deref())
        .unwrap_or(&account.provider_user_id);
    crate::ui::components::confirmation::disconnect(parent, identity, move |confirmed| {
        if !confirmed {
            completed(DisconnectEvent::Cancelled);
            return;
        }
        let Some(engine) = context.engine.borrow().clone() else {
            completed(DisconnectEvent::Failed(gettextrs::gettext(
                "The account service is unavailable. Try again.",
            )));
            return;
        };
        let id = id.clone();
        let completed = completed.clone();
        if transferring(&engine, &id) {
            completed(DisconnectEvent::Waiting(gettextrs::gettext(
                "The account will be disconnected when the transfer in progress finishes.",
            )));
        }
        gtk::glib::spawn_future_local(async move {
            let result = crate::services::accounts::disconnect(&engine, id).await;
            completed(match result {
                Ok(draft_removed) => DisconnectEvent::Disconnected { draft_removed },
                Err(error) => {
                    DisconnectEvent::Failed(crate::core::error_messages::engine_error(&error))
                }
            });
        });
    });
}

fn transferring(
    engine: &crate::client::EngineClient,
    account: &drivesync_engine::AccountId,
) -> bool {
    use drivesync_engine::sync_view::ActionKind;
    engine
        .account_synchronization_view(account)
        .is_some_and(|view| {
            view.actions().iter().any(|action| {
                matches!(
                    action.kind,
                    ActionKind::Download | ActionKind::Materialize | ActionKind::Upload
                )
            })
        })
}
