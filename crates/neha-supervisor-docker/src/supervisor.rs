//! Worker lifecycle on top of the Docker Engine API.
//!
//! Every mutating operation takes a per-Computer lock and, when the Worker
//! belongs to a hosted Space, a shared Space lock; a Space-wide cleanup takes
//! the Space lock exclusively. A second operation that cannot take its lock is
//! a `409`, never a wait: the Space retries its own requests and a queued
//! operation would outlive the caller's deadline.

use std::collections::HashMap;
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::{Arc, Mutex, RwLock};

use serde_json::Value;
use tokio::sync::{
    Mutex as AsyncMutex, OwnedMutexGuard, OwnedRwLockReadGuard, OwnedRwLockWriteGuard,
    RwLock as AsyncRwLock,
};

use crate::bridge::LocalSpace;
use crate::config::Resources;
use crate::docker::{Docker, DockerRequest, encode_component, encode_query};
use crate::error::Error;
use crate::worker::{
    CreateWorker, WorkerPlan, WorkerTarget, container_name, identifier, plan_worker,
    reset_container_config, space_worker_filters, volume_name,
};

/// The reset state the Supervisor reports for one Computer.
#[derive(Clone, Copy, Debug, Eq, PartialEq)]
pub enum ResetState {
    /// No reset has run in this process.
    None,
    /// A reset is clearing the Workspace.
    Running,
    /// The last reset finished.
    Complete,
    /// The last reset failed; `start` refuses until another reset succeeds.
    Failed,
}

impl ResetState {
    /// The stable spelling the Space reads.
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

#[derive(Clone, Copy, Debug)]
struct ResetEntry {
    state: ResetState,
    generation: u64,
}

impl Default for ResetEntry {
    fn default() -> Self {
        Self {
            state: ResetState::None,
            generation: 0,
        }
    }
}

/// The Supervisor settings that do not depend on one request.
#[derive(Clone, Debug)]
pub struct Settings {
    /// The image used when the Space names none.
    pub image: String,
    /// The prefix of each Computer's Workspace volume.
    pub volume_prefix: String,
    /// The Docker network every Worker joins.
    pub network: String,
    /// Entries for `host.docker.internal` inside a Worker.
    pub extra_hosts: Vec<String>,
    /// The port the bridge listens on.
    pub bridge_port: u16,
    /// The resources every Worker receives.
    pub resources: Resources,
}

type ComputerKey = (Option<String>, String);

#[derive(Default)]
struct Locks {
    spaces: Mutex<HashMap<String, Arc<AsyncRwLock<()>>>>,
    computers: Mutex<HashMap<ComputerKey, Arc<AsyncMutex<()>>>>,
}

/// The locks one lifecycle operation holds until it answers.
struct Operation {
    _space: Option<OwnedRwLockReadGuard<()>>,
    _computer: OwnedMutexGuard<()>,
}

impl Locks {
    fn computer(&self, space_id: Option<&str>, computer: &str) -> Result<Operation, Error> {
        let space = match space_id {
            Some(space_id) => {
                let gate = {
                    let mut spaces = self.spaces.lock().map_err(|_| {
                        Error::Internal("the Space lock table is poisoned".to_owned())
                    })?;
                    Arc::clone(
                        spaces
                            .entry(space_id.to_owned())
                            .or_insert_with(|| Arc::new(AsyncRwLock::new(()))),
                    )
                };
                Some(gate.try_read_owned().map_err(|_| {
                    Error::Conflict("a Space lifecycle cleanup is in progress".to_owned())
                })?)
            }
            None => None,
        };
        let key = (space_id.map(str::to_owned), computer.to_owned());
        let lock = {
            let mut computers = self
                .computers
                .lock()
                .map_err(|_| Error::Internal("the Computer lock table is poisoned".to_owned()))?;
            Arc::clone(
                computers
                    .entry(key)
                    .or_insert_with(|| Arc::new(AsyncMutex::new(()))),
            )
        };
        let computer = lock.try_lock_owned().map_err(|_| {
            Error::Conflict("another Worker lifecycle operation is in progress".to_owned())
        })?;
        Ok(Operation {
            _space: space,
            _computer: computer,
        })
    }

    fn space_exclusive(&self, space_id: &str) -> Result<OwnedRwLockWriteGuard<()>, Error> {
        let gate = {
            let mut spaces = self
                .spaces
                .lock()
                .map_err(|_| Error::Internal("the Space lock table is poisoned".to_owned()))?;
            Arc::clone(
                spaces
                    .entry(space_id.to_owned())
                    .or_insert_with(|| Arc::new(AsyncRwLock::new(()))),
            )
        };
        gate.try_write_owned().map_err(|_| {
            Error::Conflict("another Space lifecycle operation is in progress".to_owned())
        })
    }
}

/// The Docker-backed Worker lifecycle.
pub struct Supervisor {
    docker: Arc<dyn Docker>,
    settings: Settings,
    locks: Locks,
    resets: Mutex<HashMap<ComputerKey, ResetEntry>>,
    registration: Arc<RwLock<Option<LocalSpace>>>,
    last_epoch: AtomicU64,
}

impl Supervisor {
    /// Builds a Supervisor around one Docker client and one registration slot.
    ///
    /// The slot is shared with the bridge proxy: registering a Space makes its
    /// origin available to both the create path and the proxy at once.
    #[must_use]
    pub fn new(
        docker: Arc<dyn Docker>,
        settings: Settings,
        registration: Arc<RwLock<Option<LocalSpace>>>,
    ) -> Self {
        Self {
            docker,
            settings,
            locks: Locks::default(),
            resets: Mutex::new(HashMap::new()),
            registration,
            last_epoch: AtomicU64::new(0),
        }
    }

    /// Returns the current Space registration, when there is one.
    #[must_use]
    pub fn registration(&self) -> Arc<RwLock<Option<LocalSpace>>> {
        Arc::clone(&self.registration)
    }

    /// Records and returns where the bridge sends requests.
    pub fn register_space(&self, url: &str, host: &str) -> Result<(), Error> {
        let space =
            LocalSpace::parse(url, host, self.settings.bridge_port).map_err(Error::BadRequest)?;
        let mut slot = self
            .registration
            .write()
            .map_err(|_| Error::Internal("the registration lock is poisoned".to_owned()))?;
        *slot = Some(space);
        drop(slot);
        tracing::info!(
            target: "neha::supervisor",
            event = "supervisor.space.registered",
            "the local Space origin is registered"
        );
        Ok(())
    }

