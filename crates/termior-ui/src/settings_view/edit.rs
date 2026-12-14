//! Kit owns editing, selection and IME. Termior owns validation and persistence.
use super::*;
use gpui::component::input::{
    AnyInputState, IndentInline, Input, InputEvent, InputState, OutdentInline, Textarea,
    TextareaState,
};

impl EditField {
    fn is_multiline(self) -> bool {
        matches!(self, Self::Instructions | Self::AgentPrompt)
    }
}

impl SettingsView {
    pub(super) fn prepare_inputs(&mut self, window: &mut Window, cx: &mut Context<Self>) {
        use EditField::*;
        let fields: &[EditField] = match self.page {
            SettingsPage::General => &[Instructions],
            SettingsPage::Terminal => &[
                FontFamily,
                FontSize,
                LineHeight,
                LetterSpacing,
                Scrollback,
                ShellPath,
            ],
            SettingsPage::Models => &[AddModel, BaseUrl, ApiKey],
            SettingsPage::Themes => &[BackgroundOpacity, BackgroundBlur],
            SettingsPage::Agents => &[
                RetentionDays,
                RetentionCapacity,
                AgentName,
                AgentPrompt,
                AgentIcon,
                AgentColor,
            ],
            _ => &[],
        };
        for &field in fields {
            let active = self.edit_field == Some(field);
            let value = if active {
                self.draft.clone()
            } else if field == ApiKey {
                String::new()
            } else {
                self.value_for(field)
            };
            let placeholder = if field == ApiKey {
                self.value_for(field)
            } else {
                String::new()
            };
            let state = self.inputs.entry(field).or_insert_with(|| {
                if field.is_multiline() {
                    let state = cx.new(|cx| {
                        TextareaState::new(window, cx)
                            .rows(3)
                            .default_value(value.clone())
                    });
                    cx.subscribe_in(
                        &state,
                        window,
                        move |this, input, event: &InputEvent, window, cx| {
                            this.on_input(field, event, input.read(cx).value(), window, cx)
                        },
                    )
                    .detach();
                    AnyInputState::Textarea(state)
                } else {
                    let state = cx.new(|cx| {
                        InputState::new(window, cx)
                            .masked(field == ApiKey)
                            .placeholder(placeholder.clone())
                            .default_value(value.clone())
                    });
                    cx.subscribe_in(
                        &state,
                        window,
                        move |this, input, event: &InputEvent, window, cx| {
                            this.on_input(field, event, input.read(cx).value(), window, cx)
                        },
                    )
                    .detach();
                    AnyInputState::Input(state)
                }
            });
            // Reset history only on an external model change (profile, agent, discard).
            if !active && state.value(cx).as_ref() != value {
                match state {
                    AnyInputState::Input(input) => {
                        input.update(cx, |s, cx| s.set_value(value, window, cx))
                    }
                    AnyInputState::Textarea(input) => {
                        input.update(cx, |s, cx| s.set_value(value, window, cx))
                    }
                    _ => {}
                }
            }
            if let Some(input) = state.as_input() {
                if field == ApiKey && self.api_key_placeholder != placeholder {
                    self.api_key_placeholder.clone_from(&placeholder);
                    input.update(cx, |s, cx| s.set_placeholder(placeholder, window, cx));
                }
            }
        }
    }

    fn on_input(
        &mut self,
        field: EditField,
        event: &InputEvent,
        value: SharedString,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        match event {
            InputEvent::Change => {
                if self.edit_field != Some(field) {
                    self.commit_edit();
                    self.schedule_save_if_dirty(cx);
                    self.edit_field = Some(field);
                }
                self.draft = value.to_string();
            }
            // Kit can emit a final Change after PressEnter. Commit once on blur,
            // and let multiline fields keep focus when inserting a newline.
            InputEvent::PressEnter { .. } if !field.is_multiline() => {
                window.focus(&self.focus_handle, cx);
            }
            InputEvent::Blur if self.edit_field == Some(field) => {
                self.commit_edit();
                self.schedule_save_if_dirty(cx);
            }
            _ => return,
        }
        cx.notify();
    }

