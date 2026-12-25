//! CLI command for restoring archived files from `icli_archive` (or legacy `safe_to_delete`).

use std::path::{Path, PathBuf};

use anyhow::{bail, Result};
use clap::Args;
use owo_colors::OwoColorize;

use crate::config::MediaType;
use crate::core::restore::{restore_all, restore_single, RestoreOp, RestoreOptions, RestoreStatus};

const RESTORE_EXAMPLES: &str = "\
Examples:
  icli restore -a --dry-run            # Preview restoring all archived files
  icli restore -a -t videos            # Restore videos only (keeps compressed copies)
  icli restore clip                    # Restore a single archived file by name or stem
  icli restore -a -t videos --swap     # Restore originals and archive compressed copies";

#[derive(Debug, Args)]
#[command(after_help = RESTORE_EXAMPLES)]
pub struct RestoreArgs {
    /// Archived file name, stem, or relative path to restore.
    pub name: Option<String>,

    /// Restore all matching files from the archive folder.
    #[arg(short = 'a', long = "all")]
    pub all_files: bool,

    /// Media type: all, images, videos.
    #[arg(short = 't', long = "type", value_enum, default_value_t = MediaType::All)]
    pub media_type: MediaType,

    /// Swap originals back and move converted/compressed copies into icli_archive.
    #[arg(long)]
    pub swap: bool,

    /// Root directory containing icli_archive (or legacy safe_to_delete).
    #[arg(short = 'd', long = "dir", default_value = ".")]
    pub directory: PathBuf,

    /// Preview restore operations without modifying files.
    #[arg(long)]
    pub dry_run: bool,
}

fn format_rel(path: &Path, root: &Path) -> String {
    path.strip_prefix(root)
        .unwrap_or(path)
        .display()
        .to_string()
}

fn print_op(op: &RestoreOp, root: &Path) {
    let prefix = if op.is_dry_run() {
        format!("{} ", "[dry-run]".yellow())
    } else {
        String::new()
    };
    let target_label = format_rel(&op.target, root);

    match op.status {
        RestoreStatus::Restored => {
            if !op.swapped.is_empty() {
                let swapped_list = op
                    .swapped
                    .iter()
                    .map(|p| format_rel(p, root))
                    .collect::<Vec<_>>()
                    .join(", ");
                println!(
                    "{prefix}{} {target_label} {}",
                    "Restored:".green(),
                    format!("(swapped {swapped_list})").dimmed()
                );
            } else {
                println!("{prefix}{} {target_label}", "Restored:".green());
            }
        }
        RestoreStatus::Skipped => {
            println!("{} {target_label} ({})", "Skipped:".dimmed(), op.message);
        }
        RestoreStatus::Failed => {
            println!("{} {target_label} ({})", "Failed:".red(), op.message);
        }
    }
}

pub fn run_restore(args: RestoreArgs, json: bool) -> Result<()> {
    let chosen = usize::from(args.name.is_some()) + usize::from(args.all_files);
    if chosen > 1 {
        bail!("Choose only one target: a file name or --all.");
    }
    if chosen == 0 {
        bail!("Specify a file name to restore or pass --all.");
    }

    let opts = RestoreOptions {
        media_type: args.media_type,
        swap: args.swap,
        dry_run: args.dry_run,
    };

    if args.all_files {
        let batch = restore_all(&args.directory, opts)?;
        if json {
            let payload = serde_json::json!({
                "command": "restore",
                "dry_run": args.dry_run,
                "restored": batch.restored_count(),
                "skipped": batch.skipped_count(),
                "failed": batch.failed_count(),
                "files": batch.results,
            });
            println!("{}", serde_json::to_string_pretty(&payload)?);
            if batch.failed_count() > 0 {
                bail!("One or more restore operations failed.");
            }
            return Ok(());
        }
        for op in &batch.results {
            print_op(op, &args.directory);
        }
        let label = if args.dry_run {
            "Would restore:"
        } else {
            "Restored:"
        };
        println!(
            "{} {} | Skipped: {} | Failed: {}",
            label.bold(),
            batch.restored_count(),
            batch.skipped_count(),
            batch.failed_count()
        );
        if batch.failed_count() > 0 {
            bail!("One or more restore operations failed.");
        }
    } else {
        let name = args.name.as_deref().unwrap();
        let op = restore_single(&args.directory, name, opts)?;
        if json {
            let failed = usize::from(op.status == RestoreStatus::Failed);
            let payload = serde_json::json!({
                "command": "restore",
                "dry_run": args.dry_run,
                "restored": usize::from(op.status == RestoreStatus::Restored),
                "skipped": usize::from(op.status == RestoreStatus::Skipped),
                "failed": failed,
                "files": [&op],
            });
            println!("{}", serde_json::to_string_pretty(&payload)?);
            if failed > 0 {
                bail!("Restore failed.");
            }
            return Ok(());
        }
        print_op(&op, &args.directory);
        if op.status == RestoreStatus::Failed {
            bail!("Restore failed.");
        }
    }

    Ok(())
}
