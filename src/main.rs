mod agent;
mod config;
mod theme;
#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
mod tray;
mod ui;

use anyhow::{Context, Result};
use gpui::*;
use scrapdeck_core::{library::Signal, store};
use std::{cell::RefCell, fs::OpenOptions, path::PathBuf, rc::Rc};

fn main() {
    if let Err(error) = run() {
        eprintln!("Scrapdeck: {error:#}");
        std::process::exit(1);
    }
}

fn run() -> Result<()> {
    let mut args = std::env::args_os().skip(1);
    let (service, view) = match args.next() {
        None => (false, Signal::Activate),
        Some(arg) if arg == "--service" && args.next().is_none() => {
            anyhow::ensure!(
                cfg!(target_os = "linux"),
                "Desktop service mode requires Linux"
            );
            (true, Signal::Activate)
        }
        #[cfg(target_os = "linux")]
        Some(arg) if arg == "--history" && args.next().is_none() => (false, Signal::History),
        #[cfg(target_os = "linux")]
        Some(arg) if arg == "--pick" && args.next().is_none() => (false, Signal::Pick),
        Some(arg) if (arg == "-h" || arg == "--help") && args.next().is_none() => {
            println!(
                "Usage: scrapdeck [--service | --history | --pick]\n\n  --service  Wait for activation in the background (Linux)\n  --history  Open clipboard history (Linux)\n  --pick     Toggle the clipboard picker (Linux)"
            );
            return Ok(());
        }
        _ => anyhow::bail!("Usage: scrapdeck [--service | --history | --pick]"),
    };
    let root = scrapdeck_core::library::directory()?;
    std::fs::create_dir_all(&root)?;
    let lock = OpenOptions::new()
        .create(true)
        .truncate(false)
        .write(true)
        .open(root.join("scrapdeck.lock"))?;
    match lock.try_lock() {
        Ok(()) => {}
        Err(std::fs::TryLockError::WouldBlock) if service => return Ok(()),
        Err(std::fs::TryLockError::WouldBlock) => return summon(&root, view),
        Err(error) => return Err(error.into()),
    }

    let store = store::Store::open(root)?;
    store.recover()?;
    #[cfg(unix)]
    let (_socket, signals) = match listen(&store.root) {
        Ok((socket, receiver)) => (Some(socket), Some(receiver)),
        Err(error) if service => return Err(error.context("Starting the desktop service")),
        Err(error) => {
            eprintln!("Scrapdeck: window activation socket unavailable: {error:#}");
            (None, None)
        }
    };
    let startup_error = Rc::new(RefCell::new(None));
    let error_slot = startup_error.clone();
    let app = gpui_platform::application()
        .with_assets(ui::Assets)
        .with_quit_mode(QuitMode::Explicit);
    app.run(move |cx| {
        if service && cx.primary_display().is_none() {
            error_slot.replace(Some(anyhow::anyhow!(
                "The desktop service needs a graphical session"
            )));
            cx.quit();
            return;
        }
        gpui_component::init(cx);
        config::reload(cx);
        if let Some(error) = &cx.global::<config::Loaded>().error {
            eprintln!("Scrapdeck: {error}");
        }
        let preference = theme::ThemePreference::load().unwrap_or_else(|error| {
            eprintln!("Scrapdeck: {error:#}");
            theme::ThemePreference::default()
        });
        preference.apply(cx.window_appearance(), cx);
        ui::bind_keys(cx);
        if !service {
            if let Err(error) = open_requested_view(&store, view, cx) {
                error_slot.replace(Some(error));
                cx.quit();
                return;
            }
            cx.on_window_closed(|cx, _| {
                if cx.windows().is_empty() {
                    cx.quit();
                }
            })
            .detach();
        }
        #[cfg(unix)]
        if let Some(signals) = signals {
            let store = store.clone();
            cx.spawn(async move |cx| {
                while let Ok(signal) = signals.recv().await {
                    let result = cx.update(|cx| match signal {
                        Signal::Reload => reload_workspace(cx),
                        _ => open_requested_view(&store, signal, cx),
                    });
                    if let Err(error) = result {
                        eprintln!("Scrapdeck: activation failed: {error:#}");
                    }
                }
            })
            .detach();
        }
        #[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
        if cx.primary_display().is_some() {
            match tray::start(cx) {
                Ok(actions) => cx
                    .spawn(async move |cx| {
                        while let Ok(action) = actions.recv().await {
                            let result = cx.update(|cx| match action {
                                tray::Action::Open => activate_workspace(&store, cx),
                                tray::Action::Quit => quit_from_tray(&store, cx),
                            });
                            if let Err(error) = result {
                                eprintln!("Scrapdeck: tray action failed: {error:#}");
                            }
                        }
                    })
                    .detach(),
                Err(error) => eprintln!("Scrapdeck: tray icon unavailable: {error:#}"),
            }
        }
    });
    match startup_error.take() {
        Some(error) => Err(error),
        None => Ok(()),
    }
}

