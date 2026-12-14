//! 应用偏好结构（FR-SET-01）。
//!
//! 六页签设置中 General 页对应的结构化数据：shell、字体、autocomplete、自定义指令、
//! dotfiles 显隐等。Models/Themes/Shortcuts/Agents/About 的数据分别由各 crate 持有，
//! settings 只保留跨页签的偏好转盘与版本号。

use serde::{Deserialize, Serialize};

/// 当前 schema 版本（由 [`crate::migrate`] 消费）。
pub const SETTINGS_VERSION: u32 = 3;

/// 应用偏好根结构（`Termior-settings.json`，FR-DATA）。
///
/// 关闭应用后手动编辑 JSON 应当合法——所有字段均带 `#[serde(default)]`，
/// 缺失字段取默认值（FR-DATA：「关闭状态下手动编辑 JSON 合法，下次启动校验迁移」）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default = "default_settings")]
pub struct Settings {
    /// schema 版本号，供迁移使用。
    #[serde(default = "default_version")]
    pub version: u32,
    pub appearance: Appearance,
    /// 固定外观下使用的应用主题 id（FR-THEME-02）。
    pub theme_id: String,
    /// `FollowSystem` 时浅色模式使用的主题 id。
    #[serde(default = "default_light_theme_id")]
    pub light_theme_id: String,
    /// `FollowSystem` 时深色模式使用的主题 id。
    #[serde(default = "default_dark_theme_id")]
    pub dark_theme_id: String,
    /// 编辑器主题 id（独立于应用主题，FR-EDIT-07，P1）。
    pub editor_theme_id: String,
    pub terminal: TerminalSettings,
    /// autocomplete 开关（FR-EDIT-05，P1；结构预留）。
    pub autocomplete_enabled: bool,
    /// 自定义指令（设置 → General，FR-SESS-03 P1）。
    pub custom_instructions: String,
    /// 界面语言（设置 → General）。`None` = 跟随系统；`Some(id)` 为
    /// `termior-i18n` 的规范语言 id（en/zh-CN/zh-TW/ja/ko/es/de）。
    pub language: Option<String>,
    /// dotfiles 显隐开关（FR-EXPL-01）。
    pub show_dotfiles: bool,
    /// 代理通知开关（FR-NOTIF-05 P1）。
    pub agent_notifications: bool,
    /// Agent 数据保留策略（天数与磁盘预算）。清理动作在设置 → Agents。
    #[serde(default)]
    pub agent_retention: crate::retention::RetentionPolicy,
    /// Check stable releases and download verified installers in the background.
    pub automatic_updates: bool,
    /// Linux/FreeBSD 启动时优先使用 Mesa 软件渲染，显式驱动设置优先。
    pub prefer_software_rendering: bool,
    /// Vim compatibility layer (FR-EDIT-06).
    pub vim_mode: bool,
    /// Optional WSL distribution selected by the workspace switcher (Windows, FR-WS-06).
    pub wsl_distribution: Option<String>,
    /// Whole-window background image configuration (FR-THEME-05).
    pub background: BackgroundSettings,
    /// Provider endpoints and model choices. Credentials are referenced by profile id and live
    /// exclusively in the OS keychain.
    pub models: ModelSettings,
    /// User-rebindable shortcuts, validated for duplicate chords before mutation.
    pub keymap: crate::keymap::UserKeymap,
}

fn default_version() -> u32 {
    SETTINGS_VERSION
}

fn default_light_theme_id() -> String {
    "default-light".into()
}

