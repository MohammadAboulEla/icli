//! Restore archived originals from `icli_archive` (or legacy `safe_to_delete`).

use std::collections::HashSet;
use std::fs;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use anyhow::{bail, Result};
use serde::Serialize;
use walkdir::WalkDir;

use crate::config::{MediaType, ARCHIVE_DIR, LEGACY_ARCHIVE_DIR};
use crate::core::files::{ensure_directory, is_image_file, is_video_file};

static RESTORE_TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RestoreStatus {
    Restored,
    Skipped,
    Failed,
}

#[derive(Debug, Clone, Serialize)]
pub struct RestoreOp {
    pub source: PathBuf,
    pub target: PathBuf,
    pub swapped: Vec<PathBuf>,
    pub status: RestoreStatus,
    pub message: String,
}

impl RestoreOp {
    pub fn is_dry_run(&self) -> bool {
        self.message == "dry-run"
    }
}

#[derive(Debug, Default, Serialize)]
pub struct BatchRestoreResult {
    pub results: Vec<RestoreOp>,
}

impl BatchRestoreResult {
    pub fn restored_count(&self) -> usize {
        self.results
            .iter()
            .filter(|r| r.status == RestoreStatus::Restored)
            .count()
    }

    pub fn skipped_count(&self) -> usize {
        self.results
            .iter()
            .filter(|r| r.status == RestoreStatus::Skipped)
            .count()
    }

    pub fn failed_count(&self) -> usize {
        self.results
            .iter()
            .filter(|r| r.status == RestoreStatus::Failed)
            .count()
    }
}

#[derive(Debug, Clone, Copy)]
pub struct RestoreOptions {
    pub media_type: MediaType,
    pub swap: bool,
    pub dry_run: bool,
}

#[derive(Debug, Clone)]
struct ArchivedEntry {
    archive_dir: PathBuf,
    source: PathBuf,
    rel_path: PathBuf,
}

/// Find existing archive folders (`icli_archive` and/or legacy `safe_to_delete`) under `root`.
pub fn find_archive_dirs(root: &Path) -> Result<Vec<PathBuf>> {
    ensure_directory(root)?;
    let mut dirs = Vec::new();
    for name in [ARCHIVE_DIR, LEGACY_ARCHIVE_DIR] {
        let candidate = root.join(name);
        if candidate.is_dir() {
            dirs.push(candidate);
        }
    }
    if dirs.is_empty() {
        bail!(
            "No archive folder ('{ARCHIVE_DIR}' or '{LEGACY_ARCHIVE_DIR}') found in {}.",
            root.display()
        );
    }
    Ok(dirs)
}

fn matches_media_type(path: &Path, media_type: MediaType) -> bool {
    match media_type {
        MediaType::All => true,
        MediaType::Images => is_image_file(path),
        MediaType::Videos => is_video_file(path),
    }
}

fn list_archived_entries(root: &Path, media_type: MediaType) -> Result<(Vec<PathBuf>, Vec<ArchivedEntry>)> {
    let archive_dirs = find_archive_dirs(root)?;
    let mut entries = Vec::new();

    for archive_dir in &archive_dirs {
        for entry in WalkDir::new(archive_dir)
            .into_iter()
            .filter_map(|e| e.ok())
            .filter(|e| e.file_type().is_file())
        {
            let source = entry.into_path();
            if !matches_media_type(&source, media_type) {
                continue;
            }
            if let Ok(rel) = source.strip_prefix(archive_dir) {
                let rel_path = rel.to_path_buf();
                entries.push(ArchivedEntry {
                    archive_dir: archive_dir.clone(),
                    source,
                    rel_path,
                });
            }
        }
    }

    entries.sort_by(|a, b| {
        let ra = a.rel_path.to_string_lossy();
        let rb = b.rel_path.to_string_lossy();
        (ra.to_ascii_lowercase(), ra.as_ref()).cmp(&(rb.to_ascii_lowercase(), rb.as_ref()))
    });

    Ok((archive_dirs, entries))
}

