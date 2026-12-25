use std::collections::BTreeSet;
use std::sync::Arc;

use k8s_openapi::api::batch::v1::Job;
use k8s_openapi::api::core::v1::{EnvVar, Pod, ResourceRequirements};

use super::SpaceLocks;
use super::manifests::{
    cleanup_resource_requirements, transfer_resource_requirements, worker_environment,
    worker_no_proxy, worker_resource_requirements,
};
use super::observed::{is_managed_worker_pod, observed_restore_state, pod_is_unschedulable};
use crate::config::{Config, WORKER_ORPHAN_DISCONNECT_ENV};
use crate::transfer::TransferState;

fn resource(resources: &ResourceRequirements, section: &str, name: &str) -> String {
    let map = match section {
        "requests" => resources.requests.as_ref(),
        "limits" => resources.limits.as_ref(),
        other => panic!("unknown resource section {other}"),
    };
    map.and_then(|map| map.get(name))
        .map(|quantity| quantity.0.clone())
        .unwrap_or_else(|| panic!("{section}.{name} is missing"))
}

fn assert_managed_resources(resources: &ResourceRequirements, label: &str) {
    for (section, map) in [
        ("requests", resources.requests.as_ref()),
        ("limits", resources.limits.as_ref()),
    ] {
        let map = map.unwrap_or_else(|| panic!("{label} has no {section}"));
        let keys: BTreeSet<&str> = map.keys().map(String::as_str).collect();
        assert_eq!(
            keys,
            BTreeSet::from(["cpu", "ephemeral-storage", "memory"]),
            "{label} must set exactly the three managed resources in {section}"
        );
    }
    for name in ["cpu", "memory", "ephemeral-storage"] {
        let request = resource(resources, "requests", name);
        let limit = resource(resources, "limits", name);
        let request_value =
            crate::config::quantity_value(&request).expect("a valid request quantity");
        let limit_value = crate::config::quantity_value(&limit).expect("a valid limit quantity");
        assert!(
            request_value <= limit_value,
            "{label}: request {request} exceeds limit {limit} for {name}"
        );
    }
}

#[test]
fn managed_containers_set_explicit_requests_and_limits_for_every_resource() {
    let config = Config::new("neha-workers", "token");
    let worker = worker_resource_requirements(&config);
    assert_eq!(resource(&worker, "requests", "cpu"), "250m");
    assert_eq!(resource(&worker, "limits", "cpu"), "2");
    assert_eq!(resource(&worker, "requests", "memory"), "512Mi");
    assert_eq!(resource(&worker, "limits", "memory"), "2Gi");
    assert_eq!(resource(&worker, "requests", "ephemeral-storage"), "1Gi");
    assert_eq!(resource(&worker, "limits", "ephemeral-storage"), "1Gi");
    assert_managed_resources(&worker, "worker");

    let cleanup = cleanup_resource_requirements();
    assert_eq!(resource(&cleanup, "requests", "cpu"), "50m");
    assert_eq!(resource(&cleanup, "requests", "memory"), "64Mi");
    assert_eq!(resource(&cleanup, "requests", "ephemeral-storage"), "128Mi");
    assert_eq!(resource(&cleanup, "limits", "cpu"), "200m");
    assert_eq!(resource(&cleanup, "limits", "memory"), "128Mi");
    assert_eq!(resource(&cleanup, "limits", "ephemeral-storage"), "128Mi");
    assert_managed_resources(&cleanup, "cleanup");

    let transfer = transfer_resource_requirements();
    assert_eq!(resource(&transfer, "requests", "cpu"), "100m");
    assert_eq!(resource(&transfer, "requests", "memory"), "128Mi");
    assert_eq!(
        resource(&transfer, "requests", "ephemeral-storage"),
        "128Mi"
    );
    assert_eq!(resource(&transfer, "limits", "cpu"), "1");
    assert_eq!(resource(&transfer, "limits", "memory"), "1Gi");
    assert_eq!(resource(&transfer, "limits", "ephemeral-storage"), "1Gi");
    assert_managed_resources(&transfer, "transfer");
}

