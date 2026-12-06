# Scrapdeck

Scrapdeck is a local-first desktop scratchpad built with Rust and GPUI. Paste a thought or screenshot, drop in a file, add an optional note, and get back to what you were doing. Give each project its own canvas and revisit what you saved in its timeline.

## Getting started

Scrapdeck needs Rust through rustup, Git 2.30 or newer for the SHA-256 repository, and the native build dependencies below. `rust-toolchain.toml` pins Rust.

### Install on Linux

Install the build dependencies for your distribution.

```sh
# Debian or Ubuntu
sudo apt install build-essential pkg-config libfontconfig1-dev libxkbcommon-dev

# Fedora
sudo dnf install gcc make pkgconf-pkg-config fontconfig-devel libxkbcommon-devel

# Arch Linux
sudo pacman -S --needed base-devel fontconfig libxkbcommon
```

Then clone, install, and launch.

```sh
git clone https://github.com/dborovcanin/scrapdeck.git
cd scrapdeck
make install
scrapdeck
```

Run Scrapdeck in a Wayland or X11 session with a compatible graphics driver. The file picker uses your desktop portal.

`make install` builds in release mode and installs the desktop and capture binaries in `~/.local/bin`. It also installs the application launcher, logo, and optional systemd user services under `~/.local/share`. If the shell cannot find the command, add `~/.local/bin` to your `PATH` or run `~/.local/bin/scrapdeck`.

```sh
make install PREFIX=/usr/local
make install PREFIX=/usr DESTDIR="$PWD/package"
cargo run --locked
```

`PREFIX` changes the install location, and `BINDIR` and `DATADIR` override its individual directories. `DESTDIR` stages files for packaging. `cargo run` opens the app directly from the checkout.

### Build on macOS or Windows

Use a native Rust toolchain with Xcode command-line tools on macOS or the Visual Studio C++ Build Tools and Windows SDK on Windows. From the checkout, run `cargo build --release --locked` and then `./target/release/scrapdeck` on macOS or `.\target\release\scrapdeck.exe` in PowerShell. Native builds and packaging still need qualification on those platforms.

## Clipboard history on Linux

Install `wl-clipboard` for Wayland or `xclip` for X11 using your distribution's package manager. Wayland requires clipboard data-control support, as provided by Sway. X11 uses XFixes selection events. Scrapdeck uses Wayland when both are available. Start the capture service explicitly from your graphical session to begin recording. It works with the desktop app closed.

```sh
make install-capture        # or use make install to install both components
scrapdeck-capture serve     # foreground, stop with Ctrl+C
```

To run it as a user service instead:

```sh
systemctl --user daemon-reload
systemctl --user import-environment WAYLAND_DISPLAY  # use DISPLAY in a native X11 session
systemctl --user start scrapdeck-capture.service
```

Open **Clipboard history** with **Ctrl+Shift+H** or run `scrapdeck --history` from a desktop shortcut. Search, use the arrow keys to select a result, and press **Enter** to copy it. The selected image shows a thumbnail. Choose a canvas in **Save to**, then click **Save** on an item. Images and paths to existing local files are imported as attachments. The resulting block survives deletion of the source file or history entry.

The service stores text, links, file paths, and the original bytes of PNG clipboard images. It caps individual text items at 1 MiB and PNGs at 16 MiB and 16 megapixels. Up to 1,000 entries share a 32 MiB text and search-index budget and a 128 MiB budget for images and thumbnails. The service skips clipboard offers carrying a supported sensitive hint. Unmarked clipboard content may be saved. **Pause** persists across restarts. **Clear** deletes saved history. The history database lives in `$XDG_DATA_HOME/scrapdeck-capture` (default `~/.local/share/scrapdeck-capture`). Raw history is outside the canvas chat context.

### CLI and Rofi

```sh
scrapdeck-capture status
scrapdeck-capture list "search text"    # JSON results, newest first
scrapdeck-capture list "" 42           # page before ID 42
scrapdeck-capture get 42               # original clipboard bytes
scrapdeck-capture restore 42           # copy entry to the clipboard
scrapdeck-capture delete 42
scrapdeck-capture pause
scrapdeck-capture resume
scrapdeck-capture clear
rofi -show clipboard -modes 'clipboard:scrapdeck-capture'
```

