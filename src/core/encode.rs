use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::Path;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EncodeFormat {
    /// Classic Unix uuencode (`begin 644 file` / `end`).
    Uuencode,
    /// MIME Base64 (76 character lines with a minimal MIME header).
    Base64,
}

impl EncodeFormat {
    pub fn suffix(self) -> &'static str {
        match self {
            EncodeFormat::Uuencode => ".uu",
            EncodeFormat::Base64 => ".b64",
        }
    }

    pub fn label(self) -> &'static str {
        match self {
            EncodeFormat::Uuencode => "UUE (uuencode)",
            EncodeFormat::Base64 => "MIME Base64",
        }
    }
}

const B64_ALPHABET: &[u8; 64] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789+/";

fn b64_value(c: u8) -> Option<u8> {
    match c {
        b'A'..=b'Z' => Some(c - b'A'),
        b'a'..=b'z' => Some(c - b'a' + 26),
        b'0'..=b'9' => Some(c - b'0' + 52),
        b'+' => Some(62),
        b'/' => Some(63),
        _ => None,
    }
}

pub fn base64_encode(data: &[u8]) -> String {
    let mut out = String::with_capacity((data.len() + 2) / 3 * 4 + 8);
    let mut line_len = 0usize;
    for chunk in data.chunks(3) {
        let b0 = chunk[0];
        let b1 = *chunk.get(1).unwrap_or(&0);
        let b2 = *chunk.get(2).unwrap_or(&0);
        let i0 = (b0 >> 2) as usize;
        let i1 = (((b0 & 0x03) << 4) | (b1 >> 4)) as usize;
        let i2 = (((b1 & 0x0f) << 2) | (b2 >> 6)) as usize;
        let i3 = (b2 & 0x3f) as usize;
        out.push(B64_ALPHABET[i0] as char);
        out.push(B64_ALPHABET[i1] as char);
        out.push(if chunk.len() > 1 {
            B64_ALPHABET[i2] as char
        } else {
            '='
        });
        out.push(if chunk.len() > 2 {
            B64_ALPHABET[i3] as char
        } else {
            '='
        });
        line_len += 4;
        if line_len >= 76 {
            out.push('\n');
            line_len = 0;
        }
    }
    if !out.ends_with('\n') {
        out.push('\n');
    }
    out
}

pub fn base64_decode(text: &str) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    let mut acc: u32 = 0;
    let mut bits = 0u32;
    for &c in text.as_bytes() {
        if c == b'=' {
            break;
        }
        let Some(v) = b64_value(c) else {
            continue;
        };
        acc = (acc << 6) | v as u32;
        bits += 6;
        if bits >= 8 {
            bits -= 8;
            out.push((acc >> bits) as u8);
            acc &= (1 << bits) - 1;
        }
    }
    if out.is_empty() && !text.trim().is_empty() && !text.trim().eq_ignore_ascii_case("end") {
        // Could be an empty payload with only padding/headers; that's still valid.
    }
    Ok(out)
}

fn uu_char(value: u8) -> char {
    let v = value & 0x3f;
    if v == 0 {
        '`'
    } else {
        (v + 32) as char
    }
}

pub fn uu_encode(data: &[u8], file_name: &str) -> String {
    let mut out = String::with_capacity(data.len() * 4 / 3 + file_name.len() + 32);
    out.push_str(&format!("begin 644 {}\n", file_name));
    for chunk in data.chunks(45) {
        let len = chunk.len();
        out.push(char::from((len as u8 & 0x3f) + 32));
        for group in chunk.chunks(3) {
            let b0 = group[0];
            let b1 = *group.get(1).unwrap_or(&0);
            let b2 = *group.get(2).unwrap_or(&0);
            out.push(uu_char(b0 >> 2));
            out.push(uu_char(((b0 & 0x03) << 4) | (b1 >> 4)));
            out.push(uu_char(((b1 & 0x0f) << 2) | (b2 >> 6)));
            out.push(uu_char(b2 & 0x3f));
        }
        out.push('\n');
    }
    out.push_str("`\nend\n");
    out
}

pub fn uu_decode(text: &str) -> Result<Vec<u8>, String> {
    let mut out = Vec::new();
    let mut in_body = false;
    let mut saw_body = false;
    for raw_line in text.lines() {
        let line = raw_line.trim_end_matches('\r');
        if !in_body {
            if line.starts_with("begin ") {
                in_body = true;
                saw_body = true;
            }
            continue;
        }
        let bytes = line.as_bytes();
        if bytes.is_empty() {
            continue;
        }
        if line == "end" {
            break;
        }
        let len = ((bytes[0].wrapping_sub(32)) & 0x3f) as usize;
        if len == 0 {
            continue;
        }
        let payload = &bytes[1..];
        let mut produced = 0usize;
        let mut idx = 0usize;
        while idx + 3 < payload.len() && produced < len {
            let c0 = (payload[idx].wrapping_sub(32)) & 0x3f;
            let c1 = (payload[idx + 1].wrapping_sub(32)) & 0x3f;
            let c2 = (payload[idx + 2].wrapping_sub(32)) & 0x3f;
            let c3 = (payload[idx + 3].wrapping_sub(32)) & 0x3f;
            let b0 = (c0 << 2) | (c1 >> 4);
            let b1 = ((c1 & 0x0f) << 4) | (c2 >> 2);
            let b2 = ((c2 & 0x03) << 6) | c3;
            for b in [b0, b1, b2] {
                if produced < len {
                    out.push(b);
                    produced += 1;
                }
            }
            idx += 4;
        }
    }
    if !saw_body {
        // Some tools emit bare uuencoded payload; fall back to line-by-line decoding.
        for raw_line in text.lines() {
            let line = raw_line.trim_end_matches('\r');
            let bytes = line.as_bytes();
            if bytes.is_empty() || line == "end" {
                continue;
            }
            let len = ((bytes[0].wrapping_sub(32)) & 0x3f) as usize;
            if len == 0 {
                continue;
            }
            let payload = &bytes[1..];
            let mut produced = 0usize;
            let mut idx = 0usize;
            while idx + 3 < payload.len() && produced < len {
                let c0 = (payload[idx].wrapping_sub(32)) & 0x3f;
                let c1 = (payload[idx + 1].wrapping_sub(32)) & 0x3f;
                let c2 = (payload[idx + 2].wrapping_sub(32)) & 0x3f;
                let c3 = (payload[idx + 3].wrapping_sub(32)) & 0x3f;
                let b0 = (c0 << 2) | (c1 >> 4);
                let b1 = ((c1 & 0x0f) << 4) | (c2 >> 2);
                let b2 = ((c2 & 0x03) << 6) | c3;
                for b in [b0, b1, b2] {
                    if produced < len {
                        out.push(b);
                        produced += 1;
                    }
                }
                idx += 4;
            }
        }
    }
    Ok(out)
}

