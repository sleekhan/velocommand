use std::fs;
use std::path::{Path, PathBuf};

/// Total Commander stores per-directory file descriptions in `descript.ion`.
pub const COMMENTS_FILE: &str = "descript.ion";

pub fn comments_path(dir: &Path) -> PathBuf {
    dir.join(COMMENTS_FILE)
}

/// Parse a `descript.ion` payload into `(filename, comment)` pairs.
///
/// Supports both the classic `name comment` layout and the tab-separated
/// layout this app writes. Quoted names (`"name with spaces" comment`) are
/// also understood so files created by Total Commander itself round-trip.
pub fn parse_comments(text: &str) -> Vec<(String, String)> {
    let mut out = Vec::new();
    for raw in text.lines() {
        let line = raw.trim_end_matches('\r');
        if line.trim().is_empty() {
            continue;
        }
        let (name, comment) = if let Some(stripped) = line.strip_prefix('"') {
            match stripped.find('"') {
                Some(end) => {
                    let name = stripped[..end].to_string();
                    let rest = stripped[end + 1..].trim_start_matches(['\t', ' ']);
                    (name, rest.to_string())
                }
                None => continue,
            }
        } else if let Some((name, comment)) = line.split_once('\t') {
            (name.to_string(), comment.to_string())
        } else if let Some((name, comment)) = line.split_once(' ') {
            (name.to_string(), comment.to_string())
        } else {
            (line.to_string(), String::new())
        };
        if name.is_empty() {
            continue;
        }
        out.push((name, comment));
    }
    out
}

pub fn format_comments(entries: &[(String, String)]) -> String {
    let mut text = String::new();
    for (name, comment) in entries {
        if comment.is_empty() {
            continue;
        }
        if name.contains([' ', '\t', '"']) {
            text.push('"');
            text.push_str(name);
            text.push('"');
            text.push('\t');
        } else {
            text.push_str(name);
            text.push('\t');
        }
        text.push_str(comment);
        text.push('\n');
    }
    text
}

pub fn read_comments(dir: &Path) -> Vec<(String, String)> {
    fs::read_to_string(comments_path(dir))
        .map(|text| parse_comments(&text))
        .unwrap_or_default()
}

pub fn get_comment(dir: &Path, name: &str) -> Option<String> {
    read_comments(dir)
        .into_iter()
        .find(|(n, _)| n == name)
        .map(|(_, c)| c)
}

/// Add, update or remove (when `comment` is empty) the description for `name`.
pub fn set_comment(dir: &Path, name: &str, comment: &str) -> Result<(), String> {
    let mut entries = read_comments(dir);
    entries.retain(|(n, _)| n != name);
    if !comment.trim().is_empty() {
        entries.push((name.to_string(), comment.trim().to_string()));
    }
    entries.sort_by(|a, b| a.0.to_lowercase().cmp(&b.0.to_lowercase()));

    let path = comments_path(dir);
    if entries.iter().all(|(_, c)| c.is_empty()) {
        if path.exists() {
            fs::remove_file(&path)
                .map_err(|e| format!("Remove {}: {}", path.display(), e))?;
        }
        return Ok(());
    }
    let text = format_comments(&entries);
    fs::write(&path, text).map_err(|e| format!("Write {}: {}", path.display(), e))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_and_formats_descript_ion() {
        let text = "read me.txt\timportant notes\nplain.txt\tshort\n\"quoted name\"\tquoted\n";
        let parsed = parse_comments(text);
        assert_eq!(parsed.len(), 3);
        assert_eq!(parsed[0].0, "read me.txt");
        assert_eq!(parsed[0].1, "important notes");
        assert_eq!(parsed[2].0, "quoted name");

        let formatted = format_comments(&parsed);
        let reparsed = parse_comments(&formatted);
        assert_eq!(reparsed, parsed);
    }

    #[test]
    fn set_and_remove_comment_roundtrip() {
        let base = std::env::temp_dir().join(format!(
            "velocommand_comments_test_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();

        set_comment(&base, "a.txt", "hello world").unwrap();
        assert_eq!(get_comment(&base, "a.txt").as_deref(), Some("hello world"));

        set_comment(&base, "b.txt", "second").unwrap();
        set_comment(&base, "a.txt", "updated").unwrap();
        assert_eq!(get_comment(&base, "a.txt").as_deref(), Some("updated"));
        assert_eq!(read_comments(&base).len(), 2);

        set_comment(&base, "a.txt", "").unwrap();
        assert!(get_comment(&base, "a.txt").is_none());
        assert_eq!(read_comments(&base).len(), 1);

        set_comment(&base, "b.txt", "").unwrap();
        assert!(!comments_path(&base).exists());

        let _ = fs::remove_dir_all(&base);
    }
}
