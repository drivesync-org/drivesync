//! Appearance themes: the colors, shapes and icons of the widgets, never their layout.
//!
//! GNOME is libadwaita as it is. Plasma is a stylesheet over it, with the colors, icons
//! and font that the KDE session publishes through the Settings portal. A choice applies
//! to the open windows at once.
mod kde;
mod palette;
use crate::services::preferences::{Preferences, Theme};
use adw::gtk::{self, gdk, glib};
use palette::Palette;
use std::{cell::RefCell, collections::HashMap};

const SHAPES: &str = include_str!("plasma.css");
/// Below the styles of the pages, which refine their own widgets.
const PRIORITY: u32 = gtk::STYLE_PROVIDER_PRIORITY_APPLICATION - 1;
/// Used when the session names no icon theme.
const ICONS: &str = "breeze";
const WINDOW_BUTTONS: &str = ":minimize,maximize,close";
/// GTK settings that the Plasma theme replaces.
const REPLACED: [&str; 3] = [
    "gtk-icon-theme-name",
    "gtk-font-name",
    "gtk-decoration-layout",
];

#[derive(Default)]
struct State {
    /// Present while the Plasma theme is applied.
    provider: Option<gtk::CssProvider>,
    /// Appearance of the KDE session; empty elsewhere.
    session: HashMap<String, String>,
}

thread_local! {
    static STATE: RefCell<State> = RefCell::default();
}

/// Applies the stored theme and follows the color scheme and the KDE session.
pub(crate) fn install() {
    apply(Preferences::load().theme);
    let manager = adw::StyleManager::default();
    manager.connect_dark_notify(|_| refresh());
    manager.connect_high_contrast_notify(|_| refresh());
    kde::watch(|session| {
        STATE.with_borrow_mut(|state| state.session = session);
        refresh();
    });
}

/// Changes the open windows to `theme`.
pub(crate) fn apply(theme: Theme) {
    let desktop = std::env::var("XDG_CURRENT_DESKTOP").ok();
    let (Some(display), Some(settings)) = (gdk::Display::default(), gtk::Settings::default())
    else {
        return;
    };
    let applied = STATE.with_borrow(|state| state.provider.clone());
    match (plasma(theme, desktop.as_deref()), applied) {
        (true, None) => {
            let provider = gtk::CssProvider::new();
            STATE.with_borrow_mut(|state| state.provider = Some(provider.clone()));
            complete_icons(&display);
            refresh();
            gtk::style_context_add_provider_for_display(&display, &provider, PRIORITY);
        }
        (false, Some(provider)) => {
            gtk::style_context_remove_provider_for_display(&display, &provider);
            STATE.with_borrow_mut(|state| state.provider = None);
            for name in REPLACED {
                settings.reset_property(name);
            }
        }
        _ => {}
    }
}

/// Whether `theme` looks like Plasma in `desktop`, the colon-separated
/// `XDG_CURRENT_DESKTOP`.
fn plasma(theme: Theme, desktop: Option<&str>) -> bool {
    match theme {
        Theme::Automatic => desktop.is_some_and(|value| {
            value
                .split(':')
                .any(|name| name.eq_ignore_ascii_case("KDE"))
        }),
        Theme::Gnome => false,
        Theme::Plasma => true,
    }
}

/// Offers the symbolic icons of Adwaita to any icon theme that lacks them. Breeze does not
/// inherit from it, and GTK takes the loose files of a search path when no theme has a name.
fn complete_icons(display: &gdk::Display) {
    let theme = gtk::IconTheme::for_display(display);
    let known = theme.search_path();
    for data in glib::system_data_dirs() {
        let Ok(contexts) = std::fs::read_dir(data.join("icons/Adwaita/symbolic")) else {
            continue;
        };
        for context in contexts.flatten().map(|entry| entry.path()) {
            if !known.contains(&context) {
                theme.add_search_path(context);
            }
        }
    }
}

/// Brings the applied Plasma theme up to date; does nothing under the GNOME theme.
fn refresh() {
    let Some((provider, session)) = STATE.with_borrow(|state| {
        let provider = state.provider.clone()?;
        Some((provider, state.session.clone()))
    }) else {
        return;
    };
    let manager = adw::StyleManager::default();
    let palette = Palette::new(&session, manager.is_dark());
    provider.load_from_string(&format!(
        "{}{SHAPES}",
        palette.variables(manager.is_high_contrast())
    ));
    let Some(settings) = gtk::Settings::default() else {
        return;
    };
    let icons = session
        .get("Icons/Theme")
        .filter(|name| !name.is_empty())
        .map_or(ICONS, String::as_str);
    settings.set_gtk_icon_theme_name(Some(icons));
    if let Some(font) = session.get("General/font").and_then(|value| font(value)) {
        settings.set_gtk_font_name(Some(&font));
    }
    let buttons = settings.gtk_decoration_layout();
    if !buttons.is_some_and(|layout| layout.contains("minimize")) {
        settings.set_gtk_decoration_layout(Some(WINDOW_BUTTONS));
    }
}

/// Family and point size of a Qt font description, as GTK writes them.
fn font(description: &str) -> Option<String> {
    let mut fields = description.split(',').map(str::trim);
    let family = fields.next().filter(|family| !family.is_empty())?;
    let size: f64 = fields.next()?.parse().ok()?;
    (size > 0.0).then(|| format!("{family} {size}"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn automatic_follows_the_desktop_and_a_choice_overrides_it() {
        for desktop in [Some("KDE"), Some("ubuntu:KDE")] {
            assert!(plasma(Theme::Automatic, desktop));
        }
        for desktop in [Some("GNOME"), Some("ubuntu:GNOME"), None] {
            assert!(!plasma(Theme::Automatic, desktop));
        }
        assert!(plasma(Theme::Plasma, Some("GNOME")));
        assert!(!plasma(Theme::Gnome, Some("KDE")));
    }

    #[test]
    fn qt_fonts_become_gtk_fonts() {
        assert_eq!(
            font("Noto Sans,10,-1,5,400,0,0,0,0,0"),
            Some("Noto Sans 10".into())
        );
        assert_eq!(font("Inter,10.5,-1,5,50"), Some("Inter 10.5".into()));
        assert_eq!(font("Noto Sans,-1,16"), None);
        assert_eq!(font(""), None);
    }
}
