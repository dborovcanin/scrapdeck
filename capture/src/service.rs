use crate::{
    backend::{self, Backend, TIMEOUT},
    history::History,
};
use anyhow::{Context, Result, bail, ensure};
use rusqlite::Connection;
use scrapdeck_capture::{
    Command, Reply, Request, VERSION, exchange, file_paths, read_frame, read_payload, request,
    socket_directory, write_frame,
};
use std::{
    fs::{self, OpenOptions},
    io::{self, BufReader, Write},
    os::unix::{
        fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt},
        net::{UnixListener, UnixStream},
    },
    path::PathBuf,
};

fn data_directory() -> Result<PathBuf> {
    let path = match std::env::var_os("SCRAPDECK_CAPTURE_DATA_DIR") {
        Some(path) => std::path::absolute(path)?,
        None => directories::BaseDirs::new()
            .context("Could not find the user data directory")?
            .data_local_dir()
            .join("scrapdeck-capture"),
    };
    fs::DirBuilder::new()
        .recursive(true)
        .mode(0o700)
        .create(&path)?;
    let info = fs::symlink_metadata(&path)?;
    // SAFETY: geteuid has no arguments and does not write to memory.
    let uid = unsafe { libc::geteuid() };
    ensure!(
        info.is_dir() && info.uid() == uid && info.mode() & 0o777 == 0o700,
        "Clipboard history directory must be private to this user"
    );
    Ok(path)
}

fn serve() -> Result<()> {
    let backend = Backend::session()?;
    let runtime = socket_directory()?;
    let lock = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .mode(0o600)
        .open(runtime.join("service.lock"))?;
    lock.try_lock()
        .context("Clipboard service already running")?;
    let path = runtime.join("history.sock");
    if path.exists() {
        fs::remove_file(&path)?;
    }
    let database = data_directory()?.join("history.sqlite");
    OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .mode(0o600)
        .open(&database)?;
    let mut history = History::open(Connection::open(database)?)?;
    let listener = UnixListener::bind(&path)?;
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;

    backend.watch()?;
    for connection in listener.incoming() {
        let mut stream = connection?;
        stream.set_read_timeout(Some(TIMEOUT))?;
        stream.set_write_timeout(Some(TIMEOUT))?;
        let (reply, bytes) = match serve_connection(&mut stream, &mut history, backend) {
            Ok(response) => response,
            Err(error) => (
                Reply::Error {
                    message: error.to_string(),
                },
                Vec::new(),
            ),
        };
        if write_frame(&mut stream, &reply).is_ok() && !bytes.is_empty() {
            let _ = stream.write_all(&bytes);
        }
    }
    Ok(())
}

fn serve_connection(
    stream: &mut UnixStream,
    history: &mut History,
    backend: Backend,
) -> Result<(Reply, Vec<u8>)> {
    let mut reader = BufReader::new(stream);
    let message: Request = read_frame(&mut reader)?;
    ensure!(
        message.version == VERSION,
        "Unsupported clipboard API version"
    );
    let bytes = match message.command {
        Command::Restore { id } => {
            let (mime, bytes) = if let Some(bytes) = history.image_bytes(id, false)? {
                ("image/png", bytes)
            } else {
                let text = history.fetch(id)?;
                let mime =
                    if file_paths(&text).is_some() && !std::path::Path::new(&text).is_absolute() {
                        "text/uri-list"
                    } else {
                        "text/plain;charset=utf-8"
                    };
                (mime, text.into_bytes())
            };
            backend.restore(mime, &bytes)?;
            if backend == Backend::X11 {
                history.remember_restore(&bytes, TIMEOUT);
            }
            return Ok((Reply::Ok, Vec::new()));
        }
        Command::IngestPng { generation, bytes } => {
            if history.accepts(generation) {
                let png = read_payload(&mut reader, bytes)?;
                history.ingest_png(generation, &png)?;
            }
            return Ok((Reply::Ok, Vec::new()));
        }
        Command::Thumbnail { id } => history
            .image_bytes(id, true)?
            .context("Image preview is unavailable")?,
        Command::Get { id } => {
            if let Some(png) = history.image_bytes(id, false)? {
                png
            } else {
                return Ok((history.handle(message)?, Vec::new()));
            }
        }
        _ => return Ok((history.handle(message)?, Vec::new())),
    };
    Ok((Reply::Png { bytes: bytes.len() }, bytes))
}

pub fn run() -> Result<()> {
    if std::env::var_os("ROFI_RETV").is_some() {
        return rofi();
    }
    let mut args = std::env::args().skip(1);
    let command = match args.next().as_deref() {
        Some("serve") if args.next().is_none() => return serve(),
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
            println!(
                "Usage: scrapdeck-capture <serve|status|list [QUERY] [BEFORE_ID]|get ID|restore ID|delete ID|pause|resume|clear>"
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
