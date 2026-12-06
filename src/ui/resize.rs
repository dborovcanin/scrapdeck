//! Resizing a block by dragging its right edge, bottom edge, or bottom-right corner. The block
//! follows the pointer, and letting go saves the new size as one undo step.

use super::{Workspace, undo};
use crate::store::{Card, MAX_BLOCK_SIZE, MIN_BLOCK_HEIGHT, MIN_BLOCK_WIDTH};
use gpui::prelude::*;
use gpui::*;
use uuid::Uuid;

/// How wide the grab strip along a block's edge is, in screen pixels.
const GRIP: f32 = 7.;

#[derive(Clone, Copy, PartialEq)]
enum Edge {
    Right,
    Bottom,
    Corner,
}

pub(super) struct ResizeGesture {
    id: Uuid,
    edge: Edge,
    start: Point<Pixels>,
    from: (f32, f32),
}

impl Workspace {
    fn start_resize(&mut self, id: Uuid, edge: Edge, at: Point<Pixels>, cx: &mut Context<Self>) {
        let Some(card) = self.space().cards.iter().find(|card| card.id == id) else {
            return;
        };
        self.resizing = Some(ResizeGesture {
            id,
            edge,
            start: at,
            from: (card.width, card.height),
        });
        cx.notify();
    }

    /// Sizes the block to follow the pointer.
    pub(super) fn drag_resize(
        &mut self,
        event: &MouseMoveEvent,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        let Some(gesture) = &self.resizing else {
            return;
        };
        if event.pressed_button != Some(MouseButton::Left) {
            self.end_resize(window, cx);
            return;
        }
        let zoom = self.space().zoom;
        let delta = (event.position - gesture.start) / zoom;
        let (mut width, mut height) = gesture.from;
        if gesture.edge != Edge::Bottom {
            width += f32::from(delta.x);
        }
        if gesture.edge != Edge::Right {
            height += f32::from(delta.y);
        }
        let size = (
            width.round().clamp(MIN_BLOCK_WIDTH, MAX_BLOCK_SIZE),
            height.round().clamp(MIN_BLOCK_HEIGHT, MAX_BLOCK_SIZE),
        );
        let id = gesture.id;
        if let Some(card) = self.spaces[self.active]
            .cards
            .iter_mut()
            .find(|card| card.id == id)
            && (card.width, card.height) != size
        {
            (card.width, card.height) = size;
            cx.notify();
        }
    }

    /// Saves the size the block was given, or puts it back while another change is saving.
    pub(super) fn end_resize(&mut self, window: &Window, cx: &mut Context<Self>) {
        let Some(gesture) = self.resizing.take() else {
            return;
        };
        let Some(card) = self.space().cards.iter().find(|card| card.id == gesture.id) else {
            return;
        };
        let to = (card.width, card.height);
        if to == gesture.from {
            cx.notify();
            return;
        }
        if !self.can_change_canvas() {
            self.set_size(self.space().id, gesture.id, gesture.from);
            self.report(false, "Wait for the current canvas change to finish.", cx);
            return;
        }
        let change = undo::Change::Resize(gesture.id, gesture.from, to);
        self.run_canvas_change(change, None, window, cx);
    }

    pub(super) fn set_size(&mut self, canvas: Uuid, id: Uuid, (width, height): (f32, f32)) {
        if let Some(card) = self
            .spaces
            .iter_mut()
            .find(|space| space.id == canvas)
            .and_then(|space| space.cards.iter_mut().find(|card| card.id == id))
        {
            (card.width, card.height) = (width, height);
        }
    }

    /// Grab strips along a block's right and bottom edges and its corner, in tile coordinates.
    pub(super) fn resize_handles(&self, card: &Card, cx: &mut Context<Self>) -> [Stateful<Div>; 3] {
        let id = card.id;
        let grip = |edge: Edge, name: &str, cursor: CursorStyle| {
            div()
                .id(SharedString::from(format!("resize-{name}-{id}")))
                .absolute()
                .cursor(cursor)
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |this, event: &MouseDownEvent, _, cx| {
                        cx.stop_propagation();
                        this.start_resize(id, edge, event.position, cx);
                    }),
                )
        };
        [
            grip(Edge::Right, "right", CursorStyle::ResizeLeftRight)
                .top_0()
                .right_0()
                .w(px(GRIP))
                .h_full(),
            grip(Edge::Bottom, "bottom", CursorStyle::ResizeUpDown)
                .bottom_0()
                .left_0()
                .h(px(GRIP))
                .w_full(),
            grip(Edge::Corner, "corner", CursorStyle::ResizeUpLeftDownRight)
                .bottom_0()
                .right_0()
                .size(px(GRIP * 2.)),
        ]
    }
}

#[cfg(test)]
mod tests {
    use super::super::{Workspace, bind_keys};
    use super::Edge;
    use crate::store::{MIN_BLOCK_HEIGHT, Store};
    use gpui::{AppContext as _, Modifiers, MouseButton, MouseMoveEvent, QuitMode, WindowOptions};
    use gpui::{point, px};
    use std::{cell::RefCell, rc::Rc, time::Duration};

    #[test]
    fn resizes_a_block_and_undoes_it() -> anyhow::Result<()> {
        let root = tempfile::tempdir()?;
        let store = Store::open(root.path().into())?;
        let space = store.create("Inbox".into())?;
        let block = store.add_text(space.id, "Block".into(), None)?;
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
                    let settle = async |cx: &mut gpui::AsyncApp| {
                        cx.background_executor()
                            .timer(Duration::from_millis(150))
                            .await
                    };
                    let result = async {
                        window.update(cx, |view, window, cx| {
                            let zoom = view.space().zoom;
                            let start = point(px(500.), px(500.));
                            view.start_resize(block.id, Edge::Corner, start, cx);
                            let drag = |by: (f32, f32)| MouseMoveEvent {
                                position: start + point(px(by.0 * zoom), px(by.1 * zoom)),
                                pressed_button: Some(MouseButton::Left),
                                modifiers: Modifiers::default(),
                            };
                            view.drag_resize(&drag((140., -1000.)), window, cx);
                            let card = &view.space().cards[0];
                            anyhow::ensure!(card.width == block.width + 140.);
                            anyhow::ensure!(card.height == MIN_BLOCK_HEIGHT);
                            view.end_resize(window, cx);
                            anyhow::Ok(())
                        })??;
                        settle(cx).await;
                        let saved = store.load()?[0].cards[0].clone();
                        anyhow::ensure!(saved.width == block.width + 140.);
                        anyhow::ensure!(saved.height == MIN_BLOCK_HEIGHT);
                        window.update(cx, |view, window, cx| view.undo_step(false, window, cx))?;
                        settle(cx).await;
                        let restored = store.load()?[0].cards[0].clone();
                        anyhow::ensure!(
                            (restored.width, restored.height) == (block.width, block.height)
                        );
                        window.update(cx, |view, _, _| {
                            let card = &view.space().cards[0];
                            anyhow::ensure!(
                                (card.width, card.height) == (block.width, block.height)
                            );
                            anyhow::Ok(())
                        })??;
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
