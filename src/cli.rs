//! Clap application definition and command dispatch.

use anyhow::Result;
use clap::{ArgAction, Parser, Subcommand};

use crate::commands::clean::{run_clean, CleanArgs};
use crate::commands::convert::{
    run_convert, run_jpg, run_webp, ConvertArgs, JpgArgs, WebpArgs,
};
use crate::commands::rename::{run_rename, RenameCommand};
use crate::commands::restore::{run_restore, RestoreArgs};
use crate::commands::video::{run_video, VideoArgs};

const ROOT_EXAMPLES: &str = "\
Examples:
  icli convert webp         # Convert all images in current folder to WEBP
  icli video -s -n          # Compress selected video(s) without audio
  icli clean --dry-run      # Preview originals that already have .webp copies
  icli restore -a -t videos # Restore archived videos from icli_archive
  icli rename seq photo     # Rename images sequentially as photo_0001.*
  icli rename random        # Rename images with random IDs
  icli <command> --help     # Show options and examples for a command";

#[derive(Debug, Parser)]
#[command(
    name = "icli",
    version,
    disable_version_flag = true,
    about = "A clean, scalable multi-purpose CLI toolkit.",
    after_help = ROOT_EXAMPLES,
    arg_required_else_help = true,
)]
pub struct Cli {
    /// Show the application version and exit.
    #[arg(short = 'v', long = "version", action = ArgAction::Version)]
    pub version: Option<bool>,

    #[command(subcommand)]
    pub command: Commands,
}

#[derive(Debug, Subcommand)]
pub enum Commands {
    /// Convert a single image, selected Explorer files, or all images in a directory.
    Convert(ConvertArgs),
    /// Convert a single image, selected Explorer files, or all images to JPG.
    Jpg(JpgArgs),
    /// Convert a single image, selected Explorer files, or all images to WEBP.
    Webp(WebpArgs),
    /// Compress or trim a single video, selected Explorer files, or all videos using ffmpeg.
    Video(VideoArgs),
    /// Move original images or videos to an icli_archive folder when a converted copy already exists.
    Clean(CleanArgs),
    /// Restore archived originals from icli_archive (or legacy safe_to_delete).
    Restore(RestoreArgs),
    /// Rename images or videos sequentially, with random IDs, strip suffixes, or undo the last batch.
    #[command(subcommand, after_help = crate::commands::rename::RENAME_EXAMPLES)]
    Rename(RenameCommand),
}

pub fn run(cli: Cli) -> Result<()> {
    match cli.command {
        Commands::Convert(args) => run_convert(args),
        Commands::Jpg(args) => run_jpg(args),
        Commands::Webp(args) => run_webp(args),
        Commands::Video(args) => run_video(args),
        Commands::Clean(args) => run_clean(args),
        Commands::Restore(args) => run_restore(args),
        Commands::Rename(cmd) => run_rename(cmd),
    }
}
