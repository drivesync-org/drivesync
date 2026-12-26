//! Colors of the Plasma theme: the ones of the KDE session, or its own.
use std::collections::HashMap;

#[derive(Clone, Copy, Debug, PartialEq, Eq)]
struct Color(u8, u8, u8);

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
    text: Color,
    header: Color,
    card: Color,
    button: Color,
    accent: Color,
    accent_text: Color,
}

const LIGHT: Palette = Palette {
    window: Color(0xf7, 0xf9, 0xfd),
    text: Color(0x23, 0x26, 0x29),
    header: Color(0xdf, 0xe5, 0xf2),
    card: Color(0xee, 0xf2, 0xf9),
    button: Color(0xe9, 0xee, 0xf7),
    accent: Color(0x3f, 0x8a, 0xe0),
    accent_text: Color(0xff, 0xff, 0xff),
};
const DARK: Palette = Palette {
    window: Color(0x1d, 0x20, 0x27),
    text: Color(0xfc, 0xfc, 0xfc),
    header: Color(0x29, 0x2d, 0x38),
    card: Color(0x25, 0x29, 0x34),
    button: Color(0x2d, 0x33, 0x40),
    ..LIGHT
};

impl Palette {
    /// The accent always comes from the session. Its other colors are used only when they
    /// are as light or dark as the window, which the user can fix in the preferences.
    pub(super) fn new(session: &HashMap<String, String>, dark: bool) -> Self {
        let color = |key: &str| session.get(key).and_then(|value| Color::parse(value));
        let own = if dark { DARK } else { LIGHT };
        let accent = color("Colors:Selection/BackgroundNormal")
            .or_else(|| color("General/AccentColor"))
            .unwrap_or(own.accent);
        let own = Self {
            accent,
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
            text,
            card,
            header: color("Colors:Header/BackgroundNormal")
                .filter(|header| header.is_dark() == dark)
                .unwrap_or(card),
            button: color("Colors:Button/BackgroundNormal")
                .filter(|button| button.is_dark() == dark)
                .unwrap_or(card),
            ..own
        }
    }

    /// Declares the colors for the stylesheet and replaces the ones of libadwaita.
    pub(super) fn variables(self, high_contrast: bool) -> String {
        let line = self
            .card
            .mix(self.text, if high_contrast { 60 } else { 16 });
        let mut css = String::from(":root{");
        for (names, color) in [
            (&["plasma-line", "sidebar-border-color"][..], line),
            (&["plasma-button"], self.button),
            (&["accent-bg-color"], self.accent),
            (&["accent-fg-color"], self.accent_text),
            (
                &[
                    "window-bg-color",
                    "view-bg-color",
                    "sidebar-bg-color",
                    "sidebar-backdrop-color",
                    "secondary-sidebar-bg-color",
                    "secondary-sidebar-backdrop-color",
                    "dialog-bg-color",
                    "popover-bg-color",
                ],
                self.window,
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
            // The bar of a window in the background recedes, as in Plasma.
            (&["headerbar-backdrop-color"], self.card),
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
        let palette = Palette::new(&breeze_dark(), true);
        assert_eq!(palette.window, Color(20, 22, 24));
        assert_eq!(palette.header, Color(0x29, 0x2c, 0x30));
        assert_eq!(palette.button, palette.card);
        assert_eq!(palette.accent, Color(233, 61, 88));
    }

    #[test]
    fn a_light_window_keeps_only_the_accent_of_a_dark_session() {
        let palette = Palette::new(&breeze_dark(), false);
        assert_eq!(
            palette,
            Palette {
                accent: Color(233, 61, 88),
                ..LIGHT
            }
        );
        assert_eq!(Palette::new(&HashMap::new(), true), DARK);
    }
}
