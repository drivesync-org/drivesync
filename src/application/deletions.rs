//! Account-scoped trash review on the GTK context.
use super::Context;
use crate::services::{
    desktop_integration,
    notifications::{self, Event, Topic},
    service_name::named,
};
use adw::{
    gtk::{self, gio, glib},
    prelude::*,
};
use drivesync_engine::{DeletionRequest, DeletionTarget, ListAccountsRequest, ProviderId};
use gettextrs::gettext;
use std::{
    cell::Cell,
    collections::{BTreeMap, BTreeSet},
    rc::Rc,
};

pub(super) fn install(
    app: &adw::Application,
    window: &gtk::Window,
    toasts: &adw::ToastOverlay,
    context: &Context,
) {
    let app = app.downgrade();
    let toasts = toasts.downgrade();
    let window = window.downgrade();
    let context = context.clone();
    glib::spawn_future_local(async move {
        loop {
            glib::timeout_future_seconds(2).await;
            let (Some(app), Some(window)) = (app.upgrade(), window.upgrade()) else {
                break;
            };
            // Hidden windows leave pending deletions to the service's notification.
            if !window.is_visible() || window.widget_name() == "drivesync-account-setup" {
                continue;
            }
            let Some(engine) = context.engine.borrow().clone() else {
                continue;
            };
            let Ok(accounts) = engine
                .list_accounts(ListAccountsRequest { provider: None })
                .await
            else {
                continue;
            };
            for account in accounts.accounts {
                let topic = Topic::Deletions(&account.id);
                let Ok(pending) = engine.pending_deletions(account.id.clone()).await else {
                    continue;
                };
                if pending.is_empty() {
                    continue;
                }
                notifications::withdraw(&app, topic);
                // Each response covers exactly the displayed account, target and IDs.
                for target in [DeletionTarget::Computer, DeletionTarget::Remote] {
                    let batch: Vec<_> = pending
                        .iter()
                        .filter(|entry| entry.target == target)
                        .take(1000)
                        .cloned()
                        .collect();
                    if batch.is_empty() {
                        continue;
                    }
                    engine.deletions_asked(&account.id, &batch);
                    let identity = account
                        .email
                        .as_deref()
                        .or(account.display_name.as_deref())
                        .unwrap_or("DriveSync");
                    let dialog = build_dialog(identity, &account.provider, target, &batch);
                    // Another surface may answer first, or the items may change.
                    let expired = Rc::new(Cell::new(false));
                    let watch = glib::spawn_future_local(close_when_expired(
                        dialog.downgrade(),
                        engine.clone(),
                        account.id.clone(),
                        batch.clone(),
                        expired.clone(),
                    ));
                    let response = dialog.choose_future(Some(&window)).await;
                    watch.abort();
                    if expired.get() {
                        continue;
                    }
                    let ids = batch.iter().map(|entry| entry.id.clone()).collect();
                    let allow = response == "yes";
                    match engine
                        .answer_deletions(account.id.clone(), ids, allow)
                        .await
                    {
                        Ok(true) => {
                            engine.deletions_answered(&account.id, &batch, allow);
                            if let Some(toasts) = toasts.upgrade() {
                                toasts.add_toast(answer_toast(batch.len(), allow));
                            }
                        }
                        _ => {
                            notifications::send(&app, Event::DeletionsChanged(&account.id));
                        }
                    }
                }
                notifications::withdraw(&app, topic);
            }
        }
    });
}

/// Confirms the answer on whichever page is open; the Engine applies it from here on.
fn answer_toast(count: usize, allow: bool) -> adw::Toast {
    let number = u32::try_from(count).unwrap_or(u32::MAX);
    let text = if allow {
        gettextrs::ngettext(
            "Moving {} item to the trash…",
            "Moving {} items to the trash…",
            number,
        )
    } else {
        gettextrs::ngettext("Keeping {} item…", "Keeping {} items…", number)
    };
    adw::Toast::new(&text.replace("{}", &count.to_string()))
}

/// Closes the confirmation, without an answer, once any of its items stops waiting for one.
async fn close_when_expired(
    dialog: glib::WeakRef<adw::AlertDialog>,
    engine: crate::client::EngineClient,
    account: drivesync_engine::AccountId,
    batch: Vec<DeletionRequest>,
    expired: Rc<Cell<bool>>,
) {
    loop {
        glib::timeout_future_seconds(1).await;
        let Ok(pending) = engine.pending_deletions(account.clone()).await else {
            continue;
        };
        if batch.iter().all(|entry| pending.contains(entry)) {
            continue;
        }
        expired.set(true);
        if let Some(dialog) = dialog.upgrade() {
            dialog.force_close();
        }
        break;
    }
}

