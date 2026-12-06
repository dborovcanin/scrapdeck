use crate::{backend, service};
use anyhow::{Context, Result, bail, ensure};
use scrapdeck_capture::{Command, Reply, exchange, request};
use std::io::{self, Write};

pub fn run() -> Result<()> {
    if std::env::var_os("ROFI_RETV").is_some() {
        return rofi();
    }
    let mut args = std::env::args().skip(1);
    let command = match args.next().as_deref() {
        Some("serve") if args.next().is_none() => return service::serve(),
        Some("ingest") => return backend::ingest_wayland(args.next().as_deref() == Some("png")),
        Some("rofi") => return rofi(),
        Some("status") => Command::Status,
        Some("list") => Command::List {
            query: args.next().unwrap_or_default(),
            before: args.next().map(|id| id.parse()).transpose()?,
        },
        Some("get") => Command::Get {
            id: args.next().context("Missing entry ID")?.parse()?,
        },
        Some("thumbnail") => Command::Thumbnail {
            id: args.next().context("Missing entry ID")?.parse()?,
        },
        Some("restore") => Command::Restore {
            id: args.next().context("Missing entry ID")?.parse()?,
        },
        Some("delete") => Command::Delete {
            id: args.next().context("Missing entry ID")?.parse()?,
        },
        Some("pause") => Command::Pause,
        Some("resume") => Command::Resume,
        Some("clear") => Command::Clear,
        None | Some("-h" | "--help") => {
            print!(
                "Usage: scrapdeck-capture COMMAND

  serve                     Run the clipboard service in the foreground
  status                    Show service status as JSON
  list [QUERY] [BEFORE_ID]  List or search history as JSON
  get ID                    Write the original UTF-8 or PNG bytes to stdout
  thumbnail ID              Write an image thumbnail as PNG to stdout
  restore ID                Copy an entry back to the clipboard
  delete ID                 Remove an entry
  pause                     Pause recording
  resume                    Resume recording
  clear                     Remove all history
"
            );
            return Ok(());
        }
        _ => bail!("Unknown command. Run scrapdeck-capture --help"),
    };
    ensure!(args.next().is_none(), "Unexpected extra arguments");
    let (reply, bytes) = exchange(command, &[])?;
    match reply {
        Reply::Png { .. } => io::stdout().write_all(&bytes)?,
        Reply::Text { text } => io::stdout().write_all(text.as_bytes())?,
        Reply::Ok => {}
        reply => println!("{}", serde_json::to_string(&reply)?),
    }
    Ok(())
}

fn rofi() -> Result<()> {
    let mut output = io::stdout().lock();
    match std::env::var("ROFI_RETV").as_deref() {
        Ok("1") => {
            let id = std::env::var("ROFI_INFO")?.parse()?;
            request(Command::Restore { id })?;
        }
        Ok("0") | Err(_) => {
            output.write_all(b"\0no-custom\x1ftrue\n\0markup-rows\x1ffalse\n")?;
            let mut before = None;
            while let Reply::Page {
                entries,
                next_before,
                ..
            } = request(Command::List {
                query: String::new(),
                before,
            })? {
                for entry in entries {
                    writeln!(
                        output,
                        "{}  {}\0info\x1f{}",
                        entry.kind.label(),
                        entry.preview,
                        entry.id
                    )?;
                }
                if next_before.is_none() {
                    break;
                }
                before = next_before;
            }
        }
        _ => {}
    }
    Ok(())
}
