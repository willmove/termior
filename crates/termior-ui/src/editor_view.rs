//! GPUI Kit owns layout, input, IME, search and viewport rendering. The
//! editor core remains authoritative for file state, Vim commands and history.
use gpui::{
    component::{
        input::{
            Editor, EditorState, FoldRange, HighlightStyleResolver, InputEdit, InputEditsEvent,
            InputHighlighter,
        },
        Rope,
    },
    div,
    prelude::*,
    px, App, Context, Entity, FocusHandle, Focusable, HighlightStyle, KeyDownEvent, SharedString,
    Task, Window,
};
use std::{
    cell::RefCell,
    ops::Range,
    path::{Path, PathBuf},
    rc::Rc,
    sync::{
        atomic::{AtomicBool, Ordering},
        Arc,
    },
};
use termior_ai::{InlineCompleter, InlineCompletionContext, InlineCompletionResult};
use termior_editor::{
    builtin_editor_themes, BufferEdit, CompletionController, EditorBuffer, EditorTheme,
    HighlightKind, Motion, SyntaxDocument, SyntaxLanguage, TextPoint, VimCommand, VimEngine,
    VimMode, MAX_COUNT,
};

/// Editor-side debounce: how long after the last keystroke before a completion request fires
/// (FR-EDIT-05「停顿触发」). Continuous typing keeps resetting this timer, cancelling in-flight
/// requests along the way so no stale completion ever renders.
const COMPLETION_DEBOUNCE_MS: u64 = 300;
/// 单次补全请求的超时上限（FR-EDIT-05「请求失败/超时静默降级」）。Provider 卡住时这里主动
/// 中止，避免拖住后续停顿触发的请求（聊天路径的 300s 超时对补全体验太长）。
const COMPLETION_REQUEST_TIMEOUT_MS: u64 = 8_000;

/// Reuse the application's grammar registry and the selected editor theme.
/// No second grammar bundle or full-document copy is needed on each edit.
struct Highlighter {
    language: SyntaxLanguage,
    syntax: Rc<RefCell<Option<SyntaxDocument>>>,
    cancelled: Arc<AtomicBool>,
    theme: Rc<RefCell<EditorTheme>>,
}

impl Drop for Highlighter {
    fn drop(&mut self) {
        self.cancelled.store(true, Ordering::Relaxed);
    }
}

impl Highlighter {
    fn parse(
        &mut self,
        text: &Rope,
        edits: Vec<BufferEdit>,
        folding: bool,
        cx: &mut Context<EditorState>,
    ) {
        self.cancelled.store(true, Ordering::Relaxed);
        if self.language == SyntaxLanguage::PlainText {
            return;
        }
        self.cancelled = Arc::new(AtomicBool::new(false));
        let cancel = self.cancelled.clone();
        let slot = self.syntax.clone();
        // Only reuse a tree when this batch immediately follows its revision.
        // During a burst an intervening cancelled job owns the old tree.
        let prior = slot.borrow_mut().take();
        let language = self.language;
        let text = text.clone();
        cx.spawn(async move |state, cx| {
            cx.background_executor()
                .timer(std::time::Duration::from_millis(60))
                .await;
            let result = cx
                .background_executor()
                .spawn({
                    let cancel = cancel.clone();
                    async move {
                        let stale = || cancel.load(Ordering::Relaxed);
                        if stale() {
                            return None;
                        }
                        let reset = prior.is_none();
                        let mut syntax = prior.unwrap_or_else(|| SyntaxDocument::new(language, ""));
                        syntax.reparse_cancellable(
                            if reset { &[] } else { &edits },
                            |byte| {
                                if byte >= text.len() {
                                    return &[];
                                }
                                let (chunk, start) = text.chunk(byte);
                                &chunk.as_bytes()[byte - start..]
                            },
                            stale,
                        );
                        if stale() {
                            return None;
                        }
                        let folds = if folding {
                            syntax.fold_ranges()
                        } else {
                            vec![]
                        };
                        Some((syntax, folds))
                    }
                })
                .await;
            if let Some((syntax, folds)) = result.filter(|_| !cancel.load(Ordering::Relaxed)) {
                *slot.borrow_mut() = Some(syntax);
                let _ = state.update(cx, |state, cx| {
                    state.apply_highlighter_fold_candidates(
                        folds
                            .into_iter()
                            .map(|(a, b)| FoldRange::new(a, b))
                            .collect(),
                        cx,
                    )
                });
            }
        })
        .detach();
    }
}

fn buffer_edit(edit: InputEdit) -> BufferEdit {
    BufferEdit {
        start_byte: edit.start_byte,
        old_end_byte: edit.old_end_byte,
        new_end_byte: edit.new_end_byte,
        start_position: TextPoint {
            row: edit.start_position.row,
            column: edit.start_position.column,
        },
        old_end_position: TextPoint {
            row: edit.old_end_position.row,
            column: edit.old_end_position.column,
        },
        new_end_position: TextPoint {
            row: edit.new_end_position.row,
            column: edit.new_end_position.column,
        },
    }
}