    /// Records the fencing epoch the Space sent, which a Local Space ignores.
    pub fn record_epoch(&self, value: Option<&str>) {
        let Some(value) = value else {
            return;
        };
        let Ok(epoch) = value.trim().parse::<u64>() else {
            return;
        };
        self.last_epoch.fetch_max(epoch, Ordering::Relaxed);
        tracing::debug!(
            target: "neha::supervisor",
            event = "supervisor.epoch",
            epoch,
            "the Space sent an epoch"
        );
    }

    /// Returns the highest epoch this process has seen.
    #[must_use]
    pub fn last_epoch(&self) -> u64 {
        self.last_epoch.load(Ordering::Relaxed)
    }

    /// Ensures the Computer's Worker exists and returns its container id.
    pub async fn ensure_worker(&self, request: CreateWorker<'_>) -> Result<String, Error> {
        let _operation = self.locks.computer(request.space_id, request.computer)?;
        // Validate the request before reporting the unregistered state: a
        // malformed create stays a 400 even while the Space is still starting,
        // exactly as the container Supervisor answers it.
        let registration = self
            .registration
            .read()
            .map_err(|_| Error::Internal("the registration lock is poisoned".to_owned()))?
            .clone();
        let target = match &registration {
            Some(space) => self.target(space),
            None => self.unregistered_target(),
        };
        let plan = plan_worker(&request, &target)?;
        if registration.is_none() {
            return Err(Error::Unregistered);
        }
        let existing = self
            .find_worker_info(request.computer, request.space_id)
            .await?;
        self.ensure_volume(&plan).await?;
        if let Some(existing) = existing {
            let id = container_id(&existing)?;
            if !self.worker_drift(&existing, &plan.config.image).await {
                return Ok(id);
            }
            // A running Worker may be executing a Bot's action. Replace it on a
            // later ensure, once the Space has stopped it for idleness.
            if worker_running(&existing) {
                return Ok(id);
            }
            self.remove_container(&id).await?;
        }
        let path = format!(
            "/containers/create?name={}",
            encode_component(&plan.container)
        );
        let body = serde_json::to_value(&plan.config)
            .map_err(|error| Error::Internal(format!("the Worker config is not JSON: {error}")))?;
        let created = self
            .docker
            .call(DockerRequest::post(path).json(body))
            .await?;
        created
            .get("Id")
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty())
            .map(str::to_owned)
            .ok_or_else(|| Error::Docker("Docker did not return a container id".to_owned()))
    }

    /// Starts a Computer's existing Worker.
    pub async fn start_worker(&self, computer: &str, space_id: Option<&str>) -> Result<(), Error> {
        let _operation = self.locks.computer(space_id, computer)?;
        let (state, _) = self.reset_snapshot(computer, space_id)?;
        if matches!(state, ResetState::Running | ResetState::Failed) {
            return Err(Error::Conflict(
                "a reset is running or failed; retry the reset before start".to_owned(),
            ));
        }
        let id = self.worker_id(computer, space_id).await?;
        self.container_action(&id, "start").await
    }

    /// Stops a Computer's Worker.
    pub async fn stop_worker(&self, computer: &str, space_id: Option<&str>) -> Result<(), Error> {
        let _operation = self.locks.computer(space_id, computer)?;
        let id = self.worker_id(computer, space_id).await?;
        self.container_action(&id, "stop").await
    }

    /// Clears a stopped Computer's Workspace and returns the generation.
    pub async fn reset_worker(&self, computer: &str, space_id: Option<&str>) -> Result<u64, Error> {
        let _operation = self.locks.computer(space_id, computer)?;
        let existing = self.find_worker_info(computer, space_id).await?;
        if let Some(info) = &existing
            && info.pointer("/State/Running").and_then(Value::as_bool) == Some(true)
        {
            return Err(Error::Conflict("stop the Worker before reset".to_owned()));
        }
        let generation = self.begin_reset(computer, space_id)?;
        let volume = volume_name(&self.settings.volume_prefix, space_id, computer);
        let result = match &existing {
            Some(info) => {
                let image = info
                    .pointer("/Config/Image")
                    .and_then(Value::as_str)
                    .unwrap_or(&self.settings.image);
                self.clear_workspace(computer, &volume, image).await
            }
            None => self.recreate_volume(&volume, computer, space_id).await,
        };
        self.finish_reset(computer, space_id, generation, result.is_ok())?;
        result?;
        tracing::info!(
            target: "neha::supervisor",
            event = "supervisor.worker.reset",
            computer_id = computer,
            generation,
            "a Worker Workspace was reset"
        );
        Ok(generation)
    }

    /// Returns the last reset state and generation for one Computer.
    pub fn reset_status(
        &self,
        computer: &str,
        space_id: Option<&str>,
    ) -> Result<(ResetState, u64), Error> {
        self.reset_snapshot(computer, space_id)
    }

    /// Removes a Computer's Worker and Workspace.
    ///
    /// Returns whether a container existed; the Space treats `404` as success.
    pub async fn delete_worker(
        &self,
        computer: &str,
        space_id: Option<&str>,
    ) -> Result<bool, Error> {
        let _operation = self.locks.computer(space_id, computer)?;
        let existing = self.find_worker_info(computer, space_id).await?;
        if let Some(info) = &existing {
            let id = container_id(info)?;
            self.remove_container(&id).await?;
        }
        let volume = volume_name(&self.settings.volume_prefix, space_id, computer);
        self.remove_volume(&volume).await?;
        self.forget_reset(computer, space_id)?;
        Ok(existing.is_some())
    }

