use crate::core::operations::OverwritePolicy;
use crate::i18n::{tr, Lang};
use crate::storage::config::{
    AppConfig, ColorOverrides, RemoteProfile, RemoteProtocol, ThemeColor, UpdateProxy,
};
use crate::storage::shortcuts::{ShortcutAction, ShortcutBinding};
use crate::ui::dialogs::{dialog_buttons, dialog_window};
use crate::ui::fonts::monospace_font_names;
use crate::ui::icons::{paint_icon, IconKind};
use crate::ui::theme::{
    default_file_list_palette, interface_palette, palette_by_name, ThemePalette, THEME_NAMES,
};
use egui::{Context, RichText, Ui};

#[derive(Clone, Copy, PartialEq, Eq, Default)]
enum Category {
    #[default]
    Appearance,
    FileList,
    Columns,
    Panels,
    Operations,
    Editor,
    Connections,
    Shortcuts,
}

impl Category {
    const ALL: [Self; 8] = [
        Self::Appearance,
        Self::FileList,
        Self::Columns,
        Self::Panels,
        Self::Operations,
        Self::Editor,
        Self::Connections,
        Self::Shortcuts,
    ];

    fn presentation(self) -> (&'static str, IconKind) {
        match self {
            Self::Appearance => ("Appearance", IconKind::Settings),
            Self::FileList => ("File list", IconKind::ViewBrief),
            Self::Columns => ("Columns", IconKind::ViewFull),
            Self::Panels => ("Panels and navigation", IconKind::EqualPanes),
            Self::Operations => ("File operations", IconKind::SwapPanes),
            Self::Editor => ("Viewer and editor", IconKind::FileDoc),
            Self::Connections => ("Connections", IconKind::Drive),
            Self::Shortcuts => ("Keyboard shortcuts", IconKind::Settings),
        }
    }

    /// Copy a category, optionally limiting it to fields changed since the window opened.
    fn copy(
        self,
        source: &AppConfig,
        baseline: Option<&AppConfig>,
        destination: &mut AppConfig,
    ) -> bool {
        let mut changed = false;
        macro_rules! fields {
            ($($field:ident),+ $(,)?) => {{$(
                if baseline.is_none_or(|baseline| source.$field != baseline.$field)
                    && destination.$field != source.$field
                {
                    destination.$field.clone_from(&source.$field);
                    changed = true;
                }
            )+}};
        }
        match self {
            Self::Appearance => fields!(language, theme, theme_colors, font_family, font_size),
            Self::FileList => fields!(show_hidden, dirs_first, show_file_icons, thumbnail_size),
            Self::Columns => fields!(
                column_name_width,
                column_ext,
                column_ext_width,
                column_size,
                column_size_width,
                column_date,
                column_date_width,
                column_attr,
                column_attr_width,
            ),
            Self::Panels => fields!(
                show_tree,
                separate_trees,
                show_command_line,
                show_function_keys
            ),
            Self::Operations => fields!(
                confirm_delete,
                default_overwrite_policy,
                default_background_transfer,
                hide_window_on_drag
            ),
            Self::Editor => fields!(external_editor, quick_view_at_startup),
            Self::Connections => fields!(
                remote_profiles,
                update_proxy,
                auto_check_updates,
                velodrop_cli_path,
                webdev_port,
                webdev_open_browser
            ),
            Self::Shortcuts => fields!(shortcuts, drag_behind_modifiers),
        }
        changed
    }
}

pub struct SettingsWindow {
    category: Category,
    baseline: AppConfig,
    draft: AppConfig,
    default_settings: AppConfig,
    selected_profile: Option<usize>,
    shortcut_capture: Option<ShortcutAction>,
    shortcut_conflict: Option<ShortcutAction>,
}

#[derive(Default)]
pub struct SettingsResult {
    pub close: bool,
    pub changed: bool,
    pub refresh_listing: bool,
}

impl SettingsWindow {
    pub fn new(config: &AppConfig) -> Self {
        Self {
            category: Category::default(),
            baseline: config.clone(),
            draft: config.clone(),
            default_settings: AppConfig::default(),
            selected_profile: None,
            shortcut_capture: None,
            shortcut_conflict: None,
        }
    }

    fn apply(&mut self, config: &mut AppConfig) -> SettingsResult {
        let (hidden, dirs_first) = (config.show_hidden, config.dirs_first);
        let mut changed = false;
        for category in Category::ALL {
            changed |= category.copy(&self.draft, Some(&self.baseline), config);
        }
        self.baseline = config.clone();
        self.draft = config.clone();
        SettingsResult {
            changed,
            refresh_listing: hidden != config.show_hidden || dirs_first != config.dirs_first,
            ..SettingsResult::default()
        }
    }

