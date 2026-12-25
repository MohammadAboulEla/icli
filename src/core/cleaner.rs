//! Safe cleanup for original images that already have a converted counterpart.

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{bail, Result};
use serde::Serialize;
use walkdir::WalkDir;

use crate::config::{resolve_spec, LEGACY_RENAME_LOG_FILENAME, RENAME_LOG_FILENAME};
use crate::core::files::{ensure_directory, list_images, list_videos};
use crate::core::safe_delete::{is_safe_delete_dir_name, move_many_to_safe_delete};

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum CleanStatus {
    Cleaned,
    Skipped,
}

#[derive(Debug, Clone, Serialize)]
pub struct FileCleanResult {
    pub source: PathBuf,
    pub matched_target: Option<PathBuf>,
    pub status: CleanStatus,
    pub message: String,
    pub bytes: u64,
}

impl FileCleanResult {
    pub fn is_dry_run(&self) -> bool {
        self.message == "dry-run"
    }
}

#[derive(Debug, Default, Serialize)]
pub struct BatchCleanResult {
    pub results: Vec<FileCleanResult>,
}

impl BatchCleanResult {
    pub fn cleaned_count(&self) -> usize {
        self.results
            .iter()
            .filter(|r| r.status == CleanStatus::Cleaned)
            .count()
    }

    pub fn skipped_count(&self) -> usize {
        self.results
            .iter()
            .filter(|r| r.status == CleanStatus::Skipped)
            .count()
    }

    pub fn total_freed_bytes(&self) -> u64 {
        self.results
            .iter()
            .filter(|r| r.status == CleanStatus::Cleaned && !r.is_dry_run())
            .map(|r| r.bytes)
            .sum()
    }
}

/// Find original images that already have a non-empty converted sibling in `target_format`
/// and move them into a `safe_to_delete` folder (unless `dry_run` is true).
pub fn clean_converted_originals(
    directory: &Path,
    target_format: &str,
    recursive: bool,
    dry_run: bool,
) -> Result<BatchCleanResult> {
    let spec = resolve_spec(target_format)?;
    let images = list_images(directory, recursive)?;

    let mut results = Vec::new();
    let mut to_trash = Vec::new();

    for source in images {
        let ext = source
            .extension()
            .and_then(|e| e.to_str())
            .map(|e| e.to_ascii_lowercase())
            .unwrap_or_default();

        if spec.skip_extensions.iter().any(|&s| s == ext) {
            continue;
        }

        let parent = source.parent().unwrap_or_else(|| Path::new("."));
        let stem = source
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or_default();
        if stem.is_empty() {
            continue;
        }

        let target = parent.join(format!("{stem}.{}", spec.extension));
        if !target.is_file() {
            continue;
        }

        let target_len = fs::metadata(&target).map(|m| m.len()).unwrap_or(0);
        if target_len == 0 {
            results.push(FileCleanResult {
                source,
                matched_target: Some(target),
                status: CleanStatus::Skipped,
                message: "Target file is empty".to_string(),
                bytes: 0,
            });
            continue;
        }

        let bytes = fs::metadata(&source).map(|m| m.len()).unwrap_or(0);
        if !dry_run {
            to_trash.push(source.clone());
        }

        results.push(FileCleanResult {
            source,
            matched_target: Some(target),
            status: CleanStatus::Cleaned,
            message: if dry_run {
                "dry-run".to_string()
            } else {
                String::new()
            },
            bytes,
        });
    }

    if !dry_run && !to_trash.is_empty() {
        move_many_to_safe_delete(&to_trash, Some(directory))?;
    }

    Ok(BatchCleanResult { results })
}

