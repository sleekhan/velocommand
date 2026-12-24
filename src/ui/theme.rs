use crate::storage::config::{AppConfig, ColorOverrides, ThemeColor, DEFAULT_THEME};
use egui::{Color32, Stroke, Visuals};

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ThemePalette {
    pub name: &'static str,
    pub dark: bool,
    pub panel_bg: Color32,
    pub alt_row_bg: Color32,
    pub active_header_bg: Color32,
    pub inactive_header_bg: Color32,
    pub active_header_fg: Color32,
    pub inactive_header_fg: Color32,
    pub cursor_active_bg: Color32,
    pub cursor_inactive_bg: Color32,
    pub selected_fg: Color32,
    pub dir_fg: Color32,
    pub archive_fg: Color32,
    pub symlink_fg: Color32,
    pub hidden_fg: Color32,
    pub file_fg: Color32,
    pub muted_fg: Color32,
    pub border: Color32,
    pub accent: Color32,
}

pub const THEME_NAMES: &[&str] = &[
    DEFAULT_THEME,
    "Commander Dark",
    "Midnight Blue",
    "Classic Light",
    "Solarized Dark",
    "Graphite",
    "Nord",
    "Dracula",
    "Forest",
    "Ember",
    "Paper",
    "Mist",
    "Solarized Light",
];

/// A compact theme definition. The selected row and widget tints follow the accent.
struct ThemeColors {
    background: u32,
    surface: u32,
    text: u32,
    muted: u32,
    accent: u32,
    archive: u32,
    link: u32,
}

fn rgb(hex: u32) -> Color32 {
    Color32::from_rgb((hex >> 16) as u8, (hex >> 8) as u8, hex as u8)
}

fn modern(name: &'static str, dark: bool, colors: ThemeColors) -> ThemePalette {
    let background = rgb(colors.background);
    let surface = rgb(colors.surface);
    let text = rgb(colors.text);
    let muted = rgb(colors.muted);
    let accent = rgb(colors.accent);
    ThemePalette {
        name,
        dark,
        panel_bg: background,
        alt_row_bg: background.lerp_to_gamma(surface, 0.46),
        active_header_bg: surface.lerp_to_gamma(accent, 0.19),
        inactive_header_bg: surface,
        active_header_fg: text,
        inactive_header_fg: muted,
        cursor_active_bg: surface.lerp_to_gamma(accent, 0.26),
        cursor_inactive_bg: surface.lerp_to_gamma(muted, 0.11),
        selected_fg: if dark {
            Color32::from_rgb(252, 221, 151)
        } else {
            rgb(0x984020)
        },
        dir_fg: if dark {
            accent.lerp_to_gamma(text, 0.34)
        } else {
            accent
        },
        archive_fg: rgb(colors.archive),
        symlink_fg: rgb(colors.link),
        hidden_fg: muted,
        file_fg: text,
        muted_fg: muted,
        border: surface.lerp_to_gamma(muted, 0.28),
        accent,
    }
}

