use crate::{
    backend::{Backend, TIMEOUT},
    history::History,
};
use anyhow::{Context, Result, ensure};
use rusqlite::Connection;
use scrapdeck_capture::{
    Command, Limits, Reply, Request, VERSION, file_paths, read_frame, read_payload,
    socket_directory, write_frame,
};
use serde::Deserialize;
use std::{
    fs::{self, OpenOptions},
    io::{BufReader, Write},
    os::unix::{
        fs::{DirBuilderExt, MetadataExt, OpenOptionsExt, PermissionsExt},
        net::{UnixListener, UnixStream},
    },
    path::{Path, PathBuf},
    time::SystemTime,
};

/// `SCRAPDECK_CAPTURE_DATA_DIR`, else `clipboard` in the configured vault, else the user data
/// directory.
fn data_directory(config: Option<&Path>) -> Result<PathBuf> {
    let vault = config.map(read_vault).transpose()?.flatten();
    let path = match (std::env::var_os("SCRAPDECK_CAPTURE_DATA_DIR"), vault) {
        (Some(path), _) => std::path::absolute(path)?,
        (None, Some(vault)) => vault.join("clipboard"),
        (None, None) => directories::BaseDirs::new()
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

pub(crate) fn serve() -> Result<()> {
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
    let config = directories::ProjectDirs::from("", "", "scrapdeck")
        .map(|dirs| dirs.config_dir().join("config.toml"));
    let database = data_directory(config.as_deref())?.join("history.sqlite");
    OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .mode(0o600)
        .open(&database)?;
    let mut history = History::open(Connection::open(database)?)?;
    let listener = UnixListener::bind(&path)?;
    fs::set_permissions(&path, fs::Permissions::from_mode(0o600))?;

    let mut settings = Settings {
        path: config,
        modified: None,
    };
    settings.refresh(&mut history);
    backend.watch()?;
    for connection in listener.incoming() {
        let mut stream = connection?;
        settings.refresh(&mut history);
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

/// Scrapdeck's `config.toml`, whose `[clipboard]` table sets the history limits.
struct Settings {
    path: Option<PathBuf>,
    /// When the file was last read; `None` before the first read.
    modified: Option<Option<SystemTime>>,
}

impl Settings {
    /// Reads the limits again when the file changed. A file that does not parse keeps the
    /// limits already in use.
    fn refresh(&mut self, history: &mut History) {
        let Some(path) = &self.path else { return };
        let modified = fs::metadata(path).and_then(|info| info.modified()).ok();
        if self.modified == Some(modified) {
            return;
        }
        self.modified = Some(modified);
        match read_limits(path) {
            Ok(limits) => history.limits = limits,
            Err(error) => eprintln!("scrapdeck-capture: {}: {error:#}", path.display()),
        }
    }
}

fn read_limits(path: &Path) -> Result<Limits> {
    #[derive(Deserialize)]
    struct File {
        #[serde(default)]
        clipboard: Limits,
    }
    match fs::read_to_string(path) {
        Ok(text) => Ok(toml::from_str::<File>(&text)?.clipboard),
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => Ok(Limits::default()),
        Err(error) => Err(error.into()),
    }
}

/// The `vault` folder from `config.toml`, which must be absolute or start with `~/`. A file that
/// does not parse is an error rather than a silent fallback, so history never splits.
fn read_vault(path: &Path) -> Result<Option<PathBuf>> {
    #[derive(Deserialize)]
    struct File {
        vault: Option<String>,
    }
    let text = match fs::read_to_string(path) {
        Ok(text) => text,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(error) => return Err(error.into()),
    };
    let Some(vault) = toml::from_str::<File>(&text)
        .with_context(|| format!("Reading vault from {}", path.display()))?
        .vault
    else {
        return Ok(None);
    };
    let expanded = match vault.strip_prefix('~') {
        Some(rest) if rest.is_empty() || rest.starts_with('/') => directories::BaseDirs::new()
            .context("Could not find the home directory for ~ in vault")?
            .home_dir()
            .join(rest.trim_start_matches('/')),
        _ => PathBuf::from(&vault),
    };
    ensure!(
        expanded.is_absolute(),
        "vault must be an absolute path or start with ~/, not {vault:?}"
    );
    Ok(Some(expanded))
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

#[cfg(test)]
mod tests {
    use super::{data_directory, read_vault};

    #[test]
    fn clipboard_history_lives_in_the_configured_vault() -> anyhow::Result<()> {
        let temp = tempfile::tempdir()?;
        let config = temp.path().join("config.toml");
        assert_eq!(read_vault(&config)?, None);
        let vault = temp.path().join("vault");
        std::fs::write(
            &config,
            format!("vault = {:?}\n[clipboard]\nmax_entries = 5", vault),
        )?;
        assert_eq!(read_vault(&config)?, Some(vault.clone()));
        if std::env::var_os("SCRAPDECK_CAPTURE_DATA_DIR").is_none() {
            assert_eq!(data_directory(Some(&config))?, vault.join("clipboard"));
        }
        std::fs::write(&config, "vault = \"relative/path\"")?;
        assert!(read_vault(&config).is_err());
        std::fs::write(&config, "vault = [")?;
        assert!(read_vault(&config).is_err());
        Ok(())
    }
}
