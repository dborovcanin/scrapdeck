//! Starred blocks. The sidebar lists them across canvases; a click jumps to the block.

use super::{IconName, Panel, Workspace, excerpt};
use gpui::prelude::*;
use gpui::*;
use gpui_component::{
    ActiveTheme as _, Icon,
    menu::{ContextMenuExt, PopupMenuItem},
};
use uuid::Uuid;

impl Workspace {
    pub(super) fn is_favorite(&self, id: Uuid) -> bool {
        self.favorites.contains(&id)
    }

    pub(super) fn toggle_favorite(&mut self, id: Uuid, cx: &mut Context<Self>) {
        let favorite = !self.is_favorite(id);
        if favorite {
            self.favorites.push(id);
        } else {
            self.favorites.retain(|other| *other != id);
        }
        self.writer
            .write(move |store| store.set_favorite(id, favorite));
        cx.notify();
    }

    /// Switches to the canvas holding a block, centres the block, and opens its details.
    /// False when the block is gone or the canvas could not be switched.
    pub(super) fn open_block(
        &mut self,
        id: Uuid,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> bool {
        let Some(index) = self
            .spaces
            .iter()
            .position(|space| space.cards.iter().any(|card| card.id == id))
        else {
            return false;
        };
        if index != self.active {
            self.switch(index, window, cx);
            if self.active != index {
                return false;
            }
        }
        self.timeline = None;
        if self.reveal_card(id) {
            self.set_panel(Panel::Card(id), window, cx);
        }
        true
    }

    pub(super) fn render_favorites(&self, cx: &mut Context<Self>) -> Option<impl IntoElement> {
        let colors = cx.theme().colors;
        let many_spaces = self.spaces.len() > 1;
        let rows: Vec<_> = self
            .favorites
            .iter()
            .filter_map(|id| {
                self.spaces.iter().find_map(|space| {
                    let card = space.cards.iter().find(|card| card.id == *id)?;
                    Some((*id, card, &space.name))
                })
            })
            .map(|(id, card, canvas)| {
                let selected = self.panel == Panel::Card(id);
                let workspace = cx.weak_entity();
                div()
                    .id(SharedString::from(format!("favorite-{id}")))
                    .flex()
                    .flex_col()
                    .px_2()
                    .py_1()
                    .rounded_md()
                    .cursor_pointer()
                    .when(selected, |row| row.bg(colors.secondary))
                    .hover(|row| row.bg(colors.secondary))
                    .on_click(cx.listener(move |this, _, window, cx| {
                        this.open_block(id, window, cx);
                    }))
                    .child(
                        div()
                            .truncate()
                            .text_sm()
                            .child(scrapdeck_core::search::title(card.content.label())),
                    )
                    .when(many_spaces, |row| {
                        row.child(
                            div()
                                .truncate()
                                .text_xs()
                                .text_color(colors.muted_foreground)
                                .child(excerpt(canvas, 24)),
                        )
                    })
                    .context_menu(move |menu, _, _| {
                        let workspace = workspace.clone();
                        menu.item(PopupMenuItem::new("Remove from favorites").on_click(
                            move |_, _, cx| {
                                let _ = workspace.update(cx, |this, cx| {
                                    if this.is_favorite(id) {
                                        this.toggle_favorite(id, cx);
                                    }
                                });
                            },
                        ))
                    })
            })
            .collect();
        if rows.is_empty() {
            return None;
        }
        Some(
            div()
                .flex()
                .flex_col()
                .flex_shrink_0()
                .gap_1()
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1p5()
                        .px_2()
                        .text_sm()
                        .text_color(colors.muted_foreground)
                        .child(Icon::new(IconName::Star).size_3p5())
                        .child("Favorites"),
                )
                .child(
                    div()
                        .id("favorites")
                        .max_h(px(240.))
                        .overflow_y_scroll()
                        .flex()
                        .flex_col()
                        .children(rows),
                ),
        )
    }
}

#[cfg(test)]
mod tests {
    use super::super::{Panel, Workspace, bind_keys};
    use crate::store::Store;
    use gpui::{AppContext as _, QuitMode, WindowOptions};
    use std::{cell::RefCell, rc::Rc, time::Duration};

    #[test]
    fn starred_blocks_open_from_any_canvas() -> anyhow::Result<()> {
        let root = tempfile::tempdir()?;
        let store = Store::open(root.path().into())?;
        store.create("Inbox".into())?;
        let research = store.create("Research".into())?;
        let card = store.add_text(research.id, "Latency budget".into(), None)?;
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
                            view.toggle_favorite(card.id, cx);
                            anyhow::ensure!(view.open_block(card.id, window, cx));
                            anyhow::ensure!(view.space().id == research.id);
                            anyhow::ensure!(view.panel == Panel::Card(card.id));
                            anyhow::Ok(())
                        })??;
                        for _ in 0..100 {
                            if !store.favorites()?.is_empty() {
                                break;
                            }
                            cx.background_executor()
                                .timer(Duration::from_millis(10))
                                .await;
                        }
                        anyhow::ensure!(store.favorites()? == [card.id]);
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