pub fn palette_by_name(name: &str) -> ThemePalette {
    match name {
        "Midnight Blue" => ThemePalette {
            name: "Midnight Blue",
            dark: true,
            panel_bg: Color32::from_rgb(10, 25, 68),
            alt_row_bg: Color32::from_rgb(14, 32, 82),
            active_header_bg: Color32::from_rgb(14, 116, 144),
            inactive_header_bg: Color32::from_rgb(20, 42, 92),
            active_header_fg: Color32::from_rgb(255, 255, 255),
            inactive_header_fg: Color32::from_rgb(180, 205, 235),
            cursor_active_bg: Color32::from_rgb(20, 148, 178),
            cursor_inactive_bg: Color32::from_rgb(30, 56, 115),
            selected_fg: Color32::from_rgb(255, 230, 80),
            dir_fg: Color32::from_rgb(255, 255, 255),
            archive_fg: Color32::from_rgb(253, 164, 175),
            symlink_fg: Color32::from_rgb(103, 232, 249),
            hidden_fg: Color32::from_rgb(148, 163, 184),
            file_fg: Color32::from_rgb(186, 230, 253),
            muted_fg: Color32::from_rgb(148, 184, 224),
            border: Color32::from_rgb(56, 108, 176),
            accent: Color32::from_rgb(250, 204, 21),
        },
        "Classic Light" => ThemePalette {
            name: "Classic Light",
            dark: false,
            panel_bg: Color32::from_rgb(252, 253, 255),
            alt_row_bg: Color32::from_rgb(244, 247, 252),
            active_header_bg: Color32::from_rgb(37, 99, 235),
            inactive_header_bg: Color32::from_rgb(226, 232, 240),
            active_header_fg: Color32::from_rgb(255, 255, 255),
            inactive_header_fg: Color32::from_rgb(51, 65, 85),
            cursor_active_bg: Color32::from_rgb(219, 234, 254),
            cursor_inactive_bg: Color32::from_rgb(226, 232, 240),
            selected_fg: Color32::from_rgb(153, 27, 27),
            dir_fg: Color32::from_rgb(15, 23, 42),
            archive_fg: Color32::from_rgb(146, 64, 14),
            symlink_fg: Color32::from_rgb(17, 94, 89),
            hidden_fg: Color32::from_rgb(71, 85, 105),
            file_fg: Color32::from_rgb(30, 41, 59),
            muted_fg: Color32::from_rgb(71, 85, 105),
            border: Color32::from_rgb(203, 213, 225),
            accent: Color32::from_rgb(37, 99, 235),
        },
        "Solarized Dark" => ThemePalette {
            name: "Solarized Dark",
            dark: true,
            panel_bg: Color32::from_rgb(0, 43, 54),
            alt_row_bg: Color32::from_rgb(7, 54, 66),
            active_header_bg: Color32::from_rgb(38, 139, 210),
            inactive_header_bg: Color32::from_rgb(7, 54, 66),
            active_header_fg: Color32::from_rgb(253, 246, 227),
            inactive_header_fg: Color32::from_rgb(147, 161, 161),
            cursor_active_bg: Color32::from_rgb(24, 92, 118),
            cursor_inactive_bg: Color32::from_rgb(14, 66, 80),
            selected_fg: Color32::from_rgb(181, 137, 0),
            dir_fg: Color32::from_rgb(238, 232, 213),
            archive_fg: Color32::from_rgb(211, 54, 130),
            symlink_fg: Color32::from_rgb(42, 161, 152),
            hidden_fg: Color32::from_rgb(101, 123, 131),
            file_fg: Color32::from_rgb(147, 161, 161),
            muted_fg: Color32::from_rgb(101, 123, 131),
            border: Color32::from_rgb(22, 82, 98),
            accent: Color32::from_rgb(38, 139, 210),
        },
        "Graphite" => modern(
            "Graphite",
            true,
            ThemeColors {
                background: 0x242322,
                surface: 0x302e2c,
                text: 0xf0eeeb,
                muted: 0xb8b4b0,
                accent: 0x75c9eb,
                archive: 0xf5a6cf,
                link: 0x76d8cd,
            },
        ),
        "Nord" => modern(
            "Nord",
            true,
            ThemeColors {
                background: 0x28303e,
                surface: 0x394456,
                text: 0xeceff4,
                muted: 0xb8c8dc,
                accent: 0x88c0d0,
                archive: 0xd6a5cb,
                link: 0xa3d5b3,
            },
        ),
        "Dracula" => modern(
            "Dracula",
            true,
            ThemeColors {
                background: 0x282735,
                surface: 0x393448,
                text: 0xf6f2fc,
                muted: 0xc4bbd7,
                accent: 0xbeb0ff,
                archive: 0xff9bd4,
                link: 0x86e6b1,
            },
        ),
        "Forest" => modern(
            "Forest",
            true,
            ThemeColors {
                background: 0x182722,
                surface: 0x23392f,
                text: 0xe7f2e9,
                muted: 0xb2c6b9,
                accent: 0x88d5aa,
                archive: 0xebb889,
                link: 0x8ed6dc,
            },
        ),
        "Ember" => modern(
            "Ember",
            true,
            ThemeColors {
                background: 0x29221f,
                surface: 0x3a2d27,
                text: 0xf8ede3,
                muted: 0xd2bbae,
                accent: 0xf5b279,
                archive: 0xefa4b6,
                link: 0x9ed4c4,
            },
        ),
        "Paper" => modern(
            "Paper",
            false,
            ThemeColors {
                background: 0xfaf6ef,
                surface: 0xede6d9,
                text: 0x362f29,
                muted: 0x66584c,
                accent: 0x85432c,
                archive: 0x8a3462,
                link: 0x276752,
            },
        ),
        "Mist" => modern(
            "Mist",
            false,
            ThemeColors {
                background: 0xf5f8fc,
                surface: 0xe4edf7,
                text: 0x25364a,
                muted: 0x51637a,
                accent: 0x245b9c,
                archive: 0x8c3c6a,
                link: 0x146762,
            },
        ),
        "Solarized Light" => modern(
            "Solarized Light",
            false,
            ThemeColors {
                background: 0xfdf6e3,
                surface: 0xeee8d5,
                text: 0x344e54,
                muted: 0x50636a,
                accent: 0x176584,
                archive: 0x942355,
                link: 0x1b6d65,
            },
        ),
        "Commander Dark" => ThemePalette {
            name: "Commander Dark",
            dark: true,
            panel_bg: Color32::from_rgb(22, 26, 35),
            alt_row_bg: Color32::from_rgb(27, 32, 43),
            active_header_bg: Color32::from_rgb(37, 99, 235),
            inactive_header_bg: Color32::from_rgb(38, 45, 60),
            active_header_fg: Color32::from_rgb(255, 255, 255),
            inactive_header_fg: Color32::from_rgb(168, 179, 200),
            cursor_active_bg: Color32::from_rgb(36, 72, 138),
            cursor_inactive_bg: Color32::from_rgb(42, 49, 64),
            selected_fg: Color32::from_rgb(251, 191, 36),
            dir_fg: Color32::from_rgb(147, 197, 253),
            archive_fg: Color32::from_rgb(244, 114, 182),
            symlink_fg: Color32::from_rgb(94, 234, 212),
            hidden_fg: Color32::from_rgb(120, 132, 154),
            file_fg: Color32::from_rgb(226, 232, 240),
            muted_fg: Color32::from_rgb(148, 163, 184),
            border: Color32::from_rgb(51, 61, 82),
            accent: Color32::from_rgb(56, 189, 248),
        },
        _ => ThemePalette {
            name: DEFAULT_THEME,
            dark: false,
            panel_bg: rgb(0xe7e7e7),
            alt_row_bg: rgb(0xf2f2f2),
            active_header_bg: rgb(0xd3e5fa),
            inactive_header_bg: rgb(0xf0f0f0),
            active_header_fg: rgb(0x173d61),
            inactive_header_fg: rgb(0x3a3a3a),
            cursor_active_bg: rgb(0xcce2fb),
            cursor_inactive_bg: rgb(0xd9d9d9),
            selected_fg: rgb(0x154e86),
            dir_fg: rgb(0x284864),
            archive_fg: rgb(0x92400e),
            symlink_fg: rgb(0x115e59),
            hidden_fg: rgb(0x535353),
            file_fg: rgb(0x252525),
            muted_fg: rgb(0x535353),
            border: rgb(0xbcbcbc),
            accent: rgb(0x175da6),
        },
    }
}

