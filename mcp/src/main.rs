//! Model Context Protocol server over stdio for Scrapdeck canvases and clipboard history.

mod tools;

use anyhow::{Context, Result, bail};
use scrapdeck_core::{library, store::Store};
use serde_json::{Value, json};
use std::io::{self, BufRead, Read, Write};
use tools::{Scope, Server};

const PROTOCOL_VERSIONS: [&str; 4] = ["2025-11-25", "2025-06-18", "2025-03-26", "2024-11-05"];
const MAX_LINE_BYTES: usize = 4 * 1024 * 1024;

const USAGE: &str =
    "Usage: scrapdeck-mcp [--read-only] [--canvas ID] [--no-clipboard] [--library DIR]

Serves Scrapdeck to MCP clients over stdio. For example:
  claude mcp add scrapdeck -- scrapdeck-mcp
  codex mcp add scrapdeck -- scrapdeck-mcp

  --read-only     Hide tools that change the library
  --canvas ID     Limit every tool to one canvas
  --no-clipboard  Hide clipboard history tools
  --attachments MODE  Use metadata, excerpts, or full (default)
  --library DIR   Use this library instead of SCRAPDECK_DATA_DIR, the vault, or the default
";

fn main() {
    if let Err(error) = run() {
        eprintln!("Scrapdeck MCP: {error:#}");
        std::process::exit(1);
    }
}

fn run() -> Result<()> {
    let mut scope = Scope::default();
    let mut root = None;
    let mut args = std::env::args().skip(1);
    while let Some(arg) = args.next() {
        match arg.as_str() {
            "--read-only" => scope.read_only = true,
            "--no-clipboard" => scope.clipboard = false,
            "--attachments" => {
                scope.attachments = match args.next().as_deref() {
                    Some("metadata") => tools::Attachments::Metadata,
                    Some("excerpts") => tools::Attachments::Excerpts,
                    Some("full") => tools::Attachments::Full,
                    _ => bail!("--attachments expects metadata, excerpts, or full"),
                };
            }
            "--canvas" => {
                let id = args.next().context("--canvas needs a canvas ID")?;
                scope.canvas = Some(id.parse().context("Invalid canvas ID")?);
            }
            "--library" => {
                let path = args.next().context("--library needs a directory")?;
                root = Some(std::path::absolute(path)?);
            }
            "-h" | "--help" => {
                print!("{USAGE}");
                return Ok(());
            }
            _ => bail!("Unknown argument {arg}. Run scrapdeck-mcp --help"),
        }
    }
    let root = match root {
        Some(root) => root,
        None => library::directory()?,
    };
    let server = Server::new(Store::open(root)?, scope);
    let stdin = io::stdin().lock();
    let mut stdout = io::stdout().lock();
    serve(&server, stdin, &mut stdout)
}

fn serve(server: &Server, mut input: impl BufRead, output: &mut impl Write) -> Result<()> {
    let mut line = Vec::new();
    loop {
        line.clear();
        let read =
            Read::take(input.by_ref(), MAX_LINE_BYTES as u64 + 1).read_until(b'\n', &mut line)?;
        if read == 0 {
            return Ok(());
        }
        let reply = if line.len() > MAX_LINE_BYTES {
            // The rest of an oversized line cannot be parsed as a message.
            input.skip_until(b'\n')?;
            Some(error(Value::Null, -32600, "Message is too large"))
        } else if line.iter().all(u8::is_ascii_whitespace) {
            None
        } else {
            match serde_json::from_slice::<Value>(&line) {
                Ok(message) => respond(server, message),
                Err(_) => Some(error(Value::Null, -32700, "Parse error")),
            }
        };
        if let Some(reply) = reply {
            serde_json::to_writer(&mut *output, &reply)?;
            output.write_all(b"\n")?;
            output.flush()?;
        }
    }
}

/// Answers one JSON-RPC message. Notifications get no reply.
fn respond(server: &Server, message: Value) -> Option<Value> {
    let id = message.get("id").cloned()?;
    let params = message.get("params").cloned().unwrap_or(Value::Null);
    let result = match message["method"].as_str().unwrap_or_default() {
        "initialize" => {
            let requested = params["protocolVersion"].as_str().unwrap_or_default();
            let version = PROTOCOL_VERSIONS
                .into_iter()
                .find(|version| *version == requested)
                .unwrap_or(PROTOCOL_VERSIONS[0]);
            json!({
                "protocolVersion": version,
                "capabilities": {"tools": {"listChanged": false}},
                "serverInfo": {"name": "scrapdeck", "version": env!("CARGO_PKG_VERSION")},
                "instructions": tools::INSTRUCTIONS,
            })
        }
        "ping" => json!({}),
        "tools/list" => json!({"tools": server.list()}),
        "tools/call" => {
            let name = params["name"].as_str().unwrap_or_default();
            let arguments = params.get("arguments").cloned().unwrap_or(json!({}));
            match server.call(name, &arguments) {
                Some(Ok(value)) => json!({
                    "content": [{"type": "text", "text": value.to_string()}],
                    "structuredContent": value,
                    "isError": false,
                }),
                Some(Err(failure)) => json!({
                    "content": [{"type": "text", "text": format!("{failure:#}")}],
                    "isError": true,
                }),
                None => return Some(error(id, -32602, &format!("Unknown tool {name}"))),
            }
        }
        method => return Some(error(id, -32601, &format!("Unknown method {method}"))),
    };
    Some(json!({"jsonrpc": "2.0", "id": id, "result": result}))
}

