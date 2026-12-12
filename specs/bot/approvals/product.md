# Approvals

## Authority

Owned by bot; [design.md](design.md) states rule evaluation and replay invariants. Depends on [Computer](../../computer/product.md#what-a-bot-can-do), [Plugin](../../plugin/product.md), [Board](../../board/product.md#blocked-work), and [Space](../../space/product.md).

## Laws

1. Ordinary Approval rules MUST NOT cover memory writes, the first use of a Local Computer, folder grants, first app control, `cross_computer_pivot`, or irreversible Space management boundaries.
2. A Bot's own Ask rule MUST take precedence over Minimal prompts, Auto review, and cross-Bot Allow rules.
3. A denied Action MUST NOT run and MUST NOT be retried in the same Run; later identical calls refuse without asking again.
4. A Run waiting on an Approval holds no queue slot, allowing queued Runs to proceed.
5. Every failed, timed-out, or unavailable Auto review MUST fail closed and keep the Approval Card.
6. An Approval in a Group or Board MUST NOT create a lasting Allow rule or a folder grant.

## Approval modes

| Mode | Behavior | Still asks |
| --- | --- | --- |
| Standard | Built-in gates and Ask rules ask; Allows permit matches | Built-in gates, Ask rules, tainted Automation/Space writes |
| Minimal prompts | Skips Local first use, first Skill script, and attended reversible Space writes in non-full-access Chats | Full-access Bots, `ssh_action`, `cross_computer_pivot`, Groups, Boards, Unattended Runs, app control, folder grants, Ask rules, irreversible/tainted writes |
| Auto review | Review Model judges eligible writes; degrades to Standard if unusable | Local first use, `ssh_action`, `cross_computer_pivot`, app control, folder grants, irreversible Space writes, Ask rules, flagged/unjudged calls |

- **Unified tainting**: Reading external text (MCP, shell/process, files, Skill scripts, Screen/app, Watchers, or tainted Subagents) taints a Run across restarts. Space Members' Messages, Group/Board history, and Canvas reads never taint.
- **Tainted review**: Tainted Runs MUST require Approval for Automation and Space writes in every mode (Auto review or Minimal prompts MAY auto-review routine ones; Standard always raises a card). Under Auto review, tainted Runs also review memory writes and uncovered MCP calls (skipping repeat read-only calls after one success).
- **Minimal MCP & review boundary**: Minimal prompts reviews tainted MCP writes only in attended Chats ([Memory](../memory/product.md)). Auto review MUST read only User Message (or verified Automation prompt), Bot role, and scrubbed arguments inside an unforgeable boundary—never tool outputs, files, or other Messages.

## Action approval matrix

| Action class | Gate by Computer | Always allow scope |
| --- | --- | --- |
| Shell, process, file, screen | Hosted unasked; Local first use asks owner per `(Bot, User, Computer)`; SSH asks `ssh_action` (read-only refuses); `process_start` approves like `shell` | First word, parent dir, or screen tool on Computer; Local owner covers own Bots |
| Out-of-scope file | Hosted fenced; Local asks read/write (full access skips, protected refuses); SSH uses `ssh_action` | Owner folder grant only; refuses if unsupported or unstorable |
| Pivot & transfer | Transfer ALWAYS asks; granted Local or any SSH (not Home Local) asks one-time `cross_computer_pivot` on exec/write or text `process_write` after outside taint | Never lasting; signal-only `process_write` and `process_read`/`process_stop`/`process_list` ask no card |
| Skill script | Hosted unasked; Local asks first run per `(Acting User, script)`; SSH asks `ssh_action` (read-only refuses) | `(skill, script)` |
| MCP tool | Read-only unasked (Ask waits); write, destructive, or unknown asks | `(server, tool)` across owner's enabled Bots |
| App control | Local only; first call asks per `(Bot, Acting User, Computer)` | App-control tools on `(Bot, Acting User, Computer)`; never mode-skipped |
| Memory write | Unasked unless tainted under Auto review | Never lasting; no rules |

Chat accepts only Acting User (`Allow`, `Always allow`, `Deny`) and only owner grants folders; Always allow binds one Computer. Groups and Boards accept `Post` or `Manage` (`Allow once`/`Deny`; Space management accepts Acting User or owner) per [design.md](design.md#rule-evaluation).

## Space management

| Write tier | Gate | Lasting Allow & Auto review |
| --- | --- | --- |
| Reversible (create Bot/Group/solo Board, rename, archive Board, route note/Task) | Clean attended Chat unasked; else asks | Lasting Allow in clean attended Chat; Auto review excludes human/public Groups and non-owned Bots |
| Model or thinking change | Clean attended Chat unasked; else asks | NEVER lasting Allow; Auto review eligible when unattended/tainted |
| Irreversible/privilege (delete Bot/Board, instructions, Grants, human members) | Always asks | NEVER lasting Allow, Minimal-skipped, or Auto-reviewed |

Auto review MUST NOT approve updates touching `full_access`, `grants`, or `manage_bots`, or naming a non-owned Bot. Denying rejects only that call.

## Expiry and cancellation

User-started requests never expire; unattended requests expire after 30 minutes ([Space](../../space/product.md)), except Board Task Questions, Approvals (including Subagents), and Credential requests never expire unattended. Expired Actions return `expired` without running; pending requests cancel on Conversation leave, Computer revocation, or Run stop.

## Gaps

- Canceling an open Approval without stopping its Run is not yet available.
- An independent reviewer of Approvals is not yet specified.
- Default Approval gates for cross-owner Bot connections, payments, and saved login or card autofill are not yet available.
