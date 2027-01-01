use crate::core::fs_entry::{PaneViewMode, SortField, SortOrder};
use crate::core::multi_rename::MultiRenameConfig;
use crate::core::operations::OverwritePolicy;
use crate::storage::shortcuts::{DragModifiers, ShortcutMappings};
use serde::{Deserialize, Serialize};
use std::collections::BTreeMap;
use std::fs;
use std::path::PathBuf;

pub(crate) const DEFAULT_THEME: &str = "Windows Gray";

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct BookmarkEntry {
    pub title: String,
    pub path: PathBuf,
}

/// A user-defined external command, surfaced in the toolbar "User Commands" menu.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct UserCommand {
    pub title: String,
    pub command: String,
}

/// A saved Multi-Rename Tool configuration, recalled from the preset list.
#[derive(Debug, Clone, Serialize, Deserialize, Default)]
pub struct RenamePreset {
    pub name: String,
    pub config: MultiRenameConfig,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
pub struct SavedTab {
    pub path: PathBuf,
    pub locked: bool,
    pub sort_field: SortField,
    pub sort_order: SortOrder,
    #[serde(default)]
    pub view_mode: PaneViewMode,
    #[serde(default)]
    pub branch_view: bool,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum RemoteProtocol {
    Ftp,
    Ftps,
    FtpsImplicit,
    Sftp,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RemoteProfile {
    pub protocol: RemoteProtocol,
    pub host: String,
    pub port: u16,
    pub user: String,
    pub identity: String,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
pub enum UpdateProxy {
    #[default]
    Environment,
    Direct,
    Manual(String),
}

impl UpdateProxy {
    pub fn is_valid(&self) -> bool {
        let Self::Manual(address) = self else {
            return true;
        };
        let address = address.trim();
        let Some((_, authority)) = address.split_once("://") else {
            return false;
        };
        let authority = authority.strip_suffix('/').unwrap_or(authority);
        if authority.contains(['/', '\\', '@', '?', '#'])
            || address
                .chars()
                .any(|ch| ch.is_whitespace() || ch.is_control())
        {
            return false;
        }
        url::Url::parse(address).is_ok_and(|url| {
            matches!(url.scheme(), "http" | "https" | "socks5" | "socks5h")
                && url.has_host()
                && url.port() != Some(0)
        })
    }
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct AppConfig {
    pub language: String,
    pub theme: String,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub(crate) theme_colors: BTreeMap<String, ThemeCustomization>,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub(crate) shortcuts: ShortcutMappings,
    pub show_hidden: bool,
    pub dirs_first: bool,
    pub font_family: String,
    pub font_size: f32,
    pub external_editor: String,
    pub confirm_delete: bool,
    pub default_overwrite_policy: OverwritePolicy,
    pub default_background_transfer: bool,
    pub hide_window_on_drag: bool,
    pub(crate) drag_behind_modifiers: DragModifiers,
    pub show_command_line: bool,
    pub show_function_keys: bool,
    pub quick_view_at_startup: bool,
    pub left_tabs: Vec<SavedTab>,
    pub left_active_tab: usize,
    pub right_tabs: Vec<SavedTab>,
    pub right_active_tab: usize,
    pub left_pane_fraction: f32,
    pub hotlist: Vec<BookmarkEntry>,
    pub user_commands: Vec<UserCommand>,
    pub thumbnail_size: f32,
    pub show_tree: bool,
    pub separate_trees: bool,
    pub rename_presets: Vec<RenamePreset>,
    pub show_file_icons: bool,
    pub remote_profiles: Vec<RemoteProfile>,
    /// Explicit path/name of the VeloDrop CLI; empty means auto-detect
    /// (PATH, then the copy bundled in VeloDrop.app).
    pub velodrop_cli_path: String,
    /// Last VeloDrop recipient (device name or ip:port) used in the send dialog.
    pub velodrop_last_target: String,
    /// Static webdev preview port; 0 picks a free port.
    pub webdev_port: u16,
    /// Open the browser automatically when a dev server prints its URL.
    pub webdev_open_browser: bool,
    pub update_proxy: UpdateProxy,
    pub auto_check_updates: bool,
    pub skipped_update_version: Option<String>,
    pub column_ext: bool,
    pub column_size: bool,
    pub column_date: bool,
    pub column_attr: bool,
    pub column_ext_width: f32,
    pub column_size_width: f32,
    pub column_date_width: f32,
    pub column_attr_width: f32,
    pub column_name_width: f32,
}

#[derive(Debug, Clone, Default, PartialEq, Eq, Serialize, Deserialize)]
#[serde(default)]
pub(crate) struct ThemeCustomization {
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub(crate) interface: ColorOverrides,
    #[serde(skip_serializing_if = "BTreeMap::is_empty")]
    pub(crate) file_list: ColorOverrides,
}

pub(crate) type ColorOverrides = BTreeMap<ThemeColor, [u8; 3]>;

#[derive(Debug, Clone, Copy, PartialEq, Eq, PartialOrd, Ord, Serialize, Deserialize)]
#[serde(rename_all = "snake_case")]
pub(crate) enum ThemeColor {
    Background,
    Surface,
    Header,
    HighlightedHeader,
    HeaderText,
    SecondaryHeaderText,
    FocusedBackground,
    UnfocusedBackground,
    Text,
    SecondaryText,
    SelectedText,
    FolderText,
    ArchiveText,
    LinkText,
    HiddenText,
    Border,
    Accent,
}

impl Default for AppConfig {
    fn default() -> Self {
        let home = dirs::home_dir().unwrap_or_else(|| PathBuf::from("/"));
        let docs = home.join("Documents");
        let right_init = if docs.is_dir() { docs } else { home.clone() };
        let mut hotlist = vec![BookmarkEntry {
            title: "Home".to_string(),
            path: home.clone(),
        }];
        for name in ["Desktop", "Documents", "Downloads"] {
            let p = home.join(name);
            if p.is_dir() {
                hotlist.push(BookmarkEntry {
                    title: name.to_string(),
                    path: p,
                });
            }
        }
        if PathBuf::from("/Applications").is_dir() {
            hotlist.push(BookmarkEntry {
                title: "Applications".to_string(),
                path: PathBuf::from("/Applications"),
            });
        }

        // Default external editor: prefer VeloPad if installed, else open -t
        let default_editor = if PathBuf::from("/Applications/VeloPad.app").exists() {
            "VeloPad".to_string()
        } else {
            String::new()
        };

        Self {
            language: "auto".to_string(),
            theme: DEFAULT_THEME.to_string(),
            theme_colors: BTreeMap::new(),
            shortcuts: ShortcutMappings::new(),
            show_hidden: false,
            dirs_first: true,
            font_family: "System Monospace".to_string(),
            font_size: 13.0,
            external_editor: default_editor,
            confirm_delete: true,
            default_overwrite_policy: OverwritePolicy::default(),
            default_background_transfer: false,
            hide_window_on_drag: true,
            drag_behind_modifiers: DragModifiers::default(),
            show_command_line: true,
            show_function_keys: true,
            quick_view_at_startup: false,
            left_tabs: vec![SavedTab {
                path: home,
                locked: false,
                sort_field: SortField::Name,
                sort_order: SortOrder::Ascending,
                view_mode: PaneViewMode::List,
                branch_view: false,
            }],
            left_active_tab: 0,
            right_tabs: vec![SavedTab {
                path: right_init,
                locked: false,
                sort_field: SortField::Name,
                sort_order: SortOrder::Ascending,
                view_mode: PaneViewMode::List,
                branch_view: false,
            }],
            right_active_tab: 0,
            left_pane_fraction: 0.5,
            hotlist,
            user_commands: Vec::new(),
            thumbnail_size: 96.0,
            show_tree: false,
            separate_trees: false,
            rename_presets: Vec::new(),
            show_file_icons: true,
            remote_profiles: Vec::new(),
            velodrop_cli_path: String::new(),
            velodrop_last_target: String::new(),
            webdev_port: 0,
            webdev_open_browser: true,
            update_proxy: UpdateProxy::default(),
            auto_check_updates: true,
            skipped_update_version: None,
            column_ext: true,
            column_size: true,
            column_date: true,
            column_attr: true,
            column_ext_width: 52.0,
            column_size_width: 78.0,
            column_date_width: 112.0,
            column_attr_width: 78.0,
            column_name_width: 0.0,
        }
    }
}

pub fn config_dir() -> PathBuf {
    dirs::config_dir()
        .unwrap_or_else(|| PathBuf::from("."))
        .join("VeloCommand")
}

pub fn config_path() -> PathBuf {
    config_dir().join("config.json")
}

pub fn load_config() -> AppConfig {
    let p = config_path();
    if let Ok(text) = fs::read_to_string(&p) {
        if let Ok(cfg) = serde_json::from_str::<AppConfig>(&text) {
            return cfg;
        }
    }
    AppConfig::default()
}

pub fn save_config(cfg: &AppConfig) {
    let dir = config_dir();
    let _ = fs::create_dir_all(&dir);
    let p = config_path();
    let tmp = p.with_extension("json.tmp");
    if let Ok(json) = serde_json::to_string_pretty(cfg) {
        if fs::write(&tmp, json).is_ok() {
            let _ = fs::rename(&tmp, &p);
        }
    }
}
