# Memory and history

[product.md](product.md) states observable Memory and History behavior. This page states the three-layer context model, memory replay, history boundaries, and pruning and compaction invariants.

## Authority

Owned by bot. Depends on [Space](../../space/design.md#events) for Memory and compaction Events and [Model](../../model/design.md) for context limits and usage counts.

## Laws

1. Memory reads, tool writes, and removals for one Bot MUST execute in one serial order, committing entry changes and tool answer atomically.
2. Memory and history tools are Record operations that never reach a Computer, require no unknown-action recovery, and replay from `neha.memory.answered` Events.
3. Identical trimmed text for the same `(Bot, kind, scope, Acting User)` (or across members for a Group or Board `note`) MUST be a no-op. Superseded or deleted-scope entries stay in the Record for replay while taking zero prompt space and zero capacity.
4. Pruning and compaction change only the Model's input projection and MUST preserve every original Message in the Record.

## Memory layers

Neha defers compression to query time across three layers over the immutable Record:

| Layer | Carrier | Cost | Role |
| --- | --- | --- | --- |
| L0 (Hot Cache) | Bot instructions, Guidelines (`rule`), Notes (`note`) | Zero hops | Standing behavior, rules, and cross-conversation facts frozen per Run for prompt cache stability |
| L1 (Index) | Entry provenance (`id`, date, `seq`), ≤ 1 KiB near-full cues, compaction headers, pruned `call_id` pointers, Thread previews | One hop | High-scent pointers into exact Record positions |
| L2 (Record) | Immutable Messages, Files, Threads, and recorded tool results | On demand | Lossless source of truth read via `search_history` and `read_history` |

## Memory operations

Entries record ID, Bot, kind (`rule`/`note`), scope (`owner`/`user`/`group`/`board`), author (User for `rule`, Bot for `note`), source (Message/Run/command), text, creation time, record `seq`, and superseded flag. `group` and `board` entries require an existing Group or Board; deleted scopes or removed Users leave entries inert for replay.

- **`remember`**: Writes one entry in Conversation scope, optionally superseding removable active entry IDs atomically (invalid targets change nothing; `note` MUST NOT supersede `rule`, while `rule` MAY supersede `note`). Refuses private-key blocks and high-confidence API-key prefixes naming Vault, and returns ID, kind, scope, and remaining capacity.
- **`forget` & `list_memories`**: `forget` removes matching in-scope entries by ID or readable text (owners remove another User's entry by ID). `list_memories` reads applicable entries without mutating state.
- **`memory_save` & Events**: Client command shares `remember` planning and authorization without secret refusal, writing source `command`. Writes append `neha.memory.added`, removals `neha.memory.removed`, and every call (reads, no-ops, refusals, errors) records `neha.memory.answered` for replay.

## History boundary

- **Record tool & matching**: `search_history` and `read_history` record `neha.memory.answered` with no new Event kind or table. Whitespace-split queries require every word in Message text or a carried File name, independent of User phrase Search.
- **Ordering & slicing**: Unfiltered Group or Board search lists `proj_threads` by `last_activity_seq` at Run-start sequence, newest first; Chat lists latest Messages. `call_id` reads slice by character-safe UTF-8 byte range and omit images with a notice.
- **`around_seq` resolution**: When `around_seq` names a Group or Board Memory entry's `seq` without `thread`, it resolves that entry's originating Thread. Command-created entries fall back to the nearest Message at or before `seq`, and unknown anchors return empty.
- **Access & taint**: Enforces the Run-start sequence ceiling and rechecks Conversation access (`reads_group` or `reads_board` for Acting User and Bot role); Subagents share both tools under parent boundaries. Reading Space-internal Messages never taints; reading an external tool result (`call_id`) taints live and on replay.

## Pruning and compaction

Belongs to one `(Chat, Group Thread, or Board Thread, Bot)` on Neha's single path (never Provider-native). Before each ordinary Step, pruning drops oldest tool results first (keeping 3 newest), replacing each with a `call_id` placeholder pointing to `read_history(call_id="<id>")` without creating a File.

```text
threshold(window, max_output, model_override):
  if model_override is set: return model_override
  if window <= max_output + 65536: return max(0, window - max_output)
  return min(0.8 * window, window - max_output - 65536)

estimate(projection):
  # base = last ordinary Step normalized input tokens (uncached + cache read + cache write)
  # reset base = 0 and measure full projection when pruning or compaction replaces covered text
  # flush and summary calls never update base
  return base + ceil(chars_added_since_base / 4)

before_step(projection):
  prune_oldest_tool_results(projection, keep_recent=3)
  if estimate(projection) >= threshold and has_eligible_cut(projection):
    if not tainted(run):
      run_optional_note_flush(projection)
    write_summary_compaction(projection)
```

- **Eligible cut**: Oldest balanced span keeping the latest 16% of original text raw with every tool call paired to its result. Skips flush and summary when no cut exists or no Bot reply occurred since the prior summary; starting history checks threshold before the first Step too.
- **Pre-compaction flush**: Runs at most one private silent turn (skipped if tainted) reusing the Run's cache key and tool table with tool choice disabled (retrying without tools on refusal). Writes or merges lasting `note` entries within limits (`[]` if none); failures or capacity refusals stay silent while compaction continues.
- **Summary compaction**: Makes one separate request to the same Model (8,192-token cap) for a data-only summary keeping proper nouns, file names, decision keywords, and dates. Writes `neha.chat.compacted` (optional `thread`) with a header naming the last covered `seq` and date, then rebuilds the prompt.
- **Overflow recovery**: On Provider input-too-long errors (never on flush or summary), compacts once if eligible and retries at most once if input shrank; otherwise fails.
