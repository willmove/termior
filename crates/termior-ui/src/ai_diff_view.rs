use crate::ui::{self, ButtonKind};
use gpui::component::scroll::ScrollableElement as _;
use gpui::{
    component::Disableable, div, prelude::*, px, Context, EventEmitter, SharedString, Window,
};
use std::collections::HashMap;
use termior_ai::EditProposalSummary;

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum AiDiffAction {
    Apply {
        proposal_id: String,
        accepted_hunks: Vec<usize>,
    },
    RejectAll {
        proposal_id: String,
    },
}

pub struct AiDiffView {
    current: usize,
    full: bool,
    presentation: Option<crate::patch_view::PatchView>,
    summary: EditProposalSummary,
    decisions: HashMap<usize, bool>,
    result: Option<Result<String, String>>,
}

impl AiDiffView {
    pub fn new(summary: EditProposalSummary) -> Self {
        Self {
            current: 0,
            full: false,
            presentation: None,
            summary,
            decisions: HashMap::new(),
            result: None,
        }
    }

    pub fn set_result(&mut self, result: Result<String, String>, cx: &mut Context<Self>) {
        self.result = Some(result);
        cx.notify();
    }

    fn step(&mut self, back: bool, cx: &mut Context<Self>) {
        let n = self.summary.hunk_ids.len();
        if n < 2 {
            return;
        }
        self.full = false;
        self.current = (self.current + if back { n - 1 } else { 1 }) % n;
        self.presentation = None;
        cx.notify();
    }

    fn decide(&mut self, hunk_id: usize, accept: bool, cx: &mut Context<Self>) {
        if self.result.is_none() {
            self.decisions.insert(hunk_id, accept);
            let n = self.summary.hunk_ids.len();
            if let Some(i) = (1..n)
                .map(|i| (self.current + i) % n)
                .find(|&i| !self.decisions.contains_key(&self.summary.hunk_ids[i]))
            {
                self.current = i;
                self.presentation = None;
            }
            cx.notify();
        }
    }

    fn apply(&mut self, cx: &mut Context<Self>) {
        if self.decisions.len() != self.summary.hunk_ids.len() || self.result.is_some() {
            return;
        }
        let accepted_hunks = self
            .summary
            .hunk_ids
            .iter()
            .filter(|id| self.decisions.get(id) == Some(&true))
            .copied()
            .collect();
        cx.emit(AiDiffAction::Apply {
            proposal_id: self.summary.id.clone(),
            accepted_hunks,
        });
    }

    fn reject_all(&mut self, cx: &mut Context<Self>) {
        if self.result.is_none() {
            cx.emit(AiDiffAction::RejectAll {
                proposal_id: self.summary.id.clone(),
            });
        }
    }
}

impl EventEmitter<AiDiffAction> for AiDiffView {}

