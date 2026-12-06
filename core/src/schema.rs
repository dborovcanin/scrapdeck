use anyhow::{Result, bail};
use rusqlite::{Connection, TransactionBehavior};

/// Each entry upgrades the library by one `user_version`.
const MIGRATIONS: [&str; 7] = [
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
