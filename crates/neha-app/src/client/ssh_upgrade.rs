//! The CLI's HTTP calls for upgrading an SSH Computer to a Local Computer.
//!
//! The upgrade runs as a background job on the Space: starting it answers a job
//! identifier, and the CLI polls its state until it succeeds or fails.

use std::time::Duration;

use anyhow::{Context as _, Result};
use neha::id::Id;
use neha_space_api::endpoints as space_api;
use serde::{Deserialize, Serialize};
use serde_json::Value;

use super::{Credential, accepted_session, space_http_client, space_unreachable};

/// How long one upgrade HTTP request may take.
const REQUEST_TIMEOUT: Duration = Duration::from_secs(30);

/// The body of one upgrade start.
#[derive(Serialize)]
struct UpgradeStartBody<'a> {
    /// The caller's explicit agreement to modify the server.
    confirm: bool,
    /// A custom release base replacing the default GitHub release URL.
    #[serde(skip_serializing_if = "Option::is_none")]
    release_base: Option<&'a str>,
}

/// The answer that starts one upgrade job.
#[derive(Deserialize)]
struct UpgradeStarted {
    /// The job to poll.
    job: Id,
}

/// One upgrade job's public state.
#[derive(Clone, Debug, Deserialize)]
pub struct UpgradeStatus {
    /// `running`, `succeeded`, or `failed`.
    pub state: String,
    /// The step the job is on, or the step that failed.
    pub step: String,
    /// The steps that finished successfully, in order.
    #[serde(default)]
    pub completed: Vec<String>,
    /// The new Local Computer, once pairing recorded it.
    #[serde(default)]
    pub computer: Option<Id>,
    /// Why the job failed, scrubbed of secrets by the Space.
    #[serde(default)]
    pub error: Option<String>,
    /// The manual fallback command after a failure.
    #[serde(default)]
    pub manual_command: Option<String>,
}

/// Starts upgrading one SSH Computer to a Local Computer.
pub async fn start(
    credential: &Credential,
    computer: Id,
    release_base: Option<&str>,
) -> Result<Id> {
    let response = space_http_client(&credential.url)?
        .post(format!(
            "{}{}",
            credential.url.trim_end_matches('/'),
            space_api::computers_by_computer_ssh_upgrade(computer)
        ))
        .bearer_auth(&credential.token)
        .timeout(REQUEST_TIMEOUT)
        .json(&UpgradeStartBody {
            confirm: true,
            release_base,
        })
        .send()
        .await
        .context(space_unreachable(credential))?;
    let body: Value = accepted_session(response)
        .await?
        .json()
        .await
        .context("the Space did not answer with JSON")?;
    let started: UpgradeStarted =
        serde_json::from_value(body).context("the Space's upgrade answer has no job")?;

    Ok(started.job)
}

/// Reads one upgrade job's state.
pub async fn status(credential: &Credential, computer: Id, job: Id) -> Result<UpgradeStatus> {
    let response = space_http_client(&credential.url)?
        .get(format!(
            "{}{}",
            credential.url.trim_end_matches('/'),
            space_api::computers_by_computer_ssh_upgrade_by_job(computer, job)
        ))
        .bearer_auth(&credential.token)
        .timeout(REQUEST_TIMEOUT)
        .send()
        .await
        .context(space_unreachable(credential))?;
    let body: Value = accepted_session(response)
        .await?
        .json()
        .await
        .context("the Space did not answer with JSON")?;
    serde_json::from_value(body).context("the Space's upgrade status does not fit")
}
