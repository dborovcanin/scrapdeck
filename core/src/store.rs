use crate::schema;
use anyhow::{Context, Result, bail};
use chrono::{DateTime, Utc};
use rusqlite::{Connection, OptionalExtension, TransactionBehavior, params};
use serde::{Deserialize, Serialize};
use std::{
    collections::HashMap,
    fs::{self, File},
    io::{self, Read},
    path::{Path, PathBuf},
    sync::{Arc, Mutex},
};
use uuid::Uuid;

pub const MIN_ZOOM: f32 = 0.125;
/// The size of a new block. Each block keeps its own size once it is resized.
pub const BLOCK_WIDTH: f32 = 260.;
pub const BLOCK_HEIGHT: f32 = 210.;
pub const MIN_BLOCK_WIDTH: f32 = 120.;
pub const MIN_BLOCK_HEIGHT: f32 = 80.;
pub const MAX_BLOCK_SIZE: f32 = 2400.;
pub const BLOCK_GAP: f32 = 23.;
const STALE_IMPORT: std::time::Duration = std::time::Duration::from_secs(600);
pub const MAX_ZOOM: f32 = 2.0;

pub type Timestamp = DateTime<Utc>;

#[derive(Clone)]
pub struct Space {
    pub id: Uuid,
    pub name: String,
    pub cards: Vec<Card>,
    pub links: Vec<BlockLink>,
    pub last_deleted: Option<Uuid>,
    pub zoom: f32,
}

#[derive(Clone)]
pub struct BlockLink {
    pub source: Uuid,
    pub target: Uuid,
    pub label: String,
}

/// A reminder that fell due, with what the notification needs to show and open.
pub struct DueReminder {
    pub card: Uuid,
    pub space: Uuid,
    pub due: Timestamp,
    pub label: String,
}

pub struct CanvasPage {
    pub name: String,
    pub total_blocks: usize,
    pub blocks: Vec<(Card, bool)>,
    pub links: Vec<BlockLink>,
}

#[derive(Clone)]
pub struct Card {
    pub id: Uuid,
    pub captured_at: Timestamp,
    pub content: Content,
    pub annotations: Vec<Annotation>,
    pub x: f32,
    pub y: f32,
    pub width: f32,
    pub height: f32,
}

impl Card {
    /// A block of the default size at a canvas position.
    pub fn new(id: Uuid, captured_at: Timestamp, content: Content, x: f32, y: f32) -> Self {
        Self {
            id,
            captured_at,
            content,
            annotations: Vec::new(),
            x,
            y,
            width: BLOCK_WIDTH,
            height: BLOCK_HEIGHT,
        }
    }
}

#[derive(Clone)]
pub struct Annotation {
    pub id: i64,
    pub body: String,
}

#[derive(Clone, Serialize, Deserialize)]
#[serde(tag = "type", rename_all = "snake_case")]
pub enum Content {
    Text {
        text: String,
    },
    Link {
        url: String,
    },
    File {
        name: String,
        mime: String,
        bytes: u64,
        key: String,
        #[serde(default)]
        preview: bool,
    },
}

impl Content {
    pub fn text(text: String) -> Self {
        let trimmed = text.trim();
        if (trimmed.starts_with("https://") || trimmed.starts_with("http://"))
            && !trimmed.chars().any(char::is_whitespace)
        {
            Self::Link {
                url: trimmed.to_owned(),
            }
        } else {
            Self::Text { text }
        }
    }

    pub fn label(&self) -> &str {
        match self {
            Self::Text { text } => text,
            Self::Link { url } => url,
            Self::File { name, .. } => name,
        }
    }

    pub fn kind(&self) -> &'static str {
        match self {
            Self::Text { .. } => "Text",
            Self::Link { .. } => "Link",
            Self::File { mime, .. } if mime.starts_with("image/") => "Image",
            Self::File { mime, .. } if mime.starts_with("audio/") => "Audio",
            Self::File { mime, .. } if mime.starts_with("video/") => "Video",
            Self::File { .. } => "File",
        }
    }
}

#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum EventKind {
    Captured,
    Annotated,
    Deleted,
    Restored,
}

impl EventKind {
    fn as_str(self) -> &'static str {
        match self {
            Self::Captured => "captured",
            Self::Annotated => "annotated",
            Self::Deleted => "deleted",
            Self::Restored => "restored",
        }
    }

    fn parse(value: &str) -> Self {
        match value {
            "captured" => Self::Captured,
            "deleted" => Self::Deleted,
            "restored" => Self::Restored,
            _ => Self::Annotated,
        }
    }
}

#[derive(Clone)]
pub struct Event {
    pub card: Uuid,
    pub at: Timestamp,
    pub description: String,
    pub kind: EventKind,
}

impl Event {
    pub fn is_capture(&self) -> bool {
        self.kind == EventKind::Captured
    }
}

#[derive(Clone)]
pub struct Store {
    pub root: PathBuf,
    pub(crate) db: Arc<Mutex<Connection>>,
    /// Long reads use their own WAL snapshot so they never wait on the writer.
    pub(crate) reader: Arc<Mutex<Connection>>,
}

impl Store {
    pub fn open(root: PathBuf) -> Result<Self> {
        fs::create_dir_all(root.join("attachments"))?;
        fs::create_dir_all(root.join("staging"))?;
        fs::create_dir_all(root.join("previews"))?;
        let path = root.join("scrapdeck.sqlite3");
        let mut db = connect(&path)?;
        schema::migrate(&mut db)?;
        let reader = connect(&path)?;
        reader.pragma_update(None, "query_only", true)?;
        Ok(Self {
            root,
            db: Arc::new(Mutex::new(db)),
            reader: Arc::new(Mutex::new(reader)),
        })
    }

    pub fn recover(&self) -> Result<()> {
        // Agent tools can import while the desktop starts, so only stale files are orphans.
        let stale = |entry: &fs::DirEntry| {
            entry
                .metadata()
                .and_then(|metadata| metadata.modified())
                .is_ok_and(|modified| modified.elapsed().is_ok_and(|age| age >= STALE_IMPORT))
        };
        for entry in fs::read_dir(self.root.join("staging"))? {
            let entry = entry?;
            if entry.file_type()?.is_file()
                && entry.file_name().to_string_lossy().starts_with("import-")
                && stale(&entry)
            {
                fs::remove_file(entry.path())?;
            }
        }
        let db = self.db.lock().unwrap();
        let mut referenced = db.prepare("SELECT 1 FROM cards WHERE attachment = ?1")?;
        for entry in fs::read_dir(self.root.join("attachments"))? {
            let entry = entry?;
            let name = entry.file_name();
            if entry.file_type()?.is_file()
                && entry
                    .path()
                    .file_stem()
                    .and_then(|stem| stem.to_str())
                    .is_some_and(|stem| Uuid::parse_str(stem).is_ok())
                && stale(&entry)
                && !referenced.exists([name.to_string_lossy().as_ref()])?
            {
                fs::remove_file(entry.path())?;
            }
        }
        let mut card =
            db.prepare("SELECT 1 FROM cards WHERE id = ?1 AND attachment IS NOT NULL")?;
        for entry in fs::read_dir(self.root.join("previews"))? {
            let entry = entry?;
            let path = entry.path();
            if entry.file_type()?.is_file()
                && path.extension().is_some_and(|extension| extension == "png")
                && let Some(id) = path.file_stem().and_then(|stem| stem.to_str())
                && Uuid::parse_str(id).is_ok()
                && stale(&entry)
                && !card.exists([id])?
            {
                fs::remove_file(path)?;
            }
        }
        Ok(())
    }

