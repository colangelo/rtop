//! The facts `--version` prints about this build: btop's `GIT_COMMIT`, `COMPILER_VERSION` and `CONFIGURE_COMMAND`.

use std::process::Command;

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    // the build machine has no git history: `just build` hands the commit over
    println!("cargo:rerun-if-env-changed=RTOP_COMMIT");
    let commit = std::env::var("RTOP_COMMIT").unwrap_or_default();
    println!("cargo:rustc-env=RTOP_COMMIT={commit}");
    let rustc = std::env::var("RUSTC").unwrap_or_else(|_| "rustc".into());
    let version = Command::new(rustc)
        .arg("--version")
        .output()
        .ok()
        .and_then(|o| String::from_utf8(o.stdout).ok())
        .and_then(|s| s.split_whitespace().nth(1).map(str::to_string))
        .unwrap_or_else(|| "unknown".into());
    let command = match std::env::var("PROFILE").as_deref() {
        Ok("release") => "cargo build --release",
        _ => "cargo build",
    };
    println!("cargo:rustc-env=RTOP_COMPILER_VERSION={version}");
    println!("cargo:rustc-env=RTOP_BUILD_COMMAND={command}");
}