#[test]
fn worker_ephemeral_storage_request_follows_any_configured_limit() {
    for ephemeral in ["64Mi", "128Mi", "4Gi"] {
        let config =
            Config::new("neha-workers", "token").with_worker_ephemeral_storage_limit(ephemeral);
        let worker = worker_resource_requirements(&config);
        assert_eq!(
            resource(&worker, "requests", "ephemeral-storage"),
            ephemeral
        );
        assert_eq!(resource(&worker, "limits", "ephemeral-storage"), ephemeral);
        assert_managed_resources(&worker, "worker");
    }
}

#[tokio::test]
async fn released_space_locks_are_not_retained() {
    let locks = SpaceLocks::default();
    for index in 0..64 {
        let key = format!("space-{index}");
        let guard = locks.lock(&key).await;
        drop(guard);
    }
    // Only the weak entry created and pruned by the last acquisition may
    // remain; the map never grows with the number of Spaces ever served.
    assert!(locks.len() <= 1, "released locks accumulated");
}

#[tokio::test]
async fn the_same_space_lock_serializes_operations() {
    let locks = Arc::new(SpaceLocks::default());
    let first = locks.lock("space").await;
    let second = tokio::spawn({
        let locks = Arc::clone(&locks);
        async move {
            let _guard = locks.lock("space").await;
        }
    });
    for _ in 0..10 {
        tokio::task::yield_now().await;
    }
    assert!(
        !second.is_finished(),
        "the same Space lock did not serialize"
    );
    drop(first);
    second.await.unwrap();
    assert!(locks.len() <= 1);
}

fn env_value<'a>(environment: &'a [EnvVar], name: &str) -> Option<&'a str> {
    environment
        .iter()
        .find(|variable| variable.name == name)
        .and_then(|variable| variable.value.as_deref())
}

fn env_names(environment: &[EnvVar]) -> BTreeSet<&str> {
    environment
        .iter()
        .map(|variable| variable.name.as_str())
        .collect()
}

const PROXY_ENV_NAMES: [&str; 6] = [
    "HTTP_PROXY",
    "HTTPS_PROXY",
    "http_proxy",
    "https_proxy",
    "NO_PROXY",
    "no_proxy",
];

#[test]
fn worker_environment_omits_proxy_variables_by_default_and_for_blank_values() {
    let config = Config::new("neha-workers", "token");
    assert!(config.worker_egress_proxy.is_none());
    assert!(config.worker_no_proxy.is_empty());
    for proxy in [None, Some(""), Some("   ")] {
        let environment = worker_environment(
            "computer",
            "work.neha.test",
            "http://neha-gateway.neha-system.svc.cluster.local",
            None,
            proxy,
            &[],
        );
        let names = env_names(&environment);
        for name in PROXY_ENV_NAMES {
            assert!(!names.contains(name), "{name} was injected for {proxy:?}");
        }
    }
}

#[test]
fn worker_environment_injects_the_egress_proxy_and_merged_no_proxy_list() {
    let proxy = "http://proxy.internal:3128/";
    let configured = vec![
        "corp.internal".to_owned(),
        "localhost".to_owned(),
        "gateway.internal:8443".to_owned(),
        "127.0.0.1".to_owned(),
    ];
    let environment = worker_environment(
        "computer",
        "work.neha.test",
        "http://neha-gateway.neha-system.svc.cluster.local",
        Some(30),
        Some(proxy),
        &configured,
    );
    for name in ["HTTP_PROXY", "HTTPS_PROXY", "http_proxy", "https_proxy"] {
        assert_eq!(env_value(&environment, name), Some(proxy), "{name}");
    }
    let expected = concat!(
        "localhost,127.0.0.1,::1,",
        "neha-gateway.neha-system.svc.cluster.local,",
        "corp.internal,gateway.internal:8443",
    );
    assert_eq!(env_value(&environment, "NO_PROXY"), Some(expected));
    assert_eq!(env_value(&environment, "no_proxy"), Some(expected));
    assert_eq!(
        env_names(&environment),
        BTreeSet::from([
            "NEHA_WORKER_SPACE_URL",
            "NEHA_SPACE_URL",
            "NEHA_WORKER_HOST",
            "NEHA_PUBLIC_HOST",
            "NEHA_WORKER_COMPUTER",
            "NEHA_WORKER_TOKEN",
            "NEHA_WORKER_WORKING_DIR",
            WORKER_ORPHAN_DISCONNECT_ENV,
            "HTTP_PROXY",
            "HTTPS_PROXY",
            "http_proxy",
            "https_proxy",
            "NO_PROXY",
            "no_proxy",
        ]),
        "only the Worker contract and proxy variables are injected"
    );
}

