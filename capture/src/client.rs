use crate::{Command, MAX_IMAGE_BYTES, MAX_TEXT_BYTES, Reply, Request, VERSION};
use anyhow::{Context, Result, bail, ensure};
use serde::Serialize;
use std::{
    fs,
    io::{BufRead, BufReader, Read, Write},
    os::unix::{
        fs::{DirBuilderExt, MetadataExt},
        net::UnixStream,
    },
    path::PathBuf,
    time::Duration,
};

// JSON can use six bytes for a single control character.
const MAX_FRAME_BYTES: usize = 6 * MAX_TEXT_BYTES + 4096;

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
    let (reply, _) = exchange(command, &[])?;
    Ok(reply)
}

/// Binary image bytes follow the JSON header on the same connection.
pub fn exchange(command: Command, payload: &[u8]) -> Result<(Reply, Vec<u8>)> {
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
    stream.write_all(payload)?;
    let mut reader = BufReader::new(stream);
    let reply: Reply = read_frame(&mut reader)?;
    let bytes = match &reply {
        Reply::Error { message } => bail!("{message}"),
        Reply::Png { bytes } => read_payload(&mut reader, *bytes)?,
        _ => Vec::new(),
    };
    Ok((reply, bytes))
}

pub fn read_payload(reader: &mut impl Read, length: usize) -> Result<Vec<u8>> {
    ensure!(
        length > 0 && length <= MAX_IMAGE_BYTES,
        "Invalid clipboard image size"
    );
    let mut payload = vec![0; length];
    reader.read_exact(&mut payload)?;
    Ok(payload)
}

pub fn read_frame<T: serde::de::DeserializeOwned>(reader: &mut impl BufRead) -> Result<T> {
    let mut frame = Vec::new();
    reader
        .take((MAX_FRAME_BYTES + 1) as u64)
        .read_until(b'\n', &mut frame)?;
    ensure!(
        frame.ends_with(b"\n") && frame.len() <= MAX_FRAME_BYTES,
        "Invalid clipboard message size"
    );
    // Serde error details may contain clipboard data.
    serde_json::from_slice(&frame).map_err(|_| anyhow::anyhow!("Invalid clipboard message"))
}

pub fn write_frame(writer: &mut impl Write, message: &impl Serialize) -> Result<()> {
    let mut frame = serde_json::to_vec(message)?;
    ensure!(
        frame.len() < MAX_FRAME_BYTES,
        "Clipboard message is too large"
    );
    frame.push(b'\n');
    writer.write_all(&frame)?;
    Ok(())
}
