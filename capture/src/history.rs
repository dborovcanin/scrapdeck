use crate::picture;
use anyhow::{Context, Result, bail, ensure};
use rusqlite::{Connection, OptionalExtension, params};
use scrapdeck_capture::{
    Command, Entry, Kind, Limits, MAX_TEXT_BYTES, PAGE_SIZE, Reply, Request, VERSION, WhenFull,
    file_paths,
};
use std::{
    hash::{DefaultHasher, Hash, Hasher},
    time::{Duration, Instant},
};

const PREVIEW_CHARS: usize = 180;

pub(crate) struct History {
    db: Connection,
    recording: bool,
    generation: u64,
    /// Counts added and removed entries since the service started.
    changes: u64,
    restored: Option<(Instant, u64)>,
    pub(crate) limits: Limits,
    /// Set once the user was told history is full, until a copy fits again.
    full_notified: bool,
}

impl History {
    pub(crate) fn open(db: Connection) -> Result<Self> {
        db.execute_batch(
            "PRAGMA secure_delete = ON;
             PRAGMA foreign_keys = ON;
             CREATE TABLE IF NOT EXISTS history (
                 id INTEGER PRIMARY KEY AUTOINCREMENT,
                 captured_at INTEGER NOT NULL DEFAULT (unixepoch()),
                 text TEXT NOT NULL,
                 folded TEXT NOT NULL,
                 bytes INTEGER NOT NULL,
                 kind INTEGER NOT NULL,
                 file_label TEXT
             );
             CREATE TABLE IF NOT EXISTS images (
                 id INTEGER PRIMARY KEY REFERENCES history(id) ON DELETE CASCADE,
                 png BLOB NOT NULL,
                 thumbnail BLOB NOT NULL
             );
             CREATE TABLE IF NOT EXISTS settings (
                 id INTEGER PRIMARY KEY CHECK(id = 1), recording INTEGER NOT NULL
             );
             INSERT OR IGNORE INTO settings VALUES (1, 1);",
        )?;
        let (recording, generation): (bool, i64) =
            db.query_row("SELECT recording, random() FROM settings", [], |row| {
                Ok((row.get(0)?, row.get(1)?))
            })?;
        Ok(Self {
            db,
            recording,
            generation: generation as u64,
            changes: 0,
            restored: None,
            limits: Limits::default(),
            full_notified: false,
        })
    }

    fn status(&self) -> Reply {
        Reply::Status {
            recording: self.recording,
            generation: self.generation,
            changes: self.changes,
        }
    }

    fn list(&self, query: &str, before: Option<i64>) -> Result<Reply> {
        ensure!(query.len() <= 4096, "Search query is too long");
        // Every word must appear, in any order.
        let words =
            serde_json::to_string(&query.to_lowercase().split_whitespace().collect::<Vec<_>>())?;
        let total = match before {
            None => Some(
                self.db
                    .prepare_cached(
                        "SELECT count(*) FROM history
                 WHERE NOT EXISTS (SELECT 1 FROM json_each(?1) WHERE instr(folded, value) = 0)",
                    )?
                    .query_row([&words], |row| row.get::<_, i64>(0))? as usize,
            ),
            Some(_) => None,
        };
        let mut query_rows = self.db.prepare_cached(
            "SELECT id, captured_at, substr(coalesce(file_label, text), 1, ?3), kind
             FROM history WHERE (?1 IS NULL OR id < ?1)
               AND NOT EXISTS (SELECT 1 FROM json_each(?2) WHERE instr(folded, value) = 0)
             ORDER BY id DESC LIMIT ?4",
        )?;
        let entries = query_rows.query_map(
            params![
                before,
                words,
                (PREVIEW_CHARS + 1) as i64,
                (PAGE_SIZE + 1) as i64
            ],
            |row| {
                let text: String = row.get(2)?;
                let kind = match row.get::<_, i64>(3)? {
                    1 => Kind::Link,
                    2 => Kind::File,
                    3 => Kind::Image,
                    _ => Kind::Text,
                };
                let mut preview: String = text
                    .chars()
                    .take(PREVIEW_CHARS)
                    .map(|ch| if ch.is_control() { ' ' } else { ch })
                    .collect();
                if text.chars().nth(PREVIEW_CHARS).is_some() {
                    preview.push('…');
                }
                Ok(Entry {
                    id: row.get(0)?,
                    captured_at: row.get(1)?,
                    kind,
                    preview,
                })
            },
        )?;
        let mut entries = entries.collect::<rusqlite::Result<Vec<_>>>()?;
        let next_before = if entries.len() > PAGE_SIZE {
            entries.pop();
            entries.last().map(|entry| entry.id)
        } else {
            None
        };
        Ok(Reply::Page {
            entries,
            next_before,
            recording: self.recording,
            total,
        })
    }