fn open_requested_view(store: &store::Store, view: Signal, cx: &mut App) -> Result<()> {
    #[cfg(target_os = "linux")]
    if view == Signal::Pick {
        let store = store.clone();
        return ui::picker::toggle(
            Rc::new(move |action, cx| {
                use ui::picker::ToCanvas;
                let id = match action {
                    ToCanvas::Add(id) => id,
                    ToCanvas::AddAndOpen(id) => id,
                    ToCanvas::Open => {
                        if let Err(error) = activate_workspace(&store, cx) {
                            eprintln!("Scrapdeck: {error:#}");
                        }
                        return Task::ready(Ok(String::new()));
                    }
                };
                if matches!(action, ToCanvas::Add(_)) {
                    // Add straight to the library, then refresh the canvas if it is open.
                    let store = store.clone();
                    let added = cx.background_spawn(async move { ui::add_to_canvas(&store, id) });
                    return cx.spawn(async move |cx| {
                        let name = added.await?;
                        cx.update(reload_workspace)?;
                        Ok(name)
                    });
                }
                let added = activate_workspace(&store, cx).and_then(|()| {
                    let (window, workspace) = workspace(cx).context("No workspace window")?;
                    window.update(cx, |_, window, cx| {
                        workspace.update(cx, |workspace, cx| {
                            workspace.add_clipboard_entry(id, window, cx)
                        })
                    })
                });
                if let Err(error) = added {
                    eprintln!("Scrapdeck: {error:#}");
                }
                Task::ready(Ok(String::new()))
            }),
            cx,
        );
    }
    activate_workspace(store, cx)?;
    #[cfg(target_os = "linux")]
    if view == Signal::History
        && let Some((window, workspace)) = workspace(cx)
    {
        window.update(cx, |_, window, cx| {
            workspace.update(cx, |workspace, cx| {
                workspace.open_clipboard_history(window, cx)
            })
        })?;
    }
    #[cfg(not(target_os = "linux"))]
    let _ = view;
    Ok(())
}

fn workspace(cx: &mut App) -> Option<(WindowHandle<gpui_component::Root>, Entity<ui::Workspace>)> {
    // The picker has its own window, so look for the one holding the workspace.
    cx.windows().into_iter().find_map(|window| {
        let window = window.downcast::<gpui_component::Root>()?;
        let workspace = window
            .read_with(cx, |root, _| {
                root.view().clone().downcast::<ui::Workspace>().ok()
            })
            .ok()??;
        Some((window, workspace))
    })
}

/// Another process, such as the MCP server, changed the library.
fn reload_workspace(cx: &mut App) -> Result<()> {
    if let Some((window, workspace)) = workspace(cx) {
        window.update(cx, |_, window, cx| {
            workspace.update(cx, |workspace, cx| workspace.reload(window, cx))
        })?;
    }
    Ok(())
}

#[cfg(any(unix, target_os = "windows"))]
fn activate_workspace(store: &store::Store, cx: &mut App) -> Result<()> {
    let Some((window, _)) = workspace(cx) else {
        return open_workspace(store, cx);
    };
    window.update(cx, |_, window, cx| {
        cx.activate(true);
        if !window.is_window_active()
            && !(cx.primary_display().is_some() && sway("move scratchpad, scratchpad show"))
        {
            window.activate_window();
        }
    })
}

#[cfg(any(target_os = "linux", target_os = "macos", target_os = "windows"))]
fn quit_from_tray(store: &store::Store, cx: &mut App) -> Result<()> {
    if let Some((_, workspace)) = workspace(cx)
        && !workspace.update(cx, |workspace, cx| workspace.can_close(cx))
    {
        return activate_workspace(store, cx);
    }
    cx.quit();
    Ok(())
}

