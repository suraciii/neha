//! Desired Kubernetes object manifests for Workers, cleanup Jobs, and transfers.
//!
//! Object builders own the complete pod, job, PVC, Secret, and ConfigMap shape:
//! resource boundaries, environment contract, security contexts, and volumes.

use std::collections::BTreeMap;

use k8s_openapi::api::batch::v1::Job;
use k8s_openapi::api::core::v1::{
    Affinity, Capabilities, ConfigMap, Container, EmptyDirVolumeSource, EnvVar, EnvVarSource,
    ImageVolumeSource, NodeAffinity, NodeSelector, NodeSelectorRequirement, NodeSelectorTerm,
    PersistentVolumeClaim, PersistentVolumeClaimSpec, PersistentVolumeClaimVolumeSource, Pod,
    PodSecurityContext, PodSpec, PodTemplateSpec, ResourceRequirements, SeccompProfile, Secret,
    SecretKeySelector, SecretVolumeSource, SecurityContext, Toleration, Volume, VolumeMount,
    VolumeResourceRequirements,
};
use k8s_openapi::apimachinery::pkg::api::resource::Quantity;
use k8s_openapi::apimachinery::pkg::apis::meta::v1::{ObjectMeta, OwnerReference};
use neha::worker_bin;

use crate::config::{Config, WORKER_ORPHAN_DISCONNECT_ENV, WorkerInjectMode, WorkerInjection};
use crate::transfer::{
    self, RESTORE_STATE_ANNOTATION, TRANSFER_LABEL, TRANSFER_ROLE, TransferKind, TransferState,
    WORKER_ROLE, XFER_DIR_ENV, XFER_HEADERS_KEY, XFER_MOUNT_PATH, XFER_SHA256_ENV, XFER_URL_KEY,
};

use super::naming::{
    config_map_name, hold_labels, hold_pod_name, pod_name, pvc_name, reset_job_labels,
    reset_job_name, secret_name, transfer_job_labels, worker_labels, worker_role_labels,
};
use super::{
    EPOCH_ANNOTATION, IMAGE_ANNOTATION, PUBLIC_HOST_ANNOTATION, SPACE_LABEL, Supervisor,
    TRANSFER_CPU_LIMIT, TRANSFER_CPU_REQUEST, TRANSFER_EPHEMERAL_STORAGE_LIMIT,
    TRANSFER_EPHEMERAL_STORAGE_REQUEST, TRANSFER_MEMORY_LIMIT, TRANSFER_MEMORY_REQUEST,
};

/// Karpenter's opt-out for voluntary disruption of a Pod.
const KARPENTER_DO_NOT_DISRUPT_ANNOTATION: &str = "karpenter.sh/do-not-disrupt";
/// Taint on nodes that are cordoned or draining.
const KARPENTER_UNSCHEDULABLE_TAINT: &str = "node.kubernetes.io/unschedulable";
/// Taint Karpenter places on nodes it is disrupting.
const KARPENTER_DISRUPTED_TAINT: &str = "karpenter.sh/disrupted";
/// Name of the memory-backed binary volume and its installer container.
const WORKER_BIN_NAME: &str = "worker-bin";
/// Name of the OCI image volume carrying the trusted image's `bin` directory.
const WORKER_BIN_IMAGE_VOLUME: &str = "worker-bin-image";

impl Supervisor {
    pub(super) fn config_map_object(&self, space_id: &str, epoch: u64) -> ConfigMap {
        ConfigMap {
            metadata: ObjectMeta {
                name: Some(config_map_name(space_id)),
                namespace: Some(self.config.namespace().to_owned()),
                labels: Some(BTreeMap::from([(
                    SPACE_LABEL.to_owned(),
                    space_id.to_owned(),
                )])),
                ..ObjectMeta::default()
            },
            data: Some(BTreeMap::from([(
                EPOCH_ANNOTATION.to_owned(),
                epoch.to_string(),
            )])),
            ..ConfigMap::default()
        }
    }

