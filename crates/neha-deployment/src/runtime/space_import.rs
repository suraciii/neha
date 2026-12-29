//! The Operator's portable Space import endpoint: one gzip tar archive becomes
//! a fresh active Space with its own identity, Owner Membership, and runtime.
//!
//! The whole request body is streamed into the transfer layer; nothing is
//! buffered in memory. Every failure removes the reserved Host row, any
//! imported rows, uploaded Blobs, and the new Space home before answering.

use std::pin::Pin;
use std::task::{Context, Poll};
use std::time::Duration;

use axum::Json;
use axum::body::Body;
use axum::extract::rejection::QueryRejection;
use axum::extract::{Query, State};
use axum::http::{HeaderMap, StatusCode};
use axum::response::{IntoResponse, Response};
use bytes::Bytes;
use futures_util::stream::Stream;
use neha::id::Id;
#[cfg(feature = "postgres")]
use neha_blob::blobs::Blobs;
use neha_host_api::routes::ImportedSpace;
use serde::Deserialize;
use tokio::io::{AsyncRead, ReadBuf};

use super::routes::{HostApiError, HostAuthed, require_admin_origin};
use super::*;

/// The name an imported Space takes when the Operator did not supply one.
const DEFAULT_IMPORTED_SPACE_NAME: &str = "Imported Space";

/// Refresh cadence for an in-flight import's `host_spaces.created_at`
/// heartbeat (well inside `ORPHAN_CREATING_SPACE_AGE = 10 min`).
const IMPORT_TOUCH_INTERVAL: Duration = Duration::from_secs(120);

/// The query an Operator names the owner and optional details with.
#[derive(Debug, Default, Deserialize)]
pub(super) struct ImportSpaceQuery {
    #[serde(default)]
    owner: Option<String>,
    #[serde(default)]
    name: Option<String>,
    #[serde(default)]
    address: Option<String>,
}

/// Adapts an axum request body into a streamed `AsyncRead`.
///
/// The body is read chunk by chunk; the archive never has to fit in memory.
struct BodyReader {
    stream: Pin<Box<dyn Stream<Item = Result<Bytes, axum::Error>> + Send>>,
    current: Bytes,
    done: bool,
}

impl BodyReader {
    fn new(body: Body) -> Self {
        Self {
            stream: Box::pin(body.into_data_stream()),
            current: Bytes::new(),
            done: false,
        }
    }
}

impl AsyncRead for BodyReader {
    fn poll_read(
        self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        let this = self.get_mut();
        loop {
            if !this.current.is_empty() {
                let read = this.current.len().min(buf.remaining());
                buf.put_slice(&this.current[..read]);
                this.current = this.current.slice(read..);
                return Poll::Ready(Ok(()));
            }
            if this.done {
                return Poll::Ready(Ok(()));
            }
            match this.stream.as_mut().poll_next(cx) {
                Poll::Ready(Some(Ok(bytes))) => this.current = bytes,
                Poll::Ready(Some(Err(_))) => {
                    this.done = true;
                    return Poll::Ready(Err(std::io::Error::new(
                        std::io::ErrorKind::InvalidData,
                        "the request body could not be read",
                    )));
                }
                Poll::Ready(None) => {
                    this.done = true;
                    return Poll::Ready(Ok(()));
                }
                Poll::Pending => return Poll::Pending,
            }
        }
    }
}

/// One import failure, already safe to show a client.
enum ImportError {
    /// An error the existing Host API error mapping already shapes.
    Host(HostApiError),
    /// A request or business refusal with its own status and code.
    Business {
        status: StatusCode,
        code: &'static str,
        message: String,
    },
}

impl ImportError {
    fn invalid(message: impl Into<String>) -> Self {
        Self::Business {
            status: StatusCode::BAD_REQUEST,
            code: "invalid_argument",
            message: message.into(),
        }
    }

