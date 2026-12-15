use crate::core::cancel::{Cancellation, CANCELLED};
use crate::core::operations::{CopyMeter, OverwritePolicy};
use chardetng::EncodingDetector;
use crc32fast::Hasher as Crc32Hasher;
use md5::{Digest as Md5Digest, Md5};
use sha2::Sha256;
use std::fs::{self, File};
use std::io::{self, BufRead, BufReader, Read};
use std::path::{Path, PathBuf};

#[derive(Debug, Clone)]
pub struct FileChecksums {
    pub path: PathBuf,
    pub size: u64,
    pub crc32: String,
    pub md5: String,
    pub sha256: String,
}

/// Compute CRC32, MD5, and SHA-256 checksums for a file in a single streaming pass.
pub fn compute_checksums(path: &Path) -> Result<FileChecksums, String> {
    compute_checksums_cancellable(path, &Cancellation::default())
}

pub(crate) fn compute_checksums_cancellable(path: &Path, cancel: &Cancellation) -> Result<FileChecksums, String> {
    cancel.check().map_err(|e| e.to_string())?;
    let mut file = File::open(path).map_err(|e| format!("Open {}: {}", path.display(), e))?;
    let mut crc = Crc32Hasher::new();
    let mut md5 = Md5::new();
    let mut sha = Sha256::new();
    let mut buf = [0u8; 65536];
    let mut total = 0u64;

    loop {
        cancel.check().map_err(|e| e.to_string())?;
        let n = file.read(&mut buf).map_err(|e| format!("Read error: {}", e))?;
        if n == 0 {
            break;
        }
        let slice = &buf[..n];
        crc.update(slice);
        md5.update(slice);
        sha.update(slice);
        total += n as u64;
    }

    Ok(FileChecksums {
        path: path.to_path_buf(),
        size: total,
        crc32: format!("{:08x}", crc.finalize()),
        md5: hex::encode(md5.finalize()),
        sha256: hex::encode(sha.finalize()),
    })
}

/// Split a large file into `.001`, `.002`, ... chunks (Total Commander Files -> Split File).
pub fn split_file(src: &Path, dest_dir: &Path, chunk_bytes: u64) -> Result<Vec<PathBuf>, String> {
    split_file_cancellable(src, dest_dir, chunk_bytes, &Cancellation::default())
}

pub(crate) fn split_file_cancellable(
    src: &Path,
    dest_dir: &Path,
    chunk_bytes: u64,
    cancel: &Cancellation,
) -> Result<Vec<PathBuf>, String> {
    cancel.check().map_err(|e| e.to_string())?;
    if chunk_bytes < 1024 {
        return Err("Chunk size must be at least 1024 bytes".to_string());
    }
    fs::create_dir_all(dest_dir).map_err(|e| format!("Create dest dir: {}", e))?;
    let base_name = src
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .ok_or_else(|| "Invalid source file".to_string())?;

    let input = File::open(src).map_err(|e| format!("Open {}: {e}", src.display()))?;
    let mut reader = BufReader::new(cancel.wrap(input));
    let mut meter = CopyMeter::new(None, cancel.clone());
    let mut parts = Vec::new();

    while !reader.fill_buf().map_err(|e| e.to_string())?.is_empty() {
        let part = dest_dir.join(format!("{base_name}.{:03}", parts.len() + 1));
        let mut chunk = reader.by_ref().take(chunk_bytes);
        meter.copy_to_path(&part, &mut chunk, OverwritePolicy::Overwrite)
            .map_err(|e| if cancel.is_requested() { CANCELLED.to_string() } else { format!("Write {}: {e}", part.display()) })?;
        parts.push(part);
    }

    Ok(parts)
}

/// Combine `.001`, `.002`, ... parts back into a single file (Total Commander Files -> Combine Files).
pub fn combine_files(first_part: &Path, dest_file: &Path) -> Result<u64, String> {
    combine_files_cancellable(first_part, dest_file, &Cancellation::default())
}

