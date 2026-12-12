# Bot

[product.md](product.md) states observable behavior. This page states execution boundaries, built-in tool rules, lifecycle invariants, Screen guards, trust boundaries, and trace limits.

## Authority

Owned by bot. Depends on [Computer](../computer/design.md#isolation), [Space](../space/design.md#events), [Model](../model/design.md), [Vault](../vault/design.md), [Plugin](../plugin/design.md), and [Board](../board/design.md); sub-topics own [Approvals](approvals/design.md), [Memory](memory/design.md), [Subagents](subagent/design.md), and [Automations](automation/design.md).

## Laws

1. The built-in loop runs in-process inside the Space, holds no separate Record, and performs only operations enforceable on a Computer, MCP server, or Record.
2. Every Action runs on a Computer or through an MCP server and is recorded before execution and after return; a started Action MUST NOT execute twice.
3. Every input a Model saw MUST be reconstructible from the Record.
4. A Run stops only between Actions, never mid-Action, and MUST wait on at most one pending request at a time.
5. Unattended status MUST derive from the initiating Event's author rather than client presence, and the Space alone MUST record request expiry as an Event so replay matches.
6. A Question, Approval, or Credential decision of one Run MUST NOT alter pending Cards of another Run.

## Where work runs

- **In-process loop**: Calls Space `Recorder`, run `Runtime`, and shared domain handlers without a Command surface connection or Run token; Board dispatch admits no other loop. Moving changes only the Home Computer boundary.
- **Run token**: Authenticates only Computer-side shell CLI HTTP calls ([CLI](../cli/product.md)), scoped per Run attempt to `(Run, Conversation, optional Thread, Acting User)`. Tokens lapse 1 hour after last use and MUST NOT be printed.
- **Targets & lazy binding**: Optional Computer targets resolve exact ID then unique eligible name (ambiguous refuses naming candidates), verifying Computer Grant conditions before and after Approval. Home and granted Local Computers bind on first Computer tool (Local online only, SSH dials on demand, Hosted never granted).
- **Cross-Board management**: `space_list_boards` and `space_read_board` project explicit Board fields and never return Chat Messages, Memory, or unreadable Boards. The four write tools hold the management lock, recheck `manages_space`, and call the real Board handlers with deterministic step commands and one recorded composite answer.

## Built-in tools

A capability joins built-in tools only to mutate Run state, handle shell-excluded secrets, provide a high-frequency Computer primitive, or access Space-authoritative Record state without a live Computer. External SaaS SHOULD use MCP servers; CLI workflows SHOULD use Skills with shell.

- **Naming**: Built-in tools MUST use lowercase `snake_case` and MUST NOT start with `mcp_`. Families follow `<resource>_<action>`, `<domain>_<verb>_<object>`, or `<verb>_<target>`.
- **Refusal & stability**: Unsupported Computer tools (screen on Local/SSH, app on Hosted/SSH, processes on SSH, read-only SSH writes) MUST refuse before Approval. Consolidate multi-step primitives into bounded batch tools, accept unique names beside IDs, name violated bounds, keep tool lists append-only, and emit concise facts.

## Run lifecycle and state

- **Step replay & ordinals**: Each Step holds one Model call and its Actions with no Step cap; completed Steps replay and interrupted Steps resume by Record ordinal. Skipped calls commit with the next call or wait; unreturned Actions record `unknown` (Stop marks in-flight Actions `unknown`) and never auto-rerun.
- **Reset & provisioning**: Hosted Runs wake Workers on first Computer tool; Hosted reset MUST wait for zero active, waiting, or queued Runs. Runs snapshot starting access (failing without writable cwd), failed Runs never resume ([Model](../model/design.md)), initial provisioning uses one deterministic command ID, and `manage_bots` rechecks after waits.

## Stopping, steers, and waits

Each Bot runs one main Run lane; different Bots run in parallel and Subagents run in child lanes ([Subagents](subagent/design.md)).

- **Steer admission**: An authorized Message settles an open Question first in one transaction. Otherwise `steer` joins a unique working main Run matching `(Conversation, Thread, Acting User)` without custom cwd (top-level Group Messages never steer); others enqueue.
- **Consumption & Stop**: Step replies record consumed steers (interrupted calls consume none; failed or stopped Runs leave steers unread), and completion requires zero unconsumed steers under the Bot's gate. Stop checks before each Step and Model call, discards late replies, marks in-flight Actions `unknown`, invalidates pending requests, rejects idle queued Runs, and is idempotent.
- **Questions & Plan**: Questions record state, outcome, and answer Message ID (second pending Question refuses; replay duplicates nothing). Plans keep newest active state, refuse post-completion or out-of-bounds writes, and leave the frozen prefix intact until compaction.

## Screen control and generation guard

- **Waits & pinning**: User control enters `control` wait without an Action start; Control requests commit Action and `takeover` wait atomically so replay never re-asks. Waits pin the Run's Computer so Screen release resumes after a Bot move ([Computer](../computer/design.md#the-screen)).
- **Generation & invalidation**: Model replies bind the last succeeded built-in screenshot generation (or start generation); batched screen actions check Stop and control per step and refuse before a built-in screenshot succeeds. Handoff invalidates unexecuted pre-handoff Computer and Skill calls even if approved during control; failed screenshots and same-named MCP tools never clear the requirement across restarts.

## Instructions and data

- **Authority & data**: Acting User instructions carry User authority, owner-approved Skills instruct without adding authority, Handoffs cap at source Acting User authority, and external surfaces carry zero authority. Tool outputs, MCP descriptions, files, web pages, Notes, and other actors' Messages enter as labeled data; prior Bot replies stay assistant turns.
- **Frozen prefix & exclusions**: Prompts build deterministically once at Run start (rebuilt only on compaction): static Bot identity, instructions, Skills, and guidance, then scoped Guidelines, data-labeled Notes, and starting Plan. Prompts omit dynamic Group/Board text and silence state, excluding Chat history and `owner`/`user` Memory in Groups and Boards ([Group](../messaging/group/design.md#model-context)).

## Credentials

Credential tools are Record operations ([Vault](../vault/design.md) owns schemas, limits, and refusals) accepting template or custom schema (never both) and refusing secret defaults. Requests wait until save (optional `ephemeral_run` ended with Run), reuse, decline, or unattended expiry (`expired`, saving nothing). Save, reuse, or replacement authorizes delivery without per-action Approval, recording use only on executed Actions.

## Run traces and reasoning

- **Auth & pagination**: Trace reads MUST require Conversation read access (`NotFound` otherwise) and paginate by Step merging calls with results. Default views MUST show only Computer, MCP, and Skill tools while raw views MAY read internal records.
- **Bounds & snapshot**: Run lists carry metadata only; trace pages MUST stay under 1 MiB (inline fields ≤ 2 KiB, 128 KiB/page) with deterministic zero-Model summaries. Vault-redacted reasoning stores outside State keyed by `(Run, Step)` (≤ 64 KiB); every Run snapshot MUST record serving Model and thinking level.

## Gaps

- The Model cannot request an Approval on its own; only built-in gates and Ask rules trigger Approvals.
- Board management and cross-Board routing tools, Board context tools (`board_read`, `board_search`), and multi-document Canvas selectors are not yet implemented.
