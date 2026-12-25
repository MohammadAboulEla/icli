//! Collision-safe image renaming (sequential & random) with multi-step undo history.

use std::collections::{BTreeMap, HashSet};
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use rand::rngs::OsRng;
use rand::seq::SliceRandom;
use rand::Rng;
use serde::Serialize;
use serde_json::Value;
use walkdir::WalkDir;

use crate::config::{MediaType, LEGACY_RENAME_LOG_FILENAME, RENAME_LOG_FILENAME};
use crate::core::cancel::TempFileGuard;
use crate::core::files::{ensure_directory, list_images, list_media, list_videos};
use crate::core::safe_delete::is_safe_delete_dir_name;

pub const DEFAULT_RANDOM_LENGTH: usize = 8;

const UPPER: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZ";
const LOWER: &[u8] = b"abcdefghijklmnopqrstuvwxyz";
const DIGITS: &[u8] = b"0123456789";
const ALPHABET: &[u8] = b"ABCDEFGHIJKLMNOPQRSTUVWXYZabcdefghijklmnopqrstuvwxyz0123456789";

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum RenameStatus {
    Renamed,
    Skipped,
    Failed,
}

#[derive(Debug, Clone, Serialize)]
pub struct RenameOp {
    pub source: PathBuf,
    pub target: PathBuf,
    pub status: RenameStatus,
    pub message: String,
}

#[derive(Debug, Default, Serialize)]
pub struct RenameBatchResult {
    pub operations: Vec<RenameOp>,
    pub log_paths: Vec<PathBuf>,
}

impl RenameBatchResult {
    pub fn renamed_count(&self) -> usize {
        self.operations
            .iter()
            .filter(|op| op.status == RenameStatus::Renamed)
            .count()
    }

    pub fn skipped_count(&self) -> usize {
        self.operations
            .iter()
            .filter(|op| op.status == RenameStatus::Skipped)
            .count()
    }

    pub fn failed_count(&self) -> usize {
        self.operations
            .iter()
            .filter(|op| op.status == RenameStatus::Failed)
            .count()
    }
}

/// Return the parsed sequence index if `stem` matches `<base_name>_<digits>` with at least `padding` digits.
pub fn matches_sequential_pattern(stem: &str, base_name: &str, padding: usize) -> Option<usize> {
    let prefix = format!("{base_name}_");
    let rest = stem.strip_prefix(&prefix)?;
    if rest.len() < padding || !rest.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    rest.parse::<usize>().ok()
}

/// Return true if `stem` already matches a random alphanumeric ID of the given length and prefix.
pub fn matches_random_pattern(stem: &str, length: usize, prefix: &str) -> bool {
    let body = if prefix.is_empty() {
        stem
    } else {
        match stem.strip_prefix(prefix) {
            Some(rest) => rest,
            None => return false,
        }
    };

    if body.len() != length || !body.bytes().all(|b| b.is_ascii_alphanumeric()) {
        return false;
    }

    if length >= 3 {
        let has_upper = body.bytes().any(|b| b.is_ascii_uppercase());
        let has_lower = body.bytes().any(|b| b.is_ascii_lowercase());
        let has_digit = body.bytes().any(|b| b.is_ascii_digit());
        return has_upper && has_lower && has_digit;
    }
    true
}

fn generate_random_id(length: usize, prefix: &str) -> String {
    let mut rng = OsRng;
    let mut bytes = Vec::with_capacity(length);
    if length >= 3 {
        bytes.push(UPPER[rng.gen_range(0..UPPER.len())]);
        bytes.push(LOWER[rng.gen_range(0..LOWER.len())]);
        bytes.push(DIGITS[rng.gen_range(0..DIGITS.len())]);
        for _ in 0..(length - 3) {
            bytes.push(ALPHABET[rng.gen_range(0..ALPHABET.len())]);
        }
        bytes.shuffle(&mut rng);
    } else {
        for _ in 0..length {
            bytes.push(ALPHABET[rng.gen_range(0..ALPHABET.len())]);
        }
    }
    let body = String::from_utf8(bytes).expect("ASCII alphabet is always valid UTF-8");
    format!("{prefix}{body}")
}

