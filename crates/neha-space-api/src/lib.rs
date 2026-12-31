//! External wire contracts for a Space's projections, catalog, packages,
//! directory views, and command surface responses.
//!
//! This crate carries only zero-I/O data shapes shared between the Space
//! server, clients, and the TypeScript wire generator (`neha-wire`).

pub mod bootstrap;
pub mod catalog;
pub mod channel;
pub mod directory;
pub mod endpoints;
pub mod identity;
pub mod plugins;
pub mod responses;
pub mod screen;
pub mod state;
pub mod voice;

pub use bootstrap::SpaceBootstrap;
pub use screen::ScreenErrorCode;
