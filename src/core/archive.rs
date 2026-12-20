use crate::core::cancel::{Cancellation, CANCELLED};
use crate::core::fs_entry::{display_filename, split_stem_ext, FileEntry};
use crate::core::operations::{
    self, CopyMeter, OpSummary, OverwritePolicy,
};
use flate2::read::GzDecoder;
use flate2::write::GzEncoder;
use flate2::Compression;
use std::collections::{BTreeMap, HashSet};
use std::fs::{self, File};
use std::io::{self, Read, Write};
use std::path::{Component, Path, PathBuf};
use std::process::{Command, Stdio};
use walkdir::WalkDir;
use zip::write::SimpleFileOptions;
use zip::{CompressionMethod, ZipArchive, ZipWriter};

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum ArchiveFormat {
    Zip,
    Tar,
    TarGz,
    SevenZip,
}

impl ArchiveFormat {
    pub fn extension(self) -> &'static str {
        match self {
            Self::Zip => ".zip",
            Self::Tar => ".tar",
            Self::TarGz => ".tar.gz",
            Self::SevenZip => ".7z",
        }
    }
}

#[derive(Debug, Clone)]
pub struct ArchiveEntry {
    pub internal_path: String,
    pub name: String,
    pub is_dir: bool,
    pub size: u64,
}

/// List immediate children inside an archive (.zip, .tar, .tar.gz, .tgz) at `inner_dir` ("" for root).
pub fn list_archive_entries(
    archive_path: &Path,
    inner_dir: &str,
) -> Result<Vec<FileEntry>, String> {
    let raw = read_all_archive_entries(archive_path)?;
    let prefix = inner_dir.trim_matches('/');
    let prefix_slash = if prefix.is_empty() {
        String::new()
    } else {
        format!("{}/", prefix)
    };

    let mut children: BTreeMap<String, (bool, u64)> = BTreeMap::new();

    for item in raw {
        let norm = item.internal_path.trim_matches('/');
        if norm.is_empty() {
            continue;
        }
        let rest = if prefix_slash.is_empty() {
            norm
        } else if let Some(r) = norm.strip_prefix(&prefix_slash) {
            r
        } else {
            continue;
        };
        if rest.is_empty() {
            continue;
        }
        if let Some(slash_idx) = rest.find('/') {
            let dir_name = rest[..slash_idx].to_string();
            children.entry(dir_name).or_insert((true, 0));
        } else {
            children.insert(rest.to_string(), (item.is_dir, item.size));
        }
    }

    let mut out = Vec::new();
    // Always include ".." to go up inside archive or exit archive
    out.push(FileEntry::parent_entry(archive_path.to_path_buf()));

    let mut dirs = Vec::new();
    let mut files = Vec::new();
    for (name, (is_dir, size)) in children {
        let (stem, extension) = if is_dir {
            (name.clone(), String::new())
        } else {
            split_stem_ext(&name)
        };
        let virtual_path = if prefix.is_empty() {
            PathBuf::from(&name)
        } else {
            PathBuf::from(format!("{}/{}", prefix, name))
        };
        let fe = FileEntry {
            name,
            stem,
            extension,
            path: virtual_path,
            is_dir,
            is_parent: false,
            is_symlink: false,
            is_hidden: false,
            is_archive: false,
            size,
            calculated_dir_size: None,
            modified: None,
            permissions_str: if is_dir {
                "dr-xr-xr-x".to_string()
            } else {
                "-r--r--r--".to_string()
            },
        };
        if is_dir {
            dirs.push(fe);
        } else {
            files.push(fe);
        }
    }

    out.extend(dirs);
    out.extend(files);
    Ok(out)
}

fn read_all_archive_entries(archive_path: &Path) -> Result<Vec<ArchiveEntry>, String> {
    read_all_archive_entries_with_cancel(archive_path, &Cancellation::default())
}