impl InputHighlighter for Highlighter {
    fn language(&self) -> SharedString {
        self.language.id().into()
    }
    fn update(
        &mut self,
        edit: Option<InputEdit>,
        text: &Rope,
        folding: bool,
        _: &mut Window,
        cx: &mut Context<EditorState>,
    ) {
        self.parse(
            text,
            edit.map(buffer_edit).into_iter().collect(),
            folding,
            cx,
        );
    }
    fn update_batch(
        &mut self,
        edits: &[(InputEdit, Rope)],
        folding: bool,
        _: &mut Window,
        cx: &mut Context<EditorState>,
    ) {
        if let Some((_, text)) = edits.last() {
            let changes: Vec<_> = edits.iter().map(|(edit, _)| buffer_edit(*edit)).collect();
            self.parse(text, changes, folding, cx);
        }
    }
    fn styles(
        &self,
        range: &Range<usize>,
        _: &dyn HighlightStyleResolver,
    ) -> Vec<(Range<usize>, HighlightStyle)> {
        let mut runs = Vec::new();
        let mut offset = range.start;
        let theme = self.theme.borrow();
        let style = |kind| HighlightStyle {
            color: Some(color_for_highlight(&theme, kind).into()),
            ..Default::default()
        };
        for span in self
            .syntax
            .borrow()
            .as_ref()
            .into_iter()
            .flat_map(|s| s.highlight_spans(range.clone()))
        {
            let start = span.byte_range.start.max(offset);
            let end = span.byte_range.end.min(range.end);
            if start >= end {
                continue;
            }
            if start > offset {
                runs.push((offset..start, style(None)));
            }
            runs.push((start..end, style(Some(span.kind))));
            offset = end;
        }
        if offset < range.end {
            runs.push((offset..range.end, style(None)));
        }
        runs
    }
    fn fold_ranges(&self, _: &Rope) -> Vec<FoldRange> {
        // Candidates arrive with the parsed revision.
        Vec::new()
    }
}

mod files;
pub struct EditorView {
    loading: bool,
    pending_position: Option<(usize, usize)>,
    wrap_on_load: Option<bool>,
    load_error: Option<String>,
    saving: bool,
    external_change: bool,
    modified: Option<std::time::SystemTime>,
    save_directory: Option<PathBuf>,
    buffer: EditorBuffer,
    language: SyntaxLanguage,
    state: Option<Entity<EditorState>>,
    mirrored_revision: u64,
    sync_selection: bool,
    find_on_open: bool,
    focus_handle: FocusHandle,
    title: String,
    theme: Rc<RefCell<EditorTheme>>,
    vim_enabled: bool,
    vim: VimEngine,
    visual_anchor: Option<usize>,
    completion: CompletionController,
    /// 已配置好的补全 Provider（来自 Settings → Models 的 completion profile）。
    /// 为 `None` 时（autocomplete 关闭或未配置补全模型）补全不触发。
    completer: Option<Arc<InlineCompleter>>,
    /// 进行中的 debounce + 请求 task；drop 即取消，避免连续输入堆积请求。
    pending_completion: Option<Task<()>>,
}

// Local counters only. No file names, suggestion text or prompt contents.
thread_local! {
    static COMPLETIONS:std::cell::Cell<(u64,u64)>=const {std::cell::Cell::new((0,0))};
}

pub(crate) fn session_completions() -> (u64, u64) {
    COMPLETIONS.get()
}

impl EditorView {
    pub fn untitled(cx: &mut Context<Self>) -> Self {
        Self::from_buffer(
            EditorBuffer::new(""),
            SyntaxLanguage::PlainText,
            t!("editor.untitled").to_string(),
            cx,
        )
    }

    fn from_buffer(
        buffer: EditorBuffer,
        language: SyntaxLanguage,
        title: String,
        cx: &mut Context<Self>,
    ) -> Self {
        termior_ui_kit::init(cx);
        Self {
            loading: false,
            pending_position: None,
            wrap_on_load: None,
            load_error: None,
            saving: false,
            external_change: false,
            modified: None,
            save_directory: None,
            buffer,
            language,
            title,
            state: None,
            mirrored_revision: 0,
            sync_selection: true,
            find_on_open: false,
            focus_handle: cx.focus_handle(),
            theme: Rc::new(RefCell::new(default_editor_theme())),
            vim_enabled: false,
            vim: VimEngine::default(),
            visual_anchor: None,
            completion: CompletionController::new(false),
            completer: None,
            pending_completion: None,
        }
    }

    pub fn set_preferences(
        &mut self,
        theme_id: &str,
        vim_enabled: bool,
        completer: Option<Arc<InlineCompleter>>,
        completion_enabled: bool,
    ) {
        if let Some(theme) = builtin_editor_themes()
            .into_iter()
            .find(|theme| theme.id == theme_id)
        {
            *self.theme.borrow_mut() = theme;
        }
        self.vim_enabled = vim_enabled;
        if !vim_enabled {
            self.vim = VimEngine::default();
            self.visual_anchor = None;
        }
        self.completer = completer;
        self.completion.set_enabled(completion_enabled);
        if !completion_enabled {
            self.pending_completion = None;
        }
    }

    pub fn title(&self) -> &str {
        &self.title
    }

    pub fn path(&self) -> Option<&Path> {
        self.buffer.path()
    }

    /// 光标行列（0-based），供状态栏上下文条显示。
    pub fn cursor_line_col(&self) -> (usize, usize) {
        self.buffer
            .line_col_for_char(self.buffer.cursor().char_index)
            .unwrap_or((0, 0))
    }

    pub fn text(&self) -> String {
        self.buffer.text()
    }

    pub fn revision(&self) -> u64 {
        self.buffer.revision()
    }

    pub fn is_dirty(&self) -> bool {
        self.buffer.is_dirty()
    }

    /// Retarget an already-open editor after an Explorer rename without
    /// discarding its buffer, selection, undo history, or syntax state.
    pub fn set_path_after_rename(&mut self, path: PathBuf) {
        self.title = path
            .file_name()
            .and_then(|name| name.to_str())
            .unwrap_or(&t!("editor.fallback_title"))
            .to_owned();
        self.dismiss_completion();
        self.buffer.set_path(path);
    }

    pub fn selected_text(&self) -> Option<String> {
        self.buffer.selected_text()
    }

    /// 当前显示中的 ghost text（无则为 `None`），供状态栏等外部观察。
    #[allow(dead_code)]
    pub fn ghost_text(&self) -> Option<&str> {
        self.completion.ghost_text()
    }

    pub fn open_search(&mut self, cx: &mut Context<Self>) {
        if let Some(state) = &self.state {
            state.update(cx, |state, cx| state.open_search(false, cx));
        } else {
            self.find_on_open = true;
        }
        cx.notify();
    }

