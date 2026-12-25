//! Video compression and trimming engine backed by ffmpeg.

use std::collections::HashSet;
use std::ffi::OsString;
use std::fs::{self, File};
use std::io::{ErrorKind, Read, Seek, SeekFrom};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::OnceLock;
use std::time::Duration;

use anyhow::{bail, Context, Result};
use indicatif::{ProgressBar, ProgressStyle};
use rayon::prelude::*;
use serde::Serialize;

use crate::config::{
    HwAccel, VideoCodec, VideoEncoder, VideoProfile, VALID_FFMPEG_PRESETS, VALID_NVENC_PRESETS,
};
use crate::core::cancel::{is_cancelled, TempFileGuard};
use crate::core::converter::ConversionStatus;
use crate::core::files::list_videos;
use crate::core::safe_delete::move_to_safe_delete;

static VIDEO_TEMP_COUNTER: AtomicU64 = AtomicU64::new(0);
static FFPROBE_AVAILABLE: OnceLock<bool> = OnceLock::new();
static AVAILABLE_NVENC_ENCODERS: OnceLock<HashSet<String>> = OnceLock::new();

const ICLI_COMPRESSED_TAG_KEY: &str = "icli_compressed";
const ICLI_MUTED_TAG_KEY: &str = "icli_muted";
const METADATA_SCAN_WINDOW_BYTES: usize = 256 * 1024;

#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct IcliVideoTags {
    pub compressed: bool,
    pub muted: bool,
}

fn contains_bytes(haystack: &[u8], needle: &[u8]) -> bool {
    !needle.is_empty() && haystack.windows(needle.len()).any(|w| w == needle)
}

fn is_ffprobe_available() -> bool {
    *FFPROBE_AVAILABLE.get_or_init(|| {
        Command::new("ffprobe")
            .arg("-version")
            .stdout(Stdio::null())
            .stderr(Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    })
}

fn probe_icli_tags(path: &Path) -> Option<IcliVideoTags> {
    if !is_ffprobe_available() {
        return None;
    }
    let output = Command::new("ffprobe")
        .args([
            "-v",
            "error",
            "-show_entries",
            "format_tags=icli_compressed,icli_muted",
            "-of",
            "json",
        ])
        .arg(path)
        .output()
        .ok()?;
    if !output.status.success() {
        return None;
    }
    let parsed: serde_json::Value = serde_json::from_slice(&output.stdout).ok()?;
    let tags_obj = parsed.get("format")?.get("tags")?.as_object()?;
    let mut tags = IcliVideoTags::default();
    for (k, v) in tags_obj {
        let is_one = v.as_str().is_some_and(|s| s.trim() == "1");
        if k.eq_ignore_ascii_case(ICLI_COMPRESSED_TAG_KEY) && is_one {
            tags.compressed = true;
        } else if k.eq_ignore_ascii_case(ICLI_MUTED_TAG_KEY) && is_one {
            tags.muted = true;
        }
    }
    Some(tags)
}

/// Inspect an MP4/M4V/MOV file for `icli_*` tags using `ffprobe`, falling back to a byte-window scan.
pub fn read_icli_video_tags(path: &Path) -> IcliVideoTags {
    let is_mp4_family = path
        .extension()
        .and_then(|e| e.to_str())
        .is_some_and(|e| matches!(e.to_ascii_lowercase().as_str(), "mp4" | "m4v" | "mov"));
    if !is_mp4_family {
        return IcliVideoTags::default();
    }

    if let Some(probed) = probe_icli_tags(path) {
        return probed;
    }

    read_icli_video_tags_bytes(path)
}

fn read_icli_video_tags_bytes(path: &Path) -> IcliVideoTags {

    let Ok(mut file) = File::open(path) else {
        return IcliVideoTags::default();
    };
    let Ok(meta) = file.metadata() else {
        return IcliVideoTags::default();
    };
    let file_len = meta.len();

    let comp_needle = b"mdtaicli_compressed";
    let mute_needle = b"mdtaicli_muted";

    let mut tags = IcliVideoTags::default();
    let head_len = file_len.min(METADATA_SCAN_WINDOW_BYTES as u64) as usize;
    let mut buf = vec![0u8; head_len];
    if file.read_exact(&mut buf).is_ok() {
        tags.compressed |= contains_bytes(&buf, comp_needle);
        tags.muted |= contains_bytes(&buf, mute_needle);
    }

    if (!tags.compressed || !tags.muted) && file_len > METADATA_SCAN_WINDOW_BYTES as u64 {
        let tail_start = file_len - METADATA_SCAN_WINDOW_BYTES as u64;
        if file.seek(SeekFrom::Start(tail_start)).is_ok() {
            let mut tail = vec![0u8; METADATA_SCAN_WINDOW_BYTES];
            if file.read_exact(&mut tail).is_ok() {
                tags.compressed |= contains_bytes(&tail, comp_needle);
                tags.muted |= contains_bytes(&tail, mute_needle);
            }
        }
    }

    tags
}

#[derive(Debug, Clone, Copy, Default, PartialEq)]
pub struct TrimRange {
    pub start_secs: Option<f64>,
    pub duration_secs: Option<f64>,
}

fn available_nvenc_encoders() -> &'static HashSet<String> {
    AVAILABLE_NVENC_ENCODERS.get_or_init(|| {
        let mut found = HashSet::new();
        let Ok(output) = Command::new("ffmpeg")
            .args(["-hide_banner", "-encoders"])
            .output()
        else {
            return found;
        };
        if !output.status.success() {
            return found;
        }
        let stdout = String::from_utf8_lossy(&output.stdout);
        for candidate in ["hevc_nvenc", "h264_nvenc", "av1_nvenc"] {
            if stdout.contains(candidate) {
                found.insert(candidate.to_string());
            }
        }
        found
    })
}

fn cpu_encoder_for(codec: VideoCodec) -> VideoEncoder {
    match codec {
        VideoCodec::Hevc => VideoEncoder::Libx265,
        VideoCodec::H264 => VideoEncoder::Libx264,
        VideoCodec::Av1 => VideoEncoder::LibSvtAv1,
    }
}

fn nvenc_encoder_for(codec: VideoCodec) -> VideoEncoder {
    match codec {
        VideoCodec::Hevc => VideoEncoder::HevcNvenc,
        VideoCodec::H264 => VideoEncoder::H264Nvenc,
        VideoCodec::Av1 => VideoEncoder::Av1Nvenc,
    }
}