fn unique_path_with_suffix(path: &Path, suffix: &str) -> PathBuf {
    if !path.exists() {
        return path.to_path_buf();
    }
    let parent = path.parent().unwrap_or_else(|| Path::new("."));
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("file");
    let ext = path.extension().and_then(|e| e.to_str());

    let first = match ext {
        Some(e) => parent.join(format!("{stem}{suffix}.{e}")),
        None => parent.join(format!("{stem}{suffix}")),
    };
    if !first.exists() {
        return first;
    }

    let mut index: usize = 1;
    loop {
        let next = match ext {
            Some(e) => parent.join(format!("{stem}{suffix}_{index}.{e}")),
            None => parent.join(format!("{stem}{suffix}_{index}")),
        };
        if !next.exists() {
            return next;
        }
        index += 1;
    }
}

fn unique_dest_in_dir(dest_dir: &Path, file_name: &str) -> PathBuf {
    let candidate = dest_dir.join(file_name);
    if !candidate.exists() {
        return candidate;
    }
    let p = Path::new(file_name);
    let stem = p.file_stem().and_then(|s| s.to_str()).unwrap_or(file_name);
    let ext = p.extension().and_then(|e| e.to_str());
    let mut index: usize = 1;
    loop {
        let next = match ext {
            Some(e) => dest_dir.join(format!("{stem}_{index}.{e}")),
            None => dest_dir.join(format!("{stem}_{index}")),
        };
        if !next.exists() {
            return next;
        }
        index += 1;
    }
}

fn find_swap_counterparts(entry: &ArchivedEntry, target: &Path) -> Vec<PathBuf> {
    // Use entry.source to determine video/image status even if target doesn't exist yet.
    let mut found = Vec::new();
    let mut seen = HashSet::new();

    let mut push_if_file = |p: PathBuf| {
        if p.is_file() {
            let key = p.to_string_lossy().to_ascii_lowercase();
            if seen.insert(key) {
                found.push(p);
            }
        }
    };

    if target.is_file() {
        push_if_file(target.to_path_buf());
    }

    let parent = target.parent().unwrap_or_else(|| Path::new("."));
    let stem = entry
        .source
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or_default();
    if stem.is_empty() {
        return found;
    }

    if is_video_file(&entry.source) {
        for suffix in ["_compressed", "_muted", "_compressed_muted"] {
            push_if_file(parent.join(format!("{stem}{suffix}.mp4")));
        }
    } else if is_image_file(&entry.source) {
        for ext in ["webp", "jpg", "jpeg", "png"] {
            let candidate = parent.join(format!("{stem}.{ext}"));
            if candidate != target {
                push_if_file(candidate);
            }
        }
    }

    found
}

fn make_stage_path(target: &Path) -> PathBuf {
    let parent = target.parent().unwrap_or_else(|| Path::new("."));
    let name = target
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("file");
    let seq = RESTORE_TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    parent.join(format!(".{name}.icli_restore_{pid}_{seq}"))
}

