use super::{Capture, IconName, Workspace, button, clipboard_text, icon_button};
use crate::store::Store;
use chrono::{DateTime, Local, Utc};
use gpui::prelude::*;
use gpui::*;
use gpui_component::Icon;
use gpui_component::{
    ActiveTheme as _,
    input::{Input, InputEvent, InputState},
};
use scrapdeck_capture::{Command, Entry, Kind, Reply, exchange, request};
use std::{
    collections::{HashMap, HashSet},
    sync::Arc,
    time::Duration,
};

pub(super) struct HistoryView {
    pub(super) open: bool,
    pub(super) query: Entity<InputState>,
    pub(super) entries: Vec<Entry>,
    selected: usize,
    /// Image thumbnails by entry ID. `None` marks one the service could not provide.
    pub(super) thumbnails: HashMap<i64, Option<Arc<Image>>>,
    thumbnail_generation: u64,
    pub(super) next: Option<i64>,
    pub(super) recording: Option<bool>,
    generation: u64,
    pub(super) busy: bool,
    changing: bool,
    clear_confirmation: bool,
    pub(super) message: Option<(bool, String)>,
    pub(super) scroll: ScrollHandle,
    /// Entries chosen with Space or Ctrl+click for a bulk action.
    marked: HashSet<i64>,
    /// Holds the keyboard while moving through the list, so Space marks instead of typing.
    list_focus: FocusHandle,
}

impl HistoryView {
    pub(super) fn new(window: &mut Window, cx: &mut Context<Workspace>) -> Self {
        let query =
            cx.new(|cx| InputState::new(window, cx).placeholder("Search clipboard history"));
        cx.subscribe_in(&query, window, |this, _, event, window, cx| {
            if (this.history.open || this.clipboard_open) && matches!(event, InputEvent::Change) {
                this.load_history(None, Duration::from_millis(180), window, cx);
            }
        })
        .detach();
        Self {
            open: false,
            query,
            entries: Vec::new(),
            selected: 0,
            thumbnails: HashMap::new(),
            thumbnail_generation: 0,
            next: None,
            recording: None,
            generation: 0,
            busy: false,
            changing: false,
            clear_confirmation: false,
            message: None,
            scroll: ScrollHandle::new(),
            marked: HashSet::new(),
            list_focus: cx.focus_handle(),
        }
    }
}

/// Whether a list is scrolled close enough to its end to load the next page: within one and a
/// half list heights, so the page arrives before the end comes into view. A list too short to
/// scroll counts as at its end.
pub(super) fn near_end(scroll: &ScrollHandle) -> bool {
    let ahead = (scroll.bounds().size.height * 1.5).max(px(600.));
    -scroll.offset().y >= scroll.max_offset().y - ahead
}

/// How long after a page arrives its rows have been laid out, so [`near_end`] measures them.
pub(super) const LAYOUT_DELAY: Duration = Duration::from_millis(100);

/// Reads a clipboard entry from the capture service as blocks to add.
fn fetch(id: i64) -> anyhow::Result<Vec<Capture>> {
    match exchange(Command::Get { id }, &[])? {
        (Reply::Text { text }, _) => Ok(clipboard_text(text)),
        (Reply::Png { .. }, bytes) => Ok(vec![Capture::Image(Image::from_bytes(
            ImageFormat::Png,
            bytes,
        ))]),
        _ => anyhow::bail!("Unexpected response from clipboard service"),
    }
}

/// Adds a clipboard entry below the blocks of the last open canvas, without a window,
/// and returns that canvas's name.
pub fn add_to_canvas(store: &Store, id: i64) -> anyhow::Result<String> {
    append(store, fetch(id)?)
}

fn append(store: &Store, entries: Vec<Capture>) -> anyhow::Result<String> {
    let (canvas, name) = store.capture_canvas()?;
    let at = Utc::now();
    let captures = entries
        .into_iter()
        .map(|entry| {
            let id = uuid::Uuid::new_v4();
            let content = entry.into_content(store, id)?;
            Ok((id, content))
        })
        .collect::<anyhow::Result<Vec<_>>>()?;
    store.append_captures(canvas, at, captures)?;
    Ok(name)
}

