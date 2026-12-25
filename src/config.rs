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

pub const VALID_NVENC_PRESETS: &[&str] = &["p1", "p2", "p3", "p4", "p5", "p6", "p7"];

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, clap::ValueEnum)]
pub enum VideoCodec {
    #[default]
    Hevc,
    H264,
    Av1,
}

impl std::fmt::Display for VideoCodec {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let name = match self {
            Self::Hevc => "hevc",
            Self::H264 => "h264",
            Self::Av1 => "av1",
        };
        f.write_str(name)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq, Default, clap::ValueEnum)]
pub enum HwAccel {
    #[default]
    Auto,
    Nvenc,
    Cpu,
}

impl std::fmt::Display for HwAccel {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let name = match self {
            Self::Auto => "auto",
            Self::Nvenc => "nvenc",
            Self::Cpu => "cpu",
        };
        f.write_str(name)
    }
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum VideoEncoder {
    HevcNvenc,
    H264Nvenc,
    Av1Nvenc,
    Libx265,
    Libx264,
    LibSvtAv1,
}

impl VideoEncoder {
    pub fn ffmpeg_name(self) -> &'static str {
        match self {
            Self::HevcNvenc => "hevc_nvenc",
            Self::H264Nvenc => "h264_nvenc",
            Self::Av1Nvenc => "av1_nvenc",
            Self::Libx265 => "libx265",
            Self::Libx264 => "libx264",
            Self::LibSvtAv1 => "libsvtav1",
        }
    }

    pub fn is_nvenc(self) -> bool {
        matches!(self, Self::HevcNvenc | Self::H264Nvenc | Self::Av1Nvenc)
    }
}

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
    /// Return default `(crf_or_cq, preset, audio_bitrate)` for this profile and encoder.
    pub fn defaults_for(self, encoder: VideoEncoder) -> (u8, &'static str, &'static str) {
        match encoder {
            VideoEncoder::HevcNvenc => match self {
                Self::Tiny => (36, "p7", "64k"),
                Self::Small => (33, "p6", "96k"),
                Self::Fast => (31, "p4", "96k"),
                Self::Balanced => (28, "p6", "128k"),
                Self::High => (23, "p7", "160k"),
            },
            VideoEncoder::H264Nvenc => match self {
                Self::Tiny => (30, "p7", "64k"),
                Self::Small => (28, "p6", "96k"),
                Self::Fast => (26, "p4", "96k"),
                Self::Balanced => (24, "p6", "128k"),
                Self::High => (19, "p7", "160k"),
            },
            VideoEncoder::Av1Nvenc => match self {
                Self::Tiny => (34, "p7", "64k"),
                Self::Small => (32, "p6", "96k"),
                Self::Fast => (30, "p4", "96k"),
                Self::Balanced => (28, "p6", "128k"),
                Self::High => (23, "p7", "160k"),
            },
            VideoEncoder::Libx265 => match self {
                Self::Tiny => (28, "slow", "64k"),
                Self::Small => (26, "medium", "96k"),
                Self::Fast => (26, "fast", "96k"),
                Self::Balanced => (23, "medium", "128k"),
                Self::High => (19, "slow", "160k"),
            },
            VideoEncoder::Libx264 => match self {
                Self::Tiny => (28, "veryslow", "64k"),
                Self::Small => (28, "slow", "96k"),
                Self::Fast => (26, "fast", "96k"),
                Self::Balanced => (23, "medium", "128k"),
                Self::High => (19, "slow", "160k"),
            },
            VideoEncoder::LibSvtAv1 => match self {
                Self::Tiny => (35, "6", "64k"),
                Self::Small => (32, "7", "96k"),
                Self::Fast => (30, "8", "96k"),
                Self::Balanced => (28, "6", "128k"),
                Self::High => (24, "5", "160k"),
            },
        }
    }

    /// Return default `(crf, preset, audio_bitrate)` for `libx264`.
    pub fn defaults(self) -> (u8, &'static str, &'static str) {
        self.defaults_for(VideoEncoder::Libx264)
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