fn read_all_archive_entries_with_cancel(
    archive_path: &Path,
    cancel: &Cancellation,
) -> Result<Vec<ArchiveEntry>, String> {
    let lower = archive_path
        .file_name()
        .map(|s| s.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();

    if lower.ends_with(".zip") || lower.ends_with(".jar") || lower.ends_with(".epub") {
        let file = File::open(archive_path).map_err(|e| format!("Open zip: {}", e))?;
        let mut archive = ZipArchive::new(cancel.wrap(file)).map_err(|e| format!("Read zip: {}", e))?;
        let mut out = Vec::with_capacity(archive.len());
        for i in 0..archive.len() {
            cancel.check().map_err(|e| e.to_string())?;
            if let Ok(f) = archive.by_index(i) {
                let name = f.name().to_string();
                let is_dir = f.is_dir() || name.ends_with('/');
                out.push(ArchiveEntry {
                    internal_path: name.clone(),
                    name,
                    is_dir,
                    size: f.size(),
                });
            }
        }
        Ok(out)
    } else if lower.ends_with(".tar.gz") || lower.ends_with(".tgz") {
        let file = File::open(archive_path).map_err(|e| format!("Open tar.gz: {}", e))?;
        let gz = GzDecoder::new(file);
        let mut tar = tar::Archive::new(cancel.wrap(gz));
        let mut out = Vec::new();
        for entry in tar.entries().map_err(|e| format!("Read tar.gz: {}", e))? {
            cancel.check().map_err(|e| e.to_string())?;
            if let Ok(e) = entry {
                if let Ok(p) = e.path() {
                    let s = p.to_string_lossy().into_owned();
                    let is_dir = e.header().entry_type().is_dir();
                    let size = e.header().size().unwrap_or(0);
                    out.push(ArchiveEntry {
                        internal_path: s.clone(),
                        name: s,
                        is_dir,
                        size,
                    });
                }
            }
        }
        Ok(out)
    } else if lower.ends_with(".tar") {
        let file = File::open(archive_path).map_err(|e| format!("Open tar: {}", e))?;
        let mut tar = tar::Archive::new(cancel.wrap(file));
        let mut out = Vec::new();
        for entry in tar.entries().map_err(|e| format!("Read tar: {}", e))? {
            cancel.check().map_err(|e| e.to_string())?;
            if let Ok(e) = entry {
                if let Ok(p) = e.path() {
                    let s = p.to_string_lossy().into_owned();
                    let is_dir = e.header().entry_type().is_dir();
                    let size = e.header().size().unwrap_or(0);
                    out.push(ArchiveEntry {
                        internal_path: s.clone(),
                        name: s,
                        is_dir,
                        size,
                    });
                }
            }
        }
        Ok(out)
    } else if is_external_tar_name(&lower) {
        external_tar_entries(archive_path)
    } else {
        Err("Unsupported archive format".to_string())
    }
}

pub(crate) fn is_external_tar_name(lower_name: &str) -> bool {
    if cfg!(target_os = "macos")
        && [".7z", ".rar", ".cab", ".xar", ".cpio"]
            .iter()
            .any(|ext| lower_name.ends_with(ext))
    {
        return true;
    }
    lower_name.ends_with(".tar.bz2")
        || lower_name.ends_with(".tbz2")
        || lower_name.ends_with(".tbz")
        || lower_name.ends_with(".tar.xz")
        || lower_name.ends_with(".txz")
        || lower_name.ends_with(".tar.zst")
        || lower_name.ends_with(".tzst")
}

/// Use the system `tar` (bsdtar on macOS, GNU tar on Linux) to list compressed tar variants.
fn external_tar_entries(archive_path: &Path) -> Result<Vec<ArchiveEntry>, String> {
    let output = Command::new("tar")
        .arg("-tf")
        .arg(archive_path)
        .output()
        .map_err(|e| format!("Run tar: {}", e))?;
    if !output.status.success() {
        let err = String::from_utf8_lossy(&output.stderr);
        return Err(format!("tar listing failed: {}", err.trim()));
    }
    let text = String::from_utf8_lossy(&output.stdout);
    let mut out = Vec::new();
    for line in text.lines() {
        let raw = line.trim_end_matches('\r');
        if raw.is_empty() {
            continue;
        }
        let is_dir = raw.ends_with('/');
        let normalized = raw.trim_start_matches("./").trim_end_matches('/');
        if normalized.is_empty() {
            continue;
        }
        out.push(ArchiveEntry {
            internal_path: normalized.to_string(),
            name: normalized.to_string(),
            is_dir,
            size: 0,
        });
    }
    Ok(out)
}

fn normalize_internal(path: &str) -> &str {
    path.trim_start_matches("./").trim_end_matches('/')
}

/// Read one file out of an archive for the Lister / Quick View.
/// Returns the file bytes (capped to avoid unbounded memory usage for previews).
pub fn read_archive_entry(
    archive_path: &Path,
    internal_path: &str,
    max_bytes: usize,
) -> Result<Vec<u8>, String> {
    let lower = archive_path
        .file_name()
        .map(|s| s.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    let wanted = normalize_internal(internal_path);

    if lower.ends_with(".zip") || lower.ends_with(".jar") || lower.ends_with(".epub") {
        let file = File::open(archive_path).map_err(|e| format!("Open zip: {}", e))?;
        let mut archive = ZipArchive::new(file).map_err(|e| format!("Read zip: {}", e))?;
        for i in 0..archive.len() {
            let mut f = archive
                .by_index(i)
                .map_err(|e| format!("Zip entry: {}", e))?;
            if f.is_dir() {
                continue;
            }
            if normalize_internal(f.name()) == wanted {
                let mut buf = Vec::new();
                f.by_ref()
                    .take(max_bytes as u64)
                    .read_to_end(&mut buf)
                    .map_err(|e| format!("Read zip entry: {}", e))?;
                return Ok(buf);
            }
        }
        Err(format!("Entry not found in archive: {}", internal_path))
    } else if lower.ends_with(".tar.gz") || lower.ends_with(".tgz") {
        let file = File::open(archive_path).map_err(|e| format!("Open tar.gz: {}", e))?;
        let gz = GzDecoder::new(file);
        let mut tar = tar::Archive::new(gz);
        read_tar_entry(&mut tar, wanted, max_bytes)
    } else if lower.ends_with(".tar") {
        let file = File::open(archive_path).map_err(|e| format!("Open tar: {}", e))?;
        let mut tar = tar::Archive::new(file);
        read_tar_entry(&mut tar, wanted, max_bytes)
    } else if is_external_tar_name(&lower) {
        let pattern: String = internal_path
            .chars()
            .flat_map(|ch| {
                let escape = matches!(ch, '*' | '?' | '[' | '\\');
                escape
                    .then_some('\\')
                    .into_iter()
                    .chain(std::iter::once(ch))
            })
            .collect();
        let mut child = Command::new("tar")
            .arg("-xOf")
            .arg(archive_path)
            .arg("--")
            .arg(pattern)
            .stdout(Stdio::piped())
            .stderr(Stdio::null())
            .spawn()
            .map_err(|e| format!("Run tar: {e}"))?;
        let mut bytes = Vec::new();
        let read = child
            .stdout
            .take()
            .unwrap()
            .take(max_bytes as u64)
            .read_to_end(&mut bytes);
        if read.is_err() || bytes.len() == max_bytes {
            let _ = child.kill();
        }
        let status = child.wait().map_err(|e| format!("Wait for tar: {e}"))?;
        read.map_err(|e| format!("Read tar entry: {e}"))?;
        if status.success() || bytes.len() == max_bytes {
            Ok(bytes)
        } else {
            Err(format!("Could not read archive entry: {internal_path}"))
        }
    } else {
        Err("Unsupported archive format".to_string())
    }
}

/// Visits regular files in one pass. The callback may read the current member and stop early.
pub(crate) fn scan_archive_files(
    path: &Path,
    cancel: &Cancellation,
    mut visit: impl FnMut(&str, u64, &mut dyn Read) -> bool,
) -> io::Result<()> {
    let name = path
        .file_name()
        .unwrap_or_default()
        .to_string_lossy()
        .to_ascii_lowercase();
    if [".zip", ".jar", ".epub"]
        .iter()
        .any(|ext| name.ends_with(ext))
    {
        let mut zip = ZipArchive::new(cancel.wrap(File::open(path)?))?;
        for index in 0..zip.len() {
            cancel.check()?;
            let Ok(mut file) = zip.by_index(index) else {
                continue;
            };
            if file.is_dir() || file.is_symlink() || file.enclosed_name().is_none() {
                continue;
            }
            let name = file.name().to_string();
            if !visit(normalize_internal(&name), file.size(), &mut file) {
                break;
            }
        }
    } else {
        let reader: Box<dyn Read> = if name.ends_with(".tar.gz") || name.ends_with(".tgz") {
            Box::new(GzDecoder::new(File::open(path)?))
        } else if name.ends_with(".tar") {
            Box::new(File::open(path)?)
        } else {
            return Ok(());
        };
        let mut tar = tar::Archive::new(cancel.wrap(reader));
        for file in tar.entries()? {
            let mut file = file?;
            if !file.header().entry_type().is_file() {
                continue;
            }
            let name = file.path()?.to_string_lossy().into_owned();
            let name = normalize_internal(&name);
            if !Path::new(name)
                .components()
                .all(|part| matches!(part, std::path::Component::Normal(_)))
            {
                continue;
            }
            if !visit(name, file.size(), &mut file) {
                break;
            }
        }
    }
    Ok(())
}

fn read_tar_entry<R: Read>(
    tar: &mut tar::Archive<R>,
    wanted: &str,
    max_bytes: usize,
) -> Result<Vec<u8>, String> {
    let entries = tar.entries().map_err(|e| format!("Read tar: {}", e))?;
    for entry in entries.flatten() {
        let path = match entry.path() {
            Ok(p) => p.to_string_lossy().into_owned(),
            Err(_) => continue,
        };
        if normalize_internal(&path) == wanted {
            let mut buf = Vec::new();
            entry
                .take(max_bytes as u64)
                .read_to_end(&mut buf)
                .map_err(|e| format!("Read tar entry: {}", e))?;
            return Ok(buf);
        }
    }
    Err(format!("Entry not found in archive: {}", wanted))
}

/// Pack selected files/folders into a .zip or .tar.gz archive (Alt+F5).
pub fn pack_files(
    sources: &[PathBuf],
    output_archive: &Path,
    format: ArchiveFormat,
) -> Result<usize, String> {
    pack_files_with_progress(sources, output_archive, format, CopyMeter::default())
}

pub(crate) fn pack_files_with_progress(
    sources: &[PathBuf],
    output_archive: &Path,
    format: ArchiveFormat,
    mut meter: CopyMeter<'_>,
) -> Result<usize, String> {
    let cancel = meter.cancel.clone();
    cancel.check().map_err(|e| e.to_string())?;
    let parent = output_archive
        .parent()
        .filter(|path| !path.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    fs::create_dir_all(parent).map_err(|e| format!("Create parent dir: {e}"))?;
    let parent = parent
        .canonicalize()
        .map_err(|e| format!("Resolve archive directory: {e}"))?;
    let name = output_archive
        .file_name()
        .ok_or("Choose an archive file name.")?;
    let destination = parent.join(display_filename(&name.to_string_lossy()).as_ref());
    for source in sources {
        cancel.check().map_err(|e| e.to_string())?;
        let resolved = source
            .canonicalize()
            .map_err(|e| format!("Resolve {}: {e}", source.display()))?;
        if resolved == destination || (source.is_dir() && parent.starts_with(&resolved)) {
            return Err(format!(
                "The archive output is inside its input: {}",
                source.display()
            ));
        }
    }
    let staging = tempfile::tempdir_in(&parent)
        .map_err(|e| format!("Create temporary archive directory: {e}"))?;
    let temporary = staging
        .path()
        .join(format!("archive{}", format.extension()));
    let count = match format {
        ArchiveFormat::Zip => pack_zip(sources, &temporary, &mut meter),
        ArchiveFormat::Tar => pack_tar(sources, &temporary, &cancel),
        ArchiveFormat::TarGz => pack_tar_gz(sources, &temporary, &cancel),
        ArchiveFormat::SevenZip => pack_seven_zip(sources, &temporary, &cancel),
    };
    cancel.check().map_err(|e| e.to_string())?;
    let count = count?;
    fs::rename(temporary, destination).map_err(|e| format!("Publish archive: {e}"))?;
    Ok(count)
}

fn pack_seven_zip(sources: &[PathBuf], output: &Path, cancel: &Cancellation) -> Result<usize, String> {
    let mut tar = Command::new("/usr/bin/tar");
    tar.arg("--format=7zip").arg("-cf").arg(output);
    for source in sources {
        let name = source
            .file_name()
            .ok_or("Cannot archive an unnamed source.")?;
        let parent = source
            .parent()
            .filter(|path| !path.as_os_str().is_empty())
            .unwrap_or_else(|| Path::new("."))
            .canonicalize()
            .map_err(|e| e.to_string())?;
        tar.arg("-C").arg(parent).arg(Path::new(".").join(name));
    }
    let output = cancel.command_output(&mut tar)
        .map_err(|e| format!("Run archive encoder: {e}"))?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).trim().to_string());
    }
    Ok(sources.len())
}

fn pack_tar(sources: &[PathBuf], output: &Path, cancel: &Cancellation) -> Result<usize, String> {
    let file = File::create(output).map_err(|e| format!("Create tar: {e}"))?;
    let mut tar = tar::Builder::new(cancel.wrap(file));
    tar.follow_symlinks(false);
    append_tar_sources(sources, tar, cancel).map(|(_, count)| count)
}

fn append_tar_sources<W: Write>(
    sources: &[PathBuf],
    mut tar: tar::Builder<W>,
    cancel: &Cancellation,
) -> Result<(W, usize), String> {
    let mut count = 0;
    for src in sources {
        cancel.check().map_err(|e| e.to_string())?;
        let raw_name = src.file_name().unwrap_or_else(|| std::ffi::OsStr::new("item"));
        let root_name = display_filename(&raw_name.to_string_lossy()).into_owned();
        if src.is_dir() {
            for entry in WalkDir::new(src).into_iter().flatten() {
                cancel.check().map_err(|e| e.to_string())?;
                let path = entry.path();
                let rel = path
                    .strip_prefix(src)
                    .unwrap_or(path)
                    .to_string_lossy()
                    .replace('\\', "/");
                let archive_path = if rel.is_empty() {
                    root_name.clone()
                } else {
                    display_filename(&format!("{}/{}", root_name, rel)).into_owned()
                };
                if entry.file_type().is_dir() {
                    tar.append_dir(&archive_path, path)
                        .map_err(|e| format!("tar dir {}: {e}", path.display()))?;
                } else {
                    tar.append_path_with_name(path, &archive_path)
                        .map_err(|e| format!("tar file {}: {e}", path.display()))?;
                }
                count += 1;
            }
        } else {
            tar.append_path_with_name(src, &root_name)
                .map_err(|e| format!("tar file {}: {e}", src.display()))?;
            count += 1;
        }
    }
    let writer = tar.into_inner().map_err(|e| format!("Finish tar: {e}"))?;
    Ok((writer, count))
}

fn pack_zip(
    sources: &[PathBuf],
    output_archive: &Path,
    meter: &mut CopyMeter<'_>,
) -> Result<usize, String> {
    meter.prepare(sources).map_err(|e| e.to_string())?;
    meter.cancel.check().map_err(|e| e.to_string())?;
    let file = File::create(output_archive).map_err(|e| format!("Create zip: {}", e))?;
    let mut zip = ZipWriter::new(meter.cancel.wrap(file));
    let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
    let mut count = 0usize;

    for src in sources {
        meter.cancel.check().map_err(|e| e.to_string())?;
        let base_parent = src.parent().unwrap_or_else(|| Path::new("/"));
        if src.is_dir() {
            for entry in WalkDir::new(src).into_iter().flatten() {
                meter.cancel.check().map_err(|e| e.to_string())?;
                let path = entry.path();
                let rel = display_filename(
                    &path
                        .strip_prefix(base_parent)
                        .unwrap_or(path)
                        .to_string_lossy()
                        .replace('\\', "/"),
                )
                .into_owned();
                if path.is_dir() {
                    let dir_name = if rel.ends_with('/') {
                        rel
                    } else {
                        format!("{}/", rel)
                    };
                    let _ = zip.add_directory(dir_name, options);
                    meter.finish_item(path, 0);
                } else {
                    let mut f =
                        File::open(path).map_err(|e| format!("open {}: {}", path.display(), e))?;
                    let size = f.metadata().map_err(|e| e.to_string())?.len();
                    zip.start_file(rel, options.large_file(size >= 4_000_000_000))
                        .map_err(|e| format!("zip entry: {}", e))?;
                    meter
                        .copy_stream(path, &mut f, &mut zip)
                        .map_err(|e| format!("write zip: {}", e))?;
                    count += 1;
                }
            }
        } else {
            let name = src
                .file_name()
                .map(|s| display_filename(&s.to_string_lossy()).into_owned())
                .unwrap_or_else(|| "file".to_string());
            let mut f = File::open(src).map_err(|e| format!("open {}: {}", src.display(), e))?;
            let size = f.metadata().map_err(|e| e.to_string())?.len();
            zip.start_file(name, options.large_file(size >= 4_000_000_000))
                .map_err(|e| format!("zip entry: {}", e))?;
            meter
                .copy_stream(src, &mut f, &mut zip)
                .map_err(|e| format!("write zip: {}", e))?;
            count += 1;
        }
    }

    zip.finish().map_err(|e| format!("Finish zip: {}", e))?;
    meter.finish();
    Ok(count)
}

