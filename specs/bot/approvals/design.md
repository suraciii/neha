# Approvals

[product.md](product.md) states observable Approval behavior. This page states rule evaluation, Auto review and taint reconstruction, Space management boundaries, and replay invariants.

## Authority

Owned by bot. Depends on [Space](../../space/design.md#events) for Approval and rule Events, [Computer](../../computer/design.md#isolation) for write ranges, SSH, and Computer Grant boundaries, and [Vault](../../vault/design.md) for scrubbing review inputs.

## Laws

1. Path normalization, prefix matching, and ambiguity detection MUST be deterministic and fail closed whenever an Ask rule exists for that tool.
2. Auto review MUST scrub every input field before clipping and MUST recheck approval mode and Ask rules before running an allowed call.
3. Unified taint state MUST reconstruct from external Actions, Watcher triggers, Subagent deliveries or detail reads, continuation history, and external `read_history(call_id)` reads, failing closed on missing or unreadable rows.
4. Every Space management write MUST execute through shared `CommandPlane` handlers with a deterministic command ID and parameter fingerprint so replay never re-runs it.
5. Approval decisions MUST bind to the waiting Action by Run, Step, call ordinal, and sealed target snapshot (including SSH settings digest) so replay never re-runs or redirects an Action.

## Rule evaluation

Each Approval rule targets one tool with an optional scope (Computer rules bind to one Computer; legacy rules without a Computer cover Home Computer only):

| Tool family | Rule scope |
| --- | --- |
| `shell` | Command prefix matched after leading whitespace |
| `read_file`, `write_file`, `list_files` | Normalized path prefix collapsing `//` and `.`, keeping absolute vs relative form (`.` is Workspace root, trailing spaces stay distinct, `..` stays literal; SSH resolves against absolute base cwd) |
| `screenshot`, `screen_act` | Tool only; never matches MCP tools sharing the name |
| `run_skill_script` | `(skill, script)` pair without prefix |
| MCP tool | `(server, tool)` pair without prefix; read-only requires `readOnlyHint` plus conservative read name (destructive hints or unknown verbs count as writes) |
| Space management | Tool only; never covers always-ask writes, Model/thinking updates, tainted cards, or Unattended Runs |

A shell command containing `;`, `&`, `|`, `$`, backtick, `(`, `)`, `<`, `>`, or a newline is ambiguous. A file path containing `..`, whitespace only, a mismatched absolute/relative form, or an unnameable relative SSH path is also ambiguous.

```text
evaluate(bot, user, computer, tool, target):
  if read_only_ssh_exec_or_write(computer, tool): return REFUSE
  if non_overridable_gate(bot, user, computer, tool, target):
    # CrossComputerPivot, ReadGrant, Grant, FirstAppControl (unless app_computer Allow),
    # FirstUseLocal (skipped by Minimal prompts on !full_access attended Chat),
    # always-ask / Model-or-thinking / Unattended / tainted Space management;
    # explicit Ask rules on app_* still raise Rule
    return WAIT(gate)
  rules = matching rules for (bot, user, computer, tool)
  if ambiguous(tool, target):
    if any Ask rule for (bot, user, computer, tool):
      return WAIT(rule=none, ambiguous=true)
    return default_gate(computer, tool, target)
  best = rule in rules with longest prefix (no prefix = length 0; tie -> Ask)
  if best is Ask:   return WAIT(rule=best, ambiguous=false)
  if best is Allow: return ALLOW
  if mcp_tool and any Allow for (user's other Bots, server, tool):
    return ALLOW
  return default_gate(computer, tool, target)  # SshAction on SSH, FirstScriptRun on Local, write MCP

on_always_allow(approval):
  scope = derive_scope(action)
  # shell -> first command word (none on SSH Ask/ambiguous); file -> parent dir ('.' at root);
  # skill -> (skill, script); mcp -> (server, tool); app control -> AppControl(computer);
  # ssh -> (bot, user, computer, tool scope); pivot or unrepresentable -> none
  if scope is none: refuse lasting answer
  record Allow(scope)
  if approval.rule is some and not approval.ambiguous and covers(scope, approval.rule):
    remove approval.rule
```

- **Dispatch recheck & SSH sealing**: Before executing any allowed Action, Space MUST recheck Acting User authority, Bot access, Computer Grant conditions, and Computer reach. SSH and `transfer_file` cards seal resolved Computer IDs and SSH settings digests so target edits while waiting cannot redirect execution.
- **`not_undoable` & MCP non-aliasing**: Only built-in `shell`, `process_start`, `write_file`, and `run_skill_script` emit `not_undoable`; unjudged Actions emit none and MUST NOT claim unknown undoability. MCP tools MUST NEVER alias built-in tool names, built-in cautions, or built-in screen rules.
- **Ask coverage**: Allow covers Ask when Ask's command starts with Allow's prefix or Ask's path equals or sits below Allow's path. Matching `(server, tool)` and `(skill, script)` pairs cover each other, while prefixed Allows never cover tool-only Asks.
- **Write ranges & consent**: `write_file` outside a granted-folder Bot's write range (including Run cwd) asks only when locatable. Shell writes outside the fence refuse at the Computer, and full access requires owner consent at the current consent version.
- **Local folder grants**: Owner first-use Always allow covers all owner Bots on that machine and commits with a combined folder grant. Folder-grant Always allow refuses without recording when grants are unsupported or paths hold `..`, relative segments, or NUL.

## Auto review and tainting

- **Review Model & `review_timeout`**: Operator configures review Model by ID or name (ties prefer Space default, then lowest ID) and `review_timeout` (`1s–30s`, default `10s`). Unknown config keys or invalid timeouts refuse startup, while Personal Models, paused items, or missing keys degrade silently to Standard.
- **Taint sources**: `run_tainted` scans finished external Actions (MCP, `shell`, `process_start`, `process_read`, `read_file`, `run_skill_script`, screen/app), Watcher triggers, and external `read_history(call_id)` reads. Space-internal Messages, Group or Board history, and Canvas reads never taint.
- **Cold taint reconstruction**: `run_tainted` also checks `consumed_deliveries` (via each child's persisted `tainted` bit), `subagent_list` detail answers, and prior Subagent continuation turns, querying the Store when evicted from Hot. Missing, incomplete, or unreadable rows fail closed to tainted.
- **Trusted MCP servers**: A server with a succeeded Action in the same Run skips repeat tainted Auto review on read-only calls. Explicit Ask rules still win, and failed or timed-out calls never trust a server.
- **Scrubbing & fencing**: Masks sensitive keys and credential patterns, then scrubs User Message (or verified Automation prompt), Bot name/role, and arguments in one Vault pass before clipping. Overlong arguments keep head, tail, and URLs; User requests sit inside a dynamically sized `<`/`>` fence.
- **Verdict & staleness**: Auto review requires a single-line `{decision, reason}` JSON verdict and rechecks approval mode and Ask rules before allowing.

## Space management boundaries

- **Action & replay**: Space management writes record ordinary Action and `SpaceManagement` Approval before invoking shared Bot, Group, and Board handlers via `CommandPlane`. Deterministic command ID and parameter fingerprint make replay idempotent; lost-`ActionFinished` recovery records the committed handler result.
- **Lasting & audience guards**: Handler and projection MUST refuse `lasting=true` for Bot/Board deletion, instructions, Model/thinking, Group/Board Grants, human member changes, tainted cards, and Unattended Runs. Both layers restrict Group/Board management Approval audience to Acting User or Bot owner.
- **Read projection bounds**: Read models select permitted metadata, Bot instructions, and readable Board overviews. They omit Chat Messages, `note`/`user` Memory, Vault values, and MCP launch secrets.
- **Auto review exclusions**: Excludes always-ask writes, clean attended Runs, Ask rules, and calls naming a Bot not owned by Acting User. Also excludes Group creation with human Users or `public: true`, and Bot updates touching `full_access`, `grants`, or `manage_bots`.

## Replay and idempotency

- **Binding & outcomes**: Approvals record Computer or MCP server, Step, call ordinal, and prior skipped calls; Allow replays finished calls and binds by index without re-executing. Deny records refusal and blocks identical repeats in that Run; denied Watcher checks end silently without a Message.
- **Restart recovery**: Undecided Approvals stay waiting across restarts; decided or expired Approvals resume from the Record.
