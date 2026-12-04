//! Embeds the frozen bridge (frozen/, `frozen/dist/outnote-bridge[.exe]`, built by an earlier CI step) when it is there: the
//! plugin then needs no Python. Without it (a local build that skipped frozen/build.py) the plugin falls back to a Python with
//! OutNote and says so. `OUTNOTE_BRIDGE` names another file; `OUTNOTE_BRIDGE_REQUIRED=1` (CI) fails the build without one.
use sha2::{Digest, Sha256};
use std::path::PathBuf;

fn main() {
    println!("cargo:rerun-if-env-changed=OUTNOTE_BRIDGE");
    println!("cargo:rerun-if-env-changed=OUTNOTE_BRIDGE_REQUIRED");
    let windows = std::env::var("CARGO_CFG_TARGET_OS").is_ok_and(|o| o == "windows");
    let path = std::env::var_os("OUTNOTE_BRIDGE").map(PathBuf::from).unwrap_or_else(|| {
        PathBuf::from(std::env::var_os("CARGO_MANIFEST_DIR").unwrap()).join("frozen/dist").join(if windows { "outnote-bridge.exe" } else { "outnote-bridge" })
    });
    println!("cargo:rerun-if-changed={}", path.display());
    let out = PathBuf::from(std::env::var_os("OUT_DIR").unwrap());
    let bytes = std::fs::read(&path).unwrap_or_default();
    if bytes.is_empty() && std::env::var("OUTNOTE_BRIDGE_REQUIRED").is_ok_and(|v| v == "1") {
        panic!("OUTNOTE_BRIDGE_REQUIRED=1 but {} is missing: run frozen/build.py first", path.display());
    }
    if bytes.is_empty() {
        println!("cargo:warning=OutNote: {} is missing, so this build has no built-in OutNote and needs a Python with OutNote \
            (see Building in the plugin README)", path.display());
    }
    let sha: String = Sha256::digest(&bytes).iter().map(|b| format!("{b:02x}")).collect();
    std::fs::write(out.join("bridge.bin"), &bytes).unwrap();
    std::fs::write(out.join("bridge.sha256"), if bytes.is_empty() { "" } else { &sha }).unwrap();
}
