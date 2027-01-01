use egui::{Context, Key, KeyboardShortcut, Modifiers};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) struct ShortcutBinding {
    key: String,
    #[serde(default)]
    alt: bool,
    #[serde(default)]
    shift: bool,
    #[serde(default)]
    command: bool,
    #[serde(default)]
    ctrl: bool,
}

impl ShortcutBinding {
    pub(crate) fn new(key: Key, modifiers: Modifiers) -> Self {
        let modifiers = normalized(modifiers);
        Self {
            key: key.name().into(),
            alt: modifiers.alt,
            shift: modifiers.shift,
            command: modifiers.command,
            ctrl: modifiers.ctrl,
        }
    }

    fn shortcut(&self) -> Option<KeyboardShortcut> {
        Some(KeyboardShortcut::new(
            Modifiers {
                alt: self.alt,
                shift: self.shift,
                command: self.command,
                ctrl: self.ctrl,
                mac_cmd: false,
            },
            Key::from_name(&self.key)?,
        ))
    }
}

fn normalized(modifiers: Modifiers) -> Modifiers {
    Modifiers {
        alt: modifiers.alt,
        shift: modifiers.shift,
        command: modifiers.command
            || modifiers.mac_cmd
            || (!cfg!(target_os = "macos") && modifiers.ctrl),
        ctrl: cfg!(target_os = "macos") && modifiers.ctrl,
        mac_cmd: false,
    }
}

pub(crate) type ShortcutMappings = BTreeMap<ShortcutAction, Option<ShortcutBinding>>;

/// Modifier keys held while dragging files to send the window behind other apps (default: Shift+Command).
#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct DragModifiers {
    pub shift: bool,
    pub command: bool,
    pub alt: bool,
    pub ctrl: bool,
}

impl Default for DragModifiers {
    fn default() -> Self {
        Self {
            shift: true,
            command: true,
            alt: false,
            ctrl: false,
        }
    }
}

impl DragModifiers {
    pub(crate) fn is_empty(self) -> bool {
        !(self.shift || self.command || self.alt || self.ctrl)
    }

    pub(crate) fn matches(self, modifiers: Modifiers) -> bool {
        if self.is_empty() {
            return false;
        }
        let m = normalized(modifiers);
        (!self.shift || m.shift)
            && (!self.command || m.command)
            && (!self.alt || m.alt)
            && (!self.ctrl || m.ctrl)
    }

    pub(crate) fn macos_mask(self) -> u64 {
        let mut mask = 0u64;
        if self.shift {
            mask |= 1 << 17; // NSEventModifierFlagShift
        }
        if self.ctrl {
            mask |= 1 << 18; // NSEventModifierFlagControl
        }
        if self.alt {
            mask |= 1 << 19; // NSEventModifierFlagOption
        }
        if self.command {
            mask |= 1 << 20; // NSEventModifierFlagCommand
        }
        mask
    }

    pub(crate) fn caption(self) -> String {
        let mut parts = Vec::new();
        if self.ctrl {
            parts.push(if cfg!(target_os = "macos") { "⌃" } else { "Ctrl" });
        }
        if self.alt {
            parts.push(if cfg!(target_os = "macos") { "⌥" } else { "Alt" });
        }
        if self.shift {
            parts.push(if cfg!(target_os = "macos") { "⇧" } else { "Shift" });
        }
        if self.command {
            parts.push(if cfg!(target_os = "macos") { "⌘" } else { "Cmd" });
        }
        if parts.is_empty() {
            String::new()
        } else {
            format!("{} + Drag", parts.join(" "))
        }
    }
}

macro_rules! actions {
    ($($action:ident: $label:literal => [$($key:ident $(+ $modifier:ident)*),+];)*) => {
        #[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Hash, Serialize, Deserialize)]
        #[serde(rename_all = "snake_case")]
        pub(crate) enum ShortcutAction { $($action),* }

        impl ShortcutAction {
            pub(crate) const ALL: &'static [Self] = &[$(Self::$action),*];

            pub(crate) fn label(self) -> &'static str {
                match self { $(Self::$action => $label),* }
            }

            fn defaults(self) -> &'static [KeyboardShortcut] {
                $(#[allow(non_upper_case_globals)]
                const $action: &[KeyboardShortcut] = &[$(KeyboardShortcut::new(
                    Modifiers::NONE$(.plus(Modifiers::$modifier))*, Key::$key,
                )),+];)*
                match self { $(Self::$action => $action),* }
            }
        }
    };
}