fn default_dark_theme_id() -> String {
    "default".into()
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Appearance {
    Light,
    Dark,
    #[default]
    FollowSystem,
}

/// 终端设置（FR-TERM-09）。容器级 default：手编 JSON 缺字段时按 [`Default`]
/// 补齐（FR-DATA「关闭状态下手动编辑 JSON 合法」）。
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
#[serde(default = "TerminalSettings::default")]
pub struct TerminalSettings {
    pub font_family: String,
    /// 字号 8–32（FR-TERM-09 预设档位）。
    pub font_size: u8,
    pub line_height: f32,
    /// Additional glyph spacing in logical pixels.
    #[serde(default)]
    pub letter_spacing: f32,
    /// 回滚行数 200–50,000（FR-TERM-09 预设档位）。
    pub scrollback_lines: u32,
    /// shell 探测策略（FR-TERM-05）。
    pub shell_detection: ShellDetection,
    /// 新建终端入口先弹 shell 选择器（true），或直接用默认 shell（false）。
    /// 选择器中的「默认」仍走 `shell_detection` + `wsl_distribution`。
    #[serde(default)]
    pub shell_prompt: bool,
}

impl Default for TerminalSettings {
    fn default() -> Self {
        Self {
            font_family: default_font_family(),
            font_size: 14,
            line_height: 1.2,
            letter_spacing: 0.0,
            scrollback_lines: 10_000,
            shell_detection: ShellDetection::Auto,
            shell_prompt: false,
        }
    }
}

impl Default for Settings {
    fn default() -> Self {
        default_settings()
    }
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct BackgroundSettings {
    pub image_path: Option<String>,
    /// 0 = invisible, 1 = fully opaque.
    pub opacity: f32,
    /// Gaussian blur radius in logical pixels.
    pub blur: f32,
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModelProviderSettings {
    pub id: String,
    pub provider: String,
    pub display_name: String,
    pub base_url: String,
    /// 该服务商的默认模型；作为 Agent 默认 profile 时即 Agent 默认模型。
    pub model: String,
    /// 该服务商下可选的模型（Agent 面板逐会话切换）。旧配置缺省为空，
    /// 读取一律走 [`Self::model_choices`]，保证默认模型始终在列。
    #[serde(default)]
    pub models: Vec<String>,
    pub local: bool,
    pub enabled: bool,
}

impl ModelProviderSettings {
    /// 可选模型：按配置顺序去重并跳过空串；默认模型不在列表中时补在最前。
    pub fn model_choices(&self) -> Vec<String> {
        let mut choices: Vec<String> = Vec::with_capacity(self.models.len() + 1);
        for model in &self.models {
            let model = model.trim();
            if !model.is_empty() && !choices.iter().any(|existing| existing == model) {
                choices.push(model.to_owned());
            }
        }
        let default = self.model.trim();
        if !default.is_empty() && !choices.iter().any(|existing| existing == default) {
            choices.insert(0, default.to_owned());
        }
        choices
    }

    /// 追加模型；已存在或为空时返回 false。
    pub fn add_model(&mut self, model: &str) -> bool {
        let model = model.trim();
        if model.is_empty() || self.model_choices().iter().any(|m| m == model) {
            return false;
        }
        self.models = self.model_choices();
        self.models.push(model.to_owned());
        true
    }

    /// 移除模型；至少保留一个。移除的是默认模型时由列表首个顶上。
    pub fn remove_model(&mut self, model: &str) -> bool {
        let mut choices = self.model_choices();
        if choices.len() <= 1 || !choices.iter().any(|m| m == model) {
            return false;
        }
        choices.retain(|m| m != model);
        if self.model == model {
            self.model = choices[0].clone();
        }
        self.models = choices;
        true
    }

    /// 把内置推荐模型并入列表（保留用户自加的模型与当前默认）。
    pub fn merge_recommended_models(&mut self) {
        let mut choices = self.model_choices();
        for model in recommended_models(&self.provider) {
            if !choices.iter().any(|m| m == model) {
                choices.push((*model).to_owned());
            }
        }
        self.models = choices;
    }
}

/// 各服务商的内置推荐模型（2026-10 核对官方模型列表），首个为新配置的默认模型。
/// 本地服务商的模型取决于用户机器上已拉取的模型，不在此列。
pub fn recommended_models(provider: &str) -> &'static [&'static str] {
    match provider {
        "anthropic" => &[
            "claude-opus-5-5",
            "claude-sonnet-5-5",
            "claude-haiku-5-5",
            "claude-fable-5-1",
        ],
        "open_ai" => &["gpt-6-astra", "gpt-6.1-sol", "gpt-6-luna"],
        "google" => &[
            "gemini-3.1-pro-preview",
            "gemini-3.8-flash",
            "gemini-3.5-flash-lite",
        ],
        "groq" => &[
            "openai/gpt-oss-120b",
            "openai/gpt-oss-20b",
            "llama-3.3-70b-versatile",
            "qwen/qwen3.8-27b",
        ],
        "xai" => &["grok-4.7", "grok-4.6", "grok-4.5", "grok-build-0.1"],
        "cerebras" => &["gpt-oss-120b", "qwen-3.8-27b"],
        "open_router" => &[
            "anthropic/claude-opus-5.5",
            "anthropic/claude-sonnet-5.5",
            "openai/gpt-6-astra",
            "openai/gpt-6.1-sol",
            "google/gemini-3.1-pro-preview",
            "google/gemini-3.8-flash",
        ],
        "deep_seek" => &["deepseek-v4-pro", "deepseek-flash"],
        "mistral" => &[
            "mistral-large-latest",
            "mistral-medium-latest",
            "mistral-small-latest",
            "codestral-latest",
        ],
        _ => &[],
    }
}

/// 早期版本内置的默认模型（多数已下线）。迁移时仅当 profile 仍停留在这些值上
/// 才换成新推荐默认，用户手动改过的模型保持不变。
fn legacy_default_model(provider: &str) -> Option<&'static str> {
    Some(match provider {
        "anthropic" => "claude-sonnet-4",
        "open_ai" => "gpt-4o",
        "google" => "gemini-2.5-pro",
        "groq" => "llama-3.3-70b-versatile",
        "xai" => "grok-3",
        "cerebras" => "llama-3.3-70b",
        "open_router" => "openai/gpt-4o",
        "deep_seek" => "deepseek-chat",
        _ => return None,
    })
}

#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct ModelSettings {
    pub profiles: Vec<ModelProviderSettings>,
    pub active_chat_profile: Option<String>,
    pub active_completion_profile: Option<String>,
    #[serde(default)]
    pub favorite_models: Vec<String>,
    #[serde(default)]
    pub recent_models: Vec<String>,
}

