mod chat;
#[cfg(target_os = "linux")]
mod clipboard;
mod diagram;
mod favorites;
mod icons;

#[cfg(target_os = "linux")]
mod history;
#[cfg(target_os = "linux")]
pub mod picker;
#[cfg(target_os = "linux")]
pub use history::add_to_canvas;
pub mod reminder;
mod resize;
mod search;
mod selection;
mod toolbar;
mod undo;
mod writer;

pub use icons::Assets;
use icons::{IconName, bare_icon_button, icon_button};

use crate::{
    store::{self, BlockLink, Card, Content, Event, MAX_ZOOM, MIN_ZOOM, Space, Store, Timestamp},
    theme::ThemePreference,
};
use chat::ChatPane;
use chrono::{Local, Utc};
use gpui::prelude::*;
use gpui::*;
use gpui_component::{
    ActiveTheme as _, Icon, IndexPath, Sizable as _,
    button::{Button, ButtonVariants as _},
    input::{Input, InputEvent, InputState, Textarea, TextareaState},
    menu::{ContextMenuExt, PopupMenuItem},
    select::{Select, SelectEvent, SelectState},
    tooltip::Tooltip,
};
use std::{
    cell::{Cell, RefCell},
    collections::HashMap,
    path::PathBuf,
    rc::Rc,
    time::Duration,
};
use uuid::Uuid;

const WIDTH: f32 = store::BLOCK_WIDTH;
const HEIGHT: f32 = store::BLOCK_HEIGHT;
const MARGIN: f32 = store::BLOCK_GAP;
const CHAT_WIDTH: f32 = 420.;

actions!(
    scrapdeck,
    [
        CaptureClipboard,
        Compose,
        Submit,
        Dismiss,
        OpenHistory,
        OpenSearch,
        LinkBlock,
        ToggleFavorite,
        TogglePan,
        FitCanvas,
        Undo,
        Redo,
        SelectAll,
        DeleteSelection
    ]
);

pub fn bind_keys(cx: &mut App) {
    let (undo, redo, redo_alt, select_all) = if cfg!(target_os = "macos") {
        ("cmd-z", "cmd-shift-z", "cmd-y", "cmd-a")
    } else {
        ("ctrl-z", "ctrl-shift-z", "ctrl-y", "ctrl-a")
    };
    let (paste, force_paste, compose, submit, find, link, favorite) = if cfg!(target_os = "macos") {
        (
            "cmd-v",
            "cmd-shift-v",
            "cmd-n",
            "cmd-enter",
            "cmd-k",
            "cmd-l",
            "cmd-d",
        )
    } else {
        (
            "ctrl-v",
            "ctrl-shift-v",
            "ctrl-n",
            "ctrl-enter",
            "ctrl-k",
            "ctrl-l",
            "ctrl-d",
        )
    };
    #[cfg(target_os = "linux")]
    cx.bind_keys([KeyBinding::new(
        "ctrl-shift-h",
        OpenHistory,
        Some("Scrapdeck"),
    )]);
    cx.bind_keys([
        KeyBinding::new("h", TogglePan, Some("ScrapdeckCanvas")),
        KeyBinding::new("home", FitCanvas, Some("ScrapdeckCanvas")),
        KeyBinding::new(paste, CaptureClipboard, Some("ScrapdeckCanvas")),
        KeyBinding::new(force_paste, CaptureClipboard, Some("Scrapdeck")),
        KeyBinding::new(compose, Compose, Some("Scrapdeck")),
        KeyBinding::new(find, OpenSearch, Some("Scrapdeck")),
        KeyBinding::new(link, LinkBlock, Some("Scrapdeck")),
        KeyBinding::new(favorite, ToggleFavorite, Some("Scrapdeck")),
        KeyBinding::new("/", OpenSearch, Some("ScrapdeckCanvas")),
        KeyBinding::new(submit, Submit, Some("Scrapdeck")),
        KeyBinding::new("escape", Dismiss, Some("Scrapdeck")),
        KeyBinding::new(undo, Undo, Some("Scrapdeck")),
        KeyBinding::new(redo, Redo, Some("Scrapdeck")),
        KeyBinding::new(redo_alt, Redo, Some("Scrapdeck")),
        KeyBinding::new(select_all, SelectAll, Some("ScrapdeckCanvas")),
        KeyBinding::new("delete", DeleteSelection, Some("ScrapdeckCanvas")),
        KeyBinding::new("backspace", DeleteSelection, Some("ScrapdeckCanvas")),
    ]);
}

#[derive(Clone, Copy, PartialEq)]
enum Panel {
    Closed,
    Write,
    Space,
    RenameSpace(Uuid),
    DeleteSpace(Uuid),
    Card(Uuid),
}

enum Capture {
    Text(String),
    File(PathBuf),
    Image(Image),
}

impl Capture {
    /// Copies any file or image into the library and returns the block's content.
    fn into_content(self, store: &Store, id: Uuid) -> anyhow::Result<Content> {
        Ok(match self {
            Self::Text(text) => Content::text(text),
            Self::File(path) => store.copy_file(id, &path)?,
            Self::Image(image) => store.import(
                id,
                format!("Clipboard.{}", image.format.extension()),
                image.format.mime_type().into(),
                &mut &image.bytes[..],
            )?,
        })
    }
}

enum Deletion {
    Delete(Vec<Uuid>),
    Restore(Vec<Uuid>),
}

struct MoveCard {
    id: Uuid,
    space: Uuid,
    offset: Cell<Point<Pixels>>,
}

struct ConnectBlock {
    space: Uuid,
    source: Uuid,
}

struct ConnectorPreview {
    viewport: Rc<Cell<Bounds<Pixels>>>,
    socket: Point<Pixels>,
    side: diagram::Side,
    zoom: f32,
    cursor_offset: Point<Pixels>,
}

impl Render for ConnectorPreview {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let bounds = self.viewport.get();
        let cursor = window.mouse_position();
        let overlay = bounds.origin - (cursor - self.cursor_offset);
        let start = self.socket - bounds.origin;
        let end = point(
            (cursor.x - bounds.origin.x).clamp(px(0.), bounds.size.width),
            (cursor.y - bounds.origin.y).clamp(px(0.), bounds.size.height),
        );
        let curve = diagram::open_curve(start, self.side, end);
        let arrow = arrow_size(self.zoom);
        let color = cx.theme().colors.primary;
        div().relative().child(
            div()
                .absolute()
                .left(overlay.x)
                .top(overlay.y)
                .w(bounds.size.width)
                .h(bounds.size.height)
                .overflow_hidden()
                .child(
                    canvas(
                        |_, _, _| {},
                        move |bounds, _, window, _| {
                            paint_curves(window, bounds.origin, &[curve], 2., arrow, color);
                        },
                    )
                    .absolute()
                    .size_full(),
                ),
        )
    }
}

struct PanGesture {
    button: MouseButton,
    start: Point<Pixels>,
    offset: Point<Pixels>,
}

struct DragPreview {
    face: Option<(Card, Option<PathBuf>)>,
    related: Vec<(Uuid, Bounds<Pixels>, bool)>,
    selected: bool,
    viewport: Rc<Cell<Bounds<Pixels>>>,
    zoom: f32,
    offset: Point<Pixels>,
    cursor_offset: Point<Pixels>,
    source: Rc<Cell<Option<Uuid>>>,
    id: Uuid,
}

impl Drop for DragPreview {
    fn drop(&mut self) {
        if self.source.get() == Some(self.id) {
            self.source.set(None);
        }
    }
}

impl Render for DragPreview {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let bounds = self.viewport.get();
        let natural = window.mouse_position() - self.offset;
        let viewport = bounds.origin - (window.mouse_position() - self.cursor_offset);
        let extent = self.face.as_ref().map_or_else(
            || size(px(WIDTH * self.zoom), px(HEIGHT * self.zoom)),
            |(card, _)| card_size(card, self.zoom),
        );
        let position = clamp_drag(natural, bounds, extent) - bounds.origin;
        let related = diagram::drag_routes(
            (self.id, Bounds::new(position, extent)),
            &self.related,
            self.zoom,
        );
        let color = cx.theme().colors.muted_foreground.opacity(0.82);
        let arrow = arrow_size(self.zoom);
        div().relative().child(
            div()
                .absolute()
                .left(viewport.x)
                .top(viewport.y)
                .w(bounds.size.width)
                .h(bounds.size.height)
                .overflow_hidden()
                .when(!related.is_empty(), |clip| {
                    clip.child(
                        canvas(
                            |_, _, _| {},
                            move |bounds, _, window, _| {
                                paint_curves(window, bounds.origin, &related, 1.8, arrow, color);
                            },
                        )
                        .absolute()
                        .size_full(),
                    )
                })
                .when_some(self.face.as_ref(), |clip, (card, preview)| {
                    clip.child(
                        card_face(card, preview.clone(), self.selected, false, self.zoom, cx)
                            .absolute()
                            .left(position.x)
                            .top(position.y),
                    )
                }),
        )
    }
}

fn anchored_zoom(
    offset: Point<Pixels>,
    anchor: Point<Pixels>,
    old_zoom: f32,
    new_zoom: f32,
) -> Point<Pixels> {
    anchor - (anchor - offset) * (new_zoom / old_zoom)
}

fn clamp_drag(
    position: Point<Pixels>,
    bounds: Bounds<Pixels>,
    card: Size<Pixels>,
) -> Point<Pixels> {
    let max = bounds.origin
        + point(
            (bounds.size.width - card.width).max(px(0.)),
            (bounds.size.height - card.height).max(px(0.)),
        );
    point(
        position.x.max(bounds.origin.x).min(max.x),
        position.y.max(bounds.origin.y).min(max.y),
    )
}

pub struct Workspace {
    store: Store,
    writer: writer::Writer,
    reload_revision: u64,
    reloading: bool,
    zoom_save: u64,
    spaces: Vec<Space>,
    active: usize,
    panel: Panel,
    focus: FocusHandle,
    viewport: Rc<Cell<Bounds<Pixels>>>,
    view_offsets: HashMap<Uuid, Point<Pixels>>,
    pan_mode: bool,
    pan: Option<PanGesture>,
    dragged_card: Rc<Cell<Option<Uuid>>>,
    card_grab: Option<(Uuid, Point<Pixels>)>,
    /// The block under the pointer, which shows its link handles.
    hovered_card: Option<Uuid>,
    resizing: Option<resize::ResizeGesture>,
    theme_picker: Entity<SelectState<Vec<ThemePreference>>>,
    chat: Entity<ChatPane>,
    chat_open: bool,
    /// The clipboard sidebar is open. It and chat share the right edge, one at a time.
    clipboard_open: bool,
    clipboard_saving: bool,
    #[cfg(target_os = "linux")]
    history: history::HistoryView,
    search: search::SearchView,
    note: Entity<TextareaState>,
    name: Entity<InputState>,
    annotation: Entity<TextareaState>,
    editing_annotation: Option<i64>,
    link_source: Option<Uuid>,
    /// Starred blocks in the order they were starred. Deleted ones stay until unstarred.
    favorites: Vec<Uuid>,
    link_routes: RefCell<diagram::RouteCache>,
    link_text: Entity<InputState>,
    /// The link whose label is being typed in place on the canvas.
    link_edit: Option<(Uuid, Uuid)>,
    undo: undo::UndoHistory,
    /// Selected blocks on the active canvas, in the order they were selected.
    selected: Vec<Uuid>,
    /// Links chosen by clicking their line, as (source, target).
    selected_links: Vec<(Uuid, Uuid)>,
    /// Pending reminders by block, on every canvas.
    reminders: HashMap<Uuid, Timestamp>,
    reminder_edit: Option<reminder::ReminderEditor>,
    selection_box: Option<selection::SelectionBox>,
    /// How far the selection has moved during a drag, in canvas units.
    group_shift: Option<Point<Pixels>>,
    pending: Vec<(Uuid, Uuid, Point<Pixels>)>,
    saving_annotation: bool,
    saving_answer: bool,
    changing_deletion: bool,
    creating: bool,
    deleting_space: bool,
    timeline: Option<Vec<Event>>,
    timeline_generation: u64,
    status: Option<(bool, String)>,
}

