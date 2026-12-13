use chardetng::EncodingDetector;
use crc32fast::Hasher as Crc32Hasher;
use md5::{Digest as Md5Digest, Md5};
use sha2::Sha256;
use std::fs::{self, File};
use std::io::{Read, Write};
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
    let mut file = File::open(path).map_err(|e| format!("Open {}: {}", path.display(), e))?;
    let mut crc = Crc32Hasher::new();
    let mut md5 = Md5::new();
    let mut sha = Sha256::new();
    let mut buf = [0u8; 65536];
    let mut total = 0u64;

    loop {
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
    if chunk_bytes < 1024 {
        return Err("Chunk size must be at least 1024 bytes".to_string());
    }
    fs::create_dir_all(dest_dir).map_err(|e| format!("Create dest dir: {}", e))?;
    let base_name = src
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .ok_or_else(|| "Invalid source file".to_string())?;

    let mut input = File::open(src).map_err(|e| format!("Open {}: {}", src.display(), e))?;
    let mut parts = Vec::new();
    let mut part_idx = 1usize;
    let mut buf = vec![0u8; 65536];

    loop {
        let part_path = dest_dir.join(format!("{}.{:03}", base_name, part_idx));
        let mut remaining = chunk_bytes;
        let mut wrote_any = false;
        let mut out_opt: Option<File> = None;

        while remaining > 0 {
            let to_read = (remaining as usize).min(buf.len());
            let n = input.read(&mut buf[..to_read]).map_err(|e| format!("Read: {}", e))?;
            if n == 0 {
                break;
            }
            if out_opt.is_none() {
                out_opt = Some(
                    File::create(&part_path)
                        .map_err(|e| format!("Create {}: {}", part_path.display(), e))?,
                );
            }
            out_opt
                .as_mut()
                .unwrap()
                .write_all(&buf[..n])
                .map_err(|e| format!("Write: {}", e))?;
            remaining -= n as u64;
            wrote_any = true;
        }

        if !wrote_any {
            break;
        }
        parts.push(part_path);
        part_idx += 1;
    }

    Ok(parts)
}

/// Combine `.001`, `.002`, ... parts back into a single file (Total Commander Files -> Combine Files).
pub fn combine_files(first_part: &Path, dest_file: &Path) -> Result<u64, String> {
    let fname = first_part
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .ok_or_else(|| "Invalid part filename".to_string())?;
    let parent = first_part.parent().unwrap_or_else(|| Path::new("."));
    let prefix = fname.strip_suffix(".001").unwrap_or(&fname);

    if let Some(p) = dest_file.parent() {
        fs::create_dir_all(p).map_err(|e| format!("mkdir: {}", e))?;
    }
    let mut out = File::create(dest_file).map_err(|e| format!("Create {}: {}", dest_file.display(), e))?;
    let mut total = 0u64;
    let mut idx = 1usize;
    let mut buf = vec![0u8; 65536];

    loop {
        let part = parent.join(format!("{}.{:03}", prefix, idx));
        if !part.exists() {
            break;
        }
        let mut f = File::open(&part).map_err(|e| format!("Open {}: {}", part.display(), e))?;
        loop {
            let n = f.read(&mut buf).map_err(|e| format!("Read: {}", e))?;
            if n == 0 {
                break;
            }
            out.write_all(&buf[..n]).map_err(|e| format!("Write: {}", e))?;
            total += n as u64;
        }
        idx += 1;
    }

    if idx == 1 {
        return Err("No .001/.002 split parts found".to_string());
    }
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
