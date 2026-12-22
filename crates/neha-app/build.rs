//! Records the Rust target triple this build compiles for.
//!
//! Only Cargo's `TARGET` is read here: a build script that watched `.git`
//! would recompile the whole workspace on every local commit. The CLI uses it
//! when it checks the release manifest for its own platform.

fn main() {
    let target = std::env::var("TARGET").expect("Cargo sets TARGET for a build script");
    println!("cargo:rustc-env=NEHA_TARGET_TRIPLE={target}");
    println!("cargo:rerun-if-env-changed=TARGET");
}