    pub(super) fn pvc_object(
        &self,
        computer: &str,
        space_id: Option<&str>,
        image: &str,
        public_host: Option<&str>,
        epoch: u64,
    ) -> PersistentVolumeClaim {
        let mut annotations = BTreeMap::from([
            (EPOCH_ANNOTATION.to_owned(), epoch.to_string()),
            (IMAGE_ANNOTATION.to_owned(), image.to_owned()),
        ]);
        if let Some(public_host) = public_host {
            annotations.insert(PUBLIC_HOST_ANNOTATION.to_owned(), public_host.to_owned());
        }
        PersistentVolumeClaim {
            metadata: ObjectMeta {
                name: Some(pvc_name(computer)),
                namespace: Some(self.config.namespace().to_owned()),
                labels: Some(worker_labels(computer, space_id)),
                annotations: Some(annotations),
                ..ObjectMeta::default()
            },
            spec: Some(PersistentVolumeClaimSpec {
                access_modes: Some(vec!["ReadWriteOnce".to_owned()]),
                resources: Some(VolumeResourceRequirements {
                    requests: Some(BTreeMap::from([(
                        "storage".to_owned(),
                        Quantity(self.config.worker_storage_size().to_owned()),
                    )])),
                    ..VolumeResourceRequirements::default()
                }),
                storage_class_name: self.config.storage_class().map(str::to_owned),
                volume_mode: Some("Filesystem".to_owned()),
                ..PersistentVolumeClaimSpec::default()
            }),
            ..PersistentVolumeClaim::default()
        }
    }

    pub(super) fn restore_pvc_object(
        &self,
        computer: &str,
        space_id: Option<&str>,
        image: &str,
        public_host: Option<&str>,
        epoch: u64,
        generation: u64,
    ) -> PersistentVolumeClaim {
        let mut pvc = self.pvc_object(computer, space_id, image, public_host, epoch);
        let annotations = pvc.metadata.annotations.get_or_insert_with(BTreeMap::new);
        annotations.insert(
            transfer::RESTORE_GENERATION_ANNOTATION.to_owned(),
            generation.to_string(),
        );
        annotations.insert(
            RESTORE_STATE_ANNOTATION.to_owned(),
            TransferState::Running.as_str().to_owned(),
        );
        pvc.metadata
            .labels
            .get_or_insert_with(BTreeMap::new)
            .insert(TRANSFER_LABEL.to_owned(), "1".to_owned());
        pvc
    }

    pub(super) fn secret_object(
        &self,
        computer: &str,
        space_id: Option<&str>,
        token: &str,
    ) -> Secret {
        Secret {
            metadata: ObjectMeta {
                name: Some(secret_name(computer)),
                namespace: Some(self.config.namespace().to_owned()),
                labels: Some(worker_role_labels(computer, space_id, WORKER_ROLE)),
                ..ObjectMeta::default()
            },
            data: Some(BTreeMap::from([(
                "token".to_owned(),
                k8s_openapi::ByteString(token.as_bytes().to_vec()),
            )])),
            string_data: None,
            type_: Some("Opaque".to_owned()),
            immutable: None,
        }
    }

    pub(super) fn transfer_secret_object(
        &self,
        computer: &str,
        space_id: Option<&str>,
        generation: u64,
        url: &str,
        headers: &str,
    ) -> Secret {
        Secret {
            metadata: ObjectMeta {
                name: Some(transfer::transfer_secret_name(computer, generation)),
                namespace: Some(self.config.namespace().to_owned()),
                labels: Some(worker_role_labels(computer, space_id, TRANSFER_ROLE)),
                ..ObjectMeta::default()
            },
            data: Some(BTreeMap::from([
                (
                    XFER_URL_KEY.to_owned(),
                    k8s_openapi::ByteString(url.as_bytes().to_vec()),
                ),
                (
                    XFER_HEADERS_KEY.to_owned(),
                    k8s_openapi::ByteString(headers.as_bytes().to_vec()),
                ),
            ])),
            string_data: None,
            type_: Some("Opaque".to_owned()),
            immutable: None,
        }
    }

