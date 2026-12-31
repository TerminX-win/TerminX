//! TerminX configuration: layered TOML config with sensible defaults.
//!
//! Search order for the config file:
//!   1. `$TERMINX_CONFIG`
//!   2. `<config dir>/terminx/config.toml`
//!
//! Every section has a `Default`, so a missing or partially-written config
//! always yields a working terminal.

use std::collections::HashMap;
use std::path::PathBuf;

use serde::{Deserialize, Serialize};

/// Top-level TerminX configuration.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
#[serde(default)]
pub struct Config {
    pub window: WindowSection,
    pub font: FontSection,
    pub shell: ShellSection,
    pub theme: ThemeSection,
    /// Key chord -> action name, e.g. `"ctrl+shift+t" = "new-tab"`.
    pub keys: HashMap<String, String>,
    pub script: ScriptSection,
    pub terminal: TerminalSection,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct WindowSection {
    /// Initial inner width in pixels.
    pub width: u32,
    /// Initial inner height in pixels.
    pub height: u32,
    pub title: String,
    pub decorations: bool,
    /// Keep the window maximized on startup.
    pub maximized: bool,
}

impl Default for WindowSection {
    fn default() -> Self {
        Self {
            width: 1100,
            height: 720,
            title: "TerminX".into(),
            decorations: true,
            maximized: false,
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct FontSection {
    /// Explicit path to a monospace font file. When `None`, well-known system
    /// fonts are probed in order.
    pub path: Option<String>,
    /// Font size in pixels (glyph pixel size).
    pub size: f32,
    /// Extra line height multiplier (1.0 = font's natural line height).
    pub line_height: f32,
}

impl Default for FontSection {
    fn default() -> Self {
        Self { path: None, size: 15.0, line_height: 1.2 }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ShellSection {
    /// Program to launch; `None` uses the platform default login shell.
    pub program: Option<String>,
    pub args: Vec<String>,
    /// Startup working directory; `None` inherits TerminX's cwd.
    pub working_directory: Option<String>,
}

impl Default for ShellSection {
    fn default() -> Self {
        Self { program: None, args: Vec::new(), working_directory: None }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct TerminalSection {
    /// Lines of scrollback history.
    pub scrollback: usize,
}

impl Default for TerminalSection {
    fn default() -> Self {
        Self { scrollback: 10_000 }
    }
}

/// TerminX brand theme: green-on-black by default.
#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ThemeSection {
    pub background: String,
    pub foreground: String,
    pub cursor: String,
    pub cursor_text: String,
    pub selection: String,
    /// The 16 ANSI palette colors as `#rrggbb`.
    pub palette: Vec<String>,
}

impl Default for ThemeSection {
    fn default() -> Self {
        Self {
            background: "#000000".into(),
            foreground: "#00ff00".into(),
            cursor: "#00ff00".into(),
            cursor_text: "#000000".into(),
            selection: "#004400".into(),
            palette: vec![
                // Normal
                "#000000".into(),
                "#ff5555".into(),
                "#50fa7b".into(),
                "#f1fa8c".into(),
                "#bd93f9".into(),
                "#ff79c6".into(),
                "#8be9fd".into(),
                "#bbbbbb".into(),
                // Bright
                "#555555".into(),
                "#ff6e6e".into(),
                "#69ff94".into(),
                "#ffffa5".into(),
                "#d6acff".into(),
                "#ff92df".into(),
                "#a4ffff".into(),
                "#ffffff".into(),
            ],
        }
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct ScriptSection {
    /// Enable the Rhai scripting layer.
    pub enabled: bool,
    /// Path to the startup script; resolved relative to the config dir.
    pub path: String,
}

impl Default for ScriptSection {
    fn default() -> Self {
        Self { enabled: true, path: "terminx.rhai".into() }
    }
}

impl Config {
    /// Path of the config file TerminX will read from.
    pub fn config_path() -> PathBuf {
        if let Ok(p) = std::env::var("TERMINX_CONFIG") {
            return PathBuf::from(p);
        }
        config_dir().join("config.toml")
    }

    /// Load the config, falling back to defaults on any error.
    pub fn load() -> Self {
        let path = Self::config_path();
        match std::fs::read_to_string(&path) {
            Ok(text) => match toml::from_str::<Config>(&text) {
                Ok(cfg) => cfg,
                Err(err) => {
                    log::error!("terminx: invalid config {}: {err}", path.display());
                    Config::default()
                }
            },
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => Config::default(),
            Err(err) => {
                log::error!("terminx: cannot read config {}: {err}", path.display());
                Config::default()
            }
        }
    }

    /// Parse `#rrggbb` (or `#rgb`) into an sRGB triple.
    pub fn parse_hex(s: &str) -> Option<[f32; 3]> {
        let s = s.trim().trim_start_matches('#');
        let expand = |c: u8| c as f32 / 255.0;
        match s.len() {
            6 => {
                let r = u8::from_str_radix(&s[0..2], 16).ok()?;
                let g = u8::from_str_radix(&s[2..4], 16).ok()?;
                let b = u8::from_str_radix(&s[4..6], 16).ok()?;
                Some([expand(r), expand(g), expand(b)])
            }
            3 => {
                let r = u8::from_str_radix(&s[0..1], 16).ok()? * 17;
                let g = u8::from_str_radix(&s[1..2], 16).ok()? * 17;
                let b = u8::from_str_radix(&s[2..3], 16).ok()? * 17;
                Some([expand(r), expand(g), expand(b)])
            }
            _ => None,
        }
    }

    /// User configuration directory for TerminX.
    pub fn user_dir() -> PathBuf {
        config_dir().join("terminx")
    }
}

fn config_dir() -> PathBuf {
    #[cfg(windows)]
    {
        std::env::var_os("APPDATA")
            .map(PathBuf::from)
            .unwrap_or_else(|| PathBuf::from("."))
    }
    #[cfg(target_os = "macos")]
    {
        std::env::var_os("HOME")
            .map(|h| PathBuf::from(h).join("Library/Application Support"))
            .unwrap_or_else(|| PathBuf::from("."))
    }
    #[cfg(all(unix, not(target_os = "macos")))]
    {
        if let Ok(xdg) = std::env::var("XDG_CONFIG_HOME") {
            if !xdg.is_empty() {
                return PathBuf::from(xdg);
            }
        }
        std::env::var_os("HOME")
            .map(|h| PathBuf::from(h).join(".config"))
            .unwrap_or_else(|| PathBuf::from("."))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_valid() {
        let cfg = Config::default();
        assert_eq!(cfg.theme.palette.len(), 16);
        assert!(Config::parse_hex("#00ff00").is_some());
        assert!(Config::parse_hex("#0f0").is_some());
        assert!(Config::parse_hex("nonsense").is_none());
    }

    #[test]
    fn partial_toml_parses() {
        let cfg: Config = toml::from_str("[font]\nsize = 18.0\n").unwrap();
        assert_eq!(cfg.font.size, 18.0);
        assert_eq!(cfg.window.width, 1100);
    }
}