impl Workspace {
    pub fn new(
        store: Store,
        spaces: Vec<Space>,
        active: usize,
        favorites: Vec<Uuid>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Self {
        let focus = cx.focus_handle();
        focus.focus(window, cx);
        let preference = ThemePreference::current(cx);
        preference.apply(window.appearance(), cx);
        let choices = ThemePreference::ALL.to_vec();
        let selected = choices
            .iter()
            .position(|choice| *choice == preference)
            .map(|row| IndexPath::default().row(row));
        let theme_picker = cx.new(|cx| SelectState::new(choices, selected, window, cx));
        cx.subscribe_in(&theme_picker, window, |this, _, event, window, cx| {
            if let SelectEvent::Confirm(Some(preference)) = event {
                let preference = *preference;
                preference.apply(window.appearance(), cx);
                let saved = this.writer.submit(move |_| preference.save());
                cx.spawn(async move |this, cx| {
                    if let Ok(Err(error)) = saved.recv().await {
                        let _ = this.update(cx, |this, cx| {
                            this.report(
                                true,
                                format!("Could not save theme preference: {error:#}"),
                                cx,
                            );
                        });
                    }
                })
                .detach();
            }
        })
        .detach();
        cx.observe_window_appearance(window, |_, window, cx| {
            if ThemePreference::current(cx) == ThemePreference::System {
                ThemePreference::System.apply(window.appearance(), cx);
            }
        })
        .detach();
        // Pick up config.toml edits, such as a new theme from dotfiles, when the window returns.
        #[cfg(target_os = "linux")]
        Self::watch_history(window, cx);
        cx.observe_window_activation(window, |this, window, cx| {
            if !window.is_window_active() {
                return;
            }
            if crate::config::reload(cx) {
                ThemePreference::current(cx).apply(window.appearance(), cx);
                window.refresh();
            }
            if let Some(error) = cx
                .try_global::<crate::config::Loaded>()
                .and_then(|loaded| loaded.error.clone())
            {
                this.report(true, error, cx);
            }
        })
        .detach();
        let link_text = cx.new(|cx| InputState::new(window, cx).placeholder("Label"));
        cx.subscribe_in(
            &link_text,
            window,
            |this, _, event, window, cx| match event {
                InputEvent::PressEnter { .. } => this.save_link(true, window, cx),
                InputEvent::Blur => this.save_link(false, window, cx),
                _ => {}
            },
        )
        .detach();
        let workspace = cx.weak_entity();
        let chat = cx.new(|cx| {
            ChatPane::new(
                Rc::new(move |id, window, cx| {
                    let _ = workspace.update(cx, |this, cx| {
                        if this.reveal_card(id) {
                            this.timeline = None;
                            this.timeline_generation += 1;
                            this.set_panel(Panel::Card(id), window, cx);
                        }
                    });
                }),
                window,
                cx,
            )
        });
        cx.subscribe_in(
            &chat,
            window,
            |this, _, _: &chat::SendRequested, window, cx| this.send_chat(window, cx),
        )
        .detach();
        cx.subscribe_in(
            &chat,
            window,
            |this, _, request: &chat::SaveAnswer, window, cx| this.save_answer(request, window, cx),
        )
        .detach();
        let reader = store.clone();
        cx.spawn_in(window, async move |this, cx| {
            let loaded = cx.background_spawn(async move { reader.reminders() }).await;
            let _ = this.update(cx, |this, cx| match loaded {
                Ok(reminders) => {
                    this.reminders = reminders;
                    cx.notify();
                }
                Err(error) => this.report(true, format!("Reminders: {error:#}"), cx),
            });
        })
        .detach();
        Self {
            writer: writer::Writer::new(store.clone(), window, cx),
            reload_revision: 0,
            reloading: false,
            zoom_save: 0,
            favorites,
            store,
            spaces,
            active,
            focus,
            panel: Panel::Closed,
            viewport: Rc::default(),
            view_offsets: HashMap::new(),
            pan_mode: false,
            pan: None,
            dragged_card: Rc::default(),
            card_grab: None,
            hovered_card: None,
            resizing: None,
            theme_picker,
            chat,
            chat_open: false,
            clipboard_open: false,
            clipboard_saving: false,
            #[cfg(target_os = "linux")]
            history: history::HistoryView::new(window, cx),
            search: search::SearchView::new(window, cx),
            note: cx
                .new(|cx| TextareaState::new(window, cx).placeholder("Write or paste a thought…")),
            name: cx.new(|cx| InputState::new(window, cx).placeholder("Space name")),
            annotation: cx
                .new(|cx| TextareaState::new(window, cx).placeholder("Why did you save this?")),
            editing_annotation: None,
            link_source: None,
            link_routes: RefCell::default(),
            link_text,
            link_edit: None,
            undo: undo::UndoHistory::default(),
            selected: Vec::new(),
            selected_links: Vec::new(),
            reminders: HashMap::new(),
            reminder_edit: None,
            selection_box: None,
            group_shift: None,
            pending: Vec::new(),
            saving_annotation: false,
            saving_answer: false,
            changing_deletion: false,
            creating: false,
            deleting_space: false,
            timeline: None,
            timeline_generation: 0,
            status: None,
        }
    }

    /// Adds a clipboard history entry to the open canvas.
    #[cfg(target_os = "linux")]
    pub fn add_clipboard_entry(&mut self, id: i64, window: &mut Window, cx: &mut Context<Self>) {
        self.add_clip(id, None, window, cx);
    }

    #[cfg(target_os = "linux")]
    pub fn open_clipboard_history(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.open_history(window, cx);
    }

    fn space(&self) -> &Space {
        &self.spaces[self.active]
    }

    /// Reads the library again after another process, such as an agent, changed it.
    pub fn reload(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.reload_revision += 1;
        if self.reloading {
            return;
        }
        self.reloading = true;
        let store = self.store.clone();
        cx.spawn_in(window, async move |this, cx| {
            loop {
                let Ok(revision) = this.update(cx, |this, _| this.ready_reload_revision()) else {
                    return;
                };
                let Some(revision) = revision else {
                    cx.background_executor()
                        .timer(Duration::from_millis(20))
                        .await;
                    continue;
                };
                let store = store.clone();
                let result: anyhow::Result<_> = cx
                    .background_spawn(async move {
                        Ok((store.load()?, store.favorites()?, store.reminders()?))
                    })
                    .await;
                let applied = this.update_in(cx, |this, window, cx| {
                    if this.ready_reload_revision() != Some(revision) {
                        return false;
                    }
                    this.reloading = false;
                    match result {
                        Ok((spaces, favorites, reminders)) if !spaces.is_empty() => {
                            this.favorites = favorites;
                            this.reminders = reminders;
                            this.replace_spaces(spaces, window, cx);
                        }
                        Ok(_) => {}
                        Err(error) => this.report(true, format!("{error:#}"), cx),
                    }
                    true
                });
                if applied.unwrap_or(true) {
                    return;
                }
            }
        })
        .detach();
    }

    fn ready_reload_revision(&self) -> Option<(u64, u64)> {
        (self.pending.is_empty()
            && !self.saving_answer
            && !self.clipboard_saving
            && !self.saving_annotation
            && !self.changing_deletion
            && !self.creating
            && !self.deleting_space
            && !self.writer.is_pending())
        .then(|| (self.reload_revision, self.writer.revision()))
    }

    fn replace_spaces(
        &mut self,
        mut spaces: Vec<Space>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let active = self.space().id;
        // Zoom belongs to the open workspace and persists after its debounce.
        let zooms: HashMap<_, _> = self
            .spaces
            .iter()
            .map(|space| (space.id, space.zoom))
            .collect();
        for space in &mut spaces {
            if let Some(&zoom) = zooms.get(&space.id) {
                space.zoom = zoom;
            }
        }
        self.spaces = spaces;
        match self.spaces.iter().position(|space| space.id == active) {
            Some(index) => self.active = index,
            None => {
                self.active = 0;
                self.switch(0, window, cx);
            }
        }
        let space = self.space();
        let stale = |id: &Uuid| !space.cards.iter().any(|card| card.id == *id);
        let stale_panel = match self.panel {
            Panel::Card(id) => stale(&id),
            _ => false,
        };
        let stale_edit = self
            .link_edit
            .is_some_and(|(source, target)| stale(&source) || stale(&target));
        let selected: Vec<Uuid> = self
            .selected
            .iter()
            .copied()
            .filter(|id| !stale(id))
            .collect();
        if self.link_source.as_ref().is_some_and(stale) {
            self.link_source = None;
        }
        self.selected = selected;
        if stale_edit {
            self.link_edit = None;
        }
        if stale_panel {
            self.set_panel(Panel::Closed, window, cx);
        }
        if self.timeline.is_some() {
            self.load_timeline(window, cx);
        }
        cx.notify();
    }

    pub fn can_close(&mut self, cx: &mut Context<Self>) -> bool {
        if self.chat.read(cx).is_running() {
            self.report(
                true,
                "Wait for the chat request or cancel it before closing.",
                cx,
            );
            return false;
        }
        if self.pending.is_empty()
            && !self.saving_answer
            && !self.clipboard_saving
            && !self.writer.is_pending()
            && !self.saving_annotation
            && !self.changing_deletion
            && !self.creating
            && !self.deleting_space
        {
            return true;
        }
        self.report(
            false,
            "Waiting for saves to finish. You can hide the window with Esc.",
            cx,
        );
        false
    }

    fn report(&mut self, error: bool, message: impl Into<String>, cx: &mut Context<Self>) {
        self.status = Some((error, message.into()));
        cx.notify();
    }

    fn set_panel(&mut self, panel: Panel, window: &mut Window, cx: &mut Context<Self>) {
        if let Panel::Card(id) = panel
            && !self.space().cards.iter().any(|card| card.id == id)
        {
            return;
        }
        if self.panel != panel {
            self.reset_annotation(window, cx);
        }
        self.panel = panel;
        match panel {
            Panel::Write => self.note.update(cx, |state, cx| state.focus(window, cx)),
            Panel::Space | Panel::RenameSpace(_) => {
                self.name.update(cx, |state, cx| state.focus(window, cx))
            }
            _ => self.focus.focus(window, cx),
        }
        cx.notify();
    }

    fn reset_annotation(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.editing_annotation = None;
        self.annotation
            .update(cx, |state, cx| state.set_value("", window, cx));
    }

    fn switch(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        if index != self.active && self.chat.read(cx).is_running() {
            self.report(
                true,
                "Wait for the chat request or cancel it before switching spaces.",
                cx,
            );
            return;
        }
        self.active = index;
        self.selected.clear();
        self.selected_links.clear();
        if self.chat_open {
            self.chat
                .update(cx, |chat, cx| chat.set_space(self.space(), window, cx));
        }
        self.link_source = None;
        self.pan = None;
        self.timeline = None;
        self.timeline_generation += 1;
        self.set_panel(Panel::Closed, window, cx);
        let id = self.space().id;
        self.writer.write(move |store| store.select(id));
    }

    #[cfg(not(target_os = "linux"))]
    fn accept_clips(&self, board: Stateful<Div>, _: &mut Context<Self>) -> Stateful<Div> {
        board
    }

    #[cfg(not(target_os = "linux"))]
    fn toggle_clipboard(&mut self, _: &mut Window, _: &mut Context<Self>) {}

    fn send_chat(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.chat.update(cx, |chat, cx| {
            chat.send(self.space(), self.store.clone(), window, cx)
        });
    }

    /// Keeps a chat answer on its canvas as a block linked to the blocks it cites.
    fn save_answer(&mut self, request: &chat::SaveAnswer, window: &Window, cx: &mut Context<Self>) {
        if self.saving_answer || self.changing_deletion || self.deleting_space {
            self.report(false, "Wait for the current canvas change to finish.", cx);
            return;
        }
        self.saving_answer = true;
        let canvas = self.space().id;
        let (turn, text, note) = (request.turn, request.answer.clone(), request.note.clone());
        let cites = request.citations.clone();
        self.reload_revision += 1;
        let reply = self
            .writer
            .submit(move |store| store.append_answer(canvas, text, note, &cites));
        cx.spawn_in(window, async move |this, cx| {
            let result = reply.recv().await.unwrap_or_else(|error| Err(error.into()));
            let _ = this.update(cx, |this, cx| {
                this.saving_answer = false;
                match result {
                    Ok((card, links)) => {
                        let id = card.id;
                        if let Some(space) = this.spaces.iter_mut().find(|space| space.id == canvas)
                        {
                            space.cards.push(card);
                            space.links.extend(links);
                        }
                        this.undo.record(canvas, undo::Change::Add(vec![id]));
                        this.chat.update(cx, |chat, cx| chat.mark_saved(turn, cx));
                        if this.space().id == canvas {
                            this.reveal_card(id);
                        }
                        this.report(false, "Answer saved as a block", cx);
                    }
                    Err(error) => this.report(true, format!("{error:#}"), cx),
                }
            });
        })
        .detach();
    }

    fn toggle_chat(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.chat_open = !self.chat_open;
        if self.chat_open {
            self.clipboard_open = false;
            self.chat
                .update(cx, |chat, cx| chat.set_space(self.space(), window, cx));
        } else {
            self.focus.focus(window, cx);
        }
        cx.notify();
    }

    fn load_timeline(&mut self, window: &Window, cx: &mut Context<Self>) {
        let space = self.space().id;
        self.timeline_generation += 1;
        let generation = self.timeline_generation;
        let store = self.store.clone();
        let task = cx.background_spawn(async move { store.timeline(space) });
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            let _ = this.update_in(cx, |this, _, cx| {
                if generation == this.timeline_generation {
                    match result {
                        Ok(events) => this.timeline = Some(events),
                        Err(error) => this.report(true, format!("{error:#}"), cx),
                    }
                    cx.notify();
                }
            });
        })
        .detach();
    }

    fn submit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        match self.panel {
            Panel::Closed if self.chat_open => self.send_chat(window, cx),
            Panel::Closed => {}
            Panel::Write => {
                let text = self.note.read(cx).value();
                if self.capture(
                    self.active,
                    Utc::now(),
                    vec![Capture::Text(text.to_string())],
                    None,
                    window,
                    cx,
                ) {
                    self.note
                        .update(cx, |state, cx| state.set_value("", window, cx));
                    self.set_panel(Panel::Closed, window, cx);
                }
            }
            Panel::Space | Panel::RenameSpace(_) if !self.creating && !self.deleting_space => {
                let name = self.name.read(cx).value();
                let name = name.trim().to_owned();
                if name.is_empty() || name.chars().count() > 80 {
                    self.report(true, "Use a space name of 1 to 80 characters.", cx);
                    return;
                }
                self.creating = true;
                self.reload_revision += 1;
                let store = self.store.clone();
                let panel = self.panel;
                let task = cx.background_spawn(async move {
                    if let Panel::RenameSpace(id) = panel {
                        store.rename_space(id, &name)?;
                        anyhow::Ok((id, name, None))
                    } else {
                        let space = store.create(name)?;
                        Ok((space.id, space.name.clone(), Some(space)))
                    }
                });
                cx.spawn_in(window, async move |this, cx| {
                    let result = task.await;
                    let _ = this.update_in(cx, |this, window, cx| {
                        this.creating = false;
                        match result {
                            Ok((_, _, Some(space))) => {
                                this.spaces.push(space);
                                if this.panel == panel {
                                    this.name
                                        .update(cx, |state, cx| state.set_value("", window, cx));
                                    this.switch(this.spaces.len() - 1, window, cx);
                                }
                            }
                            Ok((id, name, None)) => {
                                if let Some(space) =
                                    this.spaces.iter_mut().find(|space| space.id == id)
                                {
                                    space.name = name;
                                }
                                if this.panel == panel {
                                    this.name
                                        .update(cx, |state, cx| state.set_value("", window, cx));
                                    this.set_panel(Panel::Closed, window, cx);
                                }
                            }
                            Err(error) => this.report(true, format!("{error:#}"), cx),
                        }
                        cx.notify();
                    });
                })
                .detach();
            }
            Panel::Card(id)
                if !self.saving_annotation && !self.changing_deletion && !self.deleting_space =>
            {
                let text = self.annotation.read(cx).value().to_string();
                if text.trim().is_empty() {
                    self.report(true, "Enter an annotation", cx);
                    return;
                }
                let space = self.space().id;
                let store = self.store.clone();
                let editing = self.editing_annotation;
                self.saving_annotation = true;
                self.reload_revision += 1;
                let task =
                    cx.background_spawn(
                        async move { store.save_annotation(space, id, editing, text) },
                    );
                cx.spawn_in(window, async move |this, cx| {
                    let result = task.await;
                    let _ = this.update_in(cx, |this, window, cx| {
                        this.saving_annotation = false;
                        match result {
                            Ok(annotation) => {
                                if let Some(card) = this
                                    .spaces
                                    .iter_mut()
                                    .find(|item| item.id == space)
                                    .and_then(|item| {
                                        item.cards.iter_mut().find(|card| card.id == id)
                                    })
                                {
                                    if let Some(saved) = card
                                        .annotations
                                        .iter_mut()
                                        .find(|saved| saved.id == annotation.id)
                                    {
                                        *saved = annotation;
                                    } else {
                                        card.annotations.push(annotation);
                                    }
                                }
                                if this.panel == Panel::Card(id) && this.space().id == space {
                                    this.reset_annotation(window, cx);
                                    this.focus.focus(window, cx);
                                }
                                if this.space().id == space && this.timeline.is_some() {
                                    this.load_timeline(window, cx);
                                }
                                this.report(false, "Annotation saved", cx);
                            }
                            Err(error) => this.report(true, format!("{error:#}"), cx),
                        }
                    });
                })
                .detach();
                cx.notify();
            }
            _ => {}
        }
    }

    fn delete_space(&mut self, id: Uuid, window: &Window, cx: &mut Context<Self>) {
        if self.deleting_space
            || self.clipboard_saving
            || self.chat.read(cx).is_running()
            || self.creating
            || self.saving_annotation
            || self.changing_deletion
            || !self.pending.is_empty()
        {
            self.report(true, "Wait for saves before deleting a space.", cx);
            return;
        }
        self.deleting_space = true;
        self.reload_revision += 1;
        let store = self.store.clone();
        let task = cx.background_spawn(async move { store.delete_space(id) });
        cx.spawn_in(window, async move |this, cx| {
            let result = task.await;
            let _ = this.update_in(cx, |this, window, cx| {
                this.deleting_space = false;
                if let Err(error) = result {
                    this.report(true, format!("{error:#}"), cx);
                    return;
                }
                let active = this.space().id;
                this.spaces.retain(|space| space.id != id);
                this.view_offsets.remove(&id);
                if active == id {
                    this.switch(0, window, cx);
                } else {
                    this.active = this
                        .spaces
                        .iter()
                        .position(|space| space.id == active)
                        .unwrap_or(0);
                    if this.panel == Panel::DeleteSpace(id) {
                        this.set_panel(Panel::Closed, window, cx);
                    }
                }
                this.report(false, "Space deleted", cx);
            });
        })
        .detach();
        cx.notify();
    }

    fn space_row(
        &self,
        index: usize,
        space: &Space,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let id = space.id;
        let workspace = cx.weak_entity();
        button(
            cx,
            SharedString::from(id.to_string()),
            excerpt(&space.name, 20),
            self.active == index,
        )
        .w_full()
        .focusable()
        .on_click(cx.listener(move |this, _, window, cx| {
            if let Some(index) = this.spaces.iter().position(|space| space.id == id) {
                this.switch(index, window, cx);
            }
        }))
        .context_menu(move |menu, _, cx| {
            let edit = workspace.clone();
            let delete = workspace.clone();
            let can_delete = workspace
                .upgrade()
                .is_some_and(|view| view.read(cx).spaces.len() > 1);
            menu.item(
                PopupMenuItem::new("Rename space").on_click(move |_, window, cx| {
                    let _ = edit.update(cx, |this, cx| {
                        if let Some(space) = this.spaces.iter().find(|space| space.id == id) {
                            let name = space.name.clone();
                            this.name
                                .update(cx, |state, cx| state.set_value(name, window, cx));
                            this.set_panel(Panel::RenameSpace(id), window, cx);
                        }
                    });
                }),
            )
            .item(
                PopupMenuItem::new("Delete space")
                    .danger()
                    .disabled(!can_delete)
                    .on_click(move |_, window, cx| {
                        let _ = delete.update(cx, |this, cx| {
                            this.set_panel(Panel::DeleteSpace(id), window, cx)
                        });
                    }),
            )
        })
    }

    fn start_link(&mut self, id: Uuid, window: &mut Window, cx: &mut Context<Self>) {
        self.set_panel(Panel::Closed, window, cx);
        self.link_source = Some(id);
        self.report(false, "Choose a target block · Esc to cancel", cx);
    }

    fn connect_block(
        &mut self,
        link: &ConnectBlock,
        target: Uuid,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.space().id == link.space
            && link.source != target
            && self.space().cards.iter().any(|card| card.id == link.source)
        {
            self.link_source = None;
            self.connect(link.source, target, window, cx);
        }
    }

    /// Links two blocks right away, then offers the label editor. Esc keeps the link unlabelled.
    /// Reports and returns true while another canvas change is still saving.
    fn link_change_blocked(&mut self, cx: &mut Context<Self>) -> bool {
        if self.changing_deletion {
            self.report(true, "Wait for the current canvas change to finish.", cx);
        }
        self.changing_deletion
    }

    fn connect(&mut self, source: Uuid, target: Uuid, window: &mut Window, cx: &mut Context<Self>) {
        if self.link_change_blocked(cx) {
            return;
        }
        let space = self.space().id;
        let exists = self.spaces[self.active]
            .links
            .iter()
            .any(|link| link.source == source && link.target == target);
        if !exists && source != target {
            let link = BlockLink {
                source,
                target,
                label: String::new(),
            };
            let saved = link.clone();
            self.writer
                .write(move |store| store.save_link(space, &saved));
            self.record(undo::Change::Link(None, Some(link.clone())));
            self.spaces[self.active].links.push(link);
            self.report(false, "Linked. Type a label and press Enter, or Esc", cx);
        }
        self.edit_link(source, target, window, cx);
    }

    /// Opens a label field on the link's arrow, moving the view to it when it is off screen.
    fn edit_link(
        &mut self,
        source: Uuid,
        target: Uuid,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let space = self.space();
        let Some(link) = space
            .links
            .iter()
            .find(|link| link.source == source && link.target == target)
        else {
            return;
        };
        let label = link.label.clone();
        let center = |id: Uuid| {
            space
                .cards
                .iter()
                .find(|card| card.id == id)
                .map(|card| card_bounds(card).center())
        };
        if let (Some(from), Some(to)) = (center(source), center(target)) {
            let middle = (from + to) / 2.;
            let bounds = self.viewport.get();
            let on_screen = self.view_offset(space.id) + middle * space.zoom;
            if bounds.size.width > px(0.)
                && !Bounds::new(point(px(0.), px(0.)), bounds.size).contains(&on_screen)
            {
                self.view_offsets.insert(
                    space.id,
                    bounds.center() - bounds.origin - middle * space.zoom,
                );
            }
        }
        self.link_edit = Some((source, target));
        self.link_text.update(cx, |state, cx| {
            state.set_value(label, window, cx);
            state.focus(window, cx);
        });
        cx.notify();
    }

    /// Saves the label being typed. `refocus` returns the keyboard to the canvas; when the field
    /// lost focus to something else, that keeps it.
    fn save_link(&mut self, refocus: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.link_change_blocked(cx) {
            return;
        }
        let Some((source, target)) = self.link_edit.take() else {
            return;
        };
        let label = self.link_text.read(cx).value().trim().to_owned();
        let space = self.space().id;
        if let Some(link) = self.spaces[self.active]
            .links
            .iter_mut()
            .find(|link| link.source == source && link.target == target)
            && link.label != label
        {
            let before = link.clone();
            link.label = label;
            let saved = link.clone();
            self.writer
                .write(move |store| store.save_link(space, &saved));
            self.undo
                .record(space, undo::Change::Link(Some(before), Some(link.clone())));
            self.report(false, "Link label saved", cx);
        }
        if refocus {
            self.focus.focus(window, cx);
        }
        cx.notify();
    }

    fn cancel_link_edit(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.link_edit = None;
        self.focus.focus(window, cx);
        cx.notify();
    }

    fn remove_link(
        &mut self,
        source: Uuid,
        target: Uuid,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.link_change_blocked(cx) {
            return;
        }
        self.unlink(source, target);
        self.link_edit = None;
        self.focus.focus(window, cx);
        self.report(false, "Link removed", cx);
    }

    /// Removes a link from the open canvas, as one undo step.
    fn unlink(&mut self, source: Uuid, target: Uuid) {
        if self.changing_deletion {
            return;
        }
        let space = self.space().id;
        self.writer
            .write(move |store| store.remove_link(space, source, target));
        let links = &mut self.spaces[self.active].links;
        if let Some(index) = links
            .iter()
            .position(|link| link.source == source && link.target == target)
        {
            let removed = links.remove(index);
            self.record(undo::Change::Link(Some(removed), None));
        }
        self.selected_links.retain(|link| *link != (source, target));
    }

    fn change_deletion(&mut self, action: Deletion, window: &Window, cx: &mut Context<Self>) {
        let change = match action {
            Deletion::Delete(ids) => undo::Change::Delete(ids),
            Deletion::Restore(ids) => undo::Change::Add(ids),
        };
        self.run_canvas_change(change, None, window, cx);
    }

    fn paste(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let task = cx.read_from_clipboard_async();
        let space = self.space().id;
        let at = Utc::now();
        cx.spawn_in(window, async move |this, cx| {
            let result = match task.await {
                Ok(Some(item)) => {
                    let mut entries = Vec::new();
                    let mut text = String::new();
                    for entry in item.into_entries() {
                        match entry {
                            ClipboardEntry::String(value) => text.push_str(&value.text),
                            ClipboardEntry::Image(image) => entries.push(Capture::Image(image)),
                            ClipboardEntry::ExternalPaths(paths) => {
                                entries.extend(paths.0.into_iter().map(Capture::File))
                            }
                        }
                    }
                    if !text.trim().is_empty() && entries.is_empty() {
                        entries = cx
                            .background_spawn(async move { clipboard_text(text) })
                            .await;
                    }
                    Ok(entries)
                }
                Ok(None) => Ok(Vec::new()),
                Err(error) => Err(error),
            };
            let _ = this.update_in(cx, |this, window, cx| match result {
                Ok(entries) if !entries.is_empty() => {
                    if let Some(index) = this.spaces.iter().position(|item| item.id == space) {
                        this.capture(index, at, entries, None, window, cx);
                    }
                }
                Ok(_) => this.report(true, "The clipboard has no supported capture.", cx),
                Err(error) => this.report(true, error.to_string(), cx),
            });
        })
        .detach();
    }

    fn choose(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let paths = cx.prompt_for_paths(PathPromptOptions {
            files: true,
            directories: false,
            multiple: true,
            prompt: Some("Attach files".into()),
        });
        let space = self.space().id;
        cx.spawn_in(window, async move |this, cx| {
            let result = paths.await;
            let _ = this.update_in(cx, |this, window, cx| match result {
                Ok(Ok(Some(paths))) => {
                    let Some(index) = this.spaces.iter().position(|item| item.id == space) else {
                        return;
                    };
                    this.capture(
                        index,
                        Utc::now(),
                        paths.into_iter().map(Capture::File).collect(),
                        None,
                        window,
                        cx,
                    );
                }
                Ok(Ok(None)) => {}
                Ok(Err(error)) => this.report(true, format!("{error:#}"), cx),
                Err(error) => this.report(true, error.to_string(), cx),
            });
        })
        .detach();
    }

    fn view_offset(&self, space: Uuid) -> Point<Pixels> {
        self.view_offsets.get(&space).copied().unwrap_or_default()
    }

    fn reveal_card(&mut self, id: Uuid) -> bool {
        let space = self.space();
        if let Some(card) = space.cards.iter().find(|card| card.id == id) {
            let bounds = self.viewport.get();
            let card_center = card_bounds(card).center();
            self.view_offsets.insert(
                space.id,
                bounds.center() - bounds.origin - card_center * space.zoom,
            );
            true
        } else {
            false
        }
    }

    fn next_slot(&self, index: usize) -> Point<Pixels> {
        let space = &self.spaces[index];
        let top_left = -self.view_offset(space.id) / space.zoom;
        let viewport_width = (f32::from(self.viewport.get().size.width) / space.zoom).max(460.);
        let columns = ((viewport_width - MARGIN) / (WIDTH + MARGIN)).max(1.) as usize;
        // Buckets the size of one slot. A block can only overlap slots in neighbouring buckets.
        let step_x = WIDTH + MARGIN;
        let step_y = HEIGHT + MARGIN;
        let bucket = |x: f32, y: f32| ((x / step_x).floor() as i64, (y / step_y).floor() as i64);
        // Each block is filed under every bucket it covers, so resized blocks count too.
        let mut occupied: HashMap<(i64, i64), Vec<Bounds<Pixels>>> = HashMap::new();
        let blocks = space.cards.iter().map(card_bounds).chain(
            self.pending
                .iter()
                .filter(|(owner, _, _)| *owner == space.id)
                .map(|(_, _, position)| Bounds::new(*position, size(px(WIDTH), px(HEIGHT)))),
        );
        let mut count = 0;
        for block in blocks {
            let (left, top) = bucket(block.origin.x.into(), block.origin.y.into());
            let (right, bottom) = bucket(block.right().into(), block.bottom().into());
            for column in left..=right.min(left + 64) {
                for row in top..=bottom.min(top + 64) {
                    occupied.entry((column, row)).or_default().push(block);
                }
            }
            count += 1;
        }
        let free = |x: f32, y: f32| {
            let slot = Bounds::new(point(px(x), px(y)), size(px(WIDTH), px(HEIGHT)));
            let (column, row) = bucket(x, y);
            (-1..=1).all(|dx| {
                (-1..=1).all(|dy| {
                    occupied
                        .get(&(column + dx, row + dy))
                        .is_none_or(|blocks| blocks.iter().all(|block| !block.intersects(&slot)))
                })
            })
        };
        // Snap to the world grid so repeated captures stay aligned while panning.
        let start_x = (f32::from(top_left.x) / step_x).ceil() * step_x + MARGIN;
        let start_y = (f32::from(top_left.y) / step_y).ceil() * step_y + MARGIN;
        for slot in 0..=count * 4 {
            let x = start_x + step_x * (slot % columns) as f32;
            let y = start_y + step_y * (slot / columns) as f32;
            if free(x, y) {
                return point(px(x), px(y));
            }
        }
        point(px(start_x), px(start_y))
    }

    fn capture(
        &mut self,
        index: usize,
        at: Timestamp,
        entries: Vec<Capture>,
        dropped: Option<Point<Pixels>>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        if self.deleting_space || self.changing_deletion {
            self.report(true, "Wait for the canvas change to finish.", cx);
            return false;
        }
        if entries.is_empty()
            || entries
                .iter()
                .all(|entry| matches!(entry, Capture::Text(text) if text.trim().is_empty()))
        {
            self.report(true, "There is nothing to capture.", cx);
            return false;
        }
        if self.pending.len() + entries.len() > 64 {
            self.report(
                true,
                "Capture queue is full. Wait for it to finish and try a smaller batch.",
                cx,
            );
            return false;
        }
        let space = self.spaces[index].id;
        self.reload_revision += 1;
        let mut batch = Vec::with_capacity(entries.len());
        for (offset, entry) in entries.into_iter().enumerate() {
            let position = dropped
                .filter(|_| offset == 0)
                .unwrap_or_else(|| self.next_slot(index));
            let id = Uuid::new_v4();
            self.pending.push((space, id, position));
            batch.push((id, position, entry));
        }
        if dropped.is_none()
            && self.active == index
            && self.timeline.is_none()
            && let Some((_, position, _)) = batch.first()
        {
            let viewport = self.viewport.get().size;
            let current = self.view_offset(space);
            let zoom = self.spaces[index].zoom;
            if viewport.width > px(0.) && viewport.height > px(0.) {
                let reveal = |offset: Pixels, edge: Pixels, length: Pixels, viewport: Pixels| {
                    let start = px(MARGIN) - edge;
                    let end = (viewport - edge - length).min(start);
                    offset.clamp(end, start)
                };
                self.view_offsets.insert(
                    space,
                    point(
                        reveal(
                            current.x,
                            position.x * zoom,
                            px((WIDTH + MARGIN) * zoom),
                            viewport.width,
                        ),
                        reveal(
                            current.y,
                            position.y * zoom,
                            px((HEIGHT + MARGIN) * zoom),
                            viewport.height,
                        ),
                    ),
                );
            }
        }
        // A pasted block opens for annotation. A dropped one stays out of the way.
        let single = batch.len() == 1 && dropped.is_none();
        let store = self.store.clone();
        let (sender, receiver) = async_channel::bounded(batch.len());
        cx.background_spawn(async move {
            for (id, position, entry) in batch {
                let result = (|| {
                    let content = entry.into_content(&store, id)?;
                    let card = Card::new(id, at, content, position.x.into(), position.y.into());
                    store.save(space, &card)?;
                    anyhow::Ok(card)
                })();
                if sender.send((id, result)).await.is_err() {
                    break;
                }
            }
        })
        .detach();
        cx.spawn_in(window, async move |this, cx| {
            let mut failures = Vec::new();
            let mut saved = 0;
            let mut added = Vec::new();
            while let Ok((id, result)) = receiver.recv().await {
                let _ = this.update_in(cx, |this, window, cx| {
                    this.pending.retain(|(_, pending, _)| *pending != id);
                    match result {
                        Ok(card) => {
                            saved += 1;
                            added.push(card.id);
                            let active = this.space().id == space;
                            if let Some(target) =
                                this.spaces.iter_mut().find(|item| item.id == space)
                                && !target.cards.iter().any(|item| item.id == card.id)
                            {
                                target.cards.push(card);
                            }
                            if active && single && this.panel == Panel::Closed {
                                this.set_panel(Panel::Card(id), window, cx);
                            }
                        }
                        Err(error) => failures.push(format!("{error:#}")),
                    }
                    cx.notify();
                });
            }
            let _ = this.update_in(cx, |this, window, cx| {
                if this.space().id == space && this.timeline.is_some() {
                    this.load_timeline(window, cx);
                }
                if !added.is_empty() {
                    this.undo.record(space, undo::Change::Add(added));
                }
                if failures.is_empty() {
                    this.report(false, format!("{saved} saved"), cx);
                } else {
                    this.report(
                        true,
                        format!(
                            "{saved} saved · {} failed · {}",
                            failures.len(),
                            failures.join(" · ")
                        ),
                        cx,
                    );
                }
            });
        })
        .detach();
        cx.notify();
        true
    }

    fn world_point(&self, position: Point<Pixels>) -> Point<Pixels> {
        let space = self.space();
        (position - self.viewport.get().origin - self.view_offset(space.id)) / space.zoom
    }

    fn finish_drag(&mut self, moving: &MoveCard, window: &mut Window, cx: &mut Context<Self>) {
        if self.space().id != moving.space || self.timeline.is_some() {
            return;
        }
        let space = self.space();
        let Some(card) = space.cards.iter().find(|card| card.id == moving.id) else {
            return;
        };
        let position = self.world_point(clamp_drag(
            window.mouse_position() - moving.offset.get(),
            self.viewport.get(),
            card_size(card, space.zoom),
        ));
        self.move_group(moving, position, window, cx);
    }

    fn open(&mut self, id: Uuid, cx: &mut Context<Self>) {
        let Some(card) = self.space().cards.iter().find(|card| card.id == id) else {
            return;
        };
        match &card.content {
            Content::Text { text } => {
                cx.write_to_clipboard(ClipboardItem::new_string(text.clone()));
                self.report(false, "Copied to clipboard", cx);
            }
            Content::Link { url } => cx.open_url(url),
            Content::File { key, .. } => {
                let store = self.store.clone();
                let key = key.clone();
                let task = cx.background_spawn(async move {
                    anyhow::Ok(open::that_detached(store.path(&key)?)?)
                });
                cx.spawn(async move |this, cx| {
                    if let Err(error) = task.await {
                        let _ = this.update(cx, |this, cx| {
                            this.report(true, format!("{error:#}"), cx);
                        });
                    }
                })
                .detach();
            }
        }
    }

    fn zoom_canvas(&mut self, zoom: f32, anchor: Point<Pixels>, cx: &mut Context<Self>) {
        if cx.has_active_drag() {
            return;
        }
        let space = self.space();
        let zoom = zoom.clamp(MIN_ZOOM, MAX_ZOOM);
        if zoom == space.zoom {
            return;
        }
        // Scroll gestures send many zoom steps. Save only the last one.
        let (id, previous) = (space.id, space.zoom);
        self.zoom_save += 1;
        let generation = self.zoom_save;
        let timer = cx.background_executor().timer(Duration::from_millis(400));
        cx.spawn(async move |this, cx| {
            timer.await;
            let _ = this.update(cx, |this, _| {
                if this.zoom_save == generation {
                    this.writer.write(move |store| store.set_zoom(id, zoom));
                }
            });
        })
        .detach();
        let anchor = anchor - self.viewport.get().origin;
        let offset = anchored_zoom(self.view_offset(id), anchor, previous, zoom);
        self.view_offsets.insert(id, offset);
        self.spaces[self.active].zoom = zoom;
        cx.notify();
    }

    fn fit_canvas(&mut self, cx: &mut Context<Self>) {
        if cx.has_active_drag() {
            return;
        }
        let space = self.space();
        let id = space.id;
        let bounds = self.viewport.get();
        if let Some(first) = space.cards.first() {
            let area = space.cards.iter().fold(card_bounds(first), |area, card| {
                area.union(&card_bounds(card))
            });
            self.fit_area(area, 1., cx);
        } else {
            let anchor = bounds.center();
            self.zoom_canvas(1., anchor, cx);
            self.view_offsets.remove(&id);
        }
        cx.notify();
    }

    /// Zooms, up to `max_zoom`, and pans so a canvas area fills the view.
    fn fit_area(&mut self, area: Bounds<Pixels>, max_zoom: f32, cx: &mut Context<Self>) {
        let bounds = self.viewport.get();
        let zoom = ((bounds.size.width - px(2. * MARGIN)) / area.size.width)
            .min((bounds.size.height - px(2. * MARGIN)) / area.size.height)
            .clamp(MIN_ZOOM, max_zoom);
        let anchor = bounds.center();
        self.zoom_canvas(zoom, anchor, cx);
        self.view_offsets.insert(
            self.space().id,
            anchor - bounds.origin - area.center() * self.space().zoom,
        );
    }

    fn toggle_pan(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.pan_mode = !self.pan_mode;
        self.pan = None;
        self.focus.focus(window, cx);
        cx.notify();
    }

    fn start_pan(
        &mut self,
        button: MouseButton,
        position: Point<Pixels>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if !cx.has_active_drag() {
            self.pan = Some(PanGesture {
                button,
                start: position,
                offset: self.view_offset(self.space().id),
            });
            self.focus.focus(window, cx);
            cx.notify();
        }
    }

    fn stop_pan(&mut self, button: MouseButton, cx: &mut Context<Self>) {
        if self.pan.as_ref().is_some_and(|pan| pan.button == button) {
            self.pan = None;
            cx.notify();
        }
    }

    fn zoom_controls(&self, cx: &mut Context<Self>) -> Div {
        let zoom = self.space().zoom;
        div()
            .flex()
            .items_center()
            .gap_1()
            .flex_shrink_0()
            .child(
                icon_button(cx, "pan-canvas", IconName::Hand, "Pan", self.pan_mode)
                    .on_click(cx.listener(|this, _, window, cx| this.toggle_pan(window, cx))),
            )
            .child(
                icon_button(cx, "fit-canvas", IconName::Maximize, "Fit", false)
                    .on_click(cx.listener(|this, _, _, cx| this.fit_canvas(cx))),
            )
            .children(
                [
                    ("zoom-out", Some(IconName::Minus), "Zoom out", zoom / 1.25),
                    ("zoom-reset", None, "Reset zoom", 1.),
                    ("zoom-in", Some(IconName::Plus), "Zoom in", zoom * 1.25),
                ]
                .into_iter()
                .map(|(id, icon, hint, next)| {
                    let button = Button::new(id).ghost().small();
                    match icon {
                        Some(icon) => button.icon(icon),
                        None => button.label(format!("{:.0}%", zoom * 100.)),
                    }
                    .tooltip(hint)
                    .accessibility_label(hint)
                    .on_click(cx.listener(move |this, _, _, cx| {
                        this.zoom_canvas(next, this.viewport.get().center(), cx);
                    }))
                }),
            )
    }

    fn board(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = cx.theme().colors;
        let viewport = self.viewport.clone();
        let workspace = cx.weak_entity();
        let space = self.space();
        let zoom = space.zoom;
        let offset = self.view_offset(space.id);
        let visible = Bounds::new(Point::default(), self.viewport.get().size);
        let in_view = move |position, extent| {
            visible.size.width == px(0.) || Bounds::new(position, extent).intersects(&visible)
        };
        let waiting = self.pending.iter().filter(|(id, _, _)| *id == space.id);
        let (connectors, labels) = self.canvas_links(offset, visible, cx);
        div()
            .id("board")
            .relative()
            .min_w_0()
            .min_h_0()
            .flex_1()
            .overflow_hidden()
            .bg(colors.background)
            .focusable()
            .track_focus(&self.focus)
            .key_context("ScrapdeckCanvas")
            .on_action(cx.listener(|this, _: &CaptureClipboard, window, cx| this.paste(window, cx)))
            .on_action(cx.listener(|this, _: &TogglePan, window, cx| this.toggle_pan(window, cx)))
            .on_action(cx.listener(|this, _: &FitCanvas, _, cx| this.fit_canvas(cx)))
            .on_action(cx.listener(|this, _: &SelectAll, _, cx| this.select_all(cx)))
            .on_action(cx.listener(|this, _: &DeleteSelection, window, cx| {
                this.delete_selection(window, cx)
            }))
            .on_drag_move(cx.listener(|this, event: &DragMoveEvent<MoveCard>, _, cx| {
                this.track_group(event, cx)
            }))
            .capture_any_mouse_down(cx.listener(|this, event: &MouseDownEvent, window, cx| {
                if event.button == MouseButton::Middle
                    || (this.pan_mode && event.button == MouseButton::Left)
                {
                    this.start_pan(event.button, event.position, window, cx);
                    cx.stop_propagation();
                }
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, event: &MouseDownEvent, window, cx| {
                    this.focus.focus(window, cx);
                    this.start_box(event, cx);
                    // Double-clicking a link's line names it.
                    if event.click_count >= 2
                        && this.card_at(event.position).is_none()
                        && let Some((source, target)) = this.link_at(event.position)
                    {
                        this.edit_link(source, target, window, cx);
                    }
                }),
            )
            .on_mouse_move(cx.listener(|this, event: &MouseMoveEvent, window, cx| {
                this.drag_resize(event, window, cx);
                this.hover_card(event.position, cx);
                this.drag_box(event, cx);
                if let Some(pan) = &this.pan {
                    if event.pressed_button == Some(pan.button) {
                        this.view_offsets
                            .insert(this.space().id, pan.offset + event.position - pan.start);
                        cx.notify();
                    } else {
                        this.stop_pan(pan.button, cx);
                    }
                }
            }))
            .on_mouse_up(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    this.end_resize(window, cx);
                    this.end_box(cx);
                    this.stop_pan(MouseButton::Left, cx)
                }),
            )
            .on_mouse_up_out(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| {
                    this.end_resize(window, cx);
                    this.end_box(cx);
                    this.stop_pan(MouseButton::Left, cx)
                }),
            )
            .on_mouse_up(
                MouseButton::Middle,
                cx.listener(|this, _, _, cx| this.stop_pan(MouseButton::Middle, cx)),
            )
            .on_mouse_up_out(
                MouseButton::Middle,
                cx.listener(|this, _, _, cx| this.stop_pan(MouseButton::Middle, cx)),
            )
            .on_hover(cx.listener(|this, hovered: &bool, window, cx| {
                // Hovering a link handle also leaves the board, so only leaving its area counts.
                if !hovered && !this.viewport.get().contains(&window.mouse_position()) {
                    this.hovered_card = None;
                    cx.notify();
                }
            }))
            .on_scroll(cx.listener(|this, event: &ScrollEvent, _, cx| {
                if this.pan.is_some() || cx.has_active_drag() {
                    return;
                }
                let zooming = event.modifiers.control || event.modifiers.platform;
                // The one selected text block scrolls its own text instead of the canvas.
                if !zooming
                    && this.space().zoom >= DETAIL_ZOOM
                    && let &[id] = this.selected.as_slice()
                    && this.card_at(event.position) == Some(id)
                    && this
                        .space()
                        .cards
                        .iter()
                        .any(|card| card.id == id && matches!(card.content, Content::Text { .. }))
                {
                    return;
                }
                if zooming {
                    let steps = match event.delta {
                        ScrollDelta::Pixels(delta) => f32::from(delta.y) / 100.,
                        ScrollDelta::Lines(delta) => delta.y,
                    }
                    .clamp(-1., 1.);
                    this.zoom_canvas(this.space().zoom * 1.25_f32.powf(steps), event.position, cx);
                } else {
                    let mut delta = match event.delta {
                        ScrollDelta::Pixels(delta) => delta,
                        ScrollDelta::Lines(delta) => point(px(delta.x * 42.), px(delta.y * 42.)),
                    };
                    if event.modifiers.shift && delta.x == px(0.) {
                        delta = point(delta.y, px(0.));
                    }
                    let space = this.space().id;
                    this.view_offsets
                        .insert(space, this.view_offset(space) + delta);
                    cx.notify();
                }
                cx.stop_propagation();
            }))
            .map(|board| self.accept_clips(board, cx))
            .drag_over::<ExternalPaths>(move |style, _, _, _| {
                style.bg(colors.primary.opacity(0.10))
            })
            .on_drop(cx.listener(|this, files: &ExternalPaths, window, cx| {
                this.capture(
                    this.active,
                    Utc::now(),
                    files.0.iter().cloned().map(Capture::File).collect(),
                    Some(this.world_point(window.mouse_position() - point(px(20.), px(20.)))),
                    window,
                    cx,
                );
            }))
            .child(
                canvas(
                    move |bounds, window, _| {
                        if viewport.replace(bounds) != bounds {
                            let workspace = workspace.clone();
                            window.on_next_frame(move |_, cx| {
                                let _ = workspace.update(cx, |_, cx| cx.notify());
                            });
                        }
                    },
                    move |bounds, _, window, _| {
                        // Fade density by drawing a multiple of the world-grid spacing at low zoom.
                        let step = 22. * zoom;
                        let step = step * (14. / step).ceil().max(1.);
                        let start_x = f32::from(offset.x).rem_euclid(step);
                        let start_y = f32::from(offset.y).rem_euclid(step);
                        let columns = (f32::from(bounds.size.width) / step).ceil() as usize;
                        let rows = (f32::from(bounds.size.height) / step).ceil() as usize;
                        for x in 0..columns {
                            for y in 0..rows {
                                let at = bounds.origin
                                    + point(
                                        px(start_x + x as f32 * step),
                                        px(start_y + y as f32 * step),
                                    );
                                window.paint_quad(fill(
                                    Bounds::new(at, size(px(1.3), px(1.3))),
                                    colors.border,
                                ));
                            }
                        }
                    },
                )
                .absolute()
                .size_full(),
            )
            .when(
                space.cards.is_empty() && waiting.clone().next().is_none(),
                |board| {
                    board.child(
                        div()
                            .absolute()
                            .top(px(46.))
                            .left(px(28.))
                            .text_color(colors.muted_foreground)
                            .text_sm()
                            .child("Paste or drop something here."),
                    )
                },
            )
            .child(connectors)
            .children(space.cards.iter().filter_map(|card| {
                let shift = self.group_offset(card.id, cx);
                let position = offset + (point(px(card.x), px(card.y)) + shift) * zoom;
                in_view(position, card_size(card, zoom)).then(|| self.tile(card, position, cx))
            }))
            .when(
                zoom >= CONTROLS_ZOOM && !self.pan_mode && self.pan.is_none(),
                |board| {
                    let hovered = self
                        .hovered_card
                        .filter(|id| {
                            self.dragged_card.get() != Some(*id) && self.resizing.is_none()
                        })
                        .and_then(|id| space.cards.iter().find(|card| card.id == id));
                    board.children(hovered.into_iter().flat_map(|card| {
                        let position = offset + point(px(card.x * zoom), px(card.y * zoom));
                        self.connector_handles(card, position, zoom, cx)
                    }))
                },
            )
            .when(zoom >= CONTROLS_ZOOM, |board| {
                board.children(space.cards.iter().filter_map(|card| {
                    let position = offset
                        + (point(px(card.x), px(card.y)) + self.group_offset(card.id, cx)) * zoom;
                    let dragged = cx.has_active_drag() && self.dragged_card.get() == Some(card.id);
                    (in_view(position, card_size(card, zoom)) && !dragged)
                        .then(|| image_caption(card, self.preview_path(card), position, zoom, cx))
                        .flatten()
                }))
            })
            .child(labels)
            .children(self.block_toolbar(cx))
            .children(self.render_box(cx))
            .children(waiting.filter_map(|(owner, id, position)| {
                let position = offset + *position * zoom;
                in_view(position, size(px(WIDTH * zoom), px(HEIGHT * zoom))).then(|| {
                    div()
                        .id(SharedString::from(format!("{owner}-{id}")))
                        .absolute()
                        .top(position.y)
                        .left(position.x)
                        .w(px(WIDTH * zoom))
                        .h(px(HEIGHT * zoom))
                        .rounded_lg()
                        .border_1()
                        .border_color(colors.border)
                        .bg(colors.secondary)
                        .p_3()
                        .text_sm()
                        .text_color(colors.muted_foreground)
                        .child("Saving…")
                })
            }))
            .when(self.pan_mode || self.pan.is_some(), |board| {
                board.child(div().id("pan-surface").absolute().size_full().cursor(
                    if self.pan.is_some() {
                        CursorStyle::ClosedHand
                    } else {
                        CursorStyle::OpenHand
                    },
                ))
            })
    }

    fn canvas_links(
        &self,
        offset: Point<Pixels>,
        visible: Bounds<Pixels>,
        cx: &mut Context<Self>,
    ) -> (Div, Div) {
        let space = self.space();
        let mut overlay = div().absolute().size_full();
        if space.links.is_empty() {
            return (div(), overlay);
        }
        let mut cache = self.link_routes.borrow_mut();
        let colors = cx.theme().colors;
        let zoom = space.zoom;
        let mut lines = Vec::new();
        let mut chosen = Vec::new();
        let moving = self.moving_group(cx);
        for (link, route) in space.links.iter().zip(cache.get(space)) {
            if moving.contains(&link.source) || moving.contains(&link.target) {
                continue;
            }
            let Some(route) = route else { continue };
            let bounds = Bounds::new(
                offset + route.bounds.origin * zoom,
                size(
                    route.bounds.size.width * zoom,
                    route.bounds.size.height * zoom,
                ),
            );
            if visible.size.width > px(0.) && !visible.intersects(&bounds) {
                continue;
            }
            let (source, target) = (link.source, link.target);
            let curve = route.curve.map(|point| offset + point * zoom);
            let selected = self.selected_links.contains(&(source, target));
            if selected {
                chosen.push(curve);
            } else {
                lines.push(curve);
            }
            let at = offset + route.label * zoom;
            if self.link_edit == Some((source, target)) {
                overlay = overlay.child(self.link_editor(at, cx));
                continue;
            }
            if zoom < CONTROLS_ZOOM || (visible.size.width > px(0.) && !visible.contains(&at)) {
                continue;
            }
            // Like a canvas of index cards: a label sits on its line, and an unlabelled link
            // offers one only while it is selected.
            let only = selected && self.selected_links.len() == 1 && self.selected.is_empty();
            if link.label.is_empty() && !only {
                continue;
            }
            let label = if link.label.is_empty() {
                div().italic().child("Add label")
            } else {
                div().child(excerpt(&link.label, 40))
            };
            overlay = overlay.child(
                div()
                    .absolute()
                    .left(at.x - px(120.))
                    .top(at.y - px(12.))
                    .w(px(240.))
                    .flex()
                    .justify_center()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_1p5()
                            .h(px(24.))
                            .px_2()
                            .rounded_md()
                            .bg(colors.background)
                            .when(selected, |pill| {
                                pill.border_1().border_color(colors.primary)
                            })
                            .text_xs()
                            .occlude()
                            .child(
                                label
                                    .id(SharedString::from(format!("link-{source}-{target}")))
                                    .text_color(if link.label.is_empty() {
                                        colors.muted_foreground
                                    } else {
                                        colors.foreground
                                    })
                                    .cursor_pointer()
                                    .tooltip(|window, cx| {
                                        Tooltip::new("Edit label").build(window, cx)
                                    })
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.edit_link(source, target, window, cx)
                                    })),
                            )
                            .when(only, |pill| {
                                pill.child(
                                    div()
                                        .id("remove-selected-link")
                                        .cursor_pointer()
                                        .text_color(colors.muted_foreground)
                                        .hover(|icon| icon.text_color(colors.danger))
                                        .child(Icon::new(IconName::Trash).size_3p5())
                                        .tooltip(|window, cx| {
                                            Tooltip::new("Remove link").build(window, cx)
                                        })
                                        .on_click(cx.listener(move |this, _, window, cx| {
                                            this.remove_link(source, target, window, cx)
                                        })),
                                )
                            }),
                    ),
            );
        }
        let connectors = div().absolute().size_full().child(
            canvas(
                |_, _, _| {},
                move |bounds, _, window, _| {
                    let arrow = arrow_size(zoom);
                    let line = colors.muted_foreground.opacity(0.82);
                    paint_curves(window, bounds.origin, &lines, 1.8, arrow, line);
                    paint_curves(window, bounds.origin, &chosen, 2.6, arrow, colors.primary);
                },
            )
            .absolute()
            .size_full(),
        );
        (connectors, overlay)
    }

    /// The label field drawn on a link's arrow while it is being named.
    fn link_editor(&self, at: Point<Pixels>, cx: &mut Context<Self>) -> impl IntoElement + use<> {
        let colors = cx.theme().colors;
        let Some((source, target)) = self.link_edit else {
            return div();
        };
        div()
            .absolute()
            .left((at.x - px(110.)).max(px(4.)))
            .top(at.y - px(14.))
            .w(px(220.))
            .flex()
            .items_center()
            .gap_1()
            .p_0p5()
            .rounded_md()
            .bg(colors.background)
            .border_1()
            .border_color(colors.primary)
            .shadow_md()
            .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
            .capture_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" {
                    this.cancel_link_edit(window, cx);
                    cx.stop_propagation();
                }
            }))
            .child(
                div()
                    .flex_1()
                    .child(Input::new(&self.link_text).small().appearance(false)),
            )
            .child(
                bare_icon_button(cx, "remove-link", IconName::Trash, false).on_click(cx.listener(
                    move |this, _, window, cx| this.remove_link(source, target, window, cx),
                )),
            )
    }

    /// Dots on the middle of each side of a block. Dragging one to another block links them;
    /// clicking one starts a link to the next block clicked.
    fn connector_handles(
        &self,
        card: &Card,
        position: Point<Pixels>,
        zoom: f32,
        cx: &mut Context<Self>,
    ) -> Vec<Stateful<Div>> {
        let id = card.id;
        let space = self.space().id;
        let colors = cx.theme().colors;
        let tile = Bounds::new(position, card_size(card, zoom));
        diagram::Side::ALL
            .into_iter()
            .map(|side| {
                let viewport = self.viewport.clone();
                let center = side.anchor(tile, px(0.));
                div()
                    .id(SharedString::from(format!("connector-{side:?}-{id}")))
                    .absolute()
                    .top(center.y - px(9.))
                    .left(center.x - px(9.))
                    .size(px(18.))
                    .flex()
                    .items_center()
                    .justify_center()
                    .rounded_full()
                    .occlude()
                    .cursor(CursorStyle::Crosshair)
                    .child(
                        div()
                            .size(px(10.))
                            .rounded_full()
                            .bg(colors.background)
                            .border_2()
                            .border_color(colors.primary),
                    )
                    .hover(move |handle| handle.bg(colors.primary.opacity(0.3)))
                    .tooltip(|window, cx| {
                        Tooltip::new("Drag to another block to link it").build(window, cx)
                    })
                    .on_click(cx.listener(move |this, _, window, cx| {
                        cx.stop_propagation();
                        this.start_link(id, window, cx);
                    }))
                    .on_drop(cx.listener(move |this, link: &ConnectBlock, window, cx| {
                        this.connect_block(link, id, window, cx);
                    }))
                    .on_drag(
                        ConnectBlock { space, source: id },
                        move |_, cursor_offset, _, cx| {
                            cx.new(|_| ConnectorPreview {
                                socket: viewport.get().origin + center,
                                side,
                                zoom,
                                viewport: viewport.clone(),
                                cursor_offset,
                            })
                        },
                    )
            })
            .collect()
    }

    fn tile(
        &self,
        card: &Card,
        position: Point<Pixels>,
        cx: &mut Context<Self>,
    ) -> impl IntoElement + use<> {
        let colors = cx.theme().colors;
        let id = card.id;
        let selected = self.selected.contains(&id)
            || self.panel == Panel::Card(id)
            || self.link_source == Some(id);
        let space = self.space().id;
        let zoom = self.space().zoom;
        let workspace = cx.weak_entity();
        let link_workspace = workspace.clone();
        let source = self.dragged_card.clone();
        let viewport = self.viewport.clone();
        let focused = self.selected == [id] && self.resizing.is_none();
        card_face(card, self.preview_path(card), selected, focused, zoom, cx)
            .id(SharedString::from(id.to_string()))
            .absolute()
            .top(position.y)
            .left(position.x)
            .when(cx.has_active_drag() && source.get() == Some(id), |tile| {
                tile.opacity(0.)
            })
            .cursor_pointer()
            .hover(move |style| style.border_color(colors.muted_foreground))
            .drag_over::<ConnectBlock>(move |style, link, _, _| {
                if link.space == space && link.source != id {
                    style
                        .border_color(colors.primary)
                        .bg(colors.primary.opacity(0.18))
                } else {
                    style
                }
            })
            .on_drop(cx.listener(move |this, link: &ConnectBlock, window, cx| {
                this.connect_block(link, id, window, cx);
            }))
            .when_some(
                self.reminders.get(&id).copied().filter(|_| zoom >= 0.2),
                |tile, due| tile.child(reminder::badge(due, zoom, cx)),
            )
            .when(self.is_favorite(id) && zoom >= 0.2, |tile| {
                tile.child(
                    div()
                        .absolute()
                        .bottom(px(5. * zoom))
                        .right(px(8. * zoom))
                        .text_color(colors.primary)
                        .child(Icon::new(IconName::StarFill).size(px((14. * zoom).max(10.)))),
                )
            })
            .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                this.click_card(id, event, window, cx)
            }))
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(move |this, event: &MouseDownEvent, _, _| {
                    this.card_grab =
                        Some((id, event.position - this.viewport.get().origin - position));
                }),
            )
            .when(zoom >= CONTROLS_ZOOM && !self.pan_mode, |tile| {
                tile.children(self.resize_handles(card, cx))
            })
            .on_drag(
                MoveCard {
                    id,
                    space,
                    offset: Cell::default(),
                },
                move |moving, offset, _, cx| {
                    let (face, related, grab) = workspace
                        .update(cx, |workspace, _| {
                            let grab = workspace
                                .card_grab
                                .take()
                                .filter(|(card_id, _)| *card_id == id)
                                .map_or(offset, |(_, grab)| grab);
                            let face = workspace
                                .space()
                                .cards
                                .iter()
                                .find(|card| card.id == id)
                                .map(|card| (card.clone(), workspace.preview_path(card)));
                            let offset = workspace.view_offset(space);
                            let group = if workspace.selected.contains(&id) {
                                workspace.selected.clone()
                            } else {
                                Vec::new()
                            };
                            let other_blocks = workspace.space().links.iter().filter_map(|link| {
                                if link.source == id {
                                    Some((link.target, true))
                                } else if link.target == id {
                                    Some((link.source, false))
                                } else {
                                    None
                                }
                            });
                            let related = other_blocks
                                .filter_map(|(peer, outgoing)| {
                                    let peer = workspace
                                        .space()
                                        .cards
                                        .iter()
                                        .find(|card| card.id == peer)
                                        .filter(|peer| !group.contains(&peer.id))?;
                                    let at = card_bounds(peer);
                                    Some((
                                        peer.id,
                                        Bounds::new(
                                            offset + at.origin * zoom,
                                            card_size(peer, zoom),
                                        ),
                                        outgoing,
                                    ))
                                })
                                .collect();
                            (face, related, grab)
                        })
                        .unwrap_or((None, Vec::new(), offset));
                    moving.offset.set(grab);
                    source.set(Some(id));
                    cx.new(|_| DragPreview {
                        face,
                        related,
                        selected,
                        viewport: viewport.clone(),
                        zoom,
                        offset: grab,
                        cursor_offset: offset,
                        source: source.clone(),
                        id,
                    })
                },
            )
            .context_menu(move |menu, _, cx| {
                let link = link_workspace.clone();
                let delete = link_workspace.clone();
                let can_delete = link_workspace.upgrade().is_some_and(|view| {
                    let view = view.read(cx);
                    !view.changing_deletion && !view.saving_annotation && !view.deleting_space
                });
                let star = link_workspace.clone();
                let (remind, unremind) = (link_workspace.clone(), link_workspace.clone());
                let reminded = link_workspace
                    .upgrade()
                    .is_some_and(|view| view.read(cx).reminders.contains_key(&id));
                let favorite = link_workspace
                    .upgrade()
                    .is_some_and(|view| view.read(cx).is_favorite(id));
                menu.item(
                    PopupMenuItem::new(if favorite {
                        "Remove from favorites"
                    } else {
                        "Add to favorites"
                    })
                    .on_click(move |_, _, cx| {
                        let _ = star.update(cx, |this, cx| this.toggle_favorite(id, cx));
                    }),
                )
                .item(
                    PopupMenuItem::new(if reminded {
                        "Change reminder…"
                    } else {
                        "Remind me…"
                    })
                    .on_click(move |_, _, cx| {
                        let _ = remind.update(cx, |this, cx| this.edit_reminder(id, cx));
                    }),
                )
                .when(reminded, |menu| {
                    menu.item(
                        PopupMenuItem::new("Cancel reminder").on_click(move |_, _, cx| {
                            let _ = unremind.update(cx, |this, cx| this.cancel_reminder(id, cx));
                        }),
                    )
                })
                .item(
                    PopupMenuItem::new("Link to block").on_click(move |_, window, cx| {
                        let _ = link.update(cx, |this, cx| this.start_link(id, window, cx));
                    }),
                )
                .item(
                    PopupMenuItem::new("Delete block")
                        .danger()
                        .disabled(!can_delete)
                        .on_click(move |_, window, cx| {
                            let _ = delete.update(cx, |this, cx| {
                                if this.space().id == space {
                                    this.change_deletion(Deletion::Delete(vec![id]), window, cx);
                                }
                            });
                        }),
                )
            })
    }

    fn preview_path(&self, card: &Card) -> Option<PathBuf> {
        matches!(card.content, Content::File { preview: true, .. })
            .then(|| self.store.preview_path(card.id))
    }

    fn timeline(&self, events: &[Event], cx: &mut Context<Self>) -> impl IntoElement {
        let colors = cx.theme().colors;
        let cards: HashMap<_, _> = self
            .space()
            .cards
            .iter()
            .map(|card| (card.id, card))
            .collect();
        let mut previous_day = None;
        div()
            .id("timeline-feed")
            .min_w_0()
            .flex_1()
            .overflow_y_scroll()
            .p_6()
            .child(
                div()
                    .text_lg()
                    .font_weight(FontWeight::SEMIBOLD)
                    .child("Timeline"),
            )
            .when(events.is_empty(), |list| {
                list.child(
                    div()
                        .mt_3()
                        .text_color(colors.muted_foreground)
                        .child("Captures and annotations will appear here."),
                )
            })
            .children(events.iter().enumerate().map(|(index, event)| {
                let id = event.card;
                let local = event.at.with_timezone(&Local);
                let day = local.date_naive();
                let new_day = previous_day.replace(day) != Some(day);
                let card = cards.get(&id);
                let source = card.map_or_else(
                    || "Deleted block".to_owned(),
                    |card| timeline_preview(card.content.label()),
                );
                let source_row = div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .when_some(card, |row, card| {
                        row.child(
                            div()
                                .flex_shrink_0()
                                .rounded_full()
                                .px_2()
                                .bg(colors.secondary)
                                .text_xs()
                                .text_color(colors.primary)
                                .child(card.content.kind()),
                        )
                    })
                    .child(
                        div()
                            .min_w_0()
                            .truncate()
                            .text_color(if event.is_capture() {
                                colors.foreground
                            } else {
                                colors.muted_foreground
                            })
                            .child(source),
                    );
                div()
                    .when(new_day, |group| {
                        group.child(
                            div()
                                .mt_5()
                                .mb_2()
                                .text_sm()
                                .font_weight(FontWeight::SEMIBOLD)
                                .child(day.format("%A, %-d %B %Y").to_string()),
                        )
                    })
                    .child(
                        div()
                            .relative()
                            .ml_1()
                            .pl_4()
                            .py_1()
                            .border_l_1()
                            .border_color(colors.border)
                            .child(
                                div()
                                    .absolute()
                                    .top(px(17.))
                                    .left(px(-4.))
                                    .size(px(7.))
                                    .rounded_full()
                                    .bg(colors.primary),
                            )
                            .child(
                                div()
                                    .id(("event", index))
                                    .px_3()
                                    .py_2()
                                    .rounded_md()
                                    .flex()
                                    .gap_3()
                                    .when(card.is_some(), |row| {
                                        row.cursor_pointer()
                                            .hover(move |row| row.bg(colors.secondary))
                                            .on_click(cx.listener(move |this, _, window, cx| {
                                                this.reveal_card(id);
                                                this.set_panel(Panel::Card(id), window, cx)
                                            }))
                                    })
                                    .child(
                                        div()
                                            .w(px(62.))
                                            .flex_shrink_0()
                                            .text_xs()
                                            .text_color(colors.muted_foreground)
                                            .child(local.format("%H:%M:%S").to_string()),
                                    )
                                    .child(
                                        div()
                                            .flex_1()
                                            .min_w_0()
                                            .text_size(if event.is_capture() {
                                                px(14.)
                                            } else {
                                                px(12.)
                                            })
                                            .when(!event.is_capture(), |details| {
                                                details.child(
                                                    div()
                                                        .mb_1()
                                                        .text_sm()
                                                        .font_weight(FontWeight::MEDIUM)
                                                        .child(excerpt(&event.description, 240)),
                                                )
                                            })
                                            .child(source_row),
                                    ),
                            ),
                    )
            }))
    }

    fn panel(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = cx.theme().colors;
        let title = match self.panel {
            Panel::Closed => "",
            Panel::Write => "New text",
            Panel::Space => "New space",
            Panel::RenameSpace(_) => "Rename space",
            Panel::DeleteSpace(_) => "Delete space",
            Panel::Card(_) => "Info",
        };
        let mut section = div()
            .id("inspector")
            .w(px(290.))
            .flex_shrink_0()
            .min_h_0()
            .overflow_y_scroll()
            .border_l_1()
            .border_color(colors.border)
            .bg(colors.popover)
            .p_4()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .mb_4()
                    .child(div().font_weight(FontWeight::SEMIBOLD).child(title))
                    .child(
                        bare_icon_button(cx, "close-panel", IconName::Close, false).on_click(
                            cx.listener(|this, _, window, cx| {
                                this.set_panel(Panel::Closed, window, cx);
                            }),
                        ),
                    ),
            );
        match self.panel {
            Panel::Closed => {}
            Panel::Write => {
                section = section.child(Textarea::new(&self.note).h(px(172.))).child(
                    button(cx, "save-text", "Save capture", true)
                        .mt_3()
                        .on_click(cx.listener(|this, _, window, cx| this.submit(window, cx))),
                );
            }
            Panel::Space | Panel::RenameSpace(_) => {
                section = section.child(Input::new(&self.name)).child(
                    button(
                        cx,
                        "create-space",
                        if self.creating {
                            "Saving…"
                        } else if matches!(self.panel, Panel::RenameSpace(_)) {
                            "Save name"
                        } else {
                            "Create space"
                        },
                        true,
                    )
                    .mt_3()
                    .on_click(cx.listener(|this, _, window, cx| this.submit(window, cx))),
                );
            }
            Panel::DeleteSpace(id) => {
                if let Some(space) = self.spaces.iter().find(|space| space.id == id) {
                    section = section.child(div().text_sm().child(format!(
                        "Delete “{}” and all of its captures and history? This can’t be undone.",
                        space.name
                    ))).child(
                        button(cx, "confirm-delete-space", if self.deleting_space { "Deleting…" } else { "Delete space" }, false)
                            .mt_3().text_color(colors.danger)
                            .on_click(cx.listener(move |this, _, window, cx| this.delete_space(id, window, cx))),
                    );
                }
            }
            Panel::Card(id) => {
                if let Some(card) = self.space().cards.iter().find(|card| card.id == id) {
                    let (icon, action) = match card.content {
                        Content::Text { .. } => (IconName::Copy, "Copy text"),
                        Content::Link { .. } => (IconName::ExternalLink, "Open link"),
                        Content::File { .. } => (IconName::ExternalLink, "Open attachment"),
                    };
                    let favorite = self.is_favorite(id);
                    let card_actions = div()
                        .mt_2()
                        .flex()
                        .flex_wrap()
                        .gap_2()
                        .child(
                            icon_button(cx, "open-card", icon, action, false)
                                .on_click(cx.listener(move |this, _, _, cx| this.open(id, cx))),
                        )
                        .child(
                            icon_button(
                                cx,
                                "favorite-card",
                                if favorite {
                                    IconName::StarFill
                                } else {
                                    IconName::Star
                                },
                                if favorite {
                                    "Favorite"
                                } else {
                                    "Add to favorites"
                                },
                                false,
                            )
                            .on_click(
                                cx.listener(move |this, _, _, cx| this.toggle_favorite(id, cx)),
                            ),
                        )
                        .when(
                            !self.changing_deletion && !self.saving_annotation,
                            |actions| {
                                actions.child(
                                    icon_button(
                                        cx,
                                        "delete-block",
                                        IconName::Trash,
                                        "Delete block",
                                        false,
                                    )
                                    .text_color(colors.danger)
                                    .on_click(cx.listener(
                                        move |this, _, window, cx| {
                                            this.change_deletion(
                                                Deletion::Delete(vec![id]),
                                                window,
                                                cx,
                                            );
                                        },
                                    )),
                                )
                            },
                        );
                    section = section
                        .child(
                            div()
                                .text_xs()
                                .text_color(colors.muted_foreground)
                                .child(format_timestamp(card.captured_at)),
                        )
                        .child(
                            div()
                                .id("card-content")
                                .max_h(px(210.))
                                .overflow_y_scroll()
                                .mt_2()
                                .text_sm()
                                .child(excerpt(card.content.label(), 6000)),
                        )
                        .child(card_actions)
                        .child(self.card_links(id, cx))
                        .child(
                            div()
                                .mt_5()
                                .mb_2()
                                .text_sm()
                                .font_weight(FontWeight::MEDIUM)
                                .child("Annotations"),
                        )
                        .children(card.annotations.iter().map(|annotation| {
                            let annotation_id = annotation.id;
                            let body = annotation.body.clone();
                            let mut item = div()
                                .rounded_md()
                                .border_1()
                                .border_color(colors.border)
                                .mb_2()
                                .p_2();
                            if self.editing_annotation == Some(annotation_id) {
                                item = item.child(self.annotation_editor(cx));
                            } else {
                                item = item.child(div().text_sm().child(body.clone()));
                                if !self.saving_annotation {
                                    item = item.child(
                                        button(
                                            cx,
                                            ("edit-annotation", annotation_id as usize),
                                            "Edit",
                                            false,
                                        )
                                        .mt_2()
                                        .on_click(
                                            cx.listener(move |this, _, window, cx| {
                                                this.editing_annotation = Some(annotation_id);
                                                this.annotation.update(cx, |state, cx| {
                                                    state.set_value(body.clone(), window, cx);
                                                    state.focus(window, cx);
                                                });
                                                cx.notify();
                                            }),
                                        ),
                                    );
                                }
                            }
                            item
                        }))
                        .when(self.editing_annotation.is_none(), |section| {
                            section.child(self.annotation_editor(cx))
                        });
                }
            }
        }
        section
    }

    /// The block's links. A row opens the other block; its label opens the link editor.
    fn card_links(&self, id: Uuid, cx: &mut Context<Self>) -> Div {
        let colors = cx.theme().colors;
        let space = self.space();
        let rows = space.links.iter().filter_map(|link| {
            let (other, outgoing) = if link.source == id {
                (link.target, true)
            } else if link.target == id {
                (link.source, false)
            } else {
                return None;
            };
            let card = space.cards.iter().find(|card| card.id == other)?;
            let (source, target) = (link.source, link.target);
            let label = if link.label.is_empty() {
                "Add label".to_owned()
            } else {
                excerpt(&link.label, 40)
            };
            Some(
                div()
                    .id(SharedString::from(format!("card-link-{source}-{target}")))
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_2()
                    .py_1()
                    .rounded_md()
                    .cursor_pointer()
                    .hover(|row| row.bg(colors.secondary))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        if this.reveal_card(other) {
                            this.set_panel(Panel::Card(other), window, cx);
                        }
                    }))
                    .child(div().text_color(colors.primary).child(if outgoing {
                        "→"
                    } else {
                        "←"
                    }))
                    .child(
                        div()
                            .min_w_0()
                            .flex_1()
                            .truncate()
                            .text_sm()
                            .child(scrapdeck_core::search::title(card.content.label())),
                    )
                    .child(
                        div()
                            .id(SharedString::from(format!(
                                "card-link-label-{source}-{target}"
                            )))
                            .flex_shrink_0()
                            .text_xs()
                            .text_color(colors.muted_foreground)
                            .hover(|label| label.text_color(colors.foreground))
                            .on_click(cx.listener(move |this, _, window, cx| {
                                cx.stop_propagation();
                                this.edit_link(source, target, window, cx);
                            }))
                            .child(label),
                    ),
            )
        });
        div()
            .mt_5()
            .flex()
            .flex_col()
            .gap_1()
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .text_sm()
                    .font_weight(FontWeight::MEDIUM)
                    .child("Links")
                    .child(
                        icon_button(cx, "link-to", IconName::Link, "Link to…", false)
                            .text_xs()
                            .py_0p5()
                            .on_click(cx.listener(move |this, _, window, cx| {
                                this.open_link_picker(id, window, cx)
                            })),
                    ),
            )
            .children(rows)
    }

    fn annotation_editor(&self, cx: &mut Context<Self>) -> Div {
        let editing = self.editing_annotation.is_some();
        let label = if self.saving_annotation {
            "Saving…"
        } else if editing {
            "Save changes"
        } else {
            "Add annotation"
        };
        div()
            .child(
                Textarea::new(&self.annotation)
                    .h(px(108.))
                    .disabled(self.saving_annotation),
            )
            .child(
                div()
                    .mt_2()
                    .flex()
                    .items_center()
                    .gap_2()
                    .child(
                        button(cx, "save-annotation", label, true)
                            .on_click(cx.listener(|this, _, window, cx| this.submit(window, cx))),
                    )
                    .when(editing && !self.saving_annotation, |actions| {
                        actions.child(button(cx, "cancel-annotation", "Cancel", false).on_click(
                            cx.listener(|this, _, window, cx| {
                                this.reset_annotation(window, cx);
                                this.focus.focus(window, cx);
                                cx.notify();
                            }),
                        ))
                    }),
            )
    }
}

