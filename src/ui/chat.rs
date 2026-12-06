use crate::{
    agent::{Access, Provider, Scope, Tools, run_provider},
    store::{Space, Store},
};
use gpui::prelude::*;
use gpui::*;
use gpui_component::{
    ActiveTheme as _, Disableable as _, IndexPath, Sizable as _,
    button::{Button, ButtonVariants as _},
    input::{InputEvent, Textarea, TextareaState},
    select::{Select, SelectState},
};
use std::{
    collections::HashSet,
    rc::Rc,
    sync::{
        Arc,
        atomic::{AtomicBool, Ordering},
    },
};
use uuid::Uuid;

struct Turn {
    question: SharedString,
    answer: SharedString,
    provider: Provider,
    citations: Vec<(Uuid, String)>,
    excerpts: bool,
    /// Saved to the canvas as a block.
    saved: bool,
}

fn resolve_citations(store: &Store, canvas: Uuid, answer: &str) -> Vec<(Uuid, String)> {
    let mut seen = HashSet::new();
    answer
        .split(|character: char| character != '-' && !character.is_alphanumeric())
        .filter_map(|token| Uuid::parse_str(token).ok())
        .filter(|&id| seen.insert(id))
        .take(64)
        .filter_map(|id| {
            let block = store
                .block(id)
                .ok()
                .flatten()
                .filter(|block| block.canvas == canvas)?;
            Some((
                id,
                scrapdeck_core::search::title(block.card.content.label()),
            ))
        })
        .collect()
}

impl Turn {
    fn pair(&self) -> (&str, &str) {
        (&self.question, &self.answer)
    }
}

struct Pending {
    question: String,
    provider: Provider,
    cancelled: Arc<AtomicBool>,
    excerpts: bool,
}

type OpenSource = Rc<dyn Fn(Uuid, &mut Window, &mut App)>;

/// The user asked to send the draft. The workspace answers with [`ChatPane::send`] and the
/// canvas as it is now, since blocks can change while the chat stays open.
pub struct SendRequested;

impl EventEmitter<SendRequested> for ChatPane {}

/// The user asked to keep an answer on the canvas. The workspace saves it and answers with
/// [`ChatPane::mark_saved`].
pub struct SaveAnswer {
    pub turn: usize,
    pub answer: String,
    /// The block's annotation: which provider answered which question.
    pub note: String,
    pub citations: Vec<Uuid>,
}

impl EventEmitter<SaveAnswer> for ChatPane {}

pub struct ChatPane {
    provider: Entity<SelectState<Vec<Provider>>>,
    draft: Entity<TextareaState>,
    scope: Option<Scope>,
    turns: Vec<Turn>,
    pending: Option<Pending>,
    access: Access,
    status: Option<(bool, String)>,
    scroll: ScrollHandle,
    open_source: OpenSource,
}

impl Drop for ChatPane {
    fn drop(&mut self) {
        if let Some(pending) = &self.pending {
            pending.cancelled.store(true, Ordering::Relaxed);
        }
    }
}

impl ChatPane {
    pub fn new(open_source: OpenSource, window: &mut Window, cx: &mut Context<Self>) -> Self {
        let provider = cx.new(|cx| {
            SelectState::new(
                Provider::ALL.to_vec(),
                Some(IndexPath::default().row(0)),
                window,
                cx,
            )
        });
        let draft = cx.new(|cx| {
            let mut input =
                TextareaState::new(window, cx).placeholder("Ask about or change this canvas…");
            input.set_submit_on_enter(true, cx);
            input
        });
        cx.subscribe_in(&draft, window, |_, _, event, _, cx| {
            if matches!(event, InputEvent::PressEnter { shift: false, .. }) {
                cx.emit(SendRequested);
            }
        })
        .detach();
        Self {
            provider,
            draft,
            scope: None,
            turns: Vec::new(),
            pending: None,
            access: Access::default(),
            status: None,
            scroll: ScrollHandle::new(),
            open_source,
        }
    }

    pub fn mark_saved(&mut self, turn: usize, cx: &mut Context<Self>) {
        if let Some(turn) = self.turns.get_mut(turn) {
            turn.saved = true;
            cx.notify();
        }
    }

    pub fn set_space(&mut self, space: &Space, window: &mut Window, cx: &mut Context<Self>) {
        if self
            .scope
            .as_ref()
            .is_some_and(|scope| scope.id != space.id)
        {
            self.turns.clear();
            self.access = Access::default();
            self.status = None;
            self.draft
                .update(cx, |state, cx| state.set_value("", window, cx));
        }
        if self.pending.is_none() {
            self.scope = Some(Scope::from_space(space));
        }
        self.draft.update(cx, |state, cx| state.focus(window, cx));
        cx.notify();
    }

