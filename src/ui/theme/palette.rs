//! Colors of the themes: their own, or in a KDE session the ones of the session.
use super::Style;
use adw::gtk::gdk;
use std::collections::HashMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Color(u8, u8, u8);

impl Color {
    /// Reads `r,g,b`, `r,g,b,a` or `#rrggbb`, as KDE stores colors.
    fn parse(value: &str) -> Option<Self> {
        if let Some(digits) = value.trim().strip_prefix('#') {
            let digits = (digits.len() == 6 && digits.is_ascii()).then_some(digits)?;
            let channel = |at| u8::from_str_radix(&digits[at..at + 2], 16).ok();
            return Some(Self(channel(0)?, channel(2)?, channel(4)?));
        }
        let mut channels = value.split(',').map(|channel| channel.trim().parse().ok());
        Some(Self(
            channels.next()??,
            channels.next()??,
            channels.next()??,
        ))
    }

    fn is_dark(self) -> bool {
        let Self(red, green, blue) = self;
        u32::from(red) * 299 + u32::from(green) * 587 + u32::from(blue) * 114 < 128_000
    }

    /// This color with `percent` of `other` in it.
    fn mix(self, other: Self, percent: u32) -> Self {
        let channel = |from: u8, to: u8| {
            ((u32::from(from) * (100 - percent) + u32::from(to) * percent) / 100) as u8
        };
        Self(
            channel(self.0, other.0),
            channel(self.1, other.1),
            channel(self.2, other.2),
        )
    }

