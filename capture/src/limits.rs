//! Limits on stored clipboard history, from the `[clipboard]` table of `config.toml`.

use serde::Deserialize;

/// How much history the clipboard service keeps.
#[derive(Clone, Copy, Debug, Deserialize, PartialEq, Eq)]
#[serde(default, deny_unknown_fields)]
pub struct Limits {
    pub max_entries: u64,
    /// Text, links, and file lists together, in MiB.
    pub max_text_mb: u64,
    /// Images together, in MiB.
    pub max_image_mb: u64,
    pub when_full: WhenFull,
}

/// What happens to a new copy once a limit is reached.
#[derive(Clone, Copy, Debug, Default, Deserialize, PartialEq, Eq)]
#[serde(rename_all = "kebab-case")]
pub enum WhenFull {
    /// Remove the oldest entries to make room.
    #[default]
    DropOldest,
    /// Keep what is stored, skip new copies, and show a desktop notification.
    Notify,
}

impl Default for Limits {
    fn default() -> Self {
        Self {
            max_entries: 10_000,
            max_text_mb: 128,
            max_image_mb: 512,
            when_full: WhenFull::DropOldest,
        }
    }
}

impl Limits {
    pub fn entries(&self) -> i64 {
        self.max_entries.min(i64::MAX as u64) as i64
    }

    pub fn text_bytes(&self) -> i64 {
        mebibytes(self.max_text_mb)
    }

    pub fn image_bytes(&self) -> i64 {
        mebibytes(self.max_image_mb)
    }
}

fn mebibytes(size: u64) -> i64 {
    size.saturating_mul(1024 * 1024).min(i64::MAX as u64) as i64
}