fn load_history_stack(log_path: &Path) -> Result<Vec<BTreeMap<String, String>>> {
    if !log_path.exists() {
        return Ok(Vec::new());
    }
    let raw = fs::read_to_string(log_path)
        .with_context(|| format!("Failed to read rename log '{}'", log_path.display()))?;
    let data: Value = serde_json::from_str(&raw)
        .with_context(|| format!("Invalid JSON in rename log '{}'", log_path.display()))?;

    match data {
        Value::Object(map) => {
            // Backwards compatibility for legacy single-batch rename_log.json
            let entry = map
                .into_iter()
                .filter_map(|(k, v)| v.as_str().map(|s| (k, s.to_string())))
                .collect();
            Ok(vec![entry])
        }
        Value::Array(items) => {
            let mut stack = Vec::new();
            for item in items {
                if let Value::Object(map) = item {
                    let entry = map
                        .into_iter()
                        .filter_map(|(k, v)| v.as_str().map(|s| (k, s.to_string())))
                        .collect();
                    stack.push(entry);
                }
            }
            Ok(stack)
        }
        _ => bail!("Invalid rename log format in {}", log_path.display()),
    }
}

fn save_history_stack(log_path: &Path, stack: &[BTreeMap<String, String>]) -> Result<()> {
    if stack.is_empty() {
        if log_path.exists() {
            fs::remove_file(log_path)
                .with_context(|| format!("Failed to remove empty log '{}'", log_path.display()))?;
        }
        return Ok(());
    }
    let content = serde_json::to_string_pretty(stack)?;
    fs::write(log_path, content)
        .with_context(|| format!("Failed to write rename log '{}'", log_path.display()))
}

fn existing_names_lower(directory: &Path) -> Result<HashSet<String>> {
    let mut set = HashSet::new();
    for entry in fs::read_dir(directory)? {
        let entry = entry?;
        set.insert(entry.file_name().to_string_lossy().to_ascii_lowercase());
    }
    Ok(set)
}

fn execute_two_phase_renames(
    pairs: Vec<(PathBuf, PathBuf)>,
) -> (Vec<(PathBuf, PathBuf)>, Vec<RenameOp>) {
    let token: u32 = OsRng.gen();
    let token_hex = format!("{token:08x}");

    let mut staged: Vec<(PathBuf, PathBuf, PathBuf, TempFileGuard)> = Vec::new();
    let mut outcomes: Vec<RenameOp> = Vec::new();
    let mut succeeded: Vec<(PathBuf, PathBuf)> = Vec::new();

    // Phase 1: move each source to a unique temporary name in the same directory
    for (source, target) in pairs {
        let file_name = source
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_default();
        let temp_path = source.with_file_name(format!(".icli_tmp_{token_hex}_{file_name}"));
        match fs::rename(&source, &temp_path) {
            Ok(()) => {
                let guard = TempFileGuard::new(temp_path.clone());
                staged.push((source, temp_path, target, guard));
            }
            Err(err) => outcomes.push(RenameOp {
                source,
                target,
                status: RenameStatus::Failed,
                message: err.to_string(),
            }),
        }
    }

    // Phase 2: move each staged file to its final destination without overwriting
    for (source, temp_path, target, mut guard) in staged {
        if target.exists() {
            let _ = fs::rename(&temp_path, &source);
            guard.disarm();
            outcomes.push(RenameOp {
                source,
                target,
                status: RenameStatus::Failed,
                message: "Target already exists (aborted to prevent overwrite)".to_string(),
            });
            continue;
        }

        match fs::rename(&temp_path, &target) {
            Ok(()) => {
                guard.disarm();
                succeeded.push((source.clone(), target.clone()));
                outcomes.push(RenameOp {
                    source,
                    target,
                    status: RenameStatus::Renamed,
                    message: String::new(),
                });
            }
            Err(err) => {
                let _ = fs::rename(&temp_path, &source);
                guard.disarm();
                outcomes.push(RenameOp {
                    source,
                    target,
                    status: RenameStatus::Failed,
                    message: err.to_string(),
                });
            }
        }
    }

    (succeeded, outcomes)
}

