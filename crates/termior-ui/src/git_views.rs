use crate::ui::{self, ButtonKind};
use gpui::component::scroll::ScrollableElement as _;
use gpui::{
    component::{
        input::{Input, InputEvent, InputState},
        scroll::Scrollbar,
        v_virtual_list, VirtualListScrollHandle,
    },
    div,
    prelude::*,
    px, relative, size, App, Context, Entity, EventEmitter, FocusHandle, Focusable, MouseButton,
    SharedString, Window,
};
use std::rc::Rc;
use termior_vcs::{parse_diff_hunks, ChangeGroup, CommitInfo, GitDiffHunk};

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GitDiffAction {
    StageHunk { path: String, patch: String },
    UnstageHunk { path: String, patch: String },
    StageFile(String),
    UnstageFile(String),
    DiscardFile(String),
}

pub struct GitDiffView {
    path: String,
    group: Option<ChangeGroup>,
    patch: String,
    presentation: Option<crate::patch_view::PatchView>,
    hunks: Vec<GitDiffHunk>,
    status: Option<Result<String, String>>,
    confirm_discard: bool,
}

impl GitDiffView {
    pub fn working(path: String, group: ChangeGroup, patch: String) -> Self {
        let hunks = parse_diff_hunks(&patch);
        Self {
            path,
            group: Some(group),
            presentation: None,
            patch,
            hunks,
            status: None,
            confirm_discard: false,
        }
    }

    pub fn commit_file(path: String, patch: String) -> Self {
        Self {
            path,
            group: None,
            hunks: parse_diff_hunks(&patch),
            presentation: None,
            patch,
            status: None,
            confirm_discard: false,
        }
    }

    pub(crate) fn set_patch(&mut self, patch: String, cx: &mut Context<Self>) {
        self.hunks = parse_diff_hunks(&patch);
        self.patch = patch;
        self.presentation = None;
        cx.notify();
    }

    pub fn update_after_action(
        &mut self,
        result: Result<String, String>,
        patch: Option<String>,
        group: Option<ChangeGroup>,
        cx: &mut Context<Self>,
    ) {
        if let Some(patch) = patch {
            self.hunks = parse_diff_hunks(&patch);
            self.patch = patch;
            self.presentation = None;
        }
        if group.is_some() {
            self.group = group;
        }
        self.status = Some(result);
        self.confirm_discard = false;
        cx.notify();
    }

    fn file_action(&mut self, cx: &mut Context<Self>) {
        match self.group {
            Some(ChangeGroup::Staged) => cx.emit(GitDiffAction::UnstageFile(self.path.clone())),
            Some(ChangeGroup::Unstaged | ChangeGroup::Untracked) => {
                cx.emit(GitDiffAction::StageFile(self.path.clone()))
            }
            None => {}
        }
    }

    fn discard(&mut self, cx: &mut Context<Self>) {
        if self.confirm_discard {
            cx.emit(GitDiffAction::DiscardFile(self.path.clone()));
        } else {
            self.confirm_discard = true;
            cx.notify();
        }
    }
}

impl EventEmitter<GitDiffAction> for GitDiffView {}

