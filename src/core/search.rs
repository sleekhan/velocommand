use crate::core::cancel::Cancellation;
use crate::core::{archive, fs_entry, tools};
use chrono::{DateTime, Local, NaiveDate};
use globset::{GlobBuilder, GlobSet, GlobSetBuilder};
use regex::RegexBuilder;
use std::fs::File;
use std::io::Read;
use std::path::Path;
use std::path::PathBuf;
use walkdir::WalkDir;

#[derive(Debug, Clone)]
pub struct SearchQuery {
    pub root_dir: PathBuf,
    pub name_pattern: String,
    pub use_regex_name: bool,
    pub content_query: String,
    pub content_case_sensitive: bool,
    pub content_regex: bool,
    pub include_subdirs: bool,
    pub include_hidden: bool,
    pub include_archives: bool,
    pub min_size_bytes: Option<u64>,
    pub max_size_bytes: Option<u64>,
    /// Inclusive lower bound on the modification date (local time).
    pub modified_after: Option<NaiveDate>,
    /// Inclusive upper bound on the modification date (local time).
    pub modified_before: Option<NaiveDate>,
    pub max_results: usize,
}

impl Default for SearchQuery {
    fn default() -> Self {
        Self {
            root_dir: dirs::home_dir().unwrap_or_else(|| PathBuf::from("/")),
            name_pattern: "*".to_string(),
            use_regex_name: false,
            content_query: String::new(),
            content_case_sensitive: false,
            content_regex: false,
            include_subdirs: true,
            include_hidden: false,
            include_archives: false,
            min_size_bytes: None,
            max_size_bytes: None,
            modified_after: None,
            modified_before: None,
            max_results: 2000,
        }
    }
}

/// Parse a user-entered `YYYY-MM-DD` date (also accepts `YYYY.MM.DD` and `YYYY/MM/DD`).
pub fn parse_date(text: &str) -> Option<NaiveDate> {
    let normalized = text.trim().replace(['.', '/'], "-");
    if normalized.is_empty() {
        return None;
    }
    NaiveDate::parse_from_str(&normalized, "%Y-%m-%d").ok()
}

#[derive(Debug, Clone)]
pub struct SearchHit {
    pub path: PathBuf,
    pub is_dir: bool,
    pub size: u64,
    pub preview_line: Option<String>,
    pub archive_member: Option<String>,
}

/// A compiled semicolon-separated filename filter.
pub enum NamePattern {
    Any,
    Glob(GlobSet),
    Substring(String),
}

impl NamePattern {
    pub fn new(pattern: &str) -> Self {
        let pattern = pattern.trim();
        if matches!(pattern, "" | "*" | "*.*") {
            return Self::Any;
        }
        let mut builder = GlobSetBuilder::new();
        for part in pattern
            .split(';')
            .map(str::trim)
            .filter(|part| !part.is_empty())
        {
            let glob = if part.contains(['*', '?', '[']) {
                part.to_string()
            } else {
                format!("*{part}*")
            };
            if let Ok(glob) = GlobBuilder::new(&glob).case_insensitive(true).build() {
                builder.add(glob);
            }
        }
        builder
            .build()
            .map_or_else(|_| Self::Substring(pattern.to_lowercase()), Self::Glob)
    }

    pub fn matches(&self, name: &str) -> bool {
        match self {
            Self::Any => true,
            Self::Glob(glob) => glob.is_match(name),
            Self::Substring(text) => name.to_lowercase().contains(text),
        }
    }
}

pub fn matches_tc_pattern(filename: &str, pattern: &str) -> bool {
    NamePattern::new(pattern).matches(filename)
}

pub fn find_files(query: &SearchQuery) -> Result<Vec<SearchHit>, String> {
    find_files_cancellable(query, &Cancellation::default())
}

