use super::*;
use gpui::{PromptButton, PromptLevel};

fn stamp(path: &Path) -> Option<std::time::SystemTime> {
    path.metadata().and_then(|meta| meta.modified()).ok()
}

impl EditorView {
    pub fn open(path: &Path, cx: &mut Context<Self>) -> Self {
        let title = path
            .file_name()
            .unwrap_or_default()
            .to_string_lossy()
            .into_owned();
        let mut buffer = EditorBuffer::new("");
        buffer.set_path(path);
        let mut view = Self::from_buffer(buffer, SyntaxLanguage::detect(path), title, cx);
        view.loading = true;
        view.read_disk(true, cx);
        view
    }

    pub(crate) fn go_to(&mut self, line: usize, column: usize, cx: &mut Context<Self>) {
        if self.loading {
            self.pending_position = Some((line, column));
            return;
        }
        let index = self.buffer.char_for_line_col(line, column);
        let _ = self.buffer.set_cursor(index);
        self.sync_model(cx);
    }

    pub(crate) fn set_directory(&mut self, dir: PathBuf) {
        self.save_directory = Some(dir);
    }

    pub(crate) fn refresh_file(&mut self, cx: &mut Context<Self>) {
        if !self.loading && !self.saving && self.path().is_some() {
            self.read_disk(false, cx);
        }
    }

