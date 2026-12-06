//! Clipboard picker: a keyboard-first overlay over clipboard history, opened by `scrapdeck --pick`.
//! It draws as a Wayland layer-shell overlay with an exclusive keyboard grab, like Rofi.
//! The overlay covers the whole output with a clear backdrop, so the pointer never reaches
//! another window. A click on the backdrop closes the picker.

use super::{IconName, icon_button};
use crate::config;
use gpui::layer_shell::{Anchor, KeyboardInteractivity, LayerShellOptions};
use gpui::prelude::*;
use gpui::*;
use gpui_component::{
    ActiveTheme as _, Icon,
    input::{Input, InputEvent, InputState},
    scroll::{Scrollbar, ScrollbarMode},
};
use scrapdeck_capture::{Command, Entry, Kind, PAGE_SIZE, Reply, exchange, request};
use std::{ops::Range, rc::Rc, sync::Arc, time::Duration};

/// What the picker asks of the last open canvas.
pub enum ToCanvas {
    /// Add a clipboard entry without showing the canvas.
    Add(i64),
    /// Add a clipboard entry, then show the canvas.
    AddAndOpen(i64),
    /// Show the canvas.
    Open,
}

/// Carries out a [`ToCanvas`] request. For [`ToCanvas::Add`] the task resolves to the
/// canvas's name.
pub type SaveEntry = Rc<dyn Fn(ToCanvas, &mut App) -> Task<anyhow::Result<String>>>;

enum Preview {
    Text(SharedString),
    Image(Arc<Image>),
}

pub struct Picker {
    query: Entity<InputState>,
    entries: Vec<Entry>,
    /// How many entries match the search, loaded or not. The list and its scrollbar are this
    /// long from the first page, and rows not loaded yet show as placeholders.
    total: usize,
    /// Where the next page starts. `None` while a page loads and once every entry has loaded.
    next: Option<i64>,
    selected: usize,
    generation: u64,
    preview: Option<(i64, Preview)>,
    preview_generation: u64,
    changing: bool,
    message: Option<String>,
    /// Confirms an entry added to a canvas while the picker stays open.
    notice: Option<String>,
    scroll: UniformListScrollHandle,
    save: SaveEntry,
    /// Catches the delete keys before the search field's own bindings take them.
    _delete_keys: Subscription,
}

/// Opens the picker, or closes it when it is already open.
pub fn toggle(save: SaveEntry, cx: &mut App) -> anyhow::Result<()> {
    if let Some(window) = cx
        .windows()
        .into_iter()
        .find_map(|window| window.downcast::<Picker>())
    {
        return window.update(cx, |_, window, _| window.remove_window());
    }
    let picker = &config::current(cx).picker;
    let panel = Bounds::centered(None, size(px(picker.width), px(picker.height)), cx);
    let options = |kind, bounds| WindowOptions {
        app_id: Some("scrapdeck-picker".into()),
        titlebar: None,
        kind,
        window_bounds: Some(WindowBounds::Windowed(bounds)),
        window_background: WindowBackgroundAppearance::Transparent,
        is_movable: false,
        is_resizable: false,
        ..Default::default()
    };
    // Anchored to every edge with no size, the overlay fills the output, bars included.
    let overlay = WindowKind::LayerShell(LayerShellOptions {
        namespace: "scrapdeck-picker".into(),
        anchor: Anchor::TOP | Anchor::BOTTOM | Anchor::LEFT | Anchor::RIGHT,
        exclusive_zone: Some(px(-1.)),
        keyboard_interactivity: KeyboardInteractivity::Exclusive,
        ..Default::default()
    });
    let output = Bounds::default();
    let build = move |window: &mut Window, cx: &mut App| cx.new(|cx| Picker::new(save, window, cx));
    // Compositors without layer shell, and X11, get a pop-up window instead.
    if cx.compositor_name() == "X11" {
        // An override-redirect popup bypasses the window manager's keyboard focus.
        cx.open_window(options(WindowKind::Floating, panel), build)?;
    } else if cx
        .open_window(options(overlay, output), build.clone())
        .is_err()
    {
        cx.open_window(options(WindowKind::PopUp, panel), build)?;
    }
    Ok(())
}