    pub fn load(&self) -> Result<Vec<Space>> {
        let db = self.reader.lock().unwrap();
        let mut spaces_query = db.prepare("SELECT id, name FROM spaces ORDER BY rowid")?;
        let mut cards_query = db.prepare(
            "SELECT id, captured_at, content, x, y, width, height FROM cards
             WHERE space = ?1 AND deleted_seq IS NULL ORDER BY rowid",
        )?;
        let mut annotations_query = db.prepare(
            "SELECT annotations.card, annotations.seq, annotations.body FROM annotations
             JOIN cards ON cards.id = annotations.card
             WHERE cards.space = ?1 AND cards.deleted_seq IS NULL
             ORDER BY annotations.card, annotations.seq",
        )?;
        let mut result = Vec::new();
        for space in
            spaces_query.query_map([], |row| Ok((row.get::<_, String>(0)?, row.get(1)?)))?
        {
            let (id, name) = space?;
            let mut annotations = HashMap::<String, Vec<Annotation>>::new();
            let mut notes = annotations_query.query([&id])?;
            while let Some(note) = notes.next()? {
                annotations
                    .entry(note.get(0)?)
                    .or_default()
                    .push(Annotation {
                        id: note.get(1)?,
                        body: note.get(2)?,
                    });
            }
            let mut cards = Vec::new();
            let mut rows = cards_query.query([&id])?;
            while let Some(row) = rows.next()? {
                let card_id = row.get_ref(0)?.as_str()?;
                cards.push(read_card(
                    row,
                    annotations.remove(card_id).unwrap_or_default(),
                )?);
            }
            result.push(Space {
                id: Uuid::parse_str(&id)?,
                name,
                cards,
                links: read_links(&db, &id)?,
                last_deleted: latest_deleted(&db, &id)?,
                zoom: space_zoom(&db, &id)?,
            });
        }
        Ok(result)
    }

