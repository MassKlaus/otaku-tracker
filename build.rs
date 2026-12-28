use std::fs::File;
use std::io::{BufReader, Read};
use std::path::{Path, PathBuf};

fn main() {
    set_icon();
    println!("cargo:rerun-if-env-changed=OTAKU_BUNDLE_JAR");
    println!("cargo:rerun-if-env-changed=OTAKU_BUNDLE_RUNTIME");

    if std::env::var_os("CARGO_FEATURE_BUNDLE").is_none() {
        return;
    }

    let manifest = PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").expect("CARGO_MANIFEST_DIR"));
    let jar = resolve_env_path("OTAKU_BUNDLE_JAR", &manifest);
    let runtime = resolve_env_path("OTAKU_BUNDLE_RUNTIME", &manifest);

    println!("cargo:rerun-if-changed={}", jar.display());
    println!("cargo:rerun-if-changed={}", runtime.display());

    let (jar_hash, jar_len) = hash_file(&jar);
    let (rt_hash, rt_len) = hash_file(&runtime);
    let bundle_id = format!("{jar_hash:016x}-{rt_hash:016x}-{jar_len:x}-{rt_len:x}");

    println!("cargo:rustc-env=OTAKU_BUNDLE_JAR_PATH={}", jar.display());
    println!("cargo:rustc-env=OTAKU_BUNDLE_RUNTIME_PATH={}", runtime.display());
    println!("cargo:rustc-env=OTAKU_BUNDLE_ID={bundle_id}");
}

/// The icon that Explorer and the taskbar show.
fn set_icon() {
    println!("cargo:rerun-if-changed=assets/icon.ico");
    println!("cargo:rerun-if-changed=build.rs");
    if std::env::var("CARGO_CFG_TARGET_OS").is_ok_and(|os| os == "windows") {
        let mut resource = winresource::WindowsResource::new();
        resource.set_icon("assets/icon.ico").set("ProductName", "Otaku Tracker").set("FileDescription", "Otaku Tracker");
        resource.compile().expect("the icon could not be put into the program");
    }
}

fn resolve_env_path(var: &str, manifest: &Path) -> PathBuf {
    let raw = std::env::var_os(var).unwrap_or_else(|| {
        panic!("feature `bundle` requires {var} to point to an existing file");
    });
    let path = PathBuf::from(raw);
    let resolved = if path.is_absolute() { path } else { manifest.join(path) };
    assert!(
        resolved.is_file(),
        "feature `bundle` requires {var} to exist as a file (not found: {})",
        resolved.display()
    );
    resolved
}

fn hash_file(path: &Path) -> (u64, u64) {
    let file = File::open(path).unwrap_or_else(|e| panic!("failed to open {}: {e}", path.display()));
    let mut reader = BufReader::new(file);
    let mut buf = [0u8; 64 * 1024];
    let mut hash: u64 = 0xcbf2_9ce4_8422_2325;
    let mut total: u64 = 0;
    loop {
        let n = reader.read(&mut buf).unwrap_or_else(|e| panic!("failed to read {}: {e}", path.display()));
        if n == 0 {
            break;
        }
        total += n as u64;
        for &b in &buf[..n] {
            hash ^= u64::from(b);
            hash = hash.wrapping_mul(0x0000_0100_0000_01b3);
        }
    }
    (hash, total)
}
