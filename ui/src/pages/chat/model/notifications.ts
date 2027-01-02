// The signed-in User's notification mutes. The record is authoritative: a
// command writes an optimistic value only while it waits, and a later event
// from any device replaces it.
import type { Accessor } from "solid-js";
import { createSignal, untrack } from "solid-js";
import type {
  Account,
  Commands,
  NotificationList,
  NotificationScope,
  RecordEvent,
} from "@/shared/api";
import { t } from "@/shared/i18n";
import type { AttentionMuteFact, AttentionMuteState } from "@/shared/lib/domain";

function notificationScopeKey(scope: NotificationScope): string {
  if (scope.kind === "bot") return `bot:${scope.bot}`;
  if (scope.kind === "group") return `group:${scope.group}`;
  if (scope.kind === "board") return `board:${scope.board}`;
  return "space";
}

function readScope(value: unknown): NotificationScope | null {
  if (typeof value !== "object" || value === null) return null;
  const scope = value as { kind?: unknown; bot?: unknown; group?: unknown; board?: unknown };
  if (scope.kind === "space") return { kind: "space" };
  if (scope.kind === "bot" && typeof scope.bot === "string") {
    return { kind: "bot", bot: scope.bot };
  }
  if (scope.kind === "group" && typeof scope.group === "string") {
    return { kind: "group", group: scope.group };
  }
  if (scope.kind === "board" && typeof scope.board === "string") {
    return { kind: "board", board: scope.board };
  }
  return null;
}

interface MuteWrite {
  value: boolean;
  resolve: (saved: boolean) => void;
}

// A historical record event comes from a resumed/gap snapshot page: it is
// older than the generation's mute table read. It may conservatively hide a
// scope, but it can never grant a current-generation unmuted admission.
const HISTORICAL_GENERATION = -1;

export interface AttentionProjectionToken {
  readonly generation: number;
  readonly revision: number;
  readonly eventRevision: number;
  readonly tableLoaded: boolean;
  readonly facts: Map<string, { value: boolean; generation: number }>;
}

interface MuteQueue {
  epoch: number;
  writes: MuteWrite[];
  running: boolean;
}

