//! What tests share: a data folder of their own, taken in turns.

use std::path::PathBuf;
use std::sync::{Mutex, MutexGuard, OnceLock};

pub fn dir() -> PathBuf {
    static DIR: OnceLock<PathBuf> = OnceLock::new();
    DIR.get_or_init(|| std::env::temp_dir().join(format!("otaku-tests-{}", std::process::id()))).clone()
}

/// An empty data folder, for as long as the guard lives.
pub fn data_dir() -> MutexGuard<'static, ()> {
    static TURN: Mutex<()> = Mutex::new(());
    let guard = TURN.lock().unwrap_or_else(|e| e.into_inner());
    let _ = std::fs::remove_dir_all(dir());
    guard
}
