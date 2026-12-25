//! Persistent user configuration (`config.toml`) loading, validation, and editing.

use std::collections::BTreeMap;
use std::fs;
use std::path::{Path, PathBuf};

use anyhow::{bail, Context, Result};
use clap::ValueEnum;
use serde::{Deserialize, Serialize};

use crate::config::{
    resolve_spec, HwAccel, VideoCodec, VideoProfile, DEFAULT_VIDEO_SUFFIX, DEFAULT_WEBP_QUALITY,
    VALID_FFMPEG_PRESETS, VALID_NVENC_PRESETS,
};
use crate::core::renamer::DEFAULT_RANDOM_LENGTH;

#[derive(Debug, Default, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct ImgConfig {
    pub format: Option<String>,
    pub quality: Option<u8>,
    pub jobs: Option<usize>,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct WebpConfig {
    pub quality: Option<u8>,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct VideoProfileOverride {
    /// GPU (NVENC) constant quality value (0-51).
    pub cq: Option<u8>,
    /// CPU constant rate factor value (0-51 for x264/x265, 0-63 for SVT-AV1).
    pub crf: Option<u8>,
    pub preset: Option<String>,
    pub audio_bitrate: Option<String>,
}

impl VideoProfileOverride {
    fn is_empty(&self) -> bool {
        self.cq.is_none()
            && self.crf.is_none()
            && self.preset.is_none()
            && self.audio_bitrate.is_none()
    }
}

#[derive(Debug, Default, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct VideoConfig {
    pub profile: Option<String>,
    pub codec: Option<String>,
    pub hw: Option<String>,
    pub suffix: Option<String>,
    pub jobs: Option<usize>,
    #[serde(default, skip_serializing_if = "BTreeMap::is_empty")]
    pub profiles: BTreeMap<String, VideoProfileOverride>,
}

impl VideoConfig {
    pub fn profile_override(&self, profile: VideoProfile) -> Option<&VideoProfileOverride> {
        self.profiles.get(&profile.to_string())
    }
}

/// Resolve the active video encoder from the user's configured codec and hardware acceleration mode.
pub fn resolved_video_encoder(cfg: &UserConfig) -> crate::config::VideoEncoder {
    let codec = cfg
        .video
        .codec
        .as_deref()
        .and_then(|s| VideoCodec::from_str(s, true).ok())
        .unwrap_or(VideoCodec::Hevc);
    let hw = cfg
        .video
        .hw
        .as_deref()
        .and_then(|s| HwAccel::from_str(s, true).ok())
        .unwrap_or(HwAccel::Auto);
    crate::core::video::resolve_encoder(codec, hw)
}

#[derive(Debug, Default, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct RenameConfig {
    pub random_length: Option<usize>,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct GeneralConfig {
    pub stats: Option<bool>,
}

#[derive(Debug, Default, Clone, Serialize, Deserialize, PartialEq, Eq)]
pub struct UserConfig {
    #[serde(default)]
    pub img: ImgConfig,
    #[serde(default)]
    pub webp: WebpConfig,
    #[serde(default)]
    pub video: VideoConfig,
    #[serde(default)]
    pub rename: RenameConfig,
    #[serde(default)]
    pub general: GeneralConfig,
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct ConfigEntry {
    pub key: String,
    pub value: String,
    pub source: String,
}

/// Resolve the config file location, honoring `ICLI_CONFIG` override.
pub fn config_path() -> Result<PathBuf> {
    if let Ok(custom) = std::env::var("ICLI_CONFIG") {
        let trimmed = custom.trim();
        if !trimmed.is_empty() {
            return Ok(PathBuf::from(trimmed));
        }
    }

    #[cfg(windows)]
    {
        let base = std::env::var_os("APPDATA")
            .map(PathBuf::from)
            .context("APPDATA environment variable is not set")?;
        Ok(base.join("icli").join("config.toml"))
    }

    #[cfg(not(windows))]
    {
        if let Some(xdg) = std::env::var_os("XDG_CONFIG_HOME") {
            if !xdg.is_empty() {
                return Ok(PathBuf::from(xdg).join("icli").join("config.toml"));
            }
        }
        let home = std::env::var_os("HOME")
            .map(PathBuf::from)
            .context("HOME environment variable is not set")?;
        Ok(home.join(".config").join("icli").join("config.toml"))
    }
}

/// Load config from an explicit path; returns defaults if the file does not exist.
pub fn load_config_from(path: &Path) -> Result<UserConfig> {
    if !path.exists() {
        return Ok(UserConfig::default());
    }
    let content = fs::read_to_string(path)
        .with_context(|| format!("Failed to read config '{}'", path.display()))?;
    let cfg: UserConfig = toml::from_str(&content)
        .with_context(|| format!("Failed to parse config '{}'", path.display()))?;
    validate_config(&cfg)?;
    Ok(cfg)
}

/// Load the user config from the default path.
pub fn load_config() -> Result<UserConfig> {
    let path = config_path()?;
    load_config_from(&path)
}

/// Save config to an explicit path, creating parent directories if needed.
pub fn save_config_to(path: &Path, cfg: &UserConfig) -> Result<()> {
    validate_config(cfg)?;
    if let Some(parent) = path.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)
                .with_context(|| format!("Failed to create '{}'", parent.display()))?;
        }
    }
    let serialized = toml::to_string_pretty(cfg).context("Failed to serialize config")?;
    fs::write(path, serialized)
        .with_context(|| format!("Failed to write config '{}'", path.display()))?;
    Ok(())
}