    pub(crate) fn fetch(&self, id: i64) -> Result<String> {
        self.db
            .query_row("SELECT text FROM history WHERE id = ?1", [id], |row| {
                row.get(0)
            })
            .optional()?
            .context("Clipboard entry no longer exists")
    }

    pub(crate) fn image_bytes(&self, id: i64, thumbnail: bool) -> Result<Option<Vec<u8>>> {
        let column = if thumbnail { "thumbnail" } else { "png" };
        Ok(self
            .db
            .query_row(
                &format!("SELECT {column} FROM images WHERE id = ?1"),
                [id],
                |row| row.get(0),
            )
            .optional()?)
    }

    pub(crate) fn remember_restore(&mut self, bytes: &[u8], interval: Duration) {
        self.restored = Some((Instant::now() + interval, fingerprint(bytes)));
    }

    pub(crate) fn accepts(&self, generation: u64) -> bool {
        self.recording && generation == self.generation
    }

    fn take_restored(&mut self, bytes: &[u8]) -> bool {
        if self
            .restored
            .is_some_and(|(until, hash)| Instant::now() < until && fingerprint(bytes) == hash)
        {
            self.restored = None;
            return true;
        }
        false
    }

    pub(crate) fn ingest_png(&mut self, generation: u64, bytes: &[u8]) -> Result<()> {
        if !self.recording || generation != self.generation || self.take_restored(bytes) {
            return Ok(());
        }
        let duplicate = self
            .db
            .query_row(
                "SELECT png = ?1 FROM images WHERE id = (SELECT max(id) FROM history)",
                [bytes],
                |row| row.get::<_, bool>(0),
            )
            .optional()?
            .unwrap_or(false);
        if duplicate {
            return Ok(());
        }
        let image = picture::preview(bytes)
            .map_err(|_| anyhow::anyhow!("Unsupported or corrupt clipboard PNG"))?;
        let label = format!("Image · {} × {}", image.width, image.height);
        let total = (bytes.len() + image.thumbnail.len()) as i64;
        if !self.room_for(true, total)? {
            return Ok(());
        }
        let transaction = self.db.transaction()?;
        let id = transaction.query_row(
            "INSERT INTO history(text, folded, bytes, kind) VALUES (?1, ?2, ?3, 3) RETURNING id",
            params![label, label.to_lowercase(), total],
            |row| row.get::<_, i64>(0),
        )?;
        transaction.execute(
            "INSERT INTO images(id, png, thumbnail) VALUES (?1, ?2, ?3)",
            params![id, bytes, image.thumbnail],
        )?;
        Self::prune(&transaction, self.limits)?;
        transaction.commit()?;
        self.changes += 1;
        Ok(())
    }

    /// Whether a new entry fits. With `when_full = "notify"` a full history keeps what it has,
    /// and the user hears about it once.
    fn room_for(&mut self, image: bool, bytes: i64) -> Result<bool> {
        if self.limits.when_full == WhenFull::DropOldest {
            return Ok(true);
        }
        let (count, text, images): (i64, i64, i64) = self.db.query_row(
            "SELECT count(*), coalesce(sum(CASE WHEN kind <> 3 THEN bytes END), 0),
                coalesce(sum(CASE WHEN kind = 3 THEN bytes END), 0) FROM history",
            [],
            |row| Ok((row.get(0)?, row.get(1)?, row.get(2)?)),
        )?;
        let fits = count < self.limits.entries()
            && if image {
                images.saturating_add(bytes) <= self.limits.image_bytes()
            } else {
                text.saturating_add(bytes) <= self.limits.text_bytes()
            };
        if fits {
            self.full_notified = false;
        } else if !self.full_notified {
            self.full_notified = true;
            notify_full();
        }
        Ok(fits)
    }