    fn conflict(code: &'static str, message: impl Into<String>) -> Self {
        Self::Business {
            status: StatusCode::CONFLICT,
            code,
            message: message.into(),
        }
    }

    fn internal() -> Self {
        Self::Business {
            status: StatusCode::INTERNAL_SERVER_ERROR,
            code: "import_failed",
            message: "the Space could not be imported".to_owned(),
        }
    }

    /// Reports cleanup failure as a 500 without hiding the original failure
    /// behind a success or a validation status.
    fn after_cleanup(self, cleaned: bool) -> Self {
        if cleaned { self } else { Self::internal() }
    }
}

impl From<HostingError> for ImportError {
    fn from(error: HostingError) -> Self {
        Self::Host(HostApiError::from(error))
    }
}

impl From<HostApiError> for ImportError {
    fn from(error: HostApiError) -> Self {
        Self::Host(error)
    }
}

impl From<HostError> for ImportError {
    fn from(error: HostError) -> Self {
        Self::Host(HostApiError::from(HostingError::Host(error)))
    }
}

impl IntoResponse for ImportError {
    fn into_response(self) -> Response {
        match self {
            Self::Host(error) => error.into_response(),
            Self::Business {
                status,
                code,
                message,
            } => (
                status,
                Json(serde_json::json!({"code": code, "message": message})),
            )
                .into_response(),
        }
    }
}

/// Where one import writes its Space data.
#[derive(Clone)]
struct ImportTarget {
    space_path: std::path::PathBuf,
    #[cfg(feature = "postgres")]
    postgres_pool: Option<sqlx::PgPool>,
}

impl ImportTarget {
    fn for_space(hosting: &DeploymentRuntime, space_id: Id) -> Self {
        Self {
            space_path: hosting.space_path(space_id),
            #[cfg(feature = "postgres")]
            postgres_pool: hosting.cp.cluster_pool.clone(),
        }
    }

    async fn import(
        &self,
        hosting: &Arc<DeploymentRuntime>,
        archive: BodyReader,
        space_id: Id,
        owner_subject: &str,
        owner_display_name: &str,
    ) -> Result<(), ImportError> {
        #[cfg(feature = "postgres")]
        if let Some(pool) = self.postgres_pool.as_ref() {
            let storage = hosting.cp.storage.for_space(space_id);
            let blobs_dir = self.space_path.join("blobs");
            let blobs = Blobs::open(&blobs_dir, &storage).map_err(|error| {
                tracing::warn!(
                    target: "neha::hosting",
                    event = "hosting.space.import.blobs_open_failed",
                    space = %space_id,
                    error_kind = error.kind(),
                    "the imported Space's File store could not be opened"
                );
                ImportError::internal()
            })?;
            return neha_space::transfer::import_postgres_archive(
                pool,
                &blobs,
                archive,
                space_id,
                owner_subject,
                owner_display_name,
            )
            .await
            .map(|_| ())
            .map_err(transfer_import_error);
        }
        let spaces_root = hosting.cp.config.root.join("spaces");
        tokio::fs::create_dir_all(&spaces_root)
            .await
            .map_err(|_| ImportError::internal())?;
        neha_space::transfer::import_sqlite_archive(
            &self.space_path,
            archive,
            space_id,
            owner_subject,
            owner_display_name,
        )
        .await
        .map(|_| ())
        .map_err(transfer_import_error)
    }

    /// Removes every trace of a failed import and reports whether all cleanup
    /// steps succeeded.
    async fn cleanup(&self, hosting: &Arc<DeploymentRuntime>, space_id: Id) -> bool {
        let mut cleaned = hosting.cleanup_creating_space_artifacts(space_id).await;
        // Keep the `creating` row when artifact cleanup failed transiently so
        // `forget_orphaned_creating_spaces` can retry purging leaked PG/S3 state.
        if cleaned && let Err(error) = hosting.cp.spaces().forget_space(space_id).await {
            tracing::warn!(
                target: "neha::hosting",
                event = "hosting.space.import.host_cleanup_failed",
                space = %space_id,
                error = %error,
                "an imported Space's Host reservation could not be forgotten"
            );
            cleaned = false;
        }
        cleaned
    }
}

