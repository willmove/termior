use super::*;
use gpui::{test::TestWindowExt, Modifiers, TestAppContext, VisualTestContext};

// Kit's click redraws between press and release, unlike simulate_click.
fn click_across_frames(cx: &mut VisualTestContext, id: &'static str) {
    cx.update(|window, cx| window.click(id, cx));
}

fn press_and_redraw(cx: &mut VisualTestContext, key: &str) {
    cx.update(|window, cx| window.press(key, cx));
    cx.run_until_parked();
    // Focus changes queued by an input subscription take effect on the next frame.
    cx.update(|window, cx| window.render_frame(cx));
    cx.run_until_parked();
}

#[gpui::test]
fn theme_clicks_preview_and_save_across_frames(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let (view, cx) = cx.add_window_view(|_, cx| {
        let mut view = SettingsView::new(
            Settings::default(),
            None,
            Some(dir.path().to_owned()),
            None,
            None,
            cx,
        );
        view.page = SettingsPage::Themes;
        view.settings.appearance = Appearance::Dark;
        view
    });
    cx.simulate_resize(gpui::size(px(880.), px(900.)));
    click_across_frames(cx, "app-theme-select");
    click_across_frames(cx, "app-theme-option-default-light");
    cx.update(|_, cx| {
        let view = view.read(cx);
        assert_eq!(view.select_menu, None);
        assert_eq!(view.settings.appearance, Appearance::Light);
        assert_eq!(view.settings.theme_id, "default-light");
        assert_eq!(
            crate::ui::palette(cx),
            *termior_theme::default_light_theme().palette()
        );
    });
    for id in [
        "appearance-select",
        "appearance-option-FollowSystem",
        "light-theme-select",
        "pair-theme-option-Light-nord-light",
        "dark-theme-select",
        "pair-theme-option-Dark-tide",
        "editor-theme-select",
        "editor-theme-option-github-light",
    ] {
        click_across_frames(cx, id);
    }
    cx.run_until_parked();
    cx.executor().advance_clock(SETTINGS_SAVE_DEBOUNCE);
    cx.run_until_parked();
    let saved: Settings =
        serde_json::from_slice(&std::fs::read(dir.path().join("Termior-settings.json")).unwrap())
            .unwrap();
    assert_eq!(saved.appearance, Appearance::FollowSystem);
    assert_eq!(saved.light_theme_id, "nord-light");
    assert_eq!(saved.dark_theme_id, "tide");
    assert_eq!(saved.editor_theme_id, "github-light");
}

#[gpui::test]
fn manual_shell_shows_the_path_even_after_selecting_a_known_shell(cx: &mut TestAppContext) {
    let (view, cx) = cx.add_window_view(|_, cx| {
        SettingsView::new(Settings::default(), None, None, None, None, cx)
    });
    cx.run_until_parked();
    view.update(cx, |view, cx| {
        view.discovered_shells = vec![DiscoveredShell::Native {
            program: "pwsh.exe".into(),
        }];
        view.set_page(SettingsPage::Terminal, cx);
    });
    for id in [
        "shell-select",
        "shell-option-0",
        "shell-select",
        "shell-option-manual",
    ] {
        click_across_frames(cx, id);
    }
    cx.update(|window, cx| {
        window.render_frame(cx);
        assert!(window.try_find("edit-ShellPath").is_some());
        assert_eq!(view.read(cx).value_for(EditField::ShellPath), "pwsh.exe");
    });
}

#[gpui::test]
fn provider_selector_toggles_dismisses_and_switches(cx: &mut TestAppContext) {
    let (view, cx) = cx.add_window_view(|_, cx| {
        let mut view = SettingsView::new(Settings::default(), None, None, None, None, cx);
        view.page = SettingsPage::Models;
        view
    });
    click_across_frames(cx, "provider-select");
    click_across_frames(cx, "provider-select");
    cx.update(|_, cx| assert_eq!(view.read(cx).select_menu, None));
    click_across_frames(cx, "provider-select");
    cx.simulate_click(gpui::point(px(180.), px(8.)), Modifiers::default());
    cx.update(|_, cx| assert_eq!(view.read(cx).select_menu, None));
    click_across_frames(cx, "provider-select");
    click_across_frames(cx, "provider-option-openai");
    cx.update(|_, cx| assert_eq!(view.read(cx).profile().unwrap().id, "openai"));
}

