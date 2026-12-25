//! Multi-threaded image format conversion engine with EXIF orientation support.

use std::collections::HashSet;
use std::fs::{self, File};
use std::io::{Cursor, Write};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicU64, Ordering};

use anyhow::{bail, Context, Result};
use image::codecs::jpeg::JpegEncoder;
use image::metadata::Orientation;
use image::{DynamicImage, ImageDecoder, ImageFormat, ImageReader, Rgb, RgbImage};
use indicatif::{ProgressBar, ProgressStyle};
use rayon::prelude::*;
use serde::Serialize;

use crate::config::{resolve_spec, FormatSpec, TargetFormat};
use crate::core::cancel::{is_cancelled, TempFileGuard};
use crate::core::files::list_images;
use crate::core::safe_delete::{move_many_to_safe_delete, move_to_safe_delete};

static TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ConversionStatus {
    Converted,
    Skipped,
    Failed,
}

#[derive(Debug, Clone, Serialize)]
pub struct FileConversionResult {
    pub source: PathBuf,
    pub target: Option<PathBuf>,
    pub status: ConversionStatus,
    pub message: String,
    pub source_bytes: u64,
    pub target_bytes: u64,
}

impl FileConversionResult {
    pub fn is_dry_run(&self) -> bool {
        self.message == "dry-run"
    }
}

#[derive(Debug, Default, Serialize)]
pub struct BatchConversionResult {
    pub results: Vec<FileConversionResult>,
}

impl BatchConversionResult {
    pub fn converted_count(&self) -> usize {
        self.results
            .iter()
            .filter(|r| r.status == ConversionStatus::Converted)
            .count()
    }

    pub fn skipped_count(&self) -> usize {
        self.results
            .iter()
            .filter(|r| r.status == ConversionStatus::Skipped)
            .count()
    }

    pub fn failed_count(&self) -> usize {
        self.results
            .iter()
            .filter(|r| r.status == ConversionStatus::Failed)
            .count()
    }

    pub fn total_source_bytes(&self) -> u64 {
        self.results
            .iter()
            .filter(|r| r.status == ConversionStatus::Converted && !r.is_dry_run())
            .map(|r| r.source_bytes)
            .sum()
    }

    pub fn total_target_bytes(&self) -> u64 {
        self.results
            .iter()
            .filter(|r| r.status == ConversionStatus::Converted && !r.is_dry_run())
            .map(|r| r.target_bytes)
            .sum()
    }
}

#[derive(Debug, Clone, Default)]
pub struct ConvertOptions {
    pub quality: Option<u8>,
    pub lossless: bool,
    pub output_dir: Option<PathBuf>,
    pub dry_run: bool,
    pub clear_original: bool,
    pub overwrite: bool,
    pub jobs: Option<usize>,
    pub show_progress: bool,
}

fn resolve_spec_and_quality(
    target_format: &str,
    quality: Option<u8>,
    lossless: bool,
) -> Result<(FormatSpec, Option<u8>)> {
    let spec = resolve_spec(target_format)?;

    if lossless && !spec.supports_lossless {
        bail!("Format '{target_format}' does not support lossless mode.");
    }

    let effective_quality = if spec.supports_quality {
        let q = quality.or(spec.default_quality);
        if let Some(value) = q {
            if !(1..=100).contains(&value) {
                bail!("Quality must be between 1 and 100, got {value}.");
            }
        }
        q
    } else {
        None
    };

    Ok((spec, effective_quality))
}

fn composite_onto_white(img: &DynamicImage) -> RgbImage {
    let rgba = img.to_rgba8();
    let (w, h) = rgba.dimensions();
    let mut out = RgbImage::new(w, h);
    for (x, y, px) in rgba.enumerate_pixels() {
        let alpha = px[3] as u32;
        let inv = 255 - alpha;
        let r = ((px[0] as u32 * alpha + 255 * inv + 127) / 255) as u8;
        let g = ((px[1] as u32 * alpha + 255 * inv + 127) / 255) as u8;
        let b = ((px[2] as u32 * alpha + 255 * inv + 127) / 255) as u8;
        out.put_pixel(x, y, Rgb([r, g, b]));
    }
    out
}

