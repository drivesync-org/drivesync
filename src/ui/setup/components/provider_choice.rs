//! Native provider selector with a semantic selection event.
use crate::services::setup::RegisteredProvider;
use adw::{gtk, prelude::*};
use drivesync_engine::ProviderId;

pub(in crate::ui::setup) struct ProviderChoice {
    root: gtk::ListBox,
    choice: gtk::CheckButton,
    id: ProviderId,
}
impl ProviderChoice {
    pub(crate) fn new(provider: &RegisteredProvider, group: Option<&Self>) -> Self {
        let row = adw::ActionRow::builder()
            .title(&provider.name)
            .use_markup(false)
            .title_lines(0)
            .margin_top(4)
            .margin_bottom(4)
            .build();
        let choice = gtk::CheckButton::builder()
            .valign(gtk::Align::Center)
            .build();
        choice.update_property(&[gtk::accessible::Property::Label(&provider.name)]);
        if let Some(group) = group {
            choice.set_group(Some(&group.choice));
        }
        row.add_prefix(&crate::ui::components::svg_icon(provider.icon_svg, 32));
        row.add_suffix(&choice);
        row.set_activatable_widget(Some(&choice));
        let root = gtk::ListBox::new();
        root.set_selection_mode(gtk::SelectionMode::None);
        root.add_css_class("boxed-list");
        root.append(&row);
        Self {
            root,
            choice,
            id: provider.id.clone(),
        }
    }
    pub(crate) fn widget(&self) -> &impl IsA<gtk::Widget> {
        &self.root
    }
    pub(crate) fn on_selected(&self, callback: impl Fn(ProviderId, bool) + 'static) {
        let id = self.id.clone();
        self.choice.connect_toggled(move |button| {
            callback(id.clone(), button.is_active());
        });
    }
    pub(crate) fn set_selected(&self, id: Option<&ProviderId>) {
        let active = id == Some(&self.id);
        if self.choice.is_active() != active {
            self.choice.set_active(active);
        }
    }
}