/// Resolve the ffmpeg encoder using a caller-supplied NVENC availability check.
pub fn resolve_encoder_with<F>(codec: VideoCodec, hw: HwAccel, has_nvenc: F) -> VideoEncoder
where
    F: Fn(&str) -> bool,
{
    match hw {
        HwAccel::Cpu => cpu_encoder_for(codec),
        HwAccel::Nvenc => nvenc_encoder_for(codec),
        HwAccel::Auto => {
            let gpu = nvenc_encoder_for(codec);
            if has_nvenc(gpu.ffmpeg_name()) {
                gpu
            } else {
                cpu_encoder_for(codec)
            }
        }
    }
}

/// Return true if `preset` is valid for the given `encoder`'s preset family.
pub fn is_preset_compatible(preset: &str, encoder: VideoEncoder) -> bool {
    let norm = preset.trim().to_ascii_lowercase();
    if encoder.is_nvenc() {
        VALID_NVENC_PRESETS.contains(&norm.as_str())
    } else if encoder == VideoEncoder::LibSvtAv1 {
        norm.parse::<u8>().is_ok_and(|n| n <= 13)
    } else {
        VALID_FFMPEG_PRESETS.contains(&norm.as_str())
    }
}

/// Resolve the ffmpeg encoder for the requested codec and hardware acceleration mode.
pub fn resolve_encoder(codec: VideoCodec, hw: HwAccel) -> VideoEncoder {
    resolve_encoder_with(codec, hw, |name| available_nvenc_encoders().contains(name))
}

#[derive(Debug, Clone)]
pub struct VideoOptions {
    pub profile: VideoProfile,
    pub codec: VideoCodec,
    pub hw: HwAccel,
    pub crf: Option<u8>,
    pub preset: Option<String>,
    pub audio_bitrate: Option<String>,
    pub no_audio: bool,
    pub mute_only: bool,
    pub trim: TrimRange,
    pub scale: Option<u32>,
    pub fps: Option<u32>,
    pub suffix: String,
    pub output_dir: Option<PathBuf>,
    pub overwrite: bool,
    pub clear_original: bool,
    pub force: bool,
    pub dry_run: bool,
    pub jobs: usize,
    pub show_progress: bool,
}

#[derive(Debug, Clone, Serialize)]
pub struct VideoFileResult {
    pub source: PathBuf,
    pub target: Option<PathBuf>,
    pub status: ConversionStatus,
    pub message: String,
    pub command_preview: Option<String>,
    pub source_bytes: u64,
    pub target_bytes: u64,
}

impl VideoFileResult {
    pub fn is_dry_run(&self) -> bool {
        self.message == "dry-run"
    }

    fn failed(
        source: &Path,
        target: Option<PathBuf>,
        message: impl Into<String>,
        source_bytes: u64,
    ) -> Self {
        Self {
            source: source.to_path_buf(),
            target,
            status: ConversionStatus::Failed,
            message: message.into(),
            command_preview: None,
            source_bytes,
            target_bytes: 0,
        }
    }

    fn skipped(
        source: &Path,
        target: Option<PathBuf>,
        message: impl Into<String>,
        source_bytes: u64,
    ) -> Self {
        Self {
            source: source.to_path_buf(),
            target,
            status: ConversionStatus::Skipped,
            message: message.into(),
            command_preview: None,
            source_bytes,
            target_bytes: 0,
        }
    }
}

#[derive(Debug, Default, Serialize)]
pub struct BatchVideoResult {
    pub results: Vec<VideoFileResult>,
}

impl BatchVideoResult {
    pub fn converted_count(&self) -> usize {
        self.results
            .iter()
            .filter(|r| r.status == ConversionStatus::Converted)
            .count()
    }

    pub fn skipped_count(&self) -> usize {
        self.results
            .iter()
            .filter(|r| r.status == ConversionStatus::Skipped)
            .count()
    }

    pub fn failed_count(&self) -> usize {
        self.results
            .iter()
            .filter(|r| r.status == ConversionStatus::Failed)
            .count()
    }

    pub fn total_source_bytes(&self) -> u64 {
        self.results
            .iter()
            .filter(|r| r.status == ConversionStatus::Converted && !r.is_dry_run())
            .map(|r| r.source_bytes)
            .sum()
    }

    pub fn total_target_bytes(&self) -> u64 {
        self.results
            .iter()
            .filter(|r| r.status == ConversionStatus::Converted && !r.is_dry_run())
            .map(|r| r.target_bytes)
            .sum()
    }
}

/// Parse a timestamp in `SS`, `SS.ms`, `MM:SS`, or `HH:MM:SS` format into seconds.
pub fn parse_timestamp(raw: &str) -> Result<f64> {
    let trimmed = raw.trim();
    if trimmed.is_empty() {
        bail!("Timestamp cannot be empty.");
    }
    if trimmed.starts_with('-') {
        bail!("Timestamp cannot be negative: '{raw}'.");
    }

    let parts: Vec<&str> = trimmed.split(':').collect();
    let secs = match parts.len() {
        1 => parts[0]
            .parse::<f64>()
            .with_context(|| format!("Invalid timestamp '{raw}'."))?,
        2 => {
            let minutes = parts[0]
                .parse::<u64>()
                .with_context(|| format!("Invalid minutes in timestamp '{raw}'."))?;
            let seconds = parts[1]
                .parse::<f64>()
                .with_context(|| format!("Invalid seconds in timestamp '{raw}'."))?;
            if !seconds.is_finite() || seconds < 0.0 || seconds >= 60.0 {
                bail!("Seconds must be in [0, 60) in timestamp '{raw}'.");
            }
            (minutes as f64) * 60.0 + seconds
        }
        3 => {
            let hours = parts[0]
                .parse::<u64>()
                .with_context(|| format!("Invalid hours in timestamp '{raw}'."))?;
            let minutes = parts[1]
                .parse::<u64>()
                .with_context(|| format!("Invalid minutes in timestamp '{raw}'."))?;
            let seconds = parts[2]
                .parse::<f64>()
                .with_context(|| format!("Invalid seconds in timestamp '{raw}'."))?;
            if minutes >= 60 {
                bail!("Minutes must be in [0, 60) in timestamp '{raw}'.");
            }
            if !seconds.is_finite() || seconds < 0.0 || seconds >= 60.0 {
                bail!("Seconds must be in [0, 60) in timestamp '{raw}'.");
            }
            (hours as f64) * 3600.0 + (minutes as f64) * 60.0 + seconds
        }
        _ => bail!("Invalid timestamp '{raw}'. Use SS, MM:SS, or HH:MM:SS."),
    };

    if !secs.is_finite() || secs < 0.0 {
        bail!("Invalid timestamp '{raw}'.");
    }

    Ok(secs)
}