    pub(super) fn worker_pod(
        &self,
        computer: &str,
        space_id: Option<&str>,
        image: &str,
        public_host: Option<&str>,
    ) -> Pod {
        let public_host = public_host.unwrap_or_default();
        let injected = self
            .config
            .worker_injection
            .as_ref()
            .map(worker_bin_injection);
        Pod {
            metadata: ObjectMeta {
                name: Some(pod_name(computer)),
                namespace: Some(self.config.namespace().to_owned()),
                labels: Some(worker_role_labels(computer, space_id, WORKER_ROLE)),
                annotations: karpenter_annotations(self.config.karpenter_protect()),
                ..ObjectMeta::default()
            },
            spec: Some(PodSpec {
                automount_service_account_token: Some(false),
                containers: vec![Container {
                    name: "worker".to_owned(),
                    image: Some(image.to_owned()),
                    image_pull_policy: Some("IfNotPresent".to_owned()),
                    command: injected
                        .as_ref()
                        .map(|_| vec![worker_bin::INJECTED.to_owned()]),
                    args: injected.as_ref().map(|_| vec!["worker".to_owned()]),
                    working_dir: Some("/workspace".to_owned()),
                    env: Some(worker_environment(
                        computer,
                        public_host,
                        self.config.space_url(),
                        self.config.worker_orphan_disconnect_seconds(),
                        self.config.worker_egress_proxy.as_deref(),
                        &self.config.worker_no_proxy,
                    )),
                    resources: Some(worker_resource_requirements(&self.config)),
                    security_context: Some(container_security_context()),
                    volume_mounts: Some({
                        let mut mounts = vec![
                            VolumeMount {
                                name: "workspace".to_owned(),
                                mount_path: "/workspace".to_owned(),
                                read_only: Some(false),
                                ..VolumeMount::default()
                            },
                            VolumeMount {
                                name: "tmp".to_owned(),
                                mount_path: "/tmp".to_owned(),
                                read_only: Some(false),
                                ..VolumeMount::default()
                            },
                            VolumeMount {
                                name: "shm".to_owned(),
                                mount_path: "/dev/shm".to_owned(),
                                read_only: Some(false),
                                ..VolumeMount::default()
                            },
                        ];
                        if let Some((_, _, mount)) = &injected {
                            mounts.push(mount.clone());
                        }
                        mounts
                    }),
                    ..Container::default()
                }],
                init_containers: injected
                    .as_ref()
                    .map(|(installer, _, _)| vec![installer.clone()]),
                volumes: Some({
                    let mut volumes = vec![
                        Volume {
                            name: "workspace".to_owned(),
                            persistent_volume_claim: Some(PersistentVolumeClaimVolumeSource {
                                claim_name: pvc_name(computer),
                                read_only: Some(false),
                            }),
                            ..Volume::default()
                        },
                        Volume {
                            name: "tmp".to_owned(),
                            empty_dir: Some(EmptyDirVolumeSource {
                                medium: Some("Memory".to_owned()),
                                size_limit: Some(Quantity("256Mi".to_owned())),
                            }),
                            ..Volume::default()
                        },
                        // Chromium prefers /dev/shm, and Kubernetes' default is
                        // also 64 MiB. A Worker that keeps `--disable-dev-shm-usage`
                        // still runs; this gives it the same room the Supervisor
                        // gives a Docker Worker.
                        Volume {
                            name: "shm".to_owned(),
                            empty_dir: Some(EmptyDirVolumeSource {
                                medium: Some("Memory".to_owned()),
                                size_limit: Some(Quantity("256Mi".to_owned())),
                            }),
                            ..Volume::default()
                        },
                    ];
                    if let Some((_, injected_volumes, _)) = &injected {
                        volumes.extend(injected_volumes.iter().cloned());
                    }
                    volumes
                }),
                restart_policy: Some("Never".to_owned()),
                runtime_class_name: self.config.runtime_class().map(str::to_owned),
                security_context: Some(pod_security_context()),
                ..PodSpec::default()
            }),
            status: None,
        }
    }

    pub(super) fn cleanup_job(
        &self,
        computer: &str,
        space_id: Option<&str>,
        generation: u64,
    ) -> Job {
        let labels = reset_job_labels(computer, space_id, generation);
        // With injection enabled the trusted Worker binary empties
        // `/workspace` itself, so cleanup needs neither a shell nor a
        // business image. The legacy single-image path keeps its shell.
        let (image, command) = if let Some(injection) = &self.config.worker_injection {
            (
                injection.image.clone(),
                vec![worker_bin::IMAGE.to_owned(), worker_bin::CLEANUP.to_owned()],
            )
        } else {
            (
                self.config.cleanup_image().to_owned(),
                vec![
                    "/bin/sh".to_owned(),
                    "-c".to_owned(),
                    "find /workspace -mindepth 1 -maxdepth 1 -exec rm -rf -- {} +".to_owned(),
                ],
            )
        };
        Job {
            metadata: ObjectMeta {
                name: Some(reset_job_name(computer, generation)),
                namespace: Some(self.config.namespace().to_owned()),
                labels: Some(labels.clone()),
                ..ObjectMeta::default()
            },
            spec: Some(k8s_openapi::api::batch::v1::JobSpec {
                backoff_limit: Some(0),
                ttl_seconds_after_finished: None,
                template: PodTemplateSpec {
                    metadata: Some(ObjectMeta {
                        labels: Some(labels),
                        ..ObjectMeta::default()
                    }),
                    spec: Some(PodSpec {
                        automount_service_account_token: Some(false),
                        containers: vec![Container {
                            name: "cleanup".to_owned(),
                            image: Some(image),
                            command: Some(command),
                            resources: Some(cleanup_resource_requirements()),
                            security_context: Some(container_security_context()),
                            volume_mounts: Some(vec![VolumeMount {
                                name: "workspace".to_owned(),
                                mount_path: "/workspace".to_owned(),
                                read_only: Some(false),
                                ..VolumeMount::default()
                            }]),
                            ..Container::default()
                        }],
                        volumes: Some(vec![Volume {
                            name: "workspace".to_owned(),
                            persistent_volume_claim: Some(PersistentVolumeClaimVolumeSource {
                                claim_name: pvc_name(computer),
                                read_only: Some(false),
                            }),
                            ..Volume::default()
                        }]),
                        restart_policy: Some("Never".to_owned()),
                        runtime_class_name: self.config.runtime_class().map(str::to_owned),
                        security_context: Some(pod_security_context()),
                        ..PodSpec::default()
                    }),
                },
                ..k8s_openapi::api::batch::v1::JobSpec::default()
            }),
            status: None,
        }
    }

