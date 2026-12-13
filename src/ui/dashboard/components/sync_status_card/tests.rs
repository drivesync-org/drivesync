use super::*;

#[test]
#[ignore = "requires an isolated GTK display"]
fn sync_health_card_visual_fixture() {
    adw::init().unwrap();
    let card = SyncStatusCard::new();
    let calls = Rc::new(Cell::new(0));
    card.connect_activated({
        let calls = calls.clone();
        move || calls.set(calls.get() + 1)
    });
    let window = gtk::Window::builder()
        .default_width(420)
        .child(&card.widget)
        .build();
    window.present();
    for theme in [adw::ColorScheme::ForceLight, adw::ColorScheme::ForceDark] {
        adw::StyleManager::default().set_color_scheme(theme);
        let mut heights = Vec::new();
        for (state, title, actionable) in [
            (Summary::NotStarted, "Synchronization not started", false),
            (Summary::Starting, "Preparing synchronization", false),
            (Summary::Synchronizing, "Synchronizing files", false),
            (Summary::Checking, "Checking files", false),
            (Summary::Waiting, "Waiting to continue", false),
            (Summary::NeedsAttention, "Attention required", true),
            (Summary::Synchronized, "Synchronized", false),
            (Summary::Unverified, "Files not yet verified", false),
            (Summary::Stopping, "Stopping synchronization", false),
            (Summary::Stopped, "Synchronization stopped", false),
            (Summary::Unavailable, "Synchronization unavailable", false),
            (Summary::Synchronizing, "Synchronizing files", true),
            (Summary::Synchronizing, "Synchronizing files", false),
        ] {
            card.update(state, actionable);
            assert_eq!(card.row.title(), gettext(title));
            assert_eq!(card.row.is_activatable(), actionable);
            assert_eq!(card.arrow.is_visible(), actionable);
            heights.push(card.row.measure(gtk::Orientation::Vertical, 320).0);
            assert!(
                gtk::IconTheme::for_display(&gtk::gdk::Display::default().unwrap())
                    .has_icon(card.icon.icon_name().unwrap().as_str())
            );
            let before = calls.get();
            card.row.emit_by_name::<()>("activated", &[]);
            assert_eq!(calls.get(), before + usize::from(actionable));
        }
        assert!(heights.iter().all(|height| *height == heights[0]));
    }
    window.close();
}
