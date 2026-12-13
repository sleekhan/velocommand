use crate::platform::macos_bridge;
use std::fs;
use std::path::{Path, PathBuf};
use walkdir::WalkDir;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, serde::Serialize, serde::Deserialize)]
pub enum OverwritePolicy {
    #[default]
    Overwrite,
    Skip,
    AutoRename,
}

#[derive(Debug, Clone, Default)]
pub struct OpSummary {
    pub files_processed: usize,
    pub dirs_processed: usize,
    pub bytes_processed: u64,
    pub skipped: usize,
    pub errors: Vec<String>,
}

/// Compute recursive size and file/dir counts for a directory (Space / Alt+Shift+Enter).
pub fn calculate_dir_size(path: &Path) -> (u64, usize, usize) {
    let mut total_bytes = 0u64;
    let mut files = 0usize;
    let mut dirs = 0usize;
    for entry in WalkDir::new(path).into_iter().flatten() {
        if let Ok(meta) = entry.metadata() {
            if meta.is_dir() {
                dirs += 1;
            } else {
                files += 1;
                total_bytes = total_bytes.saturating_add(meta.len());
            }
        }
    }
    (total_bytes, files, dirs.saturating_sub(1))
}

fn unique_dest_path(dest: &Path) -> PathBuf {
    if !dest.exists() {
        return dest.to_path_buf();
    }
    let parent = dest.parent().unwrap_or_else(|| Path::new("."));
    let name = dest
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "file".to_string());
    let (stem, ext) = crate::core::fs_entry::split_stem_ext(&name);
    for i in 1..10_000 {
        let candidate_name = if ext.is_empty() {
            format!("{} ({})", stem, i)
        } else {
            format!("{} ({}).{}", stem, i, ext)
        };
        let candidate = parent.join(candidate_name);
        if !candidate.exists() {
            return candidate;
        }
    }
    dest.to_path_buf()
}

/// Copy a list of source paths into `dest_dir` (F5).
pub fn copy_paths(
    sources: &[PathBuf],
    dest_dir: &Path,
    policy: OverwritePolicy,
) -> OpSummary {
    let mut summary = OpSummary::default();
    if !dest_dir.is_dir() {
        if let Err(e) = fs::create_dir_all(dest_dir) {
            summary
                .errors
                .push(format!("Cannot create {}: {}", dest_dir.display(), e));
            return summary;
        }
    }

    for src in sources {
        let Some(name) = src.file_name() else {
            continue;
        };
        let mut target = dest_dir.join(name);

        // Guard against copying a directory into itself
        if src.is_dir() && target.starts_with(src) {
            summary.errors.push(format!(
                "Cannot copy directory into itself: {}",
                src.display()
            ));
            continue;
        }

        if target == *src {
            match policy {
                OverwritePolicy::AutoRename => target = unique_dest_path(&target),
                OverwritePolicy::Skip | OverwritePolicy::Overwrite => {
                    target = unique_dest_path(&target);
                }
            }
        }

        copy_single(src, &target, policy, &mut summary);
    }

    summary
}

fn copy_single(src: &Path, target: &Path, policy: OverwritePolicy, summary: &mut OpSummary) {
    if src.is_dir() {
        let final_dir = if target.exists() && policy == OverwritePolicy::AutoRename {
            unique_dest_path(target)
        } else {
            target.to_path_buf()
        };
        if let Err(e) = fs::create_dir_all(&final_dir) {
            summary
                .errors
                .push(format!("mkdir {}: {}", final_dir.display(), e));
            return;
        }
        summary.dirs_processed += 1;
        match fs::read_dir(src) {
            Ok(rd) => {
                for entry in rd.flatten() {
                    let child_src = entry.path();
                    let child_dst = final_dir.join(entry.file_name());
                    copy_single(&child_src, &child_dst, policy, summary);
                }
            }
            Err(e) => summary
                .errors
                .push(format!("read_dir {}: {}", src.display(), e)),
        }
    } else {
        let final_target = if target.exists() {
            match policy {
                OverwritePolicy::Skip => {
                    summary.skipped += 1;
                    return;
                }
                OverwritePolicy::AutoRename => unique_dest_path(target),
                OverwritePolicy::Overwrite => target.to_path_buf(),
            }
        } else {
            target.to_path_buf()
        };

        match fs::copy(src, &final_target) {
            Ok(bytes) => {
                summary.files_processed += 1;
                summary.bytes_processed = summary.bytes_processed.saturating_add(bytes);
            }
            Err(e) => summary.errors.push(format!(
                "copy {} -> {}: {}",
                src.display(),
                final_target.display(),
                e
            )),
        }
    }
}

