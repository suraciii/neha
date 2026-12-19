//! Durable epoch fencing, purge tombstones, and Worker resource preconditions.
//!
//! Mutations compare the requested epoch with the per-Worker PVC and per-Space
//! ConfigMap before writing, refuse to rebuild a purged Space, and ensure the
//! PVC and token Secret exist before a Worker Pod is started.

use std::collections::BTreeMap;

use k8s_openapi::api::core::v1::PersistentVolumeClaim;
use k8s_openapi::apimachinery::pkg::apis::meta::v1::ObjectMeta;
use kube::Resource;
use kube::api::{Patch, PatchParams, PostParams};
use serde_json::{Value, json};

use crate::error::Error;

use super::api::{
    backend_error, ensure_same_uid, epoch_did_not_converge, is_conflict, is_not_found,
    resource_version,
};
use super::naming::{config_map_name, pvc_name, secret_name};
use super::observed::{
    config_map_epoch, ensure_epoch_not_regressed, pvc_epoch, pvc_space, validate_pvc_owner,
    validate_secret_owner, validate_space_config_map, validate_worker_metadata, worker_computer,
};
use super::{
    EPOCH_ANNOTATION, EPOCH_ATTEMPTS, IMAGE_ANNOTATION, PUBLIC_HOST_ANNOTATION,
    PURGE_PENDING_LABEL, PURGED_AT_DATA_KEY, PURGED_CLEANED_DATA_KEY, PURGED_DATA_KEY, Supervisor,
};

impl Supervisor {
    pub(super) async fn ensure_worker_pvc(
        &self,
        computer: &str,
        space_id: Option<&str>,
        image: &str,
        public_host: Option<&str>,
        epoch: u64,
    ) -> Result<PersistentVolumeClaim, Error> {
        for _ in 0..EPOCH_ATTEMPTS {
            let current = self
                .pvcs
                .get_opt(&pvc_name(computer))
                .await
                .map_err(backend_error)?;
            if let Some(pvc) = &current {
                validate_pvc_owner(pvc, computer, space_id)?;
                ensure_epoch_not_regressed(pvc_epoch(pvc)?, epoch)?;
            }
            if let Some(space_id) = space_id {
                self.ensure_space_epoch(space_id, epoch).await?;
            }
            if let Some(pvc) = current {
                let resource_version = resource_version(pvc.meta())?;
                let mut annotations = json!({
                    EPOCH_ANNOTATION: epoch.to_string(),
                    IMAGE_ANNOTATION: image,
                });
                if let Some(public_host) = public_host {
                    annotations[PUBLIC_HOST_ANNOTATION] = json!(public_host);
                } else {
                    annotations[PUBLIC_HOST_ANNOTATION] = Value::Null;
                }
                let patch = json!({
                    "apiVersion": "v1",
                    "kind": "PersistentVolumeClaim",
                    "metadata": {
                        "name": pvc_name(computer),
                        "namespace": self.config.namespace(),
                        "resourceVersion": resource_version,
                        "annotations": annotations,
                    }
                });
                self.assert_live()?;
                match self
                    .pvcs
                    .patch(
                        &pvc_name(computer),
                        &PatchParams::default(),
                        &Patch::Merge(&patch),
                    )
                    .await
                {
                    Ok(pvc) => return Ok(pvc),
                    Err(error) if is_conflict(&error) => continue,
                    Err(error) => return Err(backend_error(error)),
                }
            } else {
                let desired = self.pvc_object(computer, space_id, image, public_host, epoch);
                self.assert_live()?;
                match self.pvcs.create(&PostParams::default(), &desired).await {
                    Ok(pvc) => return Ok(pvc),
                    Err(error) if is_conflict(&error) => continue,
                    Err(error) => return Err(backend_error(error)),
                }
            }
        }
        Err(epoch_did_not_converge())
    }

