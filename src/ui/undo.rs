//! Undo and redo for canvas changes: moved, added, and deleted blocks, and links. Each canvas
//! keeps its own history for the session. Text fields keep their own undo.

use super::{Panel, Workspace};
use gpui::{Context, Window};
use scrapdeck_core::store::{BlockLink, Card, Store};
use std::collections::{HashMap, HashSet};
use uuid::Uuid;

/// Steps kept per canvas.
const LIMIT: usize = 200;

/// A block, where it was, and where it went.
pub(super) type Moved = (Uuid, (f32, f32), (f32, f32));

#[derive(Clone)]
pub(super) enum Change {
    /// Blocks with their positions before and after.
    Move(Vec<Moved>),
    /// Blocks put on the canvas; doing it again restores them.
    Add(Vec<Uuid>),
    Delete(Vec<Uuid>),
    Selection {
        cards: Vec<Uuid>,
        links: Vec<BlockLink>,
        restore: bool,
    },
    /// A block's size, as (width, height), before and after.
    Resize(Uuid, (f32, f32), (f32, f32)),
    /// A link before and after the change, `None` where it did not exist.
    Link(Option<BlockLink>, Option<BlockLink>),
}

enum Committed {
    Geometry,
    Presence(Vec<Card>, Option<Uuid>),
}

impl Change {
    fn inverse(self) -> Self {
        match self {
            Self::Move(moves) => Self::Move(
                moves
                    .into_iter()
                    .map(|(id, before, after)| (id, after, before))
                    .collect(),
            ),
            Self::Add(ids) => Self::Delete(ids),
            Self::Delete(ids) => Self::Add(ids),
            Self::Selection {
                cards,
                links,
                restore,
            } => Self::Selection {
                cards,
                links,
                restore: !restore,
            },
            Self::Link(before, after) => Self::Link(after, before),
            Self::Resize(id, before, after) => Self::Resize(id, after, before),
        }
    }

    fn commit(&self, store: &Store, space: Uuid) -> anyhow::Result<Committed> {
        let presence = |cards, links, restore| {
            let (restored, latest) = store.change_presence(space, cards, links, restore)?;
            Ok(Committed::Presence(restored, latest))
        };
        match self {
            Self::Move(moves) => {
                let positions = moves
                    .iter()
                    .map(|&(id, _, (x, y))| (id, x, y))
                    .collect::<Vec<_>>();
                store.move_cards(space, &positions)?;
            }
            Self::Add(cards) => return presence(cards, &[], true),
            Self::Delete(cards) => return presence(cards, &[], false),
            Self::Selection {
                cards,
                links,
                restore,
            } => return presence(cards, links, *restore),
            Self::Link(_, Some(link)) => store.save_link(space, link)?,
            Self::Link(Some(link), None) => {
                return presence(&[], std::slice::from_ref(link), false);
            }
            Self::Link(None, None) => {}
            &Self::Resize(id, _, (width, height)) => store.resize_card(space, id, width, height)?,
        }
        Ok(Committed::Geometry)
    }
}

#[derive(Default)]
struct Steps {
    undo: Vec<Change>,
    redo: Vec<Change>,
}

#[derive(Default)]
pub(super) struct UndoHistory(HashMap<Uuid, Steps>);

impl UndoHistory {
    pub(super) fn record(&mut self, space: Uuid, change: Change) {
        let steps = self.0.entry(space).or_default();
        steps.undo.push(change);
        if steps.undo.len() > LIMIT {
            steps.undo.remove(0);
        }
        steps.redo.clear();
    }

    fn next(&self, space: Uuid, redo: bool) -> Option<Change> {
        let steps = self.0.get(&space)?;
        if redo {
            steps.redo.last().cloned()
        } else {
            steps.undo.last().cloned().map(Change::inverse)
        }
    }

    fn complete(&mut self, space: Uuid, redo: bool) {
        let Some(steps) = self.0.get_mut(&space) else {
            return;
        };
        let (from, to) = if redo {
            (&mut steps.redo, &mut steps.undo)
        } else {
            (&mut steps.undo, &mut steps.redo)
        };
        if let Some(change) = from.pop() {
            to.push(change);
        }
    }

    /// Drops a step that could not be applied, so the steps behind it stay reachable.
    fn discard(&mut self, space: Uuid, redo: bool) {
        if let Some(steps) = self.0.get_mut(&space) {
            if redo {
                steps.redo.pop();
            } else {
                steps.undo.pop();
            }
        }
    }
}

impl Workspace {
    pub(super) fn record(&mut self, change: Change) {
        let space = self.space().id;
        self.undo.record(space, change);
    }

