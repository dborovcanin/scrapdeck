//! Undo and redo for canvas changes: moved, added, and deleted blocks, and links. Each canvas
//! keeps its own history for the session. Text fields keep their own undo.

use super::{Deletion, Workspace};
use gpui::{Context, Window};
use scrapdeck_core::store::BlockLink;
use std::collections::HashMap;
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
    /// A link before and after the change, `None` where it did not exist.
    Link(Option<BlockLink>, Option<BlockLink>),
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
            Self::Link(before, after) => Self::Link(after, before),
        }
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

    /// Takes the next step to undo or redo and moves it to the other list. Returns the change to
    /// apply.
    fn step(&mut self, space: Uuid, redo: bool) -> Option<Change> {
        let steps = self.0.get_mut(&space)?;
        let (from, to) = if redo {
            (&mut steps.redo, &mut steps.undo)
        } else {
            (&mut steps.undo, &mut steps.redo)
        };
        let change = from.pop()?;
        to.push(change.clone());
        Some(if redo { change } else { change.inverse() })
    }
}

impl Workspace {
    pub(super) fn record(&mut self, change: Change) {
        let space = self.space().id;
        self.undo.record(space, change);
    }

    pub(super) fn undo_step(&mut self, redo: bool, window: &mut Window, cx: &mut Context<Self>) {
        if self.changing_deletion || self.timeline.is_some() {
            return;
        }
        let space = self.space().id;
        match self.undo.step(space, redo) {
            Some(change) => self.apply_change(change, window, cx),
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

    fn apply_change(&mut self, change: Change, window: &mut Window, cx: &mut Context<Self>) {
        let space = self.space().id;
        match change {
            Change::Move(moves) => {
                for (id, _, (x, y)) in moves {
                    self.writer
                        .write(move |store| store.move_card(space, id, x, y));
                    if let Some(card) = self.spaces[self.active]
                        .cards
                        .iter_mut()
                        .find(|card| card.id == id)
                    {
                        card.x = x;
                        card.y = y;
                    }
                }
                self.report(false, "Block moved", cx);
            }
            Change::Add(ids) => self.change_deletion(Deletion::Restore(ids), false, window, cx),
            Change::Delete(ids) => self.change_deletion(Deletion::Delete(ids), false, window, cx),
            Change::Link(before, after) => {
                let links = &mut self.spaces[self.active].links;
                if let Some(old) = &before {
                    links.retain(|link| link.source != old.source || link.target != old.target);
                }
                match after {
                    Some(link) => {
                        links.retain(|old| old.source != link.source || old.target != link.target);
                        links.push(link.clone());
                        self.writer
                            .write(move |store| store.save_link(space, &link));
                    }
                    None => {
                        if let Some(old) = before {
                            self.writer.write(move |store| {
                                store.remove_link(space, old.source, old.target)
                            });
                        }
                    }
                }
                self.link_edit = None;
                self.report(false, "Link changed", cx);
            }
        }
        cx.notify();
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
                        cx.new(|cx| Workspace::new(store.clone(), spaces, 0, window, cx))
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
                            anyhow::ensure!(
                                (view.spaces[0].cards[0].x, view.spaces[0].cards[0].y) == before
                            );
                            view.undo_step(false, window, cx);
                            anyhow::ensure!(view.space().links.is_empty());
                            view.undo_step(true, window, cx);
                            anyhow::ensure!(view.space().links.len() == 1);
                            anyhow::Ok(())
                        })??;
                        // Link writes are queued; let them land before deleting a linked block.
                        for _ in 0..100 {
                            if store.load()?[0].links.len() == 1 {
                                break;
                            }
                            settle(cx).await;
                        }
                        window.update(cx, |view, window, cx| {
                            view.change_deletion(
                                Deletion::Delete(vec![first.id]),
                                true,
                                window,
                                cx,
                            );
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