#[test]
fn invalid_background_drafts_do_not_block_other_preferences() {
    let mut cx = TestAppContext::single();
    let view = cx.new(|cx| SettingsView::new(Settings::default(), None, None, None, None, cx));
    view.update(&mut cx, |view, _| {
        let original = view.settings.background.clone();
        for (field, value) in [
            (EditField::BackgroundOpacity, "2"),
            (EditField::BackgroundBlur, "-1"),
            (EditField::BackgroundBlur, "NaN"),
        ] {
            view.edit_field = Some(field);
            view.draft = value.to_owned();
            view.commit_edit();
            assert_eq!(view.settings.background, original);
            assert!(!view.status.is_empty());
            assert!(!view.settings_dirty);
        }
        view.edit_field = Some(EditField::FontSize);
        view.draft = "18".into();
        view.commit_edit();
        assert_eq!(view.settings.terminal.font_size, 18);
        assert!(view.settings.validate().is_ok());
    });
}

#[gpui::test]
fn enter_adds_one_model_but_keeps_multiline_instructions_focused(cx: &mut TestAppContext) {
    let view = cx.new(|cx| {
        let mut view = SettingsView::new(Settings::default(), None, None, None, None, cx);
        view.page = SettingsPage::Models;
        view
    });
    let (_, cx) = cx.add_window_view(|window, cx| {
        window.focus(&view.focus_handle(cx), cx);
        gpui::base::Root::new(view.clone(), window, cx)
    });
    // The test backend requires an activation event to deliver focus/blur.
    cx.deactivate_window();
    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();
    cx.simulate_resize(gpui::size(px(880.), px(1400.)));
    cx.update(|window, cx| {
        window.render_frame(cx);
        let input = view.read(cx).inputs[&EditField::AddModel]
            .as_input()
            .unwrap()
            .clone();
        input.update(cx, |input, cx| {
            input.focus(window, cx);
            input.replace("extra", window, cx);
        });
    });
    cx.run_until_parked();
    cx.update(|window, cx| window.render_frame(cx));
    press_and_redraw(cx, "enter");
    view.update(cx, |view, cx| {
        assert_eq!(view.edit_field, None);
        assert_eq!(
            view.status,
            tf!("settings.status.model_added", "model" => "extra").as_ref()
        );
        view.set_page(SettingsPage::General, cx);
    });
    let textarea = cx.update(|window, cx| {
        window.render_frame(cx);
        let input = view.read(cx).inputs[&EditField::Instructions]
            .as_textarea()
            .unwrap()
            .clone();
        input.update(cx, |input, cx| {
            input.focus(window, cx);
            input.replace("first", window, cx);
        });
        input
    });
    cx.run_until_parked();
    press_and_redraw(cx, "enter");
    cx.update(|window, cx| {
        assert!(textarea.focus_handle(cx).is_focused(window));
        textarea.update(cx, |input, cx| input.replace("second", window, cx));
    });
    cx.run_until_parked();
    press_and_redraw(cx, "tab");
    cx.update(|_, cx| {
        assert_eq!(view.read(cx).settings.custom_instructions, "first\nsecond");
    });
}

/// Kit's Root binds Tab to focus traversal and resolves it before `key_down`,
/// so a Tab pressed while recording a shortcut would move focus instead of
/// being answered like any other unmodified key.
#[gpui::test]
fn tab_while_recording_a_shortcut_keeps_focus(cx: &mut TestAppContext) {
    let (view, other, cx) = crate::test_kit::in_kit_root(cx, |_, cx| {
        SettingsView::new(Settings::default(), None, None, None, None, cx)
    });
    // The test backend requires an activation event to deliver focus/blur.
    cx.deactivate_window();
    cx.update(|window, _| window.activate_window());
    cx.run_until_parked();
    cx.update(|window, cx| {
        window.render_frame(cx);
        view.update(cx, |view, cx| {
            view.capture_shortcut(KeyAction::NewTerminalTab, window, cx)
        });
    });
    cx.run_until_parked();
    press_and_redraw(cx, "tab");
    cx.update(|window, cx| {
        let view = view.read(cx);
        assert_eq!(
            view.capture_shortcut,
            Some(KeyAction::NewTerminalTab),
            "the recorder stays armed"
        );
        assert!(
            view.focus_handle(cx).is_focused(window),
            "Tab moved focus while recording"
        );
        assert!(!other.is_focused(window));
    });
}

