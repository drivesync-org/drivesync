//! Final read-only review reports verified facts, with saved folder choices.
use super::super::components::Summary;
use adw::{gtk, prelude::*};
use gettextrs::gettext;
pub(in crate::ui::setup) struct ReviewPage {
    root: gtk::Box,
    summary: Summary,
    direction: adw::ActionRow,
    on_demand: adw::ActionRow,
    deletions: adw::ActionRow,
}
impl ReviewPage {
    pub(crate) fn new() -> Self {
        let root = super::content();
        root.set_widget_name("setup-review-page");
        let bytes = gtk::glib::Bytes::from_static(include_bytes!(
            "../../../../data/illustrations/drivesync-illustration.svg"
        ));
        // Reserve more space for the final choices than for decorative artwork.
        let icon = gtk::gio::BytesIcon::new(&bytes);
        let paintable = gtk::IconTheme::for_display(&gtk::gdk::Display::default().unwrap())
            .lookup_by_gicon(
                &icon,
                224,
                1,
                gtk::TextDirection::None,
                gtk::IconLookupFlags::empty(),
            );
        let illustration = gtk::Picture::for_paintable(&paintable);
        illustration.set_size_request(160, 64);
        illustration.set_can_shrink(true);
        illustration.set_content_fit(gtk::ContentFit::Contain);
        illustration.set_halign(gtk::Align::Center);
        let header = super::PageHeader::new(
            "review",
            &illustration,
            &gettext("Review configuration"),
            &gettext("Check your account, folders and sync options. Go back to make changes."),
        );
        header.set_artwork_height(64);
        root.append(header.widget());
        let summary = Summary::new();
        root.append(summary.widget());
        let preferences = adw::PreferencesGroup::builder()
            .title(gettext("Synchronization"))
            .build();
        preferences.set_widget_name("setup-review-preferences");
        let direction = crate::ui::row(
            &gettext("Synchronization direction"),
            "",
            "emblem-synchronizing-symbolic",
        );
        let on_demand = crate::ui::row(&gettext("On-demand files"), "", "folder-download-symbolic");
        let deletions = crate::ui::row(&gettext("Sync deletions"), "", "user-trash-symbolic");
        preferences.add(&direction);
        preferences.add(&on_demand);
        preferences.add(&deletions);
        root.append(&preferences);
        Self {
            root,
            summary,
            direction,
            on_demand,
            deletions,
        }
    }
    pub(crate) fn widget(&self) -> &impl IsA<gtk::Widget> {
        &self.root
    }
    pub(crate) fn update(
        &self,
        provider: &str,
        account: &str,
        local: &str,
        remote: &str,
        choices: (bool, drivesync_engine::SynchronizationPreferences),
    ) {
        let (on_demand, policy) = choices;
        self.summary.set_details(provider, account, local, remote);
        let direction = gettext(match policy.direction {
            drivesync_engine::SynchronizationDirection::Bidirectional => "Bidirectional",
            drivesync_engine::SynchronizationDirection::DownloadOnly => "Download only",
            drivesync_engine::SynchronizationDirection::UploadOnly => "Upload only",
        });
        let enabled = |value| gettext(if value { "On" } else { "Off" });
        self.direction.set_subtitle(&direction);
        self.on_demand.set_subtitle(&enabled(on_demand));
        self.deletions.set_subtitle(&if policy.propagate_deletions {
            format!(
                "{} · {}: {}",
                gettext("On"),
                gettext("Confirm deletions"),
                enabled(policy.confirm_deletions)
            )
        } else {
            gettext("Off")
        });
    }
}
