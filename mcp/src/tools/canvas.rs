//! Read-only tools over canvases and blocks.

use super::{Attachments, Server, Spec, block_id, limit};
use anyhow::{Context, Result, bail};
use scrapdeck_core::{
    search::title,
    store::{Card, Content, EventKind},
};
use serde_json::{Value, json};
use uuid::Uuid;

const MAX_TEXT_CHARS: usize = 1000;
const MAX_INLINE_FILE: u64 = 64 * 1024;

pub const SPECS: &[Spec] = &[
    Spec {
        name: "search_blocks",
        args: "query? canvas? limit?",
        about: "Full-text search over block text, URLs, file names, annotations, and link labels. \
            Terms match word prefixes. An empty query lists the newest blocks.",
    },
    Spec {
        name: "list_canvases",
        args: "",
        about: "List canvases with their block and link counts.",
    },
    Spec {
        name: "read_canvas",
        args: "canvas? limit?",
        about: "Read a canvas: its newest blocks with shortened text and annotations, \
            and the links between them.",
    },
    Spec {
        name: "get_block",
        args: "id",
        about: "Full content of one block, its annotations, linked blocks, and the local path \
            of an attached file. Small text files are included inline.",
    },
    Spec {
        name: "list_favorites",
        args: "",
        about: "Blocks the user starred as important, in the order they were starred.",
    },
    Spec {
        name: "canvas_timeline",
        args: "canvas? limit?",
        about: "Recorded actions on a canvas, newest first: captures, annotations, deletions, \
            and restores.",
    },
];

pub fn call(server: &Server, name: &str, args: &Value) -> Result<Value> {
    let store = &server.store;
    match name {
        "search_blocks" => {
            let canvas = match args.get("canvas") {
                Some(_) => Some(server.canvas(args)?),
                None => server.scope.canvas,
            };
            let query = args["query"].as_str().unwrap_or_default();
            Ok(json!({"blocks": store.search(query, canvas, limit(args, 20))?}))
        }
        "list_canvases" => {
            let mut canvases = store.canvases()?;
            canvases.retain(|canvas| server.visible(canvas.id));
            Ok(json!({"canvases": canvases}))
        }
        "read_canvas" => read_canvas(server, args),
        "get_block" => get_block(server, block_id(args, "id")?),
        "list_favorites" => {
            let mut favorites = Vec::new();
            for id in store.favorites()? {
                let Some(block) = store.block(id)? else {
                    continue;
                };
                if server.visible(block.canvas) {
                    favorites.push(json!({"id": id, "canvas": block.canvas,
                        "canvas_name": block.canvas_name, "kind": block.card.content.kind(),
                        "title": title(block.card.content.label())}));
                }
            }
            Ok(json!({"blocks": favorites}))
        }
        "canvas_timeline" => {
            let canvas = server.canvas(args)?;
            let events: Vec<_> = store
                .timeline(canvas)?
                .into_iter()
                .take(limit(args, 50))
                .map(|event| {
                    let note = (event.kind == EventKind::Annotated).then_some(&event.description);
                    json!({"block": event.card, "at": event.at, "kind": event.kind,
                        "annotation": note})
                })
                .collect();
            Ok(json!({"canvas": canvas, "events": events}))
        }
        _ => bail!("Unsupported tool"),
    }
}

fn read_canvas(server: &Server, args: &Value) -> Result<Value> {
    let id = server.canvas(args)?;
    let space = server
        .store
        .load()?
        .into_iter()
        .find(|space| space.id == id)
        .context("Canvas not found")?;
    let blocks: Vec<_> = space.cards.iter().rev().take(limit(args, 50)).collect();
    let favorites = server.store.favorites()?;
    let included = |id: &Uuid| blocks.iter().any(|card| card.id == *id);
    let links: Vec<_> = space
        .links
        .iter()
        .filter(|link| included(&link.source) && included(&link.target))
        .map(|link| json!({"from": link.source, "to": link.target, "label": link.label}))
        .collect();
    Ok(json!({
        "id": space.id,
        "name": space.name,
        "total_blocks": space.cards.len(),
        "blocks": blocks
            .iter()
            .map(|card| summary(card, favorites.contains(&card.id)))
            .collect::<Vec<_>>(),
        "links": links,
    }))
}

fn get_block(server: &Server, id: Uuid) -> Result<Value> {
    let block = server
        .store
        .block(id)?
        .filter(|block| server.visible(block.canvas))
        .context("Block not found")?;
    let card = &block.card;
    let content = match &card.content {
        Content::Text { text } => json!({"text": text}),
        Content::Link { url } => json!({"url": url}),
        Content::File {
            name,
            mime,
            bytes,
            key,
            ..
        } => {
            let textual = mime.starts_with("text/")
                || ["application/json", "application/xml", "application/toml"]
                    .contains(&mime.as_str());
            let access = server.scope.attachments;
            let mut metadata = json!({"file_name": name, "mime": mime, "bytes": bytes});
            if access == Attachments::Full {
                metadata["path"] = json!(server.store.path(key)?);
                metadata["text"] = Value::Null;
            }
            if access != Attachments::Metadata && textual && *bytes <= MAX_INLINE_FILE {
                let path = server.store.path(key)?;
                metadata["text"] = json!(std::fs::read_to_string(&path).ok());
            }
            metadata
        }
    };
    Ok(json!({
        "id": card.id,
        "kind": card.content.kind(),
        "canvas": block.canvas,
        "canvas_name": block.canvas_name,
        "captured_at": card.captured_at,
        "favorite": server.store.favorites()?.contains(&card.id),
        "content": content,
        "annotations": card.annotations.iter().map(|note| &note.body).collect::<Vec<_>>(),
        "links": block.links,
    }))
}

fn summary(card: &Card, favorite: bool) -> Value {
    let text = match &card.content {
        Content::File { name, mime, .. } => format!("{name} ({mime})"),
        content => content.label().chars().take(MAX_TEXT_CHARS).collect(),
    };
    json!({
        "id": card.id,
        "kind": card.content.kind(),
        "title": title(card.content.label()),
        "text": text,
        "annotations": card.annotations.iter().map(|note| &note.body).collect::<Vec<_>>(),
        "captured_at": card.captured_at,
        "favorite": favorite,
    })
}