fn decode_with_exif_orientation(source: &Path) -> Result<DynamicImage> {
    let reader = ImageReader::open(source)
        .with_context(|| format!("Failed to open '{}'", source.display()))?
        .with_guessed_format()
        .with_context(|| format!("Failed to detect format for '{}'", source.display()))?;

    let mut decoder = reader
        .into_decoder()
        .with_context(|| format!("Failed to decode '{}'", source.display()))?;

    let orientation = decoder.orientation().unwrap_or(Orientation::NoTransforms);
    let mut img = DynamicImage::from_decoder(decoder)
        .with_context(|| format!("Failed to read image data from '{}'", source.display()))?;
    img.apply_orientation(orientation);
    Ok(img)
}

/// Write through a unique temporary file so an interrupted run never leaves a partial target
/// or blocks future retries with a stale `.part` filename.
fn write_atomic(target: &Path, bytes: &[u8]) -> Result<()> {
    let file_name = target
        .file_name()
        .map(|n| n.to_string_lossy())
        .unwrap_or_default();
    let pid = std::process::id();
    let seq = TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let temp = target.with_file_name(format!(".{file_name}.{pid}.{seq}.part"));
    let mut guard = TempFileGuard::new(temp.clone());

    let mut file = File::options()
        .write(true)
        .create_new(true)
        .open(&temp)
        .with_context(|| format!("Failed to create '{}'", temp.display()))?;
    let written = file.write_all(bytes).and_then(|_| file.flush());
    drop(file);

    if let Err(err) = written.and_then(|_| fs::rename(&temp, target)) {
        drop(guard);
        return Err(err).with_context(|| format!("Failed to write '{}'", target.display()));
    }
    guard.disarm();
    Ok(())
}

fn target_path(source: &Path, output_dir: Option<&Path>, extension: &str) -> PathBuf {
    let dest_dir = output_dir
        .or_else(|| source.parent())
        .unwrap_or_else(|| Path::new("."));
    let stem = source
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("output");
    dest_dir.join(format!("{stem}.{extension}"))
}

fn encode_image(
    img: &DynamicImage,
    target: &Path,
    spec: FormatSpec,
    effective_quality: Option<u8>,
    lossless: bool,
) -> Result<()> {
    match spec.target {
        TargetFormat::Jpg => {
            let rgb = if img.color().has_alpha() {
                composite_onto_white(img)
            } else {
                img.to_rgb8()
            };
            let quality = effective_quality.unwrap_or(95);
            let mut bytes = Vec::new();
            JpegEncoder::new_with_quality(&mut bytes, quality)
                .encode_image(&rgb)
                .with_context(|| format!("Failed to encode JPEG '{}'", target.display()))?;
            write_atomic(target, &bytes)?;
        }
        TargetFormat::Webp => {
            let (width, height) = (img.width(), img.height());
            let encoded = if img.color().has_alpha() {
                let rgba = img.to_rgba8();
                let encoder = webp::Encoder::from_rgba(&rgba, width, height);
                if lossless {
                    encoder.encode_lossless()
                } else {
                    encoder.encode(effective_quality.unwrap_or(90) as f32)
                }
            } else {
                let rgb = img.to_rgb8();
                let encoder = webp::Encoder::from_rgb(&rgb, width, height);
                if lossless {
                    encoder.encode_lossless()
                } else {
                    encoder.encode(effective_quality.unwrap_or(90) as f32)
                }
            };
            write_atomic(target, &encoded)?;
        }
        TargetFormat::Png => {
            let mut bytes = Cursor::new(Vec::new());
            img.write_to(&mut bytes, ImageFormat::Png)
                .with_context(|| format!("Failed to encode PNG '{}'", target.display()))?;
            write_atomic(target, bytes.get_ref())?;
        }
    }
    Ok(())
}

