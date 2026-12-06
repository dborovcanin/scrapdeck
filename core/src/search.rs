use crate::store::{Annotation, Card, Content, Store, Timestamp};
use anyhow::Result;
use rusqlite::{OptionalExtension, params};
use serde::Serialize;
use uuid::Uuid;

const MAX_TERMS: usize = 16;

/// One block that matches a query, with enough context to recognise it.
#[derive(Clone, Debug, Serialize)]
pub struct Hit {
    #[serde(rename = "id")]
    pub card: Uuid,
    pub canvas: Uuid,
    pub canvas_name: String,
    pub kind: &'static str,
    pub title: String,
    pub snippet: String,
    pub captured_at: Timestamp,
}

/// A block with its canvas and the blocks it is linked to.
pub struct Block {
    pub canvas: Uuid,
    pub canvas_name: String,
    pub card: Card,
    pub links: Vec<Neighbor>,
}

#[derive(Clone, Debug, Serialize)]
pub struct Neighbor {
    pub block: Uuid,
    pub title: String,
    pub label: String,
    pub outgoing: bool,
}

#[derive(Clone, Debug, Serialize)]
pub struct Canvas {
    pub id: Uuid,
    pub name: String,
    pub blocks: usize,
    pub links: usize,
}

impl Store {
    /// Canvas names in sidebar order, without counting or loading their contents.
    pub fn canvas_names(&self) -> Result<Vec<(Uuid, String)>> {
        let db = self.reader.lock().unwrap();
        let mut statement = db.prepare_cached("SELECT id, name FROM spaces ORDER BY rowid")?;
        let mut rows = statement.query([])?;
        let mut names = Vec::new();
        while let Some(row) = rows.next()? {
            names.push((Uuid::parse_str(row.get_ref(0)?.as_str()?)?, row.get(1)?));
        }
        Ok(names)
    }

    /// Every canvas with its live block and link counts, in sidebar order.
    pub fn canvases(&self) -> Result<Vec<Canvas>> {
        let db = self.reader.lock().unwrap();
        let mut statement = db.prepare_cached(
            "SELECT spaces.id, spaces.name,
                (SELECT count(*) FROM cards WHERE space = spaces.id AND deleted_seq IS NULL),
                (SELECT count(*) FROM block_links JOIN cards source ON source.id = block_links.source
                 JOIN cards target ON target.id = block_links.target
                 WHERE source.space = spaces.id AND source.deleted_seq IS NULL
                   AND target.deleted_seq IS NULL)
             FROM spaces ORDER BY spaces.rowid",
        )?;
        let mut rows = statement.query([])?;
        let mut canvases = Vec::new();
        while let Some(row) = rows.next()? {
            canvases.push(Canvas {
                id: Uuid::parse_str(row.get_ref(0)?.as_str()?)?,
                name: row.get(1)?,
                blocks: row.get::<_, i64>(2)? as usize,
                links: row.get::<_, i64>(3)? as usize,
            });
        }
        Ok(canvases)
    }

    /// A live block by ID, with annotations and links to other live blocks.
    pub fn block(&self, id: Uuid) -> Result<Option<Block>> {
        let db = self.reader.lock().unwrap();
        let id = id.to_string();
        let found = db
            .query_row(
                "SELECT cards.space, spaces.name, cards.id, cards.captured_at, cards.content,
                    cards.x, cards.y, cards.width, cards.height
                 FROM cards JOIN spaces ON spaces.id = cards.space
                 WHERE cards.id = ?1 AND cards.deleted_seq IS NULL",
                [&id],
                |row| {
                    Ok((
                        row.get::<_, String>(0)?,
                        row.get::<_, String>(1)?,
                        row.get::<_, String>(3)?,
                        row.get::<_, String>(4)?,
                        [row.get(5)?, row.get(6)?, row.get(7)?, row.get(8)?],
                    ))
                },
            )
            .optional()?;
        let Some((canvas, canvas_name, captured_at, content, [x, y, width, height])) = found else {
            return Ok(None);
        };
        let annotations = db
            .prepare_cached("SELECT seq, body FROM annotations WHERE card = ?1 ORDER BY seq")?
            .query_map([&id], |row| {
                Ok(Annotation {
                    id: row.get(0)?,
                    body: row.get(1)?,
                })
            })?
            .collect::<rusqlite::Result<_>>()?;
        let mut statement = db.prepare_cached(
            "SELECT other.id, other.content, links.label, links.source = ?1
             FROM block_links links
             JOIN cards other ON other.id = iif(links.source = ?1, links.target, links.source)
             WHERE (links.source = ?1 OR links.target = ?1) AND other.deleted_seq IS NULL
             ORDER BY links.rowid",
        )?;
        let mut rows = statement.query([&id])?;
        let mut links = Vec::new();
        while let Some(row) = rows.next()? {
            let content: Content = serde_json::from_str(row.get_ref(1)?.as_str()?)?;
            links.push(Neighbor {
                block: Uuid::parse_str(row.get_ref(0)?.as_str()?)?,
                title: title(content.label()),
                label: row.get(2)?,
                outgoing: row.get(3)?,
            });
        }
        Ok(Some(Block {
            canvas: Uuid::parse_str(&canvas)?,
            canvas_name,
            card: Card {
                id: Uuid::parse_str(&id)?,
                captured_at: captured_at.parse()?,
                content: serde_json::from_str(&content)?,
                annotations,
                x,
                y,
                width,
                height,
            },
            links,
        }))
    }

