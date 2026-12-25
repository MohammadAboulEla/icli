//! Image conversion CLI commands.

use std::path::PathBuf;

use anyhow::{bail, Result};
use clap::Args;
use owo_colors::OwoColorize;

use crate::config::{DEFAULT_JPG_QUALITY, DEFAULT_WEBP_QUALITY};
use crate::core::converter::{
    convert_directory, convert_files, convert_image, BatchConversionResult, ConversionStatus,
    ConvertOptions, FileConversionResult,
};
use crate::core::explorer::get_selected_files;
use crate::core::files::resolve_image_path;

const CONVERT_EXAMPLES: &str = "\
Examples:
  icli convert webp                                   # Convert all images in current folder
  icli convert jpg -n photo -q 90                     # Convert one image with quality 90
  icli convert webp -s -q 100                         # Convert selected file(s) in Explorer
  icli convert webp -d ./photos -o ./out -r --dry-run # Preview recursive batch conversion";

const JPG_EXAMPLES: &str = "\
Examples:
  icli jpg photo                        # Convert photo.* in current folder to JPG
  icli jpg -s -q 90                     # Convert selected file(s) in Explorer
  icli jpg -a -d ./photos -o ./out -r   # Convert all images recursively into ./out
  icli jpg photo.png -d ./photos -q 90  # Convert a specific file with quality 90";

const WEBP_EXAMPLES: &str = "\
Examples:
  icli webp photo                        # Convert photo.* with default quality (90)
  icli webp -s -q 100                    # Convert selected file(s) in Explorer
  icli webp -a -q 85 -d ./photos -r      # Convert all images recursively into WEBP
  icli webp photo --lossless             # Convert with true lossless compression
  icli webp photo -q 80 -d ./photos      # Convert with quality 80 in ./photos";

#[derive(Debug, Args)]
#[command(after_help = CONVERT_EXAMPLES)]
pub struct ConvertArgs {
    /// Target format (jpg, jpeg, webp, png).
    pub fmt: String,

    /// Single image name or stem to convert.
    #[arg(short = 'n', long)]
    pub name: Option<String>,

    /// Convert currently selected file(s) in File Explorer.
    #[arg(short = 's', long)]
    pub selected: bool,

    /// Directory containing images (defaults to current directory).
    #[arg(short = 'd', long = "dir")]
    pub directory: Option<PathBuf>,

    /// Output quality (1-100).
    #[arg(short = 'q', long)]
    pub quality: Option<u8>,

    /// Use lossless compression (WEBP only).
    #[arg(long)]
    pub lossless: bool,

    /// Directory to write converted images.
    #[arg(short = 'o', long = "output")]
    pub output_dir: Option<PathBuf>,

    /// Process subdirectories recursively.
    #[arg(short = 'r', long)]
    pub recursive: bool,

    /// Move source image to a safe_to_delete folder after conversion.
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

    /// Show space saved after conversion.
    #[arg(long)]
    pub stats: bool,
}

#[derive(Debug, Args)]
#[command(after_help = JPG_EXAMPLES)]
pub struct JpgArgs {
    /// Image name or stem to convert.
    pub name: Option<String>,

    /// Convert all images in the directory.
    #[arg(short = 'a', long = "all")]
    pub all_images: bool,

    /// Convert currently selected file(s) in File Explorer.
    #[arg(short = 's', long)]
    pub selected: bool,

    /// Directory containing images (defaults to current directory).
    #[arg(short = 'd', long = "dir")]
    pub directory: Option<PathBuf>,

    /// Output JPG quality (1-100).
    #[arg(short = 'q', long, default_value_t = DEFAULT_JPG_QUALITY)]
    pub quality: u8,

    /// Output directory.
    #[arg(short = 'o', long = "output")]
    pub output_dir: Option<PathBuf>,

    /// Process subdirectories recursively (with --all).
    #[arg(short = 'r', long)]
    pub recursive: bool,

    /// Move source image to a safe_to_delete folder after conversion.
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

    /// Show space saved after conversion.
    #[arg(long)]
    pub stats: bool,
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

    /// Output WEBP quality (1-100).
    #[arg(short = 'q', long, default_value_t = DEFAULT_WEBP_QUALITY)]
    pub quality: u8,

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

    /// Move source image to a safe_to_delete folder after conversion.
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

    /// Show space saved after conversion.
    #[arg(long)]
    pub stats: bool,
}

fn file_name(path: &std::path::Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string())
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

fn format_bytes(size: u64) -> String {
    let mut value = size as f64;
    for unit in ["B", "KB", "MB", "GB"] {
        if value < 1024.0 || unit == "GB" {
            return if unit == "B" {
                format!("{size} B")
            } else {
                format!("{value:.1} {unit}")
            };
        }
        value /= 1024.0;
    }
    format!("{value:.1} GB")
}

fn print_savings(source_bytes: u64, target_bytes: u64) {
    if source_bytes == 0 {
        return;
    }
    let sizes = format!("[{} -> {}]", format_bytes(source_bytes), format_bytes(target_bytes));
    if source_bytes >= target_bytes {
        let diff = source_bytes - target_bytes;
        let pct = diff as f64 / source_bytes as f64 * 100.0;
        println!(
            "{} {} ({pct:.1}%) {sizes}",
            "Saved:".cyan(),
            format_bytes(diff)
        );
    } else {
        let diff = target_bytes - source_bytes;
        let pct = diff as f64 / source_bytes as f64 * 100.0;
        println!(
            "{} +{} (+{pct:.1}%) {sizes}",
            "Size increased:".yellow(),
            format_bytes(diff)
        );
    }
}

