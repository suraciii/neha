# Approvals

[product.md](product.md) states observable behavior. This page states rule evaluation, Auto review, taint reconstruction, Space management guards, and replay invariants.

## Authority

Owned by bot. Depends on [Space](../../space/design.md#events), [Computer](../../computer/design.md#isolation), and [Vault](../../vault/design.md).

## Laws

1. Path normalization, prefix matching, and ambiguity detection MUST be deterministic and fail closed whenever an Ask rule exists for that tool.
2. Auto review MUST scrub every input field before clipping and MUST recheck approval mode and Ask rules before running an allowed call.
3. Unified taint state MUST reconstruct from external Actions, Watcher triggers, Subagent deliveries or detail reads, continuation history, and external `read_history(call_id)` reads, failing closed on missing or unreadable rows.
4. Every Space management write MUST execute through shared `CommandPlane` handlers with a deterministic command ID and parameter fingerprint so replay never re-runs it.
5. Approval decisions MUST bind to the waiting Action by Run, Step, call ordinal, and sealed target snapshot (including SSH settings digest) so replay never re-runs or redirects an Action.

## Rule evaluation

Rules bind one tool and optional scope (Computer rules bind one Computer; legacy rules cover Home only).

- **Precedence**: Read-only SSH exec/write refuses first; non-overridable gates evaluate before rules, while explicit Ask rules still apply alongside them.
- **Ambiguity & tie-break**: Ambiguous shell syntax or unnormalizable/escaping paths fail closed whenever any Ask rule exists for that tool, else using the default gate. Otherwise the longest normalized prefix wins (Ask wins ties); MCP falls back to cross-Bot Allows for `(User, server, tool)`.
- **Scope & cleanup**: `Always allow` derives the narrowest storable scope and refuses non-lasting or unrepresentable gates. Non-ambiguous `Always allow` removes a triggering Ask rule it covers; prefixed Allows never cover tool-only Asks.
- **Recheck & sealing**: Before dispatch, Space MUST recheck Acting User authority, Bot access, Computer Grants, and reach. SSH and transfer cards seal resolved Computer IDs and SSH settings digests so concurrent edits cannot redirect execution.
- **Undoability & fencing**: Unjudged Actions MUST NOT claim unknown undoability, and MCP tools MUST NEVER alias built-in tools, cautions, or screen rules. Out-of-range file writes ask when locatable, shell enforces the fence, full access requires current owner consent, and unstorable folder grants refuse.

## Auto review and tainting

- **Configuration**: Operator configures review Model by ID or name (ties prefer Space default, then lowest ID) and `review_timeout` (`1s–30s`, default `10s`). Invalid config refuses startup; unusable or Personal Models degrade silently to Standard.
- **Taint & trusted MCP**: Taint scans external Actions, Watchers, external `read_history(call_id)`, `consumed_deliveries` (child's durable `tainted` bit), Subagent details, and continuations from Store if evicted. Missing or unreadable rows fail closed; one succeeded call trusts that MCP server for read-only calls (`readOnlyHint` + read name; Ask wins).
- **Scrubbing & verdict**: Inputs mask sensitive patterns and pass one Vault scrub before clipping (keeping head, tail, and URLs), wrapping User requests in a dynamic `<`/`>` fence. Review requires one-line `{decision, reason}` JSON and rechecks approval mode and Ask rules before allowing.

## Space management and replay

- **CommandPlane**: A Space management write records its Action, and a write that asks records a `SpaceManagement` Approval before invoking `CommandPlane` with deterministic command ID and fingerprint. A composed Board write records its composite answer so lost-finish recovery reads it idempotently.
- **Dual guards**: Handler and projection MUST refuse `lasting=true` on restricted, tainted, or Unattended cards, and a rule command MUST refuse an Allow rule for a boundary management tool. Both layers restrict Group/Board audience to Acting User or owner, and read projections MUST omit private Messages, Memory, Vault, MCP secrets, and unreadable Boards.
- **Rule scope**: An Allow rule for a mixed management tool covers its routine calls only. A call that writes a Grant or adds a person asks once and no Allow rule covers it.
- **Binding & recovery**: Approvals bind `(target, Step, ordinal, skipped calls, sealed snapshot)`; `Allow` replays finished calls without re-running, and `Deny` blocks identical repeats (denied Watchers end silently). Undecided Approvals survive restarts while decided or expired ones resume from the Record.
