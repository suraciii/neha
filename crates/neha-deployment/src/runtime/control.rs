//! Durable-first cross-Pod control requests and their convergence retries.

use std::collections::VecDeque;
use std::sync::Arc;
use std::time::Duration;

use axum::body::{Body, to_bytes};
#[cfg(feature = "postgres")]
use axum::http::HeaderValue;
use axum::http::{Request, StatusCode};
use axum::response::{IntoResponse, Response};
use neha::id::Id;
use serde::{Deserialize, Serialize};
use serde_json::json;
use uuid::Uuid;

#[cfg(feature = "postgres")]
use sqlx::Row;

use super::{Hosting, HostingError, SpaceRuntime, SpaceStatus};

#[cfg(any(test, feature = "test-support"))]
type ControlPause = (Arc<tokio::sync::Notify>, Arc<tokio::sync::Notify>);

#[cfg(any(test, feature = "test-support"))]
static MEMBER_PROVISION_PAUSES: std::sync::Mutex<
    Option<std::collections::HashMap<Id, ControlPause>>,
> = std::sync::Mutex::new(None);

#[cfg(feature = "test-support")]
pub(super) fn pause_member_provision_for_test(space_id: Id) -> ControlPause {
    let pause = (
        Arc::new(tokio::sync::Notify::new()),
        Arc::new(tokio::sync::Notify::new()),
    );
    let mut pauses = MEMBER_PROVISION_PAUSES
        .lock()
        .expect("Member provision pause lock");
    pauses
        .get_or_insert_with(std::collections::HashMap::new)
        .insert(space_id, pause.clone());
    pause
}

#[cfg(any(test, feature = "test-support"))]
async fn pause_member_provision(space_id: Id) {
    let pause = MEMBER_PROVISION_PAUSES
        .lock()
        .ok()
        .and_then(|mut pauses| pauses.as_mut().and_then(|pauses| pauses.remove(&space_id)));
    if let Some((reached, release)) = pause {
        reached.notify_one();
        release.notified().await;
    }
}

/// One idempotent Owner-Pod action.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub(crate) enum ControlRequest {
    /// Stop a durably disabled Space.
    Freeze { space_id: Id, epoch: u64 },
    /// Stop a durably deleted Space.
    Delete { space_id: Id, epoch: u64 },
    /// Finish one Membership generation's Space-local cleanup.
    MemberCleanup {
        space_id: Id,
        account_id: Id,
        generation: i64,
    },
    /// Provision one already-admitted Member's Space-local identity.
    MemberProvision {
        space_id: Id,
        account_id: Id,
        display_name: String,
        invitation_id: Option<Id>,
        landing_kind: Option<String>,
        landing_id: Option<Id>,
        inviter_subject: Option<String>,
    },
    /// Close a disabled Account's sockets, Runs, and owned Workers.
    AccountFreeze { space_id: Id, account_id: Id },
    /// Close one root Session and optionally stop the Account's work.
    SessionRevoke {
        space_id: Id,
        account_id: Id,
        session_id: Id,
        stop_work: bool,
    },
    /// Refetch invitation metadata in an already-open remote Space.
    InvitationRefresh { space_id: Id },
    /// Wake an already-open Space's Worker manager after a billing or credit change.
    ComputePolicyChanged { space_id: Id },
    /// Evict an already-open Space runtime after its custom domain changed so
    /// the next request opens it with the updated public origin.
    SpaceDomainChanged { space_id: Id },
}

impl ControlRequest {
    fn space_id(&self) -> Id {
        match *self {
            Self::Freeze { space_id, .. }
            | Self::Delete { space_id, .. }
            | Self::MemberCleanup { space_id, .. }
            | Self::MemberProvision { space_id, .. }
            | Self::AccountFreeze { space_id, .. }
            | Self::SessionRevoke { space_id, .. }
            | Self::InvitationRefresh { space_id }
            | Self::ComputePolicyChanged { space_id }
            | Self::SpaceDomainChanged { space_id } => space_id,
        }
    }

    fn action(&self) -> &'static str {
        match self {
            Self::Freeze { .. } => "freeze",
            Self::Delete { .. } => "delete",
            Self::MemberCleanup { .. } => "member-cleanup",
            Self::MemberProvision { .. } => "member-provision",
            Self::AccountFreeze { .. } => "account-freeze",
            Self::SessionRevoke { .. } => "session-revoke",
            Self::InvitationRefresh { .. } => "invitation-refresh",
            Self::ComputePolicyChanged { .. } => "compute-policy-changed",
            Self::SpaceDomainChanged { .. } => "space-domain-changed",
        }
    }

    fn body(&self) -> serde_json::Value {
        match self {
            Self::Freeze { epoch, .. } | Self::Delete { epoch, .. } => json!({"epoch": epoch}),
            Self::MemberCleanup {
                account_id,
                generation,
                ..
            } => json!({"account_id": account_id, "generation": generation}),
            Self::MemberProvision {
                account_id,
                display_name,
                invitation_id,
                landing_kind,
                landing_id,
                inviter_subject,
                ..
            } => json!({
                "account_id": account_id,
                "display_name": display_name,
                "invitation_id": invitation_id,
                "landing_kind": landing_kind,
                "landing_id": landing_id,
                "inviter_subject": inviter_subject,
            }),
            Self::AccountFreeze { account_id, .. } => json!({"account_id": account_id}),
            Self::SessionRevoke {
                account_id,
                session_id,
                stop_work,
                ..
            } => json!({
                "account_id": account_id,
                "session_id": session_id,
                "stop_work": stop_work,
            }),
            Self::InvitationRefresh { .. }
            | Self::ComputePolicyChanged { .. }
            | Self::SpaceDomainChanged { .. } => json!({}),
        }
    }

    #[cfg_attr(not(feature = "postgres"), allow(dead_code))]
    fn fenced_epoch(&self) -> Option<u64> {
        match self {
            Self::Freeze { epoch, .. } | Self::Delete { epoch, .. } => Some(*epoch),
            _ => None,
        }
    }

    /// Whether a cold Space still needs this control queued until a Pod activates it.
    ///
    /// A compute policy change only wakes an already-open Space's Worker
    /// manager; a cold Space reads fresh policy on its next open, so keeping a
    /// retry queued for cold Spaces would leak retries for every idle Space.
    fn retry_when_cold(&self) -> bool {
        !matches!(
            self,
            Self::ComputePolicyChanged { .. } | Self::SpaceDomainChanged { .. }
        )
    }

    /// The eviction priority of a retry advisory enough to drop under queue
    /// pressure: lower values are evicted first. High-sensitivity and durably
    /// persisted revocations return `None` and are never evicted.
    fn advisory_priority(&self) -> Option<u8> {
        match self {
            Self::InvitationRefresh { .. } => Some(0),
            Self::ComputePolicyChanged { .. } | Self::SpaceDomainChanged { .. } => Some(1),
            Self::SessionRevoke { .. } => Some(2),
            _ => None,
        }
    }
}