    #[cfg(feature = "visual-smoke")]
    pub(crate) fn benchmark_input(&self, window: &mut Window, cx: &mut App) -> bool {
        let Some(input) = &self.state else {
            return false;
        };
        if self.buffer.rope().len_bytes() < 5 * 1024 * 1024 {
            return false;
        }
        input.update(cx, |s, cx| s.replace("0", window, cx));
        true
    }

    #[cfg(test)]
    pub(crate) fn insert_for_test(&mut self, text: &str, cx: &mut Context<Self>) {
        self.buffer.insert(text).unwrap();
        self.sync_model(cx);
    }

    pub fn undo(&mut self, cx: &mut Context<Self>) {
        if self.buffer.undo() {
            self.sync_model(cx);
        }
    }
    pub fn redo(&mut self, cx: &mut Context<Self>) {
        if self.buffer.redo() {
            self.sync_model(cx);
        }
    }

    fn sync_model(&mut self, cx: &mut Context<Self>) {
        self.dismiss_completion();
        self.buffer.take_pending_edits();
        self.sync_selection = true;
        cx.notify();
    }

    fn handle_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        let Some(state) = self.state.clone() else {
            return;
        };
        let key = event.keystroke.key.as_str();
        let modifiers = event.keystroke.modifiers;
        let primary = if cfg!(target_os = "macos") {
            modifiers.platform
        } else {
            modifiers.control
        };
        if self.loading || self.load_error.is_some() || state.read(cx).is_composing() {
            return;
        }
        if primary && key == "s" {
            if !self.buffer.is_large() {
                self.request_save(modifiers.shift, window, cx).detach();
            }
        } else if self.buffer.is_large() || state.read(cx).search_session().open {
            return;
        } else if primary && key == "z" {
            if modifiers.shift {
                self.redo(cx);
            } else {
                self.undo(cx);
            }
        } else if primary && key == "y" {
            self.redo(cx);
        } else if primary {
            return;
        } else if self.vim_enabled && (self.vim.mode() != VimMode::Insert || key == "escape") {
            let vim_key = if key == "escape" { "esc" } else { key };
            if let Some(command) = self.vim.feed(vim_key) {
                if matches!(&command, VimCommand::Execute(cmd) if matches!(cmd.trim(), "w" | "write" | "wq" | "x"))
                {
                    self.request_save(false, window, cx).detach();
                } else {
                    self.execute_vim(command);
                }
            }
            self.sync_model(cx);
        } else if key == "escape" && self.ghost_text().is_some() {
            self.dismiss_completion();
            cx.notify();
        } else if key == "tab" && self.ghost_text().is_some() {
            self.accept_ghost_text(window, cx);
        } else {
            return;
        }
        cx.stop_propagation();
    }

    /// Accepts the showing ghost suggestion. Returns whether there was one.
    fn accept_ghost_text(&mut self, window: &mut Window, cx: &mut Context<Self>) -> bool {
        let Some(text) = self.completion.accept(self.buffer.revision()) else {
            return false;
        };
        let Some(state) = self.state.clone() else {
            return false;
        };
        state.update(cx, |input, cx| input.replace(text, window, cx));
        let (shown, used) = COMPLETIONS.get();
        COMPLETIONS.set((shown, used + 1));
        true
    }

    /// Kit binds Tab to the editor's indentation, which resolves before
    /// `key_down`. A showing suggestion takes the action in its capture phase,
    /// under the conditions `handle_key_down` edits under.
    fn claim_tab_action(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        let edits = self.state.as_ref().is_some_and(|state| {
            let state = state.read(cx);
            !state.is_composing()
                && !state.search_session().open
                && !(self.vim_enabled && self.vim.mode() != VimMode::Insert)
        });
        if edits
            && !self.loading
            && self.load_error.is_none()
            && !self.buffer.is_large()
            && self.accept_ghost_text(window, cx)
        {
            cx.notify();
            cx.stop_propagation();
        }
    }

    fn sync_cursor(&mut self, state: &EditorState) -> bool {
        if self.sync_selection
            || state.is_composing()
            || self.mirrored_revision != self.buffer.revision()
            || self.buffer.rope().len_bytes() != state.text().len()
        {
            return false;
        }
        let range = state.selected_range();
        let start = self.buffer.rope().byte_to_char(range.start);
        let end = self.buffer.rope().byte_to_char(range.end);
        let before = (self.buffer.cursor(), self.buffer.selection());
        if start == end {
            let _ = self.buffer.set_cursor(start);
        } else if state.is_selection_reversed() {
            let _ = self.buffer.set_selection(end, start);
        } else {
            let _ = self.buffer.set_selection(start, end);
        }
        before != (self.buffer.cursor(), self.buffer.selection())
    }

    fn editor(&mut self, window: &mut Window, cx: &mut Context<Self>) -> Entity<EditorState> {
        let state = self
            .state
            .get_or_insert_with(|| {
                let language = if self.buffer.is_large() || !self.language.has_grammar() {
                    SyntaxLanguage::PlainText
                } else {
                    self.language
                };
                let theme = self.theme.clone();
                let state = cx.new(|cx| {
                    let mut state = EditorState::new(window, cx)
                        .language(language.id())
                        .line_number(true)
                        .soft_wrap(false)
                        .smart_indent(true)
                        .folding(!self.buffer.is_large())
                        .default_value(self.buffer.text());
                    state.set_highlighter_factory(
                        Rc::new(move |_| {
                            Some(Box::new(Highlighter {
                                language,
                                syntax: Rc::default(),
                                cancelled: Arc::default(),
                                theme: theme.clone(),
                            }))
                        }),
                        cx,
                    );
                    state
                });
                cx.subscribe(&state, |this, state, event: &InputEditsEvent, cx| {
                    for (edit, text) in event.edits() {
                        // Kit offsets are UTF-8 bytes. The workspace buffer and Vim
                        // positions are character indices, including non-BMP input.
                        let rope = this.buffer.rope();
                        let start = rope.try_byte_to_char(edit.start_byte);
                        let end = rope.try_byte_to_char(edit.old_end_byte);
                        if let (Ok(start), Ok(end)) = (start, end) {
                            let replacement =
                                text.slice(edit.start_byte..edit.new_end_byte).to_string();
                            if this.buffer.replace(start..end, &replacement).is_ok() {
                                continue;
                            }
                        }
                        let _ = this
                            .buffer
                            .replace(0..this.buffer.len_chars(), &text.to_string());
                    }
                    this.buffer.take_pending_edits();
                    this.mirrored_revision = this.buffer.revision();
                    this.sync_cursor(state.read(cx));
                    this.schedule_completion(cx);
                    cx.notify();
                })
                .detach();
                cx.observe(&state, |this, state, cx| {
                    if this.sync_cursor(state.read(cx)) {
                        this.dismiss_completion();
                        cx.notify();
                    }
                })
                .detach();
                if self.focus_handle.is_focused(window) {
                    let handle = state.focus_handle(cx);
                    window.focus(&handle, cx);
                }
                state
            })
            .clone();
        if let Some(wrap) = self.wrap_on_load.take() {
            state.update(cx, |input, cx| input.set_soft_wrap(wrap, window, cx));
        }
        if self.sync_selection
            || self.mirrored_revision != self.buffer.revision()
            || self.find_on_open
        {
            let selection = self.buffer.selection();
            let head = self.buffer.cursor().char_index;
            let anchor = selection.map_or(head, |s| s.anchor);
            let start = self.buffer.rope().char_to_byte(anchor.min(head));
            let end = self.buffer.rope().char_to_byte(anchor.max(head));
            state.update(cx, |input, cx| {
                if self.mirrored_revision != self.buffer.revision() {
                    input.set_value(self.buffer.text(), window, cx);
                    self.mirrored_revision = self.buffer.revision();
                }
                input.set_selected_range_with_direction(start..end, anchor > head, cx);
                if std::mem::take(&mut self.find_on_open) {
                    input.open_search(false, cx);
                }
            });
            self.sync_selection = false;
        }
        state
    }

    /// Debounce + 发起一次行内补全请求（FR-EDIT-05）。连续输入时旧的 task 被 drop 取消，
    /// 在途请求即便稍后返回也会因 revision 不匹配被 [`CompletionController::receive`] 拒绝。
    fn schedule_completion(&mut self, cx: &mut Context<Self>) {
        // 取消上一轮：ghost text 立即消失，pending 请求即便到达也被拒绝。
        self.completion.cancel();
        let Some(completer) = self.completer.clone() else {
            self.pending_completion = None;
            return;
        };
        // Vim 非 Insert 模式、选区激活、IME 预编辑中均不补全。
        if self.vim_enabled && self.vim.mode() != VimMode::Insert {
            self.pending_completion = None;
            return;
        }
        if self.buffer.selection().is_some()
            || self
                .state
                .as_ref()
                .is_some_and(|s| s.read(cx).is_composing())
        {
            self.pending_completion = None;
            return;
        }
        let revision = self.buffer.revision();
        let path = self.buffer.path().map(Path::to_owned);
        if !self.completion.request(revision) {
            self.pending_completion = None;
            return;
        }
        self.pending_completion = Some(cx.spawn(async move |editor, cx| {
            // Debounce：停顿 COMPLETION_DEBOUNCE_MS 后才真正发起请求。
            cx.background_executor()
                .timer(std::time::Duration::from_millis(COMPLETION_DEBOUNCE_MS))
                .await;
            // Build the prompt after the debounce, and bound the sampled text
            // even when the cursor is deep inside a large file.
            let Ok(Some(context)) = editor.update(cx, |editor, _| {
                let buffer = &editor.buffer;
                if buffer.revision() != revision
                    || buffer.path() != path.as_deref()
                    || buffer.selection().is_some()
                    || editor.external_change
                {
                    return None;
                }
                let (prefix, suffix) = buffer.completion_context();
                Some(InlineCompletionContext {
                    prefix,
                    suffix,
                    language: Some(editor.language.id().to_owned()),
                    path: buffer.path().and_then(Path::to_str).map(str::to_owned),
                })
            }) else {
                return;
            };
            // 超时静默降级：把请求与一个超时 future 赛跑，先就绪者胜出（FR-EDIT-05）。
            if let Some(path) = path {
                let allowed = cx
                    .background_executor()
                    .spawn(async move {
                        let allowed = |p: &Path| {
                            termior_security::check_path(
                                &p.to_string_lossy(),
                                termior_security::Direction::Read,
                            )
                            .is_none()
                        };
                        allowed(&path) && path.canonicalize().is_ok_and(|p| allowed(&p))
                    })
                    .await;
                if !allowed {
                    return;
                }
            }
            let request = completer.complete(&context);
            futures::pin_mut!(request);
            let timeout = cx
                .background_executor()
                .timer(std::time::Duration::from_millis(
                    COMPLETION_REQUEST_TIMEOUT_MS,
                ));
            let result = match futures::future::select(request, timeout).await {
                futures::future::Either::Left((outcome, _)) => outcome,
                // Dropping the pending stream aborts the provider transport.
                futures::future::Either::Right(_) => InlineCompletionResult::Empty,
            };
            let _ = editor.update(cx, |editor, cx| {
                editor.apply_completion_result(revision, result);
                cx.notify();
            });
        }));
    }

    /// 把一次补全结果投递给 [`CompletionController`]；过期/失败/空都静默降级。
    fn apply_completion_result(&mut self, revision: u64, result: InlineCompletionResult) {
        match result {
            InlineCompletionResult::Completed(text) => {
                if self.completion.receive(revision, text) && self.ghost_text().is_some() {
                    let (shown, used) = COMPLETIONS.get();
                    COMPLETIONS.set((shown + 1, used));
                }
            }
            // 空与错误都不打扰输入：前者保留 Idle，后者归一为 Idle（不显示错误）。
            InlineCompletionResult::Empty | InlineCompletionResult::Error(_) => {
                self.completion.receive(revision, "");
            }
        }
    }

    fn dismiss_completion(&mut self) {
        self.completion.dismiss();
        self.pending_completion = None;
    }

    fn execute_vim(&mut self, command: VimCommand) {
        let cursor = self.buffer.cursor().char_index;
        match command {
            VimCommand::Move { motion, count } => {
                let target = self.motion_target(motion, count);
                if matches!(
                    self.vim.mode(),
                    VimMode::Visual | VimMode::VisualLine | VimMode::VisualBlock
                ) {
                    let anchor = *self.visual_anchor.get_or_insert(cursor);
                    let _ = self.buffer.set_selection(anchor, target);
                } else {
                    let _ = self.buffer.set_cursor(target);
                }
            }
            VimCommand::DeleteMotion { motion, count } => {
                let target = self.motion_target(motion, count);
                let range = cursor.min(target)
                    ..cursor
                        .max(target)
                        .max(cursor + usize::from(target == cursor));
                let text: String = self
                    .buffer
                    .text()
                    .chars()
                    .skip(range.start)
                    .take(range.len())
                    .collect();
                self.vim.set_register('"', text);
                let _ = self.buffer.delete(range);
            }
            VimCommand::ChangeMotion { motion, count } => {
                let target = self.motion_target(motion, count);
                let range = cursor.min(target)
                    ..cursor
                        .max(target)
                        .max(cursor + usize::from(target == cursor));
                let text: String = self
                    .buffer
                    .text()
                    .chars()
                    .skip(range.start)
                    .take(range.len())
                    .collect();
                self.vim.set_register('"', text);
                let _ = self.buffer.delete(range);
                let _ = self.vim.feed("i");
            }
            VimCommand::YankMotion { motion, count } => {
                let target = self.motion_target(motion, count);
                let range = cursor.min(target)..cursor.max(target);
                let text: String = self
                    .buffer
                    .text()
                    .chars()
                    .skip(range.start)
                    .take(range.len())
                    .collect();
                self.vim.set_register('"', text);
            }
            VimCommand::PasteAfter { count } => {
                if let Some(text) = self.vim.register('"').map(str::to_owned) {
                    // count 已由 VimEngine 封顶；这里再按次数与字节预算各夹一次，
                    // 避免"大寄存器 × 大 count"把整篇文档撑爆。
                    let repeats = count
                        .min(MAX_COUNT)
                        .min(Self::MAX_PASTE_BYTES / text.len().max(1))
                        .max(1);
                    for _ in 0..repeats {
                        let _ = self.buffer.insert(&text);
                    }
                }
            }
            VimCommand::Undo => {
                self.buffer.undo();
            }
            VimCommand::Redo => {
                self.buffer.redo();
            }
            VimCommand::EnterMode(mode) => {
                if matches!(
                    mode,
                    VimMode::Visual | VimMode::VisualLine | VimMode::VisualBlock
                ) {
                    self.visual_anchor = Some(cursor);
                } else if mode == VimMode::Normal {
                    self.visual_anchor = None;
                    self.buffer.clear_selection();
                }
            }
            VimCommand::SetMark(name) => self.vim.set_mark_position(name, cursor),
            VimCommand::JumpMark(name) => {
                if let Some(position) = self.vim.mark_position(name) {
                    let _ = self
                        .buffer
                        .set_cursor(position.min(self.buffer.len_chars()));
                }
            }
            VimCommand::Execute(_) => {}
            VimCommand::Cancel => {
                self.visual_anchor = None;
                self.buffer.clear_selection();
            }
        }
    }

    /// 单次粘贴的字节预算：即使 count 与寄存器都很大，插入总量也必须有界。
    const MAX_PASTE_BYTES: usize = 16 * 1024 * 1024;

    fn motion_target(&self, motion: Motion, count: usize) -> usize {
        let cursor = self.buffer.cursor().char_index;
        let text = self.buffer.text();
        match motion {
            Motion::Left => cursor.saturating_sub(count),
            Motion::Right => (cursor + count).min(self.buffer.len_chars()),
            Motion::Up | Motion::Down => {
                let (line, column) = self.buffer.line_col_for_char(cursor).unwrap_or((0, 0));
                let line = if motion == Motion::Up {
                    line.saturating_sub(count)
                } else {
                    (line + count).min(self.buffer.len_lines().saturating_sub(1))
                };
                self.buffer.char_for_line_col(line, column)
            }
            Motion::LineStart => self
                .buffer
                .line_col_for_char(cursor)
                .map(|(line, _)| self.buffer.char_for_line_col(line, 0))
                .unwrap_or(cursor),
            Motion::LineEnd => self
                .buffer
                .line_col_for_char(cursor)
                .map(|(line, _)| self.buffer.char_for_line_col(line, usize::MAX))
                .unwrap_or(cursor),
            Motion::DocumentStart => 0,
            Motion::DocumentEnd => self.buffer.len_chars(),
            Motion::WordForward | Motion::WordEnd => {
                // 单趟扫描：count 只决定"最多跨越几个词"，不再每轮把剩余全文复制成
                // `Vec<char>`（修复前 count=10_000_000 在 12 字符文档上要跑上千万次）。
                let start = cursor;
                let mut position = cursor;
                if count > 0 {
                    let mut seen_word = false;
                    let mut steps = 0usize;
                    for (offset, character) in text.chars().skip(start).enumerate().skip(1) {
                        if character.is_alphanumeric() || character == '_' {
                            seen_word = true;
                        } else if seen_word {
                            position = start + offset;
                            steps += 1;
                            if steps >= count {
                                break;
                            }
                            // 与原实现一致：每跨过一个词就重新开始累计"已见到词字符"。
                            seen_word = false;
                        }
                    }
                }
                position.min(self.buffer.len_chars())
            }
            Motion::WordBackward => {
                let prefix: Vec<char> = text.chars().take(cursor).collect();
                prefix
                    .iter()
                    .rposition(|character| !character.is_alphanumeric() && *character != '_')
                    .map(|position| position + 1)
                    .unwrap_or(0)
            }
        }
    }
}

