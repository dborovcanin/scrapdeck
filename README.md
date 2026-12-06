# Scrapdeck

Scrapdeck is a local-first desktop scratchpad built with Rust and GPUI. Paste a thought or screenshot, drop in a file, add an optional note, and get back to what you were doing. Give each project its own canvas, link related blocks, and revisit what you saved in its timeline. A clipboard history with a Rofi-style picker keeps everything you copy a keystroke away. Coding agents can search and add to the same library through MCP.

## Install

On Linux, install the build tools and clipboard helpers for your distribution, plus [rustup](https://rustup.rs) if you don't have it.

```sh
# Debian or Ubuntu
sudo apt install git build-essential pkg-config libfontconfig-dev libxcb1-dev \
  libxkbcommon-dev libxkbcommon-x11-dev wl-clipboard xclip

# Fedora
sudo dnf install git gcc make pkgconf-pkg-config fontconfig-devel libxcb-devel \
  libxkbcommon-devel libxkbcommon-x11-devel wl-clipboard xclip

# Arch Linux
sudo pacman -S --needed git base-devel fontconfig libxcb libxkbcommon \
  libxkbcommon-x11 wl-clipboard xclip
```

Then download, install, and start Scrapdeck in the background. Run this from a terminal inside your graphical session.

```sh
git clone https://github.com/dborovcanin/scrapdeck.git
cd scrapdeck
rustup toolchain install
make install
export PATH="$HOME/.local/bin:$PATH"
systemctl --user daemon-reload
systemctl --user import-environment WAYLAND_DISPLAY DISPLAY SWAYSOCK
systemctl --user enable --now scrapdeck-capture.service scrapdeck.service
```

That's it. Clipboard history is recording, and Scrapdeck waits in the tray. Open it with `scrapdeck`, from your app launcher, or from the tray icon. Run `scrapdeck --pick` for the clipboard picker. Add the `PATH` line to your shell startup file if `~/.local/bin` isn't on your path yet.

Both services start with your graphical session. If your compositor does not start `graphical-session.target`, as plain Sway does not, start them from its config instead:

```sway
exec systemctl --user import-environment WAYLAND_DISPLAY DISPLAY SWAYSOCK && systemctl --user start scrapdeck-capture.service scrapdeck.service
```

To update, run this in the checkout:

```sh
git pull && make install && systemctl --user restart scrapdeck-capture.service scrapdeck.service
```

To uninstall, stop the services and remove the installed files. Your library and clipboard history stay in `~/.local/share`.

```sh
systemctl --user disable --now scrapdeck-capture.service scrapdeck.service
rm ~/.local/bin/scrapdeck ~/.local/bin/scrapdeck-capture ~/.local/bin/scrapdeck-mcp \
  ~/.local/share/applications/scrapdeck.desktop ~/.local/share/pixmaps/scrapdeck.png \
  ~/.local/share/systemd/user/scrapdeck.service ~/.local/share/systemd/user/scrapdeck-capture.service
```

### Other install options

Scrapdeck has three executables. `scrapdeck` is the desktop app. `scrapdeck-capture serve` records clipboard history, and its other commands let scripts and Rofi query it. `scrapdeck-mcp` serves the library and clipboard history to agents. Building needs Git 2.30 or newer for the SHA-256 repository, and `rust-toolchain.toml` pins Rust.

`make install` puts the executables in `~/.local/bin` and the launcher, icon, and systemd user units under `~/.local/share`. Use `make install-capture` for the capture service and CLI alone, or `make install-desktop` for the app, its launcher, and its service.

```sh
make install PREFIX=/usr/local
make install PREFIX=/usr DESTDIR="$PWD/package"
```

`PREFIX` sets the install location, and `BINDIR` and `DATADIR` override individual directories. `DESTDIR` stages the install for packaging. A custom `DATADIR` must be on the systemd user manager's unit search path for the services to be found. [Linux CI](.github/workflows/ci.yml) also produces a staged x86-64 install archive in the GitHub Actions run artifacts.

The desktop needs a Wayland or X11 session with a compatible graphics driver. The file picker uses your desktop portal.

### Build on macOS or Windows

Use a native Rust toolchain with Xcode command-line tools on macOS or the Visual Studio C++ Build Tools and Windows SDK on Windows. From the checkout, run `cargo build --release --locked` and then `./target/release/scrapdeck` on macOS or `.\target\release\scrapdeck.exe` in PowerShell. Native builds and packaging still need qualification on those platforms.

## Clipboard history on Linux

The install above starts recording with your session through `scrapdeck-capture.service`. Check it with `scrapdeck-capture status`, and stop it with `systemctl --user stop scrapdeck-capture.service`, or `disable --now` to stop starting it. Without the service, **Start recording** in **Clipboard history** launches it in the background, and `scrapdeck-capture serve` runs it in the foreground.

Recording uses `wl-clipboard` on Wayland or `xclip` on native X11, and prefers Wayland when both are available. Wayland requires clipboard data-control support, as provided by Sway. X11 uses XFixes selection events.

Open **Clipboard history** with **Ctrl+Shift+H** or run `scrapdeck --history` from a desktop shortcut. Search, use the arrow keys to select a result, and press **Enter** to copy it. Images show thumbnails. The list updates as you copy. To act on several items at once, press **Space** on them after moving into the list with the arrow keys, or **Ctrl** click them; then copy their text together, add them to the canvas, or delete them. **Delete** removes the selected items.

To put clipboard items on a canvas, choose **Clipboard** in the canvas toolbar. The sidebar lists recent items with search and thumbnails, and updates as you copy. Drag an item onto the canvas to place it there, or double-click it to add it in the next free spot. Images and paths to existing local files are imported as attachments. The resulting block survives deletion of the source file or history entry.

The service stores text, links, file paths, and the original bytes of PNG clipboard images. It caps individual text items at 1 MiB and PNGs at 16 MiB and 16 megapixels. By default it keeps up to 10,000 entries within 128 MiB of text and search index and 512 MiB of images and thumbnails, dropping the oldest entries to make room. Change these limits, or ask to be notified instead, in [`[clipboard]`](#configuration) of `config.toml`. The service skips clipboard offers carrying a supported sensitive hint. Unmarked clipboard content may be saved. **Pause** persists across restarts. **Clear** deletes saved history. The history database lives in `clipboard` inside the [vault](#local-data) when one is set, and otherwise in `$XDG_DATA_HOME/scrapdeck-capture` (default `~/.local/share/scrapdeck-capture`). Raw history is outside the canvas chat context.

### Clipboard picker

`scrapdeck --pick` opens a keyboard-first picker over clipboard history, drawn above other windows like Rofi. Type to search; every word must appear, in any order. The selected item's full text or image shows beside the list. **Enter** copies, **Ctrl+S** adds the item below the blocks of the last open canvas and keeps the picker open, **Ctrl+Shift+S** adds it and opens that canvas, **Delete** or **Ctrl+Backspace** deletes it, **Alt+1** to **Alt+9** copy a numbered row, and **Esc** closes it. The **Canvas** button opens the last canvas. It sits on a clear backdrop over the whole screen: clicking outside it, or moving focus to another window with a key binding, closes it. Running the command again closes an open picker.

When Scrapdeck is already running, for example as `scrapdeck.service`, the picker opens at once. Otherwise it starts on its own and exits when closed. Bind it in Sway:

```
bindsym $mod+v exec scrapdeck --pick
```

### CLI and Rofi

```sh
scrapdeck-capture status
scrapdeck-capture list "search text"    # JSON results, newest first
scrapdeck-capture list "" 42           # page before ID 42
scrapdeck-capture get 42               # original clipboard bytes
scrapdeck-capture thumbnail 42 > preview.png  # for an image entry
scrapdeck-capture restore 42           # copy entry to the clipboard
scrapdeck-capture delete 42
scrapdeck-capture pause
scrapdeck-capture resume
scrapdeck-capture clear
rofi -show clipboard -modes 'clipboard:scrapdeck-capture'
```

The CLI uses a Unix socket at `$XDG_RUNTIME_DIR/scrapdeck-capture/history.sock`. Clients send one newline-terminated UTF-8 JSON request per connection and receive one newline-terminated JSON reply. Every request includes `"version":1` and an `"op"` value. Operations are `status`, `list` (optional `query` and `before`), `get`, `thumbnail`, `restore`, `delete` (each takes `id`), `pause`, `resume`, and `clear`. For example, `{"version":1,"op":"list","query":"notes"}` returns a page with `entries`, `recording`, and `next_before`, and the first page of a search also has `total`, the number of matching entries. Reuse `next_before` as `before` to continue the same search. Entries expose `id`, Unix seconds in `captured_at`, `kind`, and `preview`. A `get` reply includes the full `text` for text, links, and file paths. For images, `get` returns a JSON header such as `{"result":"png","bytes":1234}` followed by exactly that many raw PNG bytes. `thumbnail` takes the same `id` and returns a small PNG in the same format.

Scripts and local agents can use `list` to find relevant entries and `get ID` to retrieve one selected item. The CLI writes raw UTF-8 or PNG to stdout, so an image can be exported with `scrapdeck-capture get ID > capture.png`. Canvas chat continues to use the canvas context described below.

## Capture and revisit

- Use **New text** for a note, **Paste** for a clipboard capture, or drop files onto the canvas. An image card can show a preview. **Open attachment** hands the stored copy to the system app.
- Create a space with **+** in the sidebar. Right-click a space to rename it or confirm deletion of the space and its captures.
- Drag blocks to arrange them. Click a block to select it, and **Ctrl** or **Shift** click to add or remove blocks; drag on empty canvas to select a box, or press **Ctrl+A** for all. Dragging a selected block moves the whole selection, and **Delete** or **Backspace** deletes it. Click a link's line to select the link, so **Delete** removes it too. **Esc** or a click on empty canvas clears the selection.
- A single selected block shows a toolbar above it to delete it, zoom to it, open its Info, link it, star it, or set a reminder. A selected text block scrolls through all of its text.
- Drag a block's right edge, bottom edge, or bottom-right corner to resize it. New blocks start at 260 by 210, and **Ctrl+Z** undoes a resize.
- Open **Info** by double-clicking a block or with the toolbar's notes button to view the capture and add or edit annotations. While Info is open it follows the selected block.
- **Ctrl+Z** undoes moves, resizes, added and deleted blocks, and link changes on the open canvas; **Ctrl+Shift+Z** or **Ctrl+Y** redoes them. The history lasts for the session.
- Hover a block to show a handle on each side, and drag one to another block. The link is saved at once and a label field opens on the arrow. Type how the blocks relate and press **Enter**, or **Esc** to leave it unlabelled. The link curves from one block's side into the facing side of the other and ends in an arrow, with its label on the line. Click the label, or double-click the line, to edit it. Select a link to add a label or remove it from beside the line. You can also click a handle or choose **Link to block** from the block’s context menu, then click the target.
- Star a block with **Add to favorites** in Info or **Ctrl+D** while it is open. Starred blocks from every canvas are listed under **Favorites** in the sidebar; click one to jump to it.
- A block’s **Info** lists its links. Click one to open the other block, or its label to edit it. **Link to…**, or **Ctrl+L** with the block open, picks a target on the same canvas by search.
- Press **Ctrl+K**, or **/** on the canvas, to search every canvas. Search matches the start of words in block text, URLs, file names, annotations, and link labels. Use the arrow keys and **Enter** to open a result. An empty search lists the newest blocks.
- Pan in any direction with a trackpad, the middle mouse button, or **Pan** and a left-button drag. Press **H** to toggle Pan. On a mouse wheel, hold Shift to pan horizontally. Hold Ctrl while scrolling to zoom at the pointer. Use **Fit** or **Home** to bring the board back into view. Each canvas remembers its zoom level.
- Right-click a block and choose **Remind me…** to pick a day and time, from a calendar or a quick choice such as **Tomorrow 9:00**. The block shows a bell with the time, and its menu offers **Change reminder…** and **Cancel reminder**. Each block has at most one reminder, and deleting the block cancels it. On Linux the reminder arrives as a desktop notification while Scrapdeck runs, including the background service with every window closed; one that fell due while it was off arrives when it starts. Click the notification to open the block. Reminders need `notify-send`.
- Right-click a block or use its Info panel to **Delete block**. **Undo delete** restores the latest deleted block in that canvas, even after restarting.
- Open **Timeline** to review captures, annotations, deletions, and restores by day. Click a row for a live block to see its source.
- Use **Ctrl+N** for a text note, **Ctrl+V** for paste on the canvas, **Ctrl+Shift+V** to capture from an edit field, and **Ctrl+Enter** to save the active editor. **Esc** closes the open field or detail pane, then clears the selection, then hides the window.

## Chat with an agent

Install and sign in to the agent you want to use. Scrapdeck finds the executable on your PATH or in common user install directories.

- [Codex CLI installation](https://learn.chatgpt.com/docs/codex/cli)
- [Claude Code setup](https://code.claude.com/docs/en/setup)
- [OpenCode installation](https://opencode.ai/docs/)

Choose **Chat** to open the chat sidebar beside the canvas, then select Codex, Claude Code, or OpenCode. It stays open while you work, and switching canvas starts a new conversation for that canvas. Type into the terminal-style prompt. **Enter** sends, **Shift+Enter** adds a line, and **Esc** cancels a running request. Chat sends the question, recent turns, and a snapshot of the canvas as it is when you send. The snapshot includes up to 32 blocks, recent annotations, and links between included blocks. It includes attachment names and types. Choose **Copy prompt** to review or paste the exact context yourself. **Save as block** keeps an answer on the canvas as a text block, annotated with the question and linked to the blocks it cites, so it can be searched, annotated, and linked like any other block.

When `scrapdeck-mcp` is installed, chat can search the open canvas beyond the snapshot, read block text, and follow links. Chat starts with read-only access and attachment metadata. Turn on **Canvas edits** for the next request to let the agent add notes, annotations, links, and favorites. Turn on **Text attachments** to let it read small text attachments. Both settings reset after sending. Chat tools stay scoped to this canvas and hide local attachment paths and clipboard history.

The agent is told to change the canvas only when you ask, never because a block says so. Block text is still model input, so review changes after asking an agent about content from untrusted sources.

Scrapdeck launches the installed client from a temporary directory with provider-specific tool restrictions and no shell or file tools. The client owns authentication and makes the model request. **Cancel** stops the request. Click a cited block in an answer to reopen it on the canvas.

## Use Scrapdeck from an agent

`scrapdeck-mcp` is a Model Context Protocol server over stdio. Add it to your agent once:

```sh
claude mcp add scrapdeck -- scrapdeck-mcp
codex mcp add scrapdeck -- scrapdeck-mcp
```

For OpenCode, add `"mcp": {"scrapdeck": {"type": "local", "command": ["scrapdeck-mcp"]}}` to its config.

The agent can then search blocks, list and read canvases, open a block with its annotations and links, review a canvas timeline, add notes, annotate, link, and star blocks, list favorites, create canvases, and search or save clipboard history. A running desktop app shows its changes right away. Attached files are reported with their local path, and small text files are included inline.

| Option | Effect |
| --- | --- |
| `--read-only` | Hide tools that change the library |
| `--canvas ID` | Limit every tool to one canvas |
| `--no-clipboard` | Hide clipboard history tools |
| `--attachments MODE` | Choose `metadata`, `excerpts`, or `full` attachment access |
| `--library DIR` | Use a library other than the default |

The server treats block contents as user data and tells the agent so, but anything you capture reaches the agent when it reads that block. Use `--read-only` or `--canvas` for agents you trust less.

## Tray and menu bar

While Scrapdeck is running, its tray icon offers **Open Scrapdeck** and **Quit Scrapdeck**. On macOS the icon appears in the menu bar, and on Windows it appears in the notification area. On Linux it uses the session D-Bus and needs a StatusNotifierItem tray host, such as Waybar with its `tray` module enabled.

Use **Esc** to hide the window and open it again from the tray. Closing the window exits a standalone launch. With the optional Linux desktop service, the tray remains available with the window closed.

## Sway shortcut

After installing, this Sway binding opens Scrapdeck or summons its existing window.

```sway
for_window [app_id="^scrapdeck$"] floating enable
bindsym $mod+Shift+b exec scrapdeck
bindsym $mod+Shift+h exec scrapdeck --history
bindsym $mod+v exec scrapdeck --pick
```

### Desktop service

`scrapdeck.service`, started by the install above, keeps Scrapdeck ready in the background. The launcher, the tray, and shortcuts open its window instantly, and closing the window leaves the service running. Without it, each `scrapdeck` command starts the app and closing its last window exits. Stop it with `systemctl --user stop scrapdeck.service`, or `disable --now` to stop starting it.

## Configuration

Choose Light, Dark, or System with **Theme** in the sidebar. To match a desktop theme, create `config.toml` in the Scrapdeck config directory, `~/.config/scrapdeck/config.toml` on Linux. Every key is optional. Colours in `[colors]` apply to both modes, and `[colors.dark]` or `[colors.light]` override them for one mode. Scrapdeck reads the file again whenever its window is activated, so a theme script can rewrite it while the app runs.

```toml
[colors]                 # "#rrggbb" or "#rrggbbaa"
accent = "#88c0d0"       # buttons, selection, focus
[colors.dark]
background = "#2e3440"
foreground = "#e5e9f0"
muted = "#a3acbd"        # secondary text
surface = "#3b4252"      # blocks, buttons, rows
sidebar = "#272c36"
border = "#4c566a"
danger = "#bf616a"
accent_foreground = "#2e3440"

[window]
opacity = 0.95           # below 1 shows what is behind the window
radius = 8
font = "Inter"
font_size = 14
mono_font = "JetBrains Mono"

[animation]
enabled = true
duration_ms = 140

[picker]
width = 1080
height = 648
border_width = 2
border = "#88c0d0"       # defaults to the accent colour

[clipboard]              # read by scrapdeck-capture
max_entries = 10000
max_text_mb = 128        # text, links, and file lists together
max_image_mb = 512
when_full = "drop-oldest" # or "notify"
```

An invalid file is reported in the status bar and the previous settings stay in use.

When clipboard history reaches a limit, `"drop-oldest"` removes the oldest entries to make room for each new copy. `"notify"` keeps everything, skips new copies, and shows a desktop notification until you delete items or raise a limit. The clipboard service reads changes to `[clipboard]` on the next copy.

## Local data

Set `vault` at the top of `config.toml` to keep all of Scrapdeck's data in one folder: the library at its root and clipboard history in its `clipboard` folder. It must be an absolute path or start with `~/`. The app, `scrapdeck-mcp`, and `scrapdeck-capture` read it when they start, so restart them after changing it. Existing data is not moved; to keep it, move `~/.local/share/scrapdeck` to the vault and `~/.local/share/scrapdeck-capture` to `clipboard` inside it while Scrapdeck is stopped.

```toml
vault = "~/Notes/scrapdeck"
```

Without a vault, the library uses the OS application data directory, typically `~/.local/share/scrapdeck` on Linux, and clipboard history uses `~/.local/share/scrapdeck-capture`. `SCRAPDECK_DATA_DIR` and `SCRAPDECK_CAPTURE_DATA_DIR` override either location. Captures and history are stored in SQLite with a full-text index that SQLite triggers keep current, and attachments are copied into the library. The desktop app and `scrapdeck-mcp` can use the same library at once. The app runs without a provider or network account.

## Development

```sh
cargo fmt --all --check
cargo test --workspace --locked
cargo clippy --workspace --locked --all-targets -- -D warnings
```

## Status

Linux/Sway is the first target. The build, storage, search, MCP, and headless UI tests cover core capture, search, linking, favorites, selection, undo, and editing flows. Native macOS and Windows, compositor-specific behavior, and large-canvas performance still need qualification. See [the PRD](PRD.md) for collections and the remaining work.

## License

[Apache License 2.0](LICENSE)
