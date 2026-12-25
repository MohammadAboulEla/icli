//! Video compression and trimming CLI command.

use std::path::PathBuf;

use anyhow::{bail, Result};
use clap::{Args, ValueEnum};
use owo_colors::OwoColorize;

use crate::config::{HwAccel, VideoCodec, VideoProfile, DEFAULT_VIDEO_MUTE_SUFFIX, DEFAULT_VIDEO_SUFFIX};
use crate::core::converter::ConversionStatus;
use crate::core::explorer::get_selected_videos;
use crate::core::files::resolve_video_path;
use crate::core::user_config::{load_config, resolve_stats};
use crate::core::video::{
    compress_directory, compress_files, compress_video, describe_video_settings,
    is_preset_compatible, resolve_encoder, resolve_trim, BatchVideoResult, VideoFileResult,
    VideoOptions,
};
use crate::ui::{file_name, print_failed_files, print_savings};

const VIDEO_EXAMPLES: &str = "\
Examples:
  icli video -s -n                             # Compress selected video(s) without audio
  icli video -s -m                             # Remove audio only (no re-encoding)
  icli video input --trim 10-20                # Trim from 10s to 20s and compress
  icli video input --from 1:10 --to 2:05       # Trim using MM:SS timestamps
  icli video input -t 42 -p small              # Trim first 42s with faster preset
  icli video -a -r -o ./out -c --stats         # Compress all recursively and move originals
  icli video input --codec h264                # Force H.264 for maximum compatibility
  icli video input --hw cpu --codec av1        # Encode AV1 on CPU with libsvtav1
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

    /// Profile: tiny, small, fast, balanced, high (default: tiny or config.toml).
    #[arg(short = 'p', long, value_enum)]
    pub profile: Option<VideoProfile>,

    /// Video codec: hevc (default), h264, or av1.
    #[arg(long, value_enum)]
    pub codec: Option<VideoCodec>,

    /// Hardware acceleration: auto (default), nvenc, or cpu.
    #[arg(long, value_enum)]
    pub hw: Option<HwAccel>,

    /// Override CRF/CQ quality (0-51, or 0-63 for AV1; alias: --cq; lower is higher quality).
    #[arg(long, alias = "cq")]
    pub crf: Option<u8>,

    /// Override encoder speed preset (e.g. p4..p7 for NVENC, fast..veryslow for x264/x265, 0..13 for SVT-AV1).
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

    /// Move source video to an icli_archive folder after compression.
    #[arg(short = 'c', long = "clear-original")]
    pub clear_original: bool,

    /// Re-process videos even if already tagged or suffixed as compressed/muted.
    #[arg(long)]
    pub force: bool,

    /// Overwrite existing target files.
    #[arg(long)]
    pub overwrite: bool,

    /// Number of videos to process in parallel.
    #[arg(short = 'j', long)]
    pub jobs: Option<usize>,

    /// Preview the ffmpeg command without running it.
    #[arg(long)]
    pub dry_run: bool,

    /// Show space saved after compression (enabled by default).
    #[arg(long, conflicts_with = "no_stats")]
    pub stats: bool,

    /// Hide space-saved statistics.
    #[arg(long = "no-stats")]
    pub no_stats: bool,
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

fn emit_video_batch_json(dry_run: bool, batch: &BatchVideoResult) -> Result<()> {
    let payload = serde_json::json!({
        "command": "video",
        "dry_run": dry_run,
        "compressed": batch.converted_count(),
        "skipped": batch.skipped_count(),
        "failed": batch.failed_count(),
        "source_bytes": batch.total_source_bytes(),
        "target_bytes": batch.total_target_bytes(),
        "files": batch.results,
    });
    println!("{}", serde_json::to_string_pretty(&payload)?);
    Ok(())
}

