use std::{env, path::PathBuf, process::Command};

fn main() {
    println!("cargo:rerun-if-changed=native/Bridge.swift");
    println!("cargo:rerun-if-changed=native/LiveCapture.swift");
    println!("cargo:rerun-if-changed=native/Glass.swift");
    let output =
        PathBuf::from(env::var_os("OUT_DIR").expect("OUT_DIR")).join("libskydeck_native.dylib");
    let arch = env::var("CARGO_CFG_TARGET_ARCH").expect("target architecture");
    let arch = if arch == "aarch64" {
        "arm64"
    } else {
        arch.as_str()
    };
    let status = Command::new("/usr/bin/xcrun")
        .args([
            "swiftc",
            "-swift-version",
            "5",
            "-O",
            "-emit-library",
            "-target",
        ])
        .arg(format!("{arch}-apple-macosx14.0"))
        .args([
            "native/Bridge.swift",
            "native/LiveCapture.swift",
            "native/Glass.swift",
        ])
        .arg("-o")
        .arg(&output)
        .status()
        .expect("Xcode Command Line Tools with Swift are required");
    assert!(
        status.success(),
        "Could not compile the macOS framework bridge"
    );
    println!("cargo:rustc-env=SKYDECK_NATIVE_DYLIB={}", output.display());
}