impl Workspace {
    pub(super) fn open_history(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.history.open = true;
        self.history.message = None;
        self.history
            .query
            .update(cx, |query, cx| query.focus(window, cx));
        self.load_history(None, Duration::ZERO, window, cx);
    }

    fn close_history(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.history.open = false;
        self.history.generation += 1;
        self.history.entries.clear();
        self.history.thumbnails.clear();
        self.history.thumbnail_generation += 1;
        self.history.clear_confirmation = false;
        self.history.marked.clear();
        self.focus.focus(window, cx);
        if self.clipboard_open {
            self.load_history(None, Duration::ZERO, window, cx);
        }
        cx.notify();
    }

    pub(super) fn load_history(
        &mut self,
        before: Option<i64>,
        delay: Duration,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.history.generation += 1;
        let generation = self.history.generation;
        self.history.busy = true;
        if before.is_none() {
            self.history.next = None;
            self.history.entries.clear();
            self.history.selected = 0;
            self.history.marked.clear();
            self.history.thumbnail_generation += 1;
            self.history.scroll.set_offset(point(px(0.), px(0.)));
        }
        let query = self.history.query.read(cx).value().to_string();
        let timer = cx.background_executor().timer(delay);
        cx.spawn_in(window, async move |this, cx| {
            if !delay.is_zero() {
                timer.await;
            }
            if !this
                .update(cx, |this, _| this.history.generation == generation)
                .unwrap_or(false)
            {
                return;
            }
            let result = cx
                .background_spawn(async move { request(Command::List { query, before }) })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                let history = &mut this.history;
                if history.generation != generation {
                    return;
                }
                history.busy = false;
                match result {
                    Ok(Reply::Page {
                        entries,
                        next_before,
                        recording,
                        ..
                    }) => {
                        history.entries.extend(entries);
                        history.next = next_before;
                        history.recording = Some(recording);
                        if history.message.as_ref().is_some_and(|(failed, _)| *failed) {
                            history.message = None;
                        }
                    }
                    Ok(_) => {
                        history.message =
                            Some((true, "Unexpected response from clipboard service".into()))
                    }
                    Err(error) => {
                        history.recording = None;
                        history.message = Some((true, error.to_string()));
                    }
                }
                this.load_thumbnails(window, cx);
                cx.notify();
            });
            // Keep loading while the list is too short to reach its end by scrolling.
            cx.background_executor().timer(LAYOUT_DELAY).await;
            let _ = this.update_in(cx, |this, window, cx| this.load_more_history(window, cx));
        })
        .detach();
        cx.notify();
    }

    /// Loads the next page when History or the clipboard sidebar is scrolled near its end.
    pub(super) fn load_more_history(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let history = &self.history;
        if (history.open || self.clipboard_open)
            && let Some(before) = history.next.filter(|_| !history.busy)
            && near_end(&history.scroll)
        {
            self.load_history(Some(before), Duration::ZERO, window, cx);
        }
    }

    /// Reloads the list when something is copied or removed while History or the clipboard
    /// sidebar shows it. The service reports a change count, so this costs one small request a
    /// second while either is open.
    pub(super) fn watch_history(window: &mut Window, cx: &mut Context<Self>) {
        cx.spawn_in(window, async move |this, cx| {
            let mut seen = None;
            loop {
                cx.background_executor().timer(Duration::from_secs(1)).await;
                let Ok(visible) =
                    this.update(cx, |this, _| this.history.open || this.clipboard_open)
                else {
                    return;
                };
                if !visible {
                    continue;
                }
                let changes = cx
                    .background_spawn(async {
                        match request(Command::Status) {
                            Ok(Reply::Status { changes, .. }) => Some(changes),
                            _ => None,
                        }
                    })
                    .await;
                if seen.is_some()
                    && changes.is_some()
                    && changes != seen
                    && !this
                        .update_in(cx, |this, window, cx| this.refresh_history(window, cx))
                        .unwrap_or(false)
                {
                    continue;
                }
                seen = changes.or(seen);
            }
        })
        .detach();
    }

    /// Refreshes through the last loaded entry so later-page selections survive.
    fn refresh_history(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        if self.history.busy {
            return false;
        }
        self.history.busy = true;
        self.history.generation += 1;
        let generation = self.history.generation;
        let query = self.history.query.read(cx).value().to_string();
        let through = self.history.entries.last().map(|entry| entry.id);
        cx.spawn_in(window, async move |this, cx| {
            let result = cx
                .background_spawn(async move {
                    let mut before = None;
                    let mut entries = Vec::new();
                    loop {
                        let Reply::Page {
                            entries: page,
                            next_before,
                            recording,
                            ..
                        } = request(Command::List {
                            query: query.clone(),
                            before,
                        })?
                        else {
                            anyhow::bail!("Unexpected clipboard list reply");
                        };
                        entries.extend(page);
                        if through
                            .is_none_or(|id| entries.last().is_some_and(|entry| entry.id <= id))
                            || next_before.is_none()
                        {
                            return anyhow::Ok((entries, next_before, recording));
                        }
                        before = next_before;
                    }
                })
                .await;
            let _ = this.update_in(cx, |this, window, cx| {
                let history = &mut this.history;
                if history.generation != generation {
                    return;
                }
                history.busy = false;
                let Ok((entries, next_before, recording)) = result else {
                    cx.notify();
                    return;
                };
                history.selected = history
                    .entries
                    .get(history.selected)
                    .map(|entry| entry.id)
                    .and_then(|id| entries.iter().position(|entry| entry.id == id))
                    .unwrap_or(0);
                let live: HashSet<_> = entries.iter().map(|entry| entry.id).collect();
                history.thumbnails.retain(|id, _| live.contains(id));
                history.marked.retain(|id| live.contains(id));
                history.entries = entries;
                history.next = next_before;
                history.recording = Some(recording);
                this.load_thumbnails(window, cx);
                cx.notify();
            });
        })
        .detach();
        true
    }

    /// Loads thumbnails for listed images one at a time, keeping those already loaded.
    fn load_thumbnails(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let history = &mut self.history;
        let missing: Vec<i64> = history
            .entries
            .iter()
            .filter(|entry| matches!(entry.kind, Kind::Image))
            .map(|entry| entry.id)
            .filter(|id| !history.thumbnails.contains_key(id))
            .collect();
        if missing.is_empty() {
            return;
        }
        history.thumbnail_generation += 1;
        let generation = history.thumbnail_generation;
        cx.spawn_in(window, async move |this, cx| {
            for id in missing {
                let image = cx
                    .background_spawn(async move {
                        let (reply, bytes) = exchange(Command::Thumbnail { id }, &[]).ok()?;
                        matches!(reply, Reply::Png { .. })
                            .then(|| Arc::new(Image::from_bytes(ImageFormat::Png, bytes)))
                    })
                    .await;
                let current = this.update(cx, |this, cx| {
                    let history = &mut this.history;
                    if history.thumbnail_generation != generation {
                        return false;
                    }
                    history.thumbnails.insert(id, image);
                    cx.notify();
                    true
                });
                if !current.unwrap_or(false) {
                    return;
                }
            }
        })
        .detach();
    }

    /// Starts the capture service in the background with this session's display.
    pub(super) fn start_capture(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if self.history.changing {
            return;
        }
        self.history.changing = true;
        self.history.message = Some((false, "Starting clipboard recorder…".into()));
        let started = cx.background_spawn(async { start_capture_service() });
        cx.spawn_in(window, async move |this, cx| {
            let result = started.await;
            if result.is_ok() {
                cx.background_executor()
                    .timer(Duration::from_millis(400))
                    .await;
            }
            let _ = this.update_in(cx, |this, window, cx| {
                this.history.changing = false;
                match result {
                    Ok(()) => {
                        this.history.message = None;
                        this.load_history(None, Duration::ZERO, window, cx);
                    }
                    Err(error) => this.history.message = Some((true, format!("{error:#}"))),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn move_history_selection(&mut self, down: bool, window: &mut Window, cx: &mut Context<Self>) {
        let selected = self.history.selected;
        if down && selected + 1 >= self.history.entries.len() {
            if let Some(before) = self.history.next.filter(|_| !self.history.busy) {
                self.load_history(Some(before), Duration::ZERO, window, cx);
            }
            return;
        }
        let next = if down {
            selected + 1
        } else {
            selected.saturating_sub(1)
        };
        if next != selected {
            self.history.selected = next;
            self.history.scroll.scroll_to_item(next);
            cx.notify();
        }
    }

    fn change_history(&mut self, command: Command, window: &mut Window, cx: &mut Context<Self>) {
        self.change_history_all(vec![command], window, cx);
    }

    /// Sends the commands in order, stopping at the first that fails.
    fn change_history_all(
        &mut self,
        commands: Vec<Command>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.history.changing || commands.is_empty() {
            return;
        }
        self.history.changing = true;
        self.history.clear_confirmation = false;
        let copied = matches!(commands[..], [Command::Restore { .. }]);
        let task = cx.background_spawn(async move {
            commands
                .into_iter()
                .try_for_each(|command| request(command).map(drop))
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.history.changing = false;
                match result {
                    Ok(_) if copied => {
                        this.history.message = Some((false, "Copied to clipboard".into()))
                    }
                    Ok(_) if this.history.open => {
                        this.history.message = None;
                        this.load_history(None, Duration::ZERO, window, cx);
                    }
                    Ok(_) => {}
                    Err(error) => this.history.message = Some((true, error.to_string())),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Marked entries in list order, or the highlighted one when none is marked.
    fn chosen_history(&self) -> Vec<i64> {
        let history = &self.history;
        if history.marked.is_empty() {
            return history
                .entries
                .get(history.selected)
                .map(|entry| entry.id)
                .into_iter()
                .collect();
        }
        history
            .entries
            .iter()
            .map(|entry| entry.id)
            .filter(|id| history.marked.contains(id))
            .collect()
    }

    fn mark_history(&mut self, index: usize, cx: &mut Context<Self>) {
        let Some(id) = self.history.entries.get(index).map(|entry| entry.id) else {
            return;
        };
        self.history.selected = index;
        if !self.history.marked.remove(&id) {
            self.history.marked.insert(id);
        }
        cx.notify();
    }

    fn delete_chosen_history(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let commands = self
            .chosen_history()
            .into_iter()
            .map(|id| Command::Delete { id })
            .collect();
        self.change_history_all(commands, window, cx);
    }

    /// Copies the text of every marked entry, one per line. Images are left out.
    fn copy_marked_history(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let ids = self.chosen_history();
        let task = cx.background_spawn(async move {
            let mut texts = Vec::new();
            let mut images = 0;
            for id in ids {
                match exchange(Command::Get { id }, &[])? {
                    (Reply::Text { text }, _) => texts.push(text),
                    _ => images += 1,
                }
            }
            anyhow::Ok((texts, images))
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                this.history.message = Some(match result {
                    Ok((texts, images)) if !texts.is_empty() => {
                        cx.write_to_clipboard(ClipboardItem::new_string(texts.join("\n")));
                        let mut message = format!("Copied {} items", texts.len());
                        if images > 0 {
                            message.push_str(&format!(", leaving out {images} images"));
                        }
                        (false, message)
                    }
                    Ok(_) => (true, "Images can only be copied one at a time.".into()),
                    Err(error) => (true, format!("{error:#}")),
                });
                cx.notify();
            });
        })
        .detach();
    }

    fn add_marked_history(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let ids = self.chosen_history();
        if ids.is_empty() || self.clipboard_saving || self.deleting_space || self.changing_deletion
        {
            return;
        }
        let canvas = self.space().id;
        let name = self.space().name.clone();
        let store = self.store.clone();
        self.clipboard_saving = true;
        self.reload_revision += 1;
        self.history.message = Some((false, format!("Adding {} to {name}…", ids.len())));
        let task = cx.background_spawn(async move {
            let mut cards = Vec::new();
            let mut completed = Vec::new();
            let mut failed = 0;
            let mut first_error = None;
            for id in ids {
                let result = fetch(id).and_then(|entries| {
                    let prepared = entries
                        .into_iter()
                        .map(|entry| {
                            let id = uuid::Uuid::new_v4();
                            let content = entry.into_content(&store, id)?;
                            anyhow::Ok((id, content))
                        })
                        .collect::<anyhow::Result<Vec<_>>>()?;
                    store.append_captures(canvas, Utc::now(), prepared)
                });
                match result {
                    Ok(added) => {
                        cards.extend(added);
                        completed.push(id);
                    }
                    Err(error) => {
                        failed += 1;
                        first_error.get_or_insert(error);
                    }
                }
            }
            (cards, completed, failed, first_error)
        });
        cx.spawn_in(window, async move |this, cx| {
            let (cards, completed, failed, error) = task.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.clipboard_saving = false;
                let added = cards.len();
                let active = this.space().id == canvas;
                if let Some(space) = this.spaces.iter_mut().find(|space| space.id == canvas)
                    && !cards.is_empty()
                {
                    this.undo.record(
                        canvas,
                        super::undo::Change::Add(cards.iter().map(|card| card.id).collect()),
                    );
                    space.cards.extend(cards);
                    if active && this.timeline.is_some() {
                        this.load_timeline(window, cx);
                    }
                }
                for id in completed {
                    this.history.marked.remove(&id);
                }
                let mut message = format!("Added {added} blocks to {name}");
                if let Some(error) = error {
                    message.push_str(&format!(". {failed} clipboard entries failed: {error}"));
                }
                this.history.message = Some((failed > 0, message));
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    /// Adds a clipboard entry to the open canvas, at `dropped` in canvas coordinates or in
    /// the next free slot.
    pub(super) fn add_clip(
        &mut self,
        id: i64,
        dropped: Option<Point<Pixels>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let space = self.space().id;
        let task = cx.background_spawn(async move { fetch(id) });
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            let _ = this.update_in(cx, |this, window, cx| {
                let Some(index) = this.spaces.iter().position(|item| item.id == space) else {
                    return;
                };
                match result {
                    Ok(entries) => {
                        this.capture(index, Utc::now(), entries, dropped, window, cx);
                    }
                    Err(error) => this.report(true, format!("{error:#}"), cx),
                }
            });
        })
        .detach();
    }

    pub(super) fn render_history(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = cx.theme().colors;
        let history = &self.history;
        div()
            .id("clipboard-history")
            .key_context("Scrapdeck")
            .on_action(
                cx.listener(|this, _: &super::OpenHistory, window, cx| {
                    this.open_history(window, cx)
                }),
            )
            .capture_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                let query = this.history.query.clone();
                let in_query = query.read(cx).focus_handle(cx).is_focused(window);
                let in_list = this.history.list_focus.is_focused(window);
                let keys = &event.keystroke;
                let modifiers = keys.modifiers;
                if !(in_query || in_list)
                    || modifiers.control
                    || modifiers.alt
                    || modifiers.platform
                {
                    return;
                }
                match (keys.key.as_str(), in_list) {
                    ("down", _) => {
                        this.history.list_focus.focus(window, cx);
                        this.move_history_selection(true, window, cx);
                    }
                    ("up", true) if this.history.selected == 0 => {
                        query.update(cx, |query, cx| query.focus(window, cx));
                    }
                    ("up", _) => this.move_history_selection(false, window, cx),
                    ("enter", _) => {
                        if let Some(entry) = this.history.entries.get(this.history.selected) {
                            this.change_history(Command::Restore { id: entry.id }, window, cx);
                        }
                    }
                    ("space", true) => this.mark_history(this.history.selected, cx),
                    ("delete", true) => this.delete_chosen_history(window, cx),
                    // Typing in the list goes back to the search field.
                    (_, true) => {
                        let Some(text) = keys
                            .key_char
                            .clone()
                            .filter(|text| !text.chars().any(char::is_control) && !text.is_empty())
                        else {
                            return;
                        };
                        query.update(cx, |query, cx| {
                            query.focus(window, cx);
                            query.insert(text, window, cx);
                        });
                    }
                    _ => return,
                }
                cx.stop_propagation();
            }))
            .on_action(cx.listener(|this, _: &super::Dismiss, window, cx| {
                if this.history.marked.is_empty() {
                    this.close_history(window, cx);
                } else {
                    this.history.marked.clear();
                    cx.notify();
                }
            }))
            .size_full()
            .flex()
            .flex_col()
            .bg(colors.background)
            .text_color(colors.foreground)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .px_5()
                    .py_3()
                    .bg(colors.popover)
                    .border_b_1()
                    .border_color(colors.border)
                    .child(
                        icon_button(
                            cx,
                            "back-to-workspace",
                            IconName::ArrowLeft,
                            "Workspace",
                            false,
                        )
                        .on_click(
                            cx.listener(|this, _, window, cx| this.close_history(window, cx)),
                        ),
                    )
                    .child(
                        div()
                            .flex_1()
                            .text_lg()
                            .font_weight(FontWeight::SEMIBOLD)
                            .child("Clipboard history"),
                    )
                    .when_some(history.recording, |header, recording| {
                        header
                            .child(
                                div()
                                    .text_sm()
                                    .text_color(colors.muted_foreground)
                                    .child(if recording { "Recording" } else { "Paused" }),
                            )
                            .child(
                                button(
                                    cx,
                                    "toggle-recording",
                                    if recording { "Pause" } else { "Resume" },
                                    false,
                                )
                                .on_click(cx.listener(
                                    move |this, _, window, cx| {
                                        this.change_history(
                                            if recording {
                                                Command::Pause
                                            } else {
                                                Command::Resume
                                            },
                                            window,
                                            cx,
                                        );
                                    },
                                )),
                            )
                            .child(
                                icon_button(cx, "clear-history", IconName::Trash, "Clear", false)
                                    .on_click(cx.listener(|this, _, _, cx| {
                                        this.history.clear_confirmation = true;
                                        cx.notify();
                                    })),
                            )
                    }),
            )
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .px_5()
                    .py_3()
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .child(Input::new(&history.query).w_full()),
                    )
                    .child(
                        icon_button(cx, "refresh-history", IconName::RefreshCw, "Refresh", false)
                            .on_click(cx.listener(|this, _, window, cx| {
                                this.load_history(None, Duration::ZERO, window, cx)
                            })),
                    ),
            )
            .when(history.clear_confirmation, |body| {
                body.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .px_5()
                        .pb_3()
                        .child(div().flex_1().child("Clear all clipboard history?"))
                        .child(
                            button(cx, "cancel-clear-history", "Cancel", false).on_click(
                                cx.listener(|this, _, _, cx| {
                                    this.history.clear_confirmation = false;
                                    cx.notify();
                                }),
                            ),
                        )
                        .child(
                            button(cx, "confirm-clear-history", "Clear history", true).on_click(
                                cx.listener(|this, _, window, cx| {
                                    this.change_history(Command::Clear, window, cx)
                                }),
                            ),
                        ),
                )
            })
            .when_some(history.message.as_ref(), |body, (failed, message)| {
                body.child(
                    div()
                        .px_5()
                        .pb_3()
                        .text_sm()
                        .text_color(if *failed {
                            colors.danger
                        } else {
                            colors.muted_foreground
                        })
                        .child(message.clone()),
                )
            })
            .when(!history.marked.is_empty(), |body| {
                body.child(
                    div()
                        .flex()
                        .items_center()
                        .gap_2()
                        .px_5()
                        .pb_3()
                        .child(
                            div()
                                .flex_1()
                                .text_sm()
                                .child(format!("{} selected", history.marked.len())),
                        )
                        .child(
                            icon_button(cx, "copy-marked", IconName::Copy, "Copy", false).on_click(
                                cx.listener(|this, _, window, cx| {
                                    this.copy_marked_history(window, cx)
                                }),
                            ),
                        )
                        .child(
                            icon_button(
                                cx,
                                "add-marked",
                                IconName::LayoutDashboard,
                                "Add to canvas",
                                false,
                            )
                            .on_click(cx.listener(
                                |this, _, window, cx| this.add_marked_history(window, cx),
                            )),
                        )
                        .child(
                            icon_button(cx, "delete-marked", IconName::Trash, "Delete", false)
                                .on_click(cx.listener(|this, _, window, cx| {
                                    this.delete_chosen_history(window, cx)
                                })),
                        )
                        .child(
                            icon_button(cx, "clear-marked", IconName::Close, "Clear", false)
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.history.marked.clear();
                                    cx.notify();
                                })),
                        ),
                )
            })
            .child(
                div()
                    .id("history-results")
                    .track_focus(&history.list_focus)
                    .track_scroll(&history.scroll)
                    .on_scroll(
                        cx.listener(|this, _, window, cx| this.load_more_history(window, cx)),
                    )
                    .overflow_y_scroll()
                    .min_h_0()
                    .flex_1()
                    .px_5()
                    .pb_5()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .when(history.entries.is_empty(), |list| {
                        let stopped = !history.busy && history.recording.is_none();
                        list.child(
                            div()
                                .py_4()
                                .text_sm()
                                .text_color(colors.muted_foreground)
                                .child(if history.busy {
                                    "Loading history…"
                                } else if stopped {
                                    "Clipboard recording is off. It runs in the background, \
                                    even with this window closed."
                                } else if history.query.read(cx).value().trim().is_empty() {
                                    "No saved clipboard items yet."
                                } else {
                                    "No matching clipboard items."
                                }),
                        )
                        .when(stopped, |list| {
                            list.child(
                                div().child(
                                    icon_button(
                                        cx,
                                        "start-capture",
                                        IconName::CircleDot,
                                        "Start recording",
                                        true,
                                    )
                                    .on_click(cx.listener(
                                        |this, _, window, cx| this.start_capture(window, cx),
                                    )),
                                ),
                            )
                        })
                    })
                    .children(history.entries.iter().enumerate().map(|(index, entry)| {
                        let id = entry.id;
                        let date = DateTime::from_timestamp(entry.captured_at, 0)
                            .map(|at| at.with_timezone(&Local).format("%b %d · %H:%M").to_string())
                            .unwrap_or_default();
                        let marked = history.marked.contains(&id);
                        div()
                            .id(("clipboard-entry", id as u64))
                            .flex()
                            // Buttons stay at the top however tall the entry is.
                            .items_start()
                            .gap_3()
                            .rounded_md()
                            .p_3()
                            .border_1()
                            .bg(if marked {
                                colors.primary.opacity(0.18)
                            } else {
                                colors.secondary
                            })
                            .map(|row| {
                                if history.selected == index {
                                    row.border_color(colors.primary)
                                } else {
                                    row.border_color(colors.secondary)
                                        .hover(|row| row.border_color(colors.border))
                                }
                            })
                            .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                                this.history.list_focus.focus(window, cx);
                                if event.modifiers().control || event.modifiers().platform {
                                    this.mark_history(index, cx);
                                } else if this.history.selected != index {
                                    this.history.selected = index;
                                    cx.notify();
                                }
                            }))
                            .child(
                                div()
                                    .min_w_0()
                                    .flex_1()
                                    .flex()
                                    .flex_col()
                                    .gap_1()
                                    .child(
                                        div()
                                            .flex()
                                            .items_center()
                                            .gap_2()
                                            .text_xs()
                                            .when(marked, |row| {
                                                row.child(
                                                    Icon::new(IconName::Check)
                                                        .size_4()
                                                        .text_color(colors.primary),
                                                )
                                            })
                                            .child(
                                                div()
                                                    .rounded_full()
                                                    .bg(colors.accent)
                                                    .px_2()
                                                    .py_0p5()
                                                    .child(entry.kind.label()),
                                            )
                                            .child(
                                                div()
                                                    .text_color(colors.muted_foreground)
                                                    .child(date),
                                            ),
                                    )
                                    .child(div().truncate().child(entry.preview.clone()))
                                    .when_some(
                                        history.thumbnails.get(&id).cloned().flatten(),
                                        |row, image| {
                                            row.child(
                                                img(image.clone())
                                                    .w(px(144.))
                                                    .h(px(96.))
                                                    .object_fit(ObjectFit::Contain),
                                            )
                                        },
                                    ),
                            )
                            .child(
                                icon_button(cx, "copy-entry", IconName::Copy, "Copy", false)
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.change_history(Command::Restore { id }, window, cx)
                                    })),
                            )
                            .child(
                                icon_button(cx, "delete-entry", IconName::Trash, "Delete", false)
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.change_history(Command::Delete { id }, window, cx)
                                    })),
                            )
                    })),
            )
            .child(
                div()
                    .px_5()
                    .py_2()
                    .border_t_1()
                    .border_color(colors.border)
                    .text_sm()
                    .text_color(colors.muted_foreground)
                    .flex()
                    .items_center()
                    .gap_3()
                    .child("Open the Clipboard sidebar on a canvas to drag items onto it.")
                    .child(
                        div()
                            .ml_auto()
                            .child("↑ ↓ Move · Space or Ctrl+click Select · Enter Copy"),
                    ),
            )
    }
}

