//! Resident DSH Computer Use helper client for Local application control.

mod actions;
mod activity;
pub(crate) mod agent;
mod connection;
mod coordinates;
mod install;
mod observe;
mod preview;
mod protocol;
#[cfg(all(test, unix))]
pub(crate) mod test_support;

pub(crate) use agent::DshCua;
pub(crate) use install::{Install, install_root, supported_platform};
#[allow(unused_imports)]
pub(crate) use protocol::{ClientConfig, Platform};