impl ThemePalette {
    pub(super) fn color_mut(&mut self, role: ThemeColor) -> &mut Color32 {
        match role {
            ThemeColor::Background => &mut self.panel_bg,
            ThemeColor::Surface => &mut self.alt_row_bg,
            ThemeColor::Header => &mut self.inactive_header_bg,
            ThemeColor::HighlightedHeader => &mut self.active_header_bg,
            ThemeColor::HeaderText => &mut self.active_header_fg,
            ThemeColor::SecondaryHeaderText => &mut self.inactive_header_fg,
            ThemeColor::FocusedBackground => &mut self.cursor_active_bg,
            ThemeColor::UnfocusedBackground => &mut self.cursor_inactive_bg,
            ThemeColor::Text => &mut self.file_fg,
            ThemeColor::SecondaryText => &mut self.muted_fg,
            ThemeColor::SelectedText => &mut self.selected_fg,
            ThemeColor::FolderText => &mut self.dir_fg,
            ThemeColor::ArchiveText => &mut self.archive_fg,
            ThemeColor::LinkText => &mut self.symlink_fg,
            ThemeColor::HiddenText => &mut self.hidden_fg,
            ThemeColor::Border => &mut self.border,
            ThemeColor::Accent => &mut self.accent,
        }
    }

    fn apply_colors(&mut self, colors: &ColorOverrides) {
        for (&role, &[r, g, b]) in colors {
            *self.color_mut(role) = Color32::from_rgb(r, g, b);
        }
    }

    pub(super) fn success_fg(&self) -> Color32 {
        if self.dark {
            rgb(0x34d399)
        } else {
            rgb(0x176642)
        }
    }
}

pub(super) fn interface_palette(config: &AppConfig, name: &str) -> ThemePalette {
    let mut palette = palette_by_name(name);
    if let Some(colors) = config.theme_colors.get(palette.name) {
        palette.apply_colors(&colors.interface);
    }
    palette
}

pub(super) fn file_list_palette(config: &AppConfig) -> ThemePalette {
    let preset = palette_by_name(&config.theme);
    let mut palette = default_file_list_palette(&preset);
    if let Some(colors) = config.theme_colors.get(preset.name) {
        palette.apply_colors(&colors.file_list);
    }
    palette
}

