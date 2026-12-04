//! JSON shapes exchanged with the Space.
//!
//! These types mirror the Docker Supervisor's request construction. Unknown
//! fields remain accepted so a newer Space can add optional fields without
//! breaking an older Supervisor.

use serde::{Deserialize, Serialize};

/// The body of `POST /v1/workers`.
#[derive(Clone, Debug, Deserialize)]
pub struct CreateWorkerRequest {
    /// The Computer identifier.
    pub computer: String,
    /// The Computer's Workspace path in the Space's data model.
    pub workspace: String,
    /// The hosted Space identifier, when this Worker belongs to one.
    pub space_id: Option<String>,
    /// The public Host the Worker reports to the Space.
    pub public_host: Option<String>,
    /// The Computer token the Worker uses to connect out.
    pub token: String,
    /// The target Worker image tag.
    pub image: Option<String>,
}

/// The body returned by `POST /v1/workers`.
#[derive(Clone, Debug, Serialize)]
pub struct CreateWorkerResponse {
    /// The Kubernetes Worker resource name.
    pub container: String,
}

/// The observed state of a Computer's reset Job.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
#[serde(rename_all = "snake_case")]
pub enum ResetState {
    /// No reset Job has mounted the Workspace PVC.
    None,
    /// A reset Job is active or pending.
    Running,
    /// The latest reset Job completed successfully.
    Complete,
    /// The latest reset Job failed.
    Failed,
}

impl ResetState {
    /// Returns the stable annotation spelling for this state.
    #[must_use]
    pub const fn as_str(self) -> &'static str {
        match self {
            Self::None => "none",
            Self::Running => "running",
            Self::Complete => "complete",
            Self::Failed => "failed",
        }
    }
}

/// The body returned by `GET /v1/workers/{computer}/reset`.
#[derive(Clone, Debug, Serialize)]
pub struct ResetStatusResponse {
    /// The reset state.
    pub state: ResetState,
    /// The PVC reset generation; zero means no reset has been recorded.
    pub generation: u64,
}

/// The body returned by an accepted `POST /v1/workers/{computer}/reset`.
#[derive(Clone, Debug, Serialize)]
pub struct ResetAcceptedResponse {
    /// The generation this reset runs in.
    pub generation: u64,
}

/// The ownership query accepted by single-Worker operations.
#[derive(Clone, Debug, Default, Deserialize)]
pub struct WorkerQuery {
    /// The Space that must own the Worker.
    pub space_id: Option<String>,
}

/// The retention choice accepted by Space-wide deletion.
#[derive(Clone, Debug, Default, Deserialize)]
pub struct SpaceWorkersQuery {
    /// Whether Workspace PVCs survive the deletion; omitted means `true`.
    pub keep_data: Option<bool>,
}