impl Render for Workspace {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        #[cfg(target_os = "linux")]
        if self.history.open {
            return self.render_history(cx).into_any_element();
        }
        #[cfg(target_os = "linux")]
        let history_button = icon_button(
            cx,
            "open-history",
            IconName::ClipboardList,
            "Clipboard history",
            false,
        )
        .on_click(cx.listener(|this, _, window, cx| this.open_history(window, cx)));
        let colors = cx.theme().colors;
        let count = self.space().cards.len();
        let timeline = self.timeline.is_some();
        div()
            .id("workspace")
            .when(cfg!(target_os = "linux"), |div| {
                #[cfg(target_os = "linux")]
                let div =
                    div.on_action(cx.listener(|this, _: &OpenHistory, window, cx| {
                        this.open_history(window, cx)
                    }));
                div
            })
            .on_drop(cx.listener(|this, moving: &MoveCard, window, cx| {
                this.finish_drag(moving, window, cx);
            }))
            .key_context("Scrapdeck")
            .relative()
            .size_full()
            .flex()
            .bg(colors.background)
            .on_action(cx.listener(|this, _: &OpenSearch, window, cx| this.open_search(window, cx)))
            .on_action(cx.listener(|this, _: &ToggleFavorite, _, cx| {
                if let Panel::Card(id) = this.panel {
                    this.toggle_favorite(id, cx);
                }
            }))
            .on_action(cx.listener(|this, _: &LinkBlock, window, cx| {
                if let Panel::Card(id) = this.panel {
                    this.open_link_picker(id, window, cx);
                }
            }))
            .text_color(colors.foreground)
            .on_action(cx.listener(|this, _: &CaptureClipboard, window, cx| this.paste(window, cx)))
            .on_action(
                cx.listener(|this, _: &Compose, window, cx| {
                    this.set_panel(Panel::Write, window, cx)
                }),
            )
            .on_action(cx.listener(|this, _: &Submit, window, cx| this.submit(window, cx)))
            .on_action(cx.listener(|this, _: &Undo, window, cx| this.undo_step(false, window, cx)))
            .on_action(cx.listener(|this, _: &Redo, window, cx| this.undo_step(true, window, cx)))
            .on_action(cx.listener(|this, _: &Dismiss, window, cx| {
                if this.reminder_edit.take().is_some() {
                    cx.notify();
                } else if this.chat_open && this.chat.read(cx).is_running() {
                    this.chat.update(cx, |chat, cx| chat.cancel(cx));
                } else if this.link_edit.is_some() {
                    this.cancel_link_edit(window, cx);
                } else if this.link_source.take().is_some() {
                    this.report(false, "Link cancelled", cx);
                } else if this.panel != Panel::Closed {
                    this.set_panel(Panel::Closed, window, cx);
                } else if !this.selected.is_empty() || !this.selected_links.is_empty() {
                    this.selected.clear();
                    this.selected_links.clear();
                    cx.notify();
                } else if this.chat_open {
                    this.toggle_chat(window, cx);
                } else if !crate::sway("move scratchpad") {
                    window.minimize_window();
                }
            }))
            .child(
                div()
                    .w(px(180.))
                    .min_h_0()
                    .flex_shrink_0()
                    .bg(colors.sidebar)
                    .border_r_1()
                    .border_color(colors.border)
                    .flex()
                    .flex_col()
                    .p_3()
                    .gap_3()
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .gap_2()
                            .px_2()
                            .py_2()
                            .child(div().size(px(9.)).rounded_full().bg(colors.primary))
                            .child(
                                div()
                                    .text_lg()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child("Scrapdeck"),
                            ),
                    )
                    .child(
                        icon_button(cx, "open-search", IconName::Search, "Search", false)
                            .child(
                                div()
                                    .ml_auto()
                                    .text_xs()
                                    .text_color(colors.muted_foreground)
                                    .child(if cfg!(target_os = "macos") {
                                        "⌘K"
                                    } else {
                                        "Ctrl K"
                                    }),
                            )
                            .on_click(
                                cx.listener(|this, _, window, cx| this.open_search(window, cx)),
                            ),
                    )
                    .when(cfg!(target_os = "linux"), |sidebar| {
                        #[cfg(target_os = "linux")]
                        let sidebar = sidebar.child(history_button);
                        sidebar
                    })
                    .children(self.render_favorites(cx))
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .px_2()
                            .text_sm()
                            .text_color(colors.muted_foreground)
                            .child("Spaces")
                            .child(
                                bare_icon_button(cx, "new-space", IconName::Plus, false).on_click(
                                    cx.listener(|this, _, window, cx| {
                                        this.set_panel(Panel::Space, window, cx);
                                    }),
                                ),
                            ),
                    )
                    .child(
                        div()
                            .id("spaces")
                            .overflow_y_scroll()
                            .flex_1()
                            .min_h_0()
                            .flex()
                            .flex_col()
                            .gap_1()
                            .children(
                                self.spaces
                                    .iter()
                                    .enumerate()
                                    .map(|(index, space)| self.space_row(index, space, cx)),
                            ),
                    )
                    .child(
                        div().h(px(32.)).flex_shrink_0().child(
                            Select::new(&self.theme_picker)
                                .accessibility_label("Theme")
                                .title_prefix("Theme: ")
                                .w_full(),
                        ),
                    ),
            )
            .child(
                div()
                    .min_w_0()
                    .flex_1()
                    .flex()
                    .flex_col()
                    .child(
                        div()
                            .flex()
                            .h(px(68.))
                            .flex_shrink_0()
                            .items_center()
                            .justify_between()
                            .px_5()
                            .border_b_1()
                            .border_color(colors.border)
                            .bg(colors.popover)
                            .child(
                                div()
                                    .min_w_0()
                                    .truncate()
                                    .text_lg()
                                    .font_weight(FontWeight::SEMIBOLD)
                                    .child(excerpt(&self.space().name, 27)),
                            )
                            .child(
                                div()
                                    .flex()
                                    .gap_2()
                                    .flex_shrink_0()
                                    .when(cfg!(target_os = "linux"), |bar| {
                                        bar.child(
                                            icon_button(
                                                cx,
                                                "clipboard",
                                                IconName::ClipboardList,
                                                "Clipboard",
                                                self.clipboard_open,
                                            )
                                            .on_click(
                                                cx.listener(|this, _, window, cx| {
                                                    this.toggle_clipboard(window, cx)
                                                }),
                                            ),
                                        )
                                    })
                                    .child(
                                        icon_button(
                                            cx,
                                            "timeline",
                                            if timeline {
                                                IconName::LayoutDashboard
                                            } else {
                                                IconName::Timeline
                                            },
                                            if timeline { "Canvas" } else { "Timeline" },
                                            false,
                                        )
                                        .on_click(
                                            cx.listener(|this, _, window, cx| {
                                                if this.timeline.is_some() {
                                                    this.timeline.take();
                                                    this.timeline_generation += 1;
                                                    this.focus.focus(window, cx);
                                                    cx.notify();
                                                } else {
                                                    this.timeline = Some(Vec::new());
                                                    this.load_timeline(window, cx);
                                                }
                                            }),
                                        ),
                                    )
                                    .child(
                                        icon_button(
                                            cx,
                                            "chat",
                                            IconName::MessageSquare,
                                            "Chat",
                                            self.chat_open,
                                        )
                                        .on_click(
                                            cx.listener(|this, _, window, cx| {
                                                this.toggle_chat(window, cx)
                                            }),
                                        ),
                                    )
                                    .child(
                                        icon_button(
                                            cx,
                                            "attach",
                                            IconName::Paperclip,
                                            "Attach",
                                            false,
                                        )
                                        .on_click(
                                            cx.listener(|this, _, window, cx| {
                                                this.choose(window, cx)
                                            }),
                                        ),
                                    )
                                    .child(
                                        icon_button(
                                            cx,
                                            "paste",
                                            IconName::ClipboardPaste,
                                            "Paste",
                                            false,
                                        )
                                        .on_click(
                                            cx.listener(|this, _, window, cx| {
                                                this.paste(window, cx)
                                            }),
                                        ),
                                    )
                                    .child(
                                        icon_button(
                                            cx,
                                            "compose",
                                            IconName::Plus,
                                            "New text",
                                            true,
                                        )
                                        .on_click(
                                            cx.listener(|this, _, window, cx| {
                                                this.set_panel(Panel::Write, window, cx)
                                            }),
                                        ),
                                    ),
                            ),
                    )
                    .child(
                        div()
                            .flex()
                            .min_h_0()
                            .min_w_0()
                            .flex_1()
                            .child(match &self.timeline {
                                Some(events) => self.timeline(events, cx).into_any_element(),
                                None => self.board(cx).into_any_element(),
                            })
                            .when(self.panel != Panel::Closed, |body| {
                                body.child(self.panel(cx))
                            })
                            .when(self.clipboard_open, |body| {
                                #[cfg(target_os = "linux")]
                                let body = body.child(self.render_clipboard(cx));
                                body
                            })
                            .when(self.chat_open, |body| {
                                body.child(
                                    div()
                                        .w(px(CHAT_WIDTH))
                                        .flex_shrink_0()
                                        .min_h_0()
                                        .flex()
                                        .border_l_1()
                                        .border_color(colors.border)
                                        .child(self.chat.clone()),
                                )
                            }),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .h(px(32.))
                            .flex_shrink_0()
                            .px_4()
                            .bg(colors.popover)
                            .border_t_1()
                            .border_color(colors.border)
                            .text_xs()
                            .text_color(colors.muted_foreground)
                            .child(
                                div().overflow_hidden().child(match &self.status {
                                    Some((bad, message)) => div()
                                        .text_color(if *bad {
                                            colors.danger
                                        } else {
                                            colors.muted_foreground
                                        })
                                        .child(message.clone()),
                                    None => div().child(if cfg!(target_os = "macos") {
                                        "⌘V to paste"
                                    } else {
                                        "Ctrl+V to paste"
                                    }),
                                }),
                            )
                            .when_some(
                                self.space()
                                    .last_deleted
                                    .filter(|_| !self.changing_deletion && !self.saving_annotation),
                                |bar, id| {
                                    bar.child(
                                        icon_button(
                                            cx,
                                            "undo-delete",
                                            IconName::Undo2,
                                            "Undo delete",
                                            false,
                                        )
                                        .flex_shrink_0()
                                        .py_0p5()
                                        .text_xs()
                                        .on_click(
                                            cx.listener(move |this, _, window, cx| {
                                                this.change_deletion(
                                                    Deletion::Restore(vec![id]),
                                                    window,
                                                    cx,
                                                );
                                            }),
                                        ),
                                    )
                                },
                            )
                            .when(!timeline, |bar| bar.child(self.zoom_controls(cx)))
                            .child(div().flex_shrink_0().pl_3().child(
                                if self.pending.is_empty() {
                                    format!(
                                        "{count} {}",
                                        if count == 1 { "capture" } else { "captures" }
                                    )
                                } else {
                                    format!("Saving {}", self.pending.len())
                                },
                            )),
                    ),
            )
            .when(self.search.open, |root| root.child(self.render_search(cx)))
            .children(self.render_reminder_editor(cx))
            .into_any_element()
    }
}

