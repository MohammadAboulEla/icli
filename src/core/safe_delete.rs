//! Safe file archiving by moving files into an `icli_archive` folder (also recognizing legacy `safe_to_delete`).

use std::fs;
use std::io;
use std::path::{Path, PathBuf};

use anyhow::{Context, Result};

use crate::config::{ARCHIVE_DIR, LEGACY_ARCHIVE_DIR};

/// Return true if a directory entry represents the archive folder (`icli_archive` or legacy `safe_to_delete`).
pub fn is_safe_delete_dir_name(name: &str) -> bool {
    name.eq_ignore_ascii_case(ARCHIVE_DIR) || name.eq_ignore_ascii_case(LEGACY_ARCHIVE_DIR)
}

fn numbered_candidate(dest_dir: &Path, file_name: &str, index: usize) -> PathBuf {
    if index == 0 {
        return dest_dir.join(file_name);
    }
    let path = Path::new(file_name);
    let stem = path
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or(file_name);
    let ext = path.extension().and_then(|e| e.to_str());
    let name = match ext {
        Some(e) => format!("{stem}_{index}.{e}"),
        None => format!("{stem}_{index}"),
    };
    dest_dir.join(name)
}

#[cfg(windows)]
fn platform_move_no_replace(src: &Path, dest: &Path) -> io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    use windows::core::PCWSTR;
    use windows::Win32::Foundation::{ERROR_ALREADY_EXISTS, ERROR_FILE_EXISTS};
    use windows::Win32::Storage::FileSystem::{MoveFileExW, MOVE_FILE_FLAGS};

    let src_wide: Vec<u16> = src.as_os_str().encode_wide().chain(Some(0)).collect();
    let dest_wide: Vec<u16> = dest.as_os_str().encode_wide().chain(Some(0)).collect();

    unsafe {
        match MoveFileExW(
            PCWSTR(src_wide.as_ptr()),
            PCWSTR(dest_wide.as_ptr()),
            MOVE_FILE_FLAGS(0),
        ) {
            Ok(()) => Ok(()),
            Err(err) => {
                let code = err.code().0 as u32 & 0xFFFF;
                if code == ERROR_ALREADY_EXISTS.0 || code == ERROR_FILE_EXISTS.0 {
                    Err(io::Error::from(io::ErrorKind::AlreadyExists))
                } else {
                    Err(io::Error::from_raw_os_error(code as i32))
                }
            }
        }
    }
}

#[cfg(not(windows))]
fn platform_move_no_replace(src: &Path, dest: &Path) -> io::Result<()> {
    match fs::hard_link(src, dest) {
        Ok(()) => {
            fs::remove_file(src)?;
            Ok(())
        }
        Err(err) if err.kind() == io::ErrorKind::Unsupported => {
            if dest.exists() {
                return Err(io::Error::from(io::ErrorKind::AlreadyExists));
            }
            fs::rename(src, dest)
        }
        Err(err) => Err(err),
    }
}

/// Move `src` into `dest_dir` without overwriting an existing file, retrying with `_1`, `_2`, ... on collision.
pub fn move_no_replace(src: &Path, dest_dir: &Path, file_name: &str) -> Result<PathBuf> {
    for index in 0.. {
        let candidate = numbered_candidate(dest_dir, file_name, index);
        match platform_move_no_replace(src, &candidate) {
            Ok(()) => return Ok(candidate),
            Err(err) if err.kind() == io::ErrorKind::AlreadyExists => continue,
            Err(err) => {
                return Err(err).with_context(|| {
                    format!(
                        "Failed to move '{}' to '{}'",
                        src.display(),
                        candidate.display()
                    )
                });
            }
        }
    }
    unreachable!()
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
    let dest = move_no_replace(path, &dest_dir, &file_name)?;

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

    #[test]
    fn concurrent_moves_with_same_name_do_not_overwrite() {
        use rayon::prelude::*;

        let dir = tempdir().unwrap();
        let sub_a = dir.path().join("a");
        let sub_b = dir.path().join("b");
        fs::create_dir_all(&sub_a).unwrap();
        fs::create_dir_all(&sub_b).unwrap();
        let src_a = sub_a.join("same.png");
        let src_b = sub_b.join("same.png");
        fs::write(&src_a, b"from-a").unwrap();
        fs::write(&src_b, b"from-b").unwrap();

        let dest_dir = dir.path().join(ARCHIVE_DIR);
        fs::create_dir_all(&dest_dir).unwrap();

        let sources = [src_a, src_b];
        let dests: Vec<PathBuf> = sources
            .par_iter()
            .map(|src| move_no_replace(src, &dest_dir, "same.png").unwrap())
            .collect();

        assert_ne!(dests[0], dests[1]);
        assert!(dests[0].exists() && dests[1].exists());
        let mut contents: Vec<Vec<u8>> = dests.iter().map(|p| fs::read(p).unwrap()).collect();
        contents.sort();
        assert_eq!(contents, vec![b"from-a".to_vec(), b"from-b".to_vec()]);
    }
}