impl gpui::Render for AiDiffView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = ui::palette(cx);
        let patch = self
            .presentation
            .get_or_insert_with(|| {
                let patch = &self.summary.patch;
                if self.full {
                    return crate::patch_view::PatchView::new(patch, cx);
                }
                let selected = self
                    .summary
                    .hunk_ranges
                    .get(self.current)
                    .and_then(|(h, r)| {
                        Some(format!(
                            "{}{}",
                            patch.get(h.clone())?,
                            patch.get(r.clone())?
                        ))
                    });
                crate::patch_view::PatchView::new(selected.as_deref().unwrap_or(patch), cx)
            })
            .render("ai-diff-patch");
        let controls = self
            .summary
            .hunk_ids
            .get(self.current)
            .filter(|_| !self.full)
            .into_iter()
            .map(|id| {
                let accept_id = *id;
                let reject_id = *id;
                let decision = self.decisions.get(id).copied();
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .px_3()
                    .py_2()
                    .rounded_md()
                    .border_1()
                    .border_color(ui::border(&p))
                    .child(tf!("diff.hunk", "index" => id + 1))
                    .child(
                        ui::button(
                            SharedString::from(format!("ai-diff-accept-{id}")),
                            t!("diff.accept"),
                            if decision == Some(true) {
                                ButtonKind::Success
                            } else {
                                ButtonKind::Subtle
                            },
                            &p,
                        )
                        .disabled(self.result.is_some())
                        .on_click(
                            cx.listener(move |this, _, _, cx| this.decide(accept_id, true, cx)),
                        ),
                    )
                    .child(
                        ui::button(
                            SharedString::from(format!("ai-diff-reject-{id}")),
                            t!("diff.reject"),
                            if decision == Some(false) {
                                ButtonKind::Danger
                            } else {
                                ButtonKind::Subtle
                            },
                            &p,
                        )
                        .disabled(self.result.is_some())
                        .on_click(
                            cx.listener(move |this, _, _, cx| this.decide(reject_id, false, cx)),
                        ),
                    )
            });
        let count = self.summary.hunk_ids.len();
        let remaining = count - self.decisions.len();
        let accepted = self.decisions.values().filter(|v| **v).count();
        let complete = self.decisions.len() == self.summary.hunk_ids.len();
        let result = self.result.as_ref().map(|result| match result {
            Ok(message) => div()
                .px_3()
                .py_2()
                .rounded_md()
                .bg(ui::alpha(p.status[1], 0.18))
                .text_color(ui::color(p.status[1]))
                .child(SharedString::from(message.clone())),
            Err(error) => div()
                .px_3()
                .py_2()
                .rounded_md()
                .bg(ui::alpha(p.status[3], 0.18))
                .text_color(ui::color(p.status[3]))
                .child(SharedString::from(error.clone())),
        });

        div()
            .flex()
            .flex_col()
            .size_full()
            .bg(ui::color(p.background))
            .text_color(ui::color(p.foreground))
            .child(
                div()
                    .flex()
                    .items_center()
                    .justify_between()
                    .gap_3()
                    .px_4()
                    .py_3()
                    .border_b_1()
                    .border_color(ui::border(&p))
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .child(t!("diff.proposed_edit"))
                            .child(div().text_xs().text_color(ui::muted(&p)).child(
                                tf!("diff.progress","remaining"=>remaining,"accepted"=>accepted),
                            )),
                    )
                    .child(
                        div()
                            .flex()
                            .gap_2()
                            .child(
                                ui::button(
                                    "ai-diff-apply",
                                    t!("diff.apply_reviewed"),
                                    if complete {
                                        ButtonKind::Success
                                    } else {
                                        ButtonKind::Subtle
                                    },
                                    &p,
                                )
                                .disabled(!complete || self.result.is_some())
                                .on_click(cx.listener(|this, _, _, cx| this.apply(cx))),
                            )
                            .child(
                                ui::button(
                                    "ai-diff-reject-all",
                                    t!("diff.reject_all"),
                                    ButtonKind::Danger,
                                    &p,
                                )
                                .disabled(self.result.is_some())
                                .on_click(cx.listener(|this, _, _, cx| this.reject_all(cx))),
                            ),
                    ),
            )
            .child(
                div()
                    .id("ai-hunk-controls")
                    .max_h(px(140.))
                    .overflow_y_scrollbar()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .p_3()
                    .items_center()
                    .child(
                        ui::icon_button(
                            "prev-hunk",
                            termior_ui_kit::Icon::ChevronUp,
                            t!("find.previous"),
                            &p,
                        )
                        .disabled(count < 2)
                        .on_click(cx.listener(|v, _, _, cx| v.step(true, cx))),
                    )
                    .child(format!("{}/{}", (self.current + 1).min(count), count))
                    .child(
                        ui::icon_button(
                            "next-hunk",
                            termior_ui_kit::Icon::ChevronDown,
                            t!("find.next"),
                            &p,
                        )
                        .disabled(count < 2)
                        .on_click(cx.listener(|v, _, _, cx| v.step(false, cx))),
                    )
                    .child(
                        ui::button(
                            "diff-toggle-patch",
                            if self.full {
                                t!("diff.single")
                            } else {
                                t!("diff.full")
                            },
                            ButtonKind::Subtle,
                            &p,
                        )
                        .on_click(cx.listener(|this, _, _, cx| {
                            this.full = !this.full;
                            this.presentation = None;
                            cx.notify();
                        })),
                    )
                    .children(controls),
            )
            .when(count > 1, |root| {
                root.child(
                    div().flex().flex_wrap().px_3().gap_1().pb_2().children(
                        self.summary
                            .hunk_ids
                            .iter()
                            .enumerate()
                            .skip(self.current / 6 * 6)
                            .take(6)
                            .map(|(i, id)| {
                                let file = self
                                    .summary
                                    .hunk_ranges
                                    .get(i)
                                    .and_then(|(r, _)| self.summary.patch.get(r.clone()))
                                    .and_then(|header| {
                                        header.lines().find_map(|l| l.strip_prefix("+++ "))
                                    })
                                    .and_then(|path| path.rsplit('/').next())
                                    .unwrap_or("");
                                let mark = match self.decisions.get(id) {
                                    Some(true) => "✓",
                                    Some(false) => "×",
                                    None => "·",
                                };
                                let selected = i == self.current && !self.full;
                                ui::button(
                                    SharedString::from(format!("select-hunk-{i}")),
                                    SharedString::from(format!(
                                        "{mark} {}  {}",
                                        i + 1,
                                        file.chars().take(20).collect::<String>()
                                    )),
                                    if selected {
                                        ButtonKind::Success
                                    } else {
                                        ButtonKind::Subtle
                                    },
                                    &p,
                                )
                                .on_click(cx.listener(
                                    move |this, _, _, cx| {
                                        this.full = false;
                                        this.current = i;
                                        this.presentation = None;
                                        cx.notify();
                                    },
                                ))
                            }),
                    ),
                )
            })
            .children(result)
            .child(patch)
    }
}