#[gpui::test]
fn leaving_shortcuts_cancels_capture(cx: &mut TestAppContext) {
    let (view, cx) = cx.add_window_view(|_, cx| {
        SettingsView::new(Settings::default(), None, None, None, None, cx)
    });
    click_across_frames(cx, "settings-nav-Shortcuts");
    click_across_frames(cx, "shortcut-NewTerminalTab");
    cx.update(|_, cx| {
        assert_eq!(
            view.read(cx).capture_shortcut,
            Some(KeyAction::NewTerminalTab)
        )
    });
    click_across_frames(cx, "settings-nav-Terminal");
    cx.update(|_, cx| {
        assert_eq!(view.read(cx).capture_shortcut, None);
        assert!(view.read(cx).status.is_empty());
    });
}

fn view_with_draft(cx: &mut TestAppContext, draft: &str) -> gpui::Entity<SettingsView> {
    cx.new(|cx| {
        let mut view = SettingsView::new(Settings::default(), None, None, None, None, cx);
        view.edit_field = Some(EditField::AddModel);
        view.draft = draft.to_owned();
        view
    })
}

#[test]
fn model_list_adds_sets_agent_default_and_removes() {
    let mut cx = TestAppContext::single();
    cx.update(crate::updater::init);
    let view = view_with_draft(&mut cx, " claude-custom ");
    view.update(&mut cx, |view, cx| {
        assert_eq!(view.profile().unwrap().id, "anthropic");
        view.commit_edit();
        assert!(view
            .profile()
            .unwrap()
            .model_choices()
            .iter()
            .any(|m| m == "claude-custom"));

        view.set_agent_default_model("claude-sonnet-5-5".into(), cx);
        let profile = view.profile().unwrap();
        assert_eq!(profile.model, "claude-sonnet-5-5");
        assert!(profile.enabled);
        assert_eq!(
            view.settings.models.active_chat_profile.as_deref(),
            Some("anthropic")
        );
        // 设默认不打乱列表顺序。
        assert_eq!(profile.model_choices()[0], "claude-opus-5-5");

        view.remove_model("claude-sonnet-5-5", cx);
        let profile = view.profile().unwrap();
        assert!(!profile
            .model_choices()
            .iter()
            .any(|m| m == "claude-sonnet-5-5"));
        assert_eq!(profile.model, profile.model_choices()[0]);
    });
}

fn edit_input(
    initial: &str,
    selection: std::ops::Range<usize>,
    insert: &str,
    expected: &str,
    cursor: usize,
) {
    use gpui::component::input::InputState;
    let mut cx = TestAppContext::single();
    let (state, vcx) = cx.add_window_view(|window, cx| {
        termior_ui_kit::init(cx);
        InputState::new(window, cx).default_value(initial.to_owned())
    });
    state.update_in(vcx, |input, window, cx| {
        input.set_selected_range(selection, cx);
        input.replace(insert.to_owned(), window, cx);
        assert_eq!(input.value().as_ref(), expected);
        assert_eq!(input.selected_range(), cursor..cursor);
    });
}

#[test]
fn paste_replaces_selection() {
    edit_input("abcdef", 2..4, "XY", "abXYef", 4);
}
#[test]
fn paste_inserts_at_cursor_without_selection() {
    edit_input("abc", 1..1, "XY", "aXYbc", 3);
}
#[test]
fn paste_strips_line_breaks_for_single_line_fields() {
    edit_input("", 0..0, "sk-\r\n123\n", "sk-123", 6);
}
#[test]
fn collapsed_anchor_does_not_resurrect_selection_after_paste() {
    edit_input("ab", 1..1, "X", "aXb", 2);
}
#[test]
fn delete_selection_collapses_cursor_to_start() {
    edit_input("abcdef", 2..5, "", "abf", 2);
}
#[test]
fn select_all_spans_whole_draft() {
    edit_input("gpt-4o", 0..6, "model", "model", 5);
}
#[test]
fn url_selection_includes_punctuation() {
    edit_input("https://example.com/a b", 0..21, "host", "host b", 4);
}

