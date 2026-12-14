use crate::i18n::{tr, Lang};
use crate::storage::shortcuts::{ShortcutAction, ShortcutMappings};
use crate::ui::dialogs::dialog_window;
use crate::ui::theme::ThemePalette;
use egui::{Context, RichText, TextureHandle};

pub enum Action {
    KeepOpen,
    Close,
    CheckForUpdates,
}

pub(super) fn show(
    ctx: &Context,
    lang: Lang,
    palette: &ThemePalette,
    shortcuts: &ShortcutMappings,
) -> Action {
    let t = |key| tr(lang, key);
    let mut open = true;
    let mut close = false;
    let mut check_for_updates = false;
    dialog_window(ctx, t("About VeloCommand"))
        .id(egui::Id::new("about_velocommand"))
        .open(&mut open)
        .collapsible(false)
        .resizable(false)
        .default_width(465.0)
        .show(ctx, |ui| {
            ui.horizontal(|ui| {
                if let Some(icon) = app_icon(ctx) {
                    ui.add(egui::Image::new((icon.id(), egui::vec2(56.0, 56.0))));
                }
                ui.vertical(|ui| {
                    ui.heading("VeloCommand");
                    ui.label(t("Dual-pane file manager for macOS"));
                    ui.label(
                        RichText::new(format!(
                            "{} {} · MIT",
                            t("Version"),
                            env!("CARGO_PKG_VERSION")
                        ))
                        .small()
                        .color(palette.muted_fg),
                    );
                });
            });
            ui.separator();

            ui.strong(t("Finder integration"));
            ui.label(t(
                "Open folders or archives from Finder with Open With or Services.",
            ));
            ui.label(t(
                "Drop a file or folder onto the window to open its location.",
            ));
            ui.add_space(5.0);
            ui.label(RichText::new("open -a VeloCommand ~/Documents").monospace());

            ui.separator();
            ui.strong(t("Common shortcuts"));
            egui::Grid::new("about_shortcuts")
                .num_columns(2)
                .spacing(egui::vec2(18.0, 4.0))
                .show(ui, |ui| {
                    for action in [
                        ShortcutAction::SwitchPane,
                        ShortcutAction::View,
                        ShortcutAction::Copy,
                        ShortcutAction::Find,
                        ShortcutAction::Preferences,
                    ] {
                        let key = action.primary_caption(ctx, shortcuts);
                        if key.is_empty() {
                            continue;
                        }
                        ui.label(RichText::new(key).monospace().color(palette.accent));
                        ui.label(t(action.label()));
                        ui.end_row();
                    }
                });
            ui.separator();
            ui.horizontal(|ui| {
                ui.with_layout(egui::Layout::right_to_left(egui::Align::Center), |ui| {
                    close = ui.button(t("Close")).clicked();
                    check_for_updates = ui.button(t("Check for Updates…")).clicked();
                });
            });
        });
    if check_for_updates {
        Action::CheckForUpdates
    } else if open && !close {
        Action::KeepOpen
    } else {
        Action::Close
    }
}

fn app_icon(ctx: &Context) -> Option<TextureHandle> {
    let id = egui::Id::new("about_app_icon");
    if let Some(icon) = ctx.data(|data| data.get_temp::<TextureHandle>(id)) {
        return Some(icon);
    }
    let rgba = image::load_from_memory(include_bytes!("../../macos/app_icon_128.png"))
        .ok()?
        .into_rgba8();
    let size = [rgba.width() as usize, rgba.height() as usize];
    let icon = ctx.load_texture(
        "about_app_icon",
        egui::ColorImage::from_rgba_unmultiplied(size, rgba.as_raw()),
        egui::TextureOptions::LINEAR,
    );
    ctx.data_mut(|data| data.insert_temp(id, icon.clone()));
    Some(icon)
}