    fn can_apply(&self) -> bool {
        self.shortcut_capture.is_none()
            && self.draft.update_proxy.is_valid()
            && self
                .draft
                .remote_profiles
                .iter()
                .all(|profile| !profile.host.trim().is_empty() && profile.port != 0)
    }

    pub(super) fn capture_shortcut(&mut self, ctx: &Context) -> bool {
        let Some(action) = self.shortcut_capture else {
            return false;
        };
        let event = ctx.input_mut(|input| {
            let index = input.events.iter().position(|event| {
                matches!(
                    event,
                    egui::Event::Key {
                        pressed: true,
                        repeat: false,
                        ..
                    }
                )
            })?;
            Some(input.events.remove(index))
        });
        if let Some(egui::Event::Key { key, modifiers, .. }) = event {
            self.shortcut_capture = None;
            if key != egui::Key::Escape {
                let previous = self
                    .draft
                    .shortcuts
                    .insert(action, Some(ShortcutBinding::new(key, modifiers)));
                self.shortcut_conflict = action.conflict(&self.draft.shortcuts);
                if self.shortcut_conflict.is_some() {
                    if let Some(previous) = previous {
                        self.draft.shortcuts.insert(action, previous);
                    } else {
                        self.draft.shortcuts.remove(&action);
                    }
                }
            }
        }
        true
    }

