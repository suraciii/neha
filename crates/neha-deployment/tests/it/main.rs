//! Control Plane integration tests, one binary.

#[cfg(feature = "postgres")]
mod channel_pg;
#[cfg(feature = "postgres")]
mod postgres_gateway_role;
#[cfg(feature = "postgres")]
mod postgres_hosting_takeover;
#[cfg(feature = "postgres")]
mod postgres_stateless_host;