fn pack_tar_gz(sources: &[PathBuf], output: &Path, cancel: &Cancellation) -> Result<usize, String> {
    let file = File::create(output).map_err(|e| format!("Create tar.gz: {e}"))?;
    let gz = GzEncoder::new(cancel.wrap(file), Compression::default());
    let mut tar = tar::Builder::new(gz);
    tar.follow_symlinks(false);
    let (gz, count) = append_tar_sources(sources, tar, cancel)?;
    gz.finish().map_err(|e| format!("Finish gz: {e}"))?;
    Ok(count)
}

/// Extract an entire archive (.zip, .tar.gz, .tgz, .tar) to `dest_dir` (Alt+F9).
pub fn unpack_archive(archive_path: &Path, dest_dir: &Path) -> Result<usize, String> {
    unpack_archive_with_progress(archive_path, dest_dir, CopyMeter::default())
}

pub(crate) fn unpack_archive_with_progress(
    archive_path: &Path,
    dest_dir: &Path,
    mut meter: CopyMeter<'_>,
) -> Result<usize, String> {
    let cancel = meter.cancel.clone();
    cancel.check().map_err(|e| e.to_string())?;
    fs::create_dir_all(dest_dir).map_err(|e| format!("Create dest dir: {e}"))?;
    let result = match detect_archive_kind(archive_path) {
        Some(ArchiveKind::Zip) => unpack_zip(archive_path, dest_dir, &mut meter),
        Some(kind) => unpack_tar(archive_path, dest_dir, kind, &cancel),
        None => Err("Unsupported archive format".to_string()),
    };
    if result.is_err() && cancel.is_requested() {
        return Err(CANCELLED.to_string());
    }
    result
}

fn unpack_zip(archive_path: &Path, dest_dir: &Path, meter: &mut CopyMeter<'_>) -> Result<usize, String> {
    let file = File::open(archive_path).map_err(|e| format!("Open zip: {e}"))?;
    let mut archive = ZipArchive::new(meter.cancel.wrap(file)).map_err(|e| format!("Read zip: {e}"))?;
    let bytes = archive.decompressed_size().and_then(|size| u64::try_from(size).ok()).unwrap_or(0);
    meter.set_totals(bytes, archive.len());
    let mut count = 0;
    for i in 0..archive.len() {
        meter.cancel.check().map_err(|e| e.to_string())?;
        let mut entry = archive.by_index(i).map_err(|e| format!("Zip entry: {e}"))?;
        let Some(enclosed) = entry.enclosed_name() else { continue };
        let out_path = dest_dir.join(enclosed);
        if entry.is_dir() {
            fs::create_dir_all(&out_path).map_err(|e| format!("mkdir: {e}"))?;
            meter.finish_item(&out_path, 0);
        } else {
            if let Some(parent) = out_path.parent() {
                fs::create_dir_all(parent).map_err(|e| format!("mkdir: {e}"))?;
            }
            meter.copy_to_path(&out_path, &mut entry, OverwritePolicy::Overwrite)
                .map_err(|e| format!("Extract {}: {e}", out_path.display()))?;
            count += 1;
        }
    }
    meter.finish();
    Ok(count)
}

fn unpack_tar(
    archive_path: &Path,
    dest_dir: &Path,
    kind: ArchiveKind,
    cancel: &Cancellation,
) -> Result<usize, String> {
    let staging = if cancel.is_enabled() {
        Some(tempfile::tempdir_in(dest_dir).map_err(|e| format!("Stage extraction: {e}"))?)
    } else {
        None
    };
    let output = staging.as_ref().map_or(dest_dir, |dir| dir.path());
    match kind {
        ArchiveKind::Tar | ArchiveKind::TarGz => {
            let file = File::open(archive_path).map_err(|e| format!("Open tar: {e}"))?;
            let reader: Box<dyn Read> = if kind == ArchiveKind::Tar {
                Box::new(file)
            } else {
                Box::new(GzDecoder::new(file))
            };
            tar::Archive::new(cancel.wrap(reader)).unpack(output)
                .map_err(|e| format!("Unpack tar: {e}"))?;
        }
        ArchiveKind::ExternalTar => {
            let result = cancel.command_output(Command::new("tar")
                .arg("-xf").arg(archive_path).arg("-C").arg(output))
                .map_err(|e| format!("Run tar: {e}"))?;
            if !result.status.success() {
                return Err(format!("tar extraction failed: {}", String::from_utf8_lossy(&result.stderr).trim()));
            }
        }
        ArchiveKind::Zip => unreachable!(),
    }
    if let Some(staging) = staging {
        publish_extracted_files(staging.path(), dest_dir, cancel)
            .map_err(|e| format!("Publish extracted files: {e}"))?;
    }
    Ok(1)
}

fn publish_extracted_files(staging: &Path, dest: &Path, cancel: &Cancellation) -> io::Result<()> {
    cancel.check()?;
    for entry in fs::read_dir(staging)? {
        cancel.check()?;
        let entry = entry?;
        let target = dest.join(entry.file_name());
        if entry.file_type()?.is_dir() && target.symlink_metadata().is_ok_and(|info| info.is_dir()) {
            publish_extracted_files(&entry.path(), &target, cancel)?;
        } else {
            fs::rename(entry.path(), target)?;
        }
    }
    Ok(())
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
enum ArchiveKind {
    Zip,
    Tar,
    TarGz,
    ExternalTar,
}

fn detect_archive_kind(archive_path: &Path) -> Option<ArchiveKind> {
    let lower = archive_path
        .file_name()
        .map(|s| s.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    if lower.ends_with(".zip") || lower.ends_with(".jar") || lower.ends_with(".epub") {
        Some(ArchiveKind::Zip)
    } else if lower.ends_with(".tar.gz") || lower.ends_with(".tgz") {
        Some(ArchiveKind::TarGz)
    } else if lower.ends_with(".tar") {
        Some(ArchiveKind::Tar)
    } else if is_external_tar_name(&lower) {
        Some(ArchiveKind::ExternalTar)
    } else {
        None
    }
}

/// Returns true if VeloCommand can safely rewrite/modify this archive format in place.
pub fn is_writable_archive(archive_path: &Path) -> bool {
    matches!(
        detect_archive_kind(archive_path),
        Some(ArchiveKind::Zip | ArchiveKind::Tar | ArchiveKind::TarGz)
    )
}

/// Derive a clean folder name for extracting an archive into a subfolder (strips compound extensions like `.tar.gz`).
pub fn archive_folder_stem(archive_path: &Path) -> String {
    let name = archive_path
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "archive".to_string());
    let lower = name.to_ascii_lowercase();
    for ext in [".tar.gz", ".tar.bz2", ".tar.xz", ".tar.zst"] {
        if lower.ends_with(ext) && name.len() > ext.len() {
            return name[..name.len() - ext.len()].to_string();
        }
    }
    let stem = split_stem_ext(&name).0;
    if stem.is_empty() {
        "archive".to_string()
    } else {
        stem
    }
}

fn is_safe_relative_path(path: &str) -> bool {
    !path.is_empty()
        && Path::new(path)
            .components()
            .all(|part| matches!(part, Component::Normal(_)))
}

fn matches_any_selection(norm_entry: &str, selected: &[String]) -> bool {
    selected.iter().any(|sel| {
        norm_entry == sel
            || norm_entry
                .strip_prefix(sel.as_str())
                .is_some_and(|rest| rest.starts_with('/'))
    })
}

fn relative_to_inner_dir<'a>(norm_entry: &'a str, inner_prefix: &str) -> Option<&'a str> {
    let rel = if inner_prefix.is_empty() {
        norm_entry
    } else {
        norm_entry
            .strip_prefix(inner_prefix)?
            .strip_prefix('/')?
    };
    is_safe_relative_path(rel).then_some(rel)
}

fn resolve_extract_dest(
    out_path: PathBuf,
    policy: OverwritePolicy,
    summary: &mut OpSummary,
) -> Option<PathBuf> {
    if out_path.exists() {
        match policy {
            OverwritePolicy::Skip => {
                summary.skipped += 1;
                None
            }
            OverwritePolicy::AutoRename => Some(operations::unique_dest_path(&out_path)),
            OverwritePolicy::Overwrite => Some(out_path),
        }
    } else {
        Some(out_path)
    }
}

fn escape_tar_pattern(path: &str) -> String {
    path.chars()
        .flat_map(|ch| {
            let escape = matches!(ch, '*' | '?' | '[' | '\\');
            escape
                .then_some('\\')
                .into_iter()
                .chain(std::iter::once(ch))
        })
        .collect()
}

/// Extract selected files/folders from an archive into `dest_dir`.
pub fn extract_archive_entries(
    archive_path: &Path,
    inner_dir: &str,
    selected_internal_paths: &[String],
    dest_dir: &Path,
    policy: OverwritePolicy,
) -> OpSummary {
    extract_archive_entries_with_progress(
        archive_path,
        inner_dir,
        selected_internal_paths,
        dest_dir,
        policy,
        CopyMeter::default(),
    )
}