    /// Reads a canvas summary and only its newest requested blocks.
    pub fn canvas_page(&self, space: Uuid, limit: usize) -> Result<Option<CanvasPage>> {
        let db = self.reader.lock().unwrap();
        let tx = db.unchecked_transaction()?;
        let space = space.to_string();
        let metadata = tx
            .query_row(
                "SELECT name, (SELECT count(*) FROM cards WHERE space = ?1 AND deleted_seq IS NULL)
             FROM spaces WHERE id = ?1",
                [&space],
                |row| Ok((row.get::<_, String>(0)?, row.get::<_, i64>(1)?)),
            )
            .optional()?;
        let Some((name, total_blocks)) = metadata else {
            return Ok(None);
        };
        let limit = limit.clamp(1, 200) as i64;
        let mut cards = tx.prepare_cached(
            "SELECT id, captured_at, content, x, y, width, height,
                    EXISTS (SELECT 1 FROM favorites WHERE card = cards.id)
             FROM cards WHERE space = ?1 AND deleted_seq IS NULL ORDER BY rowid DESC LIMIT ?2",
        )?;
        let mut notes =
            tx.prepare_cached("SELECT seq, body FROM annotations WHERE card = ?1 ORDER BY seq")?;
        let mut rows = cards.query(params![space, limit])?;
        let mut blocks = Vec::new();
        while let Some(row) = rows.next()? {
            let annotations = notes
                .query_map([row.get_ref(0)?.as_str()?], |note| {
                    Ok(Annotation {
                        id: note.get(0)?,
                        body: note.get(1)?,
                    })
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            blocks.push((read_card(row, annotations)?, row.get(7)?));
        }
        let mut links = tx.prepare_cached(
            "WITH page AS (
                SELECT id FROM cards WHERE space = ?1 AND deleted_seq IS NULL
                ORDER BY rowid DESC LIMIT ?2
             )
             SELECT source, target, label FROM block_links
             WHERE source IN (SELECT id FROM page) AND target IN (SELECT id FROM page)
             ORDER BY rowid",
        )?;
        let mut rows = links.query(params![space, limit])?;
        let mut included = Vec::new();
        while let Some(row) = rows.next()? {
            included.push(BlockLink {
                source: Uuid::parse_str(row.get_ref(0)?.as_str()?)?,
                target: Uuid::parse_str(row.get_ref(1)?.as_str()?)?,
                label: row.get(2)?,
            });
        }
        Ok(Some(CanvasPage {
            name,
            total_blocks: usize::try_from(total_blocks)?,
            blocks,
            links: included,
        }))
    }

    pub fn create(&self, name: String) -> Result<Space> {
        let id = Uuid::new_v4();
        self.db.lock().unwrap().execute(
            "INSERT INTO spaces (id, name) VALUES (?1, ?2)",
            params![id.to_string(), name],
        )?;
        Ok(Space {
            id,
            name,
            cards: Vec::new(),
            links: Vec::new(),
            last_deleted: None,
            zoom: 1.,
        })
    }

    pub fn rename_space(&self, id: Uuid, name: &str) -> Result<()> {
        let changed = self.db.lock().unwrap().execute(
            "UPDATE spaces SET name = ?1 WHERE id = ?2",
            params![name, id.to_string()],
        )?;
        anyhow::ensure!(changed == 1, "Space no longer exists.");
        Ok(())
    }

    pub fn delete_space(&self, id: Uuid) -> Result<()> {
        let mut db = self.db.lock().unwrap();
        let tx = db.transaction()?;
        let spaces: u32 = tx.query_row("SELECT COUNT(*) FROM spaces", [], |row| row.get(0))?;
        anyhow::ensure!(spaces > 1, "Keep at least one space.");
        let id = id.to_string();
        tx.execute("DELETE FROM events WHERE space = ?1", [&id])?;
        tx.execute(
            "DELETE FROM preferences WHERE name = ?1",
            [format!("zoom:{id}")],
        )?;
        tx.execute(
            "DELETE FROM favorites WHERE card IN (SELECT id FROM cards WHERE space = ?1)",
            [&id],
        )?;
        tx.execute("DELETE FROM cards WHERE space = ?1", [&id])?;
        let changed = tx.execute("DELETE FROM spaces WHERE id = ?1", [&id])?;
        anyhow::ensure!(changed == 1, "Space no longer exists.");
        tx.execute(
            "UPDATE preferences SET value = (SELECT id FROM spaces ORDER BY rowid LIMIT 1)
             WHERE name = 'active_space' AND value = ?1",
            [&id],
        )?;
        tx.commit()?;
        Ok(())
    }

    pub fn active(&self) -> Result<Option<Uuid>> {
        let id: Option<String> = self
            .db
            .lock()
            .unwrap()
            .query_row(
                "SELECT value FROM preferences WHERE name = 'active_space'",
                [],
                |row| row.get(0),
            )
            .optional()?;
        Ok(id.map(|id| Uuid::parse_str(&id)).transpose()?)
    }

    /// The last selected canvas, with an Inbox created on first use.
    pub fn capture_canvas(&self) -> Result<(Uuid, String)> {
        let mut db = self.db.lock().unwrap();
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let target = tx
            .query_row(
                "SELECT id, name FROM spaces
             ORDER BY (id = (SELECT value FROM preferences WHERE name = 'active_space')) DESC,
                      rowid LIMIT 1",
                [],
                |row| Ok((row.get::<_, String>(0)?, row.get::<_, String>(1)?)),
            )
            .optional()?;
        let target = if let Some((id, name)) = target {
            (Uuid::parse_str(&id)?, name)
        } else {
            let id = Uuid::new_v4();
            let name = "Inbox".to_owned();
            tx.execute(
                "INSERT INTO spaces (id, name) VALUES (?1, ?2)",
                params![id.to_string(), name],
            )?;
            (id, name)
        };
        tx.commit()?;
        Ok(target)
    }

    pub fn select(&self, id: Uuid) -> Result<()> {
        self.db.lock().unwrap().execute(
            "INSERT INTO preferences VALUES ('active_space', ?1)
             ON CONFLICT(name) DO UPDATE SET value = excluded.value",
            [id.to_string()],
        )?;
        Ok(())
    }

    /// Starred blocks that are not deleted, oldest first.
    pub fn favorites(&self) -> Result<Vec<Uuid>> {
        let db = self.reader.lock().unwrap();
        let mut statement = db.prepare(
            "SELECT favorites.card FROM favorites
             JOIN cards ON cards.id = favorites.card AND cards.deleted_seq IS NULL
             ORDER BY favorites.added_at, favorites.rowid",
        )?;
        let mut rows = statement.query([])?;
        let mut result = Vec::new();
        while let Some(row) = rows.next()? {
            result.push(Uuid::parse_str(row.get_ref(0)?.as_str()?)?);
        }
        Ok(result)
    }

    pub fn set_favorite(&self, card: Uuid, favorite: bool) -> Result<()> {
        let db = self.db.lock().unwrap();
        if favorite {
            db.execute(
                "INSERT INTO favorites (card, added_at) VALUES (?1, ?2)
                 ON CONFLICT(card) DO NOTHING",
                params![card.to_string(), stamp(Utc::now())],
            )?;
        } else {
            db.execute("DELETE FROM favorites WHERE card = ?1", [card.to_string()])?;
        }
        Ok(())
    }

    /// Sets or moves the block's one pending reminder.
    pub fn set_reminder(&self, space: Uuid, card: Uuid, due: Timestamp) -> Result<()> {
        let changed = self.db.lock().unwrap().execute(
            "INSERT INTO reminders (card, due_at)
             SELECT id, ?3 FROM cards WHERE id = ?1 AND space = ?2 AND deleted_seq IS NULL
             ON CONFLICT(card) DO UPDATE SET due_at = excluded.due_at",
            params![card.to_string(), space.to_string(), stamp(due)],
        )?;
        anyhow::ensure!(changed == 1, "This capture is no longer on the canvas.");
        Ok(())
    }

    pub fn cancel_reminder(&self, card: Uuid) -> Result<()> {
        self.db
            .lock()
            .unwrap()
            .execute("DELETE FROM reminders WHERE card = ?1", [card.to_string()])?;
        Ok(())
    }

    /// Pending reminders of blocks on any canvas.
    pub fn reminders(&self) -> Result<HashMap<Uuid, Timestamp>> {
        let db = self.reader.lock().unwrap();
        let mut statement = db.prepare_cached(
            "SELECT reminders.card, reminders.due_at FROM reminders
             JOIN cards ON cards.id = reminders.card AND cards.deleted_seq IS NULL",
        )?;
        let mut rows = statement.query([])?;
        let mut result = HashMap::new();
        while let Some(row) = rows.next()? {
            let due: String = row.get(1)?;
            result.insert(
                Uuid::parse_str(row.get_ref(0)?.as_str()?)?,
                DateTime::parse_from_rfc3339(&due)?.with_timezone(&Utc),
            );
        }
        Ok(result)
    }

    /// Reminders due by `now`, oldest first, and when the next one after them falls due.
    pub fn due_reminders(&self, now: Timestamp) -> Result<(Vec<DueReminder>, Option<Timestamp>)> {
        let db = self.reader.lock().unwrap();
        let mut statement = db.prepare_cached(
            "SELECT reminders.card, cards.space, reminders.due_at, cards.content FROM reminders
             JOIN cards ON cards.id = reminders.card AND cards.deleted_seq IS NULL
             ORDER BY reminders.due_at",
        )?;
        let mut rows = statement.query([])?;
        let mut due = Vec::new();
        while let Some(row) = rows.next()? {
            let at: String = row.get(2)?;
            let at = DateTime::parse_from_rfc3339(&at)?.with_timezone(&Utc);
            if at > now {
                return Ok((due, Some(at)));
            }
            let content: Content = serde_json::from_str(row.get_ref(3)?.as_str()?)?;
            due.push(DueReminder {
                card: Uuid::parse_str(row.get_ref(0)?.as_str()?)?,
                space: Uuid::parse_str(row.get_ref(1)?.as_str()?)?,
                due: at,
                label: crate::search::title(content.label()),
            });
        }
        Ok((due, None))
    }

    /// Takes a due reminder for delivery if it still exists at the selected time.
    pub fn claim_reminder(&self, card: Uuid, due: Timestamp) -> Result<bool> {
        let claimed = self.db.lock().unwrap().execute(
            "DELETE FROM reminders WHERE card = ?1 AND due_at = ?2",
            params![card.to_string(), stamp(due)],
        )?;
        Ok(claimed == 1)
    }

    pub fn set_zoom(&self, space: Uuid, zoom: f32) -> Result<()> {
        anyhow::ensure!(
            (MIN_ZOOM..=MAX_ZOOM).contains(&zoom),
            "Zoom is out of range."
        );
        self.db.lock().unwrap().execute(
            "INSERT INTO preferences (name, value) VALUES (?1, ?2)
             ON CONFLICT(name) DO UPDATE SET value = excluded.value",
            params![format!("zoom:{space}"), zoom.to_string()],
        )?;
        Ok(())
    }

    pub fn save(&self, space: Uuid, card: &Card) -> Result<()> {
        let mut db = self.db.lock().unwrap();
        let tx = db.transaction()?;
        Self::insert_card(&tx, space, card)?;
        tx.commit()?;
        Ok(())
    }

    fn insert_card(tx: &Connection, space: Uuid, card: &Card) -> Result<()> {
        let key = match &card.content {
            Content::File { key, .. } => Some(key),
            _ => None,
        };
        tx.execute(
            "INSERT INTO cards (id, space, captured_at, content, attachment, x, y, width, height)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![
                card.id.to_string(),
                space.to_string(),
                stamp(card.captured_at),
                serde_json::to_string(&card.content)?,
                key,
                card.x,
                card.y,
                card.width,
                card.height
            ],
        )?;
        event(
            tx,
            space,
            card.id,
            card.captured_at,
            EventKind::Captured,
            "Captured",
        )?;
        Ok(())
    }

    /// Inserts a block below the existing blocks. Reserve the position and write the
    /// block and its optional annotation under the same SQLite write lock.
    pub fn append(
        &self,
        space: Uuid,
        id: Uuid,
        captured_at: Timestamp,
        content: Content,
        annotation: Option<String>,
    ) -> Result<Card> {
        let mut db = self.db.lock().unwrap();
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let (x, y) = Self::append_position(&tx, space)?;
        let mut card = Card::new(id, captured_at, content, x, y);
        Self::insert_card(&tx, space, &card)?;
        if let Some(note) = annotation.filter(|note| !note.trim().is_empty()) {
            card.annotations
                .push(Self::write_annotation(&tx, space, id, None, note)?);
        }
        tx.commit()?;
        Ok(card)
    }

    /// Appends all blocks from one clipboard entry together.
    pub fn append_captures(
        &self,
        space: Uuid,
        captured_at: Timestamp,
        captures: Vec<(Uuid, Content)>,
    ) -> Result<Vec<Card>> {
        let mut db = self.db.lock().unwrap();
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let (x, mut y) = Self::append_position(&tx, space)?;
        let mut cards = Vec::with_capacity(captures.len());
        for (id, content) in captures {
            let card = Card::new(id, captured_at, content, x, y);
            Self::insert_card(&tx, space, &card)?;
            cards.push(card);
            y += BLOCK_HEIGHT + BLOCK_GAP;
        }
        tx.commit()?;
        Ok(cards)
    }

