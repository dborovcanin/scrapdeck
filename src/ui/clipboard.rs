//! Clipboard sidebar beside the canvas. Drag an item onto the canvas, or double-click it, to add
//! it as a block. It shares its list, search, and thumbnails with the History view.

use super::{IconName, Workspace, bare_icon_button, icon_button};
use gpui::prelude::*;
use gpui::*;
use gpui_component::{ActiveTheme as _, Icon, input::Input};
use scrapdeck_capture::Kind;
use std::{sync::Arc, time::Duration};

pub(super) const WIDTH: f32 = 320.;

/// A clipboard entry being dragged onto the canvas.
#[derive(Clone)]
pub(super) struct ClipDrag {
    id: i64,
    label: SharedString,
    thumbnail: Option<Arc<Image>>,
}

impl Render for ClipDrag {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = cx.theme().colors;
        div()
            .w(px(180.))
            .p_2()
            .rounded_md()
            .border_1()
            .border_color(colors.primary)
            .bg(colors.secondary)
            .opacity(0.9)
            .text_xs()
            .child(match &self.thumbnail {
                Some(image) => img(image.clone())
                    .w_full()
                    .h(px(90.))
                    .object_fit(ObjectFit::Contain)
                    .into_any_element(),
                None => div()
                    .line_clamp(3)
                    .child(self.label.clone())
                    .into_any_element(),
            })
    }
}

impl Workspace {
    pub(super) fn toggle_clipboard(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.clipboard_open = !self.clipboard_open;
        if self.clipboard_open {
            self.chat_open = false;
            self.load_history(None, Duration::ZERO, window, cx);
        }
        cx.notify();
    }

    /// Lets the canvas accept dragged clipboard entries.
    pub(super) fn accept_clips(
        &self,
        board: Stateful<Div>,
        cx: &mut Context<Self>,
    ) -> Stateful<Div> {
        let colors = cx.theme().colors;
        board
            .drag_over::<ClipDrag>(move |style, _, _, _| style.bg(colors.primary.opacity(0.10)))
            .on_drop(cx.listener(|this, clip: &ClipDrag, window, cx| {
                let at = this.world_point(window.mouse_position() - point(px(20.), px(20.)));
                this.add_clip(clip.id, Some(at), window, cx);
            }))
    }

    pub(super) fn render_clipboard(&self, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = cx.theme().colors;
        let history = &self.history;
        let stopped = !history.busy && history.recording.is_none();
        let rows = history.entries.iter().map(|entry| {
            let id = entry.id;
            let thumbnail = history.thumbnails.get(&id).cloned().flatten();
            let label: SharedString = entry.preview.clone().into();
            let drag = ClipDrag {
                id,
                label: label.clone(),
                thumbnail: thumbnail.clone(),
            };
            div()
                .id(("clip", id as u64))
                .flex()
                .flex_col()
                .gap_1()
                .p_2()
                .rounded_md()
                .bg(colors.secondary)
                .border_1()
                .border_color(colors.secondary)
                .cursor_grab()
                .hover(|row| row.border_color(colors.muted_foreground))
                .on_drag(drag, |clip, _, _, cx| cx.new(|_| clip.clone()))
                .on_click(cx.listener(move |this, event: &ClickEvent, window, cx| {
                    if event.click_count() == 2 {
                        this.add_clip(id, None, window, cx);
                    }
                }))
                .child(
                    div()
                        .flex()
                        .items_center()
                        .gap_1p5()
                        .text_xs()
                        .text_color(colors.muted_foreground)
                        .child(
                            Icon::new(match entry.kind {
                                Kind::Image => IconName::Image,
                                _ => IconName::FileText,
                            })
                            .size_3(),
                        )
                        .child(entry.kind.label()),
                )
                .child(match thumbnail {
                    Some(image) => img(image)
                        .w_full()
                        .h(px(110.))
                        .rounded_sm()
                        .object_fit(ObjectFit::Contain)
                        .into_any_element(),
                    None => div()
                        .text_sm()
                        .line_clamp(3)
                        .child(label)
                        .into_any_element(),
                })
        });
        div()
            .w(px(WIDTH))
            .flex_shrink_0()
            .min_h_0()
            .flex()
            .flex_col()
            .border_l_1()
            .border_color(colors.border)
            .bg(colors.background)
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_3()
                    .py_2()
                    .border_b_1()
                    .border_color(colors.border)
                    .child(
                        div()
                            .flex_1()
                            .text_sm()
                            .font_weight(FontWeight::MEDIUM)
                            .child("Clipboard"),
                    )
                    .child(
                        icon_button(cx, "expand-clipboard", IconName::Maximize, "History", false)
                            .text_xs()
                            .on_click(
                                cx.listener(|this, _, window, cx| this.open_history(window, cx)),
                            ),
                    )
                    .child(
                        bare_icon_button(cx, "close-clipboard", IconName::Close, false).on_click(
                            cx.listener(|this, _, window, cx| this.toggle_clipboard(window, cx)),
                        ),
                    ),
            )
            .child(
                div()
                    .p_2()
                    .child(Input::new(&history.query).cleanable(true)),
            )
            .child(
                div()
                    .id("clipboard-items")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .px_2()
                    .pb_2()
                    .flex()
                    .flex_col()
                    .gap_2()
                    .when(history.entries.is_empty(), |list| {
                        list.child(
                            div()
                                .p_2()
                                .text_sm()
                                .text_color(colors.muted_foreground)
                                .child(if history.busy {
                                    "Loading…"
                                } else if stopped {
                                    "Clipboard recording is off."
                                } else {
                                    "Nothing copied yet."
                                }),
                        )
                        .when(stopped, |list| {
                            list.child(
                                div().px_2().child(
                                    icon_button(
                                        cx,
                                        "start-capture-dock",
                                        IconName::CircleDot,
                                        "Start recording",
                                        true,
                                    )
                                    .on_click(cx.listener(
                                        |this, _, window, cx| this.start_capture(window, cx),
                                    )),
                                ),
                            )
                        })
                    })
                    .children(rows)
                    .when_some(history.next.filter(|_| !history.busy), |list, before| {
                        list.child(
                            super::button(cx, "more-clips", "Load more", false).on_click(
                                cx.listener(move |this, _, window, cx| {
                                    this.load_history(Some(before), Duration::ZERO, window, cx)
                                }),
                            ),
                        )
                    }),
            )
            .child(
                div()
                    .px_3()
                    .py_2()
                    .border_t_1()
                    .border_color(colors.border)
                    .text_xs()
                    .text_color(colors.muted_foreground)
                    .child("Drag onto the canvas, or double-click to add"),
            )
    }
}