/// Notifies deletions waiting for review, once per set of items, and withdraws the
/// notice when nothing is pending, until `app` is gone. A visible window reviews them.
/// Publishes them as well; a surface outside DriveSync that shows them replaces the notice.
pub(crate) async fn monitor(
    app: gio::Application,
    engine: crate::client::EngineClient,
    desktop: desktop_integration::Slot,
) {
    let app = app.downgrade();
    let mut notified = BTreeMap::<drivesync_engine::AccountId, Vec<String>>::new();
    // Accounts whose notice left by an earlier run was already withdrawn.
    let mut cleaned = BTreeSet::<drivesync_engine::AccountId>::new();
    loop {
        glib::timeout_future_seconds(2).await;
        let Some(app) = app.upgrade() else { break };
        let Ok(accounts) = engine
            .list_accounts(ListAccountsRequest { provider: None })
            .await
        else {
            continue;
        };
        let presented = notifications::replaced(desktop_integration::presents_deletions(&desktop));
        let mut active = BTreeSet::new();
        let mut published = Vec::new();
        for account in accounts.accounts {
            let key = account.id.clone();
            let topic = Topic::Deletions(&account.id);
            active.insert(key.clone());
            let Ok(pending) = engine.pending_deletions(account.id.clone()).await else {
                continue;
            };
            if !pending.is_empty() {
                published.push((account.clone(), pending.clone()));
            }
            if pending.is_empty() || presented {
                // Withdraw only what was sent, or once for a notice left by an earlier
                // run; each withdrawal wakes the desktop.
                if notified.remove(&key).is_some() | cleaned.insert(key.clone()) {
                    notifications::withdraw(&app, topic);
                }
                continue;
            }
            let ids: Vec<_> = pending.iter().map(|entry| entry.id.clone()).collect();
            if notified.get(&key) == Some(&ids) {
                continue;
            }
            let identity = account
                .email
                .as_deref()
                .or(account.display_name.as_deref())
                .unwrap_or("DriveSync");
            // Unsent occurrences stay pending, so enabling notifications applies at once.
            let event = Event::DeletionsPending {
                account: &account.id,
                identity,
            };
            if notifications::send(&app, event) {
                notified.insert(key, ids);
            }
        }
        desktop_integration::publish_deletions(&desktop, published);
        notified.retain(|key, _| {
            if active.contains(key) {
                true
            } else {
                notifications::withdraw(&app, Topic::Deletions(key));
                false
            }
        });
    }
}

fn build_dialog(
    identity: &str,
    provider: &ProviderId,
    target: DeletionTarget,
    batch: &[DeletionRequest],
) -> adw::AlertDialog {
    let count = batch.len() as u32;
    let title = gettextrs::ngettext("Move File to Trash?", "Move {} Files to Trash?", count)
        .replace("{}", &count.to_string());
    let body = match target {
        DeletionTarget::Remote => gettextrs::ngettext(
            "A locally removed file will also be moved to the Google Drive trash.",
            "These locally removed files will also be moved to the Google Drive trash.",
            count,
        ),
        DeletionTarget::Computer => gettextrs::ngettext(
            "A file removed from Google Drive will also be moved to the local trash.",
            "These files removed from Google Drive will also be moved to the local trash.",
            count,
        ),
    };
    let body = format!(
        "{}\n\n{}",
        named(body, provider),
        gettext("Keeping these items restores the deleted copies and preserves both sides.")
    );
    let dialog = adw::AlertDialog::new(Some(&title), Some(&body));
    dialog.set_widget_name("deletion-confirmation");
    dialog.set_body_use_markup(false);
    let content = gtk::Box::new(gtk::Orientation::Vertical, 12);
    let account = adw::ActionRow::builder()
        .title(match target {
            DeletionTarget::Remote => named(gettext("Google Drive"), provider),
            DeletionTarget::Computer => gettext("Local Trash"),
        })
        .subtitle(identity)
        .build();
    account.set_use_markup(false);
    account.add_prefix(&gtk::Image::from_icon_name("drive-harddisk-symbolic"));
    let account_list = gtk::ListBox::new();
    account_list.set_selection_mode(gtk::SelectionMode::None);
    account_list.add_css_class("boxed-list");
    account_list.append(&account);
    content.append(&account_list);
    let files = gtk::ListBox::new();
    files.set_selection_mode(gtk::SelectionMode::None);
    files.add_css_class("boxed-list");
    for entry in batch {
        let row = adw::ActionRow::builder().title(&entry.display_name).build();
        row.set_use_markup(false);
        row.set_title_lines(1);
        row.set_tooltip_text(Some(&entry.path.to_string_lossy()));
        let icon = if entry.is_directory {
            "folder-symbolic"
        } else {
            "text-x-generic-symbolic"
        };
        row.add_prefix(&gtk::Image::from_icon_name(icon));
        files.append(&row);
    }
    let scroll = gtk::ScrolledWindow::builder()
        .child(&files)
        .max_content_height(240)
        .propagate_natural_height(true)
        .hscrollbar_policy(gtk::PolicyType::Never)
        .build();
    content.append(&scroll);
    dialog.set_extra_child(Some(&content));
    dialog.add_responses(&[
        ("no", &gettextrs::ngettext("Keep file", "Keep files", count)),
        ("yes", &gettext("Move to trash")),
    ]);
    dialog.set_default_response(Some("no"));
    dialog.set_close_response("no");
    dialog.set_response_appearance("yes", adw::ResponseAppearance::Destructive);
    dialog
}