    pub(super) fn undo_step(&mut self, redo: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.timeline.is_some() || !self.can_change_canvas() {
            return;
        }
        let space = self.space().id;
        match self.undo.next(space, redo) {
            Some(change) => self.run_canvas_change(change, Some(redo), window, cx),
            None => self.report(
                false,
                if redo {
                    "Nothing to redo"
                } else {
                    "Nothing to undo"
                },
                cx,
            ),
        }
    }

    pub(super) fn can_change_canvas(&self) -> bool {
        !self.changing_deletion
            && !self.saving_answer
            && !self.saving_annotation
            && !self.deleting_space
            && !self.clipboard_saving
            && self.pending.is_empty()
    }

    pub(super) fn run_canvas_change(
        &mut self,
        change: Change,
        replay: Option<bool>,
        window: &Window,
        cx: &mut Context<Self>,
    ) {
        if !self.can_change_canvas() {
            self.report(false, "Wait for the current canvas change to finish.", cx);
            return;
        }
        let canvas = self.space().id;
        self.changing_deletion = true;
        self.reload_revision += 1;
        // Moves show at once, so a dropped block does not jump back while the write lands.
        match &change {
            Change::Move(moves) => self.place(canvas, moves, true),
            &Change::Resize(id, _, size) => self.set_size(canvas, id, size),
            _ => {}
        }
        let operation = change.clone();
        let reply = self
            .writer
            .submit(move |store| operation.commit(store, canvas));
        cx.spawn_in(window, async move |this, cx| {
            let result = reply.recv().await.unwrap_or_else(|error| Err(error.into()));
            let _ = this.update_in(cx, |this, window, cx| {
                this.changing_deletion = false;
                match result {
                    Ok(committed) => {
                        this.show_committed(canvas, &change, committed, window, cx);
                        if let Some(redo) = replay {
                            this.undo.complete(canvas, redo);
                        } else {
                            this.undo.record(canvas, change);
                        }
                    }
                    Err(error) => {
                        match &change {
                            Change::Move(moves) => this.place(canvas, moves, false),
                            &Change::Resize(id, size, _) => this.set_size(canvas, id, size),
                            _ => {}
                        }
                        let message = match replay {
                            Some(redo) => {
                                this.undo.discard(canvas, redo);
                                let action = if redo { "redo" } else { "undo" };
                                format!(
                                    "Could not {action} this step, so it was skipped: {error:#}"
                                )
                            }
                            None => format!("{error:#}"),
                        };
                        this.report(true, message, cx);
                    }
                }
            });
        })
        .detach();
        cx.notify();
    }

    /// Puts moved blocks where the move takes them, or back where they were.
    fn place(&mut self, canvas: Uuid, moves: &[Moved], after: bool) {
        let Some(space) = self.spaces.iter_mut().find(|space| space.id == canvas) else {
            return;
        };
        for &(id, before, moved) in moves {
            if let Some(card) = space.cards.iter_mut().find(|card| card.id == id) {
                (card.x, card.y) = if after { moved } else { before };
            }
        }
    }

    fn show_committed(
        &mut self,
        canvas: Uuid,
        change: &Change,
        committed: Committed,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let active = self.space().id == canvas;
        let Some(space) = self.spaces.iter_mut().find(|space| space.id == canvas) else {
            return;
        };
        if let Committed::Presence(restored, latest) = committed {
            space.cards.extend(restored);
            space.last_deleted = latest;
        }
        let (removed_cards, removed_links): (&[Uuid], &[BlockLink]) = match change {
            Change::Delete(cards) => (cards, &[]),
            Change::Selection {
                cards,
                links,
                restore: false,
            } => (cards, links),
            Change::Link(Some(link), None) => (&[], std::slice::from_ref(link)),
            _ => (&[], &[]),
        };
        if !removed_cards.is_empty() {
            let ids: HashSet<_> = removed_cards.iter().copied().collect();
            space.cards.retain(|card| !ids.contains(&card.id));
            if active {
                self.selected.retain(|id| !ids.contains(id));
                if self.link_source.is_some_and(|id| ids.contains(&id)) {
                    self.link_source = None;
                }
                if self
                    .link_edit
                    .is_some_and(|(a, b)| ids.contains(&a) || ids.contains(&b))
                {
                    self.link_edit = None;
                }
            }
        }
        if !removed_links.is_empty() {
            let ids: HashSet<_> = removed_links
                .iter()
                .map(|link| (link.source, link.target))
                .collect();
            space
                .links
                .retain(|link| !ids.contains(&(link.source, link.target)));
            if active {
                self.selected_links.retain(|id| !ids.contains(id));
                if self.link_edit.is_some_and(|id| ids.contains(&id)) {
                    self.link_edit = None;
                }
            }
        }
        let message = match change {
            Change::Move(moves) => {
                let positions: HashMap<_, _> = moves.iter().map(|&(id, _, to)| (id, to)).collect();
                for card in &mut space.cards {
                    if let Some(&(x, y)) = positions.get(&card.id) {
                        card.x = x;
                        card.y = y;
                    }
                }
                "Block positions saved"
            }
            Change::Link(_, after) => {
                if let Some(link) = after {
                    space
                        .links
                        .retain(|old| (old.source, old.target) != (link.source, link.target));
                    space.links.push(link.clone());
                }
                if active {
                    self.link_edit = None;
                }
                "Link changed"
            }
            Change::Selection {
                links,
                restore: true,
                ..
            } => {
                space.links.extend(links.iter().cloned());
                "Selection restored"
            }
            Change::Selection { .. } => "Selection deleted",
            &Change::Resize(id, _, size) => {
                if let Some(card) = space.cards.iter_mut().find(|card| card.id == id) {
                    (card.width, card.height) = size;
                }
                "Block size saved"
            }
            Change::Add(_) => "Blocks restored",
            Change::Delete(_) => "Blocks deleted",
        };
        if active {
            if matches!(self.panel, Panel::Card(id) if removed_cards.contains(&id)) {
                self.set_panel(Panel::Closed, window, cx);
            }
            if self.timeline.is_some() {
                self.load_timeline(window, cx);
            }
        }
        self.report(false, message, cx);
    }
}

