//! One decision per document, even when several panes share its source.
use super::*;

#[derive(Clone, Copy)]
pub(super) enum Close {
    Window,
    Tab(TabId),
    Pane(TabId, PaneId),
    Others(TabId, PaneId),
}

impl Close {
    fn includes(self, id: TabId, pane: PaneId) -> bool {
        match self {
            Self::Window => true,
            Self::Tab(t) => t == id,
            Self::Pane(t, p) => t == id && p == pane,
            Self::Others(t, p) => t == id && p != pane,
        }
    }
}

impl WorkspaceView {
    pub(super) fn documents(&self, cx: &App) -> Vec<(TabId, PaneId, Entity<EditorView>)> {
        self.tabs
            .iter()
            .flat_map(|t| {
                t.panes.iter().filter_map(move |(&pane, content)| {
                    let editor = match content {
                        PaneContent::Editor(e) => e.clone(),
                        PaneContent::Markdown(preview) => preview.read(cx).source(),
                        _ => return None,
                    };
                    Some((t.id, pane, editor))
                })
            })
            .collect()
    }

    pub(super) fn refresh_documents(&self, cx: &mut Context<Self>) {
        let mut seen = std::collections::HashSet::new();
        for (_, _, editor) in self.documents(cx) {
            if seen.insert(editor.entity_id()) {
                editor.update(cx, EditorView::refresh_file);
            }
        }
    }

    pub(super) fn tab_dirty(&self, id: TabId, cx: &App) -> bool {
        self.tabs.iter().find(|t| t.id == id).is_some_and(|tab| {
            tab.panes.values().any(|p| match p {
                PaneContent::Editor(e) => e.read(cx).is_dirty(),
                PaneContent::Markdown(m) => m.read(cx).source().read(cx).is_dirty(),
                _ => false,
            })
        })
    }

    pub(super) fn observe_documents(&mut self, cx: &mut Context<Self>) {
        let docs = self.documents(cx);
        self.editor_observers
            .retain(|id, _| docs.iter().any(|(_, _, e)| e.entity_id() == *id));
        for (tab, pane, editor) in docs {
            self.editor_observers
                .entry(editor.entity_id())
                .or_insert_with(|| {
                    let dir = self
                        .model
                        .tab(tab)
                        .map(|t| t.project_dir.clone())
                        .unwrap_or_else(|| self.model.root.clone());
                    editor.update(cx, |e, _| e.set_directory(dir));
                    let mut dirty = editor.read(cx).is_dirty();
                    let mut path = editor.read(cx).path().map(Path::to_owned);
                    cx.observe(&editor, move |_, e, cx| {
                        let view = e.read(cx);
                        if dirty != view.is_dirty() || path.as_deref() != view.path() {
                            dirty = view.is_dirty();
                            path = view.path().map(Path::to_owned);
                            cx.notify();
                        }
                    })
                });
            if let Some(model) = self
                .model
                .tab_mut(tab)
                .filter(|t| matches!(t.kind, TabKind::Terminal | TabKind::Editor))
            {
                let path = editor.read(cx).path();
                if model.file_panes.get(&pane.0).map(|v| v.as_deref()) != Some(path) {
                    model.file_panes.insert(pane.0, path.map(Path::to_owned));
                }
                if model.kind == TabKind::Terminal
                    && model
                        .layout
                        .panes()
                        .iter()
                        .all(|id| model.file_panes.contains_key(&id.0))
                {
                    model.kind = TabKind::Editor;
                    model.terminal_hidden = false;
                    model.wsl = None;
                }
            }
            if let Some(model) = self.model.tabs.iter_mut().find(|t| {
                t.id == tab
                    && t.layout.focused == pane
                    && matches!(t.kind, TabKind::Editor | TabKind::Markdown)
            }) {
                let e = editor.read(cx);
                if let Some(path) = e
                    .path()
                    .filter(|p| model.resource.as_deref().map(Path::new) != Some(p))
                {
                    model.resource = Some(path.to_string_lossy().into_owned());
                    model.title = if model.kind == TabKind::Markdown {
                        tf!("ws.tab_preview","title"=>e.title()).to_string()
                    } else {
                        e.title().to_owned()
                    };
                }
            }
        }
    }

