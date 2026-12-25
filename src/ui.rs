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
