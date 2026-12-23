//! Sidebar entry above Home announcing a published version. It stays while the
//! running version is older, because a bundle is only updated by hand.
use crate::services::updates::{self, Version};
use adw::{gtk, prelude::*};
use gettextrs::gettext;

pub(in crate::ui::dashboard) struct UpdateNotice {
    pub(in crate::ui::dashboard) widget: gtk::Revealer,
    row: adw::ActionRow,
}

impl UpdateNotice {
    pub(in crate::ui::dashboard) fn new() -> Self {
        let row = adw::ActionRow::builder()
            .title(gettext("New version available"))
            .tooltip_text(gettext("Open the download page in your browser"))
            .activatable(true)
            .build();
        let icon = gtk::Image::from_icon_name("software-update-available-symbolic");
        icon.add_css_class("accent");
        row.add_prefix(&icon);
        row.add_suffix(&gtk::Image::from_icon_name("adw-external-link-symbolic"));
        row.connect_activated(|row| {
            crate::ui::components::open_uri(row, crate::core::build_info::DOWNLOAD_URL);
        });
        let list = gtk::ListBox::builder()
            .selection_mode(gtk::SelectionMode::None)
            .css_classes(["navigation-sidebar"])
            .build();
        list.append(&row);
        let widget = gtk::Revealer::builder()
            .transition_type(gtk::RevealerTransitionType::SlideDown)
            .child(&list)
            .build();
        widget.set_widget_name("dashboard-update-notice");
        Self { widget, row }
    }

    /// Looks for a newer version without keeping the notice alive meanwhile.
    pub(in crate::ui::dashboard) fn check(&self) {
        let widget = self.widget.downgrade();
        let row = self.row.downgrade();
        gtk::glib::spawn_future_local(async move {
            let version = updates::available().await;
            if let (Some(version), Some(widget), Some(row)) =
                (version, widget.upgrade(), row.upgrade())
            {
                Self { widget, row }.show(version);
            }
        });
    }

    fn show(&self, version: Version) {
        self.row.set_subtitle(&format!("DriveSync {version}"));
        self.widget.set_reveal_child(true);
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    #[ignore = "requires an isolated GTK display"]
    fn update_notice_stays_hidden_until_a_newer_version_is_known() {
        adw::init().unwrap();
        let notice = UpdateNotice::new();
        assert!(!notice.widget.reveals_child());
        notice.show(Version::parse("0.1.1").unwrap());
        assert!(notice.widget.reveals_child());
        assert_eq!(notice.row.subtitle().as_deref(), Some("DriveSync 0.1.1"));
        assert!(notice.row.is_activatable());
    }
}