    fn at_risk(&self, target: Close, cx: &App) -> Vec<Entity<EditorView>> {
        let docs = self.documents(cx);
        let mut result = Vec::new();
        for (tab, pane, e) in &docs {
            if target.includes(*tab, *pane)
                && e.read(cx).is_dirty()
                && !result.contains(e)
                && !docs
                    .iter()
                    .any(|(t, p, other)| other == e && !target.includes(*t, *p))
            {
                result.push(e.clone());
            }
        }
        result
    }

    pub fn close_workspace(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        self.guard_close(Close::Window, window, cx);
    }

    pub(super) fn guard_close(
        &mut self,
        target: Close,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if self.closing {
            return;
        }
        let dirty = self.at_risk(target, cx);
        if dirty.is_empty() {
            self.finish_close(target, window, cx);
            return;
        }
        self.closing = true;
        cx.spawn_in(window, async move |workspace, cx| {
            let mut discarded = HashMap::new();
            let mut cancelled = false;
            for editor in dirty {
                let Ok((revision, answer)) = cx.update(|window, cx| {
                    let view = editor.read(cx);
                    let label = view
                        .path()
                        .map(|p| p.display().to_string())
                        .unwrap_or_else(|| view.title().into());
                    (
                        view.revision(),
                        window.prompt(
                            PromptLevel::Warning,
                            &t!("editor.unsaved"),
                            Some(&label),
                            &[
                                PromptButton::ok(t!("action.save")),
                                PromptButton::new(t!("editor.discard")),
                                PromptButton::cancel(t!("ws.dialog_cancel")),
                            ],
                            cx,
                        ),
                    )
                }) else {
                    return;
                };
                match answer.await {
                    Ok(0) => {
                        let Ok(save) = cx.update(|window, cx| {
                            editor.update(cx, |e, cx| e.request_save(false, window, cx))
                        }) else {
                            return;
                        };
                        if !save.await {
                            cancelled = true;
                            break;
                        }
                    }
                    Ok(1) => {
                        discarded.insert(editor.entity_id(), revision);
                    }
                    _ => {
                        cancelled = true;
                        break;
                    }
                }
            }
            let _ = workspace.update_in(cx, |this, window, cx| {
                this.closing = false;
                // Recheck after asynchronous dialogs. A new edit invalidates a discard.
                if !cancelled
                    && this
                        .at_risk(target, cx)
                        .iter()
                        .all(|e| discarded.get(&e.entity_id()) == Some(&e.read(cx).revision()))
                {
                    this.observe_documents(cx);
                    this.finish_close(target, window, cx);
                }
                cx.notify();
            });
        })
        .detach();
    }