    fn append_position(tx: &Connection, space: Uuid) -> Result<(f32, f32)> {
        Ok(tx.query_row(
            "SELECT coalesce(min(x), ?2), coalesce(max(y + height) + ?2, ?2) FROM cards
             WHERE space = ?1 AND deleted_seq IS NULL",
            params![space.to_string(), BLOCK_GAP],
            |row| Ok((row.get(0)?, row.get(1)?)),
        )?)
    }

    /// Saves an agent's answer as a text block below the others, with `note` as its annotation
    /// and a "cites" link to each cited block still on the canvas, all in one transaction.
    pub fn append_answer(
        &self,
        space: Uuid,
        text: String,
        note: String,
        cites: &[Uuid],
    ) -> Result<(Card, Vec<BlockLink>)> {
        anyhow::ensure!(!text.trim().is_empty(), "The answer is empty.");
        let mut db = self.db.lock().unwrap();
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let (x, y) = Self::append_position(&tx, space)?;
        let mut card = Card::new(Uuid::new_v4(), Utc::now(), Content::Text { text }, x, y);
        Self::insert_card(&tx, space, &card)?;
        card.annotations
            .push(Self::write_annotation(&tx, space, card.id, None, note)?);
        let mut links = Vec::new();
        for &target in cites {
            let link = BlockLink {
                source: card.id,
                target,
                label: "cites".into(),
            };
            // A cited block deleted since the answer is left out rather than failing the save.
            if Self::put_link(&tx, space, &link).is_ok() {
                links.push(link);
            }
        }
        tx.commit()?;
        Ok((card, links))
    }

    /// Adds a text or link block below the existing blocks, for agents and scripts.
    pub fn add_text(&self, space: Uuid, text: String, annotation: Option<String>) -> Result<Card> {
        anyhow::ensure!(!text.trim().is_empty(), "Enter some text.");
        anyhow::ensure!(text.len() <= 1024 * 1024, "Text is larger than 1 MiB.");
        self.append(
            space,
            Uuid::new_v4(),
            Utc::now(),
            Content::text(text),
            annotation,
        )
    }

    pub fn save_annotation(
        &self,
        space: Uuid,
        card: Uuid,
        annotation_id: Option<i64>,
        text: String,
    ) -> Result<Annotation> {
        anyhow::ensure!(!text.trim().is_empty(), "Enter an annotation.");
        let mut db = self.db.lock().unwrap();
        let tx = db.transaction()?;
        let annotation = Self::write_annotation(&tx, space, card, annotation_id, text)?;
        tx.commit()?;
        Ok(annotation)
    }

    fn write_annotation(
        tx: &Connection,
        space: Uuid,
        card: Uuid,
        annotation_id: Option<i64>,
        text: String,
    ) -> Result<Annotation> {
        let id = if let Some(id) = annotation_id {
            let previous: String = tx.query_row(
                "SELECT annotations.body FROM annotations JOIN cards ON cards.id = annotations.card
                 WHERE annotations.seq = ?1 AND cards.id = ?2 AND cards.space = ?3
                   AND cards.deleted_seq IS NULL",
                params![id, card.to_string(), space.to_string()],
                |row| row.get(0),
            ).optional()?.context("This annotation is no longer in the canvas.")?;
            if previous == text {
                return Ok(Annotation { id, body: text });
            }
            tx.execute(
                "UPDATE annotations SET body = ?1 WHERE seq = ?2",
                params![text, id],
            )?;
            id
        } else {
            let inserted = tx.execute(
                "INSERT INTO annotations (card, body)
                 SELECT id, ?1 FROM cards WHERE id = ?2 AND space = ?3 AND deleted_seq IS NULL",
                params![text, card.to_string(), space.to_string()],
            )?;
            anyhow::ensure!(inserted == 1, "This capture is no longer in the canvas.");
            tx.last_insert_rowid()
        };
        event(tx, space, card, Utc::now(), EventKind::Annotated, &text)?;
        Ok(Annotation { id, body: text })
    }

    pub fn move_card(&self, space: Uuid, id: Uuid, x: f32, y: f32) -> Result<()> {
        self.move_cards(space, &[(id, x, y)])
    }

    pub fn move_cards(&self, space: Uuid, positions: &[(Uuid, f32, f32)]) -> Result<()> {
        let mut db = self.db.lock().unwrap();
        let tx = db.transaction()?;
        let mut update = tx.prepare_cached(
            "UPDATE cards SET x = ?1, y = ?2 WHERE id = ?3 AND space = ?4 AND deleted_seq IS NULL",
        )?;
        let space = space.to_string();
        for &(id, x, y) in positions {
            anyhow::ensure!(
                x.is_finite() && y.is_finite(),
                "Invalid canvas coordinates."
            );
            let changed = update.execute(params![x, y, id.to_string(), &space])?;
            anyhow::ensure!(changed == 1, "This capture is no longer on the canvas.");
        }
        drop(update);
        tx.commit()?;
        Ok(())
    }

    pub fn resize_card(&self, space: Uuid, id: Uuid, width: f32, height: f32) -> Result<()> {
        anyhow::ensure!(
            (MIN_BLOCK_WIDTH..=MAX_BLOCK_SIZE).contains(&width)
                && (MIN_BLOCK_HEIGHT..=MAX_BLOCK_SIZE).contains(&height),
            "Invalid block size."
        );
        let changed = self.db.lock().unwrap().execute(
            "UPDATE cards SET width = ?1, height = ?2
             WHERE id = ?3 AND space = ?4 AND deleted_seq IS NULL",
            params![width, height, id.to_string(), space.to_string()],
        )?;
        anyhow::ensure!(changed == 1, "This capture is no longer on the canvas.");
        Ok(())
    }

    pub fn delete_card(&self, space: Uuid, card: Uuid) -> Result<()> {
        self.change_presence(space, &[card], &[], false)?;
        Ok(())
    }

    pub fn restore_card(&self, space: Uuid, card: Uuid) -> Result<(Card, Option<Uuid>)> {
        let (mut cards, next) = self.change_presence(space, &[card], &[], true)?;
        Ok((cards.remove(0), next))
    }

    /// Changes a group of explicitly selected blocks and links as one operation.
    pub fn change_presence(
        &self,
        space: Uuid,
        cards: &[Uuid],
        links: &[BlockLink],
        restore: bool,
    ) -> Result<(Vec<Card>, Option<Uuid>)> {
        let mut db = self.db.lock().unwrap();
        let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
        let mut restored = Vec::new();
        if restore {
            for &card in cards {
                restored.push(Self::restore_block(&tx, space, card)?);
            }
            for link in links {
                Self::put_link(&tx, space, link)?;
            }
        } else {
            for link in links {
                let removed = Self::delete_link(&tx, space, link.source, link.target)?;
                anyhow::ensure!(removed == 1, "This link is no longer on the canvas.");
            }
            for &card in cards {
                Self::delete_block(&tx, space, card)?;
            }
        }
        let next = latest_deleted(&tx, &space.to_string())?;
        tx.commit()?;
        Ok((restored, next))
    }

    fn delete_block(tx: &Connection, space: Uuid, card: Uuid) -> Result<()> {
        event(
            tx,
            space,
            card,
            Utc::now(),
            EventKind::Deleted,
            "Deleted capture",
        )?;
        let changed = tx.execute(
            "UPDATE cards SET deleted_seq = ?1
             WHERE id = ?2 AND space = ?3 AND deleted_seq IS NULL",
            params![tx.last_insert_rowid(), card.to_string(), space.to_string()],
        )?;
        anyhow::ensure!(changed == 1, "This capture is no longer on the canvas.");
        // Deleting a block cancels its reminder; restoring it does not bring the reminder back.
        tx.execute("DELETE FROM reminders WHERE card = ?1", [card.to_string()])?;
        Ok(())
    }