    /// Removes the oldest entries past the limits, unless the user chose to be told instead.
    fn prune(db: &Connection, limits: Limits) -> Result<()> {
        if limits.when_full == WhenFull::Notify {
            return Ok(());
        }
        db.execute(
            "DELETE FROM history WHERE id IN (
                SELECT id FROM (
                    SELECT id, kind, row_number() OVER newest AS position,
                        sum(CASE WHEN kind = 3 THEN bytes ELSE 0 END) OVER newest AS image_bytes,
                        sum(CASE WHEN kind <> 3 THEN bytes ELSE 0 END) OVER newest AS text_bytes
                    FROM history WINDOW newest AS (ORDER BY id DESC)
                ) WHERE position > ?1
                    OR (kind <> 3 AND text_bytes > ?2)
                    OR (kind = 3 AND image_bytes > ?3)
            )",
            params![limits.entries(), limits.text_bytes(), limits.image_bytes()],
        )?;
        Ok(())
    }

    fn ingest(&mut self, generation: u64, text: &str) -> Result<()> {
        if !self.recording
            || generation != self.generation
            || text.trim().is_empty()
            || text.contains('\0')
            || text.len() > MAX_TEXT_BYTES
            || self.take_restored(text.as_bytes())
        {
            return Ok(());
        }
        let latest: Option<String> = self
            .db
            .query_row(
                "SELECT text FROM history WHERE id = (SELECT max(id) FROM history) AND kind <> 3",
                [],
                |row| row.get(0),
            )
            .optional()?;
        if latest.as_deref() != Some(text) {
            let mut folded = text.to_lowercase();
            let mut file_label = None;
            let kind = if let Some(paths) = file_paths(text) {
                let name = paths[0].file_name().unwrap_or(paths[0].as_os_str());
                let mut label: String = name
                    .to_string_lossy()
                    .chars()
                    .take(PREVIEW_CHARS + 1)
                    .collect();
                if paths.len() > 1 {
                    label.push_str(&format!(" +{} more", paths.len() - 1));
                }
                for path in paths {
                    folded.push('\n');
                    folded.push_str(&path.to_string_lossy().to_lowercase());
                }
                file_label = Some(label);
                2
            } else if ["https://", "http://"]
                .iter()
                .any(|scheme| text.starts_with(scheme))
                && !text.contains(char::is_whitespace)
            {
                1
            } else {
                0
            };
            let bytes = (text.len() + folded.len()) as i64;
            if !self.room_for(false, bytes)? {
                return Ok(());
            }
            let transaction = self.db.transaction()?;
            transaction.execute(
                "INSERT INTO history(text, folded, bytes, kind, file_label) VALUES (?1, ?2, ?3, ?4, ?5)",
                params![text, folded, bytes, kind, file_label],
            )?;
            Self::prune(&transaction, self.limits)?;
            transaction.commit()?;
            self.changes += 1;
        }
        Ok(())
    }

    pub(crate) fn handle(&mut self, message: Request) -> Result<Reply> {
        ensure!(
            message.version == VERSION,
            "Unsupported clipboard API version"
        );
        match message.command {
            Command::Status => return Ok(self.status()),
            Command::List { query, before } => return self.list(&query, before),
            Command::Get { id } => {
                return Ok(Reply::Text {
                    text: self.fetch(id)?,
                });
            }
            Command::Restore { .. } | Command::Thumbnail { .. } | Command::IngestPng { .. } => {
                bail!("Unsupported clipboard history operation")
            }
            Command::Delete { id } => {
                let removed = self.db.execute("DELETE FROM history WHERE id = ?1", [id])?;
                ensure!(removed > 0, "Clipboard entry no longer exists");
                self.generation = self.generation.wrapping_add(1);
                self.changes += 1;
            }
            Command::Pause | Command::Resume => {
                let recording = matches!(message.command, Command::Resume);
                self.db
                    .execute("UPDATE settings SET recording = ?1", [recording])?;
                self.recording = recording;
                self.generation = self.generation.wrapping_add(1);
                return Ok(self.status());
            }
            Command::Clear => {
                self.db.execute("DELETE FROM history", [])?;
                self.generation = self.generation.wrapping_add(1);
                self.changes += 1;
            }
            Command::Ingest { generation, text } => self.ingest(generation, &text)?,
        }
        Ok(Reply::Ok)
    }
}

fn fingerprint(bytes: &[u8]) -> u64 {
    let mut hasher = DefaultHasher::new();
    bytes.hash(&mut hasher);
    hasher.finish()
}

