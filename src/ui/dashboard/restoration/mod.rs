//! Startup account loading; errors never masquerade as an empty account list.
mod view;
use crate::application::Context;
use adw::{gtk, prelude::*};
use std::{cell::Cell, rc::Rc};
/// Connects to the synchronization service, then loads accounts through its API.
pub(crate) fn build(
    context: &Context,
    navigation: &adw::NavigationView,
    toasts: &adw::ToastOverlay,
) -> adw::NavigationPage {
    let view = view::build();
    let toolbar = adw::ToolbarView::new();
    let header = adw::HeaderBar::new();
    header.pack_end(&crate::ui::components::main_menu::button());
    toolbar.add_top_bar(&header);
    toolbar.set_content(Some(&view.panel));
    let page = adw::NavigationPage::new(&toolbar, "DriveSync");
    let weak_nav = navigation.downgrade();
    let weak_toasts = toasts.downgrade();
    let context = context.clone();
    let status = view.panel.downgrade();
    let spinner = view.spinner.downgrade();
    let retry = view.retry.downgrade();
    let busy = Rc::new(Cell::new(false));
    let reload = Rc::new(move || {
        let (Some(status), Some(spinner), Some(retry)) =
            (status.upgrade(), spinner.upgrade(), retry.upgrade())
        else {
            return;
        };
        if busy.replace(true) {
            return;
        }
        spinner.set_visible(true);
        retry.set_visible(false);
        status.set_title(&gettextrs::gettext("Checking saved accounts…"));
        status.set_description(None);
        status.set_icon_name(None);
        let context = context.clone();
        let nav = weak_nav.clone();
        let toasts = weak_toasts.clone();
        let status = status.clone();
        let spinner = spinner.clone();
        let retry = retry.clone();
        let busy = busy.clone();
        gtk::glib::spawn_future_local(async move {
            let result = crate::application::restore_engine(&context).await;
            busy.set(false);
            spinner.set_visible(false);
            let (Some(nav), Some(toasts)) = (nav.upgrade(), toasts.upgrade()) else {
                return;
            };
            match result {
                Ok(result) => {
                    crate::ui::components::connection::install_action(&context, &nav, &toasts);
                    if crate::services::outreach::Outreach::load().take_website(!result.is_empty())
                    {
                        crate::ui::components::open_uri(&nav, crate::core::build_info::WEBSITE_URL);
                    }
                    crate::application::navigation::show_accounts(
                        &context, result, &nav, &toasts, None, false,
                    );
                }
                Err(error) => {
                    status.set_title(&gettextrs::gettext("Accounts are unavailable."));
                    status
                        .set_description(Some(&crate::core::error_messages::engine_error(&error)));
                    status.set_icon_name(Some("dialog-warning-symbolic"));
                    retry.set_visible(true);
                }
            }
        });
    });
    let refresh = reload.clone();
    view.retry.connect_clicked(move |_| refresh());
    reload();
    page
}