    pub fn show(
        &mut self,
        ctx: &Context,
        config: &mut AppConfig,
        lang: Lang,
        palette: &ThemePalette,
    ) -> SettingsResult {
        let label = |key| tr(lang, key);
        let mut open = true;
        let mut result = SettingsResult::default();
        dialog_window(ctx, label("Preferences..."))
            .id(egui::Id::new("settings_window"))
            .open(&mut open)
            .collapsible(false)
            .auto_sized()
            .default_width(720.0)
            .min_width(720.0)
            .show(ctx, |ui| {
                let category_width = 184.0;
                let max_content_height = (ctx.screen_rect().height() - 160.0).clamp(160.0, 440.0);
                ui.horizontal_top(|ui| {
                    ui.allocate_ui_with_layout(
                        egui::vec2(category_width, 0.0),
                        egui::Layout::top_down(egui::Align::Min),
                        |ui| {
                            ui.set_width(category_width);
                            ui.spacing_mut().item_spacing.y = 3.0;
                            for category in Category::ALL {
                                let (title, icon) = category.presentation();
                                ui.horizontal(|ui| {
                                    let (rect, _) = ui.allocate_exact_size(
                                        egui::Vec2::splat(16.0),
                                        egui::Sense::hover(),
                                    );
                                    let color = if category == self.category {
                                        palette.accent
                                    } else {
                                        palette.muted_fg
                                    };
                                    paint_icon(ui.painter(), rect, icon, color, palette.accent);
                                    if ui
                                        .add_sized(
                                            [category_width - 24.0, 25.0],
                                            egui::Button::new(label(title))
                                                .selected(category == self.category),
                                        )
                                        .clicked()
                                    {
                                        self.category = category;
                                        self.shortcut_capture = None;
                                        self.shortcut_conflict = None;
                                    }
                                });
                            }
                        },
                    );
                    ui.add_space(10.0);
                    let details_width = ui.available_width();
                    ui.vertical(|ui| {
                        ui.set_width(details_width);
                        ui.heading(label(self.category.presentation().0));
                        ui.add_space(8.0);
                        egui::ScrollArea::vertical()
                            .id_salt(self.category.presentation().0)
                            .max_height(max_content_height)
                            .auto_shrink([false, true])
                            .show(ui, |ui| self.show_category(ui, lang, palette));
                    });
                });
                dialog_buttons(ui, |ui| {
                    if self.category != Category::Connections
                        && ui.button(label("Reset this category")).clicked()
                    {
                        self.category
                            .copy(&self.default_settings, None, &mut self.draft);
                        self.shortcut_capture = None;
                        self.shortcut_conflict = None;
                    }
                    ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                        if ui
                            .add_enabled(self.can_apply(), egui::Button::new(label("OK")))
                            .clicked()
                        {
                            result = self.apply(config);
                            result.close = true;
                        }
                        if ui.button(label("Cancel")).clicked() {
                            result.close = true;
                        }
                        if ui
                            .add_enabled(self.can_apply(), egui::Button::new(label("Apply")))
                            .clicked()
                        {
                            result = self.apply(config);
                        }
                    });
                });
            });
        result.close |= !open;
        result
    }

    fn show_category(&mut self, ui: &mut Ui, lang: Lang, palette: &ThemePalette) {
        let t = |key| tr(lang, key);
        let cfg = &mut self.draft;
        match self.category {
            Category::Appearance => {
                ui.label(RichText::new(t("Interface")).strong());
                egui::Grid::new("settings_interface")
                    .num_columns(2)
                    .spacing([14.0, 10.0])
                    .show(ui, |ui| {
                        ui.label(t("Language"));
                        let options = crate::i18n::language_options(lang);
                        let current = options
                            .iter()
                            .find(|(code, _)| cfg.language == *code)
                            .map_or(t("Follow macOS"), |(_, name)| *name);
                        egui::ComboBox::from_id_salt("settings_language")
                            .selected_text(current)
                            .show_ui(ui, |ui| {
                                for (code, caption) in options {
                                    ui.selectable_value(
                                        &mut cfg.language,
                                        code.to_string(),
                                        caption,
                                    );
                                }
                            });
                        ui.end_row();
                        ui.label(t("Theme"));
                        egui::ComboBox::from_id_salt("settings_theme")
                            .selected_text(&cfg.theme)
                            .show_ui(ui, |ui| {
                                for &theme in THEME_NAMES {
                                    ui.horizontal(|ui| {
                                        let palette = interface_palette(cfg, theme);
                                        let (rect, _) = ui.allocate_exact_size(
                                            egui::vec2(24.0, 15.0),
                                            egui::Sense::hover(),
                                        );
                                        ui.painter().rect_filled(rect, 4.0, palette.panel_bg);
                                        ui.painter().rect_stroke(
                                            rect,
                                            4.0,
                                            egui::Stroke::new(1.0_f32, palette.border),
                                        );
                                        ui.painter().circle_filled(
                                            rect.center(),
                                            4.0,
                                            palette.accent,
                                        );
                                        ui.selectable_value(
                                            &mut cfg.theme,
                                            theme.to_string(),
                                            theme,
                                        );
                                    });
                                }
                            });
                        ui.end_row();
                        ui.label(t("Font family"));
                        egui::ComboBox::from_id_salt("settings_font")
                            .selected_text(&cfg.font_family)
                            .show_ui(ui, |ui| {
                                for font in monospace_font_names() {
                                    ui.selectable_value(&mut cfg.font_family, font.clone(), font);
                                }
                            });
                        ui.end_row();
                        ui.label(t("Font size"));
                        ui.add(
                            egui::Slider::new(&mut cfg.font_size, 10.0..=20.0)
                                .step_by(0.5)
                                .suffix(" pt"),
                        );
                        ui.end_row();
                    });
                ui.add_space(10.0);
                show_theme_colors(ui, cfg, lang);
            }
            Category::FileList => {
                ui.checkbox(&mut cfg.show_hidden, t("Show Hidden Files"));
                ui.checkbox(&mut cfg.dirs_first, t("Folders First"));
                ui.checkbox(&mut cfg.show_file_icons, t("Show file list icons"));
                if cfg.show_file_icons {
                    ui.horizontal_wrapped(|ui| {
                        for (icon, label) in [
                            (IconKind::Folder, "Folder"),
                            (IconKind::FileDoc, "Document"),
                            (IconKind::FileImage, "Image"),
                            (IconKind::FileArchive, "Archive"),
                        ] {
                            let (rect, _) = ui
                                .allocate_exact_size(egui::Vec2::splat(16.0), egui::Sense::hover());
                            paint_icon(ui.painter(), rect, icon, palette.file_fg, palette.accent);
                            ui.label(t(label));
                        }
                    });
                }
                ui.separator();
                ui.label(t("Thumbnail size"));
                ui.add(
                    egui::Slider::new(&mut cfg.thumbnail_size, 48.0..=256.0)
                        .step_by(1.0)
                        .suffix(" px"),
                );
            }
            Category::Columns => {
                egui::Grid::new("settings_columns")
                    .num_columns(2)
                    .spacing([14.0, 8.0])
                    .show(ui, |ui| {
                        ui.strong(t("Column"));
                        ui.strong(t("Width"));
                        ui.end_row();
                        ui.label(t("Name"));
                        ui.horizontal(|ui| {
                            let mut auto = cfg.column_name_width <= 0.0;
                            let mut width = if auto { 400.0 } else { cfg.column_name_width };
                            if ui.checkbox(&mut auto, t("Automatic width")).changed() {
                                cfg.column_name_width = if auto { 0.0 } else { width };
                            }
                            if ui
                                .add_enabled(
                                    !auto,
                                    egui::Slider::new(&mut width, 110.0..=1200.0)
                                        .step_by(1.0)
                                        .suffix(" px"),
                                )
                                .changed()
                            {
                                cfg.column_name_width = width;
                            }
                        });
                        ui.end_row();
                        for (title, visible, width, max) in [
                            (
                                "Extension",
                                &mut cfg.column_ext,
                                &mut cfg.column_ext_width,
                                180.0,
                            ),
                            (
                                "Size",
                                &mut cfg.column_size,
                                &mut cfg.column_size_width,
                                180.0,
                            ),
                            (
                                "Modified",
                                &mut cfg.column_date,
                                &mut cfg.column_date_width,
                                180.0,
                            ),
                            (
                                "Attributes",
                                &mut cfg.column_attr,
                                &mut cfg.column_attr_width,
                                240.0,
                            ),
                        ] {
                            ui.checkbox(visible, t(title));
                            ui.add_enabled(
                                *visible,
                                egui::Slider::new(width, 40.0..=max)
                                    .step_by(1.0)
                                    .suffix(" px"),
                            );
                            ui.end_row();
                        }
                    });
            }
            Category::Panels => {
                ui.checkbox(&mut cfg.show_tree, t("Show directory tree"));
                ui.indent("separate_trees", |ui| {
                    ui.add_enabled(
                        cfg.show_tree,
                        egui::Checkbox::new(&mut cfg.separate_trees, t("Separate directory trees")),
                    );
                });
                ui.separator();
                ui.checkbox(&mut cfg.show_command_line, t("Show command line"));
                ui.checkbox(&mut cfg.show_function_keys, t("Show F3–F8 button bar"));
            }
            Category::Operations => {
                ui.checkbox(&mut cfg.confirm_delete, t("Confirm before moving to Trash"));
                ui.separator();
                ui.label(t("Default action for existing files"));
                for (policy, text) in [
                    (OverwritePolicy::Overwrite, "Overwrite"),
                    (OverwritePolicy::Skip, "Skip"),
                    (OverwritePolicy::AutoRename, "Auto-rename"),
                ] {
                    ui.radio_value(&mut cfg.default_overwrite_policy, policy, t(text));
                }
                ui.add_space(8.0);
                ui.checkbox(
                    &mut cfg.default_background_transfer,
                    t("Run copy and move in the background by default"),
                );
                if cfg!(target_os = "macos") {
                    let caption = cfg.drag_behind_modifiers.caption();
                    let label = if caption.is_empty() {
                        t("Send window behind other apps while dragging files").to_string()
                    } else {
                        format!(
                            "{} ({})",
                            t("Send window behind other apps while dragging files"),
                            caption
                        )
                    };
                    ui.checkbox(&mut cfg.hide_window_on_drag, label);
                }
            }
            Category::Editor => {
                ui.label(t("External editor (F4)"));
                ui.add(
                    egui::TextEdit::singleline(&mut cfg.external_editor)
                        .desired_width(340.0)
                        .hint_text(t("Blank uses the default macOS text editor")),
                );
                ui.add_space(8.0);
                ui.checkbox(
                    &mut cfg.quick_view_at_startup,
                    t("Open the Quick View panel at startup"),
                );
            }
            Category::Connections => self.show_connections(ui, lang),
            Category::Shortcuts => self.show_shortcuts(ui, lang),
        }
    }

    fn show_shortcuts(&mut self, ui: &mut Ui, lang: Lang) {
        let t = |key| tr(lang, key);
        if let Some(action) = self.shortcut_capture {
            ui.label(crate::i18n::message(
                lang,
                "Press a shortcut for {0}. Esc cancels.",
                &[t(action.label())],
            ));
        } else if let Some(action) = self.shortcut_conflict {
            ui.colored_label(
                ui.visuals().error_fg_color,
                crate::i18n::message(
                    lang,
                    "This shortcut is already assigned to {0}.",
                    &[t(action.label())],
                ),
            );
        } else {
            ui.label(t("Click a shortcut to change it."));
        }
        let row_width = (ui.available_width() - 12.0).max(200.0);
        let name_width = row_width * 0.43;
        let key_width = row_width * 0.35;
        for &action in ShortcutAction::ALL {
            ui.push_id(action, |ui| {
                ui.horizontal(|ui| {
                    let label = t(action.label());
                    ui.add_sized([name_width, 23.0], egui::Label::new(label).truncate())
                        .on_hover_text(label);
                    let current = action.caption(ui.ctx(), &self.draft.shortcuts);
                    let key = if self.shortcut_capture == Some(action) {
                        t("Press keys…")
                    } else if current.is_empty() {
                        t("Unassigned")
                    } else {
                        &current
                    };
                    if ui
                        .add_sized([key_width, 23.0], egui::Button::new(key).truncate())
                        .on_hover_text(key)
                        .clicked()
                    {
                        self.shortcut_capture = Some(action);
                        self.shortcut_conflict = None;
                    }
                    if ui
                        .add_enabled(!current.is_empty(), egui::Button::new(t("Clear")))
                        .clicked()
                    {
                        self.draft.shortcuts.insert(action, None);
                        self.shortcut_capture = None;
                        self.shortcut_conflict = None;
                    }
                });
            });
        }
        if cfg!(target_os = "macos") {
            ui.separator();
            ui.horizontal(|ui| {
                let label = t("Send window behind while dragging");
                ui.add_sized([name_width, 23.0], egui::Label::new(label).truncate())
                    .on_hover_text(label);
                let mods = &mut self.draft.drag_behind_modifiers;
                ui.horizontal(|ui| {
                    ui.set_min_width(key_width);
                    ui.toggle_value(&mut mods.shift, "⇧");
                    ui.toggle_value(&mut mods.command, "⌘");
                    ui.toggle_value(&mut mods.alt, "⌥");
                    ui.toggle_value(&mut mods.ctrl, "⌃");
                    ui.label("+ Drag");
                });
                if ui
                    .add_enabled(!mods.is_empty(), egui::Button::new(t("Clear")))
                    .clicked()
                {
                    mods.shift = false;
                    mods.command = false;
                    mods.alt = false;
                    mods.ctrl = false;
                }
            });
        }
    }

    fn show_connections(&mut self, ui: &mut Ui, lang: Lang) {
        let t = |key| tr(lang, key);
        ui.checkbox(
            &mut self.draft.auto_check_updates,
            t("Check for updates on startup"),
        );
        let proxy = &mut self.draft.update_proxy;
        let mode = match proxy {
            UpdateProxy::Environment => "Use environment settings",
            UpdateProxy::Direct => "No proxy",
            UpdateProxy::Manual(_) => "Manual proxy",
        };
        ui.strong(t("Update check proxy"));
        egui::ComboBox::from_id_salt("settings_update_proxy")
            .selected_text(t(mode))
            .show_ui(ui, |ui| {
                for (name, value) in [
                    ("Use environment settings", UpdateProxy::Environment),
                    ("No proxy", UpdateProxy::Direct),
                    ("Manual proxy", UpdateProxy::Manual(String::new())),
                ] {
                    if ui.selectable_label(name == mode, t(name)).clicked() && name != mode {
                        *proxy = value;
                    }
                }
            });
        if let UpdateProxy::Manual(address) = proxy {
            ui.horizontal(|ui| {
                ui.label(t("Proxy URL"));
                ui.add(
                    egui::TextEdit::singleline(address)
                        .desired_width(275.0)
                        .hint_text("http://proxy.example:8080"),
                );
            });
            if !proxy.is_valid() {
                ui.colored_label(
                    ui.visuals().error_fg_color,
                    t("Enter an HTTP, HTTPS, or SOCKS5 proxy URL without credentials."),
                );
            }
        }
        ui.separator();

        ui.strong(t("VeloDrop"));
        ui.horizontal(|ui| {
            ui.label(t("velodrop CLI path"));
            ui.add(
                egui::TextEdit::singleline(&mut self.draft.velodrop_cli_path)
                    .desired_width(320.0)
                    .hint_text(t("Auto-detected if empty")),
            );
        });
        ui.label(
            RichText::new(
                t("Used to send files to nearby devices and control the VeloDrop daemon."),
            )
            .small()
            .weak(),
        );
        ui.separator();

        ui.strong(t("Web Development"));
        ui.horizontal(|ui| {
            ui.label(t("Static preview port"));
            ui.add(
                egui::DragValue::new(&mut self.draft.webdev_port).range(0..=u16::MAX),
            );
            ui.label(RichText::new(t("0 = auto")).small().weak());
        });
        ui.checkbox(
            &mut self.draft.webdev_open_browser,
            t("Open browser when a dev server URL is detected"),
        );
        ui.separator();

        let profiles = &mut self.draft.remote_profiles;
        ui.horizontal_wrapped(|ui| {
            let current = self.selected_profile.and_then(|i| profiles.get(i));
            let title = current.map_or_else(
                || t("Saved connections").into(),
                |p| format!("{} · {}:{}", tr(lang, p.protocol.name()), p.host, p.port),
            );
            egui::ComboBox::from_id_salt("settings_profiles")
                .selected_text(title)
                .show_ui(ui, |ui| {
                    for (index, profile) in profiles.iter().enumerate() {
                        let label = format!(
                            "{} · {}@{}:{}",
                            tr(lang, profile.protocol.name()),
                            profile.user,
                            profile.host,
                            profile.port
                        );
                        ui.selectable_value(&mut self.selected_profile, Some(index), label);
                    }
                });
            if ui.button(t("Add connection")).clicked() {
                self.selected_profile = Some(profiles.len());
                profiles.push(RemoteProfile {
                    protocol: RemoteProtocol::Sftp,
                    host: String::new(),
                    port: 22,
                    user: String::new(),
                    identity: String::new(),
                });
            }
        });
        let Some(index) = self.selected_profile else {
            return;
        };
        let Some(profile) = profiles.get_mut(index) else {
            return;
        };
        ui.add_space(8.0);
        egui::Grid::new("settings_profile_editor")
            .num_columns(2)
            .spacing([14.0, 8.0])
            .show(ui, |ui| {
                ui.label(t("Protocol"));
                let previous = profile.protocol;
                egui::ComboBox::from_id_salt("settings_protocol")
                    .selected_text(tr(lang, profile.protocol.name()))
                    .show_ui(ui, |ui| {
                        for protocol in [
                            RemoteProtocol::Ftp,
                            RemoteProtocol::Ftps,
                            RemoteProtocol::FtpsImplicit,
                            RemoteProtocol::Sftp,
                        ] {
                            ui.selectable_value(
                                &mut profile.protocol,
                                protocol,
                                tr(lang, protocol.name()),
                            );
                        }
                    });
                if profile.protocol != previous && profile.port.to_string() == previous.port() {
                    profile.port = profile.protocol.port().parse().unwrap_or(profile.port);
                }
                ui.end_row();
                ui.label(t("Host"));
                ui.text_edit_singleline(&mut profile.host);
                ui.end_row();
                ui.label(t("Port"));
                ui.add(egui::DragValue::new(&mut profile.port).range(1..=u16::MAX));
                ui.end_row();
                ui.label(t("User"));
                ui.text_edit_singleline(&mut profile.user);
                ui.end_row();
                if profile.protocol == RemoteProtocol::Sftp {
                    ui.label(t("SSH key file"));
                    ui.text_edit_singleline(&mut profile.identity);
                    ui.end_row();
                }
            });
        if profile.host.trim().is_empty() {
            ui.colored_label(
                ui.visuals().error_fg_color,
                t("Enter a hostname before applying."),
            );
        }
        ui.add_space(8.0);
        if ui.button(t("Remove saved connection")).clicked() {
            profiles.remove(index);
            self.selected_profile = None;
        }
    }
}

