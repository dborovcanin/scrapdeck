use crate::store::{Content, Store, Timestamp};
use anyhow::Result;
use rusqlite::params;
use serde::Serialize;
use uuid::Uuid;

const MAX_TERMS: usize = 16;

/// One block that matches a query, with enough context to recognise it.
#[derive(Clone, Debug, Serialize)]
pub struct Hit {
    pub card: Uuid,
    pub canvas: Uuid,
    pub canvas_name: String,
    pub kind: &'static str,
    pub title: String,
    pub snippet: String,
    pub captured_at: Timestamp,
}

impl Store {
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
                     JOIN cards ON cards.rowid = card_search.rowid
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
        Card {
            id: Uuid::new_v4(),
            captured_at: Utc::now(),
            content: Content::text(text.into()),
            annotations: Vec::new(),
            x: 0.,
            y: 0.,
        }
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
        store.remove_link(canvas.id, first.id, second.id)?;
        assert!(ids("explains", None)?.is_empty());
        store.delete_space(other.id)?;
        assert_eq!(ids("latency", None)?, [first.id]);
        Ok(())
    }
}