/// Extract selected files/folders from an archive into `dest_dir` with optional progress reporting.
pub(crate) fn extract_archive_entries_with_progress(
    archive_path: &Path,
    inner_dir: &str,
    selected_internal_paths: &[String],
    dest_dir: &Path,
    policy: OverwritePolicy,
    mut meter: CopyMeter<'_>,
) -> OpSummary {
    let mut summary = OpSummary::default();
    if meter.cancel.is_requested() {
        summary.cancelled = true;
        return summary;
    }
    let Some(kind) = detect_archive_kind(archive_path) else {
        summary.errors.push("Unsupported archive format".to_string());
        return summary;
    };
    if let Err(e) = fs::create_dir_all(dest_dir) {
        summary.errors.push(format!("Create dest dir: {}", e));
        return summary;
    }

    let inner_prefix = normalize_internal(inner_dir).trim_matches('/');
    let selected: Vec<String> = selected_internal_paths
        .iter()
        .map(|p| normalize_internal(p).trim_matches('/').to_string())
        .filter(|p| !p.is_empty())
        .collect();
    if selected.is_empty() {
        return summary;
    }

    let cancel = meter.cancel.clone();
    match kind {
        ArchiveKind::Zip => {
            let file = match File::open(archive_path) {
                Ok(f) => f,
                Err(e) => {
                    summary.errors.push(format!("Open zip: {}", e));
                    return summary;
                }
            };
            let mut archive = match ZipArchive::new(cancel.wrap(file)) {
                Ok(a) => a,
                Err(_) if cancel.is_requested() => {
                    summary.cancelled = true;
                    return summary;
                }
                Err(e) => {
                    summary.errors.push(format!("Read zip: {}", e));
                    return summary;
                }
            };
            let mut total_bytes = 0u64;
            let mut total_items = 0usize;
            for i in 0..archive.len() {
                if cancel.is_requested() {
                    summary.cancelled = true;
                    return summary;
                }
                if let Ok(f) = archive.by_index(i) {
                    let norm = normalize_internal(f.name());
                    if matches_any_selection(norm, &selected)
                        && relative_to_inner_dir(norm, inner_prefix).is_some()
                    {
                        total_items += 1;
                        if !f.is_dir() {
                            total_bytes = total_bytes.saturating_add(f.size());
                        }
                    }
                }
            }
            meter.set_totals(total_bytes, total_items);
            for i in 0..archive.len() {
                if cancel.is_requested() {
                    summary.cancelled = true;
                    return summary;
                }
                let mut f = match archive.by_index(i) {
                    Ok(f) => f,
                    Err(e) => {
                        summary.errors.push(format!("Zip entry: {}", e));
                        continue;
                    }
                };
                let is_dir = f.is_dir() || f.name().ends_with('/');
                let norm = normalize_internal(f.name()).to_string();
                if !matches_any_selection(&norm, &selected) {
                    continue;
                }
                let Some(rel) = relative_to_inner_dir(&norm, inner_prefix) else {
                    continue;
                };
                let out_path = dest_dir.join(rel);
                if is_dir {
                    let existed = out_path.exists();
                    if let Err(e) = fs::create_dir_all(&out_path) {
                        summary.errors.push(format!("mkdir {}: {}", out_path.display(), e));
                    } else if !existed {
                        summary.dirs_processed += 1;
                    }
                    meter.finish_item(&out_path, 0);
                } else {
                    let Some(target) = resolve_extract_dest(out_path, policy, &mut summary) else {
                        meter.finish_item(Path::new(rel), f.size());
                        continue;
                    };
                    if let Some(p) = target.parent() {
                        if let Err(e) = fs::create_dir_all(p) {
                            summary.errors.push(format!("mkdir {}: {}", p.display(), e));
                            continue;
                        }
                    }
                    match meter.copy_to_path(&target, &mut f, policy) {
                        Ok(bytes) => {
                            summary.files_processed += 1;
                            summary.bytes_processed = summary.bytes_processed.saturating_add(bytes);
                        }
                        Err(e) => summary.errors.push(format!("extract {}: {}", target.display(), e)),
                    }
                }
            }
            meter.finish();
        }
        ArchiveKind::Tar => match File::open(archive_path) {
            Ok(file) => {
                let mut tar = tar::Archive::new(cancel.wrap(file));
                extract_tar_entries(&mut tar, inner_prefix, &selected, dest_dir, policy, &mut meter, &mut summary);
            }
            Err(e) => summary.errors.push(format!("Open tar: {}", e)),
        },
        ArchiveKind::TarGz => match File::open(archive_path) {
            Ok(file) => {
                let gz = GzDecoder::new(file);
                let mut tar = tar::Archive::new(cancel.wrap(gz));
                extract_tar_entries(&mut tar, inner_prefix, &selected, dest_dir, policy, &mut meter, &mut summary);
            }
            Err(e) => summary.errors.push(format!("Open tar.gz: {}", e)),
        },
        ArchiveKind::ExternalTar => {
            return extract_external_tar_entries(archive_path, inner_prefix, &selected, dest_dir, policy, meter);
        }
    }

    summary.cancelled |= cancel.is_requested() && !summary.errors.is_empty();
    summary
}

fn extract_tar_entries<R: Read>(
    tar: &mut tar::Archive<R>,
    inner_prefix: &str,
    selected: &[String],
    dest_dir: &Path,
    policy: OverwritePolicy,
    meter: &mut CopyMeter<'_>,
    summary: &mut OpSummary,
) {
    let entries = match tar.entries() {
        Ok(e) => e,
        Err(e) => {
            summary.errors.push(format!("Read tar: {}", e));
            return;
        }
    };
    for entry in entries {
        if meter.cancel.is_requested() {
            summary.cancelled = true;
            return;
        }
        let mut entry = match entry {
            Ok(e) => e,
            Err(e) => {
                summary.errors.push(format!("Tar entry: {}", e));
                continue;
            }
        };
        let path_str = match entry.path() {
            Ok(p) => p.to_string_lossy().into_owned(),
            Err(_) => continue,
        };
        let norm = normalize_internal(&path_str).to_string();
        if !matches_any_selection(&norm, selected) {
            continue;
        }
        let Some(rel) = relative_to_inner_dir(&norm, inner_prefix) else {
            continue;
        };
        let out_path = dest_dir.join(rel);
        let entry_type = entry.header().entry_type();
        if entry_type.is_dir() {
            let existed = out_path.exists();
            if let Err(e) = fs::create_dir_all(&out_path) {
                summary.errors.push(format!("mkdir {}: {}", out_path.display(), e));
            } else if !existed {
                summary.dirs_processed += 1;
            }
            meter.finish_item(&out_path, 0);
        } else if entry_type.is_file() {
            let size = entry.header().size().unwrap_or(0);
            let Some(target) = resolve_extract_dest(out_path, policy, summary) else {
                meter.finish_item(Path::new(rel), size);
                continue;
            };
            if let Some(p) = target.parent() {
                if let Err(e) = fs::create_dir_all(p) {
                    summary.errors.push(format!("mkdir {}: {}", p.display(), e));
                    continue;
                }
            }
            match meter.copy_to_path(&target, &mut entry, policy) {
                Ok(bytes) => {
                    summary.files_processed += 1;
                    summary.bytes_processed = summary.bytes_processed.saturating_add(bytes);
                }
                Err(e) => summary.errors.push(format!("extract {}: {}", target.display(), e)),
            }
        }
    }
    meter.finish();
}

fn extract_external_tar_entries(
    archive_path: &Path,
    inner_prefix: &str,
    selected: &[String],
    dest_dir: &Path,
    policy: OverwritePolicy,
    meter: CopyMeter<'_>,
) -> OpSummary {
    let cancel = meter.cancel.clone();
    let result = stage_external_tar_entries(archive_path, inner_prefix, selected, dest_dir, policy, meter);
    match result {
        Ok(summary) => summary,
        Err(_) if cancel.is_requested() => OpSummary { cancelled: true, ..OpSummary::default() },
        Err(error) => OpSummary { errors: vec![error], ..OpSummary::default() },
    }
}

fn stage_external_tar_entries(
    archive_path: &Path,
    inner_prefix: &str,
    selected: &[String],
    dest_dir: &Path,
    policy: OverwritePolicy,
    meter: CopyMeter<'_>,
) -> Result<OpSummary, String> {
    let cancel = meter.cancel.clone();
    let staging = tempfile::Builder::new().prefix("velocommand-ext-").tempdir()
        .map_err(|e| format!("Create temp dir: {e}"))?;
    let list_out = cancel.command_output(Command::new("tar").arg("-tf").arg(archive_path))
        .map_err(|e| format!("Run tar: {e}"))?;
    if !list_out.status.success() {
        return Err(format!("tar listing failed: {}", String::from_utf8_lossy(&list_out.stderr).trim()));
    }
    let mut matched_raw = Vec::new();
    for line in String::from_utf8_lossy(&list_out.stdout).lines() {
        cancel.check().map_err(|e| e.to_string())?;
        let raw = line.trim_end_matches('\r');
        let norm = normalize_internal(raw);
        if !norm.is_empty() && matches_any_selection(norm, selected) {
            matched_raw.push(escape_tar_pattern(raw));
        }
    }
    let mut cmd = Command::new("tar");
    cmd.arg("-xf").arg(archive_path).arg("-C").arg(staging.path());
    if !matched_raw.is_empty() && matched_raw.len() <= 200 {
        cmd.arg("--").args(&matched_raw);
    }
    let output = cancel.command_output(&mut cmd).map_err(|e| format!("Run tar: {e}"))?;
    if !output.status.success() {
        return Err(format!("tar extraction failed: {}", String::from_utf8_lossy(&output.stderr).trim()));
    }
    let base = if inner_prefix.is_empty() {
        staging.path().to_path_buf()
    } else {
        staging.path().join(inner_prefix)
    };
    let mut staged_sources = Vec::new();
    for sel in selected {
        if let Some(rel) = relative_to_inner_dir(sel, inner_prefix) {
            let p = base.join(rel);
            if p.exists() {
                staged_sources.push(p);
            }
        }
    }
    if staged_sources.is_empty() {
        return Err("No matching entries extracted from archive.".to_string());
    }
    Ok(operations::copy_paths_with_progress(&staged_sources, dest_dir, policy, meter))
}

/// Extract a single archive member in full to a temporary directory, preserving its file name.
pub fn extract_entry_to_temp(
    archive_path: &Path,
    internal_path: &str,
) -> Result<(tempfile::TempDir, PathBuf), String> {
    let wanted = normalize_internal(internal_path).trim_matches('/');
    if wanted.is_empty() || !is_safe_relative_path(wanted) {
        return Err(format!("Invalid archive entry path: {}", internal_path));
    }
    let (inner_dir, file_name) = match wanted.rsplit_once('/') {
        Some((dir, name)) => (dir, name),
        None => ("", wanted),
    };
    let temp_dir = tempfile::Builder::new()
        .prefix("velocommand-arc-")
        .tempdir()
        .map_err(|e| format!("Create temp dir: {}", e))?;
    let summary = extract_archive_entries(
        archive_path,
        inner_dir,
        &[wanted.to_string()],
        temp_dir.path(),
        OverwritePolicy::Overwrite,
    );
    if let Some(err) = summary.errors.first() {
        return Err(err.clone());
    }
    let extracted = temp_dir.path().join(file_name);
    if !extracted.is_file() {
        return Err(format!("Entry not found in archive: {}", internal_path));
    }
    Ok((temp_dir, extracted))
}

