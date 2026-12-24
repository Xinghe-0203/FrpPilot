// Package builds verify the *target* archive, not the build host architecture,
// before rustc embeds it. Never fetch anything from a Cargo build script.
#[path = "src/bundled_pin.rs"]
mod bundled_pin;
use sha2::{Digest, Sha256};
use std::{env, fs::File, io::Read, path::PathBuf};

fn main() {
    println!("cargo:rerun-if-env-changed=FRP_PILOT_BUNDLED_ARCHIVE");
    // A rebuilt frontend can add/remove hashed asset names even if Rust sources
    // are unchanged. Re-run on the dist tree so incremental release bundles
    // cannot retain a stale embedded index or asset list.
    println!("cargo:rerun-if-changed=web/dist");
    if env::var_os("CARGO_FEATURE_BUNDLED_FRP").is_none() {
        return;
    }
    let archive = PathBuf::from(env::var_os("FRP_PILOT_BUNDLED_ARCHIVE")
        .expect("bundled-frp requires FRP_PILOT_BUNDLED_ARCHIVE containing the verified official target archive"));
    assert!(archive.is_absolute(), "The bundled archive path must be absolute");
    println!("cargo:rerun-if-changed={}", archive.display());
    let os = env::var("CARGO_CFG_TARGET_OS").expect("Cargo target OS");
    let native = env::var("CARGO_CFG_TARGET_ARCH").expect("Cargo target architecture");
    let arch = match native.as_str() {
        "x86_64" => "amd64",
        "aarch64" => "arm64",
        _ => panic!("Unsupported bundled FRP target architecture"),
    };
    let expected = bundled_pin::archive_sha256(&os, arch).expect("Unsupported bundled FRP target");
    let file = File::open(&archive).expect("Open official bundled FRP archive");
    let metadata = file.metadata().expect("Read official bundled archive size");
    assert!(metadata.is_file() && metadata.len() > 0 && metadata.len() <= bundled_pin::MAX_ARCHIVE,
        "Invalid official bundled archive size");
    let mut input = file.take(bundled_pin::MAX_ARCHIVE + 1);
    let mut hash = Sha256::new();
    let mut buffer = [0u8; 64 * 1024];
    let mut total = 0u64;
    loop {
        let n = input.read(&mut buffer).expect("Read bundled archive");
        if n == 0 { break; }
        total += n as u64;
        assert!(total <= bundled_pin::MAX_ARCHIVE, "Oversized bundled archive");
        hash.update(&buffer[..n]);
    }
    assert_eq!(total, metadata.len(), "Bundled archive size changed during verification");
    assert_eq!(format!("{:x}", hash.finalize()), expected,
        "Pinned official FRP {} target archive SHA-256 mismatch ({os}/{arch})",
        bundled_pin::VERSION);
}