#[cfg(test)]
pub(super) fn exercise(parent: &gtk::Window, capture: impl Fn(&gtk::Window, &str)) {
    let google = ProviderId("google".into());
    let requests = vec![DeletionRequest {
        id: "fixture-consent".into(),
        path: "Folder/<literal>&file.txt".into(),
        target: DeletionTarget::Remote,
        display_name: "<literal>&file.txt".into(),
        is_directory: false,
    }];
    let dialog = build_dialog(
        "fixture@example.invalid",
        &google,
        DeletionTarget::Remote,
        &requests,
    );
    assert_eq!(dialog.default_response().as_deref(), Some("no"));
    assert_eq!(dialog.close_response().as_str(), "no");
    assert_eq!(dialog.response_label("yes"), gettext("Move to trash"));
    assert!(!dialog.is_body_use_markup());
    dialog.present(Some(parent));
    capture(parent, "deletion-confirmation");
    dialog.close();
    let requests: Vec<_> = (0..12)
        .map(|index| DeletionRequest {
            id: format!("fixture-{index}"),
            path: format!("Folder/File {index}.txt.dsync").into(),
            target: DeletionTarget::Computer,
            display_name: format!("File {index}.txt"),
            is_directory: index == 0,
        })
        .collect();
    let dialog = build_dialog(
        "fixture@example.invalid",
        &google,
        DeletionTarget::Computer,
        &requests,
    );
    assert_eq!(
        dialog.heading().as_deref(),
        Some(
            gettextrs::ngettext("Move File to Trash?", "Move {} Files to Trash?", 12)
                .replace("{}", "12")
                .as_str()
        )
    );
    assert_eq!(
        dialog.response_label("no"),
        gettextrs::ngettext("Keep file", "Keep files", 12)
    );
    assert_eq!(
        dialog.response_appearance("yes"),
        adw::ResponseAppearance::Destructive
    );
    dialog.present(Some(parent));
    capture(parent, "deletion-confirmation-multiple");
    dialog.close();
}

/// Renders the real confirmations without installing the deletion controller.
#[cfg(test)]
pub(crate) fn screenshot_dialogs(parent: &gtk::Window, capture: &crate::screenshots::Capture) {
    let target = DeletionTarget::Remote;
    let batch = vec![DeletionRequest {
        id: "demo-trash".into(),
        path: crate::screenshots::fictional("Travel itinerary.pdf", "Roteiro de viagem.pdf").into(),
        target,
        display_name: crate::screenshots::fictional(
            "Travel itinerary.pdf",
            "Roteiro de viagem.pdf",
        )
        .into(),
        is_directory: false,
    }];
    let dialog = build_dialog(
        "alex.silva@example.com",
        &ProviderId("google".into()),
        target,
        &batch,
    );
    dialog.present(Some(parent));
    capture.window(parent, "09-deletion-confirmation");
    dialog.close();
}