actions! {
    MenuFiles: "Files menu" => [F + ALT];
    MenuMark: "Mark menu" => [M + ALT];
    MenuCommands: "Commands menu" => [C + ALT];
    MenuShow: "Show menu" => [S + ALT];
    MenuConfiguration: "Configuration menu" => [O + ALT];
    MenuHelp: "Help menu" => [H + ALT];
    Preferences: "Preferences..." => [Comma + COMMAND];
    SwitchPane: "Switch active panel" => [Tab];
    Up: "Cursor up" => [ArrowUp];
    Down: "Cursor down" => [ArrowDown];
    Left: "Thumbnail cursor left" => [ArrowLeft];
    Right: "Thumbnail cursor right" => [ArrowRight];
    SelectUp: "Extend selection up" => [ArrowUp + SHIFT];
    SelectDown: "Extend selection down" => [ArrowDown + SHIFT];
    SelectLeft: "Extend thumbnail selection left" => [ArrowLeft + SHIFT];
    SelectRight: "Extend thumbnail selection right" => [ArrowRight + SHIFT];
    PageUp: "Page up" => [PageUp];
    PageDown: "Page down" => [PageDown];
    FirstItem: "First item" => [Home];
    LastItem: "Last item" => [End];
    Activate: "Open selected item" => [Enter];
    Parent: "Parent" => [Backspace];
    ToggleSelection: "Toggle selection" => [Space];
    View: "View (Lister)" => [F3];
    Edit: "Edit" => [F4];
    NewFile: "New File..." => [F4 + SHIFT];
    Copy: "Copy" => [F5];
    Move: "Move" => [F6];
    Rename: "Rename In-Place..." => [F6 + SHIFT];
    NewFolder: "New Folder" => [F7];
    Find: "Find Files..." => [F7 + ALT, F + COMMAND + SHIFT];
    Delete: "Delete (Trash)" => [F8, Delete, Delete + COMMAND];
    DeletePermanently: "Delete Permanently" => [F8 + SHIFT, Delete + SHIFT];
    Pack: "Pack Archive..." => [F5 + ALT];
    Unpack: "Unpack Archive..." => [F9 + ALT];
    Refresh: "Refresh" => [R + COMMAND];
    NewTab: "New Tab" => [T + COMMAND];
    CloseTab: "Close Tab" => [W + COMMAND];
    Swap: "Swap Panels (Left <-> Right)" => [U + COMMAND];
    TargetEqualsSource: "Target = Source" => [Equals + COMMAND];
    Hotlist: "Directory Hotlist (Bookmarks)..." => [D + COMMAND];
    MultiRename: "Multi-Rename Tool..." => [M + COMMAND];
    QuickView: "Quick View Panel" => [Q + COMMAND];
    SelectAll: "Select All" => [A + COMMAND];
    Hidden: "Show Hidden Files" => [Period + COMMAND];
    Back: "Back" => [OpenBracket + COMMAND];
    Forward: "Forward" => [CloseBracket + COMMAND];
    SelectGroup: "Select group" => [Plus, Plus + SHIFT, Equals + SHIFT];
    UnselectGroup: "Unselect group" => [Minus];
    Thumbnails: "Thumbnails View" => [F1 + COMMAND + SHIFT];
    DetailedList: "Detailed List View" => [F2 + COMMAND + SHIFT];
    BriefList: "Brief List View" => [F3 + COMMAND + SHIFT];
    Branch: "Branch View (All Files)" => [B + COMMAND + SHIFT];
    Duplicates: "Find Duplicate Files..." => [D + COMMAND + SHIFT];
    Encode: "Encode / Decode (UUE, Base64)..." => [E + COMMAND + SHIFT];
    Properties: "Properties..." => [Enter + ALT];
    History: "History..." => [ArrowDown + ALT];
    RestoreSelection: "Restore Selection" => [Slash];
    Tree: "Directory Tree" => [T + COMMAND + SHIFT];
    Transfers: "Background Transfers" => [J + COMMAND + SHIFT];
    Ftp: "Remote connections" => [F2 + ALT];
    QuickFilter: "Quick Filter" => [S + COMMAND];
    VeloDropSend: "Send with VeloDrop..." => [V + COMMAND + SHIFT];
    WebDev: "Web Development..." => [W + COMMAND + SHIFT];
}

impl ShortcutAction {
    pub(crate) fn opens_menu(self) -> bool {
        matches!(
            self,
            Self::MenuFiles
                | Self::MenuMark
                | Self::MenuCommands
                | Self::MenuShow
                | Self::MenuConfiguration
                | Self::MenuHelp
        )
    }

    pub(crate) fn primary_caption(self, ctx: &Context, mappings: &ShortcutMappings) -> String {
        self.shortcuts(mappings)
            .find(|shortcut| custom_action(mappings, *shortcut).is_none_or(|action| action == self))
            .map_or_else(String::new, |shortcut| format_spaced_shortcut(ctx, &shortcut))
    }