impl Focusable for EditorView {
    fn focus_handle(&self, cx: &App) -> FocusHandle {
        self.state
            .as_ref()
            .map(|s| s.focus_handle(cx))
            .unwrap_or_else(|| self.focus_handle.clone())
    }
}

impl gpui::Render for EditorView {
    fn render(&mut self, window: &mut Window, cx: &mut Context<Self>) -> impl IntoElement {
        let p = crate::ui::palette(cx);
        if self.loading || self.load_error.is_some() {
            return div()
                .size_full()
                .p_4()
                .bg(crate::ui::color(p.background))
                .text_color(crate::ui::color(p.foreground))
                .child(
                    self.load_error
                        .clone()
                        .unwrap_or_else(|| t!("editor.loading").to_string()),
                )
                .into_any_element();
        }
        let state = self.editor(window, cx);
        let theme = self.theme.borrow();
        let ghost = self.ghost_text().and_then(|text| {
            let (caret, _) = state.read(cx).cursor_layout()?;
            Some(
                gpui::anchored().position(caret.origin).child(
                    div()
                        .font_family(crate::monospace_font::default_family())
                        .text_sm()
                        .text_color(parse_hex(&theme.comment))
                        .child(SharedString::from(text.to_owned())),
                ),
            )
        });
        let vim_status = self.vim_enabled.then(|| {
            let command = if self.vim.mode() == VimMode::CommandLine {
                format!(":{}", self.vim.command_line())
            } else {
                format!("-- {:?} --", self.vim.mode())
            };
            div()
                .absolute()
                .bottom(px(4.0))
                .right(px(8.0))
                .px_2()
                .py_1()
                .rounded_md()
                .bg(crate::ui::alpha(p.overlay, 0.9))
                .border_1()
                .border_color(crate::ui::border(&p))
                .text_xs()
                .text_color(crate::ui::color(p.foreground))
                .child(SharedString::from(command))
        });

        div()
            .relative()
            .size_full()
            .overflow_hidden()
            .track_focus(&self.focus_handle)
            .capture_key_down(cx.listener(Self::handle_key_down))
            // Kit binds Tab to the editor's indentation, and actions resolve
            // before `key_down`. Let a ghost suggestion claim it first.
            .capture_action(cx.listener(
                |this, _: &gpui::component::input::IndentInline, window, cx| {
                    this.claim_tab_action(window, cx)
                },
            ))
            .bg(parse_hex(&theme.background))
            .text_color(parse_hex(&theme.foreground))
            .flex()
            .flex_col()
            .when(self.external_change || self.buffer.is_large(), |el| {
                el.child(
                    gpui::component::h_flex()
                        .px_3()
                        .py_1()
                        .gap_2()
                        .bg(crate::ui::color(p.overlay))
                        .text_color(crate::ui::color(p.foreground))
                        .text_sm()
                        .child(if self.buffer.is_large() {
                            t!("editor.large")
                        } else {
                            t!("editor.changed")
                        })
                        .when(!self.buffer.is_large(), |bar| {
                            bar.child(
                                crate::ui::button(
                                    "compare-disk",
                                    t!("editor.compare"),
                                    crate::ui::ButtonKind::Subtle,
                                    &p,
                                )
                                .on_click(
                                    cx.listener(|v, _, window, cx| v.compare_disk(window, cx)),
                                ),
                            )
                            .child(
                                crate::ui::button(
                                    "save-copy",
                                    t!("editor.save_as"),
                                    crate::ui::ButtonKind::Ghost,
                                    &p,
                                )
                                .on_click(cx.listener(
                                    |view, _, window, cx| {
                                        view.request_save(true, window, cx).detach()
                                    },
                                )),
                            )
                        }),
                )
            })
            .child(
                div().flex_1().min_h_0().child(
                    Editor::new(&state)
                        .appearance(false)
                        .bordered(false)
                        .readonly(
                            self.buffer.is_large()
                                || (self.vim_enabled && self.vim.mode() != VimMode::Insert),
                        )
                        .font_family(crate::monospace_font::default_family())
                        .text_sm()
                        .bg(parse_hex(&theme.background))
                        .text_color(parse_hex(&theme.foreground))
                        .size_full(),
                ),
            )
            .children(ghost)
            .children(vim_status)
            .into_any_element()
    }
}