    pub(super) async fn prepare_worker(
        &self,
        computer: &str,
        space_id: Option<&str>,
        epoch: u64,
    ) -> Result<PersistentVolumeClaim, Error> {
        let original = self.pvcs.get(&pvc_name(computer)).await.map_err(|error| {
            if is_not_found(&error) {
                Error::NotFound("the Worker does not exist".to_owned())
            } else {
                backend_error(error)
            }
        })?;
        validate_pvc_owner(&original, computer, space_id)?;
        ensure_epoch_not_regressed(pvc_epoch(&original)?, epoch)?;
        let actual_space = pvc_space(&original);
        if let Some(space_id) = &actual_space {
            self.ensure_space_epoch(space_id, epoch).await?;
        }
        let pvc = self.ensure_pvc_epoch(computer, epoch, &original).await?;
        if let Some(space_id) = &actual_space {
            self.ensure_space_epoch(space_id, epoch).await?;
        }
        Ok(pvc)
    }

    pub(super) async fn verify_worker_epoch(
        &self,
        computer: &str,
        space_id: Option<&str>,
        epoch: u64,
        expected_pvc: &PersistentVolumeClaim,
    ) -> Result<(), Error> {
        let current = self.pvcs.get(&pvc_name(computer)).await.map_err(|error| {
            if is_not_found(&error) {
                Error::Conflict("the Worker PVC disappeared".to_owned())
            } else {
                backend_error(error)
            }
        })?;
        validate_pvc_owner(&current, computer, space_id)?;
        ensure_same_uid(&current, expected_pvc)?;
        ensure_epoch_not_regressed(pvc_epoch(&current)?, epoch)?;
        if let Some(space_id) = space_id {
            self.ensure_space_epoch(space_id, epoch).await?;
        }
        Ok(())
    }

    pub(super) async fn validate_worker_delete(
        &self,
        metadata: &ObjectMeta,
        computer: &str,
        space_id: Option<&str>,
        epoch: u64,
        pvc: Option<&PersistentVolumeClaim>,
    ) -> Result<(), Error> {
        validate_worker_metadata(metadata, computer, space_id)?;
        if let Some(pvc) = pvc {
            self.verify_worker_epoch(computer, space_id, epoch, pvc)
                .await?;
        } else if let Some(space_id) = space_id {
            self.ensure_space_epoch(space_id, epoch).await?;
        }
        Ok(())
    }

    pub(super) async fn validate_space_delete(
        &self,
        metadata: &ObjectMeta,
        space_id: &str,
        epoch: u64,
    ) -> Result<(), Error> {
        let computer = worker_computer(metadata)?;
        validate_worker_metadata(metadata, &computer, Some(space_id))?;
        self.ensure_space_epoch(space_id, epoch).await?;
        Ok(())
    }

    pub(super) async fn ensure_space_not_purged(&self, space_id: &str) -> Result<(), Error> {
        if self.space_is_purged(space_id).await? {
            return Err(Error::Conflict("the Space was purged".to_owned()));
        }
        Ok(())
    }

    /// Rejects a stale epoch only when the Space's epoch ConfigMap exists.
    ///
    /// A Space that never provisioned a Worker has no epoch ConfigMap, and the
    /// lifecycle checks every stop and reset against it. This must stay
    /// read-only: creating the ConfigMap here would leave a zombie tombstone
    /// behind every passivation that later blocks reusing the Space id.
    pub(super) async fn check_space_epoch_if_present(
        &self,
        space_id: &str,
        epoch: u64,
    ) -> Result<(), Error> {
        let Some(config_map) = self
            .config_maps
            .get_opt(&config_map_name(space_id))
            .await
            .map_err(backend_error)?
        else {
            return Ok(());
        };
        validate_space_config_map(&config_map, space_id)?;
        ensure_epoch_not_regressed(config_map_epoch(&config_map)?, epoch)
    }

    pub(super) async fn space_is_purged(&self, space_id: &str) -> Result<bool, Error> {
        let Some(config_map) = self
            .config_maps
            .get_opt(&config_map_name(space_id))
            .await
            .map_err(backend_error)?
        else {
            return Ok(false);
        };
        validate_space_config_map(&config_map, space_id)?;
        Ok(config_map
            .data
            .as_ref()
            .and_then(|data| data.get(PURGED_DATA_KEY))
            .is_some_and(|purged| purged == "true"))
    }

