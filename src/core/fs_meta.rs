use chrono::{DateTime, Local};
use std::fs;
use std::path::{Path, PathBuf};
use walkdir::WalkDir;

#[cfg(unix)]
use std::os::unix::fs::{MetadataExt, PermissionsExt};

pub fn read_mode(path: &Path) -> std::io::Result<u32> {
    let metadata = fs::metadata(path)?;
    #[cfg(unix)]
    return Ok(metadata.permissions().mode());
    #[cfg(not(unix))]
    return Ok(if metadata.permissions().readonly() {
        0o444
    } else {
        0o644
    });
}

/// Detailed metadata shown by the Total Commander style "Properties" dialog.
#[derive(Debug, Clone)]
pub struct FileProperties {
    pub path: PathBuf,
    pub is_dir: bool,
    pub is_symlink: bool,
    pub link_target: Option<PathBuf>,
    pub size: u64,
    pub file_count: Option<u64>,
    pub dir_count: Option<u64>,
    pub modified: Option<DateTime<Local>>,
    pub created: Option<DateTime<Local>>,
    pub accessed: Option<DateTime<Local>>,
    pub mode: u32,
    pub permissions_str: String,
    pub readonly: bool,
    pub owner: Option<String>,
    pub group: Option<String>,
    pub uid: u32,
    pub gid: u32,
}

#[cfg(unix)]
fn owner_name(uid: u32) -> Option<String> {
    use std::ffi::CStr;
    unsafe {
        let pw = libc::getpwuid(uid);
        if pw.is_null() {
            return None;
        }
        let name = (*pw).pw_name;
        if name.is_null() {
            None
        } else {
            Some(CStr::from_ptr(name).to_string_lossy().into_owned())
        }
    }
}

#[cfg(unix)]
fn group_name(gid: u32) -> Option<String> {
    use std::ffi::CStr;
    unsafe {
        let gr = libc::getgrgid(gid);
        if gr.is_null() {
            return None;
        }
        let name = (*gr).gr_name;
        if name.is_null() {
            None
        } else {
            Some(CStr::from_ptr(name).to_string_lossy().into_owned())
        }
    }
}

/// Convert a Unix mode to an `rwxr-xr-x` style string.
pub fn mode_to_rwx(mode: u32, is_dir: bool, is_symlink: bool) -> String {
    let mut s = String::with_capacity(10);
    s.push(if is_symlink {
        'l'
    } else if is_dir {
        'd'
    } else {
        '-'
    });
    for (bit, ch) in [
        (0o400, 'r'),
        (0o200, 'w'),
        (0o100, 'x'),
        (0o040, 'r'),
        (0o020, 'w'),
        (0o010, 'x'),
        (0o004, 'r'),
        (0o002, 'w'),
        (0o001, 'x'),
    ] {
        s.push(if mode & bit != 0 { ch } else { '-' });
    }
    s
}

pub fn mode_to_octal(mode: u32) -> String {
    format!("{:04o}", mode & 0o7777)
}

pub fn parse_octal(text: &str) -> Option<u32> {
    let text = text.trim();
    let digits = text.strip_prefix("0o").unwrap_or(text);
    if digits.is_empty() || !digits.bytes().all(|digit| matches!(digit, b'0'..=b'7')) {
        return None;
    }
    u32::from_str_radix(digits, 8).ok().filter(|&mode| mode <= 0o7777)
}