/// Composer 只选用已启用的 profile；设默认时必须连带启用，
/// 否则「设了默认聊天模型但 Agent 面板仍不可用」会静默失效。
#[test]
fn make_active_chat_enables_profile() {
    let mut cx = TestAppContext::single();
    cx.update(crate::updater::init);
    let view = cx.new(|cx| SettingsView::new(Settings::default(), None, None, None, None, cx));
    view.update(&mut cx, |view, cx| {
        assert!(!view.settings.models.profiles[0].enabled);
        view.make_active_chat(cx);
        assert!(view.settings.models.profiles[0].enabled);
        assert_eq!(
            view.settings.models.active_chat_profile.as_deref(),
            Some("anthropic")
        );
    });
}

#[test]
fn select_profile_switches_index_and_clamps() {
    let mut cx = TestAppContext::single();
    cx.update(crate::updater::init);
    let view = cx.new(|cx| SettingsView::new(Settings::default(), None, None, None, None, cx));
    view.update(&mut cx, |view, cx| {
        view.select_profile(7, cx); // DeepSeek
        assert_eq!(view.profile().map(|p| p.id.as_str()), Some("deepseek"));
        assert_eq!(view.select_menu, None);
        view.select_profile(usize::MAX, cx); // 越界时保持原索引
        assert_eq!(view.profile().map(|p| p.id.as_str()), Some("deepseek"));
    });
}

/// IME 候选窗锚点必须落在编辑字段文本上，且随光标前缀（如 CJK）右移。
#[test]
fn credential_drafts_stay_with_their_provider() {
    let mut cx = TestAppContext::single();
    cx.update(crate::updater::init);
    let view = cx.new(|cx| SettingsView::new(Settings::default(), None, None, None, None, cx));
    view.update(&mut cx, |view, cx| {
        view.edit_field = Some(EditField::ApiKey);
        view.draft = "test-only-provider-a".into();
        view.select_profile(1, cx);
        assert!(view.pending_api_key.is_none());
        view.pending_api_key = Some("test-only-provider-b".into());
        view.select_profile(0, cx);
        assert_eq!(
            view.pending_api_key.as_deref(),
            Some("test-only-provider-a")
        );
        view.select_profile(1, cx);
        assert_eq!(
            view.pending_api_key.as_deref(),
            Some("test-only-provider-b")
        );
        assert!(!serde_json::to_string(&view.settings)
            .unwrap()
            .contains("test-only"));
    });
}

#[test]
fn creating_and_selecting_agents_commits_to_the_original_agent() {
    let mut cx = TestAppContext::single();
    cx.update(crate::updater::init);
    let view = cx.new(|cx| SettingsView::new(Settings::default(), None, None, None, None, cx));
    view.update(&mut cx, |view, cx| {
        view.new_agent(cx);
        view.edit_field = Some(EditField::AgentName);
        view.draft = "Reviewer".into();
        view.new_agent(cx);
        assert_eq!(view.agents.agents[0].name, "Reviewer");
        view.edit_field = Some(EditField::AgentName);
        view.draft = "Writer".into();
        view.select_agent(0, cx);
        assert_eq!(view.agents.agents[1].name, "Writer");
        assert_eq!(view.agent().unwrap().name, "Reviewer");
    });
}

#[test]
fn tool_presets_and_toggles_preserve_permission_boundaries() {
    use termior_security::gating::{ToolId, ToolLevel};
    let mut cx = TestAppContext::single();
    cx.update(crate::updater::init);
    let view = cx.new(|cx| SettingsView::new(Settings::default(), None, None, None, None, cx));
    view.update(&mut cx, |view, cx| {
        view.new_agent(cx);
        view.set_agent_tools(true, cx);
        let tools = &view.agent().unwrap().tools;
        assert!(!tools.is_empty());
        assert!(tools
            .iter()
            .all(|name| ToolId::from_name(name).unwrap().level() == ToolLevel::Auto));
        view.toggle_agent_tool("write_file", cx);
        assert!(view
            .agent()
            .unwrap()
            .tools
            .iter()
            .any(|t| t == "write_file"));
        view.toggle_agent_tool("write_file", cx);
        assert!(!view
            .agent()
            .unwrap()
            .tools
            .iter()
            .any(|t| t == "write_file"));
        view.set_agent_tools(false, cx);
        assert!(view.agent().unwrap().tools.is_empty());
    });
}

