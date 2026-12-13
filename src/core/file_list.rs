use crate::core::fs_entry::FileEntry;
use chrono::Local;
use std::fmt::Write as _;
use std::path::Path;

#[derive(Debug, Clone, Copy)]
pub struct FileListOptions {
    /// Emit tab-separated columns instead of aligned plain text.
    pub csv: bool,
    /// Include the full path instead of just the entry name.
    pub full_paths: bool,
    /// Include size / date / permission columns.
    pub detail: bool,
    /// Include files; disable to print folders only.
    pub include_files: bool,
    /// Include folders; disable to print files only.
    pub include_dirs: bool,
}

impl Default for FileListOptions {
    fn default() -> Self {
        Self {
            csv: false,
            full_paths: false,
            detail: true,
            include_files: true,
            include_dirs: true,
        }
    }
}

fn human_size(size: u64) -> String {
    const UNITS: [&str; 5] = ["B", "KB", "MB", "GB", "TB"];
    let mut value = size as f64;
    let mut unit = 0usize;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    if unit == 0 {
        format!("{} {}", size, UNITS[unit])
    } else {
        format!("{:.1} {}", value, UNITS[unit])
    }
}

/// Build a printable / exportable listing of the pane contents.
pub fn build_file_list(dir: &Path, entries: &[FileEntry], opts: FileListOptions) -> String {
    let mut rows: Vec<&FileEntry> = entries
        .iter()
        .filter(|e| !e.is_parent)
        .filter(|e| {
            (e.is_dir && opts.include_dirs) || (!e.is_dir && opts.include_files)
        })
        .collect();
    rows.sort_by(|a, b| {
        b.is_dir
            .cmp(&a.is_dir)
            .then_with(|| a.name.to_lowercase().cmp(&b.name.to_lowercase()))
    });

    let mut out = String::new();
    if opts.csv {
        if opts.detail {
            let _ = writeln!(out, "Name\tType\tSize\tModified\tPermissions");
        } else {
            let _ = writeln!(out, "Name");
        }
        for e in &rows {
            let name = if opts.full_paths {
                e.path.to_string_lossy().into_owned()
            } else {
                e.name.clone()
            };
            if opts.detail {
                let kind = if e.is_dir { "Folder" } else { "File" };
                let size = if e.is_dir { String::new() } else { e.size.to_string() };
                let modified = e
                    .modified
                    .map(|d| d.format("%Y-%m-%d %H:%M:%S").to_string())
                    .unwrap_or_default();
                let _ = writeln!(
                    out,
                    "{}\t{}\t{}\t{}\t{}",
                    name, kind, size, modified, e.permissions_str
                );
            } else {
                let _ = writeln!(out, "{}", name);
            }
        }
        return out;
    }

    let _ = writeln!(out, "File list for {}", dir.display());
    let _ = writeln!(
        out,
        "Generated {} by VeloCommand",
        Local::now().format("%Y-%m-%d %H:%M:%S")
    );
    if opts.full_paths {
        let _ = writeln!(out, "Paths are absolute.");
    }
    let _ = writeln!(out, "{}", "-".repeat(78));

    let mut files = 0usize;
    let mut dirs = 0usize;
    let mut total = 0u64;
    for e in &rows {
        let name = if opts.full_paths {
            e.path.to_string_lossy().into_owned()
        } else if e.is_dir {
            format!("{}/", e.name)
        } else {
            e.name.clone()
        };
        if e.is_dir {
            dirs += 1;
        } else {
            files += 1;
            total += e.size;
        }
        if opts.detail {
            let size = if e.is_dir {
                "<DIR>".to_string()
            } else {
                human_size(e.size)
            };
            let modified = e
                .modified
                .map(|d| d.format("%Y-%m-%d %H:%M").to_string())
                .unwrap_or_else(|| "-".repeat(16));
            let _ = writeln!(out, "{:<46} {:>10}  {}", truncate(&name, 46), size, modified);
        } else {
            let _ = writeln!(out, "{}", name);
        }
    }

    let _ = writeln!(out, "{}", "-".repeat(78));
    if opts.detail {
        let _ = writeln!(
            out,
            "{} folder(s), {} file(s), {} total",
            dirs,
            files,
            human_size(total)
        );
    } else {
        let _ = writeln!(out, "{} item(s)", rows.len());
    }
    out
}

fn truncate(text: &str, max: usize) -> String {
    if text.chars().count() <= max {
        return text.to_string();
    }
    let mut s: String = text.chars().take(max.saturating_sub(1)).collect();
    s.push('…');
    s
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::core::fs_entry::FileEntry;
    use chrono::Local;
    use std::path::PathBuf;

    fn entry(name: &str, is_dir: bool, size: u64) -> FileEntry {
        FileEntry {
            name: name.to_string(),
            stem: name.to_string(),
            extension: String::new(),
            path: PathBuf::from("/tmp").join(name),
            is_dir,
            is_parent: false,
            is_symlink: false,
            is_hidden: false,
            is_archive: false,
            size,
            calculated_dir_size: None,
            modified: Some(Local::now()),
            permissions_str: "rwxr-xr-x".to_string(),
        }
    }

    #[test]
    fn builds_plain_and_csv_lists() {
        let entries = vec![
            entry("docs", true, 0),
            entry("a.txt", false, 1536),
            entry("b.txt", false, 42),
        ];
        let text = build_file_list(Path::new("/tmp"), &entries, FileListOptions::default());
        assert!(text.contains("File list for /tmp"));
        assert!(text.contains("a.txt"));
        assert!(text.contains("1.5 KB"));
        assert!(text.contains("1 folder(s), 2 file(s)"));

        let csv = build_file_list(
            Path::new("/tmp"),
            &entries,
            FileListOptions {
                csv: true,
                ..Default::default()
            },
        );
        assert!(csv.starts_with("Name\tType\tSize"));
        assert!(csv.contains("a.txt\tFile\t1536"));

        let files_only = build_file_list(
            Path::new("/tmp"),
            &entries,
            FileListOptions {
                include_dirs: false,
                csv: true,
                detail: false,
                ..Default::default()
            },
        );
        assert!(!files_only.contains("docs"));
        assert!(files_only.contains("a.txt"));
    }
}
