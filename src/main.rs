mod store;
mod ui;

use anyhow::{Context, Result};
use gpui::*;
use std::{cell::RefCell, fs::OpenOptions, path::PathBuf, rc::Rc};

fn main() {
    if let Err(error) = run() {
        eprintln!("Scrapdeck: {error:#}");
        std::process::exit(1);
    }
}

fn run() -> Result<()> {
    let root = match std::env::var_os("SCRAPDECK_DATA_DIR") {
        Some(path) => std::path::absolute(PathBuf::from(path))?,
        None => directories::ProjectDirs::from("", "", "scrapdeck")
            .context("Could not find the application data directory")?
            .data_dir()
            .to_path_buf(),
    };
    std::fs::create_dir_all(&root)?;
    let lock = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(root.join("scrapdeck.lock"))?;
    match lock.try_lock() {
        Ok(()) => {}
        Err(std::fs::TryLockError::WouldBlock) => return summon(&root),
        Err(error) => return Err(error.into()),
    }

    let store = store::Store::open(root)?;
    store.recover()?;
    let mut spaces = store.load()?;
    if spaces.is_empty() {
        spaces.push(store.create("Inbox".into())?);
    }
    let active = store
        .active()?
        .and_then(|id| spaces.iter().position(|space| space.id == id))
        .unwrap_or(0);
    #[cfg(unix)]
    let (_socket, signals) = match listen(&store.root) {
        Ok((socket, receiver)) => (Some(socket), Some(receiver)),
        Err(error) => {
            eprintln!("Scrapdeck: window activation socket unavailable: {error:#}");
            (None, None)
        }
    };
    let startup_error = Rc::new(RefCell::new(None));
    let error_slot = startup_error.clone();
    let app = gpui_platform::application();
    app.run(move |cx| {
        gpui_component::init(cx);
        gpui_component::Theme::change(gpui_component::ThemeMode::Dark, None, cx);
        ui::bind_keys(cx);
        let options = WindowOptions {
            app_id: Some("scrapdeck".into()),
            titlebar: Some(TitlebarOptions {
                title: Some("Scrapdeck".into()),
                ..Default::default()
            }),
            window_bounds: Some(WindowBounds::Windowed(Bounds::centered(
                None,
                size(px(1130.), px(740.)),
                cx,
            ))),
            window_min_size: Some(size(px(675.), px(440.))),
            ..Default::default()
        };
        let handle = cx.open_window(options, move |window, cx| {
            let workspace = cx.new(|cx| ui::Workspace::new(store, spaces, active, window, cx));
            let weak = workspace.downgrade();
            window.on_window_should_close(cx, move |_, cx| {
                weak.update(cx, |workspace, cx| workspace.can_close(cx))
                    .unwrap_or(true)
            });
            cx.new(|cx| gpui_component::Root::new(workspace, window, cx))
        });
        match handle {
            Ok(_handle) => {
                cx.activate(true);
                #[cfg(unix)]
                if let Some(signals) = signals {
                    cx.spawn(async move |cx| {
                        while signals.recv().await.is_ok() {
                            let _ = _handle.update(cx, |_, window, cx| {
                                cx.activate(true);
                                if !window.is_window_active()
                                    && !sway("move scratchpad, scratchpad show")
                                {
                                    window.activate_window();
                                }
                            });
                        }
                    })
                    .detach();
                }
                cx.on_window_closed(|cx, _| {
                    if cx.windows().is_empty() {
                        cx.quit();
                    }
                })
                .detach();
            }
            Err(error) => {
                error_slot.replace(Some(error.context("Could not open the window")));
                cx.quit();
            }
        }
    });
    match startup_error.take() {
        Some(error) => Err(error),
        None => Ok(()),
    }
}

#[cfg(unix)]
fn listen(root: &std::path::Path) -> Result<(Socket, async_channel::Receiver<()>)> {
    use std::os::unix::net::UnixListener;
    let path = root.join("scrapdeck.sock");
    match std::fs::symlink_metadata(&path) {
        Ok(metadata) => {
            use std::os::unix::fs::FileTypeExt;
            anyhow::ensure!(
                metadata.file_type().is_socket(),
                "{} is not a socket",
                path.display()
            );
            std::fs::remove_file(&path)?;
        }
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => {}
        Err(error) => return Err(error.into()),
    }
    let listener =
        UnixListener::bind(&path).with_context(|| format!("Binding {}", path.display()))?;
    let (sender, receiver) = async_channel::bounded(1);
    std::thread::spawn(move || {
        while listener.accept().is_ok() {
            if matches!(
                sender.try_send(()),
                Err(async_channel::TrySendError::Closed(_))
            ) {
                break;
            }
        }
    });
    Ok((Socket(path), receiver))
}

#[cfg(unix)]
struct Socket(PathBuf);

#[cfg(unix)]
impl Drop for Socket {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(&self.0);
    }
}

#[cfg(unix)]
fn summon(root: &std::path::Path) -> Result<()> {
    use std::{os::unix::net::UnixStream, time::Duration};
    let socket = root.join("scrapdeck.sock");
    for _ in 0..30 {
        if UnixStream::connect(&socket).is_ok() {
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    if sway("move scratchpad, scratchpad show") {
        return Ok(());
    }
    anyhow::bail!(
        "Scrapdeck already owns this library, but its window activation socket is unavailable."
    )
}

#[cfg(not(unix))]
fn summon(_: &std::path::Path) -> Result<()> {
    anyhow::bail!("Scrapdeck is already running.")
}

pub fn sway(action: &str) -> bool {
    #[cfg(target_os = "linux")]
    if std::env::var_os("SWAYSOCK").is_some() && std::env::var_os("WAYLAND_DISPLAY").is_some() {
        return std::process::Command::new("swaymsg")
            .arg(format!(r#"[app_id="^scrapdeck$"] {action}"#))
            .output()
            .is_ok_and(|output| output.status.success());
    }
    let _ = action;
    false
}