/// Whether a cold Space made the control action unnecessary.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) enum ControlDelivery {
    /// The Owner finished the idempotent action.
    Completed,
    /// The Space has no Owner and was not activated.
    Cold,
}

/// One queued Space notification and the Owner target captured before fencing.
#[cfg_attr(not(feature = "postgres"), allow(dead_code))]
#[derive(Clone, Debug)]
pub(crate) struct PendingControl {
    request: ControlRequest,
    target: Option<Owner>,
    attempts: u32,
    expires_at: i64,
}

/// How long a failed notification remains worth retrying.
/// After one hour, durable Space state and Session checks cover a cold control.
#[cfg_attr(not(feature = "postgres"), allow(dead_code))]
const CONTROL_RETRY_TTL_SECONDS: i64 = 60 * 60;
/// The retry bound for a notification that never finds a live Owner.
#[cfg_attr(not(feature = "postgres"), allow(dead_code))]
const CONTROL_RETRY_MAX_ATTEMPTS: u32 = 3_600;
/// The hard bound on Pod-local control retries.
///
/// The queue is Pod-local memory, so a flood of advisory notifications must
/// never grow it without bound. When full, expired non-fenced entries go
/// first, then advisory entries by priority; protected actions stay and an
/// incoming retry is dropped if no advisory entry can make room.
#[cfg_attr(not(feature = "postgres"), allow(dead_code))]
pub(super) const MAX_CONTROL_RETRIES: usize = 4_096;
/// How long one retry round may spend before leaving the rest queued, so a
/// flapping Owner Pod or Supervisor cannot stall the Cluster task.
#[cfg_attr(not(feature = "postgres"), allow(dead_code))]
pub(super) const CONTROL_RETRY_ROUND_BUDGET: Duration = Duration::from_secs(10);

#[cfg_attr(not(feature = "postgres"), allow(dead_code))]
#[derive(Clone, Debug, PartialEq, Eq)]
pub(crate) enum Owner {
    Local { epoch: u64 },
    Remote { pod_id: Uuid, address: String },
    Cold { epoch: u64 },
    Unavailable,
}

impl Hosting {
    /// Delivers one control request directly to its Owner Pod.
    pub(super) async fn deliver_control(
        &self,
        request: ControlRequest,
    ) -> Result<ControlDelivery, HostingError> {
        self.deliver_control_inner(request, true).await
    }

    /// Makes one Member provisioning attempt and reports whether the Owner
    /// confirmed it. A cold or moving Owner leaves the requested name pending.
    pub(super) async fn deliver_member_provision_once(
        &self,
        space_id: Id,
        account_id: Id,
        display_name: &str,
        invitation: Option<super::membership::InvitationEntry<'_>>,
    ) -> Result<ControlDelivery, HostingError> {
        #[cfg(feature = "postgres")]
        {
            let owner = self.owner(space_id).await?;
            let delivery = self
                .deliver_control_to(
                    ControlRequest::MemberProvision {
                        space_id,
                        account_id,
                        display_name: display_name.to_owned(),
                        invitation_id: invitation.and_then(|entry| entry.invitation_id),
                        landing_kind: invitation
                            .and_then(|entry| entry.landing_kind)
                            .map(str::to_owned),
                        landing_id: invitation.and_then(|entry| entry.landing_id),
                        inviter_subject: invitation
                            .and_then(|entry| entry.inviter_subject)
                            .map(str::to_owned),
                    },
                    owner,
                    false,
                )
                .await?;
            Ok(delivery)
        }
        #[cfg(not(feature = "postgres"))]
        {
            let _ = (space_id, account_id, display_name, invitation);
            Err(HostingError::Unavailable(
                "Cluster Member provisioning needs PostgreSQL".to_owned(),
            ))
        }
    }

    async fn deliver_control_inner(
        &self,
        request: ControlRequest,
        enqueue: bool,
    ) -> Result<ControlDelivery, HostingError> {
        if !self.placement.is_cluster() {
            self.apply_control(&request, 0).await?;
            return Ok(ControlDelivery::Completed);
        }
        #[cfg(feature = "postgres")]
        let owner = match self.owner(request.space_id()).await {
            Ok(owner) => owner,
            Err(error) => {
                if enqueue {
                    self.enqueue_control(request, None).await;
                }
                return Err(error);
            }
        };
        #[cfg(feature = "postgres")]
        {
            self.deliver_control_to(request, owner, enqueue).await
        }
        #[cfg(not(feature = "postgres"))]
        {
            let _ = (request, enqueue);
            unreachable!("non-PostgreSQL deployments returned above")
        }
    }