/// Ensures a reserved import Space is kept alive in `in_flight_imports` and
/// `host_spaces.created_at` while running, and cleaned up on either normal
/// failure or client-disconnect future cancellation.
struct ImportCleanupGuard {
    hosting: Arc<DeploymentRuntime>,
    space_id: Id,
    target: ImportTarget,
    heartbeat: Option<JoinHandle<()>>,
    armed: bool,
}

impl ImportCleanupGuard {
    fn new(hosting: Arc<DeploymentRuntime>, space_id: Id, target: ImportTarget) -> Self {
        hosting
            .in_flight_imports
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .insert(space_id);
        let heartbeat_hosting = Arc::clone(&hosting);
        let heartbeat = tokio::spawn(async move {
            let mut ticker = tokio::time::interval(IMPORT_TOUCH_INTERVAL);
            ticker.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
            ticker.tick().await;
            loop {
                ticker.tick().await;
                let now = Timestamp::now().as_microseconds();
                if let Err(error) = heartbeat_hosting
                    .cp
                    .spaces()
                    .touch_creating_space(space_id, now)
                    .await
                {
                    tracing::warn!(
                        target: "neha::hosting",
                        event = "hosting.space.import.touch_failed",
                        space = %space_id,
                        error = %error,
                        "could not refresh an in-flight import's reservation timestamp"
                    );
                }
            }
        });
        Self {
            hosting,
            space_id,
            target,
            heartbeat: Some(heartbeat),
            armed: true,
        }
    }

    fn disarm_success(&mut self) {
        self.armed = false;
        if let Some(handle) = self.heartbeat.take() {
            handle.abort();
        }
        self.hosting
            .in_flight_imports
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(&self.space_id);
    }

    async fn cleanup_inline(mut self) -> bool {
        self.armed = false;
        if let Some(handle) = self.heartbeat.take() {
            handle.abort();
        }
        let cleaned = self.target.cleanup(&self.hosting, self.space_id).await;
        self.hosting
            .in_flight_imports
            .lock()
            .unwrap_or_else(|poisoned| poisoned.into_inner())
            .remove(&self.space_id);
        cleaned
    }
}

impl Drop for ImportCleanupGuard {
    fn drop(&mut self) {
        if let Some(handle) = self.heartbeat.take() {
            handle.abort();
        }
        if !self.armed {
            return;
        }
        self.armed = false;
        let hosting = Arc::clone(&self.hosting);
        let space_id = self.space_id;
        let target = self.target.clone();
        if let Ok(handle) = tokio::runtime::Handle::try_current() {
            handle.spawn(async move {
                // Fail closed: only purge artifacts when the Host row is
                // confirmed to still be `creating`, so a transient lookup error
                // after `activate_space` committed can never wipe an active Space.
                match hosting.cp.spaces().space(space_id).await {
                    Ok(Some(row)) if row.status == SpaceStatus::Creating => {
                        let _ = target.cleanup(&hosting, space_id).await;
                    }
                    Ok(_) => {}
                    Err(error) => {
                        tracing::warn!(
                            target: "neha::hosting",
                            event = "hosting.space.import.cancel_status_check_failed",
                            space = %space_id,
                            error = %error,
                            "could not confirm cancelled import status; leaving cleanup to orphan sweep"
                        );
                    }
                }
                hosting
                    .in_flight_imports
                    .lock()
                    .unwrap_or_else(|poisoned| poisoned.into_inner())
                    .remove(&space_id);
            });
        } else {
            hosting
                .in_flight_imports
                .lock()
                .unwrap_or_else(|poisoned| poisoned.into_inner())
                .remove(&space_id);
        }
    }
}