fn show_theme_colors(ui: &mut Ui, config: &mut AppConfig, lang: Lang) {
    use ThemeColor::*;
    let preset = palette_by_name(&config.theme);
    ui.push_id(preset.name, |ui| {
        ui.horizontal(|ui| {
            ui.strong(tr(lang, "Theme colors"));
            if ui
                .add_enabled(
                    config.theme_colors.contains_key(preset.name),
                    egui::Button::new(tr(lang, "Restore theme colors")),
                )
                .clicked()
            {
                config.theme_colors.remove(preset.name);
            }
        });
        let mut colors = config.theme_colors.remove(preset.name).unwrap_or_default();
        egui::CollapsingHeader::new(tr(lang, "Interface"))
            .id_salt("interface_colors")
            .show(ui, |ui| {
                edit_colors(
                    ui,
                    lang,
                    preset.clone(),
                    &mut colors.interface,
                    &[
                        (Background, "App background"),
                        (Surface, "Dialog and menu background"),
                        (Header, "Controls and inactive tabs"),
                        (HighlightedHeader, "Active tab background"),
                        (HeaderText, "Active tab text"),
                        (SecondaryHeaderText, "Toolbar and path text"),
                        (FocusedBackground, "Selection background"),
                        (Text, "Text color"),
                        (SecondaryText, "Secondary text"),
                        (Border, "Border color"),
                        (Accent, "Accent color"),
                    ],
                );
            });
        egui::CollapsingHeader::new(tr(lang, "File list"))
            .id_salt("file_list_colors")
            .show(ui, |ui| {
                edit_colors(
                    ui,
                    lang,
                    default_file_list_palette(&preset),
                    &mut colors.file_list,
                    &[
                        (Background, "List background"),
                        (Surface, "Alternating row background"),
                        (Header, "Column header background"),
                        (HighlightedHeader, "Hovered header background"),
                        (FocusedBackground, "Selection background"),
                        (UnfocusedBackground, "Inactive selection background"),
                        (Text, "File name color"),
                        (SecondaryText, "Column header and details text"),
                        (SelectedText, "Selected file text"),
                        (FolderText, "Folder name color"),
                        (ArchiveText, "Archive name color"),
                        (LinkText, "Symbolic link name color"),
                        (HiddenText, "Hidden file name color"),
                        (Border, "Border color"),
                        (Accent, "Accent color"),
                    ],
                );
            });
        if !colors.interface.is_empty() || !colors.file_list.is_empty() {
            config.theme_colors.insert(preset.name.into(), colors);
        }
    });
}

