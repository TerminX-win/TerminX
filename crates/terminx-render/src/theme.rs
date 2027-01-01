//! TerminX theme: resolves alacritty `Color` values against the user theme.

use alacritty_terminal::term::color::Colors;
use alacritty_terminal::vte::ansi::{Color, NamedColor, Rgb};
use terminx_config::ThemeSection;

#[derive(Debug, Clone)]
pub struct Theme {
    pub background: [f32; 3],
    pub foreground: [f32; 3],
    pub cursor: [f32; 3],
    pub cursor_text: [f32; 3],
    pub selection: [f32; 3],
    pub palette: [[f32; 3]; 16],
}

impl Theme {
    pub fn from_section(section: &ThemeSection) -> Self {
        let hex = |s: &str, fallback: [f32; 3]| {
            terminx_config::Config::parse_hex(s).unwrap_or(fallback)
        };
        let mut palette = [[0.0f32; 3]; 16];
        for (i, slot) in palette.iter_mut().enumerate() {
            if let Some(raw) = section.palette.get(i) {
                *slot = hex(raw, *slot);
            }
        }
        Self {
            background: hex(&section.background, [0.0, 0.0, 0.0]),
            foreground: hex(&section.foreground, [0.0, 1.0, 0.0]),
            cursor: hex(&section.cursor, [0.0, 1.0, 0.0]),
            cursor_text: hex(&section.cursor_text, [0.0, 0.0, 0.0]),
            selection: hex(&section.selection, [0.0, 0.27, 0.0]),
            palette,
        }
    }

    /// Resolve a named color (with theme fallbacks for unset palette entries).
    pub fn named(&self, nc: NamedColor) -> [f32; 3] {
        match nc {
            NamedColor::Foreground => self.foreground,
            NamedColor::Background => self.background,
            NamedColor::Cursor => self.cursor,
            NamedColor::BrightForeground => self.palette[15],
            NamedColor::DimForeground => scale(self.foreground, 0.6),
            other => {
                let idx = other as usize;
                match idx {
                    0..=15 => self.palette[idx],
                    // DimBlack..=DimWhite
                    259..=266 => scale(self.palette[idx - 259], 0.6),
                    _ => self.foreground,
                }
            }
        }
    }

    /// Resolve a 256-color palette index (color cube + grayscale ramp).
    pub fn indexed(&self, idx: u8) -> [f32; 3] {
        match idx {
            0..=15 => self.palette[idx as usize],
            16..=231 => {
                let i = idx as usize - 16;
                let level = |v: usize| -> f32 {
                    if v == 0 {
                        0.0
                    } else {
                        (55 + v * 40) as f32 / 255.0
                    }
                };
                [level(i / 36), level((i % 36) / 6), level(i % 6)]
            }
            // idx is u8, so 232..=255 completes the range.
            232..=255 => {
                let v = (8 + (idx as usize - 232) * 10) as f32 / 255.0;
                [v, v, v]
            }
        }
    }
}

/// Resolve any terminal color against the theme.
pub fn resolve(colors: &Colors, theme: &Theme, color: Color) -> [f32; 3] {
    let from_rgb = |rgb: Rgb| [rgb.r as f32 / 255.0, rgb.g as f32 / 255.0, rgb.b as f32 / 255.0];
    match color {
        Color::Spec(rgb) => from_rgb(rgb),
        Color::Named(nc) => colors[nc].map(from_rgb).unwrap_or_else(|| theme.named(nc)),
        Color::Indexed(idx) => colors[idx as usize]
            .map(from_rgb)
            .unwrap_or_else(|| theme.indexed(idx)),
    }
}

pub fn scale(c: [f32; 3], f: f32) -> [f32; 3] {
    [c[0] * f, c[1] * f, c[2] * f]
}

#[cfg(test)]
mod tests {
    use super::*;
    use terminx_config::ThemeSection;

    #[test]
    fn cube_and_gray() {
        let t = Theme::from_section(&ThemeSection::default());
        // Index 16 = color cube (0,0,0).
        assert_eq!(t.indexed(16), [0.0, 0.0, 0.0]);
        // Gray ramp start: 8/255.
        let g = t.indexed(232);
        assert!((g[0] - 8.0 / 255.0).abs() < 1e-6);
        // Palette passthrough.
        assert_eq!(t.indexed(1), t.palette[1]);
    }

    #[test]
    fn hex_parse() {
        let t = Theme::from_section(&ThemeSection {
            background: "#102030".into(),
            ..Default::default()
        });
        assert!((t.background[0] - 16.0 / 255.0).abs() < 1e-6);
        assert!((t.background[2] - 0x30 as f32 / 255.0).abs() < 1e-6);
    }
}

#[cfg(test)]
mod resolve_tests {
    use super::*;
    use alacritty_terminal::term::color::Colors;
    use alacritty_terminal::vte::ansi::{Color, NamedColor};

    fn default_theme() -> Theme {
        Theme::from_section(&ThemeSection::default())
    }

    #[test]
    fn named_colors_resolve_to_palette() {
        let theme = default_theme();
        let colors = Colors::default();

        let red = resolve(&colors, &theme, Color::Named(NamedColor::Red));
        assert!(red[0] > 0.9 && red[1] < 0.5, "red resolved to {red:?}");

        let blue = resolve(&colors, &theme, Color::Named(NamedColor::Blue));
        assert!(blue[2] > 0.5, "blue resolved to {blue:?}");

        let green = resolve(&colors, &theme, Color::Named(NamedColor::Green));
        assert!(green[1] > 0.5, "green resolved to {green:?}");
    }

    #[test]
    fn indexed_colors_resolve_to_palette() {
        let theme = default_theme();
        let colors = Colors::default();

        let idx_red = resolve(&colors, &theme, Color::Indexed(1));
        assert!(idx_red[0] > 0.9, "indexed 1 resolved to {idx_red:?}");

        // Color cube entry 196 = pure red.
        let cube_red = resolve(&colors, &theme, Color::Indexed(196));
        assert!(cube_red[0] > 0.9 && cube_red[1] < 0.1, "196 -> {cube_red:?}");
    }

    #[test]
    fn palette_is_populated_from_defaults() {
        let theme = default_theme();
        assert_ne!(theme.palette[1], [0.0, 0.0, 0.0], "red slot is black");
        assert_ne!(theme.palette[4], [0.0, 0.0, 0.0], "blue slot is black");
    }
}