pub(crate) fn find_files_cancellable(
    query: &SearchQuery,
    cancel: &Cancellation,
) -> Result<Vec<SearchHit>, String> {
    cancel.check().map_err(|e| e.to_string())?;
    let name_re = if query.use_regex_name && !query.name_pattern.trim().is_empty() {
        Some(
            RegexBuilder::new(query.name_pattern.trim())
                .case_insensitive(true)
                .build()
                .map_err(|e| format!("Invalid name regex: {}", e))?,
        )
    } else {
        None
    };

    let name_pattern = NamePattern::new(&query.name_pattern);
    let content_re = if !query.content_query.is_empty() && query.content_regex {
        Some(
            RegexBuilder::new(&query.content_query)
                .case_insensitive(!query.content_case_sensitive)
                .build()
                .map_err(|e| format!("Invalid content regex: {}", e))?,
        )
    } else {
        None
    };

    if !query.root_dir.is_dir() {
        return Err(format!(
            "Search folder is unavailable: {}",
            query.root_dir.display()
        ));
    }
    let content_needle_lower = query.content_query.to_lowercase();
    let name_matches = |name: &str| {
        name_re
            .as_ref()
            .map_or_else(|| name_pattern.matches(name), |re| re.is_match(name))
    };
    let size_matches = |size| {
        query.min_size_bytes.is_none_or(|min| size >= min)
            && query.max_size_bytes.is_none_or(|max| size <= max)
    };
    let preview = |source: Option<&mut dyn Read>| -> Option<Option<String>> {
        const MAX_SEARCH_BYTES: usize = 16 * 1024 * 1024;
        if query.content_query.is_empty() {
            return Some(None);
        }
        let mut bytes = Vec::new();
        cancel.wrap(source?)
            .take(MAX_SEARCH_BYTES as u64 + 1)
            .read_to_end(&mut bytes)
            .ok()?;
        if bytes.len() > MAX_SEARCH_BYTES {
            return None;
        }
        let (text, _) = tools::decode_text_preview(&bytes);
        text.lines()
            .find(|line| {
                if let Some(re) = &content_re {
                    re.is_match(line)
                } else if query.content_case_sensitive {
                    line.contains(&query.content_query)
                } else {
                    line.to_lowercase().contains(&content_needle_lower)
                }
            })
            .map(|line| Some(line.trim().chars().take(120).collect()))
    };
    let max_depth = if query.include_subdirs { usize::MAX } else { 1 };
    let mut hits = Vec::new();
    let walker = WalkDir::new(&query.root_dir)
        .min_depth(1)
        .max_depth(max_depth)
        .into_iter()
        .filter_entry(|entry| {
            query.include_hidden || !entry.file_name().to_string_lossy().starts_with('.')
        });

    for entry in walker.flatten() {
        cancel.check().map_err(|e| e.to_string())?;
        if hits.len() >= query.max_results {
            break;
        }
        let path = entry.path();
        let is_dir = entry.file_type().is_dir();
        let is_file = entry.file_type().is_file();
        let metadata = entry.metadata().ok();
        let size = metadata
            .as_ref()
            .map_or(0, |meta| if is_dir { 0 } else { meta.len() });
        if query.modified_after.is_some() || query.modified_before.is_some() {
            let date = metadata
                .as_ref()
                .and_then(|meta| meta.modified().ok())
                .map(|time| DateTime::<Local>::from(time).date_naive());
            if !date.is_some_and(|date| {
                query.modified_after.is_none_or(|after| date >= after)
                    && query.modified_before.is_none_or(|before| date <= before)
            }) {
                continue;
            }
        }

        if name_matches(&entry.file_name().to_string_lossy()) && size_matches(size) {
            let mut file = if is_file && !query.content_query.is_empty() {
                File::open(path).ok()
            } else {
                None
            };
            if let Some(preview_line) = preview(file.as_mut().map(|file| file as &mut dyn Read)) {
                hits.push(SearchHit {
                    path: path.to_path_buf(),
                    is_dir,
                    size,
                    preview_line,
                    archive_member: None,
                });
            }
        }

        if query.include_archives
            && is_file
            && fs_entry::is_supported_archive_path(path)
            && hits.len() < query.max_results
        {
            let _ = archive::scan_archive_files(path, cancel, |name, size, source| {
                let path_name = Path::new(name);
                let visible =
                    query.include_hidden || !name.split('/').any(|part| part.starts_with('.'));
                if visible
                    && size_matches(size)
                    && name_matches(&path_name.file_name().unwrap_or_default().to_string_lossy())
                {
                    if let Some(preview_line) = preview(Some(source)) {
                        hits.push(SearchHit {
                            path: path.to_path_buf(),
                            is_dir: false,
                            size,
                            preview_line,
                            archive_member: Some(name.to_string()),
                        });
                    }
                }
                hits.len() < query.max_results
            });
        }
    }

    cancel.check().map_err(|e| e.to_string())?;
    Ok(hits)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn tc_wildcard_matching() {
        assert!(matches_tc_pattern("main.rs", "*.rs;*.toml"));
        assert!(matches_tc_pattern("Cargo.toml", "*.rs;*.toml"));
        assert!(!matches_tc_pattern("README.md", "*.rs;*.toml"));
        assert!(matches_tc_pattern("TotalCommander.app", "commander"));
    }

    #[test]
    fn finds_archive_members_by_name_and_content() {
        use crate::core::archive::{pack_files, ArchiveFormat};
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("source");
        std::fs::create_dir(&source).unwrap();
        let member = source.join("메모.txt");
        std::fs::write(&member, "안녕하세요 Commander").unwrap();
        for (name, format) in [
            ("sample.zip", ArchiveFormat::Zip),
            ("sample.tar.gz", ArchiveFormat::TarGz),
        ] {
            pack_files(
                std::slice::from_ref(&member),
                &dir.path().join(name),
                format,
            )
            .unwrap();
        }
        let hits = find_files(&SearchQuery {
            root_dir: dir.path().to_path_buf(),
            name_pattern: "*.txt".into(),
            content_query: "Commander".into(),
            include_subdirs: false,
            include_archives: true,
            ..SearchQuery::default()
        })
        .unwrap();
        assert_eq!(hits.len(), 2);
        assert!(hits
            .iter()
            .all(|hit| hit.archive_member.as_deref() == Some("메모.txt")
                && hit.preview_line.as_deref() == Some("안녕하세요 Commander")));
    }

    #[test]
    fn date_parsing_variants() {
        assert_eq!(
            parse_date("2026-12-12"),
            NaiveDate::from_ymd_opt(2026, 12, 12)
        );
        assert_eq!(
            parse_date("2026.12.12"),
            NaiveDate::from_ymd_opt(2026, 12, 12)
        );
        assert_eq!(parse_date("not a date"), None);
    }
}