    pub(super) fn value_for(&self, field: EditField) -> String {
        match field {
            EditField::FontFamily => self.settings.terminal.font_family.clone(),
            EditField::FontSize => self.settings.terminal.font_size.to_string(),
            EditField::LineHeight => self.settings.terminal.line_height.to_string(),
            EditField::LetterSpacing => self.settings.terminal.letter_spacing.to_string(),
            EditField::Scrollback => self.settings.terminal.scrollback_lines.to_string(),
            EditField::ShellPath => match &self.settings.terminal.shell_detection {
                ShellDetection::Manual { path } => path.clone(),
                ShellDetection::Auto => String::new(),
            },
            EditField::Instructions => self.settings.custom_instructions.clone(),
            // 「添加模型」输入框总是从空白开始。
            EditField::AddModel => String::new(),
            EditField::BaseUrl => self
                .profile()
                .map(|p| p.base_url.clone())
                .unwrap_or_default(),
            EditField::ApiKey => {
                if self.pending_api_key.is_some() {
                    t!("settings.api_key.unsaved").to_string()
                } else if self.credential_present {
                    t!("settings.api_key.stored").to_string()
                } else {
                    t!("settings.api_key.click_to_add").to_string()
                }
            }
            EditField::BackgroundOpacity => self.settings.background.opacity.to_string(),
            EditField::BackgroundBlur => self.settings.background.blur.to_string(),
            EditField::AgentName => self.agent().map(|a| a.name.clone()).unwrap_or_default(),
            EditField::AgentPrompt => self
                .agent()
                .map(|a| a.system_prompt.clone())
                .unwrap_or_default(),
            EditField::AgentIcon => self.agent().map(|a| a.icon.clone()).unwrap_or_default(),
            EditField::AgentColor => self.agent().map(|a| a.color.clone()).unwrap_or_default(),
            EditField::RetentionDays => self.settings.agent_retention.max_age_days.to_string(),
            EditField::RetentionCapacity => {
                bytes_to_mib(self.settings.agent_retention.max_disk_bytes).to_string()
            }
        }
    }

