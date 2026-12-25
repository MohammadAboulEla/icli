//! Video compression and trimming CLI command.

use std::path::{Path, PathBuf};

use anyhow::{bail, Result};
use clap::Args;
use owo_colors::OwoColorize;

use crate::config::{VideoProfile, DEFAULT_VIDEO_MUTE_SUFFIX, DEFAULT_VIDEO_SUFFIX};
use crate::core::converter::ConversionStatus;
use crate::core::explorer::get_selected_videos;
use crate::core::files::resolve_video_path;
use crate::core::video::{
    compress_directory, compress_files, compress_video, resolve_trim, BatchVideoResult,
    VideoFileResult, VideoOptions,
};

const VIDEO_EXAMPLES: &str = "\
Examples:
  icli video -s -n                             # Compress selected video(s) without audio
  icli video -s -m                             # Remove audio only (no re-encoding)
  icli video input --trim 10-20                # Trim from 10s to 20s and compress
  icli video input --from 1:10 --to 2:05       # Trim using MM:SS timestamps
  icli video input -t 42 -p small              # Trim first 42s with faster preset
  icli video -a -r -o ./out -c --stats         # Compress all recursively and move originals
  icli video input --scale 720 --dry-run       # Preview the ffmpeg command without running";

#[derive(Debug, Args)]
#[command(after_help = VIDEO_EXAMPLES)]
pub struct VideoArgs {
    /// Video name, stem, or path to compress.
    pub name: Option<String>,

    /// Compress all supported videos in the directory.
    #[arg(short = 'a', long = "all")]
    pub all_videos: bool,

    /// Compress currently selected video file(s) in File Explorer.
    #[arg(short = 's', long)]
    pub selected: bool,

    /// Profile: tiny, small, fast, balanced, high.
    #[arg(short = 'p', long, value_enum, default_value_t = VideoProfile::Tiny)]
    pub profile: VideoProfile,

    /// Override libx264 CRF quality (0-51, lower is higher quality).
    #[arg(long)]
    pub crf: Option<u8>,

    /// Override ffmpeg x264 speed preset (e.g. fast, medium, slow, veryslow).
    #[arg(long)]
    pub preset: Option<String>,

    /// Override AAC audio bitrate (e.g. 48k, 64k, 96k, 128k).
    #[arg(short = 'b', long = "audio-bitrate")]
    pub audio_bitrate: Option<String>,

    /// Remove audio track from the output video (-an).
    #[arg(short = 'n', long = "no-audio")]
    pub no_audio: bool,

    /// Remove audio only without re-encoding video (-c:v copy -an).
    #[arg(short = 'm', long)]
    pub mute: bool,

    /// Trim range shorthand: '10-20', '-42', or '10-' (supports MM:SS and HH:MM:SS).
    #[arg(long)]
    pub trim: Option<String>,

    /// Start timestamp (SS, MM:SS, or HH:MM:SS).
    #[arg(long)]
    pub from: Option<String>,

    /// End timestamp (SS, MM:SS, or HH:MM:SS).
    #[arg(long)]
    pub to: Option<String>,

    /// Maximum duration from start timestamp (SS, MM:SS, or HH:MM:SS).
    #[arg(short = 't', long = "duration")]
    pub duration: Option<String>,

    /// Max output height in pixels (downscales only, preserves aspect ratio).
    #[arg(long)]
    pub scale: Option<u32>,

    /// Output frame rate (frames per second).
    #[arg(long)]
    pub fps: Option<u32>,

    /// Suffix added to output filenames when --output is not set (default: _compressed, or _muted with --mute).
    #[arg(long)]
    pub suffix: Option<String>,

    /// Directory containing videos (defaults to current directory).
    #[arg(short = 'd', long = "dir")]
    pub directory: Option<PathBuf>,

    /// Output directory (keeps original filename with .mp4 extension).
    #[arg(short = 'o', long = "output")]
    pub output_dir: Option<PathBuf>,

    /// Process subdirectories recursively (with --all).
    #[arg(short = 'r', long)]
    pub recursive: bool,

    /// Move source video to a safe_to_delete folder after compression.
    #[arg(short = 'c', long = "clear-original")]
    pub clear_original: bool,

    /// Re-process videos even if already tagged or suffixed as compressed/muted.
    #[arg(long)]
    pub force: bool,