/// Save config to the default path.
pub fn save_config(cfg: &UserConfig) -> Result<()> {
    let path = config_path()?;
    save_config_to(&path, cfg)
}

/// Delete the user config file if it exists.
pub fn reset_config() -> Result<bool> {
    let path = config_path()?;
    if !path.exists() {
        return Ok(false);
    }
    fs::remove_file(&path)
        .with_context(|| format!("Failed to remove config '{}'", path.display()))?;
    Ok(true)
}

fn parse_quality(raw: &str) -> Result<u8> {
    let q: u8 = raw
        .trim()
        .parse()
        .with_context(|| format!("Invalid quality '{raw}'. Expected integer 1-100."))?;
    if !(1..=100).contains(&q) {
        bail!("Quality must be between 1 and 100, got {q}.");
    }
    Ok(q)
}

fn parse_positive_usize(raw: &str, label: &str) -> Result<usize> {
    let n: usize = raw
        .trim()
        .parse()
        .with_context(|| format!("Invalid {label} '{raw}'. Expected a positive integer."))?;
    if n == 0 {
        bail!("{label} must be at least 1.");
    }
    Ok(n)
}

fn parse_bool(raw: &str) -> Result<bool> {
    match raw.trim().to_ascii_lowercase().as_str() {
        "true" | "1" | "yes" | "on" => Ok(true),
        "false" | "0" | "no" | "off" => Ok(false),
        _ => bail!("Invalid boolean '{raw}'. Expected true or false."),
    }
}

fn validate_preset(preset: &str) -> Result<String> {
    let norm = preset.trim().to_ascii_lowercase();
    let is_valid_av1 = norm.parse::<u8>().is_ok_and(|n| n <= 13);
    if VALID_FFMPEG_PRESETS.contains(&norm.as_str())
        || VALID_NVENC_PRESETS.contains(&norm.as_str())
        || is_valid_av1
    {
        Ok(norm)
    } else {
        bail!(
            "Invalid preset '{preset}'. Use p1..p7 (NVENC), 0..13 (SVT-AV1), or {}.",
            VALID_FFMPEG_PRESETS.join(", ")
        );
    }
}

fn parse_profile_key(key: &str) -> Result<Option<(String, &str)>> {
    let Some(rest) = key.strip_prefix("video.profiles.") else {
        return Ok(None);
    };
    let Some((profile_raw, field)) = rest.split_once('.') else {
        bail!("Invalid profile key '{key}'. Expected video.profiles.<profile>.<crf|preset|audio_bitrate>.");
    };
    let profile = VideoProfile::from_str(profile_raw, true).map_err(|_| {
        anyhow::anyhow!(
            "Invalid profile '{profile_raw}' in '{key}'. Expected: tiny, small, fast, balanced, high."
        )
    })?;
    if !matches!(field, "cq" | "crf" | "preset" | "audio_bitrate") {
        bail!(
            "Unknown profile field '{field}' in '{key}'. Expected: cq, crf, preset, audio_bitrate."
        );
    }
    Ok(Some((profile.to_string(), field)))
}

