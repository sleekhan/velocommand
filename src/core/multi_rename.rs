use crate::core::fs_entry::split_stem_ext;
use chrono::{DateTime, Local};
use regex::RegexBuilder;
use serde::{Deserialize, Serialize};
use std::collections::HashSet;
use std::fs;
use std::path::PathBuf;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum RenameCase {
    Unchanged,
    Lowercase,
    Uppercase,
    TitleCase,
    FirstLetter,
}

#[derive(Debug, Clone, Serialize, Deserialize)]
#[serde(default)]
pub struct MultiRenameConfig {
    pub name_mask: String,
    pub ext_mask: String,
    pub search_for: String,
    pub replace_with: String,
    pub use_regex: bool,
    pub case_sensitive: bool,
    pub case_mode: RenameCase,
    pub counter_start: i64,
    pub counter_step: i64,
    pub counter_digits: usize,
}

impl Default for MultiRenameConfig {
    fn default() -> Self {
        Self {
            name_mask: "[N]".to_string(),
            ext_mask: "[E]".to_string(),
            search_for: String::new(),
            replace_with: String::new(),
            use_regex: false,
            case_sensitive: false,
            case_mode: RenameCase::Unchanged,
            counter_start: 1,
            counter_step: 1,
            counter_digits: 2,
        }
    }
}

#[derive(Debug, Clone)]
pub struct RenamePreviewItem {
    pub original_path: PathBuf,
    pub old_name: String,
    pub new_name: String,
    pub conflict: bool,
}

/// Build live preview rows for Total Commander's Multi-Rename Tool (Cmd+M).
/// Supports placeholders: [N], [N1-5], [E], [C], [YMD], [hms], [P] (parent folder).
pub fn build_rename_preview(
    paths: &[PathBuf],
    cfg: &MultiRenameConfig,
) -> Result<Vec<RenamePreviewItem>, String> {
    let re = if cfg.use_regex && !cfg.search_for.is_empty() {
        Some(
            RegexBuilder::new(&cfg.search_for)
                .case_insensitive(!cfg.case_sensitive)
                .build()
                .map_err(|e| format!("Invalid regex: {}", e))?,
        )
    } else {
        None
    };

    let mut items = Vec::with_capacity(paths.len());
    let mut seen_targets: HashSet<(PathBuf, String)> = HashSet::new();

    for (idx, path) in paths.iter().enumerate() {
        let old_name = path
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();
        let (stem, ext) = if path.is_dir() {
            (old_name.clone(), String::new())
        } else {
            split_stem_ext(&old_name)
        };
        let parent_name = path
            .parent()
            .and_then(|p| p.file_name())
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_default();

        let modified: DateTime<Local> = fs::metadata(path)
            .and_then(|m| m.modified())
            .map(DateTime::<Local>::from)
            .unwrap_or_else(|_| Local::now());

        let counter_val = cfg.counter_start + (idx as i64) * cfg.counter_step;
        let counter_str = format!("{:0width$}", counter_val, width = cfg.counter_digits.max(1));

        let new_stem = expand_mask(&cfg.name_mask, &stem, &ext, &parent_name, &counter_str, &modified);
        let new_ext = expand_mask(&cfg.ext_mask, &stem, &ext, &parent_name, &counter_str, &modified);

        let mut combined = if new_ext.is_empty() {
            new_stem
        } else {
            format!("{}.{}", new_stem, new_ext)
        };

        // Search & Replace
        if !cfg.search_for.is_empty() {
            if let Some(ref regex) = re {
                combined = regex.replace_all(&combined, cfg.replace_with.as_str()).into_owned();
            } else if cfg.case_sensitive {
                combined = combined.replace(&cfg.search_for, &cfg.replace_with);
            } else {
                combined = replace_case_insensitive(&combined, &cfg.search_for, &cfg.replace_with);
            }
        }

        combined = apply_case(&combined, cfg.case_mode);

        let parent_dir = path.parent().unwrap_or_else(|| std::path::Path::new("")).to_path_buf();
        let duplicate = !seen_targets.insert((parent_dir, combined.to_lowercase()));
        let conflict = duplicate || combined.is_empty() || combined.contains('/');

        items.push(RenamePreviewItem {
            original_path: path.clone(),
            old_name,
            new_name: combined,
            conflict,
        });
    }

    Ok(items)
}

