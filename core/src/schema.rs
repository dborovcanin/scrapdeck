use anyhow::{Result, bail};
use rusqlite::{Connection, TransactionBehavior};

/// Each entry upgrades the library by one `user_version`.
const MIGRATIONS: [&str; 10] = [
    "CREATE TABLE spaces (id TEXT PRIMARY KEY, name TEXT NOT NULL);
    CREATE TABLE cards (
        id TEXT PRIMARY KEY,
        space TEXT NOT NULL REFERENCES spaces(id),
        captured_at TEXT NOT NULL,
        content TEXT NOT NULL,
        attachment TEXT,
        annotation TEXT NOT NULL DEFAULT '',
        x REAL NOT NULL,
        y REAL NOT NULL
    );
    CREATE INDEX cards_by_space ON cards(space);
    CREATE INDEX cards_by_attachment ON cards(attachment) WHERE attachment IS NOT NULL;
    CREATE TABLE events (
        seq INTEGER PRIMARY KEY,
        space TEXT NOT NULL REFERENCES spaces(id),
        card TEXT NOT NULL REFERENCES cards(id),
        occurred_at TEXT NOT NULL,
        description TEXT NOT NULL
    );
    CREATE INDEX events_by_space_time ON events(space, occurred_at, seq);
    CREATE TABLE preferences (name TEXT PRIMARY KEY, value TEXT NOT NULL);",
    "CREATE TABLE annotations (
        seq INTEGER PRIMARY KEY,
        card TEXT NOT NULL REFERENCES cards(id) ON DELETE CASCADE,
        body TEXT NOT NULL
    );
    CREATE INDEX annotations_by_card ON annotations(card, seq);
    INSERT INTO annotations (card, body)
        SELECT id, annotation FROM cards WHERE annotation <> '';",
    "ALTER TABLE cards ADD COLUMN deleted_seq INTEGER;
    CREATE INDEX deleted_cards_by_space ON cards(space, deleted_seq DESC)
        WHERE deleted_seq IS NOT NULL;",
    "CREATE TABLE block_links (
        source TEXT NOT NULL REFERENCES cards(id) ON DELETE CASCADE,
        target TEXT NOT NULL REFERENCES cards(id) ON DELETE CASCADE,
        label TEXT NOT NULL,
        PRIMARY KEY (source, target),
        CHECK (source <> target)
    );
    CREATE INDEX block_links_by_target ON block_links(target);",
    // Triggers keep the full-text index current for every writer, including agents.
    "CREATE VIEW card_text (rowid, body) AS
        SELECT cards.rowid,
            coalesce(json_extract(content, '$.text'), json_extract(content, '$.url'),
                json_extract(content, '$.name'), '')
            || char(10) || coalesce((SELECT group_concat(body, char(10)) FROM annotations
                WHERE annotations.card = cards.id), '')
            || char(10) || coalesce((SELECT group_concat(label, char(10)) FROM block_links
                WHERE block_links.source = cards.id OR block_links.target = cards.id), '')
        FROM cards WHERE deleted_seq IS NULL;
    CREATE VIRTUAL TABLE card_search USING fts5(
        body, tokenize = 'unicode61 remove_diacritics 2', prefix = '2 3'
    );
    INSERT INTO card_search (rowid, body) SELECT rowid, body FROM card_text;
    CREATE TRIGGER cards_indexed AFTER INSERT ON cards BEGIN
        INSERT INTO card_search (rowid, body) SELECT rowid, body FROM card_text
            WHERE rowid = new.rowid;
    END;
    CREATE TRIGGER cards_reindexed AFTER UPDATE OF content, deleted_seq ON cards BEGIN
        DELETE FROM card_search WHERE rowid = old.rowid;
        INSERT INTO card_search (rowid, body) SELECT rowid, body FROM card_text
            WHERE rowid = new.rowid;
    END;
    CREATE TRIGGER cards_unindexed AFTER DELETE ON cards BEGIN
        DELETE FROM card_search WHERE rowid = old.rowid;
    END;
    CREATE TABLE search_dirty (card TEXT PRIMARY KEY) WITHOUT ROWID;
    CREATE TRIGGER annotation_added AFTER INSERT ON annotations BEGIN
        INSERT OR IGNORE INTO search_dirty VALUES (new.card);
    END;
    CREATE TRIGGER annotation_changed AFTER UPDATE ON annotations BEGIN
        INSERT OR IGNORE INTO search_dirty VALUES (new.card);
    END;
    CREATE TRIGGER annotation_removed AFTER DELETE ON annotations BEGIN
        INSERT OR IGNORE INTO search_dirty VALUES (old.card);
    END;
    CREATE TRIGGER link_added AFTER INSERT ON block_links BEGIN
        INSERT OR IGNORE INTO search_dirty VALUES (new.source), (new.target);
    END;
    CREATE TRIGGER link_changed AFTER UPDATE ON block_links BEGIN
        INSERT OR IGNORE INTO search_dirty VALUES (new.source), (new.target);
    END;
    CREATE TRIGGER link_removed AFTER DELETE ON block_links BEGIN
        INSERT OR IGNORE INTO search_dirty VALUES (old.source), (old.target);
    END;
    CREATE TRIGGER search_refreshed AFTER INSERT ON search_dirty BEGIN
        DELETE FROM card_search WHERE rowid = (SELECT rowid FROM cards WHERE id = new.card);
        INSERT INTO card_search (rowid, body) SELECT card_text.rowid, body FROM card_text
            JOIN cards ON cards.rowid = card_text.rowid WHERE cards.id = new.card;
        DELETE FROM search_dirty WHERE card = new.card;
    END;",
    // Events record what happened in `kind`. `description` holds an annotation's text.
    "ALTER TABLE events ADD COLUMN kind TEXT NOT NULL DEFAULT 'annotated';
    UPDATE events SET kind = 'captured' WHERE description = 'Captured'
        AND seq = (SELECT min(seq) FROM events first WHERE first.card = events.card);
    UPDATE events SET kind = 'deleted' WHERE description = 'Deleted capture';
    UPDATE events SET kind = 'restored' WHERE description = 'Restored capture';",
    // Blocks the user starred, in the order they were added.
    "CREATE TABLE favorites (
        card TEXT PRIMARY KEY REFERENCES cards(id) ON DELETE CASCADE,
        added_at TEXT NOT NULL
    );",
    // Backfilled kinds were inferred from user-editable text. A restore requires a
    // preceding deletion, and a deletion must either be current or precede a restore.
    "CREATE INDEX migration_event_kinds ON events(card, kind, seq);
    UPDATE events SET kind = 'annotated'
        WHERE kind = 'restored' AND NOT EXISTS (
            SELECT 1 FROM events deletion WHERE deletion.card = events.card
                AND deletion.kind = 'deleted' AND deletion.seq < events.seq
        );
    UPDATE events SET kind = 'annotated'
        WHERE kind = 'deleted' AND NOT EXISTS (
            SELECT 1 FROM cards WHERE cards.id = events.card AND cards.deleted_seq = events.seq
        ) AND NOT EXISTS (
            SELECT 1 FROM events restoration WHERE restoration.card = events.card
                AND restoration.kind = 'restored' AND restoration.seq > events.seq
        );
    DROP INDEX migration_event_kinds;",
    // One pending reminder per block, due at a UTC time stamped like every other time.
    "CREATE TABLE reminders (
        card TEXT PRIMARY KEY REFERENCES cards(id) ON DELETE CASCADE,
        due_at TEXT NOT NULL
    );
    CREATE INDEX reminders_by_due ON reminders(due_at);",
    // Blocks keep their own size. Existing blocks keep the size they were drawn at.
    "ALTER TABLE cards ADD COLUMN width REAL NOT NULL DEFAULT 230;
    ALTER TABLE cards ADD COLUMN height REAL NOT NULL DEFAULT 186;",
];