/// Tells the user new copies are not being saved.
fn notify_full() {
    if cfg!(test) {
        return;
    }
    let child = std::process::Command::new("notify-send")
        .args([
            "--app-name=Scrapdeck",
            "Clipboard history is full",
            "New copies are not saved. Delete items in Clipboard history, or raise the \
             [clipboard] limits in config.toml.",
        ])
        .spawn();
    if let Ok(mut child) = child {
        std::thread::spawn(move || child.wait());
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn keeps_original_png_and_deletes_thumbnail_with_entry() -> Result<()> {
        let mut png = Vec::new();
        {
            let mut encoder = png::Encoder::new(&mut png, 640, 480);
            encoder.set_color(png::ColorType::Rgb);
            encoder.set_depth(png::BitDepth::Eight);
            encoder
                .write_header()?
                .write_image_data(&vec![170; 640 * 480 * 3])?;
        }
        let mut history = History::open(Connection::open_in_memory()?)?;
        assert!(
            history
                .ingest_png(history.generation, b"not a PNG")
                .is_err()
        );
        history.ingest_png(history.generation, &png)?;
        history.ingest_png(history.generation, &png)?;
        let Reply::Page { entries, .. } = history.list("640 × 480", None)? else {
            bail!("Expected a history page");
        };
        assert_eq!(entries.len(), 1);
        assert!(matches!(entries[0].kind, Kind::Image));
        let id = entries[0].id;
        assert_eq!(
            history.image_bytes(id, false)?.as_deref(),
            Some(png.as_slice())
        );
        let preview = history
            .image_bytes(id, true)?
            .context("Expected a thumbnail")?;
        let reader = png::Decoder::new(std::io::Cursor::new(preview)).read_info()?;
        assert_eq!((reader.info().width, reader.info().height), (192, 144));
        history.handle(Request {
            version: VERSION,
            command: Command::Delete { id },
        })?;
        assert!(history.image_bytes(id, false)?.is_none());
        assert!(history.image_bytes(id, true)?.is_none());
        Ok(())
    }

    #[test]
    fn pages_full_text_search_and_keeps_ids_stable_after_clear() -> Result<()> {
        let mut history = History::open(Connection::open_in_memory()?)?;
        let epoch = history.generation;
        let text = "first line\n".repeat(PREVIEW_CHARS) + "CAFÉ";
        for index in 0..PAGE_SIZE + 2 {
            history.ingest(epoch, &format!("{text} {index}"))?;
        }
        let Reply::Page {
            entries,
            next_before,
            total,
            ..
        } = history.list("café", None)?
        else {
            bail!("Expected a history page");
        };
        assert_eq!(entries.len(), PAGE_SIZE);
        assert_eq!(total, Some(PAGE_SIZE + 2));
        assert_eq!(entries[0].id, (PAGE_SIZE + 2) as i64);
        assert!(entries[0].preview.ends_with('…'));
        assert!(
            history
                .fetch(entries[0].id)?
                .ends_with(&format!("CAFÉ {}", PAGE_SIZE + 1))
        );
        let Reply::Page {
            entries,
            next_before,
            total,
            ..
        } = history.list("café", next_before)?
        else {
            bail!("Expected the next history page");
        };
        assert_eq!(total, None);
        assert_eq!(
            entries.iter().map(|entry| entry.id).collect::<Vec<_>>(),
            [2, 1]
        );
        assert_eq!(next_before, None);
        assert_eq!(history.changes, (PAGE_SIZE + 2) as u64);
        let Reply::Page { entries, .. } = history.list("  1 CAFÉ  ", None)? else {
            bail!("Expected a page for words in any order");
        };
        assert!(entries.iter().any(|entry| entry.id == 2));
        let Reply::Page { entries, .. } = history.list("café missing", None)? else {
            bail!("Expected an empty page");
        };
        assert!(entries.is_empty());
        history.handle(Request {
            version: VERSION,
            command: Command::Clear,
        })?;
        history.ingest(epoch, "stale")?;
        assert!(history.fetch(1).is_err());
        history.ingest(history.generation, "fresh")?;
        assert_eq!(history.fetch((PAGE_SIZE + 3) as i64)?, "fresh");
        Ok(())
    }

    #[test]
    fn retains_newest_entries_within_byte_budget_and_persists_pause() -> Result<()> {
        let location = tempfile::NamedTempFile::new()?;
        let mut history = History::open(Connection::open(location.path())?)?;
        history.limits.max_text_mb = 32;
        for index in 0..18 {
            let text = format!("{index:02}") + &"x".repeat(MAX_TEXT_BYTES - 2);
            history.ingest(history.generation, &text)?;
        }
        let count: i64 = history
            .db
            .query_row("SELECT count(*) FROM history", [], |row| row.get(0))?;
        assert_eq!(count, 16);
        assert!(history.fetch(2).is_err());
        assert!(history.fetch(18).is_ok());
        history.handle(Request {
            version: VERSION,
            command: Command::Pause,
        })?;
        drop(history);
        let mut reopened = History::open(Connection::open(location.path())?)?;
        reopened.ingest(reopened.generation, "recording is disabled")?;
        assert!(!reopened.recording);
        assert!(reopened.fetch(19).is_err());
        Ok(())
    }

    #[test]
    fn full_history_drops_the_oldest_or_keeps_everything_when_told_to_notify() -> Result<()> {
        let mut history = History::open(Connection::open_in_memory()?)?;
        history.limits.max_entries = 2;
        for text in ["one", "two", "three"] {
            history.ingest(history.generation, text)?;
        }
        assert!(history.fetch(1).is_err());
        assert_eq!(history.fetch(3)?, "three");
        history.limits.when_full = WhenFull::Notify;
        history.ingest(history.generation, "four")?;
        assert!(history.fetch(4).is_err());
        assert_eq!(
            (history.fetch(2)?, history.full_notified),
            ("two".into(), true)
        );
        history.limits.max_entries = 3;
        history.ingest(history.generation, "five")?;
        // The skipped copy used no ID.
        assert_eq!(
            (history.fetch(4)?, history.full_notified),
            ("five".into(), false)
        );
        Ok(())
    }
}