/// Find original videos that already have a non-empty `<stem><suffix>.mp4` sibling
/// and move them into a `safe_to_delete` folder (unless `dry_run` is true).
pub fn clean_compressed_videos(
    directory: &Path,
    suffix: &str,
    recursive: bool,
    dry_run: bool,
) -> Result<BatchCleanResult> {
    if suffix.is_empty() {
        bail!("Suffix cannot be empty when cleaning videos.");
    }

    let suffix_lower = suffix.to_ascii_lowercase();
    let videos = list_videos(directory, recursive)?;

    let mut results = Vec::new();
    let mut to_trash = Vec::new();

    for source in videos {
        let stem = source
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or_default();
        if stem.is_empty() || stem.to_ascii_lowercase().ends_with(&suffix_lower) {
            continue;
        }

        let parent = source.parent().unwrap_or_else(|| Path::new("."));
        let target = parent.join(format!("{stem}{suffix}.mp4"));
        if !target.is_file() {
            continue;
        }

        let target_len = fs::metadata(&target).map(|m| m.len()).unwrap_or(0);
        if target_len == 0 {
            results.push(FileCleanResult {
                source,
                matched_target: Some(target),
                status: CleanStatus::Skipped,
                message: "Target file is empty".to_string(),
                bytes: 0,
            });
            continue;
        }

        let bytes = fs::metadata(&source).map(|m| m.len()).unwrap_or(0);
        if !dry_run {
            to_trash.push(source.clone());
        }

        results.push(FileCleanResult {
            source,
            matched_target: Some(target),
            status: CleanStatus::Cleaned,
            message: if dry_run {
                "dry-run".to_string()
            } else {
                String::new()
            },
            bytes,
        });
    }

    if !dry_run && !to_trash.is_empty() {
        move_many_to_safe_delete(&to_trash, Some(directory))?;
    }

    Ok(BatchCleanResult { results })
}