#[test]
fn ime_anchor_tracks_edit_field_prefix() {
    let mut cx = TestAppContext::single();
    let (view, vcx) = cx.add_window_view(|_, cx| {
        let mut view = SettingsView::new(Settings::default(), None, None, None, None, cx);
        view.page = SettingsPage::Models;
        view
    });
    vcx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let input = view.read(cx).inputs[&EditField::AddModel]
            .as_input()
            .unwrap()
            .clone();
        input.update(cx, |input, cx| {
            input.focus(window, cx);
            input.replace("你好model", window, cx);
            input.set_selected_range(6..6, cx);
        });
    });
    vcx.run_until_parked();
    vcx.update(|window, cx| {
        window.draw(cx).clear(cx);
        let view = view.read(cx);
        assert_eq!(view.draft, "你好model");
        let input = view.inputs[&EditField::AddModel]
            .as_input()
            .unwrap()
            .read(cx);
        let (bounds, _) = input.cursor_layout().expect("IME caret layout");
        assert!(bounds.size.height > px(0.));
        assert_eq!(input.cursor(), 6);
    });
}

#[test]
fn content_pane_shows_a_scrollbar_when_the_page_overflows() {
    let mut cx = TestAppContext::single();
    cx.update(crate::updater::init);
    let (view, vcx) = cx.add_window_view(|_, cx| {
        SettingsView::new(Settings::default(), None, None, None, None, cx)
    });
    // 偏矮的窗格让配置页必然放不下；滚动条必须出现在内容区右缘。
    vcx.simulate_resize(gpui::size(px(880.), px(360.)));
    for page in [
        SettingsPage::General,
        SettingsPage::Terminal,
        SettingsPage::Models,
        SettingsPage::Themes,
        SettingsPage::Shortcuts,
        SettingsPage::Agents,
    ] {
        view.update(vcx, |v, cx| v.set_page(page, cx));
        vcx.update(|window, cx| {
            window.refresh();
            let _ = window.draw(cx);
        });
        let bar = vcx
            .debug_bounds("settings-scrollbar")
            .expect("scrollbar column");
        assert!(
            bar.size.height > px(100.),
            "{page:?} scrollbar spans the pane"
        );
        assert!(
            bar.right() <= px(880.) && bar.right() > px(800.),
            "{page:?} scrollbar sits at the right edge: {bar:?}"
        );
        view.update(vcx, |v, _| {
            assert!(
                v.scroll.max_offset().y > px(0.),
                "{page:?} overflows and needs the scrollbar"
            );
        });
    }
}

#[test]
fn agent_retention_fields_commit_within_range() {
    let mut cx = TestAppContext::single();
    cx.update(crate::updater::init);
    let view = cx.new(|cx| SettingsView::new(Settings::default(), None, None, None, None, cx));
    view.update(&mut cx, |view, _| {
        view.edit_field = Some(EditField::RetentionDays);
        view.draft = "14".into();
        view.commit_edit();
        assert_eq!(view.settings.agent_retention.max_age_days, 14);
        view.edit_field = Some(EditField::RetentionCapacity);
        view.draft = "512".into();
        view.commit_edit();
        assert_eq!(
            view.settings.agent_retention.max_disk_bytes,
            512 * 1024 * 1024
        );
        view.edit_field = Some(EditField::RetentionDays);
        view.draft = "0".into();
        view.commit_edit();
        assert_eq!(view.settings.agent_retention.max_age_days, 14);
        assert!(!view.status.is_empty());
    });
}