fn error(id: Value, code: i64, message: &str) -> Value {
    json!({"jsonrpc": "2.0", "id": id, "error": {"code": code, "message": message}})
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn restricts_scoped_attachment_reads_and_edits() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let store = Store::open(temp.path().into())?;
        let canvas = store.create("Inbox".into())?.id;
        let id = uuid::Uuid::new_v4();
        let file = store.import(
            id,
            "source.txt".into(),
            "text/plain".into(),
            &mut &b"private text"[..],
        )?;
        store.append(canvas, id, std::time::SystemTime::now().into(), file, None)?;

        for (attachments, text) in [
            (tools::Attachments::Metadata, None),
            (tools::Attachments::Excerpts, Some("private text")),
        ] {
            let server = Server::new(
                store.clone(),
                Scope {
                    canvas: Some(canvas),
                    clipboard: false,
                    read_only: true,
                    attachments,
                },
            );
            let block = server.call("get_block", &json!({"id": id})).unwrap()?;
            assert_eq!(block["content"]["file_name"], "source.txt");
            assert_eq!(block["content"]["text"].as_str(), text);
            assert!(block["content"].get("path").is_none());
            assert!(
                server
                    .call("annotate_block", &json!({"id": id, "text": "new note"}))
                    .is_none()
            );
        }
        Ok(())
    }

    #[test]
    fn speaks_json_rpc_over_lines() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let store = Store::open(temp.path().into())?;
        let canvas = store.create("Inbox".into())?;
        let server = Server::new(store, Scope::default());
        let input = [
            json!({"jsonrpc": "2.0", "id": 1, "method": "initialize",
                "params": {"protocolVersion": "2025-06-18"}}),
            json!({"jsonrpc": "2.0", "method": "notifications/initialized"}),
            json!({"jsonrpc": "2.0", "id": 2, "method": "tools/call", "params": {
                "name": "add_note", "arguments": {"text": "Ship the MCP server", "canvas": "inbox"}}}),
            json!({"jsonrpc": "2.0", "id": 3, "method": "tools/call", "params": {
                "name": "search_blocks", "arguments": {"query": "mcp"}}}),
            json!({"jsonrpc": "2.0", "id": 4, "method": "nope"}),
        ]
        .map(|message| message.to_string() + "\n")
        .concat()
            + "not json\n";
        let mut output = Vec::new();
        serve(&server, input.as_bytes(), &mut output)?;
        let replies: Vec<Value> = output
            .split(|byte| *byte == b'\n')
            .filter(|line| !line.is_empty())
            .map(serde_json::from_slice)
            .collect::<Result<_, _>>()?;
        assert_eq!(replies.len(), 5);
        assert_eq!(replies[0]["result"]["protocolVersion"], "2025-06-18");
        assert_eq!(replies[1]["result"]["isError"], false);
        let hits = &replies[2]["result"]["structuredContent"]["blocks"];
        assert_eq!(hits[0]["canvas"], canvas.id.to_string());
        assert!(hits[0]["id"].is_string());
        assert_eq!(replies[3]["error"]["code"], -32601);
        assert_eq!(replies[4]["error"]["code"], -32700);
        Ok(())
    }

    #[test]
    fn stars_blocks_and_lists_favorites() -> Result<()> {
        let temp = tempfile::tempdir()?;
        let store = Store::open(temp.path().into())?;
        let canvas = store.create("Inbox".into())?;
        let block = store.add_text(canvas.id, "Door code 4417\nfor the flat".into(), None)?;
        let server = Server::new(store, Scope::default());
        let call = |name: &str, args: Value| server.call(name, &args).unwrap();
        call("favorite_block", json!({"id": block.id}))?;
        let favorites = call("list_favorites", json!({}))?;
        assert_eq!(favorites["blocks"][0]["id"], block.id.to_string());
        assert_eq!(favorites["blocks"][0]["title"], "Door code 4417");
        assert_eq!(
            call("get_block", json!({"id": block.id}))?["favorite"],
            true
        );
        call("favorite_block", json!({"id": block.id, "favorite": false}))?;
        assert_eq!(call("list_favorites", json!({}))?["blocks"], json!([]));
        let read_only = Scope {
            read_only: true,
            ..Scope::default()
        };
        let server = Server::new(Store::open(temp.path().into())?, read_only);
        assert!(
            server
                .call("favorite_block", &json!({"id": block.id}))
                .is_none()
        );
        assert!(server.call("list_favorites", &json!({})).is_some());
        Ok(())
    }
}