    fn css(self) -> String {
        format!("#{:02x}{:02x}{:02x}", self.0, self.1, self.2)
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(super) struct Palette {
    window: Color,
    /// Entries, lists and popovers.
    view: Color,
    sidebar: Color,
    text: Color,
    header: Color,
    /// The bar of a window in the background.
    backdrop: Color,
    card: Color,
    button: Color,
    line: Color,
    accent: Color,
    accent_text: Color,
}

const WHITE: Color = Color(0xff, 0xff, 0xff);

const PLASMA_LIGHT: Palette = Palette {
    window: Color(0xf7, 0xf9, 0xfd),
    view: Color(0xf7, 0xf9, 0xfd),
    sidebar: Color(0xf7, 0xf9, 0xfd),
    text: Color(0x23, 0x26, 0x29),
    header: Color(0xdf, 0xe5, 0xf2),
    backdrop: Color(0xee, 0xf2, 0xf9),
    card: Color(0xee, 0xf2, 0xf9),
    button: Color(0xe9, 0xee, 0xf7),
    line: Color(0xcd, 0xd1, 0xd7),
    accent: Color(0x3f, 0x8a, 0xe0),
    accent_text: WHITE,
};
const PLASMA_DARK: Palette = Palette {
    window: Color(0x1d, 0x20, 0x27),
    view: Color(0x1d, 0x20, 0x27),
    sidebar: Color(0x1d, 0x20, 0x27),
    text: Color(0xfc, 0xfc, 0xfc),
    header: Color(0x29, 0x2d, 0x38),
    backdrop: Color(0x25, 0x29, 0x34),
    card: Color(0x25, 0x29, 0x34),
    button: Color(0x2d, 0x33, 0x40),
    line: Color(0x47, 0x4a, 0x54),
    ..PLASMA_LIGHT
};

// Greybird, with a lighter window than the one it gives to dialogs.
const XFCE_LIGHT: Palette = Palette {
    window: Color(0xe4, 0xe4, 0xe4),
    view: Color(0xfc, 0xfc, 0xfc),
    sidebar: Color(0xfc, 0xfc, 0xfc),
    text: Color(0x21, 0x21, 0x21),
    header: Color(0xce, 0xce, 0xce),
    backdrop: Color(0xda, 0xda, 0xda),
    card: Color(0xfc, 0xfc, 0xfc),
    button: Color(0xe8, 0xe8, 0xe8),
    line: Color(0xb0, 0xb0, 0xb0),
    accent: Color(0x39, 0x8e, 0xe7),
    accent_text: WHITE,
};
const XFCE_DARK: Palette = Palette {
    window: Color(0x3b, 0x3e, 0x3f),
    view: Color(0x2d, 0x2e, 0x30),
    sidebar: Color(0x2d, 0x2e, 0x30),
    text: Color(0xee, 0xee, 0xec),
    header: Color(0x3b, 0x3e, 0x3f),
    backdrop: Color(0x35, 0x38, 0x39),
    card: Color(0x2d, 0x2e, 0x30),
    button: Color(0x46, 0x4a, 0x4b),
    line: Color(0x1d, 0x1f, 0x1f),
    accent: Color(0x14, 0x5b, 0xa6),
    accent_text: WHITE,
};

// Mint-Y of Linux Mint 27.
const MINT_LIGHT: Palette = Palette {
    window: Color(0xf8, 0xf8, 0xf9),
    view: WHITE,
    sidebar: WHITE,
    text: Color(0x30, 0x30, 0x33),
    header: Color(0xeb, 0xeb, 0xed),
    backdrop: Color(0xf3, 0xf3, 0xf4),
    card: WHITE,
    button: WHITE,
    line: Color(0xd0, 0xd0, 0xd3),
    accent: Color(0x1f, 0x9e, 0xde),
    accent_text: WHITE,
};
const MINT_DARK: Palette = Palette {
    window: Color(0x2e, 0x2e, 0x33),
    view: Color(0x33, 0x33, 0x39),
    sidebar: Color(0x33, 0x33, 0x39),
    text: Color(0xf0, 0xf0, 0xf2),
    header: Color(0x22, 0x22, 0x26),
    backdrop: Color(0x28, 0x28, 0x2c),
    card: Color(0x33, 0x33, 0x39),
    button: Color(0x3e, 0x3e, 0x45),
    line: Color(0x20, 0x20, 0x24),
    ..MINT_LIGHT
};

const MACOS_LIGHT: Palette = Palette {
    window: Color(0xf5, 0xf5, 0xf7),
    view: WHITE,
    sidebar: Color(0xea, 0xea, 0xee),
    text: Color(0x1d, 0x1d, 0x1f),
    header: Color(0xf5, 0xf5, 0xf7),
    backdrop: Color(0xf5, 0xf5, 0xf7),
    card: WHITE,
    button: WHITE,
    line: Color(0xe0, 0xe0, 0xe5),
    accent: Color(0x00, 0x7a, 0xff),
    accent_text: WHITE,
};
const MACOS_DARK: Palette = Palette {
    window: Color(0x1e, 0x1e, 0x20),
    view: Color(0x2c, 0x2c, 0x2e),
    sidebar: Color(0x2a, 0x2a, 0x2d),
    text: Color(0xf5, 0xf5, 0xf7),
    header: Color(0x1e, 0x1e, 0x20),
    backdrop: Color(0x1e, 0x1e, 0x20),
    card: Color(0x2c, 0x2c, 0x2e),
    button: Color(0x48, 0x48, 0x4a),
    line: Color(0x3c, 0x3c, 0x3f),
    accent: Color(0x0a, 0x84, 0xff),
    accent_text: WHITE,
};

impl Palette {
    /// The colors of `style`, with the accent that the desktop reports.
    pub(super) fn new(style: Style, accent: Option<Color>, dark: bool) -> Self {
        let (light_colors, dark_colors) = match style {
            Style::Plasma => (PLASMA_LIGHT, PLASMA_DARK),
            Style::Xfce => (XFCE_LIGHT, XFCE_DARK),
            Style::Mint => (MINT_LIGHT, MINT_DARK),
            Style::Macos => (MACOS_LIGHT, MACOS_DARK),
        };
        let own = if dark { dark_colors } else { light_colors };
        Self {
            accent: accent.unwrap_or(own.accent),
            ..own
        }
    }

    /// The Plasma colors of a KDE session. Its accent is always used, and its other colors
    /// only when they are as light or dark as the window, which the user can fix in the
    /// preferences.
    pub(super) fn plasma(session: &HashMap<String, String>, dark: bool) -> Self {
        let color = |key: &str| session.get(key).and_then(|value| Color::parse(value));
        let accent =
            color("Colors:Selection/BackgroundNormal").or_else(|| color("General/AccentColor"));
        let own = Self::new(Style::Plasma, accent, dark);
        let own = Self {
            accent_text: color("Colors:Selection/ForegroundNormal").unwrap_or(own.accent_text),
            ..own
        };
        let (Some(window), Some(text), Some(card)) = (
            color("Colors:View/BackgroundNormal"),
            color("Colors:View/ForegroundNormal"),
            color("Colors:Window/BackgroundNormal"),
        ) else {
            return own;
        };
        if window.is_dark() != dark || text.is_dark() == dark {
            return own;
        }
        Self {
            window,
            view: window,
            sidebar: window,
            text,
            card,
            // The bar recedes with the window, as in Plasma.
            backdrop: card,
            header: color("Colors:Header/BackgroundNormal")
                .filter(|header| header.is_dark() == dark)
                .unwrap_or(card),
            button: color("Colors:Button/BackgroundNormal")
                .filter(|button| button.is_dark() == dark)
                .unwrap_or(card),
            line: card.mix(text, 16),
            ..own
        }
    }

    /// Declares the colors for the stylesheet and replaces the ones of libadwaita.
    pub(super) fn variables(self, high_contrast: bool) -> String {
        let line = if high_contrast {
            self.card.mix(self.text, 60)
        } else {
            self.line
        };
        let mut css = String::from(":root{");
        for (names, color) in [
            (&["theme-line", "sidebar-border-color"][..], line),
            (&["theme-button"], self.button),
            (&["accent-bg-color"], self.accent),
            (&["accent-fg-color"], self.accent_text),
            (&["window-bg-color", "dialog-bg-color"], self.window),
            (&["view-bg-color", "popover-bg-color"], self.view),
            (
                &[
                    "sidebar-bg-color",
                    "sidebar-backdrop-color",
                    "secondary-sidebar-bg-color",
                    "secondary-sidebar-backdrop-color",
                ],
                self.sidebar,
            ),
            (
                &[
                    "window-fg-color",
                    "view-fg-color",
                    "sidebar-fg-color",
                    "secondary-sidebar-fg-color",
                    "headerbar-fg-color",
                    "card-fg-color",
                    "dialog-fg-color",
                    "popover-fg-color",
                ],
                self.text,
            ),
            (&["headerbar-bg-color"], self.header),
            (&["headerbar-backdrop-color"], self.backdrop),
            (&["card-bg-color"], self.card),
        ] {
            for name in names {
                css.push_str(&format!("--{name}:{};", color.css()));
            }
        }
        css.push_str("}\n");
        css
    }
}

impl From<gdk::RGBA> for Color {
    fn from(color: gdk::RGBA) -> Self {
        let channel = |value: f32| (value * 255.0).round() as u8;
        Self(
            channel(color.red()),
            channel(color.green()),
            channel(color.blue()),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn breeze_dark() -> HashMap<String, String> {
        [
            ("Colors:View/BackgroundNormal", "20,22,24"),
            ("Colors:View/ForegroundNormal", "252,252,252"),
            ("Colors:Window/BackgroundNormal", "32,35,38"),
            ("Colors:Header/BackgroundNormal", "#292c30"),
            ("Colors:Selection/BackgroundNormal", "233,61,88"),
        ]
        .map(|(key, value)| (key.to_owned(), value.to_owned()))
        .into()
    }

    #[test]
    fn colors_are_read_as_kde_writes_them() {
        assert_eq!(Color::parse("61,174,233"), Some(Color(61, 174, 233)));
        assert_eq!(Color::parse("61, 174, 233, 128"), Some(Color(61, 174, 233)));
        assert_eq!(Color::parse("#3daee9"), Some(Color(61, 174, 233)));
        for invalid in ["", "61,174", "300,0,0", "#3da", "#3daeeé", "red"] {
            assert_eq!(Color::parse(invalid), None, "{invalid}");
        }
    }

    #[test]
    fn the_session_colors_are_used_when_they_match_the_window() {
        let palette = Palette::plasma(&breeze_dark(), true);
        assert_eq!(palette.window, Color(20, 22, 24));
        assert_eq!(palette.header, Color(0x29, 0x2c, 0x30));
        assert_eq!(palette.button, palette.card);
        assert_eq!(palette.accent, Color(233, 61, 88));
    }

    #[test]
    fn a_light_window_keeps_only_the_accent_of_a_dark_session() {
        let palette = Palette::plasma(&breeze_dark(), false);
        assert_eq!(
            palette,
            Palette {
                accent: Color(233, 61, 88),
                ..PLASMA_LIGHT
            }
        );
        assert_eq!(Palette::plasma(&HashMap::new(), true), PLASMA_DARK);
    }

    #[test]
    fn every_theme_is_readable_in_light_and_dark() {
        for style in [Style::Plasma, Style::Xfce, Style::Mint, Style::Macos] {
            for dark in [false, true] {
                let palette = Palette::new(style, None, dark);
                assert_ne!(palette.text.is_dark(), dark, "{style:?}");
                for surface in [
                    palette.window,
                    palette.view,
                    palette.sidebar,
                    palette.header,
                    palette.backdrop,
                    palette.card,
                    palette.button,
                ] {
                    assert_eq!(surface.is_dark(), dark, "{style:?} {surface:?}");
                }
            }
        }
    }

    #[test]
    fn the_accent_of_the_desktop_replaces_only_the_accent() {
        let pink = Color(0xd5, 0x61, 0x99);
        let palette = Palette::new(Style::Mint, Some(pink), true);
        assert_eq!(
            palette,
            Palette {
                accent: pink,
                ..MINT_DARK
            }
        );
    }
}