    pub fn is_running(&self) -> bool {
        self.pending.is_some()
    }

    pub fn cancel(&mut self, cx: &mut Context<Self>) {
        if let Some(pending) = &self.pending {
            pending.cancelled.store(true, Ordering::Relaxed);
            cx.notify();
        }
    }

    pub fn send(
        &mut self,
        space: &Space,
        store: Store,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.pending.is_some() {
            return;
        }
        if self
            .scope
            .as_ref()
            .is_some_and(|scope| scope.id == space.id)
        {
            self.scope = Some(Scope::from_space(space));
        }
        let question = self.draft.read(cx).value().trim().to_owned();
        let Some(scope) = &self.scope else { return };
        if question.is_empty() {
            return;
        }
        if question.chars().count() > 4000 {
            self.status = Some((true, "Use a question of at most 4,000 characters.".into()));
            cx.notify();
            return;
        }
        let provider = self
            .provider
            .read(cx)
            .selected_value()
            .copied()
            .unwrap_or(Provider::Codex);
        let access = self.access;
        let scope = scope.clone();
        let submitted = question.clone();
        let history: Vec<_> = self
            .turns
            .iter()
            .rev()
            .filter(|turn| access.excerpts || !turn.excerpts)
            .take(4)
            .map(|turn| (turn.question.clone(), turn.answer.clone()))
            .collect();
        let cancelled = Arc::new(AtomicBool::new(false));
        let cancel = cancelled.clone();
        let (sender, receiver) = async_channel::bounded(1);
        match std::thread::Builder::new()
            .name("scrapdeck-chat".into())
            .spawn(move || {
                let tools = Tools::for_canvas(scope.id, &store.root, access);
                let answer = if tools.is_none() && (access.edits || access.excerpts) {
                    Err(anyhow::anyhow!(
                        "Install scrapdeck-mcp to use canvas edits or attachment excerpts."
                    ))
                } else {
                    let prompt = scope.prompt(
                        &submitted,
                        history
                            .iter()
                            .rev()
                            .map(|(question, answer)| (question.as_ref(), answer.as_ref())),
                        tools.as_ref().map(|_| access),
                    );
                    run_provider(provider, &prompt, tools.as_ref(), &cancel).map(|answer| {
                        let citations = resolve_citations(&store, scope.id, &answer);
                        (answer, citations)
                    })
                };
                let _ = sender.send_blocking(answer);
            }) {
            Ok(_) => {}
            Err(error) => {
                self.status = Some((true, format!("Could not start the chat worker: {error}")));
                cx.notify();
                return;
            }
        }
        self.pending = Some(Pending {
            question,
            provider,
            cancelled,
            excerpts: access.excerpts,
        });
        self.access = Access::default();
        self.status = None;
        self.draft
            .update(cx, |state, cx| state.set_value("", window, cx));
        self.scroll.scroll_to_bottom();
        cx.spawn_in(window, async move |this, cx| {
            let result = receiver.recv().await;
            let _ = this.update_in(cx, |this, window, cx| {
                let Some(pending) = this.pending.take() else {
                    return;
                };
                match result {
                    Ok(Ok((answer, citations))) => this.turns.push(Turn {
                        question: pending.question.into(),
                        answer: answer.into(),
                        provider,
                        citations,
                        excerpts: pending.excerpts,
                        saved: false,
                    }),
                    failure => {
                        let message = failure.ok().and_then(Result::err).map_or_else(
                            || "The chat worker ended early.".to_owned(),
                            |error| error.to_string(),
                        );
                        this.draft.update(cx, |state, cx| {
                            state.set_value(pending.question, window, cx)
                        });
                        this.status = Some((true, message));
                    }
                }
                this.scroll.scroll_to_bottom();
                cx.notify();
            });
        })
        .detach();
        cx.notify();
    }

    fn copy_prompt(&mut self, cx: &mut Context<Self>) {
        let Some(scope) = &self.scope else { return };
        let question = self.draft.read(cx).value();
        if question.trim().is_empty() || question.chars().count() > 4000 {
            self.status = Some((true, "Enter a question of 1 to 4,000 characters.".into()));
        } else {
            cx.write_to_clipboard(ClipboardItem::new_string(
                scope.prompt(
                    question.trim(),
                    self.turns
                        .iter()
                        .filter(|turn| !turn.excerpts)
                        .map(Turn::pair)
                        .collect::<Vec<_>>()
                        .into_iter(),
                    None,
                ),
            ));
            self.status = Some((false, "Question and canvas context copied".into()));
        }
        cx.notify();
    }
}