    fn restore_block(tx: &Connection, space: Uuid, card: Uuid) -> Result<Card> {
        let space_id = space.to_string();
        let card_id = card.to_string();
        let changed = tx.execute(
            "UPDATE cards SET deleted_seq = NULL
             WHERE id = ?1 AND space = ?2 AND deleted_seq IS NOT NULL",
            params![card_id, space_id],
        )?;
        anyhow::ensure!(changed == 1, "This capture is no longer deleted.");
        let restored = {
            let mut notes =
                tx.prepare("SELECT seq, body FROM annotations WHERE card = ?1 ORDER BY seq")?;
            let annotations = notes
                .query_map([&card_id], |row| {
                    Ok(Annotation {
                        id: row.get(0)?,
                        body: row.get(1)?,
                    })
                })?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            let mut query = tx.prepare(
                "SELECT id, captured_at, content, x, y, width, height FROM cards WHERE id = ?1",
            )?;
            let mut rows = query.query([&card_id])?;
            read_card(rows.next()?.context("Missing capture")?, annotations)?
        };
        event(
            tx,
            space,
            card,
            Utc::now(),
            EventKind::Restored,
            "Restored capture",
        )?;
        Ok(restored)
    }

    pub fn save_link(&self, space: Uuid, link: &BlockLink) -> Result<()> {
        Self::put_link(&self.db.lock().unwrap(), space, link)
    }

    fn put_link(tx: &Connection, space: Uuid, link: &BlockLink) -> Result<()> {
        anyhow::ensure!(link.source != link.target, "Choose two different blocks.");
        let changed = tx.execute(
            "INSERT INTO block_links (source, target, label)
             SELECT src.id, dst.id, ?4 FROM cards src, cards dst
             WHERE src.id = ?1 AND dst.id = ?2 AND src.space = ?3 AND dst.space = ?3
               AND src.deleted_seq IS NULL AND dst.deleted_seq IS NULL
             ON CONFLICT (source, target) DO UPDATE SET label = excluded.label",
            params![
                link.source.to_string(),
                link.target.to_string(),
                space.to_string(),
                link.label
            ],
        )?;
        anyhow::ensure!(changed == 1, "Both blocks must be on this canvas.");
        Ok(())
    }

    pub fn remove_link(&self, space: Uuid, source: Uuid, target: Uuid) -> Result<()> {
        Self::delete_link(&self.db.lock().unwrap(), space, source, target)?;
        Ok(())
    }

    fn delete_link(tx: &Connection, space: Uuid, source: Uuid, target: Uuid) -> Result<usize> {
        Ok(tx.execute(
            "DELETE FROM block_links WHERE source = ?1 AND target = ?2
             AND EXISTS (SELECT 1 FROM cards WHERE id = ?1 AND space = ?3)",
            params![source.to_string(), target.to_string(), space.to_string()],
        )?)
    }

    pub fn timeline(&self, space: Uuid) -> Result<Vec<Event>> {
        self.timeline_limited(space, None)
    }

    pub fn timeline_limited(&self, space: Uuid, limit: Option<usize>) -> Result<Vec<Event>> {
        let db = self.reader.lock().unwrap();
        let mut statement = db.prepare_cached(
            "SELECT card, occurred_at, description, kind
             FROM events WHERE space = ?1
             ORDER BY occurred_at DESC, seq DESC LIMIT ?2",
        )?;
        let limit = limit
            .and_then(|limit| i64::try_from(limit).ok())
            .unwrap_or(-1);
        let mut rows = statement.query(params![space.to_string(), limit])?;
        let mut result = Vec::new();
        while let Some(row) = rows.next()? {
            result.push(Event {
                card: Uuid::parse_str(row.get_ref(0)?.as_str()?)?,
                at: row.get_ref(1)?.as_str()?.parse()?,
                description: row.get(2)?,
                kind: EventKind::parse(row.get_ref(3)?.as_str()?),
            });
        }
        Ok(result)
    }

    pub fn path(&self, key: &str) -> Result<PathBuf> {
        let path = Path::new(key);
        if path.file_name().and_then(|name| name.to_str()) != Some(key)
            || !path
                .file_stem()
                .and_then(|stem| stem.to_str())
                .is_some_and(|stem| Uuid::parse_str(stem).is_ok())
        {
            bail!("Invalid attachment key");
        }
        Ok(self.root.join("attachments").join(key))
    }

    pub fn preview_path(&self, id: Uuid) -> PathBuf {
        self.root.join("previews").join(format!("{id}.png"))
    }

    pub fn copy_file(&self, id: Uuid, source: &Path) -> Result<Content> {
        if !source.metadata()?.is_file() {
            bail!("Choose a regular file.");
        }
        let name = source
            .file_name()
            .context("Missing filename")?
            .to_string_lossy()
            .into_owned();
        let mime = mime_guess::from_path(source)
            .first_or_octet_stream()
            .to_string();
        self.import(id, name, mime, &mut File::open(source)?)
    }

    pub fn import(
        &self,
        id: Uuid,
        name: String,
        mime: String,
        source: &mut impl Read,
    ) -> Result<Content> {
        let extension = Path::new(&name)
            .extension()
            .and_then(|value| value.to_str())
            .filter(|value| {
                value.len() <= 16 && value.bytes().all(|byte| byte.is_ascii_alphanumeric())
            });
        let key = match extension {
            Some(extension) => format!("{id}.{}", extension.to_ascii_lowercase()),
            None => id.to_string(),
        };
        let mut staging = tempfile::Builder::new()
            .prefix("import-")
            .tempfile_in(self.root.join("staging"))?;
        let bytes = io::copy(source, &mut staging)?;
        staging.as_file().sync_all()?;
        let final_path = self.path(&key)?;
        staging.persist_noclobber(&final_path)?;
        #[cfg(unix)]
        File::open(self.root.join("attachments"))?.sync_all()?;
        let preview = bytes <= 16 * 1024 * 1024
            && matches!(mime.as_str(), "image/png" | "image/jpeg" | "image/webp")
            && self.create_preview(id, &final_path).is_ok();
        Ok(Content::File {
            name,
            mime,
            bytes,
            key,
            preview,
        })
    }

    fn create_preview(&self, id: Uuid, path: &Path) -> Result<()> {
        let mut reader = image::ImageReader::open(path)?.with_guessed_format()?;
        let mut limits = image::Limits::default();
        limits.max_image_width = Some(4_096);
        limits.max_image_height = Some(4_096);
        limits.max_alloc = Some(80 * 1024 * 1024);
        reader.limits(limits);
        let thumbnail = reader.decode()?.thumbnail(384, 240);
        let mut staging = tempfile::Builder::new()
            .prefix("import-")
            .tempfile_in(self.root.join("staging"))?;
        thumbnail.write_to(&mut staging, image::ImageFormat::Png)?;
        staging.persist_noclobber(self.preview_path(id))?;
        Ok(())
    }
}

fn connect(path: &Path) -> Result<Connection> {
    let db = Connection::open(path)?;
    db.pragma_update(None, "journal_mode", "WAL")?;
    db.pragma_update(None, "synchronous", "FULL")?;
    db.pragma_update(None, "foreign_keys", "ON")?;
    // The desktop app and agent tools can write the same library.
    db.busy_timeout(std::time::Duration::from_secs(5))?;
    Ok(db)
}

fn stamp(time: Timestamp) -> String {
    time.to_rfc3339_opts(chrono::SecondsFormat::Nanos, true)
}

