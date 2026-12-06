//! Block selection on the canvas: click to select, Ctrl or Shift click to add or remove, drag on
//! empty canvas to select a box, and move, delete, or undo the selection as a group. Clicking a
//! link's line selects the link the same way.

use super::{MoveCard, Panel, Workspace, card_bounds, undo};
use gpui::prelude::*;
use gpui::*;
use gpui_component::ActiveTheme as _;
use uuid::Uuid;

/// How far the pointer moves before a press on empty canvas becomes a selection box.
const BOX_THRESHOLD: f32 = 4.;
/// How close to a link's line, in screen pixels, a click selects it.
const LINK_REACH: f32 = 6.;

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
            self.selected_links.clear();
        }
        if event.click_count() >= 2
            || (matches!(self.panel, Panel::Card(_)) && self.selected == [id])
        {
            self.set_panel(Panel::Card(id), window, cx);
        }
        cx.notify();
    }

    /// The block under a window position, or within `margin` screen pixels of it.
    fn card_near(&self, position: Point<Pixels>, margin: f32) -> Option<Uuid> {
        let at = self.world_point(position);
        let (x, y) = (f32::from(at.x), f32::from(at.y));
        let margin = margin / self.space().zoom;
        self.space()
            .cards
            .iter()
            .rev()
            .find(|card| {
                ((card.x - margin)..=(card.x + card.width + margin)).contains(&x)
                    && ((card.y - margin)..=(card.y + card.height + margin)).contains(&y)
            })
            .map(|card| card.id)
    }

    pub(super) fn card_at(&self, position: Point<Pixels>) -> Option<Uuid> {
        self.card_near(position, 4.)
    }

    /// Shows the link handles of the block under the pointer, or of one it just left for them.
    pub(super) fn hover_card(&mut self, position: Point<Pixels>, cx: &mut Context<Self>) {
        let hovered = self.card_near(position, 14.);
        if hovered != self.hovered_card {
            self.hovered_card = hovered;
            cx.notify();
        }
    }

    /// The link whose line passes within reach of a window position.
    pub(super) fn link_at(&self, position: Point<Pixels>) -> Option<(Uuid, Uuid)> {
        let at = self.world_point(position);
        let space = self.space();
        let reach = LINK_REACH / space.zoom;
        let mut cache = self.link_routes.borrow_mut();
        space
            .links
            .iter()
            .zip(cache.get(space))
            .find(|(_, route)| {
                route.as_ref().is_some_and(|route| {
                    route
                        .points
                        .windows(2)
                        .any(|pair| distance(at, pair[0], pair[1]) <= reach)
                })
            })
            .map(|(link, _)| (link.source, link.target))
    }

    pub(super) fn start_box(&mut self, event: &MouseDownEvent, cx: &mut Context<Self>) {
        if self.card_at(event.position).is_some() || self.link_source.is_some() {
            return;
        }
        let keep = event.modifiers.shift || event.modifiers.control || event.modifiers.platform;
        if let Some(link) = self.link_at(event.position) {
            if !keep {
                self.selected.clear();
                self.selected_links.clear();
            }
            if let Some(index) = self.selected_links.iter().position(|item| *item == link) {
                self.selected_links.remove(index);
            } else {
                self.selected_links.push(link);
            }
            cx.notify();
            return;
        }
        if !keep {
            self.selected_links.clear();
        }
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
            if area.intersects(&card_bounds(card)) && !selected.contains(&card.id) {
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
        let chosen: std::collections::HashSet<_> = self.selected_links.iter().copied().collect();
        let links: Vec<_> = self
            .space()
            .links
            .iter()
            .filter(|link| chosen.contains(&(link.source, link.target)))
            .cloned()
            .collect();
        if !self.selected.is_empty() || !links.is_empty() {
            self.run_canvas_change(
                undo::Change::Selection {
                    cards: self.selected.clone(),
                    links,
                    restore: false,
                },
                None,
                window,
                cx,
            );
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
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        self.group_shift = None;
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
        let group: std::collections::HashSet<_> = group.into_iter().collect();
        let moves = self
            .space()
            .cards
            .iter()
            .filter(|card| group.contains(&card.id))
            .map(|card| {
                (
                    card.id,
                    (card.x, card.y),
                    (card.x + shift.0, card.y + shift.1),
                )
            })
            .collect();
        self.run_canvas_change(undo::Change::Move(moves), None, window, cx);
    }
}

/// The distance from `at` to the segment from `a` to `b`, in canvas units.
fn distance(at: Point<Pixels>, a: Point<Pixels>, b: Point<Pixels>) -> f32 {
    let (ax, ay, bx, by) = (
        f32::from(a.x),
        f32::from(a.y),
        f32::from(b.x),
        f32::from(b.y),
    );
    let (px_, py) = (f32::from(at.x), f32::from(at.y));
    let (dx, dy) = (bx - ax, by - ay);
    let length = dx * dx + dy * dy;
    let t = if length == 0. {
        0.
    } else {
        (((px_ - ax) * dx + (py - ay) * dy) / length).clamp(0., 1.)
    };
    ((px_ - ax - t * dx).powi(2) + (py - ay - t * dy).powi(2)).sqrt()
}

#[cfg(test)]
mod tests {
    use super::super::{MoveCard, Workspace, bind_keys};
    use crate::store::{BlockLink, Store};
    use gpui::{
        AppContext as _, Modifiers, MouseButton, MouseDownEvent, QuitMode, WindowOptions, point, px,
    };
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
                        cx.new(|cx| {
                            Workspace::new(store.clone(), spaces, 0, Vec::new(), window, cx)
                        })
                    })
                    .unwrap();
                cx.spawn(async move |cx| {
                    let result = async {
                        window.update(cx, |view, window, cx| {
                            view.selected = vec![first.id, second.id];
                            let moving = MoveCard {
                                id: first.id,
                                space: space.id,
                                offset: Cell::default(),
                            };
                            view.move_group(
                                &moving,
                                point(px(first.x + 30.), px(first.y + 10.)),
                                window,
                                cx,
                            );
                            // The drop shows before the write lands, so nothing jumps back.
                            let card = view.space().cards.iter().find(|card| card.id == second.id);
                            anyhow::ensure!(
                                card.map(|card| (card.x, card.y))
                                    == Some((second.x + 30., second.y + 10.))
                            );
                            anyhow::Ok(())
                        })??;
                        cx.background_executor()
                            .timer(Duration::from_millis(100))
                            .await;
                        window.update(cx, |view, window, cx| {
                            let card = view
                                .space()
                                .cards
                                .iter()
                                .find(|card| card.id == second.id)
                                .unwrap();
                            anyhow::ensure!((card.x, card.y) == (second.x + 30., second.y + 10.));
                            view.undo_step(false, window, cx);
                            anyhow::Ok(())
                        })??;
                        cx.background_executor()
                            .timer(Duration::from_millis(100))
                            .await;
                        window.update(cx, |view, window, cx| {
                            let card = view
                                .space()
                                .cards
                                .iter()
                                .find(|card| card.id == second.id)
                                .unwrap();
                            anyhow::ensure!((card.x, card.y) == (second.x, second.y));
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

    #[test]
    fn clicking_a_line_selects_its_link_for_deletion() -> anyhow::Result<()> {
        let root = tempfile::tempdir()?;
        let store = Store::open(root.path().into())?;
        let space = store.create("Inbox".into())?;
        let first = store.add_text(space.id, "First".into(), None)?;
        let second = store.add_text(space.id, "Second".into(), None)?;
        store.save_link(
            space.id,
            &BlockLink {
                source: first.id,
                target: second.id,
                label: String::new(),
            },
        )?;
        let spaces = store.load()?;
        let outcome = Rc::new(RefCell::new(None));
        let result_slot = outcome.clone();
        gpui_platform::headless()
            .with_quit_mode(QuitMode::Explicit)
            .run(move |cx| {
                gpui_component::init(cx);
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
                            let (a, b) = {
                                let mut cache = view.link_routes.borrow_mut();
                                let route = cache.get(view.space())[0]
                                    .as_ref()
                                    .ok_or_else(|| anyhow::anyhow!("link has no route"))?;
                                {
                                    let middle = route.points.len() / 2;
                                    (route.points[middle], route.points[middle + 1])
                                }
                            };
                            let middle = point((a.x + b.x) / 2., (a.y + b.y) / 2.);
                            let zoom = view.space().zoom;
                            let position = view.viewport.get().origin
                                + view.view_offset(view.space().id)
                                + middle * zoom
                                + point(px(2.), px(2.));
                            let press = MouseDownEvent {
                                button: MouseButton::Left,
                                position,
                                modifiers: Modifiers::default(),
                                click_count: 1,
                                first_mouse: false,
                            };
                            view.start_box(&press, cx);
                            anyhow::ensure!(view.selected_links == [(first.id, second.id)]);
                            view.selected = vec![first.id];
                            view.delete_selection(window, cx);
                            anyhow::Ok(())
                        })??;
                        cx.background_executor()
                            .timer(Duration::from_millis(100))
                            .await;
                        window.update(cx, |view, window, cx| {
                            anyhow::ensure!(view.space().links.is_empty());
                            anyhow::ensure!(view.space().cards.len() == 1);
                            view.undo_step(false, window, cx);
                            anyhow::Ok(())
                        })??;
                        cx.background_executor()
                            .timer(Duration::from_millis(100))
                            .await;
                        window.update(cx, |view, _, _| {
                            anyhow::ensure!(view.space().links.len() == 1);
                            anyhow::ensure!(view.space().cards.len() == 2);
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
