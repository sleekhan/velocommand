use crate::i18n::Lang;
use egui::{FontData, FontDefinitions, FontFamily};
use std::path::Path;

pub const SYSTEM_FONT_LABEL: &str = "System Monospace";

pub const MONO_FONTS: &[(&str, &str, u32)] = &[
    ("SF Mono", "/System/Library/Fonts/SFNSMono.ttf", 0),
    ("Menlo", "/System/Library/Fonts/Menlo.ttc", 0),
    ("Monaco", "/System/Library/Fonts/Monaco.ttf", 0),
    (
        "Courier New",
        "/System/Library/Fonts/Supplemental/Courier New.ttf",
        0,
    ),
    ("D2Coding", "/Library/Fonts/D2Coding.ttf", 0),
    (
        "Nanum Gothic Coding",
        "/Library/Fonts/NanumGothicCoding.ttf",
        0,
    ),
    (
        "JetBrains Mono",
        "/Library/Fonts/JetBrainsMono-Regular.ttf",
        0,
    ),
    ("Fira Code", "/Library/Fonts/FiraCode-Regular.ttf", 0),
];

pub fn monospace_font_names() -> Vec<String> {
    let mut names = vec![SYSTEM_FONT_LABEL.to_string()];
    for (name, path, _) in MONO_FONTS {
        if Path::new(path).exists() && !names.iter().any(|n| n == name) {
            names.push((*name).to_string());
        }
    }
    names
}

pub fn load_fonts(preferred: Option<&str>, lang: Lang) -> FontDefinitions {
    let mut fonts = FontDefinitions::default();
    let preferred = preferred.unwrap_or("").trim();

    let mut mono_loaded = false;
    if !preferred.is_empty() && preferred != SYSTEM_FONT_LABEL {
        if let Some(&(_, path, index)) = MONO_FONTS.iter().find(|(name, _, _)| *name == preferred) {
            if let Ok(bytes) = std::fs::read(path) {
                let mut fd = FontData::from_owned(bytes);
                fd.index = index;
                fonts.font_data.insert("user_mono".to_owned(), fd);
                fonts
                    .families
                    .entry(FontFamily::Monospace)
                    .or_default()
                    .insert(0, "user_mono".to_owned());
                mono_loaded = true;
            }
        }
    }

    if !mono_loaded {
        for (_, path, index) in MONO_FONTS {
            if let Ok(bytes) = std::fs::read(path) {
                let mut fd = FontData::from_owned(bytes);
                fd.index = *index;
                fonts.font_data.insert("sys_mono".to_owned(), fd);
                fonts
                    .families
                    .entry(FontFamily::Monospace)
                    .or_default()
                    .insert(0, "sys_mono".to_owned());
                mono_loaded = true;
                break;
            }
        }
    }

    if !mono_loaded {
        if let Ok(bytes) = std::fs::read("/usr/share/fonts/truetype/dejavu/DejaVuSansMono.ttf") {
            fonts
                .font_data
                .insert("sys_mono".to_owned(), FontData::from_owned(bytes));
            fonts
                .families
                .entry(FontFamily::Monospace)
                .or_default()
                .insert(0, "sys_mono".to_owned());
        }
    }

    // Place the selected language's Han glyphs before the shared fallback.
    // The Japanese path uses the spelling stored by macOS on disk.
    let preferred_cjk = match lang {
        Lang::Ja => ("/System/Library/Fonts/ヒラギノ角ゴシック W3.ttc", 0),
        Lang::ZhHans => ("/System/Library/Fonts/STHeiti Medium.ttc", 1),
        Lang::ZhHant => ("/System/Library/Fonts/STHeiti Medium.ttc", 0),
        Lang::Ko | Lang::En => ("/System/Library/Fonts/Supplemental/AppleGothic.ttf", 0),
    };
    let mut cjk_candidates = vec![("localized_cjk", preferred_cjk.0, preferred_cjk.1)];
    if !matches!(lang, Lang::Ko | Lang::En) {
        cjk_candidates.push((
            "sys_korean",
            "/System/Library/Fonts/Supplemental/AppleGothic.ttf",
            0,
        ));
    }
    cjk_candidates.push((
        "sys_unicode",
        "/System/Library/Fonts/Supplemental/Arial Unicode.ttf",
        0,
    ));
    let mut loaded_cjk = false;
    for (key, path, index) in cjk_candidates {
        if let Ok(bytes) = std::fs::read(Path::new(path)) {
            let mut data = FontData::from_owned(bytes);
            data.index = index;
            fonts.font_data.insert(key.to_owned(), data);
            fonts
                .families
                .entry(FontFamily::Proportional)
                .or_default()
                .push(key.to_owned());
            fonts
                .families
                .entry(FontFamily::Monospace)
                .or_default()
                .push(key.to_owned());
            loaded_cjk = true;
        }
    }

    if !loaded_cjk {
        for (key, path) in [
            ("sys_sdgothic", "/System/Library/Fonts/AppleSDGothicNeo.ttc"),
            ("sys_hiragino", "/System/Library/Fonts/Hiragino Sans GB.ttc"),
        ] {
            if let Ok(bytes) = std::fs::read(Path::new(path)) {
                let mut fd = FontData::from_owned(bytes);
                fd.index = 0;
                fonts.font_data.insert(key.to_owned(), fd);
                fonts
                    .families
                    .entry(FontFamily::Proportional)
                    .or_default()
                    .push(key.to_owned());
                fonts
                    .families
                    .entry(FontFamily::Monospace)
                    .or_default()
                    .push(key.to_owned());
            }
        }
    }

    fonts
}

#[cfg(all(test, target_os = "macos"))]
mod tests {
    use super::*;
    use crate::i18n::tr;

    #[test]
    fn menu_glyphs_are_available_for_each_language() {
        for lang in [Lang::Ko, Lang::En, Lang::Ja, Lang::ZhHans, Lang::ZhHant] {
            let ctx = egui::Context::default();
            ctx.set_fonts(load_fonts(None, lang));
            let _ = ctx.run(egui::RawInput::default(), |ctx| {
                let font = egui::FontId::proportional(14.0);
                ctx.fonts(|fonts| {
                    for menu in [
                        "Files",
                        "Mark",
                        "Commands",
                        "Show",
                        "Configuration",
                        "Help",
                        "Language",
                    ] {
                        assert!(fonts.has_glyphs(&font, tr(lang, menu)), "{lang:?}: {menu}");
                    }
                });
            });
        }
    }
}
