# Memory and history

[product.md](product.md) states observable behavior. This page states the three-layer model, replay, history boundaries, and pruning and compaction invariants.

## Authority

Owned by bot. Depends on [Space](../../space/design.md#events) and [Model](../../model/design.md).

## Laws

1. Memory reads, tool writes, and removals for one Bot MUST execute in one serial order, committing entry changes and tool answer atomically.
2. Memory and history tools are Record operations that never reach a Computer, require no unknown-action recovery, and replay from `neha.memory.answered` Events.
3. Identical trimmed text for the same `(Bot, kind, scope, Acting User)` (or across members for a Group or Board `note`) MUST be a no-op. Superseded or deleted-scope entries stay in the Record for replay while taking zero prompt space and zero capacity.
4. Pruning and compaction change only the Model's input projection and MUST preserve every original Message in the Record.

## Memory layers

| Layer | Carrier | Cost | Role |
| --- | --- | --- | --- |
| L0 (Hot) | Instructions, Guidelines (`rule`), Notes (`note`) | Zero hops | Standing behavior and facts frozen per Run |
| L1 (Index) | Entry `(id, date, seq)`, ≤ 1 KiB near-full cues, compaction headers, `call_id` pointers | One hop | Pointers into exact Record positions |
| L2 (Record) | Immutable Messages, Files, Threads, tool results | On demand | Lossless truth via history lookup |

## Memory and history boundaries

- **Superseding & saves**: Writes bind existing Conversation scopes; replacing entry IDs commits atomically (`note` MUST NOT supersede `rule`; invalid targets change nothing). Client saves skip secret refusal; every call records its exact answer Event for replay.
- **History & taint**: Whitespace queries match every word in Message text or File names (independent of User Search); `call_id` reads slice UTF-8 safely omitting images. Group/Board `around_seq` without a Thread resolves the entry's Thread (else nearest prior Message); calls enforce Run-start sequence and `Read` access, tainting only on external `call_id` reads.

## Pruning and compaction

Runs on Neha's single path per `(Chat or Thread, Bot)` (never Provider-native).

- **Pruning**: Before each ordinary Step, pruning drops oldest tool results keeping 3 newest. Each pruned result becomes a `call_id` placeholder without creating a File.
- **Threshold**: Estimate equals last ordinary Step input plus `ceil(added_chars / 4)`, resetting base on replacement (flush/summary excluded). Compaction triggers at Model override or `min(0.8 * window, window - max_output - 65536)` (`max(0, window - max_output)` on small windows).
- **Cut, flush, & overflow**: Cuts the oldest balanced span keeping 16% raw with paired tool calls (skipping if none or no Bot reply since prior summary). Clean Runs try one silent Note flush (tainted skips), then write an 8,192-token data-only summary; Provider input-too-long compacts and retries at most once.