impl Default for ModelSettings {
    fn default() -> Self {
        let definitions = [
            (
                "anthropic",
                "anthropic",
                "Anthropic",
                "https://api.anthropic.com/v1",
                "claude-opus-5-5",
                false,
            ),
            (
                "openai",
                "open_ai",
                "OpenAI",
                "https://api.openai.com/v1",
                "gpt-6-astra",
                false,
            ),
            (
                "google",
                "google",
                "Google Gemini",
                "https://generativelanguage.googleapis.com/v1beta",
                "gemini-3.1-pro-preview",
                false,
            ),
            (
                "groq",
                "groq",
                "Groq",
                "https://api.groq.com/openai/v1",
                "openai/gpt-oss-120b",
                false,
            ),
            (
                "xai",
                "xai",
                "xAI",
                "https://api.x.ai/v1",
                "grok-4.7",
                false,
            ),
            (
                "cerebras",
                "cerebras",
                "Cerebras",
                "https://api.cerebras.ai/v1",
                "gpt-oss-120b",
                false,
            ),
            (
                "openrouter",
                "open_router",
                "OpenRouter",
                "https://openrouter.ai/api/v1",
                "anthropic/claude-opus-5.5",
                false,
            ),
            (
                "deepseek",
                "deep_seek",
                "DeepSeek",
                "https://api.deepseek.com/v1",
                "deepseek-v4-pro",
                false,
            ),
            (
                "mistral",
                "mistral",
                "Mistral",
                "https://api.mistral.ai/v1",
                "mistral-large-latest",
                false,
            ),
            (
                "compatible",
                "open_ai_compatible",
                "OpenAI compatible",
                "https://api.openai.com/v1",
                "default",
                false,
            ),
            (
                "lm-studio",
                "lm_studio",
                "LM Studio",
                "http://127.0.0.1:1234/v1",
                "local-model",
                true,
            ),
            (
                "mlx",
                "mlx",
                "MLX",
                "http://127.0.0.1:8080/v1",
                "local-model",
                true,
            ),
            (
                "ollama",
                "ollama",
                "Ollama",
                "http://127.0.0.1:11434",
                "llama3.2",
                true,
            ),
        ];
        Self {
            profiles: definitions
                .into_iter()
                .map(|(id, provider, display_name, base_url, model, local)| {
                    let recommended = recommended_models(provider);
                    ModelProviderSettings {
                        id: id.into(),
                        provider: provider.into(),
                        display_name: display_name.into(),
                        base_url: base_url.into(),
                        model: model.into(),
                        models: if recommended.is_empty() {
                            vec![model.into()]
                        } else {
                            recommended.iter().map(|m| (*m).to_owned()).collect()
                        },
                        local,
                        enabled: local,
                    }
                })
                .collect(),
            active_chat_profile: None,
            active_completion_profile: None,
            favorite_models: Vec::new(),
            recent_models: Vec::new(),
        }
    }
}