/// Paints link curves in one color, `width` thick, with arrowheads `arrow` long.
fn paint_curves(
    window: &mut Window,
    origin: Point<Pixels>,
    curves: &[[Point<Pixels>; 4]],
    width: f32,
    arrow: f32,
    color: Hsla,
) {
    if curves.is_empty() {
        return;
    }
    let mut line = PathBuilder::stroke(px(width));
    let mut heads = PathBuilder::fill();
    for curve in curves {
        diagram::append_curve(&mut line, &mut heads, curve, origin, arrow);
    }
    if let Ok(path) = line.build() {
        window.paint_path(path, color);
    }
    if let Ok(path) = heads.build() {
        window.paint_path(path, color);
    }
}

fn arrow_size(zoom: f32) -> f32 {
    (12. * zoom).clamp(6., 14.)
}

/// A block's place and size on the canvas, in canvas units.
fn card_bounds(card: &Card) -> Bounds<Pixels> {
    Bounds::new(
        point(px(card.x), px(card.y)),
        size(px(card.width), px(card.height)),
    )
}

fn card_size(card: &Card, zoom: f32) -> Size<Pixels> {
    size(px(card.width * zoom), px(card.height * zoom))
}

/// The name of an image, above its block like a file's name on a canvas of cards.
fn image_caption(
    card: &Card,
    preview: Option<PathBuf>,
    position: Point<Pixels>,
    zoom: f32,
    cx: &App,
) -> Option<Div> {
    let Content::File { name, .. } = &card.content else {
        return None;
    };
    preview.filter(|_| zoom >= DETAIL_ZOOM)?;
    Some(
        div()
            .absolute()
            .left(position.x)
            .top(position.y - px(22.))
            .w(px(card.width * zoom))
            .h(px(20.))
            .truncate()
            .text_sm()
            .text_color(cx.theme().colors.muted_foreground)
            .child(name.clone()),
    )
}