    /// Removes every Worker of one Space, keeping or clearing their Workspaces.
    pub async fn delete_space_workers(&self, space_id: &str, keep_data: bool) -> Result<(), Error> {
        if !identifier(space_id) {
            return Err(Error::BadRequest("space is not an identifier".to_owned()));
        }
        let _space = self.locks.space_exclusive(space_id)?;
        let filters = space_worker_filters(space_id);
        let query = serde_json::to_string(&filters)
            .map_err(|error| Error::Internal(format!("the label filter is not JSON: {error}")))?;
        let path = format!("/containers/json?all=1&filters={}", encode_query(&query));
        let list = self.docker.call(DockerRequest::get(path)).await?;
        let Some(containers) = list.as_array() else {
            return Err(Error::Docker(
                "Docker returned no container list".to_owned(),
            ));
        };
        let mut computers = Vec::new();
        for container in containers {
            let id = container
                .get("Id")
                .and_then(Value::as_str)
                .filter(|id| !id.is_empty())
                .ok_or_else(|| Error::Docker("Docker returned no container id".to_owned()))?;
            if let Some(computer) = container
                .pointer("/Labels/neha.computer")
                .and_then(Value::as_str)
                .filter(|computer| identifier(computer))
            {
                computers.push(computer.to_owned());
            }
            // A Worker that already stopped answers 304, which is not a failure;
            // one that disappeared between the list and the stop is gone.
            if let Err(error) = self
                .docker
                .call(DockerRequest::post(format!(
                    "/containers/{}/stop",
                    encode_component(id)
                )))
                .await
                && !error.is_not_found()
            {
                return Err(error.into());
            }
            self.remove_container(id).await?;
        }
        if !keep_data {
            for computer in computers {
                let volume = volume_name(&self.settings.volume_prefix, Some(space_id), &computer);
                self.remove_volume(&volume).await?;
            }
            self.forget_space_resets(space_id)?;
        }
        tracing::info!(
            target: "neha::supervisor",
            event = "supervisor.space.workers.deleted",
            space_id,
            keep_data,
            "a Space's local Workers were deleted"
        );
        Ok(())
    }

    fn target(&self, registration: &LocalSpace) -> WorkerTarget {
        WorkerTarget {
            image: self.settings.image.clone(),
            volume_prefix: self.settings.volume_prefix.clone(),
            network: self.settings.network.clone(),
            extra_hosts: self.settings.extra_hosts.clone(),
            space_url: registration.url.clone(),
            worker_host: registration.host.clone(),
            resources: self.settings.resources,
        }
    }

    /// A plan input for validation while no Space has registered yet.
    ///
    /// The plan is discarded before any Docker call; only the request's own
    /// validation runs, so a malformed create is a `400`, not a `503`.
    fn unregistered_target(&self) -> WorkerTarget {
        WorkerTarget {
            image: self.settings.image.clone(),
            volume_prefix: self.settings.volume_prefix.clone(),
            network: self.settings.network.clone(),
            extra_hosts: self.settings.extra_hosts.clone(),
            space_url: String::new(),
            worker_host: String::new(),
            resources: self.settings.resources,
        }
    }

    async fn find_worker_info(
        &self,
        computer: &str,
        space_id: Option<&str>,
    ) -> Result<Option<Value>, Error> {
        let path = format!(
            "/containers/{}/json",
            encode_component(&container_name(computer))
        );
        let info = match self.docker.call(DockerRequest::get(path)).await {
            Ok(info) => info,
            Err(error) if error.is_not_found() => return Ok(None),
            Err(error) => return Err(error.into()),
        };
        if !info.is_object() {
            return Err(Error::Docker(
                "Docker returned no container details".to_owned(),
            ));
        }
        self.check_worker_ownership(&info, computer, space_id)?;
        Ok(Some(info))
    }

    fn check_worker_ownership(
        &self,
        info: &Value,
        computer: &str,
        space_id: Option<&str>,
    ) -> Result<(), Error> {
        let labels = info.pointer("/Config/Labels");
        let label = |name: &str| {
            labels
                .and_then(|labels| labels.get(name))
                .and_then(Value::as_str)
        };
        if label("neha.worker") != Some("1") {
            return Err(Error::BadRequest(
                "container is not a Neha worker".to_owned(),
            ));
        }
        if label("neha.computer") != Some(computer) {
            return Err(Error::BadRequest(
                "worker container belongs to another Computer".to_owned(),
            ));
        }
        match space_id {
            None => {
                if label("neha.space_id").is_some() {
                    return Err(Error::BadRequest(
                        "worker container belongs to a hosted Space".to_owned(),
                    ));
                }
            }
            Some(space_id) => {
                if label("neha.space_id") != Some(space_id) {
                    return Err(Error::BadRequest(
                        "worker container belongs to another Space".to_owned(),
                    ));
                }
            }
        }
        Ok(())
    }

    async fn worker_id(&self, computer: &str, space_id: Option<&str>) -> Result<String, Error> {
        let Some(info) = self.find_worker_info(computer, space_id).await? else {
            return Err(Error::Docker("no such worker".to_owned()));
        };
        container_id(&info)
    }

    async fn container_action(&self, id: &str, action: &str) -> Result<(), Error> {
        self.docker
            .call(DockerRequest::post(format!(
                "/containers/{}/{action}",
                encode_component(id)
            )))
            .await?;
        Ok(())
    }

    async fn remove_container(&self, id: &str) -> Result<(), Error> {
        match self
            .docker
            .call(DockerRequest::delete(format!(
                "/containers/{}?force=1",
                encode_component(id)
            )))
            .await
        {
            Ok(_) => Ok(()),
            Err(error) if error.is_not_found() => Ok(()),
            Err(error) => Err(error.into()),
        }
    }

    async fn ensure_volume(&self, plan: &WorkerPlan) -> Result<(), Error> {
        let body = serde_json::json!({
            "Name": plan.volume,
            "Labels": plan.config.labels,
        });
        self.docker
            .call(DockerRequest::post("/volumes/create").json(body))
            .await?;
        Ok(())
    }

    async fn remove_volume(&self, volume: &str) -> Result<(), Error> {
        match self
            .docker
            .call(DockerRequest::delete(format!(
                "/volumes/{}?force=1",
                encode_component(volume)
            )))
            .await
        {
            Ok(_) => Ok(()),
            Err(error) if error.is_not_found() => Ok(()),
            Err(error) => Err(error.into()),
        }
    }