    pub(crate) fn menu_key_label(self, mappings: &ShortcutMappings) -> Option<&'static str> {
        self.shortcuts(mappings)
            .find(|shortcut| custom_action(mappings, *shortcut).is_none_or(|action| action == self))
            .map(|shortcut| shortcut.logical_key.name())
    }

    pub(crate) fn caption(self, ctx: &Context, mappings: &ShortcutMappings) -> String {
        self.shortcuts(mappings)
            .filter(|shortcut| {
                custom_action(mappings, *shortcut).is_none_or(|action| action == self)
            })
            .map(|shortcut| format_spaced_shortcut(ctx, &shortcut))
            .collect::<Vec<_>>()
            .join(" / ")
    }

    fn shortcuts(self, mappings: &ShortcutMappings) -> impl Iterator<Item = KeyboardShortcut> + '_ {
        let custom = mappings.get(&self);
        let defaults = if custom.is_none() {
            self.defaults()
        } else {
            &[]
        };
        defaults.iter().copied().chain(
            custom
                .and_then(Option::as_ref)
                .and_then(ShortcutBinding::shortcut),
        )
    }

    pub(crate) fn matching(
        mappings: &ShortcutMappings,
        key: Key,
        modifiers: Modifiers,
    ) -> Option<Self> {
        let input = KeyboardShortcut::new(normalized(modifiers), key);
        custom_action(mappings, input).or_else(|| {
            Self::ALL
                .iter()
                .copied()
                .find(|action| !mappings.contains_key(action) && action.defaults().contains(&input))
        })
    }

    pub(crate) fn conflict(self, mappings: &ShortcutMappings) -> Option<Self> {
        self.shortcuts(mappings).find_map(|shortcut| {
            Self::ALL.iter().copied().find(|other| {
                *other != self
                    && other
                        .shortcuts(mappings)
                        .any(|candidate| candidate == shortcut)
            })
        })
    }

    pub(crate) fn repeats(self) -> bool {
        matches!(
            self,
            Self::Up
                | Self::Down
                | Self::Left
                | Self::Right
                | Self::SelectUp
                | Self::SelectDown
                | Self::SelectLeft
                | Self::SelectRight
                | Self::PageUp
                | Self::PageDown
                | Self::FirstItem
                | Self::LastItem
                | Self::ToggleSelection
        )
    }
}

fn format_spaced_shortcut(ctx: &Context, shortcut: &KeyboardShortcut) -> String {
    space_shortcut_caption(&ctx.format_shortcut(shortcut))
}

fn space_shortcut_caption(raw: &str) -> String {
    let mut out = String::with_capacity(raw.len() + 6);
    let mut chars = raw.chars().peekable();
    while let Some(ch) = chars.next() {
        if matches!(ch, '⌃' | '⌥' | '⇧' | '⌘') {
            out.push(ch);
            if let Some(&next) = chars.peek() {
                if next != ' ' {
                    out.push(' ');
                }
            }
        } else if ch == '+' && !out.is_empty() && chars.peek().is_some() {
            if !out.ends_with(' ') {
                out.push(' ');
            }
            out.push('+');
            if chars.peek() != Some(&' ') {
                out.push(' ');
            }
        } else {
            out.push(ch);
        }
    }
    out
}

fn custom_action(mappings: &ShortcutMappings, input: KeyboardShortcut) -> Option<ShortcutAction> {
    mappings.iter().find_map(|(&action, binding)| {
        (binding.as_ref().and_then(ShortcutBinding::shortcut) == Some(input)).then_some(action)
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn spaces_shortcut_modifiers_and_keys() {
        assert_eq!(space_shortcut_caption("⇧⌘F"), "⇧ ⌘ F");
        assert_eq!(space_shortcut_caption("⌥F5"), "⌥ F5");
        assert_eq!(space_shortcut_caption("⌘M"), "⌘ M");
        assert_eq!(space_shortcut_caption("F3"), "F3");
        assert_eq!(space_shortcut_caption("Ctrl+Shift+F"), "Ctrl + Shift + F");
    }

    #[test]
    fn drag_modifiers_default_to_shift_command_and_match_properly() {
        let mods = DragModifiers::default();
        assert!(mods.shift && mods.command && !mods.alt && !mods.ctrl);
        assert!(!mods.matches(Modifiers::NONE));
        assert!(!mods.matches(Modifiers::SHIFT));
        assert!(!mods.matches(Modifiers::COMMAND));
        assert!(mods.matches(Modifiers::SHIFT.plus(Modifiers::COMMAND)));
        assert_eq!(mods.macos_mask(), (1 << 17) | (1 << 20));
        if cfg!(target_os = "macos") {
            assert_eq!(mods.caption(), "⇧ ⌘ + Drag");
        }
        let empty = DragModifiers {
            shift: false,
            command: false,
            alt: false,
            ctrl: false,
        };
        assert!(empty.is_empty());
        assert!(!empty.matches(Modifiers::SHIFT.plus(Modifiers::COMMAND)));
        assert_eq!(empty.macos_mask(), 0);
        assert_eq!(empty.caption(), "");
    }
}
