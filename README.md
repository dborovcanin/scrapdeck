# Scrapdeck

Scrapdeck is a local-first desktop scratchpad built with Rust and GPUI. Paste a thought or screenshot, drop in a file, add an optional note, and get back to what you were doing. Give each project its own canvas and revisit what you saved in its timeline.

## Install on Linux

Start from a local checkout. The GitHub repository uses SHA-256, so use Git 2.30 or newer to clone it.

```sh
git clone https://github.com/dborovcanin/scrapdeck.git
cd scrapdeck
make install
scrapdeck
```

The repository pins Rust in `rust-toolchain.toml`. On Linux, build with a C toolchain, `pkg-config`, and the fontconfig and xkbcommon development packages. The desktop needs a working Wayland or X11 session and a compatible graphics driver. The file picker uses the desktop portal on Linux.

`make install` builds the release binary and installs it into `~/.local/bin`. It also adds a Scrapdeck entry to your application launcher. If the shell cannot find the command, add `~/.local/bin` to your `PATH` or launch it as `~/.local/bin/scrapdeck`.

Set `PREFIX` to install elsewhere, or override `BINDIR` and `DATADIR` individually. To stage a package without installing it on your system, use `make install PREFIX=/usr DESTDIR="$PWD/package"`. For development, run `cargo run --locked` from the checkout.

## Capture and revisit

- Use **New text** for a note, **Paste** for a clipboard capture, or drop files onto the canvas. An image card can show a preview. **Open attachment** hands the stored copy to the system app.
- Click a card to add and save an annotation. Drag cards to arrange them. Use **Timeline** to see captures and annotation revisions.
- Use **Delete block** in a card's Info panel to remove it from the canvas. **Undo delete** restores the most recently deleted block in that canvas, even after restarting.
- Use **Ctrl+N** for a text note, **Ctrl+V** for paste on the canvas, **Ctrl+Shift+V** to capture from an edit field, and **Ctrl+Enter** to save the active editor. Use **Esc** to close the detail pane, then hide the window.

## Tray and menu bar

While Scrapdeck is running, its tray icon offers **Open Scrapdeck** and **Quit Scrapdeck**. On macOS the icon appears in the menu bar, and on Windows it appears in the notification area. On Linux it uses the session D-Bus and needs a StatusNotifierItem tray host, such as Waybar with its `tray` module enabled.

Use **Esc** to hide the window and open it again from the tray. Closing the window exits a standalone launch. With the optional Linux desktop service, the tray remains available with the window closed.

## Sway shortcut

After installing, this Sway binding opens Scrapdeck or summons its existing window.

```sway
for_window [app_id="^scrapdeck$"] floating enable
bindsym $mod+Shift+b exec scrapdeck
```

### Optional desktop service

The installed systemd user service keeps Scrapdeck ready in the background. The launcher and shortcut open its window on demand. Closing the window leaves the service running so you can reopen it in the same session.

Close any standalone Scrapdeck window before starting the service. From a terminal inside Sway, run:

```sh
systemctl --user daemon-reload
systemctl --user import-environment WAYLAND_DISPLAY SWAYSOCK
systemctl --user start scrapdeck.service
```

To start it with Sway, add `exec systemctl --user import-environment WAYLAND_DISPLAY SWAYSOCK && systemctl --user start scrapdeck.service` to your Sway config. Stop it with `systemctl --user stop scrapdeck.service`. The default user install puts the unit under `~/.local/share/systemd/user`. A custom `DATADIR` must be on the user manager's unit search path for it to find the unit.

## Local data

The library uses the OS application data directory, typically `~/.local/share/scrapdeck` on Linux. Set `SCRAPDECK_DATA_DIR` to use a separate library. Captures and history are stored in SQLite, and attachments are copied into the library. The app runs without a provider or network account.

## Development

```sh
cargo fmt --check
cargo test --locked
cargo clippy --locked --all-targets -- -D warnings
```

## Status

This is the initial capture and canvas prototype. Linux/Sway is the first target. The build and headless capture tests pass. Native activation, drag-and-drop, and performance still need qualification. See [the PRD](PRD.md) for the remaining canvas controls, search, and Codex and Claude Code integration.

## License

[Apache License 2.0](LICENSE)