fn format_seconds(secs: f64) -> String {
    if secs.fract().abs() < 1e-9 {
        format!("{}", secs.round() as u64)
    } else {
        let s = format!("{secs:.3}");
        s.trim_end_matches('0').trim_end_matches('.').to_string()
    }
}

/// Resolve trim arguments into `start_secs` and `duration_secs` (avoiding ffmpeg's `-ss`/`-to` trap).
pub fn resolve_trim(
    trim: Option<&str>,
    from: Option<&str>,
    to: Option<&str>,
    duration: Option<&str>,
) -> Result<TrimRange> {
    if trim.is_some() && (from.is_some() || to.is_some() || duration.is_some()) {
        bail!("Cannot combine --trim with --from, --to, or --duration.");
    }
    if to.is_some() && duration.is_some() {
        bail!("Cannot combine --to with --duration.");
    }

    let (from_secs, to_secs) = if let Some(expr) = trim {
        let trimmed = expr.trim();
        let parts: Vec<&str> = trimmed.split('-').collect();
        if parts.len() != 2 {
            bail!("Invalid --trim value '{expr}'. Use formats like '10-20', '-42', or '10-'.");
        }
        let start_part = parts[0].trim();
        let end_part = parts[1].trim();
        if start_part.is_empty() && end_part.is_empty() {
            bail!("Invalid --trim value '{expr}'. Provide a start and/or end timestamp.");
        }
        let start = if start_part.is_empty() {
            None
        } else {
            Some(parse_timestamp(start_part)?)
        };
        let end = if end_part.is_empty() {
            None
        } else {
            Some(parse_timestamp(end_part)?)
        };
        (start, end)
    } else {
        let start = match from {
            Some(v) => Some(parse_timestamp(v)?),
            None => None,
        };
        let end = match to {
            Some(v) => Some(parse_timestamp(v)?),
            None => None,
        };
        (start, end)
    };

    if let Some(dur_raw) = duration {
        let dur = parse_timestamp(dur_raw)?;
        if dur <= 0.0 {
            bail!("Duration must be greater than 0.");
        }
        return Ok(TrimRange {
            start_secs: from_secs,
            duration_secs: Some(dur),
        });
    }

    match (from_secs, to_secs) {
        (Some(start), Some(end)) => {
            if end <= start {
                bail!(
                    "End timestamp ({}) must be greater than start timestamp ({}).",
                    format_seconds(end),
                    format_seconds(start)
                );
            }
            Ok(TrimRange {
                start_secs: Some(start),
                duration_secs: Some(end - start),
            })
        }
        (None, Some(end)) => {
            if end <= 0.0 {
                bail!("End timestamp must be greater than 0.");
            }
            Ok(TrimRange {
                start_secs: None,
                duration_secs: Some(end),
            })
        }
        (Some(start), None) => Ok(TrimRange {
            start_secs: Some(start),
            duration_secs: None,
        }),
        (None, None) => Ok(TrimRange::default()),
    }
}

/// Build the `-vf` filter string with even dimensions and downscale-only `--scale`.
pub fn build_video_filter(scale_height: Option<u32>) -> Result<String> {
    match scale_height {
        Some(h) => {
            if h < 2 {
                bail!("Scale height must be at least 2 pixels, got {h}.");
            }
            Ok(format!("scale=-2:trunc(min({h},ih)/2)*2"))
        }
        None => Ok("scale=trunc(iw/2)*2:trunc(ih/2)*2".to_string()),
    }
}

fn validate_options(opts: &VideoOptions) -> Result<(VideoEncoder, u8, String, String)> {
    if opts.mute_only {
        if opts.crf.is_some()
            || opts.preset.is_some()
            || opts.audio_bitrate.is_some()
            || opts.scale.is_some()
            || opts.fps.is_some()
        {
            bail!(
                "Cannot combine --mute with re-encoding options (--crf, --preset, --audio-bitrate, --scale, --fps)."
            );
        }
        if opts.jobs == 0 {
            bail!("Jobs must be at least 1.");
        }
        return Ok((VideoEncoder::Libx264, 0, String::new(), String::new()));
    }

    let encoder = resolve_encoder(opts.codec, opts.hw);
    let (default_crf, default_preset, default_audio) = opts.profile.defaults_for(encoder);
    let crf = opts.crf.unwrap_or(default_crf);
    let max_crf = if encoder == VideoEncoder::LibSvtAv1 {
        63
    } else {
        51
    };
    if crf > max_crf {
        bail!(
            "CRF/CQ must be between 0 and {max_crf} for {}, got {crf}.",
            encoder.ffmpeg_name()
        );
    }

    let preset = opts
        .preset
        .as_deref()
        .unwrap_or(default_preset)
        .trim()
        .to_ascii_lowercase();
    if encoder.is_nvenc() {
        if !VALID_NVENC_PRESETS.contains(&preset.as_str()) {
            bail!(
                "Invalid NVENC preset '{preset}'. Valid presets: {}",
                VALID_NVENC_PRESETS.join(", ")
            );
        }
    } else if encoder == VideoEncoder::LibSvtAv1 {
        let valid_av1 = preset.parse::<u8>().is_ok_and(|n| n <= 13);
        if !valid_av1 {
            bail!("Invalid SVT-AV1 preset '{preset}'. Expected an integer between 0 and 13.");
        }
    } else if !VALID_FFMPEG_PRESETS.contains(&preset.as_str()) {
        bail!(
            "Invalid ffmpeg preset '{preset}'. Valid presets: {}",
            VALID_FFMPEG_PRESETS.join(", ")
        );
    }

    let audio_bitrate = opts
        .audio_bitrate
        .as_deref()
        .unwrap_or(default_audio)
        .trim()
        .to_string();
    if !opts.no_audio && audio_bitrate.is_empty() {
        bail!("Audio bitrate cannot be empty.");
    }

    if let Some(h) = opts.scale {
        if h < 2 {
            bail!("Scale height must be at least 2 pixels, got {h}.");
        }
    }
    if let Some(fps) = opts.fps {
        if fps == 0 {
            bail!("FPS must be at least 1.");
        }
    }
    if opts.jobs == 0 {
        bail!("Jobs must be at least 1.");
    }

    Ok((encoder, crf, preset, audio_bitrate))
}