pub(crate) const DEFAULT_EDITOR_THEME_ID: &str = "nord";

fn default_editor_theme() -> EditorTheme {
    builtin_editor_themes()
        .into_iter()
        .find(|theme| theme.id == DEFAULT_EDITOR_THEME_ID)
        .unwrap_or_else(|| {
            // 内置目录应包含 nord。目录缺失时仍用同一套颜色，避免编辑器无法构造。
            log::warn!("bundled editor themes are missing nord; using the built-in fallback");
            EditorTheme {
                id: DEFAULT_EDITOR_THEME_ID.into(),
                name: "Nord".into(),
                background: "#2e3440".into(),
                foreground: "#d8dee9".into(),
                comment: "#616e88".into(),
                keyword: "#81a1c1".into(),
                string: "#a3be8c".into(),
                number: "#b48ead".into(),
                function: "#88c0d0".into(),
                type_name: "#ebcb8b".into(),
                selection: "#434c5e".into(),
                cursor: "#88c0d0".into(),
            }
        })
}

fn color_for_highlight(theme: &EditorTheme, kind: Option<HighlightKind>) -> gpui::Rgba {
    parse_hex(match kind {
        Some(HighlightKind::Comment) => &theme.comment,
        Some(HighlightKind::String) => &theme.string,
        Some(HighlightKind::Number) => &theme.number,
        Some(HighlightKind::Keyword) => &theme.keyword,
        Some(HighlightKind::Function) => &theme.function,
        Some(HighlightKind::Type) => &theme.type_name,
        _ => &theme.foreground,
    })
}

