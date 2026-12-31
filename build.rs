//! The commit that `--version` prints: btop's `GIT_COMMIT`.

fn main() {
    println!("cargo:rerun-if-changed=build.rs");
    // the build machine has no git history: `just build` hands the commit over
    println!("cargo:rerun-if-env-changed=RTOP_COMMIT");
    let commit = std::env::var("RTOP_COMMIT").unwrap_or_default();
    println!("cargo:rustc-env=RTOP_COMMIT={commit}");
}