fn create_staging_archive(archive_path: &Path) -> Result<(tempfile::TempDir, PathBuf), String> {
    let parent = archive_path
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or_else(|| Path::new("."));
    let staging = tempfile::tempdir_in(parent)
        .map_err(|e| format!("Create temporary archive directory: {}", e))?;
    let name = archive_path
        .file_name()
        .ok_or_else(|| "Invalid archive file name.".to_string())?;
    let temporary = staging.path().join(name);
    Ok((staging, temporary))
}

fn copy_tar_entry_with_name<R: Read, W: Write>(
    builder: &mut tar::Builder<W>,
    entry: &mut tar::Entry<'_, R>,
    dest_name: &str,
) -> Result<(), String> {
    let mut header = entry.header().clone();
    let entry_type = header.entry_type();
    if entry_type.is_symlink() || entry_type.is_hard_link() {
        if let Ok(Some(link)) = entry.link_name() {
            builder
                .append_link(&mut header, dest_name, link.as_ref())
                .map_err(|e| format!("Write tar link {}: {}", dest_name, e))?;
            return Ok(());
        }
    }
    builder
        .append_data(&mut header, dest_name, entry)
        .map_err(|e| format!("Write tar entry {}: {}", dest_name, e))
}

/// Replace (or insert) a single file inside a writable archive (.zip/.jar/.epub/.tar/.tar.gz/.tgz).
pub fn update_archive_entry(
    archive_path: &Path,
    internal_path: &str,
    source_file: &Path,
) -> Result<(), String> {
    update_archive_entry_with_cancel(archive_path, internal_path, source_file, &Cancellation::default())
}

pub(crate) fn update_archive_entry_with_cancel(
    archive_path: &Path,
    internal_path: &str,
    source_file: &Path,
    cancel: &Cancellation,
) -> Result<(), String> {
    cancel.check().map_err(|e| e.to_string())?;
    let kind = detect_archive_kind(archive_path)
        .ok_or_else(|| "Unsupported archive format".to_string())?;
    let wanted = normalize_internal(internal_path).trim_matches('/');
    if wanted.is_empty() || !is_safe_relative_path(wanted) {
        return Err(format!("Invalid archive entry path: {}", internal_path));
    }
    let (_staging, temporary) = create_staging_archive(archive_path)?;

    match kind {
        ArchiveKind::Zip => {
            let src_archive_file =
                File::open(archive_path).map_err(|e| format!("Open zip: {}", e))?;
            let mut archive =
                ZipArchive::new(cancel.wrap(src_archive_file)).map_err(|e| format!("Read zip: {}", e))?;
            let out_file =
                File::create(&temporary).map_err(|e| format!("Create temp zip: {}", e))?;
            let mut writer = ZipWriter::new(cancel.wrap(out_file));
            let mut target_name = wanted.to_string();

            for i in 0..archive.len() {
                let entry = archive
                    .by_index(i)
                    .map_err(|e| format!("Zip entry: {}", e))?;
                if normalize_internal(entry.name()) == wanted && !entry.is_dir() {
                    target_name = entry.name().to_string();
                    continue;
                }
                writer
                    .raw_copy_file(entry)
                    .map_err(|e| format!("Copy zip entry: {}", e))?;
            }

            let mut edited = File::open(source_file)
                .map_err(|e| format!("Open {}: {}", source_file.display(), e))?;
            let size = edited.metadata().map_err(|e| e.to_string())?.len();
            let options = SimpleFileOptions::default()
                .compression_method(CompressionMethod::Deflated)
                .large_file(size >= 4_000_000_000);
            writer
                .start_file(&target_name, options)
                .map_err(|e| format!("Start zip entry: {}", e))?;
            io::copy(&mut edited, &mut writer)
                .map_err(|e| format!("Write zip entry: {}", e))?;
            writer.finish().map_err(|e| format!("Finish zip: {}", e))?;
        }
        ArchiveKind::Tar => {
            let src_file = File::open(archive_path).map_err(|e| format!("Open tar: {}", e))?;
            let out_file =
                File::create(&temporary).map_err(|e| format!("Create temp tar: {}", e))?;
            rewrite_tar_update(cancel.wrap(src_file), cancel.wrap(out_file), wanted, source_file)?;
        }
        ArchiveKind::TarGz => {
            let src_file = File::open(archive_path).map_err(|e| format!("Open tar.gz: {}", e))?;
            let out_file =
                File::create(&temporary).map_err(|e| format!("Create temp tar.gz: {}", e))?;
            let gz_in = GzDecoder::new(src_file);
            let gz_out = GzEncoder::new(cancel.wrap(out_file), Compression::default());
            let gz_out = rewrite_tar_update(cancel.wrap(gz_in), gz_out, wanted, source_file)?;
            gz_out.finish().map_err(|e| format!("Finish gz: {}", e))?;
        }
        ArchiveKind::ExternalTar => {
            return Err("Modifying this archive format is not supported.".to_string());
        }
    }

    cancel.check().map_err(|e| e.to_string())?;
    fs::rename(&temporary, archive_path).map_err(|e| format!("Update archive: {}", e))?;
    Ok(())
}

fn rewrite_tar_update<R: Read, W: Write>(
    reader: R,
    writer: W,
    wanted: &str,
    source_file: &Path,
) -> Result<W, String> {
    let mut tar_in = tar::Archive::new(reader);
    let mut builder = tar::Builder::new(writer);
    builder.follow_symlinks(false);
    let mut target_name = wanted.to_string();

    for entry in tar_in.entries().map_err(|e| format!("Read tar: {}", e))? {
        let mut entry = entry.map_err(|e| format!("Tar entry: {}", e))?;
        let raw_path = entry
            .path()
            .map_err(|e| format!("Tar path: {}", e))?
            .to_string_lossy()
            .into_owned();
        if normalize_internal(&raw_path) == wanted && !entry.header().entry_type().is_dir() {
            target_name = raw_path;
            continue;
        }
        copy_tar_entry_with_name(&mut builder, &mut entry, &raw_path)?;
    }

    builder
        .append_path_with_name(source_file, &target_name)
        .map_err(|e| format!("Append updated file: {}", e))?;
    builder.into_inner().map_err(|e| format!("Finish tar: {}", e))
}

/// Delete selected files/directories (recursively) from a writable archive.
pub fn delete_archive_entries(
    archive_path: &Path,
    internal_paths: &[String],
) -> Result<usize, String> {
    delete_archive_entries_with_cancel(archive_path, internal_paths, &Cancellation::default())
}

pub(crate) fn delete_archive_entries_with_cancel(
    archive_path: &Path,
    internal_paths: &[String],
    cancel: &Cancellation,
) -> Result<usize, String> {
    cancel.check().map_err(|e| e.to_string())?;
    let kind = detect_archive_kind(archive_path)
        .ok_or_else(|| "Unsupported archive format".to_string())?;
    let selected: Vec<String> = internal_paths
        .iter()
        .map(|p| normalize_internal(p).trim_matches('/').to_string())
        .filter(|p| !p.is_empty())
        .collect();
    if selected.is_empty() {
        return Ok(0);
    }
    let (_staging, temporary) = create_staging_archive(archive_path)?;
    let mut removed = 0usize;

    match kind {
        ArchiveKind::Zip => {
            let src_file = File::open(archive_path).map_err(|e| format!("Open zip: {}", e))?;
            let mut archive =
                ZipArchive::new(cancel.wrap(src_file)).map_err(|e| format!("Read zip: {}", e))?;
            let out_file =
                File::create(&temporary).map_err(|e| format!("Create temp zip: {}", e))?;
            let mut writer = ZipWriter::new(cancel.wrap(out_file));
            for i in 0..archive.len() {
                let entry = archive
                    .by_index(i)
                    .map_err(|e| format!("Zip entry: {}", e))?;
                let norm = normalize_internal(entry.name());
                if matches_any_selection(norm, &selected) {
                    removed += 1;
                    continue;
                }
                writer
                    .raw_copy_file(entry)
                    .map_err(|e| format!("Copy zip entry: {}", e))?;
            }
            writer.finish().map_err(|e| format!("Finish zip: {}", e))?;
        }
        ArchiveKind::Tar => {
            let src_file = File::open(archive_path).map_err(|e| format!("Open tar: {}", e))?;
            let out_file =
                File::create(&temporary).map_err(|e| format!("Create temp tar: {}", e))?;
            let (_, count) = rewrite_tar_delete(cancel.wrap(src_file), cancel.wrap(out_file), &selected)?;
            removed = count;
        }
        ArchiveKind::TarGz => {
            let src_file = File::open(archive_path).map_err(|e| format!("Open tar.gz: {}", e))?;
            let out_file =
                File::create(&temporary).map_err(|e| format!("Create temp tar.gz: {}", e))?;
            let gz_in = GzDecoder::new(src_file);
            let gz_out = GzEncoder::new(cancel.wrap(out_file), Compression::default());
            let (gz_out, count) = rewrite_tar_delete(cancel.wrap(gz_in), gz_out, &selected)?;
            gz_out.finish().map_err(|e| format!("Finish gz: {}", e))?;
            removed = count;
        }
        ArchiveKind::ExternalTar => {
            return Err("Modifying this archive format is not supported.".to_string());
        }
    }

    cancel.check().map_err(|e| e.to_string())?;
    fs::rename(&temporary, archive_path).map_err(|e| format!("Update archive: {}", e))?;
    Ok(removed)
}

fn rewrite_tar_delete<R: Read, W: Write>(
    reader: R,
    writer: W,
    selected: &[String],
) -> Result<(W, usize), String> {
    let mut tar_in = tar::Archive::new(reader);
    let mut builder = tar::Builder::new(writer);
    builder.follow_symlinks(false);
    let mut removed = 0usize;

    for entry in tar_in.entries().map_err(|e| format!("Read tar: {}", e))? {
        let mut entry = entry.map_err(|e| format!("Tar entry: {}", e))?;
        let raw_path = entry
            .path()
            .map_err(|e| format!("Tar path: {}", e))?
            .to_string_lossy()
            .into_owned();
        if matches_any_selection(normalize_internal(&raw_path), selected) {
            removed += 1;
            continue;
        }
        copy_tar_entry_with_name(&mut builder, &mut entry, &raw_path)?;
    }

    let writer = builder.into_inner().map_err(|e| format!("Finish tar: {}", e))?;
    Ok((writer, removed))
}

