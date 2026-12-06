//! User interface settings from `config.toml` in the Scrapdeck config directory.
//!
//! Every key is optional. Colours apply on top of the Light, Dark, or System theme, first from
//! `[colors]` and then from `[colors.dark]` or `[colors.light]` for the active mode.
//!
//! ```toml
//! vault = "~/Notes/scrapdeck"
//! [colors]
//! accent = "#88c0d0"
//! [colors.dark]
//! background = "#2e3440"
//! [window]
//! opacity = 0.92
//! radius = 8
//! font = "Inter"
//! [animation]
//! duration_ms = 140
//! [picker]
//! width = 1080
//! border_width = 2
//! [clipboard]
//! max_entries = 10000
//! max_text_mb = 128
//! max_image_mb = 512
//! when_full = "drop-oldest" # or "notify"
//! ```
//!
//! `[clipboard]` is read by the clipboard service, `scrapdeck-capture`. `vault` holds all of
//! Scrapdeck's data, the library at its root and clipboard history in `clipboard`, and is read
//! once at startup by each program.

use anyhow::{Context, Result};
use gpui::{App, Global, Hsla, Rgba, px};
use gpui_component::{Theme, ThemeColor};
use serde::Deserialize;
use std::{fs, path::PathBuf, time::SystemTime};

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct Config {
    /// Read by `scrapdeck_core::library` and the clipboard service, not by the window.
    pub vault: Option<String>,
    pub colors: Colors,
    pub window: WindowConfig,
    pub animation: Animation,
    pub picker: Picker,
    pub clipboard: scrapdeck_capture::Limits,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default)]
pub struct Colors {
    #[serde(flatten)]
    pub all: Palette,
    pub dark: Palette,
    pub light: Palette,
}

/// Colours as `#rrggbb` or `#rrggbbaa`.
#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct Palette {
    pub background: Option<String>,
    pub foreground: Option<String>,
    pub muted: Option<String>,
    pub accent: Option<String>,
    pub accent_foreground: Option<String>,
    pub surface: Option<String>,
    pub sidebar: Option<String>,
    pub border: Option<String>,
    pub danger: Option<String>,
}

#[derive(Clone, Debug, Default, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct WindowConfig {
    /// Background opacity from 0 to 1. Below 1 the compositor shows what is behind the window.
    pub opacity: Option<f32>,
    pub radius: Option<f32>,
    pub font: Option<String>,
    pub font_size: Option<f32>,
    pub mono_font: Option<String>,
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct Animation {
    pub enabled: bool,
    pub duration_ms: u64,
}

impl Default for Animation {
    fn default() -> Self {
        Self {
            enabled: true,
            duration_ms: 140,
        }
    }
}

#[derive(Clone, Debug, Deserialize, PartialEq)]
#[serde(default, deny_unknown_fields)]
pub struct Picker {
    pub width: f32,
    pub height: f32,
    pub border_width: f32,
    /// The picker's own border colour. Defaults to the accent colour.
    pub border: Option<String>,
}

impl Default for Picker {
    fn default() -> Self {
        Self {
            width: 1080.,
            height: 648.,
            border_width: 2.,
            border: None,
        }
    }
}

/// The loaded configuration, its file time, and the last error, if any.
#[derive(Default)]
pub struct Loaded {
    pub config: Config,
    modified: Option<SystemTime>,
    pub error: Option<String>,
}

impl Global for Loaded {}

pub fn path() -> Option<PathBuf> {
    Some(
        directories::ProjectDirs::from("", "", "scrapdeck")?
            .config_dir()
            .join("config.toml"),
    )
}

pub fn current(cx: &App) -> &Config {
    static DEFAULT: std::sync::LazyLock<Config> = std::sync::LazyLock::new(Config::default);
    cx.try_global::<Loaded>()
        .map_or(&*DEFAULT, |loaded| &loaded.config)
}

/// Reads the file again when it changed. True when the configuration differs.
pub fn reload(cx: &mut App) -> bool {
    let path = path();
    let modified = path
        .as_ref()
        .and_then(|path| fs::metadata(path).ok()?.modified().ok());
    let loaded = cx.default_global::<Loaded>();
    if loaded.modified == modified && (modified.is_some() || loaded.config == Config::default()) {
        return false;
    }
    loaded.modified = modified;
    let result = match &path {
        Some(path) if modified.is_some() => read(path),
        _ => Ok(Config::default()),
    };
    match result {
        Ok(config) => {
            loaded.error = None;
            let changed = loaded.config != config;
            loaded.config = config;
            changed
        }
        Err(error) => {
            loaded.error = Some(format!("{error:#}"));
            false
        }
    }
}

