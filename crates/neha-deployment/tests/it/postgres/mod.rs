//! PostgreSQL-only integration tests: channel delivery, Gateway role isolation,
//! hosting takeover, and stateless Host replicas.

mod channel_pg;
mod postgres_gateway_role;
mod postgres_hosting_takeover;
mod postgres_stateless_host;