pub const VERSION: usize = MIGRATIONS.len();

/// Upgrades in one write transaction, so concurrent processes cannot apply a step twice.
pub fn migrate(db: &mut Connection) -> Result<()> {
    let tx = db.transaction_with_behavior(TransactionBehavior::Immediate)?;
    let version: i64 = tx.pragma_query_value(None, "user_version", |row| row.get(0))?;
    let version = usize::try_from(version)?;
    if version > VERSION {
        bail!("This library was created by a newer Scrapdeck version.");
    }
    for step in &MIGRATIONS[version..] {
        tx.execute_batch(step)?;
    }
    tx.pragma_update(None, "user_version", VERSION as i64)?;
    tx.commit()?;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn repairs_legacy_annotations_with_lifecycle_labels() -> Result<()> {
        for version in [5, 7] {
            let mut db = Connection::open_in_memory()?;
            for step in &MIGRATIONS[..5] {
                db.execute_batch(step)?;
            }
            db.execute_batch(
                "INSERT INTO spaces VALUES ('space', 'Inbox');
                 INSERT INTO cards(id,space,captured_at,content,x,y)
                    VALUES ('clip','space','now','{}',0,0);
                 INSERT INTO events(space,card,occurred_at,description) VALUES
                    ('space','clip','now','Captured'),
                    ('space','clip','now','Restored capture'),
                    ('space','clip','now','Deleted capture'),
                    ('space','clip','now','Restored capture'),
                    ('space','clip','now','Deleted capture');",
            )?;
            if version == 7 {
                for step in &MIGRATIONS[5..7] {
                    db.execute_batch(step)?;
                }
            }
            db.pragma_update(None, "user_version", version)?;
            migrate(&mut db)?;
            let kinds = db
                .prepare("SELECT kind FROM events ORDER BY seq")?
                .query_map([], |row| row.get::<_, String>(0))?
                .collect::<rusqlite::Result<Vec<_>>>()?;
            assert_eq!(
                kinds,
                ["captured", "annotated", "deleted", "restored", "annotated"]
            );
        }
        Ok(())
    }
}