impl Picker {
    fn new(save: SaveEntry, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let query = cx.new(|cx| InputState::new(window, cx).placeholder("Search clipboard"));
        cx.subscribe_in(&query, window, |this, _, event, window, cx| {
            if matches!(event, InputEvent::Change) {
                this.load(None, PAGE_SIZE, window, cx);
            }
        })
        .detach();
        query.update(cx, |query, cx| query.focus(window, cx));
        // Focus moving to another window, by a key binding or a workspace switch, closes
        // the picker. Sway reports it as a brief loss of the overlay's keyboard focus.
        let mut was_active = window.is_window_active();
        cx.observe_window_activation(window, move |_, window, _| {
            if window.is_window_active() {
                was_active = true;
            } else if was_active {
                window.remove_window();
            }
        })
        .detach();
        let picker = cx.weak_entity();
        let handle = window.window_handle();
        let delete_keys = cx.intercept_keystrokes(move |event, window, cx| {
            let keys = &event.keystroke;
            let control = keys.modifiers.control || keys.modifiers.platform;
            let delete = match keys.key.as_str() {
                "delete" => !keys.modifiers.modified(),
                "backspace" => control && !keys.modifiers.alt && !keys.modifiers.shift,
                _ => false,
            };
            if delete
                && window.window_handle() == handle
                && picker
                    .update(cx, |picker, cx| picker.delete(window, cx))
                    .is_ok()
            {
                cx.stop_propagation();
            }
        });
        let mut picker = Self {
            query,
            entries: Vec::new(),
            total: 0,
            next: None,
            selected: 0,
            generation: 0,
            preview: None,
            preview_generation: 0,
            changing: false,
            message: None,
            notice: None,
            scroll: UniformListScrollHandle::new(),
            save,
            _delete_keys: delete_keys,
        };
        picker.load(None, PAGE_SIZE, window, cx);
        picker
    }

