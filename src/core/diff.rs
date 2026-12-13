use similar::{ChangeTag, TextDiff};
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use walkdir::WalkDir;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum DiffTag {
    Equal,
    Delete,
    Insert,
}

#[derive(Debug, Clone)]
pub struct DiffLine {
    pub tag: DiffTag,
    pub left_line: Option<usize>,
    pub right_line: Option<usize>,
    pub text: String,
}

#[derive(Debug, Clone)]
pub struct FileDiffResult {
    pub left_path: PathBuf,
    pub right_path: PathBuf,
    pub lines: Vec<DiffLine>,
    pub additions: usize,
    pub deletions: usize,
    pub identical: bool,
    pub binary: bool,
    pub first_difference: Option<u64>,
}

const MAX_TEXT_BYTES: usize = 2 * 1024 * 1024;

fn read_text_candidate(path: &Path) -> Result<Option<Vec<u8>>, String> {
    let file = File::open(path).map_err(|error| format!("Open {}: {error}", path.display()))?;
    if file.metadata().map_err(|error| error.to_string())?.len() > MAX_TEXT_BYTES as u64 {
        return Ok(None);
    }
    let mut bytes = Vec::new();
    file.take(MAX_TEXT_BYTES as u64 + 1)
        .read_to_end(&mut bytes)
        .map_err(|error| format!("Read {}: {error}", path.display()))?;
    if bytes.len() > MAX_TEXT_BYTES || crate::core::tools::is_likely_binary(&bytes) {
        return Ok(None);
    }
    Ok(Some(bytes))
}

fn first_byte_difference(left: &Path, right: &Path) -> Result<Option<u64>, String> {
    use std::io::{BufRead, BufReader};
    let mut left = BufReader::new(File::open(left).map_err(|error| error.to_string())?);
    let mut right = BufReader::new(File::open(right).map_err(|error| error.to_string())?);
    let mut offset = 0u64;

    loop {
        let a = left.fill_buf().map_err(|error| error.to_string())?;
        let b = right.fill_buf().map_err(|error| error.to_string())?;
        let count = a.len().min(b.len());
        if count == 0 {
            return Ok((a.len() != b.len()).then_some(offset));
        }
        if let Some(index) = a.iter().zip(b).position(|(a, b)| a != b) {
            return Ok(Some(offset + index as u64));
        }
        left.consume(count);
        right.consume(count);
        offset += count as u64;
    }
}

#[derive(Clone)]
pub struct ComparisonEditor {
    pub path: PathBuf,
    original: String,
    pub text: String,
}

impl ComparisonEditor {
    pub fn open(path: &Path) -> Result<Self, String> {
        if path
            .symlink_metadata()
            .map_err(|error| error.to_string())?
            .is_symlink()
        {
            return Err("Open the original file to edit a symbolic link target.".into());
        }
        let bytes =
            read_text_candidate(path)?.ok_or("Editing is available for UTF-8 text up to 2 MiB.")?;
        let text = String::from_utf8(bytes)
            .map_err(|_| "Editing is available for UTF-8 text up to 2 MiB.")?;
        Ok(Self {
            path: path.to_path_buf(),
            original: text.clone(),
            text,
        })
    }

    pub fn changed(&self) -> bool {
        self.text != self.original
    }

