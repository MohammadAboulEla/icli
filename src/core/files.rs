//! Filesystem helpers for discovering and resolving image files.

use std::path::{Path, PathBuf};

use anyhow::{bail, Result};
use walkdir::WalkDir;

use crate::config::{is_supported_extension, is_supported_video_extension};
use crate::core::safe_delete::is_safe_delete_dir_name;

/// Return true if `path` is an existing file with a supported image extension.
pub fn is_image_file(path: &Path) -> bool {
    if !path.is_file() {
        return false;
    }
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(is_supported_extension)
}

/// Validate that `directory` exists and is a directory.
pub fn ensure_directory(directory: &Path) -> Result<()> {
    if !directory.exists() {
        bail!("Directory not found: {}", directory.display());
    }
    if !directory.is_dir() {
        bail!("Path is not a directory: {}", directory.display());
    }
    Ok(())
}

/// Return supported image files in `directory` sorted deterministically.
pub fn list_images(directory: &Path, recursive: bool) -> Result<Vec<PathBuf>> {
    ensure_directory(directory)?;

    let walker = if recursive {
        WalkDir::new(directory)
    } else {
        WalkDir::new(directory).max_depth(1)
    };

    let mut images: Vec<PathBuf> = walker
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
        .filter(|path| is_image_file(path))
        .collect();

    images.sort_by(|a, b| {
        let rel_a = a.strip_prefix(directory).unwrap_or(a).to_string_lossy();
        let rel_b = b.strip_prefix(directory).unwrap_or(b).to_string_lossy();
        (rel_a.to_ascii_lowercase(), rel_a.as_ref())
            .cmp(&(rel_b.to_ascii_lowercase(), rel_b.as_ref()))
    });

    Ok(images)
}

/// Resolve an image path by exact filename, exact stem, or case-insensitive stem.
pub fn resolve_image_path(directory: &Path, image_name: &str) -> Result<PathBuf> {
    ensure_directory(directory)?;

    let candidate = directory.join(image_name);
    if candidate.is_file() {
        return Ok(candidate);
    }

    let images = list_images(directory, false)?;
    for path in &images {
        if path.file_stem().and_then(|s| s.to_str()) == Some(image_name) {
            return Ok(path.clone());
        }
    }

    let lowered = image_name.to_ascii_lowercase();
    for path in &images {
        if path
            .file_stem()
            .and_then(|s| s.to_str())
            .is_some_and(|s| s.to_ascii_lowercase() == lowered)
        {
            return Ok(path.clone());
        }
    }

    bail!("Could not find image '{image_name}' in {}", directory.display());
}

/// Return true if `path` is an existing file with a supported video extension.
pub fn is_video_file(path: &Path) -> bool {
    if !path.is_file() {
        return false;
    }
    path.extension()
        .and_then(|ext| ext.to_str())
        .is_some_and(is_supported_video_extension)
}

/// Return supported video files in `directory` sorted deterministically.
pub fn list_videos(directory: &Path, recursive: bool) -> Result<Vec<PathBuf>> {
    ensure_directory(directory)?;

    let walker = if recursive {
        WalkDir::new(directory)
    } else {
        WalkDir::new(directory).max_depth(1)
    };

    let mut videos: Vec<PathBuf> = walker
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
        .filter(|path| is_video_file(path))
        .collect();

    videos.sort_by(|a, b| {
        let rel_a = a.strip_prefix(directory).unwrap_or(a).to_string_lossy();
        let rel_b = b.strip_prefix(directory).unwrap_or(b).to_string_lossy();
        (rel_a.to_ascii_lowercase(), rel_a.as_ref())
            .cmp(&(rel_b.to_ascii_lowercase(), rel_b.as_ref()))
    });

    Ok(videos)
}

