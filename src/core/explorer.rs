//! Windows File Explorer selection lookup using native COM interfaces.

use std::collections::HashSet;
use std::path::{Path, PathBuf};

use anyhow::{bail, Result};

use crate::core::files::{is_image_file, is_video_file};

#[derive(Debug, Clone)]
pub struct ExplorerWindow {
    pub folder: PathBuf,
    pub items: Vec<PathBuf>,
}

fn canonical_key(path: &Path) -> String {
    std::fs::canonicalize(path)
        .unwrap_or_else(|_| path.to_path_buf())
        .to_string_lossy()
        .to_ascii_lowercase()
}

/// Select relevant files from Explorer window snapshots.
pub fn pick_selected_files(
    windows: &[ExplorerWindow],
    preferred_dir: &Path,
    strict_dir: bool,
    images_only: bool,
) -> Result<Vec<PathBuf>> {
    let non_empty: Vec<&ExplorerWindow> = windows.iter().filter(|w| !w.items.is_empty()).collect();
    let preferred_key = canonical_key(preferred_dir);
    let matching: Vec<&ExplorerWindow> = non_empty
        .iter()
        .copied()
        .filter(|w| canonical_key(&w.folder) == preferred_key)
        .collect();

    let raw_items: Vec<PathBuf> = if !matching.is_empty() {
        let mut items = Vec::new();
        let mut seen = HashSet::new();
        for window in matching {
            for item in &window.items {
                let key = canonical_key(item);
                if seen.insert(key) {
                    items.push(item.clone());
                }
            }
        }
        items
    } else if strict_dir {
        let resolved = std::fs::canonicalize(preferred_dir)
            .unwrap_or_else(|_| preferred_dir.to_path_buf());
        bail!(
            "No selected files found in File Explorer for '{}'.",
            resolved.display()
        );
    } else if non_empty.len() == 1 {
        non_empty[0].items.clone()
    } else if non_empty.is_empty() {
        bail!("No selected files found in any open File Explorer window.");
    } else {
        let folders = non_empty
            .iter()
            .map(|w| w.folder.display().to_string())
            .collect::<Vec<_>>()
            .join(", ");
        bail!(
            "Multiple File Explorer windows have selections ({folders}). Pass --dir to specify which folder to use."
        );
    };

    let mut files: Vec<PathBuf> = raw_items.into_iter().filter(|p| p.is_file()).collect();
    if images_only {
        files.retain(|p| is_image_file(p));
        if files.is_empty() {
            bail!("No supported image files are selected in File Explorer.");
        }
    } else if files.is_empty() {
        bail!("No files are selected in File Explorer.");
    }

    Ok(files)
}

/// Return currently selected files from Windows File Explorer.
pub fn get_selected_files(directory: Option<&Path>, images_only: bool) -> Result<Vec<PathBuf>> {
    let windows = query_explorer_windows()?;
    let cwd = std::env::current_dir()?;
    let preferred_dir = directory.unwrap_or(&cwd);
    pick_selected_files(&windows, preferred_dir, directory.is_some(), images_only)
}

/// Return currently selected video files from Windows File Explorer.
pub fn get_selected_videos(directory: Option<&Path>) -> Result<Vec<PathBuf>> {
    let mut files = get_selected_files(directory, false)?;
    files.retain(|p| is_video_file(p));
    if files.is_empty() {
        bail!("No supported video files are selected in File Explorer.");
    }
    Ok(files)
}

#[cfg(not(windows))]
fn query_explorer_windows() -> Result<Vec<ExplorerWindow>> {
    bail!("--selected is only supported on Windows.");
}

