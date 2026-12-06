//! Search palette across every canvas. Ctrl+K opens it; Enter jumps to the block.

use super::{Panel, Workspace};
use gpui::prelude::*;
use gpui::*;
use gpui_component::{
    ActiveTheme as _,
    input::{Input, InputEvent, InputState, SelectAll},
};
use scrapdeck_core::search::Hit;
use std::{ops::Range, time::Duration};
use uuid::Uuid;

const RESULTS: usize = 40;

pub(super) struct SearchView {
    pub(super) open: bool,
    /// Picking a link target for this block, limited to its canvas.
    link_from: Option<Uuid>,
    query: Entity<InputState>,
    hits: Vec<Hit>,
    selected: usize,
    generation: u64,
    error: Option<String>,
    scroll: ScrollHandle,
}

impl SearchView {
    pub(super) fn new(window: &mut Window, cx: &mut Context<Workspace>) -> Self {
        let query = cx.new(|cx| {
            InputState::new(window, cx).placeholder("Search blocks, notes, links, and files")
        });
        cx.subscribe_in(&query, window, |this, _, event, window, cx| {
            if this.search.open && matches!(event, InputEvent::Change) {
                this.run_search(Duration::from_millis(120), window, cx);
            }
        })
        .detach();
        Self {
            open: false,
            link_from: None,
            query,
            hits: Vec::new(),
            selected: 0,
            generation: 0,
            error: None,
            scroll: ScrollHandle::new(),
        }
    }
}

