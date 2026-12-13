use crate::platform::macos_bridge;
use std::collections::HashMap;
use std::sync::OnceLock;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Lang {
    Ko,
    En,
    Ja,
    ZhHans,
    ZhHant,
}

impl Lang {
    pub fn resolve(setting: &str) -> Self {
        if setting.is_empty() || setting == "auto" {
            macos_bridge::detect_system_lang()
                .as_deref()
                .map(Self::from_locale)
                .unwrap_or(Self::En)
        } else {
            Self::from_locale(setting)
        }
    }

    fn from_locale(locale: &str) -> Self {
        let normalized = locale.to_ascii_lowercase().replace('_', "-");
        let mut subtags = normalized.split(['-', '.', '@']);
        match subtags.next() {
            Some("ko") => Self::Ko,
            Some("ja") => Self::Ja,
            Some("zh") => {
                let subtags: Vec<_> = subtags.collect();
                if !subtags.contains(&"hans")
                    && subtags
                        .iter()
                        .any(|tag| matches!(*tag, "hant" | "tw" | "hk" | "mo"))
                {
                    Self::ZhHant
                } else {
                    Self::ZhHans
                }
            }
            _ => Self::En,
        }
    }
}

pub fn language_options(lang: Lang) -> [(&'static str, &'static str); 6] {
    [
        ("auto", tr(lang, "Follow macOS")),
        ("ko", "한국어"),
        ("en", "English"),
        ("ja", "日本語"),
        ("zh-Hans", "简体中文"),
        ("zh-Hant", "繁體中文"),
    ]
}

type Translations = [&'static str; 4];
static CATALOG: OnceLock<HashMap<&'static str, Translations>> = OnceLock::new();

fn catalog() -> &'static HashMap<&'static str, Translations> {
    CATALOG.get_or_init(|| {
        include_str!("catalog.tsv")
            .lines()
            .filter_map(|line| {
                let mut fields = line.split('\t');
                let key = fields.next()?;
                let messages = [
                    fields.next()?,
                    fields.next()?,
                    fields.next()?,
                    fields.next()?,
                ];
                Some((key, messages))
            })
            .collect()
    })
}

pub fn tr<'a>(lang: Lang, key: &'a str) -> &'a str {
    let index = match lang {
        Lang::En => return key,
        Lang::Ko => 0,
        Lang::Ja => 1,
        Lang::ZhHans => 2,
        Lang::ZhHant => 3,
    };
    catalog().get(key).map_or(key, |messages| messages[index])
}

/// Substitute numbered fields in a localized sentence without translating file names or paths.
pub fn message(lang: Lang, key: &str, args: &[&str]) -> String {
    let template = tr(lang, key);
    let mut output = String::with_capacity(template.len());
    let mut remaining = template;
    while let Some((prefix, field)) = remaining.split_once('{') {
        output.push_str(prefix);
        let Some((index, rest)) = field.split_once('}') else {
            output.push('{');
            remaining = field;
            break;
        };
        if let Some(value) = index.parse::<usize>().ok().and_then(|i| args.get(i)) {
            output.push_str(value);
        } else {
            output.push('{');
            output.push_str(index);
            output.push('}');
        }
        remaining = rest;
    }
    output.push_str(remaining);
    output
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn chooses_japanese_and_chinese_scripts_from_system_locales() {
        assert_eq!(Lang::from_locale("ja-JP"), Lang::Ja);
        assert_eq!(Lang::from_locale("zh-CN"), Lang::ZhHans);
        assert_eq!(Lang::from_locale("zh-HK"), Lang::ZhHant);
        assert_eq!(Lang::from_locale("zh-Hant-TW"), Lang::ZhHant);
        assert_eq!(Lang::from_locale("zh_Hans_HK"), Lang::ZhHans);
        assert_eq!(Lang::from_locale("ko_KR.UTF-8"), Lang::Ko);
    }

    #[test]
    fn catalog_has_all_columns_and_distinct_keys() {
        let source = include_str!("catalog.tsv");
        assert_eq!(catalog().len(), source.lines().count());
        assert!(source.lines().all(|line| line.split('\t').count() == 5));
        assert!(catalog()
            .values()
            .all(|messages| messages.iter().all(|message| !message.trim().is_empty())));
        assert_eq!(tr(Lang::Ja, "Files"), "ファイル");
        assert_eq!(tr(Lang::ZhHant, "Show Hidden Files"), "顯示隱藏檔案");
        assert_eq!(
            message(Lang::En, "{1} / {0}", &["alpha", "{0}"]),
            "{0} / alpha"
        );
    }
}