/// Build ffmpeg CLI arguments for compressing `source` into `output`.
pub fn build_ffmpeg_args(source: &Path, output: &Path, opts: &VideoOptions) -> Result<Vec<OsString>> {
    let (encoder, crf, preset, audio_bitrate) = validate_options(opts)?;

    let mut args: Vec<OsString> = vec![
        "-hide_banner".into(),
        "-loglevel".into(),
        "error".into(),
        "-y".into(),
    ];

    if let Some(start) = opts.trim.start_secs {
        args.push("-ss".into());
        args.push(format_seconds(start).into());
    }

    args.push("-i".into());
    args.push(source.as_os_str().to_owned());

    if let Some(duration) = opts.trim.duration_secs {
        args.push("-t".into());
        args.push(format_seconds(duration).into());
    }

    if opts.mute_only {
        args.extend([
            "-c:v".into(),
            "copy".into(),
            "-an".into(),
            "-map_metadata".into(),
            "0".into(),
            "-movflags".into(),
            "+faststart+use_metadata_tags".into(),
            "-metadata".into(),
            format!("{ICLI_MUTED_TAG_KEY}=1").into(),
            "-f".into(),
            "mp4".into(),
            output.as_os_str().to_owned(),
        ]);
        return Ok(args);
    }

    let filter = build_video_filter(opts.scale)?;
    args.push("-vf".into());
    args.push(filter.into());

    if let Some(fps) = opts.fps {
        args.push("-r".into());
        args.push(fps.to_string().into());
    }

    if encoder.is_nvenc() {
        args.extend([
            "-c:v".into(),
            encoder.ffmpeg_name().into(),
            "-preset".into(),
            preset.into(),
            "-tune".into(),
            "hq".into(),
            "-rc".into(),
            "vbr".into(),
            "-cq".into(),
            crf.to_string().into(),
            "-b:v".into(),
            "0".into(),
            "-spatial-aq".into(),
            "1".into(),
            "-temporal-aq".into(),
            "1".into(),
            "-rc-lookahead".into(),
            "32".into(),
            "-multipass".into(),
            "fullres".into(),
            "-bf".into(),
            "4".into(),
            "-b_ref_mode".into(),
            "middle".into(),
            "-pix_fmt".into(),
            "yuv420p".into(),
        ]);
        if encoder == VideoEncoder::HevcNvenc {
            args.extend(["-tag:v".into(), "hvc1".into()]);
        }
    } else {
        args.extend([
            "-c:v".into(),
            encoder.ffmpeg_name().into(),
            "-preset".into(),
            preset.into(),
            "-crf".into(),
            crf.to_string().into(),
            "-pix_fmt".into(),
            "yuv420p".into(),
        ]);
        if encoder == VideoEncoder::Libx265 {
            args.extend(["-tag:v".into(), "hvc1".into()]);
        }
    }

    args.extend([
        "-map_metadata".into(),
        "0".into(),
        "-movflags".into(),
        "+faststart+use_metadata_tags".into(),
        "-metadata".into(),
        format!("{ICLI_COMPRESSED_TAG_KEY}=1").into(),
    ]);

    if opts.no_audio {
        args.push("-an".into());
        args.push("-metadata".into());
        args.push(format!("{ICLI_MUTED_TAG_KEY}=1").into());
    } else {
        args.extend([
            "-c:a".into(),
            "aac".into(),
            "-b:a".into(),
            audio_bitrate.into(),
        ]);
    }

    args.extend(["-f".into(), "mp4".into(), output.as_os_str().to_owned()]);

    Ok(args)
}

fn quote_preview_arg(arg: &OsString) -> String {
    let s = arg.to_string_lossy();
    if s.chars().any(|c| matches!(c, ' ' | '\t' | ',' | '(' | ')' | '*')) {
        format!("\"{s}\"")
    } else {
        s.into_owned()
    }
}

/// Format a concise one-line summary of the resolved encoding settings.
pub fn describe_video_settings(opts: &VideoOptions) -> Result<String> {
    let (encoder, crf, preset, audio_bitrate) = validate_options(opts)?;
    let mut parts: Vec<String> = Vec::new();

    if opts.mute_only {
        parts.push("stream-copy (mute only, -an)".to_string());
    } else {
        let hw_label = if encoder.is_nvenc() { "GPU" } else { "CPU" };
        let q_label = if encoder.is_nvenc() { "cq" } else { "crf" };
        let audio_label = if opts.no_audio {
            "none".to_string()
        } else {
            audio_bitrate
        };
        parts.push(format!("{} ({hw_label})", encoder.ffmpeg_name()));
        parts.push(format!("profile: {}", opts.profile));
        parts.push(format!("{q_label}: {crf}"));
        parts.push(format!("preset: {preset}"));
        parts.push(format!("audio: {audio_label}"));
    }

    if let Some(h) = opts.scale {
        parts.push(format!("scale: {h}p"));
    }
    if let Some(fps) = opts.fps {
        parts.push(format!("fps: {fps}"));
    }
    match (opts.trim.start_secs, opts.trim.duration_secs) {
        (Some(start), Some(dur)) => parts.push(format!(
            "trim: from {}s for {}s",
            format_seconds(start),
            format_seconds(dur)
        )),
        (Some(start), None) => parts.push(format!("trim: from {}s", format_seconds(start))),
        (None, Some(dur)) => parts.push(format!("trim: for {}s", format_seconds(dur))),
        (None, None) => {}
    }
    if opts.jobs > 1 {
        parts.push(format!("jobs: {}", opts.jobs));
    }

    Ok(parts.join(" | "))
}

/// Format a human-readable ffmpeg command line for `--dry-run` preview.
pub fn format_ffmpeg_command(source: &Path, target: &Path, opts: &VideoOptions) -> Result<String> {
    let args = build_ffmpeg_args(source, target, opts)?;
    let mut parts = Vec::with_capacity(args.len() + 1);
    parts.push("ffmpeg".to_string());
    for arg in &args {
        parts.push(quote_preview_arg(arg));
    }
    Ok(parts.join(" "))
}

/// Verify that `ffmpeg` is available on `PATH`.
pub fn ensure_ffmpeg_available() -> Result<()> {
    match Command::new("ffmpeg").arg("-version").output() {
        Ok(out) if out.status.success() => Ok(()),
        Ok(out) => bail!(
            "ffmpeg exited with status {}. Check your ffmpeg installation.",
            out.status
        ),
        Err(err) if err.kind() == ErrorKind::NotFound => {
            bail!("ffmpeg was not found in PATH. Install ffmpeg and make sure it is available in your PATH.")
        }
        Err(err) => Err(err).context("Failed to execute ffmpeg"),
    }
}

