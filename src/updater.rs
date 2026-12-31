//! Automatic delta updater against GitHub Releases.
//!
//! Fetches `manifest.json` from the latest GitHub release, compares SHA-256 content hashes for
//! each installed component (`app`, `bridge`, `runtime`, `ffmpeg`), and downloads only what
//! actually changed—without touching user data in `%LOCALAPPDATA%\otaku-tracker\`.

use std::fs::{self, File};
use std::io::{Read, Write};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::time::Duration;

use serde::{Deserialize, Serialize};
use serde_json::json;
use sha2::{Digest, Sha256};

use crate::debug;

const MANIFEST_URL: &str =
    "https://github.com/MassKlaus/otaku-tracker/releases/latest/download/manifest.json";
const USER_AGENT: &str = concat!("otaku-tracker/", env!("CARGO_PKG_VERSION"));

#[derive(Clone, Debug, Deserialize)]
pub struct Manifest {
    pub version: String,
    pub tag: String,
    pub components: Components,
}

#[derive(Clone, Debug, Deserialize)]
pub struct Components {
    pub app: Component,
    pub bridge: Option<Component>,
    pub runtime: Option<Component>,
    pub ffmpeg: Option<Component>,
}

#[derive(Clone, Debug, Deserialize)]
pub struct Component {
    pub asset: String,
    pub url: String,
    pub sha256: String,
    pub content_sha256: String,
    pub size: u64,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
struct LocalState {
    tag: String,
    version: String,
    runtime_sha256: String,
    ffmpeg_sha256: String,
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ReadyUpdate {
    pub version: String,
    pub tag: String,
    pub components: Vec<String>,
}

impl ReadyUpdate {
    pub fn summary(&self) -> String {
        if self.components.is_empty() {
            format!("Updated to {}", self.tag)
        } else {
            format!("Updated to {} ({})", self.tag, self.components.join(", "))
        }
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub enum Outcome {
    UpToDate { version: String },
    Updated(ReadyUpdate),
    SkippedDev,
}

/// Returns the directory containing the running executable.
pub fn install_dir() -> Option<PathBuf> {
    std::env::current_exe().ok()?.parent().map(Path::to_path_buf)
}

/// True when running straight out of Cargo's `target/debug` or `target/release` directory.
pub fn is_dev_build() -> bool {
    let Some(exe) = std::env::current_exe().ok() else { return true };
    let text = exe.to_string_lossy().to_ascii_lowercase().replace('\\', "/");
    text.contains("/target/debug/") || text.contains("/target/release/")
}

/// Cleans up leftover `.old.exe` and promotes any staged bridge/runtime/ffmpeg updates before
/// the Java bridge or video player starts.
pub fn apply_pending_on_boot() {
    let Some(dir) = install_dir() else { return };

    // Remove the previous executable left behind after a live swap.
    let old_exe = dir.join("otaku-tracker.old.exe");
    if old_exe.exists() {
        let _ = fs::remove_file(&old_exe);
    }

    // Promote staged bridge jar.
    let staged_jar = dir.join("otaku-bridge.jar.new");
    if staged_jar.is_file() {
        let target = dir.join("otaku-bridge.jar");
        let _ = fs::remove_file(&target);
        if fs::rename(&staged_jar, &target).is_ok() {
            debug::always_event("app_update_promoted", json!({"component": "bridge"}));
        }
    }

    // Promote staged directories (`runtime.new` -> `runtime`, `ffmpeg.new` -> `ffmpeg`).
    for name in ["runtime", "ffmpeg"] {
        let staged = dir.join(format!("{name}.new"));
        if staged.is_dir() {
            let target = dir.join(name);
            let backup = dir.join(format!("{name}.old"));
            let _ = fs::remove_dir_all(&backup);
            let moved_old = if target.exists() { fs::rename(&target, &backup).is_ok() } else { true };
            if moved_old && fs::rename(&staged, &target).is_ok() {
                let _ = fs::remove_dir_all(&backup);
                debug::always_event("app_update_promoted", json!({"component": name}));
            } else if backup.exists() && !target.exists() {
                let _ = fs::rename(&backup, &target);
            }
        }
    }
}

/// Checks GitHub's latest release manifest and downloads/stages only components whose hash changed.
pub fn check_and_apply() -> Result<Outcome, String> {
    if is_dev_build() {
        return Ok(Outcome::SkippedDev);
    }
    let dir = install_dir().ok_or_else(|| "Could not locate application folder.".to_string())?;
    let exe_path = std::env::current_exe().map_err(|e| format!("Could not locate executable: {e}"))?;

    let agent = ureq::AgentBuilder::new()
        .timeout_connect(Duration::from_secs(8))
        .timeout_read(Duration::from_secs(30))
        .user_agent(USER_AGENT)
        .build();

    let manifest_text = agent
        .get(MANIFEST_URL)
        .call()
        .map_err(|e| format!("Could not reach GitHub releases: {e}"))?
        .into_string()
        .map_err(|e| format!("Could not read update manifest: {e}"))?;

    let manifest: Manifest = serde_json::from_str(&manifest_text)
        .map_err(|e| format!("Invalid update manifest: {e}"))?;

    let state_path = dir.join("update-state.json");
    let mut local_state: LocalState = fs::read_to_string(&state_path)
        .ok()
        .and_then(|s| serde_json::from_str(&s).ok())
        .unwrap_or_default();

    let tmp_dir = dir.join(".update-tmp");
    let _ = fs::remove_dir_all(&tmp_dir);
    fs::create_dir_all(&tmp_dir).map_err(|e| format!("Could not create temp update folder: {e}"))?;

    let mut updated = Vec::new();

    // 1. App executable (`otaku-tracker.exe`)
    let current_exe_hash = sha256_file(&exe_path).unwrap_or_default();
    if !manifest.components.app.content_sha256.is_empty()
        && !current_exe_hash.eq_ignore_ascii_case(&manifest.components.app.content_sha256)
    {
        let zip_path = download_verified(&agent, &manifest.components.app, &tmp_dir)?;
        let extract_dir = tmp_dir.join("app");
        extract_zip(&zip_path, &extract_dir)?;
        let new_exe = extract_dir.join("otaku-tracker.exe");
        if !new_exe.is_file() {
            return Err("Downloaded app archive did not contain otaku-tracker.exe.".to_string());
        }
        let extracted_hash = sha256_file(&new_exe)?;
        if !extracted_hash.eq_ignore_ascii_case(&manifest.components.app.content_sha256) {
            return Err("Extracted otaku-tracker.exe failed integrity verification.".to_string());
        }
        let old_exe = dir.join("otaku-tracker.old.exe");
        let _ = fs::remove_file(&old_exe);
        fs::rename(&exe_path, &old_exe)
            .map_err(|e| format!("Could not move current executable aside: {e}"))?;
        if let Err(e) = fs::rename(&new_exe, &exe_path).or_else(|_| fs::copy(&new_exe, &exe_path).map(|_| ())) {
            // Roll back if placing the new binary failed.
            let _ = fs::rename(&old_exe, &exe_path);
            return Err(format!("Could not install new executable: {e}"));
        }
        updated.push("app".to_string());
    }

    // 2. Bridge JAR (`otaku-bridge.jar`) — staged as `.new` so the running JVM isn't disturbed.
    if let Some(bridge) = &manifest.components.bridge {
        let jar_path = dir.join("otaku-bridge.jar");
        let staged_jar = dir.join("otaku-bridge.jar.new");
        if jar_path.is_file() {
            let active_hash = if staged_jar.is_file() {
                sha256_file(&staged_jar).unwrap_or_default()
            } else {
                sha256_file(&jar_path).unwrap_or_default()
            };
            if !bridge.content_sha256.is_empty() && !active_hash.eq_ignore_ascii_case(&bridge.content_sha256) {
                let zip_path = download_verified(&agent, bridge, &tmp_dir)?;
                let extract_dir = tmp_dir.join("bridge");
                extract_zip(&zip_path, &extract_dir)?;
                let new_jar = extract_dir.join("otaku-bridge.jar");
                if !new_jar.is_file() {
                    return Err("Downloaded bridge archive did not contain otaku-bridge.jar.".to_string());
                }
                let extracted_hash = sha256_file(&new_jar)?;
                if !extracted_hash.eq_ignore_ascii_case(&bridge.content_sha256) {
                    return Err("Extracted otaku-bridge.jar failed integrity verification.".to_string());
                }
                let _ = fs::remove_file(&staged_jar);
                fs::rename(&new_jar, &staged_jar)
                    .or_else(|_| fs::copy(&new_jar, &staged_jar).map(|_| ()))
                    .map_err(|e| format!("Could not stage new bridge jar: {e}"))?;
                updated.push("bridge".to_string());
            }
        }
    }

    // 3. Bundled Java runtime (`runtime/`) — only if present in this install.
    if let Some(runtime) = &manifest.components.runtime {
        let runtime_dir = dir.join("runtime");
        if runtime_dir.is_dir() && !runtime.content_sha256.is_empty() {
            let current_hash = if !local_state.runtime_sha256.is_empty() {
                local_state.runtime_sha256.clone()
            } else {
                sha256_dir(&runtime_dir).unwrap_or_default()
            };
            if !current_hash.eq_ignore_ascii_case(&runtime.content_sha256) {
                let zip_path = download_verified(&agent, runtime, &tmp_dir)?;
                let staged = dir.join("runtime.new");
                let _ = fs::remove_dir_all(&staged);
                let extract_dir = tmp_dir.join("runtime_extract");
                extract_zip(&zip_path, &extract_dir)?;
                let src = if extract_dir.join("runtime").is_dir() {
                    extract_dir.join("runtime")
                } else {
                    extract_dir
                };
                fs::rename(&src, &staged).map_err(|e| format!("Could not stage new runtime: {e}"))?;
                local_state.runtime_sha256 = runtime.content_sha256.clone();
                updated.push("runtime".to_string());
            } else if local_state.runtime_sha256.is_empty() {
                local_state.runtime_sha256 = current_hash;
            }
        }
    }

    // 4. Bundled FFmpeg (`ffmpeg/`) — only if present in this install.
    if let Some(ffmpeg) = &manifest.components.ffmpeg {
        let ff_dir = dir.join("ffmpeg");
        let ff_exe = ff_dir.join("ffmpeg.exe");
        let fp_exe = ff_dir.join("ffprobe.exe");
        if ff_exe.is_file() && fp_exe.is_file() && !ffmpeg.content_sha256.is_empty() {
            let current_hash = if !local_state.ffmpeg_sha256.is_empty() {
                local_state.ffmpeg_sha256.clone()
            } else {
                sha256_ffmpeg(&ff_exe, &fp_exe).unwrap_or_default()
            };
            if !current_hash.eq_ignore_ascii_case(&ffmpeg.content_sha256) {
                let zip_path = download_verified(&agent, ffmpeg, &tmp_dir)?;
                let staged = dir.join("ffmpeg.new");
                let _ = fs::remove_dir_all(&staged);
                let extract_dir = tmp_dir.join("ffmpeg_extract");
                extract_zip(&zip_path, &extract_dir)?;
                let src = if extract_dir.join("ffmpeg").is_dir() {
                    extract_dir.join("ffmpeg")
                } else {
                    extract_dir
                };
                fs::rename(&src, &staged).map_err(|e| format!("Could not stage new ffmpeg: {e}"))?;
                local_state.ffmpeg_sha256 = ffmpeg.content_sha256.clone();
                updated.push("ffmpeg".to_string());
            } else if local_state.ffmpeg_sha256.is_empty() {
                local_state.ffmpeg_sha256 = current_hash;
            }
        }
    }

    let _ = fs::remove_dir_all(&tmp_dir);

    local_state.tag = manifest.tag.clone();
    local_state.version = manifest.version.clone();
    if let Ok(json_str) = serde_json::to_string_pretty(&local_state) {
        let _ = fs::write(&state_path, json_str);
    }

    if updated.is_empty() {
        debug::always_event("app_update_check", json!({"status": "up_to_date", "tag": manifest.tag}));
        Ok(Outcome::UpToDate { version: manifest.version })
    } else {
        debug::always_event(
            "app_update_ready",
            json!({"tag": manifest.tag, "version": manifest.version, "components": updated}),
        );
        Ok(Outcome::Updated(ReadyUpdate {
            version: manifest.version,
            tag: manifest.tag,
            components: updated,
        }))
    }
}

/// Spawns the newly installed `otaku-tracker.exe` and exits the current process.
pub fn relaunch_now() -> Result<(), String> {
    let dir = install_dir().ok_or_else(|| "Could not locate application folder.".to_string())?;
    let exe = dir.join("otaku-tracker.exe");
    let target = if exe.is_file() {
        exe
    } else {
        std::env::current_exe().map_err(|e| format!("Could not locate executable: {e}"))?
    };
    Command::new(&target)
        .current_dir(&dir)
        .spawn()
        .map_err(|e| format!("Could not relaunch Otaku Tracker: {e}"))?;
    std::process::exit(0);
}

fn download_verified(agent: &ureq::Agent, comp: &Component, tmp_dir: &Path) -> Result<PathBuf, String> {
    let dest = tmp_dir.join(&comp.asset);
    let resp = agent
        .get(&comp.url)
        .call()
        .map_err(|e| format!("Failed downloading {}: {e}", comp.asset))?;
    let mut reader = resp.into_reader();
    let mut file = File::create(&dest).map_err(|e| format!("Could not create {}: {e}", dest.display()))?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = reader.read(&mut buf).map_err(|e| format!("Download interrupted for {}: {e}", comp.asset))?;
        if n == 0 {
            break;
        }
        file.write_all(&buf[..n]).map_err(|e| format!("Disk write failed for {}: {e}", comp.asset))?;
        hasher.update(&buf[..n]);
    }
    file.flush().map_err(|e| format!("Disk flush failed: {e}"))?;
    let actual = hex_lower(&hasher.finalize());
    if !comp.sha256.is_empty() && !actual.eq_ignore_ascii_case(&comp.sha256) {
        let _ = fs::remove_file(&dest);
        return Err(format!("Checksum mismatch for {} (expected {}, got {actual})", comp.asset, comp.sha256));
    }
    Ok(dest)
}

fn extract_zip(zip_path: &Path, dest_dir: &Path) -> Result<(), String> {
    let file = File::open(zip_path).map_err(|e| format!("Could not open archive: {e}"))?;
    let mut archive = zip::ZipArchive::new(file).map_err(|e| format!("Invalid zip archive: {e}"))?;
    fs::create_dir_all(dest_dir).map_err(|e| format!("Could not create extract folder: {e}"))?;
    for i in 0..archive.len() {
        let mut entry = archive.by_index(i).map_err(|e| format!("Zip read error: {e}"))?;
        let Some(rel) = entry.enclosed_name() else { continue };
        let out_path = dest_dir.join(rel);
        if entry.is_dir() {
            fs::create_dir_all(&out_path).map_err(|e| format!("Could not create folder: {e}"))?;
        } else {
            if let Some(parent) = out_path.parent() {
                fs::create_dir_all(parent).map_err(|e| format!("Could not create parent folder: {e}"))?;
            }
            let mut out = File::create(&out_path).map_err(|e| format!("Could not create file: {e}"))?;
            std::io::copy(&mut entry, &mut out).map_err(|e| format!("Could not extract file: {e}"))?;
        }
    }
    Ok(())
}

fn sha256_file(path: &Path) -> Result<String, String> {
    let mut file = File::open(path).map_err(|e| format!("Could not open {}: {e}", path.display()))?;
    let mut hasher = Sha256::new();
    let mut buf = [0u8; 64 * 1024];
    loop {
        let n = file.read(&mut buf).map_err(|e| format!("Read error: {e}"))?;
        if n == 0 {
            break;
        }
        hasher.update(&buf[..n]);
    }
    Ok(hex_lower(&hasher.finalize()))
}

fn sha256_str(text: &str) -> String {
    let mut hasher = Sha256::new();
    hasher.update(text.as_bytes());
    hex_lower(&hasher.finalize())
}

fn sha256_ffmpeg(ffmpeg_exe: &Path, ffprobe_exe: &Path) -> Result<String, String> {
    let ff = sha256_file(ffmpeg_exe)?;
    let fp = sha256_file(ffprobe_exe)?;
    Ok(sha256_str(&format!("ffmpeg.exe:{ff}\nffprobe.exe:{fp}\n")))
}

fn sha256_dir(dir: &Path) -> Result<String, String> {
    let mut files = Vec::new();
    collect_files(dir, dir, &mut files)?;
    files.sort_by(|a, b| a.0.cmp(&b.0));
    let mut listing = String::new();
    for (rel, full) in files {
        let h = sha256_file(&full)?;
        listing.push_str(&format!("{rel}:{h}\n"));
    }
    Ok(sha256_str(&listing))
}

fn collect_files(base: &Path, cur: &Path, out: &mut Vec<(String, PathBuf)>) -> Result<(), String> {
    for entry in fs::read_dir(cur).map_err(|e| format!("Could not read {}: {e}", cur.display()))? {
        let entry = entry.map_err(|e| format!("Dir entry error: {e}"))?;
        let path = entry.path();
        if path.is_dir() {
            collect_files(base, &path, out)?;
        } else if path.is_file() {
            let rel = path
                .strip_prefix(base)
                .map_err(|e| format!("Path strip error: {e}"))?
                .to_string_lossy()
                .replace('\\', "/");
            out.push((rel, path));
        }
    }
    Ok(())
}

fn hex_lower(bytes: &[u8]) -> String {
    let mut s = String::with_capacity(bytes.len() * 2);
    for b in bytes {
        use std::fmt::Write;
        let _ = write!(s, "{b:02x}");
    }
    s
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn parses_release_manifest() {
        let raw = r#"{
            "version": "0.2.0",
            "tag": "v0.2.0",
            "components": {
                "app": { "asset": "app-win64.zip", "url": "https://example.com/a.zip", "sha256": "aaa", "content_sha256": "bbb", "size": 100 },
                "bridge": { "asset": "bridge.zip", "url": "https://example.com/b.zip", "sha256": "ccc", "content_sha256": "ddd", "size": 200 }
            }
        }"#;
        let m: Manifest = serde_json::from_str(raw).unwrap();
        assert_eq!(m.tag, "v0.2.0");
        assert_eq!(m.components.app.asset, "app-win64.zip");
        assert!(m.components.bridge.is_some());
        assert!(m.components.ffmpeg.is_none());
    }

    #[test]
    fn ready_update_formats_summary() {
        let r = ReadyUpdate {
            version: "0.2.0".into(),
            tag: "v0.2.0".into(),
            components: vec!["app".into(), "ffmpeg".into()],
        };
        assert_eq!(r.summary(), "Updated to v0.2.0 (app, ffmpeg)");
    }
}