fn format_with_suffix(stem: String, source: &Path) -> String {
    match source.extension().and_then(|e| e.to_str()) {
        Some(ext) => format!("{stem}.{ext}"),
        None => stem,
    }
}

fn list_directories(directory: &Path, recursive: bool) -> Result<Vec<PathBuf>> {
    ensure_directory(directory)?;
    if !recursive {
        return Ok(vec![directory.to_path_buf()]);
    }
    let mut dirs: Vec<PathBuf> = WalkDir::new(directory)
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
        .filter(|entry| entry.file_type().is_dir())
        .map(|entry| entry.into_path())
        .collect();
    dirs.sort_by(|a, b| {
        let rel_a = a.strip_prefix(directory).unwrap_or(a).to_string_lossy();
        let rel_b = b.strip_prefix(directory).unwrap_or(b).to_string_lossy();
        (rel_a.to_ascii_lowercase(), rel_a.as_ref())
            .cmp(&(rel_b.to_ascii_lowercase(), rel_b.as_ref()))
    });
    Ok(dirs)
}

fn list_files_for_type(directory: &Path, media_type: MediaType) -> Result<Vec<PathBuf>> {
    match media_type {
        MediaType::Images => list_images(directory, false),
        MediaType::Videos => list_videos(directory, false),
        MediaType::All => list_media(directory, false),
    }
}

/// Rename images sequentially (`<base_name>_0001.ext`), skipping already-matching files.
pub fn rename_sequential(
    directory: &Path,
    base_name: &str,
    start_index: usize,
    padding: usize,
    recursive: bool,
    dry_run: bool,
) -> Result<RenameBatchResult> {
    rename_sequential_typed(
        directory,
        base_name,
        start_index,
        padding,
        MediaType::Images,
        recursive,
        dry_run,
    )
}

/// Rename files of `media_type` sequentially (`<base_name>_0001.ext`), skipping already-matching files.
pub fn rename_sequential_typed(
    directory: &Path,
    base_name: &str,
    start_index: usize,
    padding: usize,
    media_type: MediaType,
    recursive: bool,
    dry_run: bool,
) -> Result<RenameBatchResult> {
    if base_name.trim().is_empty() {
        bail!("base_name must not be empty.");
    }
    if padding < 1 {
        bail!("padding must be >= 1, got {padding}.");
    }

    let mut aggregate = RenameBatchResult::default();
    for dir in list_directories(directory, recursive)? {
        let part =
            rename_sequential_in_dir(&dir, base_name, start_index, padding, media_type, dry_run)?;
        aggregate.operations.extend(part.operations);
        aggregate.log_paths.extend(part.log_paths);
    }
    Ok(aggregate)
}