pub fn resolve_target_path(
    source: &Path,
    output_dir: Option<&Path>,
    root_dir: Option<&Path>,
    suffix: &str,
) -> PathBuf {
    let stem = source
        .file_stem()
        .and_then(|s| s.to_str())
        .unwrap_or("video");

    match output_dir {
        Some(out_dir) => {
            let rel_parent = match root_dir {
                Some(root) => source
                    .strip_prefix(root)
                    .ok()
                    .and_then(|rel| rel.parent())
                    .unwrap_or_else(|| Path::new("")),
                None => Path::new(""),
            };
            let dest_dir = if rel_parent.as_os_str().is_empty() {
                out_dir.to_path_buf()
            } else {
                out_dir.join(rel_parent)
            };
            dest_dir.join(format!("{stem}.mp4"))
        }
        None => {
            let parent = source.parent().unwrap_or_else(|| Path::new("."));
            parent.join(format!("{stem}{suffix}.mp4"))
        }
    }
}

fn make_temp_output_path(target: &Path) -> PathBuf {
    let parent = target.parent().unwrap_or_else(|| Path::new("."));
    let name = target
        .file_name()
        .and_then(|n| n.to_str())
        .unwrap_or("video.mp4");
    let seq = VIDEO_TEMP_COUNTER.fetch_add(1, Ordering::Relaxed);
    let pid = std::process::id();
    parent.join(format!(".{name}.icli_tmp_{pid}_{seq}.mp4"))
}

fn run_ffmpeg_to_target(
    source: &Path,
    target: &Path,
    temp_path: &Path,
    opts: &VideoOptions,
) -> std::result::Result<u64, String> {
    if let Some(parent) = target.parent() {
        if !parent.as_os_str().is_empty() {
            fs::create_dir_all(parent)
                .map_err(|err| format!("Failed to create '{}': {err}", parent.display()))?;
        }
    }

    let args = build_ffmpeg_args(source, temp_path, opts).map_err(|err| err.to_string())?;

    let mut guard = TempFileGuard::new(temp_path.to_path_buf());
    let mut child = Command::new("ffmpeg")
        .args(&args)
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::piped())
        .spawn()
        .map_err(|err| format!("Failed to run ffmpeg: {err}"))?;

    let stderr_handle = child.stderr.take().map(|mut pipe| {
        std::thread::spawn(move || {
            let mut buf = Vec::new();
            let _ = pipe.read_to_end(&mut buf);
            buf
        })
    });

    let status = loop {
        if is_cancelled() {
            let _ = child.kill();
            let _ = child.wait();
            if let Some(handle) = stderr_handle {
                let _ = handle.join();
            }
            return Err("cancelled".to_string());
        }
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) => std::thread::sleep(Duration::from_millis(50)),
            Err(err) => {
                let _ = child.kill();
                let _ = child.wait();
                if let Some(handle) = stderr_handle {
                    let _ = handle.join();
                }
                return Err(format!("Failed waiting for ffmpeg: {err}"));
            }
        }
    };

    let stderr_bytes = stderr_handle
        .and_then(|h| h.join().ok())
        .unwrap_or_default();

    if !status.success() {
        let stderr = String::from_utf8_lossy(&stderr_bytes).trim().to_string();
        return Err(if stderr.is_empty() {
            format!("ffmpeg exited with status {status}")
        } else {
            stderr
        });
    }

    if target.exists() && opts.overwrite {
        fs::remove_file(target)
            .map_err(|err| format!("Failed to replace existing target: {err}"))?;
    }

    fs::rename(temp_path, target)
        .map_err(|err| format!("Failed to finalize output file: {err}"))?;
    guard.disarm();

    Ok(fs::metadata(target).map(|m| m.len()).unwrap_or(0))
}

fn compress_one(source: &Path, opts: &VideoOptions, root_dir: Option<&Path>) -> VideoFileResult {
    let source_bytes = fs::metadata(source).map(|m| m.len()).unwrap_or(0);
    let target = resolve_target_path(source, opts.output_dir.as_deref(), root_dir, &opts.suffix);

    if target.exists() && !opts.overwrite {
        return VideoFileResult::skipped(
            source,
            Some(target),
            "already exists (use --overwrite)",
            source_bytes,
        );
    }

    if opts.dry_run {
        return match format_ffmpeg_command(source, &target, opts) {
            Ok(cmd) => VideoFileResult {
                source: source.to_path_buf(),
                target: Some(target),
                status: ConversionStatus::Converted,
                message: "dry-run".to_string(),
                command_preview: Some(cmd),
                source_bytes,
                target_bytes: 0,
            },
            Err(err) => {
                VideoFileResult::failed(source, Some(target), err.to_string(), source_bytes)
            }
        };
    }

    let temp_path = make_temp_output_path(&target);
    let target_bytes = match run_ffmpeg_to_target(source, &target, &temp_path, opts) {
        Ok(bytes) => bytes,
        Err(msg) => {
            let _ = fs::remove_file(&temp_path);
            return VideoFileResult::failed(source, Some(target), msg, source_bytes);
        }
    };

    let same_file = fs::canonicalize(source)
        .ok()
        .zip(fs::canonicalize(&target).ok())
        .is_some_and(|(a, b)| a == b);

    if opts.clear_original && !same_file {
        if let Err(err) = move_to_safe_delete(source, root_dir) {
            return VideoFileResult {
                source: source.to_path_buf(),
                target: Some(target),
                status: ConversionStatus::Failed,
                message: format!("Compressed, but failed to move original: {err}"),
                command_preview: None,
                source_bytes,
                target_bytes,
            };
        }
    }

    VideoFileResult {
        source: source.to_path_buf(),
        target: Some(target),
        status: ConversionStatus::Converted,
        message: "ok".to_string(),
        command_preview: None,
        source_bytes,
        target_bytes,
    }
}

fn progress_name_budget() -> usize {
    let width = terminal_size::terminal_size()
        .map(|(w, _)| w.0 as usize)
        .unwrap_or(80);
    // Reserve space for spinner, 28-char bar, pos/len counter, and padding.
    width.saturating_sub(52).clamp(16, 40)
}

fn truncate_progress_label(name: &str, max_chars: usize) -> String {
    let cleaned: Vec<char> = name
        .chars()
        .map(|c| if c.is_control() { ' ' } else { c })
        .collect();
    if cleaned.len() <= max_chars {
        return cleaned.into_iter().collect();
    }
    if max_chars < 4 {
        return cleaned.into_iter().take(max_chars).collect();
    }
    let mut out: String = cleaned.into_iter().take(max_chars - 3).collect();
    out.push_str("...");
    out
}