    pub(super) async fn reject_purged_worker(
        &self,
        computer: &str,
        space_id: Option<&str>,
    ) -> Result<(), Error> {
        if let Some(pvc) = self
            .pvcs
            .get_opt(&pvc_name(computer))
            .await
            .map_err(backend_error)?
        {
            validate_pvc_owner(&pvc, computer, space_id)?;
            if let Some(space_id) = pvc_space(&pvc) {
                self.ensure_space_not_purged(&space_id).await?;
            }
        } else if let Some(space_id) = space_id {
            self.ensure_space_not_purged(space_id).await?;
        }
        Ok(())
    }

    pub(super) async fn mark_space_purged(&self, space_id: &str, epoch: u64) -> Result<(), Error> {
        let purged_at = (self.unix_clock)();
        for _ in 0..EPOCH_ATTEMPTS {
            let current = self
                .config_maps
                .get_opt(&config_map_name(space_id))
                .await
                .map_err(backend_error)?;
            if let Some(config_map) = current {
                validate_space_config_map(&config_map, space_id)?;
                ensure_epoch_not_regressed(config_map_epoch(&config_map)?, epoch)?;
                let resource_version = resource_version(config_map.meta())?;
                let patch = json!({
                    "apiVersion": "v1",
                    "kind": "ConfigMap",
                    "metadata": {
                        "name": config_map_name(space_id),
                        "namespace": self.config.namespace(),
                        "resourceVersion": resource_version,
                        "labels": { PURGE_PENDING_LABEL: "1" },
                    },
                    "data": {
                        EPOCH_ANNOTATION: epoch.to_string(),
                        PURGED_DATA_KEY: "true",
                        PURGED_AT_DATA_KEY: purged_at.to_string(),
                        PURGED_CLEANED_DATA_KEY: Value::Null,
                    }
                });
                self.assert_live()?;
                match self
                    .config_maps
                    .patch(
                        &config_map_name(space_id),
                        &PatchParams::default(),
                        &Patch::Merge(&patch),
                    )
                    .await
                {
                    Ok(_) => return Ok(()),
                    Err(error) if is_conflict(&error) => continue,
                    Err(error) => return Err(backend_error(error)),
                }
            } else {
                let mut desired = self.config_map_object(space_id, epoch);
                desired
                    .metadata
                    .labels
                    .get_or_insert_with(BTreeMap::new)
                    .insert(PURGE_PENDING_LABEL.to_owned(), "1".to_owned());
                let data = desired.data.get_or_insert_with(BTreeMap::new);
                data.insert(PURGED_DATA_KEY.to_owned(), "true".to_owned());
                data.insert(PURGED_AT_DATA_KEY.to_owned(), purged_at.to_string());
                self.assert_live()?;
                match self
                    .config_maps
                    .create(&PostParams::default(), &desired)
                    .await
                {
                    Ok(_) => return Ok(()),
                    Err(error) if is_conflict(&error) => continue,
                    Err(error) => return Err(backend_error(error)),
                }
            }
        }
        Err(epoch_did_not_converge())
    }

    pub(super) async fn ensure_space_epoch(&self, space_id: &str, epoch: u64) -> Result<(), Error> {
        for _ in 0..EPOCH_ATTEMPTS {
            let current = self
                .config_maps
                .get_opt(&config_map_name(space_id))
                .await
                .map_err(backend_error)?;
            if let Some(config_map) = current {
                validate_space_config_map(&config_map, space_id)?;
                ensure_epoch_not_regressed(config_map_epoch(&config_map)?, epoch)?;
                if config_map_epoch(&config_map)? == epoch {
                    return Ok(());
                }
                let resource_version = resource_version(config_map.meta())?;
                let patch = json!({
                    "apiVersion": "v1",
                    "kind": "ConfigMap",
                    "metadata": {
                        "name": config_map_name(space_id),
                        "namespace": self.config.namespace(),
                        "resourceVersion": resource_version,
                    },
                    "data": { EPOCH_ANNOTATION: epoch.to_string() }
                });
                self.assert_live()?;
                match self
                    .config_maps
                    .patch(
                        &config_map_name(space_id),
                        &PatchParams::default(),
                        &Patch::Merge(&patch),
                    )
                    .await
                {
                    Ok(_) => return Ok(()),
                    Err(error) if is_conflict(&error) => continue,
                    Err(error) => return Err(backend_error(error)),
                }
            } else {
                let desired = self.config_map_object(space_id, epoch);
                self.assert_live()?;
                match self
                    .config_maps
                    .create(&PostParams::default(), &desired)
                    .await
                {
                    Ok(_) => return Ok(()),
                    Err(error) if is_conflict(&error) => continue,
                    Err(error) => return Err(backend_error(error)),
                }
            }
        }
        Err(epoch_did_not_converge())
    }

