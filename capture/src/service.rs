use anyhow::{Context, Result, bail, ensure};
use rusqlite::{Connection, OptionalExtension, params};
use scrapdeck_capture::{
    Command, Entry, Kind, MAX_TEXT_BYTES, PAGE_SIZE, Reply, Request, VERSION, file_paths,
    read_frame, request, socket_directory, write_frame,
};
use std::{
    fs::{self, File, OpenOptions},
    io::{self, Read, Seek, Write},
    os::{
        fd::{AsFd, AsRawFd},
        unix::{
            fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt},
            net::UnixListener,
            process::CommandExt,
        },
    },
    path::PathBuf,
    process::{Command as Process, Stdio},
    time::{Duration, Instant},
};

const MAX_ENTRIES: i64 = 1000;
const MAX_HISTORY_BYTES: i64 = 32 * 1024 * 1024;
const PREVIEW_CHARS: usize = 180;
const TIMEOUT: Duration = Duration::from_secs(2);

struct History {
    db: Connection,
    recording: bool,
    generation: u64,
}

impl History {
    fn open(db: Connection) -> Result<Self> {
        db.execute_batch(
            "PRAGMA secure_delete = ON;
             CREATE TABLE IF NOT EXISTS history (
                 id INTEGER PRIMARY KEY AUTOINCREMENT,
                 captured_at INTEGER NOT NULL DEFAULT (unixepoch()),
                 text TEXT NOT NULL,
                 folded TEXT NOT NULL,
                 bytes INTEGER NOT NULL,
                 kind INTEGER NOT NULL,
                 file_label TEXT
             );
             CREATE TABLE IF NOT EXISTS settings (
                 id INTEGER PRIMARY KEY CHECK(id = 1), recording INTEGER NOT NULL
             );
             INSERT OR IGNORE INTO settings VALUES (1, 1);",
        )?;
        let (recording, generation): (bool, i64) =
            db.query_row("SELECT recording, random() FROM settings", [], |row| {
                Ok((row.get(0)?, row.get(1)?))
            })?;
        Ok(Self {
            db,
            recording,
            generation: generation as u64,
        })
    }

    fn status(&self) -> Reply {
        Reply::Status {
            recording: self.recording,
            generation: self.generation,
        }
    }

    fn list(&self, query: &str, before: Option<i64>) -> Result<Reply> {
        ensure!(query.len() <= 4096, "Search query is too long");
        let mut query_rows = self.db.prepare_cached(
            "SELECT id, captured_at, substr(coalesce(file_label, text), 1, ?3), kind
             FROM history WHERE (?1 IS NULL OR id < ?1)
               AND (?2 = '' OR instr(folded, ?2) > 0)
             ORDER BY id DESC LIMIT ?4",
        )?;
        let entries = query_rows.query_map(
            params![
                before,
                query.trim().to_lowercase(),
                (PREVIEW_CHARS + 1) as i64,
                (PAGE_SIZE + 1) as i64
            ],
            |row| {
                let text: String = row.get(2)?;
                let kind = match row.get::<_, i64>(3)? {
                    1 => Kind::Link,
                    2 => Kind::File,
                    _ => Kind::Text,
                };
                let mut preview: String = text
                    .chars()
                    .take(PREVIEW_CHARS)
                    .map(|ch| if ch.is_control() { ' ' } else { ch })
                    .collect();
                if text.chars().nth(PREVIEW_CHARS).is_some() {
                    preview.push('…');
                }
                Ok(Entry {
                    id: row.get(0)?,
                    captured_at: row.get(1)?,
                    kind,
                    preview,
                })
            },
        )?;
        let mut entries = entries.collect::<rusqlite::Result<Vec<_>>>()?;
        let next_before = if entries.len() > PAGE_SIZE {
            entries.pop();
            entries.last().map(|entry| entry.id)
        } else {
            None
        };
        Ok(Reply::Page {
            entries,
            next_before,
            recording: self.recording,
        })
    }

    fn fetch(&self, id: i64) -> Result<String> {
        self.db
            .query_row("SELECT text FROM history WHERE id = ?1", [id], |row| {
                row.get(0)
            })
            .optional()?
            .context("Clipboard entry no longer exists")
    }