/// Compress a single video file.
pub fn compress_video(source: &Path, opts: &VideoOptions) -> Result<VideoFileResult> {
    validate_options(opts)?;
    if !opts.dry_run {
        ensure_ffmpeg_available()?;
    }

    let spinner = if opts.show_progress && !opts.dry_run {
        let pb = ProgressBar::new_spinner();
        pb.set_style(
            ProgressStyle::with_template("{spinner:.cyan} {msg}")
                .unwrap_or_else(|_| ProgressStyle::default_spinner()),
        );
        let name = source
            .file_name()
            .and_then(|n| n.to_str())
            .unwrap_or("video");
        let label = truncate_progress_label(name, progress_name_budget());
        pb.set_message(format!("Compressing {label}..."));
        pb.enable_steady_tick(std::time::Duration::from_millis(120));
        Some(pb)
    } else {
        None
    };

    let result = compress_one(source, opts, None);

    if let Some(pb) = spinner {
        pb.finish_and_clear();
    }

    Ok(result)
}

/// Compress an explicit list of video files.
pub fn compress_files(
    files: &[PathBuf],
    opts: &VideoOptions,
    root_dir: Option<&Path>,
) -> Result<BatchVideoResult> {
    validate_options(opts)?;
    if !opts.dry_run {
        ensure_ffmpeg_available()?;
    }

    let progress = if opts.show_progress && !opts.dry_run && !files.is_empty() {
        let pb = ProgressBar::new(files.len() as u64);
        pb.set_style(
            ProgressStyle::with_template("{spinner:.cyan} [{bar:28.cyan/blue}] {pos}/{len} {msg}")
                .unwrap_or_else(|_| ProgressStyle::default_bar()),
        );
        pb.enable_steady_tick(std::time::Duration::from_millis(120));
        Some(pb)
    } else {
        None
    };

    let results = if opts.jobs <= 1 || files.len() <= 1 || opts.dry_run {
        files
            .iter()
            .map(|src| {
                if is_cancelled() {
                    if let Some(pb) = &progress {
                        pb.inc(1);
                    }
                    return VideoFileResult::skipped(src, None, "cancelled", 0);
                }
                if let Some(pb) = &progress {
                    if let Some(name) = src.file_name().and_then(|n| n.to_str()) {
                        pb.set_message(truncate_progress_label(name, progress_name_budget()));
                    }
                }
                let res = compress_one(src, opts, root_dir);
                if let Some(pb) = &progress {
                    pb.inc(1);
                }
                res
            })
            .collect()
    } else {
        let pool = rayon::ThreadPoolBuilder::new()
            .num_threads(opts.jobs)
            .build()
            .context("Failed to build worker thread pool")?;
        pool.install(|| {
            files
                .par_iter()
                .map(|src| {
                    if is_cancelled() {
                        if let Some(pb) = &progress {
                            pb.inc(1);
                        }
                        return VideoFileResult::skipped(src, None, "cancelled", 0);
                    }
                    let res = compress_one(src, opts, root_dir);
                    if let Some(pb) = &progress {
                        pb.inc(1);
                    }
                    res
                })
                .collect()
        })
    };

    if let Some(pb) = progress {
        pb.finish_and_clear();
    }

    Ok(BatchVideoResult { results })
}

/// Compress all supported video files in `directory`.
pub fn compress_directory(
    directory: &Path,
    recursive: bool,
    opts: &VideoOptions,
) -> Result<BatchVideoResult> {
    let mut videos = list_videos(directory, recursive)?;
    if !opts.force {
        let suffix_lower = if opts.suffix.is_empty() {
            None
        } else {
            Some(opts.suffix.to_ascii_lowercase())
        };
        videos.retain(|path| {
            if let Some(ref suf) = suffix_lower {
                let has_suffix = path
                    .file_stem()
                    .and_then(|s| s.to_str())
                    .is_some_and(|stem| stem.to_ascii_lowercase().ends_with(suf));
                if has_suffix {
                    return false;
                }
            }
            let tags = read_icli_video_tags(path);
            if opts.mute_only {
                !tags.muted
            } else {
                !tags.compressed
            }
        });
    }
    if videos.is_empty() {
        bail!("No supported video files found in {}.", directory.display());
    }
    compress_files(&videos, opts, Some(directory))
}

#[cfg(test)]
mod tests {
    use super::*;

    fn default_opts() -> VideoOptions {
        VideoOptions {
            profile: VideoProfile::Tiny,
            codec: VideoCodec::H264,
            hw: HwAccel::Cpu,
            crf: None,
            preset: None,
            audio_bitrate: None,
            no_audio: false,
            mute_only: false,
            trim: TrimRange::default(),
            scale: None,
            fps: None,
            suffix: "_compressed".to_string(),
            output_dir: None,
            overwrite: false,
            clear_original: false,
            force: false,
            dry_run: true,
            jobs: 1,
            show_progress: false,
        }
    }

    #[test]
    fn parses_timestamps() {
        assert_eq!(parse_timestamp("42").unwrap(), 42.0);
        assert_eq!(parse_timestamp("12.5").unwrap(), 12.5);
        assert_eq!(parse_timestamp("1:10").unwrap(), 70.0);
        assert_eq!(parse_timestamp("01:02:03").unwrap(), 3723.0);
        assert!(parse_timestamp("").is_err());
        assert!(parse_timestamp("-5").is_err());
        assert!(parse_timestamp("1:60").is_err());
        assert!(parse_timestamp("1:2:3:4").is_err());
    }

    #[test]
    fn resolves_trim_variants_and_conflicts() {
        assert_eq!(
            resolve_trim(Some("10-20"), None, None, None).unwrap(),
            TrimRange {
                start_secs: Some(10.0),
                duration_secs: Some(10.0),
            }
        );
        assert_eq!(
            resolve_trim(Some("-42"), None, None, None).unwrap(),
            TrimRange {
                start_secs: None,
                duration_secs: Some(42.0),
            }
        );
        assert_eq!(
            resolve_trim(Some("10-"), None, None, None).unwrap(),
            TrimRange {
                start_secs: Some(10.0),
                duration_secs: None,
            }
        );
        assert_eq!(
            resolve_trim(None, Some("1:10"), Some("2:05"), None).unwrap(),
            TrimRange {
                start_secs: Some(70.0),
                duration_secs: Some(55.0),
            }
        );
        assert_eq!(
            resolve_trim(None, Some("10"), None, Some("15")).unwrap(),
            TrimRange {
                start_secs: Some(10.0),
                duration_secs: Some(15.0),
            }
        );
        assert!(resolve_trim(Some("10-20"), Some("5"), None, None).is_err());
        assert!(resolve_trim(None, Some("10"), Some("20"), Some("5")).is_err());
        assert!(resolve_trim(Some("20-10"), None, None, None).is_err());
        assert!(resolve_trim(Some("-"), None, None, None).is_err());
    }