    pub(crate) async fn deliver_control_to(
        &self,
        request: ControlRequest,
        owner: Owner,
        enqueue: bool,
    ) -> Result<ControlDelivery, HostingError> {
        match owner {
            Owner::Cold { .. } => {
                // A cold Space has no open runtime to end its connections in
                // memory, but the durable Record still holds them. Revoke them
                // through the offline Space here instead of reporting the
                // control complete and leaving a live credential behind.
                if let Err(error) = self.revoke_control_channels(&request).await {
                    if enqueue {
                        self.enqueue_control(request, None).await;
                    }
                    return Err(error);
                }
                if let Some(epoch) = request.fenced_epoch() {
                    if let Err(error) = self
                        .stop_space_workers_for_control(request.space_id(), true, epoch)
                        .await
                    {
                        if enqueue {
                            self.enqueue_control(request, None).await;
                        }
                        return Err(error);
                    }
                    return Ok(ControlDelivery::Completed);
                }
                if enqueue && request.retry_when_cold() {
                    self.enqueue_control(request, None).await;
                }
                Ok(ControlDelivery::Cold)
            }
            Owner::Unavailable => {
                // No Pod answers for this Space right now, so the offline Record
                // is again the only place the credentials can be revoked.
                if let Err(error) = self.revoke_control_channels(&request).await {
                    if enqueue {
                        self.enqueue_control(request, None).await;
                    }
                    return Err(error);
                }
                if let Some(epoch) = request.fenced_epoch() {
                    if let Err(error) = self
                        .stop_space_workers_for_control(request.space_id(), true, epoch)
                        .await
                    {
                        if enqueue {
                            self.enqueue_control(request, None).await;
                        }
                        return Err(error);
                    }
                    return Ok(ControlDelivery::Completed);
                }
                if enqueue {
                    self.enqueue_control(request, None).await;
                }
                Err(HostingError::Unavailable(
                    "the Space Owner is unavailable; the control action will be retried".to_owned(),
                ))
            }
            Owner::Local { epoch } => match self.apply_control(&request, epoch).await {
                Ok(_) => Ok(ControlDelivery::Completed),
                Err(error) => {
                    if enqueue {
                        self.enqueue_control(request, Some(Owner::Local { epoch }))
                            .await;
                    }
                    Err(error)
                }
            },
            Owner::Remote { pod_id, address } => {
                // Without the durable Host row the Space's pool is unknown. A
                // captured owner address must then not be dialled directly: a
                // remote pool's Pod IPs may overlap this cluster's own.
                let pool = match self.required_space_compute_pool(request.space_id()).await {
                    Ok(pool) => pool,
                    Err(error) => {
                        if enqueue {
                            self.enqueue_control(request, None).await;
                        }
                        return Err(error);
                    }
                };
                #[cfg(feature = "postgres")]
                let via_gateway = !self.compute_pool_is_local(&pool);
                match self.post_control(&pool, pod_id, &address, &request).await {
                    Ok(()) => Ok(ControlDelivery::Completed),
                    Err(error) => {
                        // A Gateway 503 for a dead remote Owner Pod falls back to
                        // the cold path: the fence already cleared the lease's
                        // owner, so the durable Record and the Worker cleanup
                        // are authoritative. It must never look like success.
                        #[cfg(feature = "postgres")]
                        if via_gateway
                            && request.fenced_epoch().is_some()
                            && let Ok(owner) = self.owner(request.space_id()).await
                            && matches!(owner, Owner::Cold { .. } | Owner::Unavailable)
                        {
                            return Box::pin(self.deliver_control_to(request, owner, enqueue))
                                .await;
                        }
                        if enqueue {
                            self.enqueue_control(
                                request,
                                Some(Owner::Remote {
                                    pod_id,
                                    address: address.clone(),
                                }),
                            )
                            .await;
                        }
                        Err(error)
                    }
                }
            }
        }
    }

    /// Revokes the channel credentials a control action makes unusable.
    ///
    /// Only Freeze, Delete, AccountFreeze, and MemberCleanup end channel
    /// connections. Their cold or unreachable Space paths delete the rows and
    /// their sealed tokens through the offline Space, and any failure is
    /// returned so the durable retry keeps the action pending instead of
    /// claiming a cleanup that did not happen.
    async fn revoke_control_channels(&self, request: &ControlRequest) -> Result<(), HostingError> {
        match request {
            ControlRequest::Freeze { space_id, .. } => {
                let Some(space) = self.cp.spaces().space(*space_id).await? else {
                    return Ok(());
                };
                // A retry after the Space became active again must not revoke
                // the connection the User just created.
                if space.status != SpaceStatus::Disabled && space.deleted_at.is_none() {
                    return Ok(());
                }
                self.disable_space_channels(*space_id).await
            }
            ControlRequest::Delete { space_id, .. } => {
                let Some(space) = self.cp.spaces().space(*space_id).await? else {
                    return Ok(());
                };
                if space.deleted_at.is_none() && space.status != SpaceStatus::Deleted {
                    return Ok(());
                }
                self.disable_space_channels(*space_id).await
            }
            ControlRequest::AccountFreeze {
                space_id,
                account_id,
            } => {
                let Some(account) = self.cp.accounts().account(*account_id).await? else {
                    return Ok(());
                };
                if account.status != "disabled" {
                    return Ok(());
                }
                self.disable_user_channels(*space_id, *account_id).await
            }
            ControlRequest::MemberCleanup {
                space_id,
                account_id,
                generation,
            } => {
                if self
                    .cp
                    .spaces()
                    .pending_member_cleanup_generation(*space_id, *account_id)
                    .await?
                    != Some(*generation)
                {
                    return Ok(());
                }
                self.disable_user_channels(*space_id, *account_id).await
            }
            _ => Ok(()),
        }
    }

    async fn post_control(
        &self,
        pool: &str,
        pod_id: Uuid,
        address: &str,
        request: &ControlRequest,
    ) -> Result<(), HostingError> {
        let path = format!(
            "/internal/spaces/{}/{}",
            request.space_id(),
            request.action()
        );
        // The Space's compute pool decides whether this Owner Pod is directly
        // reachable or must be reached through this cluster's Edge Gateway.
        let (target, timeout) = if self.compute_pool_is_local(pool) {
            (
                Self::internal_target(&format!("http://{address}"), &path, None)?,
                Duration::from_secs(2),
            )
        } else {
            // A remote-pool Owner is addressed through the Edge Gateway. The
            // exact Owner Pod is named in the signed query so the target
            // cluster can still deliver a fenced stop after the lease's
            // owner was cleared.
            let gateway = self.gateway_url().ok_or_else(|| {
                HostingError::Unavailable(
                    "the Space compute pool is remote but no Gateway URL is configured".to_owned(),
                )
            })?;
            let query = format!("target_pod={pod_id}");
            (
                Self::internal_target(gateway, &path, Some(&query))?,
                self.gateway_control_timeout,
            )
        };
        let response = self
            .signed_internal_post(&target, timeout)?
            .json(&request.body())
            .send()
            .await
            .map_err(|error| {
                HostingError::Unavailable(format!("the Owner Pod control request failed: {error}"))
            })?;
        if response.status().is_success() {
            Ok(())
        } else if response.status() == StatusCode::CONFLICT {
            if matches!(request, ControlRequest::MemberProvision { .. }) {
                Err(HostingError::SpaceNameTaken)
            } else {
                Err(HostingError::Message(format!(
                    "the Owner Pod control request returned {}",
                    response.status()
                )))
            }
        } else if response.status() == StatusCode::MISDIRECTED_REQUEST {
            Err(HostingError::OwnerMoved)
        } else {
            Err(HostingError::Unavailable(format!(
                "the Owner Pod control request returned {}",
                response.status()
            )))
        }
    }

