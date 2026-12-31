# Feature lifecycle

Use this guide when proposing a new feature, splitting unfinished work across pull requests, or changing a feature flag. Runtime configuration and CLI usage live in [docs/features.md](../docs/features.md); the authoritative registry lives in [crates/neha/src/flags.rs](../crates/neha/src/flags.rs).

## Product discussion output

Before finalizing a feature proposal or implementation plan, explicitly state:

1. **Rollout stage** — one of `GA`, `Wip`, `Labs(User)`, `Labs(Space)`, or `Ops`, with a one-sentence rationale.
2. **Off-state boundary** (for any flagged feature) — what stays hidden or refused when off, how open views, active voice conversations, or in-flight work unwind on disable, and how prior history stays readable.
3. **Exit criterion** (for `Wip` and `Labs`) — the concrete condition to promote to the next stage or remove the flag, plus a `review_by` (`YYYY.MM`) date.

Treat `GA` as the default. Propose a flag only when the feature meets one of the stage criteria below; every flag adds branching and test debt.

## Stage selection

| Stage | Use when | Default | Visibility |
| --- | --- | --- | --- |
| `GA` | The feature is end-to-end complete and low-risk. | On (no flag) | Everyone. |
| `Wip` | The feature is unfinished and lands across multiple pull requests on `main`. | Off | Hidden from Users; enabled only by Deployment config or env. |
| `Labs(User)` | The feature is complete end to end, carries real defect or environment-instability risk, and isolates per User. | Off | Opt-in per User in **Settings → Experimental features** and CLI. |
| `Labs(Space)` | Same risk bar as `Labs(User)`, and the capability inherently affects every Member in a Space. | Off | Opt-in by Space Owner or Admin in **Settings → Experimental features**; read-only for other Members. |
| `Ops` | Long-lived Deployment or external Chat channel policy controlled by the Operator. | Per flag | Controlled only by Deployment config or env; never shown as experimental. |

### `Labs` entry bar

A feature qualifies for `Labs` only when all four conditions hold:

- **Complete end to end**: a User who turns it on gets a working flow with user docs. Keep half-built work in `Wip`, never in `Labs`.
- **Unrelaxed quality bar**: experimental status relaxes only the product-stability commitment; engineering, security, testing, and documentation standards stay unchanged.
- **Safe off-state**: turning the flag off leaves zero broken state, unwinds open views or active feature work cleanly, and keeps prior history and Records readable.
- **Honest scope**: default to `Labs(User)` so early adopters try a feature without affecting other Members in the same Space. Choose `Labs(Space)` only when single-User isolation is impossible.

## Implementation and retirement

- **One registry**: declare every Deployment- or Space-scoped toggle as a `FeatureFlag` variant in [crates/neha/src/flags.rs](../crates/neha/src/flags.rs) and check only the typed variant at Rust call sites; device-local shell labs stay in their client shell. Promoting `Wip` to `Labs` updates registry metadata, `LAB_COPY`, and [docs/features.md](../docs/features.md) while leaving Rust business logic untouched.
- **Stage-free keys**: name each flag key after the capability, never starting with `wip`, `exp`, `experimental`, `lab`, or `labs` (enforced by `neha::flags` tests), so promotion keeps the key and existing configuration intact.
- **Fail-closed gating**: enforce the flag at both the server boundary (HTTP, WS, command, and tool dispatch) and client entry points. On the client, `isFeatureEnabled` treats missing or disabled keys as `false`; on the server, `Wip` and `Labs` flags default to `false` (enforced by `neha::flags` tests).
- **Localized `Labs` copy**: register every `Labs` flag in [ui/src/shared/lib/flags/index.ts](../ui/src/shared/lib/flags/index.ts) (`LAB_COPY`) with EN and ZH strings; unregistered keys stay hidden so raw identifiers never surface in Settings.
- **Clean retirement**: when a feature graduates to `GA` or is abandoned, delete its `FeatureFlag` variant so the Rust compiler locates every Rust branch. Remove client gates, `LAB_COPY`, EN and ZH `settings.labs.*` copy, and [docs/features.md](../docs/features.md) entries explicitly by searching the flag key, because wire payloads carry string keys and stale client checks fail closed. Historical `labs_overrides` rows and production config entries for retired keys stay harmless automatically.