fn transfer_import_error(error: neha_space::transfer::TransferError) -> ImportError {
    match error {
        neha_space::transfer::TransferError::InvalidArchive(_) => {
            ImportError::invalid("the archive is not a valid Space export")
        }
        other => {
            tracing::warn!(
                target: "neha::hosting",
                event = "hosting.space.import.transfer_failed",
                error_kind = transfer_error_kind(&other),
                "a Space archive could not be imported"
            );
            ImportError::internal()
        }
    }
}

fn transfer_error_kind(error: &neha_space::transfer::TransferError) -> &'static str {
    match error {
        neha_space::transfer::TransferError::Io(_) => "io",
        neha_space::transfer::TransferError::InvalidArchive(_) => "invalid_archive",
        neha_space::transfer::TransferError::InvalidSource(_) => "invalid_source",
        neha_space::transfer::TransferError::MissingBlob(_) => "missing_blob",
        neha_space::transfer::TransferError::CorruptBlob { .. } => "corrupt_blob",
        neha_space::transfer::TransferError::Database(_) => "database",
        neha_space::transfer::TransferError::InvalidDestination(_) => "invalid_destination",
    }
}

/// Imports one portable Space archive as a new active Space.
pub(super) async fn import_space(
    State(hosting): State<Arc<DeploymentRuntime>>,
    headers: HeaderMap,
    authed: HostAuthed,
    query: Result<Query<ImportSpaceQuery>, QueryRejection>,
    body: Body,
) -> Response {
    match import_space_inner(hosting, headers, authed, query, body).await {
        Ok(imported) => (StatusCode::OK, Json(imported)).into_response(),
        Err(error) => error.into_response(),
    }
}

async fn import_space_inner(
    hosting: Arc<DeploymentRuntime>,
    headers: HeaderMap,
    authed: HostAuthed,
    query: Result<Query<ImportSpaceQuery>, QueryRejection>,
    body: Body,
) -> Result<ImportedSpace, ImportError> {
    require_admin_origin(&headers, &hosting.cp)?;
    let query = query
        .map(|Query(query)| query)
        .map_err(|_| ImportError::invalid("the import query is not valid"))?;
    let owner_id: Id = query
        .owner
        .as_deref()
        .unwrap_or_default()
        .trim()
        .parse()
        .map_err(|_| ImportError::invalid("owner must be a Host Account id"))?;
    let requested_name = match query.name.as_deref() {
        Some(name) => {
            let name = name.trim();
            if name.is_empty() || name.chars().count() > 64 {
                return Err(ImportError::invalid("a Space name is 1 to 64 characters"));
            }
            Some(name.to_owned())
        }
        None => None,
    };
    hosting
        .cp
        .require_fresh_operator(&authed.account, "only an Operator can import Spaces")
        .await?;
    if hosting.cp.single_origin() {
        return Err(ImportError::conflict(
            "conflict",
            "a single-Space deployment hosts its default Space only",
        ));
    }
    let owner: HostAccount = hosting
        .cp
        .accounts()
        .account(owner_id)
        .await?
        .ok_or_else(|| ImportError::Host(HostApiError::not_found("no such Account")))?;
    if owner.status != "active" {
        return Err(ImportError::invalid("the Owner Account is not active"));
    }
    let name = requested_name.unwrap_or_else(|| DEFAULT_IMPORTED_SPACE_NAME.to_owned());
    let address = match query.address.as_deref() {
        Some(raw) => address::validate(raw).map_err(ImportError::invalid)?,
        None => {
            let known = hosting.cp.spaces().addresses().await?;
            address::suggest(&name, |candidate| {
                known.iter().any(|known| known == candidate)
            })
        }
    };
    let mut active_owned: Vec<HostSpace> = hosting
        .cp
        .spaces()
        .spaces_for_owner(owner.id)
        .await?
        .into_iter()
        .filter(|owned| owned.status == SpaceStatus::Active)
        .collect();
    hosting.sync_spaces_batch(&mut active_owned).await?;
    hosting.ensure_compute_pool_allocation_is_safe().await?;
    let space_id = Id::new();
    let space = hosting
        .cp
        .spaces()
        .reserve_space_in_least_loaded_pool(
            space_id,
            &address,
            &name,
            owner.id,
            owner.space_quota,
            hosting.cp.policy.max_spaces,
            &hosting.compute_pools,
        )
        .await
        .map_err(|error| match error {
            HostError::AddressTaken => {
                ImportError::conflict("address_taken", "that Space address is taken")
            }
            other => ImportError::from(HostingError::Host(other)),
        })?;
    let target = ImportTarget::for_space(&hosting, space_id);
    let mut cleanup_guard = ImportCleanupGuard::new(Arc::clone(&hosting), space_id, target.clone());
    let subject = hosting.cp.subject(space_id, owner.id);
    let reader = BodyReader::new(body);
    if let Err(error) = target
        .import(&hosting, reader, space_id, &subject, &owner.display_name)
        .await
    {
        let cleaned = cleanup_guard.cleanup_inline().await;
        return Err(error.after_cleanup(cleaned));
    }
    if let Err(error) = activate_imported_space(&hosting, &space).await {
        let cleaned = cleanup_guard.cleanup_inline().await;
        return Err(error.after_cleanup(cleaned));
    }
    cleanup_guard.disarm_success();
    Ok(ImportedSpace {
        space_id,
        address: space.address,
        name: space.name,
    })
}