/// Move a list of source paths into `dest_dir` (F6).
/// Uses atomic `fs::rename` when on the same filesystem, falling back to copy + remove.
pub fn move_paths(
    sources: &[PathBuf],
    dest_dir: &Path,
    policy: OverwritePolicy,
) -> OpSummary {
    let mut summary = OpSummary::default();
    if !dest_dir.is_dir() {
        if let Err(e) = fs::create_dir_all(dest_dir) {
            summary
                .errors
                .push(format!("Cannot create {}: {}", dest_dir.display(), e));
            return summary;
        }
    }

    for src in sources {
        let Some(name) = src.file_name() else {
            continue;
        };
        let mut target = dest_dir.join(name);
        if target == *src {
            summary.skipped += 1;
            continue;
        }
        if src.is_dir() && target.starts_with(src) {
            summary.errors.push(format!(
                "Cannot move directory into itself: {}",
                src.display()
            ));
            continue;
        }
        if target.exists() {
            match policy {
                OverwritePolicy::Skip => {
                    summary.skipped += 1;
                    continue;
                }
                OverwritePolicy::AutoRename => target = unique_dest_path(&target),
                OverwritePolicy::Overwrite => {
                    if target.is_dir() {
                        let _ = fs::remove_dir_all(&target);
                    } else {
                        let _ = fs::remove_file(&target);
                    }
                }
            }
        }

        match fs::rename(src, &target) {
            Ok(()) => {
                if target.is_dir() {
                    summary.dirs_processed += 1;
                } else {
                    summary.files_processed += 1;
                    if let Ok(m) = fs::metadata(&target) {
                        summary.bytes_processed = summary.bytes_processed.saturating_add(m.len());
                    }
                }
            }
            Err(_) => {
                // Cross-device move fallback: copy then remove
                let mut sub = OpSummary::default();
                copy_single(src, &target, policy, &mut sub);
                if sub.errors.is_empty() {
                    let rm_res = if src.is_dir() {
                        fs::remove_dir_all(src)
                    } else {
                        fs::remove_file(src)
                    };
                    if let Err(e) = rm_res {
                        summary
                            .errors
                            .push(format!("remove source {}: {}", src.display(), e));
                    }
                }
                summary.files_processed += sub.files_processed;
                summary.dirs_processed += sub.dirs_processed;
                summary.bytes_processed = summary
                    .bytes_processed
                    .saturating_add(sub.bytes_processed);
                summary.skipped += sub.skipped;
                summary.errors.extend(sub.errors);
            }
        }
    }

    summary
}

/// Rename a single file/folder in place (Shift+F6).
pub fn rename_single(src: &Path, new_name: &str) -> Result<PathBuf, String> {
    let trimmed = new_name.trim();
    if trimmed.is_empty() || trimmed.contains('/') {
        return Err("Invalid file name".to_string());
    }
    let parent = src.parent().ok_or_else(|| "No parent directory".to_string())?;
    let dst = parent.join(trimmed);
    if dst == src {
        return Ok(dst);
    }
    if dst.exists() {
        return Err(format!("Target already exists: {}", trimmed));
    }
    fs::rename(src, &dst).map_err(|e| format!("Rename failed: {}", e))?;
    Ok(dst)
}

/// Create one or more directories (F7). Supports Total Commander's `|` separator and nested `a/b/c`.
pub fn create_directories(base_dir: &Path, spec: &str) -> Result<Vec<PathBuf>, String> {
    let mut created = Vec::new();
    for raw in spec.split('|') {
        let part = raw.trim();
        if part.is_empty() {
            continue;
        }
        let target = if Path::new(part).is_absolute() {
            PathBuf::from(part)
        } else {
            base_dir.join(part)
        };
        fs::create_dir_all(&target)
            .map_err(|e| format!("Failed to create {}: {}", target.display(), e))?;
        created.push(target);
    }
    if created.is_empty() {
        return Err("Directory name is empty".to_string());
    }
    Ok(created)
}

/// Create a new empty text file (Shift+F4).
pub fn create_empty_file(base_dir: &Path, name: &str) -> Result<PathBuf, String> {
    let trimmed = name.trim();
    if trimmed.is_empty() {
        return Err("File name is empty".to_string());
    }
    let target = base_dir.join(trimmed);
    if target.exists() {
        return Ok(target);
    }
    if let Some(p) = target.parent() {
        fs::create_dir_all(p).map_err(|e| format!("mkdir failed: {}", e))?;
    }
    fs::write(&target, b"").map_err(|e| format!("Cannot create file: {}", e))?;
    Ok(target)
}

/// Delete paths to macOS Trash (F8) or permanently (Shift+F8).
pub fn delete_paths(paths: &[PathBuf], permanent: bool) -> OpSummary {
    let mut summary = OpSummary::default();
    for p in paths {
        if !permanent {
            if macos_bridge::trash_file(p) {
                if p.is_dir() {
                    summary.dirs_processed += 1;
                } else {
                    summary.files_processed += 1;
                }
                continue;
            }
        }
        let res = if p.is_dir() && !p.is_symlink() {
            fs::remove_dir_all(p)
        } else {
            fs::remove_file(p)
        };
        match res {
            Ok(()) => {
                if p.is_dir() {
                    summary.dirs_processed += 1;
                } else {
                    summary.files_processed += 1;
                }
            }
            Err(e) => summary
                .errors
                .push(format!("Delete {}: {}", p.display(), e)),
        }
    }
    summary
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn copy_move_mkdir_delete_roundtrip() {
        let base = std::env::temp_dir().join(format!(
            "velocommand_ops_test_{}",
            std::process::id()
        ));
        let _ = fs::remove_dir_all(&base);
        let src_dir = base.join("src");
        let dst_dir = base.join("dst");
        fs::create_dir_all(&src_dir).unwrap();
        fs::create_dir_all(&dst_dir).unwrap();

        let file = src_dir.join("hello.txt");
        fs::write(&file, b"hello total commander").unwrap();

        let s = copy_paths(&[file.clone()], &dst_dir, OverwritePolicy::Overwrite);
        assert!(s.errors.is_empty());
        assert_eq!(s.files_processed, 1);
        assert!(dst_dir.join("hello.txt").exists());

        let dirs = create_directories(&base, "alpha/beta | gamma").unwrap();
        assert_eq!(dirs.len(), 2);
        assert!(base.join("alpha/beta").is_dir());
        assert!(base.join("gamma").is_dir());

        let renamed = rename_single(&dst_dir.join("hello.txt"), "world.txt").unwrap();
        assert!(renamed.exists());

        let del = delete_paths(&[base.clone()], true);
        assert!(del.errors.is_empty());
        assert!(!base.exists());
    }
}
