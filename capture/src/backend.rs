use anyhow::{Context, Result, bail, ensure};
use scrapdeck_capture::{
    Command, MAX_IMAGE_BYTES, MAX_TEXT_BYTES, Reply, exchange, request, socket_directory,
};
use std::{
    fs::{File, OpenOptions},
    io::{self, Read, Seek, Write},
    os::{
        fd::{AsFd, AsRawFd},
        unix::{fs::OpenOptionsExt, process::CommandExt},
    },
    process::{Command as Process, Stdio},
    thread,
    time::{Duration, Instant},
};
use x11rb::{
    connection::Connection,
    protocol::{
        Event,
        xfixes::{ConnectionExt as _, SelectionEventMask},
        xproto::ConnectionExt as _,
    },
};

pub const TIMEOUT: Duration = Duration::from_secs(2);
const PNG: &str = "image/png";

#[derive(Clone, Copy, PartialEq)]
pub enum Backend {
    Wayland,
    X11,
}

impl Backend {
    pub fn session() -> Result<Self> {
        match (
            std::env::var_os("WAYLAND_DISPLAY"),
            std::env::var_os("DISPLAY"),
        ) {
            (Some(display), _) if !display.is_empty() => Ok(Self::Wayland),
            (_, Some(display)) if !display.is_empty() => Ok(Self::X11),
            _ => bail!("Start capture from a Wayland or X11 session"),
        }
    }

    pub fn watch(self) -> Result<()> {
        if self == Self::X11 {
            return watch_x11();
        }
        for (target, role) in [("text", "text"), (PNG, "png")] {
            let parent = std::process::id();
            let mut watcher = Process::new("wl-paste");
            watcher
                .args(["--no-newline", "--type", target, "--watch"])
                .arg(std::env::current_exe()?)
                .arg("ingest")
                .arg(role)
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
            thread::spawn(move || {
                let result = watcher.wait();
                eprintln!("Scrapdeck capture: Wayland clipboard watcher stopped ({result:?})");
                std::process::exit(1);
            });
        }
        Ok(())
    }

    pub fn restore(self, mime: &str, bytes: &[u8]) -> Result<()> {
        let mut input = tempfile::tempfile()?;
        input.write_all(bytes)?;
        input.rewind()?;
        let mut command = match self {
            Self::Wayland => {
                let mut command = Process::new("wl-copy");
                command.args(["--type", mime, "--sensitive"]);
                command
            }
            Self::X11 => {
                let mut command = Process::new("xclip");
                let target = if mime == "text/plain;charset=utf-8" {
                    "UTF8_STRING"
                } else {
                    mime
                };
                command.args(["-selection", "clipboard", "-in", "-target", target]);
                command
            }
        };
        let mut child = command
            .stdin(input)
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .spawn()
            .context("Starting the clipboard owner")?;
        // These helpers fork a persistent selection owner before returning.
        let deadline = Instant::now() + TIMEOUT;
        loop {
            if let Some(status) = child.try_wait()? {
                ensure!(status.success(), "Could not restore the clipboard");
                return Ok(());
            }
            if Instant::now() >= deadline {
                let _ = child.kill();
                let _ = child.wait();
                bail!("Timed out restoring the clipboard");
            }
            thread::sleep(Duration::from_millis(10));
        }
    }
}

fn watch_x11() -> Result<()> {
    Process::new("xclip")
        .arg("-version")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null())
        .status()
        .context("Starting xclip. Install xclip")?;
    let (connection, screen) = x11rb::connect(None).context("Connect to X11")?;
    connection.xfixes_query_version(5, 0)?.reply()?;
    let root = connection.setup().roots[screen].root;
    let clipboard = connection.intern_atom(false, b"CLIPBOARD")?.reply()?.atom;
    connection
        .xfixes_select_selection_input(root, clipboard, SelectionEventMask::SET_SELECTION_OWNER)?
        .check()?;
    // Watch XFixes events even when the desktop is closed. No polling at idle.
    thread::spawn(move || {
        let mut owner = connection
            .get_selection_owner(clipboard)
            .ok()
            .and_then(|cookie| cookie.reply().ok())
            .map_or(0, |reply| reply.owner);
        loop {
            if owner != 0 {
                let _ = ingest_x11();
            }
            owner = loop {
                match connection.wait_for_event() {
                    Ok(Event::XfixesSelectionNotify(event)) if event.selection == clipboard => {
                        break event.owner;
                    }
                    Ok(_) => {}
                    Err(_) => {
                        eprintln!("Scrapdeck capture: X11 clipboard watcher disconnected");
                        std::process::exit(1);
                    }
                }
            };
            // Coalesce offers that arrived during a read. xclip can fetch only the current owner.
            while let Ok(Some(event)) = connection.poll_for_event() {
                if let Event::XfixesSelectionNotify(event) = event
                    && event.selection == clipboard
                {
                    owner = event.owner;
                }
            }
        }
    });
    Ok(())
}