async fn activate_imported_space(
    hosting: &Arc<DeploymentRuntime>,
    space: &HostSpace,
) -> Result<(), ImportError> {
    if hosting.placement.is_stateless_host() {
        // A stateless Host serves no runtime itself, but still verifies the
        // imported directory names this Space Owner before publishing the row.
        let subject = hosting.cp.subject(space.id, space.owner_account_id);
        let directory = hosting
            .cp
            .space_backend
            .read_directory(space.id)
            .await
            .map_err(|_| ImportError::internal())?;
        let owner = directory.accounts.get(&subject).copied();
        if !owner.is_some_and(|owner| {
            directory
                .roles
                .iter()
                .any(|(user, role)| *user == owner && role.owns())
        }) {
            return Err(ImportError::internal());
        }
        // Write the imported directory into the Host rows before publishing the
        // Space so the Owner's `space_members` row exists for an immediate
        // enter (the membership pre-check runs before the request-time sync).
        hosting.sync_space(space).await.map_err(|error| {
            tracing::warn!(
                target: "neha::hosting",
                event = "hosting.space.import.directory_sync_failed",
                space = %space.id,
                error = %error,
                "an imported Space's directory could not be synced before activation"
            );
            ImportError::internal()
        })?;
        hosting.cp.spaces().activate_space(space.id).await?;
        return Ok(());
    }
    let runtime = hosting.open_space(space).await.map_err(|error| {
        tracing::warn!(
            target: "neha::hosting",
            event = "hosting.space.import.open_failed",
            space = %space.id,
            error = %error,
            "an imported Space could not be opened"
        );
        ImportError::internal()
    })?;
    if hosting.stopped_opening().is_some() {
        hosting.abort_stopped_hosted(space.id, &runtime).await;
        return Err(ImportError::internal());
    }
    if let Err(error) = hosting.cp.spaces().activate_space(space.id).await {
        runtime.abort().await;
        return Err(ImportError::from(error));
    }
    {
        let mut spaces = hosting.spaces.write().await;
        if hosting.stopped_opening().is_some() {
            drop(spaces);
            hosting.abort_stopped_hosted(space.id, &runtime).await;
        } else {
            spaces.insert(space.id, runtime);
        }
    }
    Ok(())
}
