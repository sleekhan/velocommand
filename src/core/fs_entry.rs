use chrono::{DateTime, Local};
use icu_normalizer::ComposingNormalizer;
use serde::{Deserialize, Serialize};
use std::borrow::Cow;
use std::cmp::Reverse;
use std::fs;
use std::path::{Path, PathBuf};
use std::time::SystemTime;
use walkdir::WalkDir;

#[cfg(unix)]
use std::os::unix::fs::PermissionsExt;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SortField {
    Name,
    Extension,
    Size,
    Modified,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
pub enum SortOrder {
    Ascending,
    Descending,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize, Default)]
pub enum PaneViewMode {
    #[default]
    List,
    Thumbnails,
    Brief,
}

impl SortOrder {
    pub fn toggle(self) -> Self {
        match self {
            SortOrder::Ascending => SortOrder::Descending,
            SortOrder::Descending => SortOrder::Ascending,
        }
    }
}

#[derive(Debug, Clone)]
pub struct FileEntry {
    pub name: String,
    pub stem: String,
    pub extension: String,
    pub path: PathBuf,
    pub is_dir: bool,
    pub is_parent: bool,
    pub is_symlink: bool,
    pub is_hidden: bool,
    pub is_archive: bool,
    pub size: u64,
    pub calculated_dir_size: Option<u64>,
    pub modified: Option<DateTime<Local>>,
    pub permissions_str: String,
}

impl FileEntry {
    pub fn parent_entry(parent_path: PathBuf) -> Self {
        Self {
            name: "..".to_string(),
            stem: "..".to_string(),
            extension: String::new(),
            path: parent_path,
            is_dir: true,
            is_parent: true,
            is_symlink: false,
            is_hidden: false,
            is_archive: false,
            size: 0,
            calculated_dir_size: None,
            modified: None,
            permissions_str: String::new(),
        }
    }

    pub fn from_path(path: &Path) -> Option<Self> {
        let name = path.file_name()?.to_string_lossy().into_owned();
        let sym_meta = fs::symlink_metadata(path).ok()?;
        let is_symlink = sym_meta.file_type().is_symlink();
        let meta = if is_symlink {
            fs::metadata(path).unwrap_or(sym_meta)
        } else {
            sym_meta
        };
        let is_dir = meta.is_dir();
        let is_hidden = name.starts_with('.');

        let (stem, extension) = if is_dir {
            (name.clone(), String::new())
        } else {
            split_stem_ext(&name)
        };

        let is_archive = !is_dir && is_supported_archive_path(path);
        let size = if is_dir { 0 } else { meta.len() };
        let modified = meta
            .modified()
            .ok()
            .map(|st: SystemTime| DateTime::<Local>::from(st));
        let permissions_str = format_permissions(&meta, is_dir, is_symlink);

        Some(Self {
            name,
            stem,
            extension,
            path: path.to_path_buf(),
            is_dir,
            is_parent: false,
            is_symlink,
            is_hidden,
            is_archive,
            size,
            calculated_dir_size: None,
            modified,
            permissions_str,
        })
    }

    pub fn display_size(&self) -> String {
        if self.is_parent {
            return "<UP>".to_string();
        }
        if self.is_dir {
            if let Some(sz) = self.calculated_dir_size {
                return format_size(sz);
            }
            return "<DIR>".to_string();
        }
        format_size(self.size)
    }

    pub fn display_modified(&self) -> String {
        if self.is_parent {
            return String::new();
        }
        match self.modified {
            Some(dt) => dt.format("%Y-%m-%d %H:%M").to_string(),
            None => String::new(),
        }
    }
}

/// Compose decomposed characters for display while preserving the stored name and path.
pub(crate) fn display_filename(name: &str) -> Cow<'_, str> {
    ComposingNormalizer::new_nfc().normalize(name)
}

/// Compose decomposed characters in a filesystem path for display.
pub(crate) fn display_path(path: &Path) -> String {
    display_filename(&path.to_string_lossy()).into_owned()
}