    /// Builds one archive or restore Job.
    ///
    /// The Job runs with the same sandboxing as a Worker Pod. It mounts the
    /// Workspace PVC (`/workspace`, read-only for archive) and the short-lived
    /// credential Secret (`/run/neha-xfer`, read-only). The presigned URL and
    /// signed headers exist only inside the Secret, never in args, environment,
    /// or annotations.
    ///
    /// Archive Jobs use the Supervisor's current Worker image rather than the
    /// PVC's `neha.image` annotation: a silent Worker that stopped before an
    /// upgrade still points at an older image that predates
    /// `--internal-archive-pack`, while the current Worker image always carries
    /// the transfer subcommand. Restore Jobs use the requested image, which is
    /// also recorded on the fresh PVC for the later Worker start. Worker
    /// create/start image semantics are unchanged. With binary injection both
    /// Jobs run the trusted Worker binary image instead, so a requested
    /// business image is never used as the binary carrier.
    ///
    /// `activeDeadlineSeconds` is 30 minutes for archive (matching the Space's
    /// archive timeout) and 5 minutes minus a small margin for restore
    /// (matching `RESTORE_TIMEOUT`). `ttlSecondsAfterFinished` stays unset so
    /// Space can read the terminal Job and its Pod metadata until it calls
    /// `DELETE /v1/workers/{id}`.
    pub(super) fn transfer_job(
        &self,
        kind: TransferKind,
        computer: &str,
        space_id: Option<&str>,
        image: &str,
        generation: u64,
        sha256: Option<&str>,
    ) -> Job {
        let labels = transfer_job_labels(kind, computer, space_id, generation);
        let (job_image, command) = if let Some(injection) = &self.config.worker_injection {
            (
                injection.image.clone(),
                vec![worker_bin::IMAGE.to_owned(), kind.worker_arg().to_owned()],
            )
        } else {
            (
                image.to_owned(),
                vec![worker_bin::LEGACY.to_owned(), kind.worker_arg().to_owned()],
            )
        };
        let protected = self.config.karpenter_protect() && kind == TransferKind::Archive;
        let workspace_read_only = kind == TransferKind::Archive;
        let mut environment = vec![EnvVar {
            name: XFER_DIR_ENV.to_owned(),
            value: Some(XFER_MOUNT_PATH.to_owned()),
            ..EnvVar::default()
        }];
        if let Some(sha256) = sha256 {
            environment.push(EnvVar {
                name: XFER_SHA256_ENV.to_owned(),
                value: Some(sha256.to_owned()),
                ..EnvVar::default()
            });
        }
        Job {
            metadata: ObjectMeta {
                name: Some(transfer::transfer_job_name(kind, computer, generation)),
                namespace: Some(self.config.namespace().to_owned()),
                labels: Some(labels.clone()),
                annotations: karpenter_annotations(protected),
                ..ObjectMeta::default()
            },
            spec: Some(k8s_openapi::api::batch::v1::JobSpec {
                active_deadline_seconds: Some(kind.active_deadline_seconds()),
                backoff_limit: Some(0),
                ttl_seconds_after_finished: None,
                template: PodTemplateSpec {
                    metadata: Some(ObjectMeta {
                        labels: Some(labels),
                        annotations: karpenter_annotations(protected),
                        ..ObjectMeta::default()
                    }),
                    spec: Some(PodSpec {
                        automount_service_account_token: Some(false),
                        containers: vec![Container {
                            name: "transfer".to_owned(),
                            image: Some(job_image),
                            image_pull_policy: Some("IfNotPresent".to_owned()),
                            command: Some(command),
                            env: Some(environment),
                            resources: Some(transfer_resource_requirements()),
                            security_context: Some(container_security_context()),
                            volume_mounts: Some(vec![
                                VolumeMount {
                                    name: "workspace".to_owned(),
                                    mount_path: "/workspace".to_owned(),
                                    read_only: Some(workspace_read_only),
                                    ..VolumeMount::default()
                                },
                                VolumeMount {
                                    name: "xfer".to_owned(),
                                    mount_path: XFER_MOUNT_PATH.to_owned(),
                                    read_only: Some(true),
                                    ..VolumeMount::default()
                                },
                            ]),
                            ..Container::default()
                        }],
                        volumes: Some(vec![
                            Volume {
                                name: "workspace".to_owned(),
                                persistent_volume_claim: Some(PersistentVolumeClaimVolumeSource {
                                    claim_name: pvc_name(computer),
                                    read_only: Some(workspace_read_only),
                                }),
                                ..Volume::default()
                            },
                            Volume {
                                name: "xfer".to_owned(),
                                secret: Some(SecretVolumeSource {
                                    secret_name: Some(transfer::transfer_secret_name(
                                        computer, generation,
                                    )),
                                    default_mode: None,
                                    items: None,
                                    optional: Some(false),
                                }),
                                ..Volume::default()
                            },
                        ]),
                        restart_policy: Some("Never".to_owned()),
                        runtime_class_name: self.config.runtime_class().map(str::to_owned),
                        security_context: Some(pod_security_context()),
                        tolerations: protected.then(karpenter_tolerations),
                        ..PodSpec::default()
                    }),
                },
                ..k8s_openapi::api::batch::v1::JobSpec::default()
            }),
            status: None,
        }
    }