    #[test]
    fn builds_even_and_downscale_only_filters() {
        assert_eq!(
            build_video_filter(None).unwrap(),
            "scale=trunc(iw/2)*2:trunc(ih/2)*2"
        );
        assert_eq!(
            build_video_filter(Some(720)).unwrap(),
            "scale=-2:trunc(min(720,ih)/2)*2"
        );
        assert!(build_video_filter(Some(1)).is_err());
    }

    #[test]
    fn builds_ffmpeg_args_with_tiny_defaults_and_overrides() {
        let mut opts = default_opts();
        opts.trim = TrimRange {
            start_secs: Some(10.0),
            duration_secs: Some(10.0),
        };
        opts.no_audio = true;
        opts.scale = Some(720);
        opts.fps = Some(30);

        let args: Vec<String> = build_ffmpeg_args(
            Path::new("input.mp4"),
            Path::new("out.mp4"),
            &opts,
        )
        .unwrap()
        .into_iter()
        .map(|s| s.to_string_lossy().into_owned())
        .collect();

        let ss_idx = args.iter().position(|a| a == "-ss").unwrap();
        let i_idx = args.iter().position(|a| a == "-i").unwrap();
        let t_idx = args.iter().position(|a| a == "-t").unwrap();
        assert!(ss_idx < i_idx);
        assert!(t_idx > i_idx);
        assert!(args.contains(&"veryslow".to_string()));
        assert!(args.contains(&"28".to_string()));
        assert!(args.contains(&"yuv420p".to_string()));
        assert!(args.contains(&"+faststart+use_metadata_tags".to_string()));
        assert!(args.contains(&"icli_compressed=1".to_string()));
        assert!(args.contains(&"icli_muted=1".to_string()));
        assert!(args.contains(&"-an".to_string()));
        assert!(args.contains(&"scale=-2:trunc(min(720,ih)/2)*2".to_string()));
        assert!(args.contains(&"30".to_string()));
        assert!(!args.contains(&"-c:a".to_string()));
    }

    #[test]
    fn resolves_target_path_with_and_without_output_dir() {
        assert_eq!(
            resolve_target_path(Path::new("dir/clip.mkv"), None, None, "_compressed"),
            PathBuf::from("dir/clip_compressed.mp4")
        );
        assert_eq!(
            resolve_target_path(
                Path::new("root/sub/clip.mkv"),
                Some(Path::new("out")),
                Some(Path::new("root")),
                "_compressed"
            ),
            PathBuf::from("out/sub/clip.mp4")
        );
    }

    #[test]
    fn dry_run_produces_preview_command() {
        let opts = default_opts();
        let res = compress_video(Path::new("demo.mp4"), &opts).unwrap();
        assert_eq!(res.status, ConversionStatus::Converted);
        assert!(res.is_dry_run());
        let cmd = res.command_preview.unwrap();
        assert!(cmd.starts_with("ffmpeg "));
        assert!(cmd.contains("-preset veryslow"));
        assert!(cmd.contains("-crf 28"));
        assert!(cmd.contains("-b:a 64k"));
        assert!(cmd.contains("\"scale=trunc(iw/2)*2:trunc(ih/2)*2\""));
    }

    #[test]
    fn compress_directory_skips_already_compressed_suffix() {
        let dir = tempfile::tempdir().unwrap();
        let raw = dir.path().join("clip.mp4");
        let done_lower = dir.path().join("clip_compressed.mp4");
        let done_upper = dir.path().join("OTHER_COMPRESSED.mp4");
        fs::write(&raw, b"video").unwrap();
        fs::write(&done_lower, b"video").unwrap();
        fs::write(&done_upper, b"video").unwrap();

        let opts = default_opts();
        let batch = compress_directory(dir.path(), false, &opts).unwrap();
        assert_eq!(batch.results.len(), 1);
        assert_eq!(batch.results[0].source, raw);
    }

    #[test]
    fn truncates_long_progress_labels() {
        assert_eq!(truncate_progress_label("clip.mp4", 20), "clip.mp4");
        assert_eq!(
            truncate_progress_label("a_very_long_video_filename_here.mp4", 16),
            "a_very_long_v..."
        );
        let arabic = "YTSave.to_Shorts_Media_sabERu70B1s_صح-الكود-إن-بتثبت-برمجة-لغة-نزّلت-أنثروبيك-Ra.mp4";
        let truncated = truncate_progress_label(arabic, 24);
        assert!(truncated.ends_with("..."));
        assert_eq!(truncated.chars().count(), 24);
    }

    #[test]
    fn builds_ffmpeg_args_for_mute_only() {
        let mut opts = default_opts();
        opts.mute_only = true;
        opts.trim = TrimRange {
            start_secs: Some(5.0),
            duration_secs: Some(12.0),
        };

        let args: Vec<String> = build_ffmpeg_args(
            Path::new("input.mp4"),
            Path::new("input_muted.mp4"),
            &opts,
        )
        .unwrap()
        .into_iter()
        .map(|s| s.to_string_lossy().into_owned())
        .collect();

        let ss_idx = args.iter().position(|a| a == "-ss").unwrap();
        let i_idx = args.iter().position(|a| a == "-i").unwrap();
        let t_idx = args.iter().position(|a| a == "-t").unwrap();
        assert!(ss_idx < i_idx);
        assert!(t_idx > i_idx);
        assert!(args.contains(&"copy".to_string()));
        assert!(args.contains(&"-an".to_string()));
        assert!(args.contains(&"+faststart+use_metadata_tags".to_string()));
        assert!(args.contains(&"icli_muted=1".to_string()));
        assert!(!args.contains(&"libx264".to_string()));
        assert!(!args.contains(&"-vf".to_string()));
    }

