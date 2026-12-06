# Scrapdeck

Scrapdeck is a local-first desktop scratchpad built with Rust and GPUI. Paste a thought or screenshot, drop in a file, add an optional note, and get back to what you were doing. Give each project its own canvas and revisit what you saved in its timeline.

## Getting started

Start from a local checkout. The GitHub repository uses SHA-256, so use Git 2.30 or newer to clone it.

```sh
git clone https://github.com/dborovcanin/scrapdeck.git
cd scrapdeck
cargo run --locked
```

The repository pins Rust in `rust-toolchain.toml`. On Linux, build with a C toolchain, `pkg-config`, and the fontconfig and xkbcommon development packages. The desktop needs a working Wayland or X11 session and a compatible graphics driver. The file picker uses the desktop portal on Linux.

## Capture and revisit

- Use **New text** for a note, **Paste** for a clipboard capture, or drop files onto the canvas. An image card can show a preview. **Open attachment** hands the stored copy to the system app.
- Click a card to add and save an annotation. Drag cards to arrange them. Use **Timeline** to see captures and annotation revisions.
- Use **Ctrl+N** for a text note, **Ctrl+V** for paste on the canvas, **Ctrl+Shift+V** to capture from an edit field, and **Ctrl+Enter** to save the active editor. Use **Esc** to close the detail pane, then hide the window.

## Sway shortcut

On Sway, build with `cargo build --release --locked` and put the executable on your `PATH`. An example binding opens the app or summons the existing window.

```sway
for_window [app_id="^scrapdeck$"] floating enable
bindsym $mod+Shift+b exec scrapdeck
```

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