impl Render for ChatPane {
    fn render(&mut self, _: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let colors = cx.theme().colors;
        let busy = self.pending.is_some();
        let mono = cx.theme().mono_font_family.clone();
        let size = cx.theme().mono_font_size;
        let prompt = |question: SharedString| {
            div()
                .flex()
                .gap_3()
                .px_3()
                .py_2()
                .bg(colors.secondary)
                .child(div().flex_shrink_0().text_color(colors.primary).child("›"))
                .child(div().min_w_0().flex_1().child(question))
        };
        div()
            .id("chat-terminal")
            .size_full()
            .min_w_0()
            .min_h_0()
            .flex()
            .flex_col()
            .bg(colors.background)
            .font_family(mono)
            .text_size(size)
            .line_height(px(21.))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_3()
                    .px_4()
                    .py_3()
                    .border_b_1()
                    .border_color(colors.border)
                    .child(
                        Select::new(&self.provider)
                            .w(px(160.))
                            .accessibility_label("Chat provider")
                            .disabled(busy),
                    )
                    .when_some(self.scope.as_ref(), |header, scope| {
                        let links = scope.records["links"].as_array().map_or(0, Vec::len);
                        header.child(
                            div()
                                .min_w_0()
                                .flex_1()
                                .truncate()
                                .text_xs()
                                .text_color(colors.muted_foreground)
                                .child(format!(
                                    "{}  ·  {}/{} blocks  ·  {links} links",
                                    scope.name,
                                    scope.sources.len(),
                                    scope.total
                                )),
                        )
                    }),
            )
            .child(
                div()
                    .id("chat-history")
                    .flex_1()
                    .min_h_0()
                    .overflow_y_scroll()
                    .track_scroll(&self.scroll)
                    .p_4()
                    .when(self.turns.is_empty() && !busy, |feed| {
                        feed.child(
                            div()
                                .text_color(colors.muted_foreground)
                                .child("Ask about this canvas. Enable edits or text attachments for the next request."),
                        )
                    })
                    .children(self.turns.iter().enumerate().map(|(index, turn)| {
                        let answer = turn.answer.clone();
                        let save_answer = Button::new(("save-answer", index))
                            .small()
                            .ghost()
                            .label(if turn.saved { "Saved" } else { "Save as block" })
                            .tooltip("Keep this answer on the canvas, linked to its sources")
                            .disabled(turn.saved)
                            .on_click(cx.listener(move |this, _, _, cx| {
                                let Some(turn) = this.turns.get(index) else {
                                    return;
                                };
                                cx.emit(SaveAnswer {
                                    turn: index,
                                    answer: turn.answer.to_string(),
                                    note: format!(
                                        "{} answer to: {}",
                                        turn.provider.label(),
                                        turn.question
                                    ),
                                    citations: turn.citations.iter().map(|(id, _)| *id).collect(),
                                });
                            }));
                        div()
                            .id(("chat-turn", index))
                            .mb_5()
                            .child(prompt(turn.question.clone()))
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .mt_2()
                                    .px_3()
                                    .child(
                                        div()
                                            .text_color(colors.primary)
                                            .child(format!("• {}", turn.provider.label())),
                                    )
                                    .child(
                                        div()
                                            .flex()
                                            .gap_1()
                                            .child(save_answer)
                                            .child(
                                                Button::new("copy-answer")
                                                    .small()
                                                    .ghost()
                                                    .label("Copy answer")
                                                    .on_click(move |_, _, cx| {
                                                        cx.write_to_clipboard(
                                                            ClipboardItem::new_string(
                                                                answer.to_string(),
                                                            ),
                                                        )
                                                    }),
                                            ),
                                    ),
                            )
                            .child(div().px_3().mt_1().child(turn.answer.clone()))
                            .child(div().flex().flex_wrap().gap_1().px_2().mt_2().children(
                                turn.citations.iter().map(|(id, label)| {
                                    let id = *id;
                                    let open = self.open_source.clone();
                                    Button::new(SharedString::from(format!("source-{id}")))
                                        .small()
                                        .ghost()
                                        .label(label.clone())
                                        .on_click(move |_, window, cx| open(id, window, cx))
                                }),
                            ))
                    }))
                    .when_some(self.pending.as_ref(), |feed, pending| {
                        let status = if pending.cancelled.load(Ordering::Relaxed) {
                            "Cancelling…"
                        } else {
                            "Working…"
                        };
                        feed.child(prompt(pending.question.clone().into())).child(
                            div()
                                .px_3()
                                .py_2()
                                .text_color(colors.muted_foreground)
                                .child(format!("• {}  {status}", pending.provider.label())),
                        )
                    }),
            )
            .child(
                div()
                    .px_4()
                    .py_3()
                    .border_t_1()
                    .border_color(colors.border)
                    .when_some(self.status.as_ref(), |composer, (error, message)| {
                        composer.child(
                            div()
                                .mb_2()
                                .text_color(if *error {
                                    colors.danger
                                } else {
                                    colors.muted_foreground
                                })
                                .child(message.clone()),
                        )
                    })
                    .when(!busy, |composer| composer.child(
                        div().flex().flex_wrap().gap_2().mb_2()
                            .child(Button::new("chat-write-access").small().outline()
                                .label(if self.access.edits { "Canvas edits on" } else { "Canvas edits off" })
                                .tooltip("Allow edits to this canvas for the next request")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.access.edits = !this.access.edits;
                                    cx.notify();
                                })))
                            .child(Button::new("chat-attachment-access").small().outline()
                                .label(if self.access.excerpts { "Text attachments on" } else { "Text attachments off" })
                                .tooltip("Allow the provider to read small text attachments for the next request")
                                .on_click(cx.listener(|this, _, _, cx| {
                                    this.access.excerpts = !this.access.excerpts;
                                    cx.notify();
                                })))
                    ))
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .items_start()
                            .rounded_md()
                            .border_1()
                            .border_color(colors.border)
                            .bg(colors.secondary)
                            .p_2()
                            .child(div().ml_1().text_color(colors.primary).child("›"))
                            .child(
                                div().flex_1().min_w_0().child(
                                    Textarea::new(&self.draft)
                                        .h(px(58.))
                                        .appearance(false)
                                        .bordered(false)
                                        .readonly(busy)
                                        .aria_label("Chat prompt"),
                                ),
                            )
                            .when(busy, |prompt| {
                                prompt.child(
                                    Button::new("cancel-chat")
                                        .small()
                                        .label("Cancel")
                                        .on_click(cx.listener(|this, _, _, cx| this.cancel(cx))),
                                )
                            })
                            .when(!busy, |prompt| {
                                prompt.child(
                                    Button::new("send-chat")
                                        .primary()
                                        .small()
                                        .label("Send")
                                        .on_click(
                                            cx.listener(|_, _, _, cx| cx.emit(SendRequested)),
                                        ),
                                )
                            }),
                    )
                    .child(
                        div()
                            .flex()
                            .items_center()
                            .justify_between()
                            .mt_2()
                            .text_xs()
                            .text_color(colors.muted_foreground)
                            .gap_2()
                            .child(div().min_w_0().truncate().child(if busy {
                                "Esc to cancel"
                            } else {
                                "Enter sends · Shift+Enter adds a line"
                            }))
                            .when(!busy, |actions| {
                                actions.child(
                                    Button::new("copy-chat")
                                        .flex_shrink_0()
                                        .ghost()
                                        .small()
                                        .label("Copy prompt")
                                        .on_click(
                                            cx.listener(|this, _, _, cx| this.copy_prompt(cx)),
                                        ),
                                )
                            }),
                    ),
            )
    }
}

