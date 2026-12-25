//! CLI command for moving already-converted original images or videos to an icli_archive folder.

use std::path::PathBuf;

use anyhow::Result;
use clap::Args;
use owo_colors::OwoColorize;

use crate::config::DEFAULT_VIDEO_SUFFIX;
use crate::core::cleaner::{
    clean_compressed_videos, clean_converted_originals, clean_rename_logs, CleanStatus,
};
use crate::ui::format_bytes;

const CLEAN_EXAMPLES: &str = "\
Examples:
  icli clean --dry-run                      # Preview originals that already have .webp copies
  icli clean -d ./photos -r --stats         # Move converted originals to icli_archive recursively
  icli clean jpg -d ./photos                # Move originals with .jpg copies to icli_archive
  icli clean video -r --stats               # Move videos with *_compressed.mp4 copies
  icli clean video --suffix _muted -r --dry-run  # Preview videos with *_muted.mp4 copies
  icli clean --logs -r --dry-run            # Preview rename log files recursively";

#[derive(Debug, Args)]
#[command(after_help = CLEAN_EXAMPLES)]
pub struct CleanArgs {
    /// Converted format to match against (jpg, jpeg, webp, png, video).
    #[arg(default_value = "webp")]
    pub fmt: String,

    /// Suffix for matched video outputs (used with 'video').
    #[arg(long, default_value = DEFAULT_VIDEO_SUFFIX)]
    pub suffix: String,

    /// Directory containing images.
    #[arg(short = 'd', long = "dir", default_value = ".")]
    pub directory: PathBuf,

    /// Scan subdirectories recursively.
    #[arg(short = 'r', long)]
    pub recursive: bool,

    /// Clean rename log files (.icli_rename_log.json, rename_log.json) instead of images.
    #[arg(long)]
    pub logs: bool,

    /// Preview files that would be moved to icli_archive.
    #[arg(long)]
    pub dry_run: bool,

    /// Show total space freed (enabled by default).
    #[arg(long, conflicts_with = "no_stats")]
    pub stats: bool,

    /// Hide space-freed statistics.
    #[arg(long = "no-stats")]
    pub no_stats: bool,
}

pub fn run_clean(args: CleanArgs, json: bool) -> Result<()> {
    let batch = if args.logs {
        clean_rename_logs(&args.directory, args.recursive, args.dry_run)?
    } else if args.fmt.eq_ignore_ascii_case("video") {
        clean_compressed_videos(&args.directory, &args.suffix, args.recursive, args.dry_run)?
    } else {
        clean_converted_originals(&args.directory, &args.fmt, args.recursive, args.dry_run)?
    };

    if json {
        let payload = serde_json::json!({
            "command": "clean",
            "dry_run": args.dry_run,
            "cleaned": batch.cleaned_count(),
            "skipped": batch.skipped_count(),
            "freed_bytes": batch.total_freed_bytes(),
            "files": batch.results,
        });
        println!("{}", serde_json::to_string_pretty(&payload)?);
        return Ok(());
    }

    if batch.results.is_empty() {
        let msg = if args.logs {
            "No rename log files found."
        } else {
            "No already-converted originals found."
        };
        println!("{}", msg.yellow());
        return Ok(());
    }

    let prefix = if args.dry_run {
        format!("{} ", "[dry-run]".yellow())
    } else {
        String::new()
    };

    for result in &batch.results {
        let src_display = result.source.display();
        match result.status {
            CleanStatus::Cleaned => {
                if let Some(target_name) = result
                    .matched_target
                    .as_deref()
                    .and_then(|p| p.file_name())
                    .map(|n| n.to_string_lossy().into_owned())
                {
                    println!(
                        "{prefix}{} {src_display} {}",
                        "Cleaned:".green(),
                        format!("(has {target_name})").dimmed()
                    );
                } else {
                    println!("{prefix}{} {src_display}", "Cleaned:".green());
                }
            }
            CleanStatus::Skipped => {
                println!(
                    "{} {src_display} ({})",
                    "Skipped:".dimmed(),
                    result.message
                );
            }
        }
    }

    let label = if args.dry_run { "Would clean" } else { "Cleaned" };
    println!(
        "{} {} | Skipped: {}",
        format!("{label}:").bold(),
        batch.cleaned_count(),
        batch.skipped_count()
    );

    let cfg = crate::core::user_config::load_config()?;
    let stats = crate::core::user_config::resolve_stats(args.stats, args.no_stats, &cfg);
    if stats && !args.dry_run && batch.total_freed_bytes() > 0 {
        println!(
            "{} {}",
            "Freed:".cyan(),
            format_bytes(batch.total_freed_bytes())
        );
    }

    Ok(())
}
