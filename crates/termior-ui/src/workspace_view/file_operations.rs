use super::*;
use termior_explorer::transfer::{conflicts, Transfer};

#[derive(Default)]
pub(super) struct FileOperations {
    pub selected: std::collections::BTreeSet<PathBuf>,
    clipboard: Option<(String, Vec<PathBuf>, bool)>,
    undo: Option<(PathBuf, Transfer)>,
    busy: bool,
}

impl WorkspaceView {
    pub(super) fn select_more(&mut self, path: PathBuf, range: bool, cx: &mut Context<Self>) {
        let anchor = self.explorer_tree.selected().map(Path::to_owned);
        if range {
            let Some(index) = &self.explorer else { return };
            let selection = {
                let rows = self.visible_explorer_rows().rows();
                let paths = rows
                    .iter()
                    .map(|&row| &index.entries()[row as usize].path)
                    .collect::<Vec<_>>();
                let start = paths
                    .iter()
                    .position(|p| Some(*p) == anchor.as_ref())
                    .unwrap_or(0);
                paths.iter().position(|p| **p == path).map(|end| {
                    paths[start.min(end)..=start.max(end)]
                        .iter()
                        .map(|p| (*p).clone())
                        .collect::<std::collections::BTreeSet<PathBuf>>()
                })
            };
            if let Some(selection) = selection {
                self.files.selected = selection;
            }
        } else {
            if self.files.selected.is_empty() {
                self.files.selected.extend(anchor);
            }
            if !self.files.selected.insert(path.clone()) {
                self.files.selected.remove(&path);
            }
            if self.files.selected.is_empty() {
                self.explorer_tree.clear_selection();
            } else if let Some(p) = self
                .files
                .selected
                .get(&path)
                .or_else(|| self.files.selected.first())
            {
                self.explorer_tree.select(p.clone());
            }
        }
        cx.notify();
    }

    pub(super) fn copy_files(&mut self, cut: bool, cx: &mut Context<Self>) {
        let paths: Vec<_> = if self.files.selected.is_empty() {
            self.explorer_tree
                .selected()
                .map(Path::to_owned)
                .into_iter()
                .collect()
        } else {
            self.files.selected.iter().cloned().collect()
        };
        if paths.is_empty() {
            return;
        }
        // A text representation also works in editors. Only the in-process
        // selection carries move intent, never an arbitrary clipboard string.
        let text = paths
            .iter()
            .map(|p| p.display().to_string())
            .collect::<Vec<_>>()
            .join("\n");
        self.files.clipboard = Some((text.clone(), paths, cut));
        cx.defer(move |cx| cx.write_to_clipboard(gpui::ClipboardItem::new_string(text)));
        cx.notify();
    }

    pub(super) fn paste_files(
        &mut self,
        dir: PathBuf,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.files.busy {
            return;
        }
        let root = self.explorer_tree.root().to_owned();
        let clipboard = self.files.clipboard.clone();
        cx.spawn_in(window, async move |ws, cx| {
            let Ok(item) = cx.update(|_, cx| cx.read_from_clipboard()) else {
                return;
            };
            let external: Vec<_> = item
                .iter()
                .flat_map(|i| i.entries())
                .filter_map(|entry| match entry {
                    gpui::ClipboardEntry::ExternalPaths(paths) => Some(paths.0.clone()),
                    _ => None,
                })
                .flatten()
                .collect();
            let (paths, cut) = if !external.is_empty() {
                (external, false)
            } else if let Some((_, paths, cut)) =
                clipboard.filter(|(s, _, _)| item.and_then(|i| i.text()).as_ref() == Some(s))
            {
                (paths, cut)
            } else {
                let _ = ws.update(cx, |v, cx| {
                    v.command_message = Some(t!("ws.no_paste").to_string());
                    cx.notify()
                });
                return;
            };
            let has_conflicts = cx
                .background_executor()
                .spawn({
                    let paths = paths.clone();
                    let dir = dir.clone();
                    async move { conflicts(&paths, &dir) }
                })
                .await;
            let keep_both = if has_conflicts {
                let Ok(prompt) = cx.update(|window, cx| {
                    window.prompt(
                        PromptLevel::Warning,
                        &t!("ws.dup_files"),
                        Some(&dir.display().to_string()),
                        &[
                            PromptButton::ok(t!("ws.keep_both")),
                            PromptButton::new(t!("ws.skip_existing")),
                            PromptButton::cancel(t!("ws.dialog_cancel")),
                        ],
                        cx,
                    )
                }) else {
                    return;
                };
                match prompt.await {
                    Ok(0) => true,
                    Ok(1) => false,
                    _ => return,
                }
            } else {
                false
            };
            if !ws
                .update(cx, |v, cx| {
                    if v.files.busy || v.explorer_tree.root() != root {
                        return false;
                    }
                    if cut && paths.iter().any(|p| v.has_dirty_editor_under(p, cx)) {
                        v.command_message = Some(t!("ws.save_before_delete").to_string());
                        cx.notify();
                        return false;
                    }
                    v.files.busy = true;
                    true
                })
                .unwrap_or(false)
            {
                return;
            }
            let base = root.clone();
            let result = cx
                .background_executor()
                .spawn(async move { Transfer::run(&base, &paths, &dir, cut, keep_both) })
                .await;
            let _ = ws.update(cx, |v, cx| {
                v.files.busy = false;
                match result {
                    Ok(done) => {
                        for (old, new) in &done.moved {
                            v.retarget_open_editors(old, new, cx);
                        }
                        let changed = done.changes();
                        if !done.is_empty() {
                            v.files.undo = Some((root, done));
                        }
                        if cut {
                            v.files.clipboard = None;
                        }
                        v.files.selected.clear();
                        v.command_message = None;
                        v.refresh_local_paths(changed, cx);
                    }
                    Err(err) => v.command_message = Some(err.to_string()),
                }
                cx.notify();
            });
        })
        .detach();
    }

    pub(super) fn undo_files(&mut self, cx: &mut Context<Self>) {
        if self.files.busy {
            return;
        }
        let Some((root, done)) = self.files.undo.take() else {
            return;
        };
        if root != self.explorer_tree.root() {
            self.files.undo = Some((root, done));
            return;
        }
        self.files.busy = true;
        cx.spawn(async move |ws, cx| {
            let (result, done) = cx
                .background_executor()
                .spawn(async move { (done.undo(&root), done) })
                .await;
            let _ = ws.update(cx, |v, cx| {
                v.files.busy = false;
                if let Err(err) = result {
                    v.command_message = Some(err.to_string());
                } else {
                    for (old, new) in &done.moved {
                        v.retarget_open_editors(new, old, cx);
                    }
                    v.refresh_local_paths(done.changes(), cx);
                }
                cx.notify();
            });
        })
        .detach();
    }
}
