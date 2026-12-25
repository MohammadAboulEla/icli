//! Safe file archiving by moving files into an `icli_archive` folder (also recognizing legacy `safe_to_delete`).

use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

use crate::config::{ARCHIVE_DIR, LEGACY_ARCHIVE_DIR};

/// Return true if a directory entry represents the archive folder (`icli_archive` or legacy `safe_to_delete`).
pub fn is_safe_delete_dir_name(name: &str) -> bool {
    name.eq_ignore_ascii_case(ARCHIVE_DIR) || name.eq_ignore_ascii_case(LEGACY_ARCHIVE_DIR)
}

fn unique_destination(dest_dir: &Path, file_name: &str) -> PathBuf {
    let candidate = dest_dir.join(file_name);
    if !candidate.exists() {
        return candidate;
    }

    let path = Path::new(file_name);
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or(file_name);
    let ext = path.extension().and_then(|e| e.to_str());

    let mut index: usize = 1;
    loop {
        let name = match ext {
            Some(e) => format!("{stem}_{index}.{e}"),
            None => format!("{stem}_{index}"),
        };
        let next = dest_dir.join(name);
        if !next.exists() {
            return next;
        }
        index += 1;
    }
}

/// Move `path` into `<root>/safe_to_delete/<rel_parent>/` without overwriting existing files.
/// When `root_dir` is `None`, uses `path`'s parent directory as the root.
pub fn move_to_safe_delete(path: &Path, root_dir: Option<&Path>) -> Result<PathBuf> {
    let base_root = match root_dir {
        Some(root) => root,
        None => path.parent().unwrap_or_else(|| Path::new(".")),
    };

    let rel_parent = match root_dir {
        Some(root) => path
            .strip_prefix(root)
            .ok()
            .and_then(|rel| rel.parent())
            .unwrap_or_else(|| Path::new("")),
        None => Path::new(""),
    };

    let dest_dir = if rel_parent.as_os_str().is_empty() {
        base_root.join(ARCHIVE_DIR)
    } else {
        base_root.join(ARCHIVE_DIR).join(rel_parent)
    };

    fs::create_dir_all(&dest_dir)
        .with_context(|| format!("Failed to create '{}'", dest_dir.display()))?;

    let file_name = path
        .file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| "file".to_string());
    let dest = unique_destination(&dest_dir, &file_name);

    fs::rename(path, &dest).with_context(|| {
        format!(
            "Failed to move '{}' to '{}'",
            path.display(),
            dest.display()
        )
    })?;

    Ok(dest)
}

/// Move multiple files into `safe_to_delete`.
pub fn move_many_to_safe_delete(paths: &[PathBuf], root_dir: Option<&Path>) -> Result<Vec<PathBuf>> {
    let mut moved = Vec::with_capacity(paths.len());
    for path in paths {
        moved.push(move_to_safe_delete(path, root_dir)?);
    }
    Ok(moved)
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn moves_single_file_into_safe_to_delete() {
        let dir = tempdir().unwrap();
        let src = dir.path().join("photo.png");
        fs::write(&src, b"img").unwrap();

        let dest = move_to_safe_delete(&src, None).unwrap();
        assert!(!src.exists());
        assert_eq!(dest, dir.path().join(ARCHIVE_DIR).join("photo.png"));
        assert_eq!(fs::read(&dest).unwrap(), b"img");
    }

    #[test]
    fn preserves_relative_subdirs_under_single_safe_to_delete() {
        let dir = tempdir().unwrap();
        let nested = dir.path().join("a").join("b");
        fs::create_dir_all(&nested).unwrap();
        let src = nested.join("pic.jpg");
        fs::write(&src, b"data").unwrap();

        let dest = move_to_safe_delete(&src, Some(dir.path())).unwrap();
        assert!(!src.exists());
        assert_eq!(
            dest,
            dir.path()
                .join(ARCHIVE_DIR)
                .join("a")
                .join("b")
                .join("pic.jpg")
        );
    }

    #[test]
    fn avoids_overwrite_with_numeric_suffix() {
        let dir = tempdir().unwrap();
        let safe_dir = dir.path().join(ARCHIVE_DIR);
        fs::create_dir_all(&safe_dir).unwrap();
        fs::write(safe_dir.join("dup.png"), b"old").unwrap();

        let src = dir.path().join("dup.png");
        fs::write(&src, b"new").unwrap();

        let dest = move_to_safe_delete(&src, Some(dir.path())).unwrap();
        assert_eq!(dest, safe_dir.join("dup_1.png"));
        assert_eq!(fs::read(safe_dir.join("dup.png")).unwrap(), b"old");
        assert_eq!(fs::read(&dest).unwrap(), b"new");
    }
}