    /// Returns the current Owner and the compute pool of the Node that owns it.
    #[cfg(feature = "postgres")]
    async fn owner_lookup(&self, space_id: Id) -> Result<(Owner, Option<String>), HostingError> {
        let Some(pool) = &self.cp.cluster_pool else {
            return Ok((Owner::Unavailable, None));
        };
        let sql = format!(
            "SELECT sl.owner_pod_id, sl.fencing_token, cn.pod_addr, \
             cn.compute_pool AS pod_pool, \
             (cn.last_heartbeat >= now() - interval '{} seconds') AS live \
             FROM space_leases sl LEFT JOIN cluster_nodes cn ON cn.pod_id = sl.owner_pod_id \
             WHERE sl.space_id = $1",
            neha::cluster::CLUSTER_LEASE_TTL_SECS,
        );
        let row = tokio::time::timeout(neha_host::types::BACKGROUND_STEP_TIMEOUT, async {
            let mut tx = neha_sql::db::ScopedPgTx::begin_read(pool, space_id)
                .await
                .map_err(|error| {
                    HostingError::Message(format!("the Space Owner lookup failed: {error}"))
                })?;
            let row = sqlx::query(sqlx::AssertSqlSafe(sql.as_str()))
                .bind(*space_id.as_uuid())
                .fetch_optional(tx.conn_mut())
                .await
                .map_err(|error| {
                    HostingError::Message(format!("the Space Owner lookup failed: {error}"))
                })?;
            tx.commit().await.map_err(|error| {
                HostingError::Message(format!("the Space Owner lookup failed: {error}"))
            })?;
            Ok::<_, HostingError>(row)
        })
        .await
        .map_err(|_| HostingError::Message("the Space Owner lookup timed out".to_owned()))??;
        let Some(row) = row else {
            return Ok((Owner::Cold { epoch: 0 }, None));
        };
        let owner: Option<uuid::Uuid> = row
            .try_get("owner_pod_id")
            .map_err(|error| HostingError::Message(error.to_string()))?;
        let Some(owner) = owner else {
            let epoch = row
                .try_get::<i64, _>("fencing_token")
                .map_err(|error| HostingError::Message(error.to_string()))?;
            return Ok((
                Owner::Cold {
                    epoch: u64::try_from(epoch).unwrap_or(0),
                },
                None,
            ));
        };
        let pod_pool: Option<String> = row
            .try_get("pod_pool")
            .map_err(|error| HostingError::Message(error.to_string()))?;
        if self
            .placement
            .cluster_node()
            .is_some_and(|node| node.pod_id() == owner)
        {
            let epoch = row
                .try_get::<i64, _>("fencing_token")
                .map_err(|error| HostingError::Message(error.to_string()))?;
            return Ok((
                Owner::Local {
                    epoch: u64::try_from(epoch).unwrap_or(0),
                },
                pod_pool,
            ));
        }
        let address: Option<String> = row
            .try_get("pod_addr")
            .map_err(|error| HostingError::Message(error.to_string()))?;
        let live: Option<bool> = row
            .try_get("live")
            .map_err(|error| HostingError::Message(error.to_string()))?;
        // This Pod's previous generation (fenced, not yet past its membership
        // TTL) still owns the lease under an old `pod_id` but advertises this
        // same address. Naming itself as a remote Owner would bounce a client
        // with a self-`421` and make internal callers POST to themselves.
        if address
            .as_deref()
            .is_some_and(|address| self.placement.pod_addr() == Some(address))
        {
            return Ok((Owner::Unavailable, pod_pool));
        }
        match address.filter(|address| !address.is_empty()) {
            Some(address) if live == Some(true) => Ok((
                Owner::Remote {
                    pod_id: owner,
                    address,
                },
                pod_pool,
            )),
            _ => Ok((Owner::Unavailable, pod_pool)),
        }
    }

    /// Returns the current Owner without activating a cold Space.
    #[cfg(feature = "postgres")]
    pub(crate) async fn owner(&self, space_id: Id) -> Result<Owner, HostingError> {
        Ok(self.owner_lookup(space_id).await?.0)
    }

    /// Returns whether this process may name an Owner Pod in `owner_pool` in
    /// a misdirected `421` header.
    ///
    /// A process that hosts Spaces only ever names an Owner Pod in its own
    /// compute pool, so a Pod in a pool merely listed in
    /// `NEHA_LOCAL_COMPUTE_POOLS` is still never disclosed for a Space this
    /// process must refuse with a bare 421. A stateless `Role::Host` names an
    /// Owner Pod only when its pool is in its local list.
    #[cfg_attr(not(feature = "postgres"), allow(dead_code))]
    fn owner_pool_is_addressable(&self, owner_pool: Option<&str>) -> bool {
        let Some(pool) = owner_pool else {
            return false;
        };
        if self.placement.hosts_spaces() {
            pool == self.compute_pool
        } else {
            self.compute_pool_is_local(pool)
        }
    }

    /// Returns a remote Owner address for the 421 response header.
    ///
    /// Only an Owner Pod this process may address is named; another pool's
    /// Pod address is never handed to a misdirected caller.
    #[cfg(feature = "postgres")]
    pub(super) async fn owner_address(&self, space_id: Id) -> Option<String> {
        let (owner, pod_pool) = self.owner_lookup(space_id).await.ok()?;
        match owner {
            Owner::Remote { address, .. }
                if self.owner_pool_is_addressable(pod_pool.as_deref()) =>
            {
                Some(address)
            }
            _ => None,
        }
    }

    /// Applies one action only to an already-open local runtime.
    ///
    /// The internal control endpoint and the retry task reach this directly,
    /// outside the Hosting router's debug lock-order middleware. Enter the
    /// root here so a control action that stops Runs takes the command plane's
    /// admits and gates with the rank stack seeded.
    async fn apply_control(
        &self,
        request: &ControlRequest,
        epoch: u64,
    ) -> Result<StatusCode, HostingError> {
        neha_space::commands::command_root(self.apply_control_inner(request, epoch)).await
    }

