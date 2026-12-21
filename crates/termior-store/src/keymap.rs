//! 默认键位表（附录A）+ Win/Linux Ctrl 映射（FR-SET-03）。
//!
//! P0 提供固定默认键位（FR-SET-02 重绑定为 P1）。macOS 使用 Cmd，Win/Linux 映射为 Ctrl。

use serde::{Deserialize, Serialize};
use std::collections::HashMap;

/// 当前平台（决定修饰键映射）。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum Platform {
    Mac,
    Windows,
    Linux,
}

impl Platform {
    pub fn current() -> Self {
        if cfg!(target_os = "macos") {
            Platform::Mac
        } else if cfg!(target_os = "windows") {
            Platform::Windows
        } else {
            Platform::Linux
        }
    }
}

/// 一个用户可触发的动作。
#[derive(Debug, Clone, Copy, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub enum KeyAction {
    NewTerminalTab,
    NewPrivateTerminal,
    NewEditorTab,
    NewPreviewTab,
    ClosePaneOrTab,
    GotoTab1,
    GotoTab2,
    GotoTab3,
    GotoTab4,
    GotoTab5,
    GotoTab6,
    GotoTab7,
    GotoTab8,
    GotoTab9,
    CycleTabs,
    CycleTabsReverse,
    SplitRight,
    SplitDown,
    FocusPanePrev,
    FocusPaneNext,
    InlineSearch,
    ToggleSidebar,
    FocusExplorer,
    FileFinder,
    CommandPalette,
    SourceControlPanel,
    ToggleComposer,
    AskAiAboutSelection,
    CommitStaged,
    OpenSettings,
    Undo,
    Redo,
}

/// 一个按键绑定（逻辑描述，不含平台修饰差异）。
///
/// 注意：`key` 用 `&'static str` 因为默认键位表是编译期常量。
/// FR-SET-02（P1，可重绑定）将引入基于 `String` 的用户键位存储。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct KeyBinding {
    /// 是否以「主修饰键」（Mac=Cmd / Win/Linux=Ctrl）触发。
    pub primary: bool,
    pub shift: bool,
    pub alt: bool,
    pub key: &'static str,
}

impl KeyBinding {
    /// 用主修饰键 + key 构造（FR-SET-03 最常见形态）。
    pub const fn primary(key: &'static str) -> Self {
        Self {
            primary: true,
            shift: false,
            alt: false,
            key,
        }
    }
    pub const fn primary_shift(key: &'static str) -> Self {
        Self {
            primary: true,
            shift: true,
            alt: false,
            key,
        }
    }
    pub const fn ctrl_only(key: &'static str) -> Self {
        Self {
            primary: false,
            shift: false,
            alt: false,
            key,
        }
    }
    pub const fn ctrl_shift(key: &'static str) -> Self {
        Self {
            primary: false,
            shift: true,
            alt: false,
            key,
        }
    }

    /// 渲染为平台显示串（FR-SET-03）。Mac 用 `⌘`，Win/Linux 用 `Ctrl`。
    ///
    /// - `primary==true`：Mac 显示 `⌘`，Win/Linux 显示 `Ctrl`（绝大多数动作）。
    /// - `primary==false`：表示字面 Ctrl（如 `Ctrl+Tab` 循环 tab，跨平台一致）。
    pub fn display(&self, platform: Platform) -> String {
        let mut parts: Vec<&str> = Vec::new();
        if self.primary {
            parts.push(match platform {
                Platform::Mac => "⌘",
                _ => "Ctrl",
            });
        } else {
            // 非主修饰键绑定按字面 Ctrl 渲染（Ctrl+Tab / Ctrl+Shift+Tab）。
            parts.push("Ctrl");
        }
        if self.shift {
            parts.push(match platform {
                Platform::Mac => "⇧",
                _ => "Shift",
            });
        }
        if self.alt {
            parts.push(match platform {
                Platform::Mac => "⌥",
                _ => "Alt",
            });
        }
        parts.push(self.key);
        let sep = if matches!(platform, Platform::Mac) {
            ""
        } else {
            "+"
        };
        parts.join(sep)
    }
}

/// 一条 keymap 条目：动作 → 绑定。
#[derive(Debug, Clone, PartialEq, Eq, Serialize)]
pub struct KeymapEntry {
    pub action: KeyAction,
    pub binding: KeyBinding,
}