    fn ingest(&mut self, generation: u64, text: &str) -> Result<()> {
        if !self.recording
            || generation != self.generation
            || text.trim().is_empty()
            || text.contains('\0')
            || text.len() > MAX_TEXT_BYTES
        {
            return Ok(());
        }
        let transaction = self.db.transaction()?;
        let latest: Option<String> = transaction
            .query_row(
                "SELECT text FROM history ORDER BY id DESC LIMIT 1",
                [],
                |row| row.get(0),
            )
            .optional()?;
        if latest.as_deref() != Some(text) {
            let mut folded = text.to_lowercase();
            let mut file_label = None;
            let kind = if let Some(paths) = file_paths(text) {
                let name = paths[0].file_name().unwrap_or(paths[0].as_os_str());
                let mut label: String = name
                    .to_string_lossy()
                    .chars()
                    .take(PREVIEW_CHARS + 1)
                    .collect();
                if paths.len() > 1 {
                    label.push_str(&format!(" +{} more", paths.len() - 1));
                }
                for path in paths {
                    folded.push('\n');
                    folded.push_str(&path.to_string_lossy().to_lowercase());
                }
                file_label = Some(label);
                2
            } else if ["https://", "http://"]
                .iter()
                .any(|scheme| text.starts_with(scheme))
                && !text.contains(char::is_whitespace)
            {
                1
            } else {
                0
            };
            transaction.execute(
                "INSERT INTO history(text, folded, bytes, kind, file_label) VALUES (?1, ?2, ?3, ?4, ?5)",
                params![text, folded, (text.len() + folded.len()) as i64, kind, file_label],
            )?;
            transaction.execute(
                "DELETE FROM history WHERE id IN (
                    SELECT id FROM (
                        SELECT id, row_number() OVER newest AS position, sum(bytes) OVER newest AS total
                        FROM history WINDOW newest AS (ORDER BY id DESC)
                    ) WHERE position > ?1 OR total > ?2
                )",
                params![MAX_ENTRIES, MAX_HISTORY_BYTES],
            )?;
        }
        transaction.commit()?;
        Ok(())
    }

    fn handle(&mut self, message: Request) -> Result<Reply> {
        ensure!(
            message.version == VERSION,
            "Unsupported clipboard API version"
        );
        match message.command {
            Command::Status => return Ok(self.status()),
            Command::List { query, before } => return self.list(&query, before),
            Command::Get { id } => {
                return Ok(Reply::Text {
                    text: self.fetch(id)?,
                });
            }
            Command::Restore { id } => restore(&self.fetch(id)?)?,
            Command::Delete { id } => {
                let removed = self.db.execute("DELETE FROM history WHERE id = ?1", [id])?;
                ensure!(removed > 0, "Clipboard entry no longer exists");
                self.generation = self.generation.wrapping_add(1);
            }
            Command::Pause | Command::Resume => {
                let recording = matches!(message.command, Command::Resume);
                self.db
                    .execute("UPDATE settings SET recording = ?1", [recording])?;
                self.recording = recording;
                self.generation = self.generation.wrapping_add(1);
                return Ok(self.status());
            }
            Command::Clear => {
                self.db.execute("DELETE FROM history", [])?;
                self.generation = self.generation.wrapping_add(1);
            }
            Command::Ingest { generation, text } => self.ingest(generation, &text)?,
        }
        Ok(Reply::Ok)
    }
}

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
    ensure!(
        std::env::var_os("WAYLAND_DISPLAY").is_some(),
        "Start capture from a Wayland session"
    );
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

    let parent = std::process::id();
    let mut watcher = Process::new("wl-paste");
    watcher
        .args(["--no-newline", "--type", "text", "--watch"])
        .arg(std::env::current_exe()?)
        .arg("ingest")
        .stdin(Stdio::null())
        .stdout(Stdio::null());
    // SAFETY: this child hook only makes async-signal-safe system calls before exec.
    unsafe {
        watcher.pre_exec(move || {
            if libc::prctl(libc::PR_SET_PDEATHSIG, libc::SIGTERM) < 0 {
                return Err(io::Error::last_os_error());
            }
            if libc::getppid() as u32 != parent {
                return Err(io::Error::from_raw_os_error(libc::ESRCH));
            }
            Ok(())
        });
    }
    let mut watcher = watcher
        .spawn()
        .context("Starting wl-paste. Install wl-clipboard")?;
    std::thread::spawn(move || {
        let result = watcher.wait();
        eprintln!("Scrapdeck capture: clipboard watcher stopped ({result:?})");
        std::process::exit(1);
    });

    for connection in listener.incoming() {
        let mut stream = connection?;
        stream.set_read_timeout(Some(TIMEOUT))?;
        stream.set_write_timeout(Some(TIMEOUT))?;
        let reply = match read_frame(&stream).and_then(|message| history.handle(message)) {
            Ok(reply) => reply,
            Err(error) => Reply::Error {
                message: error.to_string(),
            },
        };
        let _ = write_frame(&mut stream, &reply);
    }
    Ok(())
}

fn restore(text: &str) -> Result<()> {
    let mut input = tempfile::tempfile()?;
    input.write_all(text.as_bytes())?;
    input.rewind()?;
    let mime = if file_paths(text).is_some() && !std::path::Path::new(text).is_absolute() {
        "text/uri-list"
    } else {
        "text/plain;charset=utf-8"
    };
    let mut child = Process::new("wl-copy")
        .args(["--type", mime, "--sensitive"])
        .stdin(input)
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .spawn()
        .context("Starting wl-copy")?;
    // wl-copy forks its selection owner before its initial process exits.
    let deadline = Instant::now() + TIMEOUT;
    loop {
        if let Some(status) = child.try_wait()? {
            ensure!(status.success(), "Could not restore the Wayland clipboard");
            return Ok(());
        }
        if Instant::now() >= deadline {
            let _ = child.kill();
            let _ = child.wait();
            bail!("Timed out restoring the Wayland clipboard");
        }
        std::thread::sleep(Duration::from_millis(10));
    }
}

