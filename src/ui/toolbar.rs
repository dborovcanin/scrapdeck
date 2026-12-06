//! A row of actions floating above the one selected block, like on a canvas of index cards.

use super::{CONTROLS_ZOOM, Deletion, Panel, Workspace, card_bounds, card_size, icons::IconName};
use crate::store::MAX_ZOOM;
use gpui::prelude::*;
use gpui::*;
use gpui_component::{ActiveTheme as _, Icon, tooltip::Tooltip};
use uuid::Uuid;

const BUTTON: f32 = 28.;
const GAP: f32 = 2.;
const PADDING: f32 = 4.;
/// Space between the toolbar and its block.
const OFFSET: f32 = 10.;

type Action = fn(&mut Workspace, Uuid, &mut Window, &mut Context<Workspace>);

impl Workspace {
    pub(super) fn block_toolbar(&self, cx: &mut Context<Self>) -> Option<Div> {
        let &[id] = self.selected.as_slice() else {
            return None;
        };
        let space = self.space();
        let zoom = space.zoom;
        if zoom < CONTROLS_ZOOM
            || self.pan_mode
            || self.pan.is_some()
            || self.resizing.is_some()
            || self.timeline.is_some()
            || cx.has_active_drag()
        {
            return None;
        }
        let card = space.cards.iter().find(|card| card.id == id)?;
        let favorite = self.is_favorite(id);
        let actions: [(&str, IconName, &str, Action); 6] = [
            (
                "delete",
                IconName::Trash,
                "Delete block",
                |this, id, window, cx| this.change_deletion(Deletion::Delete(vec![id]), window, cx),
            ),
            (
                "zoom",
                IconName::ScanSearch,
                "Zoom to block",
                |this, id, _, cx| this.zoom_to_card(id, cx),
            ),
            (
                "info",
                IconName::SquarePen,
                "Notes and details",
                |this, id, window, cx| this.set_panel(Panel::Card(id), window, cx),
            ),
            (
                "link",
                IconName::Link,
                "Link to another block",
                |this, id, window, cx| this.start_link(id, window, cx),
            ),
            (
                "favorite",
                if favorite {
                    IconName::StarFill
                } else {
                    IconName::Star
                },
                if favorite {
                    "Remove from favorites"
                } else {
                    "Add to favorites"
                },
                |this, id, _, cx| this.toggle_favorite(id, cx),
            ),
            ("remind", IconName::Clock, "Remind me", |this, id, _, cx| {
                this.edit_reminder(id, cx)
            }),
        ];
        let colors = cx.theme().colors;
        let width = actions.len() as f32 * (BUTTON + GAP) - GAP + PADDING * 2.;
        let height = BUTTON + PADDING * 2.;
        let tile = Bounds::new(
            self.view_offset(space.id) + card_bounds(card).origin * zoom,
            card_size(card, zoom),
        );
        // Above the block, or below it when the top of the view would cut it off.
        let above = tile.top() - px(OFFSET + height);
        let top = if above >= px(4.) {
            above
        } else {
            tile.bottom() + px(OFFSET)
        };
        let left = (tile.center().x - px(width / 2.))
            .min(self.viewport.get().size.width - px(width + 4.))
            .max(px(4.));
        Some(
            div()
                .absolute()
                .left(left)
                .top(top)
                .flex()
                .gap(px(GAP))
                .p(px(PADDING))
                .rounded_lg()
                .border_1()
                .border_color(colors.border)
                .bg(colors.background)
                .shadow_md()
                .occlude()
                .children(actions.into_iter().map(|(name, icon, tip, action)| {
                    div()
                        .id(SharedString::from(format!("block-toolbar-{name}")))
                        .size(px(BUTTON))
                        .flex()
                        .items_center()
                        .justify_center()
                        .rounded_md()
                        .cursor_pointer()
                        .text_color(if name == "favorite" && favorite {
                            colors.primary
                        } else {
                            colors.muted_foreground
                        })
                        .hover(move |button| {
                            button.bg(colors.secondary).text_color(colors.foreground)
                        })
                        .child(Icon::new(icon).size_4())
                        .tooltip(move |window, cx| Tooltip::new(tip).build(window, cx))
                        .on_mouse_down(MouseButton::Left, |_, _, cx| cx.stop_propagation())
                        .on_click(cx.listener(move |this, _, window, cx| {
                            cx.stop_propagation();
                            action(this, id, window, cx);
                        }))
                })),
        )
    }

    /// Zooms in or out so the block fills the view.
    fn zoom_to_card(&mut self, id: Uuid, cx: &mut Context<Self>) {
        if let Some(card) = self.space().cards.iter().find(|card| card.id == id) {
            let area = card_bounds(card).dilate(px(24.));
            self.fit_area(area, MAX_ZOOM, cx);
        }
    }
}