fn read_card(row: &rusqlite::Row<'_>, annotations: Vec<Annotation>) -> Result<Card> {
    Ok(Card {
        id: Uuid::parse_str(row.get_ref(0)?.as_str()?)?,
        captured_at: row.get_ref(1)?.as_str()?.parse()?,
        content: serde_json::from_str(row.get_ref(2)?.as_str()?)?,
        x: row.get(3)?,
        y: row.get(4)?,
        width: row.get(5)?,
        height: row.get(6)?,
        annotations,
    })
}

fn read_links(db: &Connection, space: &str) -> Result<Vec<BlockLink>> {
    let mut query = db.prepare_cached(
        "SELECT links.source, links.target, links.label FROM block_links links
         JOIN cards ON cards.id = links.source WHERE cards.space = ?1
         ORDER BY links.rowid",
    )?;
    let mut rows = query.query([space])?;
    let mut links = Vec::new();
    while let Some(row) = rows.next()? {
        links.push(BlockLink {
            source: Uuid::parse_str(row.get_ref(0)?.as_str()?)?,
            target: Uuid::parse_str(row.get_ref(1)?.as_str()?)?,
            label: row.get(2)?,
        });
    }
    Ok(links)
}

fn space_zoom(db: &Connection, id: &str) -> Result<f32> {
    let value: Option<String> = db
        .query_row(
            "SELECT value FROM preferences WHERE name = ?1",
            [format!("zoom:{id}")],
            |row| row.get(0),
        )
        .optional()?;
    Ok(value
        .and_then(|value| value.parse().ok())
        .filter(|value| (MIN_ZOOM..=MAX_ZOOM).contains(value))
        .unwrap_or(1.))
}

fn latest_deleted(db: &Connection, space: &str) -> Result<Option<Uuid>> {
    let id: Option<String> = db
        .query_row(
            "SELECT id FROM cards WHERE space = ?1 AND deleted_seq IS NOT NULL
         ORDER BY deleted_seq DESC LIMIT 1",
            [space],
            |row| row.get(0),
        )
        .optional()?;
    Ok(id.map(|id| Uuid::parse_str(&id)).transpose()?)
}

fn event(
    db: &Connection,
    space: Uuid,
    id: Uuid,
    time: Timestamp,
    kind: EventKind,
    description: &str,
) -> Result<()> {
    db.execute(
        "INSERT INTO events (space, card, occurred_at, kind, description)
         VALUES (?1, ?2, ?3, ?4, ?5)",
        params![
            space.to_string(),
            id.to_string(),
            stamp(time),
            kind.as_str(),
            description
        ],
    )?;
    Ok(())
}

#[cfg(test)]
mod tests {
    #[test]
    fn reminders_fall_due_once_and_end_with_their_block() -> Result<()> {
        let library = tempfile::tempdir()?;
        let store = Store::open(library.path().into())?;
        let canvas = store.create("Inbox".into())?.id;
        let soon = store.add_text(canvas, "Call back\nabout the quote".into(), None)?;
        let later = store.add_text(canvas, "later".into(), None)?;
        let now = Utc::now();
        store.set_reminder(canvas, soon.id, now - chrono::Duration::minutes(5))?;
        store.set_reminder(canvas, later.id, now + chrono::Duration::hours(1))?;
        assert_eq!(store.reminders()?.len(), 2);
        let (due, next) = store.due_reminders(now)?;
        assert_eq!(due.len(), 1);
        assert_eq!((due[0].card, due[0].space), (soon.id, canvas));
        assert_eq!(due[0].label, "Call back");
        assert!(next.is_some_and(|next| next > now));
        // Moving a reminder before it is cleared keeps the new time.
        let first = due[0].due;
        store.set_reminder(canvas, soon.id, now + chrono::Duration::days(1))?;
        assert!(!store.claim_reminder(soon.id, first)?);
        assert_eq!(store.reminders()?.len(), 2);
        store.set_reminder(canvas, soon.id, first)?;
        store.cancel_reminder(soon.id)?;
        assert!(!store.claim_reminder(soon.id, first)?);
        store.set_reminder(canvas, soon.id, first)?;
        assert!(store.claim_reminder(soon.id, first)?);
        assert!(!store.claim_reminder(soon.id, first)?);
        let later_due = store.reminders()?[&later.id];
        store.delete_card(canvas, later.id)?;
        assert!(!store.claim_reminder(later.id, later_due)?);
        assert!(store.reminders()?.is_empty());
        assert!(store.set_reminder(canvas, later.id, now).is_err());
        Ok(())
    }

    #[test]
    fn saved_answers_link_only_to_live_cited_blocks() -> Result<()> {
        let library = tempfile::tempdir()?;
        let store = Store::open(library.path().into())?;
        let canvas = store.create("Inbox".into())?.id;
        let kept = store.add_text(canvas, "evidence".into(), None)?;
        let gone = store.add_text(canvas, "removed".into(), None)?;
        store.delete_card(canvas, gone.id)?;
        let (card, links) = store.append_answer(
            canvas,
            "https://example.com is cited".into(),
            "Codex answer to: why?".into(),
            &[kept.id, gone.id, Uuid::new_v4()],
        )?;
        assert!(matches!(card.content, Content::Text { .. }));
        assert_eq!(card.annotations[0].body, "Codex answer to: why?");
        assert_eq!(links.len(), 1);
        assert_eq!((links[0].source, links[0].target), (card.id, kept.id));
        let space = &store.load()?[0];
        assert!(space.cards.iter().any(|block| block.id == card.id));
        assert_eq!(space.links.len(), 1);
        Ok(())
    }

    #[test]
    fn canvas_page_keeps_only_visible_links_and_requested_blocks() -> Result<()> {
        let library = tempfile::tempdir()?;
        let store = Store::open(library.path().into())?;
        let canvas = store.create("Target".into())?.id;
        let other = store.create("Other".into())?.id;
        let old = store.add_text(canvas, "old".into(), None)?;
        let second = store.add_text(canvas, "second".into(), None)?;
        let latest = store.add_text(canvas, "latest".into(), Some("detail".into()))?;
        store.add_text(other, "unrelated".into(), None)?;
        store.set_favorite(latest.id, true)?;
        for source in [old.id, second.id] {
            store.save_link(
                canvas,
                &BlockLink {
                    source,
                    target: latest.id,
                    label: "points to".into(),
                },
            )?;
        }
        let page = store.canvas_page(canvas, 2)?.context("Canvas missing")?;
        assert_eq!(page.total_blocks, 3);
        assert_eq!(
            page.blocks
                .iter()
                .map(|(card, _)| card.id)
                .collect::<Vec<_>>(),
            [latest.id, second.id]
        );
        assert_eq!(page.blocks[0].0.annotations[0].body, "detail");
        assert!(page.blocks[0].1);
        assert_eq!(page.links.len(), 1);
        assert_eq!(page.links[0].source, second.id);
        assert_eq!(store.timeline_limited(canvas, Some(1))?.len(), 1);
        Ok(())
    }

    #[test]
    fn invalid_member_rolls_back_mixed_selection_deletion() -> Result<()> {
        let library = tempfile::tempdir()?;
        let store = Store::open(library.path().into())?;
        let space = store.create("Inbox".into())?.id;
        let first = store.add_text(space, "first".into(), None)?;
        let second = store.add_text(space, "second".into(), None)?;
        let link = BlockLink {
            source: first.id,
            target: second.id,
            label: "related".into(),
        };
        store.save_link(space, &link)?;
        assert!(
            store
                .change_presence(space, &[first.id, Uuid::new_v4()], &[link], false)
                .is_err()
        );
        let loaded = store.load()?;
        assert_eq!(loaded[0].cards.len(), 2);
        assert_eq!(loaded[0].links.len(), 1);
        assert_eq!(store.timeline(space)?.len(), 2);
        Ok(())
    }