#[gpui::test]
fn agents_page_shows_disk_usage_and_cleanup_keeps_the_journal(cx: &mut TestAppContext) {
    let dir = tempfile::tempdir().unwrap();
    let root = dir.path();
    let journal = root.join("agent-tasks/task/events.jsonl");
    std::fs::create_dir_all(journal.parent().unwrap()).unwrap();
    std::fs::write(&journal, b"journal-bytes").unwrap();
    let blob = root.join("agent-artifacts/blobs/chunk.txt");
    std::fs::create_dir_all(blob.parent().unwrap()).unwrap();
    std::fs::write(&blob, vec![b'x'; 2048]).unwrap();
    let context = root.join("agent-artifacts/task/tool-output/body.txt");
    std::fs::create_dir_all(context.parent().unwrap()).unwrap();
    std::fs::write(&context, b"context-body").unwrap();
    std::fs::write(root.join("hooks.json"), b"hook").unwrap();
    std::fs::write(root.join("mcp.log"), b"mcp").unwrap();
    std::fs::write(root.join("Termior-crash.log"), b"boom").unwrap();
    std::fs::write(root.join("Termior-settings.json"), b"{}").unwrap();
    for path in [
        &blob,
        &context,
        &root.join("hooks.json"),
        &root.join("mcp.log"),
        &root.join("Termior-crash.log"),
    ] {
        std::fs::OpenOptions::new()
            .write(true)
            .open(path)
            .unwrap()
            .set_modified(std::time::UNIX_EPOCH + std::time::Duration::from_secs(5))
            .unwrap();
    }
    let journal_bytes = std::fs::read(&journal).unwrap();

    let (view, vcx) = cx.add_window_view(|_, cx| {
        SettingsView::new(
            Settings::default(),
            None,
            Some(root.to_path_buf()),
            None,
            None,
            cx,
        )
    });
    vcx.simulate_resize(gpui::size(px(880.), px(1400.)));
    view.update(vcx, |view, cx| view.set_page(SettingsPage::Agents, cx));
    vcx.run_until_parked();
    vcx.update(|window, cx| {
        window.refresh();
        let _ = window.draw(cx);
    });
    view.update(vcx, |view, _| {
        let usage = view.agent_usage.expect("usage measured");
        assert_eq!(usage.journal, journal_bytes.len() as u64);
        assert_eq!(usage.blobs, 2048);
        assert_eq!(usage.context, b"context-body".len() as u64);
        assert_eq!(usage.hook_mcp, (b"hook".len() + b"mcp".len()) as u64);
        assert_eq!(usage.crash, b"boom".len() as u64);
        assert_eq!(view.settings.agent_retention.max_age_days, 30);
    });
    assert!(vcx.debug_bounds("agent-data-usage-total").is_some());
    // 明细行已随设置页简化移除，只保留合计一行。
    for detail in [
        "agent-data-usage-journal",
        "agent-data-usage-blobs",
        "agent-data-usage-hook-mcp",
        "agent-data-usage-crash",
    ] {
        assert!(
            vcx.debug_bounds(detail).is_none(),
            "{detail} should not render"
        );
    }
    let cleanup = vcx
        .debug_bounds("agent-data-cleanup")
        .expect("cleanup action");
    vcx.simulate_click(cleanup.center(), gpui::Modifiers::default());
    vcx.run_until_parked();

    assert_eq!(std::fs::read(&journal).unwrap(), journal_bytes);
    assert!(!blob.exists(), "expired blob is removed");
    assert!(!context.exists(), "expired context is removed");
    assert!(!root.join("hooks.json").exists());
    assert!(!root.join("mcp.log").exists());
    assert!(!root.join("Termior-crash.log").exists());
    assert!(root.join("Termior-settings.json").is_file());
    view.update(vcx, |view, _| {
        let usage = view.agent_usage.expect("usage refreshed");
        assert_eq!(usage.journal, journal_bytes.len() as u64);
        assert_eq!(usage.blobs, 0);
        assert_eq!(usage.context, 0);
        assert!(!view.cleanup_running);
        assert!(
            view.status.contains("Journal") || view.status.contains("journal"),
            "status should report that journals stayed intact: {}",
            view.status
        );
    });
}

#[test]
fn terminal_settings_reset_preserves_history_and_rejects_invalid_input() {
    let mut cx = TestAppContext::single();
    let (view, vcx) = cx.add_window_view(|_, cx| {
        SettingsView::new(Settings::default(), None, None, None, None, cx)
    });
    view.update(vcx, |v, cx| {
        v.set_page(SettingsPage::Terminal, cx);
        v.settings.terminal.scrollback_lines = 50_000;
        v.settings.terminal.font_size = 32;
        v.adjust_size(1, cx);
        assert_eq!(v.settings.terminal.font_size, 32);
        v.adjust_size(-1, cx);
        assert_eq!(v.settings.terminal.font_size, 31);
        v.edit_field = Some(EditField::LineHeight);
        v.draft = "nan".into();
        v.commit_edit();
        assert!(v.settings.validate().is_ok());
        v.reset_font(cx);
        assert_eq!(v.settings.terminal.font_size, 14);
        assert_eq!(v.settings.terminal.scrollback_lines, 50_000);
        v.show_models(cx);
        assert_eq!(v.page, SettingsPage::Models);
        assert_eq!(v.scroll.offset(), gpui::point(px(0.), px(0.)));
    });
}