pub fn split_stem_ext(name: &str) -> (String, String) {
    if let Some(dot) = name.rfind('.') {
        if dot > 0 && dot + 1 < name.len() {
            return (name[..dot].to_string(), name[dot + 1..].to_string());
        }
    }
    (name.to_string(), String::new())
}

pub fn is_supported_archive_ext(ext: &str) -> bool {
    matches!(
        ext.to_ascii_lowercase().as_str(),
        "zip"
            | "tar"
            | "tgz"
            | "gz"
            | "jar"
            | "epub"
            | "tbz"
            | "tbz2"
            | "bz2"
            | "txz"
            | "xz"
            | "tzst"
            | "zst"
    )
}

pub fn is_supported_archive_path(path: &Path) -> bool {
    let lower = path
        .file_name()
        .map(|s| s.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    crate::core::archive::is_external_tar_name(&lower)
        || lower.ends_with(".zip")
        || lower.ends_with(".tar")
        || lower.ends_with(".tar.gz")
        || lower.ends_with(".tgz")
        || lower.ends_with(".jar")
        || lower.ends_with(".epub")
        || lower.ends_with(".tar.bz2")
        || lower.ends_with(".tbz2")
        || lower.ends_with(".tbz")
        || lower.ends_with(".tar.xz")
        || lower.ends_with(".txz")
        || lower.ends_with(".tar.zst")
        || lower.ends_with(".tzst")
}

#[cfg(unix)]
fn format_permissions(meta: &fs::Metadata, is_dir: bool, is_symlink: bool) -> String {
    let mode = meta.permissions().mode();
    let mut s = String::with_capacity(10);
    s.push(if is_symlink {
        'l'
    } else if is_dir {
        'd'
    } else {
        '-'
    });
    let flags = [
        (0o400, 'r'),
        (0o200, 'w'),
        (0o100, 'x'),
        (0o040, 'r'),
        (0o020, 'w'),
        (0o010, 'x'),
        (0o004, 'r'),
        (0o002, 'w'),
        (0o001, 'x'),
    ];
    for (bit, ch) in flags {
        s.push(if mode & bit != 0 { ch } else { '-' });
    }
    s
}

#[cfg(not(unix))]
fn format_permissions(meta: &fs::Metadata, is_dir: bool, _is_symlink: bool) -> String {
    if is_dir {
        "d---------".to_string()
    } else if meta.permissions().readonly() {
        "-r--r--r--".to_string()
    } else {
        "-rw-rw-rw-".to_string()
    }
}

pub fn list_directory(
    dir: &Path,
    show_hidden: bool,
    sort_field: SortField,
    sort_order: SortOrder,
    dirs_first: bool,
) -> Result<Vec<FileEntry>, String> {
    let read_dir =
        fs::read_dir(dir).map_err(|e| format!("Cannot read {}: {}", dir.display(), e))?;
    let mut entries = Vec::new();

    if let Some(parent) = dir.parent() {
        entries.push(FileEntry::parent_entry(parent.to_path_buf()));
    }

    let mut items = Vec::new();
    for entry in read_dir.flatten() {
        if let Some(fe) = FileEntry::from_path(&entry.path()) {
            if !show_hidden && fe.is_hidden {
                continue;
            }
            items.push(fe);
        }
    }

    sort_entries(&mut items, sort_field, sort_order, dirs_first);
    entries.extend(items);
    Ok(entries)
}

/// Recursively list all files below `dir` as a flat "branch view" (Total Commander Ctrl+Shift+B).
/// Entries are named by their path relative to `dir`, so selections stay unambiguous.
pub fn list_directory_branch(
    dir: &Path,
    roots: &[PathBuf],
    show_hidden: bool,
    sort_field: SortField,
    sort_order: SortOrder,
    dirs_first: bool,
) -> Result<Vec<FileEntry>, String> {
    if !dir.is_dir() {
        return Err(format!("Not a directory: {}", dir.display()));
    }
    let mut entries = Vec::new();
    if let Some(parent) = dir.parent() {
        entries.push(FileEntry::parent_entry(parent.to_path_buf()));
    }

    let mut items = Vec::new();
    let roots = if roots.is_empty() {
        vec![dir]
    } else {
        roots.iter().map(PathBuf::as_path).collect()
    };
    for root in roots {
        let walker = WalkDir::new(root)
            .min_depth(1)
            .follow_links(false)
            .into_iter()
            .filter_entry(|e| show_hidden || !e.file_name().to_string_lossy().starts_with('.'));
        for entry in walker.flatten() {
            if !entry.file_type().is_file() {
                continue;
            }
            let Ok(relative) = entry.path().strip_prefix(dir) else {
                continue;
            };
            let Some(mut file) = FileEntry::from_path(entry.path()) else {
                continue;
            };
            file.name = relative.to_string_lossy().into_owned();
            file.stem = if file.extension.is_empty() {
                file.name.clone()
            } else {
                file.name[..file.name.len() - file.extension.len() - 1].to_string()
            };
            items.push(file);
        }
    }

    sort_entries(&mut items, sort_field, sort_order, dirs_first);
    entries.extend(items);
    Ok(entries)
}

pub fn sort_entries(
    entries: &mut [FileEntry],
    field: SortField,
    order: SortOrder,
    dirs_first: bool,
) {
    let key = |entry: &FileEntry| {
        let detail = match field {
            SortField::Name => (String::new(), 0, None),
            SortField::Extension => (entry.extension.to_lowercase(), 0, None),
            SortField::Size => (
                String::new(),
                entry.calculated_dir_size.unwrap_or(entry.size),
                None,
            ),
            SortField::Modified => (String::new(), 0, entry.modified),
        };
        (detail, entry.name.to_lowercase())
    };
    let group = |entry: &FileEntry| (!entry.is_parent, dirs_first && !entry.is_dir);
    match order {
        SortOrder::Ascending => entries.sort_by_cached_key(|entry| (group(entry), key(entry))),
        SortOrder::Descending => {
            entries.sort_by_cached_key(|entry| (group(entry), Reverse(key(entry))))
        }
    }
}

pub fn format_size(bytes: u64) -> String {
    const KB: f64 = 1024.0;
    const MB: f64 = KB * 1024.0;
    const GB: f64 = MB * 1024.0;
    const TB: f64 = GB * 1024.0;
    let b = bytes as f64;
    if b >= TB {
        format!("{:.2} TB", b / TB)
    } else if b >= GB {
        format!("{:.2} GB", b / GB)
    } else if b >= MB {
        format!("{:.1} MB", b / MB)
    } else if b >= KB {
        format!("{:.1} KB", b / KB)
    } else {
        format!("{} B", bytes)
    }
}

#[derive(Debug, Clone)]
pub struct DiskSpace {
    pub free_bytes: u64,
    pub total_bytes: u64,
}

#[cfg(unix)]
pub fn disk_space(path: &Path) -> Option<DiskSpace> {
    use std::ffi::CString;
    use std::os::unix::ffi::OsStrExt;

    let c_path = CString::new(path.as_os_str().as_bytes()).ok()?;
    let mut stat: libc::statvfs = unsafe { std::mem::zeroed() };
    let rc = unsafe { libc::statvfs(c_path.as_ptr(), &mut stat) };
    if rc == 0 {
        let block_size = if stat.f_frsize > 0 {
            stat.f_frsize as u64
        } else {
            stat.f_bsize as u64
        };
        let total_bytes = (stat.f_blocks as u64).saturating_mul(block_size);
        let free_bytes = (stat.f_bavail as u64).saturating_mul(block_size);
        Some(DiskSpace {
            free_bytes,
            total_bytes,
        })
    } else {
        None
    }
}

#[cfg(not(unix))]
pub fn disk_space(_path: &Path) -> Option<DiskSpace> {
    None
}

#[derive(Debug, Clone)]
pub struct VolumeShortcut {
    pub label: String,
    pub path: PathBuf,
}

/// Discover macOS / Unix quick-access volumes and user directories for the Drive Bar.
pub fn discover_volumes() -> Vec<VolumeShortcut> {
    let mut list = Vec::new();
    list.push(VolumeShortcut {
        label: "/".to_string(),
        path: PathBuf::from("/"),
    });
    if let Some(home) = dirs::home_dir() {
        list.push(VolumeShortcut {
            label: "~".to_string(),
            path: home.clone(),
        });
        for (label, sub) in [
            ("Desktop", "Desktop"),
            ("Documents", "Documents"),
            ("Downloads", "Downloads"),
        ] {
            let p = home.join(sub);
            if p.is_dir() {
                list.push(VolumeShortcut {
                    label: label.to_string(),
                    path: p,
                });
            }
        }
    }
    let apps = PathBuf::from("/Applications");
    if apps.is_dir() {
        list.push(VolumeShortcut {
            label: "Apps".to_string(),
            path: apps,
        });
    }
    let vols = PathBuf::from("/Volumes");
    if let Ok(rd) = fs::read_dir(&vols) {
        let mut mounted: Vec<VolumeShortcut> = rd
            .flatten()
            .filter_map(|e| {
                let p = e.path();
                if p.is_dir() {
                    let name = display_filename(&e.file_name().to_string_lossy()).into_owned();
                    Some(VolumeShortcut {
                        label: name,
                        path: p,
                    })
                } else {
                    None
                }
            })
            .collect();
        mounted.sort_by(|a, b| a.label.to_lowercase().cmp(&b.label.to_lowercase()));
        list.extend(mounted);
    }
    list
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn display_filename_composes_decomposed_hangul() {
        let name = "\u{1112}\u{1161}\u{11ab}\u{1100}\u{1173}\u{11af}.txt";
        assert_eq!(display_filename(name), "한글.txt");
        assert_eq!(display_filename("한글.txt"), "한글.txt");
        assert_eq!(display_filename("ㄱ_①.txt"), "ㄱ_①.txt");
    }

    #[test]
    fn split_stem_ext_cases() {
        assert_eq!(
            split_stem_ext("report.pdf"),
            ("report".into(), "pdf".into())
        );
        assert_eq!(
            split_stem_ext("archive.tar.gz"),
            ("archive.tar".into(), "gz".into())
        );
        assert_eq!(
            split_stem_ext(".gitignore"),
            (".gitignore".into(), "".into())
        );
        assert_eq!(split_stem_ext("Makefile"), ("Makefile".into(), "".into()));
    }

    #[test]
    fn format_size_human_readable() {
        assert_eq!(format_size(512), "512 B");
        assert_eq!(format_size(2048), "2.0 KB");
        assert_eq!(format_size(5 * 1024 * 1024), "5.0 MB");
    }

    #[test]
    fn branch_listing_includes_nested_relative_paths() {
        let base =
            std::env::temp_dir().join(format!("velocommand_branch_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(base.join("sub/deep")).unwrap();
        fs::write(base.join("top.txt"), b"top").unwrap();
        fs::write(base.join("sub/deep/nested.txt"), b"nested").unwrap();

        let items = list_directory_branch(
            &base,
            &[],
            false,
            SortField::Name,
            SortOrder::Ascending,
            true,
        )
        .unwrap();
        let names: Vec<&str> = items.iter().map(|e| e.name.as_str()).collect();
        assert!(names.contains(&"top.txt"));
        assert!(names.contains(&"sub/deep/nested.txt"));
        assert!(items.iter().all(|e| !e.is_dir || e.is_parent));

        let _ = fs::remove_dir_all(&base);
    }
}