fn parse_hex(value: &str) -> gpui::Rgba {
    let value = value.trim_start_matches('#');
    u32::from_str_radix(value, 16)
        .ok()
        .map(|rgb| gpui::rgba((rgb << 8) | 0xff))
        .unwrap_or_else(|| gpui::rgba(0xffffffff))
}

#[cfg(test)]
mod tests {
    use super::*;

    /// 回归：count 有上限，且 WordForward/WordEnd 是单趟扫描。
    /// 修复前 `motion_target` 按 count 循环、每轮把剩余全文复制成 `Vec<char>`，
    /// 在 12 个字符的文档上 count=10_000_000 就要跑上千万次分配（实测 2.33 s）。
    #[gpui::test]
    fn vim_count_is_capped_and_word_motion_is_single_pass(cx: &mut gpui::TestAppContext) {
        let buffer = EditorBuffer::new("hello world\n");
        let (editor, _vcx) = cx.add_window_view(|_, cx| {
            EditorView::from_buffer(buffer, SyntaxLanguage::Rust, "demo.rs".into(), cx)
        });
        let mut targets = Vec::new();
        for count in [1_000_000usize, 10_000_000usize] {
            let started = std::time::Instant::now();
            let target =
                editor.update(cx, |view, _| view.motion_target(Motion::WordForward, count));
            let elapsed = started.elapsed();
            println!("count={count} -> target={target}，耗时 {elapsed:?}");
            assert!(
                elapsed < std::time::Duration::from_secs(1),
                "count={count} 必须有界，实测 {elapsed:?}"
            );
            targets.push(target);
        }
        assert_eq!(targets[0], targets[1], "超出文末后结果必须稳定");
        assert!(targets[0] <= 12, "target 不得越过文末，实测 {}", targets[0]);
    }

