use crate::platform::macos_bridge;
use std::path::{Path, PathBuf};
use std::time::{Duration, Instant};
use std::{fs, io};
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

#[derive(Clone, Default)]
pub(crate) struct CopyProgress {
    pub total_bytes: u64,
    pub processed_bytes: u64,
    pub total_items: usize,
    pub processed_items: usize,
    pub current: Option<PathBuf>,
}

#[derive(Default)]
pub(crate) struct CopyMeter<'a> {
    report: Option<&'a mut dyn FnMut(CopyProgress)>,
    progress: CopyProgress,
    emitted_at: Option<Instant>,
}

impl CopyMeter<'_> {
    pub(crate) fn new(report: Option<&mut dyn FnMut(CopyProgress)>) -> CopyMeter<'_> {
        CopyMeter {
            report,
            ..CopyMeter::default()
        }
    }

    pub(crate) fn prepare(&mut self, sources: &[PathBuf]) {
        if self.report.is_none() {
            return;
        }
        for source in sources {
            for entry in WalkDir::new(source)
                .follow_root_links(false)
                .into_iter()
                .flatten()
            {
                self.progress.total_items += 1;
                if entry.file_type().is_file() {
                    if let Ok(info) = entry.metadata() {
                        self.progress.total_bytes =
                            self.progress.total_bytes.saturating_add(info.len());
                    }
                }
            }
        }
        self.emit(None, 0, true);
    }

    pub(crate) fn set_totals(&mut self, bytes: u64, items: usize) {
        self.progress.total_bytes = bytes;
        self.progress.total_items = items;
        self.emit(None, 0, true);
    }

    pub(crate) fn finish(&mut self) {
        self.emit(None, 0, true);
    }

    pub(crate) fn copy_stream(
        &mut self,
        path: &Path,
        reader: &mut dyn io::Read,
        writer: &mut dyn io::Write,
    ) -> io::Result<u64> {
        struct MeteredWriter<'a, 'b> {
            writer: &'a mut dyn io::Write,
            meter: &'a mut CopyMeter<'b>,
            path: &'a Path,
            bytes: u64,
        }
        impl io::Write for MeteredWriter<'_, '_> {
            fn write(&mut self, buffer: &[u8]) -> io::Result<usize> {
                let count = self.writer.write(buffer)?;
                self.bytes = self.bytes.saturating_add(count as u64);
                self.meter.emit(Some(self.path), self.bytes, false);
                Ok(count)
            }

            fn flush(&mut self) -> io::Result<()> {
                self.writer.flush()
            }
        }

        if self.report.is_none() {
            return io::copy(reader, writer);
        }
        let mut output = MeteredWriter {
            writer,
            meter: self,
            path,
            bytes: 0,
        };
        let bytes = io::copy(reader, &mut output)?;
        self.finish_item(path, bytes);
        Ok(bytes)
    }

    fn emit(&mut self, path: Option<&Path>, in_flight: u64, force: bool) {
        let Some(report) = &mut self.report else {
            return;
        };
        if !force
            && self
                .emitted_at
                .is_some_and(|at| at.elapsed() < Duration::from_millis(60))
        {
            return;
        }
        self.emitted_at = Some(Instant::now());
        let mut progress = self.progress.clone();
        progress.current = path.map(Path::to_path_buf);
        progress.processed_bytes = progress.processed_bytes.saturating_add(in_flight);
        report(progress);
    }

    pub(crate) fn finish_item(&mut self, path: &Path, bytes: u64) {
        self.progress.processed_items += 1;
        self.progress.processed_bytes = self.progress.processed_bytes.saturating_add(bytes);
        self.emit(Some(path), 0, false);
    }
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

pub(crate) fn unique_dest_path(dest: &Path) -> PathBuf {
    if dest.symlink_metadata().is_err() {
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
        if candidate.symlink_metadata().is_err() {
            return candidate;
        }
    }
    dest.to_path_buf()
}

/// Copy a list of source paths into `dest_dir` (F5).
pub fn copy_paths(sources: &[PathBuf], dest_dir: &Path, policy: OverwritePolicy) -> OpSummary {
    copy_paths_inner(sources, dest_dir, policy, CopyMeter::default())
}

