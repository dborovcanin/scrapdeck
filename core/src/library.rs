use anyhow::{Context, Result};
use std::path::{Path, PathBuf};

/// Where the desktop app listens for activation and change notices.
///
/// Usually `scrapdeck.sock` in the library. Unix socket paths are limited to about 100 bytes, so
/// a library with a long path gets a socket in the runtime directory named after its path.
pub fn socket(root: &Path) -> PathBuf {
    const LIMIT: usize = 100;
    let path = root.join("scrapdeck.sock");
    if path.as_os_str().len() < LIMIT {
        return path;
    }
    // FNV-1a: stable across builds, so the app and other tools agree on the name.
    let hash = root
        .as_os_str()
        .as_encoded_bytes()
        .iter()
        .fold(0xcbf2_9ce4_8422_2325_u64, |hash, byte| {
            (hash ^ u64::from(*byte)).wrapping_mul(0x0100_0000_01b3)
        });
    let directory =
        std::env::var_os("XDG_RUNTIME_DIR").map_or_else(std::env::temp_dir, PathBuf::from);
    directory.join(format!("scrapdeck-{hash:016x}.sock"))
}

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
    /// Toggle the clipboard picker.
    Pick,
}

impl Signal {
    pub fn byte(self) -> u8 {
        match self {
            Self::Activate => b'A',
            Self::History => b'H',
            Self::Reload => b'R',
            Self::Pick => b'P',
        }
    }

    pub fn from_byte(byte: Option<u8>) -> Self {
        match byte {
            Some(b'H') => Self::History,
            Some(b'R') => Self::Reload,
            Some(b'P') => Self::Pick,
            _ => Self::Activate,
        }
    }
}

/// Tells a running desktop app that another process changed the library.
pub fn notify_changed(root: &Path) {
    #[cfg(unix)]
    if let Ok(mut stream) = std::os::unix::net::UnixStream::connect(socket(root)) {
        use std::io::Write as _;
        let _ = stream.write_all(&[Signal::Reload.byte()]);
    }
    #[cfg(not(unix))]
    let _ = root;
}

#[cfg(test)]
mod tests {
    use std::path::Path;

    #[test]
    fn long_library_paths_get_a_short_socket() {
        let short = Path::new("/home/user/.local/share/scrapdeck");
        assert_eq!(super::socket(short), short.join("scrapdeck.sock"));
        let long = Path::new("/tmp").join("library".repeat(20));
        let socket = super::socket(&long);
        assert!(socket.as_os_str().len() < 100, "{socket:?}");
        assert_eq!(socket, super::socket(&long));
        assert_ne!(socket, super::socket(&long.join("other")));
    }
}