    fn finish_close(&mut self, target: Close, window: &mut Window, cx: &mut Context<Self>) {
        match target {
            Close::Window => window.remove_window(),
            Close::Tab(id) => self.finish_close_tab(id, window, cx),
            Close::Pane(id, pane) | Close::Others(id, pane) => {
                if self
                    .model
                    .active_tab()
                    .is_none_or(|t| t.id != id || t.layout.focused != pane)
                {
                    return;
                }
                if matches!(target, Close::Others(..)) {
                    self.finish_close_others(id, window, cx)
                } else {
                    self.finish_close_active(id, window, cx)
                }
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    #[gpui::test]
    fn terminal_and_right_file_restore_separate_pane_types(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let path = dir.path().join("两种 pane.txt");
        std::fs::write(&path, "text").unwrap();
        let new = |cx: &mut Context<WorkspaceView>| {
            WorkspaceView::from_startup(
                dir.path().to_owned(),
                false,
                (default_settings(), Some(dir.path().to_owned()), None),
                cx,
            )
        };
        let (ws, cx) = cx.add_window_view(|_, cx| {
            crate::updater::init(cx);
            new(cx)
        });
        cx.update(|window, cx| {
            ws.update(cx, |v, cx| {
                assert!(v.quick_start);
                v.model.sidebar_visible = false;
                v.model.composer_visible = false;
                let id = v.model.new_tab(TabKind::Terminal, "shell", false);
                v.tabs.push(AppTab {
                    id,
                    panes: crate::workspace_view::helpers::single_pane(PaneContent::Placeholder(
                        "shell".into(),
                    )),
                });
                v.open_right(path.clone(), window, cx);
                assert_eq!(
                    v.active_editor().unwrap().read(cx).path(),
                    Some(path.as_path())
                );
                assert!(v.active_terminal().is_none());
                let second = cx.new(new);
                let restored = second.read(cx);
                assert!(!restored.quick_start);
                let tab = restored.model.active_tab().unwrap();
                assert_eq!(tab.kind, TabKind::Terminal);
                assert_eq!(tab.layout.panes().len(), 2);
                assert_eq!(tab.file_panes.len(), 1);
                assert!(matches!(
                    restored.tabs[0].panes.get(&PaneId(1)),
                    Some(PaneContent::Placeholder(_))
                ));
                assert_eq!(
                    restored.active_editor().unwrap().read(cx).path(),
                    Some(path.as_path())
                );
            })
        });
    }

    #[gpui::test]
    fn unsaved_last_view_guards_tab_window_and_other_panes(cx: &mut gpui::TestAppContext) {
        let dir = tempfile::tempdir().unwrap();
        let (ws, cx) = cx.add_window_view(|_, cx| {
            crate::updater::init(cx);
            WorkspaceView::from_startup(
                dir.path().to_owned(),
                false,
                (default_settings(), None, None),
                cx,
            )
        });
        let id = cx.update(|window, cx| {
            ws.update(cx, |v, cx| {
                v.create_editor(window, cx);
                v.active_editor()
                    .unwrap()
                    .update(cx, |e, cx| e.insert_for_test("你好", cx));
                let id = v.model.active.unwrap();
                v.close_tab(id, window, cx);
                id
            })
        });
        cx.run_until_parked();
        assert!(cx.pending_prompt().is_some());
        cx.simulate_prompt_answer("Cancel");
        cx.run_until_parked();
        cx.update(|window, cx| {
            ws.update(cx, |v, cx| {
                assert!(v.tab_dirty(id, cx));
                v.close_workspace(window, cx);
            })
        });
        cx.run_until_parked();
        cx.simulate_prompt_answer("Cancel");
        cx.run_until_parked();
        cx.update(|window, cx| {
            ws.update(cx, |v, cx| {
                let editor = v.active_editor().unwrap().clone();
                let new = v.model.split_active(SplitDirection::Right).unwrap();
                let tab = v.tabs.iter_mut().find(|t| t.id == id).unwrap();
                tab.panes.insert(new, PaneContent::Editor(editor));
                assert!(v.at_risk(Close::Others(id, new), cx).is_empty());
                assert_eq!(v.at_risk(Close::Window, cx).len(), 1);
                v.tabs
                    .iter_mut()
                    .find(|t| t.id == id)
                    .unwrap()
                    .panes
                    .insert(new, PaneContent::Editor(cx.new(EditorView::untitled)));
                v.guard_close(Close::Others(id, new), window, cx);
            })
        });
        cx.run_until_parked();
        cx.simulate_prompt_answer("Cancel");
        cx.run_until_parked();
        cx.update(|window, cx| {
            ws.update(cx, |v, cx| {
                assert_eq!(v.active_pane_count(), 2);
                v.close_tab(id, window, cx);
            })
        });
        cx.run_until_parked();
        cx.simulate_prompt_answer("Don't save");
        cx.run_until_parked();
        cx.update(|_, cx| assert!(ws.read(cx).model.tab(id).is_none()));
    }
}