pub(super) fn default_file_list_palette(theme: &ThemePalette) -> ThemePalette {
    if theme.dark {
        let background = theme.panel_bg;
        return ThemePalette {
            panel_bg: background,
            alt_row_bg: background.lerp_to_gamma(Color32::WHITE, 0.05),
            inactive_header_bg: background.lerp_to_gamma(Color32::WHITE, 0.10),
            active_header_bg: background.lerp_to_gamma(Color32::WHITE, 0.16),
            cursor_active_bg: background.lerp_to_gamma(theme.accent, 0.30),
            cursor_inactive_bg: background.lerp_to_gamma(Color32::WHITE, 0.16),
            file_fg: theme.file_fg,
            muted_fg: theme.muted_fg,
            selected_fg: rgb(0xffe5a4),
            dir_fg: theme.file_fg,
            archive_fg: rgb(0xffc5e1),
            symlink_fg: rgb(0xa8efdd),
            hidden_fg: theme.muted_fg,
            border: background.lerp_to_gamma(Color32::WHITE, 0.20),
            ..theme.clone()
        };
    }
    ThemePalette {
        panel_bg: rgb(0xf8fafc),
        alt_row_bg: rgb(0xf0f4f8),
        inactive_header_bg: rgb(0xe6edf5),
        active_header_bg: rgb(0xd9e5f3),
        cursor_active_bg: rgb(0xc3ddff),
        cursor_inactive_bg: rgb(0xd8e2ee),
        selected_fg: rgb(0xb42318),
        dir_fg: rgb(0x223b59),
        border: rgb(0xc4d1df),
        ..palette_by_name("Classic Light")
    }
}

pub fn apply_theme(ctx: &egui::Context, palette: &ThemePalette) {
    let mut visuals = if palette.dark {
        Visuals::dark()
    } else {
        Visuals::light()
    };
    visuals.panel_fill = palette.panel_bg;
    visuals.window_fill = palette.alt_row_bg;
    visuals.extreme_bg_color = palette.panel_bg;
    visuals.faint_bg_color = palette.alt_row_bg;
    visuals.window_rounding = 12.0.into();
    visuals.menu_rounding = 8.0.into();
    visuals.window_stroke = Stroke::new(1.0_f32, palette.border);
    visuals.selection.bg_fill = palette.cursor_active_bg;
    visuals.selection.stroke = Stroke::new(1.0_f32, palette.file_fg);
    visuals.hyperlink_color = palette.accent;
    visuals.error_fg_color = if palette.dark {
        rgb(0xf87171)
    } else {
        rgb(0xa32020)
    };

    let surface = palette.inactive_header_bg;
    let hover = surface.lerp_to_gamma(palette.accent, 0.16);
    let pressed = surface.lerp_to_gamma(palette.accent, 0.27);
    let widgets = &mut visuals.widgets;
    widgets.noninteractive.bg_fill = palette.alt_row_bg;
    widgets.noninteractive.weak_bg_fill = palette.alt_row_bg;
    widgets.noninteractive.bg_stroke = Stroke::new(1.0_f32, palette.border);
    widgets.noninteractive.fg_stroke = Stroke::new(1.0_f32, palette.file_fg);
    for (widget, fill, border, text) in [
        (
            &mut widgets.inactive,
            surface,
            palette.border,
            palette.file_fg,
        ),
        (
            &mut widgets.hovered,
            hover,
            palette.accent.gamma_multiply(0.62),
            palette.file_fg,
        ),
        (
            &mut widgets.active,
            pressed,
            palette.accent,
            palette.file_fg,
        ),
        (&mut widgets.open, hover, palette.border, palette.file_fg),
    ] {
        widget.bg_fill = fill;
        widget.weak_bg_fill = fill;
        widget.bg_stroke = Stroke::new(1.0_f32, border);
        widget.fg_stroke = Stroke::new(1.0_f32, text);
        widget.rounding = 7.0.into();
        widget.expansion = 0.0;
    }
    ctx.set_visuals(visuals);
    ctx.style_mut(|style| {
        style.spacing.button_padding = egui::vec2(9.0, 4.0);
        style.spacing.interact_size.y = 23.0;
        style.text_styles.insert(
            egui::TextStyle::Heading,
            egui::FontId::proportional(14.5),
        );
    });
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::storage::config::AppConfig;

    #[test]
    fn gray_is_the_default_and_saved_theme_choices_still_load() {
        let default: AppConfig = serde_json::from_str("{}").unwrap();
        assert_eq!(default.theme, "Windows Gray");
        assert!(THEME_NAMES.contains(&default.theme.as_str()));
        let palette = palette_by_name(&default.theme);
        let ctx = egui::Context::default();
        apply_theme(&ctx, &palette);
        let visuals = ctx.style().visuals.clone();
        assert!(!visuals.dark_mode);
        assert_eq!(visuals.panel_fill, rgb(0xe7e7e7));
        assert_eq!(visuals.window_fill, rgb(0xf2f2f2));
        assert_eq!(file_list_palette(&default).panel_bg, rgb(0xf8fafc));
        assert_eq!(palette_by_name("unknown").name, DEFAULT_THEME);

        let saved: AppConfig = serde_json::from_str(r#"{"theme":"Commander Dark"}"#).unwrap();
        assert_eq!(saved.theme, "Commander Dark");
        assert!(palette_by_name(&saved.theme).dark);
    }
}