/// Rename a file or directory (and its descendants) inside a writable archive.
pub fn rename_archive_entry(
    archive_path: &Path,
    old_internal: &str,
    new_name: &str,
) -> Result<(), String> {
    let kind = detect_archive_kind(archive_path)
        .ok_or_else(|| "Unsupported archive format".to_string())?;
    let new_name = display_filename(new_name.trim());
    let new_name = new_name.as_ref();
    if new_name.is_empty()
        || new_name == "."
        || new_name == ".."
        || new_name.contains('/')
        || new_name.contains('\\')
    {
        return Err("Invalid new name.".to_string());
    }
    let old_norm = normalize_internal(old_internal).trim_matches('/');
    if old_norm.is_empty() {
        return Err("Invalid archive entry path.".to_string());
    }
    let new_norm = match old_norm.rsplit_once('/') {
        Some((parent, _)) => format!("{}/{}", parent, new_name),
        None => new_name.to_string(),
    };
    if new_norm == old_norm {
        return Ok(());
    }

    let existing = read_all_archive_entries(archive_path)?;
    let target_sel = vec![new_norm.clone()];
    if existing
        .iter()
        .any(|e| matches_any_selection(normalize_internal(&e.internal_path), &target_sel))
    {
        return Err(format!("Target already exists in archive: {}", new_norm));
    }

    let remap = |raw: &str, is_dir: bool| -> Option<String> {
        let norm = normalize_internal(raw);
        let replaced = if norm == old_norm {
            new_norm.clone()
        } else if let Some(rest) = norm.strip_prefix(old_norm).and_then(|r| r.strip_prefix('/')) {
            format!("{}/{}", new_norm, rest)
        } else {
            return None;
        };
        if is_dir && !replaced.ends_with('/') {
            Some(format!("{}/", replaced))
        } else {
            Some(replaced)
        }
    };

    let (_staging, temporary) = create_staging_archive(archive_path)?;
    match kind {
        ArchiveKind::Zip => {
            let src_file = File::open(archive_path).map_err(|e| format!("Open zip: {}", e))?;
            let mut archive =
                ZipArchive::new(src_file).map_err(|e| format!("Read zip: {}", e))?;
            let out_file =
                File::create(&temporary).map_err(|e| format!("Create temp zip: {}", e))?;
            let mut writer = ZipWriter::new(out_file);
            for i in 0..archive.len() {
                let entry = archive
                    .by_index(i)
                    .map_err(|e| format!("Zip entry: {}", e))?;
                let is_dir = entry.is_dir() || entry.name().ends_with('/');
                if let Some(renamed) = remap(entry.name(), is_dir) {
                    writer
                        .raw_copy_file_rename(entry, &renamed)
                        .map_err(|e| format!("Rename zip entry: {}", e))?;
                } else {
                    writer
                        .raw_copy_file(entry)
                        .map_err(|e| format!("Copy zip entry: {}", e))?;
                }
            }
            writer.finish().map_err(|e| format!("Finish zip: {}", e))?;
        }
        ArchiveKind::Tar => {
            let src_file = File::open(archive_path).map_err(|e| format!("Open tar: {}", e))?;
            let out_file =
                File::create(&temporary).map_err(|e| format!("Create temp tar: {}", e))?;
            rewrite_tar_rename(src_file, out_file, &remap)?;
        }
        ArchiveKind::TarGz => {
            let src_file = File::open(archive_path).map_err(|e| format!("Open tar.gz: {}", e))?;
            let out_file =
                File::create(&temporary).map_err(|e| format!("Create temp tar.gz: {}", e))?;
            let gz_in = GzDecoder::new(src_file);
            let gz_out = GzEncoder::new(out_file, Compression::default());
            let gz_out = rewrite_tar_rename(gz_in, gz_out, &remap)?;
            gz_out.finish().map_err(|e| format!("Finish gz: {}", e))?;
        }
        ArchiveKind::ExternalTar => {
            return Err("Modifying this archive format is not supported.".to_string());
        }
    }

    fs::rename(&temporary, archive_path).map_err(|e| format!("Update archive: {}", e))?;
    Ok(())
}

fn rewrite_tar_rename<R: Read, W: Write>(
    reader: R,
    writer: W,
    remap: &impl Fn(&str, bool) -> Option<String>,
) -> Result<W, String> {
    let mut tar_in = tar::Archive::new(reader);
    let mut builder = tar::Builder::new(writer);
    builder.follow_symlinks(false);

    for entry in tar_in.entries().map_err(|e| format!("Read tar: {}", e))? {
        let mut entry = entry.map_err(|e| format!("Tar entry: {}", e))?;
        let raw_path = entry
            .path()
            .map_err(|e| format!("Tar path: {}", e))?
            .to_string_lossy()
            .into_owned();
        let is_dir = entry.header().entry_type().is_dir();
        let dest = remap(&raw_path, is_dir).unwrap_or(raw_path);
        copy_tar_entry_with_name(&mut builder, &mut entry, &dest)?;
    }

    builder.into_inner().map_err(|e| format!("Finish tar: {}", e))
}

fn unique_archive_internal_path(desired: &str, existing: &HashSet<String>) -> String {
    if !existing.contains(desired) {
        return desired.to_string();
    }
    let (dir, name) = match desired.rsplit_once('/') {
        Some((d, n)) => (Some(d), n),
        None => (None, desired),
    };
    let (stem, ext) = split_stem_ext(name);
    for n in 1..10_000 {
        let candidate_name = if ext.is_empty() {
            format!("{} ({})", stem, n)
        } else {
            format!("{} ({}).{}", stem, n, ext)
        };
        let candidate = match dir {
            Some(d) => format!("{}/{}", d, candidate_name),
            None => candidate_name,
        };
        if !existing.contains(&candidate) {
            return candidate;
        }
    }
    desired.to_string()
}

/// Add local files/folders into a writable archive under `inner_dir`.
pub fn add_paths_to_archive(
    archive_path: &Path,
    inner_dir: &str,
    sources: &[PathBuf],
    policy: OverwritePolicy,
) -> OpSummary {
    add_paths_to_archive_with_progress(archive_path, inner_dir, sources, policy, CopyMeter::default())
}

pub(crate) fn add_paths_to_archive_with_progress(
    archive_path: &Path,
    inner_dir: &str,
    sources: &[PathBuf],
    policy: OverwritePolicy,
    mut meter: CopyMeter<'_>,
) -> OpSummary {
    let cancel = meter.cancel.clone();
    let mut summary = OpSummary::default();
    if cancel.is_requested() {
        summary.cancelled = true;
        return summary;
    }
    let Some(kind) = detect_archive_kind(archive_path) else {
        summary.errors.push("Unsupported archive format".to_string());
        return summary;
    };
    if !matches!(kind, ArchiveKind::Zip | ArchiveKind::Tar | ArchiveKind::TarGz) {
        summary
            .errors
            .push("Modifying this archive format is not supported.".to_string());
        return summary;
    }

    let resolved_archive = archive_path.canonicalize().ok();
    for src in sources {
        if cancel.is_requested() {
            summary.cancelled = true;
            return summary;
        }
        if let (Some(arc), Ok(res)) = (&resolved_archive, src.canonicalize()) {
            if &res == arc || (src.is_dir() && arc.starts_with(&res)) {
                summary.errors.push(format!(
                    "The archive output is inside its input: {}",
                    src.display()
                ));
                return summary;
            }
        }
    }

    let existing_entries = match read_all_archive_entries_with_cancel(archive_path, &cancel) {
        Ok(list) => list,
        Err(e) => {
            summary.cancelled = cancel.is_requested();
            if !summary.cancelled { summary.errors.push(e); }
            return summary;
        }
    };
    let mut occupied: HashSet<String> = existing_entries
        .iter()
        .map(|e| normalize_internal(&e.internal_path).to_string())
        .filter(|s| !s.is_empty())
        .collect();

    let prefix = normalize_internal(inner_dir).trim_matches('/');
    let mut planned: Vec<(PathBuf, String, bool)> = Vec::new();
    let mut replace_set: HashSet<String> = HashSet::new();

    for src in sources {
        if cancel.is_requested() {
            summary.cancelled = true;
            return summary;
        }
        let Some(base_name) = src
            .file_name()
            .map(|s| display_filename(&s.to_string_lossy()).into_owned())
        else {
            continue;
        };
        if src.is_dir() {
            let root_internal = if prefix.is_empty() {
                base_name.clone()
            } else {
                format!("{}/{}", prefix, base_name)
            };
            for entry in WalkDir::new(src).into_iter().flatten() {
                if cancel.is_requested() {
                    summary.cancelled = true;
                    return summary;
                }
                let p = entry.path();
                let rel = p
                    .strip_prefix(src)
                    .unwrap_or(p)
                    .to_string_lossy()
                    .replace('\\', "/");
                let desired = if rel.is_empty() {
                    root_internal.clone()
                } else {
                    display_filename(&format!("{}/{}", root_internal, rel)).into_owned()
                };
                if p.is_dir() {
                    if !occupied.contains(&desired) {
                        occupied.insert(desired.clone());
                        planned.push((p.to_path_buf(), desired, true));
                    }
                } else if occupied.contains(&desired) {
                    match policy {
                        OverwritePolicy::Skip => summary.skipped += 1,
                        OverwritePolicy::Overwrite => {
                            replace_set.insert(desired.clone());
                            planned.push((p.to_path_buf(), desired, false));
                        }
                        OverwritePolicy::AutoRename => {
                            let unique = unique_archive_internal_path(&desired, &occupied);
                            occupied.insert(unique.clone());
                            planned.push((p.to_path_buf(), unique, false));
                        }
                    }
                } else {
                    occupied.insert(desired.clone());
                    planned.push((p.to_path_buf(), desired, false));
                }
            }
        } else {
            let desired = if prefix.is_empty() {
                base_name
            } else {
                format!("{}/{}", prefix, base_name)
            };
            if occupied.contains(&desired) {
                match policy {
                    OverwritePolicy::Skip => summary.skipped += 1,
                    OverwritePolicy::Overwrite => {
                        replace_set.insert(desired.clone());
                        planned.push((src.clone(), desired, false));
                    }
                    OverwritePolicy::AutoRename => {
                        let unique = unique_archive_internal_path(&desired, &occupied);
                        occupied.insert(unique.clone());
                        planned.push((src.clone(), unique, false));
                    }
                }
            } else {
                occupied.insert(desired.clone());
                planned.push((src.clone(), desired, false));
            }
        }
    }

    if planned.is_empty() {
        return summary;
    }

    let (_staging, temporary) = match create_staging_archive(archive_path) {
        Ok(pair) => pair,
        Err(e) => {
            summary.errors.push(e);
            return summary;
        }
    };

    let total_bytes: u64 = planned
        .iter()
        .filter(|(_, _, is_dir)| !*is_dir)
        .filter_map(|(p, _, _)| p.metadata().ok().map(|m| m.len()))
        .sum();
    meter.set_totals(total_bytes, planned.len());

    let result = match kind {
        ArchiveKind::Zip => add_to_zip(
            archive_path,
            &temporary,
            &replace_set,
            &planned,
            &mut meter,
            &mut summary,
        ),
        ArchiveKind::Tar => {
            let src_file = File::open(archive_path).map_err(|e| format!("Open tar: {}", e));
            let out_file = File::create(&temporary).map_err(|e| format!("Create temp tar: {}", e));
            match (src_file, out_file) {
                (Ok(sf), Ok(of)) => rewrite_tar_add(cancel.wrap(sf), cancel.wrap(of), &replace_set, &planned, &mut meter, &mut summary).map(|_| ()),
                (Err(e), _) | (_, Err(e)) => Err(e),
            }
        }
        ArchiveKind::TarGz => {
            let src_file = File::open(archive_path).map_err(|e| format!("Open tar.gz: {}", e));
            let out_file =
                File::create(&temporary).map_err(|e| format!("Create temp tar.gz: {}", e));
            match (src_file, out_file) {
                (Ok(sf), Ok(of)) => {
                    let gz_in = GzDecoder::new(sf);
                    let gz_out = GzEncoder::new(cancel.wrap(of), Compression::default());
                    rewrite_tar_add(cancel.wrap(gz_in), gz_out, &replace_set, &planned, &mut meter, &mut summary)
                        .and_then(|gz| gz.finish().map_err(|e| format!("Finish gz: {}", e)).map(|_| ()))
                }
                (Err(e), _) | (_, Err(e)) => Err(e),
            }
        }
        ArchiveKind::ExternalTar => unreachable!(),
    };
    meter.finish();

    if cancel.is_requested() {
        summary.cancelled = true;
        summary.files_processed = 0;
        summary.dirs_processed = 0;
        summary.bytes_processed = 0;
        return summary;
    }
    if let Err(e) = result {
        summary.errors.push(e);
        return summary;
    }
    if let Err(e) = fs::rename(&temporary, archive_path) {
        summary.errors.push(format!("Update archive: {}", e));
    }
    summary
}

