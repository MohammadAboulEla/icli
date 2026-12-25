//! Shared terminal formatting helpers for CLI commands.

use std::path::Path;

use owo_colors::OwoColorize;

/// Return the file name component as UTF-8 (lossy), falling back to the full path display.
pub fn file_name(path: &Path) -> String {
    path.file_name()
        .map(|n| n.to_string_lossy().into_owned())
        .unwrap_or_else(|| path.display().to_string())
}

/// Format a byte count into a human-readable string (B, KB, MB, GB).
pub fn format_bytes(size: u64) -> String {
    let mut value = size as f64;
    for unit in ["B", "KB", "MB", "GB"] {
        if value < 1024.0 || unit == "GB" {
            return if unit == "B" {
                format!("{size} B")
            } else {
                format!("{value:.1} {unit}")
            };
        }
        value /= 1024.0;
    }
    format!("{value:.1} GB")
}

/// Print the size difference and percentage change between source and target outputs.
pub fn print_savings(source_bytes: u64, target_bytes: u64) {
    if source_bytes == 0 {
        return;
    }
    let sizes = format!(
        "[{} -> {}]",
        format_bytes(source_bytes),
        format_bytes(target_bytes)
    );
    if source_bytes >= target_bytes {
        let diff = source_bytes - target_bytes;
        let pct = diff as f64 / source_bytes as f64 * 100.0;
        println!(
            "{} {} ({pct:.1}%) {sizes}",
            "Saved:".cyan(),
            format_bytes(diff)
        );
    } else {
        let diff = target_bytes - source_bytes;
        let pct = diff as f64 / source_bytes as f64 * 100.0;
        println!(
            "{} +{} (+{pct:.1}%) {sizes}",
            "Size increased:".yellow(),
            format_bytes(diff)
        );
    }
}

/// Print a bulleted list of failed files and their error messages.
pub fn print_failed_files<'a, I>(failed: I)
where
    I: IntoIterator<Item = (&'a Path, &'a str)>,
{
    println!("{}", "Failed files:".red().bold());
    for (path, message) in failed {
        println!("  - {} ({message})", path.display());
    }
}

#[cfg(test)]
mod tests {
    use std::path::PathBuf;

    use crate::core::cleaner::{CleanStatus, FileCleanResult};
    use crate::core::converter::{ConversionStatus, FileConversionResult};
    use crate::core::renamer::{RenameOp, RenameStatus};
    use crate::core::restore::{RestoreOp, RestoreStatus};
    use crate::core::video::VideoFileResult;

    #[test]
    fn result_structs_serialize_with_snake_case_status() {
        let conv = FileConversionResult {
            source: PathBuf::from("a.png"),
            target: Some(PathBuf::from("a.webp")),
            status: ConversionStatus::Converted,
            message: "ok".to_string(),
            source_bytes: 100,
            target_bytes: 40,
        };
        let conv_json = serde_json::to_value(&conv).unwrap();
        assert_eq!(conv_json["status"], "converted");

        let vid = VideoFileResult {
            source: PathBuf::from("v.mp4"),
            target: None,
            status: ConversionStatus::Skipped,
            message: "exists".to_string(),
            command_preview: None,
            source_bytes: 1000,
            target_bytes: 0,
        };
        assert_eq!(serde_json::to_value(&vid).unwrap()["status"], "skipped");

        let cln = FileCleanResult {
            source: PathBuf::from("old.png"),
            matched_target: Some(PathBuf::from("old.webp")),
            status: CleanStatus::Cleaned,
            message: "ok".to_string(),
            bytes: 50,
        };
        assert_eq!(serde_json::to_value(&cln).unwrap()["status"], "cleaned");

        let ren = RenameOp {
            source: PathBuf::from("a.jpg"),
            target: PathBuf::from("b.jpg"),
            status: RenameStatus::Renamed,
            message: String::new(),
        };
        assert_eq!(serde_json::to_value(&ren).unwrap()["status"], "renamed");

        let rst = RestoreOp {
            source: PathBuf::from("icli_archive/a.jpg"),
            target: PathBuf::from("a.jpg"),
            swapped: vec![],
            status: RestoreStatus::Restored,
            message: "ok".to_string(),
        };
        assert_eq!(serde_json::to_value(&rst).unwrap()["status"], "restored");
    }
}