fn rename_sequential_in_dir(
    directory: &Path,
    base_name: &str,
    start_index: usize,
    padding: usize,
    media_type: MediaType,
    dry_run: bool,
) -> Result<RenameBatchResult> {
    let files = list_files_for_type(directory, media_type)?;
    let existing_lower = existing_names_lower(directory)?;

    let mut skipped_ops = Vec::new();
    let mut to_rename = Vec::new();
    let mut max_existing: Option<usize> = None;

    for source in files {
        let stem = source
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or_default();
        if let Some(idx) = matches_sequential_pattern(stem, base_name, padding) {
            skipped_ops.push(RenameOp {
                target: source.clone(),
                source,
                status: RenameStatus::Skipped,
                message: "Already matches sequential pattern".to_string(),
            });
            max_existing = Some(match max_existing {
                Some(prev) => prev.max(idx),
                None => idx,
            });
            continue;
        }
        to_rename.push(source);
    }

    let mut next_index = match max_existing {
        Some(max_idx) => start_index.max(max_idx + 1),
        None => start_index,
    };

    let mut reserved_lower = HashSet::new();
    let mut executable = Vec::new();

    for source in to_rename {
        let (candidate_name, candidate_key) = loop {
            let stem = format!("{base_name}_{next_index:0padding$}");
            next_index += 1;
            let name = format_with_suffix(stem, &source);
            let key = name.to_ascii_lowercase();
            if !existing_lower.contains(&key) && !reserved_lower.contains(&key) {
                break (name, key);
            }
        };
        reserved_lower.insert(candidate_key);
        executable.push((source, directory.join(candidate_name)));
    }

    if dry_run {
        let mut ops: Vec<RenameOp> = executable
            .into_iter()
            .map(|(source, target)| RenameOp {
                source,
                target,
                status: RenameStatus::Renamed,
                message: "dry-run".to_string(),
            })
            .collect();
        ops.extend(skipped_ops);
        return Ok(RenameBatchResult {
            operations: ops,
            log_paths: Vec::new(),
        });
    }

    let (succeeded, mut exec_ops) = execute_two_phase_renames(executable);
    exec_ops.extend(skipped_ops);
    let mut result = RenameBatchResult {
        operations: exec_ops,
        log_paths: Vec::new(),
    };

    if !succeeded.is_empty() {
        let log_path = directory.join(RENAME_LOG_FILENAME);
        let mut stack = load_history_stack(&log_path)?;
        let mut batch = BTreeMap::new();
        for (src, dst) in succeeded {
            let dst_name = dst.file_name().unwrap().to_string_lossy().into_owned();
            let src_name = src.file_name().unwrap().to_string_lossy().into_owned();
            batch.insert(dst_name, src_name);
        }
        stack.push(batch);
        save_history_stack(&log_path, &stack)?;
        result.log_paths.push(log_path);
    }

    Ok(result)
}

/// Rename images with cryptographically random alphanumeric IDs, skipping already-matching files.
pub fn rename_random(
    directory: &Path,
    length: usize,
    prefix: &str,
    recursive: bool,
    dry_run: bool,
) -> Result<RenameBatchResult> {
    rename_random_typed(
        directory,
        length,
        prefix,
        MediaType::Images,
        recursive,
        dry_run,
    )
}

/// Rename files of `media_type` with cryptographically random alphanumeric IDs, skipping already-matching files.
pub fn rename_random_typed(
    directory: &Path,
    length: usize,
    prefix: &str,
    media_type: MediaType,
    recursive: bool,
    dry_run: bool,
) -> Result<RenameBatchResult> {
    if length < 4 {
        bail!("length must be >= 4, got {length}.");
    }

    let mut aggregate = RenameBatchResult::default();
    for dir in list_directories(directory, recursive)? {
        let part = rename_random_in_dir(&dir, length, prefix, media_type, dry_run)?;
        aggregate.operations.extend(part.operations);
        aggregate.log_paths.extend(part.log_paths);
    }
    Ok(aggregate)
}