export function createNotificationMutes(deps: {
  commands: Commands;
  account: Accessor<Account | null>;
  listMutes?: () => Promise<NotificationList>;
}) {
  const [mutes, setMutes] = createSignal<Record<string, boolean>>({});
  const [busyScopes, setBusyScopes] = createSignal<Record<string, boolean>>({});
  // True only after this session's notification_list read succeeded (including
  // a valid empty list). A missing or failed read leaves every scope
  // unconfirmed; incremental events and accepted writes still confirm their
  // own scope.
  let tableLoadedGeneration: number | null = null;
  // A reconnect, cursor gap, or session rebuild starts a new confirmation
  // generation. An old "unmuted" answer cannot admit content on the new
  // connection until this generation's list or a fresh event confirms it;
  // known mutes stay conservative across generations.
  let confirmationGeneration = 0;
  // Bumped whenever `confirmed` changes so muteState reacts to events and
  // accepted writes even before the table read succeeds.
  const [confirmedRevision, setConfirmedRevision] = createSignal(0);
  // Display values may be optimistic; confirmed values are the last record or
  // command answer. A failed write always rolls back to that confirmed value.
  const versions = new Map<string, number>();
  // Trusted record facts change only on a real event, an accepted command, or
  // a merged list answer. An optimistic write start bumps `versions` but not
  // this map, so an in-flight list can still establish the fallback fact for
  // a scope whose write later fails without overwriting a newer event.
  const recordVersions = new Map<string, number>();
  // Every confirmed record fact carries the monotonic revision it landed at.
  // A projection (attention_list) records the revision it was applied at, so a
  // mute fact can be told apart from one the Space had already excluded when
  // that projection was taken.
  let recordRevision = 0;
  // Bumped only by live mute events and accepted writes (not by table reads):
  // an attention read that crosses one of these facts cannot prove whether the
  // Space already excluded the scope, so its count must not overwrite a newer
  // effective number.
  let eventRevision = 0;
  const confirmed = new Map<string, { value: boolean; generation: number; revision: number }>();
  // The confirmed facts as they stood when the last attention_list projection
  // was applied, so a later mute can be attributed only when the scope was
  // confirmed unmuted then (the Space counted it) rather than already muted
  // or still unknown (the Space may already have excluded it).
  let projectionSnapshot: {
    revision: number;
    generation: number;
    tableLoaded: boolean;
    facts: Map<string, { value: boolean; generation: number }>;
  } | null = null;
  const pending = new Set<string>();
  const queues = new Map<string, MuteQueue>();
  let epoch = 0;
  let inFlightLoad: {
    epoch: number;
    generation: number;
    account: string;
    promise: Promise<void>;
  } | null = null;

  const muted = (scope: NotificationScope): boolean =>
    mutes()[notificationScopeKey(scope)] === true;
  const muteState = (scope: NotificationScope): AttentionMuteState => {
    confirmedRevision();
    const key = notificationScopeKey(scope);
    if (mutes()[key] === true || confirmed.get(key)?.value === true) return "muted";
    if (tableLoadedGeneration === confirmationGeneration) return "unmuted";
    const entry = confirmed.get(key);
    if (entry !== undefined && entry.generation === confirmationGeneration) return "unmuted";
    return "unknown";
  };
  // Whether a scope's known mute/unmute is a fact of the current generation
  // rather than an old-generation conservative carry. Carried mutes still hide
  // content, but they must not deny a fresh authoritative count or a cleared
  // round as if they were this generation's word.
  const muteIsCurrent = (scope: NotificationScope): boolean => {
    confirmedRevision();
    const key = notificationScopeKey(scope);
    if (tableLoadedGeneration === confirmationGeneration) return true;
    const entry = confirmed.get(key);
    return entry !== undefined && entry.generation === confirmationGeneration;
  };
  // The confirmed record fact for one scope, ignoring optimistic display
  // values. A pending write is shown or hidden immediately, but it is not yet
  // a confirmed change that can explain a count or a cleared round. An
  // old-generation conservative mute stays unconfirmed ("unknown") here.
  const muteFact = (scope: NotificationScope): AttentionMuteFact => {
    confirmedRevision();
    const key = notificationScopeKey(scope);
    const entry = confirmed.get(key);
    if (entry?.value === true) {
      return entry.generation === confirmationGeneration
        ? { state: "muted", revision: entry.revision }
        : { state: "unknown", revision: null };
    }
    if (tableLoadedGeneration === confirmationGeneration) {
      return { state: "unmuted", revision: null };
    }
    if (entry !== undefined && entry.generation === confirmationGeneration) {
      return { state: "unmuted", revision: null };
    }
    return { state: "unknown", revision: null };
  };
  // Captures the confirmed facts and fact watermark when an attention read is
  // sent. A response is attributed against the facts as they stood when the
  // read left, not when it landed.
  const captureAttentionProjection = (): AttentionProjectionToken => ({
    generation: confirmationGeneration,
    revision: recordRevision,
    eventRevision,
    tableLoaded: tableLoadedGeneration === confirmationGeneration,
    facts: new Map(
      [...confirmed].map(([key, entry]) => [
        key,
        { value: entry.value, generation: entry.generation },
      ]),
    ),
  });
  // Installs a captured projection when no live mute fact crossed the read.
  // Returns null when a newer fact (or a new confirmation generation) landed
  // while the read was in flight: the caller drops the stale count and asks
  // for a fresh projection instead of guessing whether the Space excluded the
  // scope already.
  const commitAttentionProjection = (token: AttentionProjectionToken): number | null => {
    if (token.generation !== confirmationGeneration || token.eventRevision !== eventRevision) {
      return null;
    }
    const snapshot: NonNullable<typeof projectionSnapshot> = {
      revision: token.revision,
      generation: token.generation,
      tableLoaded: token.tableLoaded,
      facts: new Map(
        [...token.facts].map(([key, entry]) => [
          key,
          { value: entry.value, generation: entry.generation },
        ]),
      ),
    };
    if (!snapshot.tableLoaded && tableLoadedGeneration === confirmationGeneration) {
      // The table landed between the attention read leaving and its answer.
      // Fold what the table proves into the projection snapshot exactly as a
      // table read landing after a projection does: listed mutes may already
      // have been excluded from the count; unlisted scopes were unmuted.
      snapshot.tableLoaded = true;
      for (const [key, entry] of confirmed) {
        if (entry.value !== true || entry.generation !== confirmationGeneration) continue;
        const existing = snapshot.facts.get(key);
        if (existing === undefined || existing.generation !== snapshot.generation) {
          snapshot.facts.set(key, { value: true, generation: snapshot.generation });
        }
      }
      for (const [key, entry] of [...snapshot.facts]) {
        if (entry.value !== true || entry.generation === snapshot.generation) continue;
        const current = confirmed.get(key);
        if (current === undefined || current.value !== true) snapshot.facts.delete(key);
        else snapshot.facts.set(key, { value: true, generation: snapshot.generation });
      }
    }
    projectionSnapshot = snapshot;
    setConfirmedRevision((revision) => revision + 1);
    return token.revision;
  };
  // Convenience for callers with no await between capture and commit.
  const noteAttentionProjection = (): number =>
    commitAttentionProjection(captureAttentionProjection())!;
  const muteStateAtProjection = (scope: NotificationScope): AttentionMuteState => {
    confirmedRevision();
    const snapshot = projectionSnapshot;
    if (snapshot === null) return "unknown";
    const entry = snapshot.facts.get(notificationScopeKey(scope));
    if (entry?.value === true) {
      return entry.generation === snapshot.generation ? "muted" : "unknown";
    }
    if (snapshot.tableLoaded) return "unmuted";
    if (entry !== undefined && entry.generation === snapshot.generation) return "unmuted";
    return "unknown";
  };
  const busy = (scope: NotificationScope): boolean =>
    busyScopes()[notificationScopeKey(scope)] === true;

  function setBusy(key: string, value: boolean): void {
    setBusyScopes((current) => (current[key] === value ? current : { ...current, [key]: value }));
  }

  function writeDisplayKey(key: string, value: boolean): void {
    setMutes((current) => (current[key] === value ? current : { ...current, [key]: value }));
  }

  function writeDisplay(scope: NotificationScope, value: boolean): void {
    writeDisplayKey(notificationScopeKey(scope), value);
  }

  function confirmFact(key: string, value: boolean, generation = confirmationGeneration): void {
    recordRevision += 1;
    confirmed.set(key, { value, generation, revision: recordRevision });
    setConfirmedRevision((revision) => revision + 1);
  }

  function apply(data: unknown): void {
    if (typeof data !== "object" || data === null) return;
    const event = data as { user?: unknown; scope?: unknown; muted?: unknown };
    if (event.user !== deps.account()?.id || typeof event.muted !== "boolean") return;
    const scope = readScope(event.scope);
    if (scope === null) return;
    const key = notificationScopeKey(scope);
    versions.set(key, (versions.get(key) ?? 0) + 1);
    recordVersions.set(key, (recordVersions.get(key) ?? 0) + 1);
    eventRevision += 1;
    confirmFact(key, event.muted);
    writeDisplay(scope, event.muted);
  }

  // A mute event from a resumed or gap snapshot page describes the record
  // before this generation's table read. A historical mute may keep a scope
  // hidden conservatively, but a historical unmute must not admit content and
  // must not erase a known mute before the table answers; it is also not a
  // newer fact that can block the table merge.
  function applyHistorical(data: unknown): void {
    if (typeof data !== "object" || data === null) return;
    const event = data as { user?: unknown; scope?: unknown; muted?: unknown };
    if (event.user !== deps.account()?.id || typeof event.muted !== "boolean") return;
    const scope = readScope(event.scope);
    if (scope === null) return;
    if (!event.muted) return;
    const key = notificationScopeKey(scope);
    // A table that succeeded in this generation is newer than the historical
    // page event, including an empty table that proved the scope unmuted.
    if (tableLoadedGeneration === confirmationGeneration) return;
    const existing = confirmed.get(key);
    if (existing !== undefined && existing.generation === confirmationGeneration) return;
    writeDisplay(scope, true);
    confirmed.set(key, {
      value: true,
      generation: HISTORICAL_GENERATION,
      revision: recordRevision,
    });
    setConfirmedRevision((revision) => revision + 1);
  }

  // A list answer describes the record when the command ran. Merge it only
  // into scopes that have not changed since the request left, so a live event
  // or a local write always remains the newest word. The record keeps no
  // unmuted tombstones, so a scope the list omits was unmuted: clear a stale
  // local mute that missed the event while disconnected.
  function mergeList(list: NotificationList, sentRecord: Map<string, number>): boolean {
    if (typeof list !== "object" || list === null || !Array.isArray(list.mutes)) return false;
    const listed = new Set<string>();
    for (const item of list.mutes) {
      if (typeof item !== "object" || item === null || typeof item.muted !== "boolean") continue;
      const scope = readScope(item.scope);
      if (scope === null) continue;
      const key = notificationScopeKey(scope);
      listed.add(key);
      // A newer event or accepted command is the newest word. A pending or
      // failed optimistic write is not: keep the list's fact as the trusted
      // fallback so a refused write rolls back to it instead of leaking an
      // explicitly muted scope as unmuted.
      if ((recordVersions.get(key) ?? 0) !== (sentRecord.get(key) ?? 0)) continue;
      recordVersions.set(key, (recordVersions.get(key) ?? 0) + 1);
      confirmFact(key, item.muted);
      if (!pending.has(key)) writeDisplay(scope, item.muted);
    }
    for (const key of new Set([...Object.keys(mutes()), ...confirmed.keys()])) {
      if (listed.has(key)) continue;
      if ((recordVersions.get(key) ?? 0) !== (sentRecord.get(key) ?? 0)) continue;
      if (mutes()[key] !== true && confirmed.get(key)?.value !== true) continue;
      recordVersions.set(key, (recordVersions.get(key) ?? 0) + 1);
      confirmFact(key, false);
      if (!pending.has(key)) writeDisplayKey(key, false);
    }
    return true;
  }

  async function loadMutes(): Promise<void> {
    if (deps.listMutes === undefined) return;
    const account = untrack(() => deps.account()?.id);
    if (account === undefined) return;
    const generation = confirmationGeneration;
    if (
      inFlightLoad !== null &&
      inFlightLoad.epoch === epoch &&
      inFlightLoad.generation === generation &&
      inFlightLoad.account === account
    ) {
      return inFlightLoad.promise;
    }
    const requested = epoch;
    const sentRecord = new Map(recordVersions);
    const promise = (async () => {
      try {
        const list = await deps.listMutes!();
        if (epoch !== requested || untrack(() => deps.account()?.id) !== account) return;
        if (generation !== confirmationGeneration) {
          // The generation changed while this read was in flight (a resumed
          // snapshot, a cursor gap, or a reconnect). The answer belongs to the
          // old generation; make sure the new one has its own read instead of
          // leaving every scope unconfirmed until another reconnect. A
          // generation whose own table already succeeded needs no third read.
          if (tableLoadedGeneration !== confirmationGeneration) void loadMutes();
          return;
        }
        if (mergeList(list, sentRecord)) {
          tableLoadedGeneration = generation;
          // If the table read lands after the projection, fill the projection
          // snapshot with what it now proves: scopes the table lists as muted
          // may already have been excluded from that projection's count, while
          // the remaining scopes were confirmed unmuted there.
          if (projectionSnapshot !== null) {
            projectionSnapshot.tableLoaded = true;
            const listedMuted = new Set<string>();
            for (const item of list.mutes) {
              if (typeof item !== "object" || item === null || item.muted !== true) continue;
              const scope = readScope(item.scope);
              if (scope === null) continue;
              const key = notificationScopeKey(scope);
              listedMuted.add(key);
              const existing = projectionSnapshot.facts.get(key);
              if (existing === undefined || existing.generation !== projectionSnapshot.generation) {
                projectionSnapshot.facts.set(key, {
                  value: true,
                  generation: projectionSnapshot.generation,
                });
              }
            }
            for (const [key, entry] of [...projectionSnapshot.facts]) {
              if (listedMuted.has(key)) continue;
              if (entry.value === true && entry.generation !== projectionSnapshot.generation) {
                projectionSnapshot.facts.delete(key);
              }
            }
          }
          setConfirmedRevision((revision) => revision + 1);
        }
      } catch {
        // An older Space has no list command, or the read failed: every scope
        // without its own event/write confirmation stays unconfirmed.
      }
    })();
    inFlightLoad = { epoch: requested, generation, account, promise };
    try {
      await promise;
    } finally {
      if (inFlightLoad?.promise === promise) inFlightLoad = null;
    }
  }

  // A connection drop, cursor gap, or any rebuild of trusted state invalidates
  // the previous generation's unmuted admissions before new projections land.
  // Known mutes stay in force; every unmuted scope must be confirmed again by
  // this generation's successful list or a fresh event/write.
  function invalidate(): void {
    confirmationGeneration += 1;
    tableLoadedGeneration = null;
    for (const [key, entry] of confirmed) {
      if (!entry.value) confirmed.delete(key);
    }
    setConfirmedRevision((revision) => revision + 1);
  }

  function applyEvent(event: RecordEvent, options?: { historical?: boolean }): boolean {
    if (event.kind !== "neha.notification.muted") return false;
    if (options?.historical === true) applyHistorical(event.data);
    else apply(event.data);
    return true;
  }

  async function setMuted(scope: NotificationScope, value: boolean): Promise<boolean> {
    const key = notificationScopeKey(scope);
    pending.add(key);
    setBusy(key, true);
    return new Promise((resolve) => {
      const queue = queues.get(key) ?? { epoch, writes: [], running: false };
      queue.writes.push({ value, resolve });
      queues.set(key, queue);
      void drain(key, scope, queue);
    });
  }

  async function drain(key: string, scope: NotificationScope, queue: MuteQueue): Promise<void> {
    if (queue.running) return;
    queue.running = true;
    while (queue.writes.length > 0 && queue.epoch === epoch) {
      const write = queue.writes[0];
      if (write === undefined) break;
      const version = (versions.get(key) ?? 0) + 1;
      versions.set(key, version);
      const writeGeneration = confirmationGeneration;
      writeDisplay(scope, write.value);
      let saved = false;
      try {
        await deps.commands.command("notification_mute", { scope, muted: write.value });
        saved = true;
        // The command's event normally arrives first. If it has not, the
        // accepted command is enough to confirm the value the User chose.
        if (queue.epoch === epoch && (versions.get(key) ?? 0) === version) {
          if (writeGeneration === confirmationGeneration) {
            eventRevision += 1;
            confirmFact(key, write.value);
            recordVersions.set(key, (recordVersions.get(key) ?? 0) + 1);
          } else if (write.value) {
            // A known mute is always safe to keep; an old unmute cannot confirm
            // the new generation.
            eventRevision += 1;
            confirmFact(key, true);
            recordVersions.set(key, (recordVersions.get(key) ?? 0) + 1);
          }
          writeDisplay(scope, write.value);
        }
      } catch {
        if (queue.epoch === epoch && (versions.get(key) ?? 0) === version) {
          // Rollback uses the newest confirmed record fact, never another
          // write's optimistic display value. A list answer that landed while
          // the write was pending may have established the fallback fact.
          writeDisplay(scope, confirmed.get(key)?.value === true);
        }
      }
      queue.writes.shift();
      write.resolve(saved);
    }
    queue.running = false;
    if (queues.get(key) === queue) {
      queues.delete(key);
      pending.delete(key);
      setBusy(key, false);
    }
  }

  function reset(): void {
    epoch += 1;
    confirmationGeneration += 1;
    tableLoadedGeneration = null;
    eventRevision = 0;
    inFlightLoad = null;
    for (const queue of queues.values()) {
      for (const write of queue.writes) write.resolve(false);
      queue.writes.length = 0;
    }
    queues.clear();
    versions.clear();
    recordVersions.clear();
    pending.clear();
    confirmed.clear();
    projectionSnapshot = null;
    setConfirmedRevision((revision) => revision + 1);
    setBusyScopes({});
    setMutes({});
  }

  return {
    muted,
    muteState,
    muteIsCurrent,
    muteFact,
    captureAttentionProjection,
    commitAttentionProjection,
    noteAttentionProjection,
    muteStateAtProjection,
    busy,
    setMuted,
    applyEvent,
    loadMutes,
    invalidate,
    reset,
  };
}

// One mute control's pending and refused states. The caller owns the scope and
// its words; this owns the shared interaction so every entry rolls back and
// reports a failure the same way.
export function createNotificationMuteToggle(input: {
  muted: () => boolean;
  change: (muted: boolean) => Promise<boolean>;
  busy?: () => boolean;
}) {
  const [error, setError] = createSignal(false);
  const busy = input.busy ?? (() => false);
  let generation = 0;

  async function toggle(): Promise<void> {
    if (busy()) return;
    const current = ++generation;
    setError(false);
    const saved = await input.change(!input.muted());
    if (!saved && current === generation) setError(true);
  }

  function resetError(): void {
    generation += 1;
    setError(false);
  }

  return {
    muted: input.muted,
    busy,
    error,
    toggle,
    resetError,
    errorText: () => (error() ? t("notify.error") : null),
  };
}
