//! CLI command for viewing and editing `config.toml` defaults.

use std::io::{self, Write};
use std::process::Command;

use anyhow::{bail, Context, Result};
use clap::Subcommand;
use owo_colors::OwoColorize;

use crate::config::VideoProfile;
use crate::core::user_config::{
    config_path, get_value, list_entries, load_config, reset_config, resolved_video_encoder,
    save_config, set_value, unset_value,
};
use crate::core::video::is_preset_compatible;

pub const CONFIG_EXAMPLES: &str = "\
Examples:
  icli config list                      # Show all keys with effective value and source
  icli config get video.profile         # Print one configured value
  icli config set video.profile small   # Validate and save a default value
  icli config set video.codec h264      # Default to H.264 instead of HEVC
  icli config set video.profiles.tiny.crf 36  # Override CRF/CQ for a single profile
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

pub fn run_config(cmd: ConfigCommand, json: bool) -> Result<()> {
    match cmd {
        ConfigCommand::List => {
            let cfg = load_config()?;
            let entries = list_entries(&cfg);
            if json {
                let payload = serde_json::json!({
                    "command": "config",
                    "action": "list",
                    "entries": entries,
                });
                println!("{}", serde_json::to_string_pretty(&payload)?);
                return Ok(());
            }
            for entry in entries.into_iter().filter(|e| !e.key.starts_with("video.profiles.")) {
                let tag = if entry.source == "config" {
                    format!("[{}]", entry.source).green().to_string()
                } else {
                    format!("[{}]", entry.source).dimmed().to_string()
                };
                println!("{:<22} = {:<14} {tag}", entry.key, entry.value);
            }
            let encoder = resolved_video_encoder(&cfg);
            let q_label = if encoder.is_nvenc() { "cq" } else { "crf" };
            println!(
                "\n{} {}",
                "Video profiles".bold(),
                format!("({}):", encoder.ffmpeg_name()).dimmed()
            );
            for profile in [
                VideoProfile::Tiny,
                VideoProfile::Small,
                VideoProfile::Fast,
                VideoProfile::Balanced,
                VideoProfile::High,
            ] {
                let (def_q, def_preset, def_audio) = profile.defaults_for(encoder);
                let ov = cfg.video.profile_override(profile);
                let custom_q = ov.and_then(|o| if encoder.is_nvenc() { o.cq } else { o.crf });
                let custom_preset = ov
                    .and_then(|o| o.preset.as_deref())
                    .filter(|p| is_preset_compatible(p, encoder));
                let custom_audio = ov.and_then(|o| o.audio_bitrate.as_deref());
                let q = custom_q.unwrap_or(def_q);
                let preset = custom_preset.unwrap_or(def_preset);
                let audio = custom_audio.unwrap_or(def_audio);
                let is_custom =
                    custom_q.is_some() || custom_preset.is_some() || custom_audio.is_some();
                let tag = if is_custom {
                    "[config]".green().to_string()
                } else {
                    "[default]".dimmed().to_string()
                };
                println!(
                    "  {:<10} {q_label}={q:<2}  preset={preset:<8}  audio={audio:<5}  {tag}",
                    profile.to_string()
                );
            }
        }
        ConfigCommand::Get { key } => {
            let cfg = load_config()?;
            let configured = get_value(&cfg, &key)?;
            if json {
                let (value, source) = match configured {
                    Some(v) => (v, "config"),
                    None => {
                        let default_val = list_entries(&cfg)
                            .into_iter()
                            .find(|e| e.key == key)
                            .map(|e| e.value)
                            .unwrap_or_default();
                        (default_val, "default")
                    }
                };
                let payload = serde_json::json!({
                    "command": "config",
                    "action": "get",
                    "key": key,
                    "value": value,
                    "source": source,
                });
                println!("{}", serde_json::to_string_pretty(&payload)?);
                return Ok(());
            }
            match configured {
                Some(val) => println!("{val}"),
                None => {
                    if let Some(entry) = list_entries(&cfg).into_iter().find(|e| e.key == key) {
                        println!("{} {}", entry.value, "(default)".dimmed());
                    } else {
                        println!("{}", "(profile default)".dimmed());
                    }
                }
            }
        }
        ConfigCommand::Set { key, value } => {
            let mut cfg = load_config()?;
            set_value(&mut cfg, &key, &value)?;
            save_config(&cfg)?;
            if json {
                let payload = serde_json::json!({
                    "command": "config",
                    "action": "set",
                    "key": key,
                    "value": value,
                });
                println!("{}", serde_json::to_string_pretty(&payload)?);
                return Ok(());
            }
            println!("{} {key} = {value}", "Saved:".green());
        }
        ConfigCommand::Unset { key } => {
            let mut cfg = load_config()?;
            let removed = unset_value(&mut cfg, &key)?;
            if removed {
                save_config(&cfg)?;
            }
            if json {
                let payload = serde_json::json!({
                    "command": "config",
                    "action": "unset",
                    "key": key,
                    "removed": removed,
                });
                println!("{}", serde_json::to_string_pretty(&payload)?);
                return Ok(());
            }
            if removed {
                println!("{} {key}", "Removed:".yellow());
            } else {
                println!("{} {key} was not set.", "Skipped:".dimmed());
            }
        }
        ConfigCommand::Reset { yes } => {
            if !yes && !json {
                print!("Delete all user settings in config.toml? [y/N]: ");
                io::stdout().flush().ok();
                let mut answer = String::new();
                io::stdin().read_line(&mut answer)?;
                if !matches!(answer.trim().to_ascii_lowercase().as_str(), "y" | "yes") {
                    println!("Aborted.");
                    return Ok(());
                }
            }
            let removed = reset_config()?;
            if json {
                let payload = serde_json::json!({
                    "command": "config",
                    "action": "reset",
                    "removed": removed,
                });
                println!("{}", serde_json::to_string_pretty(&payload)?);
                return Ok(());
            }
            if removed {
                println!("{}", "Config reset to defaults.".green());
            } else {
                println!("{}", "No config file found; already using defaults.".dimmed());
            }
        }
        ConfigCommand::Path => {
            let path = config_path()?;
            if json {
                let payload = serde_json::json!({
                    "command": "config",
                    "action": "path",
                    "path": path,
                });
                println!("{}", serde_json::to_string_pretty(&payload)?);
                return Ok(());
            }
            println!("{}", path.display());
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
