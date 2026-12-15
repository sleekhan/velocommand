use crate::core::cancel::Cancellation;
use crate::core::search::matches_tc_pattern;
use sha2::{Digest, Sha256};
use std::collections::HashMap;
use std::fs::File;
use std::io::Read;
use std::path::{Path, PathBuf};
use walkdir::WalkDir;

/// Parameters for Total Commander's "Search for duplicate files" function.
#[derive(Debug, Clone)]
pub struct DuplicateQuery {
    pub root_dir: PathBuf,
    pub recursive: bool,
    pub include_hidden: bool,
    /// Only consider files matching this TC wildcard mask (empty or `*` matches everything).
    pub name_pattern: String,
    pub min_size: u64,
    pub max_size: Option<u64>,
    /// Safety cap to avoid scanning an entire disk by accident.
    pub max_files: usize,
}

impl Default for DuplicateQuery {
    fn default() -> Self {
        Self {
            root_dir: dirs::home_dir().unwrap_or_else(|| PathBuf::from("/")),
            recursive: true,
            include_hidden: false,
            name_pattern: "*".to_string(),
            min_size: 1,
            max_size: None,
            max_files: 400_000,
        }
    }
}

/// A set of files which are byte-for-byte identical.
#[derive(Debug, Clone)]
pub struct DuplicateGroup {
    pub size: u64,
    pub sha256: String,
    pub files: Vec<PathBuf>,
}

/// Compute the SHA-256 of a file using a streaming 128 KiB buffer.
pub fn hash_file(path: &Path) -> Result<String, String> {
    hash_file_cancellable(path, &Cancellation::default())
}

fn hash_file_cancellable(path: &Path, cancel: &Cancellation) -> Result<String, String> {
    let mut file = File::open(path).map_err(|e| format!("Open {}: {}", path.display(), e))?;
    let mut hasher = Sha256::new();
    let mut buf = vec![0u8; 128 * 1024];
    loop {
        cancel.check().map_err(|e| e.to_string())?;
        let n = file
            .read(&mut buf)
            .map_err(|e| format!("Read {}: {}", path.display(), e))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex::encode(hasher.finalize()))
}

/// Find duplicate files: first bucket by size (cheap), then confirm by SHA-256.
pub fn find_duplicates(query: &DuplicateQuery) -> Result<Vec<DuplicateGroup>, String> {
    find_duplicates_cancellable(query, &Cancellation::default())
}

pub(crate) fn find_duplicates_cancellable(
    query: &DuplicateQuery,
    cancel: &Cancellation,
) -> Result<Vec<DuplicateGroup>, String> {
    cancel.check().map_err(|e| e.to_string())?;
    if !query.root_dir.is_dir() {
        return Err(format!("Directory not found: {}", query.root_dir.display()));
    }

    let max_depth = if query.recursive { usize::MAX } else { 1 };
    let pattern = if query.name_pattern.trim().is_empty() {
        "*".to_string()
    } else {
        query.name_pattern.clone()
    };

    let mut by_size: HashMap<u64, Vec<PathBuf>> = HashMap::new();
    let mut considered = 0usize;
    let walker = WalkDir::new(&query.root_dir)
        .min_depth(1)
        .max_depth(max_depth)
        .follow_links(false)
        .into_iter()
        .filter_entry(|e| {
            query.include_hidden || !e.file_name().to_string_lossy().starts_with('.')
        });

    for entry in walker.flatten() {
        cancel.check().map_err(|e| e.to_string())?;
        if considered >= query.max_files {
            break;
        }
        if !entry.file_type().is_file() {
            continue;
        }
        let path = entry.path();
        let name = entry.file_name().to_string_lossy();
        if !matches_tc_pattern(&name, &pattern) {
            continue;
        }
        let Ok(meta) = entry.metadata() else {
            continue;
        };
        let size = meta.len();
        if size < query.min_size {
            continue;
        }
        if let Some(max) = query.max_size {
            if size > max {
                continue;
            }
        }
        by_size.entry(size).or_default().push(path.to_path_buf());
        considered += 1;
    }

    let mut groups = Vec::new();
    for (size, paths) in by_size {
        if paths.len() < 2 {
            continue;
        }
        let mut by_hash: HashMap<String, Vec<PathBuf>> = HashMap::new();
        for path in paths {
            cancel.check().map_err(|e| e.to_string())?;
            if let Ok(hash) = hash_file_cancellable(&path, cancel) {
                by_hash.entry(hash).or_default().push(path);
            }
        }
        for (sha256, mut files) in by_hash {
            if files.len() > 1 {
                files.sort();
                groups.push(DuplicateGroup {
                    size,
                    sha256,
                    files,
                });
            }
        }
    }

    groups.sort_by(|a, b| {
        b.size
            .cmp(&a.size)
            .then_with(|| b.files.len().cmp(&a.files.len()))
            .then_with(|| a.files[0].cmp(&b.files[0]))
    });
    cancel.check().map_err(|e| e.to_string())?;
    Ok(groups)
}

/// Number of redundant bytes across all duplicate groups (i.e. bytes which could be freed).
pub fn redundant_bytes(groups: &[DuplicateGroup]) -> u64 {
    groups
        .iter()
        .map(|g| {
            g.size
                .saturating_mul((g.files.len().saturating_sub(1)) as u64)
        })
        .fold(0u64, |acc, v| acc.saturating_add(v))
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    #[test]
    fn finds_identical_files_by_size_and_hash() {
        let base =
            std::env::temp_dir().join(format!("velocommand_dup_test_{}", std::process::id()));
        let _ = fs::remove_dir_all(&base);
        fs::create_dir_all(base.join("a")).unwrap();
        fs::create_dir_all(base.join("b")).unwrap();
        fs::write(base.join("a/one.txt"), b"same content").unwrap();
        fs::write(base.join("b/two.txt"), b"same content").unwrap();
        fs::write(base.join("unique.txt"), b"other content!!").unwrap();

        let mut query = DuplicateQuery::default();
        query.root_dir = base.clone();
        query.min_size = 1;
        let groups = find_duplicates(&query).unwrap();
        assert_eq!(groups.len(), 1);
        assert_eq!(groups[0].files.len(), 2);
        assert_eq!(redundant_bytes(&groups), 12);

        let _ = fs::remove_dir_all(&base);
    }
}