fn expand_mask(
    mask: &str,
    stem: &str,
    ext: &str,
    parent: &str,
    counter: &str,
    dt: &DateTime<Local>,
) -> String {
    let mut out = String::new();
    let chars: Vec<char> = mask.chars().collect();
    let mut i = 0;
    while i < chars.len() {
        if chars[i] == '[' {
            if let Some(close_rel) = chars[i + 1..].iter().position(|&c| c == ']') {
                let token: String = chars[i + 1..i + 1 + close_rel].iter().collect();
                let upper = token.to_ascii_uppercase();
                if upper == "N" {
                    out.push_str(stem);
                } else if upper.starts_with('N') {
                    // Range syntax [N1-5] (1-based inclusive)
                    let range = &upper[1..];
                    let stem_chars: Vec<char> = stem.chars().collect();
                    if let Some((a, b)) = range.split_once('-') {
                        let start = a.parse::<usize>().unwrap_or(1).saturating_sub(1);
                        let end = b.parse::<usize>().unwrap_or(stem_chars.len()).min(stem_chars.len());
                        if start < end {
                            out.extend(&stem_chars[start..end]);
                        }
                    } else if let Ok(pos) = range.parse::<usize>() {
                        if pos >= 1 && pos <= stem_chars.len() {
                            out.push(stem_chars[pos - 1]);
                        }
                    }
                } else if upper == "E" {
                    out.push_str(ext);
                } else if upper == "C" {
                    out.push_str(counter);
                } else if upper == "P" {
                    out.push_str(parent);
                } else if upper == "YMD" {
                    out.push_str(&dt.format("%Y%m%d").to_string());
                } else if upper == "Y" {
                    out.push_str(&dt.format("%Y").to_string());
                } else if upper == "M" {
                    out.push_str(&dt.format("%m").to_string());
                } else if upper == "D" {
                    out.push_str(&dt.format("%d").to_string());
                } else if upper == "HMS" {
                    out.push_str(&dt.format("%H%M%S").to_string());
                } else {
                    out.push('[');
                    out.push_str(&token);
                    out.push(']');
                }
                i += close_rel + 2;
                continue;
            }
        }
        out.push(chars[i]);
        i += 1;
    }
    out
}

fn replace_case_insensitive(haystack: &str, needle: &str, replacement: &str) -> String {
    if needle.is_empty() {
        return haystack.to_string();
    }
    let escaped = regex::escape(needle);
    if let Ok(re) = RegexBuilder::new(&escaped).case_insensitive(true).build() {
        re.replace_all(haystack, replacement).into_owned()
    } else {
        haystack.to_string()
    }
}

fn apply_case(s: &str, mode: RenameCase) -> String {
    match mode {
        RenameCase::Unchanged => s.to_string(),
        RenameCase::Lowercase => s.to_lowercase(),
        RenameCase::Uppercase => s.to_uppercase(),
        RenameCase::FirstLetter => {
            let mut chars = s.chars();
            match chars.next() {
                None => String::new(),
                Some(first) => first.to_uppercase().collect::<String>() + &chars.as_str().to_lowercase(),
            }
        }
        RenameCase::TitleCase => {
            let mut out = String::with_capacity(s.len());
            let mut cap_next = true;
            for c in s.chars() {
                if c.is_alphanumeric() {
                    if cap_next {
                        out.extend(c.to_uppercase());
                        cap_next = false;
                    } else {
                        out.extend(c.to_lowercase());
                    }
                } else {
                    out.push(c);
                    cap_next = true;
                }
            }
            out
        }
    }
}

/// Execute batch rename and return undo pairs `(new_path, original_path)`.
pub fn execute_multi_rename(
    items: &[RenamePreviewItem],
) -> Result<Vec<(PathBuf, PathBuf)>, String> {
    if items.iter().any(|it| it.conflict) {
        return Err("Cannot rename: duplicate or invalid target names detected.".to_string());
    }
    let mut undo_log = Vec::new();
    for item in items {
        if item.old_name == item.new_name {
            continue;
        }
        let Some(parent) = item.original_path.parent() else {
            continue;
        };
        let dst = parent.join(&item.new_name);
        fs::rename(&item.original_path, &dst).map_err(|e| {
            format!(
                "Failed renaming {} -> {}: {}",
                item.old_name, item.new_name, e
            )
        })?;
        undo_log.push((dst, item.original_path.clone()));
    }
    Ok(undo_log)
}

pub fn undo_multi_rename(undo_log: &[(PathBuf, PathBuf)]) -> Result<usize, String> {
    let mut count = 0usize;
    for (current, original) in undo_log.iter().rev() {
        if current.exists() && !original.exists() {
            fs::rename(current, original)
                .map_err(|e| format!("Undo rename failed: {}", e))?;
            count += 1;
        }
    }
    Ok(count)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn preview_counter_and_mask() {
        let paths = vec![
            PathBuf::from("/tmp/photo_a.JPG"),
            PathBuf::from("/tmp/photo_b.JPG"),
        ];
        let cfg = MultiRenameConfig {
            name_mask: "IMG_[C]_[N1-5]".to_string(),
            ext_mask: "[E]".to_string(),
            case_mode: RenameCase::Lowercase,
            counter_start: 1,
            counter_step: 1,
            counter_digits: 3,
            ..Default::default()
        };
        let preview = build_rename_preview(&paths, &cfg).unwrap();
        assert_eq!(preview[0].new_name, "img_001_photo.jpg");
        assert_eq!(preview[1].new_name, "img_002_photo.jpg");
        assert!(!preview[0].conflict);
    }
}