fn rename_random_in_dir(
    directory: &Path,
    length: usize,
    prefix: &str,
    media_type: MediaType,
    dry_run: bool,
) -> Result<RenameBatchResult> {
    let files = list_files_for_type(directory, media_type)?;
    let existing_lower = existing_names_lower(directory)?;
    let mut reserved_lower = HashSet::new();

    let mut skipped_ops = Vec::new();
    let mut executable = Vec::new();

    for source in files {
        let stem = source
            .file_stem()
            .and_then(|s| s.to_str())
            .unwrap_or_default();
        if matches_random_pattern(stem, length, prefix) {
            skipped_ops.push(RenameOp {
                target: source.clone(),
                source,
                status: RenameStatus::Skipped,
                message: "Already matches random pattern".to_string(),
            });
            continue;
        }

        let mut candidate_name = None;
        for _ in 0..100 {
            let id = generate_random_id(length, prefix);
            let name = format_with_suffix(id, &source);
            let key = name.to_ascii_lowercase();
            if !existing_lower.contains(&key) && !reserved_lower.contains(&key) {
                reserved_lower.insert(key);
                candidate_name = Some(name);
                break;
            }
        }

        let name = candidate_name.with_context(|| {
            format!(
                "Failed to generate a unique random name for '{}'.",
                source.display()
            )
        })?;
        executable.push((source, directory.join(name)));
    }

    if dry_run {
        let mut ops: Vec<RenameOp> = executable
            .into_iter()
            .map(|(source, target)| RenameOp {
                source,
                target,
                status: RenameStatus::Renamed,
                message: "dry-run".to_string(),
            })
            .collect();
        ops.extend(skipped_ops);
        return Ok(RenameBatchResult {
            operations: ops,
            log_paths: Vec::new(),
        });
    }

    let (succeeded, mut exec_ops) = execute_two_phase_renames(executable);
    exec_ops.extend(skipped_ops);
    let mut result = RenameBatchResult {
        operations: exec_ops,
        log_paths: Vec::new(),
    };

    if !succeeded.is_empty() {
        let log_path = directory.join(RENAME_LOG_FILENAME);
        let mut stack = load_history_stack(&log_path)?;
        let mut batch = BTreeMap::new();
        for (src, dst) in succeeded {
            let dst_name = dst.file_name().unwrap().to_string_lossy().into_owned();
            let src_name = src.file_name().unwrap().to_string_lossy().into_owned();
            batch.insert(dst_name, src_name);
        }
        stack.push(batch);
        save_history_stack(&log_path, &stack)?;
        result.log_paths.push(log_path);
    }

    Ok(result)
}

fn strip_suffix_case_insensitive(stem: &str, suffix: &str) -> Option<String> {
    let stem_chars: Vec<char> = stem.chars().collect();
    let suffix_lower: Vec<char> = suffix.chars().flat_map(|c| c.to_lowercase()).collect();
    if suffix_lower.is_empty() || stem_chars.len() < suffix_lower.len() {
        return None;
    }
    let split_at = stem_chars.len() - suffix_lower.len();
    let tail_lower: Vec<char> = stem_chars[split_at..]
        .iter()
        .flat_map(|c| c.to_lowercase())
        .collect();
    if tail_lower == suffix_lower {
        Some(stem_chars[..split_at].iter().collect())
    } else {
        None
    }
}

/// Remove a trailing `suffix` from matching filenames of `media_type`, recording undo history.
pub fn rename_strip_suffix(
    directory: &Path,
    suffix: &str,
    media_type: MediaType,
    recursive: bool,
    dry_run: bool,
) -> Result<RenameBatchResult> {
    if suffix.is_empty() {
        bail!("suffix must not be empty.");
    }

    let mut aggregate = RenameBatchResult::default();
    for dir in list_directories(directory, recursive)? {
        let part = rename_strip_suffix_in_dir(&dir, suffix, media_type, dry_run)?;
        aggregate.operations.extend(part.operations);
        aggregate.log_paths.extend(part.log_paths);
    }
    Ok(aggregate)
}