pub(crate) fn combine_files_cancellable(
    first_part: &Path,
    dest_file: &Path,
    cancel: &Cancellation,
) -> Result<u64, String> {
    cancel.check().map_err(|e| e.to_string())?;
    let fname = first_part
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .ok_or_else(|| "Invalid part filename".to_string())?;
    let parent = first_part.parent().unwrap_or_else(|| Path::new("."));
    let prefix = fname.strip_suffix(".001").unwrap_or(&fname);

    let dest_dir = dest_file.parent().filter(|p| !p.as_os_str().is_empty()).unwrap_or(Path::new("."));
    fs::create_dir_all(dest_dir).map_err(|e| format!("mkdir: {e}"))?;
    let staging = tempfile::tempdir_in(dest_dir).map_err(|e| format!("Stage output: {e}"))?;
    let temporary = staging.path().join("combined");
    let mut out = File::create(&temporary).map_err(|e| format!("Create {}: {e}", dest_file.display()))?;
    let mut total = 0u64;

    for index in 1.. {
        cancel.check().map_err(|e| e.to_string())?;
        let part = parent.join(format!("{prefix}.{index:03}"));
        if !part.exists() {
            if index == 1 {
                return Err("No .001/.002 split parts found".to_string());
            }
            break;
        }
        let file = File::open(&part).map_err(|e| format!("Open {}: {e}", part.display()))?;
        total += io::copy(&mut cancel.wrap(file), &mut out).map_err(|e| e.to_string())?;
    }

    cancel.check().map_err(|e| e.to_string())?;
    drop(out);
    fs::rename(temporary, dest_file).map_err(|e| format!("Publish {}: {e}", dest_file.display()))?;
    Ok(total)
}

/// Decode file bytes with automatic UTF-8 / CJK (EUC-KR, Shift-JIS, etc.) detection for Lister / Quick View.
pub fn decode_text_preview(bytes: &[u8]) -> (String, String) {
    if let Ok(s) = std::str::from_utf8(bytes) {
        return (s.to_string(), "UTF-8".to_string());
    }
    let mut detector = EncodingDetector::new();
    detector.feed(bytes, true);
    let enc = detector.guess(None, true);
    let (decoded, _, _) = enc.decode(bytes);
    (decoded.into_owned(), enc.name().to_string())
}

/// Format bytes into classic 16-byte-per-row hex + ASCII dump for Lister Hex mode.
pub fn format_hex_dump(bytes: &[u8], max_bytes: usize) -> String {
    let slice = &bytes[..bytes.len().min(max_bytes)];
    let mut out = String::with_capacity(slice.len() * 4);
    for (row_idx, chunk) in slice.chunks(16).enumerate() {
        let offset = row_idx * 16;
        out.push_str(&format!("{:08X}  ", offset));
        for i in 0..16 {
            if i == 8 {
                out.push(' ');
            }
            if i < chunk.len() {
                out.push_str(&format!("{:02X} ", chunk[i]));
            } else {
                out.push_str("   ");
            }
        }
        out.push_str(" |");
        for &b in chunk {
            if (0x20..=0x7E).contains(&b) {
                out.push(b as char);
            } else {
                out.push('.');
            }
        }
        out.push_str("|\n");
    }
    if bytes.len() > max_bytes {
        out.push_str(&format!(
            "\n... ({} more bytes truncated in preview)\n",
            bytes.len() - max_bytes
        ));
    }
    out
}

pub fn is_likely_binary(bytes: &[u8]) -> bool {
    let sample = &bytes[..bytes.len().min(4096)];
    sample.contains(&0)
}

pub fn is_image_ext(path: &Path) -> bool {
    let ext = path
        .extension()
        .map(|s| s.to_string_lossy().to_ascii_lowercase())
        .unwrap_or_default();
    matches!(ext.as_str(), "png" | "jpg" | "jpeg" | "gif" | "bmp" | "webp")
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn split_combine_and_checksum() {
        let base = std::env::temp_dir().join(format!("velocommand_tools_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();

        let src = base.join("data.bin");
        let payload: Vec<u8> = (0..5000).map(|i| (i % 251) as u8).collect();
        fs::write(&src, &payload).unwrap();

        let c1 = compute_checksums(&src).unwrap();
        let parts = split_file(&src, &base, 2048).unwrap();
        assert_eq!(parts.len(), 3);

        let restored = base.join("restored.bin");
        let n = combine_files(&parts[0], &restored).unwrap();
        assert_eq!(n, 5000);

        let c2 = compute_checksums(&restored).unwrap();
        assert_eq!(c1.sha256, c2.sha256);
        assert_eq!(c1.md5, c2.md5);
        assert_eq!(c1.crc32, c2.crc32);

        let _ = fs::remove_dir_all(&base);
    }
}