#[test]
fn worker_no_proxy_strips_ipv6_brackets_and_deduplicates_configured_entries() {
    let environment = worker_environment(
        "computer",
        "work.neha.test",
        "http://[::1]:7337",
        None,
        Some("http://proxy.internal:3128"),
        &[
            "::1".to_owned(),
            "gateway.internal".to_owned(),
            "localhost".to_owned(),
        ],
    );
    assert_eq!(
        env_value(&environment, "NO_PROXY"),
        Some("localhost,127.0.0.1,::1,gateway.internal")
    );
    assert_eq!(
        env_value(&environment, "no_proxy"),
        env_value(&environment, "NO_PROXY")
    );
    assert_eq!(
        worker_no_proxy("https://[2001:db8::7]:8443", &[]),
        "localhost,127.0.0.1,::1,2001:db8::7"
    );
}

fn job_with_conditions(conditions: &[(&str, &str)]) -> Job {
    let conditions: Vec<_> = conditions
        .iter()
        .map(|(kind, status)| serde_json::json!({ "type": kind, "status": status }))
        .collect();
    serde_json::from_value(serde_json::json!({
        "apiVersion": "batch/v1",
        "kind": "Job",
        "metadata": { "name": "neha-restore-computer-g1" },
        "spec": {
            "template": {
                "spec": {
                    "containers": [{ "name": "transfer", "image": "worker:test" }],
                    "restartPolicy": "Never",
                },
            },
        },
        "status": { "conditions": conditions },
    }))
    .expect("a valid Job")
}

#[test]
fn observed_restore_state_follows_the_restore_decision_table() {
    let running = job_with_conditions(&[]);
    let complete = job_with_conditions(&[("Complete", "True")]);
    let failed = job_with_conditions(&[("Failed", "True")]);

    // With a Job: a failed Job or Pod wins over a Complete condition.
    assert_eq!(
        observed_restore_state(None, Some(&failed), false, false),
        TransferState::Failed
    );
    assert_eq!(
        observed_restore_state(Some(TransferState::Complete), Some(&running), true, false),
        TransferState::Failed
    );
    assert_eq!(
        observed_restore_state(Some(TransferState::Running), Some(&complete), false, false),
        TransferState::Complete
    );
    assert_eq!(
        observed_restore_state(Some(TransferState::Complete), Some(&running), false, false),
        TransferState::Running
    );
    assert_eq!(
        observed_restore_state(None, Some(&running), false, true),
        TransferState::Running
    );

    // Without a Job: only a recorded Complete (or a legacy PVC with no
    // intent) is complete; a recorded Running was interrupted.
    assert_eq!(
        observed_restore_state(Some(TransferState::Complete), None, false, false),
        TransferState::Complete
    );
    assert_eq!(
        observed_restore_state(Some(TransferState::Failed), None, false, false),
        TransferState::Failed
    );
    assert_eq!(
        observed_restore_state(Some(TransferState::Running), None, false, false),
        TransferState::Failed
    );
    assert_eq!(
        observed_restore_state(None, None, false, true),
        TransferState::Failed
    );
    assert_eq!(
        observed_restore_state(None, None, false, false),
        TransferState::Complete
    );
}