    /// 回归：粘贴的重复次数必须有界（count 封顶 + 字节预算），
    /// 否则"大寄存器 × 大 count"会把整篇文档撑爆。
    #[gpui::test]
    fn paste_repeat_count_is_bounded(cx: &mut gpui::TestAppContext) {
        let buffer = EditorBuffer::new("");
        let (editor, _vcx) = cx.add_window_view(|_, cx| {
            EditorView::from_buffer(buffer, SyntaxLanguage::Rust, "demo.rs".into(), cx)
        });
        editor.update(cx, |view, _| {
            view.vim.set_register('"', "ab");
            let started = std::time::Instant::now();
            view.execute_vim(VimCommand::PasteAfter { count: usize::MAX });
            let elapsed = started.elapsed();
            let len = view.buffer.len_chars();
            println!("count=usize::MAX 粘贴后长度 {len}，耗时 {elapsed:?}");
            assert!(
                elapsed < std::time::Duration::from_secs(5),
                "粘贴必须有界，实测 {elapsed:?}"
            );
            assert!(
                len <= EditorView::MAX_PASTE_BYTES,
                "粘贴字节必须受预算约束，实测 {len}"
            );
        });
    }

    #[gpui::test]
    fn large_rust_edits_render_before_parser_debounce(cx: &mut gpui::TestAppContext) {
        let line = "pub fn value() -> usize { 123456789 } // payload\n";
        let source = line.repeat(5 * 1024 * 1024 / line.len() + 1);
        let buffer = EditorBuffer::new(&source);
        let (editor, vcx) = cx.add_window_view(|_, cx| {
            EditorView::from_buffer(buffer, SyntaxLanguage::Rust, "demo.rs".into(), cx)
        });
        vcx.update(|window, cx| window.draw(cx).clear(cx));
        let mut elapsed = vec![];
        for _ in 0..32 {
            vcx.update(|window, cx| {
                let state = editor.read(cx).state.clone().unwrap();
                let start = std::time::Instant::now();
                state.update(cx, |s, cx| s.replace("0", window, cx));
                window.draw(cx).clear(cx);
                elapsed.push(start.elapsed());
            });
        }
        elapsed.sort_unstable();
        println!(
            "Kit 5 MiB simulated edit through draw p95 {:?}",
            elapsed[30]
        );
        vcx.update(|_, cx| {
            assert_eq!(
                editor.read(cx).buffer.rope().slice(..32).to_string(),
                "0".repeat(32)
            );
            assert_eq!(editor.read(cx).revision(), 32);
        });
    }

    /// Kit binds Tab to the editor's own indentation, which resolves before
    /// `key_down`, so accepting a ghost suggestion needs the key first.
    #[gpui::test]
    fn tab_accepts_ghost_text_through_kit_root(cx: &mut gpui::TestAppContext) {
        let (editor, _, cx) = crate::test_kit::in_kit_root(cx, |_, cx| {
            EditorView::from_buffer(
                EditorBuffer::new("fn main() {\n    \n}\n"),
                SyntaxLanguage::Rust,
                "ghost.rs".into(),
                cx,
            )
        });
        cx.update(|window, cx| {
            window.draw(cx).clear(cx);
            let state = editor.read(cx).state.clone().unwrap();
            state.update(cx, |input, cx| {
                input.focus(window, cx);
                input.set_selected_range(13..13, cx);
            });
        });
        // A suggestion arrives once the edit's events have settled.
        cx.run_until_parked();
        editor.update(cx, |view, _| {
            view.completion.set_enabled(true);
            assert!(view.completion.request(view.buffer.revision()));
            assert!(view
                .completion
                .receive(view.buffer.revision(), "println!(\"hi\");"));
            assert!(view.ghost_text().is_some());
        });
        cx.simulate_keystrokes("tab");
        cx.update(|_, cx| {
            let view = editor.read(cx);
            assert!(
                view.text().contains("println!(\"hi\");"),
                "Tab must accept the suggestion, got {:?}",
                view.text()
            );
            assert!(view.ghost_text().is_none());
        });
    }