impl ModelSettings {
    /// v2 → v3：为旧 profile 补齐可选模型列表，并把仍停留在旧内置默认的模型升级到新推荐。
    pub fn adopt_model_catalog(&mut self) {
        for profile in &mut self.profiles {
            let recommended = recommended_models(&profile.provider);
            let Some(new_default) = recommended.first() else {
                profile.models = profile.model_choices();
                continue;
            };
            let legacy = legacy_default_model(&profile.provider);
            if profile.model.trim().is_empty() || legacy == Some(profile.model.as_str()) {
                profile.model = (*new_default).to_owned();
            }
            profile.models.retain(|m| Some(m.as_str()) != legacy);
            profile.merge_recommended_models();
        }
    }

    /// Agent 默认使用的 profile（需已启用）。
    pub fn active_chat(&self) -> Option<&ModelProviderSettings> {
        let id = self.active_chat_profile.as_deref()?;
        self.profiles
            .iter()
            .find(|profile| profile.id == id && profile.enabled)
    }
}

impl Default for BackgroundSettings {
    fn default() -> Self {
        Self {
            image_path: None,
            opacity: 0.2,
            blur: 0.0,
        }
    }
}

/// shell 探测策略。
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum ShellDetection {
    /// Unix 跟随 `$SHELL`；Windows 探测 pwsh → powershell → cmd。
    Auto,
    /// 显式指定 shell 路径。
    Manual { path: String },
}

fn default_font_family() -> String {
    // 跨平台默认等宽字体；真实实现应按平台选最优。
    if cfg!(target_os = "windows") {
        "Cascadia Code".into()
    } else if cfg!(target_os = "macos") {
        "SF Mono".into()
    } else {
        "JetBrains Mono".into()
    }
}

/// 默认设置（FR-SET-01）。
pub fn default_settings() -> Settings {
    Settings {
        version: SETTINGS_VERSION,
        appearance: Appearance::default(),
        theme_id: "default".into(),
        light_theme_id: default_light_theme_id(),
        dark_theme_id: default_dark_theme_id(),
        editor_theme_id: "default".into(),
        terminal: TerminalSettings::default(),
        autocomplete_enabled: false,
        custom_instructions: String::new(),
        language: None,
        show_dotfiles: true,
        agent_notifications: true,
        agent_retention: crate::retention::RetentionPolicy::default(),
        automatic_updates: true,
        prefer_software_rendering: false,
        vim_mode: false,
        wsl_distribution: None,
        background: BackgroundSettings::default(),
        models: ModelSettings::default(),
        keymap: crate::keymap::UserKeymap::default(),
    }
}