    /// Clears a Workspace by mounting it in a short-lived helper container.
    ///
    /// A stopped Worker still holds the volume, so Docker refuses to remove it;
    /// the helper is the only way to empty the mount without deleting the
    /// container's identity.
    async fn clear_workspace(
        &self,
        computer: &str,
        volume: &str,
        image: &str,
    ) -> Result<(), Error> {
        let nanos = std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|elapsed| elapsed.as_nanos())
            .unwrap_or_default();
        let name = format!("neha-worker-reset-{computer}-{nanos}");
        let path = format!("/containers/create?name={}", encode_component(&name));
        let created = self
            .docker
            .call(DockerRequest::post(path).json(reset_container_config(image, volume)))
            .await?;
        let id = created
            .get("Id")
            .and_then(Value::as_str)
            .filter(|id| !id.is_empty())
            .ok_or_else(|| Error::Docker("Docker did not return a container id".to_owned()))?
            .to_owned();
        let result = match self
            .docker
            .call(DockerRequest::post(format!(
                "/containers/{}/start",
                encode_component(&id)
            )))
            .await
        {
            Ok(_) => self.wait_for_container(&id).await,
            Err(error) => Err(error.into()),
        };
        // The helper removes itself on exit; a helper that never started is
        // removed here so a retry does not collide with its name.
        let _ = self.remove_container(&id).await;
        result
    }

    async fn wait_for_container(&self, id: &str) -> Result<(), Error> {
        let value = self
            .docker
            .call(DockerRequest::post(format!(
                "/containers/{}/wait",
                encode_component(id)
            )))
            .await?;
        let status = value
            .get("StatusCode")
            .and_then(Value::as_i64)
            .ok_or_else(|| Error::Docker("Docker returned no helper exit status".to_owned()))?;
        if status == 0 {
            Ok(())
        } else {
            Err(Error::Docker(format!(
                "the Workspace reset helper exited with status {status}"
            )))
        }
    }

    /// Recreates a volume that no container holds, which clears its contents.
    ///
    /// A reset before the first Worker exists has no container to mount the
    /// volume in; removing and recreating the volume is the same empty
    /// Workspace without pulling an image.
    async fn recreate_volume(
        &self,
        volume: &str,
        computer: &str,
        space_id: Option<&str>,
    ) -> Result<(), Error> {
        self.remove_volume(volume).await?;
        let mut labels = serde_json::json!({
            "neha.worker": "1",
            "neha.computer": computer,
        });
        if let Some(space_id) = space_id {
            labels["neha.space_id"] = Value::String(space_id.to_owned());
        }
        let body = serde_json::json!({"Name": volume, "Labels": labels});
        self.docker
            .call(DockerRequest::post("/volumes/create").json(body))
            .await?;
        Ok(())
    }

    async fn worker_drift(&self, info: &Value, image: &str) -> bool {
        let Some(wanted) = self.worker_image_id(image).await else {
            return false;
        };
        if info.get("Image").and_then(Value::as_str) != Some(wanted.as_str()) {
            return true;
        }
        let resources = self.settings.resources;
        let host = info.get("HostConfig");
        [
            ("Memory", resources.memory_bytes),
            ("NanoCpus", resources.nano_cpus),
            ("PidsLimit", resources.pids_limit),
            ("ShmSize", resources.shm_bytes),
        ]
        .into_iter()
        .any(|(name, expected)| {
            host.and_then(|host| host.get(name)).and_then(Value::as_i64) != Some(expected)
        })
    }

    async fn worker_image_id(&self, image: &str) -> Option<String> {
        let path = format!("/images/{}/json", encode_component(image));
        self.docker
            .call(DockerRequest::get(path))
            .await
            .ok()
            .and_then(|info| info.get("Id").and_then(Value::as_str).map(str::to_owned))
            .filter(|id| !id.is_empty())
    }

    fn reset_snapshot(
        &self,
        computer: &str,
        space_id: Option<&str>,
    ) -> Result<(ResetState, u64), Error> {
        let key = (space_id.map(str::to_owned), computer.to_owned());
        let resets = self
            .resets
            .lock()
            .map_err(|_| Error::Internal("the reset table is poisoned".to_owned()))?;
        let entry = resets.get(&key).copied().unwrap_or_default();
        Ok((entry.state, entry.generation))
    }

    fn begin_reset(&self, computer: &str, space_id: Option<&str>) -> Result<u64, Error> {
        let key = (space_id.map(str::to_owned), computer.to_owned());
        let mut resets = self
            .resets
            .lock()
            .map_err(|_| Error::Internal("the reset table is poisoned".to_owned()))?;
        let entry = resets.entry(key).or_default();
        entry.generation = entry.generation.saturating_add(1);
        entry.state = ResetState::Running;
        Ok(entry.generation)
    }

    fn finish_reset(
        &self,
        computer: &str,
        space_id: Option<&str>,
        generation: u64,
        complete: bool,
    ) -> Result<(), Error> {
        let key = (space_id.map(str::to_owned), computer.to_owned());
        let mut resets = self
            .resets
            .lock()
            .map_err(|_| Error::Internal("the reset table is poisoned".to_owned()))?;
        if let Some(entry) = resets.get_mut(&key)
            && entry.generation == generation
        {
            entry.state = if complete {
                ResetState::Complete
            } else {
                ResetState::Failed
            };
        }
        Ok(())
    }

    fn forget_reset(&self, computer: &str, space_id: Option<&str>) -> Result<(), Error> {
        let key = (space_id.map(str::to_owned), computer.to_owned());
        let mut resets = self
            .resets
            .lock()
            .map_err(|_| Error::Internal("the reset table is poisoned".to_owned()))?;
        resets.remove(&key);
        Ok(())
    }

    fn forget_space_resets(&self, space_id: &str) -> Result<(), Error> {
        let mut resets = self
            .resets
            .lock()
            .map_err(|_| Error::Internal("the reset table is poisoned".to_owned()))?;
        resets.retain(|(space, _), _| space.as_deref() != Some(space_id));
        Ok(())
    }
}

fn container_id(info: &Value) -> Result<String, Error> {
    info.get("Id")
        .and_then(Value::as_str)
        .filter(|id| !id.is_empty())
        .map(str::to_owned)
        .ok_or_else(|| Error::Docker("no such worker".to_owned()))
}