    /// Ranks live blocks by full-text relevance. An empty query lists the newest blocks.
    pub fn search(&self, query: &str, canvas: Option<Uuid>, limit: usize) -> Result<Vec<Hit>> {
        let db = self.reader.lock().unwrap();
        let canvas = canvas.map(|id| id.to_string());
        let limit = limit.clamp(1, 200) as i64;
        let mut statement;
        let mut rows = match match_expression(query) {
            Some(expression) => {
                statement = db.prepare_cached(
                    "SELECT cards.id, cards.space, spaces.name, cards.content, cards.captured_at,
                        snippet(card_search, 0, '', '', '…', 18)
                     FROM card_search
                     CROSS JOIN cards ON cards.rowid = card_search.rowid
                     JOIN spaces ON spaces.id = cards.space
                     WHERE card_search MATCH ?1 AND (?2 IS NULL OR cards.space = ?2)
                     ORDER BY bm25(card_search), cards.captured_at DESC LIMIT ?3",
                )?;
                statement.query(params![expression, canvas, limit])?
            }
            None => {
                statement = db.prepare_cached(
                    "SELECT cards.id, cards.space, spaces.name, cards.content, cards.captured_at, ''
                     FROM cards JOIN spaces ON spaces.id = cards.space
                     WHERE cards.deleted_seq IS NULL AND (?1 IS NULL OR cards.space = ?1)
                     ORDER BY cards.captured_at DESC LIMIT ?2",
                )?;
                statement.query(params![canvas, limit])?
            }
        };
        let mut hits = Vec::new();
        while let Some(row) = rows.next()? {
            let content: Content = serde_json::from_str(row.get_ref(3)?.as_str()?)?;
            let snippet: String = row.get(5)?;
            hits.push(Hit {
                card: Uuid::parse_str(row.get_ref(0)?.as_str()?)?,
                canvas: Uuid::parse_str(row.get_ref(1)?.as_str()?)?,
                canvas_name: row.get(2)?,
                kind: content.kind(),
                title: title(content.label()),
                snippet: snippet.split_whitespace().collect::<Vec<_>>().join(" "),
                captured_at: row.get_ref(4)?.as_str()?.parse()?,
            });
        }
        Ok(hits)
    }
}

/// Turns free text into prefix terms that must all match, so user input never
/// reaches FTS5 query syntax.
fn match_expression(query: &str) -> Option<String> {
    let terms: Vec<_> = query
        .split(|ch: char| !ch.is_alphanumeric())
        .filter(|term| !term.is_empty())
        .take(MAX_TERMS)
        .map(|term| format!("\"{}\"*", term.chars().take(64).collect::<String>()))
        .collect();
    (!terms.is_empty()).then(|| terms.join(" "))
}

/// The first non-empty line, shortened for result lists.
pub fn title(text: &str) -> String {
    let line = text.lines().map(str::trim).find(|line| !line.is_empty());
    let line = line.unwrap_or_default();
    let mut title: String = line.chars().take(120).collect();
    if line.chars().nth(120).is_some() {
        title.push('…');
    }
    title
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::store::{BlockLink, Card};
    use chrono::Utc;

    fn card(text: &str) -> Card {
        Card::new(
            Uuid::new_v4(),
            Utc::now(),
            Content::text(text.into()),
            0.,
            0.,
        )
    }

    #[test]
    fn finds_content_annotations_and_links_and_follows_deletion() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let store = Store::open(temp.path().into())?;
        let canvas = store.create("Research".into())?;
        let other = store.create("Other".into())?;
        let first = card("Café latency notes");
        let second = card("https://example.com/report");
        let foreign = card("latency elsewhere");
        store.save(canvas.id, &first)?;
        store.save(canvas.id, &second)?;
        store.save(other.id, &foreign)?;
        store.save_annotation(canvas.id, second.id, None, "Quarterly budget".into())?;
        store.save_link(
            canvas.id,
            &BlockLink {
                source: first.id,
                target: second.id,
                label: "explains".into(),
            },
        )?;

        let ids = |query: &str, canvas: Option<Uuid>| -> Result<Vec<Uuid>> {
            Ok(store
                .search(query, canvas, 10)?
                .iter()
                .map(|hit| hit.card)
                .collect())
        };
        assert_eq!(ids("cafe LAT", Some(canvas.id))?, [first.id]);
        assert_eq!(ids("budg", None)?, [second.id]);
        assert_eq!(ids("explains", None)?.len(), 2);
        assert_eq!(ids("latency", None)?.len(), 2);
        assert_eq!(ids("\"unbalanced OR (", None)?, Vec::<Uuid>::new());
        assert_eq!(ids("", Some(other.id))?, [foreign.id]);

        store.delete_card(canvas.id, first.id)?;
        assert!(ids("cafe", None)?.is_empty());
        store.restore_card(canvas.id, first.id)?;
        let hits = store.search("cafe", None, 10)?;
        assert_eq!(hits[0].canvas_name, "Research");
        assert!(hits[0].snippet.contains("Café"));
        let block = store.block(second.id)?.expect("linked block");
        assert_eq!(block.card.annotations[0].body, "Quarterly budget");
        assert_eq!(block.links[0].block, first.id);
        assert!(!block.links[0].outgoing);
        let added = store.add_text(other.id, "Agent note".into(), Some("Why".into()))?;
        assert_eq!(
            added.y,
            foreign.y + crate::store::BLOCK_HEIGHT + crate::store::BLOCK_GAP
        );
        assert_eq!(ids("agent why", None)?, [added.id]);
        store.remove_link(canvas.id, first.id, second.id)?;
        assert!(ids("explains", None)?.is_empty());
        store.delete_space(other.id)?;
        assert_eq!(ids("latency", None)?, [first.id]);
        assert!(store.block(added.id)?.is_none());
        let canvases = store.canvases()?;
        assert_eq!(
            (canvases.len(), canvases[0].blocks, canvases[0].links),
            (1, 2, 0)
        );
        Ok(())
    }
}