impl gpui::Render for GitDiffView {
    fn render(&mut self, _window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = ui::palette(cx);
        let patch = self
            .presentation
            .get_or_insert_with(|| crate::patch_view::PatchView::new(&self.patch, cx))
            .render("git-diff-patch");
        let hunk_controls = self.hunks.iter().enumerate().map(|(index, hunk)| {
            let patch = hunk.patch.clone();
            let path = self.path.clone();
            let group = self.group;
            div()
                .flex()
                .items_center()
                .justify_between()
                .gap_2()
                .px_3()
                .py_2()
                .rounded_md()
                .border_1()
                .border_color(ui::border(&p))
                .child(tf!(
                    "git.hunk_heading",
                    "index" => index + 1,
                    "header" => hunk.header.clone()
                ))
                .children(group.map(|group| {
                    ui::button(
                        SharedString::from(format!("git-hunk-{index}")),
                        if group == ChangeGroup::Staged {
                            t!("git.unstage_hunk")
                        } else {
                            t!("git.stage_hunk")
                        },
                        ButtonKind::Subtle,
                        &p,
                    )
                    .on_click(cx.listener(move |_this, _, _, cx| {
                        if group == ChangeGroup::Staged {
                            cx.emit(GitDiffAction::UnstageHunk {
                                path: path.clone(),
                                patch: patch.clone(),
                            });
                        } else {
                            cx.emit(GitDiffAction::StageHunk {
                                path: path.clone(),
                                patch: patch.clone(),
                            });
                        }
                    }))
                }))
        });
        let file_label = match self.group {
            Some(ChangeGroup::Staged) => t!("git.unstage_file"),
            Some(ChangeGroup::Unstaged | ChangeGroup::Untracked) => t!("git.stage_file"),
            None => t!("git.commit_snapshot"),
        };
        let status = self.status.as_ref().map(|result| match result {
            Ok(message) => div()
                .px_3()
                .py_2()
                .bg(ui::alpha(p.status[1], 0.18))
                .text_color(ui::color(p.status[1]))
                .child(SharedString::from(message.clone())),
            Err(error) => div()
                .px_3()
                .py_2()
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
                    .px_4()
                    .py_3()
                    .border_b_1()
                    .border_color(ui::border(&p))
                    .child(SharedString::from(self.path.clone()))
                    .children(self.group.map(|group| {
                        div()
                            .flex()
                            .gap_2()
                            .child(
                                ui::button("git-file-action", file_label, ButtonKind::Primary, &p)
                                    .on_click(cx.listener(|this, _, _, cx| this.file_action(cx))),
                            )
                            .children((group != ChangeGroup::Staged).then(|| {
                                ui::button(
                                    "git-discard-file",
                                    if self.confirm_discard {
                                        t!("git.confirm_discard")
                                    } else {
                                        t!("git.discard")
                                    },
                                    ButtonKind::Danger,
                                    &p,
                                )
                                .when(!self.confirm_discard, |button| button.opacity(0.85))
                                .on_mouse_down(
                                    MouseButton::Left,
                                    cx.listener(|this, _, _, cx| this.discard(cx)),
                                )
                            }))
                    })),
            )
            .children(status)
            .child(
                div()
                    .id("git-hunk-controls")
                    .max_h(px(140.))
                    .overflow_y_scrollbar()
                    .flex()
                    .flex_wrap()
                    .gap_2()
                    .p_3()
                    .children(hunk_controls),
            )
            .child(patch)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum GitHistoryAction {
    LoadMore,
    SelectCommit(String),
    OpenFile { commit: String, path: String },
    OpenRemote(String),
}

pub struct GitHistoryView {
    pub(crate) has_more: bool,
    commits: Vec<CommitInfo>,
    selected: Option<String>,
    files: Vec<String>,
    query: String,
    repository: Option<(
        std::path::PathBuf,
        termior_security::workspace::WorkspaceAuthRegistry,
    )>,
    generation: u64,
    search_limit: usize,
    page: Option<(Vec<CommitInfo>, bool)>,
    searching: bool,
    search_error: Option<String>,
    filter: Option<Entity<InputState>>,
    matching: Rc<Vec<usize>>,
    sizes: Rc<Vec<gpui::Size<gpui::Pixels>>>,
    scroll: VirtualListScrollHandle,
    focus_handle: FocusHandle,
}

impl GitHistoryView {
    pub fn new(commits: Vec<CommitInfo>, files: Vec<String>, cx: &mut Context<Self>) -> Self {
        termior_ui_kit::init(cx);
        let mut view = Self {
            selected: commits.first().map(|commit| commit.id.clone()),
            commits,
            files,
            query: String::new(),
            repository: None,
            generation: 0,
            search_limit: 100,
            page: None,
            searching: false,
            search_error: None,
            has_more: false,
            filter: None,
            matching: Rc::default(),
            sizes: Rc::default(),
            scroll: VirtualListScrollHandle::new(),
            focus_handle: cx.focus_handle(),
        };
        view.refilter();
        view
    }

    pub(crate) fn bind_repository(
        &mut self,
        root: std::path::PathBuf,
        auth: termior_security::workspace::WorkspaceAuthRegistry,
    ) {
        self.repository = Some((root, auth));
    }

    fn search_all(&mut self, more: bool, cx: &mut Context<Self>) {
        self.generation = self.generation.wrapping_add(1);
        let generation = self.generation;
        self.search_error = None;
        self.searching = false;
        let Some((root, auth)) = self.repository.clone() else {
            self.refilter();
            return;
        };
        if self.query.is_empty() {
            if let Some((commits, has_more)) = self.page.take() {
                self.has_more = has_more;
                self.set_commits(commits, cx);
            }
            return;
        }
        if self.page.is_none() {
            self.page = Some((std::mem::take(&mut self.commits), self.has_more));
        }
        self.search_limit = if more {
            self.search_limit.saturating_add(100)
        } else {
            100
        };
        let limit = self.search_limit;
        let query = self.query.clone();
        self.searching = true;
        self.has_more = false;
        if !more {
            self.replace_rows(vec![], cx);
        }
        cx.notify();
        cx.spawn(async move |history, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(180))
                .await;
            if history
                .read_with(cx, |v, _| v.generation != generation)
                .unwrap_or(true)
            {
                return;
            }
            let result = cx
                .background_executor()
                .spawn(async move {
                    termior_vcs::GitRepository::open(&root, &auth)
                        .and_then(|repo| repo.history(limit + 1, Some(&query)))
                })
                .await;
            let _ = history.update(cx, |view, cx| {
                if view.generation != generation {
                    return;
                }
                view.searching = false;
                match result {
                    Ok(mut commits) => {
                        view.has_more = commits.len() > limit;
                        commits.truncate(limit);
                        view.replace_rows(commits, cx);
                    }
                    Err(err) => view.search_error = Some(err.to_string()),
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn refilter(&mut self) {
        let query = self.query.to_lowercase();
        self.matching = Rc::new(
            self.commits
                .iter()
                .enumerate()
                .filter(|(_, commit)| {
                    self.repository.is_some()
                        || query.is_empty()
                        || commit.summary.to_lowercase().contains(&query)
                        || commit.id.contains(&query)
                        || commit.author.to_lowercase().contains(&query)
                })
                .map(|(index, _)| index)
                .collect(),
        );
        self.sizes = Rc::new(vec![size(px(0.), px(52.)); self.matching.len()]);
    }

    pub fn set_commit_files(&mut self, commit: String, files: Vec<String>, cx: &mut Context<Self>) {
        if self.selected.as_deref() != Some(&commit) {
            return;
        }
        self.selected = Some(commit);
        self.files = files;
        cx.notify();
    }

    /// Replace the commit list after a background VCS refresh. Keep the current
    /// selection when it still exists; otherwise select the newest commit.
    pub fn set_commits(&mut self, commits: Vec<CommitInfo>, cx: &mut Context<Self>) {
        if let Some(page) = &mut self.page {
            page.0 = commits;
            return;
        }
        self.replace_rows(commits, cx);
    }

    pub(crate) fn set_page_more(&mut self, more: bool) {
        if let Some(page) = &mut self.page {
            page.1 = more;
        } else {
            self.has_more = more;
        }
    }
    fn replace_rows(&mut self, commits: Vec<CommitInfo>, cx: &mut Context<Self>) {
        let keep = self
            .selected
            .as_ref()
            .filter(|id| commits.iter().any(|commit| &commit.id == *id))
            .cloned();
        if keep.is_none() {
            self.files.clear();
        }
        self.selected = keep.or_else(|| commits.first().map(|commit| commit.id.clone()));
        self.commits = commits;
        if self.files.is_empty() {
            if let Some(commit) = self.selected.clone() {
                cx.emit(GitHistoryAction::SelectCommit(commit));
            }
        }
        self.refilter();
        cx.notify();
    }

    fn select_commit(&mut self, commit: String, cx: &mut Context<Self>) {
        self.selected = Some(commit.clone());
        self.files.clear();
        cx.emit(GitHistoryAction::SelectCommit(commit));
        cx.notify();
    }

    fn filter(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Entity<InputState> {
        if let Some(filter) = &self.filter {
            return filter.clone();
        }
        let filter = cx.new(|cx| {
            InputState::new(window, cx).placeholder(tf!("git.search_history_prompt", "query" => ""))
        });
        cx.subscribe(&filter, |this, filter, event: &InputEvent, cx| {
            if matches!(event, InputEvent::Change) {
                this.query = filter.read(cx).value().to_string();
                this.search_all(false, cx);
                this.scroll.scroll_to_item(0, gpui::ScrollStrategy::Top);
                cx.notify();
            }
        })
        .detach();
        if self.focus_handle.is_focused(window) {
            let handle = filter.focus_handle(cx);
            window.focus(&handle, cx);
        }
        self.filter = Some(filter.clone());
        filter
    }
}

impl Focusable for GitHistoryView {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.filter
            .as_ref()
            .map(|input| input.focus_handle(cx))
            .unwrap_or_else(|| self.focus_handle.clone())
    }
}

impl EventEmitter<GitHistoryAction> for GitHistoryView {}

impl gpui::Render for GitHistoryView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = ui::palette(cx);
        let filter = self.filter(window, cx);
        let matching = self.matching.clone();
        let commits = v_virtual_list(
            cx.entity(),
            "history-rows",
            self.sizes.clone(),
            move |this, range, _, cx| {
                let p = ui::palette(cx);
                range
                    .filter_map(|index| {
                        let commit = this.commits.get(*matching.get(index)?)?;
                        let id = commit.id.clone();
                        let selected = this.selected.as_deref() == Some(commit.id.as_str());
                        let lane = commit.lane.as_ref().map_or(0, |lane| lane.lane);
                        let graph = format!("{}●", "│ ".repeat(lane));
                        let decorations = if commit.decorations.is_empty() {
                            String::new()
                        } else {
                            format!("  [{}]", commit.decorations.join(", "))
                        };
                        Some(
                            termior_ui_kit::list_row(
                                SharedString::from(format!("history-{}", commit.id)),
                                &p,
                                selected,
                                0,
                            )
                            .flex()
                            .gap_2()
                            .h(px(52.))
                            .overflow_hidden()
                            .whitespace_nowrap()
                            .px_3()
                            .py_1()
                            .child(
                                div()
                                    .font_family(crate::monospace_font::default_family())
                                    .text_color(ui::color(p.accent))
                                    .child(SharedString::from(graph)),
                            )
                            .child(termior_ui_kit::list_row_meta(
                                SharedString::from(format!("{}{}", commit.summary, decorations)),
                                SharedString::from(format!(
                                    "{} · {}",
                                    &commit.id[..7.min(commit.id.len())],
                                    commit.author
                                )),
                                &p,
                            ))
                            .on_mouse_down(
                                MouseButton::Left,
                                cx.listener(move |this, _, _, cx| {
                                    this.select_commit(id.clone(), cx)
                                }),
                            ),
                        )
                    })
                    .collect()
            },
        )
        .track_scroll(&self.scroll)
        .size_full();
        let selected = self.selected.clone();
        let files = self.files.iter().map(|path| {
            let path_for_open = path.clone();
            let commit = selected.clone().unwrap_or_default();
            gpui::component::list::ListItem::new(SharedString::from(format!("commit-file-{path}")))
                .px_3()
                .py_2()
                .child(SharedString::from(path.clone()))
                .on_mouse_down(
                    MouseButton::Left,
                    cx.listener(move |_this, _, _, cx| {
                        cx.emit(GitHistoryAction::OpenFile {
                            commit: commit.clone(),
                            path: path_for_open.clone(),
                        })
                    }),
                )
        });
        let remote_commit = self.selected.clone();

        div()
            .relative()
            .flex()
            .flex_col()
            .size_full()
            .track_focus(&self.focus_handle)
            .capture_key_down(cx.listener(|this, event: &gpui::KeyDownEvent, window, cx| {
                if event.keystroke.key == "escape" && !this.query.is_empty() {
                    this.query.clear();
                    this.refilter();
                    if let Some(input) = &this.filter {
                        input.update(cx, |state, cx| state.set_value("", window, cx));
                    }
                    cx.stop_propagation();
                    cx.notify();
                }
            }))
            .bg(ui::color(p.background))
            .text_color(ui::color(p.foreground))
            .child(
                div()
                    .flex()
                    .items_center()
                    .gap_2()
                    .mx_3()
                    .my_2()
                    .child(
                        div().flex_1().min_w_0().child(
                            Input::new(&filter)
                                .cleanable(true)
                                .aria_label(tf!("git.search_history_prompt", "query" => "")),
                        ),
                    )
                    .when(self.searching, |el| el.child("…"))
                    .when_some(self.search_error.clone(), |el, e| {
                        el.child(div().max_w(px(220.)).truncate().child(e))
                    })
                    .when(
                        !self.searching
                            && self.search_error.is_none()
                            && !self.query.is_empty()
                            && self.matching.is_empty(),
                        |el| el.child(t!("git.no_search_hits")),
                    )
                    .when(self.has_more, |el| {
                        el.child(
                            ui::button("history-more", t!("git.load_more"), ButtonKind::Subtle, &p)
                                .on_click(cx.listener(|v, _, _, cx| {
                                    if v.query.is_empty() {
                                        cx.emit(GitHistoryAction::LoadMore)
                                    } else {
                                        v.search_all(true, cx)
                                    }
                                })),
                        )
                    }),
            )
            .child(
                div()
                    .flex()
                    .flex_1()
                    .min_h(px(0.0))
                    .child(
                        div()
                            .id("git-history-list")
                            .w(relative(0.62))
                            .h_full()
                            .relative()
                            .overflow_hidden()
                            .border_r_1()
                            .border_color(ui::border(&p))
                            .child(commits)
                            .child(Scrollbar::vertical(&self.scroll)),
                    )
                    .child(
                        div()
                            .flex()
                            .flex_col()
                            .flex_1()
                            .child(
                                div()
                                    .flex()
                                    .items_center()
                                    .justify_between()
                                    .px_3()
                                    .py_2()
                                    .child(t!("git.changed_files"))
                                    .children(remote_commit.map(|commit| {
                                        ui::button(
                                            "open-remote-commit",
                                            t!("git.open_remote"),
                                            ButtonKind::Subtle,
                                            &p,
                                        )
                                        .on_click(
                                            cx.listener(move |_this, _, _, cx| {
                                                cx.emit(GitHistoryAction::OpenRemote(
                                                    commit.clone(),
                                                ))
                                            }),
                                        )
                                    })),
                            )
                            .child(
                                div()
                                    .id("git-history-files")
                                    .flex_1()
                                    .overflow_y_scrollbar()
                                    .children(files),
                            ),
                    ),
            )
    }
}

#[cfg(test)]
mod ime_tests {
    use super::*;

    #[gpui::test]
    fn diff_refresh_replaces_the_kit_view_and_keeps_raw_metadata(cx: &mut gpui::TestAppContext) {
        use crate::patch_view::PatchView;
        let (view, vcx) = cx.add_window_view(|_, cx| {
            termior_ui_kit::init(cx);
            GitDiffView::commit_file(
                "a.txt".into(),
                "--- a/a.txt\n+++ b/a.txt\n@@ -1 +1 @@\n-hello\n+你好\n".into(),
            )
        });
        vcx.update(|window,cx| {
            window.draw(cx).clear(cx);
            assert!(matches!(&view.read(cx).presentation,Some(PatchView::Structured(_))));
            view.update(cx,|diff,cx|diff.update_after_action(Ok("refreshed".into()),Some("Binary files differ".into()),None,cx));
            window.draw(cx).clear(cx);
            assert!(matches!(&view.read(cx).presentation,Some(PatchView::Raw(text)) if text.as_ref()=="Binary files differ"));
        });
    }

    #[gpui::test]
    fn ime_anchor_tracks_history_filter_text_end(cx: &mut gpui::TestAppContext) {
        let (view, vcx) =
            cx.add_window_view(|_, cx| GitHistoryView::new(Vec::new(), Vec::new(), cx));
        vcx.update(|window, cx| {
            window.draw(cx).clear(cx);
            let filter = view.read(cx).filter.clone().unwrap();
            filter.update(cx, |input, cx| {
                input.focus(window, cx);
                input.replace("修复", window, cx);
            });
        });
        vcx.run_until_parked();
        vcx.update(|window, cx| {
            window.draw(cx).clear(cx);
            let view = view.read(cx);
            assert_eq!(view.query, "修复");
            let (bounds, _) = view
                .filter
                .as_ref()
                .unwrap()
                .read(cx)
                .cursor_layout()
                .expect("IME caret layout");
            assert!(bounds.origin.x > px(0.));
            assert!(bounds.size.height > px(0.));
        });
    }
}
