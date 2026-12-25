//! Image conversion CLI commands.

use std::path::PathBuf;

use anyhow::{bail, Result};
use clap::Args;
use owo_colors::OwoColorize;

use crate::config::{resolve_spec, FormatSpec, DEFAULT_WEBP_QUALITY, WEBP_SPEC};
use crate::core::converter::{
    convert_directory, convert_files, convert_image, BatchConversionResult, ConversionStatus,
    ConvertOptions, FileConversionResult,
};
use crate::core::explorer::get_selected_files;
use crate::core::files::resolve_image_path;
use crate::core::user_config::{load_config, resolve_stats};
use crate::ui::{file_name, print_failed_files, print_savings};

const IMG_EXAMPLES: &str = "\
Examples:
  icli img photo                                # Convert photo.* to WEBP (default)
  icli img -s -q 100                            # Convert selected file(s) in Explorer
  icli img -a -f jpg -q 90                      # Convert all images in current folder to JPG
  icli img -a -d ./photos -o ./out -r -c --stats # Convert recursively and archive originals
  icli img photo -f png --dry-run               # Preview converting photo.* to PNG";

const WEBP_EXAMPLES: &str = "\
Examples:
  icli webp photo                        # Convert photo.* with default quality (90)
  icli webp -s -q 100                    # Convert selected file(s) in Explorer
  icli webp -a -q 85 -d ./photos -r      # Convert all images recursively into WEBP
  icli webp photo --lossless             # Convert with true lossless compression
  icli webp photo -q 80 -d ./photos      # Convert with quality 80 in ./photos";

#[derive(Debug, Args)]
#[command(after_help = IMG_EXAMPLES)]
pub struct ImgArgs {
    /// Image name or stem to convert.
    pub name: Option<String>,

    /// Convert all images in the directory.
    #[arg(short = 'a', long = "all")]
    pub all_images: bool,

    /// Convert currently selected file(s) in File Explorer.
    #[arg(short = 's', long)]
    pub selected: bool,

    /// Target format: webp, jpg, jpeg, png (default: webp or config.toml).
    #[arg(short = 'f', long = "format")]
    pub format: Option<String>,

    /// Output quality (1-100; default 90 WEBP, 95 JPG).
    #[arg(short = 'q', long)]
    pub quality: Option<u8>,

    /// Use lossless compression (WEBP only).
    #[arg(long)]
    pub lossless: bool,

    /// Directory containing images (defaults to current directory).
    #[arg(short = 'd', long = "dir")]
    pub directory: Option<PathBuf>,

    /// Output directory.
    #[arg(short = 'o', long = "output")]
    pub output_dir: Option<PathBuf>,

    /// Process subdirectories recursively (with --all).
    #[arg(short = 'r', long)]
    pub recursive: bool,

    /// Move source image to an icli_archive folder after conversion.
    #[arg(short = 'c', long = "clear-original")]
    pub clear_original: bool,

    /// Overwrite existing target files.
    #[arg(long)]
    pub overwrite: bool,

    /// Number of worker threads for batch conversion (defaults to all CPU cores).
    #[arg(short = 'j', long)]
    pub jobs: Option<usize>,

    /// Preview changes without writing files.
    #[arg(long)]
    pub dry_run: bool,

    /// Show space saved after conversion (enabled by default).
    #[arg(long, conflicts_with = "no_stats")]
    pub stats: bool,

    /// Hide space-saved statistics.
    #[arg(long = "no-stats")]
    pub no_stats: bool,
}

#[derive(Debug, Args)]
#[command(after_help = WEBP_EXAMPLES)]
pub struct WebpArgs {
    /// Image name or stem to convert.
    pub name: Option<String>,

    /// Convert all images in the directory.
    #[arg(short = 'a', long = "all")]
    pub all_images: bool,

    /// Convert currently selected file(s) in File Explorer.
    #[arg(short = 's', long)]
    pub selected: bool,

    /// Output WEBP quality (1-100; default: 90 or config.toml).
    #[arg(short = 'q', long)]
    pub quality: Option<u8>,

    /// Use lossless compression (WEBP only).
    #[arg(long)]
    pub lossless: bool,

    /// Directory containing images (defaults to current directory).
    #[arg(short = 'd', long = "dir")]
    pub directory: Option<PathBuf>,

    /// Output directory.
    #[arg(short = 'o', long = "output")]
    pub output_dir: Option<PathBuf>,

    /// Process subdirectories recursively (with --all).
    #[arg(short = 'r', long)]
    pub recursive: bool,

    /// Move source image to an icli_archive folder after conversion.
    #[arg(short = 'c', long = "clear-original")]
    pub clear_original: bool,