fn start_capture_service() -> anyhow::Result<()> {
    use anyhow::Context as _;
    use std::os::unix::process::CommandExt as _;
    const PROGRAM: &str = "scrapdeck-capture";
    let program = std::env::current_exe()
        .ok()
        .and_then(|exe| Some(exe.parent()?.join(PROGRAM)))
        .filter(|path| path.is_file())
        .unwrap_or_else(|| PROGRAM.into());
    let mut child = std::process::Command::new(program)
        .arg("serve")
        .stdin(std::process::Stdio::null())
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        // Its own process group, so it keeps recording after the window closes.
        .process_group(0)
        .spawn()
        .context("Could not start scrapdeck-capture. Install it with make install-capture")?;
    std::thread::spawn(move || child.wait());
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::{Capture, Store, append};

    #[test]
    fn picker_adds_below_the_last_open_canvas() -> anyhow::Result<()> {
        let root = tempfile::tempdir()?;
        let store = Store::open(root.path().into())?;
        assert_eq!(
            append(&store, vec![Capture::Text("first".into())])?,
            "Inbox"
        );
        let notes = store.create("Notes".into())?;
        store.select(notes.id)?;
        append(&store, vec![Capture::Text("one".into())])?;
        assert_eq!(append(&store, vec![Capture::Text("two".into())])?, "Notes");
        let spaces = store.load()?;
        let notes = spaces.iter().find(|space| space.id == notes.id).unwrap();
        let [one, two] = &notes.cards[..] else {
            panic!("expected two blocks, got {}", notes.cards.len());
        };
        assert_eq!((one.content.label(), two.content.label()), ("one", "two"));
        assert!(two.y > one.y);
        Ok(())
    }
}
