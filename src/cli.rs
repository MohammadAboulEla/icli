//! Clap application definition and command dispatch.

use anyhow::Result;
use clap::{ArgAction, Parser, Subcommand};

use crate::commands::clean::{run_clean, CleanArgs};
use crate::commands::config::{run_config, ConfigCommand};
use crate::commands::convert::{run_img, run_webp, ImgArgs, WebpArgs};
use crate::commands::dedupe::{run_dedupe, DedupeArgs};
use crate::commands::rename::{run_rename, RenameCommand};
use crate::commands::restore::{run_restore, RestoreArgs};
use crate::commands::video::{run_video, VideoArgs};

const ROOT_EXAMPLES: &str = "\
Examples:
  icli img -a -f jpg        # Convert all images in current folder to JPG
  icli webp -s              # Convert selected image(s) to WEBP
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

    /// Output results as JSON (disables progress bars and colors).
    #[arg(long, global = true)]
    pub json: bool,

    #[command(subcommand)]
    pub command: Commands,
}

#[derive(Debug, Subcommand)]
pub enum Commands {
    /// Convert a single image, selected Explorer files, or all images (webp, jpg, png).
    Img(ImgArgs),
    /// Convert a single image, selected Explorer files, or all images to WEBP.
    Webp(WebpArgs),
    /// Compress or trim a single video, selected Explorer files, or all videos using ffmpeg.
    Video(VideoArgs),
    /// Move original images or videos to an icli_archive folder when a converted copy already exists.
    Clean(CleanArgs),
    /// Find duplicate images or videos by BLAKE3 hash and archive extras to icli_archive.
    Dedupe(DedupeArgs),
    /// Restore archived originals from icli_archive (or legacy safe_to_delete).
    Restore(RestoreArgs),
    /// Rename images or videos sequentially, with random IDs, strip suffixes, or undo the last batch.
    #[command(subcommand, after_help = crate::commands::rename::RENAME_EXAMPLES)]
    Rename(RenameCommand),
    /// View or edit persistent default settings in config.toml.
    #[command(subcommand, after_help = crate::commands::config::CONFIG_EXAMPLES)]
    Config(ConfigCommand),
}

pub fn run(cli: Cli) -> Result<()> {
    let json = cli.json;
    match cli.command {
        Commands::Img(args) => run_img(args, json),
        Commands::Webp(args) => run_webp(args, json),
        Commands::Video(args) => run_video(args, json),
        Commands::Clean(args) => run_clean(args, json),
        Commands::Dedupe(args) => run_dedupe(args, json),
        Commands::Restore(args) => run_restore(args, json),
        Commands::Rename(cmd) => run_rename(cmd, json),
        Commands::Config(cmd) => run_config(cmd, json),
    }
}