fn open_workspace(store: &store::Store, cx: &mut App) -> Result<()> {
    let mut spaces = store.load()?;
    if spaces.is_empty() {
        spaces.push(store.create("Inbox".into())?);
    }
    let active = store
        .active()?
        .and_then(|id| spaces.iter().position(|space| space.id == id))
        .unwrap_or(0);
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
        window_background: if config::current(cx).transparent() {
            WindowBackgroundAppearance::Transparent
        } else {
            WindowBackgroundAppearance::Opaque
        },
        ..Default::default()
    };
    let store = store.clone();
    cx.open_window(options, move |window, cx| {
        let workspace = cx.new(|cx| ui::Workspace::new(store, spaces, active, window, cx));
        let weak = workspace.downgrade();
        window.on_window_should_close(cx, move |_, cx| {
            weak.update(cx, |workspace, cx| workspace.can_close(cx))
                .unwrap_or(true)
        });
        cx.new(|cx| gpui_component::Root::new(workspace, window, cx))
    })
    .context("Could not open the window")?;
    cx.activate(true);
    Ok(())
}

#[cfg(unix)]
fn listen(root: &std::path::Path) -> Result<(Socket, async_channel::Receiver<Signal>)> {
    use std::{io::Read as _, os::unix::net::UnixListener, time::Duration};
    let path = scrapdeck_core::library::socket(root);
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
    let (sender, receiver) = async_channel::bounded(4);
    std::thread::spawn(move || {
        while let Ok((mut connection, _)) = listener.accept() {
            let mut byte = [0];
            let _ = connection.set_read_timeout(Some(Duration::from_millis(100)));
            let signal = Signal::from_byte(connection.read_exact(&mut byte).ok().map(|()| byte[0]));
            if matches!(
                sender.try_send(signal),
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
fn summon(root: &std::path::Path, signal: Signal) -> Result<()> {
    use std::{io::Write as _, os::unix::net::UnixStream, time::Duration};
    let socket = scrapdeck_core::library::socket(root);
    for _ in 0..30 {
        if let Ok(mut connection) = UnixStream::connect(&socket) {
            connection.write_all(&[signal.byte()])?;
            return Ok(());
        }
        std::thread::sleep(Duration::from_millis(50));
    }
    anyhow::bail!(
        "Scrapdeck already owns this library, but its window activation socket is unavailable."
    )
}

#[cfg(not(unix))]
fn summon(_: &std::path::Path, _: Signal) -> Result<()> {
    anyhow::bail!("Scrapdeck is already running.")
}

pub fn sway(action: &str) -> bool {
    #[cfg(target_os = "linux")]
    if std::env::var_os("SWAYSOCK").is_some() && std::env::var_os("WAYLAND_DISPLAY").is_some() {
        let pid = std::process::id();
        return std::process::Command::new("swaymsg")
            .arg(format!(r#"[app_id="^scrapdeck$" pid={pid}] {action}"#))
            .output()
            .is_ok_and(|output| output.status.success());
    }
    let _ = action;
    false
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::{activate_workspace, store::Store};
    use anyhow::{Context, Result};
    use gpui::QuitMode;
    use std::{cell::RefCell, rc::Rc};

    #[test]
    fn activation_opens_reuses_and_reopens_a_window() -> Result<()> {
        let root = tempfile::tempdir()?;
        let store = Store::open(root.path().into())?;
        let outcome = Rc::new(RefCell::new(None));
        let result_slot = outcome.clone();

        gpui_platform::headless()
            .with_quit_mode(QuitMode::Explicit)
            .run(move |cx| {
                gpui_component::init(cx);
                cx.spawn(async move |cx| {
                    let result = cx.update(|cx| -> Result<()> {
                        assert!(cx.windows().is_empty());
                        activate_workspace(&store, cx)?;
                        let first = cx.windows()[0];
                        activate_workspace(&store, cx)?;
                        assert_eq!(cx.windows(), [first]);
                        first.update(cx, |_, window, _| window.remove_window())?;
                        Ok(())
                    });
                    let result = result.and_then(|()| {
                        cx.update(|cx| {
                            assert!(cx.windows().is_empty());
                            activate_workspace(&store, cx)?;
                            assert_eq!(cx.windows().len(), 1);
                            assert_eq!(store.load()?.len(), 1);
                            Ok(())
                        })
                    });
                    result_slot.replace(Some(result));
                    cx.update(|cx| cx.quit());
                })
                .detach();
            });
        outcome
            .take()
            .context("Window exited before completing the test")?
    }
}