    /// Overwrite existing target files.
    #[arg(long)]
    pub overwrite: bool,

    /// Number of worker threads for batch conversion (defaults to all CPU cores).
    #[arg(short = 'j', long)]
    pub jobs: Option<usize>,

    /// Preview changes without writing files.
    #[arg(long)]
    pub dry_run: bool,

    /// Show space saved after conversion (enabled by default).
    #[arg(long, conflicts_with = "no_stats")]
    pub stats: bool,

    /// Hide space-saved statistics.
    #[arg(long = "no-stats")]
    pub no_stats: bool,
}

fn print_single_result(result: &FileConversionResult) {
    match result.status {
        ConversionStatus::Converted => {
            let prefix = if result.is_dry_run() {
                format!("{} ", "[dry-run]".yellow())
            } else {
                String::new()
            };
            let target_name = result
                .target
                .as_deref()
                .map(file_name)
                .unwrap_or_default();
            println!(
                "{prefix}{} {} -> {target_name}",
                "Converted:".green(),
                file_name(&result.source)
            );
        }
        ConversionStatus::Skipped => {
            println!(
                "{} {} ({})",
                "Skipped:".dimmed(),
                file_name(&result.source),
                result.message
            );
        }
        ConversionStatus::Failed => {
            println!(
                "{} {} ({})",
                "Failed:".red(),
                file_name(&result.source),
                result.message
            );
        }
    }
}

fn print_batch_summary(batch: &BatchConversionResult, dry_run: bool) {
    for result in &batch.results {
        print_single_result(result);
    }
    let label = if dry_run { "Would convert" } else { "Converted" };
    println!(
        "{} {} | Skipped: {} | Failed: {}",
        format!("{label}:").bold(),
        batch.converted_count(),
        batch.skipped_count(),
        batch.failed_count()
    );
}

fn execute_single(
    fmt: &str,
    name: &str,
    dir: &std::path::Path,
    opts: &ConvertOptions,
    stats: bool,
    json: bool,
    cmd_name: &str,
) -> Result<()> {
    let source = resolve_image_path(dir, name)?;
    let result = convert_image(&source, fmt, opts)?;
    if json {
        let payload = serde_json::json!({
            "command": cmd_name,
            "dry_run": opts.dry_run,
            "converted": usize::from(result.status == ConversionStatus::Converted),
            "skipped": usize::from(result.status == ConversionStatus::Skipped),
            "failed": usize::from(result.status == ConversionStatus::Failed),
            "source_bytes": result.source_bytes,
            "target_bytes": result.target_bytes,
            "files": [&result],
        });
        println!("{}", serde_json::to_string_pretty(&payload)?);
    } else {
        print_single_result(&result);
        if stats && !opts.dry_run && result.status == ConversionStatus::Converted {
            print_savings(result.source_bytes, result.target_bytes);
        }
    }
    if result.status == ConversionStatus::Failed {
        bail!("Conversion failed.");
    }
    Ok(())
}

fn emit_convert_batch_json(cmd_name: &str, dry_run: bool, batch: &BatchConversionResult) -> Result<()> {
    let payload = serde_json::json!({
        "command": cmd_name,
        "dry_run": dry_run,
        "converted": batch.converted_count(),
        "skipped": batch.skipped_count(),
        "failed": batch.failed_count(),
        "source_bytes": batch.total_source_bytes(),
        "target_bytes": batch.total_target_bytes(),
        "files": batch.results,
    });
    println!("{}", serde_json::to_string_pretty(&payload)?);
    Ok(())
}

fn execute_selected(
    fmt: &str,
    dir: Option<&std::path::Path>,
    opts: &ConvertOptions,
    stats: bool,
    json: bool,
    cmd_name: &str,
) -> Result<()> {
    let selected = get_selected_files(dir, true)?;
    let batch = convert_files(&selected, fmt, opts)?;
    if json {
        emit_convert_batch_json(cmd_name, opts.dry_run, &batch)?;
        if batch.failed_count() > 0 {
            bail!("One or more conversions failed.");
        }
        return Ok(());
    }
    print_batch_summary(&batch, opts.dry_run);
    if stats && !opts.dry_run && batch.converted_count() > 0 {
        print_savings(batch.total_source_bytes(), batch.total_target_bytes());
    }
    if batch.failed_count() > 0 {
        print_failed_files(
            batch
                .results
                .iter()
                .filter(|r| r.status == ConversionStatus::Failed)
                .map(|r| (r.source.as_path(), r.message.as_str())),
        );
        bail!("One or more conversions failed.");
    }
    Ok(())
}

