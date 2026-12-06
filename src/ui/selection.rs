//! Block selection on the canvas: click to select, Ctrl or Shift click to add or remove, drag on
//! empty canvas to select a box, and move, delete, or undo the selection as a group.

use super::{Deletion, HEIGHT, MoveCard, Panel, WIDTH, Workspace, undo};
use gpui::prelude::*;
use gpui::*;
use gpui_component::ActiveTheme as _;
use uuid::Uuid;

/// How far the pointer moves before a press on empty canvas becomes a selection box.
const BOX_THRESHOLD: f32 = 4.;

/// A selection box from `start` to `now`, in window pixels. `base` stays selected (Shift or Ctrl
/// adds to the selection).
pub(super) struct SelectionBox {
    start: Point<Pixels>,
    now: Point<Pixels>,
    base: Vec<Uuid>,
    dragged: bool,
}

impl Workspace {
    /// Clicking a block selects it; `toggle` adds or removes it instead. While Info is open it
    /// follows a single selected block.
    pub(super) fn click_card(
        &mut self,
        id: Uuid,
        event: &ClickEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(source) = self.link_source {
            if source != id {
                self.link_source = None;
                self.connect(source, id, window, cx);
            }
            return;
        }
        let modifiers = event.modifiers();
        if modifiers.shift || modifiers.control || modifiers.platform {
            if let Some(index) = self.selected.iter().position(|item| *item == id) {
                self.selected.remove(index);
            } else {
                self.selected.push(id);
            }
        } else {
            self.selected = vec![id];
        }
        if event.click_count() >= 2
            || (matches!(self.panel, Panel::Card(_)) && self.selected == [id])
        {
            self.set_panel(Panel::Card(id), window, cx);
        }
        cx.notify();
    }

    /// The block under a window position, counting its connector handle.
    fn card_at(&self, position: Point<Pixels>) -> Option<Uuid> {
        let at = self.world_point(position);
        let (x, y) = (f32::from(at.x), f32::from(at.y));
        self.space()
            .cards
            .iter()
            .rev()
            .find(|card| {
                ((card.x - 4.)..=(card.x + WIDTH + 16.)).contains(&x)
                    && ((card.y - 4.)..=(card.y + HEIGHT + 4.)).contains(&y)
            })
            .map(|card| card.id)
    }

    pub(super) fn start_box(&mut self, event: &MouseDownEvent) {
        if self.card_at(event.position).is_some() || self.link_source.is_some() {
            return;
        }
        let keep = event.modifiers.shift || event.modifiers.control || event.modifiers.platform;
        self.selection_box = Some(SelectionBox {
            start: event.position,
            now: event.position,
            base: if keep {
                self.selected.clone()
            } else {
                Vec::new()
            },
            dragged: false,
        });
    }

    pub(super) fn drag_box(&mut self, event: &MouseMoveEvent, cx: &mut Context<Self>) {
        let Some(selection) = &mut self.selection_box else {
            return;
        };
        if event.pressed_button != Some(MouseButton::Left) || cx.has_active_drag() {
            self.selection_box = None;
            cx.notify();
            return;
        }
        selection.now = event.position;
        let moved = selection.now - selection.start;
        selection.dragged |= f32::from(moved.x).abs().max(f32::from(moved.y).abs()) > BOX_THRESHOLD;
        if !selection.dragged {
            return;
        }
        let (start, now) = (selection.start, selection.now);
        let mut selected = selection.base.clone();
        let (from, to) = (self.world_point(start), self.world_point(now));
        let area = Bounds::from_corners(
            point(from.x.min(to.x), from.y.min(to.y)),
            point(from.x.max(to.x), from.y.max(to.y)),
        );
        for card in &self.space().cards {
            let bounds = Bounds::new(point(px(card.x), px(card.y)), size(px(WIDTH), px(HEIGHT)));
            if area.intersects(&bounds) && !selected.contains(&card.id) {
                selected.push(card.id);
            }
        }
        self.selected = selected;
        cx.notify();
    }

    /// Ends a selection box. A click on empty canvas without dragging clears the selection.
    pub(super) fn end_box(&mut self, cx: &mut Context<Self>) {
        if let Some(selection) = self.selection_box.take() {
            if !selection.dragged {
                self.selected = selection.base;
            }
            cx.notify();
        }
    }

    pub(super) fn render_box(&self, cx: &App) -> Option<impl IntoElement + use<>> {
        let selection = self.selection_box.as_ref().filter(|box_| box_.dragged)?;
        let origin = self.viewport.get().origin;
        let colors = cx.theme().colors;
        let (start, now) = (selection.start - origin, selection.now - origin);
        Some(
            div()
                .absolute()
                .left(start.x.min(now.x))
                .top(start.y.min(now.y))
                .w((now.x - start.x).abs())
                .h((now.y - start.y).abs())
                .border_1()
                .border_color(colors.primary)
                .bg(colors.primary.opacity(0.08)),
        )
    }

    pub(super) fn select_all(&mut self, cx: &mut Context<Self>) {
        self.selected = self.space().cards.iter().map(|card| card.id).collect();
        cx.notify();
    }

