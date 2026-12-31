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
