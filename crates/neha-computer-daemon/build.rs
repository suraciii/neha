//! Records the Rust target triple this build compiles for.
//!
//! Only Cargo's `TARGET` is read here: a build script that watched `.git`
//! would recompile the whole workspace on every local commit. The daemon
//! sends the triple in its greeting so a Space knows whether it can hand this
//! machine its own update artifact.

fn main() {
    let target = std::env::var("TARGET").expect("Cargo sets TARGET for a build script");
    println!("cargo:rustc-env=NEHA_TARGET_TRIPLE={target}");
    println!("cargo:rerun-if-env-changed=TARGET");
}