    pub(super) fn delete_selection(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        if !self.selected.is_empty() {
            let ids = std::mem::take(&mut self.selected);
            self.change_deletion(Deletion::Delete(ids), true, window, cx);
        }
    }

    /// Follows a dragged selected block so the rest of the selection moves with it.
    pub(super) fn track_group(&mut self, event: &DragMoveEvent<MoveCard>, cx: &mut Context<Self>) {
        let (id, grab) = {
            let moving = event.drag(cx);
            (moving.id, moving.offset.get())
        };
        if self.selected.len() < 2 || !self.selected.contains(&id) {
            return;
        }
        let Some(card) = self.space().cards.iter().find(|card| card.id == id) else {
            return;
        };
        let at = self.world_point(event.event.position - grab);
        self.group_shift = Some(at - point(px(card.x), px(card.y)));
        cx.notify();
    }

    /// How far a block is drawn from its place while the selection is dragged, in canvas units.
    pub(super) fn group_offset(&self, id: Uuid, cx: &App) -> Point<Pixels> {
        match self.group_shift {
            Some(shift) if cx.has_active_drag() && self.selected.contains(&id) => shift,
            _ => Point::default(),
        }
    }

    /// The blocks moving with a drag: the selection when a selected block is dragged.
    pub(super) fn moving_group(&self, cx: &App) -> Vec<Uuid> {
        match self.dragged_card.get().filter(|_| cx.has_active_drag()) {
            Some(id) if self.selected.contains(&id) => self.selected.clone(),
            Some(id) => vec![id],
            None => Vec::new(),
        }
    }

    /// Moves the dragged block, and the rest of the selection with it, to where it was dropped.
    pub(super) fn move_group(
        &mut self,
        moving: &MoveCard,
        to: Point<Pixels>,
        cx: &mut Context<Self>,
    ) {
        self.group_shift = None;
        let space = moving.space;
        let Some(grabbed) = self.space().cards.iter().find(|card| card.id == moving.id) else {
            return;
        };
        let shift = (f32::from(to.x) - grabbed.x, f32::from(to.y) - grabbed.y);
        if shift == (0., 0.) {
            return;
        }
        let group = if self.selected.contains(&moving.id) {
            self.selected.clone()
        } else {
            vec![moving.id]
        };
        let mut moves = Vec::new();
        for card in &mut self.spaces[self.active].cards {
            if group.contains(&card.id) {
                let before = (card.x, card.y);
                card.x += shift.0;
                card.y += shift.1;
                let (id, x, y) = (card.id, card.x, card.y);
                self.writer
                    .write(move |store| store.move_card(space, id, x, y));
                moves.push((id, before, (x, y)));
            }
        }
        self.record(undo::Change::Move(moves));
        cx.notify();
    }
}

#[cfg(test)]
mod tests {
    use super::super::{MoveCard, Workspace, bind_keys};
    use crate::store::Store;
    use gpui::{AppContext as _, QuitMode, WindowOptions, point, px};
    use std::{cell::Cell, cell::RefCell, rc::Rc, time::Duration};

    #[test]
    fn moves_and_deletes_the_selection_as_one_step() -> anyhow::Result<()> {
        let root = tempfile::tempdir()?;
        let store = Store::open(root.path().into())?;
        let space = store.create("Inbox".into())?;
        let first = store.add_text(space.id, "First".into(), None)?;
        let second = store.add_text(space.id, "Second".into(), None)?;
        store.add_text(space.id, "Third".into(), None)?;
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
                            view.selected = vec![first.id, second.id];
                            let position = |view: &Workspace, id| {
                                let card = view.space().cards.iter().find(|card| card.id == id);
                                card.map(|card| (card.x, card.y))
                            };
                            let (x, y) = position(view, first.id).unwrap_or_default();
                            let (other_x, other_y) = position(view, second.id).unwrap_or_default();
                            let moving = MoveCard {
                                id: first.id,
                                space: space.id,
                                offset: Cell::default(),
                            };
                            view.move_group(&moving, point(px(x + 30.), px(y + 10.)), cx);
                            anyhow::ensure!(
                                position(view, second.id) == Some((other_x + 30., other_y + 10.))
                            );
                            view.undo_step(false, window, cx);
                            anyhow::ensure!(position(view, second.id) == Some((other_x, other_y)));
                            view.delete_selection(window, cx);
                            anyhow::Ok(())
                        })??;
                        cx.background_executor()
                            .timer(Duration::from_millis(150))
                            .await;
                        window.update(cx, |view, window, cx| {
                            anyhow::ensure!(view.space().cards.len() == 1);
                            anyhow::ensure!(view.selected.is_empty());
                            view.undo_step(false, window, cx);
                            anyhow::Ok(())
                        })??;
                        cx.background_executor()
                            .timer(Duration::from_millis(150))
                            .await;
                        window.update(cx, |view, _, cx| {
                            anyhow::ensure!(view.space().cards.len() == 3);
                            view.select_all(cx);
                            anyhow::ensure!(view.selected.len() == 3);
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
