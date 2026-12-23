# Hosted Worker

## Why

In Hosted Deployments, Bots need real Linux environments with files, browsers, and toolchains without sharing a host filesystem with the Space or other tenants. Hosted Workers run each Hosted Computer inside an isolated container or Kubernetes Pod managed by a dedicated Supervisor.

## Why this way

- **Supervisor separation**: Splitting Worker lifecycle into a narrow Supervisor (`Docker` for Standalone, `Kubernetes` for Cluster) keeps container and cluster privileges strictly out of the Space process.
- **Scale to zero with durable working directories**: Idle Workers sleep automatically while preserving each working directory's volume, waking on demand when the next Run needs the Computer. A working directory silent past the deployment's archive window is archived to the object store and its volume released; the next wake restores it before the Bot continues.
- **Archive before release**: A working directory is archived and verified before its volume is deleted. A failed archive or restore leaves the existing working directory intact or fails the wake closed, so storage savings never cost data.
- **Background work is bounded**: A background process counts as active work while it runs, so scale-to-zero waits for it. Two limits bound it: a maximum lifetime, and an unwatched idle limit that ends a forgotten development server before it can bill without bound.
- **Admission before waking**: Hosted Compute checks Deployment credit and Member quotas before starting a Worker and drains running Workers cleanly without destroying a working directory's files if budget runs out.
- **Bounded active capacity with fair queueing**: A deployment can cap concurrently active Hosted Workers and first sleep hot-idle Workers, never active work or a watched Screen. When full, it queues interactive work ahead of unattended work and rotates fairly across owners.

## Principles

- **Hardened isolation by default**: Workers run non-root with dropped capabilities, isolated namespaces, no direct access to Space databases or secrets, and strictly fenced outbound access.
- **Epoch-fenced lifecycle**: Every Supervisor mutation checks the Space's monotonic fencing epoch so stale owners cannot stop or resurrect newer Workers. Purging a Space leaves a durable tombstone blocking delayed recreation.
- **Space never touches Worker disks directly**: All file exchange crosses the authenticated Computer channel or Bot CLI rather than mounting Worker storage into the Space.
- **Zero credential crossing**: The Supervisor holds no object-store credentials. Only the Space signs single-object upload and download requests; a short-lived transfer Job receives them through a one-shot Secret, never through Pod arguments, environment variables, or volume annotations.
- **Graceful upgrades and resets**: Running Workers finish live work before picking up new Worker images on cold start. A working directory reset runs only when no Run is active or queued.
- **Background limits hold on both ends**: The Worker enforces the lifetime and idle limits even while its channel is down. The Space enforces them again from the process's expiry, so a lost channel cannot turn a forgotten process into an unbounded bill.

## Gaps

- Purged-Space epoch tombstones in Kubernetes are retained indefinitely until safe cross-store reclamation is implemented.

## User stories

- [S1 · Tell the Bot, and it gets done](../USER-STORIES.md#s1--tell-the-bot-and-it-gets-done)
- [S4 · A Bot on every machine I own](../USER-STORIES.md#s4--a-bot-on-every-machine-i-own)
- [S7 · Build a product through your Bot](../USER-STORIES.md#s7--build-a-product-through-your-bot)
