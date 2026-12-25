//! CLI command for viewing and editing `config.toml` defaults.

use std::io::{self, Write};
use std::process::Command;

use anyhow::{bail, Context, Result};
use clap::Subcommand;
use owo_colors::OwoColorize;

use crate::core::user_config::{
    config_path, get_value, list_entries, load_config, reset_config, save_config, set_value,
    unset_value,
};

pub const CONFIG_EXAMPLES: &str = "\
Examples:
  icli config list                      # Show all keys with effective value and source
  icli config get video.profile         # Print one configured value
  icli config set video.profile small   # Validate and save a default value
  icli config set video.codec h264      # Default to H.264 instead of HEVC
  icli config unset video.profile       # Remove a key (revert to built-in default)
  icli config reset --yes               # Delete all user settings without prompting
  icli config path                      # Print config.toml path
  icli config edit                      # Open config.toml in the default editor";

#[derive(Debug, Subcommand)]
pub enum ConfigCommand {
    /// List all supported keys with their effective value and source.
    List,
    /// Print the value for a single key.
    Get { key: String },
    /// Validate and save a value for a key.
    Set { key: String, value: String },
    /// Remove a key so it falls back to the built-in default.
    Unset { key: String },
    /// Delete all user settings (prompts for confirmation unless --yes).
    Reset {
        /// Skip confirmation prompt.
        #[arg(short = 'y', long)]
        yes: bool,
    },
    /// Print the path to config.toml.
    Path,
    /// Open config.toml in your default editor and validate after exit.
    Edit,
}

pub fn run_config(cmd: ConfigCommand) -> Result<()> {
    match cmd {
        ConfigCommand::List => {
            let cfg = load_config()?;
            for entry in list_entries(&cfg) {
                let tag = if entry.source == "config" {
                    format!("[{}]", entry.source).green().to_string()
                } else {
                    format!("[{}]", entry.source).dimmed().to_string()
                };
                println!("{:<22} = {:<14} {tag}", entry.key, entry.value);
            }
        }
        ConfigCommand::Get { key } => {
            let cfg = load_config()?;
            match get_value(&cfg, &key)? {
                Some(val) => println!("{val}"),
                None => {
                    let default_val = list_entries(&cfg)
                        .into_iter()
                        .find(|e| e.key == key)
                        .map(|e| e.value)
                        .unwrap_or_default();
                    println!("{default_val} {}", "(default)".dimmed());
                }
            }
        }
        ConfigCommand::Set { key, value } => {
            let mut cfg = load_config()?;
            set_value(&mut cfg, &key, &value)?;
            save_config(&cfg)?;
            println!("{} {key} = {value}", "Saved:".green());
        }
        ConfigCommand::Unset { key } => {
            let mut cfg = load_config()?;
            if unset_value(&mut cfg, &key)? {
                save_config(&cfg)?;
                println!("{} {key}", "Removed:".yellow());
            } else {
                println!("{} {key} was not set.", "Skipped:".dimmed());
            }
        }
        ConfigCommand::Reset { yes } => {
            if !yes {
                print!("Delete all user settings in config.toml? [y/N]: ");
                io::stdout().flush().ok();
                let mut answer = String::new();
                io::stdin().read_line(&mut answer)?;
                if !matches!(answer.trim().to_ascii_lowercase().as_str(), "y" | "yes") {
                    println!("Aborted.");
                    return Ok(());
                }
            }
            if reset_config()? {
                println!("{}", "Config reset to defaults.".green());
            } else {
                println!("{}", "No config file found; already using defaults.".dimmed());
            }
        }
        ConfigCommand::Path => {
            println!("{}", config_path()?.display());
        }
        ConfigCommand::Edit => {
            let path = config_path()?;
            if !path.exists() {
                let cfg = load_config()?;
                save_config(&cfg)?;
            }
            let editor = std::env::var("EDITOR")
                .or_else(|_| std::env::var("VISUAL"))
                .unwrap_or_else(|_| {
                    if cfg!(windows) {
                        "notepad".to_string()
                    } else {
                        "vi".to_string()
                    }
                });
            let status = Command::new(&editor)
                .arg(&path)
                .status()
                .with_context(|| format!("Failed to launch editor '{editor}'"))?;
            if !status.success() {
                bail!("Editor '{editor}' exited with status {status}.");
            }
            load_config()?;
            println!("{}", "Config validated successfully.".green());
        }
    }
    Ok(())
}