    #[test]
    fn append_captures_rolls_back_all_blocks_of_a_clip() -> Result<()> {
        let library = tempfile::tempdir()?;
        let store = Store::open(library.path().to_owned())?;
        let canvas = store.create("Inbox".into())?.id;
        let duplicate = Uuid::new_v4();
        let captures = vec![
            (duplicate, Content::text("one".into())),
            (duplicate, Content::text("two".into())),
        ];
        assert!(store.append_captures(canvas, Utc::now(), captures).is_err());
        assert!(store.load()?[0].cards.is_empty());
        assert!(store.timeline(canvas)?.is_empty());
        Ok(())
    }

    use super::*;
    use std::io::Cursor;

    #[test]
    fn remembers_zoom_per_space() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let store = Store::open(temp.path().into())?;
        let first = store.create("First".into())?;
        let second = store.create("Second".into())?;
        store.set_zoom(first.id, 1.25)?;
        assert!(store.set_zoom(second.id, f32::NAN).is_err());
        drop(store);
        let store = Store::open(temp.path().into())?;
        assert_eq!(
            store
                .load()?
                .iter()
                .map(|space| space.zoom)
                .collect::<Vec<_>>(),
            [1.25, 1.]
        );
        Ok(())
    }

    #[test]
    fn resized_blocks_keep_their_size_and_push_new_blocks_below() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let store = Store::open(temp.path().into())?;
        let space = store.create("Canvas".into())?;
        let tall = store.add_text(space.id, "Tall".into(), None)?;
        assert_eq!((tall.width, tall.height), (BLOCK_WIDTH, BLOCK_HEIGHT));
        store.resize_card(space.id, tall.id, 400., 500.)?;
        assert!(store.resize_card(space.id, tall.id, 10., 500.).is_err());
        assert!(
            store
                .resize_card(space.id, tall.id, f32::NAN, 500.)
                .is_err()
        );
        assert!(
            store
                .resize_card(Uuid::new_v4(), tall.id, 400., 500.)
                .is_err()
        );
        let next = store.add_text(space.id, "Next".into(), None)?;
        assert_eq!(next.y, tall.y + 500. + BLOCK_GAP);
        drop(store);
        let store = Store::open(temp.path().into())?;
        let cards = &store.load()?[0].cards;
        assert_eq!((cards[0].width, cards[0].height), (400., 500.));
        Ok(())
    }

    #[test]
    fn link_labels_survive_reopen_and_endpoints_must_share_a_canvas() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let store = Store::open(temp.path().into())?;
        let space = store.create("Canvas".into())?;
        let other = store.create("Other".into())?;
        let card = Card::new(
            Uuid::new_v4(),
            Utc::now(),
            Content::text("Capture".into()),
            0.,
            0.,
        );
        let target = Card {
            id: Uuid::new_v4(),
            ..card.clone()
        };
        let foreign = Card {
            id: Uuid::new_v4(),
            ..card.clone()
        };
        store.save(space.id, &card)?;
        store.save(space.id, &target)?;
        store.save(other.id, &foreign)?;
        let mut link = BlockLink {
            source: card.id,
            target: foreign.id,
            label: "Supports".into(),
        };
        assert!(store.save_link(space.id, &link).is_err());
        link.target = target.id;
        store.save_link(space.id, &link)?;
        link.label = "Contradicts".into();
        store.save_link(space.id, &link)?;
        store.delete_card(space.id, target.id)?;
        drop(store);
        let store = Store::open(temp.path().into())?;
        assert_eq!(store.load()?[0].links[0].label, "Contradicts");
        store.restore_card(space.id, target.id)?;
        store.remove_link(space.id, card.id, target.id)?;
        assert!(store.load()?[0].links.is_empty());
        Ok(())
    }

    #[test]
    fn deleting_active_space_keeps_other_spaces_and_reassigns_active() -> Result<()> {
        let root = tempfile::tempdir()?;
        let store = Store::open(root.path().into())?;
        let kept = store.create("Inbox".into())?;
        let removed = store.create("Testing".into())?;
        store.select(removed.id)?;
        store.rename_space(kept.id, "Notes")?;
        let capture = Card::new(
            Uuid::new_v4(),
            Utc::now(),
            Content::text("Capture".into()),
            10.,
            20.,
        );
        store.save(removed.id, &capture)?;
        store.save_annotation(removed.id, capture.id, None, "Annotation".into())?;
        store.set_favorite(capture.id, true)?;
        store.delete_space(removed.id)?;
        assert!(store.favorites()?.is_empty());
        assert_eq!(store.active()?, Some(kept.id));
        let spaces = store.load()?;
        assert_eq!(spaces.len(), 1);
        assert_eq!(spaces[0].name, "Notes");
        assert!(store.timeline(removed.id)?.is_empty());
        assert!(store.delete_space(kept.id).is_err());
        Ok(())
    }

    #[test]
    fn favorites_keep_their_order_and_hide_deleted_blocks() -> Result<()> {
        let root = tempfile::tempdir()?;
        let store = Store::open(root.path().into())?;
        let space = store.create("Inbox".into())?;
        let first = store.add_text(space.id, "First".into(), None)?;
        let second = store.add_text(space.id, "Second".into(), None)?;
        store.set_favorite(second.id, true)?;
        store.set_favorite(first.id, true)?;
        store.set_favorite(second.id, true)?;
        assert_eq!(store.favorites()?, [second.id, first.id]);
        store.delete_card(space.id, second.id)?;
        assert_eq!(store.favorites()?, [first.id]);
        store.restore_card(space.id, second.id)?;
        assert_eq!(store.favorites()?, [second.id, first.id]);
        store.set_favorite(first.id, false)?;
        assert_eq!(store.favorites()?, [second.id]);
        Ok(())
    }

    #[test]
    fn creates_small_previews_and_preserves_originals() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let store = Store::open(temp.path().into())?;
        let id = Uuid::new_v4();
        let mut original = Cursor::new(Vec::new());
        image::DynamicImage::new_rgb8(900, 600).write_to(&mut original, image::ImageFormat::Png)?;
        original.set_position(0);
        let content = store.import(
            id,
            "Screenshot.png".into(),
            "image/png".into(),
            &mut original,
        )?;
        let Content::File { key, preview, .. } = content else {
            unreachable!()
        };
        assert!(preview);
        let (width, height) = image::image_dimensions(store.preview_path(id))?;
        assert!(width <= 384 && height <= 240);
        assert_eq!(fs::read(store.path(&key)?)?, original.into_inner());

        let invalid = Uuid::new_v4();
        let content = store.import(
            invalid,
            "Broken.png".into(),
            "image/png".into(),
            &mut &b"corrupt image"[..],
        )?;
        assert!(matches!(content, Content::File { preview: false, .. }));
        assert!(!store.preview_path(invalid).exists());
        Ok(())
    }

    #[test]
    fn migrates_existing_annotation_and_keeps_independent_revisions() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let store = Store::open(temp.path().into())?;
        let space = store.create("Inbox".into())?;
        let mut card = Card::new(
            Uuid::new_v4(),
            Utc::now(),
            Content::text("Capture".into()),
            0.,
            0.,
        );
        card.width = 300.;
        store.save(space.id, &card)?;
        {
            let db = store.db.lock().unwrap();
            db.execute_batch(
                "ALTER TABLE cards DROP COLUMN width;
                ALTER TABLE cards DROP COLUMN height;
                DROP TABLE reminders;
                DROP TABLE favorites;
                ALTER TABLE events DROP COLUMN kind;
                DROP TRIGGER cards_indexed;
                DROP TRIGGER cards_reindexed;
                DROP TRIGGER cards_unindexed;
                DROP VIEW card_text;
                DROP TABLE card_search;
                DROP TABLE search_dirty;
                DROP TABLE block_links;
                DROP TABLE annotations;
                DROP INDEX deleted_cards_by_space;
                ALTER TABLE cards DROP COLUMN deleted_seq;
                PRAGMA user_version = 1;",
            )?;
            db.execute(
                "UPDATE cards SET annotation = 'First note' WHERE id = ?1",
                [card.id.to_string()],
            )?;
        }
        drop(store);

        let store = Store::open(temp.path().into())?;
        let loaded = store.load()?[0].cards[0].clone();
        // Blocks from before sizes were stored keep the size they were drawn at.
        assert_eq!((loaded.width, loaded.height), (230., 186.));
        let first = loaded.annotations[0].clone();
        assert_eq!(first.body, "First note");
        let second = store.save_annotation(space.id, card.id, None, "Second note".into())?;
        let edited =
            store.save_annotation(space.id, card.id, Some(first.id), "Revised note".into())?;
        assert_eq!(edited.id, first.id);
        assert_ne!(first.id, second.id);
        drop(store);

        let store = Store::open(temp.path().into())?;
        let loaded = store.load()?;
        let annotations = &loaded[0].cards[0].annotations;
        assert_eq!(annotations.len(), 2);
        assert_eq!(annotations[0].body, "Revised note");
        assert_eq!(annotations[1].body, "Second note");
        let timeline = store.timeline(space.id)?;
        assert_eq!(timeline[0].description, "Revised note");
        assert_eq!(timeline[1].description, "Second note");
        assert_eq!(timeline[1].kind, EventKind::Annotated);
        assert!(timeline[2].is_capture());
        Ok(())
    }

    #[test]
    fn undoes_block_deletion_after_reopen_without_losing_attachment_or_notes() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let store = Store::open(temp.path().into())?;
        let space = store.create("Inbox".into())?;
        let other = store.create("Other".into())?;
        let id = Uuid::new_v4();
        let content = store.import(
            id,
            "Notes.txt".into(),
            "text/plain".into(),
            &mut &b"original"[..],
        )?;
        let Content::File { key, .. } = &content else {
            unreachable!();
        };
        let attachment = store.path(key)?;
        let first = Card::new(id, Utc::now(), content, 123., 456.);
        let second = Card {
            id: Uuid::new_v4(),
            content: Content::text("Second capture".into()),
            ..first.clone()
        };
        store.save(space.id, &first)?;
        store.save_annotation(space.id, first.id, None, "Keep this note".into())?;
        store.save(space.id, &second)?;
        assert!(store.delete_card(other.id, first.id).is_err());
        assert!(store.timeline(other.id)?.is_empty());
        store.delete_card(space.id, first.id)?;
        store.delete_card(space.id, second.id)?;
        assert!(store.delete_card(space.id, second.id).is_err());
        assert!(
            store
                .save_annotation(space.id, first.id, None, "Too late".into())
                .is_err()
        );
        drop(store);

        let store = Store::open(temp.path().into())?;
        store.recover()?;
        let inbox = &store.load()?[0];
        assert!(inbox.cards.is_empty());
        assert_eq!(inbox.last_deleted, Some(second.id));
        assert_eq!(fs::read(attachment)?, b"original");
        let (restored, next) = store.restore_card(space.id, second.id)?;
        assert_eq!(restored.id, second.id);
        assert_eq!(next, Some(first.id));
        let (restored, next) = store.restore_card(space.id, first.id)?;
        assert_eq!(restored.id, first.id);
        assert_eq!((restored.x, restored.y), (123., 456.));
        assert_eq!(restored.annotations[0].body, "Keep this note");
        assert_eq!(next, None);
        let events = store.timeline(space.id)?;
        assert_eq!(
            events
                .iter()
                .filter(|event| event.description == "Deleted capture")
                .count(),
            2
        );
        assert_eq!(
            events
                .iter()
                .filter(|event| event.description == "Restored capture")
                .count(),
            2
        );
        Ok(())
    }

    #[test]
    fn restores_committed_data_and_cleans_interrupted_imports() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let store = Store::open(temp.path().into())?;
        let space = store.create("Inbox".into())?;
        let id = Uuid::new_v4();
        let content = store.import(
            id,
            "movie.mp4".into(),
            "video/mp4".into(),
            &mut &b"sample"[..],
        )?;
        let Content::File { key, .. } = &content else {
            unreachable!()
        };
        let path = store.path(key)?;
        let card = Card::new(id, Utc::now(), content, 20., 40.);
        store.save(space.id, &card)?;
        store.save_annotation(space.id, id, None, "What mattered".into())?;
        store.save_annotation(space.id, id, None, "Captured".into())?;
        store.move_card(space.id, id, 300., 400.)?;
        store.select(space.id)?;
        let orphan = Uuid::new_v4().to_string();
        let orphan_path = store.path(&orphan)?;
        let recent = store.path(&Uuid::new_v4().to_string())?;
        let staged = temp.path().join("staging/import-interrupted");
        fs::write(&orphan_path, b"interrupted")?;
        fs::write(&staged, b"partial")?;
        fs::write(&recent, b"agent import in progress")?;
        let old = std::time::SystemTime::now() - 2 * STALE_IMPORT;
        for path in [&orphan_path, &staged] {
            File::options().write(true).open(path)?.set_modified(old)?;
        }
        drop(store);

        let store = Store::open(temp.path().into())?;
        store.recover()?;
        assert!(!orphan_path.exists());
        assert!(recent.exists());
        assert_eq!(fs::read_dir(temp.path().join("staging"))?.count(), 0);
        assert_eq!(fs::read(path)?, b"sample");
        assert_eq!(store.active()?, Some(space.id));
        let restored = &store.load()?[0].cards[0];
        assert_eq!(restored.id, id);
        assert_eq!(restored.annotations[0].body, "What mattered");
        assert_eq!(restored.x, 300.);
        let events = store.timeline(space.id)?;
        assert_eq!(events[0].description, "Captured");
        assert!(!events[0].is_capture());
        assert_eq!(events[1].description, "What mattered");
        assert!(events[2].is_capture());
        Ok(())
    }
}
#[test]
fn concurrent_appends_get_distinct_positions() -> Result<()> {
    let library = tempfile::tempdir()?;
    let first = Store::open(library.path().to_owned())?;
    let second = Store::open(library.path().to_owned())?;
    let space = first.create("Inbox".into())?.id;
    let start = std::sync::Barrier::new(2);
    let (a, b) = std::thread::scope(|scope| {
        let a = scope.spawn(|| {
            start.wait();
            first.add_text(space, "first".into(), None)
        });
        start.wait();
        let b = second.add_text(space, "second".into(), None);
        (a.join().unwrap(), b)
    });
    assert_eq!((a?.y - b?.y).abs(), BLOCK_HEIGHT + BLOCK_GAP);
    Ok(())
}

#[test]
fn failed_annotation_rolls_back_appended_card_and_event() -> Result<()> {
    let library = tempfile::tempdir()?;
    let store = Store::open(library.path().to_owned())?;
    let space = store.create("Inbox".into())?.id;
    store.db.lock().unwrap().execute_batch(
        "CREATE TRIGGER reject_annotation BEFORE INSERT ON annotations
             BEGIN SELECT RAISE(ABORT, 'annotation failed'); END;",
    )?;
    assert!(
        store
            .add_text(space, "note".into(), Some("annotation".into()))
            .is_err()
    );
    assert!(store.load()?[0].cards.is_empty());
    assert!(store.timeline(space)?.is_empty());
    Ok(())
}
