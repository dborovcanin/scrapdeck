//! Tools that add to the library. Hidden with `--read-only`.

use super::{Server, Spec, block_id, text};
use anyhow::{Result, bail, ensure};
use scrapdeck_core::store::BlockLink;
use serde_json::{Value, json};

pub const SPECS: &[Spec] = &[
    Spec {
        name: "add_note",
        args: "text annotation? canvas?",
        about: "Add a text or link block to a canvas, with an optional annotation \
            explaining why it matters.",
    },
    Spec {
        name: "annotate_block",
        args: "id text",
        about: "Add an annotation to a block.",
    },
    Spec {
        name: "link_blocks",
        args: "from to label?",
        about: "Link two blocks on the same canvas, optionally describing the relationship. \
            Linking again replaces the label.",
    },
    Spec {
        name: "favorite_block",
        args: "id favorite?",
        about: "Star a block so the user finds it in Favorites. Pass favorite false to unstar.",
    },
    Spec {
        name: "create_canvas",
        args: "name",
        about: "Create a canvas.",
    },
];

pub fn call(server: &Server, name: &str, args: &Value) -> Result<Value> {
    let store = &server.store;
    let result = match name {
        "add_note" => {
            let canvas = server.canvas(args)?;
            let annotation = args["annotation"].as_str().map(str::to_owned);
            let card = store.add_text(canvas, text(args, "text")?, annotation)?;
            json!({"block": card.id, "canvas": canvas})
        }
        "annotate_block" => {
            let id = block_id(args, "id")?;
            let canvas = server.block_canvas(id)?;
            let annotation = store.save_annotation(canvas, id, None, text(args, "text")?)?;
            json!({"block": id, "annotation": annotation.id})
        }
        "link_blocks" => {
            let source = block_id(args, "from")?;
            let target = block_id(args, "to")?;
            let canvas = server.block_canvas(source)?;
            let label = args["label"].as_str().unwrap_or_default().trim().to_owned();
            store.save_link(
                canvas,
                &BlockLink {
                    source,
                    target,
                    label,
                },
            )?;
            json!({"from": source, "to": target, "canvas": canvas})
        }
        "favorite_block" => {
            let id = block_id(args, "id")?;
            server.block_canvas(id)?;
            let favorite = args["favorite"].as_bool().unwrap_or(true);
            store.set_favorite(id, favorite)?;
            json!({"block": id, "favorite": favorite})
        }
        "create_canvas" => {
            let name = text(args, "name")?.trim().to_owned();
            ensure!(
                (1..=80).contains(&name.chars().count()),
                "Use a canvas name of 1 to 80 characters."
            );
            json!({"canvas": store.create(name)?.id})
        }
        _ => bail!("Unsupported tool"),
    };
    server.changed();
    Ok(result)
}
