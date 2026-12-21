# Cluster

## Why

A single-process Standalone deployment fits a personal server or small team. Multi-Space Hosting needs horizontal scaling, zero-downtime rolling upgrades, and replica fault isolation without changing how a Space behaves.

## Why this way

- **Single-writer Space ownership**: One live owner per Space—coordinated by a database lease with monotonic fencing—avoids distributed write conflicts. Meanwhile, stateless replicas serve many Spaces in parallel.
- **Stateless Pods and externalized state**: Keeping durable state in PostgreSQL and object storage lets any replica activate or passivate a Space on demand. Idle Spaces sleep and recover cleanly after Pod crashes.
- **Expand-and-contract rollouts**: Separating additive schema expansion from later cleanup lets rolling upgrades keep old and new replicas serving concurrently without downtime.

## Principles

- **Zero split-brain writes**: Every Space write and Worker mutation MUST be fenced by the owning lease epoch so a stalled or partitioned Pod can never overwrite a newer owner.
- **Fail-closed self-fencing**: A Pod that loses heartbeat renewal fences itself locally rather than continuing to serve stale state.
- **Cold Spaces wake cleanly**: Scheduled Automations, incoming requests, and Gateway traffic activate sleeping Spaces on demand without scanning full event histories on startup.
- **Irreversible Space purge**: Once a Space is purged, durable tombstones MUST prevent delayed requests from resurrecting its Workers or storage.
- **Public Pages route by Space id**: Public Pages use an origin outside the root domain and Space wildcard; `/p/<space_id>/<token>` names the owning Space without a cross-database token index.

## User stories

- [S2 · Runs on its own schedule](../USER-STORIES.md#s2--runs-on-its-own-schedule)
- [S4 · A Bot on every machine I own](../USER-STORIES.md#s4--a-bot-on-every-machine-i-own)