/// A block's face. A `focused` text block scrolls through all of its text.
fn card_face(
    card: &Card,
    preview: Option<PathBuf>,
    selected: bool,
    focused: bool,
    zoom: f32,
    cx: &App,
) -> Div {
    let colors = cx.theme().colors;
    let face = div()
        .text_color(colors.foreground)
        .w(px(card.width * zoom))
        .h(px(card.height * zoom))
        .flex()
        .flex_col()
        .gap(px(8. * zoom))
        .rounded_lg()
        .border_2()
        .border_color(if selected {
            colors.primary
        } else {
            colors.border
        })
        .bg(colors.secondary)
        .overflow_hidden();
    // An image fills its block, with its name shown above it on the canvas.
    if let Some(path) = preview.as_ref().filter(|_| zoom >= DETAIL_ZOOM) {
        return face.child(img(path.clone()).size_full().object_fit(ObjectFit::Contain));
    }
    let face = face
        .p(px(12. * zoom))
        // A footer strip keeps the reminder and favourite marks clear of the content.
        .pb(px(26. * zoom));
    if zoom < DETAIL_ZOOM {
        return overview_face(face, card, preview, zoom);
    }
    face.child(
        div()
            .flex()
            .justify_between()
            .text_size(px(12. * zoom))
            .line_height(px(16. * zoom))
            .text_color(colors.muted_foreground)
            .child(div().text_color(colors.primary).child(card.content.kind()))
            .child(
                card.captured_at
                    .with_timezone(&Local)
                    .format("%H:%M")
                    .to_string(),
            ),
    )
    .child(card_preview(card, focused, zoom, cx))
    .when_some(card.annotations.last(), |tile, annotation| {
        tile.child(
            div()
                .text_size(px(12. * zoom))
                .line_height(px(16. * zoom))
                .text_color(colors.muted_foreground)
                .overflow_hidden()
                .child(excerpt(&annotation.body, 75)),
        )
    })
}

