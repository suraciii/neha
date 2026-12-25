//! Shared Control Plane seam vocabulary.
//!
//! Pure transfer types that a Space and its Control Plane both name live here
//! so neither side has to depend on the other's runtime.

use crate::id::Id;
use crate::usage::Usage;

/// The default number of Accounts one Space invitation admits.
pub const DEFAULT_SPACE_INVITATION_MAX_USES: u32 = 1;

/// The client metadata a Control Plane Session records.
#[derive(Clone, Debug, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct SessionClient {
    /// The kind of client, such as `browser` or `cli`.
    pub kind: String,
    /// The name the client gave itself, or empty.
    pub name: String,
}

impl SessionClient {
    /// A client of a known kind and name.
    pub fn new(kind: &str, name: &str) -> Self {
        Self {
            kind: kind.to_owned(),
            name: name.to_owned(),
        }
    }
}

/// Which credential admitted a Space Session.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Hash)]
pub enum DelegatedCredentialSource {
    /// The native Control Plane Bearer Session.
    HostSession,
    /// A browser credential derived by the one-time Space handoff.
    SpaceSession,
}

/// One idempotent Deployment credit debit as the Control Plane records it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct UsageDebit {
    /// Globally unique idempotency key (`{space_id}:{run_id}:{kind}:{seq}`).
    pub idempotency_key: String,
    /// Space where the call occurred.
    pub space_id: Id,
    /// Pairwise delegated subject identifying the Acting User's Account on the
    /// Control Plane. Absent only when an N-1 Space pod reports a debit during
    /// a rolling upgrade.
    pub subject: Option<String>,
    /// Control Plane Deployment Provider identifier.
    pub provider_id: Id,
    /// Control Plane Deployment Model identifier, when known.
    pub model_id: Option<Id>,
    /// Snapshot of the Model API name.
    pub model_name: String,
    /// Normalized token usage.
    pub usage: Usage,
    /// Authoritative charge in micro-USD.
    pub cost_micro_usd: u64,
    /// Estimated prompt cache savings in micro-USD.
    pub cache_savings_micro_usd: u64,
    /// UTC timestamp in microseconds since Unix epoch.
    pub created_at: i64,
    /// UTC month key (`YYYY-MM`).
    pub month_key: String,
    /// UTC day key (`YYYY-MM-DD`).
    pub day_key: String,
}

/// Idempotent usage debit written to the Control Plane after a Deployment Model call.
pub type DeploymentUsageDebit = UsageDebit;

/// One idempotent Hosted Compute debit as the Control Plane records it.
#[derive(Clone, Debug, PartialEq, Eq)]
pub struct ComputeUsageDebit {
    /// Globally unique idempotency key (`compute:{space_id}:{session_id}:{slice_index}`).
    pub idempotency_key: String,
    /// Space where the Hosted Computer ran.
    pub space_id: Id,
    /// Pairwise delegated subject identifying the Computer owner's Account on
    /// the Control Plane. Absent only when an N-1 Space pod reports a debit
    /// during a rolling upgrade.
    pub subject: Option<String>,
    /// Hosted Computer that ran.
    pub computer_id: Id,
    /// One live Worker control-channel session.
    pub session_id: String,
    /// Zero-based slice index inside the session.
    pub slice_index: u64,
    /// Billed seconds in this slice.
    pub duration_seconds: u64,
    /// Hourly rate the slice was billed at in micro-USD.
    pub rate_micro_usd_per_hour: u64,
    /// Authoritative charge in micro-USD.
    pub cost_micro_usd: u64,
    /// UTC timestamp in microseconds since Unix epoch.
    pub created_at: i64,
    /// UTC month key (`YYYY-MM`).
    pub month_key: String,
    /// UTC day key (`YYYY-MM-DD`).
    pub day_key: String,
}