    /// Loads pages from `before`, or a new search from the start, until `target` entries are
    /// loaded or none are left.
    fn load(
        &mut self,
        before: Option<i64>,
        target: usize,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.generation += 1;
        let generation = self.generation;
        let query = self.query.read(cx).value().to_string();
        let loaded = if before.is_some() {
            self.entries.len()
        } else {
            0
        };
        let task = cx.background_spawn(async move {
            let (mut entries, mut next, mut total) = (Vec::new(), before, None);
            loop {
                let Reply::Page {
                    entries: page,
                    next_before,
                    total: matching,
                    ..
                } = request(Command::List {
                    query: query.clone(),
                    before: next,
                })?
                else {
                    anyhow::bail!("Unexpected reply from the clipboard service");
                };
                entries.extend(page);
                next = next_before;
                total = total.or(matching);
                if next.is_none() || loaded + entries.len() >= target {
                    return anyhow::Ok((entries, next, total));
                }
            }
        });
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            let _ = this.update_in(cx, |this, window, cx| {
                if this.generation != generation {
                    return;
                }
                match result {
                    Ok((entries, next, total)) => {
                        if before.is_none() {
                            this.entries.clear();
                            this.selected = 0;
                            this.scroll.scroll_to_item(0, ScrollStrategy::Top);
                        }
                        this.entries.extend(entries);
                        this.next = next;
                        // A service without totals grows the list one page at a time.
                        let known = this.entries.len() + usize::from(next.is_some());
                        this.total = match (next, total) {
                            (None, _) => this.entries.len(),
                            (Some(_), Some(total)) => total.max(known),
                            (Some(_), None) if before.is_none() => known,
                            (Some(_), None) => this.total.max(known),
                        };
                        this.message = None;
                        this.load_preview(window, cx);
                    }
                    Err(error) => {
                        this.message = Some(format!(
                            "{error}. Start recording with scrapdeck-capture serve."
                        ))
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    /// Loads more entries when rows up to `end` are wanted but not loaded yet.
    fn load_through(&mut self, end: usize, window: &mut Window, cx: &mut Context<Self>) {
        if end > self.entries.len()
            && let Some(before) = self.next.take()
        {
            self.load(Some(before), end + PAGE_SIZE, window, cx);
        }
    }

    /// Loads the selected entry's full text or image after a short pause, so holding an arrow
    /// key does not fetch every entry on the way.
    fn load_preview(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.preview_generation += 1;
        let generation = self.preview_generation;
        let Some(id) = self.entries.get(self.selected).map(|entry| entry.id) else {
            self.preview = None;
            return;
        };
        if self.preview.as_ref().is_some_and(|(shown, _)| *shown == id) {
            return;
        }
        let timer = cx.background_executor().timer(Duration::from_millis(60));
        cx.spawn_in(window, async move |this, cx| {
            timer.await;
            if !this
                .update(cx, |this, _| this.preview_generation == generation)
                .unwrap_or(false)
            {
                return;
            }
            let fetch = cx.background_spawn(async move {
                match exchange(Command::Get { id }, &[]).ok()? {
                    (Reply::Text { text }, _) => {
                        let text: String = text.chars().take(20_000).collect();
                        Some(Preview::Text(text.into()))
                    }
                    (Reply::Png { .. }, bytes) => Some(Preview::Image(Arc::new(
                        Image::from_bytes(ImageFormat::Png, bytes),
                    ))),
                    _ => None,
                }
            });
            let preview = fetch.await;
            let _ = this.update(cx, |this, cx| {
                if this.preview_generation == generation {
                    this.preview = preview.map(|preview| (id, preview));
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn select(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if index >= self.entries.len() {
            self.load_through(index + 1, window, cx);
            return;
        }
        self.selected = index;
        self.scroll.scroll_to_item(index, ScrollStrategy::Nearest);
        self.load_preview(window, cx);
        cx.notify();
    }

    fn copy(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.change_entry(true, window, cx);
    }

    fn delete(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.change_entry(false, window, cx);
    }

    fn change_entry(&mut self, copy: bool, window: &mut Window, cx: &mut Context<Self>) {
        let Some(id) = self.entries.get(self.selected).map(|entry| entry.id) else {
            return;
        };
        if self.changing {
            return;
        }
        self.changing = true;
        self.message = None;
        let command = if copy {
            Command::Restore { id }
        } else {
            Command::Delete { id }
        };
        let task = cx.background_spawn(async move { request(command) });
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.changing = false;
                match result {
                    Ok(_) if copy => window.remove_window(),
                    Ok(_) => {
                        // Keep the loaded pages and the place in the list.
                        let before = this.entries.len();
                        this.entries.retain(|entry| entry.id != id);
                        this.total -= before - this.entries.len();
                        this.selected = this.selected.min(this.entries.len().saturating_sub(1));
                        this.preview = None;
                        this.load_preview(window, cx);
                    }
                    Err(error) => this.message = Some(error.to_string()),
                }
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn save(&mut self, open: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.changing {
            return;
        }
        let Some(id) = self.entries.get(self.selected).map(|entry| entry.id) else {
            return;
        };
        if open {
            self.open_canvas(ToCanvas::AddAndOpen(id), window, cx);
            return;
        }
        self.changing = true;
        let task = (self.save)(ToCanvas::Add(id), cx);
        self.message = None;
        self.notice = Some("Adding…".into());
        cx.notify();
        cx.spawn(async move |this, cx| {
            let result = task.await;
            let _ = this.update(cx, |this, cx| {
                this.changing = false;
                match result {
                    Ok(name) => this.notice = Some(format!("Added to {name}")),
                    Err(error) => {
                        this.notice = None;
                        this.message = Some(format!("{error:#}"));
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn open_canvas(&mut self, action: ToCanvas, window: &mut Window, cx: &mut Context<Self>) {
        if self.changing {
            return;
        }
        self.changing = true;
        let save = self.save.clone();
        let picker = window.window_handle();
        let entity = cx.weak_entity();
        // Open the canvas before closing the picker: the app quits once its last window closes.
        cx.defer(move |cx| {
            let opening = save(action, cx);
            cx.spawn(async move |cx| {
                let result = opening.await;
                cx.update(|cx| {
                    let _ = picker.update(cx, |_, window, cx| match result {
                        Ok(_) => window.remove_window(),
                        Err(error) => {
                            let _ = entity.update(cx, |this, cx| {
                                this.changing = false;
                                this.message = Some(format!("{error:#}"));
                                cx.notify();
                            });
                        }
                    });
                });
            })
            .detach();
        });
    }

    fn on_key(&mut self, event: &KeyDownEvent, window: &mut Window, cx: &mut Context<Self>) {
        let keys = &event.keystroke;
        let control = keys.modifiers.control || keys.modifiers.platform;
        let next = self.selected + 1;
        let previous = self.selected.saturating_sub(1);
        match (keys.key.as_str(), control, keys.modifiers.alt) {
            ("escape", _, _) => window.remove_window(),
            ("enter", false, false) => self.copy(window, cx),
            ("down", false, false) | ("n", true, false) => self.select(next, window, cx),
            ("up", false, false) | ("p", true, false) => self.select(previous, window, cx),
            ("s", true, false) => self.save(keys.modifiers.shift, window, cx),
            (digit, false, true) if digit.len() == 1 && ("1"..="9").contains(&digit) => {
                let index = digit.parse::<usize>().unwrap_or(1) - 1;
                if index < self.entries.len() {
                    self.selected = index;
                    self.copy(window, cx);
                }
            }
            _ => return,
        }
        cx.stop_propagation();
    }
}

impl Picker {
    /// A row of the list. Rows not loaded yet keep the same height, blank.
    fn row(&self, index: usize, cx: &mut Context<Self>) -> Stateful<Div> {
        let colors = cx.theme().colors;
        let entry = self.entries.get(index);
        let selected = index == self.selected;
        let row = div()
            .id(("pick", index))
            .flex()
            .items_center()
            .gap_2()
            .px_2()
            .py_1()
            .rounded_md()
            .border_1()
            .border_color(if selected {
                colors.primary
            } else {
                gpui::transparent_black()
            })
            .child(
                div()
                    .w(px(22.))
                    .flex_shrink_0()
                    .text_xs()
                    .text_color(colors.muted_foreground)
                    .child(format!("{}", index + 1)),
            );
        let Some(entry) = entry else {
            return row
                .child(div().size_4().flex_shrink_0())
                .child(div().flex_1().child("\u{a0}"));
        };
        row.when(selected, |row| row.bg(colors.primary.opacity(0.14)))
            .hover(|row| row.bg(colors.secondary))
            .cursor_pointer()
            .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                this.select(index, window, cx);
                if event.click_count() == 2 {
                    this.copy(window, cx);
                }
            }))
            .child(
                Icon::new(match entry.kind {
                    Kind::Image => IconName::Image,
                    Kind::Link => IconName::Link,
                    Kind::File => IconName::Paperclip,
                    Kind::Text => IconName::FileText,
                })
                .size_4()
                .flex_shrink_0()
                .text_color(colors.muted_foreground),
            )
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .truncate()
                    .child(entry.preview.clone()),
            )
    }

    /// The rows in `range`, asking for the next pages a page ahead of them.
    fn rows(
        &mut self,
        range: Range<usize>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Vec<Div> {
        self.load_through(range.end + PAGE_SIZE / 2, window, cx);
        // Spacing goes inside each item, so the list measures it as part of the row height.
        range
            .map(|index| div().pb_0p5().child(self.row(index, cx)))
            .collect()
    }
}

impl Render for Picker {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let theme = cx.theme();
        let colors = theme.colors;
        let radius = theme.radius_lg;
        let mono = theme.mono_font_family.clone();
        let config = config::current(cx);
        let border = config.picker_border(&colors);
        let border_width = config.picker.border_width;
        let animation = config.animation.clone();
        let _ = window;
        let preview = match &self.preview {
            Some((_, Preview::Image(image))) => img(image.clone())
                .size_full()
                .object_fit(ObjectFit::Contain)
                .into_any_element(),
            Some((_, Preview::Text(text))) => div()
                .id("pick-preview-text")
                .size_full()
                .overflow_y_scroll()
                .font_family(mono)
                .text_sm()
                .whitespace_normal()
                .child(text.clone())
                .into_any_element(),
            None => div().into_any_element(),
        };
        // Each key of a shortcut is drawn as its own keycap.
        let key = |keys: &[&'static str], label: &'static str| {
            div()
                .flex()
                .items_center()
                .gap_1()
                .children(keys.iter().map(|key| {
                    div()
                        .px_1()
                        .rounded_sm()
                        .border_1()
                        .border_color(colors.border)
                        .bg(colors.secondary)
                        .text_color(colors.foreground)
                        .child(*key)
                }))
                .child(div().ml_0p5().child(label))
        };
        let panel = div()
            .w(px(config.picker.width))
            .h(px(config.picker.height))
            .max_w_full()
            .max_h_full()
            .on_any_mouse_down(|_, _, cx| cx.stop_propagation())
            .flex()
            .flex_col()
            .gap_2()
            .p_3()
            .rounded(radius)
            .border(px(border_width))
            .border_color(border)
            .bg(colors.background)
            .text_color(colors.foreground)
            .child(Input::new(&self.query).cleanable(true))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_4()
                    .px_1()
                    .text_xs()
                    .text_color(colors.muted_foreground)
                    .child(key(&["Enter"], "copy"))
                    .child(key(&["Ctrl", "S"], "add to canvas"))
                    .child(key(&["Del"], "delete"))
                    .child(div().flex_1())
                    .map(|hints| {
                        let status = match (&self.message, &self.notice) {
                            (Some(message), _) => Some((message.clone(), colors.danger)),
                            (None, Some(notice)) => Some((notice.clone(), colors.success)),
                            (None, None) => None,
                        };
                        hints.when_some(status, |hints, (status, color)| {
                            hints.child(div().text_color(color).truncate().child(status))
                        })
                    })
                    .child(
                        icon_button(
                            cx,
                            "pick-canvas",
                            IconName::LayoutDashboard,
                            "Canvas",
                            false,
                        )
                        .flex_shrink_0()
                        .px_2()
                        .py_0p5()
                        .on_click(cx.listener(|this, _, window, cx| {
                            this.open_canvas(ToCanvas::Open, window, cx)
                        })),
                    ),
            )
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h_0()
                    .gap_3()
                    .child(
                        div()
                            .relative()
                            .flex_1()
                            .min_w_0()
                            .child(
                                uniform_list("pick-list", self.total, cx.processor(Self::rows))
                                    .size_full()
                                    .pr_3()
                                    .track_scroll(&self.scroll),
                            )
                            .child(
                                div().absolute().inset_0().child(
                                    Scrollbar::vertical(&self.scroll)
                                        .id("pick-scrollbar")
                                        .mode(ScrollbarMode::Always)
                                        .viewport_from_layout(),
                                ),
                            ),
                    )
                    .child(
                        div()
                            .w(relative(0.42))
                            .flex_shrink_0()
                            .p_2()
                            .rounded_md()
                            .bg(colors.secondary)
                            .overflow_hidden()
                            .child(preview),
                    ),
            );
        div()
            .id("picker")
            .key_context("ScrapdeckPicker")
            .size_full()
            .flex()
            .items_center()
            .justify_center()
            .on_any_mouse_down(|_, window, _| window.remove_window())
            .capture_key_down(cx.listener(Self::on_key))
            .child(if animation.enabled {
                panel
                    .with_animation(
                        "picker-in",
                        Animation::new(Duration::from_millis(animation.duration_ms))
                            .with_easing(ease_out_quint()),
                        |panel, delta| panel.opacity(delta).mt(px((1. - delta) * 10.)),
                    )
                    .into_any_element()
            } else {
                panel.into_any_element()
            })
    }
}
