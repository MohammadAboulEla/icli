# icli (Rust)

A clean, fast, multi-purpose personal CLI toolkit written in Rust for image conversion, video compression/trimming/muting, safe cleanup, and collision-safe renaming.

## Features

- **Image conversion:** Multi-threaded batch conversion (`rayon` by default, tunable via `-j` / `--jobs`), automatic EXIF orientation correction, JPG/PNG/WEBP output, and true `--lossless` WEBP via `libwebp`.
- **Video compression & trimming (`ffmpeg`):** Default `hevc` (H.265) with `--hw auto` (NVENC GPU acceleration with automatic CPU fallback), plus `--codec h264` and `--codec av1`. Profiles (`tiny`, `small`, `fast`, `balanced`, `high`), flexible trimming (`--trim`, `--from`/`--to`, `-t`), automatic even-dimension rounding, downscale-only `--scale`, instant stream-copy audio removal (`-m` / `--mute`), `ffprobe`-backed metadata tags (`icli_compressed=1`, `icli_muted=1`) with `--force` override, and Ctrl+C temp-file cleanup.
- **Persistent config (`icli config`):** Store defaults in `%APPDATA%\icli\config.toml` (`ICLI_CONFIG` override supported), with `list`, `get`, `set`, `unset`, `reset`, `path`, and `edit`.
- **Safe cleanup & deduplication (`icli_archive`):** `-c` / `--clear-original`, `icli clean`, and `icli dedupe` (3-stage size + partial/full BLAKE3 hashing) move superseded originals or duplicates into `icli_archive` atomically without permanently deleting or overwriting existing files.
- **Machine-readable output (`--json`):** Global flag on every command that disables colors and progress bars and prints structured JSON.
- **Restore & swap (`icli restore`):** Restore archived originals from `icli_archive` (or legacy `safe_to_delete`), appending `_original` on name conflicts or using `--swap` to trade originals back with converted/compressed copies.
- **Collision-safe renaming:** Sequential (`seq`), random (`random`), and suffix stripping (`strip`) across `images`, `videos`, or `all` via `--type` / `-t`, with multi-step undo history (`.icli_rename_log.json`).
- **Windows integration & UX:** Native File Explorer selection lookup (`-s` / `--selected`) via COM, progress bars (`indicatif`), `--dry-run` previews, live encoding/conversion settings banner, and size-savings reports enabled by default (`--no-stats` to hide).

## Video Profiles

Default encoder is `hevc_nvenc` (GPU via `--hw auto`) with automatic fallback to `libx265` (CPU):

| Profile | `hevc_nvenc` (CQ / Preset) | `libx265` CPU (CRF / Preset) | Audio Bitrate | Notes |
| --- | --- | --- | --- | --- |
| `tiny` *(default)* | `36` / `p7` | `28` / `slow` | `64k` | Maximum compression for short clips & screen recordings |
| `small` | `33` / `p6` | `26` / `medium` | `96k` | Small size with slightly higher quality |
| `fast` | `31` / `p4` | `26` / `fast` | `96k` | Quick compression for long videos or big folders |
| `balanced` | `28` / `p6` | `23` / `medium` | `128k` | Good everyday quality and file size |
| `high` | `23` / `p7` | `19` / `slow` | `160k` | High visual quality |

> `libx264` (`--codec h264 --hw cpu`) and `libsvtav1` (`--codec av1 --hw cpu`) have their own tuned defaults. Customize any profile permanently with `icli config set video.profiles.<profile>.<cq|crf|preset|audio_bitrate>` (`.cq` applies to GPU NVENC, `.crf` applies to CPU encoders).

## Commands