fn read_all(path: &Path) -> Result<Vec<u8>, String> {
    let mut file = File::open(path).map_err(|e| format!("Open {}: {}", path.display(), e))?;
    let mut data = Vec::new();
    file.read_to_end(&mut data)
        .map_err(|e| format!("Read {}: {}", path.display(), e))?;
    Ok(data)
}

fn write_all(path: &Path, data: &[u8]) -> Result<(), String> {
    if let Some(parent) = path.parent() {
        fs::create_dir_all(parent).map_err(|e| format!("Create {}: {}", parent.display(), e))?;
    }
    let mut file = File::create(path).map_err(|e| format!("Create {}: {}", path.display(), e))?;
    file.write_all(data)
        .map_err(|e| format!("Write {}: {}", path.display(), e))
}

/// Encode `src` into `dest` using the requested format. Returns the encoded byte length.
pub fn encode_file(src: &Path, dest: &Path, format: EncodeFormat) -> Result<u64, String> {
    let data = read_all(src)?;
    let file_name = src
        .file_name()
        .map(|s| s.to_string_lossy().into_owned())
        .unwrap_or_else(|| "data".to_string());
    let text = match format {
        EncodeFormat::Uuencode => uu_encode(&data, &file_name),
        EncodeFormat::Base64 => {
            let mut s = String::new();
            s.push_str("MIME-Version: 1.0\n");
            s.push_str("Content-Type: application/octet-stream\n");
            s.push_str("Content-Transfer-Encoding: base64\n");
            s.push_str(&format!(
                "Content-Disposition: attachment; filename=\"{}\"\n\n",
                file_name
            ));
            s.push_str(&base64_encode(&data));
            s
        }
    };
    write_all(dest, text.as_bytes())?;
    Ok(text.len() as u64)
}

/// Decode `src` from the requested format into `dest`. Returns the decoded byte length.
pub fn decode_file(src: &Path, dest: &Path, format: EncodeFormat) -> Result<u64, String> {
    let text = String::from_utf8_lossy(&read_all(src)?).into_owned();
    let data = match format {
        EncodeFormat::Uuencode => uu_decode(&text)?,
        EncodeFormat::Base64 => {
            let body = split_mime_body(&text);
            base64_decode(body)?
        }
    };
    write_all(dest, &data)?;
    Ok(data.len() as u64)
}

fn split_mime_body(text: &str) -> &str {
    if text
        .to_ascii_lowercase()
        .contains("content-transfer-encoding: base64")
    {
        if let Some(pos) = text.find("\r\n\r\n") {
            return &text[pos + 4..];
        }
        if let Some(pos) = text.find("\n\n") {
            return &text[pos + 2..];
        }
    }
    text
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn uu_roundtrip_binary() {
        let data: Vec<u8> = (0..=255u8).cycle().take(1000).collect();
        let encoded = uu_encode(&data, "blob.bin");
        assert!(encoded.starts_with("begin 644 blob.bin\n"));
        assert!(encoded.trim_end().ends_with("end"));
        let decoded = uu_decode(&encoded).unwrap();
        assert_eq!(decoded, data);
    }

    #[test]
    fn base64_roundtrip_binary() {
        let data: Vec<u8> = (0..=255u8).cycle().take(1000).collect();
        let encoded = base64_encode(&data);
        let decoded = base64_decode(&encoded).unwrap();
        assert_eq!(decoded, data);
    }

    #[test]
    fn file_encode_decode_roundtrip() {
        let base =
            std::env::temp_dir().join(format!("velocommand_encode_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(&base).unwrap();
        let src = base.join("source.bin");
        let data: Vec<u8> = (0..5000).map(|i| (i % 251) as u8).collect();
        fs::write(&src, &data).unwrap();

        for fmt in [EncodeFormat::Uuencode, EncodeFormat::Base64] {
            let enc = base.join(format!("source{}", fmt.suffix()));
            let dec = base.join("decoded.bin");
            encode_file(&src, &enc, fmt).unwrap();
            decode_file(&enc, &dec, fmt).unwrap();
            assert_eq!(fs::read(&dec).unwrap(), data);
            let _ = fs::remove_file(&dec);
        }

        let _ = fs::remove_dir_all(&base);
    }
}
