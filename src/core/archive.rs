use crate::core::fs_entry::{split_stem_ext, FileEntry};
use crate::core::operations::{CopyMeter, CopyProgress};
use flate2::read::GzDecoder;
use flate2::write::GzEncoder;
use flate2::Compression;
use std::collections::BTreeMap;
use std::fs::{self, File};
use std::io::{self, Read};
use std::path::{Path, PathBuf};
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
    let lower = archive_path
        .file_name()
        .map(|s| s.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();

    if lower.ends_with(".zip") || lower.ends_with(".jar") || lower.ends_with(".epub") {
        let file = File::open(archive_path).map_err(|e| format!("Open zip: {}", e))?;
        let mut archive = ZipArchive::new(file).map_err(|e| format!("Read zip: {}", e))?;
        let mut out = Vec::with_capacity(archive.len());
        for i in 0..archive.len() {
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
        let mut tar = tar::Archive::new(gz);
        let mut out = Vec::new();
        for entry in tar.entries().map_err(|e| format!("Read tar.gz: {}", e))? {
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
        let mut tar = tar::Archive::new(file);
        let mut out = Vec::new();
        for entry in tar.entries().map_err(|e| format!("Read tar: {}", e))? {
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
        let mut zip = ZipArchive::new(File::open(path)?)?;
        for index in 0..zip.len() {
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
        let mut tar = tar::Archive::new(reader);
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
    pack_files_with_progress(sources, output_archive, format, None)
}

pub(crate) fn pack_files_with_progress(
    sources: &[PathBuf],
    output_archive: &Path,
    format: ArchiveFormat,
    report: Option<&mut dyn FnMut(CopyProgress)>,
) -> Result<usize, String> {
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
    let destination = parent.join(name);
    for source in sources {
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
        ArchiveFormat::Zip => pack_zip(sources, &temporary, CopyMeter::new(report)),
        ArchiveFormat::Tar => pack_tar(sources, &temporary),
        ArchiveFormat::TarGz => pack_tar_gz(sources, &temporary),
        ArchiveFormat::SevenZip => pack_seven_zip(sources, &temporary),
    }?;
    fs::rename(temporary, destination).map_err(|e| format!("Publish archive: {e}"))?;
    Ok(count)
}

fn pack_seven_zip(sources: &[PathBuf], output: &Path) -> Result<usize, String> {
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
    let output = tar
        .output()
        .map_err(|e| format!("Run archive encoder: {e}"))?;
    if !output.status.success() {
        return Err(String::from_utf8_lossy(&output.stderr).trim().to_string());
    }
    Ok(sources.len())
}

fn pack_tar(sources: &[PathBuf], output_archive: &Path) -> Result<usize, String> {
    let file = File::create(output_archive).map_err(|e| format!("Create tar: {}", e))?;
    let mut tar = tar::Builder::new(file);
    tar.follow_symlinks(false);
    let mut count = 0usize;
    for src in sources {
        let name = src
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| "item".to_string());
        if src.is_dir() {
            tar.append_dir_all(&name, src)
                .map_err(|e| format!("tar dir {}: {}", src.display(), e))?;
            count += WalkDir::new(src).into_iter().flatten().count();
        } else {
            tar.append_path_with_name(src, &name)
                .map_err(|e| format!("tar file {}: {}", src.display(), e))?;
            count += 1;
        }
    }
    tar.into_inner().map_err(|e| format!("Finish tar: {}", e))?;
    Ok(count)
}

fn pack_zip(
    sources: &[PathBuf],
    output_archive: &Path,
    mut meter: CopyMeter<'_>,
) -> Result<usize, String> {
    meter.prepare(sources);
    let file = File::create(output_archive).map_err(|e| format!("Create zip: {}", e))?;
    let mut zip = ZipWriter::new(file);
    let options = SimpleFileOptions::default().compression_method(CompressionMethod::Deflated);
    let mut count = 0usize;

    for src in sources {
        let base_parent = src.parent().unwrap_or_else(|| Path::new("/"));
        if src.is_dir() {
            for entry in WalkDir::new(src).into_iter().flatten() {
                let path = entry.path();
                let rel = path
                    .strip_prefix(base_parent)
                    .unwrap_or(path)
                    .to_string_lossy()
                    .replace('\\', "/");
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
                .map(|s| s.to_string_lossy().into_owned())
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

fn pack_tar_gz(sources: &[PathBuf], output_archive: &Path) -> Result<usize, String> {
    let file = File::create(output_archive).map_err(|e| format!("Create tar.gz: {}", e))?;
    let gz = GzEncoder::new(file, Compression::default());
    let mut tar = tar::Builder::new(gz);
    let mut count = 0usize;

    for src in sources {
        let name = src
            .file_name()
            .map(|s| s.to_string_lossy().into_owned())
            .unwrap_or_else(|| "item".to_string());
        if src.is_dir() {
            tar.append_dir_all(&name, src)
                .map_err(|e| format!("tar dir {}: {}", src.display(), e))?;
            count += WalkDir::new(src).into_iter().flatten().count();
        } else {
            tar.append_path_with_name(src, &name)
                .map_err(|e| format!("tar file {}: {}", src.display(), e))?;
            count += 1;
        }
    }

    let gz = tar.into_inner().map_err(|e| format!("Finish tar: {}", e))?;
    gz.finish().map_err(|e| format!("Finish gz: {}", e))?;
    Ok(count)
}

/// Extract an entire archive (.zip, .tar.gz, .tgz, .tar) to `dest_dir` (Alt+F9).
pub fn unpack_archive(archive_path: &Path, dest_dir: &Path) -> Result<usize, String> {
    unpack_archive_with_progress(archive_path, dest_dir, None)
}

pub(crate) fn unpack_archive_with_progress(
    archive_path: &Path,
    dest_dir: &Path,
    report: Option<&mut dyn FnMut(CopyProgress)>,
) -> Result<usize, String> {
    fs::create_dir_all(dest_dir).map_err(|e| format!("Create dest dir: {}", e))?;
    let lower = archive_path
        .file_name()
        .map(|s| s.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();

    if lower.ends_with(".zip") || lower.ends_with(".jar") || lower.ends_with(".epub") {
        let file = File::open(archive_path).map_err(|e| format!("Open zip: {}", e))?;
        let mut archive = ZipArchive::new(file).map_err(|e| format!("Read zip: {}", e))?;
        let mut meter = CopyMeter::new(report);
        let bytes = archive
            .decompressed_size()
            .and_then(|size| u64::try_from(size).ok())
            .unwrap_or(0);
        meter.set_totals(bytes, archive.len());
        let mut count = 0usize;
        for i in 0..archive.len() {
            let mut f = archive
                .by_index(i)
                .map_err(|e| format!("Zip entry: {}", e))?;
            let Some(enclosed) = f.enclosed_name().map(|p| p.to_path_buf()) else {
                continue;
            };
            let out_path = dest_dir.join(enclosed);
            if f.is_dir() {
                fs::create_dir_all(&out_path).map_err(|e| format!("mkdir: {}", e))?;
                meter.finish_item(&out_path, 0);
            } else {
                if let Some(p) = out_path.parent() {
                    fs::create_dir_all(p).map_err(|e| format!("mkdir: {}", e))?;
                }
                let mut out_file = File::create(&out_path)
                    .map_err(|e| format!("create {}: {}", out_path.display(), e))?;
                meter
                    .copy_stream(&out_path, &mut f, &mut out_file)
                    .map_err(|e| format!("extract: {}", e))?;
                count += 1;
            }
        }
        meter.finish();
        Ok(count)
    } else if lower.ends_with(".tar.gz") || lower.ends_with(".tgz") {
        let file = File::open(archive_path).map_err(|e| format!("Open tar.gz: {}", e))?;
        let gz = GzDecoder::new(file);
        let mut tar = tar::Archive::new(gz);
        tar.unpack(dest_dir)
            .map_err(|e| format!("Unpack tar.gz: {}", e))?;
        Ok(1)
    } else if lower.ends_with(".tar") {
        let file = File::open(archive_path).map_err(|e| format!("Open tar: {}", e))?;
        let mut tar = tar::Archive::new(file);
        tar.unpack(dest_dir)
            .map_err(|e| format!("Unpack tar: {}", e))?;
        Ok(1)
    } else if is_external_tar_name(&lower) {
        let status = Command::new("tar")
            .arg("-xf")
            .arg(archive_path)
            .arg("-C")
            .arg(dest_dir)
            .status()
            .map_err(|e| format!("Run tar: {}", e))?;
        if status.success() {
            Ok(1)
        } else {
            Err(format!("tar extraction failed with {}", status))
        }
    } else {
        Err("Unsupported archive format".to_string())
    }
}

#[cfg(test)]
mod tests {
    use super::*;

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
        unpack_archive(&archive, &output).unwrap();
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
            Some(&mut |progress| packed_progress.push(progress)),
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
            Some(&mut |progress| unpacked_progress.push(progress)),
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

        let _ = fs::remove_dir_all(&base);
    }
}
