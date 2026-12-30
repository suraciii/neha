//! The `/api/bot/*` and `/api/computer/*` paths the daemon calls.
//!
//! They come from the domain crate so the Space router, the clients, and the
//! Computer daemon read one declaration; path parameters are percent-encoded
//! by the generated builders.

use neha::define_api_endpoints;

neha::with_computer_bot_endpoints!(define_api_endpoints);