    pub(super) fn commit_edit(&mut self) {
        let Some(field) = self.edit_field.take() else {
            return;
        };
        let value = self.draft.trim().to_owned();
        let previous_terminal = self.settings.terminal.clone();
        let previous_background = self.settings.background.clone();
        let mut result: Result<(), String> = match field {
            EditField::FontFamily => {
                if !value.is_empty() {
                    self.settings.terminal.font_family = value;
                }
                Ok(())
            }
            EditField::FontSize => value
                .parse::<u8>()
                .map(|value| self.settings.terminal.font_size = value)
                .map_err(|error| error.to_string()),
            EditField::LineHeight => value
                .parse::<f32>()
                .map(|value| self.settings.terminal.line_height = value)
                .map_err(|error| error.to_string()),
            EditField::LetterSpacing => value
                .parse::<f32>()
                .map(|value| self.settings.terminal.letter_spacing = value)
                .map_err(|error| error.to_string()),
            EditField::Scrollback => value
                .parse::<u32>()
                .map(|value| self.settings.terminal.scrollback_lines = value)
                .map_err(|error| error.to_string()),
            EditField::ShellPath => {
                // 空路径视同 auto（spawn 侧对空 Manual 已按 None 处理）。
                self.settings.terminal.shell_detection = ShellDetection::Manual { path: value };
                Ok(())
            }
            EditField::Instructions => {
                self.settings.custom_instructions = self.draft.clone();
                Ok(())
            }
            EditField::AddModel => {
                if !value.is_empty() {
                    let added = self
                        .profile_mut()
                        .is_some_and(|profile| profile.add_model(&value));
                    self.status = if added {
                        tf!("settings.status.model_added", "model" => value)
                    } else {
                        tf!("settings.status.model_exists", "model" => value)
                    }
                    .to_string();
                }
                Ok(())
            }
            EditField::BaseUrl => {
                if let Some(profile) = self.profile_mut() {
                    profile.base_url = value;
                }
                Ok(())
            }
            EditField::ApiKey => {
                // 敏感凭据不随字段失焦写入钥匙串，等显式 Save API key。
                if value.is_empty() {
                    Ok(())
                } else {
                    self.pending_api_key = Some(value);
                    self.status = t!("settings.status.api_key_ready").to_string();
                    Ok(())
                }
            }
            EditField::BackgroundOpacity => value
                .parse::<f32>()
                .map(|value| self.settings.background.opacity = value)
                .map_err(|error| error.to_string()),
            EditField::BackgroundBlur => value
                .parse::<f32>()
                .map(|value| self.settings.background.blur = value)
                .map_err(|error| error.to_string()),
            EditField::AgentName => {
                if let Some(agent) = self.agent_mut() {
                    agent.name = value;
                }
                Ok(())
            }
            EditField::AgentPrompt => {
                if let Some(agent) = self.agent_mut() {
                    agent.system_prompt = value;
                }
                Ok(())
            }
            EditField::AgentIcon => {
                if let Some(agent) = self.agent_mut() {
                    agent.icon = value;
                }
                Ok(())
            }
            EditField::AgentColor => {
                if let Some(agent) = self.agent_mut() {
                    agent.color = value;
                }
                Ok(())
            }
            EditField::RetentionDays => value
                .parse::<u64>()
                .ok()
                .filter(|days| {
                    (RetentionPolicy::MIN_AGE_DAYS..=RetentionPolicy::MAX_AGE_DAYS).contains(days)
                })
                .map(|days| self.settings.agent_retention.max_age_days = days)
                .ok_or_else(|| "retention days out of range".to_owned()),
            EditField::RetentionCapacity => value
                .parse::<u64>()
                .ok()
                .and_then(|mib| mib.checked_mul(1024 * 1024))
                .filter(|bytes| {
                    (RetentionPolicy::MIN_DISK_BYTES..=RetentionPolicy::MAX_DISK_BYTES)
                        .contains(bytes)
                })
                .map(|bytes| self.settings.agent_retention.max_disk_bytes = bytes)
                .ok_or_else(|| "retention capacity out of range".to_owned()),
        };
        // Invalid drafts must not block later changes on other pages.
        if result.is_ok()
            && matches!(
                field,
                EditField::FontSize
                    | EditField::LetterSpacing
                    | EditField::LineHeight
                    | EditField::Scrollback
                    | EditField::BackgroundOpacity
                    | EditField::BackgroundBlur
            )
        {
            if let Err(error) = self.settings.validate() {
                self.settings.terminal = previous_terminal;
                self.settings.background = previous_background;
                result = Err(error.to_string());
            }
        }
        match result {
            Err(error) => {
                self.status = tf!("settings.status.invalid_value", "error" => error).to_string()
            }
            Ok(()) if field != EditField::ApiKey => {
                self.settings_dirty = true;
            }
            Ok(()) => {}
        }
        self.draft.clear();
    }

    pub(super) fn handle_key_down(
        &mut self,
        event: &KeyDownEvent,
        window: &mut Window,
        cx: &mut Context<Self>,
    ) {
        if let Some(action) = self.capture_shortcut {
            let key = event.keystroke.key.as_str();
            if key == "escape" {
                self.capture_shortcut = None;
                self.status = t!("settings.status.shortcut_cancelled").to_string();
                cx.stop_propagation();
                cx.notify();
                return;
            }
            if matches!(key, "control" | "shift" | "alt" | "meta" | "command") {
                return;
            }
            let modifiers = event.keystroke.modifiers;
            let has_required_modifier = if cfg!(target_os = "macos") {
                modifiers.platform || modifiers.control
            } else {
                modifiers.control
            };
            if !has_required_modifier {
                self.status = t!("settings.status.shortcut_needs_modifier").to_string();
                cx.stop_propagation();
                cx.notify();
                return;
            }
            if key.eq_ignore_ascii_case("s")
                && !modifiers.shift
                && !modifiers.alt
                && (modifiers.control || modifiers.platform)
            {
                self.status = t!("settings.status.shortcut_reserved").to_string();
                cx.stop_propagation();
                cx.notify();
                return;
            }
            let binding = UserKeyBinding {
                primary: if cfg!(target_os = "macos") {
                    modifiers.platform
                } else {
                    true
                },
                shift: modifiers.shift,
                alt: modifiers.alt,
                key: event.keystroke.key.clone(),
            };
            self.status = match self.settings.keymap.rebind(action, binding) {
                Ok(()) => {
                    self.capture_shortcut = None;
                    self.schedule_save(cx);
                    tf!(
                        "settings.status.shortcut_updated",
                        "action" => format!("{action:?}")
                    )
                    .to_string()
                }
                Err(error) => error.to_string(),
            };
            cx.stop_propagation();
            cx.notify();
            return;
        }
        if event.keystroke.key == "escape" && self.select_menu.take().is_some() {
            cx.stop_propagation();
            cx.notify();
            return;
        }
        if event.keystroke.key == "escape" && self.edit_field.take().is_some() {
            self.draft.clear();
            window.focus(&self.focus_handle, cx);
            cx.stop_propagation();
            cx.notify();
        }
    }