fn validate_crf(crf: u8, label: &str) -> Result<()> {
    if crf > 63 {
        bail!("{label} must be between 0 and 63, got {crf}.");
    }
    Ok(())
}

/// Validate all populated fields in a loaded `UserConfig`.
pub fn validate_config(cfg: &UserConfig) -> Result<()> {
    if let Some(ref fmt) = cfg.img.format {
        resolve_spec(fmt)?;
    }
    if let Some(q) = cfg.img.quality {
        if !(1..=100).contains(&q) {
            bail!("img.quality must be between 1 and 100, got {q}.");
        }
    }
    if let Some(j) = cfg.img.jobs {
        if j == 0 {
            bail!("img.jobs must be at least 1.");
        }
    }
    if let Some(q) = cfg.webp.quality {
        if !(1..=100).contains(&q) {
            bail!("webp.quality must be between 1 and 100, got {q}.");
        }
    }
    if let Some(ref p) = cfg.video.profile {
        VideoProfile::from_str(p, true)
            .map_err(|_| anyhow::anyhow!("Invalid video.profile '{p}'. Expected: tiny, small, fast, balanced, high."))?;
    }
    if let Some(ref c) = cfg.video.codec {
        VideoCodec::from_str(c, true)
            .map_err(|_| anyhow::anyhow!("Invalid video.codec '{c}'. Expected: hevc, h264, av1."))?;
    }
    if let Some(ref h) = cfg.video.hw {
        HwAccel::from_str(h, true)
            .map_err(|_| anyhow::anyhow!("Invalid video.hw '{h}'. Expected: auto, nvenc, cpu."))?;
    }
    if let Some(j) = cfg.video.jobs {
        if j == 0 {
            bail!("video.jobs must be at least 1.");
        }
    }
    for (name, ov) in &cfg.video.profiles {
        VideoProfile::from_str(name, true).map_err(|_| {
            anyhow::anyhow!(
                "Invalid video profile '{name}' in [video.profiles]. Expected: tiny, small, fast, balanced, high."
            )
        })?;
        if let Some(cq) = ov.cq {
            if cq > 51 {
                bail!("video.profiles.{name}.cq must be between 0 and 51, got {cq}.");
            }
        }
        if let Some(crf) = ov.crf {
            validate_crf(crf, &format!("video.profiles.{name}.crf"))?;
        }
        if let Some(ref preset) = ov.preset {
            validate_preset(preset)?;
        }
        if let Some(ref ab) = ov.audio_bitrate {
            if ab.trim().is_empty() {
                bail!("video.profiles.{name}.audio_bitrate cannot be empty.");
            }
        }
    }
    if let Some(len) = cfg.rename.random_length {
        if len < 4 {
            bail!("rename.random_length must be at least 4, got {len}.");
        }
    }
    Ok(())
}

/// Read the raw configured value (if set) for `key`.
pub fn get_value(cfg: &UserConfig, key: &str) -> Result<Option<String>> {
    if let Some((profile, field)) = parse_profile_key(key)? {
        let ov = cfg.video.profiles.get(&profile);
        let val = match field {
            "cq" => ov.and_then(|o| o.cq.map(|v| v.to_string())),
            "crf" => ov.and_then(|o| o.crf.map(|v| v.to_string())),
            "preset" => ov.and_then(|o| o.preset.clone()),
            "audio_bitrate" => ov.and_then(|o| o.audio_bitrate.clone()),
            _ => unreachable!(),
        };
        return Ok(val);
    }
    let val = match key {
        "img.format" => cfg.img.format.clone(),
        "img.quality" => cfg.img.quality.map(|v| v.to_string()),
        "img.jobs" => cfg.img.jobs.map(|v| v.to_string()),
        "webp.quality" => cfg.webp.quality.map(|v| v.to_string()),
        "video.profile" => cfg.video.profile.clone(),
        "video.codec" => cfg.video.codec.clone(),
        "video.hw" => cfg.video.hw.clone(),
        "video.suffix" => cfg.video.suffix.clone(),
        "video.jobs" => cfg.video.jobs.map(|v| v.to_string()),
        "rename.random_length" => cfg.rename.random_length.map(|v| v.to_string()),
        "general.stats" => cfg.general.stats.map(|v| v.to_string()),
        _ => bail!("Unknown config key '{key}'."),
    };
    Ok(val)
}