#[cfg(test)]
mod tests {
    use super::super::{Deletion, Workspace, bind_keys};
    use crate::store::Store;
    use gpui::{AppContext as _, QuitMode, WindowOptions};
    use std::{cell::RefCell, rc::Rc, time::Duration};

    #[test]
    fn undoes_and_redoes_links_moves_and_deletions() -> anyhow::Result<()> {
        let root = tempfile::tempdir()?;
        let store = Store::open(root.path().into())?;
        let space = store.create("Inbox".into())?;
        let first = store.add_text(space.id, "First".into(), None)?;
        let second = store.add_text(space.id, "Second".into(), None)?;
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
                        cx.new(|cx| Workspace::new(store.clone(), spaces, 0, Vec::new(), window, cx))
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
                            view.connect(first.id, second.id, window, cx);
                            view.link_edit = None;
                            let card = &mut view.spaces[0].cards[0];
                            let before = (card.x, card.y);
                            card.x += 50.;
                            let moved = (card.id, before, (card.x, card.y));
                            view.record(super::Change::Move(vec![moved]));
                            view.undo_step(false, window, cx);
                            anyhow::Ok(())
                        })??;
                        settle(cx).await;
                        window.update(cx, |view, window, cx| {
                            let card = &view.space().cards[0];
                            anyhow::ensure!((card.x, card.y) == (first.x, first.y));
                            view.undo_step(false, window, cx);
                            anyhow::Ok(())
                        })??;
                        settle(cx).await;
                        window.update(cx, |view, window, cx| {
                            anyhow::ensure!(view.space().links.is_empty());
                            view.undo_step(true, window, cx);
                            anyhow::Ok(())
                        })??;
                        settle(cx).await;
                        anyhow::ensure!(store.load()?[0].links.len() == 1);
                        window.update(cx, |view, window, cx| {
                            view.change_deletion(Deletion::Delete(vec![first.id]), window, cx);
                        })?;
                        settle(cx).await;
                        window.update(cx, |view, window, cx| {
                            anyhow::ensure!(view.space().cards.len() == 1);
                            view.undo_step(false, window, cx);
                            anyhow::Ok(())
                        })??;
                        settle(cx).await;
                        window.update(cx, |view, _, _| {
                            anyhow::ensure!(view.space().cards.len() == 2);
                            anyhow::Ok(())
                        })??;
                        anyhow::ensure!(store.load()?[0].cards.len() == 2);
                        anyhow::ensure!(store.load()?[0].links.len() == 1);
                        let missing = uuid::Uuid::new_v4();
                        window.update(cx, |view, window, cx| {
                            view.record(super::Change::Add(vec![missing]));
                            view.saving_annotation = true;
                            view.undo_step(false, window, cx);
                            view.saving_annotation = false;
                            anyhow::ensure!(matches!(view.undo.next(space.id, false), Some(super::Change::Delete(ids)) if ids == [missing]));
                            view.undo_step(false, window, cx);
                            anyhow::Ok(())
                        })??;
                        settle(cx).await;
                        // A step that cannot apply is dropped instead of blocking older steps.
                        window.update(cx, |view, _, _| {
                            anyhow::ensure!(!view.changing_deletion);
                            anyhow::ensure!(!matches!(view.undo.next(space.id, false), Some(super::Change::Delete(ids)) if ids == [missing]));
                            anyhow::ensure!(view.undo.next(space.id, true).is_none());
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
