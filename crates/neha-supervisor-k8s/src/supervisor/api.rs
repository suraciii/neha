//! Kubernetes API error classification, observed-version preconditions, and retrying
//! deletes.
//!
//! Authoritative writes use observed uids and resourceVersions as preconditions and
//! retry only conflicts until a bounded attempt budget is exhausted.

use std::fmt::Debug;
use std::future::Future;

use k8s_openapi::apimachinery::pkg::apis::meta::v1::ObjectMeta;
use kube::Resource;
use kube::api::{Api, DeleteParams, Preconditions, PropagationPolicy, ResourceExt};
use serde::Serialize;
use serde::de::DeserializeOwned;

use crate::error::Error;

use super::{EPOCH_ATTEMPTS, Supervisor};

pub(super) fn ensure_same_uid<K: Resource<DynamicType = ()>>(
    current: &K,
    expected: &K,
) -> Result<(), Error> {
    let expected_uid =
        expected.meta().uid.clone().ok_or_else(|| {
            Error::Internal("an observed Kubernetes object has no uid".to_owned())
        })?;
    if current.meta().uid.as_deref() != Some(expected_uid.as_str()) {
        return Err(Error::Conflict(
            "the observed Kubernetes object was replaced".to_owned(),
        ));
    }
    Ok(())
}

pub(super) fn resource_version(metadata: &ObjectMeta) -> Result<String, Error> {
    metadata.resource_version.clone().ok_or_else(|| {
        Error::Internal("an observed Kubernetes object has no resourceVersion".to_owned())
    })
}

pub(super) fn epoch_did_not_converge() -> Error {
    Error::Conflict("epoch metadata did not converge after bounded retries".to_owned())
}

pub(super) fn is_not_found(error: &kube::Error) -> bool {
    matches!(error, kube::Error::Api(response) if response.code == 404)
}

pub(super) fn is_conflict(error: &kube::Error) -> bool {
    matches!(error, kube::Error::Api(response) if response.code == 409)
}

pub(super) fn backend_error(error: kube::Error) -> Error {
    match error {
        kube::Error::Api(response) => Error::Kubernetes(format!(
            "HTTP {} {}: {}",
            response.code, response.reason, response.message
        )),
        other => Error::Kubernetes(other.to_string()),
    }
}

pub(super) async fn delete_observed_retry<K, F, Fut>(
    api: &Api<K>,
    observed: &K,
    supervisor: &Supervisor,
    mut validate: F,
) -> Result<(), Error>
where
    K: Clone + Debug + DeserializeOwned + Serialize + Resource<DynamicType = ()> + ResourceExt,
    F: FnMut(&K) -> Fut,
    Fut: Future<Output = Result<(), Error>>,
{
    let expected_uid =
        observed.meta().uid.clone().ok_or_else(|| {
            Error::Internal("an observed Kubernetes object has no uid".to_owned())
        })?;
    let name = observed.name_any();
    for _ in 0..EPOCH_ATTEMPTS {
        let Some(current) = api.get_opt(&name).await.map_err(backend_error)? else {
            validate(observed).await?;
            return Ok(());
        };
        if current.meta().uid.as_deref() != Some(expected_uid.as_str()) {
            return Err(Error::Conflict(
                "the observed Kubernetes object was replaced".to_owned(),
            ));
        }
        validate(&current).await?;
        let params = DeleteParams {
            propagation_policy: Some(PropagationPolicy::Background),
            preconditions: Some(Preconditions {
                resource_version: Some(resource_version(current.meta())?),
                uid: current.meta().uid.clone(),
            }),
            ..DeleteParams::default()
        };
        supervisor.assert_live()?;
        match api.delete(&name, &params).await {
            Ok(_) => return Ok(()),
            Err(error) if is_not_found(&error) => continue,
            Err(error) if is_conflict(&error) => continue,
            Err(error) => return Err(backend_error(error)),
        }
    }
    Err(epoch_did_not_converge())
}
