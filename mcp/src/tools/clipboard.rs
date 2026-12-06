//! Clipboard history tools, backed by the scrapdeck-capture service.

use super::{Server, Spec};
use anyhow::{Context, Result, bail};
use scrapdeck_capture::{Command, Reply, exchange, file_paths, request};
use scrapdeck_core::store::{Card, Content};
use serde_json::{Value, json};
use uuid::Uuid;

pub const SPECS: &[Spec] = &[
    Spec {
        name: "clipboard_history",
        args: "query? before?",
        about: "Search recent clipboard history, newest first. Pass next_before from a page \
            as before to continue.",
    },
    Spec {
        name: "clipboard_entry",
        args: "entry",
        about: "Full text of a clipboard history entry. Images report their size; save them \
            to a canvas to keep them.",
    },
    Spec {
        name: "save_clipboard_entry",
        args: "entry canvas?",
        about: "Save a clipboard history entry to a canvas as a block. Images and local file \
            paths become attachments.",
    },
];

pub fn call(server: &Server, name: &str, args: &Value) -> Result<Value> {
    let entry = || args["entry"].as_i64().context("Pass a clipboard entry ID");
    match name {
        "clipboard_history" => {
            let query = args["query"].as_str().unwrap_or_default().to_owned();
            let before = args["before"].as_i64();
            Ok(serde_json::to_value(request(Command::List {
                query,
                before,
            })?)?)
        }
        "clipboard_entry" => match exchange(Command::Get { id: entry()? }, &[])? {
            (Reply::Text { text }, _) => Ok(json!({"kind": "text", "text": text})),
            (Reply::Png { bytes }, _) => Ok(json!({"kind": "image", "bytes": bytes})),
            _ => bail!("Unexpected reply from the clipboard service"),
        },
        "save_clipboard_entry" => {
            let canvas = server.canvas(args)?;
            let store = &server.store;
            let id = Uuid::new_v4();
            let content = match exchange(Command::Get { id: entry()? }, &[])? {
                (Reply::Text { text }, _) => match file_paths(&text) {
                    Some(paths) if paths.len() == 1 && paths[0].is_file() => {
                        store.copy_file(id, &paths[0])?
                    }
                    _ => Content::text(text),
                },
                (Reply::Png { .. }, bytes) => store.import(
                    id,
                    "Clipboard.png".into(),
                    "image/png".into(),
                    &mut bytes.as_slice(),
                )?,
                _ => bail!("Unexpected reply from the clipboard service"),
            };
            let (x, y) = store.append_position(canvas)?;
            let card = Card {
                id,
                captured_at: std::time::SystemTime::now().into(),
                content,
                annotations: Vec::new(),
                x,
                y,
            };
            store.save(canvas, &card)?;
            server.changed();
            Ok(json!({"block": id, "canvas": canvas}))
        }
        _ => bail!("Unsupported tool"),
    }
}
