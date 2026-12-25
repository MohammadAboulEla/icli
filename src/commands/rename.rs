//! Image renaming CLI commands (seq, random, undo).

use std::path::{Path, PathBuf};

use anyhow::{bail, Result};
use clap::Subcommand;
use owo_colors::OwoColorize;

use crate::config::{MediaType, DEFAULT_VIDEO_SUFFIX};
use crate::core::renamer::{
    rename_random_typed, rename_sequential_typed, rename_strip_suffix, undo_rename_images,
    RenameBatchResult, RenameStatus, DEFAULT_RANDOM_LENGTH,
};

pub const RENAME_EXAMPLES: &str = "\
Examples:
  icli rename seq vacation            # Rename images as vacation_0001.*
  icli rename seq -t videos -r        # Rename videos as vid_0001.mp4 recursively
  icli rename random -t videos        # Rename videos with random IDs
  icli rename strip _compressed -r    # Remove _compressed suffix from videos
  icli rename undo                    # Restore the last rename batch";

const SEQ_EXAMPLES: &str = "\
Examples:
  icli rename seq vacation                               # Rename images as vacation_0001.*
  icli rename seq -t videos -r                           # Rename videos as vid_0001.mp4
  icli rename seq shot -d ./photos -s 10 -p 3 --dry-run  # Preview numbering from 010 with 3 digits
  icli rename seq shot -r                                # Rename each subfolder independently";

const RANDOM_EXAMPLES: &str = "\
Examples:
  icli rename random                             # Rename images with 8-char random IDs
  icli rename random -t videos -r                # Rename videos with random IDs
  icli rename random -t all -r --dry-run         # Preview random IDs for images and videos
  icli rename random --prefix img_ -l 10         # Add a prefix before the random ID";

const STRIP_EXAMPLES: &str = "\
Examples:
  icli rename strip _compressed -r --dry-run  # Preview removing _compressed from videos
  icli rename strip _muted -r                 # Remove _muted suffix from videos
  icli rename strip _old -t all               # Remove _old suffix from images and videos";

const UNDO_EXAMPLES: &str = "\
Examples:
  icli rename undo                       # Restore the last rename batch in current folder
  icli rename undo -r                    # Restore the last rename batch in all subfolders
  icli rename undo -d ./photos --dry-run # Preview restoring files in ./photos";

#[derive(Debug, Subcommand)]
pub enum RenameCommand {
    /// Rename images or videos sequentially (e.g., img_0001.png or vid_0001.mp4).
    #[command(after_help = SEQ_EXAMPLES)]
    Seq {
        /// Prefix for sequentially renamed files (defaults to img, vid, or media by --type).
        base_name: Option<String>,

        /// Media type to rename (images, videos, all).
        #[arg(short = 't', long = "type", value_enum, default_value_t = MediaType::Images)]
        media_type: MediaType,

        /// Directory containing files.
        #[arg(short = 'd', long = "dir", default_value = ".")]
        directory: PathBuf,

        /// Starting sequence number.
        #[arg(short = 's', long, default_value_t = 1)]
        start: usize,

        /// Zero-padding width for numbers.
        #[arg(short = 'p', long, default_value_t = 4)]
        padding: usize,

        /// Process subdirectories recursively.
        #[arg(short = 'r', long)]
        recursive: bool,

        /// Preview renames without modifying files.
        #[arg(long)]
        dry_run: bool,
    },

    /// Rename images or videos with random IDs (e.g., aB3k9QpZ.mp4), skipping already-random files.
    #[command(after_help = RANDOM_EXAMPLES)]
    Random {
        /// Media type to rename (images, videos, all).
        #[arg(short = 't', long = "type", value_enum, default_value_t = MediaType::Images)]
        media_type: MediaType,

        /// Directory containing files.
        #[arg(short = 'd', long = "dir", default_value = ".")]
        directory: PathBuf,

        /// Length of the random ID (min 4).
        #[arg(short = 'l', long)]
        length: Option<usize>,

        /// Optional prefix before the random ID.
        #[arg(long, default_value = "")]
        prefix: String,

        /// Process subdirectories recursively.
        #[arg(short = 'r', long)]
        recursive: bool,

        /// Preview renames without modifying files.
        #[arg(long)]
        dry_run: bool,
    },

    /// Remove a trailing suffix (e.g., _compressed) from filenames while keeping undo history.
    #[command(after_help = STRIP_EXAMPLES)]
    Strip {
        /// Suffix to remove from the end of filenames.
        #[arg(default_value = DEFAULT_VIDEO_SUFFIX)]
        suffix: String,

        /// Media type to process (images, videos, all).
        #[arg(short = 't', long = "type", value_enum, default_value_t = MediaType::Videos)]
        media_type: MediaType,

        /// Directory containing files.
        #[arg(short = 'd', long = "dir", default_value = ".")]
        directory: PathBuf,

        /// Process subdirectories recursively.
        #[arg(short = 'r', long)]
        recursive: bool,

        /// Preview renames without modifying files.
        #[arg(long)]
        dry_run: bool,
    },

    /// Undo the last rename batch in a directory.
    #[command(after_help = UNDO_EXAMPLES)]
    Undo {
        /// Directory containing rename history.
        #[arg(short = 'd', long = "dir", default_value = ".")]
        directory: PathBuf,

        /// Process subdirectories recursively.
        #[arg(short = 'r', long)]
        recursive: bool,

        /// Preview undo without modifying files.
        #[arg(long)]
        dry_run: bool,
    },
}