/// Validate and set `key` to `value`.
pub fn set_value(cfg: &mut UserConfig, key: &str, value: &str) -> Result<()> {
    if let Some((profile, field)) = parse_profile_key(key)? {
        let ov = cfg.video.profiles.entry(profile).or_default();
        match field {
            "cq" => {
                let cq: u8 = value
                    .trim()
                    .parse()
                    .with_context(|| format!("Invalid {key} '{value}'. Expected integer 0-51."))?;
                if cq > 51 {
                    bail!("{key} must be between 0 and 51, got {cq}.");
                }
                ov.cq = Some(cq);
            }
            "crf" => {
                let crf: u8 = value
                    .trim()
                    .parse()
                    .with_context(|| format!("Invalid {key} '{value}'. Expected integer 0-63."))?;
                validate_crf(crf, key)?;
                ov.crf = Some(crf);
            }
            "preset" => ov.preset = Some(validate_preset(value)?),
            "audio_bitrate" => {
                let trimmed = value.trim();
                if trimmed.is_empty() {
                    bail!("{key} cannot be empty.");
                }
                ov.audio_bitrate = Some(trimmed.to_string());
            }
            _ => unreachable!(),
        }
        return Ok(());
    }
    match key {
        "img.format" => {
            let spec = resolve_spec(value)?;
            cfg.img.format = Some(spec.extension.to_string());
        }
        "img.quality" => cfg.img.quality = Some(parse_quality(value)?),
        "img.jobs" => cfg.img.jobs = Some(parse_positive_usize(value, "img.jobs")?),
        "webp.quality" => cfg.webp.quality = Some(parse_quality(value)?),
        "video.profile" => {
            let p = VideoProfile::from_str(value, true)
                .map_err(|_| anyhow::anyhow!("Invalid video.profile '{value}'. Expected: tiny, small, fast, balanced, high."))?;
            cfg.video.profile = Some(p.to_string());
        }
        "video.codec" => {
            let c = VideoCodec::from_str(value, true)
                .map_err(|_| anyhow::anyhow!("Invalid video.codec '{value}'. Expected: hevc, h264, av1."))?;
            cfg.video.codec = Some(c.to_string());
        }
        "video.hw" => {
            let h = HwAccel::from_str(value, true)
                .map_err(|_| anyhow::anyhow!("Invalid video.hw '{value}'. Expected: auto, nvenc, cpu."))?;
            cfg.video.hw = Some(h.to_string());
        }
        "video.suffix" => cfg.video.suffix = Some(value.to_string()),
        "video.jobs" => cfg.video.jobs = Some(parse_positive_usize(value, "video.jobs")?),
        "rename.random_length" => {
            let len = parse_positive_usize(value, "rename.random_length")?;
            if len < 4 {
                bail!("rename.random_length must be at least 4, got {len}.");
            }
            cfg.rename.random_length = Some(len);
        }
        "general.stats" => cfg.general.stats = Some(parse_bool(value)?),
        _ => bail!("Unknown config key '{key}'."),
    }
    Ok(())
}

/// Remove a user-configured key, returning true if it was previously set.
pub fn unset_value(cfg: &mut UserConfig, key: &str) -> Result<bool> {
    if let Some((profile, field)) = parse_profile_key(key)? {
        let Some(ov) = cfg.video.profiles.get_mut(&profile) else {
            return Ok(false);
        };
        let was_set = match field {
            "cq" => ov.cq.take().is_some(),
            "crf" => ov.crf.take().is_some(),
            "preset" => ov.preset.take().is_some(),
            "audio_bitrate" => ov.audio_bitrate.take().is_some(),
            _ => unreachable!(),
        };
        if ov.is_empty() {
            cfg.video.profiles.remove(&profile);
        }
        return Ok(was_set);
    }
    let was_set = match key {
        "img.format" => cfg.img.format.take().is_some(),
        "img.quality" => cfg.img.quality.take().is_some(),
        "img.jobs" => cfg.img.jobs.take().is_some(),
        "webp.quality" => cfg.webp.quality.take().is_some(),
        "video.profile" => cfg.video.profile.take().is_some(),
        "video.codec" => cfg.video.codec.take().is_some(),
        "video.hw" => cfg.video.hw.take().is_some(),
        "video.suffix" => cfg.video.suffix.take().is_some(),
        "video.jobs" => cfg.video.jobs.take().is_some(),
        "rename.random_length" => cfg.rename.random_length.take().is_some(),
        "general.stats" => cfg.general.stats.take().is_some(),
        _ => bail!("Unknown config key '{key}'."),
    };
    Ok(was_set)
}