pub fn run_video(args: VideoArgs, json: bool) -> Result<()> {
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

    let cfg = load_config()?;
    let profile = match args.profile {
        Some(p) => p,
        None => match cfg.video.profile.as_deref() {
            Some(s) => VideoProfile::from_str(s, true)
                .map_err(|_| anyhow::anyhow!("Invalid video.profile '{s}' in config.toml."))?,
            None => VideoProfile::Tiny,
        },
    };
    let codec = match args.codec {
        Some(c) => c,
        None => match cfg.video.codec.as_deref() {
            Some(s) => VideoCodec::from_str(s, true)
                .map_err(|_| anyhow::anyhow!("Invalid video.codec '{s}' in config.toml."))?,
            None => VideoCodec::Hevc,
        },
    };
    let hw = match args.hw {
        Some(h) => h,
        None => match cfg.video.hw.as_deref() {
            Some(s) => HwAccel::from_str(s, true)
                .map_err(|_| anyhow::anyhow!("Invalid video.hw '{s}' in config.toml."))?,
            None => HwAccel::Auto,
        },
    };
    let stats = resolve_stats(args.stats, args.no_stats, &cfg);

    let encoder = resolve_encoder(codec, hw);
    let profile_ov = cfg.video.profile_override(profile);
    let config_quality = profile_ov.and_then(|o| if encoder.is_nvenc() { o.cq } else { o.crf });
    let crf = args.crf.or(config_quality);
    let config_preset = profile_ov
        .and_then(|o| o.preset.as_deref())
        .filter(|p| is_preset_compatible(p, encoder))
        .map(str::to_string);
    let preset = args.preset.or(config_preset);
    let audio_bitrate = args
        .audio_bitrate
        .or_else(|| profile_ov.and_then(|o| o.audio_bitrate.clone()));

    let suffix = args.suffix.unwrap_or_else(|| {
        if args.mute {
            DEFAULT_VIDEO_MUTE_SUFFIX.to_string()
        } else {
            cfg.video
                .suffix
                .unwrap_or_else(|| DEFAULT_VIDEO_SUFFIX.to_string())
        }
    });

    let opts = VideoOptions {
        profile,
        codec,
        hw,
        crf,
        preset,
        audio_bitrate,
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
        jobs: args.jobs.or(cfg.video.jobs).unwrap_or(1),
        show_progress: !json,
    };

    if !json {
        let summary = describe_video_settings(&opts)?;
        println!("{} {summary}", "Encoding:".cyan().bold());
    }

    if args.all_videos {
        let dir = args.directory.unwrap_or_else(|| PathBuf::from("."));
        let batch = compress_directory(&dir, args.recursive, &opts)?;
        if json {
            emit_video_batch_json(opts.dry_run, &batch)?;
            if batch.failed_count() > 0 {
                bail!("One or more video compressions failed.");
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
            bail!("One or more video compressions failed.");
        }
    } else if args.selected {
        let selected = get_selected_videos(args.directory.as_deref())?;
        let batch = compress_files(&selected, &opts, None)?;
        if json {
            emit_video_batch_json(opts.dry_run, &batch)?;
            if batch.failed_count() > 0 {
                bail!("One or more video compressions failed.");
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
            bail!("One or more video compressions failed.");
        }
    } else {
        let dir = args.directory.unwrap_or_else(|| PathBuf::from("."));
        let name = args.name.as_deref().unwrap();
        let source = resolve_video_path(&dir, name)?;
        let result = compress_video(&source, &opts)?;
        if json {
            let payload = serde_json::json!({
                "command": "video",
                "dry_run": opts.dry_run,
                "compressed": usize::from(result.status == ConversionStatus::Converted),
                "skipped": usize::from(result.status == ConversionStatus::Skipped),
                "failed": usize::from(result.status == ConversionStatus::Failed),
                "source_bytes": result.source_bytes,
                "target_bytes": result.target_bytes,
                "files": [&result],
            });
            println!("{}", serde_json::to_string_pretty(&payload)?);
            if result.status == ConversionStatus::Failed {
                bail!("Video compression failed.");
            }
            return Ok(());
        }
        print_single_result(&result);
        if stats && !opts.dry_run && result.status == ConversionStatus::Converted {
            print_savings(result.source_bytes, result.target_bytes);
        }
        if result.status == ConversionStatus::Failed {
            bail!("Video compression failed.");
        }
    }

    Ok(())
}