/// Resolve a video path by direct path, exact filename, exact stem, or case-insensitive stem.
pub fn resolve_video_path(directory: &Path, video_name: &str) -> Result<PathBuf> {
    let direct = Path::new(video_name);
    if direct.is_file() {
        return Ok(direct.to_path_buf());
    }

    ensure_directory(directory)?;

    let candidate = directory.join(video_name);
    if candidate.is_file() {
        return Ok(candidate);
    }

    let videos = list_videos(directory, false)?;
    for path in &videos {
        if path.file_stem().and_then(|s| s.to_str()) == Some(video_name) {
            return Ok(path.clone());
        }
    }

    let lowered = video_name.to_ascii_lowercase();
    for path in &videos {
        if path
            .file_stem()
            .and_then(|s| s.to_str())
            .is_some_and(|s| s.to_ascii_lowercase() == lowered)
        {
            return Ok(path.clone());
        }
    }

    bail!("Could not find video '{video_name}' in {}", directory.display());
}

/// Return supported image and video files in `directory` sorted deterministically.
pub fn list_media(directory: &Path, recursive: bool) -> Result<Vec<PathBuf>> {
    ensure_directory(directory)?;

    let walker = if recursive {
        WalkDir::new(directory)
    } else {
        WalkDir::new(directory).max_depth(1)
    };

    let mut media: Vec<PathBuf> = walker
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
        .filter(|path| is_image_file(path) || is_video_file(path))
        .collect();

    media.sort_by(|a, b| {
        let rel_a = a.strip_prefix(directory).unwrap_or(a).to_string_lossy();
        let rel_b = b.strip_prefix(directory).unwrap_or(b).to_string_lossy();
        (rel_a.to_ascii_lowercase(), rel_a.as_ref())
            .cmp(&(rel_b.to_ascii_lowercase(), rel_b.as_ref()))
    });

    Ok(media)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::tempdir;

    #[test]
    fn list_images_filters_and_sorts() {
        let dir = tempdir().unwrap();
        fs::write(dir.path().join("B.png"), b"").unwrap();
        fs::write(dir.path().join("a.jpg"), b"").unwrap();
        fs::write(dir.path().join("notes.txt"), b"").unwrap();
        let sub = dir.path().join("sub");
        fs::create_dir(&sub).unwrap();
        fs::write(sub.join("c.webp"), b"").unwrap();

        let flat = list_images(dir.path(), false).unwrap();
        let names: Vec<_> = flat
            .iter()
            .map(|p| p.file_name().unwrap().to_string_lossy().into_owned())
            .collect();
        assert_eq!(names, vec!["a.jpg", "B.png"]);

        let rec = list_images(dir.path(), true).unwrap();
        assert_eq!(rec.len(), 3);
    }

    #[test]
    fn list_images_skips_safe_to_delete_folder() {
        let dir = tempdir().unwrap();
        fs::write(dir.path().join("keep.png"), b"").unwrap();
        let archive_dir = dir.path().join("icli_archive");
        fs::create_dir(&archive_dir).unwrap();
        fs::write(archive_dir.join("archived.png"), b"").unwrap();
        let safe_dir = dir.path().join("safe_to_delete");
        fs::create_dir(&safe_dir).unwrap();
        fs::write(safe_dir.join("old.png"), b"").unwrap();

        let rec = list_images(dir.path(), true).unwrap();
        assert_eq!(rec.len(), 1);
        assert_eq!(rec[0].file_name().unwrap(), "keep.png");
    }

    #[test]
    fn resolve_image_path_matches_exact_and_stem() {
        let dir = tempdir().unwrap();
        let img = dir.path().join("Photo.PNG");
        fs::write(&img, b"").unwrap();

        assert_eq!(resolve_image_path(dir.path(), "Photo.PNG").unwrap(), img);
        assert_eq!(resolve_image_path(dir.path(), "Photo").unwrap(), img);
        assert_eq!(resolve_image_path(dir.path(), "photo").unwrap(), img);
        assert!(resolve_image_path(dir.path(), "missing").is_err());
    }
}