/// Below this zoom a block shows only its title or image, at a size that stays readable.
const DETAIL_ZOOM: f32 = 0.55;
/// Below this zoom blocks hide their toolbar, link handles, and link labels.
const CONTROLS_ZOOM: f32 = 0.35;

fn overview_face(face: Div, card: &Card, preview: Option<PathBuf>, zoom: f32) -> Div {
    // Too small to read even at the minimum size: keep the shape only.
    if zoom < 0.2 {
        return face;
    }
    let size = (30. * zoom).clamp(9., 13.);
    let line = size * 1.3;
    let room = (card.height - 24.) * zoom;
    if let Some(path) = preview {
        return face.child(
            img(path)
                .size_full()
                .rounded_sm()
                .object_fit(ObjectFit::Contain),
        );
    }
    let title = match &card.content {
        Content::Link { url } => link_preview(url).0.to_owned(),
        content => scrapdeck_core::search::title(content.label()),
    };
    face.child(
        div()
            .w_full()
            .min_w_0()
            .text_size(px(size))
            .line_height(px(line))
            .font_weight(FontWeight::MEDIUM)
            .overflow_hidden()
            .text_ellipsis()
            .line_clamp(((room / line).floor() as usize).max(1))
            .child(title),
    )
}

fn card_preview(card: &Card, focused: bool, zoom: f32, cx: &App) -> Stateful<Div> {
    let colors = cx.theme().colors;
    let body = div()
        .id("block-body")
        .flex_1()
        .min_h_0()
        .overflow_hidden()
        .text_size(px(14. * zoom))
        .line_height(px(20. * zoom));
    match &card.content {
        Content::Text { text } if focused => body.overflow_y_scroll().child(excerpt(text, 20_000)),
        Content::Text { text } => {
            // About as much text as the block has room for.
            let room = (card.width * card.height / 90.) as usize;
            body.child(excerpt(text, room.max(240)))
        }
        Content::Link { url } => {
            let (host, path) = link_preview(url);
            body.child(
                div()
                    .font_weight(FontWeight::MEDIUM)
                    .truncate()
                    .child(excerpt(host, 60)),
            )
            .when(!path.is_empty(), |body| {
                body.child(
                    div()
                        .text_size(px(12. * zoom))
                        .text_color(colors.muted_foreground)
                        .overflow_hidden()
                        .child(excerpt(path, 100)),
                )
            })
        }
        Content::File {
            name, mime, bytes, ..
        } => {
            let kind = mime.split('/').next().unwrap_or("file");
            let size = if *bytes >= 1024 * 1024 {
                format!("{:.1} MB", *bytes as f64 / (1024. * 1024.))
            } else if *bytes >= 1024 {
                format!("{:.1} KB", *bytes as f64 / 1024.)
            } else {
                format!("{bytes} B")
            };
            body.child(
                div()
                    .font_weight(FontWeight::MEDIUM)
                    .child(excerpt(name, 100)),
            )
            .child(
                div()
                    .text_size(px(12. * zoom))
                    .text_color(colors.muted_foreground)
                    .child(format!("{kind} · {size}")),
            )
        }
    }
}