/// Read complete properties, including recursive statistics for directories.
pub fn read_properties(path: &Path) -> Result<FileProperties, String> {
    let sym_meta = fs::symlink_metadata(path)
        .map_err(|e| format!("Cannot inspect {}: {}", path.display(), e))?;
    let is_symlink = sym_meta.file_type().is_symlink();
    let meta = fs::metadata(path).unwrap_or_else(|_| sym_meta.clone());
    let is_dir = meta.is_dir();

    let mut size = if is_dir { 0 } else { meta.len() };
    let mut file_count = None;
    let mut dir_count = None;
    if is_dir {
        let mut bytes = 0u64;
        let mut files = 0u64;
        let mut dirs = 0u64;
        for entry in WalkDir::new(path).into_iter().flatten() {
            if entry.depth() == 0 {
                continue;
            }
            if entry.file_type().is_dir() {
                dirs += 1;
            } else if let Ok(m) = entry.metadata() {
                files += 1;
                bytes = bytes.saturating_add(m.len());
            }
        }
        size = bytes;
        file_count = Some(files);
        dir_count = Some(dirs);
    }

    #[cfg(unix)]
    let mode = sym_meta.permissions().mode();
    #[cfg(not(unix))]
    let mode = if sym_meta.permissions().readonly() {
        0o444
    } else {
        0o666
    };

    #[cfg(unix)]
    let (uid, gid) = (sym_meta.uid(), sym_meta.gid());
    #[cfg(not(unix))]
    let (uid, gid) = (0, 0);

    let modified = meta.modified().ok().map(DateTime::<Local>::from);
    let created = meta.created().ok().map(DateTime::<Local>::from);
    let accessed = meta.accessed().ok().map(DateTime::<Local>::from);
    let link_target = if is_symlink {
        fs::read_link(path).ok()
    } else {
        None
    };

    #[cfg(unix)]
    let (owner, group) = (owner_name(uid), group_name(gid));
    #[cfg(not(unix))]
    let (owner, group) = (None, None);

    Ok(FileProperties {
        path: path.to_path_buf(),
        is_dir,
        is_symlink,
        link_target,
        size,
        file_count,
        dir_count,
        modified,
        created,
        accessed,
        mode,
        permissions_str: mode_to_rwx(mode, is_dir, is_symlink),
        readonly: mode & 0o200 == 0,
        owner,
        group,
        uid,
        gid,
    })
}

/// Apply a Unix permission mode to all paths, optionally recursing into directories.
/// Returns the number of filesystem objects whose mode was changed.
pub fn apply_mode(paths: &[PathBuf], mode: u32, recursive: bool) -> Result<usize, String> {
    if paths.is_empty() {
        return Err("No files selected".to_string());
    }
    let mut changed = 0usize;
    let mut errors: Vec<String> = Vec::new();

    let apply_one = |path: &Path, changed: &mut usize, errors: &mut Vec<String>| {
        #[cfg(unix)]
        {
            match fs::set_permissions(path, fs::Permissions::from_mode(mode & 0o7777)) {
                Ok(()) => *changed += 1,
                Err(e) => errors.push(format!("{}: {}", path.display(), e)),
            }
        }
        #[cfg(not(unix))]
        {
            let mut perms = match fs::metadata(path) {
                Ok(m) => m.permissions(),
                Err(e) => {
                    errors.push(format!("{}: {}", path.display(), e));
                    return;
                }
            };
            perms.set_readonly(mode & 0o200 == 0);
            match fs::set_permissions(path, perms) {
                Ok(()) => *changed += 1,
                Err(e) => errors.push(format!("{}: {}", path.display(), e)),
            }
        }
    };

    for path in paths {
        if recursive && path.is_dir() {
            for entry in WalkDir::new(path).into_iter().flatten() {
                apply_one(entry.path(), &mut changed, &mut errors);
            }
        } else {
            apply_one(path, &mut changed, &mut errors);
        }
    }

    if changed == 0 {
        Err(errors
            .into_iter()
            .next()
            .unwrap_or_else(|| "Permission change failed".to_string()))
    } else {
        Ok(changed)
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn read_properties_and_apply_mode() {
        let base =
            std::env::temp_dir().join(format!("velocommand_props_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();
        let file = base.join("perm.txt");
        fs::write(&file, b"perm").unwrap();

        let props = read_properties(&file).unwrap();
        assert!(!props.is_dir);
        assert_eq!(props.size, 4);
        assert!(props.permissions_str.starts_with('-'));

        #[cfg(unix)]
        {
            apply_mode(std::slice::from_ref(&file), 0o751, false).unwrap();
            assert_eq!(read_mode(&file).unwrap() & 0o777, 0o751);
        }

        let dir_props = read_properties(&base).unwrap();
        assert!(dir_props.is_dir);
        assert_eq!(dir_props.file_count, Some(1));

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn octal_roundtrip() {
        assert_eq!(mode_to_octal(0o755), "0755");
        assert_eq!(parse_octal("0755"), Some(0o755));
        assert_eq!(parse_octal("755"), Some(0o755));
        assert_eq!(parse_octal("0o4755"), Some(0o4755));
        assert_eq!(parse_octal("0000"), Some(0));
        for invalid in ["", "+755", "789", "10000"] {
            assert_eq!(parse_octal(invalid), None, "{invalid}");
        }
    }
}
