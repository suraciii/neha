//! A PVC-owned pause Pod keeps the node occupied between stop and wake.
//! All decisions run under the Space lock. Deletes use the observed Pod UID
//! and resource version, never a fresh occupant of the same name.

use std::time::Duration;

use k8s_openapi::api::core::v1::{PersistentVolumeClaim, Pod};
use kube::Resource;
use kube::api::{ListParams, PostParams};

use crate::error::Error;

use super::Supervisor;
use super::api::{backend_error, ensure_same_uid, is_conflict};
use super::naming::{hold_identity, hold_pod_name, hold_selector, pod_name, pvc_name};
use super::observed::{
    ensure_epoch_not_regressed, hold_epoch, hold_pvc_uid, pod_is_terminal, pod_is_unschedulable,
    pvc_epoch, validate_pvc_owner, worker_releases_hold,
};

pub(super) const HOLD_WAIT_BUDGET: Duration = Duration::from_secs(3);

pub(super) struct PendingHold {
    computer: String,
    name: String,
    node: String,
    hold: Pod,
}

impl Supervisor {
    /// Leave room in the stop request for the Worker deletion even when the
    /// node is full or already cordoned.
    pub(super) async fn ensure_hold_before_stop(
        &self,
        computer: &str,
        space_id: Option<&str>,
        epoch: u64,
        pvc: &PersistentVolumeClaim,
        node: &str,
    ) -> Result<(), Error> {
        if let Some(pending) = self
            .ensure_hold_created(computer, space_id, epoch, pvc, node)
            .await?
        {
            let deadline = tokio::time::Instant::now() + HOLD_WAIT_BUDGET;
            self.wait_for_holds_scheduled(vec![pending], deadline)
                .await?;
        }
        Ok(())
    }

    /// Create or validate a Worker's Hold Pod, returning `Some` when it still
    /// needs scheduling wait and `None` when it is already scheduled on `node`.
    pub(super) async fn ensure_hold_created(
        &self,
        computer: &str,
        space_id: Option<&str>,
        epoch: u64,
        pvc: &PersistentVolumeClaim,
        node: &str,
    ) -> Result<Option<PendingHold>, Error> {
        let uid = pvc
            .metadata
            .uid
            .as_deref()
            .ok_or_else(|| Error::Internal("the Worker PVC has no uid".into()))?;
        let desired = self.hold_pod(computer, space_id, node, epoch, uid);
        let name = hold_pod_name(computer);
        let existing = self.pods.get_opt(&name).await.map_err(backend_error)?;
        self.verify_worker_epoch(computer, space_id, epoch, pvc)
            .await?;
        let hold = if let Some(hold) = existing {
            validate_hold(&hold, computer, space_id, epoch)?;
            let affinity = |pod: &Pod| pod.spec.as_ref().and_then(|spec| spec.affinity.clone());
            if hold_pvc_uid(&hold) != Some(uid)
                || affinity(&hold) != affinity(&desired)
                || pod_is_terminal(&hold)
            {
                self.delete_listed_object(&self.pods, &hold).await?;
                return Err(Error::Conflict(
                    "a stale Hold Pod is being removed; retry the stop".into(),
                ));
            }
            hold
        } else {
            self.assert_live()?;
            self.pods
                .create(&PostParams::default(), &desired)
                .await
                .map_err(|error| {
                    if is_conflict(&error) {
                        Error::Conflict("the Hold Pod changed during creation".into())
                    } else {
                        backend_error(error)
                    }
                })?
        };
        if hold.metadata.deletion_timestamp.is_none()
            && hold
                .spec
                .as_ref()
                .and_then(|spec| spec.node_name.as_deref())
                == Some(node)
        {
            return Ok(None);
        }
        Ok(Some(PendingHold {
            computer: computer.to_owned(),
            name,
            node: node.to_owned(),
            hold,
        }))
    }