    /// Keep the node occupied without mounting the PVC. Required affinity,
    /// unlike setting `nodeName`, leaves admission to the scheduler.
    pub(super) fn hold_pod(
        &self,
        computer: &str,
        space_id: Option<&str>,
        node_name: &str,
        epoch: u64,
        pvc_uid: &str,
    ) -> Pod {
        let mut annotations =
            karpenter_annotations(self.config.karpenter_protect()).unwrap_or_default();
        annotations.insert(EPOCH_ANNOTATION.to_owned(), epoch.to_string());
        Pod {
            metadata: ObjectMeta {
                name: Some(hold_pod_name(computer)),
                namespace: Some(self.config.namespace().to_owned()),
                labels: Some(hold_labels(computer, space_id)),
                annotations: Some(annotations),
                owner_references: Some(vec![OwnerReference {
                    api_version: "v1".to_owned(),
                    kind: "PersistentVolumeClaim".to_owned(),
                    name: pvc_name(computer),
                    uid: pvc_uid.to_owned(),
                    ..OwnerReference::default()
                }]),
                ..ObjectMeta::default()
            },
            spec: Some(PodSpec {
                affinity: Some(Affinity {
                    node_affinity: Some(NodeAffinity {
                        required_during_scheduling_ignored_during_execution: Some(NodeSelector {
                            node_selector_terms: vec![NodeSelectorTerm {
                                match_expressions: Some(vec![NodeSelectorRequirement {
                                    key: "kubernetes.io/hostname".to_owned(),
                                    operator: "In".to_owned(),
                                    values: Some(vec![node_name.to_owned()]),
                                }]),
                                ..NodeSelectorTerm::default()
                            }],
                        }),
                        ..NodeAffinity::default()
                    }),
                    ..Affinity::default()
                }),
                automount_service_account_token: Some(false),
                containers: vec![Container {
                    name: "hold".to_owned(),
                    image: Some(self.config.hold_image().to_owned()),
                    image_pull_policy: Some("IfNotPresent".to_owned()),
                    resources: Some(hold_resource_requirements()),
                    security_context: Some(SecurityContext {
                        run_as_user: Some(65535),
                        run_as_group: Some(65535),
                        ..container_security_context()
                    }),
                    ..Container::default()
                }],
                restart_policy: Some("Always".to_owned()),
                security_context: Some(PodSecurityContext {
                    fs_group: None,
                    fs_group_change_policy: None,
                    run_as_user: Some(65535),
                    run_as_group: Some(65535),
                    ..pod_security_context()
                }),
                termination_grace_period_seconds: Some(0),
                tolerations: self.config.karpenter_protect().then(karpenter_tolerations),
                ..PodSpec::default()
            }),
            status: None,
        }
    }
}

