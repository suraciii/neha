# Approvals

A Bot asks before acting whenever an Action crosses an authority, computer, external-write, or user-rule boundary. This page states approval modes, tainting, Action rules, and Space management boundaries; [design.md](design.md) states rule evaluation and replay invariants.

## Authority

Owned by bot. Depends on [Computer](../../computer/product.md#what-a-bot-can-do) for folder grants, write fences, Local, and SSH boundaries, and [Plugin](../../plugin/product.md) for MCP tools and Skill scripts. Also depends on [Board](../../board/product.md#blocked-work) for Task expiry and [Space](../../space/product.md) for unattended expiry settings.

## Laws

1. Ordinary Approval rules MUST NOT cover memory writes, the first use of a Local Computer, folder grants, first app control, `cross_computer_pivot`, or irreversible Space management boundaries.
2. A Bot's own Ask rule MUST take precedence over Minimal prompts, Auto review, and cross-Bot Allow rules.
3. A denied Action MUST NOT run and MUST NOT be retried in the same Run; later identical calls refuse without asking again.
4. A Run waiting on an Approval holds no queue slot, allowing queued Runs to proceed.
5. Every failed, timed-out, or unavailable Auto review MUST fail closed and keep the Approval Card.
6. An Approval in a Group or Board MUST NOT create a lasting Allow rule or a folder grant.

## Approval modes

| Mode | Behavior | Boundaries that still ask |
| --- | --- | --- |
| Standard | Built-in boundaries and Ask rules ask; Allow rules permit matching Actions | All built-in gates, Ask rules, and tainted Automation or Space management writes (even with a configured reviewer) |
| Minimal prompts | Skips Local Computer first use, first Skill script run, and attended reversible Space management in a User-started Chat without full access | Full-access Bots (keeps first use and Skill scripts), `ssh_action`, `cross_computer_pivot`, Groups, Boards, Unattended Runs, app control, folder grants, Ask rules, irreversible boundaries, and tainted writes |
| Auto review | Asks the configured review Model whether an eligible write serves the User's request; behaves as Standard when no review Model is usable | Local Computer first use, `ssh_action`, `cross_computer_pivot`, app control, folder grants, irreversible Space management, Ask rules, and any call the reviewer flags or fails to judge |

- **Unified tainting**: A Run becomes tainted upon reading external text: MCP answers, shell or process output, file reads, Skill scripts, Screen or app snapshots, Watcher output, or tainted Subagent deliveries. Because a Space is a trusted circle, Space Members' Messages, Group or Board history, and Canvas reads never taint a Run, and taint persists across restarts.
- **Tainted durable writes**: Tainted Runs MUST approve Automation creates/updates and Space management writes in every mode. Auto review or Minimal prompts consult a configured reviewer for routine ones; Standard or unusable reviewers raise a Review Card.
- **Tainted Auto review**: Under Auto review, tainted Runs also review memory writes and uncovered MCP calls. Read-only MCP calls skip repeat review on a server with a prior succeeded call in that Run; failed or timed-out calls never trust it.
- **Minimal prompts & memory**: Under Minimal prompts, tainted uncovered MCP writes consult a configured reviewer only in an attended Chat, keeping human cards in Groups, Boards, and Unattended Runs. Under Standard and Minimal prompts, memory writes run without a card, and Ask or Allow rules never target memory ([Memory](../memory/product.md)).
- **Review scope & masking**: Auto review MUST read only the User's Message (or verified Automation prompt, failing closed if unverifiable), Bot name/role, and scrubbed arguments inside an unforgeable boundary. It MUST NOT read tool results, files, or other Messages, and MUST mask authorization headers, URL credentials, private-key blocks, and high-confidence API-key prefixes.

## Action approval matrix

| Action class | Hosted Computer | Local Computer | SSH Computer | Always allow scope |
| --- | --- | --- | --- | --- |
| Shell, file, screen | Runs unasked (Ask rule waits) | First use asks machine owner once per `(Bot, User, Computer)` | Exec and write ask `ssh_action` (no Minimal/Auto skip); read-only refuses | First command word, parent dir (`.` at root), or screen tool on that Computer; Local owner first-use covers all owner Bots there |
| Out-of-scope file read or write | Write fence enforces | Read asks when Computer states reach; write asks owner when locatable (full access asks none; protected paths refuse) | No file fence (`ssh_action` governs writes) | Read-only or write folder grant for owner only; refused if grants unsupported or path unstorable |
| Cross-Computer pivot & `transfer_file` | `transfer_file` ALWAYS asks once | Granted Local asks one-time `cross_computer_pivot` on `shell`, `write_file`, `run_skill_script`, `process_start`, or text `process_write` after outside taint (not Home Local); `transfer_file` ALWAYS asks | Home or granted SSH asks `cross_computer_pivot` on the same write/exec actions after outside taint; `transfer_file` ALWAYS asks | Never lasting |
| Skill script (`run_skill_script`) | Runs unasked (Ask rule waits) | Asks before first run per `(Acting User, script)` across Bots | Asks `ssh_action` (read-only refuses) | Covers that `(skill, script)` alone |
| Read-only MCP tool | Runs unasked (Ask rule waits) | Runs unasked (Ask rule waits) | Runs unasked (Ask rule waits) | Skips repeat tainted Auto review on same server after one succeeded call |
| Write, destructive, or unknown MCP tool | Asks until lasting Allow | Asks until lasting Allow | Asks until lasting Allow | Covers `(server, tool)` across owner's Bots with that server enabled |
| App control (`app_*`) | Not applicable | First call asks `FirstAppControl` once per `(Bot, Acting User, Local Computer)` (`Allow` covers Run) | Not applicable | Scoped strictly to app-control tools for `(Bot, Acting User, Local Computer)`; never skipped by ordinary rules, Minimal prompts, or Auto review |
| Memory write (`remember`, `forget`) | No card unless tainted under Auto review | Same | Same | Never lasting; no Ask or Allow rules |

- **Chat audience**: Only the Acting User answers Approvals (`Allow`, `Always allow`, or `Deny`), and only the owner grants lasting folder access. An Always allow binds to that one Computer (legacy rules without a Computer cover the Home Computer only).
- **Group & Board audience**: Any User with `Post` or `Manage` answers `Allow once` or `Deny`. Space management Approvals accept answers only from the Acting User or Bot owner.

## Ask and Allow rules

Ask rules force Approval for matching Actions (tightening auto-running Hosted sandboxes); Allow rules skip default asks where permitted. Computer rules record per Computer kind, while Skill-script and MCP rules apply on any Computer; precedence, ambiguity, and scope derivation follow [design.md](design.md#rule-evaluation).

## Space management

| Space management write | Clean attended Chat | Attended Group or Board | Unattended or tainted Run | Lasting Allow and Auto review |
| --- | --- | --- | --- | --- |
| Create Bot, Group, or solo Board; subscribe/manage owner's Bots; rename Bot; archive owned Board; route note/Task to Board | Runs unasked (Ask rule waits) | Asks unless lasting Allow covers | Asks (Auto review MAY allow routine ones) | Lasting Allow in clean attended Chat; Auto review excludes Groups with human Users or `public: true` and non-owned Bots |
| Change Bot Model or thinking level | Runs unasked (Ask rule waits) | Asks | Asks (Auto review MAY allow) | NEVER lasting Allow; eligible for Auto review when unattended or tainted |
| Delete Bot or Board; change Bot instructions; change Group/Board Grant; add/remove another User | Always asks | Always asks | Always asks | NEVER lasting Allow, NEVER skipped by Minimal prompts, NEVER Auto-reviewed |

Auto review MUST NOT approve updates modifying `full_access`, `grants`, or `manage_bots`, or naming a Bot not owned by the Acting User. Denying a Space management write rejects only that call, writes no management Event, and continues the Run.

## Expiry and cancellation

User-started requests never expire; unattended requests expire after 30 minutes by default (Operator-configurable in [Space](../../space/product.md)), except Board Task Questions, Approvals (including child Subagents), and Credential requests have no unattended expiry. Expired Actions never run (returning `expired` and continuing); pending requests also cancel on Conversation leave, Computer revocation, or Run cancellation.

## Gaps

- Canceling an open Approval without stopping its Run is not yet available.
- An independent reviewer of Approvals is not yet specified.
- Default Approval gates for cross-owner Bot connections, payments, and saved login or card autofill are not yet available.