#[cfg(test)]
mod tests {
    use super::{Scope, Store, resolve_citations};

    #[test]
    fn resolves_sources_outside_the_snapshot_only_on_the_current_canvas() -> anyhow::Result<()> {
        let library = tempfile::tempdir()?;
        let store = Store::open(library.path().to_owned())?;
        let canvas = store.create("Current".into())?.id;
        let other = store.create("Other".into())?.id;
        let old = store.add_text(canvas, "Older evidence".into(), None)?;
        for index in 0..35 {
            store.add_text(canvas, format!("Newer capture {index}"), None)?;
        }
        let space = store
            .load()?
            .into_iter()
            .find(|space| space.id == canvas)
            .unwrap();
        assert!(
            !Scope::from_space(&space)
                .sources
                .iter()
                .any(|(id, _)| *id == old.id)
        );
        let added = store.add_text(canvas, "Just added".into(), None)?;
        let unrelated = store.add_text(other, "Unrelated".into(), None)?;
        let answer = format!(
            "[{}], block:{}, {}, {}",
            old.id, added.id, unrelated.id, old.id
        );
        assert_eq!(
            resolve_citations(&store, canvas, &answer),
            vec![
                (old.id, "Older evidence".into()),
                (added.id, "Just added".into())
            ],
        );
        Ok(())
    }
}