pub(crate) fn copy_paths_with_progress(
    sources: &[PathBuf],
    dest_dir: &Path,
    policy: OverwritePolicy,
    report: &mut dyn FnMut(CopyProgress),
) -> OpSummary {
    copy_paths_inner(sources, dest_dir, policy, CopyMeter::new(Some(report)))
}

fn copy_paths_inner(
    sources: &[PathBuf],
    dest_dir: &Path,
    policy: OverwritePolicy,
    mut meter: CopyMeter<'_>,
) -> OpSummary {
    meter.prepare(sources);
    let mut summary = OpSummary::default();
    if !dest_dir.is_dir() {
        if let Err(e) = fs::create_dir_all(dest_dir) {
            summary
                .errors
                .push(format!("Cannot create {}: {}", dest_dir.display(), e));
            return summary;
        }
    }

    let real_dest = dest_dir.canonicalize().ok();
    for src in sources {
        let Some(name) = src.file_name() else {
            continue;
        };
        let mut target = dest_dir.join(name);

        // Guard against copying a directory into itself
        if fs::symlink_metadata(src).is_ok_and(|metadata| metadata.is_dir())
            && fs::canonicalize(src)
                .ok()
                .zip(real_dest.as_ref())
                .is_some_and(|(source, destination)| destination.starts_with(source))
        {
            summary.errors.push(format!(
                "Cannot copy directory into itself: {}",
                src.display()
            ));
            continue;
        }

        let same_parent = src.parent().and_then(|parent| parent.canonicalize().ok());
        if target == *src
            || same_parent
                .as_ref()
                .zip(real_dest.as_ref())
                .is_some_and(|(source, dest)| source == dest)
        {
            target = unique_dest_path(&target);
        }

        copy_single(src, &target, policy, &mut summary, &mut meter);
    }

    meter.finish();
    summary
}

fn copy_single(
    src: &Path,
    target: &Path,
    policy: OverwritePolicy,
    summary: &mut OpSummary,
    meter: &mut CopyMeter<'_>,
) {
    let metadata = match fs::symlink_metadata(src) {
        Ok(metadata) => metadata,
        Err(error) => {
            summary
                .errors
                .push(format!("Read {}: {}", src.display(), error));
            return;
        }
    };
    if metadata.is_dir() {
        let final_dir =
            if target.symlink_metadata().is_ok() && policy == OverwritePolicy::AutoRename {
                unique_dest_path(target)
            } else {
                target.to_path_buf()
            };
        if final_dir.is_symlink() {
            summary.errors.push(format!(
                "Cannot copy a directory over a symbolic link: {}",
                final_dir.display()
            ));
            return;
        }
        if let Err(e) = fs::create_dir_all(&final_dir) {
            summary
                .errors
                .push(format!("mkdir {}: {}", final_dir.display(), e));
            return;
        }
        summary.dirs_processed += 1;
        match fs::read_dir(src) {
            Ok(rd) => {
                for entry in rd {
                    match entry {
                        Ok(entry) => copy_single(
                            &entry.path(),
                            &final_dir.join(entry.file_name()),
                            policy,
                            summary,
                            meter,
                        ),
                        Err(error) => {
                            summary
                                .errors
                                .push(format!("Read {}: {}", src.display(), error))
                        }
                    }
                }
            }
            Err(e) => summary
                .errors
                .push(format!("read_dir {}: {}", src.display(), e)),
        }
        meter.finish_item(src, 0);
    } else {
        let bytes = if metadata.is_file() {
            metadata.len()
        } else {
            0
        };
        let final_target = if target.symlink_metadata().is_ok() {
            match policy {
                OverwritePolicy::Skip => {
                    summary.skipped += 1;
                    meter.finish_item(src, bytes);
                    return;
                }
                OverwritePolicy::AutoRename => unique_dest_path(target),
                OverwritePolicy::Overwrite => target.to_path_buf(),
            }
        } else {
            target.to_path_buf()
        };

        let track_progress = meter.report.is_some();
        let mut report = |count| meter.emit(Some(src), count, false);
        let report = track_progress.then_some(&mut report as &mut dyn FnMut(u64));
        match copy_leaf(src, &final_target, &metadata, policy, report) {
            Ok(bytes) => {
                summary.files_processed += 1;
                summary.bytes_processed = summary.bytes_processed.saturating_add(bytes);
            }
            Err(e)
                if e.kind() == io::ErrorKind::AlreadyExists && policy == OverwritePolicy::Skip =>
            {
                summary.skipped += 1
            }
            Err(e) => summary.errors.push(format!(
                "copy {} -> {}: {}",
                src.display(),
                final_target.display(),
                e
            )),
        }
        meter.finish_item(src, bytes);
    }
}