    #[test]
    fn rejects_mute_only_with_reencode_flags() {
        let mut opts = default_opts();
        opts.mute_only = true;

        opts.crf = Some(28);
        assert!(build_ffmpeg_args(Path::new("a.mp4"), Path::new("b.mp4"), &opts).is_err());
        opts.crf = None;

        opts.preset = Some("fast".to_string());
        assert!(build_ffmpeg_args(Path::new("a.mp4"), Path::new("b.mp4"), &opts).is_err());
        opts.preset = None;

        opts.audio_bitrate = Some("64k".to_string());
        assert!(build_ffmpeg_args(Path::new("a.mp4"), Path::new("b.mp4"), &opts).is_err());
        opts.audio_bitrate = None;

        opts.scale = Some(720);
        assert!(build_ffmpeg_args(Path::new("a.mp4"), Path::new("b.mp4"), &opts).is_err());
        opts.scale = None;

        opts.fps = Some(30);
        assert!(build_ffmpeg_args(Path::new("a.mp4"), Path::new("b.mp4"), &opts).is_err());
    }

    #[test]
    fn resolves_encoder_with_auto_fallback() {
        assert_eq!(
            resolve_encoder_with(VideoCodec::Hevc, HwAccel::Auto, |n| n == "hevc_nvenc"),
            VideoEncoder::HevcNvenc
        );
        assert_eq!(
            resolve_encoder_with(VideoCodec::Hevc, HwAccel::Auto, |_| false),
            VideoEncoder::Libx265
        );
        assert_eq!(
            resolve_encoder_with(VideoCodec::Av1, HwAccel::Auto, |n| n == "hevc_nvenc"),
            VideoEncoder::LibSvtAv1
        );
        assert_eq!(
            resolve_encoder_with(VideoCodec::H264, HwAccel::Cpu, |_| true),
            VideoEncoder::Libx264
        );
        assert_eq!(
            resolve_encoder_with(VideoCodec::Hevc, HwAccel::Nvenc, |_| false),
            VideoEncoder::HevcNvenc
        );
    }

    #[test]
    fn builds_ffmpeg_args_for_hevc_nvenc_and_cpu_codecs() {
        let mut opts = default_opts();
        opts.codec = VideoCodec::Hevc;
        opts.hw = HwAccel::Nvenc;
        let args: Vec<String> =
            build_ffmpeg_args(Path::new("in.mp4"), Path::new("out.mp4"), &opts)
                .unwrap()
                .into_iter()
                .map(|s| s.to_string_lossy().into_owned())
                .collect();
        assert!(args.contains(&"hevc_nvenc".to_string()));
        assert!(args.contains(&"p7".to_string()));
        assert!(args.contains(&"36".to_string()));
        assert!(args.contains(&"fullres".to_string()));
        assert!(args.contains(&"middle".to_string()));
        assert!(args.contains(&"hvc1".to_string()));

        opts.hw = HwAccel::Cpu;
        let x265_args: Vec<String> =
            build_ffmpeg_args(Path::new("in.mp4"), Path::new("out.mp4"), &opts)
                .unwrap()
                .into_iter()
                .map(|s| s.to_string_lossy().into_owned())
                .collect();
        assert!(x265_args.contains(&"libx265".to_string()));
        assert!(x265_args.contains(&"slow".to_string()));
        assert!(x265_args.contains(&"hvc1".to_string()));

        opts.codec = VideoCodec::Av1;
        let av1_args: Vec<String> =
            build_ffmpeg_args(Path::new("in.mp4"), Path::new("out.mp4"), &opts)
                .unwrap()
                .into_iter()
                .map(|s| s.to_string_lossy().into_owned())
                .collect();
        assert!(av1_args.contains(&"libsvtav1".to_string()));
        assert!(av1_args.contains(&"35".to_string()));
        assert!(av1_args.contains(&"6".to_string()));
    }

    #[test]
    fn describes_video_settings_for_gpu_cpu_and_mute() {
        let mut opts = default_opts();
        opts.codec = VideoCodec::Hevc;
        opts.hw = HwAccel::Nvenc;
        let gpu_desc = describe_video_settings(&opts).unwrap();
        assert!(gpu_desc.contains("hevc_nvenc (GPU)"));
        assert!(gpu_desc.contains("cq: 36"));
        assert!(gpu_desc.contains("preset: p7"));

        opts.codec = VideoCodec::H264;
        opts.hw = HwAccel::Cpu;
        opts.scale = Some(720);
        let cpu_desc = describe_video_settings(&opts).unwrap();
        assert!(cpu_desc.contains("libx264 (CPU)"));
        assert!(cpu_desc.contains("crf: 28"));
        assert!(cpu_desc.contains("scale: 720p"));

        let mut mute_opts = default_opts();
        mute_opts.mute_only = true;
        assert!(describe_video_settings(&mute_opts)
            .unwrap()
            .contains("stream-copy (mute only, -an)"));
    }

    #[test]
    fn reads_icli_metadata_tags_and_skips_in_directory_unless_forced() {
        let dir = tempfile::tempdir().unwrap();
        let plain = dir.path().join("plain.mp4");
        let renamed_comp = dir.path().join("renamed_comp.mp4");
        let renamed_muted = dir.path().join("renamed_muted.mp4");

        fs::write(&plain, b"fake mp4 data").unwrap();
        fs::write(&renamed_comp, b"header mdtaicli_compressed footer").unwrap();
        fs::write(&renamed_muted, b"header mdtaicli_muted footer").unwrap();

        assert_eq!(
            read_icli_video_tags(&plain),
            IcliVideoTags {
                compressed: false,
                muted: false
            }
        );
        assert_eq!(
            read_icli_video_tags(&renamed_comp),
            IcliVideoTags {
                compressed: true,
                muted: false
            }
        );
        assert_eq!(
            read_icli_video_tags(&renamed_muted),
            IcliVideoTags {
                compressed: false,
                muted: true
            }
        );

        let opts = default_opts();
        let batch = compress_directory(dir.path(), false, &opts).unwrap();
        let sources: Vec<PathBuf> = batch.results.into_iter().map(|r| r.source).collect();
        assert_eq!(sources.len(), 2);
        assert!(sources.contains(&plain));
        assert!(sources.contains(&renamed_muted));

        let mut mute_opts = default_opts();
        mute_opts.mute_only = true;
        let batch = compress_directory(dir.path(), false, &mute_opts).unwrap();
        let sources: Vec<PathBuf> = batch.results.into_iter().map(|r| r.source).collect();
        assert_eq!(sources.len(), 2);
        assert!(sources.contains(&plain));
        assert!(sources.contains(&renamed_comp));

        let mut force_opts = default_opts();
        force_opts.force = true;
        let batch = compress_directory(dir.path(), false, &force_opts).unwrap();
        assert_eq!(batch.results.len(), 3);
    }
}
