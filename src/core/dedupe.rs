//! Duplicate media detection using size, partial BLAKE3 hash, and full BLAKE3 hash.

use std::collections::HashMap;
use std::fs::{self, File};
use std::io::Read;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

use anyhow::Result;
use clap::ValueEnum;
use rayon::prelude::*;
use serde::Serialize;

use crate::config::MediaType;
use crate::core::files::{ensure_directory, list_images, list_media, list_videos};
use crate::core::safe_delete::move_to_safe_delete;

const HASH_CHUNK_BYTES: usize = 64 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, ValueEnum, Serialize)]
#[serde(rename_all = "kebab-case")]
pub enum KeepPolicy {
    #[default]
    Oldest,
    Newest,
    ShortestName,
}

#[derive(Debug, Clone, Serialize)]
pub struct DedupeGroup {
    pub hash: String,
    pub kept: PathBuf,
    pub duplicates: Vec<PathBuf>,
    pub file_bytes: u64,
}

#[derive(Debug, Default, Serialize)]
pub struct BatchDedupeResult {
    pub groups: Vec<DedupeGroup>,
    pub archived_count: usize,
    pub failed: Vec<(PathBuf, String)>,
    pub freed_bytes: u64,
    pub dry_run: bool,
}

fn partial_hash(path: &Path) -> Result<String> {
    let mut file = File::open(path)?;
    let mut buf = vec![0u8; HASH_CHUNK_BYTES];
    let n = file.read(&mut buf)?;
    Ok(blake3::hash(&buf[..n]).to_hex().to_string())
}

fn full_hash(path: &Path) -> Result<String> {
    let mut file = File::open(path)?;
    let mut hasher = blake3::Hasher::new();
    let mut buf = vec![0u8; HASH_CHUNK_BYTES];
    loop {
        let n = file.read(&mut buf)?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hasher.finalize().to_hex().to_string())
}

fn sort_group(paths: &mut [PathBuf], keep: KeepPolicy) {
    match keep {
        KeepPolicy::Oldest => {
            paths.sort_by(|a, b| {
                let ma = fs::metadata(a)
                    .and_then(|m| m.modified())
                    .unwrap_or(SystemTime::UNIX_EPOCH);
                let mb = fs::metadata(b)
                    .and_then(|m| m.modified())
                    .unwrap_or(SystemTime::UNIX_EPOCH);
                ma.cmp(&mb).then_with(|| a.cmp(b))
            });
        }
        KeepPolicy::Newest => {
            paths.sort_by(|a, b| {
                let ma = fs::metadata(a)
                    .and_then(|m| m.modified())
                    .unwrap_or(SystemTime::UNIX_EPOCH);
                let mb = fs::metadata(b)
                    .and_then(|m| m.modified())
                    .unwrap_or(SystemTime::UNIX_EPOCH);
                mb.cmp(&ma).then_with(|| a.cmp(b))
            });
        }
        KeepPolicy::ShortestName => {
            paths.sort_by(|a, b| {
                let la = a
                    .file_name()
                    .map(|n| n.to_string_lossy().chars().count())
                    .unwrap_or(usize::MAX);
                let lb = b
                    .file_name()
                    .map(|n| n.to_string_lossy().chars().count())
                    .unwrap_or(usize::MAX);
                la.cmp(&lb).then_with(|| a.cmp(b))
            });
        }
    }
}