    fn read_disk(&self, initial: bool, cx: &mut Context<Self>) {
        let Some(path) = self.path().map(Path::to_owned) else {
            return;
        };
        let previous = self.modified;
        cx.spawn(async move |editor, cx| {
            let worker_path = path.clone();
            let (modified, result, wrap) = cx
                .background_executor()
                .spawn(async move {
                    let m = stamp(&worker_path);
                    let read = (initial || m != previous || m.is_none())
                        .then(|| EditorBuffer::open(worker_path));
                    // Unwrapped rows are shaped in full on every edit. Keep pathological
                    // lines bounded by the viewport, without inserting document newlines.
                    let wrap = read
                        .as_ref()
                        .and_then(|r| r.as_ref().ok())
                        .is_some_and(|b| {
                            let mut bytes = 0;
                            for chunk in b.rope().chunks() {
                                for part in chunk.split_inclusive('\n') {
                                    bytes += part.len();
                                    if bytes > 8192 {
                                        return true;
                                    }
                                    if part.ends_with('\n') {
                                        bytes = 0
                                    }
                                }
                            }
                            false
                        });
                    (m, read, wrap)
                })
                .await;
            let Some(result) = result else { return };
            let _ = editor.update(cx, |view, cx| {
                if view.path() != Some(&path) || view.saving || view.modified != previous {
                    return;
                }
                view.loading = false;
                view.modified = modified;
                if view.is_dirty() {
                    view.external_change = true;
                    view.dismiss_completion();
                } else {
                    match result {
                        Ok(buffer) => {
                            view.load_error = None;
                            if view.buffer.reload_if_clean(buffer) {
                                view.wrap_on_load = Some(wrap);
                                if let Some((line, col)) = view.pending_position.take() {
                                    view.go_to(line, col, cx);
                                } else {
                                    view.sync_model(cx);
                                }
                            }
                        }
                        Err(error) => {
                            view.load_error = Some(format!(
                                "{} · {}\n{error}",
                                t!("editor.open_error"),
                                path.display()
                            ));
                        }
                    }
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn compare_disk(&self, window: &mut Window, cx: &mut Context<Self>) {
        let Some(path) = self.path().map(Path::to_owned) else {
            return;
        };
        let rev = self.revision();
        let snapshot = self.buffer.rope().clone();
        let base = self.buffer.baseline_snapshot();
        cx.spawn_in(window, async move |editor, cx| {
            let source = path.clone();
            let result = cx
                .background_executor()
                .spawn(async move {
                    let disk = EditorBuffer::open(source).ok()?;
                    if disk.is_large() {
                        return None;
                    }
                    let disk = disk.text();
                    let (preview, merged) = termior_editor::buffer::compare_document(
                        &base?.to_string(),
                        &snapshot.to_string(),
                        &disk,
                    );
                    Some((preview, merged, disk))
                })
                .await;
            let Some((preview, merged, disk)) = result else {
                let _ = cx.update(|window, cx| {
                    window.prompt(
                        PromptLevel::Warning,
                        &t!("editor.open_error"),
                        None,
                        &[PromptButton::cancel(t!("ws.dialog_cancel"))],
                        cx,
                    )
                });
                return;
            };
            let prompt = cx.update(|window, cx| {
                let mut choices = vec![];
                if merged.is_some() {
                    choices.push(PromptButton::ok(t!("editor.merge")));
                }
                choices.push(PromptButton::cancel(t!("ws.dialog_cancel")));
                let heading = if merged.is_some() {
                    t!("editor.compare_clean")
                } else {
                    t!("editor.compare_overlap")
                };
                window.prompt(PromptLevel::Info, &heading, Some(&preview), &choices, cx)
            });
            if let (Ok(answer), Some(merged)) = (prompt, merged) {
                if matches!(answer.await, Ok(0)) {
                    let _ = editor.update(cx, |v, cx| {
                        if v.revision() == rev
                            && v.path() == Some(path.as_path())
                            && v.external_change
                            && !v.saving
                            && v.buffer.merge_disk(disk, &merged).is_ok()
                        {
                            v.external_change = false;
                            v.sync_model(cx);
                        }
                    });
                }
            }
        })
        .detach();
    }

    pub(crate) fn request_save(
        &mut self,
        mut save_as: bool,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) -> Task<bool> {
        if self.loading || self.load_error.is_some() || self.saving || self.buffer.is_large() {
            return Task::ready(false);
        }
        self.saving = true;
        self.dismiss_completion();
        let original = self.path().map(Path::to_owned);
        let dir = original
            .as_deref()
            .and_then(Path::parent)
            .map(Path::to_owned)
            .or_else(|| self.save_directory.clone())
            .unwrap_or_else(|| PathBuf::from("."));
        let name = self.title.clone();
        cx.spawn_in(window, async move |editor, cx| {
            let saved = loop {
                let path = if save_as || original.is_none() {
                    let Ok(dialog) = cx.update(|_, cx| cx.prompt_for_new_path(&dir, Some(&name)))
                    else {
                        break false;
                    };
                    let Ok(Ok(Some(path))) = dialog.await else {
                        break false;
                    };
                    path
                } else if let Some(path) = &original {
                    path.clone()
                } else {
                    break false;
                };
                let Ok(Some(save)) = editor.update(cx, |view, _| {
                    (view.path() == original.as_deref())
                        .then(|| view.buffer.prepare_save(path.clone()))
                }) else {
                    break false;
                };
                let result = cx
                    .background_executor()
                    .spawn(async move { save.write().map(|()| (save, stamp(&path), path)) })
                    .await;
                match result {
                    Ok((save, modified, path)) => {
                        break editor
                            .update_in(cx, |view, window, cx| {
                                if view.path() != original.as_deref() {
                                    return false;
                                }
                                view.buffer.finish_save(save);
                                view.modified = modified;
                                view.external_change = false;
                                let language = SyntaxLanguage::detect(&path);
                                if language != view.language {
                                    view.language = language;
                                    let focused = view.focus_handle(cx).is_focused(window);
                                    view.state = None;
                                    view.sync_selection = true;
                                    if focused {
                                        window.focus(&view.focus_handle, cx);
                                    }
                                }
                                view.set_path_after_rename(path);
                                cx.notify();
                                !view.is_dirty()
                            })
                            .unwrap_or(false);
                    }
                    Err(error) => {
                        let detail = format!("{name}\n{error}");
                        let Ok(answer) = cx.update(|window, cx| {
                            window.prompt(
                                PromptLevel::Warning,
                                &t!("editor.save_error"),
                                Some(&detail),
                                &[
                                    PromptButton::ok(t!("editor.save_as")),
                                    PromptButton::new(t!("editor.retry")),
                                    PromptButton::cancel(t!("ws.dialog_cancel")),
                                ],
                                cx,
                            )
                        }) else {
                            break false;
                        };
                        match answer.await {
                            Ok(0) => save_as = true,
                            Ok(1) => {}
                            _ => break false,
                        }
                    }
                }
            };
            let _ = editor.update(cx, |view, cx| {
                view.saving = false;
                cx.notify()
            });
            saved
        })
    }
}