/// The Worker Pod resource boundary.
///
/// Requests keep every Worker in the `Burstable` QoS class instead of
/// `BestEffort`, and limits cap CPU, memory, and ephemeral storage so one
/// tenant cannot exhaust a node. The memory-backed `/tmp` and `/dev/shm`
/// emptyDirs count inside the memory limit. Every resource carries an
/// explicit request and limit, so the namespace LimitRange's `defaultRequest`
/// never fills a managed Pod and can never push a request above its limit.
pub(super) fn worker_resource_requirements(config: &Config) -> ResourceRequirements {
    ResourceRequirements {
        claims: None,
        requests: Some(BTreeMap::from([
            (
                "cpu".to_owned(),
                Quantity(config.worker_cpu_request().to_owned()),
            ),
            (
                "memory".to_owned(),
                Quantity(config.worker_memory_request().to_owned()),
            ),
            (
                "ephemeral-storage".to_owned(),
                Quantity(config.worker_ephemeral_storage_limit().to_owned()),
            ),
        ])),
        limits: Some(BTreeMap::from([
            (
                "cpu".to_owned(),
                Quantity(config.worker_cpu_limit().to_owned()),
            ),
            (
                "memory".to_owned(),
                Quantity(config.worker_memory_limit().to_owned()),
            ),
            (
                "ephemeral-storage".to_owned(),
                Quantity(config.worker_ephemeral_storage_limit().to_owned()),
            ),
        ])),
    }
}

/// The cleanup Job resource boundary.
///
/// A reset only deletes entries under `/workspace`, so its Job must not
/// reserve a Worker-sized scheduling slot. It also sets every request and
/// limit explicitly so the LimitRange defaults never participate.
pub(super) fn cleanup_resource_requirements() -> ResourceRequirements {
    ResourceRequirements {
        claims: None,
        requests: Some(BTreeMap::from([
            ("cpu".to_owned(), Quantity("50m".to_owned())),
            ("memory".to_owned(), Quantity("64Mi".to_owned())),
            ("ephemeral-storage".to_owned(), Quantity("128Mi".to_owned())),
        ])),
        limits: Some(BTreeMap::from([
            ("cpu".to_owned(), Quantity("200m".to_owned())),
            ("memory".to_owned(), Quantity("128Mi".to_owned())),
            ("ephemeral-storage".to_owned(), Quantity("128Mi".to_owned())),
        ])),
    }
}

/// Builds the installer init container, binary volume(s), and Worker mount.
///
/// The installer runs from the trusted Worker binary image with the same
/// non-root security context as the Worker. Its target is a 64Mi
/// memory-backed emptyDir that the Worker mounts read-only. Image-volume mode
/// also mounts the trusted image's `bin` subpath read-only at
/// `/opt/neha/source` for the installer to copy.
fn worker_bin_injection(injection: &WorkerInjection) -> (Container, Vec<Volume>, VolumeMount) {
    let mut installer_mounts = vec![VolumeMount {
        name: WORKER_BIN_NAME.to_owned(),
        mount_path: worker_bin::MOUNT.to_owned(),
        read_only: Some(false),
        ..VolumeMount::default()
    }];
    let mut installer_args = vec![worker_bin::INSTALL.to_owned(), worker_bin::MOUNT.to_owned()];
    let mut volumes = Vec::new();
    if injection.mode == WorkerInjectMode::ImageVolume {
        installer_args.push(worker_bin::SOURCE.to_owned());
        installer_mounts.push(VolumeMount {
            name: WORKER_BIN_IMAGE_VOLUME.to_owned(),
            mount_path: worker_bin::SOURCE.to_owned(),
            sub_path: Some("bin".to_owned()),
            read_only: Some(true),
            ..VolumeMount::default()
        });
        volumes.push(Volume {
            name: WORKER_BIN_IMAGE_VOLUME.to_owned(),
            image: Some(ImageVolumeSource {
                pull_policy: Some("IfNotPresent".to_owned()),
                reference: Some(injection.image.clone()),
            }),
            ..Volume::default()
        });
    }
    volumes.push(Volume {
        name: WORKER_BIN_NAME.to_owned(),
        empty_dir: Some(EmptyDirVolumeSource {
            medium: Some("Memory".to_owned()),
            size_limit: Some(Quantity("64Mi".to_owned())),
        }),
        ..Volume::default()
    });
    let installer = Container {
        name: WORKER_BIN_NAME.to_owned(),
        image: Some(injection.image.clone()),
        image_pull_policy: Some("IfNotPresent".to_owned()),
        command: Some(vec![worker_bin::IMAGE.to_owned()]),
        args: Some(installer_args),
        resources: Some(cleanup_resource_requirements()),
        security_context: Some(container_security_context()),
        volume_mounts: Some(installer_mounts),
        ..Container::default()
    };
    let worker_mount = VolumeMount {
        name: WORKER_BIN_NAME.to_owned(),
        mount_path: worker_bin::MOUNT.to_owned(),
        read_only: Some(true),
        ..VolumeMount::default()
    };
    (installer, volumes, worker_mount)
}