fn copy_leaf(
    src: &Path,
    dest: &Path,
    metadata: &fs::Metadata,
    policy: OverwritePolicy,
    report: Option<&mut dyn FnMut(u64)>,
) -> io::Result<u64> {
    let parent = dest
        .parent()
        .ok_or_else(|| io::Error::other("Missing destination directory"))?;
    let staging = tempfile::Builder::new()
        .prefix(".velocommand-copy-")
        .tempdir_in(parent)?;
    let path = staging.path().join("data");
    let bytes = if metadata.file_type().is_symlink() {
        copy_link(src, &path)?;
        0
    } else if metadata.is_file() {
        copy_file_data(src, &path, report)?;
        fs::metadata(&path)?.len()
    } else {
        return Err(io::Error::new(
            io::ErrorKind::InvalidInput,
            "Source is not a regular file or symbolic link",
        ));
    };
    let staged = tempfile::TempPath::try_from_path(path)?;
    if policy == OverwritePolicy::Overwrite {
        staged.persist(dest).map_err(|failure| failure.error)?;
    } else {
        staged
            .persist_noclobber(dest)
            .map_err(|failure| failure.error)?;
    }
    Ok(bytes)
}

#[cfg(unix)]
fn copy_link(src: &Path, dest: &Path) -> io::Result<()> {
    std::os::unix::fs::symlink(fs::read_link(src)?, dest)
}

#[cfg(not(unix))]
fn copy_link(src: &Path, dest: &Path) -> io::Result<()> {
    fs::copy(src, dest).map(|_| ())
}

#[cfg(not(target_os = "macos"))]
fn copy_file_data(src: &Path, dest: &Path, _: Option<&mut dyn FnMut(u64)>) -> io::Result<()> {
    fs::copy(src, dest).map(|_| ())
}

#[cfg(target_os = "macos")]
fn copy_file_data(
    src: &Path,
    dest: &Path,
    mut report: Option<&mut dyn FnMut(u64)>,
) -> io::Result<()> {
    use std::ffi::{c_char, c_int, c_void, CString};
    use std::os::unix::ffi::OsStrExt;

    extern "C" fn copied(
        what: c_int,
        stage: c_int,
        state: libc::copyfile_state_t,
        _: *const c_char,
        _: *const c_char,
        context: *mut c_void,
    ) -> c_int {
        if what == libc::COPYFILE_COPY_DATA && stage == libc::COPYFILE_PROGRESS {
            let mut bytes: libc::off_t = 0;
            // copyfile invokes this synchronously with the live callback reference supplied below.
            unsafe {
                if libc::copyfile_state_get(
                    state,
                    libc::COPYFILE_STATE_COPIED as u32,
                    (&mut bytes as *mut libc::off_t).cast(),
                ) == 0
                {
                    (*context.cast::<&mut dyn FnMut(u64)>())(bytes.max(0) as u64);
                }
            }
        }
        if stage == libc::COPYFILE_ERR {
            libc::COPYFILE_QUIT
        } else {
            libc::COPYFILE_CONTINUE
        }
    }

    let src = CString::new(src.as_os_str().as_bytes())?;
    let dest = CString::new(dest.as_os_str().as_bytes())?;
    let mut state = std::ptr::null_mut();
    let failed = unsafe {
        let callback_failed = if let Some(callback) = &mut report {
            state = libc::copyfile_state_alloc();
            state.is_null()
                || libc::copyfile_state_set(
                    state,
                    libc::COPYFILE_STATE_STATUS_CB as u32,
                    copied as *const c_void,
                ) != 0
                || libc::copyfile_state_set(
                    state,
                    libc::COPYFILE_STATE_STATUS_CTX as u32,
                    (callback as *mut &mut dyn FnMut(u64)).cast(),
                ) != 0
        } else {
            false
        };
        callback_failed
            || libc::copyfile(
                src.as_ptr(),
                dest.as_ptr(),
                state,
                libc::COPYFILE_CLONE
                    | libc::COPYFILE_METADATA
                    | libc::COPYFILE_DATA
                    | libc::COPYFILE_DATA_SPARSE,
            ) != 0
    };
    let result = if failed {
        Err(io::Error::last_os_error())
    } else {
        Ok(())
    };
    if !state.is_null() {
        unsafe {
            libc::copyfile_state_free(state);
        }
    }
    result
}

