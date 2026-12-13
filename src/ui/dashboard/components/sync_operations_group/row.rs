//! One operation's widgets and mapped-only native progress animation.
use crate::ui::dashboard::presentation::operations::OperationData;
use adw::{gtk, prelude::*};
use gettextrs::gettext;
use std::cell::RefCell;

pub(in crate::ui::dashboard) struct SyncOperationRow {
    pub(in crate::ui::dashboard) widget: gtk::ListBoxRow,
    icon: gtk::Image,
    item: gtk::Label,
    description: gtk::Label,
    indicator: gtk::Stack,
    progress: gtk::ProgressBar,
    detail: gtk::Label,
    speed: gtk::Label,
    last_data: RefCell<Option<OperationData>>,
    retained_item: RefCell<String>,
    retained_measurement: RefCell<String>,
}
impl SyncOperationRow {
    #[cfg(test)]
    pub(in crate::ui::dashboard) fn item_text(&self) -> String {
        self.item.text().into()
    }
    pub(in crate::ui::dashboard) fn new() -> Self {
        let widget = gtk::ListBoxRow::new();
        widget.set_activatable(false);
        let layout = gtk::Box::builder()
            .orientation(gtk::Orientation::Horizontal)
            .spacing(12)
            .margin_top(12)
            .margin_bottom(12)
            .margin_start(12)
            .margin_end(12)
            .build();
        let icon = gtk::Image::new();
        icon.set_valign(gtk::Align::Start);
        icon.set_pixel_size(24);
        layout.append(&icon);
        let content = gtk::Box::builder()
            .orientation(gtk::Orientation::Vertical)
            .spacing(4)
            .hexpand(true)
            .build();
        let make_label = |style: &str| {
            gtk::Label::builder()
                .xalign(0.0)
                .width_chars(1)
                .hexpand(true)
                .ellipsize(gtk::pango::EllipsizeMode::End)
                .css_classes([style])
                .build()
        };
        let item = make_label("heading");
        let description = make_label("dim-label");
        let progress = gtk::ProgressBar::new();
        progress.set_margin_top(4);
        progress.update_property(&[gtk::accessible::Property::Label(&gettext(
            "Synchronization progress",
        ))]);
        let metrics = gtk::Box::new(gtk::Orientation::Horizontal, 12);
        let detail = make_label("caption");
        detail.add_css_class("dim-label");
        let speed = gtk::Label::builder()
            .xalign(1.0)
            .css_classes(["caption", "dim-label"])
            .build();
        metrics.append(&detail);
        metrics.append(&speed);
        content.append(&item);
        content.append(&description);
        let spinner = adw::Spinner::new();
        spinner.set_halign(gtk::Align::Start);
        spinner.update_property(&[gtk::accessible::Property::Label(&gettext(
            "Activity in progress",
        ))]);
        let indicator = gtk::Stack::new();
        progress.set_valign(gtk::Align::Center);
        indicator.add_named(&progress, Some("measured"));
        indicator.add_named(&spinner, Some("indeterminate"));
        content.append(&indicator);
        content.append(&metrics);
        layout.append(&content);
        widget.set_child(Some(&layout));
        Self {
            widget,
            icon,
            item,
            description,
            indicator,
            progress,
            detail,
            speed,
            last_data: RefCell::default(),
            retained_item: RefCell::default(),
            retained_measurement: RefCell::default(),
        }
    }
    pub(in crate::ui::dashboard) fn update(&self, data: &OperationData) {
        let mut previous = self.last_data.borrow_mut();
        if previous.as_ref() == Some(data) {
            return;
        }
        *previous = Some(data.clone());
        self.icon.set_icon_name(Some(data.icon));
        let mut item = self.retained_item.borrow_mut();
        if !data.item.is_empty() {
            item.clone_from(&data.item);
        }
        let has_item = !item.is_empty();
        let displayed_item = if has_item { &*item } else { &data.description };
        self.item
            .set_label(&displayed_item.replace(['\n', '\r'], " "));
        self.item.set_tooltip_text(Some(displayed_item));
        let secondary = if has_item { &data.description } else { "" };
        self.description
            .set_label(&secondary.replace(['\n', '\r'], " "));
        self.description
            .set_tooltip_text(has_item.then_some(data.description.as_str()));
        let progress_title = if data.transfer_active {
            gettext("Transfer progress")
        } else {
            gettext("Synchronization progress")
        };
        let progress_label = if has_item {
            format!("{progress_title} · {} · {displayed_item}", data.description)
        } else {
            format!("{progress_title} · {displayed_item}")
        };
        self.progress
            .update_property(&[gtk::accessible::Property::Label(&progress_label)]);
        let mut retained = self.retained_measurement.borrow_mut();
        if data.transfer_active {
            retained.clone_from(&data.measurement);
        }
        let measurement = if data.measurement.is_empty() {
            &*retained
        } else {
            &data.measurement
        };
        let text = if measurement.is_empty() {
            data.detail.clone()
        } else if data.fraction.is_some() {
            format!("{measurement} · {}", data.percent)
        } else {
            format!("{} · {}", data.detail, measurement)
        };
        self.detail.set_label(&text);
        self.detail.set_tooltip_text(Some(&text));
        self.speed.set_label(&data.speed);
        self.indicator
            .set_visible_child_name(if data.fraction.is_some() {
                "measured"
            } else {
                "indeterminate"
            });
        if let Some(fraction) = data.fraction {
            self.progress.set_fraction(fraction);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn sample() -> OperationData {
        OperationData {
            item: "a very long file name.mp4".into(),
            description: "Downloading file · Account".into(),
            icon: "go-down-symbolic",
            fraction: Some(0.48),
            measurement: "240 MB of 500 MB".into(),
            percent: "48%".into(),
            transfer_active: true,
            speed: "12 MB/s".into(),
            detail: "Transferring file".into(),
        }
    }

    #[test]
    #[ignore = "requires an isolated GTK display"]
    fn row_preserves_identity_and_only_animates_when_mapped() {
        adw::init().unwrap();
        let row = SyncOperationRow::new();
        let list = gtk::ListBox::new();
        list.append(&row.widget);
        let window = gtk::Window::builder()
            .child(&list)
            .default_width(420)
            .build();
        let mut data = sample();
        row.update(&data);
        assert_eq!(row.progress.fraction(), 0.48);
        assert_eq!(row.detail.text(), "240 MB of 500 MB · 48%");
        assert_eq!(
            row.indicator.visible_child_name().as_deref(),
            Some("measured")
        );
        assert_eq!(row.speed.text(), "12 MB/s");
        data.item.clear();
        data.fraction = None;
        data.measurement.clear();
        data.transfer_active = false;
        data.speed.clear();
        data.detail = "Verifying integrity".into();
        row.update(&data);
        assert_eq!(row.item.text(), "a very long file name.mp4");
        assert_eq!(row.detail.text(), "Verifying integrity · 240 MB of 500 MB");
        assert_eq!(row.speed.text(), "");
        assert_eq!(
            row.indicator.visible_child_name().as_deref(),
            Some("indeterminate")
        );
        window.present();
        while gtk::glib::MainContext::default().iteration(false) {}
        data.item = "renamed during synchronization.mp4".into();
        row.update(&data);
        assert_eq!(row.item_text(), data.item);
        assert_eq!(row.item.tooltip_text().as_deref(), Some(data.item.as_str()));
        data.item.clear();
        row.update(&data);
        assert_eq!(row.item_text(), "renamed during synchronization.mp4");
        window.set_visible(false);
        window.close();
    }
}
