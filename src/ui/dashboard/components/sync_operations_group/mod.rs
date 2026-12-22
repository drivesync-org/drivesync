//! Item-level progress of synchronization; per-file detail lives in "Recent activity".
mod row;

use adw::{gtk, prelude::*};
use drivesync_engine::{sync_view::InitialProgress, Account};
use gettextrs::{gettext, ngettext};
pub(in crate::ui::dashboard) use row::SyncOperationRow;

/// The first-pass progress bar, or a summary of operations in flight afterwards.
#[derive(Clone)]
pub(in crate::ui::dashboard) struct SyncOperationsGroup {
    pub(in crate::ui::dashboard) widget: adw::PreferencesGroup,
    state: gtk::Label,
    initial: adw::ActionRow,
    initial_bar: gtk::ProgressBar,
    active: adw::ActionRow,
    spinner: gtk::Spinner,
    accounts: std::rc::Rc<std::cell::RefCell<Vec<Account>>>,
}
impl SyncOperationsGroup {
    pub(in crate::ui::dashboard) fn new() -> Self {
        let widget = adw::PreferencesGroup::builder()
            .title(gettext("Synchronization operations"))
            .build();
        let state = gtk::Label::builder()
            .xalign(0.0)
            .wrap(true)
            .label(gettext("No operations at the moment."))
            .css_classes(["dim-label"])
            .build();
        let initial = adw::ActionRow::builder()
            .use_markup(false)
            .title(gettext("First synchronization"))
            .subtitle_lines(2)
            .build();
        initial.add_prefix(&gtk::Image::from_icon_name("view-refresh-symbolic"));
        let initial_bar = gtk::ProgressBar::builder()
            .valign(gtk::Align::Center)
            .width_request(96)
            .build();
        initial.add_suffix(&initial_bar);
        let active = adw::ActionRow::builder()
            .use_markup(false)
            .title(gettext("Synchronizing changes"))
            .subtitle_lines(2)
            .build();
        active.add_prefix(&gtk::Image::from_icon_name("view-refresh-symbolic"));
        let spinner = gtk::Spinner::builder().valign(gtk::Align::Center).build();
        spinner.add_css_class("accent");
        active.add_suffix(&spinner);
        let list = gtk::ListBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .css_classes(["boxed-list"])
            .visible(false)
            .build();
        list.append(&initial);
        list.append(&active);
        widget.add(&list);
        widget.add(&state);
        let group = Self {
            widget,
            state,
            initial,
            initial_bar,
            active,
            spinner,
            accounts: Default::default(),
        };
        group.set(None, 0);
        group
    }
    /// The accounts whose operations are shown. Takes effect with the next progress.
    pub(in crate::ui::dashboard) fn set_accounts(&self, accounts: &[Account]) {
        self.accounts.replace(accounts.to_vec());
    }
    /// Shows first-pass progress while it runs, otherwise how many operations are in
    /// flight. The caller keeps `progress` monotonic; see `OverviewTracker`.
    pub(in crate::ui::dashboard) fn set(&self, progress: Option<InitialProgress>, active: usize) {
        let progress = progress.filter(|p| p.total > 0);
        if let Some(progress) = progress {
            let text = initial_progress(progress, &self.accounts.borrow());
            if self.initial.subtitle().as_deref() != Some(text.as_str()) {
                self.initial.set_subtitle(&text);
                self.initial.set_tooltip_text(Some(&text));
                self.initial_bar
                    .update_property(&[gtk::accessible::Property::Label(&text)]);
            }
            let fraction = progress.assessed.min(progress.total) as f64 / progress.total as f64;
            self.initial_bar.set_fraction(fraction);
            self.initial_bar
                .set_visible(progress.listing_complete && progress.assessed < progress.total);
        }
        let show_active = progress.is_none() && active > 0;
        if show_active {
            let n = u32::try_from(active).unwrap_or(u32::MAX);
            let text = ngettext(
                "{count} item in progress. See Recent activity for details.",
                "{count} items in progress. See Recent activity for details.",
                n,
            )
            .replace(
                "{count}",
                &crate::ui::dashboard::presentation::operations::format::number(active as u64),
            );
            if self.active.subtitle().as_deref() != Some(text.as_str()) {
                self.active.set_subtitle(&text);
            }
        }
        self.spinner.set_spinning(show_active);
        self.initial.set_visible(progress.is_some());
        self.active.set_visible(show_active);
        let empty = progress.is_none() && !show_active;
        if let Some(list) = self.initial.parent() {
            list.set_visible(!empty);
        }
        self.state.set_visible(empty);
    }
    pub(in crate::ui::dashboard) fn clear(&self) {
        self.set(None, 0);
    }
    #[cfg(test)]
    pub(in crate::ui::dashboard) fn active_visible(&self) -> bool {
        self.active.is_visible() || self.initial.is_visible()
    }
}

/// How far the first synchronization pass is. While Drive is still being listed the
/// total can grow, so no percentage is given yet.
pub(in crate::ui::dashboard) fn initial_progress(
    progress: InitialProgress,
    accounts: &[Account],
) -> String {
    use crate::ui::dashboard::presentation::operations::format::number;
    if !progress.listing_complete {
        let n = u32::try_from(progress.total).unwrap_or(u32::MAX);
        return crate::services::service_name::shared(
            ngettext(
                "Listing files on Drive: {total} item found so far",
                "Listing files on Drive: {total} items found so far",
                n,
            ),
            ngettext(
                "Listing files in the cloud: {total} item found so far",
                "Listing files in the cloud: {total} items found so far",
                n,
            ),
            accounts,
        )
        .replace("{total}", &number(progress.total));
    }
    let assessed = progress.assessed.min(progress.total);
    let remaining = progress.total - assessed;
    if remaining == 0 {
        // The pass ends only after a last look at both sides, so 100% would look stuck.
        return gettext("Finishing: checking all items one last time");
    }
    let percent = assessed * 100 / progress.total.max(1);
    let n = u32::try_from(remaining).unwrap_or(u32::MAX);
    ngettext(
        "{percent}% complete · {remaining} item left",
        "{percent}% complete · {remaining} items left",
        n,
    )
    .replace("{percent}", &percent.to_string())
    .replace("{remaining}", &number(remaining))
}

#[cfg(test)]
mod tests;