The CLI uses a Unix socket at `$XDG_RUNTIME_DIR/scrapdeck-capture/history.sock`. Clients send one newline-terminated UTF-8 JSON request per connection and receive one newline-terminated JSON reply. Every request includes `"version":1` and an `"op"` value. Operations are `status`, `list` (optional `query` and `before`), `get`, `restore`, `delete` (each takes `id`), `pause`, `resume`, and `clear`. For example, `{"version":1,"op":"list","query":"notes"}` returns a page with `entries`, `recording`, and `next_before`. Reuse `next_before` as `before` to continue the same search. Entries expose `id`, Unix seconds in `captured_at`, `kind`, and `preview`. A `get` reply includes the full `text` for text, links, and file paths. For images, `get` returns a JSON header such as `{"result":"png","bytes":1234}` followed by exactly that many raw PNG bytes. `thumbnail` takes the same `id` and returns a small PNG in the same format.

Scripts and local agents can use `list` to find relevant entries and `get ID` to retrieve one selected item. The CLI writes raw UTF-8 or PNG to stdout, so an image can be exported with `scrapdeck-capture get ID > capture.png`. Canvas chat continues to use the canvas context described below.

## Capture and revisit

- Use **New text** for a note, **Paste** for a clipboard capture, or drop files onto the canvas. An image card can show a preview. **Open attachment** hands the stored copy to the system app.
- Create a space with **+** in the sidebar. Right-click a space to rename it or confirm deletion of the space and its captures.
- Drag blocks to arrange them. Open **Info** with the block’s info icon to view the capture and add or edit annotations.
- Right-click a block, choose **Link to block**, and select the target. Add relationship text and save. Click the link label to edit or remove it.
- Use the canvas zoom controls or hold Ctrl while scrolling over the canvas. The percentage resets zoom. Each canvas remembers its zoom level.
- Right-click a block or use its Info panel to **Delete block**. **Undo delete** restores the latest deleted block in that canvas, even after restarting.
- Open **Timeline** to review captures, annotations, deletions, and restores by day. Click a row for a live block to see its source.
- Use **Ctrl+N** for a text note, **Ctrl+V** for paste on the canvas, **Ctrl+Shift+V** to capture from an edit field, and **Ctrl+Enter** to save the active editor. Use **Esc** to close the detail pane, then hide the window.

## Chat with an agent

Install and sign in to the agent you want to use. Scrapdeck finds the executable on your PATH or in common user install directories.

- [Codex CLI installation](https://learn.chatgpt.com/docs/codex/cli)
- [Claude Code setup](https://code.claude.com/docs/en/setup)
- [OpenCode installation](https://opencode.ai/docs/)

Open a canvas and choose **Chat**, then select Codex, Claude Code, or OpenCode. **Send with context** sends the question, recent turns, and the canvas snapshot shown in the chat header. The snapshot includes up to 32 blocks, recent annotations, and links between included blocks. It includes attachment names and types. Attachment bytes stay local. Choose **Copy prompt** to review or paste the exact context yourself.

Scrapdeck launches the installed client from a temporary directory with provider-specific tool restrictions. The client owns authentication and makes the model request. **Cancel** stops the request. Click a cited block in an answer to reopen it on the canvas.

## Tray and menu bar

While Scrapdeck is running, its tray icon offers **Open Scrapdeck** and **Quit Scrapdeck**. On macOS the icon appears in the menu bar, and on Windows it appears in the notification area. On Linux it uses the session D-Bus and needs a StatusNotifierItem tray host, such as Waybar with its `tray` module enabled.

Use **Esc** to hide the window and open it again from the tray. Closing the window exits a standalone launch. With the optional Linux desktop service, the tray remains available with the window closed.

## Sway shortcut

After installing, this Sway binding opens Scrapdeck or summons its existing window.

```sway
for_window [app_id="^scrapdeck$"] floating enable
bindsym $mod+Shift+b exec scrapdeck
bindsym $mod+Shift+h exec scrapdeck --history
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

Linux/Sway is the first target. The build, storage tests, and focused X11 smoke tests cover core capture and editing flows. Native macOS and Windows, compositor-specific behavior, and large-canvas performance still need qualification. See [the PRD](PRD.md) for collections, search, and the remaining work.

## License

[Apache License 2.0](LICENSE)