    pub(super) async fn ensure_pvc_epoch(
        &self,
        computer: &str,
        epoch: u64,
        expected: &PersistentVolumeClaim,
    ) -> Result<PersistentVolumeClaim, Error> {
        let expected_space = pvc_space(expected);
        for _ in 0..EPOCH_ATTEMPTS {
            let current = self.pvcs.get(&pvc_name(computer)).await.map_err(|error| {
                if is_not_found(&error) {
                    Error::Conflict("the Worker PVC disappeared".to_owned())
                } else {
                    backend_error(error)
                }
            })?;
            validate_pvc_owner(&current, computer, expected_space.as_deref())?;
            ensure_same_uid(&current, expected)?;
            ensure_epoch_not_regressed(pvc_epoch(&current)?, epoch)?;
            if pvc_epoch(&current)? == epoch {
                return Ok(current);
            }
            let resource_version = resource_version(current.meta())?;
            let patch = json!({
                "apiVersion": "v1",
                "kind": "PersistentVolumeClaim",
                "metadata": {
                    "name": pvc_name(computer),
                    "namespace": self.config.namespace(),
                    "resourceVersion": resource_version,
                    "annotations": { EPOCH_ANNOTATION: epoch.to_string() }
                }
            });
            self.assert_live()?;
            match self
                .pvcs
                .patch(
                    &pvc_name(computer),
                    &PatchParams::default(),
                    &Patch::Merge(&patch),
                )
                .await
            {
                Ok(pvc) => return Ok(pvc),
                Err(error) if is_conflict(&error) => continue,
                Err(error) => return Err(backend_error(error)),
            }
        }
        Err(epoch_did_not_converge())
    }

    pub(super) async fn ensure_token_secret(
        &self,
        computer: &str,
        space_id: Option<&str>,
        token: &str,
        epoch: u64,
        pvc: &PersistentVolumeClaim,
    ) -> Result<(), Error> {
        for _ in 0..EPOCH_ATTEMPTS {
            let current = self
                .secrets
                .get_opt(&secret_name(computer))
                .await
                .map_err(backend_error)?;
            if let Some(secret) = &current {
                validate_secret_owner(secret, computer, space_id)?;
            }
            self.verify_worker_epoch(computer, space_id, epoch, pvc)
                .await?;
            if let Some(secret) = current {
                let mut desired = self.secret_object(computer, space_id, token);
                desired.metadata.resource_version = resource_version(secret.meta())?.into();
                self.assert_live()?;
                match self
                    .secrets
                    .patch(
                        &secret_name(computer),
                        &PatchParams::default(),
                        &Patch::Merge(&desired),
                    )
                    .await
                {
                    Ok(_) => return Ok(()),
                    Err(error) if is_conflict(&error) => continue,
                    Err(error) => return Err(backend_error(error)),
                }
            } else {
                let desired = self.secret_object(computer, space_id, token);
                self.assert_live()?;
                match self.secrets.create(&PostParams::default(), &desired).await {
                    Ok(_) => return Ok(()),
                    Err(error) if is_conflict(&error) => continue,
                    Err(error) => return Err(backend_error(error)),
                }
            }
        }
        Err(epoch_did_not_converge())
    }
}