fn rename_strip_suffix_in_dir(
    directory: &Path,
    suffix: &str,
    media_type: MediaType,
    dry_run: bool,
) -> Result<RenameBatchResult> {
    let files = list_files_for_type(directory, media_type)?;
    let existing_lower = existing_names_lower(directory)?;
    let mut reserved_lower = HashSet::new();

    let mut skipped_ops = Vec::new();
    let mut executable = Vec::new();

    for source in files {
        let Some(stem) = source.file_stem().and_then(|s| s.to_str()) else {
            continue;
        };
        let Some(new_stem) = strip_suffix_case_insensitive(stem, suffix) else {
            continue;
        };
        if new_stem.is_empty() {
            skipped_ops.push(RenameOp {
                target: source.clone(),
                source,
                status: RenameStatus::Skipped,
                message: "Stripping suffix would leave an empty filename".to_string(),
            });
            continue;
        }

        let candidate_name = format_with_suffix(new_stem, &source);
        let candidate_key = candidate_name.to_ascii_lowercase();
        if existing_lower.contains(&candidate_key) || reserved_lower.contains(&candidate_key) {
            skipped_ops.push(RenameOp {
                target: directory.join(&candidate_name),
                source,
                status: RenameStatus::Skipped,
                message: "Target filename already exists".to_string(),
            });
            continue;
        }

        reserved_lower.insert(candidate_key);
        executable.push((source, directory.join(candidate_name)));
    }

    if dry_run {
        let mut ops: Vec<RenameOp> = executable
            .into_iter()
            .map(|(source, target)| RenameOp {
                source,
                target,
                status: RenameStatus::Renamed,
                message: "dry-run".to_string(),
            })
            .collect();
        ops.extend(skipped_ops);
        return Ok(RenameBatchResult {
            operations: ops,
            log_paths: Vec::new(),
        });
    }

    let (succeeded, mut exec_ops) = execute_two_phase_renames(executable);
    exec_ops.extend(skipped_ops);
    let mut result = RenameBatchResult {
        operations: exec_ops,
        log_paths: Vec::new(),
    };

    if !succeeded.is_empty() {
        let log_path = directory.join(RENAME_LOG_FILENAME);
        let mut stack = load_history_stack(&log_path)?;
        let mut batch = BTreeMap::new();
        for (src, dst) in succeeded {
            let dst_name = dst.file_name().unwrap().to_string_lossy().into_owned();
            let src_name = src.file_name().unwrap().to_string_lossy().into_owned();
            batch.insert(dst_name, src_name);
        }
        stack.push(batch);
        save_history_stack(&log_path, &stack)?;
        result.log_paths.push(log_path);
    }

    Ok(result)
}

/// Undo the most recent rename batch in `directory` (or each subdirectory if `recursive`).
pub fn undo_rename_images(
    directory: &Path,
    recursive: bool,
    dry_run: bool,
) -> Result<RenameBatchResult> {
    let mut aggregate = RenameBatchResult::default();
    for dir in list_directories(directory, recursive)? {
        let part = undo_rename_in_dir(&dir, dry_run)?;
        aggregate.operations.extend(part.operations);
        aggregate.log_paths.extend(part.log_paths);
    }
    Ok(aggregate)
}