fn convert_one_resolved(
    source: &Path,
    spec: FormatSpec,
    effective_quality: Option<u8>,
    lossless: bool,
    output_dir: Option<&Path>,
    dry_run: bool,
    clear_original: bool,
    overwrite: bool,
) -> FileConversionResult {
    let ext = source
        .extension()
        .and_then(|e| e.to_str())
        .map(|e| e.to_ascii_lowercase())
        .unwrap_or_default();

    if spec.skip_extensions.iter().any(|&s| s == ext) {
        return FileConversionResult {
            source: source.to_path_buf(),
            target: None,
            status: ConversionStatus::Skipped,
            message: format!("Already {}", spec.display_name),
            source_bytes: 0,
            target_bytes: 0,
        };
    }

    let target = target_path(source, output_dir, spec.extension);

    if !overwrite && target.exists() {
        return FileConversionResult {
            source: source.to_path_buf(),
            target: Some(target),
            status: ConversionStatus::Skipped,
            message: "Target already exists (use --overwrite to replace)".to_string(),
            source_bytes: 0,
            target_bytes: 0,
        };
    }

    if dry_run {
        return FileConversionResult {
            source: source.to_path_buf(),
            target: Some(target),
            status: ConversionStatus::Converted,
            message: "dry-run".to_string(),
            source_bytes: 0,
            target_bytes: 0,
        };
    }

    let outcome: Result<(u64, u64)> = (|| {
        // Read source size before potential move to safe_to_delete.
        let source_bytes = fs::metadata(source)?.len();
        if let Some(parent) = target.parent().filter(|p| !p.as_os_str().is_empty()) {
            fs::create_dir_all(parent)?;
        }

        let img = decode_with_exif_orientation(source)?;
        encode_image(&img, &target, spec, effective_quality, lossless)?;

        let target_bytes = fs::metadata(&target)?.len();

        if clear_original {
            let src_canon = fs::canonicalize(source).ok();
            let dst_canon = fs::canonicalize(&target).ok();
            if src_canon.is_none() || src_canon != dst_canon {
                move_to_safe_delete(source, None)?;
            }
        }

        Ok((source_bytes, target_bytes))
    })();

    match outcome {
        Ok((source_bytes, target_bytes)) => FileConversionResult {
            source: source.to_path_buf(),
            target: Some(target),
            status: ConversionStatus::Converted,
            message: String::new(),
            source_bytes,
            target_bytes,
        },
        Err(err) => FileConversionResult {
            source: source.to_path_buf(),
            target: None,
            status: ConversionStatus::Failed,
            message: format!("{err:#}"),
            source_bytes: 0,
            target_bytes: 0,
        },
    }
}

/// Convert a single image file to `target_format`.
pub fn convert_image(
    source: &Path,
    target_format: &str,
    opts: &ConvertOptions,
) -> Result<FileConversionResult> {
    let (spec, effective_quality) =
        resolve_spec_and_quality(target_format, opts.quality, opts.lossless)?;
    Ok(convert_one_resolved(
        source,
        spec,
        effective_quality,
        opts.lossless,
        opts.output_dir.as_deref(),
        opts.dry_run,
        opts.clear_original,
        opts.overwrite,
    ))
}

fn run_parallel_tasks(
    tasks: Vec<(PathBuf, Option<PathBuf>)>,
    spec: FormatSpec,
    effective_quality: Option<u8>,
    opts: &ConvertOptions,
    root_dir: Option<&Path>,
) -> Result<BatchConversionResult> {
    if let Some(jobs) = opts.jobs {
        if jobs == 0 {
            bail!("--jobs must be at least 1.");
        }
    }

    let progress = if opts.show_progress && !opts.dry_run && tasks.len() > 1 {
        let pb = ProgressBar::new(tasks.len() as u64);
        let style = ProgressStyle::with_template(
            "{spinner:.green} [{bar:32.cyan/blue}] {pos}/{len} ({eta})",
        )
        .unwrap_or_else(|_| ProgressStyle::default_bar())
        .progress_chars("=> ");
        pb.set_style(style);
        Some(pb)
    } else {
        None
    };

    // Prevent two sources with the same stem (e.g. photo.jpg + photo.png) from targeting one file.
    // Lowercased because Windows NTFS is case-insensitive.
    let mut claimed = HashSet::new();
    let collisions: Vec<bool> = tasks
        .iter()
        .map(|(source, out)| {
            let ext = source
                .extension()
                .and_then(|e| e.to_str())
                .map(|e| e.to_ascii_lowercase())
                .unwrap_or_default();
            if spec.skip_extensions.iter().any(|&s| s == ext) {
                return false;
            }
            let target = target_path(source, out.as_deref(), spec.extension);
            !claimed.insert(target.to_string_lossy().to_ascii_lowercase())
        })
        .collect();

    let execute = || -> Vec<FileConversionResult> {
        tasks
            .par_iter()
            .zip(collisions.par_iter())
            .map(|((source, per_file_out), &collides)| {
                if is_cancelled() {
                    if let Some(pb) = &progress {
                        pb.inc(1);
                    }
                    return FileConversionResult {
                        source: source.clone(),
                        target: None,
                        status: ConversionStatus::Skipped,
                        message: "cancelled".to_string(),
                        source_bytes: 0,
                        target_bytes: 0,
                    };
                }
                if collides {
                    if let Some(pb) = &progress {
                        pb.inc(1);
                    }
                    return FileConversionResult {
                        source: source.clone(),
                        target: None,
                        status: ConversionStatus::Skipped,
                        message: "Another source has the same target name".to_string(),
                        source_bytes: 0,
                        target_bytes: 0,
                    };
                }
                let result = convert_one_resolved(
                    source,
                    spec,
                    effective_quality,
                    opts.lossless,
                    per_file_out.as_deref(),
                    opts.dry_run,
                    false,
                    opts.overwrite,
                );
                if let Some(pb) = &progress {
                    pb.inc(1);
                }
                result
            })
            .collect()
    };

    let results = match opts.jobs {
        Some(jobs) => rayon::ThreadPoolBuilder::new()
            .num_threads(jobs)
            .build()
            .context("Failed to initialize worker thread pool")?
            .install(execute),
        None => execute(),
    };

    if let Some(pb) = progress {
        pb.finish_and_clear();
    }

    if !opts.dry_run && opts.clear_original {
        let to_move: Vec<PathBuf> = results
            .iter()
            .filter(|r| r.status == ConversionStatus::Converted && !r.is_dry_run())
            .filter_map(|r| {
                let target = r.target.as_ref()?;
                let src_canon = fs::canonicalize(&r.source).ok();
                let dst_canon = fs::canonicalize(target).ok();
                if src_canon.is_none() || src_canon != dst_canon {
                    Some(r.source.clone())
                } else {
                    None
                }
            })
            .collect();
        move_many_to_safe_delete(&to_move, root_dir)?;
    }

    Ok(BatchConversionResult { results })
}