    #[gpui::test]
    fn save_untitled_uses_picker_and_preserves_mixed_text(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("中文.rs");
        let (editor, vcx) = cx.add_window_view(|_, cx| EditorView::untitled(cx));
        vcx.update(|window, cx| {
            editor.update(cx, |e, cx| {
                e.insert_for_test("中\t文e\u{301}😀", cx);
                e.request_save(false, window, cx).detach();
            });
        });
        vcx.run_until_parked();
        vcx.simulate_new_path_selection(|_| Some(path.clone()));
        vcx.run_until_parked();
        assert_eq!(std::fs::read_to_string(&path).unwrap(), "中\t文e\u{301}😀");
        vcx.update(|_, cx| {
            let e = editor.read(cx);
            assert_eq!(e.path(), Some(path.as_path()));
            assert!(!e.is_dirty());
            assert_eq!(e.language, SyntaxLanguage::Rust);
        });
    }

    #[gpui::test]
    fn edits_selection_and_undo_keep_kit_and_workspace_in_sync(cx: &mut gpui::TestAppContext) {
        let (editor, vcx) = cx.add_window_view(|_, cx| {
            EditorView::from_buffer(
                EditorBuffer::new("// Termior\n// test\n"),
                SyntaxLanguage::Rust,
                "test".into(),
                cx,
            )
        });
        vcx.update(|window, cx| {
            window.draw(cx).clear(cx);
            let state = editor.read(cx).state.clone().unwrap();
            state.update(cx, |s, cx| {
                s.focus(window, cx);
                s.set_selected_range(0..2, cx);
                s.replace("你好😀", window, cx);
            });
        });
        vcx.run_until_parked();
        vcx.update(|window, cx| {
            window.draw(cx).clear(cx);
            let view = editor.read(cx);
            assert!(view.text().starts_with("你好😀 Termior"));
            assert_eq!(view.cursor_line_col(), (0, 3));
            assert!(view.is_dirty());
            editor.update(cx, EditorView::undo);
            window.draw(cx).clear(cx);
            let view = editor.read(cx);
            assert!(view.text().starts_with("// Termior"));
            assert_eq!(
                view.state.as_ref().unwrap().read(cx).value().as_ref(),
                view.text()
            );
        });
    }

    #[gpui::test]
    fn dragging_mixed_text_uses_the_painted_caret_positions(cx: &mut gpui::TestAppContext) {
        let source = "left 你好World 右侧";
        let (editor, vcx) = cx.add_window_view(|_, cx| {
            EditorView::from_buffer(
                EditorBuffer::new(source),
                SyntaxLanguage::Rust,
                "drag.rs".into(),
                cx,
            )
        });
        let (start, end, state) = vcx.update(|window, cx| {
            window.draw(cx).clear(cx);
            let state = editor.read(cx).state.clone().unwrap();
            state.update(cx, |s, cx| s.focus(window, cx));
            let mut caret = |byte| {
                state.update(cx, |s, cx| s.set_selected_range(byte..byte, cx));
                window.draw(cx).clear(cx);
                state.read(cx).cursor_layout().unwrap().0.center()
            };
            let start = caret("left ".len());
            let end = caret("left 你好World".len());
            assert!(end.x > start.x);
            (start, end, state)
        });
        vcx.simulate_mouse_down(start, gpui::MouseButton::Left, gpui::Modifiers::none());
        vcx.simulate_mouse_move(end, gpui::MouseButton::Left, gpui::Modifiers::none());
        vcx.simulate_mouse_up(end, gpui::MouseButton::Left, gpui::Modifiers::none());
        vcx.run_until_parked();
        vcx.update(|window, cx| {
            window.draw(cx).clear(cx);
            assert_eq!(
                editor.read(cx).selected_text().as_deref(),
                Some("你好World")
            );
            state.update(cx, |s, cx| s.replace("hello世界", window, cx));
        });
        vcx.run_until_parked();
        vcx.update(|_, cx| assert_eq!(editor.read(cx).text(), "left hello世界 右侧"));
    }

    #[gpui::test]
    fn edits_crlf_without_shifting_the_next_line_or_losing_undo(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("sample.rs");
        let original = "abc\r\n中文\r\n";
        std::fs::write(&path, original).unwrap();
        let (editor, vcx) = cx.add_window_view(|_, cx| EditorView::open(&path, cx));
        vcx.run_until_parked();
        vcx.update(|window, cx| {
            window.draw(cx).clear(cx);
            let state = editor.read(cx).state.clone().unwrap();
            state.update(cx, |input, cx| {
                input.focus(window, cx);
                let start = input.value().find('中').unwrap();
                input.set_selected_range(start..start + 3, cx);
                input.replace("😀", window, cx);
            });
        });
        vcx.run_until_parked();
        vcx.update(|_, cx| {
            editor.update(cx, |view, cx| {
                assert_eq!(view.text(), "abc\r\n😀文\r\n");
                view.buffer.save().unwrap();
                assert_eq!(std::fs::read_to_string(&path).unwrap(), view.text());
                view.undo(cx);
                assert_eq!(view.text(), original);
            });
        });
    }

    #[gpui::test]
    fn ime_anchor_tracks_editor_cursor_line(cx: &mut gpui::TestAppContext) {
        let (editor, vcx) = cx.add_window_view(|_, cx| {
            EditorView::from_buffer(
                EditorBuffer::new("// Termior\n// test\n"),
                SyntaxLanguage::Rust,
                "test".into(),
                cx,
            )
        });
        vcx.update(|window, cx| {
            window.draw(cx).clear(cx);
            let state = editor.read(cx).state.clone().unwrap();
            state.update(cx, |s, cx| s.focus(window, cx));
            window.draw(cx).clear(cx);
            let top = state.read(cx).cursor_layout().unwrap().0.top();
            let start = editor.read(cx).buffer.text_for_lines(1..2).start_byte;
            state.update(cx, |s, cx| s.set_selected_range(start..start, cx));
            window.draw(cx).clear(cx);
            let below = state.read(cx).cursor_layout().unwrap().0.top();
            assert!(below > top, "top={top:?} below={below:?}");
        });
    }
}
