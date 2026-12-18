//! The Computer's integration tests, one binary.

// The local runtime's tests build a runtime for the machine they run on: they
// use unix symlinks, permissions, and sandbox helpers, so they only exist on
// unix. Windows has its own cases in `windows_shell`.
#[cfg(unix)]
mod local;

// A desktop needs an X server on the machine that runs the tests.
#[cfg(target_os = "linux")]
mod screen;

// The archive transfer commands drive the real `neha-worker` binary against a
// stub object store; they need the `daemon` feature's bin and Unix file
// semantics.
#[cfg(all(unix, feature = "daemon"))]
mod archive;

// The Worker binary test builds the `daemon` feature's bin and talks to a
// local stub Space.
#[cfg(feature = "daemon")]
mod worker_bin;

#[cfg(windows)]
mod windows_machine;
#[cfg(windows)]
mod windows_shell;

pub(crate) mod test_env {
    use std::ffi::OsString;
    use std::sync::OnceLock;
    use tokio::sync::{Mutex, MutexGuard};

    fn mutex() -> &'static Mutex<()> {
        static LOCK: OnceLock<Mutex<()>> = OnceLock::new();
        LOCK.get_or_init(|| Mutex::new(()))
    }

    /// Serializes process-environment mutations across integration tests in
    /// this binary and restores every touched variable on drop.
    pub(crate) struct EnvGuard {
        _lock: MutexGuard<'static, ()>,
        saved: Vec<(String, Option<OsString>)>,
    }

    impl EnvGuard {
        pub(crate) async fn lock_async() -> Self {
            Self {
                _lock: mutex().lock().await,
                saved: Vec::new(),
            }
        }

        #[allow(unsafe_code)]
        pub(crate) fn set(&mut self, key: &str, value: &str) {
            if !self.saved.iter().any(|(saved, _)| saved == key) {
                self.saved.push((key.to_owned(), std::env::var_os(key)));
            }
            // SAFETY: every env mutation in this test binary holds `_lock`
            // and restores the original value in `Drop`.
            unsafe { std::env::set_var(key, value) };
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