fn link_preview(url: &str) -> (&str, &str) {
    let address = url.split_once("://").map_or(url, |(_, address)| address);
    let index = address.find(['/', '?', '#']).unwrap_or(address.len());
    let host = address[..index].rsplit('@').next().unwrap_or_default();
    let path = address[index..]
        .split(['?', '#'])
        .next()
        .unwrap_or_default();
    (host, path.strip_prefix('/').unwrap_or(path))
}

fn clipboard_text(text: String) -> Vec<Capture> {
    match scrapdeck_capture::file_paths(&text) {
        Some(paths) if paths.iter().all(|path| path.is_file()) => {
            paths.into_iter().map(Capture::File).collect()
        }
        _ => vec![Capture::Text(text)],
    }
}

fn button(
    cx: &App,
    id: impl Into<ElementId>,
    label: impl Into<SharedString>,
    primary: bool,
) -> Stateful<Div> {
    button_frame(cx, id, primary).child(label.into())
}

fn button_frame(cx: &App, id: impl Into<ElementId>, primary: bool) -> Stateful<Div> {
    let colors = cx.theme().colors;
    div()
        .id(id)
        .cursor_pointer()
        .rounded_md()
        .px_3()
        .py_1p5()
        .text_sm()
        .font_weight(FontWeight::MEDIUM)
        .text_color(if primary {
            colors.primary_foreground
        } else {
            colors.foreground
        })
        .bg(if primary {
            colors.primary
        } else {
            colors.secondary
        })
        .hover(move |style| {
            style.bg(if primary {
                colors.primary_hover
            } else {
                colors.border
            })
        })
}

