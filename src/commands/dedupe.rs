//! CLI command for finding and archiving duplicate media files.

use std::path::PathBuf;

use anyhow::{bail, Result};
use clap::Args;
use owo_colors::OwoColorize;

use crate::config::MediaType;
use crate::core::dedupe::{dedupe_directory, KeepPolicy};
use crate::core::user_config::{load_config, resolve_stats};
use crate::ui::format_bytes;

const DEDUPE_EXAMPLES: &str = "\
Examples:
  icli dedupe --dry-run                       # Preview duplicate images in current folder
  icli dedupe -d ./photos -r -t all --stats   # Archive duplicates recursively across media
  icli dedupe --keep newest                   # Keep the newest copy in each duplicate group
  icli dedupe --keep shortest-name -r         # Keep the shortest filename recursively";

#[derive(Debug, Args)]
#[command(after_help = DEDUPE_EXAMPLES)]
pub struct DedupeArgs {
    /// Directory to scan for duplicates.
    #[arg(short = 'd', long = "dir", default_value = ".")]
    pub directory: PathBuf,

    /// Scan subdirectories recursively.
    #[arg(short = 'r', long)]
    pub recursive: bool,

    /// Media type to scan (images, videos, all).
    #[arg(short = 't', long = "type", value_enum, default_value_t = MediaType::Images)]
    pub media_type: MediaType,

    /// Which copy to keep in each duplicate group.
    #[arg(long, value_enum, default_value_t = KeepPolicy::Oldest)]
    pub keep: KeepPolicy,

    /// Preview duplicates without moving files to icli_archive.
    #[arg(long)]
    pub dry_run: bool,

    /// Show total space reclaimed by archiving duplicates (enabled by default).
    #[arg(long, conflicts_with = "no_stats")]
    pub stats: bool,

    /// Hide space-reclaimed statistics.
    #[arg(long = "no-stats")]
    pub no_stats: bool,
}

pub fn run_dedupe(args: DedupeArgs, json: bool) -> Result<()> {
    let cfg = load_config()?;
    let stats = resolve_stats(args.stats, args.no_stats, &cfg);
    let batch = dedupe_directory(
        &args.directory,
        args.media_type,
        args.recursive,
        args.keep,
        args.dry_run,
    )?;

    if json {
        let payload = serde_json::json!({
            "command": "dedupe",
            "dry_run": batch.dry_run,
            "groups": batch.groups,
            "archived": batch.archived_count,
            "failed": batch.failed,
            "freed_bytes": batch.freed_bytes,
        });
        println!("{}", serde_json::to_string_pretty(&payload)?);
        if !batch.failed.is_empty() {
            bail!("One or more duplicate moves failed.");
        }
        return Ok(());
    }

    if batch.groups.is_empty() {
        println!("{}", "No duplicate files found.".yellow());
        return Ok(());
    }

    let prefix = if args.dry_run {
        format!("{} ", "[dry-run]".yellow())
    } else {
        String::new()
    };

    for group in &batch.groups {
        println!(
            "{} {} ({})",
            "Keep:".green().bold(),
            group.kept.display(),
            format_bytes(group.file_bytes).dimmed()
        );
        for dup in &group.duplicates {
            println!("  {prefix}{} {}", "Archive:".yellow(), dup.display());
        }
    }

    let label = if args.dry_run {
        "Would archive"
    } else {
        "Archived"
    };
    println!(
        "{} {} duplicate(s) across {} group(s) | Failed: {}",
        format!("{label}:").bold(),
        batch.archived_count,
        batch.groups.len(),
        batch.failed.len()
    );

    if stats && batch.freed_bytes > 0 {
        let stat_label = if args.dry_run {
            "Would free:"
        } else {
            "Freed:"
        };
        println!("{} {}", stat_label.cyan(), format_bytes(batch.freed_bytes));
    }

    if !batch.failed.is_empty() {
        bail!("One or more duplicate moves failed.");
    }

    Ok(())
}
