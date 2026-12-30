//! The resident Computer daemon and the desktop it drives.
//!
//! [`daemon`] is the outbound Computer channel, the Worker runtime, the Worker
//! diagnostics, and [`archive`], the Supervisor's internal Workspace transfer
//! commands. [`screen`] owns the desktop a Hosted Computer keeps for each Bot,
//! [`screen_backend`] and [`screen_driver`] read and drive it, and [`browser`],
//! [`desktop_picker`], [`resident`], [`signals`], and the Linux input method support
//! the same resident Computer. The `neha-worker` multicall binary lives here.
//!
//! The local execution runtime and the channel vocabulary stay in
//! [`neha_computer`]; this crate depends on it and re-exports its vocabulary
//! where the daemon has always exposed it.

pub mod archive;
pub mod browser;
pub mod daemon;
pub mod desktop_picker;
#[cfg(target_os = "linux")]
pub(crate) mod ibus_input;
pub mod resident;
pub mod screen;
pub mod screen_backend;
pub mod screen_driver;
pub mod signals;

// The channel vocabulary, the Local runtime, and the wire types are defined in
// `neha-computer` (or `neha::computer`); re-export them here so every
// historical `neha_computer::*` path keeps working through this crate.
pub use neha_computer::*;

pub use screen::{DesktopSettings, Desktops, ScreenAddress, ScreenError};
pub use screen_driver::{DriverError, HeldInput, Pointer, ScreenDriver};

#[cfg(all(test, unix))]
pub(crate) mod test_env {
    use std::ffi::OsString;
    use std::sync::OnceLock;
    use tokio::sync::{Mutex, MutexGuard};

    fn mutex() -> &'static Mutex<()> {
        static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
        LOCK.get_or_init(|| Mutex::new(()))
    }

    /// Serializes process-environment mutations across every unit test in this
    /// crate (both sync and async) and restores all touched keys on drop.
    pub(crate) struct EnvGuard {
        _lock: MutexGuard<'static, ()>,
        saved: Vec<(String, Option<OsString>)>,
    }

    impl EnvGuard {
        pub(crate) fn new() -> Self {
            Self {
                _lock: mutex().blocking_lock(),
                saved: Vec::new(),
            }
        }

        pub(crate) async fn lock_async() -> Self {
            Self {
                _lock: mutex().lock().await,
                saved: Vec::new(),
            }
        }

        fn remember(&mut self, key: &str) {
            if !self.saved.iter().any(|(saved, _)| saved == key) {
                self.saved.push((key.to_owned(), std::env::var_os(key)));
            }
        }

        #[allow(unsafe_code)]
        pub(crate) fn set(&mut self, key: &str, value: &str) {
            self.remember(key);
            // SAFETY: every unit-test env mutation in this crate holds `_lock`
            // and restores the original value in `Drop`.
            unsafe { std::env::set_var(key, value) };
        }

        #[allow(unsafe_code)]
        pub(crate) fn remove(&mut self, key: &str) {
            self.remember(key);
            // SAFETY: every unit-test env mutation in this crate holds `_lock`
            // and restores the original value in `Drop`.
            unsafe { std::env::remove_var(key) };
        }
    }

    impl Drop for EnvGuard {
        #[allow(unsafe_code)]
        fn drop(&mut self) {
            for (key, value) in self.saved.drain(..).rev() {
                // SAFETY: `_lock` is still held until after `drop` finishes.
                unsafe {
                    match value {
                        Some(value) => std::env::set_var(&key, value),
                        None => std::env::remove_var(&key),
                    }
                }
            }
        }
    }
}