impl Settings {
    /// 校验不变量（字号、回滚行数落在 FR-TERM-09 区间）。
    pub fn validate(&self) -> Result<(), SettingsError> {
        if !(8..=32).contains(&self.terminal.font_size) {
            return Err(SettingsError::OutOfRange {
                field: "font_size".into(),
                value: self.terminal.font_size.to_string(),
            });
        }
        if !(200..=50_000).contains(&self.terminal.scrollback_lines) {
            return Err(SettingsError::OutOfRange {
                field: "scrollback_lines".into(),
                value: self.terminal.scrollback_lines.to_string(),
            });
        }
        if !(0.8..=3.0).contains(&self.terminal.line_height) {
            return Err(SettingsError::OutOfRange {
                field: "line_height".into(),
                value: self.terminal.line_height.to_string(),
            });
        }
        if !(0.0..=1.0).contains(&self.background.opacity) {
            return Err(SettingsError::OutOfRange {
                field: "background.opacity".into(),
                value: self.background.opacity.to_string(),
            });
        }
        if !(0.0..=64.0).contains(&self.background.blur) {
            return Err(SettingsError::OutOfRange {
                field: "background.blur".into(),
                value: self.background.blur.to_string(),
            });
        }
        if !(-2.0..=8.0).contains(&self.terminal.letter_spacing) {
            return Err(SettingsError::OutOfRange {
                field: "letter_spacing".into(),
                value: self.terminal.letter_spacing.to_string(),
            });
        }
        if !self.agent_retention.in_settings_range() {
            return Err(SettingsError::OutOfRange {
                field: "agent_retention".into(),
                value: format!(
                    "{} days / {} bytes",
                    self.agent_retention.max_age_days, self.agent_retention.max_disk_bytes
                ),
            });
        }
        Ok(())
    }
}

#[derive(Debug, thiserror::Error)]
pub enum SettingsError {
    #[error("field {field} out of range: {value}")]
    OutOfRange { field: String, value: String },
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn defaults_are_sane() {
        let s = default_settings();
        assert_eq!(s.version, SETTINGS_VERSION);
        assert!(s.show_dotfiles);
        assert!(s.agent_notifications);
        assert_eq!(s.agent_retention.max_age_days, 30);
        assert!(s.agent_retention.in_settings_range());
        assert!(s.automatic_updates);
        assert_eq!(s.theme_id, "default");
        assert_eq!(s.light_theme_id, "default-light");
        assert_eq!(s.dark_theme_id, "default");
        s.validate().unwrap();
    }

    #[test]
    fn automatic_updates_default_for_old_settings_and_preserve_opt_out() {
        let mut old = serde_json::to_value(default_settings()).unwrap();
        old.as_object_mut().unwrap().remove("automatic_updates");
        let mut settings: Settings = serde_json::from_value(old).unwrap();
        assert!(settings.automatic_updates);
        settings.automatic_updates = false;
        let restored: Settings =
            serde_json::from_str(&serde_json::to_string(&settings).unwrap()).unwrap();
        assert!(!restored.automatic_updates);
    }

    #[test]
    fn font_size_range_enforced() {
        let mut s = default_settings();
        s.terminal.font_size = 4;
        assert!(s.validate().is_err());
        s.terminal.font_size = 33;
        assert!(s.validate().is_err());
        s.terminal.font_size = 8;
        assert!(s.validate().is_ok());
        s.terminal.font_size = 32;
        assert!(s.validate().is_ok());
    }

    #[test]
    fn scrollback_range_enforced() {
        let mut s = default_settings();
        s.terminal.scrollback_lines = 100;
        assert!(s.validate().is_err());
        s.terminal.scrollback_lines = 60_000;
        assert!(s.validate().is_err());
        s.terminal.scrollback_lines = 200;
        assert!(s.validate().is_ok());
        s.terminal.scrollback_lines = 50_000;
        assert!(s.validate().is_ok());
    }

    #[test]
    fn settings_json_roundtrip() {
        let s = default_settings();
        let json = serde_json::to_string(&s).unwrap();
        let back: Settings = serde_json::from_str(&json).unwrap();
        assert_eq!(s, back);
    }

