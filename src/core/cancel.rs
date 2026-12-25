//! Global Ctrl+C cancellation flag and RAII registry for active temporary files.

use std::collections::HashSet;
use std::fs;
use std::path::PathBuf;
use std::sync::atomic::{AtomicBool, Ordering};
use std::sync::{Mutex, OnceLock};

static CANCELLED: AtomicBool = AtomicBool::new(false);
static TEMP_FILES: OnceLock<Mutex<HashSet<PathBuf>>> = OnceLock::new();

fn temp_registry() -> &'static Mutex<HashSet<PathBuf>> {
    TEMP_FILES.get_or_init(|| Mutex::new(HashSet::new()))
}

/// Install a process-wide Ctrl+C handler that sets the cancellation flag and removes active temp files.
/// Safe to call multiple times; subsequent calls are ignored.
pub fn install_ctrlc_handler() {
    let _ = ctrlc::set_handler(|| {
        CANCELLED.store(true, Ordering::SeqCst);
        let paths: Vec<PathBuf> = match temp_registry().lock() {
            Ok(mut guard) => guard.drain().collect(),
            Err(poisoned) => poisoned.into_inner().drain().collect(),
        };
        for path in paths {
            let _ = fs::remove_file(path);
        }
    });
}

/// Return true if cancellation has been requested (e.g. via Ctrl+C).
pub fn is_cancelled() -> bool {
    CANCELLED.load(Ordering::SeqCst)
}

/// Set the cancellation flag (intended for tests).
#[cfg(test)]
pub fn set_cancelled(cancelled: bool) {
    CANCELLED.store(cancelled, Ordering::SeqCst);
}

/// RAII guard that tracks a temporary file for Ctrl+C cleanup and deletes it on drop unless disarmed.
pub struct TempFileGuard {
    path: PathBuf,
    active: bool,
}

impl TempFileGuard {
    pub fn new(path: PathBuf) -> Self {
        if let Ok(mut guard) = temp_registry().lock() {
            guard.insert(path.clone());
        }
        Self { path, active: true }
    }

    /// Disarm the guard after the temporary file has been finalized or rolled back.
    pub fn disarm(&mut self) {
        if self.active {
            self.active = false;
            if let Ok(mut guard) = temp_registry().lock() {
                guard.remove(&self.path);
            }
        }
    }
}

impl Drop for TempFileGuard {
    fn drop(&mut self) {
        if self.active {
            let _ = fs::remove_file(&self.path);
            if let Ok(mut guard) = temp_registry().lock() {
                guard.remove(&self.path);
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use tempfile::tempdir;

    #[test]
    fn guard_deletes_file_on_drop_unless_disarmed() {
        let dir = tempdir().unwrap();

        let dropped_path = dir.path().join("dropped.tmp");
        fs::write(&dropped_path, b"temp").unwrap();
        {
            let _guard = TempFileGuard::new(dropped_path.clone());
        }
        assert!(!dropped_path.exists());

        let kept_path = dir.path().join("kept.tmp");
        fs::write(&kept_path, b"final").unwrap();
        {
            let mut guard = TempFileGuard::new(kept_path.clone());
            guard.disarm();
        }
        assert!(kept_path.exists());
    }
}