/// Persistable user binding used by the Shortcuts settings page (FR-SET-02).
#[derive(Debug, Clone, PartialEq, Eq, Hash, Serialize, Deserialize)]
pub struct UserKeyBinding {
    pub primary: bool,
    pub shift: bool,
    pub alt: bool,
    pub key: String,
}

impl UserKeyBinding {
    // GPUI reports lowercase letters. Defaults use uppercase, and outside
    // macOS the primary modifier and literal Ctrl dispatch the same chord.
    fn same_chord(&self, other: &Self) -> bool {
        (self.primary == other.primary || Platform::current() != Platform::Mac)
            && self.shift == other.shift
            && self.alt == other.alt
            && self.key.eq_ignore_ascii_case(&other.key)
    }

    pub fn display(&self, platform: Platform) -> String {
        let mut parts = Vec::new();
        parts.push(if self.primary && platform == Platform::Mac {
            "Cmd"
        } else {
            "Ctrl"
        });
        if self.shift {
            parts.push("Shift");
        }
        if self.alt {
            parts.push("Alt");
        }
        let key = self.key.to_ascii_uppercase();
        parts.push(&key);
        parts.join("+")
    }
}

impl From<&KeyBinding> for UserKeyBinding {
    fn from(binding: &KeyBinding) -> Self {
        Self {
            primary: binding.primary,
            shift: binding.shift,
            alt: binding.alt,
            key: binding.key.to_owned(),
        }
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct UserKeymap {
    #[serde(deserialize_with = "load_bindings")]
    pub bindings: HashMap<KeyAction, UserKeyBinding>,
}

// Keep unit variants as the stable JSON keys used by saved shortcut maps.
const NUMBERED_TABS: [(KeyAction, &str); 9] = [
    (KeyAction::GotoTab1, "1"),
    (KeyAction::GotoTab2, "2"),
    (KeyAction::GotoTab3, "3"),
    (KeyAction::GotoTab4, "4"),
    (KeyAction::GotoTab5, "5"),
    (KeyAction::GotoTab6, "6"),
    (KeyAction::GotoTab7, "7"),
    (KeyAction::GotoTab8, "8"),
    (KeyAction::GotoTab9, "9"),
];

fn load_bindings<'de, D: serde::Deserializer<'de>>(
    deserializer: D,
) -> Result<HashMap<KeyAction, UserKeyBinding>, D::Error> {
    let mut bindings = HashMap::<KeyAction, UserKeyBinding>::deserialize(deserializer)?;
    // Older profiles persisted the whole map with only GotoTab1. Respect
    // existing remaps, including other actions already using a digit.
    for &(action, key) in &NUMBERED_TABS[1..] {
        if !bindings.contains_key(&action) {
            let chord = UserKeyBinding::from(&KeyBinding::primary(key));
            if !bindings.values().any(|other| other.same_chord(&chord)) {
                bindings.insert(action, chord);
            }
        }
    }
    Ok(bindings)
}

#[derive(Debug, Clone, PartialEq, Eq, thiserror::Error)]
#[error("shortcut conflicts with {existing:?}")]
pub struct KeymapConflict {
    pub existing: KeyAction,
}

impl Default for UserKeymap {
    fn default() -> Self {
        Self {
            bindings: default_keymap()
                .iter()
                .map(|entry| (entry.action, UserKeyBinding::from(&entry.binding)))
                .collect(),
        }
    }
}

impl UserKeymap {
    pub fn rebind(
        &mut self,
        action: KeyAction,
        binding: UserKeyBinding,
    ) -> Result<(), KeymapConflict> {
        if let Some((existing, _)) = self
            .bindings
            .iter()
            .find(|(existing, value)| **existing != action && value.same_chord(&binding))
        {
            return Err(KeymapConflict {
                existing: *existing,
            });
        }
        self.bindings.insert(action, binding);
        Ok(())
    }

    pub fn action_for(&self, binding: &UserKeyBinding) -> Option<KeyAction> {
        self.bindings
            .iter()
            .find_map(|(action, value)| value.same_chord(binding).then_some(*action))
    }
}

/// 默认键位表（附录A）。
pub fn default_keymap() -> Vec<KeymapEntry> {
    use KeyAction::*;
    let mut entries = vec![
        KeymapEntry {
            action: NewTerminalTab,
            binding: KeyBinding::primary("T"),
        },
        KeymapEntry {
            action: NewPrivateTerminal,
            binding: KeyBinding::primary("R"),
        },
        KeymapEntry {
            action: NewEditorTab,
            binding: KeyBinding::primary("E"),
        },
        KeymapEntry {
            action: NewPreviewTab,
            binding: KeyBinding::primary("P"),
        },
        KeymapEntry {
            action: ClosePaneOrTab,
            binding: KeyBinding::primary("W"),
        },
        KeymapEntry {
            action: CycleTabs,
            binding: KeyBinding::ctrl_only("Tab"),
        },
        KeymapEntry {
            action: CycleTabsReverse,
            binding: KeyBinding::ctrl_shift("Tab"),
        },
        KeymapEntry {
            action: SplitRight,
            binding: KeyBinding::primary("D"),
        },
        KeymapEntry {
            action: SplitDown,
            binding: KeyBinding::primary_shift("D"),
        },
        KeymapEntry {
            action: FocusPanePrev,
            binding: KeyBinding::primary("["),
        },
        KeymapEntry {
            action: FocusPaneNext,
            binding: KeyBinding::primary("]"),
        },
        KeymapEntry {
            action: InlineSearch,
            binding: KeyBinding::primary("F"),
        },
        KeymapEntry {
            action: ToggleSidebar,
            binding: KeyBinding::primary("B"),
        },
        KeymapEntry {
            action: FocusExplorer,
            binding: KeyBinding::primary_shift("E"),
        },
        KeymapEntry {
            action: CommandPalette,
            binding: KeyBinding::primary_shift("P"),
        },
        KeymapEntry {
            action: FileFinder,
            binding: KeyBinding::primary_shift("F"),
        },
        KeymapEntry {
            action: SourceControlPanel,
            binding: KeyBinding::primary("G"),
        },
        KeymapEntry {
            action: ToggleComposer,
            binding: KeyBinding::primary("I"),
        },
        KeymapEntry {
            action: AskAiAboutSelection,
            binding: KeyBinding::primary("L"),
        },
        KeymapEntry {
            action: CommitStaged,
            binding: KeyBinding {
                primary: true,
                shift: true,
                alt: false,
                key: "Enter",
            },
        },
        KeymapEntry {
            action: OpenSettings,
            binding: KeyBinding::primary(","),
        },
        KeymapEntry {
            action: Undo,
            binding: KeyBinding::primary("Z"),
        },
        KeymapEntry {
            action: Redo,
            binding: KeyBinding::primary("Y"),
        },
    ];
    entries.extend(NUMBERED_TABS.map(|(action, key)| KeymapEntry {
        action,
        binding: KeyBinding::primary(key),
    }));
    entries
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn saved_keymaps_gain_numbered_tabs_without_overwriting_shortcuts() {
        let mut old = UserKeymap::default();
        for &(action, key) in &NUMBERED_TABS[1..] {
            let chord = UserKeyBinding::from(&KeyBinding::primary(key));
            assert_eq!(old.action_for(&chord), Some(action));
            old.bindings.remove(&action);
        }
        let two = UserKeyBinding::from(&KeyBinding::primary("2"));
        let custom = UserKeyBinding::from(&KeyBinding::primary_shift("9"));
        old.rebind(KeyAction::GotoTab1, custom.clone()).unwrap();
        let saved = serde_json::to_value(&old).unwrap();
        let mut upgraded: UserKeymap = serde_json::from_value(saved).unwrap();
        assert_eq!(upgraded.action_for(&two), Some(KeyAction::GotoTab2));
        assert_eq!(upgraded.action_for(&custom), Some(KeyAction::GotoTab1));
        upgraded
            .rebind(
                KeyAction::GotoTab2,
                UserKeyBinding::from(&KeyBinding::primary_shift("2")),
            )
            .unwrap();
        let round_trip: UserKeymap =
            serde_json::from_value(serde_json::to_value(&upgraded).unwrap()).unwrap();
        assert_eq!(round_trip, upgraded);

        old.rebind(KeyAction::ToggleSidebar, two.clone()).unwrap();
        let conflicted: UserKeymap =
            serde_json::from_value(serde_json::to_value(old).unwrap()).unwrap();
        assert_eq!(conflicted.action_for(&two), Some(KeyAction::ToggleSidebar));
        assert!(!conflicted.bindings.contains_key(&KeyAction::GotoTab2));
        assert!(conflicted.bindings.contains_key(&KeyAction::GotoTab9));
    }

    #[test]
    fn keymap_covers_core_actions() {
        let km = default_keymap();
        let actions: Vec<_> = km.iter().map(|e| e.action).collect();
        for expected in [
            KeyAction::NewTerminalTab,
            KeyAction::NewEditorTab,
            KeyAction::ClosePaneOrTab,
            KeyAction::SplitRight,
            KeyAction::InlineSearch,
            KeyAction::ToggleSidebar,
            KeyAction::FileFinder,
            KeyAction::ToggleComposer,
            KeyAction::OpenSettings,
            KeyAction::Undo,
            KeyAction::Redo,
        ] {
            assert!(actions.contains(&expected), "missing {expected:?}");
        }
    }

    #[test]
    fn primary_binding_displays_cmd_on_mac_ctrl_on_win() {
        let b = KeyBinding::primary("T");
        assert_eq!(b.display(Platform::Mac), "⌘T");
        assert_eq!(b.display(Platform::Windows), "Ctrl+T");
        assert_eq!(b.display(Platform::Linux), "Ctrl+T");
    }

    #[test]
    fn primary_shift_binding() {
        let b = KeyBinding::primary_shift("D");
        assert_eq!(b.display(Platform::Mac), "⌘⇧D");
        assert_eq!(b.display(Platform::Windows), "Ctrl+Shift+D");
    }

    #[test]
    fn ctrl_tab_binding_no_primary() {
        // Ctrl+Tab 是跨平台字面 Ctrl 绑定（即使在 Mac 上也是 Ctrl 而非 Cmd）
        let b = KeyBinding::ctrl_only("Tab");
        assert_eq!(b.display(Platform::Mac), "CtrlTab");
        assert_eq!(b.display(Platform::Windows), "Ctrl+Tab");
        assert_eq!(b.display(Platform::Linux), "Ctrl+Tab");
    }

    #[test]
    fn settings_key_uses_comma() {
        let km = default_keymap();
        let entry = km
            .iter()
            .find(|e| e.action == KeyAction::OpenSettings)
            .unwrap();
        assert_eq!(entry.binding.key, ",");
    }

    #[test]
    fn platform_current_matches_cfg() {
        let p = Platform::current();
        if cfg!(target_os = "windows") {
            assert_eq!(p, Platform::Windows);
        } else if cfg!(target_os = "macos") {
            assert_eq!(p, Platform::Mac);
        } else {
            assert_eq!(p, Platform::Linux);
        }
    }

    #[test]
    fn conflicts_match_the_keys_dispatched_by_the_platform() {
        let mut map = UserKeymap::default();
        let original = map.clone();
        let mut chord = UserKeyBinding::from(&KeyBinding::primary("e"));
        assert_eq!(map.action_for(&chord), Some(KeyAction::NewEditorTab));
        let conflict = map
            .rebind(KeyAction::NewTerminalTab, chord.clone())
            .unwrap_err();
        assert_eq!(conflict.existing, KeyAction::NewEditorTab);
        assert_eq!(map, original);
        chord.key = "tab".into();
        if cfg!(target_os = "macos") {
            assert_eq!(map.action_for(&chord), None);
        } else {
            assert_eq!(map.action_for(&chord), Some(KeyAction::CycleTabs));
        }
    }

    #[test]
    fn user_keymap_rebinds_and_detects_conflicts() {
        let mut map = UserKeymap::default();
        let custom = UserKeyBinding {
            primary: true,
            shift: true,
            alt: true,
            key: "T".into(),
        };
        map.rebind(KeyAction::NewTerminalTab, custom.clone())
            .unwrap();
        assert_eq!(map.action_for(&custom), Some(KeyAction::NewTerminalTab));
        let conflict = map.rebind(KeyAction::NewEditorTab, custom).unwrap_err();
        assert_eq!(conflict.existing, KeyAction::NewTerminalTab);
    }
}