#[cfg(windows)]
fn query_explorer_windows() -> Result<Vec<ExplorerWindow>> {
    use anyhow::Context;
    use windows::core::{Interface, PWSTR};
    use windows::Win32::System::Com::{
        CoCreateInstance, CoInitializeEx, CoTaskMemFree, CoUninitialize, IDispatch, CLSCTX_ALL,
        COINIT_APARTMENTTHREADED, IServiceProvider,
    };
    use windows::Win32::System::Variant::VARIANT;
    use windows::Win32::UI::Shell::{
        IFolderView, IPersistFolder2, IShellBrowser, IShellItem, IShellItemArray, IShellWindows,
        SHCreateItemFromIDList, ShellWindows, CSIDL_DESKTOP, SID_STopLevelBrowser,
        SIGDN_FILESYSPATH, SVGIO_SELECTION, SWC_DESKTOP, SWFO_NEEDDISPATCH,
    };

    struct ComGuard(bool);
    impl Drop for ComGuard {
        fn drop(&mut self) {
            if self.0 {
                unsafe { CoUninitialize() };
            }
        }
    }

    unsafe fn pwstr_to_path(pwstr: PWSTR) -> Option<PathBuf> {
        if pwstr.is_null() {
            return None;
        }
        let s = pwstr.to_string().ok();
        CoTaskMemFree(Some(pwstr.as_ptr() as *const _));
        s.map(PathBuf::from)
    }

    unsafe fn extract_explorer_window(disp: &IDispatch) -> Option<ExplorerWindow> {
        let service_provider = disp.cast::<IServiceProvider>().ok()?;
        let browser = service_provider
            .QueryService::<IShellBrowser>(&SID_STopLevelBrowser)
            .ok()?;
        let shell_view = browser.QueryActiveShellView().ok()?;
        let folder_view = shell_view.cast::<IFolderView>().ok()?;

        let selection = folder_view
            .Items::<IShellItemArray>(SVGIO_SELECTION)
            .ok()?;
        let item_count = selection.GetCount().unwrap_or(0);
        if item_count == 0 {
            return None;
        }

        let mut items = Vec::with_capacity(item_count as usize);
        for j in 0..item_count {
            if let Ok(item) = selection.GetItemAt(j) {
                if let Ok(pwstr) = item.GetDisplayName(SIGDN_FILESYSPATH) {
                    if let Some(path) = pwstr_to_path(pwstr) {
                        items.push(path);
                    }
                }
            }
        }
        if items.is_empty() {
            return None;
        }

        let folder = match folder_view.GetFolder::<IPersistFolder2>() {
            Ok(persist) => match persist.GetCurFolder() {
                Ok(pidl) => {
                    let item: Result<IShellItem, _> = SHCreateItemFromIDList(pidl);
                    CoTaskMemFree(Some(pidl as *const _));
                    item.ok()
                        .and_then(|it| it.GetDisplayName(SIGDN_FILESYSPATH).ok())
                        .and_then(|p| pwstr_to_path(p))
                }
                Err(_) => None,
            },
            Err(_) => None,
        }
        .or_else(|| items[0].parent().map(Path::to_path_buf))?;

        Some(ExplorerWindow { folder, items })
    }

    unsafe {
        let hr = CoInitializeEx(None, COINIT_APARTMENTTHREADED);
        // S_OK (0) or S_FALSE (1) mean COM must be uninitialized on drop.
        let _guard = ComGuard(hr.is_ok());

        let shell_windows: IShellWindows =
            CoCreateInstance(&ShellWindows, None, CLSCTX_ALL)
                .context("Failed to connect to Windows Shell")?;

        let count = shell_windows.Count().unwrap_or(0);
        let mut results = Vec::new();

        for i in 0..count {
            let var = VARIANT::from(i);
            let Ok(disp) = shell_windows.Item(&var) else {
                continue;
            };
            if let Some(win) = extract_explorer_window(&disp) {
                results.push(win);
            }
        }

        // Also include the Windows Desktop shell view (not returned by Item(0..count)).
        let mut hwnd = 0i32;
        let loc = VARIANT::from(CSIDL_DESKTOP as i32);
        let root = VARIANT::default();
        if let Ok(desktop_disp) = shell_windows.FindWindowSW(
            &loc,
            &root,
            SWC_DESKTOP,
            &mut hwnd,
            SWFO_NEEDDISPATCH,
        ) {
            if let Some(win) = extract_explorer_window(&desktop_disp) {
                results.push(win);
            }
        }

        Ok(results)
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;
    use tempfile::tempdir;

    #[test]
    fn picks_matching_dir_window() {
        let dir1 = tempdir().unwrap();
        let dir2 = tempdir().unwrap();
        let img1 = dir1.path().join("a.png");
        let img2 = dir2.path().join("b.png");
        fs::write(&img1, b"").unwrap();
        fs::write(&img2, b"").unwrap();

        let windows = vec![
            ExplorerWindow {
                folder: dir1.path().to_path_buf(),
                items: vec![img1.clone()],
            },
            ExplorerWindow {
                folder: dir2.path().to_path_buf(),
                items: vec![img2],
            },
        ];

        let picked = pick_selected_files(&windows, dir1.path(), false, true).unwrap();
        assert_eq!(picked.len(), 1);
        assert_eq!(picked[0], img1);
    }

    #[test]
    fn errors_when_multiple_windows_and_no_match() {
        let dir1 = tempdir().unwrap();
        let dir2 = tempdir().unwrap();
        let other = tempdir().unwrap();
        let img1 = dir1.path().join("a.png");
        let img2 = dir2.path().join("b.png");
        fs::write(&img1, b"").unwrap();
        fs::write(&img2, b"").unwrap();

        let windows = vec![
            ExplorerWindow {
                folder: dir1.path().to_path_buf(),
                items: vec![img1],
            },
            ExplorerWindow {
                folder: dir2.path().to_path_buf(),
                items: vec![img2],
            },
        ];

        assert!(pick_selected_files(&windows, other.path(), false, true).is_err());
    }
}