fn ingest_selection() -> Result<()> {
    if std::env::var("CLIPBOARD_STATE").as_deref() != Ok("data") {
        return Ok(());
    }
    // A stalled clipboard owner can hold a pipe open. Bound concurrent reads.
    let directory = socket_directory()?;
    let mut slot = None;
    for index in 0..4 {
        let file = OpenOptions::new()
            .create(true)
            .truncate(false)
            .write(true)
            .mode(0o600)
            .open(directory.join(format!("read-{index}.lock")))?;
        match file.try_lock() {
            Ok(()) => {
                slot = Some(file);
                break;
            }
            Err(fs::TryLockError::WouldBlock) => {}
            Err(error) => return Err(error.into()),
        }
    }
    let Some(_slot) = slot else {
        return Ok(());
    };
    let Reply::Status {
        recording: true,
        generation,
    } = request(Command::Status)?
    else {
        return Ok(());
    };
    let mut input = File::from(io::stdin().as_fd().try_clone_to_owned()?);
    let deadline = Instant::now() + TIMEOUT;
    let mut contents = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Ok(());
        }
        let mut descriptor = libc::pollfd {
            fd: input.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: descriptor is a single initialized pollfd and remains alive for the call.
        let available = unsafe { libc::poll(&mut descriptor, 1, remaining.as_millis() as i32) };
        if available <= 0 {
            return Ok(());
        }
        let count = input.read(&mut chunk)?;
        if count == 0 {
            break;
        }
        if contents.len() + count > MAX_TEXT_BYTES {
            return Ok(());
        }
        contents.extend_from_slice(&chunk[..count]);
    }
    if let Ok(text) = String::from_utf8(contents) {
        request(Command::Ingest { generation, text })?;
    }
    Ok(())
}

pub fn run() -> Result<()> {
    if std::env::var_os("ROFI_RETV").is_some() {
        return rofi();
    }
    let mut args = std::env::args().skip(1);
    let command = match args.next().as_deref() {
        Some("serve") if args.next().is_none() => return serve(),
        Some("ingest") => return ingest_selection(),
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
    match request(command)? {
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

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn pages_full_text_search_and_keeps_ids_stable_after_clear() -> Result<()> {
        let mut history = History::open(Connection::open_in_memory()?)?;
        let epoch = history.generation;
        let text = "first line\n".repeat(PREVIEW_CHARS) + "CAFÉ";
        for index in 0..PAGE_SIZE + 2 {
            history.ingest(epoch, &format!("{text} {index}"))?;
        }
        let Reply::Page {
            entries,
            next_before,
            ..
        } = history.list("café", None)?
        else {
            bail!("Expected a history page");
        };
        assert_eq!(entries.len(), PAGE_SIZE);
        assert_eq!(entries[0].id, (PAGE_SIZE + 2) as i64);
        assert!(entries[0].preview.ends_with('…'));
        assert!(
            history
                .fetch(entries[0].id)?
                .ends_with(&format!("CAFÉ {}", PAGE_SIZE + 1))
        );
        let Reply::Page {
            entries,
            next_before,
            ..
        } = history.list("café", next_before)?
        else {
            bail!("Expected the next history page");
        };
        assert_eq!(
            entries.iter().map(|entry| entry.id).collect::<Vec<_>>(),
            [2, 1]
        );
        assert_eq!(next_before, None);
        history.handle(Request {
            version: VERSION,
            command: Command::Clear,
        })?;
        history.ingest(epoch, "stale")?;
        assert!(history.fetch(1).is_err());
        history.ingest(history.generation, "fresh")?;
        assert_eq!(history.fetch((PAGE_SIZE + 3) as i64)?, "fresh");
        Ok(())
    }

    #[test]
    fn retains_newest_entries_within_byte_budget_and_persists_pause() -> Result<()> {
        let location = tempfile::NamedTempFile::new()?;
        let mut history = History::open(Connection::open(location.path())?)?;
        for index in 0..18 {
            let text = format!("{index:02}") + &"x".repeat(MAX_TEXT_BYTES - 2);
            history.ingest(history.generation, &text)?;
        }
        let count: i64 = history
            .db
            .query_row("SELECT count(*) FROM history", [], |row| row.get(0))?;
        assert_eq!(count, MAX_HISTORY_BYTES / (2 * MAX_TEXT_BYTES as i64));
        assert!(history.fetch(2).is_err());
        assert!(history.fetch(18).is_ok());
        history.handle(Request {
            version: VERSION,
            command: Command::Pause,
        })?;
        drop(history);
        let mut reopened = History::open(Connection::open(location.path())?)?;
        reopened.ingest(reopened.generation, "recording is disabled")?;
        assert!(!reopened.recording);
        assert!(reopened.fetch(19).is_err());
        Ok(())
    }
}