fn restore_entry(root: &Path, entry: &ArchivedEntry, opts: RestoreOptions) -> RestoreOp {
    let exact_target = root.join(&entry.rel_path);

    if opts.swap {
        let counterparts = find_swap_counterparts(entry, &exact_target);
        if opts.dry_run {
            return RestoreOp {
                source: entry.source.clone(),
                target: exact_target,
                swapped: counterparts,
                status: RestoreStatus::Restored,
                message: "dry-run".to_string(),
            };
        }

        if let Some(parent) = exact_target.parent() {
            if let Err(err) = fs::create_dir_all(parent) {
                let message = format!("Failed to create '{}': {err}", parent.display());
                return RestoreOp {
                    source: entry.source.clone(),
                    target: exact_target,
                    swapped: Vec::new(),
                    status: RestoreStatus::Failed,
                    message,
                };
            }
        }

        let stage_path = make_stage_path(&exact_target);
        if let Err(err) = fs::rename(&entry.source, &stage_path) {
            return RestoreOp {
                source: entry.source.clone(),
                target: exact_target,
                swapped: Vec::new(),
                status: RestoreStatus::Failed,
                message: format!("Failed to stage archived file: {err}"),
            };
        }

        let rel_parent = entry.rel_path.parent().unwrap_or_else(|| Path::new(""));
        let archive_dest_dir = if rel_parent.as_os_str().is_empty() {
            entry.archive_dir.clone()
        } else {
            entry.archive_dir.join(rel_parent)
        };

        let mut moved_back: Vec<(PathBuf, PathBuf)> = Vec::new();
        for cp in &counterparts {
            if let Err(err) = fs::create_dir_all(&archive_dest_dir) {
                // Roll back staged file and any counterparts already moved.
                for (orig, archived) in moved_back.into_iter().rev() {
                    let _ = fs::rename(archived, orig);
                }
                let _ = fs::rename(&stage_path, &entry.source);
                return RestoreOp {
                    source: entry.source.clone(),
                    target: exact_target,
                    swapped: Vec::new(),
                    status: RestoreStatus::Failed,
                    message: format!("Failed to create archive folder: {err}"),
                };
            }
            let file_name = cp
                .file_name()
                .map(|n| n.to_string_lossy().into_owned())
                .unwrap_or_else(|| "file".to_string());
            let dest = unique_dest_in_dir(&archive_dest_dir, &file_name);
            if let Err(err) = fs::rename(cp, &dest) {
                for (orig, archived) in moved_back.into_iter().rev() {
                    let _ = fs::rename(archived, orig);
                }
                let _ = fs::rename(&stage_path, &entry.source);
                return RestoreOp {
                    source: entry.source.clone(),
                    target: exact_target,
                    swapped: Vec::new(),
                    status: RestoreStatus::Failed,
                    message: format!("Failed to archive '{}': {err}", cp.display()),
                };
            }
            moved_back.push((cp.clone(), dest));
        }

        if let Err(err) = fs::rename(&stage_path, &exact_target) {
            for (orig, archived) in moved_back.into_iter().rev() {
                let _ = fs::rename(archived, orig);
            }
            let _ = fs::rename(&stage_path, &entry.source);
            return RestoreOp {
                source: entry.source.clone(),
                target: exact_target,
                swapped: Vec::new(),
                status: RestoreStatus::Failed,
                message: format!("Failed to restore target: {err}"),
            };
        }

        return RestoreOp {
            source: entry.source.clone(),
            target: exact_target,
            swapped: counterparts,
            status: RestoreStatus::Restored,
            message: String::new(),
        };
    }

    let final_target = unique_path_with_suffix(&exact_target, "_original");
    if opts.dry_run {
        return RestoreOp {
            source: entry.source.clone(),
            target: final_target,
            swapped: Vec::new(),
            status: RestoreStatus::Restored,
            message: "dry-run".to_string(),
        };
    }

    if let Some(parent) = final_target.parent() {
        if let Err(err) = fs::create_dir_all(parent) {
            let message = format!("Failed to create '{}': {err}", parent.display());
            return RestoreOp {
                source: entry.source.clone(),
                target: final_target,
                swapped: Vec::new(),
                status: RestoreStatus::Failed,
                message,
            };
        }
    }

    match fs::rename(&entry.source, &final_target) {
        Ok(()) => RestoreOp {
            source: entry.source.clone(),
            target: final_target,
            swapped: Vec::new(),
            status: RestoreStatus::Restored,
            message: String::new(),
        },
        Err(err) => RestoreOp {
            source: entry.source.clone(),
            target: final_target,
            swapped: Vec::new(),
            status: RestoreStatus::Failed,
            message: format!("Failed to restore file: {err}"),
        },
    }
}

fn prune_empty_dirs(archive_dir: &Path) {
    if !archive_dir.is_dir() {
        return;
    }
    let mut dirs: Vec<PathBuf> = WalkDir::new(archive_dir)
        .into_iter()
        .filter_map(|e| e.ok())
        .filter(|e| e.file_type().is_dir())
        .map(|e| e.into_path())
        .collect();
    // Remove deepest subdirectories first, then archive_dir itself if empty.
    dirs.sort_by_key(|p| std::cmp::Reverse(p.components().count()));
    for dir in dirs {
        let _ = fs::remove_dir(&dir);
    }
}

/// Restore all matching archived files from `icli_archive` (and legacy `safe_to_delete`).
pub fn restore_all(root: &Path, opts: RestoreOptions) -> Result<BatchRestoreResult> {
    let (archive_dirs, entries) = list_archived_entries(root, opts.media_type)?;
    if entries.is_empty() {
        bail!("No matching archived files found in {}.", root.display());
    }

    let results: Vec<RestoreOp> = entries
        .iter()
        .map(|entry| restore_entry(root, entry, opts))
        .collect();

    if !opts.dry_run {
        for dir in &archive_dirs {
            prune_empty_dirs(dir);
        }
    }

    Ok(BatchRestoreResult { results })
}

