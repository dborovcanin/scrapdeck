use anyhow::{Context, Result};
use std::path::{Path, PathBuf};

/// The desktop app listens here for activation and change notices.
pub const SOCKET: &str = "scrapdeck.sock";

/// `SCRAPDECK_DATA_DIR`, or the OS application data directory.
pub fn directory() -> Result<PathBuf> {
    Ok(match std::env::var_os("SCRAPDECK_DATA_DIR") {
        Some(path) => std::path::absolute(PathBuf::from(path))?,
        None => directories::ProjectDirs::from("", "", "scrapdeck")
            .context("Could not find the application data directory")?
            .data_dir()
            .to_path_buf(),
    })
}

/// Messages a running desktop app accepts on its socket, one byte each.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub enum Signal {
    Activate,
    History,
    Reload,
}

impl Signal {
    pub fn byte(self) -> u8 {
        match self {
            Self::Activate => b'A',
            Self::History => b'H',
            Self::Reload => b'R',
        }
    }

    pub fn from_byte(byte: Option<u8>) -> Self {
        match byte {
            Some(b'H') => Self::History,
            Some(b'R') => Self::Reload,
            _ => Self::Activate,
        }
    }
}

/// Tells a running desktop app that another process changed the library.
pub fn notify_changed(root: &Path) {
    #[cfg(unix)]
    if let Ok(mut stream) = std::os::unix::net::UnixStream::connect(root.join(SOCKET)) {
        use std::io::Write as _;
        let _ = stream.write_all(&[Signal::Reload.byte()]);
    }
    #[cfg(not(unix))]
    let _ = root;
}
