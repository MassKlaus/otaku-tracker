//! Self-contained single-binary payload extraction.
//!
//! When built with `--features bundle`, `otaku-bridge.jar` and a compressed minimal `jlink` Java
//! runtime (`runtime.tar.gz`) are compiled directly into the executable. On first run they are
//! unpacked atomically into `<bridge-data>/bundle/<id>/` so subsequent launches start with no
//! extraction cost.

use std::io::Cursor;
use std::path::{Path, PathBuf};

use flate2::read::GzDecoder;
use tar::Archive;

use crate::bridge::Trouble;

static BRIDGE_JAR: &[u8] = include_bytes!(env!("OTAKU_BUNDLE_JAR_PATH"));
static RUNTIME_TAR_GZ: &[u8] = include_bytes!(env!("OTAKU_BUNDLE_RUNTIME_PATH"));
const BUNDLE_ID: &str = env!("OTAKU_BUNDLE_ID");

/// Ensures the embedded bridge JAR and Java runtime are extracted on disk, returning
/// `(jar_path, java_executable_path)`.
pub fn ensure_extracted(data: &Path) -> Result<(PathBuf, PathBuf), Trouble> {
    extract_bundle(data, BUNDLE_ID, BRIDGE_JAR, RUNTIME_TAR_GZ)
}

fn java_exe(runtime_dir: &Path) -> PathBuf {
    let program = if cfg!(windows) { "java.exe" } else { "java" };
    runtime_dir.join("bin").join(program)
}

fn extract_bundle(
    data: &Path,
    id: &str,
    jar_bytes: &[u8],
    runtime_tar_gz: &[u8],
) -> Result<(PathBuf, PathBuf), Trouble> {
    let root = data.join("bundle");
    let target = root.join(id);
    let ready = target.join(".ready");
    let jar_path = target.join("otaku-bridge.jar");
    let java_path = java_exe(&target.join("runtime"));

    if ready.is_file() && jar_path.is_file() && java_path.is_file() {
        return Ok((jar_path, java_path));
    }

    std::fs::create_dir_all(&root)
        .map_err(|e| Trouble::new("setup", format!("Could not prepare runtime folder: {e}")))?;

    let tmp = root.join(format!(".extracting-{id}-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&tmp);
    std::fs::create_dir_all(&tmp)
        .map_err(|e| Trouble::new("setup", format!("Could not create temp runtime folder: {e}")))?;

    let unpack_result = (|| -> std::io::Result<()> {
        std::fs::write(tmp.join("otaku-bridge.jar"), jar_bytes)?;
        let runtime_out = tmp.join("runtime");
        std::fs::create_dir_all(&runtime_out)?;
        let decoder = GzDecoder::new(Cursor::new(runtime_tar_gz));
        let mut archive = Archive::new(decoder);
        archive.set_preserve_permissions(true);
        archive.set_preserve_mtime(false);
        archive.unpack(&runtime_out)?;
        std::fs::write(tmp.join(".ready"), id.as_bytes())?;
        Ok(())
    })();

    if let Err(e) = unpack_result {
        let _ = std::fs::remove_dir_all(&tmp);
        return Err(Trouble::new("setup", format!("Could not unpack embedded runtime: {e}")));
    }

    if !java_exe(&tmp.join("runtime")).is_file() {
        let _ = std::fs::remove_dir_all(&tmp);
        return Err(Trouble::new("setup", "Embedded Java runtime is missing its java executable"));
    }

    if std::fs::rename(&tmp, &target).is_err() {
        // Another instance may have extracted it concurrently, or an incomplete old folder exists.
        if ready.is_file() && jar_path.is_file() && java_path.is_file() {
            let _ = std::fs::remove_dir_all(&tmp);
        } else {
            let _ = std::fs::remove_dir_all(&target);
            if let Err(e) = std::fs::rename(&tmp, &target) {
                let _ = std::fs::remove_dir_all(&tmp);
                return Err(Trouble::new("setup", format!("Could not finalize embedded runtime: {e}")));
            }
        }
    }

    cleanup_old(&root, id);
    Ok((jar_path, java_path))
}

fn cleanup_old(root: &Path, keep: &str) {
    let Ok(entries) = std::fs::read_dir(root) else { return };
    for entry in entries.flatten() {
        let name = entry.file_name();
        if name.to_str() == Some(keep) {
            continue;
        }
        let path = entry.path();
        if path.is_dir() {
            let _ = std::fs::remove_dir_all(path);
        } else {
            let _ = std::fs::remove_file(path);
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use flate2::Compression;
    use flate2::write::GzEncoder;

    fn make_runtime_tar_gz() -> Vec<u8> {
        let mut encoder = GzEncoder::new(Vec::new(), Compression::fast());
        {
            let mut builder = tar::Builder::new(&mut encoder);
            let program = if cfg!(windows) { "bin/java.exe" } else { "bin/java" };
            let data = b"fake-java";
            let mut header = tar::Header::new_gnu();
            header.set_size(data.len() as u64);
            header.set_mode(0o755);
            header.set_cksum();
            builder.append_data(&mut header, program, &data[..]).unwrap();
            builder.finish().unwrap();
        }
        encoder.finish().unwrap()
    }

    #[test]
    fn extracts_idempotently_and_cleans_old_bundles() {
        let dir = std::env::temp_dir().join(format!("otaku-bundle-test-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let old = dir.join("bundle").join("old-version");
        std::fs::create_dir_all(&old).unwrap();

        let archive = make_runtime_tar_gz();
        let (jar, java) = extract_bundle(&dir, "v1", b"jar-bytes", &archive).unwrap();
        assert_eq!(std::fs::read(&jar).unwrap(), b"jar-bytes");
        assert_eq!(std::fs::read(&java).unwrap(), b"fake-java");
        assert!(!old.exists(), "older bundle versions should be removed");

        // Second call reuses the extracted directory.
        let (jar2, java2) = extract_bundle(&dir, "v1", b"other", &[]).unwrap();
        assert_eq!(jar, jar2);
        assert_eq!(java, java2);
        assert_eq!(std::fs::read(&jar2).unwrap(), b"jar-bytes");

        let _ = std::fs::remove_dir_all(&dir);
    }
}