    #[test]
    fn settings_with_unknown_fields_loads() {
        // 关闭应用后手动编辑 JSON 可加未知字段，启动应兼容（向前兼容）
        let json = r#"{
            "version": 1,
            "appearance": "dark",
            "theme_id": "nord",
            "editor_theme_id": "nord",
            "terminal": { "font_family": "x", "font_size": 14, "line_height": 1.2, "scrollback_lines": 1000, "shell_detection": "auto" },
            "future_field": "ignored"
        }"#;
        let s: Settings = serde_json::from_str(json).unwrap();
        assert_eq!(s.theme_id, "nord");
    }

    #[test]
    fn shell_detection_serializes() {
        let json = serde_json::to_string(&ShellDetection::Auto).unwrap();
        assert_eq!(json, "\"auto\"");
    }

    #[test]
    fn shell_prompt_defaults_for_legacy_json() {
        // 旧版本设置文件没有 shell_prompt 字段：serde default 补 false，
        // 手动编辑 JSON 缺字段也应合法（FR-DATA）。
        let json = r#"{
            "font_family": "x", "font_size": 14, "line_height": 1.2,
            "scrollback_lines": 1000, "shell_detection": "auto"
        }"#;
        let terminal: TerminalSettings = serde_json::from_str(json).unwrap();
        assert!(!terminal.shell_prompt);
    }

    #[test]
    fn sparse_terminal_object_fills_defaults() {
        // 手编 JSON 只给关心的字段（如 shell_prompt），其余按 Default 补齐——
        // 此前缺 font_family 等字段会让整个 Settings 解析失败、静默回退全默认。
        let json = r#"{ "terminal": { "shell_prompt": true } }"#;
        let settings: Settings = serde_json::from_str(json).unwrap();
        assert!(settings.terminal.shell_prompt);
        assert_eq!(
            settings.terminal.font_family,
            default_settings().terminal.font_family
        );
        assert_eq!(settings.terminal.font_size, 14);
        assert_eq!(settings.terminal.shell_detection, ShellDetection::Auto);
    }

    #[test]
    fn default_profiles_use_recommended_models() {
        for profile in ModelSettings::default().profiles {
            let recommended = recommended_models(&profile.provider);
            if let Some(first) = recommended.first() {
                assert_eq!(&profile.model, first, "{}", profile.id);
                assert_eq!(profile.models.len(), recommended.len(), "{}", profile.id);
            } else {
                assert_eq!(profile.model_choices(), vec![profile.model.clone()]);
            }
        }
    }

    #[test]
    fn model_list_edits_keep_a_default() {
        let mut profile = ModelSettings::default().profiles.remove(0);
        assert!(profile.add_model(" custom-model "));
        assert!(!profile.add_model("custom-model"));
        assert!(profile.models.iter().any(|m| m == "custom-model"));
        let default = profile.model.clone();
        assert!(profile.remove_model(&default));
        assert_eq!(profile.model, profile.models[0]);
        while profile.model_choices().len() > 1 {
            let last = profile.model_choices().last().unwrap().clone();
            assert!(profile.remove_model(&last));
        }
        assert!(!profile.remove_model(&profile.model.clone()));
    }

    #[test]
    fn legacy_profile_without_model_list_still_offers_its_model() {
        let json = r#"{"id":"x","provider":"open_ai_compatible","display_name":"X",
            "base_url":"http://h","model":"m1","local":false,"enabled":true}"#;
        let profile: ModelProviderSettings = serde_json::from_str(json).unwrap();
        assert_eq!(profile.model_choices(), vec!["m1".to_owned()]);
    }

    #[test]
    fn background_and_letter_spacing_ranges_enforced() {
        let mut s = default_settings();
        s.background.opacity = 1.1;
        assert!(s.validate().is_err());
        s.background.opacity = 0.5;
        s.terminal.letter_spacing = 9.0;
        assert!(s.validate().is_err());
        s.terminal.letter_spacing = 0.0;
        s.terminal.line_height = 0.5;
        assert!(s.validate().is_err());
    }

    #[test]
    fn legacy_settings_gain_default_agent_retention_and_roundtrip_custom_values() {
        let mut old = serde_json::to_value(default_settings()).unwrap();
        old.as_object_mut().unwrap().remove("agent_retention");
        let restored: Settings = serde_json::from_value(old).unwrap();
        assert_eq!(
            restored.agent_retention,
            crate::retention::RetentionPolicy::default()
        );
        let mut custom = default_settings();
        custom.agent_retention.max_age_days = 7;
        custom.agent_retention.max_disk_bytes = 64 * 1024 * 1024;
        let roundtrip: Settings =
            serde_json::from_str(&serde_json::to_string(&custom).unwrap()).unwrap();
        assert_eq!(roundtrip.agent_retention, custom.agent_retention);
        custom.agent_retention.max_age_days = 0;
        assert!(custom.validate().is_err());
    }
}