fn timeline_preview(text: &str) -> String {
    const LIMIT: usize = 110;
    let flattened: String = text
        .split_whitespace()
        .flat_map(|word| std::iter::once(' ').chain(word.chars()))
        .skip(1)
        .take(LIMIT + 1)
        .collect();
    excerpt(&flattened, LIMIT)
}

fn excerpt(text: &str, limit: usize) -> String {
    let mut characters = text.chars();
    let mut result: String = characters.by_ref().take(limit).collect();
    if characters.next().is_some() {
        result.push('…');
    }
    result
}

fn format_timestamp(time: Timestamp) -> String {
    time.with_timezone(&Local)
        .format("%d %b %Y · %H:%M:%S %:z")
        .to_string()
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::{Content, Panel, Store, Workspace, bind_keys, clipboard_text};
    use chrono::Utc;
    use gpui::{AppContext, QuitMode, WindowOptions};
    use std::{cell::RefCell, rc::Rc, time::Duration};

    #[test]
    fn canvas_zoom_keeps_the_world_point_under_the_pointer_after_panning() {
        use gpui::{point, px};
        let offset = point(px(900.), px(-700.));
        let mouse = point(px(160.), px(240.));
        let old_world = (mouse - offset) / 0.75;
        let new_offset = super::anchored_zoom(offset, mouse, 0.75, 1.5);
        assert_eq!((mouse - new_offset) / 1.5, old_world);
        assert!(old_world.x < px(0.) && old_world.y > px(0.));
    }

    #[test]
    fn drag_stays_inside_canvas_bounds_even_when_the_card_is_wider() {
        use gpui::{Bounds, point, px, size};
        let bounds = Bounds::new(point(px(180.), px(60.)), size(px(500.), px(300.)));
        assert_eq!(
            super::clamp_drag(point(px(10.), px(500.)), bounds, size(px(214.), px(166.))),
            point(px(180.), px(194.)),
        );
        assert_eq!(
            super::clamp_drag(point(px(900.), px(10.)), bounds, size(px(520.), px(166.))),
            bounds.origin,
        );
    }

    #[test]
    fn capture_and_annotate_through_the_headless_window() -> anyhow::Result<()> {
        let root = tempfile::tempdir()?;
        let store = Store::open(root.path().into())?;
        let space = store.create("Inbox".into())?;
        let space_id = space.id;
        let source = root.path().join("Example file.txt");
        std::fs::write(&source, b"source bytes")?;
        let outcome = Rc::new(RefCell::new(None));
        let result_slot = outcome.clone();

        gpui_platform::headless()
            .with_quit_mode(QuitMode::Explicit)
            .run(move |cx| {
                gpui_component::init(cx);
                bind_keys(cx);
                let window = cx
                    .open_window(WindowOptions::default(), |window, cx| {
                        cx.new(|cx| {
                            Workspace::new(store.clone(), vec![space], 0, Vec::new(), window, cx)
                        })
                    })
                    .unwrap();
                cx.spawn(async move |cx| {
                    let result = async {
                        window.update(cx, |view, window, cx| {
                            view.capture(
                                0,
                                Utc::now(),
                                clipboard_text(source.to_string_lossy().into_owned()),
                                None,
                                window,
                                cx,
                            );
                        })?;
                        for _ in 0..100 {
                            if window.update(cx, |view, _, _| view.pending.is_empty())? {
                                break;
                            }
                            cx.background_executor()
                                .timer(Duration::from_millis(10))
                                .await;
                        }
                        let card = store.load()?[0]
                            .cards
                            .first()
                            .cloned()
                            .ok_or_else(|| anyhow::anyhow!("Capture did not complete"))?;
                        let Content::File { key, .. } = card.content else {
                            anyhow::bail!("Expected an attachment");
                        };
                        std::fs::remove_file(source)?;
                        anyhow::ensure!(std::fs::read(store.path(&key)?)? == b"source bytes");

                        window.update(cx, |view, window, cx| {
                            anyhow::ensure!(view.panel == Panel::Card(card.id));
                            view.annotation.update(cx, |annotation, cx| {
                                annotation.set_value("Why this mattered", window, cx);
                            });
                            view.submit(window, cx);
                            anyhow::Ok(())
                        })??;
                        for _ in 0..100 {
                            if !window.update(cx, |view, _, _| view.saving_annotation)? {
                                break;
                            }
                            cx.background_executor()
                                .timer(Duration::from_millis(10))
                                .await;
                        }
                        anyhow::ensure!(
                            store.timeline(space_id)?[0].description == "Why this mattered"
                        );
                        let (release, blocked) = async_channel::bounded::<()>(1);
                        window.update(cx, |view, window, cx| {
                            view.writer.write(move |store| {
                                blocked.recv_blocking()?;
                                store.move_card(space_id, card.id, 431., 123.)
                            });
                            view.spaces[0].cards[0].x = 431.;
                            view.reload(window, cx);
                            view.reload(window, cx);
                        })?;
                        cx.background_executor()
                            .timer(Duration::from_millis(30))
                            .await;
                        anyhow::ensure!(window.update(cx, |view, _, _| {
                            view.reloading && view.spaces[0].cards[0].x == 431.
                        })?);
                        release.try_send(())?;
                        for _ in 0..100 {
                            if !window.update(cx, |view, _, _| view.reloading)? {
                                break;
                            }
                            cx.background_executor()
                                .timer(Duration::from_millis(10))
                                .await;
                        }
                        anyhow::ensure!(window.update(cx, |view, _, _| {
                            !view.reloading && view.spaces[0].cards[0].x == 431.
                        })?);
                        anyhow::Ok(())
                    }
                    .await;
                    result_slot.replace(Some(result));
                    cx.update(|cx| cx.quit());
                })
                .detach();
            });
        outcome
            .take()
            .ok_or_else(|| anyhow::anyhow!("Window exited before completing the test"))?
    }

    #[test]
    fn saves_a_chat_answer_as_a_linked_block() -> anyhow::Result<()> {
        let root = tempfile::tempdir()?;
        let store = Store::open(root.path().into())?;
        let space = store.create("Inbox".into())?;
        let evidence = store.add_text(space.id, "Evidence".into(), None)?;
        let spaces = store.load()?;
        let outcome = Rc::new(RefCell::new(None));
        let result_slot = outcome.clone();
        gpui_platform::headless()
            .with_quit_mode(QuitMode::Explicit)
            .run(move |cx| {
                gpui_component::init(cx);
                bind_keys(cx);
                let window = cx
                    .open_window(WindowOptions::default(), |window, cx| {
                        cx.new(|cx| {
                            Workspace::new(store.clone(), spaces, 0, Vec::new(), window, cx)
                        })
                    })
                    .unwrap();
                cx.spawn(async move |cx| {
                    let result = async {
                        window.update(cx, |view, window, cx| {
                            view.record(super::undo::Change::Add(vec![evidence.id]));
                            let request = super::chat::SaveAnswer {
                                turn: 0,
                                answer: "It holds because of the evidence.".into(),
                                note: "Codex answer to: why?".into(),
                                citations: vec![evidence.id],
                            };
                            view.save_answer(&request, window, cx);
                            view.undo_step(false, window, cx);
                            anyhow::ensure!(view.saving_answer && !view.changing_deletion);
                            anyhow::Ok(())
                        })??;
                        cx.background_executor()
                            .timer(Duration::from_millis(150))
                            .await;
                        window.update(cx, |view, window, cx| {
                            let space = view.space();
                            anyhow::ensure!(space.cards.len() == 2);
                            anyhow::ensure!(space.links.len() == 1);
                            anyhow::ensure!(space.links[0].target == evidence.id);
                            view.undo_step(false, window, cx);
                            let request = super::chat::SaveAnswer {
                                turn: 0,
                                answer: "Second answer.".into(),
                                note: "Codex answer to: why?".into(),
                                citations: vec![evidence.id],
                            };
                            view.save_answer(&request, window, cx);
                            anyhow::ensure!(view.changing_deletion && !view.saving_answer);
                            anyhow::Ok(())
                        })??;
                        cx.background_executor()
                            .timer(Duration::from_millis(150))
                            .await;
                        window.update(cx, |view, _, _| {
                            anyhow::ensure!(view.space().cards.len() == 1);
                            anyhow::Ok(())
                        })??;
                        anyhow::ensure!(store.load()?[0].cards.len() == 1);
                        anyhow::Ok(())
                    }
                    .await;
                    result_slot.replace(Some(result));
                    cx.update(|cx| cx.quit());
                })
                .detach();
            });
        outcome
            .take()
            .ok_or_else(|| anyhow::anyhow!("Window exited before completing the test"))?
    }
}