    /// Poll pending Hold Pods together under one shared deadline so stopping
    /// multiple Workers in a Space never multiplies wait time against the
    /// request budget.
    pub(super) async fn wait_for_holds_scheduled(
        &self,
        mut pending: Vec<PendingHold>,
        deadline: tokio::time::Instant,
    ) -> Result<(), Error> {
        if pending.is_empty() {
            return Ok(());
        }
        let mut unscheduled = Vec::new();
        let wait = tokio::time::timeout_at(deadline, async {
            while !pending.is_empty() {
                let mut idx = 0;
                while idx < pending.len() {
                    self.assert_live()?;
                    let Some(current) = self
                        .pods
                        .get_opt(&pending[idx].name)
                        .await
                        .map_err(backend_error)?
                    else {
                        unscheduled.push(pending.swap_remove(idx));
                        continue;
                    };
                    ensure_same_uid(&current, &pending[idx].hold)?;
                    if current.metadata.deletion_timestamp.is_some()
                        || pod_is_unschedulable(&current)
                    {
                        unscheduled.push(pending.swap_remove(idx));
                        continue;
                    }
                    if let Some(bound) = current.spec.and_then(|spec| spec.node_name) {
                        let item = pending.swap_remove(idx);
                        if bound != item.node {
                            unscheduled.push(item);
                        }
                        continue;
                    }
                    idx += 1;
                }
                if !pending.is_empty() {
                    tokio::time::sleep(Duration::from_millis(100)).await;
                }
            }
            Ok::<_, Error>(())
        })
        .await;
        if let Ok(result) = wait {
            result?;
        }
        for item in unscheduled.into_iter().chain(pending) {
            tracing::warn!(
                computer = item.computer,
                node = item.node,
                "Hold Pod not scheduled; stopping the Worker without a hold"
            );
        }
        Ok(())
    }

    /// The Worker has bound or the PVC deletion was accepted. Failure to
    /// release a hold must not make that operation look uncommitted.
    pub(super) async fn release_hold(
        &self,
        computer: &str,
        space_id: Option<&str>,
        epoch: u64,
        pvc: &PersistentVolumeClaim,
    ) -> Result<(), Error> {
        let release = async {
            let Some(hold) = self
                .pods
                .get_opt(&hold_pod_name(computer))
                .await
                .map_err(backend_error)?
            else {
                return Ok(());
            };
            validate_hold(&hold, computer, space_id, epoch)?;
            if hold_pvc_uid(&hold) != pvc.metadata.uid.as_deref() {
                return Ok(());
            }
            if let Some(space) = space_id {
                self.check_space_epoch_if_present(space, epoch).await?;
            }
            self.delete_listed_object(&self.pods, &hold).await
        };
        match release.await {
            Err(Error::NotLeader) => return Err(Error::NotLeader),
            Err(error) => {
                tracing::warn!(%error, computer, "will retry Hold Pod cleanup during reconciliation")
            }
            Ok(()) => (),
        }
        Ok(())
    }

    /// Reconciliation covers late scheduling and cleanup after the operator
    /// has disabled new holds. PVC garbage collection provides a second path.
    pub(super) async fn reconcile_hold_pods(&self) -> Result<(), Error> {
        let holds = self
            .pods
            .list(&ListParams::default().labels(&hold_selector()))
            .await
            .map_err(backend_error)?;
        for hold in holds {
            self.assert_live()?;
            let Ok((computer, space)) = hold_identity(hold.meta()) else {
                continue;
            };
            let space = space.as_deref();
            let _guard = self.lock_space(space).await;
            if let Err(error) = self.reconcile_hold(&hold, &computer, space).await {
                if matches!(error, Error::NotLeader) {
                    return Err(error);
                }
                tracing::warn!(%error, computer, "cannot reconcile a Hold Pod");
            }
        }
        Ok(())
    }

    async fn reconcile_hold(
        &self,
        hold: &Pod,
        computer: &str,
        space: Option<&str>,
    ) -> Result<(), Error> {
        if let Some(pvc) = self
            .pvcs
            .get_opt(&pvc_name(computer))
            .await
            .map_err(backend_error)?
        {
            validate_pvc_owner(&pvc, computer, space)?;
            let purged = match space {
                Some(space) => self.space_is_purged(space).await?,
                None => false,
            };
            if !purged && hold_pvc_uid(hold) == pvc.metadata.uid.as_deref() {
                ensure_epoch_not_regressed(hold_epoch(hold)?, pvc_epoch(&pvc)?)?;
                let worker = self
                    .pods
                    .get_opt(&pod_name(computer))
                    .await
                    .map_err(backend_error)?;
                if !worker.is_some_and(|pod| worker_releases_hold(&pod, computer, space)) {
                    return Ok(());
                }
            }
        }
        self.delete_listed_object(&self.pods, hold).await
    }
}

fn validate_hold(
    hold: &Pod,
    computer: &str,
    space_id: Option<&str>,
    epoch: u64,
) -> Result<(), Error> {
    let (owner, space) = hold_identity(hold.meta())?;
    if owner != computer || space.as_deref() != space_id {
        return Err(Error::Conflict("Hold Pod ownership changed".into()));
    }
    ensure_epoch_not_regressed(hold_epoch(hold)?, epoch)
}