    pub(super) fn edit_row(
        &self,
        label: impl Into<SharedString>,
        description: impl Into<SharedString>,
        field: EditField,
        cx: &mut Context<Self>,
    ) -> AnyElement {
        use gpui::component::Disableable as _;
        let label = label.into();
        let input = match self.inputs.get(&field) {
            Some(AnyInputState::Input(state)) => Input::new(state)
                .id(SharedString::from(format!("edit-{field:?}")))
                .aria_label(label.clone())
                .into_any_element(),
            Some(AnyInputState::Textarea(state)) => Textarea::new(state)
                .aria_label(label.clone())
                .into_any_element(),
            _ => return div().into_any_element(),
        };
        let labels = gpui::component::v_flex()
            .min_w_0()
            .gap_1()
            .child(
                gpui::component::label::Label::new(label)
                    .id(SharedString::from(format!("field-label-{field:?}")))
                    .text_sm(),
            )
            .child(
                gpui::component::label::Label::new(description)
                    .id(SharedString::from(format!("field-help-{field:?}")))
                    .text_xs()
                    .text_color(crate::ui::muted(&self.palette)),
            );
        if matches!(
            field,
            EditField::FontSize
                | EditField::LineHeight
                | EditField::LetterSpacing
                | EditField::Scrollback
        ) {
            let buttons = field == EditField::FontSize;
            let p = &self.palette;
            let size = self.settings.terminal.font_size;
            let controls = gpui::component::h_flex()
                .w(px(156.))
                .gap_1()
                .flex_none()
                .when(buttons, |row| {
                    row.child(
                        crate::ui::icon_button(
                            "font-smaller",
                            termior_ui_kit::Icon::WindowMinimize,
                            t!("settings.terminal.smaller"),
                            p,
                        )
                        .disabled(size <= 8)
                        .on_click(cx.listener(|this, _, _, cx| this.adjust_size(-1, cx))),
                    )
                })
                .child(div().flex_1().min_w_0().child(input))
                .when(buttons, |row| {
                    row.child(
                        crate::ui::icon_button(
                            "font-larger",
                            termior_ui_kit::Icon::Plus,
                            t!("settings.terminal.larger"),
                            p,
                        )
                        .disabled(size >= 32)
                        .on_click(cx.listener(|this, _, _, cx| this.adjust_size(1, cx))),
                    )
                });
            gpui::component::h_flex()
                .w_full()
                .gap_3()
                .justify_between()
                .child(labels.flex_1())
                .child(controls)
                .into_any_element()
        } else {
            gpui::component::v_flex()
                .w_full()
                .gap_1()
                // In forms, Tab should leave the textarea instead of indenting it.
                .capture_action(|_: &IndentInline, window, cx| {
                    cx.stop_propagation();
                    window.focus_next(cx);
                })
                .capture_action(|_: &OutdentInline, window, cx| {
                    cx.stop_propagation();
                    window.focus_prev(cx);
                })
                .child(labels)
                .child(input)
                .into_any_element()
        }
    }
}