impl Workspace {
    pub(super) fn open_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.show_search(None, window, cx);
    }

    pub(super) fn open_link_picker(
        &mut self,
        from: Uuid,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.show_search(Some(from), window, cx);
    }

    fn show_search(
        &mut self,
        link_from: Option<Uuid>,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        self.search.open = true;
        self.search.link_from = link_from;
        self.search
            .query
            .update(cx, |query, cx| query.focus(window, cx));
        window.dispatch_action(Box::new(SelectAll), cx);
        self.run_search(Duration::ZERO, window, cx);
    }

    fn close_search(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.search.open = false;
        self.search.link_from = None;
        self.search.generation += 1;
        self.focus.focus(window, cx);
        cx.notify();
    }

    fn run_search(&mut self, delay: Duration, window: &mut Window, cx: &mut Context<Self>) {
        self.search.generation += 1;
        let generation = self.search.generation;
        let query = self.search.query.read(cx).value().to_string();
        let store = self.store.clone();
        let link_from = self.search.link_from;
        let canvas = link_from.map(|_| self.space().id);
        let timer = cx.background_executor().timer(delay);
        cx.spawn_in(window, async move |this, cx| {
            timer.await;
            let current = this.update(cx, |this, _| this.search.generation == generation);
            if !current.unwrap_or(false) {
                return;
            }
            let result = cx
                .background_spawn(async move { store.search(&query, canvas, RESULTS + 1) })
                .await
                .map(|mut hits| {
                    hits.retain(|hit| Some(hit.card) != link_from);
                    hits.truncate(RESULTS);
                    hits
                });
            let _ = this.update(cx, |this, cx| {
                let search = &mut this.search;
                if search.generation != generation {
                    return;
                }
                search.selected = 0;
                search.scroll.scroll_to_item(0);
                match result {
                    Ok(hits) => (search.hits, search.error) = (hits, None),
                    Err(error) => search.error = Some(format!("{error:#}")),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn move_search_selection(&mut self, down: bool, cx: &mut Context<Self>) {
        let search = &mut self.search;
        let last = search.hits.len().saturating_sub(1);
        search.selected = if down {
            (search.selected + 1).min(last)
        } else {
            search.selected.saturating_sub(1)
        };
        search.scroll.scroll_to_item(search.selected);
        cx.notify();
    }

    fn open_hit(&mut self, index: usize, window: &mut Window, cx: &mut Context<Self>) {
        let Some(hit) = self.search.hits.get(index) else {
            return;
        };
        let (canvas, card) = (hit.canvas, hit.card);
        if let Some(source) = self.search.link_from {
            self.close_search(window, cx);
            self.connect(source, card, window, cx);
            return;
        }
        let Some(position) = self.spaces.iter().position(|space| space.id == canvas) else {
            return;
        };
        if position != self.active {
            self.switch(position, window, cx);
            if self.active != position {
                return;
            }
        }
        self.close_search(window, cx);
        self.chat_open = false;
        self.timeline = None;
        if self.reveal_card(card) {
            self.set_panel(Panel::Card(card), window, cx);
        }
    }

    pub(super) fn render_search(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = cx.theme().colors;
        let search = &self.search;
        let query = search.query.read(cx).value();
        let terms: Vec<String> = query
            .split(|ch: char| !ch.is_alphanumeric())
            .filter(|term| !term.is_empty())
            .map(str::to_lowercase)
            .collect();
        let linking = search.link_from.and_then(|id| {
            let card = self.space().cards.iter().find(|card| card.id == id)?;
            Some(format!(
                "Link “{}” to…",
                super::excerpt(card.content.label(), 48)
            ))
        });
        let empty = if search.error.is_some() {
            None
        } else if query.trim().is_empty() {
            Some("No blocks yet. Paste or drop something on a canvas.")
        } else {
            Some("No matching blocks.")
        };
        div()
            .id("search-overlay")
            .key_context("ScrapdeckSearch")
            .absolute()
            .inset_0()
            .flex()
            .justify_center()
            .pt(px(72.))
            .bg(colors.overlay)
            .on_mouse_down(
                MouseButton::Left,
                cx.listener(|this, _, window, cx| this.close_search(window, cx)),
            )
            .on_action(
                cx.listener(|this, _: &super::Dismiss, window, cx| this.close_search(window, cx)),
            )
            .capture_key_down(cx.listener(|this, event: &KeyDownEvent, window, cx| {
                if event.keystroke.modifiers.modified() {
                    return;
                }
                match event.keystroke.key.as_str() {
                    "down" => this.move_search_selection(true, cx),
                    "up" => this.move_search_selection(false, cx),
                    "enter" => this.open_hit(this.search.selected, window, cx),
                    _ => return,
                }
                cx.stop_propagation();
            }))
            .child(
                div()
                    .id("search-palette")
                    .w(px(620.))
                    .max_h(px(520.))
                    .flex()
                    .flex_col()
                    .rounded_lg()
                    .border_1()
                    .border_color(colors.border)
                    .bg(colors.popover)
                    .shadow_lg()
                    .overflow_hidden()
                    .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                    .when_some(linking, |palette, title| {
                        palette.child(
                            div()
                                .px_4()
                                .pt_3()
                                .text_sm()
                                .text_color(colors.muted_foreground)
                                .child(title),
                        )
                    })
                    .child(
                        div()
                            .p_2()
                            .border_b_1()
                            .border_color(colors.border)
                            .child(Input::new(&search.query).appearance(false).w_full()),
                    )
                    .when_some(search.error.as_ref(), |palette, error| {
                        palette.child(
                            div()
                                .px_4()
                                .py_3()
                                .text_sm()
                                .text_color(colors.danger)
                                .child(error.clone()),
                        )
                    })
                    .when(search.hits.is_empty(), |palette| {
                        palette.when_some(empty, |palette, message| {
                            palette.child(
                                div()
                                    .px_4()
                                    .py_3()
                                    .text_sm()
                                    .text_color(colors.muted_foreground)
                                    .child(message),
                            )
                        })
                    })
                    .child(
                        div()
                            .id("search-results")
                            .track_scroll(&search.scroll)
                            .overflow_y_scroll()
                            .min_h_0()
                            .flex_1()
                            .p_1()
                            .children(search.hits.iter().enumerate().map(|(index, hit)| {
                                let selected = index == search.selected;
                                let detail = if hit.snippet.is_empty() || hit.snippet == hit.title {
                                    String::new()
                                } else {
                                    hit.snippet.clone()
                                };
                                div()
                                    .id(("search-hit", index))
                                    .flex()
                                    .flex_col()
                                    .gap_0p5()
                                    .px_3()
                                    .py_2()
                                    .rounded_md()
                                    .cursor_pointer()
                                    .when(selected, |row| row.bg(colors.accent))
                                    .hover(|row| row.bg(colors.secondary))
                                    .on_click(cx.listener(move |this, _, window, cx| {
                                        this.open_hit(index, window, cx)
                                    }))
                                    .child(
                                        div()
                                            .flex()
                                            .gap_2()
                                            .text_xs()
                                            .text_color(colors.muted_foreground)
                                            .child(div().text_color(colors.primary).child(hit.kind))
                                            .child(hit.canvas_name.clone()),
                                    )
                                    .child(div().truncate().child(highlighted(&hit.title, &terms)))
                                    .when(!detail.is_empty(), |row| {
                                        row.child(
                                            div()
                                                .text_sm()
                                                .truncate()
                                                .text_color(colors.muted_foreground)
                                                .child(highlighted(&detail, &terms)),
                                        )
                                    })
                            })),
                    )
                    .child(
                        div()
                            .px_4()
                            .py_2()
                            .border_t_1()
                            .border_color(colors.border)
                            .text_xs()
                            .text_color(colors.muted_foreground)
                            .child("↑ ↓ Select · Enter Open · Esc Close"),
                    ),
            )
    }
}

/// Bolds the words that start with a search term, as FTS prefix matching does.
fn highlighted(text: &str, terms: &[String]) -> StyledText {
    let mut ranges: Vec<Range<usize>> = Vec::new();
    let mut start = None;
    for (index, ch) in text.char_indices().chain([(text.len(), ' ')]) {
        match (ch.is_alphanumeric(), start) {
            (true, None) => start = Some(index),
            (false, Some(begin)) => {
                let word = text[begin..index].to_lowercase();
                if terms.iter().any(|term| word.starts_with(term.as_str())) {
                    ranges.push(begin..index);
                }
                start = None;
            }
            _ => {}
        }
    }
    let style = HighlightStyle {
        font_weight: Some(FontWeight::BOLD),
        ..Default::default()
    };
    StyledText::new(text.to_owned()).with_highlights(ranges.into_iter().map(|range| (range, style)))
}

#[cfg(all(test, target_os = "linux"))]
mod tests {
    use super::super::{Panel, Workspace, bind_keys};
    use crate::store::Store;
    use gpui::{AppContext as _, QuitMode, WindowOptions};
    use std::{cell::RefCell, rc::Rc, time::Duration};

    #[test]
    fn search_jumps_to_blocks_and_picks_link_targets() -> anyhow::Result<()> {
        let root = tempfile::tempdir()?;
        let store = Store::open(root.path().into())?;
        let inbox = store.create("Inbox".into())?;
        store.add_text(inbox.id, "Unrelated inbox note".into(), None)?;
        let research = store.create("Research".into())?;
        let card = store.add_text(research.id, "Latency budget for the API".into(), None)?;
        let target = store.add_text(research.id, "Caching plan".into(), None)?;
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
                        cx.new(|cx| Workspace::new(store.clone(), spaces, 0, window, cx))
                    })
                    .unwrap();
                cx.spawn(async move |cx| {
                    let result = async {
                        window.update(cx, |view, window, cx| {
                            view.search
                                .query
                                .update(cx, |query, cx| query.set_value("budg", window, cx));
                            view.open_search(window, cx);
                        })?;
                        for _ in 0..100 {
                            if window.update(cx, |view, _, _| !view.search.hits.is_empty())? {
                                break;
                            }
                            cx.background_executor()
                                .timer(Duration::from_millis(10))
                                .await;
                        }
                        window.update(cx, |view, window, cx| {
                            anyhow::ensure!(view.search.hits.len() == 1);
                            view.open_hit(0, window, cx);
                            anyhow::ensure!(!view.search.open);
                            anyhow::ensure!(view.space().id == research.id);
                            anyhow::ensure!(view.panel == Panel::Card(card.id));
                            view.search
                                .query
                                .update(cx, |query, cx| query.set_value("", window, cx));
                            view.open_link_picker(card.id, window, cx);
                            view.search.hits.clear();
                            anyhow::Ok(())
                        })??;
                        for _ in 0..100 {
                            if window.update(cx, |view, _, _| !view.search.hits.is_empty())? {
                                break;
                            }
                            cx.background_executor()
                                .timer(Duration::from_millis(10))
                                .await;
                        }
                        window.update(cx, |view, window, cx| {
                            // The source block and blocks on other canvases are not offered.
                            anyhow::ensure!(view.search.hits.len() == 1);
                            anyhow::ensure!(view.search.hits[0].card == target.id);
                            view.open_hit(0, window, cx);
                            anyhow::ensure!(view.panel == Panel::Link(card.id, target.id));
                            anyhow::Ok(())
                        })??;
                        for _ in 0..100 {
                            if !store.load()?[1].links.is_empty() {
                                break;
                            }
                            cx.background_executor()
                                .timer(Duration::from_millis(10))
                                .await;
                        }
                        anyhow::ensure!(store.load()?[1].links[0].target == target.id);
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