/// Convert an explicit list of image files in parallel.
pub fn convert_files(
    sources: &[PathBuf],
    target_format: &str,
    opts: &ConvertOptions,
) -> Result<BatchConversionResult> {
    let (spec, effective_quality) =
        resolve_spec_and_quality(target_format, opts.quality, opts.lossless)?;

    let tasks = sources
        .iter()
        .map(|src| (src.clone(), opts.output_dir.clone()))
        .collect();

    run_parallel_tasks(tasks, spec, effective_quality, opts, None)
}

/// Convert all supported images in `directory` in parallel.
pub fn convert_directory(
    directory: &Path,
    target_format: &str,
    recursive: bool,
    opts: &ConvertOptions,
) -> Result<BatchConversionResult> {
    let (spec, effective_quality) =
        resolve_spec_and_quality(target_format, opts.quality, opts.lossless)?;
    let images = list_images(directory, recursive)?;

    let tasks = images
        .into_iter()
        .map(|image_path| {
            let per_file_out = match (&opts.output_dir, recursive) {
                (Some(out), true) => {
                    let rel_parent = image_path
                        .strip_prefix(directory)
                        .ok()
                        .and_then(|p| p.parent())
                        .unwrap_or_else(|| Path::new(""));
                    Some(out.join(rel_parent))
                }
                (Some(out), false) => Some(out.clone()),
                (None, _) => None,
            };
            (image_path, per_file_out)
        })
        .collect();

    run_parallel_tasks(tasks, spec, effective_quality, opts, Some(directory))
}

#[cfg(test)]
mod tests {
    use super::*;
    use image::{Rgba, RgbaImage};
    use tempfile::tempdir;

    fn make_rgba_png(path: &Path, w: u32, h: u32) {
        let mut img = RgbaImage::new(w, h);
        for (x, y, px) in img.enumerate_pixels_mut() {
            let alpha = if x < w / 2 { 0 } else { 255 };
            *px = Rgba([(x * 20 % 255) as u8, (y * 20 % 255) as u8, 120, alpha]);
        }
        img.save(path).unwrap();
    }

    #[test]
    fn converts_rgba_png_to_jpg_with_white_background() {
        let dir = tempdir().unwrap();
        let src = dir.path().join("alpha.png");
        make_rgba_png(&src, 16, 16);

        let opts = ConvertOptions {
            quality: Some(90),
            ..Default::default()
        };
        let res = convert_image(&src, "jpg", &opts).unwrap();
        assert_eq!(res.status, ConversionStatus::Converted);
        let out_path = res.target.unwrap();
        let decoded = image::open(&out_path).unwrap().to_rgb8();
        let bg = decoded.get_pixel(0, 0);
        assert!(bg[0] > 240 && bg[1] > 240 && bg[2] > 240);
    }