    pub fn save(&mut self) -> Result<(), String> {
        let metadata = self
            .path
            .symlink_metadata()
            .map_err(|error| error.to_string())?;
        let current = read_text_candidate(&self.path)?;
        if !metadata.is_file() || current.as_deref() != Some(self.original.as_bytes()) {
            return Err("The file changed on disk. Reopen it before saving.".into());
        }
        let parent = self
            .path
            .parent()
            .filter(|parent| !parent.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."));
        let mut temp =
            tempfile::NamedTempFile::new_in(parent).map_err(|error| error.to_string())?;
        temp.write_all(self.text.as_bytes())
            .map_err(|error| error.to_string())?;
        temp.as_file()
            .set_permissions(metadata.permissions())
            .map_err(|error| error.to_string())?;
        #[cfg(target_os = "macos")]
        {
            use std::os::fd::AsRawFd;
            let source = File::open(&self.path).map_err(|error| error.to_string())?;
            // Copy Finder tags and ACLs to the replacement before publishing it.
            if unsafe {
                libc::fcopyfile(
                    source.as_raw_fd(),
                    temp.as_file().as_raw_fd(),
                    std::ptr::null_mut(),
                    libc::COPYFILE_XATTR | libc::COPYFILE_ACL,
                )
            } != 0
            {
                return Err(std::io::Error::last_os_error().to_string());
            }
        }
        temp.as_file()
            .sync_all()
            .map_err(|error| error.to_string())?;
        temp.persist(&self.path)
            .map_err(|error| error.to_string())?;
        self.original.clone_from(&self.text);
        Ok(())
    }
}

pub fn compare_files(left: &Path, right: &Path) -> Result<FileDiffResult, String> {
    let a = read_text_candidate(left)?;
    let b = read_text_candidate(right)?;
    let (left_text, right_text) = match (a.as_deref(), b.as_deref()) {
        (Some(a), Some(b))
            if (a == b) || (std::str::from_utf8(a).is_ok() && std::str::from_utf8(b).is_ok()) =>
        {
            (String::from_utf8_lossy(a), String::from_utf8_lossy(b))
        }
        _ => {
            let first_difference = first_byte_difference(left, right)?;
            return Ok(FileDiffResult {
                left_path: left.to_path_buf(),
                right_path: right.to_path_buf(),
                lines: Vec::new(),
                additions: 0,
                deletions: 0,
                identical: first_difference.is_none(),
                binary: true,
                first_difference,
            });
        }
    };

    let diff = TextDiff::from_lines(left_text.as_ref(), right_text.as_ref());
    let mut lines = Vec::new();
    let mut additions = 0usize;
    let mut deletions = 0usize;
    let mut l_no = 1usize;
    let mut r_no = 1usize;

    for change in diff.iter_all_changes() {
        let text = change
            .to_string_lossy()
            .trim_end_matches(&['\r', '\n'][..])
            .to_string();
        match change.tag() {
            ChangeTag::Equal => {
                lines.push(DiffLine {
                    tag: DiffTag::Equal,
                    left_line: Some(l_no),
                    right_line: Some(r_no),
                    text,
                });
                l_no += 1;
                r_no += 1;
            }
            ChangeTag::Delete => {
                deletions += 1;
                lines.push(DiffLine {
                    tag: DiffTag::Delete,
                    left_line: Some(l_no),
                    right_line: None,
                    text,
                });
                l_no += 1;
            }
            ChangeTag::Insert => {
                additions += 1;
                lines.push(DiffLine {
                    tag: DiffTag::Insert,
                    left_line: None,
                    right_line: Some(r_no),
                    text,
                });
                r_no += 1;
            }
        }
    }

    Ok(FileDiffResult {
        left_path: left.to_path_buf(),
        right_path: right.to_path_buf(),
        identical: additions == 0 && deletions == 0,
        binary: false,
        first_difference: None,
        lines,
        additions,
        deletions,
    })
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyncStatus {
    Equal,
    LeftOnly,
    RightOnly,
    LeftNewer,
    RightNewer,
    Different,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum SyncAction {
    None,
    CopyLeftToRight,
    CopyRightToLeft,
}

#[derive(Debug, Clone)]
pub struct SyncEntry {
    pub rel_path: String,
    pub left_path: Option<PathBuf>,
    pub right_path: Option<PathBuf>,
    pub left_size: Option<u64>,
    pub right_size: Option<u64>,
    pub status: SyncStatus,
    pub action: SyncAction,
    pub is_dir: bool,
}

pub fn compare_directories(
    left_dir: &Path,
    right_dir: &Path,
    recursive: bool,
    by_content: bool,
    include_empty_dirs: bool,
) -> Result<Vec<SyncEntry>, String> {
    let left_map = collect_rel_files(left_dir, recursive)?;
    let right_map = collect_rel_files(right_dir, recursive)?;

    let mut all_keys: BTreeMap<String, ()> = BTreeMap::new();
    for k in left_map.keys() {
        all_keys.insert(k.clone(), ());
    }
    for k in right_map.keys() {
        all_keys.insert(k.clone(), ());
    }

    let mut results = Vec::new();
    for rel in all_keys.into_keys() {
        let l = left_map.get(&rel);
        let r = right_map.get(&rel);
        let entry = match (l, r) {
            (Some(lp), None) => SyncEntry {
                rel_path: rel,
                left_path: Some(lp.0.clone()),
                right_path: None,
                left_size: Some(lp.1),
                right_size: None,
                status: SyncStatus::LeftOnly,
                action: SyncAction::CopyLeftToRight,
                is_dir: false,
            },
            (None, Some(rp)) => SyncEntry {
                rel_path: rel,
                left_path: None,
                right_path: Some(rp.0.clone()),
                left_size: None,
                right_size: Some(rp.1),
                status: SyncStatus::RightOnly,
                action: SyncAction::CopyRightToLeft,
                is_dir: false,
            },
            (Some(lp), Some(rp)) => {
                let same_content = if by_content && lp.1 == rp.1 {
                    fs::read(&lp.0).ok() == fs::read(&rp.0).ok()
                } else {
                    lp.1 == rp.1 && lp.2 == rp.2
                };
                let (status, action) = if same_content {
                    (SyncStatus::Equal, SyncAction::None)
                } else if lp.2 > rp.2 {
                    (SyncStatus::LeftNewer, SyncAction::CopyLeftToRight)
                } else if rp.2 > lp.2 {
                    (SyncStatus::RightNewer, SyncAction::CopyRightToLeft)
                } else {
                    (SyncStatus::Different, SyncAction::CopyLeftToRight)
                };
                SyncEntry {
                    rel_path: rel,
                    left_path: Some(lp.0.clone()),
                    right_path: Some(rp.0.clone()),
                    left_size: Some(lp.1),
                    right_size: Some(rp.1),
                    status,
                    action,
                    is_dir: false,
                }
            }
            (None, None) => continue,
        };
        results.push(entry);
    }

    if include_empty_dirs {
        let left_dirs = collect_empty_dirs(left_dir, recursive)?;
        let right_dirs = collect_empty_dirs(right_dir, recursive)?;
        let mut all_dirs: BTreeMap<String, ()> = BTreeMap::new();
        for k in left_dirs.keys() {
            all_dirs.insert(k.clone(), ());
        }
        for k in right_dirs.keys() {
            all_dirs.insert(k.clone(), ());
        }
        let existing: std::collections::HashSet<String> =
            results.iter().map(|e| e.rel_path.clone()).collect();
        for rel in all_dirs.into_keys() {
            if existing.contains(rel.as_str()) {
                continue;
            }
            let l = left_dirs.get(&rel);
            let r = right_dirs.get(&rel);
            let entry = match (l, r) {
                (Some(lp), None) => SyncEntry {
                    rel_path: rel,
                    left_path: Some(lp.clone()),
                    right_path: None,
                    left_size: None,
                    right_size: None,
                    status: SyncStatus::LeftOnly,
                    action: SyncAction::CopyLeftToRight,
                    is_dir: true,
                },
                (None, Some(rp)) => SyncEntry {
                    rel_path: rel,
                    left_path: None,
                    right_path: Some(rp.clone()),
                    left_size: None,
                    right_size: None,
                    status: SyncStatus::RightOnly,
                    action: SyncAction::CopyRightToLeft,
                    is_dir: true,
                },
                (Some(lp), Some(rp)) => SyncEntry {
                    rel_path: rel,
                    left_path: Some(lp.clone()),
                    right_path: Some(rp.clone()),
                    left_size: None,
                    right_size: None,
                    status: SyncStatus::Equal,
                    action: SyncAction::None,
                    is_dir: true,
                },
                (None, None) => continue,
            };
            results.push(entry);
        }
        results.sort_by(|a, b| a.rel_path.cmp(&b.rel_path));
    }

    Ok(results)
}

/// Collect directories which currently have no entries at all (empty directories).
fn collect_empty_dirs(root: &Path, recursive: bool) -> Result<BTreeMap<String, PathBuf>, String> {
    let mut map = BTreeMap::new();
    let max_depth = if recursive { usize::MAX } else { 1 };
    for entry in WalkDir::new(root)
        .min_depth(1)
        .max_depth(max_depth)
        .follow_links(false)
        .into_iter()
        .flatten()
    {
        if !entry.file_type().is_dir() {
            continue;
        }
        let is_empty = fs::read_dir(entry.path())
            .map(|mut it| it.next().is_none())
            .unwrap_or(false);
        if !is_empty {
            continue;
        }
        if let Ok(rel) = entry.path().strip_prefix(root) {
            let rel_str = rel.to_string_lossy().replace('\\', "/");
            map.insert(rel_str, entry.path().to_path_buf());
        }
    }
    Ok(map)
}

fn collect_rel_files(
    root: &Path,
    recursive: bool,
) -> Result<BTreeMap<String, (PathBuf, u64, std::time::SystemTime)>, String> {
    let mut map = BTreeMap::new();
    let max_depth = if recursive { usize::MAX } else { 1 };
    for entry in WalkDir::new(root)
        .min_depth(1)
        .max_depth(max_depth)
        .into_iter()
        .flatten()
    {
        if entry.file_type().is_file() {
            let p = entry.path();
            if let Ok(rel) = p.strip_prefix(root) {
                let rel_str = rel.to_string_lossy().replace('\\', "/");
                if let Ok(meta) = entry.metadata() {
                    let mtime = meta.modified().unwrap_or(std::time::UNIX_EPOCH);
                    map.insert(rel_str, (p.to_path_buf(), meta.len(), mtime));
                }
            }
        }
    }
    Ok(map)
}

pub fn execute_sync(
    left_dir: &Path,
    right_dir: &Path,
    entries: &[SyncEntry],
) -> Result<usize, String> {
    let mut copied = 0usize;
    for e in entries {
        match e.action {
            SyncAction::None => {}
            SyncAction::CopyLeftToRight => {
                if e.is_dir {
                    let dst = right_dir.join(&e.rel_path);
                    fs::create_dir_all(&dst).map_err(|err| format!("mkdir: {}", err))?;
                    copied += 1;
                    continue;
                }
                if let Some(ref lp) = e.left_path {
                    let dst = right_dir.join(&e.rel_path);
                    if let Some(p) = dst.parent() {
                        fs::create_dir_all(p).map_err(|err| format!("mkdir: {}", err))?;
                    }
                    fs::copy(lp, &dst).map_err(|err| format!("copy {}: {}", e.rel_path, err))?;
                    copied += 1;
                }
            }
            SyncAction::CopyRightToLeft => {
                if e.is_dir {
                    let dst = left_dir.join(&e.rel_path);
                    fs::create_dir_all(&dst).map_err(|err| format!("mkdir: {}", err))?;
                    copied += 1;
                    continue;
                }
                if let Some(ref rp) = e.right_path {
                    let dst = left_dir.join(&e.rel_path);
                    if let Some(p) = dst.parent() {
                        fs::create_dir_all(p).map_err(|err| format!("mkdir: {}", err))?;
                    }
                    fs::copy(rp, &dst).map_err(|err| format!("copy {}: {}", e.rel_path, err))?;
                    copied += 1;
                }
            }
        }
    }
    Ok(copied)
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn compares_binary_bytes_and_rejects_stale_edits() {
        let dir = tempfile::tempdir().unwrap();
        let left = dir.path().join("left");
        let right = dir.path().join("right");
        fs::write(&left, [0, 4, 8]).unwrap();
        fs::write(&right, [0, 4, 9]).unwrap();
        let result = compare_files(&left, &right).unwrap();
        assert!(result.binary);
        assert_eq!(result.first_difference, Some(2));

        fs::write(&left, "original").unwrap();
        let mut editor = ComparisonEditor::open(&left).unwrap();
        editor.text = "updated".into();
        editor.save().unwrap();
        assert_eq!(fs::read_to_string(&left).unwrap(), "updated");
        editor.text = "another edit".into();
        fs::write(&left, "externally changed").unwrap();
        assert!(editor.save().is_err());
        assert_eq!(fs::read_to_string(left).unwrap(), "externally changed");
    }

    #[test]
    fn empty_dirs_are_synchronized() {
        let base =
            std::env::temp_dir().join(format!("velocommand_sync_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let left = base.join("left");
        let right = base.join("right");
        fs::create_dir_all(left.join("only_left")).unwrap();
        fs::create_dir_all(right.join("only_right")).unwrap();
        fs::write(left.join("file.txt"), b"left").unwrap();
        fs::create_dir_all(&right).unwrap();

        let entries = compare_directories(&left, &right, true, false, true).unwrap();
        let dirs: Vec<&SyncEntry> = entries.iter().filter(|e| e.is_dir).collect();
        assert!(dirs
            .iter()
            .any(|e| e.rel_path == "only_left" && e.action == SyncAction::CopyLeftToRight));
        assert!(dirs
            .iter()
            .any(|e| e.rel_path == "only_right" && e.action == SyncAction::CopyRightToLeft));

        execute_sync(&left, &right, &entries).unwrap();
        assert!(right.join("only_left").is_dir());
        assert!(left.join("only_right").is_dir());

        let _ = fs::remove_dir_all(&base);
    }
}