fn recording_generation() -> Result<Option<u64>> {
    match request(Command::Status)? {
        Reply::Status {
            recording: true,
            generation,
            ..
        } => Ok(Some(generation)),
        _ => Ok(None),
    }
}

fn ingest_x11() -> Result<()> {
    let Some(generation) = recording_generation()? else {
        return Ok(());
    };
    let Some(targets) = xclip_read("TARGETS", 64 * 1024)? else {
        return Ok(());
    };
    let targets = String::from_utf8_lossy(&targets);
    let offered = |target| targets.lines().any(|entry| entry.trim() == target);
    if offered("x-kde-passwordManagerHint") {
        return Ok(());
    }
    let target = [
        PNG,
        "text/uri-list",
        "UTF8_STRING",
        "text/plain;charset=utf-8",
        "text/plain",
        "STRING",
    ]
    .into_iter()
    .find(|target| offered(*target));
    if let Some(target) = target
        && let Some(bytes) = xclip_read(target, limit(target == PNG))?
    {
        if target == "STRING" {
            let text: String = bytes.into_iter().map(char::from).collect();
            request(Command::Ingest { generation, text })?;
        } else {
            submit(target == PNG, generation, bytes)?;
        }
    }
    Ok(())
}

fn xclip_read(target: &str, max: usize) -> Result<Option<Vec<u8>>> {
    let mut child = Process::new("xclip")
        .args(["-selection", "clipboard", "-out", "-target", target])
        .stdin(Stdio::null())
        .stdout(Stdio::piped())
        .stderr(Stdio::null())
        .spawn()
        .context("Starting xclip")?;
    let mut output = child.stdout.take().context("Missing xclip output")?;
    let bytes = read_bounded(&mut output, max);
    // A stalled sender can leave xclip waiting even after the local read timed out.
    if !matches!(&bytes, Ok(Some(_))) {
        let _ = child.kill();
    }
    let status = child.wait()?;
    if !status.success() {
        return Ok(None);
    }
    bytes
}

pub fn ingest_wayland(png: bool) -> Result<()> {
    if std::env::var("CLIPBOARD_STATE").as_deref() != Ok("data") {
        return Ok(());
    }
    let directory = socket_directory()?;
    // Bound pending pipe transfers across both watcher processes.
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
            Err(std::fs::TryLockError::WouldBlock) => {}
            Err(error) => return Err(error.into()),
        }
    }
    let Some(_slot) = slot else { return Ok(()) };
    let Some(generation) = recording_generation()? else {
        return Ok(());
    };
    let mut input = File::from(io::stdin().as_fd().try_clone_to_owned()?);
    if let Some(bytes) = read_bounded(&mut input, limit(png))? {
        submit(png, generation, bytes)?;
    }
    Ok(())
}

fn limit(png: bool) -> usize {
    if png { MAX_IMAGE_BYTES } else { MAX_TEXT_BYTES }
}

fn submit(png: bool, generation: u64, bytes: Vec<u8>) -> Result<()> {
    if png {
        if !bytes.is_empty() {
            exchange(
                Command::IngestPng {
                    generation,
                    bytes: bytes.len(),
                },
                &bytes,
            )?;
        }
    } else if let Ok(text) = String::from_utf8(bytes) {
        request(Command::Ingest { generation, text })?;
    }
    Ok(())
}

fn read_bounded(input: &mut (impl Read + AsRawFd), limit: usize) -> Result<Option<Vec<u8>>> {
    let deadline = Instant::now() + TIMEOUT;
    let mut contents = Vec::new();
    let mut chunk = [0u8; 8192];
    loop {
        let remaining = deadline.saturating_duration_since(Instant::now());
        if remaining.is_zero() {
            return Ok(None);
        }
        let mut descriptor = libc::pollfd {
            fd: input.as_raw_fd(),
            events: libc::POLLIN,
            revents: 0,
        };
        // SAFETY: descriptor is one initialized pollfd and remains alive for the call.
        let available = unsafe { libc::poll(&mut descriptor, 1, remaining.as_millis() as i32) };
        if available <= 0 {
            return Ok(None);
        }
        let count = input.read(&mut chunk)?;
        if count == 0 {
            return Ok(Some(contents));
        }
        if contents.len() + count > limit {
            return Ok(None);
        }
        contents.extend_from_slice(&chunk[..count]);
    }
}
