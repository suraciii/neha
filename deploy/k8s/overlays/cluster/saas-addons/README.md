# Optional cold-start add-ons

These manifests accelerate Worker cold starts on the Cluster overlay. They are
not part of the default `cluster` or `cluster-single` render.

## Contents

| Manifest | Purpose |
| --- | --- |
| `worker-image-prepull.yaml` | DaemonSet that pulls `NEHA_WORKER_IMAGE` on node join with `/bin/sleep infinity` |
| `worker-overprovision.yaml` | Low-priority `PriorityClass` (`-10`) and `pause` Deployment that holds warm Worker capacity |

Every Pod runs in `neha-workers`, satisfies Pod Security `restricted`, writes
all requests and limits explicitly inside the `neha-worker-limits` LimitRange,
and carries no `neha.worker=1` label. The prepull Pod needs no network (kubelet
pulls the image); the pause Pod needs no network either.

## Apply

Apply after the Cluster overlay, or add the directory to a deployment-owned
kustomization:

```bash
kubectl apply -k deploy/k8s/overlays/cluster/saas-addons
```

```yaml
apiVersion: kustomize.config.k8s.io/v1beta1
kind: Kustomization
resources:
  - deploy/k8s/overlays/cluster
  - deploy/k8s/overlays/cluster/saas-addons
```

## Configuration

- **Worker image**: `kustomization.yaml` rewrites `neha-worker` to the same
  `registry.example.com/neha/neha-worker:dev` image that
  `overlays/cluster/supervisor-patch.yaml` and `space-patch.yaml` pass as
  `NEHA_WORKER_IMAGE`. Update both places together.
- **Overprovision size**: each placeholder requests one Worker slot
  (`NEHA_WORKER_CPU_REQUEST` `250m`, `NEHA_WORKER_MEMORY_REQUEST` `512Mi`,
  `NEHA_WORKER_EPHEMERAL_STORAGE_LIMIT` `1Gi`). Set `replicas` to 10-20% of
  the node pool's Worker slot capacity. Revisit `replicas` and the placeholder
  requests whenever the Supervisor's `NEHA_WORKER_*` values change.
- **Node pool**: add the Worker node pool's `nodeSelector` and taint
  tolerations to both Pod templates. Without a selector, the add-ons schedule
  on every node.
- **Pause image**: `registry.k8s.io/pause:3.10`; replace it with a mirrored
  image in an air-gapped cluster.
- **Sandbox overhead**: for Kata Containers or gVisor, set the placeholder's
  `runtimeClassName` to the value of `NEHA_WORKER_RUNTIME_CLASS` so the scheduler
  reserves the same overhead for both. See
  [Sandbox runtime sizing](../../../../../docs/cluster.md#sandbox-runtime-sizing).

`deploy/k8s/tests/audit.py` verifies the add-ons against the Cluster Manager's
Worker image, LimitRange, Pod Security `restricted`, and no-`neha.worker` label.
