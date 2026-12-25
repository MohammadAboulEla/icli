//! Central configuration and image format specifications for icli.

use anyhow::{bail, Result};

/// Supported input image extensions (lowercase, without leading dot).
/// AVIF is intentionally excluded for now to avoid native libdav1d setup on Windows.
pub const SUPPORTED_IMAGE_EXTENSIONS: &[&str] = &[
    "png", "jpg", "jpeg", "gif", "webp", "bmp", "tiff", "tif", "ico",
];

pub const SUPPORTED_VIDEO_EXTENSIONS: &[&str] = &[
    "mp4", "mkv", "mov", "webm", "avi", "m4v", "flv", "wmv",
];

pub const DEFAULT_JPG_QUALITY: u8 = 95;
pub const DEFAULT_WEBP_QUALITY: u8 = 90;
pub const DEFAULT_VIDEO_SUFFIX: &str = "_compressed";
pub const DEFAULT_VIDEO_MUTE_SUFFIX: &str = "_muted";

pub const VALID_FFMPEG_PRESETS: &[&str] = &[
    "ultrafast", "superfast", "veryfast", "faster", "fast", "medium", "slow", "slower", "veryslow",
    "placebo",
];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, clap::ValueEnum)]
pub enum VideoProfile {
    #[default]
    Tiny,
    Small,
    Fast,
    Balanced,
    High,
}

impl std::fmt::Display for VideoProfile {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let name = match self {
            Self::Tiny => "tiny",
            Self::Small => "small",
            Self::Fast => "fast",
            Self::Balanced => "balanced",
            Self::High => "high",
        };
        f.write_str(name)
    }
}

impl VideoProfile {
    /// Return default `(crf, preset, audio_bitrate)` for this profile.
    pub fn defaults(self) -> (u8, &'static str, &'static str) {
        match self {
            Self::Tiny => (28, "veryslow", "64k"),
            Self::Small => (28, "slow", "96k"),
            Self::Fast => (26, "fast", "96k"),
            Self::Balanced => (23, "medium", "128k"),
            Self::High => (19, "slow", "160k"),
        }
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, clap::ValueEnum)]
pub enum MediaType {
    #[default]
    Images,
    Videos,
    All,
}

impl std::fmt::Display for MediaType {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let name = match self {
            Self::Images => "images",
            Self::Videos => "videos",
            Self::All => "all",
        };
        f.write_str(name)
    }
}

impl MediaType {
    /// Return the default sequential rename prefix for this media type.
    pub fn default_seq_base_name(self) -> &'static str {
        match self {
            Self::Images => "img",
            Self::Videos => "vid",
            Self::All => "media",
        }
    }
}

pub const RENAME_LOG_FILENAME: &str = ".icli_rename_log.json";
pub const LEGACY_RENAME_LOG_FILENAME: &str = "rename_log.json";
pub const ARCHIVE_DIR: &str = "icli_archive";
pub const LEGACY_ARCHIVE_DIR: &str = "safe_to_delete";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum TargetFormat {
    Jpg,
    Webp,
    Png,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct FormatSpec {
    pub target: TargetFormat,
    pub display_name: &'static str,
    pub extension: &'static str,
    pub skip_extensions: &'static [&'static str],
    pub supports_quality: bool,
    pub supports_alpha: bool,
    pub default_quality: Option<u8>,
    pub supports_lossless: bool,
}

pub const JPG_SPEC: FormatSpec = FormatSpec {
    target: TargetFormat::Jpg,
    display_name: "JPEG",
    extension: "jpg",
    skip_extensions: &["jpg", "jpeg"],
    supports_quality: true,
    supports_alpha: false,
    default_quality: Some(DEFAULT_JPG_QUALITY),
    supports_lossless: false,
};

pub const WEBP_SPEC: FormatSpec = FormatSpec {
    target: TargetFormat::Webp,
    display_name: "WEBP",
    extension: "webp",
    skip_extensions: &["webp"],
    supports_quality: true,
    supports_alpha: true,
    default_quality: Some(DEFAULT_WEBP_QUALITY),
    supports_lossless: true,
};

pub const PNG_SPEC: FormatSpec = FormatSpec {
    target: TargetFormat::Png,
    display_name: "PNG",
    extension: "png",
    skip_extensions: &["png"],
    supports_quality: false,
    supports_alpha: true,
    default_quality: None,
    supports_lossless: false,
};

/// Return true if the extension (with or without leading dot) is supported.
pub fn is_supported_extension(ext: &str) -> bool {
    let normalized = ext.trim_start_matches('.').to_ascii_lowercase();
    SUPPORTED_IMAGE_EXTENSIONS
        .iter()
        .any(|&item| item == normalized)
}

/// Return true if the video extension (with or without leading dot) is supported.
pub fn is_supported_video_extension(ext: &str) -> bool {
    let normalized = ext.trim_start_matches('.').to_ascii_lowercase();
    SUPPORTED_VIDEO_EXTENSIONS
        .iter()
        .any(|&item| item == normalized)
}

/// Resolve a user-supplied format string into its FormatSpec.
pub fn resolve_spec(fmt: &str) -> Result<FormatSpec> {
    let normalized = fmt.trim_start_matches('.').to_ascii_lowercase();
    match normalized.as_str() {
        "jpg" | "jpeg" => Ok(JPG_SPEC),
        "webp" => Ok(WEBP_SPEC),
        "png" => Ok(PNG_SPEC),
        _ => bail!(
            "Unsupported format '{fmt}'. Supported formats: jpeg, jpg, png, webp"
        ),
    }
}