    async fn apply_control_inner(
        &self,
        request: &ControlRequest,
        epoch: u64,
    ) -> Result<StatusCode, HostingError> {
        let space_id = request.space_id();
        match request {
            ControlRequest::Freeze { .. } | ControlRequest::Delete { .. } => {
                let space = self
                    .cp
                    .spaces()
                    .space(space_id)
                    .await?
                    .ok_or_else(|| HostingError::NotFound("no such Space"))?;
                let expected = if matches!(request, ControlRequest::Delete { .. }) {
                    SpaceStatus::Deleted
                } else {
                    SpaceStatus::Disabled
                };
                if space.status != expected && space.deleted_at.is_none() {
                    return Ok(StatusCode::CONFLICT);
                }
                self.stop_space_runtime(space_id).await;
                self.stop_space_workers_at(space_id, true, epoch)
                    .await
                    .map_err(HostingError::Unavailable)?;
                Ok(StatusCode::NO_CONTENT)
            }
            ControlRequest::MemberCleanup {
                account_id,
                generation,
                ..
            } => {
                let runtime = self.local_runtime(space_id).await?;
                self.cleanup_space_member(space_id, *account_id, *generation, &runtime)
                    .await?;
                Ok(StatusCode::NO_CONTENT)
            }
            ControlRequest::MemberProvision {
                account_id,
                display_name,
                invitation_id,
                landing_kind,
                landing_id,
                inviter_subject,
                ..
            } => {
                let runtime = self.local_runtime(space_id).await?;
                self.ensure_cluster_identity(space_id, *account_id, display_name)
                    .await?;
                if let (
                    Some(invitation_id),
                    Some(landing_kind),
                    Some(landing_id),
                    Some(inviter_subject),
                ) = (
                    invitation_id,
                    landing_kind.as_deref(),
                    landing_id,
                    inviter_subject.as_deref(),
                ) {
                    let invitee_subject = self.cp.subject(space_id, *account_id);
                    runtime
                        .server
                        .apply_invitation_landing(
                            *invitation_id,
                            inviter_subject,
                            &invitee_subject,
                            landing_kind,
                            *landing_id,
                        )
                        .await
                        .map_err(|error| {
                            HostingError::Unavailable(format!(
                                "the invitation landing could not be applied: {error}"
                            ))
                        })?;
                }
                Ok(StatusCode::NO_CONTENT)
            }
            ControlRequest::AccountFreeze { account_id, .. } => {
                let account = self
                    .cp
                    .accounts()
                    .account(*account_id)
                    .await?
                    .ok_or_else(|| HostingError::NotFound("no such Account"))?;
                if account.status != "disabled" {
                    return Ok(StatusCode::CONFLICT);
                }
                // A frozen Account keeps no channel credential, whether or not
                // this Pod still has the Space open. A failure propagates so the
                // retry does not mark the Account cleanup complete.
                self.disable_user_channels(space_id, *account_id).await?;
                if !self.placement.is_cluster() && self.spaces.read().await.get(&space_id).is_none()
                {
                    return Ok(StatusCode::NO_CONTENT);
                }
                let runtime = self.local_runtime(space_id).await?;
                runtime
                    .server
                    .freeze_delegated_account(&self.cp.subject(space_id, *account_id))
                    .await
                    .map_err(HostingError::Unavailable)?;
                Ok(StatusCode::NO_CONTENT)
            }
            ControlRequest::SessionRevoke {
                account_id,
                session_id,
                stop_work,
                ..
            } => {
                let runtime = self.spaces.read().await.get(&space_id).cloned();
                if let Some(runtime) = runtime {
                    runtime.server.end_delegated_session(*session_id).await;
                    if *stop_work {
                        runtime
                            .server
                            .stop_delegated_account_work(&self.cp.subject(space_id, *account_id))
                            .await
                            .map_err(HostingError::Unavailable)?;
                    }
                }
                Ok(StatusCode::NO_CONTENT)
            }
            ControlRequest::InvitationRefresh { .. } => {
                let runtime = self.local_runtime(space_id).await?;
                self.refresh_invitations_on_open(space_id, &runtime.server)
                    .await;
                Ok(StatusCode::NO_CONTENT)
            }
            ControlRequest::ComputePolicyChanged { .. } => {
                let runtime = self.spaces.read().await.get(&space_id).cloned();
                if let Some(runtime) = runtime {
                    runtime.notify_compute_policy_changed();
                }
                Ok(StatusCode::NO_CONTENT)
            }
            ControlRequest::SpaceDomainChanged { .. } => {
                self.stop_space_runtime(space_id).await;
                Ok(StatusCode::NO_CONTENT)
            }
        }
    }

    async fn local_runtime(&self, space_id: Id) -> Result<Arc<SpaceRuntime>, HostingError> {
        self.spaces
            .read()
            .await
            .get(&space_id)
            .cloned()
            .ok_or_else(|| {
                HostingError::Unavailable("the Space Owner has no open runtime".to_owned())
            })
    }

    /// Fans an Account freeze out to every active Owner Pod.
    pub(super) async fn notify_account_frozen(&self, account: Id) -> Result<(), HostingError> {
        let mut failure = None;
        for space_id in self.cp.account_space_ids(account).await? {
            if let Err(error) = self
                .deliver_control(ControlRequest::AccountFreeze {
                    space_id,
                    account_id: account,
                })
                .await
            {
                failure.get_or_insert(error);
            }
        }
        failure.map_or(Ok(()), Err)
    }

    /// Wakes open Spaces in `space_ids` after a Hosting billing or credit
    /// change so running Hosted Computers re-check admission immediately.
    pub(super) async fn notify_compute_policy_changed(&self, space_ids: &[Id]) {
        if space_ids.is_empty() {
            return;
        }
        if !self.placement.is_cluster() {
            let spaces = self.spaces.read().await;
            for space_id in space_ids {
                if let Some(runtime) = spaces.get(space_id) {
                    runtime.notify_compute_policy_changed();
                }
            }
            return;
        }
        let remote: Vec<Id> = {
            let spaces = self.spaces.read().await;
            let mut remote = Vec::new();
            for &space_id in space_ids {
                if let Some(runtime) = spaces.get(&space_id) {
                    runtime.notify_compute_policy_changed();
                } else {
                    remote.push(space_id);
                }
            }
            remote
        };
        for space_id in remote {
            if let Err(error) = self
                .deliver_control(ControlRequest::ComputePolicyChanged { space_id })
                .await
            {
                tracing::warn!(
                    target: "neha::hosting",
                    event = "hosting.control.compute_policy_notify_failed",
                    space = %space_id,
                    error = %error,
                    "a cross-Pod compute policy notification failed; queued for retry"
                );
            }
        }
    }

    async fn enqueue_control(&self, request: ControlRequest, target: Option<Owner>) {
        let mut queue = self.control_retries.lock().await;
        let now = neha_net::auth_state::unix_micros_now();
        push_control(
            &mut queue,
            PendingControl {
                request,
                target,
                attempts: 0,
                expires_at: now + CONTROL_RETRY_TTL_SECONDS * 1_000_000,
            },
            now,
        );
    }