/// Move a list of source paths into `dest_dir` (F6).
/// Uses atomic `fs::rename` when on the same filesystem, falling back to copy + remove.
pub fn move_paths(sources: &[PathBuf], dest_dir: &Path, policy: OverwritePolicy) -> OpSummary {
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
                copy_single(src, &target, policy, &mut sub, &mut CopyMeter::default());
                if sub.errors.is_empty() && sub.skipped == 0 {
                    let rm_res = if src
                        .symlink_metadata()
                        .is_ok_and(|metadata| metadata.is_dir())
                    {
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
                summary.bytes_processed =
                    summary.bytes_processed.saturating_add(sub.bytes_processed);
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
    let parent = src
        .parent()
        .ok_or_else(|| "No parent directory".to_string())?;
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
    fn copy_progress_counts_nested_items_and_skipped_files() {
        let fixture = tempfile::tempdir().unwrap();
        let source = fixture.path().join("source");
        let destination = fixture.path().join("destination");
        fs::create_dir_all(source.join("nested")).unwrap();
        fs::write(source.join("replace.txt"), b"1234").unwrap();
        fs::write(source.join("nested/new.txt"), b"abcdef").unwrap();
        fs::create_dir_all(destination.join("source")).unwrap();
        fs::write(destination.join("source/replace.txt"), b"original").unwrap();

        let mut progress = Vec::new();
        let summary = copy_paths_with_progress(
            &[source],
            &destination,
            OverwritePolicy::Skip,
            &mut |update| progress.push(update),
        );
        assert!(summary.errors.is_empty(), "{:?}", summary.errors);
        assert_eq!(summary.files_processed, 1);
        assert_eq!(summary.skipped, 1);
        assert_eq!(summary.bytes_processed, 6);
        assert_eq!(progress.first().unwrap().processed_bytes, 0);
        let final_progress = progress.last().unwrap();
        assert_eq!(
            (final_progress.processed_bytes, final_progress.total_bytes),
            (10, 10)
        );
        assert_eq!(
            (final_progress.processed_items, final_progress.total_items),
            (4, 4)
        );
        assert_eq!(
            fs::read(destination.join("source/replace.txt")).unwrap(),
            b"original"
        );
        assert_eq!(
            fs::read(destination.join("source/nested/new.txt")).unwrap(),
            b"abcdef"
        );
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn native_copy_preserves_bytes_and_reports_progress_between_volumes() {
        use std::os::unix::fs::MetadataExt;

        let source_dir = tempfile::tempdir_in(std::env::current_dir().unwrap()).unwrap();
        let target_dir = tempfile::tempdir().unwrap();
        let source = source_dir.path().join("large.bin");
        let target = target_dir.path().join("large.bin");
        let data: Vec<u8> = (0..8 * 1024 * 1024)
            .map(|index| (index % 251) as u8)
            .collect();
        fs::write(&source, &data).unwrap();
        let mut reports = Vec::new();
        copy_file_data(&source, &target, Some(&mut |bytes| reports.push(bytes))).unwrap();
        assert_eq!(fs::read(&target).unwrap(), data);
        if fs::metadata(source_dir.path()).unwrap().dev()
            != fs::metadata(target_dir.path()).unwrap().dev()
        {
            assert_eq!(reports.last().copied(), Some(data.len() as u64));
            assert!(reports.windows(2).all(|pair| pair[0] <= pair[1]));
            eprintln!(
                "Verified cross-volume macOS copy with {} native progress samples",
                reports.len()
            );
        }
    }

    #[test]
    fn copy_move_mkdir_delete_roundtrip() {
        let base =
            std::env::temp_dir().join(format!("velocommand_ops_test_{}", std::process::id()));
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
