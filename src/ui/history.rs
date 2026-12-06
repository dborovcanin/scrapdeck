use super::{Capture, IconName, Panel, Workspace, button, clipboard_text, icon_button};
use chrono::{DateTime, Local, Utc};
use gpui::prelude::*;
use gpui::*;
use gpui_component::{
    ActiveTheme as _, IndexPath,
    input::{Input, InputEvent, InputState},
    searchable_list::SearchableListItem,
    select::{Select, SelectState},
};
use scrapdeck_capture::{Command, Entry, Kind, Reply, exchange, request};
use std::{collections::HashMap, sync::Arc, time::Duration};
use uuid::Uuid;

#[derive(Clone)]
struct Destination {
    id: Uuid,
    name: SharedString,
}

impl SearchableListItem for Destination {
    type Value = Uuid;

    fn title(&self) -> SharedString {
        self.name.clone()
    }
    fn value(&self) -> &Uuid {
        &self.id
    }
}

pub(super) struct HistoryView {
    pub(super) open: bool,
    query: Entity<InputState>,
    entries: Vec<Entry>,
    selected: usize,
    /// Image thumbnails by entry ID. `None` marks one the service could not provide.
    thumbnails: HashMap<i64, Option<Arc<Image>>>,
    thumbnail_generation: u64,
    destination: Entity<SelectState<Vec<Destination>>>,
    next: Option<i64>,
    recording: Option<bool>,
    generation: u64,
    busy: bool,
    changing: bool,
    clear_confirmation: bool,
    message: Option<(bool, String)>,
    scroll: ScrollHandle,
}

impl HistoryView {
    pub(super) fn new(window: &mut Window, cx: &mut Context<Workspace>) -> Self {
        let query =
            cx.new(|cx| InputState::new(window, cx).placeholder("Search clipboard history"));
        cx.subscribe_in(&query, window, |this, _, event, window, cx| {
            if this.history.open && matches!(event, InputEvent::Change) {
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
            destination: cx
                .new(|cx| SelectState::new(Vec::new(), None, window, cx).searchable(true)),
            next: None,
            recording: None,
            generation: 0,
            busy: false,
            changing: false,
            clear_confirmation: false,
            message: None,
            scroll: ScrollHandle::new(),
        }
    }
}

impl Workspace {
    pub(super) fn open_history(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.history.open {
            let destinations = self
                .spaces
                .iter()
                .map(|space| Destination {
                    id: space.id,
                    name: space.name.clone().into(),
                })
                .collect();
            let active = self.active;
            self.history.destination.update(cx, |picker, cx| {
                picker.set_items(destinations, window, cx);
                picker.set_selected_index(Some(IndexPath::default().row(active)), window, cx);
            });
        }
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
        self.focus.focus(window, cx);
        cx.notify();
    }

    fn load_history(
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
        })
        .detach();
        cx.notify();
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
    fn start_capture(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let result = start_capture_service();
        match result {
            Ok(()) => {
                self.history.message = Some((false, "Recording started".into()));
                let timer = cx.background_executor().timer(Duration::from_millis(400));
                cx.spawn_in(window, async move |this, cx| {
                    timer.await;
                    let _ = this.update_in(cx, |this, window, cx| {
                        this.load_history(None, Duration::ZERO, window, cx)
                    });
                })
                .detach();
            }
            Err(error) => self.history.message = Some((true, format!("{error:#}"))),
        }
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
        if self.history.changing {
            return;
        }
        self.history.changing = true;
        self.history.clear_confirmation = false;
        let copied = matches!(command, Command::Restore { .. });
        let task = cx.background_spawn(async move { request(command) });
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

    fn save_history(&mut self, id: i64, window: &mut Window, cx: &mut Context<Self>) {
        if self.history.changing {
            return;
        }
        self.history.changing = true;
        let space = self
            .history
            .destination
            .read(cx)
            .selected_value()
            .copied()
            .unwrap_or(self.space().id);
        let task = cx.background_spawn(async move {
            match exchange(Command::Get { id }, &[])? {
                (Reply::Text { text }, _) => Ok(clipboard_text(text)),
                (Reply::Png { .. }, bytes) => Ok(vec![Capture::Image(Image::from_bytes(
                    ImageFormat::Png,
                    bytes,
                ))]),
                _ => anyhow::bail!("Unexpected response from clipboard service"),
            }
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.history.changing = false;
                match result {
                    Ok(entries) => {
                        if let Some(index) = this.spaces.iter().position(|item| item.id == space) {
                            if this.capture(index, Utc::now(), entries, None, window, cx) {
                                if index != this.active && !this.chat.read(cx).is_running() {
                                    this.switch(index, window, cx);
                                }
                                this.chat_open = false;
                                this.timeline = None;
                                this.timeline_generation += 1;
                                this.set_panel(Panel::Closed, window, cx);
                                this.close_history(window, cx);
                            } else if let Some((_, message)) = &this.status {
                                this.history.message = Some((true, message.clone()));
                            }
                        } else {
                            this.history.message =
                                Some((true, "The destination space was removed".into()));
                        }
                    }
                    Err(error) => this.history.message = Some((true, error.to_string())),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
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
                if !this
                    .history
                    .query
                    .read(cx)
                    .focus_handle(cx)
                    .is_focused(window)
                    || event.keystroke.modifiers.modified()
                {
                    return;
                }
                match event.keystroke.key.as_str() {
                    "down" => this.move_history_selection(true, window, cx),
                    "up" => this.move_history_selection(false, window, cx),
                    "enter" => {
                        if let Some(entry) = this.history.entries.get(this.history.selected) {
                            this.change_history(Command::Restore { id: entry.id }, window, cx);
                        }
                    }
                    _ => return,
                }
                cx.stop_propagation();
            }))
            .on_action(
                cx.listener(|this, _: &super::Dismiss, window, cx| this.close_history(window, cx)),
            )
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
            .child(
                div()
                    .id("history-results")
                    .track_scroll(&history.scroll)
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
                        div()
                            .id(("clipboard-entry", id as u64))
                            .flex()
                            .items_center()
                            .gap_3()
                            .rounded_md()
                            .p_3()
                            .bg(colors.secondary)
                            .border_1()
                            .border_color(if history.selected == index {
                                colors.primary
                            } else {
                                colors.secondary
                            })
                            .on_click(cx.listener(move |this, _, _, cx| {
                                if this.history.selected != index {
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
                                icon_button(cx, "save-entry", IconName::Download, "Save", false)
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.save_history(id, window, cx)
                                    })),
                            )
                            .child(
                                icon_button(cx, "delete-entry", IconName::Trash, "Delete", false)
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.change_history(Command::Delete { id }, window, cx)
                                    })),
                            )
                    }))
                    .when_some(history.next.filter(|_| !history.busy), |list, before| {
                        list.child(
                            button(cx, "load-more-history", "Load more", false).on_click(
                                cx.listener(move |this, _, window, cx| {
                                    this.load_history(Some(before), Duration::ZERO, window, cx)
                                }),
                            ),
                        )
                    }),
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
                    .child("Save to")
                    .child(
                        Select::new(&history.destination)
                            .w(px(230.))
                            .accessibility_label("Canvas destination"),
                    )
                    .child(div().ml_auto().child("↑ ↓ Select · Enter Copy")),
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