    /// Overwrite existing target files.
    #[arg(long)]
    pub overwrite: bool,

    /// Number of videos to process in parallel.
    #[arg(short = 'j', long, default_value_t = 1)]
    pub jobs: usize,

    /// Preview the ffmpeg command without running it.
    #[arg(long)]
    pub dry_run: bool,

    /// Show space saved after compression.
    #[arg(long)]
    pub stats: bool,
}

fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string())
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
    let sizes = format!(
        "[{} -> {}]",
        format_bytes(source_bytes),
        format_bytes(target_bytes)
    );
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

fn print_single_result(result: &VideoFileResult) {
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
                "Compressed:".green(),
                file_name(&result.source)
            );
            if let Some(cmd) = &result.command_preview {
                println!("  {}", cmd.dimmed());
            }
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

fn print_batch_summary(batch: &BatchVideoResult, dry_run: bool) {
    for result in &batch.results {
        print_single_result(result);
    }
    let label = if dry_run {
        "Would compress"
    } else {
        "Compressed"
    };
    println!(
        "{} {} | Skipped: {} | Failed: {}",
        format!("{label}:").bold(),
        batch.converted_count(),
        batch.skipped_count(),
        batch.failed_count()
    );
}

fn print_failed_files(batch: &BatchVideoResult) {
    println!("{}", "Failed files:".red().bold());
    for result in &batch.results {
        if result.status == ConversionStatus::Failed {
            println!("  - {} ({})", result.source.display(), result.message);
        }
    }
}

pub fn run_video(args: VideoArgs) -> Result<()> {
    let chosen = usize::from(args.name.is_some())
        + usize::from(args.selected)
        + usize::from(args.all_videos);
    if chosen > 1 {
        bail!("Choose only one target: a video name, --selected, or --all.");
    }
    if chosen == 0 {
        bail!("Specify a video name, --selected, or --all.");
    }

    let trim = resolve_trim(
        args.trim.as_deref(),
        args.from.as_deref(),
        args.to.as_deref(),
        args.duration.as_deref(),
    )?;

    let suffix = args.suffix.unwrap_or_else(|| {
        if args.mute {
            DEFAULT_VIDEO_MUTE_SUFFIX
        } else {
            DEFAULT_VIDEO_SUFFIX
        }
        .to_string()
    });

    let opts = VideoOptions {
        profile: args.profile,
        crf: args.crf,
        preset: args.preset,
        audio_bitrate: args.audio_bitrate,
        no_audio: args.no_audio,
        mute_only: args.mute,
        trim,
        scale: args.scale,
        fps: args.fps,
        suffix,
        output_dir: args.output_dir,
        overwrite: args.overwrite,
        clear_original: args.clear_original,
        force: args.force,
        dry_run: args.dry_run,
        jobs: args.jobs,
        show_progress: true,
    };

    if args.all_videos {
        let dir = args.directory.unwrap_or_else(|| PathBuf::from("."));
        let batch = compress_directory(&dir, args.recursive, &opts)?;
        print_batch_summary(&batch, opts.dry_run);
        if args.stats && !opts.dry_run && batch.converted_count() > 0 {
            print_savings(batch.total_source_bytes(), batch.total_target_bytes());
        }
        if batch.failed_count() > 0 {
            print_failed_files(&batch);
            bail!("One or more video compressions failed.");
        }
    } else if args.selected {
        let selected = get_selected_videos(args.directory.as_deref())?;
        let batch = compress_files(&selected, &opts, None)?;
        print_batch_summary(&batch, opts.dry_run);
        if args.stats && !opts.dry_run && batch.converted_count() > 0 {
            print_savings(batch.total_source_bytes(), batch.total_target_bytes());
        }
        if batch.failed_count() > 0 {
            print_failed_files(&batch);
            bail!("One or more video compressions failed.");
        }
    } else {
        let dir = args.directory.unwrap_or_else(|| PathBuf::from("."));
        let name = args.name.as_deref().unwrap();
        let source = resolve_video_path(&dir, name)?;
        let result = compress_video(&source, &opts)?;
        print_single_result(&result);
        if args.stats && !opts.dry_run && result.status == ConversionStatus::Converted {
            print_savings(result.source_bytes, result.target_bytes);
        }
        if result.status == ConversionStatus::Failed {
            bail!("Video compression failed.");
        }
    }

    Ok(())
}