    /// Retries this Pod's durable-first notifications within one round budget.
    ///
    /// The queue is Pod-local memory, so no cluster-wide advisory lock is held
    /// across the HTTP retries; every item keeps its own timeout under the
    /// round deadline and any unfinished item stays queued for the next round.
    #[cfg(feature = "postgres")]
    pub(super) async fn retry_control_round(&self) -> Result<(), HostingError> {
        if self.control_retries.lock().await.is_empty() {
            return Ok(());
        }
        if self.cp.cluster_pool.is_none() {
            return Ok(());
        }
        let deadline = tokio::time::Instant::now() + self.control_retry_round_budget;
        // Take the queue so items enqueued while a delivery awaits are not
        // overwritten; every item that did not finish is put back below.
        let pending = std::mem::take(&mut *self.control_retries.lock().await);
        // Items the budget skipped were never tried, so they return ahead of
        // items that failed or timed out this round: a failing head item is
        // requeued behind them instead of starving the rest of the queue.
        let mut skipped = VecDeque::new();
        let mut failed = VecDeque::new();
        for mut pending in pending {
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                skipped.push_back(pending);
                continue;
            }
            let request = pending.request.clone();
            let target = pending.target.clone();
            let result = match tokio::time::timeout(remaining, async {
                if request.fenced_epoch().is_some() {
                    match target {
                        Some(Owner::Remote { pod_id, address }) => {
                            self.deliver_control_to(
                                request,
                                Owner::Remote { pod_id, address },
                                false,
                            )
                            .await
                        }
                        Some(Owner::Local { .. })
                        | Some(Owner::Cold { .. })
                        | Some(Owner::Unavailable)
                        | None => match self.owner(request.space_id()).await {
                            Ok(owner) => self.deliver_control_to(request, owner, false).await,
                            Err(error) => Err(error),
                        },
                    }
                } else {
                    // Account and Session controls always rediscover the
                    // current Owner; a captured address is only a
                    // first-attempt hint.
                    self.deliver_control_inner(request, false).await
                }
            })
            .await
            {
                Ok(result) => result,
                Err(_) => Err(HostingError::Message(
                    "the control retry item timed out".to_owned(),
                )),
            };
            match result {
                Ok(ControlDelivery::Completed) => {}
                Ok(ControlDelivery::Cold) => {
                    if pending.request.retry_when_cold() {
                        pending.attempts = pending.attempts.saturating_add(1);
                        if self.retry_remains_pending(&pending, deadline).await {
                            failed.push_back(pending);
                        }
                    }
                }
                Err(error) => {
                    tracing::warn!(
                        target: "neha::hosting",
                        event = "hosting.control.retry_failed",
                        space = %pending.request.space_id(),
                        error = %error,
                        "a cross-Pod control action remains pending"
                    );
                    pending.attempts = pending.attempts.saturating_add(1);
                    if pending.request.fenced_epoch().is_some()
                        && matches!(pending.target, Some(Owner::Remote { .. }))
                    {
                        pending.target = None;
                    }
                    if self.retry_remains_pending(&pending, deadline).await {
                        failed.push_back(pending);
                    }
                }
            }
        }
        let mut queue = self.control_retries.lock().await;
        let now = neha_net::auth_state::unix_micros_now();
        for pending in skipped.into_iter().chain(failed) {
            push_control(&mut queue, pending, now);
        }
        Ok(())
    }

    #[cfg_attr(not(feature = "postgres"), allow(dead_code))]
    async fn retry_remains_pending(
        &self,
        pending: &PendingControl,
        deadline: tokio::time::Instant,
    ) -> bool {
        if pending.attempts < CONTROL_RETRY_MAX_ATTEMPTS
            && pending.expires_at > neha_net::auth_state::unix_micros_now()
        {
            return true;
        }
        let (space_id, epoch) = match &pending.request {
            ControlRequest::Freeze { space_id, epoch }
            | ControlRequest::Delete { space_id, epoch } => (*space_id, *epoch),
            _ => return false,
        };
        #[cfg(not(feature = "postgres"))]
        {
            let _ = (space_id, epoch, deadline);
            false
        }
        #[cfg(feature = "postgres")]
        {
            let Some(pool) = &self.cp.cluster_pool else {
                return false;
            };
            let remaining = deadline.saturating_duration_since(tokio::time::Instant::now());
            if remaining.is_zero() {
                return true;
            }
            match tokio::time::timeout(
                remaining,
                neha_record_sql::postgres::cluster::pending_worker_cleanup(pool, space_id),
            )
            .await
            {
                Ok(Ok(Some((current, _)))) => current == epoch,
                Ok(Ok(None)) => false,
                Ok(Err(_)) | Err(_) => true,
            }
        }
    }

    /// Handles one signed Owner-Pod control route.
    pub(super) async fn handle_control_request(&self, request: Request<Body>) -> Response {
        if request.method() != axum::http::Method::POST {
            return StatusCode::NOT_FOUND.into_response();
        }
        let path = request.uri().path().to_owned();
        let Some(rest) = path.strip_prefix("/internal/spaces/") else {
            return StatusCode::NOT_FOUND.into_response();
        };
        let Some((space, action)) = rest.split_once('/') else {
            return StatusCode::NOT_FOUND.into_response();
        };
        let Ok(space_id) = space.parse::<Id>() else {
            return StatusCode::BAD_REQUEST.into_response();
        };
        let bytes = match to_bytes(request.into_body(), 64 * 1024).await {
            Ok(bytes) => bytes,
            Err(_) => return StatusCode::BAD_REQUEST.into_response(),
        };
        let control = match action {
            "stop-workers" => {
                let Ok(body) = serde_json::from_slice::<StopWorkersBody>(&bytes) else {
                    return StatusCode::BAD_REQUEST.into_response();
                };
                if !body.keep_data {
                    return StatusCode::BAD_REQUEST.into_response();
                }
                return match self.stop_space_workers_at(space_id, true, body.epoch).await {
                    Ok(()) => StatusCode::NO_CONTENT.into_response(),
                    Err(error) => {
                        tracing::warn!(
                            target: "neha::hosting",
                            event = "hosting.control.failed",
                            space = %space_id,
                            error = %error,
                            "Worker cleanup failed without activating the Space"
                        );
                        StatusCode::SERVICE_UNAVAILABLE.into_response()
                    }
                };
            }
            "freeze" | "delete" => {
                let Ok(body) = serde_json::from_slice::<FencedBody>(&bytes) else {
                    return StatusCode::BAD_REQUEST.into_response();
                };
                if action == "freeze" {
                    ControlRequest::Freeze {
                        space_id,
                        epoch: body.epoch,
                    }
                } else {
                    ControlRequest::Delete {
                        space_id,
                        epoch: body.epoch,
                    }
                }
            }
            "member-cleanup" => {
                let Ok(body) = serde_json::from_slice::<MemberCleanupBody>(&bytes) else {
                    return StatusCode::BAD_REQUEST.into_response();
                };
                ControlRequest::MemberCleanup {
                    space_id,
                    account_id: body.account_id,
                    generation: body.generation,
                }
            }
            "member-provision" => {
                let Ok(body) = serde_json::from_slice::<MemberProvisionBody>(&bytes) else {
                    return StatusCode::BAD_REQUEST.into_response();
                };
                ControlRequest::MemberProvision {
                    space_id,
                    account_id: body.account_id,
                    display_name: body.display_name,
                    invitation_id: body.invitation_id,
                    landing_kind: body.landing_kind,
                    landing_id: body.landing_id,
                    inviter_subject: body.inviter_subject,
                }
            }
            "account-freeze" => {
                let Ok(body) = serde_json::from_slice::<AccountFreezeBody>(&bytes) else {
                    return StatusCode::BAD_REQUEST.into_response();
                };
                ControlRequest::AccountFreeze {
                    space_id,
                    account_id: body.account_id,
                }
            }
            "session-revoke" => {
                let Ok(body) = serde_json::from_slice::<SessionRevokeBody>(&bytes) else {
                    return StatusCode::BAD_REQUEST.into_response();
                };
                ControlRequest::SessionRevoke {
                    space_id,
                    account_id: body.account_id,
                    session_id: body.session_id,
                    stop_work: body.stop_work,
                }
            }
            "invitation-refresh" => ControlRequest::InvitationRefresh { space_id },
            "compute-policy-changed" => ControlRequest::ComputePolicyChanged { space_id },
            "space-domain-changed" => ControlRequest::SpaceDomainChanged { space_id },
            _ => return StatusCode::NOT_FOUND.into_response(),
        };
        #[cfg(any(test, feature = "test-support"))]
        if matches!(control, ControlRequest::MemberProvision { .. }) {
            pause_member_provision(space_id).await;
        }
        match self.internal_control(control).await {
            Ok(response) => response,
            Err(error) => {
                if matches!(error, HostingError::SpaceNameTaken) {
                    return StatusCode::CONFLICT.into_response();
                }
                tracing::warn!(
                    target: "neha::hosting",
                    event = "hosting.control.failed",
                    error = %error,
                    "an Owner-Pod control action failed"
                );
                StatusCode::SERVICE_UNAVAILABLE.into_response()
            }
        }
    }

    async fn internal_control(&self, control: ControlRequest) -> Result<Response, HostingError> {
        if !self.placement.is_cluster() {
            return Ok(self.apply_control(&control, 0).await?.into_response());
        }
        #[cfg(not(feature = "postgres"))]
        return Ok(StatusCode::SERVICE_UNAVAILABLE.into_response());
        #[cfg(feature = "postgres")]
        let space_id = control.space_id();
        #[cfg(feature = "postgres")]
        let (owner, pod_pool) = self.owner_lookup(space_id).await?;
        #[cfg(feature = "postgres")]
        match owner {
            Owner::Cold { epoch } => {
                // A cold Owner has no live runtime to revoke, but its rows
                // still hold credentials. Do that here for the actions that
                // end a connection, then let the fenced actions apply their
                // durable status check below.
                self.revoke_control_channels(&control).await?;
                if control.fenced_epoch().is_some() {
                    Ok(self.apply_control(&control, epoch).await?.into_response())
                } else if matches!(control, ControlRequest::MemberProvision { .. }) {
                    Ok(StatusCode::SERVICE_UNAVAILABLE.into_response())
                } else {
                    Ok(StatusCode::NO_CONTENT.into_response())
                }
            }
            Owner::Remote { address, .. } => {
                if self.owner_pool_is_addressable(pod_pool.as_deref()) {
                    Ok((
                        StatusCode::MISDIRECTED_REQUEST,
                        [(
                            neha::cluster::OWNER_ADDR_HEADER,
                            HeaderValue::from_str(&address).unwrap_or(HeaderValue::from_static("")),
                        )],
                    )
                        .into_response())
                } else {
                    Ok(StatusCode::MISDIRECTED_REQUEST.into_response())
                }
            }
            Owner::Unavailable => Ok(StatusCode::SERVICE_UNAVAILABLE.into_response()),
            Owner::Local { epoch } => {
                Ok(self.apply_control(&control, epoch).await?.into_response())
            }
        }
    }
}

