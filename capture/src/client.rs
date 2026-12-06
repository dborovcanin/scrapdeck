use anyhow::{Context, Result, bail, ensure};
use serde::{Deserialize, Serialize};
use std::{
    fs,
    io::{BufRead, BufReader, Read as _, Write},
    os::unix::{
        fs::{DirBuilderExt, MetadataExt},
        net::UnixStream,
    },
    path::PathBuf,
    time::Duration,
};

pub const VERSION: u32 = 1;
pub const PAGE_SIZE: usize = 50;
pub const MAX_TEXT_BYTES: usize = 1024 * 1024;
// JSON can use six bytes for a single control character.
const MAX_FRAME_BYTES: usize = 6 * MAX_TEXT_BYTES + 4096;

#[derive(Debug, Serialize, Deserialize)]
pub struct Request {
    pub version: u32,
    #[serde(flatten)]
    pub command: Command,
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "op", rename_all = "snake_case")]
pub enum Command {
    Status,
    List {
        #[serde(default)]
        query: String,
        before: Option<i64>,
    },
    Get {
        id: i64,
    },
    Restore {
        id: i64,
    },
    Delete {
        id: i64,
    },
    Pause,
    Resume,
    Clear,
    #[doc(hidden)]
    Ingest {
        generation: u64,
        text: String,
    },
}

#[derive(Debug, Serialize, Deserialize)]
pub struct Entry {
    pub id: i64,
    pub captured_at: i64,
    pub kind: Kind,
    pub preview: String,
}

#[derive(Clone, Copy, Debug, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Kind {
    Text,
    Link,
    File,
}

impl Kind {
    pub fn label(self) -> &'static str {
        match self {
            Self::Text => "Text",
            Self::Link => "Link",
            Self::File => "File",
        }
    }
}

#[derive(Debug, Serialize, Deserialize)]
#[serde(tag = "result", rename_all = "snake_case")]
pub enum Reply {
    Status {
        recording: bool,
        generation: u64,
    },
    Page {
        entries: Vec<Entry>,
        next_before: Option<i64>,
        recording: bool,
    },
    Text {
        text: String,
    },
    Ok,
    Error {
        message: String,
    },
}

pub fn socket_directory() -> Result<PathBuf> {
    let runtime = std::env::var_os("XDG_RUNTIME_DIR").context("XDG_RUNTIME_DIR is not set")?;
    let runtime = PathBuf::from(runtime);
    ensure!(runtime.is_absolute(), "XDG_RUNTIME_DIR must be absolute");
    let path = runtime.join("scrapdeck-capture");
    match fs::DirBuilder::new().mode(0o700).create(&path) {
        Ok(()) => {}
        Err(error) if error.kind() == std::io::ErrorKind::AlreadyExists => {}
        Err(error) => return Err(error.into()),
    }
    let metadata = fs::symlink_metadata(&path)?;
    // SAFETY: geteuid has no arguments and does not write to memory.
    let uid = unsafe { libc::geteuid() };
    ensure!(
        metadata.is_dir() && metadata.uid() == uid && metadata.mode() & 0o777 == 0o700,
        "Clipboard socket directory must be private to this user"
    );
    Ok(path)
}

pub fn request(command: Command) -> Result<Reply> {
    let address = socket_directory()?.join("history.sock");
    let mut stream = UnixStream::connect(address).context("Clipboard service unavailable")?;
    stream.set_read_timeout(Some(Duration::from_secs(5)))?;
    stream.set_write_timeout(Some(Duration::from_secs(2)))?;
    write_frame(
        &mut stream,
        &Request {
            version: VERSION,
            command,
        },
    )?;
    match read_frame(&stream)? {
        Reply::Error { message } => bail!("{message}"),
        reply => Ok(reply),
    }
}

pub fn read_frame<T: serde::de::DeserializeOwned>(stream: &UnixStream) -> Result<T> {
    let mut frame = Vec::new();
    BufReader::new(stream)
        .take((MAX_FRAME_BYTES + 1) as u64)
        .read_until(b'\n', &mut frame)?;
    ensure!(
        frame.ends_with(b"\n") && frame.len() <= MAX_FRAME_BYTES,
        "Invalid clipboard message size"
    );
    // Serde error details may contain clipboard data.
    serde_json::from_slice(&frame).map_err(|_| anyhow::anyhow!("Invalid clipboard message"))
}

pub fn write_frame(stream: &mut UnixStream, message: &impl Serialize) -> Result<()> {
    let mut frame = serde_json::to_vec(message)?;
    ensure!(
        frame.len() < MAX_FRAME_BYTES,
        "Clipboard message is too large"
    );
    frame.push(b'\n');
    stream.write_all(&frame)?;
    Ok(())
}