```powershell
# Convert images (default format: webp; supports webp, jpg, jpeg, png)
icli img -a                                            # Convert all images in current folder to WEBP
icli img -a -f jpg -q 90                               # Convert all images to JPG with quality 90
icli img -s -q 100                                     # Convert selected file(s) in Explorer
icli img -a -d ./photos -o ./out -r -c -j 4             # Convert recursively and archive originals
icli img -a --no-stats                                 # Hide space-saved statistics
icli img photo -f png --dry-run                        # Preview converting photo.* to PNG

# WEBP shorthand
icli webp photo                                        # Convert photo.* to WEBP (default q=90)
icli webp -s                                           # Convert selected file(s) in Explorer to WEBP
icli webp photo --lossless                             # True lossless WEBP

# Video compression, trimming, and muting (requires ffmpeg in PATH)
icli video -s -n                                       # Compress selected video(s) without audio
icli video -s -m                                       # Remove audio only (instant stream copy)
icli video input --trim 10-20                          # Trim from 10s to 20s and compress
icli video input --from 1:10 --to 2:05                 # Trim using MM:SS timestamps
icli video input -t 42 -p small                        # Trim first 42s with faster preset
icli video -a -r -o ./out -c                           # Compress all recursively and move originals
icli video -s --cq 23                                  # Override CQ/CRF for this run only (--crf alias)
icli video input --scale 720 --dry-run                 # Preview the ffmpeg command without running
icli video input --codec h264 --hw cpu                 # Smallest H.264 for max compatibility (Discord/WhatsApp)
icli video -a --codec av1 --hw cpu                     # Encode AV1 on CPU (libsvtav1)
icli video -a --force                                  # Re-process even if already tagged/suffixed

# Deduplicate (archive duplicate copies to icli_archive)
icli dedupe --dry-run                                  # Preview duplicate images in current folder
icli dedupe -d ./photos -r -t all                      # Archive duplicates recursively across media
icli dedupe --keep newest                              # Keep newest copy in each duplicate group

# Persistent defaults (config.toml)
icli config list                                       # Show settings and active video profile table
icli config set video.profile small                    # Save default video profile
icli config set video.codec h264                       # Save default video codec
icli config set video.profiles.tiny.cq 36              # Override CQ/CRF for a single profile
icli config unset video.profile                        # Revert a key to built-in default
icli config path                                       # Print config.toml location
icli config edit                                       # Open config.toml in default editor

# Global JSON output
icli img -a --dry-run --json                           # Structured JSON output for scripts

# Clean (move superseded files to icli_archive)
icli clean --dry-run                                   # Preview images that already have .webp copies
icli clean -d ./photos -r                              # Move converted image originals recursively
icli clean jpg -d ./photos                             # Move originals with .jpg copies
icli clean video -r                                    # Move videos with *_compressed.mp4 copies
icli clean video --suffix _muted -r --dry-run          # Preview videos with *_muted.mp4 copies
icli clean --logs -r --dry-run                         # Preview rename log files recursively

# Restore (from icli_archive or legacy safe_to_delete)
icli restore -a --dry-run                              # Preview restoring all archived files
icli restore -a -t videos                              # Restore videos only (keeps compressed copies)
icli restore clip                                      # Restore a single archived file by name or stem
icli restore -a -t videos --swap                       # Restore originals and archive compressed copies

# Rename & undo
icli rename seq vacation                               # Rename images as vacation_0001.*, skipping existing
icli rename seq -t videos -r                           # Rename videos as vid_0001.mp4 recursively
icli rename random -t videos -l 8                      # Rename videos with 8-char random IDs
icli rename random -t all -r --dry-run                 # Preview random IDs for images and videos
icli rename strip _compressed -r --dry-run             # Preview removing _compressed from videos
icli rename strip _muted -r                            # Remove _muted suffix from videos
icli rename undo                                       # Restore the last rename batch
```

## Requirements

- `ffmpeg` available in `PATH` (only required for `icli video`; `ffprobe` is optional for metadata tag detection with byte-scan fallback).

## Build & Install

```powershell
cargo test
cargo build --release
cargo install --path .
```