fn read(path: &std::path::Path) -> Result<Config> {
    let text = fs::read_to_string(path)?;
    toml::from_str(&text).with_context(|| format!("Reading {}", path.display()))
}

fn color(value: &Option<String>) -> Option<Hsla> {
    Some(Rgba::try_from(value.as_deref()?).ok()?.into())
}

impl Config {
    /// Applies colours, fonts, and radius on top of the base theme for `dark` or light mode.
    pub fn apply(&self, dark: bool, theme: &mut Theme) {
        let mode = if dark {
            &self.colors.dark
        } else {
            &self.colors.light
        };
        for palette in [&self.colors.all, mode] {
            palette.apply(&mut theme.colors);
        }
        if let Some(opacity) = self.window.opacity.map(|value| value.clamp(0.2, 1.)) {
            let colors = &mut theme.colors;
            for color in [
                &mut colors.background,
                &mut colors.sidebar,
                &mut colors.popover,
            ] {
                *color = color.opacity(opacity);
            }
        }
        if let Some(radius) = self.window.radius {
            theme.radius = px(radius);
            theme.radius_lg = px(radius * 1.5);
        }
        if let Some(font) = &self.window.font {
            theme.font_family = font.clone().into();
        }
        if let Some(size) = self.window.font_size {
            theme.font_size = px(size);
        }
        if let Some(font) = &self.window.mono_font {
            theme.mono_font_family = font.clone().into();
        }
    }

    pub fn picker_border(&self, theme: &ThemeColor) -> Hsla {
        color(&self.picker.border).unwrap_or(theme.primary)
    }

    pub fn transparent(&self) -> bool {
        self.window.opacity.is_some_and(|opacity| opacity < 1.)
    }
}

impl Palette {
    fn apply(&self, colors: &mut ThemeColor) {
        let set = |target: &mut Hsla, value: &Option<String>| {
            if let Some(color) = color(value) {
                *target = color;
            }
        };
        set(&mut colors.background, &self.background);
        set(&mut colors.foreground, &self.foreground);
        set(&mut colors.muted_foreground, &self.muted);
        set(&mut colors.secondary, &self.surface);
        set(&mut colors.sidebar, &self.sidebar);
        set(&mut colors.border, &self.border);
        set(&mut colors.danger, &self.danger);
        if let Some(accent) = color(&self.accent) {
            colors.primary = accent;
            colors.primary_hover = accent.opacity(0.85);
            colors.caret = accent;
            colors.ring = accent;
            colors.selection = accent.opacity(0.25);
        }
        set(&mut colors.primary_foreground, &self.accent_foreground);
        if self.foreground.is_some() {
            colors.popover_foreground = colors.foreground;
            colors.sidebar_foreground = colors.foreground;
            colors.accent_foreground = colors.foreground;
        }
        if self.surface.is_some() {
            colors.accent = colors.secondary;
        }
        if self.background.is_some() && self.sidebar.is_none() {
            colors.popover = colors.background;
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn reads_partial_config_and_layers_mode_colors() -> Result<()> {
        let config: Config = toml::from_str(
            r##"
            [colors]
            accent = "#88c0d0"
            background = "#000000"
            [colors.dark]
            background = "#2e3440"
            [window]
            opacity = 0.5
            radius = 4
            [picker]
            width = 700
            [clipboard]
            when_full = "notify"
            "##,
        )?;
        assert_eq!(config.picker.width, 700.);
        assert_eq!(
            config.clipboard.when_full,
            scrapdeck_capture::WhenFull::Notify
        );
        assert_eq!(config.clipboard.max_entries, 10_000);
        assert_eq!(config.picker.height, Picker::default().height);
        assert!(config.animation.enabled);
        let mut theme = Theme::default();
        config.apply(true, &mut theme);
        let dark: Hsla = Rgba::try_from("#2e3440")?.into();
        assert_eq!(theme.colors.background, dark.opacity(0.5));
        assert_eq!(theme.colors.primary, Rgba::try_from("#88c0d0")?.into());
        assert_eq!(theme.radius, px(4.));
        let mut light = Theme::default();
        config.apply(false, &mut light);
        let black: Hsla = Rgba::try_from("#000000")?.into();
        assert_eq!(light.colors.background, black.opacity(0.5));
        assert!(toml::from_str::<Config>("[window]\nopacty = 1").is_err());
        Ok(())
    }
}
