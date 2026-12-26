//! Appearance themes: the colors, shapes and icons of the widgets, never their layout.
//!
//! GNOME is libadwaita as it is. Every other theme is a stylesheet over it, in light and
//! dark, with the accent color of the desktop. In a KDE session Plasma also takes the
//! colors, icons and font that the session publishes through the Settings portal. A choice
//! applies to the open windows at once.
mod kde;
mod palette;
use crate::services::preferences::{Preferences, Theme};
use adw::gtk::{self, gdk, glib};
use palette::Palette;
use std::{cell::RefCell, collections::HashMap};

/// Shapes that the themes share.
const BASE: &str = include_str!("base.css");
/// Below the styles of the pages, which refine their own widgets.
const PRIORITY: u32 = gtk::STYLE_PROVIDER_PRIORITY_APPLICATION - 1;
/// Icons of Plasma when the session names no theme. The other themes keep the icons of the
/// desktop.
const BREEZE_ICONS: &str = "breeze";
/// GTK settings that a theme can replace.
const REPLACED: [&str; 3] = [
    "gtk-icon-theme-name",
    "gtk-font-name",
    "gtk-decoration-layout",
];

/// A look other than the one of GNOME.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
enum Style {
    Plasma,
    Xfce,
    Mint,
    Macos,
}

impl Style {
    /// Style of `theme` in `desktop`, the colon-separated `XDG_CURRENT_DESKTOP`. GNOME and
    /// unknown desktops have none.
    fn new(theme: Theme, desktop: Option<&str>) -> Option<Self> {
        match theme {
            Theme::Automatic => {
                desktop?
                    .split(':')
                    .find_map(|name| match name.to_ascii_lowercase().as_str() {
                        "kde" => Some(Self::Plasma),
                        "xfce" => Some(Self::Xfce),
                        "x-cinnamon" | "cinnamon" => Some(Self::Mint),
                        _ => None,
                    })
            }
            Theme::Gnome => None,
            Theme::Plasma => Some(Self::Plasma),
            Theme::Xfce => Some(Self::Xfce),
            Theme::Mint => Some(Self::Mint),
            Theme::Macos => Some(Self::Macos),
        }
    }

    fn shapes(self) -> &'static str {
        match self {
            Self::Plasma => include_str!("plasma.css"),
            Self::Xfce => include_str!("xfce.css"),
            Self::Mint => include_str!("mint.css"),
            Self::Macos => include_str!("macos.css"),
        }
    }

    /// Window buttons to show instead of `current`, the ones of the desktop.
    fn window_buttons(self, current: Option<&str>) -> Option<&'static str> {
        match self {
            Self::Macos => Some("close,minimize,maximize:"),
            _ if current.is_some_and(|layout| layout.contains("minimize")) => None,
            _ => Some(":minimize,maximize,close"),
        }
    }
}

#[derive(Default)]
struct State {
    /// The style in the open windows; none under the GNOME theme.
    applied: Option<(Style, gtk::CssProvider)>,
    /// Appearance of the KDE session; empty elsewhere.
    session: HashMap<String, String>,
}

thread_local! {
    static STATE: RefCell<State> = RefCell::default();
}

/// Applies the stored theme and follows the appearance of the desktop.
pub(crate) fn install() {
    apply(Preferences::load().theme);
    let manager = adw::StyleManager::default();
    manager.connect_dark_notify(|_| refresh());
    manager.connect_high_contrast_notify(|_| refresh());
    manager.connect_accent_color_notify(|_| refresh());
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
    let style = Style::new(theme, desktop.as_deref());
    let applied = STATE.with_borrow_mut(|state| state.applied.take());
    if applied.as_ref().map(|(style, _)| *style) == style {
        STATE.with_borrow_mut(|state| state.applied = applied);
        return;
    }
    if let Some((_, provider)) = applied {
        gtk::style_context_remove_provider_for_display(&display, &provider);
        for name in REPLACED {
            settings.reset_property(name);
        }
    }
    if let Some(style) = style {
        let provider = gtk::CssProvider::new();
        STATE.with_borrow_mut(|state| state.applied = Some((style, provider.clone())));
        complete_icons(&display);
        refresh();
        gtk::style_context_add_provider_for_display(&display, &provider, PRIORITY);
    }
}

/// Offers the symbolic icons of Adwaita to any icon theme that lacks them. Breeze, for
/// one, does not inherit from it, and GTK takes the loose files of a search path when no theme has a name.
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

/// Brings the applied style up to date; does nothing under the GNOME theme.
fn refresh() {
    let Some((style, provider, session)) = STATE.with_borrow(|state| {
        let (style, provider) = state.applied.clone()?;
        Some((style, provider, state.session.clone()))
    }) else {
        return;
    };
    let Some(settings) = gtk::Settings::default() else {
        return;
    };
    let manager = adw::StyleManager::default();
    let palette = if style == Style::Plasma && !session.is_empty() {
        Palette::plasma(&session, manager.is_dark())
    } else {
        // Blue is also what libadwaita reports without a choice of the user, and every
        // style has its own.
        let accent = Some(manager.accent_color())
            .filter(|accent| *accent != adw::AccentColor::Blue)
            .map(|accent| accent.to_rgba().into());
        Palette::new(style, accent, manager.is_dark())
    };
    provider.load_from_string(&format!(
        "{}{BASE}{}",
        palette.variables(manager.is_high_contrast()),
        style.shapes()
    ));
    if style == Style::Plasma {
        let icons = session
            .get("Icons/Theme")
            .filter(|name| !name.is_empty())
            .map_or(BREEZE_ICONS, String::as_str);
        settings.set_gtk_icon_theme_name(Some(icons));
        if let Some(font) = session.get("General/font").and_then(|value| font(value)) {
            settings.set_gtk_font_name(Some(&font));
        }
    }
    let current = settings.gtk_decoration_layout();
    if let Some(buttons) = style.window_buttons(current.as_deref()) {
        settings.set_gtk_decoration_layout(Some(buttons));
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
        for (desktop, style) in [
            (Some("KDE"), Some(Style::Plasma)),
            (Some("ubuntu:KDE"), Some(Style::Plasma)),
            (Some("XFCE"), Some(Style::Xfce)),
            (Some("X-Cinnamon"), Some(Style::Mint)),
            (Some("GNOME"), None),
            (Some("ubuntu:GNOME"), None),
            (Some("sway"), None),
            (None, None),
        ] {
            assert_eq!(Style::new(Theme::Automatic, desktop), style, "{desktop:?}");
        }
        assert_eq!(Style::new(Theme::Macos, Some("GNOME")), Some(Style::Macos));
        assert_eq!(Style::new(Theme::Gnome, Some("KDE")), None);
    }

    #[test]
    fn window_buttons_of_the_desktop_are_kept_unless_some_are_missing() {
        assert_eq!(
            Style::Mint.window_buttons(Some("close,minimize:maximize")),
            None
        );
        assert!(Style::Mint.window_buttons(Some(":close")).is_some());
        assert_eq!(
            Style::Macos.window_buttons(Some(":minimize,maximize,close")),
            Some("close,minimize,maximize:")
        );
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