/// Inserts one control retry under [`MAX_CONTROL_RETRIES`].
///
/// A duplicate request and target is a no-op. A full queue first drops expired
/// non-fenced entries, then evicts the lowest-priority advisory entry when the
/// incoming request is at least as important; a queue full of protected
/// actions drops the incoming retry. Every eviction and drop warns so an
/// operator can see the bound being reached.
#[cfg_attr(not(feature = "postgres"), allow(dead_code))]
fn push_control(queue: &mut VecDeque<PendingControl>, pending: PendingControl, now: i64) {
    if queue
        .iter()
        .any(|queued| queued.request == pending.request && queued.target == pending.target)
    {
        return;
    }
    if queue.len() >= MAX_CONTROL_RETRIES {
        let before = queue.len();
        queue.retain(|queued| queued.request.fenced_epoch().is_some() || queued.expires_at > now);
        if queue.len() != before {
            tracing::warn!(
                target: "neha::hosting",
                event = "hosting.control.retry_expired_dropped",
                dropped = before - queue.len(),
                "expired control retries were dropped at the queue capacity"
            );
        }
        while queue.len() >= MAX_CONTROL_RETRIES {
            let lowest = queue
                .iter()
                .enumerate()
                .filter_map(|(index, queued)| {
                    queued
                        .request
                        .advisory_priority()
                        .map(|priority| (priority, index))
                })
                .min_by_key(|(priority, index)| (*priority, *index));
            let Some((priority, index)) = lowest else {
                tracing::warn!(
                    target: "neha::hosting",
                    event = "hosting.control.retry_dropped",
                    action = pending.request.action(),
                    space = %pending.request.space_id(),
                    "the control retry queue is full of protected actions; the new retry was dropped"
                );
                return;
            };
            if pending
                .request
                .advisory_priority()
                .is_some_and(|incoming| incoming < priority)
            {
                tracing::warn!(
                    target: "neha::hosting",
                    event = "hosting.control.retry_dropped",
                    action = pending.request.action(),
                    space = %pending.request.space_id(),
                    "the incoming advisory control retry outranks no queued advisory entry and was dropped"
                );
                return;
            }
            let evicted = queue.remove(index).expect("the advisory index exists");
            tracing::warn!(
                target: "neha::hosting",
                event = "hosting.control.retry_evicted",
                action = evicted.request.action(),
                space = %evicted.request.space_id(),
                "an advisory control retry was evicted at the queue capacity"
            );
        }
    }
    queue.push_back(pending);
}

