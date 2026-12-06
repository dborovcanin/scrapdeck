use anyhow::{Context, Result};
use gpui::{App, Global, SharedString, WindowAppearance, rgb};
use gpui_component::{Theme, ThemeMode, searchable_list::SearchableListItem};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    path::{Path, PathBuf},
};

#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum ThemePreference {
    System,
    Light,
    #[default]
    Dark,
}

impl Global for ThemePreference {}

impl SearchableListItem for ThemePreference {
    type Value = Self;

    fn title(&self) -> SharedString {
        match self {
            Self::System => "System",
            Self::Light => "Light",
            Self::Dark => "Dark",
        }
        .into()
    }

    fn value(&self) -> &Self::Value {
        self
    }
}

impl ThemePreference {
    pub const ALL: [Self; 3] = [Self::System, Self::Light, Self::Dark];

    pub fn current(cx: &App) -> Self {
        cx.try_global::<Self>().copied().unwrap_or_default()
    }

    pub fn load() -> Result<Self> {
        Self::read(&preferences_path()?)
    }

    fn read(path: &Path) -> Result<Self> {
        match fs::read(path) {
            Ok(bytes) => serde_json::from_slice(&bytes)
                .with_context(|| format!("Reading theme preference from {}", path.display())),
            Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Self::default()),
            Err(error) => Err(error.into()),
        }
    }

    pub fn save(self) -> Result<()> {
        self.write(&preferences_path()?)
    }

    fn write(self, path: &Path) -> Result<()> {
        let dir = path
            .parent()
            .context("Theme preference needs a directory")?;
        fs::create_dir_all(dir)?;
        let mut file = tempfile::NamedTempFile::new_in(dir)?;
        serde_json::to_writer(file.as_file_mut(), &self)?;
        file.persist(path)?;
        Ok(())
    }

    fn mode(self, appearance: WindowAppearance) -> ThemeMode {
        match self {
            Self::System => appearance.into(),
            Self::Light => ThemeMode::Light,
            Self::Dark => ThemeMode::Dark,
        }
    }

    pub fn apply(self, appearance: WindowAppearance, cx: &mut App) {
        cx.set_global(self);
        let mode = self.mode(appearance);
        Theme::change(mode, None, cx);
        let color = |light, dark| rgb(if mode.is_dark() { dark } else { light }).into();
        Theme::update(cx, |theme| {
            let colors = &mut theme.colors;
            colors.sidebar = color(0xefebd4, 0x171c1d);
            colors.background = color(0xfdf6e3, 0x1d2323);
            colors.popover = color(0xf4f0d9, 0x212827);
            colors.secondary = color(0xf4f0d9, 0x293230);
            colors.border = color(0xbdc3af, 0x3d4946);
            colors.foreground = color(0x434f55, 0xf0efe7);
            colors.muted_foreground = color(0x5c6a72, 0xaebbb2);
            colors.primary = color(0x586329, 0xc8dcab);
            colors.primary_hover = color(0x485321, 0xd8e8c3);
            colors.primary_foreground = color(0xfdf6e3, 0x171c1d);
            colors.danger = color(0xb04b49, 0xffb8a5);
            colors.popover_foreground = colors.foreground;
            colors.sidebar_foreground = colors.foreground;
            colors.accent = colors.secondary;
            colors.accent_foreground = colors.foreground;
            colors.caret = colors.primary;
            colors.ring = colors.primary;
            colors.selection = colors.primary.opacity(0.25);
        });
        if let Some(loaded) = cx.try_global::<crate::config::Loaded>() {
            let config = loaded.config.clone();
            Theme::update(cx, |theme| config.apply(mode.is_dark(), theme));
        }
    }
}

fn preferences_path() -> Result<PathBuf> {
    Ok(directories::ProjectDirs::from("", "", "scrapdeck")
        .context("Could not find the application configuration directory")?
        .config_dir()
        .join("theme.json"))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn theme_preference_persists_and_resolves_system_appearance() -> Result<()> {
        let root = tempfile::tempdir()?;
        let path = root.path().join("config").join("theme.json");
        assert_eq!(ThemePreference::read(&path)?, ThemePreference::Dark);
        for preference in ThemePreference::ALL {
            preference.write(&path)?;
            assert_eq!(ThemePreference::read(&path)?, preference);
        }
        assert_eq!(
            ThemePreference::System.mode(WindowAppearance::Light),
            ThemeMode::Light
        );
        assert_eq!(
            ThemePreference::System.mode(WindowAppearance::VibrantDark),
            ThemeMode::Dark
        );
        assert_eq!(
            ThemePreference::Light.mode(WindowAppearance::Dark),
            ThemeMode::Light
        );
        assert_eq!(
            ThemePreference::Dark.mode(WindowAppearance::Light),
            ThemeMode::Dark
        );
        Ok(())
    }
}