/// Find `.icli_rename_log.json` (and legacy `rename_log.json`) files and move them
/// into a `safe_to_delete` folder (unless `dry_run` is true).
pub fn clean_rename_logs(
    directory: &Path,
    recursive: bool,
    dry_run: bool,
) -> Result<BatchCleanResult> {
    ensure_directory(directory)?;

    let walker = if recursive {
        WalkDir::new(directory)
    } else {
        WalkDir::new(directory).max_depth(1)
    };

    let mut logs: Vec<PathBuf> = walker
        .into_iter()
        .filter_entry(|entry| {
            if entry.depth() > 0 && entry.file_type().is_dir() {
                if let Some(name) = entry.file_name().to_str() {
                    return !is_safe_delete_dir_name(name);
                }
            }
            true
        })
        .filter_map(|entry| entry.ok())
        .filter(|entry| entry.file_type().is_file())
        .map(|entry| entry.into_path())
        .filter(|path| {
            path.file_name()
                .and_then(|n| n.to_str())
                .map(|n| n.to_ascii_lowercase())
                .is_some_and(|lower| {
                    lower == RENAME_LOG_FILENAME || lower == LEGACY_RENAME_LOG_FILENAME
                })
        })
        .collect();

    logs.sort_by(|a, b| {
        let rel_a = a.strip_prefix(directory).unwrap_or(a).to_string_lossy();
        let rel_b = b.strip_prefix(directory).unwrap_or(b).to_string_lossy();
        (rel_a.to_ascii_lowercase(), rel_a.as_ref())
            .cmp(&(rel_b.to_ascii_lowercase(), rel_b.as_ref()))
    });

    let mut results = Vec::new();
    let mut to_trash = Vec::new();

    for path in logs {
        let bytes = fs::metadata(&path).map(|m| m.len()).unwrap_or(0);
        if !dry_run {
            to_trash.push(path.clone());
        }
        results.push(FileCleanResult {
            source: path,
            matched_target: None,
            status: CleanStatus::Cleaned,
            message: if dry_run {
                "dry-run".to_string()
            } else {
                String::new()
            },
            bytes,
        });
    }

    if !dry_run && !to_trash.is_empty() {
        move_many_to_safe_delete(&to_trash, Some(directory))?;
    }

    Ok(BatchCleanResult { results })
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn dry_run_lists_duplicates_and_skips_empty_target() {
        let dir = tempdir().unwrap();
        let photo_png = dir.path().join("photo.png");
        let photo_webp = dir.path().join("photo.webp");
        let other_png = dir.path().join("other.png");
        let empty_png = dir.path().join("empty.png");
        let empty_webp = dir.path().join("empty.webp");

        fs::write(&photo_png, b"123456").unwrap();
        fs::write(&photo_webp, b"webp-bytes").unwrap();
        fs::write(&other_png, b"keep-me").unwrap();
        fs::write(&empty_png, b"keep-me-too").unwrap();
        fs::write(&empty_webp, b"").unwrap();

        let batch = clean_converted_originals(dir.path(), "webp", false, true).unwrap();
        assert_eq!(batch.cleaned_count(), 1);
        assert_eq!(batch.skipped_count(), 1);
        assert!(photo_png.exists());
        assert!(other_png.exists());
        assert!(empty_png.exists());

        let cleaned = batch
            .results
            .iter()
            .find(|r| r.status == CleanStatus::Cleaned)
            .unwrap();
        assert_eq!(cleaned.source, photo_png);
        assert_eq!(cleaned.bytes, 6);
        assert!(cleaned.is_dry_run());
    }

    #[test]
    fn recursive_scan_finds_nested_converted_originals() {
        let dir = tempdir().unwrap();
        let sub = dir.path().join("family").join("other");
        fs::create_dir_all(&sub).unwrap();
        fs::write(dir.path().join("top.jpg"), b"top").unwrap();
        fs::write(dir.path().join("top.webp"), b"ok").unwrap();
        fs::write(sub.join("nested.png"), b"nested").unwrap();
        fs::write(sub.join("nested.webp"), b"ok").unwrap();

        let flat = clean_converted_originals(dir.path(), "webp", false, true).unwrap();
        assert_eq!(flat.cleaned_count(), 1);

        let rec = clean_converted_originals(dir.path(), "webp", true, true).unwrap();
        assert_eq!(rec.cleaned_count(), 2);
    }

    #[test]
    fn clean_rename_logs_finds_flat_and_recursive_logs() {
        let dir = tempdir().unwrap();
        let sub = dir.path().join("nested");
        fs::create_dir(&sub).unwrap();
        let top_log = dir.path().join(RENAME_LOG_FILENAME);
        let sub_legacy = sub.join(LEGACY_RENAME_LOG_FILENAME);
        let keep_file = dir.path().join("notes.json");

        fs::write(&top_log, b"[]").unwrap();
        fs::write(&sub_legacy, b"{}").unwrap();
        fs::write(&keep_file, b"{}").unwrap();

        let flat = clean_rename_logs(dir.path(), false, true).unwrap();
        assert_eq!(flat.cleaned_count(), 1);
        assert_eq!(flat.results[0].source, top_log);

        let rec = clean_rename_logs(dir.path(), true, true).unwrap();
        assert_eq!(rec.cleaned_count(), 2);
        assert!(top_log.exists());
        assert!(sub_legacy.exists());
        assert!(keep_file.exists());
    }

    #[test]
    fn clean_compressed_videos_moves_originals_and_skips_empty_targets() {
        let dir = tempdir().unwrap();
        let orig = dir.path().join("clip.mkv");
        let comp = dir.path().join("clip_compressed.mp4");
        let empty_orig = dir.path().join("empty.mp4");
        let empty_comp = dir.path().join("empty_compressed.mp4");
        let muted_orig = dir.path().join("talk.mp4");
        let muted = dir.path().join("talk_muted.mp4");

        fs::write(&orig, b"original video").unwrap();
        fs::write(&comp, b"compressed video").unwrap();
        fs::write(&empty_orig, b"original empty").unwrap();
        fs::write(&empty_comp, b"").unwrap();
        fs::write(&muted_orig, b"original talk").unwrap();
        fs::write(&muted, b"muted talk").unwrap();

        let dry = clean_compressed_videos(dir.path(), "_compressed", false, true).unwrap();
        assert_eq!(dry.cleaned_count(), 1);
        assert_eq!(dry.skipped_count(), 1);
        assert!(orig.exists());

        let actual = clean_compressed_videos(dir.path(), "_compressed", false, false).unwrap();
        assert_eq!(actual.cleaned_count(), 1);
        assert_eq!(actual.skipped_count(), 1);
        assert!(!orig.exists());
        assert!(comp.exists());
        assert!(empty_orig.exists());
        assert!(dir.path().join("icli_archive").join("clip.mkv").exists());

        let muted_clean = clean_compressed_videos(dir.path(), "_muted", false, false).unwrap();
        assert_eq!(muted_clean.cleaned_count(), 1);
        assert!(!muted_orig.exists());
        assert!(muted.exists());
        assert!(dir.path().join("icli_archive").join("talk.mp4").exists());
    }
}