fn print_failed_files(batch: &BatchConversionResult) {
    println!("{}", "Failed files:".red().bold());
    for result in &batch.results {
        if result.status == ConversionStatus::Failed {
            println!("  - {} ({})", result.source.display(), result.message);
        }
    }
}

fn execute_single(fmt: &str, name: &str, dir: &std::path::Path, opts: &ConvertOptions, stats: bool) -> Result<()> {
    let source = resolve_image_path(dir, name)?;
    let result = convert_image(&source, fmt, opts)?;
    print_single_result(&result);
    if stats && !opts.dry_run && result.status == ConversionStatus::Converted {
        print_savings(result.source_bytes, result.target_bytes);
    }
    if result.status == ConversionStatus::Failed {
        bail!("Conversion failed.");
    }
    Ok(())
}

fn execute_selected(fmt: &str, dir: Option<&std::path::Path>, opts: &ConvertOptions, stats: bool) -> Result<()> {
    let selected = get_selected_files(dir, true)?;
    let batch = convert_files(&selected, fmt, opts)?;
    print_batch_summary(&batch, opts.dry_run);
    if stats && !opts.dry_run && batch.converted_count() > 0 {
        print_savings(batch.total_source_bytes(), batch.total_target_bytes());
    }
    if batch.failed_count() > 0 {
        print_failed_files(&batch);
        bail!("One or more conversions failed.");
    }
    Ok(())
}

fn execute_batch(fmt: &str, dir: &std::path::Path, recursive: bool, opts: &ConvertOptions, stats: bool) -> Result<()> {
    let batch = convert_directory(dir, fmt, recursive, opts)?;
    print_batch_summary(&batch, opts.dry_run);
    if stats && !opts.dry_run && batch.converted_count() > 0 {
        print_savings(batch.total_source_bytes(), batch.total_target_bytes());
    }
    if batch.failed_count() > 0 {
        print_failed_files(&batch);
        bail!("One or more conversions failed.");
    }
    Ok(())
}

pub fn run_convert(args: ConvertArgs) -> Result<()> {
    if args.selected && args.name.is_some() {
        bail!("Cannot use --selected together with --name.");
    }

    let opts = ConvertOptions {
        quality: args.quality,
        lossless: args.lossless,
        output_dir: args.output_dir,
        dry_run: args.dry_run,
        clear_original: args.clear_original,
        overwrite: args.overwrite,
        jobs: args.jobs,
        show_progress: true,
    };

    if args.selected {
        execute_selected(&args.fmt, args.directory.as_deref(), &opts, args.stats)
    } else if let Some(name) = args.name.as_deref() {
        let dir = args.directory.unwrap_or_else(|| PathBuf::from("."));
        execute_single(&args.fmt, name, &dir, &opts, args.stats)
    } else {
        let dir = args.directory.unwrap_or_else(|| PathBuf::from("."));
        execute_batch(&args.fmt, &dir, args.recursive, &opts, args.stats)
    }
}

pub fn run_jpg(args: JpgArgs) -> Result<()> {
    let chosen = usize::from(args.name.is_some())
        + usize::from(args.selected)
        + usize::from(args.all_images);
    if chosen > 1 {
        bail!("Choose only one target: an image name, --selected, or --all.");
    }

    let opts = ConvertOptions {
        quality: Some(args.quality),
        lossless: false,
        output_dir: args.output_dir,
        dry_run: args.dry_run,
        clear_original: args.clear_original,
        overwrite: args.overwrite,
        jobs: args.jobs,
        show_progress: true,
    };

    if args.all_images {
        let dir = args.directory.unwrap_or_else(|| PathBuf::from("."));
        execute_batch("jpg", &dir, args.recursive, &opts, args.stats)
    } else if args.selected {
        execute_selected("jpg", args.directory.as_deref(), &opts, args.stats)
    } else {
        let dir = args.directory.unwrap_or_else(|| PathBuf::from("."));
        let name = args.name.as_deref().unwrap_or("img");
        execute_single("jpg", name, &dir, &opts, args.stats)
    }
}

pub fn run_webp(args: WebpArgs) -> Result<()> {
    let chosen = usize::from(args.name.is_some())
        + usize::from(args.selected)
        + usize::from(args.all_images);
    if chosen > 1 {
        bail!("Choose only one target: an image name, --selected, or --all.");
    }

    let opts = ConvertOptions {
        quality: Some(args.quality),
        lossless: args.lossless,
        output_dir: args.output_dir,
        dry_run: args.dry_run,
        clear_original: args.clear_original,
        overwrite: args.overwrite,
        jobs: args.jobs,
        show_progress: true,
    };

    if args.all_images {
        let dir = args.directory.unwrap_or_else(|| PathBuf::from("."));
        execute_batch("webp", &dir, args.recursive, &opts, args.stats)
    } else if args.selected {
        execute_selected("webp", args.directory.as_deref(), &opts, args.stats)
    } else {
        let dir = args.directory.unwrap_or_else(|| PathBuf::from("."));
        let name = args.name.as_deref().unwrap_or("img");
        execute_single("webp", name, &dir, &opts, args.stats)
    }
}
