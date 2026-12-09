//! Journal : `%APPDATA%\FIR DSP\driver.log` pour le pilote ASIO,
//! `%ProgramData%\FIR DSP\windows.log` pour le son Windows. Jamais appelé depuis le thread audio.

use std::io::Write;
use std::path::PathBuf;
use std::sync::OnceLock;
use std::time::{SystemTime, UNIX_EPOCH};

const MAX_SIZE: u64 = 1024 * 1024;

static TARGET: OnceLock<(PathBuf, &'static str)> = OnceLock::new();

/// Redirige le journal de ce processus (à appeler avant le premier message).
pub fn set_target(dir: PathBuf, file: &'static str) {
    let _ = TARGET.set((dir, file));
}

pub fn log(msg: &str) {
    let (dir, file) = TARGET.get().cloned().unwrap_or_else(|| (crate::config::config_dir(), "driver.log"));
    let _ = std::fs::create_dir_all(&dir);
    let path = dir.join(file);
    if std::fs::metadata(&path).is_ok_and(|m| m.len() > MAX_SIZE) {
        let _ = std::fs::rename(&path, dir.join(format!("{file}.old")));
    }
    let secs = SystemTime::now().duration_since(UNIX_EPOCH).map(|d| d.as_secs()).unwrap_or(0);
    let exe = std::env::current_exe()
        .ok()
        .and_then(|p| p.file_name().map(|n| n.to_string_lossy().into_owned()))
        .unwrap_or_default();
    if let Ok(mut f) = std::fs::OpenOptions::new().create(true).append(true).open(path) {
        let _ = writeln!(f, "[{secs}] [{exe}] {msg}");
    }
}