/// Resolve whether stats should be shown (CLI flags override config; built-in default is `true`).
pub fn resolve_stats(stats_flag: bool, no_stats_flag: bool, cfg: &UserConfig) -> bool {
    if no_stats_flag {
        false
    } else if stats_flag {
        true
    } else {
        cfg.general.stats.unwrap_or(true)
    }
}

/// List all supported keys with their effective value and source (`config` or `default`).
pub fn list_entries(cfg: &UserConfig) -> Vec<ConfigEntry> {
    fn entry(key: &str, configured: Option<String>, default: &str) -> ConfigEntry {
        match configured {
            Some(val) => ConfigEntry {
                key: key.to_string(),
                value: val,
                source: "config".to_string(),
            },
            None => ConfigEntry {
                key: key.to_string(),
                value: default.to_string(),
                source: "default".to_string(),
            },
        }
    }

    let mut entries = vec![
        entry("img.format", cfg.img.format.clone(), "webp"),
        entry("img.quality", cfg.img.quality.map(|v| v.to_string()), "auto"),
        entry("img.jobs", cfg.img.jobs.map(|v| v.to_string()), "auto"),
        entry(
            "webp.quality",
            cfg.webp.quality.map(|v| v.to_string()),
            &DEFAULT_WEBP_QUALITY.to_string(),
        ),
        entry("video.profile", cfg.video.profile.clone(), "tiny"),
        entry("video.codec", cfg.video.codec.clone(), "hevc"),
        entry("video.hw", cfg.video.hw.clone(), "auto"),
        entry(
            "video.suffix",
            cfg.video.suffix.clone(),
            DEFAULT_VIDEO_SUFFIX,
        ),
        entry("video.jobs", cfg.video.jobs.map(|v| v.to_string()), "1"),
        entry(
            "rename.random_length",
            cfg.rename.random_length.map(|v| v.to_string()),
            &DEFAULT_RANDOM_LENGTH.to_string(),
        ),
        entry(
            "general.stats",
            cfg.general.stats.map(|v| v.to_string()),
            "true",
        ),
    ];

    for (profile, ov) in &cfg.video.profiles {
        if let Some(cq) = ov.cq {
            entries.push(ConfigEntry {
                key: format!("video.profiles.{profile}.cq"),
                value: cq.to_string(),
                source: "config".to_string(),
            });
        }
        if let Some(crf) = ov.crf {
            entries.push(ConfigEntry {
                key: format!("video.profiles.{profile}.crf"),
                value: crf.to_string(),
                source: "config".to_string(),
            });
        }
        if let Some(ref preset) = ov.preset {
            entries.push(ConfigEntry {
                key: format!("video.profiles.{profile}.preset"),
                value: preset.clone(),
                source: "config".to_string(),
            });
        }
        if let Some(ref ab) = ov.audio_bitrate {
            entries.push(ConfigEntry {
                key: format!("video.profiles.{profile}.audio_bitrate"),
                value: ab.clone(),
                source: "config".to_string(),
            });
        }
    }

    entries
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn round_trips_set_get_unset_and_list() {
        let dir = tempdir().unwrap();
        let file = dir.path().join("config.toml");

        let mut cfg = UserConfig::default();
        set_value(&mut cfg, "video.profile", "small").unwrap();
        set_value(&mut cfg, "video.codec", "h264").unwrap();
        set_value(&mut cfg, "video.hw", "cpu").unwrap();
        set_value(&mut cfg, "img.quality", "85").unwrap();
        set_value(&mut cfg, "general.stats", "true").unwrap();
        save_config_to(&file, &cfg).unwrap();

        let loaded = load_config_from(&file).unwrap();
        assert_eq!(get_value(&loaded, "video.profile").unwrap(), Some("small".into()));
        assert_eq!(get_value(&loaded, "video.codec").unwrap(), Some("h264".into()));
        assert_eq!(get_value(&loaded, "img.quality").unwrap(), Some("85".into()));
        assert_eq!(get_value(&loaded, "general.stats").unwrap(), Some("true".into()));

        let entries = list_entries(&loaded);
        let prof = entries.iter().find(|e| e.key == "video.profile").unwrap();
        assert_eq!(prof.value, "small");
        assert_eq!(prof.source, "config");

        let mut updated = loaded;
        assert!(unset_value(&mut updated, "video.profile").unwrap());
        assert!(!unset_value(&mut updated, "video.profile").unwrap());
        assert_eq!(get_value(&updated, "video.profile").unwrap(), None);
    }

    #[test]
    fn rejects_invalid_keys_and_values() {
        let mut cfg = UserConfig::default();
        assert!(set_value(&mut cfg, "unknown.key", "1").is_err());
        assert!(set_value(&mut cfg, "img.format", "bmp").is_err());
        assert!(set_value(&mut cfg, "img.quality", "101").is_err());
        assert!(set_value(&mut cfg, "video.profile", "ultra").is_err());
        assert!(set_value(&mut cfg, "video.codec", "vp9").is_err());
        assert!(set_value(&mut cfg, "video.hw", "cuda").is_err());
        assert!(set_value(&mut cfg, "rename.random_length", "2").is_err());
        assert!(set_value(&mut cfg, "general.stats", "maybe").is_err());
        assert!(set_value(&mut cfg, "video.profiles.ultra.crf", "30").is_err());
        assert!(set_value(&mut cfg, "video.profiles.tiny.codec", "h264").is_err());
        assert!(set_value(&mut cfg, "video.profiles.tiny", "30").is_err());
        assert!(set_value(&mut cfg, "video.crf", "30").is_err());
        assert!(set_value(&mut cfg, "video.preset", "fast").is_err());
        assert!(set_value(&mut cfg, "video.audio_bitrate", "96k").is_err());
    }

    #[test]
    fn supports_per_profile_video_overrides() {
        let dir = tempdir().unwrap();
        let file = dir.path().join("config.toml");

        let mut cfg = UserConfig::default();
        set_value(&mut cfg, "video.profiles.tiny.cq", "36").unwrap();
        set_value(&mut cfg, "video.profiles.tiny.crf", "26").unwrap();
        set_value(&mut cfg, "video.profiles.balanced.audio_bitrate", "160k").unwrap();
        save_config_to(&file, &cfg).unwrap();

        let mut loaded = load_config_from(&file).unwrap();
        assert_eq!(
            get_value(&loaded, "video.profiles.tiny.cq").unwrap(),
            Some("36".into())
        );
        assert_eq!(
            get_value(&loaded, "video.profiles.tiny.crf").unwrap(),
            Some("26".into())
        );
        assert_eq!(
            get_value(&loaded, "video.profiles.balanced.audio_bitrate").unwrap(),
            Some("160k".into())
        );
        assert_eq!(
            loaded.video.profile_override(VideoProfile::Tiny).and_then(|o| o.cq),
            Some(36)
        );
        assert_eq!(
            loaded.video.profile_override(VideoProfile::Tiny).and_then(|o| o.crf),
            Some(26)
        );

        let entries = list_entries(&loaded);
        assert!(entries
            .iter()
            .any(|e| e.key == "video.profiles.tiny.cq" && e.value == "36" && e.source == "config"));
        assert!(entries
            .iter()
            .any(|e| e.key == "video.profiles.tiny.crf" && e.value == "26" && e.source == "config"));

        assert!(unset_value(&mut loaded, "video.profiles.tiny.cq").unwrap());
        assert!(loaded.video.profiles.contains_key("tiny"));
        assert!(unset_value(&mut loaded, "video.profiles.tiny.crf").unwrap());
        assert!(!loaded.video.profiles.contains_key("tiny"));
    }
}