fn add_to_zip(
    archive_path: &Path,
    temporary: &Path,
    replace_set: &HashSet<String>,
    planned: &[(PathBuf, String, bool)],
    meter: &mut CopyMeter<'_>,
    summary: &mut OpSummary,
) -> Result<(), String> {
    let src_file = File::open(archive_path).map_err(|e| format!("Open zip: {}", e))?;
    let mut archive = ZipArchive::new(meter.cancel.wrap(src_file)).map_err(|e| format!("Read zip: {}", e))?;
    let out_file = File::create(temporary).map_err(|e| format!("Create temp zip: {}", e))?;
    let mut writer = ZipWriter::new(meter.cancel.wrap(out_file));
    let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);

    for i in 0..archive.len() {
        let entry = archive
            .by_index(i)
            .map_err(|e| format!("Zip entry: {}", e))?;
        let norm = normalize_internal(entry.name());
        if !entry.is_dir() && replace_set.contains(norm) {
            continue;
        }
        writer
            .raw_copy_file(entry)
            .map_err(|e| format!("Copy zip entry: {}", e))?;
    }

    for (src_path, internal, is_dir) in planned {
        meter.cancel.check().map_err(|e| e.to_string())?;
        if *is_dir {
            let dir_name = if internal.ends_with('/') {
                internal.clone()
            } else {
                format!("{}/", internal)
            };
            let _ = writer.add_directory(dir_name, options);
            summary.dirs_processed += 1;
            meter.finish_item(src_path, 0);
        } else {
            let mut f = File::open(src_path)
                .map_err(|e| format!("open {}: {}", src_path.display(), e))?;
            let size = f.metadata().map_err(|e| e.to_string())?.len();
            writer
                .start_file(internal, options.large_file(size >= 4_000_000_000))
                .map_err(|e| format!("zip entry: {}", e))?;
            let bytes = meter
                .copy_stream(src_path, &mut f, &mut writer)
                .map_err(|e| format!("write zip: {}", e))?;
            summary.files_processed += 1;
            summary.bytes_processed = summary.bytes_processed.saturating_add(bytes);
        }
    }

    writer.finish().map_err(|e| format!("Finish zip: {}", e))?;
    Ok(())
}

