//! Files and commands shared by the Worker and its two Supervisors.

/// The legacy all-in-one image's Worker.
pub const LEGACY: &str = "/usr/local/bin/neha-worker";
/// The entry point inside the trusted binary image.
pub const IMAGE: &str = "/bin/neha-worker";
/// Installed tools, mounted read-only in a running Worker.
pub const MOUNT: &str = "/opt/neha/bin";
/// The Worker entry point after injection.
pub const INJECTED: &str = "/opt/neha/bin/neha-worker";
/// Read-only source for the Kubernetes image-volume installer.
pub const SOURCE: &str = "/opt/neha/source";
/// Stage binaries before starting the Worker.
pub const INSTALL: &str = "--internal-install";
/// Empty the mounted Workspace without a shell.
pub const CLEANUP: &str = "--internal-cleanup";