/// The transfer Job resource boundary.
///
/// Archive and restore stream one tar.gz through the Worker image, so they get
/// a light independent reservation instead of a Worker-sized slot: 100m CPU
/// and 128Mi memory requested, at most 1 CPU and 1Gi memory, with 128Mi
/// ephemeral-storage requested and the LimitRange ceiling of 1Gi as the limit.
/// Every resource sets both a request and a limit so the namespace LimitRange
/// defaults never apply and no request can exceed its own limit.
pub(super) fn transfer_resource_requirements() -> ResourceRequirements {
    ResourceRequirements {
        claims: None,
        requests: Some(BTreeMap::from([
            ("cpu".to_owned(), Quantity(TRANSFER_CPU_REQUEST.to_owned())),
            (
                "memory".to_owned(),
                Quantity(TRANSFER_MEMORY_REQUEST.to_owned()),
            ),
            (
                "ephemeral-storage".to_owned(),
                Quantity(TRANSFER_EPHEMERAL_STORAGE_REQUEST.to_owned()),
            ),
        ])),
        limits: Some(BTreeMap::from([
            ("cpu".to_owned(), Quantity(TRANSFER_CPU_LIMIT.to_owned())),
            (
                "memory".to_owned(),
                Quantity(TRANSFER_MEMORY_LIMIT.to_owned()),
            ),
            (
                "ephemeral-storage".to_owned(),
                Quantity(TRANSFER_EPHEMERAL_STORAGE_LIMIT.to_owned()),
            ),
        ])),
    }
}

/// The Hold Pod resource boundary.
///
/// Both requests and limits are explicit: the namespace LimitRange defaults
/// (2 CPU / 2Gi memory) would otherwise be injected into a Pod that only needs
/// to occupy a node slot.
fn hold_resource_requirements() -> ResourceRequirements {
    ResourceRequirements {
        claims: None,
        requests: Some(BTreeMap::from([
            ("cpu".to_owned(), Quantity("10m".to_owned())),
            ("memory".to_owned(), Quantity("16Mi".to_owned())),
            ("ephemeral-storage".to_owned(), Quantity("16Mi".to_owned())),
        ])),
        limits: Some(BTreeMap::from([
            ("cpu".to_owned(), Quantity("50m".to_owned())),
            ("memory".to_owned(), Quantity("32Mi".to_owned())),
            ("ephemeral-storage".to_owned(), Quantity("32Mi".to_owned())),
        ])),
    }
}

/// Karpenter's opt-out annotation for a protected Pod or Job template.
fn karpenter_annotations(enabled: bool) -> Option<BTreeMap<String, String>> {
    enabled.then(|| {
        BTreeMap::from([(
            KARPENTER_DO_NOT_DISRUPT_ANNOTATION.to_owned(),
            "true".to_owned(),
        )])
    })
}

/// Tolerations that let protected Pods run on a cordoned or disrupting node.
fn karpenter_tolerations() -> Vec<Toleration> {
    [KARPENTER_UNSCHEDULABLE_TAINT, KARPENTER_DISRUPTED_TAINT]
        .into_iter()
        .map(|key| Toleration {
            key: Some(key.to_owned()),
            operator: Some("Exists".to_owned()),
            effect: Some("NoSchedule".to_owned()),
            ..Toleration::default()
        })
        .collect()
}