fn rewrite_tar_add<R: Read, W: Write>(
    reader: R,
    writer: W,
    replace_set: &HashSet<String>,
    planned: &[(PathBuf, String, bool)],
    meter: &mut CopyMeter<'_>,
    summary: &mut OpSummary,
) -> Result<W, String> {
    let mut tar_in = tar::Archive::new(reader);
    let mut builder = tar::Builder::new(writer);
    builder.follow_symlinks(false);

    for entry in tar_in.entries().map_err(|e| format!("Read tar: {}", e))? {
        let mut entry = entry.map_err(|e| format!("Tar entry: {}", e))?;
        let raw_path = entry
            .path()
            .map_err(|e| format!("Tar path: {}", e))?
            .to_string_lossy()
            .into_owned();
        if !entry.header().entry_type().is_dir()
            && replace_set.contains(normalize_internal(&raw_path))
        {
            continue;
        }
        copy_tar_entry_with_name(&mut builder, &mut entry, &raw_path)?;
    }

    for (src_path, internal, is_dir) in planned {
        meter.cancel.check().map_err(|e| e.to_string())?;
        if *is_dir {
            builder
                .append_dir(internal, src_path)
                .map_err(|e| format!("tar dir {}: {}", src_path.display(), e))?;
            summary.dirs_processed += 1;
            meter.finish_item(src_path, 0);
        } else {
            let size = src_path.metadata().map(|m| m.len()).unwrap_or(0);
            builder
                .append_path_with_name(src_path, internal)
                .map_err(|e| format!("tar file {}: {}", src_path.display(), e))?;
            summary.files_processed += 1;
            summary.bytes_processed = summary.bytes_processed.saturating_add(size);
            meter.finish_item(src_path, size);
        }
    }

    builder.into_inner().map_err(|e| format!("Finish tar: {}", e))
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn cancelling_zip_pack_preserves_the_previous_archive_and_cleans_staging() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("file.txt");
        let output = dir.path().join("archive.zip");
        fs::write(&source, b"new").unwrap();
        fs::write(&output, b"original").unwrap();
        let cancel = Cancellation::new();
        let mut report = |_| cancel.request();
        let result = pack_files_with_progress(
            &[source],
            &output,
            ArchiveFormat::Zip,
            CopyMeter::new(Some(&mut report), cancel.clone()),
        );

        assert_eq!(result.unwrap_err(), CANCELLED);
        assert_eq!(fs::read(output).unwrap(), b"original");
        assert_eq!(fs::read_dir(dir.path()).unwrap().count(), 2);
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn seven_zip_browses_previews_and_extracts() {
        let dir = tempfile::tempdir().unwrap();
        let source = dir.path().join("메모 [1].txt");
        let archive = dir.path().join("sample.7z");
        fs::write(&source, "7-Zip contents").unwrap();
        pack_files(&[source], &archive, ArchiveFormat::SevenZip).unwrap();
        let entries = list_archive_entries(&archive, "").unwrap();
        let member = entries
            .iter()
            .find(|entry| entry.name.ends_with(" [1].txt"))
            .unwrap();
        assert_eq!(
            read_archive_entry(&archive, &member.name, 25).unwrap(),
            b"7-Zip contents"
        );
        let output = dir.path().join("output");
        unpack_archive_with_progress(&archive, &output, CopyMeter::new(None, Cancellation::new()))
            .unwrap();
        assert_eq!(
            fs::read(output.join("메모 [1].txt")).unwrap(),
            b"7-Zip contents"
        );
    }

    #[test]
    fn zip_pack_browse_unpack_roundtrip() {
        let base =
            std::env::temp_dir().join(format!("velocommand_zip_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let src = base.join("sample");
        fs::create_dir_all(&src).unwrap();
        fs::write(src.join("a.txt"), b"hello zip").unwrap();

        let zip_path = base.join("out.zip");
        let mut packed_progress = Vec::new();
        let count = pack_files_with_progress(
            &[src],
            &zip_path,
            ArchiveFormat::Zip,
            CopyMeter::new(Some(&mut |progress| packed_progress.push(progress)), Cancellation::default()),
        )
        .unwrap();
        assert_eq!(count, 1);
        let packed = packed_progress.last().unwrap();
        assert_eq!((packed.processed_bytes, packed.total_bytes), (9, 9));
        assert_eq!((packed.processed_items, packed.total_items), (2, 2));

        let root = list_archive_entries(&zip_path, "").unwrap();
        assert!(root.iter().any(|e| e.name == "sample" && e.is_dir));

        let inner = list_archive_entries(&zip_path, "sample").unwrap();
        assert!(inner.iter().any(|e| e.name == "a.txt" && !e.is_dir));

        let unpacked = base.join("unpacked");
        let mut unpacked_progress = Vec::new();
        let ucount = unpack_archive_with_progress(
            &zip_path,
            &unpacked,
            CopyMeter::new(Some(&mut |progress| unpacked_progress.push(progress)), Cancellation::default()),
        )
        .unwrap();
        assert_eq!(ucount, 1);
        let extracted = unpacked_progress.last().unwrap();
        assert_eq!((extracted.processed_bytes, extracted.total_bytes), (9, 9));
        assert_eq!((extracted.processed_items, extracted.total_items), (2, 2));
        assert_eq!(
            fs::read_to_string(unpacked.join("sample/a.txt")).unwrap(),
            "hello zip"
        );

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn read_entry_from_zip_and_tar() {
        let base =
            std::env::temp_dir().join(format!("velocommand_archread_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        let src = base.join("data");
        fs::create_dir_all(&src).unwrap();
        fs::write(src.join("hello.txt"), b"archived bytes").unwrap();

        let zip_path = base.join("data.zip");
        pack_files(&[src.clone()], &zip_path, ArchiveFormat::Zip).unwrap();
        let bytes = read_archive_entry(&zip_path, "data/hello.txt", 1024).unwrap();
        assert_eq!(bytes, b"archived bytes");

        let tar_path = base.join("data.tar");
        pack_files(&[src.clone()], &tar_path, ArchiveFormat::Tar).unwrap();
        let bytes = read_archive_entry(&tar_path, "data/hello.txt", 1024).unwrap();
        assert_eq!(bytes, b"archived bytes");
        let listing = list_archive_entries(&tar_path, "").unwrap();
        assert!(listing.iter().any(|e| e.name == "data" && e.is_dir));

        let destination = base.join("extracted");
        let existing = destination.join("data");
        fs::create_dir_all(&existing).unwrap();
        fs::write(existing.join("keep.txt"), b"existing file").unwrap();
        unpack_archive_with_progress(&tar_path, &destination, CopyMeter::new(None, Cancellation::new()))
            .unwrap();
        assert_eq!(fs::read(existing.join("hello.txt")).unwrap(), b"archived bytes");
        assert_eq!(fs::read(existing.join("keep.txt")).unwrap(), b"existing file");

        let _ = fs::remove_dir_all(&base);
    }

    #[test]
    fn extract_selected_entries_from_zip_tar_and_targz_with_policies() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("project");
        fs::create_dir_all(src.join("sub")).unwrap();
        fs::write(src.join("keep.txt"), b"keep data").unwrap();
        fs::write(src.join("skip.txt"), b"skip data").unwrap();
        fs::write(src.join("sub/nested.txt"), b"nested data").unwrap();

        for (ext, fmt) in [
            ("bundle.zip", ArchiveFormat::Zip),
            ("bundle.tar", ArchiveFormat::Tar),
            ("bundle.tar.gz", ArchiveFormat::TarGz),
        ] {
            let arc = dir.path().join(ext);
            pack_files(&[src.clone()], &arc, fmt).unwrap();

            let out = dir.path().join(format!("out_{ext}"));
            let sum = extract_archive_entries(
                &arc,
                "project",
                &["project/keep.txt".to_string(), "project/sub".to_string()],
                &out,
                OverwritePolicy::Overwrite,
            );
            assert!(sum.errors.is_empty(), "{ext}: {:?}", sum.errors);
            assert_eq!(fs::read_to_string(out.join("keep.txt")).unwrap(), "keep data");
            assert_eq!(
                fs::read_to_string(out.join("sub/nested.txt")).unwrap(),
                "nested data"
            );
            assert!(!out.join("skip.txt").exists());

            // Skip policy keeps existing content
            fs::write(out.join("keep.txt"), b"local modified").unwrap();
            let sum_skip = extract_archive_entries(
                &arc,
                "project",
                &["project/keep.txt".to_string()],
                &out,
                OverwritePolicy::Skip,
            );
            assert_eq!(sum_skip.skipped, 1);
            assert_eq!(
                fs::read_to_string(out.join("keep.txt")).unwrap(),
                "local modified"
            );

            // AutoRename creates a unique sibling file
            let sum_rename = extract_archive_entries(
                &arc,
                "project",
                &["project/keep.txt".to_string()],
                &out,
                OverwritePolicy::AutoRename,
            );
            assert_eq!(sum_rename.files_processed, 1);
            assert_eq!(
                fs::read_to_string(out.join("keep (1).txt")).unwrap(),
                "keep data"
            );
        }
    }

    #[test]
    fn edit_update_rename_delete_and_add_roundtrip_across_writable_formats() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("docs");
        fs::create_dir_all(src.join("nested")).unwrap();
        fs::write(src.join("readme.txt"), b"original readme").unwrap();
        fs::write(src.join("nested/note.txt"), b"nested note").unwrap();

        let extra = dir.path().join("added.txt");
        fs::write(&extra, b"newly added").unwrap();

        for (ext, fmt) in [
            ("work.zip", ArchiveFormat::Zip),
            ("work.tar", ArchiveFormat::Tar),
            ("work.tar.gz", ArchiveFormat::TarGz),
        ] {
            let arc = dir.path().join(ext);
            pack_files(&[src.clone()], &arc, fmt).unwrap();
            assert!(is_writable_archive(&arc));

            // Extract to temp, edit, and repack
            let (_tmp_dir, tmp_file) = extract_entry_to_temp(&arc, "docs/readme.txt").unwrap();
            assert_eq!(tmp_file.file_name().unwrap(), "readme.txt");
            assert_eq!(fs::read_to_string(&tmp_file).unwrap(), "original readme");
            fs::write(&tmp_file, b"edited readme!").unwrap();
            update_archive_entry(&arc, "docs/readme.txt", &tmp_file).unwrap();
            assert_eq!(
                read_archive_entry(&arc, "docs/readme.txt", 1024).unwrap(),
                b"edited readme!"
            );
            // Sibling entry preserved
            assert_eq!(
                read_archive_entry(&arc, "docs/nested/note.txt", 1024).unwrap(),
                b"nested note"
            );

            // Add a local file into inner_dir
            let add_sum = add_paths_to_archive(&arc, "docs", &[extra.clone()], OverwritePolicy::Overwrite);
            assert!(add_sum.errors.is_empty(), "{ext}: {:?}", add_sum.errors);
            assert_eq!(
                read_archive_entry(&arc, "docs/added.txt", 1024).unwrap(),
                b"newly added"
            );

            // Rename a directory recursively inside the archive
            rename_archive_entry(&arc, "docs/nested", "renamed_dir").unwrap();
            assert_eq!(
                read_archive_entry(&arc, "docs/renamed_dir/note.txt", 1024).unwrap(),
                b"nested note"
            );
            assert!(read_archive_entry(&arc, "docs/nested/note.txt", 1024).is_err());

            // Delete directory recursively inside the archive
            let removed = delete_archive_entries(&arc, &["docs/renamed_dir".to_string()]).unwrap();
            assert!(removed >= 1);
            assert!(read_archive_entry(&arc, "docs/renamed_dir/note.txt", 1024).is_err());
            assert_eq!(
                read_archive_entry(&arc, "docs/readme.txt", 1024).unwrap(),
                b"edited readme!"
            );
        }
    }

    #[cfg(target_os = "macos")]
    #[test]
    fn seven_zip_selective_extract_and_temp_extract() {
        let dir = tempfile::tempdir().unwrap();
        let src = dir.path().join("pack");
        fs::create_dir_all(&src).unwrap();
        fs::write(src.join("one.txt"), b"first").unwrap();
        fs::write(src.join("two.txt"), b"second").unwrap();
        let arc = dir.path().join("items.7z");
        pack_files(&[src], &arc, ArchiveFormat::SevenZip).unwrap();
        assert!(!is_writable_archive(&arc));

        let out = dir.path().join("out");
        let sum = extract_archive_entries(
            &arc,
            "pack",
            &["pack/one.txt".to_string()],
            &out,
            OverwritePolicy::Overwrite,
        );
        assert!(sum.errors.is_empty(), "{:?}", sum.errors);
        assert_eq!(fs::read_to_string(out.join("one.txt")).unwrap(), "first");
        assert!(!out.join("two.txt").exists());

        let (_tmp, tmp_file) = extract_entry_to_temp(&arc, "pack/two.txt").unwrap();
        assert_eq!(fs::read_to_string(tmp_file).unwrap(), "second");
    }

    #[test]
    fn packing_and_adding_normalize_decomposed_hangul_names_to_nfc() {
        let dir = tempfile::tempdir().unwrap();
        let nfd_folder = "\u{1111}\u{1169}\u{11af}\u{1103}\u{1165}"; // "폴더" in NFD
        let nfd_nested = "\u{1112}\u{1161}\u{11ab}\u{1100}\u{1173}\u{11af}.txt"; // "한글.txt" in NFD
        let nfd_single = "\u{1103}\u{1161}\u{11ab}\u{1103}\u{1169}\u{11a8}.txt"; // "단독.txt" in NFD
        let nfd_added = "\u{110e}\u{116e}\u{1100}\u{1161}.txt"; // "추가.txt" in NFD

        let folder_path = dir.path().join(nfd_folder);
        fs::create_dir_all(&folder_path).unwrap();
        fs::write(folder_path.join(nfd_nested), b"nested").unwrap();
        let single_path = dir.path().join(nfd_single);
        fs::write(&single_path, b"single").unwrap();
        let added_path = dir.path().join(nfd_added);
        fs::write(&added_path, b"added").unwrap();

        for (ext, fmt) in [
            ("nfc.zip", ArchiveFormat::Zip),
            ("nfc.tar", ArchiveFormat::Tar),
            ("nfc.tar.gz", ArchiveFormat::TarGz),
        ] {
            let arc = dir.path().join(ext);
            pack_files(&[folder_path.clone(), single_path.clone()], &arc, fmt).unwrap();
            let add_sum =
                add_paths_to_archive(&arc, "폴더", &[added_path.clone()], OverwritePolicy::Overwrite);
            assert!(add_sum.errors.is_empty(), "{ext}: {:?}", add_sum.errors);

            let raw_entries = read_all_archive_entries(&arc).unwrap();
            let raw_paths: Vec<String> = raw_entries
                .iter()
                .map(|e| normalize_internal(&e.internal_path).to_string())
                .collect();

            assert!(
                raw_paths.iter().any(|p| p == "폴더/한글.txt"),
                "{ext} expected NFC '폴더/한글.txt', got {:?}",
                raw_paths
            );
            assert!(
                raw_paths.iter().any(|p| p == "단독.txt"),
                "{ext} expected NFC '단독.txt', got {:?}",
                raw_paths
            );
            assert!(
                raw_paths.iter().any(|p| p == "폴더/추가.txt"),
                "{ext} expected NFC '폴더/추가.txt', got {:?}",
                raw_paths
            );
            assert!(
                !raw_paths.iter().any(|p| p.contains('\u{1111}') || p.contains('\u{1112}')),
                "{ext} should not contain decomposed NFD jamo: {:?}",
                raw_paths
            );
        }
    }
}