fn format_path(path: &Path, base_dir: &Path, recursive: bool) -> String {
    if recursive {
        path.strip_prefix(base_dir)
            .unwrap_or(path)
            .display()
            .to_string()
    } else {
        path.file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| path.display().to_string())
    }
}

fn print_rename_result(
    result: &RenameBatchResult,
    action_label: &str,
    base_dir: &Path,
    recursive: bool,
    dry_run: bool,
) {
    let prefix = if dry_run {
        format!("{} ", "[dry-run]".yellow())
    } else {
        String::new()
    };

    for op in &result.operations {
        let src_label = format_path(&op.source, base_dir, recursive);
        let dst_label = format_path(&op.target, base_dir, recursive);
        match op.status {
            RenameStatus::Renamed => {
                println!(
                    "{prefix}{} {src_label} -> {dst_label}",
                    format!("{action_label}:").green()
                );
            }
            RenameStatus::Skipped => {
                println!("{} {src_label} ({})", "Skipped:".dimmed(), op.message);
            }
            RenameStatus::Failed => {
                println!("{} {src_label} ({})", "Failed:".red(), op.message);
            }
        }
    }

    let summary_label = if dry_run {
        format!("Would {}:", action_label.to_ascii_lowercase())
    } else {
        format!("{action_label}:")
    };
    println!(
        "{} {} | Skipped: {} | Failed: {}",
        summary_label.bold(),
        result.renamed_count(),
        result.skipped_count(),
        result.failed_count()
    );
}

fn print_history_summary(result: &RenameBatchResult, recursive: bool, dry_run: bool) {
    if dry_run || result.log_paths.is_empty() {
        return;
    }
    if recursive {
        println!(
            "{}",
            format!(
                "History saved in {} folder(s) (.icli_rename_log.json)",
                result.log_paths.len()
            )
            .dimmed()
        );
    } else if let Some(log_path) = result.log_paths.first() {
        let name = log_path
            .file_name()
            .map(|n| n.to_string_lossy().into_owned())
            .unwrap_or_else(|| log_path.display().to_string());
        println!("{}", format!("History saved to {name}").dimmed());
    }
}

pub fn run_rename(cmd: RenameCommand, json: bool) -> Result<()> {
    let emit_json = |action: &str, dry_run: bool, result: &RenameBatchResult| -> Result<()> {
        let payload = serde_json::json!({
            "command": "rename",
            "action": action,
            "dry_run": dry_run,
            "renamed": result.renamed_count(),
            "skipped": result.skipped_count(),
            "failed": result.failed_count(),
            "operations": result.operations,
            "log_paths": result.log_paths,
        });
        println!("{}", serde_json::to_string_pretty(&payload)?);
        Ok(())
    };

    match cmd {
        RenameCommand::Seq {
            base_name,
            media_type,
            directory,
            start,
            padding,
            recursive,
            dry_run,
        } => {
            let resolved_base =
                base_name.unwrap_or_else(|| media_type.default_seq_base_name().to_string());
            let result = rename_sequential_typed(
                &directory,
                &resolved_base,
                start,
                padding,
                media_type,
                recursive,
                dry_run,
            )?;
            if json {
                emit_json("seq", dry_run, &result)?;
            } else {
                print_rename_result(&result, "Renamed", &directory, recursive, dry_run);
                print_history_summary(&result, recursive, dry_run);
            }
            if result.failed_count() > 0 {
                bail!("One or more renames failed.");
            }
        }
        RenameCommand::Random {
            media_type,
            directory,
            length,
            prefix,
            recursive,
            dry_run,
        } => {
            let cfg = crate::core::user_config::load_config()?;
            let resolved_len = length
                .or(cfg.rename.random_length)
                .unwrap_or(DEFAULT_RANDOM_LENGTH);
            let result = rename_random_typed(
                &directory,
                resolved_len,
                &prefix,
                media_type,
                recursive,
                dry_run,
            )?;
            if json {
                emit_json("random", dry_run, &result)?;
            } else {
                print_rename_result(&result, "Renamed", &directory, recursive, dry_run);
                print_history_summary(&result, recursive, dry_run);
            }
            if result.failed_count() > 0 {
                bail!("One or more renames failed.");
            }
        }
        RenameCommand::Strip {
            suffix,
            media_type,
            directory,
            recursive,
            dry_run,
        } => {
            let result =
                rename_strip_suffix(&directory, &suffix, media_type, recursive, dry_run)?;
            if json {
                emit_json("strip", dry_run, &result)?;
            } else {
                print_rename_result(&result, "Renamed", &directory, recursive, dry_run);
                print_history_summary(&result, recursive, dry_run);
            }
            if result.failed_count() > 0 {
                bail!("One or more renames failed.");
            }
        }
        RenameCommand::Undo {
            directory,
            recursive,
            dry_run,
        } => {
            let result = undo_rename_images(&directory, recursive, dry_run)?;
            if json {
                emit_json("undo", dry_run, &result)?;
            } else {
                if result.log_paths.is_empty() && result.operations.is_empty() {
                    println!("{}", "No rename history found in this directory.".yellow());
                    return Ok(());
                }
                print_rename_result(&result, "Restored", &directory, recursive, dry_run);
            }
            if result.failed_count() > 0 {
                bail!("One or more undo operations failed.");
            }
        }
    }
    Ok(())
}