fn pod_with(
    status: serde_json::Value,
    metadata: serde_json::Value,
    spec: serde_json::Value,
) -> Pod {
    serde_json::from_value(serde_json::json!({
        "apiVersion": "v1",
        "kind": "Pod",
        "metadata": metadata,
        "spec": spec,
        "status": status,
    }))
    .expect("a valid Pod")
}

fn minimal_pod_spec() -> serde_json::Value {
    serde_json::json!({
        "containers": [{ "name": "worker", "image": "worker:test" }],
        "restartPolicy": "Never",
    })
}

#[test]
fn only_a_pending_pod_scheduled_false_unschedulable_is_unschedulable() {
    let unschedulable = serde_json::json!({
        "phase": "Pending",
        "conditions": [
            { "type": "Initialized", "status": "True" },
            { "type": "PodScheduled", "status": "False", "reason": "Unschedulable" },
        ],
    });
    assert!(pod_is_unschedulable(&pod_with(
        unschedulable,
        serde_json::json!({ "name": "pod-a" }),
        minimal_pod_spec(),
    )));
    for status in [
        serde_json::json!({ "phase": "Pending" }),
        serde_json::json!({
            "phase": "Pending",
            "conditions": [{ "type": "PodScheduled", "status": "True" }],
        }),
        serde_json::json!({
            "phase": "Pending",
            "conditions": [{ "type": "PodScheduled", "status": "False", "reason": "SchedulingGated" }],
        }),
        serde_json::json!({
            "phase": "Pending",
            "conditions": [{ "type": "PodScheduled", "status": "False" }],
        }),
        serde_json::json!({
            "phase": "Running",
            "conditions": [{ "type": "PodScheduled", "status": "False", "reason": "Unschedulable" }],
        }),
        serde_json::json!({
            "phase": "Pending",
            "conditions": [{ "type": "PodReady", "status": "False", "reason": "Unschedulable" }],
        }),
    ] {
        assert!(
            !pod_is_unschedulable(&pod_with(
                status,
                serde_json::json!({ "name": "pod-a" }),
                minimal_pod_spec(),
            )),
            "unexpected unschedulable Pod"
        );
    }
}

#[test]
fn managed_worker_pods_need_the_worker_role_labels_and_canonical_name() {
    const COMPUTER: &str = "01a22191-0000-7000-8000-000000000000";
    let worker_labels = serde_json::json!({
        "neha.worker": "1",
        "neha.computer": COMPUTER,
        "neha.space_id": "01a22190-0000-7000-8000-000000000000",
    });
    let worker = |name: &str, labels: serde_json::Value, role: Option<&str>| {
        let mut metadata = serde_json::json!({ "name": name, "labels": labels });
        if let Some(role) = role {
            metadata["labels"]["neha.role"] = serde_json::json!(role);
        }
        pod_with(
            serde_json::json!({ "phase": "Running" }),
            metadata,
            minimal_pod_spec(),
        )
    };
    let canonical_name = format!("neha-worker-{COMPUTER}");
    assert!(is_managed_worker_pod(&worker(
        &canonical_name,
        worker_labels.clone(),
        None,
    )));
    assert!(is_managed_worker_pod(&worker(
        &canonical_name,
        worker_labels.clone(),
        Some("worker"),
    )));
    assert!(!is_managed_worker_pod(&worker(
        &canonical_name,
        worker_labels.clone(),
        Some("transfer"),
    )));
    assert!(!is_managed_worker_pod(&worker(
        &format!("neha-clean-{COMPUTER}-g1-abcde"),
        worker_labels.clone(),
        None,
    )));
    assert!(!is_managed_worker_pod(&worker(
        &canonical_name,
        serde_json::json!({ "neha.computer": COMPUTER }),
        None,
    )));
    assert!(!is_managed_worker_pod(&worker(
        &format!("neha-worker-{COMPUTER}-x"),
        worker_labels.clone(),
        None,
    )));
    assert!(!is_managed_worker_pod(&worker(
        "neha-worker-not-a-uuid",
        serde_json::json!({ "neha.worker": "1", "neha.computer": "not-a-uuid" }),
        None,
    )));
}