fn undo_rename_in_dir(directory: &Path, dry_run: bool) -> Result<RenameBatchResult> {
    ensure_directory(directory)?;

    let new_log = directory.join(RENAME_LOG_FILENAME);
    let legacy_log = directory.join(LEGACY_RENAME_LOG_FILENAME);
    let log_path = if new_log.exists() {
        new_log
    } else if legacy_log.exists() {
        legacy_log
    } else {
        return Ok(RenameBatchResult::default());
    };

    let mut stack = load_history_stack(&log_path)?;
    let Some(last_batch) = stack.pop() else {
        if !dry_run {
            save_history_stack(&log_path, &stack)?;
        }
        return Ok(RenameBatchResult {
            operations: Vec::new(),
            log_paths: vec![log_path],
        });
    };

    let mut candidates = Vec::new();
    let mut skipped_ops = Vec::new();

    for (current_name, original_name) in last_batch {
        let current_path = directory.join(&current_name);
        let original_path = directory.join(&original_name);
        if !current_path.exists() {
            skipped_ops.push(RenameOp {
                source: current_path,
                target: original_path,
                status: RenameStatus::Skipped,
                message: "File missing".to_string(),
            });
            continue;
        }
        candidates.push((current_path, original_path));
    }

    // Case-insensitive check for Windows NTFS safety
    let moving_sources_lower: HashSet<String> = candidates
        .iter()
        .map(|(src, _)| src.file_name().unwrap().to_string_lossy().to_ascii_lowercase())
        .collect();
    let existing_lower = existing_names_lower(directory)?;

    let mut executable = Vec::new();
    for (current_path, original_path) in candidates {
        let orig_key = original_path
            .file_name()
            .unwrap()
            .to_string_lossy()
            .to_ascii_lowercase();
        if existing_lower.contains(&orig_key) && !moving_sources_lower.contains(&orig_key) {
            skipped_ops.push(RenameOp {
                source: current_path,
                target: original_path,
                status: RenameStatus::Skipped,
                message: "Original name already taken".to_string(),
            });
            continue;
        }
        executable.push((current_path, original_path));
    }

    if dry_run {
        let mut ops: Vec<RenameOp> = executable
            .into_iter()
            .map(|(source, target)| RenameOp {
                source,
                target,
                status: RenameStatus::Renamed,
                message: "dry-run".to_string(),
            })
            .collect();
        ops.extend(skipped_ops);
        return Ok(RenameBatchResult {
            operations: ops,
            log_paths: vec![log_path],
        });
    }

    let (_, mut exec_ops) = execute_two_phase_renames(executable);
    exec_ops.extend(skipped_ops);
    save_history_stack(&log_path, &stack)?;

    Ok(RenameBatchResult {
        operations: exec_ops,
        log_paths: vec![log_path],
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn sequential_rename_skips_matching_and_continues() {
        let dir = tempdir().unwrap();
        fs::write(dir.path().join("shot_0005.png"), b"5").unwrap();
        fs::write(dir.path().join("a.png"), b"a").unwrap();
        fs::write(dir.path().join("b.jpg"), b"b").unwrap();

        let res = rename_sequential(dir.path(), "shot", 1, 4, false, false).unwrap();
        assert_eq!(res.renamed_count(), 2);
        assert_eq!(res.skipped_count(), 1);
        assert!(dir.path().join("shot_0005.png").exists());
        assert!(dir.path().join("shot_0006.png").exists());
        assert!(dir.path().join("shot_0007.jpg").exists());

        let undo = undo_rename_images(dir.path(), false, false).unwrap();
        assert_eq!(undo.renamed_count(), 2);
        assert!(dir.path().join("a.png").exists());
        assert!(dir.path().join("b.jpg").exists());
        assert!(!dir.path().join(RENAME_LOG_FILENAME).exists());
    }

    #[test]
    fn random_rename_skips_matching_and_supports_undo() {
        let dir = tempdir().unwrap();
        fs::write(dir.path().join("aB3k9QpZ.png"), b"already").unwrap();
        fs::write(dir.path().join("cat.png"), b"cat").unwrap();

        let res = rename_random(dir.path(), 8, "", false, false).unwrap();
        assert_eq!(res.renamed_count(), 1);
        assert_eq!(res.skipped_count(), 1);
        assert!(dir.path().join("aB3k9QpZ.png").exists());

        let renamed = res
            .operations
            .iter()
            .find(|op| op.status == RenameStatus::Renamed)
            .unwrap();
        let new_stem = renamed.target.file_stem().unwrap().to_str().unwrap();
        assert!(matches_random_pattern(new_stem, 8, ""));

        let undo = undo_rename_images(dir.path(), false, false).unwrap();
        assert_eq!(undo.renamed_count(), 1);
        assert!(dir.path().join("cat.png").exists());
    }

    #[test]
    fn undo_reads_legacy_single_batch_log() {
        let dir = tempdir().unwrap();
        fs::write(dir.path().join("new_name.png"), b"x").unwrap();
        fs::write(
            dir.path().join(LEGACY_RENAME_LOG_FILENAME),
            r#"{"new_name.png": "old_name.png"}"#,
        )
        .unwrap();

        let undo = undo_rename_images(dir.path(), false, false).unwrap();
        assert_eq!(undo.renamed_count(), 1);
        assert!(dir.path().join("old_name.png").exists());
        assert!(!dir.path().join(LEGACY_RENAME_LOG_FILENAME).exists());
    }

    #[test]
    fn recursive_sequential_rename_and_undo() {
        let dir = tempdir().unwrap();
        let sub = dir.path().join("nested");
        fs::create_dir(&sub).unwrap();
        fs::write(dir.path().join("a.png"), b"a").unwrap();
        fs::write(sub.join("b.png"), b"b").unwrap();

        let res = rename_sequential(dir.path(), "shot", 1, 4, true, false).unwrap();
        assert_eq!(res.renamed_count(), 2);
        assert_eq!(res.log_paths.len(), 2);
        assert!(dir.path().join("shot_0001.png").exists());
        assert!(sub.join("shot_0001.png").exists());

        let undo = undo_rename_images(dir.path(), true, false).unwrap();
        assert_eq!(undo.renamed_count(), 2);
        assert!(dir.path().join("a.png").exists());
        assert!(sub.join("b.png").exists());
        assert!(!dir.path().join(RENAME_LOG_FILENAME).exists());
        assert!(!sub.join(RENAME_LOG_FILENAME).exists());
    }

    #[test]
    fn recursive_random_rename_and_undo() {
        let dir = tempdir().unwrap();
        let sub = dir.path().join("nested");
        fs::create_dir(&sub).unwrap();
        fs::write(dir.path().join("top.png"), b"top").unwrap();
        fs::write(sub.join("child.png"), b"child").unwrap();

        let res = rename_random(dir.path(), 8, "", true, false).unwrap();
        assert_eq!(res.renamed_count(), 2);
        assert_eq!(res.log_paths.len(), 2);
        assert!(!dir.path().join("top.png").exists());
        assert!(!sub.join("child.png").exists());

        let undo = undo_rename_images(dir.path(), true, false).unwrap();
        assert_eq!(undo.renamed_count(), 2);
        assert!(dir.path().join("top.png").exists());
        assert!(sub.join("child.png").exists());
    }

    #[test]
    fn rename_sequential_and_random_respect_media_type() {
        let dir = tempdir().unwrap();
        fs::write(dir.path().join("photo.png"), b"img").unwrap();
        fs::write(dir.path().join("clip.mp4"), b"vid").unwrap();

        let vid_res =
            rename_sequential_typed(dir.path(), "vid", 1, 4, MediaType::Videos, false, false)
                .unwrap();
        assert_eq!(vid_res.renamed_count(), 1);
        assert!(dir.path().join("photo.png").exists());
        assert!(dir.path().join("vid_0001.mp4").exists());

        let undo = undo_rename_images(dir.path(), false, false).unwrap();
        assert_eq!(undo.renamed_count(), 1);
        assert!(dir.path().join("clip.mp4").exists());

        let all_res =
            rename_random_typed(dir.path(), 8, "", MediaType::All, false, true).unwrap();
        assert_eq!(all_res.renamed_count(), 2);

        let img_res =
            rename_sequential_typed(dir.path(), "img", 1, 4, MediaType::Images, false, true)
                .unwrap();
        assert_eq!(img_res.renamed_count(), 1);
    }

    #[test]
    fn strip_suffix_removes_suffix_skips_collisions_and_supports_undo() {
        let dir = tempdir().unwrap();
        fs::write(dir.path().join("demo_compressed.mp4"), b"comp").unwrap();
        fs::write(dir.path().join("taken.mp4"), b"orig").unwrap();
        fs::write(dir.path().join("taken_compressed.mp4"), b"dup").unwrap();
        fs::write(dir.path().join("photo_compressed.png"), b"img").unwrap();

        let res =
            rename_strip_suffix(dir.path(), "_compressed", MediaType::Videos, false, false)
                .unwrap();
        assert_eq!(res.renamed_count(), 1);
        assert_eq!(res.skipped_count(), 1);
        assert!(dir.path().join("demo.mp4").exists());
        assert!(dir.path().join("taken_compressed.mp4").exists());
        assert!(dir.path().join("photo_compressed.png").exists());

        let undo = undo_rename_images(dir.path(), false, false).unwrap();
        assert_eq!(undo.renamed_count(), 1);
        assert!(dir.path().join("demo_compressed.mp4").exists());
    }
}
