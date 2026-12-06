# Scrapdeck product requirements

- **Status** — Draft for review
- **Initial target** — Linux x86-64 on Sway/Wayland
- **Planned desktop support** — Additional Linux sessions, macOS, and Windows, qualified individually

## Product

Scrapdeck combines a local clipboard manager with a desktop scratchpad. Find and reuse something you copied in **History**, or save it to a canvas in **Workspace** to annotate it, relate it to other blocks, and use it as context for an agent.

A **collection** groups canvases and appears in the sidebar. A **canvas** is a named workspace with an optional description. A **card** is a canvas block that holds a capture and its optional annotation. A **link** connects two cards and can describe how they relate. A **timeline event** records an action Scrapdeck observed, such as saving a capture, revising an annotation, or moving a card between canvases. The canvas shows the current arrangement and relationships. The timeline preserves the history and lets a reader distinguish recorded actions from an agent's interpretation.

Obsidian Canvas already provides spatial notes and attachments. Eagle already provides quick multimedia collection. Scrapdeck should prove that its combination of quick capture, recorded context, and source-linked retrieval earns repeat use. Run a one-week trial on one active project. Record capture friction, try five real retrieval or chronology questions, and check that at least four answers lead back to the right evidence before expanding media support. [Obsidian Canvas](https://obsidian.md/help/Plugins/Canvas) · [Eagle capture features](https://en.eagle.cool/support/desktop/collect)

## Phases

### Next milestone. Separate the capture service and desktop

- Build a standalone per-user clipboard service with its own executable and dependency graph. Start with the regular clipboard on Sway/Wayland through an event-driven data-control backend. The service runs with the desktop app closed and owns restored clipboard data until the clipboard changes. Recognize a restore so it does not add a duplicate history entry. Define a backend boundary for future macOS, Windows, and other Linux sessions. [Wayland data-control protocol](https://wayland.app/protocols/ext-data-control-v1)
- Record text, URLs, and local file paths first. Import file bytes when the user saves a path to a canvas. Bound each capture, pending reads, and total history storage. Store original PNG bytes on Wayland and X11, with bounded transfers and small previews fetched on demand. Make history recording opt-in, expose pause and clear controls, and skip entries explicitly marked sensitive where the platform supplies that signal. Keep clipboard payloads out of logs.
- Give the service its own local history store and a versioned, same-user API over a permission-restricted Unix socket. Start with status, paged list and search, fetch by stable ID, restore to clipboard, and delete. List and search return timestamps, types, and short previews. Payloads are fetched separately. Use a thin CLI over that API so Rofi can display results and restore the selected ID without launching GPUI. [Rofi script mode](https://davatorium.github.io/rofi/current/rofi-script.5/)
- Add two desktop views. **History** uses the service API to find, copy, or delete an item, and a clipboard sidebar on the canvas lets the user drag items onto it. **Workspace** keeps the existing spaces, canvases, annotations, relationships, timeline, agent chat, and desktop tray. Saving copies the selected payload into the workspace library so history expiry cannot invalidate a block. Existing canvas records stay in the workspace library.
- **Exit gate** — With the GPUI process closed on Sway, copy from two other apps, list and search through the CLI and Rofi, and paste a restored item after the CLI exits. Open the desktop History view and verify it lists the same entries. Save an item to a canvas, remove its history entry, and verify the block still works. Measure release service RSS and idle wakeups with a populated history and confirm the capture package builds without GPUI or graphics dependencies.

### 0. Validate the desktop stack

- Build a disposable Rust/GPUI spike with a reusable window, one text field, clipboard paste, and a file drop target. Pin the candidate GPUI revision and Rust toolchain, and document their licenses and native build requirements.
- On Sway, validate a compositor-bound launcher command, single-instance activation, and dismiss back to the previous app. Test launches with the window hidden, visible, and on another workspace. Verify paste and drag from a real browser and file manager.
- Build a minimal window on macOS and Windows early. Record blockers for native windowing, IME, drag-and-drop, and packaging before committing to framework-specific components.
- **Exit gate** — Sway passes the capture loop, a release build has baseline measurements, and the team can explain any target that needs platform work. Revisit the GPUI choice if the spike exposes a blocker in the core workflow.

### 1. Deliver fast capture and durable storage

- Start in an Inbox. Summon the same window and use paste, drop, a file picker, or a direct text entry. Save plain text, HTTP(S) links, clipboard images, and regular files of any type. Keep pasted URLs usable without fetching them. Preserve original file bytes, names, and detected types. Show an image preview for common raster formats, and use the system app to open other files and media.
- Show immediate capture feedback, then a durable saved state. Keep the window usable while files copy and show per-file results for multi-file drops. Make annotation a follow-up action. Save the capture even if the user dismisses the window before adding an annotation.
- **Exit gate** — Capture works offline. A pasted screenshot and a dropped file survive restart, and the dropped file still opens after removal of its source. A failed or interrupted import leaves existing captures intact and gives a clear outcome.

### 2. Add collections, canvases, and themes

- List collections in the sidebar. Create and rename collections and canvases, edit their descriptions, and open canvases from their collection. Restore the most recently used canvas on summon. Migrate existing spaces to canvases in a default collection and preserve Inbox, IDs, captures, positions, and timeline history.
- Pan and zoom around the pointer, with keyboard zoom, reset, and fit-to-content controls. Remember each canvas's viewport. Place drops at the pointer and keyboard captures in a predictable visible slot at every zoom level. Support moving cards within or between canvases and locating them from the timeline. Provide delete with an undo path and a way to permanently remove a capture and its library history.
- Connect two cards on a canvas and optionally label the relationship. Follow a link to its other card, and edit or remove links. Keep links attached when cards move on the canvas. Handle endpoint removal or transfer explicitly so the canvas never shows a dangling link and undo can restore a removed relationship.
- Follow Slate's theme model with semantic colors, named light and dark presets, and a system appearance option. Apply the chosen theme consistently to the sidebar, canvas, cards, links, editors, and focus states. Switch without restarting and remember the preference independently of the library.
- Show captures, annotation revisions, and moves between canvases in a per-canvas timeline, with original and current context where applicable. Keep prior annotations available. Store the card's final position once per drag. Show times in the user's locale, with exact time and offset available on inspection.
- Keep controls quiet during capture. Support keyboard navigation, usable focus states, screen-reader labels, text selection, and IME. Make annotation easy to start and clearly indicate save state.
- **Exit gate** — A week of mixed captures remains usable across canvases. Restart preserves positions, links, viewport, theme, annotations, and event order. Moving a card preserves its identity and history. A timeline entry can jump to its card or show that its capture is in the trash. Permanent deletion removes its content and history from the active library. Pass the large-canvas checks below.

### 3. Add search and agent retrieval

- Search collections and canvases locally by name or description. Show the parent collection for canvas matches, distinguish same-name canvases, and open the selected result. Test description-only matches, Unicode, and search after editing names or descriptions.
- Search locally by capture text, title or filename, URL, and annotation, with canvas, date, and type filters. Results open the corresponding card and give enough context to identify it. *Started:* an FTS5 index kept current by SQLite triggers backs a Ctrl+K palette across canvases and the MCP `search_blocks` tool. Filters by date and type remain.
- Expose the library to agents through `scrapdeck-mcp`, a stdio MCP server built on the same core query layer as the desktop. Tools search, read canvases and blocks with links, add notes, annotate, link, and reach clipboard history. `--read-only`, `--canvas`, and `--no-clipboard` limit what a client can see or change. A running desktop reloads when a tool writes.
- Add **Ask this canvas** with Codex first. The user can narrow scope by selection or time range, review the context scope, and submit or cancel. Include labels and linked cards within that scope as relationship context. Show any linked cards proposed for inclusion outside the selection so the user can approve them explicitly before submission. Answers cite stable card IDs and relevant event timestamps. Clicking a citation opens the source. Show when evidence is missing or when an attachment's contents were outside the available context.
- Give each completed agent response a **Save as block** action. Save the response text as a normal block on the conversation’s canvas and retain links to the cited blocks. The saved response can be searched, annotated, and linked like other blocks and stays available after the chat closes.
- **Exit gate** — Search meets the performance budget. Verify answer citations on a fixed set of questions with known sources, including a moved card, annotation revisions, a question with missing evidence, and a misleading instruction inside a capture. Save an answer as a block, restart Scrapdeck, and verify that search finds the answer and its source links still open the cited blocks. Complete the one-week product trial before expanding the integration.

### Block reminders

- Add **Remind me** to the block context menu. Choose a date and time in the local time zone. Show the scheduled time on the block and allow rescheduling or cancellation. Support one pending reminder per block.
- Store reminders in the library by stable block ID and UTC due time. The Linux user service `scrapdeck.service` delivers a desktop notification even with all Scrapdeck windows closed. Clicking the notification opens the block on its current canvas.
- Deliver overdue reminders on resume, service restart, or the next graphical session. Deleting a block cancels its pending reminder.
- **Exit gate** — On Sway, schedule a reminder, close the workspace, and verify that the notification opens the correct block. Repeat across suspend and service restart. Verify that rescheduling, cancellation, and block deletion suppress the original reminder.

### 4. Qualify cross-platform releases and add Claude Code and OpenCode

- Qualify the platform matrix below with native, packaged builds. Ship a portable export and verify backup and restore between supported operating systems.
- Add Claude Code and OpenCode through the same scoped retrieval contract and provider picker. Validate installed-client discovery from GUI launches, first-run auth, cancellation, and clear errors for missing or incompatible clients.
- **Exit gate** — A platform can be marked supported when its normal installation path passes the capture, performance, accessibility, and portability checks. A provider can be shipped on that platform when its data boundary and subprocess lifecycle are verified there.

### 5. Expand searchable media based on use

- Prioritize text extraction from PDFs, OCR for screenshots, and audio/video transcripts in the order supported by the trial. Keep extraction optional and asynchronous. Preserve source page numbers, bounding regions, or time offsets so search and citations can take users to the relevant part.
- Keep filesystem imports and previews useful when extraction is unavailable or fails. Decide separately whether rich clipboard formats, browser clipping, and inline media playback merit product work.
- **Exit gate** — Each enabled extractor improves retrieval on a representative fixture, preserves the original bytes, and meets capture responsiveness budgets during processing.

## Architecture and data integrity

| Boundary | Responsibilities |
| --- | --- |
| Capture service | Observe clipboard changes, store and search recent clipboard history, and restore selections. Own clipboard platform backends and the local API. |
| GPUI desktop | History client, workspace, window state, focus, input, timeline, and search UI. Own the desktop tray. Keep GPU and platform types out of domain records. |
| Desktop platform adapter | Activation, global shortcuts, single-instance handoff, explicit paste, drop formats, file picker, opening files, application directories, and agent executable discovery. Normalize OS inputs at the boundary. |
| Rust core and storage | Own capture, annotation, movement, deletion, and query semantics. Use an embedded SQLite library, managed attachments, and a versioned schema. Keep local capture and retrieval usable without a provider. |
| Background jobs | Copy and validate attachments, generate thumbnails, and run extraction and agent requests. Use bounded queues and explicit cancellation. Capture confirmation and interface events have priority over background jobs. |
| Agent adapter | Assemble bounded, source-linked context using the same local query layer as the desktop. Translate it to provider requests and map output citations back to existing captures. |
| Agent tools | `scrapdeck-mcp` serves the core query layer over MCP. In-app chat passes each provider an instance scoped to the open canvas that can read, add notes, annotate, link, and star, but not delete. |

Use stable IDs for collections, canvases, cards, links, events, and attachments. Keep the current card and its corresponding history update in the same SQLite transaction. Record the capture wall-clock time in UTC at the input boundary, and assign a stable database sequence at commit for replay and tie-breaking. Use the recorded capture time for display chronology, including imports that complete out of order. Record original source timestamps only when available and label them separately.

Stream imports into a staging area on the same filesystem as managed attachments. Finalize bytes before committing a saved-card record. Use internally generated relative attachment keys and store display names separately. Reconcile incomplete imports and unreferenced files safely at startup, with recovery checks that cover a process crash between file finalization and database commit. Define deletion across the card, history, index, and cached derivatives, with a documented undo retention window. Verify disk-full behavior, cancellation, and restart at each commit boundary.

Keep writes ordered within each process: the desktop queues them on one background writer, and the MCP server handles one request at a time. The two processes share the library through SQLite locking with a busy timeout, short transactions, and a read-only connection for queries. Start with SQLite WAL on local storage, short transactions, a bounded checkpoint policy, and a SQLite-aware backup for a consistent database snapshot. Pair the snapshot with its referenced attachments. Verify a restored backup before replacing an existing library. Use Markdown and versioned JSON for human and agent export, with relative attachment references and explicit UTC timestamps. Keep the search index and thumbnails rebuildable. Live sync, shared editing, and remote library locations are outside the initial release. [SQLite WAL](https://sqlite.org/wal.html) · [SQLite Online Backup](https://sqlite.org/backup.html) · [SQLite FTS5](https://sqlite.org/fts5.html)

## Performance budgets

These are proposed release targets. Phase 0 establishes the baseline on the actual development machine and records the hardware, GPU driver, OS, display scale, dataset, and release build. Revisit a target explicitly if the baseline requires it.

| Metric | Initial target | Measurement |
| --- | --- | --- |
| Warm summon | p95 ≤ 150 ms | Shortcut to a visible, focused window while resident and hidden |
| Cold launch | p95 ≤ 800 ms | Process start to a usable canvas on local SSD |
| Capture feedback | p95 ≤ 100 ms | Paste or drop to a visible pending or saved card |
| Small durable capture | p95 ≤ 250 ms | Paste to saved state for text up to 64 KiB, including commit |
| Canvas interaction | p95 frame time ≤ 16.7 ms | Pan, zoom, and drag at 60 Hz in a 500-card canvas with about 50 cards visible. Report missed frames. |
| Local search | p95 ≤ 150 ms | Query dispatch to first visible page over 10,000 mixed text and attachment-metadata cards |
| Hidden idle | ≤ 120 MiB process RSS and < 1% of one CPU core | Resident measurement after warm-up over 60 seconds; report GPU resource use separately where available |
| Clipboard service idle | Proposed ≤ 20 MiB RSS, with no clipboard polling on Sway | Release service with the desktop closed. Measure RSS, CPU, and wakeups over 60 seconds with populated history. |
| Agent launch | p95 ≤ 250 ms app overhead | Submit to context preparation and subprocess start on the search fixture; separately report provider latency |

Measure latency across at least 30 runs per target session using native graphics. Test responsiveness while importing a 1 GiB file, browsing thumbnails, and running retrieval. Measure the release package size per platform and set a size budget after Phase 0. Use viewport culling and cached thumbnails for the canvas, paged timeline and search results, streaming file copies, and byte-bounded caches. Keep disk I/O, indexing, media decoding, and provider waits off the UI thread. Idle work should be driven by actual events.

### Large-canvas tests

- Generate reproducible mixed-card fixtures for the 500-card performance budget and a proposed 5,000-card stress case. Include images, dense groups of links, widely spaced cards, and links that cross the viewport while both endpoints are offscreen.
- Automate zoom and coordinate checks for card selection, dragging, and drops. Verify link hit testing, navigation to offscreen cards, and restoration of positions, links, and viewport after restart.
- Run native release benchmarks for opening the canvas, panning, zooming out, dragging, and following links. Record frame times, missed frames, and peak memory for each fixture. Check that rendering work follows what is visible and that navigation stays usable in the stress case.

## Desktop compatibility

| Target | Qualification |
| --- | --- |
| Linux x86-64, Sway/Wayland | First supported target. Use a compositor-bound command to summon. Verify clipboard image and URI/file drops, focus return, and workspaces on multiple monitors. |
| Linux x86-64, GNOME and KDE Wayland | Test each session. Use the Global Shortcuts portal where the backend supports the required activation flow. Provide a desktop shortcut or launcher command as the fallback, and report when the compositor denies a focus request. |
| Linux x86-64, X11 | Test shortcut conflicts, activation, clipboard ownership, and drag-and-drop with native X11 clients. |
| macOS Apple silicon | Verify a signed, notarized app bundle. Test Finder drops, pasteboard images, Cmd shortcuts, AppKit activation, Dock reopen, multiple displays, and GUI launch with a different environment from the terminal. |
| Windows x86-64 | Verify a signed installer and a clean install on a supported Windows release. Test Explorer drops, clipboard formats, Win32 hotkey conflicts, foreground activation, mixed-DPI displays, and cancellation of agent child processes. |

For every supported row, verify native Unicode and IME input, keyboard-only operation, screen-reader controls, paths with spaces and non-ASCII names, restart recovery, and a platform-to-platform export/restore. Maintain a tested OS and architecture list with each release. [XDG Global Shortcuts](https://flatpak.github.io/xdg-desktop-portal/docs/doc-org.freedesktop.portal.GlobalShortcuts.html) · [AppKit activation](https://developer.apple.com/documentation/appkit/nsapplication/activate()) · [Win32 RegisterHotKey](https://learn.microsoft.com/en-us/windows/win32/api/winuser/nf-winuser-registerhotkey)

## Agent data boundary

In-app chat gives the provider `scrapdeck-mcp` scoped to the open canvas, with clipboard tools hidden, alongside the snapshot. Its write tools only add notes, annotations, links, and favorites, and the prompt limits changes to explicit user requests. Agents a user connects to `scrapdeck-mcp` directly get the scope that user chooses with its options. Use the supported non-interactive Codex, Claude Code, and OpenCode interfaces and let the installed client own its authentication. Capture, indexing, previews, and local search operate offline. Automatic clipboard history stays local. Only blocks explicitly saved to a canvas are eligible for that canvas's agent context. An explicit Ask action can send the question and scoped excerpts to the selected provider. Show the provider, selected canvas, cards, links, and whether attachment excerpts are included. Default to the current canvas and require explicit inclusion of attachment contents. When a card moved across canvases, omit historical excerpts associated with canvases outside the approved scope. Apply a context budget and report when selection or truncation limits the answer.

Keep the agent's working area separate from the library. Pass only the approved context as data. Treat captured content and provider output as untrusted. Prevent unrestricted filesystem access, shell access, unrelated MCP tools, and library writes for this read-only retrieval workflow. Validate the boundary for each client and platform, including inherited settings, shared background services, and integrations. If a headless client cannot enforce the boundary, use the scoped context export as a supported handoff while evaluating a constrained adapter. Keep diagnostics free of captured text, answers, and credentials. [Codex non-interactive mode](https://learn.chatgpt.com/docs/non-interactive-mode) · [Claude Code programmatic mode](https://code.claude.com/docs/en/headless) · [OpenCode CLI](https://opencode.ai/docs/cli/)