fn execute_batch(
    fmt: &str,
    dir: &std::path::Path,
    recursive: bool,
    opts: &ConvertOptions,
    stats: bool,
    json: bool,
    cmd_name: &str,
) -> Result<()> {
    let batch = convert_directory(dir, fmt, recursive, opts)?;
    if json {
        emit_convert_batch_json(cmd_name, opts.dry_run, &batch)?;
        if batch.failed_count() > 0 {
            bail!("One or more conversions failed.");
        }
        return Ok(());
    }
    print_batch_summary(&batch, opts.dry_run);
    if stats && !opts.dry_run && batch.converted_count() > 0 {
        print_savings(batch.total_source_bytes(), batch.total_target_bytes());
    }
    if batch.failed_count() > 0 {
        print_failed_files(
            batch
                .results
                .iter()
                .filter(|r| r.status == ConversionStatus::Failed)
                .map(|r| (r.source.as_path(), r.message.as_str())),
        );
        bail!("One or more conversions failed.");
    }
    Ok(())
}

fn print_conversion_banner(spec: FormatSpec, opts: &ConvertOptions) {
    let q_part = if opts.lossless {
        "lossless".to_string()
    } else if spec.supports_quality {
        format!(
            "quality: {}",
            opts.quality.or(spec.default_quality).unwrap_or(90)
        )
    } else {
        "lossless".to_string()
    };
    let threads = opts
        .jobs
        .map(|j| j.to_string())
        .unwrap_or_else(|| "auto".to_string());
    println!(
        "{} {} | {q_part} | threads: {threads}",
        "Converting:".cyan().bold(),
        spec.display_name
    );
}

pub fn run_img(args: ImgArgs, json: bool) -> Result<()> {
    let chosen = usize::from(args.name.is_some())
        + usize::from(args.selected)
        + usize::from(args.all_images);
    if chosen > 1 {
        bail!("Choose only one target: an image name, --selected, or --all.");
    }
    if chosen == 0 {
        bail!("Specify an image name, --selected, or --all.");
    }

    let cfg = load_config()?;
    let stats = resolve_stats(args.stats, args.no_stats, &cfg);
    let format = args
        .format
        .or(cfg.img.format)
        .unwrap_or_else(|| "webp".to_string());

    let opts = ConvertOptions {
        quality: args.quality.or(cfg.img.quality),
        lossless: args.lossless,
        output_dir: args.output_dir,
        dry_run: args.dry_run,
        clear_original: args.clear_original,
        overwrite: args.overwrite,
        jobs: args.jobs.or(cfg.img.jobs),
        show_progress: !json,
    };

    if !json {
        let spec = resolve_spec(&format)?;
        print_conversion_banner(spec, &opts);
    }

    if args.all_images {
        let dir = args.directory.unwrap_or_else(|| PathBuf::from("."));
        execute_batch(&format, &dir, args.recursive, &opts, stats, json, "img")
    } else if args.selected {
        execute_selected(&format, args.directory.as_deref(), &opts, stats, json, "img")
    } else {
        let dir = args.directory.unwrap_or_else(|| PathBuf::from("."));
        let name = args.name.as_deref().unwrap();
        execute_single(&format, name, &dir, &opts, stats, json, "img")
    }
}

pub fn run_webp(args: WebpArgs, json: bool) -> Result<()> {
    let chosen = usize::from(args.name.is_some())
        + usize::from(args.selected)
        + usize::from(args.all_images);
    if chosen > 1 {
        bail!("Choose only one target: an image name, --selected, or --all.");
    }

    let cfg = load_config()?;
    let quality = args
        .quality
        .or(cfg.webp.quality)
        .unwrap_or(DEFAULT_WEBP_QUALITY);
    let stats = resolve_stats(args.stats, args.no_stats, &cfg);

    let opts = ConvertOptions {
        quality: Some(quality),
        lossless: args.lossless,
        output_dir: args.output_dir,
        dry_run: args.dry_run,
        clear_original: args.clear_original,
        overwrite: args.overwrite,
        jobs: args.jobs.or(cfg.img.jobs),
        show_progress: !json,
    };

    if !json {
        print_conversion_banner(WEBP_SPEC, &opts);
    }

    if args.all_images {
        let dir = args.directory.unwrap_or_else(|| PathBuf::from("."));
        execute_batch("webp", &dir, args.recursive, &opts, stats, json, "webp")
    } else if args.selected {
        execute_selected("webp", args.directory.as_deref(), &opts, stats, json, "webp")
    } else {
        let dir = args.directory.unwrap_or_else(|| PathBuf::from("."));
        let name = args.name.as_deref().unwrap_or("img");
        execute_single("webp", name, &dir, &opts, stats, json, "webp")
    }
}