pub(super) fn worker_environment(
    computer: &str,
    public_host: &str,
    space_url: &str,
    orphan_disconnect_seconds: Option<u64>,
    egress_proxy: Option<&str>,
    configured_no_proxy: &[String],
) -> Vec<EnvVar> {
    let mut environment = vec![
        EnvVar {
            name: "NEHA_WORKER_SPACE_URL".to_owned(),
            value: Some(space_url.to_owned()),
            ..EnvVar::default()
        },
        EnvVar {
            name: "NEHA_SPACE_URL".to_owned(),
            value: Some(space_url.to_owned()),
            ..EnvVar::default()
        },
        EnvVar {
            name: "NEHA_WORKER_HOST".to_owned(),
            value: Some(public_host.to_owned()),
            ..EnvVar::default()
        },
        EnvVar {
            name: "NEHA_PUBLIC_HOST".to_owned(),
            value: Some(public_host.to_owned()),
            ..EnvVar::default()
        },
        EnvVar {
            name: "NEHA_WORKER_COMPUTER".to_owned(),
            value: Some(computer.to_owned()),
            ..EnvVar::default()
        },
        EnvVar {
            name: "NEHA_WORKER_TOKEN".to_owned(),
            value: None,
            value_from: Some(EnvVarSource {
                secret_key_ref: Some(SecretKeySelector {
                    name: secret_name(computer),
                    key: "token".to_owned(),
                    optional: None,
                }),
                ..EnvVarSource::default()
            }),
        },
        EnvVar {
            name: "NEHA_WORKER_WORKING_DIR".to_owned(),
            value: Some("/workspace".to_owned()),
            ..EnvVar::default()
        },
    ];
    if let Some(seconds) = orphan_disconnect_seconds {
        environment.push(EnvVar {
            name: WORKER_ORPHAN_DISCONNECT_ENV.to_owned(),
            value: Some(seconds.to_string()),
            ..EnvVar::default()
        });
    }
    if let Some(proxy) = egress_proxy
        .map(str::trim)
        .filter(|proxy| !proxy.is_empty())
    {
        for name in ["HTTP_PROXY", "HTTPS_PROXY", "http_proxy", "https_proxy"] {
            environment.push(EnvVar {
                name: name.to_owned(),
                value: Some(proxy.to_owned()),
                ..EnvVar::default()
            });
        }
        let no_proxy = worker_no_proxy(space_url, configured_no_proxy);
        for name in ["NO_PROXY", "no_proxy"] {
            environment.push(EnvVar {
                name: name.to_owned(),
                value: Some(no_proxy.clone()),
                ..EnvVar::default()
            });
        }
    }
    environment
}

/// Builds the `NO_PROXY` bypass list for ordinary Worker Pods.
///
/// The loopback names, the in-cluster Gateway host (with any IPv6 brackets
/// stripped), and the configured entries are merged without duplicates while
/// keeping their first-seen order.
pub(super) fn worker_no_proxy(space_url: &str, configured: &[String]) -> String {
    let mut entries: Vec<String> = Vec::new();
    let mut push = |entry: &str| {
        if !entry.is_empty() && !entries.iter().any(|existing| existing == entry) {
            entries.push(entry.to_owned());
        }
    };
    for loopback in ["localhost", "127.0.0.1", "::1"] {
        push(loopback);
    }
    if let Some(host) = url::Url::parse(space_url)
        .ok()
        .and_then(|parsed| parsed.host_str().map(str::to_owned))
    {
        push(host.trim_matches(['[', ']']));
    }
    for entry in configured {
        push(entry.trim());
    }
    entries.join(",")
}

fn container_security_context() -> SecurityContext {
    SecurityContext {
        allow_privilege_escalation: Some(false),
        capabilities: Some(Capabilities {
            add: None,
            drop: Some(vec!["ALL".to_owned()]),
        }),
        privileged: Some(false),
        read_only_root_filesystem: Some(true),
        run_as_group: Some(10001),
        run_as_non_root: Some(true),
        run_as_user: Some(10001),
        ..SecurityContext::default()
    }
}

fn pod_security_context() -> PodSecurityContext {
    PodSecurityContext {
        fs_group: Some(10001),
        // Repair the volume root's fsGroup only on mismatch, not on every wake.
        fs_group_change_policy: Some("OnRootMismatch".to_owned()),
        run_as_group: Some(10001),
        run_as_non_root: Some(true),
        run_as_user: Some(10001),
        seccomp_profile: Some(SeccompProfile {
            type_: "RuntimeDefault".to_owned(),
            localhost_profile: None,
        }),
        ..PodSecurityContext::default()
    }
}
