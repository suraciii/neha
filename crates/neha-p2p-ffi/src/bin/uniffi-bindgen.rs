//! The UniFFI bindings generator, pinned to the crate's `uniffi` version.
//!
//! `cargo install uniffi-bindgen` would pick whatever version is current and
//! refuse to read a library built with another one; this binary always matches
//! because it is the same `uniffi` dependency the library is built with.

#[cfg(feature = "bindgen")]
fn main() {
    uniffi::uniffi_bindgen_main();
}
