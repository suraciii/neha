# Bot

[product.md](product.md) states observable Bot behavior. This page states execution boundaries, built-in tool policy, loop state, Step replay, waiting and Screen guards, and trace limits.

## Authority

Owned by bot. The built-in loop runs in-process inside the Space, depending on [Computer](../computer/design.md#isolation), [Space](../space/design.md#events), [Model](../model/design.md), [Vault](../vault/design.md), [Plugin](../plugin/design.md), and [Board](../board/design.md). Only the Bot's Computer-side shell CLI uses a Run token over HTTP ([CLI](../cli/product.md)).

Sub-topic designs own [Approvals](approvals/design.md), [Memory and history](memory/design.md), [Subagents](subagent/design.md), and [Automations](automation/design.md). [Group](../messaging/group/design.md#model-context) owns Group context and Canvas tools.

## Laws

1. The built-in loop runs in-process inside the Space, holds no separate Record, and performs only operations enforceable on a Computer, MCP server, or Record.
2. Every Action runs on a Computer or through an MCP server and is recorded before execution and after return; a started Action MUST NOT execute twice.
3. Every input a Model saw MUST be reconstructible from the Record.
4. A Run stops only between Actions, never mid-Action, and MUST wait on at most one pending request at a time.
5. Unattended status MUST derive from the initiating Event's author rather than client presence, and the Space alone MUST record request expiry as an Event so replay matches.
6. A Question, Approval, or Credential decision of one Run MUST NOT alter pending Cards of another Run.

## Where work runs

- **In-process loop**: Invokes Space `Recorder`, run `Runtime`, and shared domain handlers in-process without a Command surface connection or Run token. Every Bot runs it; Board dispatch admits no other.
- **Run token**: Serves only Computer-side shell CLI HTTP calls (`/api/bot/*` for `neha file get`, `neha chat send --file`, `neha page save`). One token per Run attempt scopes to `(Run, Conversation, optional Thread, Acting User)`, lapses 1 hour after its last authenticated call, and prompts forbid printing it.

| Operation class | Execution boundary |
| --- | --- |
| Shell, file, `process_*`, Skill script, `screenshot`, `screen_act` | Home or granted Computer; moving a Bot changes only its Home Computer boundary |
| MCP tools | Space calls the MCP server and records the scrubbed result |
| Memory, history, Group/Board context, `plan`, Vault, `handoff_to_bot`, `task_*`, `subagent_*`, `space_*`, `list_computers` | In-process Space Record operations or shared domain handlers |

- **Target resolution**: Runs resolve optional `computer` by exact ID first, then unique eligible name (ambiguous names MUST refuse naming candidates), checking the five Computer Grant conditions. Targets resolve before Approval and recheck after so revoked grants cannot run.
- **Lazy binding**: Home and granted Local Computers bind lazily on the first Computer tool rather than Run start. Local targets run only while online, SSH dials on demand, and Hosted Computers are never granted or woken as granted targets.
- **Composite & delegation calls**: `screen_act` runs 1–16 steps as one Action, checking Stop and Screen control before each step and stopping on first failure or handoff. `handoff_to_bot` enforces [Group routing](../messaging/group/design.md#address-and-route); `task_*` exposes create, list, release, and fail without claim or renew ([Board](../board/design.md)).

## Built-in tools

A capability joins built-in tools only to mutate Run state, handle shell-excluded secrets, provide a high-frequency Computer primitive, or read/write Space-authoritative Record state without a live Computer. External SaaS SHOULD use MCP servers; CLI workflows SHOULD use Skills with `shell`.

Built-in tool names MUST use lowercase `snake_case` and MUST NOT start with `mcp_`:

| Tool family | Pattern | Examples |
| --- | --- | --- |
| Single-resource family | `<resource>_<action>` | `automation_*`, `task_*`, `subagent_*`, `canvas_*`, `group_*`, `board_*`, `app_*` |
| Multi-resource domain | `<domain>_<verb>_<object>` | `space_*` |
| Turn-control or high-frequency primitive | `<verb>_<target>` | `read_file`, `ask_user`, `request_takeover`, `handoff_to_bot`, `request_credential`, `list_credentials`, `delete_credential`, `load_mcp_tools` |

- **Multi-Computer tools**: `list_computers` is a read-only Space tool asking and tainting nothing, reporting SSH status (`online`, `ready`, or `unreachable`) and read-only state. `transfer_file` (≤ 16 MiB) checks both ends, refuses writes to read-only SSH Computers, and asks once (SSH has no folder fence).
- **Managed process tools**: `process_start`, `process_read`, `process_write`, `process_stop`, and `process_list` manage processes or PTYs (start approves like `shell`, and Subagents MAY use all five). The other four ask no second card, except text-carrying `process_write` keeps `cross_computer_pivot` on granted Computers while signal-only writes ask nothing.
- **Capability refusal & ergonomics**: Tools a target Computer cannot serve (pixel screen tools on Local/SSH, app control on Hosted/SSH, managed processes on SSH) MUST refuse before Approval. Consolidate multi-step primitives into bounded batch tools, accept unique visible names alongside IDs, and name violated bounds or valid candidates on every refusal.
- **Cache stability**: A Run's declared tool list MUST be append-only across Steps so dynamic loads never reorder or remove prior declarations. Outputs MUST carry concise Model-readable facts without UI formatting.

## State

- **Record & per-Computer replay**: Record holds Runs, Steps, Actions, outputs, screenshot Blobs (beside Action results), and demonstrations (never credentials). `BotView.computer_access`, `RunAccess`, and `RuleView` scope per Computer (`BotUpdated`, `RunAccess`, `ActionStarted`); legacy Records without those fields replay onto Home Computer only.
- **Primary pointer**: User-authored `neha.user.primary_bot_set` (absent `bot` clears for legacy clients) keeps the newest owned Bot, drops on delete, and falls back to lowest owned Bot ID without an Event. Initial provisioning commits Bot, Chat, and pointer under one deterministic command ID so deletion never re-provisions.
- **`manage_bots` authority**: Defaults `false` (`true` on initial Bot); `manages_space(bot, acting)` (exists, flag on, owner is Acting User) gates offer, Approval, and execution, rechecked after waits. Authorized Runs append schemas and guidance once, unoffered calls refuse before dispatch, and payloads expose `manage_bots` only to `bot_management` readers.
- **Group subscriptions**: Per-`(Group, Bot)` (`mentions` default or `new_threads`), updated idempotently and applied after Group Grant checks (old `BotResponseMode` values remain readable for replay without driving routing). Silent successes write no Message, unread state, or Notification.

## Steps and actions

- **Step replay**: One Model call and its requested Actions per Step with no fixed Step cap. Completed Steps replay from the Record (including screenshot Blobs); interrupted Steps resume at the first unrecorded Action.
- **Ordinal indexing**: Calls index by Record ordinal, never Model-chosen IDs. Skipped calls commit with the next later call or wait so restarts preserve every position.
- **Unknown Actions**: Unreturned Actions record `unknown`; Stop marks in-flight Actions `unknown` before the stopped end. Unknown Actions never auto-rerun; the loop inspects Computer state or asks the User.

## Waiting and resuming

- **Offline Computers**: Textual Runs continue while a Local Computer is offline; Computer tools on offline Local Computers answer offline and resume approved actions once online. Hosted Runs wake their Worker on the first Computer tool.
- **Waits & reset**: Runs pause between Actions for Approvals, Questions, Credential requests, Screen waits, or offline Computers. Resetting a Hosted Computer MUST wait until zero Runs are queued, running, or waiting.
- **Access snapshot & failures**: Runs snapshot starting Computer access (legacy Runs resume conservatively with no grants or full access); Runs without a writable working directory MUST fail rather than resume. Failed Runs and Model streams never resume ([Model](../model/design.md)).

### Screen control and generation guard

- **Wait events**: User control writes `neha.run.waiting` (`control`, recording no Action start); `request_takeover` (required `reason` ≤ 1000 bytes) commits its answered action and `takeover` wait atomically so replay never re-asks. Resumption writes `neha.run.resumed` (`control`, `takeover_accepted`, `takeover_declined`) and injects one single-use status line outside the system prompt; control changes write `neha.computer.control`.
- **Handover pinning**: Accepted Control requests stay visible until claimed (entering `control` wait); decline resumes without the User. Waits pin the Run's Computer so releasing that Screen resumes even after a Bot move ([Computer](../computer/design.md#the-screen)).
- **Generation binding & observation**: Model replies bind the last succeeded built-in `screenshot` generation, or request-start generation when none ran (re-querying never refreshes it). `screen_act` (`observe` default true) captures a trailing screenshot advancing generation; `observe_before_input` MUST refuse `screen_act` until a built-in `screenshot` succeeds.
- **Handoff invalidation & persistence**: On Screen control handoff, unexecuted pre-handoff Computer and Skill calls record as not run even if approved during control; dispatch refuses stale-generation inputs under the screen guard. Failed screenshots and MCP tools sharing the name never clear the screenshot requirement, which persists across restarts for the whole Step.

### Questions

Records Question state, outcome, and answer Message ID (absent on skip or expiry). Replay returns the recorded outcome without duplicating Cards or Messages; a second pending Question on the same Run refuses.

## Stopping and steers

Each Bot executes one main Run lane; different Bots run in parallel, and Subagents execute in child lanes ([Subagents](subagent/design.md)).

```text
on_user_message(msg, mode):
  in one transaction:
    if open_question_authorized(msg): settle_question(msg); return
    target = unique_working_main_run(msg.conversation, msg.thread, msg.author)  # admission matches active Thread in Group/Board; top-level Group never steers; Chats have no Thread
    if mode == steer and target is some and msg.working_dir is none:
      append neha.run.steered(target, msg)
    else:
      enqueue_run(msg)  # waiting Runs hold no execution slot
```

- **Steer admission & projection**: Admission enforces Thread matching in Groups and Boards (top-level Group Messages never steer; Chats have no Thread). Projection validates `neha.run.steered` against `Author::User`, an active `Running` Run, matching `acting`, `chat`, `author`, and no duplicate steer.
- **Steer consumption**: Step replies record `consumed_steers` while interrupted calls consume none. Completion and recovery require zero unconsumed steers under the Bot's gate, while failed or stopped Runs leave them unread.
- **Stop semantics**: Checked before each Step and Model request, discarding late replies and refusing post-end writes; in-flight Actions get `unknown` ends first. Stopped Runs invalidate pending requests (omitted from listings, answers refused), queued idle Runs reject Stop, and repeated Stop returns the recorded stopped end idempotently.

## Plan

- **Event & projection**: `plan` (Record operation; no Computer, Approval, rules, or compaction effect) writes Presentation Event `neha.run.planned` carrying `{title, state}` (`pending`, `doing`, or `done`; empty clears). Projection keeps the newest Event per active Run, refuses post-completion writes, and records invalid-state or over-bound refusals for replay.
- **Prompt stability**: The Run's system prompt builds once at Run start (including starting Plan) and sends byte-for-byte on ordinary Steps. Later `plan` calls and results stay in history without mutating the prefix until compaction rebuilds it.

## Instructions and data

- **Authority levels**: Acting User instructions carry User authority; enabled owner-approved Skills instruct without adding authority (Bot-authored Skills activate only on owner approval; scripts run as `run_skill_script`). External surfaces and other agents carry zero authority; Handoffs carry at most source Acting User authority.
- **Data labeling**: Tool outputs, MCP descriptions, files, web pages, Notes, and other Users' or Bots' Messages enter as labeled data. Prior replies by the target Bot stay assistant turns.
- **Frozen prompt prefix**: Built deterministically at Run start (rebuilt on compaction) from Bot identity, instructions, Skills, and static guidance (Files, Pages, memory, Group/Board context, Run token, `../shared/`). Scoped Guidelines, data-labeled Notes (ID, date, `seq`, near-full cue at ≤ 1 KiB free), and starting Plan follow in order.
- **Scoped exclusions**: Prompts omit dynamic Group or Board text, revisions, and per-Run silence state. Group and Board prompts exclude Chat history and `owner`/`user` Memory; Board prerequisites ride the triggering User Message (Task ID, Thread ID, Root preview, no reply text).
- **Anthropic cache**: Anthropic Messages requests carry at most two cache breakpoints: one on the system instruction (covering the tool table) and one on the last cacheable message block.
- **OpenAI cache & flush**: OpenAI-family requests carry a truncated SHA-256 key of `(Bot, Conversation, Thread)` without User text (public OpenAI Chat Completions; all Responses endpoints with rejection fallback). Pre-compaction flush reuses the key and tool table with tool choice disabled, retrying once without tools on refusal.
- **Group & Board context**: `group_read`, `group_search`, `board_read`, `board_search`, `canvas_read`, and `canvas_edit` are Record operations (`neha.memory.answered`) reading live cursors after rechecking read access. Chat Runs get none; Subagents get read, search, and `canvas_read` only.
- **Canvas editing & silence**: `canvas_edit` requires `expected_revision` and a unique `old_text` match within 64 KiB (≤ 16 docs per Board), returning refusals as tool results. Static Group guidance states the `NO_REPLY` silence rule ([Group](../messaging/group/design.md#model-context)).

## Credentials

- **Record tools**: `request_credential`, `list_credentials`, and `delete_credential` are Record operations (no Computer, Approval, or rules; [Vault](../vault/design.md) owns schemas, names, limits, and refusals). `request_credential` takes a built-in `template` (`secret`, `ssh`, `login`, `database`) or custom `schema` (never both) plus non-secret `defaults` (secret defaults refuse); list and delete return metadata immediately.
- **Request lifecycle**: `request_credential` pauses in Waiting until save (optional `ephemeral_run` ended with Run), reuse (`neha.vault.request_granted`), decline (continues Run with refusal), or unattended expiry (`expired`, saving nothing). Save, reuse, or replacement authorizes delivery without per-action Approval, writing `neha.vault.requested`, `neha.vault.answered`, and `neha.vault.used` only on executed Actions.

## Run traces and reasoning

- **Authorization**: Run list, trace, and detail reads MUST require Conversation read access for the Acting User, returning `NotFound` otherwise.
- **Step pagination**: Traces MUST paginate by Step merging calls with results. Default GUI and CLI views MUST show only Computer, MCP, and Skill tools while raw views MAY read internal records.
- **Size bounds**: Run lists carry metadata only; trace pages MUST stay under 1 MiB. Inline fields cap at 2 KiB each and 128 KiB per page, loading larger fields on demand and resuming mid-Step across breaks.
- **Summaries**: One-line trace summaries MUST be deterministic and MUST NOT invoke a Model or consume tokens.
- **Reasoning**: Stored outside projection State keyed by `(Run, Step)`, Vault-redacted, and capped at 64 KiB with omitted byte count recorded.
- **Model snapshot**: Every Run snapshot MUST record its serving Model and resolved thinking level; Runs without a snapshot show neither.

## Gaps

- The Model cannot request an Approval on its own; only built-in gates and Ask rules trigger Approvals.
- Board management and cross-Board routing tools, Board context tools (`board_read`, `board_search`), and multi-document Canvas selectors are not yet implemented.