    #[test]
    fn converts_png_to_webp_lossy_and_lossless() {
        let dir = tempdir().unwrap();
        let src = dir.path().join("sample.png");
        make_rgba_png(&src, 24, 24);

        let lossy = convert_image(
            &src,
            "webp",
            &ConvertOptions {
                quality: Some(85),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(lossy.status, ConversionStatus::Converted);
        assert!(lossy.target_bytes > 0);
        assert!(lossy.source_bytes > 0);

        let out_dir = dir.path().join("lossless");
        let lossless = convert_image(
            &src,
            "webp",
            &ConvertOptions {
                lossless: true,
                output_dir: Some(out_dir),
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(lossless.status, ConversionStatus::Converted);
        assert!(lossless.target.unwrap().exists());
    }

    #[test]
    fn rejects_invalid_lossless_and_quality() {
        let dir = tempdir().unwrap();
        let src = dir.path().join("a.png");
        make_rgba_png(&src, 4, 4);

        assert!(convert_image(
            &src,
            "jpg",
            &ConvertOptions {
                lossless: true,
                ..Default::default()
            }
        )
        .is_err());

        assert!(convert_image(
            &src,
            "webp",
            &ConvertOptions {
                quality: Some(120),
                ..Default::default()
            }
        )
        .is_err());
    }

    #[test]
    fn batch_conversion_supports_jobs_and_preserves_subdirs() {
        let dir = tempdir().unwrap();
        let sub = dir.path().join("nested");
        fs::create_dir(&sub).unwrap();
        make_rgba_png(&dir.path().join("one.png"), 10, 10);
        make_rgba_png(&sub.join("two.png"), 10, 10);

        let out = dir.path().join("out");
        let opts = ConvertOptions {
            output_dir: Some(out.clone()),
            jobs: Some(2),
            ..Default::default()
        };
        let batch = convert_directory(dir.path(), "webp", true, &opts).unwrap();
        assert_eq!(batch.converted_count(), 2);
        assert_eq!(batch.failed_count(), 0);
        assert!(out.join("one.webp").exists());
        assert!(out.join("nested").join("two.webp").exists());
    }

    #[test]
    fn same_stem_sources_do_not_share_a_target() {
        let dir = tempdir().unwrap();
        make_rgba_png(&dir.path().join("photo.png"), 8, 8);
        make_rgba_png(&dir.path().join("photo.tiff"), 8, 8);

        let batch =
            convert_directory(dir.path(), "webp", false, &ConvertOptions::default()).unwrap();
        assert_eq!(batch.converted_count(), 1);
        assert_eq!(batch.skipped_count(), 1);
        assert!(dir.path().join("photo.webp").exists());
        let leftover_parts = fs::read_dir(dir.path())
            .unwrap()
            .filter_map(|e| e.ok())
            .any(|e| e.file_name().to_string_lossy().ends_with(".part"));
        assert!(!leftover_parts);
    }

    #[test]
    fn dry_run_writes_nothing() {
        let dir = tempdir().unwrap();
        let src = dir.path().join("dry.png");
        make_rgba_png(&src, 8, 8);

        let res = convert_image(
            &src,
            "webp",
            &ConvertOptions {
                dry_run: true,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(res.status, ConversionStatus::Converted);
        assert!(res.is_dry_run());
        assert!(!dir.path().join("dry.webp").exists());
    }

    #[test]
    fn skips_existing_target_unless_overwrite_is_set() {
        let dir = tempdir().unwrap();
        let src = dir.path().join("photo.png");
        make_rgba_png(&src, 12, 12);
        let existing = dir.path().join("photo.webp");
        fs::write(&existing, b"existing-data").unwrap();

        let skipped = convert_image(&src, "webp", &ConvertOptions::default()).unwrap();
        assert_eq!(skipped.status, ConversionStatus::Skipped);
        assert_eq!(fs::read(&existing).unwrap(), b"existing-data");

        let replaced = convert_image(
            &src,
            "webp",
            &ConvertOptions {
                overwrite: true,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(replaced.status, ConversionStatus::Converted);
        assert_ne!(fs::read(&existing).unwrap(), b"existing-data");
    }

    #[test]
    fn clear_original_moves_source_to_safe_to_delete() {
        let dir = tempdir().unwrap();
        let src = dir.path().join("move_me.png");
        make_rgba_png(&src, 10, 10);

        let res = convert_image(
            &src,
            "webp",
            &ConvertOptions {
                clear_original: true,
                ..Default::default()
            },
        )
        .unwrap();
        assert_eq!(res.status, ConversionStatus::Converted);
        assert!(!src.exists());
        assert!(dir.path().join("move_me.webp").exists());
        assert!(dir.path().join("icli_archive").join("move_me.png").exists());
    }
}