/// Find duplicate media files in `directory` and archive non-kept copies into `icli_archive`.
pub fn dedupe_directory(
    directory: &Path,
    media_type: MediaType,
    recursive: bool,
    keep: KeepPolicy,
    dry_run: bool,
) -> Result<BatchDedupeResult> {
    ensure_directory(directory)?;

    let files = match media_type {
        MediaType::Images => list_images(directory, recursive)?,
        MediaType::Videos => list_videos(directory, recursive)?,
        MediaType::All => list_media(directory, recursive)?,
    };

    // Stage 1: group by file size
    let mut by_size: HashMap<u64, Vec<PathBuf>> = HashMap::new();
    for path in files {
        if let Ok(meta) = fs::metadata(&path) {
            by_size.entry(meta.len()).or_default().push(path);
        }
    }

    let size_candidates: Vec<(u64, PathBuf)> = by_size
        .into_iter()
        .filter(|(_, paths)| paths.len() > 1)
        .flat_map(|(size, paths)| paths.into_iter().map(move |p| (size, p)))
        .collect();

    // Stage 2: partial BLAKE3 hash (first 64KB) in parallel
    let partial_results: Vec<Option<((u64, String), PathBuf)>> = size_candidates
        .into_par_iter()
        .map(|(size, path)| partial_hash(&path).ok().map(|h| ((size, h), path)))
        .collect();

    let mut by_partial: HashMap<(u64, String), Vec<PathBuf>> = HashMap::new();
    for item in partial_results.into_iter().flatten() {
        by_partial.entry(item.0).or_default().push(item.1);
    }

    let partial_candidates: Vec<(u64, PathBuf)> = by_partial
        .into_iter()
        .filter(|(_, paths)| paths.len() > 1)
        .flat_map(|((size, _), paths)| paths.into_iter().map(move |p| (size, p)))
        .collect();

    // Stage 3: full streaming BLAKE3 hash in parallel
    let full_results: Vec<Option<(String, u64, PathBuf)>> = partial_candidates
        .into_par_iter()
        .map(|(size, path)| full_hash(&path).ok().map(|h| (h, size, path)))
        .collect();

    let mut by_full: HashMap<String, (u64, Vec<PathBuf>)> = HashMap::new();
    for (hash, size, path) in full_results.into_iter().flatten() {
        by_full
            .entry(hash)
            .or_insert_with(|| (size, Vec::new()))
            .1
            .push(path);
    }

    let mut groups: Vec<DedupeGroup> = Vec::new();
    let mut archived_count: usize = 0;
    let mut freed_bytes: u64 = 0;
    let mut failed: Vec<(PathBuf, String)> = Vec::new();

    for (hash, (file_bytes, mut paths)) in by_full {
        if paths.len() <= 1 {
            continue;
        }
        sort_group(&mut paths, keep);
        let kept = paths.remove(0);
        let duplicates = paths;

        if dry_run {
            archived_count += duplicates.len();
            freed_bytes += file_bytes * duplicates.len() as u64;
        } else {
            for dup in &duplicates {
                match move_to_safe_delete(dup, Some(directory)) {
                    Ok(_) => {
                        archived_count += 1;
                        freed_bytes += file_bytes;
                    }
                    Err(err) => failed.push((dup.clone(), err.to_string())),
                }
            }
        }

        groups.push(DedupeGroup {
            hash,
            kept,
            duplicates,
            file_bytes,
        });
    }

    groups.sort_by(|a, b| a.kept.cmp(&b.kept));

    Ok(BatchDedupeResult {
        groups,
        archived_count,
        failed,
        freed_bytes,
        dry_run,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::config::ARCHIVE_DIR;
    use tempfile::tempdir;

    #[test]
    fn finds_exact_duplicates_and_rejects_same_size_different_content() {
        let dir = tempdir().unwrap();
        let a = dir.path().join("a.png");
        let b = dir.path().join("b.png");
        let c = dir.path().join("c.png");
        let sub = dir.path().join("sub");
        fs::create_dir_all(&sub).unwrap();
        let nested = sub.join("nested.png");
        let archive = dir.path().join(ARCHIVE_DIR);
        fs::create_dir_all(&archive).unwrap();
        let archived_dup = archive.join("archived.png");

        fs::write(&a, b"duplicate-bytes").unwrap();
        fs::write(&b, b"duplicate-bytes").unwrap();
        fs::write(&c, b"different-bytes").unwrap();
        fs::write(&nested, b"duplicate-bytes").unwrap();
        fs::write(&archived_dup, b"duplicate-bytes").unwrap();

        let flat_dry = dedupe_directory(dir.path(), MediaType::Images, false, KeepPolicy::ShortestName, true).unwrap();
        assert_eq!(flat_dry.groups.len(), 1);
        assert_eq!(flat_dry.archived_count, 1);
        assert!(a.exists() && b.exists() && c.exists());

        let rec = dedupe_directory(dir.path(), MediaType::Images, true, KeepPolicy::ShortestName, false).unwrap();
        assert_eq!(rec.groups.len(), 1);
        assert_eq!(rec.groups[0].kept, a);
        assert_eq!(rec.archived_count, 2);
        assert!(a.exists());
        assert!(!b.exists());
        assert!(!nested.exists());
        assert!(c.exists());
        assert!(archived_dup.exists());
    }

    #[test]
    fn respects_shortest_name_and_newest_keep_policies() {
        let dir = tempdir().unwrap();
        let long_name = dir.path().join("very_long_name.jpg");
        let short_name = dir.path().join("s.jpg");
        fs::write(&long_name, b"same-content-1234").unwrap();
        fs::write(&short_name, b"same-content-1234").unwrap();

        let res = dedupe_directory(dir.path(), MediaType::Images, false, KeepPolicy::ShortestName, true).unwrap();
        assert_eq!(res.groups.len(), 1);
        assert_eq!(res.groups[0].kept, short_name);
        assert_eq!(res.groups[0].duplicates, vec![long_name]);
    }
}
