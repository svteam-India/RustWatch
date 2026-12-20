//! Where runtime files live: the database, snapshots and recordings.
//!
//! The program stores its data in the folder that holds the program (the
//! install folder), so data stays with the app and not in the folder the user
//! starts it from. If that folder is read-only (for example `Program Files`),
//! the app falls back to the user data folder. `RUSTWATCH_DATA_DIR` overrides
//! both.

use std::path::{Path, PathBuf};
use std::sync::OnceLock;

static DATA_DIR: OnceLock<PathBuf> = OnceLock::new();

/// Folder for the database, `snapshots/` and `recordings/`.
pub fn data_dir() -> PathBuf {
    DATA_DIR.get_or_init(resolve_data_dir).clone()
}

/// Folder that holds the program (the exe). Also where a bundled `ffmpeg.exe`
/// is expected.
pub fn program_dir() -> PathBuf {
    std::env::current_exe()
        .ok()
        .and_then(|exe| exe.parent().map(Path::to_path_buf))
        .or_else(|| std::env::current_dir().ok())
        .unwrap_or_else(|| PathBuf::from("."))
}

fn resolve_data_dir() -> PathBuf {
    // 1. Explicit override (portable setups, tests).
    if let Some(dir) = std::env::var_os("RUSTWATCH_DATA_DIR") {
        let dir = PathBuf::from(dir);
        let _ = std::fs::create_dir_all(&dir);
        return dir;
    }
    // 2. The folder that holds the exe (the install folder).
    if let Ok(exe) = std::env::current_exe() {
        if let Some(dir) = exe.parent() {
            if is_writable(dir) {
                return dir.to_path_buf();
            }
        }
    }
    // 3. Install folder is read-only: use the user data folder.
    let base = std::env::var_os("APPDATA")
        .map(PathBuf::from)
        .or_else(|| {
            std::env::var_os("HOME").map(|h| PathBuf::from(h).join(".local").join("share"))
        })
        .unwrap_or_else(std::env::temp_dir);
    let dir = base.join("RustWatch");
    let _ = std::fs::create_dir_all(&dir);
    dir
}

fn is_writable(dir: &Path) -> bool {
    let probe = dir.join(format!(".rustwatch_write_test_{}", std::process::id()));
    match std::fs::OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(&probe)
    {
        Ok(_) => {
            let _ = std::fs::remove_file(&probe);
            true
        }
        Err(_) => false,
    }
}

#[cfg(test)]
pub fn is_writable_for_test(dir: &Path) -> bool {
    is_writable(dir)
}

pub fn db_path() -> PathBuf {
    data_dir().join("rustwatch.db")
}

pub fn snapshots_dir() -> PathBuf {
    data_dir().join("snapshots")
}

pub fn recordings_dir() -> PathBuf {
    data_dir().join("recordings")
}

/// Older builds wrote `rustwatch.db` in the folder the app was started from.
/// On first start with the new layout, copy that database into the data folder
/// so existing users and cameras are kept.
pub fn migrate_legacy() {
    let target = db_path();
    if target.exists() {
        return;
    }
    let Ok(cwd) = std::env::current_dir() else {
        return;
    };
    let legacy = cwd.join("rustwatch.db");
    if legacy == target || !legacy.exists() {
        return;
    }
    let _ = std::fs::copy(&legacy, &target);
    for suffix in ["-wal", "-shm"] {
        let mut from = legacy.as_os_str().to_owned();
        from.push(suffix);
        let from = PathBuf::from(from);
        if from.exists() {
            let mut to = target.as_os_str().to_owned();
            to.push(suffix);
            let _ = std::fs::copy(&from, PathBuf::from(to));
        }
    }
}