fn worker_running(info: &Value) -> bool {
    info.pointer("/State/Running").and_then(Value::as_bool) != Some(false)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::collections::HashSet;
    use std::sync::Arc;

    use crate::docker::DockerError;
    use futures_util::future::BoxFuture;
    use serde_json::json;
    use tokio::sync::Notify;

    const COMPUTER: &str = "01a22339-d491-72c4-96c4-aa076e308e2e";
    const OTHER: &str = "01a22339-d491-72c4-96c4-aa076e308e2d";
    const SPACE: &str = "01a22339-d491-72c4-96c4-aa076e308e2f";
    const IMAGE: &str = "neha-worker:test";

    struct Gate {
        reached: Notify,
        release: Notify,
    }

    #[derive(Default)]
    struct FakeState {
        calls: Vec<DockerRequest>,
        containers: Vec<Value>,
        images: HashMap<String, String>,
        volumes: HashSet<String>,
        next_id: u64,
        helper_status: i64,
    }

    struct Fake {
        state: Mutex<FakeState>,
        block_create: Mutex<Option<Arc<Gate>>>,
    }

    impl Fake {
        fn new() -> Arc<Self> {
            Arc::new(Self {
                state: Mutex::new(FakeState {
                    helper_status: 0,
                    ..FakeState::default()
                }),
                block_create: Mutex::new(None),
            })
        }

        fn calls(&self) -> Vec<DockerRequest> {
            self.state.lock().unwrap().calls.clone()
        }

        fn calls_matching(&self, fragment: &str) -> Vec<DockerRequest> {
            self.calls()
                .into_iter()
                .filter(|call| call.path.contains(fragment))
                .collect()
        }

        fn seed_image(&self, image: &str, id: &str) {
            self.state
                .lock()
                .unwrap()
                .images
                .insert(image.to_owned(), id.to_owned());
        }

        fn seed_container(&self, name: &str, computer: &str, running: bool, image_id: &str) {
            let resources = crate::config::Resources::default();
            let info = json!({
                "Id": format!("seeded-{name}"),
                "Name": format!("/{name}"),
                "Image": image_id,
                "Config": {
                    "Image": IMAGE,
                    "Labels": {"neha.worker": "1", "neha.computer": computer},
                    "Env": [],
                },
                "State": {"Running": running},
                "HostConfig": {
                    "Memory": resources.memory_bytes,
                    "NanoCpus": resources.nano_cpus,
                    "PidsLimit": resources.pids_limit,
                    "ShmSize": resources.shm_bytes,
                },
            });
            self.state.lock().unwrap().containers.push(info);
        }

        fn seed_volume(&self, name: &str) {
            self.state.lock().unwrap().volumes.insert(name.to_owned());
        }

        fn gate_create(&self) -> Arc<Gate> {
            let gate = Arc::new(Gate {
                reached: Notify::new(),
                release: Notify::new(),
            });
            *self.block_create.lock().unwrap() = Some(Arc::clone(&gate));
            gate
        }

        fn handle(&self, request: &DockerRequest) -> Result<Value, DockerError> {
            let path = request.path.as_str();
            if let Some(name) = path
                .strip_prefix("/containers/")
                .and_then(|rest| rest.strip_suffix("/json"))
            {
                let name = format!("/{}", decode(name));
                let state = self.state.lock().unwrap();
                return match state
                    .containers
                    .iter()
                    .find(|info| info.get("Name").and_then(Value::as_str) == Some(name.as_str()))
                {
                    Some(info) => Ok(info.clone()),
                    None => Err(DockerError::http(request, 404, "no such container")),
                };
            }
            if path.starts_with("/containers/create") {
                let mut state = self.state.lock().unwrap();
                let name = path
                    .split_once("name=")
                    .map(|(_, name)| decode(name))
                    .unwrap_or_default();
                if state.containers.iter().any(|info| {
                    info.get("Name").and_then(Value::as_str) == Some(&format!("/{name}"))
                }) {
                    return Err(DockerError::http(request, 409, "name in use"));
                }
                let body = request.body.clone().unwrap_or(Value::Null);
                let image = body
                    .get("Image")
                    .and_then(Value::as_str)
                    .unwrap_or_default();
                let image_id = state
                    .images
                    .get(image)
                    .cloned()
                    .unwrap_or_else(|| format!("unknown-{image}"));
                state.next_id += 1;
                let id = format!("container-{}", state.next_id);
                let helper = name.starts_with("neha-worker-reset-");
                let host = if helper {
                    json!({"Mounts": body.pointer("/HostConfig/Mounts"), "AutoRemove": true})
                } else {
                    body.get("HostConfig").cloned().unwrap_or(Value::Null)
                };
                state.containers.push(json!({
                    "Id": id,
                    "Name": format!("/{name}"),
                    "Image": image_id,
                    "Config": {
                        "Image": image,
                        "Labels": body.get("Labels").cloned().unwrap_or(json!({})),
                        "Env": body.get("Env").cloned().unwrap_or(json!([])),
                        "Entrypoint": body.get("Entrypoint").cloned(),
                        "Cmd": body.get("Cmd").cloned(),
                    },
                    "State": {"Running": false},
                    "HostConfig": host,
                }));
                return Ok(json!({"Id": id}));
            }
            if let Some(id) = path
                .strip_prefix("/containers/")
                .and_then(|rest| rest.strip_suffix("/start"))
            {
                let mut state = self.state.lock().unwrap();
                let container = state
                    .containers
                    .iter_mut()
                    .find(|info| info.get("Id").and_then(Value::as_str) == Some(id))
                    .ok_or_else(|| DockerError::http(request, 404, "no such container"))?;
                container["State"]["Running"] = json!(true);
                return Ok(Value::Null);
            }
            if let Some(id) = path
                .strip_prefix("/containers/")
                .and_then(|rest| rest.strip_suffix("/stop"))
            {
                let mut state = self.state.lock().unwrap();
                let container = state
                    .containers
                    .iter_mut()
                    .find(|info| info.get("Id").and_then(Value::as_str) == Some(id))
                    .ok_or_else(|| DockerError::http(request, 404, "no such container"))?;
                container["State"]["Running"] = json!(false);
                return Ok(Value::Null);
            }
            if let Some(id) = path
                .strip_prefix("/containers/")
                .and_then(|rest| rest.strip_suffix("/wait"))
            {
                let status = self.state.lock().unwrap().helper_status;
                let _ = id;
                return Ok(json!({"StatusCode": status}));
            }
            if let Some(id) = path.strip_prefix("/containers/").and_then(|rest| {
                rest.split_once('?')
                    .filter(|(_, query)| *query == "force=1")
                    .map(|(id, _)| id)
            }) {
                let mut state = self.state.lock().unwrap();
                let before = state.containers.len();
                state
                    .containers
                    .retain(|info| info.get("Id").and_then(Value::as_str) != Some(id));
                return if state.containers.len() == before {
                    Err(DockerError::http(request, 404, "no such container"))
                } else {
                    Ok(Value::Null)
                };
            }
            if path.starts_with("/containers/json") {
                let state = self.state.lock().unwrap();
                let list: Vec<Value> = state
                    .containers
                    .iter()
                    .map(|info| {
                        json!({
                            "Id": info.get("Id"),
                            "Labels": info.pointer("/Config/Labels"),
                        })
                    })
                    .collect();
                return Ok(Value::Array(list));
            }
            if let Some(image) = path
                .strip_prefix("/images/")
                .and_then(|rest| rest.strip_suffix("/json"))
            {
                let state = self.state.lock().unwrap();
                return match state.images.get(&decode(image)) {
                    Some(id) => Ok(json!({"Id": id})),
                    None => Err(DockerError::http(request, 404, "no such image")),
                };
            }
            if path == "/volumes/create" {
                let mut state = self.state.lock().unwrap();
                let name = request
                    .body
                    .as_ref()
                    .and_then(|body| body.get("Name"))
                    .and_then(Value::as_str)
                    .unwrap_or_default()
                    .to_owned();
                state.volumes.insert(name);
                return Ok(Value::Null);
            }
            if let Some(name) = path
                .strip_prefix("/volumes/")
                .and_then(|rest| rest.strip_suffix("?force=1"))
            {
                let mut state = self.state.lock().unwrap();
                return if state.volumes.remove(&decode(name)) {
                    Ok(Value::Null)
                } else {
                    Err(DockerError::http(request, 404, "no such volume"))
                };
            }
            Err(DockerError::http(request, 500, "unexpected request"))
        }
    }

    impl Docker for Fake {
        fn call<'a>(&'a self, request: DockerRequest) -> BoxFuture<'a, Result<Value, DockerError>> {
            Box::pin(async move {
                self.state.lock().unwrap().calls.push(request.clone());
                if request.path.starts_with("/containers/create") {
                    let gate = self.block_create.lock().unwrap().clone();
                    if let Some(gate) = gate {
                        gate.reached.notify_one();
                        gate.release.notified().await;
                    }
                }
                self.handle(&request)
            })
        }
    }

    fn decode(value: &str) -> String {
        let mut output = Vec::new();
        let bytes = value.as_bytes();
        let mut index = 0;
        while index < bytes.len() {
            if bytes[index] == b'%' && index + 2 < bytes.len() {
                let high = (bytes[index + 1] as char).to_digit(16).unwrap_or(0) as u8;
                let low = (bytes[index + 2] as char).to_digit(16).unwrap_or(0) as u8;
                output.push((high << 4) | low);
                index += 3;
            } else {
                output.push(bytes[index]);
                index += 1;
            }
        }
        String::from_utf8(output).unwrap()
    }

    fn supervisor(fake: Arc<Fake>, registered: bool) -> Arc<Supervisor> {
        let registration = Arc::new(RwLock::new(None));
        let supervisor = Arc::new(Supervisor::new(
            fake,
            Settings {
                image: IMAGE.to_owned(),
                volume_prefix: "neha-local-ws".to_owned(),
                network: "bridge".to_owned(),
                extra_hosts: vec!["host.docker.internal:host-gateway".to_owned()],
                bridge_port: 8790,
                resources: crate::config::Resources::default(),
            },
            registration,
        ));
        if registered {
            supervisor
                .register_space("http://host.docker.internal:8790", "localhost:7337")
                .unwrap();
        }
        supervisor
    }

    fn workspace(computer: &str) -> String {
        format!("workspaces/{computer}")
    }

    async fn ensure(supervisor: &Supervisor, computer: &str) -> Result<String, Error> {
        let workspace = workspace(computer);
        supervisor
            .ensure_worker(CreateWorker {
                computer,
                workspace: &workspace,
                space_id: None,
                public_host: None,
                token: "computer-token",
                image: None,
            })
            .await
    }

    #[tokio::test]
    async fn an_unregistered_create_is_retryable() {
        let fake = Fake::new();
        let supervisor = supervisor(fake, false);
        assert!(matches!(
            ensure(&supervisor, COMPUTER).await,
            Err(Error::Unregistered)
        ));
    }

    #[tokio::test]
    async fn ensure_creates_the_volume_then_the_container() {
        let fake = Fake::new();
        let supervisor = supervisor(Arc::clone(&fake), true);
        let container = ensure(&supervisor, COMPUTER).await.unwrap();
        assert_eq!(container, "container-1");
        let calls = fake.calls();
        let paths: Vec<&str> = calls.iter().map(|call| call.path.as_str()).collect();
        assert_eq!(paths[0], format!("/containers/neha-worker-{COMPUTER}/json"));
        assert_eq!(paths[1], "/volumes/create");
        assert_eq!(
            paths[2],
            format!("/containers/create?name=neha-worker-{COMPUTER}")
        );
        let volume = &calls[1].body.as_ref().unwrap();
        assert_eq!(volume["Name"], format!("neha-local-ws-{COMPUTER}"));
        let create = calls[2].body.as_ref().unwrap();
        assert_eq!(create["Labels"]["neha.computer"], COMPUTER);
        assert_eq!(create["HostConfig"]["Mounts"][0]["Type"], "volume");
    }

    #[tokio::test]
    async fn ensure_reuses_a_matching_worker_without_touching_docker() {
        let fake = Fake::new();
        fake.seed_image(IMAGE, "image-sha");
        fake.seed_container(&container_name(COMPUTER), COMPUTER, false, "image-sha");
        let supervisor = supervisor(Arc::clone(&fake), true);
        let container = ensure(&supervisor, COMPUTER).await.unwrap();
        assert_eq!(container, format!("seeded-neha-worker-{COMPUTER}"));
        assert!(fake.calls_matching("/containers/create").is_empty());
        assert!(
            fake.calls_matching("/containers/")
                .iter()
                .all(|call| { !call.path.contains("force=1") })
        );
    }

    #[tokio::test]
    async fn ensure_replaces_a_stopped_worker_when_the_image_or_resources_changed() {
        let fake = Fake::new();
        fake.seed_image(IMAGE, "new-image");
        fake.seed_container(&container_name(COMPUTER), COMPUTER, false, "old-image");
        let supervisor = supervisor(Arc::clone(&fake), true);
        let container = ensure(&supervisor, COMPUTER).await.unwrap();
        assert_eq!(container, "container-1");
        assert_eq!(
            fake.calls_matching("/containers/")
                .iter()
                .filter(|call| call.path.contains("force=1"))
                .count(),
            1
        );
    }

    #[tokio::test]
    async fn ensure_keeps_a_running_worker_even_when_it_drifted() {
        let fake = Fake::new();
        fake.seed_image(IMAGE, "new-image");
        fake.seed_container(&container_name(COMPUTER), COMPUTER, true, "old-image");
        let supervisor = supervisor(Arc::clone(&fake), true);
        let container = ensure(&supervisor, COMPUTER).await.unwrap();
        assert_eq!(container, format!("seeded-neha-worker-{COMPUTER}"));
        assert!(fake.calls_matching("/containers/create").is_empty());
    }

    #[tokio::test]
    async fn ensure_keeps_a_worker_whose_image_cannot_be_inspected() {
        let fake = Fake::new();
        fake.seed_container(&container_name(COMPUTER), COMPUTER, false, "old-image");
        let supervisor = supervisor(Arc::clone(&fake), true);
        let container = ensure(&supervisor, COMPUTER).await.unwrap();
        assert_eq!(container, format!("seeded-neha-worker-{COMPUTER}"));
        assert!(fake.calls_matching("/containers/create").is_empty());
    }

    #[tokio::test]
    async fn a_container_with_another_computers_labels_is_not_reused() {
        let fake = Fake::new();
        fake.seed_container(&container_name(COMPUTER), OTHER, false, "old-image");
        let supervisor = supervisor(Arc::clone(&fake), true);
        let error = ensure(&supervisor, COMPUTER).await.unwrap_err();
        assert!(
            matches!(&error, Error::BadRequest(message) if message.contains("another Computer"))
        );
    }

    #[tokio::test]
    async fn delete_removes_the_container_and_the_workspace() {
        let fake = Fake::new();
        fake.seed_volume(&format!("neha-local-ws-{COMPUTER}"));
        fake.seed_container(&container_name(COMPUTER), COMPUTER, false, "image-sha");
        let supervisor = supervisor(Arc::clone(&fake), true);
        assert!(supervisor.delete_worker(COMPUTER, None).await.unwrap());
        assert!(
            fake.calls_matching("/containers/seeded-")
                .iter()
                .any(|call| call.path.contains("force=1"))
        );
        assert!(
            fake.calls_matching("/volumes/")
                .iter()
                .any(|call| call.path.contains("force=1"))
        );
        assert!(
            !fake
                .state
                .lock()
                .unwrap()
                .volumes
                .contains(&format!("neha-local-ws-{COMPUTER}"))
        );
        assert!(!supervisor.delete_worker(COMPUTER, None).await.unwrap());
    }

    #[tokio::test]
    async fn reset_refuses_a_running_worker() {
        let fake = Fake::new();
        fake.seed_container(&container_name(COMPUTER), COMPUTER, true, "image-sha");
        let supervisor = supervisor(Arc::clone(&fake), true);
        let error = supervisor.reset_worker(COMPUTER, None).await.unwrap_err();
        assert!(matches!(error, Error::Conflict(message) if message.contains("stop the Worker")));
    }

    #[tokio::test]
    async fn reset_clears_the_workspace_through_a_helper_and_advances_the_generation() {
        let fake = Fake::new();
        fake.seed_container(&container_name(COMPUTER), COMPUTER, false, "image-sha");
        let supervisor = supervisor(Arc::clone(&fake), true);
        let generation = supervisor.reset_worker(COMPUTER, None).await.unwrap();
        assert_eq!(generation, 1);
        assert_eq!(
            supervisor.reset_status(COMPUTER, None).unwrap(),
            (ResetState::Complete, 1)
        );
        let create = fake
            .calls_matching("/containers/create?name=neha-worker-reset-")
            .pop()
            .unwrap();
        let body = create.body.unwrap();
        assert_eq!(body["Entrypoint"], json!(["/bin/sh", "-c"]));
        assert_eq!(body["HostConfig"]["Mounts"][0]["Target"], "/workspace");
        assert_eq!(
            body["HostConfig"]["Mounts"][0]["Source"],
            format!("neha-local-ws-{COMPUTER}")
        );
        assert!(
            fake.calls_matching("/containers/")
                .iter()
                .any(|call| call.path.ends_with("/wait"))
        );

        let generation = supervisor.reset_worker(COMPUTER, None).await.unwrap();
        assert_eq!(generation, 2);
        assert_eq!(
            supervisor.reset_status(COMPUTER, None).unwrap(),
            (ResetState::Complete, 2)
        );
    }

    #[tokio::test]
    async fn reset_without_a_worker_recreates_an_empty_volume_without_an_image() {
        let fake = Fake::new();
        fake.seed_volume(&format!("neha-local-ws-{COMPUTER}"));
        let supervisor = supervisor(Arc::clone(&fake), true);
        let generation = supervisor.reset_worker(COMPUTER, None).await.unwrap();
        assert_eq!(generation, 1);
        assert!(fake.calls_matching("/containers/create").is_empty());
        assert!(
            fake.calls_matching(&format!("/volumes/neha-local-ws-{COMPUTER}"))
                .iter()
                .any(|call| call.path.contains("force=1"))
        );
        assert!(
            fake.state
                .lock()
                .unwrap()
                .volumes
                .contains(&format!("neha-local-ws-{COMPUTER}"))
        );
    }

    #[tokio::test]
    async fn a_failed_reset_blocks_start_but_not_stop() {
        let fake = Fake::new();
        fake.seed_container(&container_name(COMPUTER), COMPUTER, false, "image-sha");
        fake.state.lock().unwrap().helper_status = 1;
        let supervisor = supervisor(Arc::clone(&fake), true);
        let error = supervisor.reset_worker(COMPUTER, None).await.unwrap_err();
        assert!(matches!(error, Error::Docker(message) if message.contains("status 1")));
        assert_eq!(
            supervisor.reset_status(COMPUTER, None).unwrap(),
            (ResetState::Failed, 1)
        );
        let error = supervisor.start_worker(COMPUTER, None).await.unwrap_err();
        assert!(matches!(error, Error::Conflict(message) if message.contains("reset")));
        supervisor.stop_worker(COMPUTER, None).await.unwrap();
    }

    #[tokio::test]
    async fn start_and_stop_address_the_existing_worker() {
        let fake = Fake::new();
        fake.seed_container(&container_name(COMPUTER), COMPUTER, false, "image-sha");
        let supervisor = supervisor(Arc::clone(&fake), true);
        supervisor.start_worker(COMPUTER, None).await.unwrap();
        supervisor.stop_worker(COMPUTER, None).await.unwrap();
        assert!(fake.calls_matching("/start").len() == 1);
        assert!(fake.calls_matching("/stop").len() == 1);
        assert!(matches!(
            supervisor.start_worker(OTHER, None).await,
            Err(Error::Docker(message)) if message.contains("no such worker")
        ));
    }

    #[tokio::test]
    async fn batch_delete_removes_every_worker_of_the_space() {
        let fake = Fake::new();
        for (computer, volume) in [
            (COMPUTER, format!("neha-local-ws-{SPACE}-{COMPUTER}")),
            (OTHER, format!("neha-local-ws-{SPACE}-{OTHER}")),
        ] {
            fake.seed_volume(&volume);
            let info = json!({
                "Id": format!("seeded-{computer}"),
                "Name": format!("/neha-worker-{computer}"),
                "Image": "image-sha",
                "Config": {
                    "Image": IMAGE,
                    "Labels": {"neha.worker": "1", "neha.computer": computer, "neha.space_id": SPACE},
                    "Env": [],
                },
                "State": {"Running": true},
                "HostConfig": {},
            });
            fake.state.lock().unwrap().containers.push(info);
        }
        let supervisor = supervisor(Arc::clone(&fake), true);
        supervisor.delete_space_workers(SPACE, false).await.unwrap();
        assert!(fake.state.lock().unwrap().containers.is_empty());
        assert!(fake.calls_matching("/stop").len() == 2);
        let deletes = fake.calls_matching("/volumes/");
        assert_eq!(deletes.len(), 2);
        assert!(
            !fake
                .state
                .lock()
                .unwrap()
                .volumes
                .iter()
                .any(|volume| volume.starts_with(&format!("neha-local-ws-{SPACE}-")))
        );
    }

    #[tokio::test]
    async fn batch_delete_can_keep_the_workspaces() {
        let fake = Fake::new();
        fake.seed_volume(&format!("neha-local-ws-{SPACE}-{COMPUTER}"));
        let info = json!({
            "Id": "seeded-container",
            "Name": format!("/neha-worker-{COMPUTER}"),
            "Image": "image-sha",
            "Config": {
                "Image": IMAGE,
                "Labels": {"neha.worker": "1", "neha.computer": COMPUTER, "neha.space_id": SPACE},
                "Env": [],
            },
            "State": {"Running": false},
            "HostConfig": {},
        });
        fake.state.lock().unwrap().containers.push(info);
        let supervisor = supervisor(Arc::clone(&fake), true);
        supervisor.delete_space_workers(SPACE, true).await.unwrap();
        assert!(fake.calls_matching("/volumes/").is_empty());
        assert!(
            fake.state
                .lock()
                .unwrap()
                .volumes
                .contains(&format!("neha-local-ws-{SPACE}-{COMPUTER}"))
        );
    }

    #[tokio::test]
    async fn a_second_operation_on_one_computer_is_a_conflict() {
        let fake = Fake::new();
        let supervisor = supervisor(Arc::clone(&fake), true);
        let gate = fake.gate_create();
        let first = {
            let supervisor = Arc::clone(&supervisor);
            tokio::spawn(async move { ensure(&supervisor, COMPUTER).await })
        };
        gate.reached.notified().await;
        let second = ensure(&supervisor, COMPUTER).await;
        assert!(matches!(second, Err(Error::Conflict(_))));
        gate.release.notify_one();
        assert!(first.await.unwrap().is_ok());
    }

    #[tokio::test]
    async fn a_space_cleanup_conflicts_with_an_in_flight_worker_operation() {
        let fake = Fake::new();
        let supervisor = supervisor(Arc::clone(&fake), true);
        let gate = fake.gate_create();
        let first = {
            let supervisor = Arc::clone(&supervisor);
            tokio::spawn(async move {
                let workspace = format!("spaces/{SPACE}/workspaces/{COMPUTER}");
                supervisor
                    .ensure_worker(CreateWorker {
                        computer: COMPUTER,
                        workspace: &workspace,
                        space_id: Some(SPACE),
                        public_host: None,
                        token: "computer-token",
                        image: None,
                    })
                    .await
            })
        };
        gate.reached.notified().await;
        let cleanup = supervisor.delete_space_workers(SPACE, true).await;
        assert!(matches!(cleanup, Err(Error::Conflict(_))));
        gate.release.notify_one();
        assert!(first.await.unwrap().is_ok());
    }

    #[test]
    fn registration_must_name_this_bridge_and_a_loopback_space() {
        let fake = Fake::new();
        let supervisor = supervisor(fake, false);
        assert!(matches!(
            supervisor.register_space("http://example.com:8790", "localhost:7337"),
            Err(Error::BadRequest(_))
        ));
        assert!(matches!(
            supervisor.register_space("http://host.docker.internal:8790", "example.com:7337"),
            Err(Error::BadRequest(_))
        ));
        supervisor
            .register_space("http://host.docker.internal:8790", "localhost:7337")
            .unwrap();
        assert!(supervisor.registration().read().unwrap().is_some());
    }
}