fn edit_colors(
    ui: &mut Ui,
    lang: Lang,
    mut defaults: ThemePalette,
    colors: &mut ColorOverrides,
    roles: &[(ThemeColor, &'static str)],
) {
    egui::Grid::new("color_grid")
        .spacing([16.0, 5.0])
        .show(ui, |ui| {
            for &(role, label) in roles {
                let original = *defaults.color_mut(role);
                let default = [original.r(), original.g(), original.b()];
                let mut color = colors.get(&role).copied().unwrap_or(default);
                ui.label(tr(lang, label));
                if ui.color_edit_button_srgb(&mut color).changed() {
                    if color == default {
                        colors.remove(&role);
                    } else {
                        colors.insert(role, color);
                    }
                }
                ui.end_row();
            }
        });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::ui::theme::file_list_palette;

    #[test]
    fn captures_persists_and_resets_shortcuts_without_overwriting_conflicts() {
        use egui::{Key, Modifiers};
        let mut config = AppConfig::default();
        let mut window = SettingsWindow::new(&config);
        let ctx = Context::default();
        let capture = |window: &mut SettingsWindow, key, modifiers| {
            window.shortcut_capture = Some(ShortcutAction::View);
            let input = egui::RawInput {
                events: vec![egui::Event::Key {
                    key,
                    physical_key: None,
                    pressed: true,
                    repeat: false,
                    modifiers,
                }],
                ..Default::default()
            };
            let _ = ctx.run(input, |ctx| assert!(window.capture_shortcut(ctx)));
        };
        capture(&mut window, Key::F5, Modifiers::NONE);
        assert_eq!(window.shortcut_conflict, Some(ShortcutAction::Copy));
        assert!(!window.apply(&mut config).changed);
        capture(&mut window, Key::K, Modifiers::COMMAND);
        assert_eq!(window.shortcut_conflict, None);
        assert!(config.shortcuts.is_empty());
        assert!(window.apply(&mut config).changed);

        let saved = serde_json::to_string(&config).unwrap();
        let mut restored: AppConfig = serde_json::from_str(&saved).unwrap();
        assert_eq!(
            ShortcutAction::matching(&restored.shortcuts, Key::K, Modifiers::COMMAND),
            Some(ShortcutAction::View)
        );
        assert_eq!(
            ShortcutAction::matching(&restored.shortcuts, Key::F3, Modifiers::NONE),
            None
        );
        Category::Shortcuts.copy(&window.default_settings, None, &mut window.draft);
        assert!(window.apply(&mut restored).changed);
        assert_eq!(
            ShortcutAction::matching(&restored.shortcuts, Key::F3, Modifiers::NONE),
            Some(ShortcutAction::View)
        );
    }

    #[test]
    fn applies_persists_and_restores_colors_per_theme() {
        let mut config = AppConfig::default();
        let mut window = SettingsWindow::new(&config);
        let theme = config.theme.clone();
        let original_list = file_list_palette(&config).panel_bg;
        let original_app = interface_palette(&config, &theme).accent;
        let overrides = window.draft.theme_colors.entry(theme.clone()).or_default();
        overrides
            .interface
            .insert(ThemeColor::Accent, [20, 70, 130]);
        overrides
            .file_list
            .insert(ThemeColor::Background, [230, 240, 250]);
        window
            .draft
            .theme_colors
            .entry("Commander Dark".to_string())
            .or_default()
            .file_list
            .insert(ThemeColor::Background, [20, 30, 40]);
        assert_eq!(file_list_palette(&config).panel_bg, original_list);
        assert!(window.apply(&mut config).changed);
        assert_eq!(
            interface_palette(&config, &theme).accent,
            egui::Color32::from_rgb(20, 70, 130)
        );
        assert_eq!(
            file_list_palette(&config).panel_bg,
            egui::Color32::from_rgb(230, 240, 250)
        );

        let saved = serde_json::to_string(&config).unwrap();
        let mut config: AppConfig = serde_json::from_str(&saved).unwrap();
        config.theme = "Commander Dark".to_string();
        assert_eq!(
            file_list_palette(&config).panel_bg,
            egui::Color32::from_rgb(20, 30, 40)
        );
        config.theme.clone_from(&theme);
        let mut window = SettingsWindow::new(&config);
        let ctx = Context::default();
        let render = |draft: &mut AppConfig, events| {
            ctx.run(
                egui::RawInput {
                    events,
                    ..Default::default()
                },
                |ctx| {
                    egui::CentralPanel::default()
                        .show(ctx, |ui| show_theme_colors(ui, draft, Lang::En));
                },
            )
        };
        render(&mut window.draft, vec![]);
        let output = render(&mut window.draft, vec![]);
        let pos = output
            .shapes
            .iter()
            .find_map(|shape| match &shape.shape {
                egui::Shape::Text(text) if text.galley.job.text == "Restore theme colors" => {
                    Some(text.galley.rect.translate(text.pos.to_vec2()).center())
                }
                _ => None,
            })
            .expect("theme editor should show a restore button");
        let click = |pressed| egui::Event::PointerButton {
            pos,
            pressed,
            button: egui::PointerButton::Primary,
            modifiers: egui::Modifiers::NONE,
        };
        render(
            &mut window.draft,
            vec![egui::Event::PointerMoved(pos), click(true)],
        );
        render(&mut window.draft, vec![click(false)]);
        assert!(window.apply(&mut config).changed);
        assert_eq!(interface_palette(&config, &theme).accent, original_app);
        assert_eq!(file_list_palette(&config).panel_bg, original_list);
        config.theme = "Commander Dark".to_string();
        assert_eq!(
            file_list_palette(&config).panel_bg,
            egui::Color32::from_rgb(20, 30, 40)
        );
    }

    #[test]
    fn applies_changed_settings_without_replacing_other_app_state() {
        let mut config = AppConfig::default();
        let mut window = SettingsWindow::new(&config);
        window.draft.show_hidden = true;
        window.draft.default_overwrite_policy = OverwritePolicy::Skip;
        window.draft.update_proxy = UpdateProxy::Manual("http://proxy.example:8080".into());
        config.left_active_tab = 3;
        config.theme = "Midnight Blue".into();

        let result = window.apply(&mut config);
        assert!(result.changed && result.refresh_listing);
        assert!(config.show_hidden);
        assert_eq!(config.default_overwrite_policy, OverwritePolicy::Skip);
        assert_eq!(config.left_active_tab, 3);
        assert_eq!(config.theme, "Midnight Blue");
        assert!(!window.apply(&mut config).changed);

        let serialized = serde_json::to_string(&config).unwrap();
        let restored: AppConfig = serde_json::from_str(&serialized).unwrap();
        assert_eq!(restored.default_overwrite_policy, OverwritePolicy::Skip);
        assert_eq!(restored.update_proxy, window.draft.update_proxy);
    }

    #[test]
    fn window_shrinks_after_leaving_a_tall_settings_page() {
        let ctx = Context::default();
        let palette = palette_by_name("Commander Dark");
        let mut config = AppConfig::default();
        config.remote_profiles.push(RemoteProfile {
            protocol: RemoteProtocol::Sftp,
            host: "example.test".into(),
            port: 22,
            user: "test".into(),
            identity: String::new(),
        });
        let mut window = SettingsWindow::new(&config);
        window.selected_profile = Some(0);
        let mut render = |window: &mut SettingsWindow| {
            for _ in 0..3 {
                let screen_rect =
                    egui::Rect::from_min_size(egui::Pos2::ZERO, egui::vec2(1024.0, 700.0));
                let _ = ctx.run(
                    egui::RawInput {
                        screen_rect: Some(screen_rect),
                        ..Default::default()
                    },
                    |ctx| {
                        window.show(ctx, &mut config, Lang::En, &palette);
                    },
                );
            }
            ctx.memory(|memory| memory.area_rect(egui::Id::new("settings_window")))
                .unwrap()
        };

        window.category = Category::Connections;
        let tall = render(&mut window);
        window.category = Category::Editor;
        let compact = render(&mut window);
        assert!(
            compact.height() < tall.height(),
            "tall: {tall:?}, compact: {compact:?}"
        );
        assert!((compact.width() - tall.width()).abs() < 1.0);
    }

    #[test]
    fn resets_only_the_selected_category_and_keeps_old_config_readable() {
        let mut config: AppConfig =
            serde_json::from_str(r#"{"show_hidden":true,"font_size":18.0}"#).unwrap();
        assert!(config.show_command_line && config.show_function_keys);
        assert_eq!(config.update_proxy, UpdateProxy::Environment);
        let mut window = SettingsWindow::new(&config);
        Category::FileList.copy(&window.default_settings, None, &mut window.draft);
        assert!(config.show_hidden);
        window.apply(&mut config);
        assert!(!config.show_hidden);
        assert_eq!(config.font_size, 18.0);
    }
}