#[cfg(test)]
mod queue_tests {
    use super::*;

    fn entry(request: ControlRequest, expires_at: i64) -> PendingControl {
        PendingControl {
            request,
            target: None,
            attempts: 0,
            expires_at,
        }
    }

    fn protected_queue(space: Id, now: i64, count: usize) -> VecDeque<PendingControl> {
        (0..count)
            .map(|index| {
                entry(
                    ControlRequest::Freeze {
                        space_id: space,
                        epoch: index as u64,
                    },
                    now + 1,
                )
            })
            .collect()
    }

    #[test]
    fn expired_non_fenced_entries_go_before_advisory_eviction() {
        let now = 10_000;
        let space = Id::new();
        let mut queue = protected_queue(space, now, MAX_CONTROL_RETRIES - 2);
        let expired_advisory = ControlRequest::InvitationRefresh { space_id: space };
        queue.push_back(entry(expired_advisory.clone(), now - 1));
        let expired_fenced = ControlRequest::Delete {
            space_id: space,
            epoch: 9,
        };
        queue.push_back(entry(expired_fenced.clone(), now - 1));
        assert_eq!(queue.len(), MAX_CONTROL_RETRIES);

        let incoming = ControlRequest::AccountFreeze {
            space_id: space,
            account_id: Id::new(),
        };
        push_control(&mut queue, entry(incoming.clone(), now + 1), now);
        assert_eq!(queue.len(), MAX_CONTROL_RETRIES);
        assert!(queue.iter().any(|pending| pending.request == incoming));
        assert!(
            !queue
                .iter()
                .any(|pending| pending.request == expired_advisory),
            "an expired advisory entry makes room before a live one is evicted"
        );
        assert!(
            queue
                .iter()
                .any(|pending| pending.request == expired_fenced),
            "a fenced durable deletion stays for the durable cleanup path"
        );
    }

    #[test]
    fn advisory_entries_are_evicted_by_priority_and_lower_ones_are_dropped() {
        let now = 10_000;
        let space = Id::new();
        let mut queue = protected_queue(space, now, MAX_CONTROL_RETRIES - 3);
        let invitation = ControlRequest::InvitationRefresh { space_id: space };
        let compute = ControlRequest::ComputePolicyChanged { space_id: space };
        let session = ControlRequest::SessionRevoke {
            space_id: space,
            account_id: Id::new(),
            session_id: Id::new(),
            stop_work: false,
        };
        queue.push_back(entry(invitation.clone(), now + 1));
        queue.push_back(entry(compute.clone(), now + 1));
        queue.push_back(entry(session.clone(), now + 1));
        assert_eq!(queue.len(), MAX_CONTROL_RETRIES);

        let cleanup = ControlRequest::MemberCleanup {
            space_id: space,
            account_id: Id::new(),
            generation: 1,
        };
        push_control(&mut queue, entry(cleanup.clone(), now + 1), now);
        assert_eq!(queue.len(), MAX_CONTROL_RETRIES);
        assert!(!queue.iter().any(|pending| pending.request == invitation));
        assert!(queue.iter().any(|pending| pending.request == compute));
        assert!(queue.iter().any(|pending| pending.request == session));
        assert!(queue.iter().any(|pending| pending.request == cleanup));

        let provision = ControlRequest::MemberProvision {
            space_id: space,
            account_id: Id::new(),
            display_name: "X".to_owned(),
            invitation_id: None,
            landing_kind: None,
            landing_id: None,
            inviter_subject: None,
        };
        push_control(&mut queue, entry(provision.clone(), now + 1), now);
        assert_eq!(queue.len(), MAX_CONTROL_RETRIES);
        assert!(!queue.iter().any(|pending| pending.request == compute));
        assert!(queue.iter().any(|pending| pending.request == session));
        assert!(queue.iter().any(|pending| pending.request == provision));

        // The incoming advisory ranks below the queued Session revocation, so
        // it is dropped instead of displacing the more important entry.
        push_control(&mut queue, entry(invitation.clone(), now + 1), now);
        assert!(!queue.iter().any(|pending| pending.request == invitation));
        assert!(queue.iter().any(|pending| pending.request == session));

        let freeze = ControlRequest::AccountFreeze {
            space_id: space,
            account_id: Id::new(),
        };
        push_control(&mut queue, entry(freeze.clone(), now + 1), now);
        assert_eq!(queue.len(), MAX_CONTROL_RETRIES);
        assert!(!queue.iter().any(|pending| pending.request == session));
        assert!(queue.iter().any(|pending| pending.request == freeze));
    }

    #[test]
    fn a_queue_full_of_protected_entries_drops_the_incoming_retry() {
        let now = 10_000;
        let space = Id::new();
        let mut queue = protected_queue(space, now, MAX_CONTROL_RETRIES);

        let advisory = ControlRequest::InvitationRefresh { space_id: space };
        push_control(&mut queue, entry(advisory.clone(), now + 1), now);
        assert_eq!(queue.len(), MAX_CONTROL_RETRIES);
        assert!(!queue.iter().any(|pending| pending.request == advisory));

        let protected = ControlRequest::AccountFreeze {
            space_id: space,
            account_id: Id::new(),
        };
        push_control(&mut queue, entry(protected.clone(), now + 1), now);
        assert_eq!(queue.len(), MAX_CONTROL_RETRIES);
        assert!(!queue.iter().any(|pending| pending.request == protected));
    }
}

#[derive(Deserialize)]
struct MemberCleanupBody {
    account_id: Id,
    generation: i64,
}

#[derive(Deserialize)]
struct MemberProvisionBody {
    account_id: Id,
    display_name: String,
    #[serde(default)]
    invitation_id: Option<Id>,
    #[serde(default)]
    landing_kind: Option<String>,
    #[serde(default)]
    landing_id: Option<Id>,
    #[serde(default)]
    inviter_subject: Option<String>,
}

#[derive(Deserialize)]
struct AccountFreezeBody {
    account_id: Id,
}

#[derive(Deserialize)]
struct SessionRevokeBody {
    account_id: Id,
    session_id: Id,
    stop_work: bool,
}

#[derive(Deserialize)]
struct FencedBody {
    epoch: u64,
}

#[derive(Deserialize)]
struct StopWorkersBody {
    epoch: u64,
    keep_data: bool,
}

#[cfg(all(test, feature = "postgres", feature = "test-support"))]
mod tests;