/// Restore a single archived file matching `name` (relative path, filename, or stem).
pub fn restore_single(root: &Path, name: &str, opts: RestoreOptions) -> Result<RestoreOp> {
    let (archive_dirs, entries) = list_archived_entries(root, opts.media_type)?;
    let normalized = name.replace('\\', "/");
    let normalized_lower = normalized.to_ascii_lowercase();

    let matches: Vec<&ArchivedEntry> = {
        let by_rel: Vec<&ArchivedEntry> = entries
            .iter()
            .filter(|e| e.rel_path.to_string_lossy().replace('\\', "/") == normalized)
            .collect();
        if !by_rel.is_empty() {
            by_rel
        } else {
            let by_name: Vec<&ArchivedEntry> = entries
                .iter()
                .filter(|e| {
                    e.source
                        .file_name()
                        .and_then(|n| n.to_str())
                        .is_some_and(|n| n == name)
                })
                .collect();
            if !by_name.is_empty() {
                by_name
            } else {
                let by_stem: Vec<&ArchivedEntry> = entries
                    .iter()
                    .filter(|e| {
                        e.source
                            .file_stem()
                            .and_then(|s| s.to_str())
                            .is_some_and(|s| s == name)
                    })
                    .collect();
                if !by_stem.is_empty() {
                    by_stem
                } else {
                    entries
                        .iter()
                        .filter(|e| {
                            e.source
                                .file_stem()
                                .and_then(|s| s.to_str())
                                .is_some_and(|s| s.to_ascii_lowercase() == normalized_lower)
                                || e.source
                                    .file_name()
                                    .and_then(|n| n.to_str())
                                    .is_some_and(|n| n.to_ascii_lowercase() == normalized_lower)
                        })
                        .collect()
                }
            }
        }
    };

    if matches.is_empty() {
        bail!("Could not find archived file '{name}' in {}.", root.display());
    }
    if matches.len() > 1 {
        let options = matches
            .iter()
            .map(|e| e.rel_path.display().to_string())
            .collect::<Vec<_>>()
            .join(", ");
        bail!("Multiple archived files match '{name}': {options}. Specify a more exact path.");
    }

    let op = restore_entry(root, matches[0], opts);
    if !opts.dry_run {
        for dir in &archive_dirs {
            prune_empty_dirs(dir);
        }
    }

    Ok(op)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn restores_archived_files_preserving_subdirs_and_removes_empty_archive() {
        let dir = tempdir().unwrap();
        let sub = dir.path().join(ARCHIVE_DIR).join("sub");
        fs::create_dir_all(&sub).unwrap();
        fs::write(sub.join("clip.mp4"), b"orig").unwrap();

        let batch = restore_all(
            dir.path(),
            RestoreOptions {
                media_type: MediaType::All,
                swap: false,
                dry_run: false,
            },
        )
        .unwrap();

        assert_eq!(batch.restored_count(), 1);
        assert_eq!(
            fs::read(dir.path().join("sub").join("clip.mp4")).unwrap(),
            b"orig"
        );
        assert!(!dir.path().join(ARCHIVE_DIR).exists());
    }

    #[test]
    fn restores_with_original_suffix_on_name_collision() {
        let dir = tempdir().unwrap();
        let archive = dir.path().join(ARCHIVE_DIR);
        fs::create_dir(&archive).unwrap();
        fs::write(dir.path().join("clip.mp4"), b"compressed").unwrap();
        fs::write(archive.join("clip.mp4"), b"original").unwrap();

        let batch = restore_all(
            dir.path(),
            RestoreOptions {
                media_type: MediaType::Videos,
                swap: false,
                dry_run: false,
            },
        )
        .unwrap();

        assert_eq!(batch.restored_count(), 1);
        assert_eq!(fs::read(dir.path().join("clip.mp4")).unwrap(), b"compressed");
        assert_eq!(
            fs::read(dir.path().join("clip_original.mp4")).unwrap(),
            b"original"
        );
    }

    #[test]
    fn filters_restore_by_media_type() {
        let dir = tempdir().unwrap();
        let archive = dir.path().join(ARCHIVE_DIR);
        fs::create_dir(&archive).unwrap();
        fs::write(archive.join("photo.png"), b"img").unwrap();
        fs::write(archive.join("clip.mp4"), b"vid").unwrap();

        let batch = restore_all(
            dir.path(),
            RestoreOptions {
                media_type: MediaType::Videos,
                swap: false,
                dry_run: false,
            },
        )
        .unwrap();

        assert_eq!(batch.restored_count(), 1);
        assert!(dir.path().join("clip.mp4").exists());
        assert!(archive.join("photo.png").exists());
    }

    #[test]
    fn swap_restores_original_and_archives_converted_counterpart() {
        let dir = tempdir().unwrap();
        let archive = dir.path().join(ARCHIVE_DIR);
        fs::create_dir(&archive).unwrap();

        // Video with same-name stripped counterpart
        fs::write(dir.path().join("clip.mp4"), b"comp_same").unwrap();
        fs::write(archive.join("clip.mp4"), b"orig_same").unwrap();

        // Video with _compressed suffix
        fs::write(dir.path().join("demo_compressed.mp4"), b"comp_suf").unwrap();
        fs::write(archive.join("demo.mkv"), b"orig_suf").unwrap();

        // Image with .webp counterpart
        fs::write(dir.path().join("photo.webp"), b"webp_img").unwrap();
        fs::write(archive.join("photo.png"), b"orig_img").unwrap();

        let batch = restore_all(
            dir.path(),
            RestoreOptions {
                media_type: MediaType::All,
                swap: true,
                dry_run: false,
            },
        )
        .unwrap();

        assert_eq!(batch.restored_count(), 3);
        assert_eq!(fs::read(dir.path().join("clip.mp4")).unwrap(), b"orig_same");
        assert_eq!(fs::read(archive.join("clip.mp4")).unwrap(), b"comp_same");

        assert_eq!(fs::read(dir.path().join("demo.mkv")).unwrap(), b"orig_suf");
        assert!(!dir.path().join("demo_compressed.mp4").exists());
        assert_eq!(
            fs::read(archive.join("demo_compressed.mp4")).unwrap(),
            b"comp_suf"
        );

        assert_eq!(fs::read(dir.path().join("photo.png")).unwrap(), b"orig_img");
        assert!(!dir.path().join("photo.webp").exists());
        assert_eq!(fs::read(archive.join("photo.webp")).unwrap(), b"webp_img");
    }

    #[test]
    fn restores_from_legacy_safe_to_delete_folder() {
        let dir = tempdir().unwrap();
        let legacy = dir.path().join(LEGACY_ARCHIVE_DIR);
        fs::create_dir(&legacy).unwrap();
        fs::write(legacy.join("old.mp4"), b"legacy_orig").unwrap();

        let op = restore_single(
            dir.path(),
            "old",
            RestoreOptions {
                media_type: MediaType::Videos,
                swap: false,
                dry_run: false,
            },
        )
        .unwrap();

        assert_eq!(op.status, RestoreStatus::Restored);
        assert_eq!(fs::read(dir.path().join("old.mp4")).unwrap(), b"legacy_orig");
        assert!(!legacy.exists());
    }

    #[test]
    fn dry_run_makes_no_filesystem_changes() {
        let dir = tempdir().unwrap();
        let archive = dir.path().join(ARCHIVE_DIR);
        fs::create_dir(&archive).unwrap();
        fs::write(dir.path().join("clip.mp4"), b"comp").unwrap();
        fs::write(archive.join("clip.mp4"), b"orig").unwrap();

        let batch = restore_all(
            dir.path(),
            RestoreOptions {
                media_type: MediaType::All,
                swap: true,
                dry_run: true,
            },
        )
        .unwrap();

        assert_eq!(batch.restored_count(), 1);
        assert!(batch.results[0].is_dry_run());
        assert_eq!(fs::read(dir.path().join("clip.mp4")).unwrap(), b"comp");
        assert_eq!(fs::read(archive.join("clip.mp4")).unwrap(), b"orig");
    }
}
