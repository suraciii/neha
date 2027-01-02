// The Primary Bot's single digest card: when it may open, how it refreshes in
// place, and when the Space forgets the backlog.
//
// The card is never a Message and never a list: one card state lives in
// `ChatState.digest`, so new events replace its summary instead of stacking
// another card, and nothing is written to the Chat stream. It opens only after
// the User returns from being away with at least two items waiting, or when
// the User asks the Primary Bot about progress. The Space decides the backlog
// and generates the summary; a page that is signed in and active stays quiet.

import { untrack } from "solid-js";
import type {
  Commands,
  ComputerUpdateNotice,
  Conversation,
  DigestSnapshotResult,
} from "@/shared/api";
import { isGroup } from "@/shared/api";
import { locale } from "@/shared/i18n";
import { compareSeq } from "@/shared/lib/primitives";
import type { ChatState, DigestCardState, DigestTrigger } from "./store";

// How long the User must be away before returning opens the digest window.
export const DIGEST_AWAY_MS = 15 * 60_000;
// The prefix of the per-account key this browser uses to remember its last
// active instant across visits.
export const DIGEST_LAST_ACTIVE_KEY = "neha.attention.lastActive.v1";
// How often an active visit refreshes that remembered instant.
const DIGEST_SAVE_INTERVAL_MS = 60_000;
// The longest message that still counts as a direct progress question. A
// longer message is work or a document request that merely names a keyword.
const PROGRESS_ASK_MAX_CHARS = 40;
// Code, tooling, and writing contexts that mention progress words without
// asking the Primary Bot about waiting work.
const PROGRESS_ASK_EXCLUDES: readonly RegExp[] = [
  /\bgit\s+status\b/i,
  /\bhttp\s+status\b/i,
  /\bstatus\s*code\b/i,
  /\bprogress\s+bar\b/i,
  /\bcss\b/i,
  /写(?:周报|汇报|报告|总结|文档)/,
];
// Word-bounded progress asks in either language.
const PROGRESS_ASK_PATTERNS: readonly RegExp[] = [
  /进展/,
  /进度/,
  /汇报/,
  /卡住/,
  /卡在/,
  /待办/,
  /什么情况/,
  /忙完/,
  /需要我(?:审批|处理|回复|确认|看)/,
  /有什么.*(?:审批|处理|待办|要我)/,
  /还有.*(?:没处理|待办|卡住|没看)/,
  /(?:处理|做到)到哪/,
  /\bprogress\b/i,
  /\bstatus\b/i,
  /\bcatch me up\b/i,
  /\bwhat happened\b/i,
  /\b(?:anything|any|what'?s|what is)\b[^.!?]{0,24}\b(?:waiting|pending|updates?|stuck|blocked|left|new)\b/i,
  /\bshow me\b.*\b(?:progress|status|pending|waiting|updates?)\b/i,
];

// Whether one User Message asks the Primary Bot to report progress. The card
// answers the same progress question the Bot's own reply does, so only a
// direct progress or stuck-item question words it: an ordinary instruction
// ("summarize this file", "总结这个文件") never opens it, and a code or
// writing context never counts as a progress ask.
export function looksLikeProgressAsk(text: string): boolean {
  const trimmed = text.trim();
  if (trimmed === "" || trimmed.length > PROGRESS_ASK_MAX_CHARS) return false;
  if (PROGRESS_ASK_EXCLUDES.some((pattern) => pattern.test(trimmed))) return false;
  return PROGRESS_ASK_PATTERNS.some((pattern) => pattern.test(trimmed));
}

// The storage key one account's last-active instant uses. An unknown account
// keeps its visit local instead of reading another account's key.
export function digestLastActiveKey(accountId: string | null): string | null {
  return accountId === null ? null : `${DIGEST_LAST_ACTIVE_KEY}:${accountId}`;
}

export interface DigestDeps {
  commands: Commands;
  chat: ChatState;
  updateChat: (patch: Partial<ChatState>) => void;
  // The signed-in User, so only their own Primary Bot Chat qualifies.
  accountId: () => string | null;
  // How many unmuted requests wait for the User in the attention table.
  waitingCount: () => number;
  // How many failed requests the User can retry in the current projection.
  retryableCount: () => number;
  // How many waiting candidates have an unconfirmed mute scope on an older
  // Space without an authoritative count. They are never counted or shown,
  // but a legitimate trigger or an open batch waits for confirmation.
  unknownWaitingCount: () => number;
  // Which Conversation is on screen, so an ask in another Chat opens nothing.
  activeConversation: () => Conversation | null;
  // Re-reads the authoritative attention list after the watermark moves.
  refreshAttention: () => void;
  // The verifiable members of the current projection: waiting request keys
  // plus outcome task:seq identities. A deferred trigger and an open batch
  // record them so a complete calibration can tell the same members apart
  // from a fully replaced batch.
  batchMembers: () => readonly string[];
  // Monotonic count of applied attention projections, so a return across a
  // reconnect can wait for the projection that corresponds to the return.
  attentionGeneration: () => number;
  // A stable key for the projection the background refresh describes. A
  // refresh that arrives with the same key while another background read is
  // in flight is a duplicate; a different key is a newer change to follow up.
  backgroundRefreshKey?: () => string;
  // A stable key for the content an explicit first-open read describes. A
  // newer projection with the same members/outcomes/devices keeps its
  // qualification and may commit; changed content re-reads once.
  contentKey?: () => string;
}

// One gate shared by the model effect and the page's view exit: a card shows
// on its first opening only when at least two items wait, or for a batch the
// view has already reported shown while only actionable items remain.
export function digestCardShouldShow(input: {
  backlog: number;
  shown: boolean;
  keepLast: boolean;
}): boolean {
  return input.backlog >= 2 || (input.shown && input.keepLast);
}

// Whether every recorded member of a batch has disappeared from the current
// projection. An unrecorded batch (or an unreadable current projection) is
// never declared replaced, so older cards keep their conservative behavior.
export function digestBatchReplaced(
  original: readonly string[] | null | undefined,
  current: readonly string[] | null | undefined,
): boolean {
  if (original === undefined || original === null || original.length === 0) return false;
  if (current === undefined || current === null) return false;
  if (current.length === 0) return true;
  const present = new Set(current);
  return !original.some((member) => present.has(member));
}

export interface DigestRuntime {
  // Reads the Space's snapshot and opens or refreshes the one card.
  refresh(trigger: DigestTrigger | "refresh"): Promise<void>;
  // Marks the recent outcomes the page showed seen, up to their newest seq.
  ack(): Promise<void>;
  // Folds or unfolds the card without marking anything seen.
  toggleCollapsed(): void;
  // Closes the card and marks its backlog seen.
  dismiss(): void;
  // Checks whether one outgoing User Message asks about progress.
  noteUserMessage(text: string): void;
  // Flushes an away refresh that could not run while the connection was down.
  connectionChanged(connected: boolean): void;
  // Starts and stops the away-return watcher and the backlog effect.
  start(): void;
  stop(): void;
  dispose(): void;
  // Retires the current batch's in-flight reads and queued triggers without
  // acknowledging anything; a later independent trigger opens fresh.
  retire(): void;
  // Retires the old card and its own reads/queued triggers after a complete
  // replacement while preserving a pending return trigger for the new batch.
  retireCard(): void;
  // Re-evaluates a deferred qualification after the mute table confirms.
  recheckQualification(): void;
  // Applies a newer explicit title intent once keep-last is confirmed below
  // the opening threshold, without issuing another read.
  confirmKeepLast(): void;
  // Whether unconfirmed candidates can still change the opening threshold or
  // the keep-last decision for the current projection.
  isUncertain(): boolean;
  // Updates the shown keep-last card's device row from the current projection
  // without issuing a snapshot read.
  syncKeepLastDevices(devices: readonly ComputerUpdateNotice[]): void;
}

// The Primary Bot's own Chat for this account, when the page knows it. A card
// never appears in a Group, a Board, or another Bot's Chat.
export function primaryBotChatId(chat: ChatState, accountId: string | null): string | null {
  if (accountId === null) return null;
  const primary = chat.bots.find((bot) => bot.primary === true && bot.owner === accountId);
  if (!primary) return null;
  const own = chat.chats.find((known) => known.bot === primary.id && known.owner === accountId);
  return own?.id ?? null;
}

function readStorage(): Storage | null {
  try {
    return typeof window === "undefined" ? null : window.localStorage;
  } catch {
    return null;
  }
}

function readLastActive(accountId: string | null): number | null {
  const key = digestLastActiveKey(accountId);
  if (key === null) return null;
  const raw = readStorage()?.getItem(key);
  if (raw === null || raw === undefined) return null;
  const value = Number(raw);
  return Number.isFinite(value) && value > 0 ? value : null;
}

function writeLastActive(accountId: string | null, at: number): void {
  const key = digestLastActiveKey(accountId);
  if (key === null) return;
  try {
    readStorage()?.setItem(key, String(at));
  } catch {
    // A browser that refuses storage still keeps the visit-local wait.
  }
}

interface TriggerQualification {
  trigger: DigestTrigger | "refresh";
  members: string[];
  generation: number;
  epoch: number;
  revoked: boolean;
  contentKey?: string;
}

interface PendingQualification {
  trigger: DigestTrigger;
  members: string[];
  epoch: number;
  revoked: boolean;
}

export function createDigestRuntime(deps: DigestDeps): DigestRuntime {
  let inflight = false;
  let nextTrigger: TriggerQualification | null = null;
  // Closing or marking the batch seen retires every read and queued trigger
  // that belonged to the batch the User dismissed; a later trigger opens a
  // fresh one.
  let epoch = 0;
  let started = false;
  let hiddenAt: number | null = null;
  let lastActive = 0;
  let lastSaved = 0;
  // An away return that could not read the snapshot while the command
  // connection was down (or before the projection of the return landed); the
  // reconnect/calibration runs it once.
  let pendingAwayRefresh = false;
  // The original qualification of a failed away read kept for a retry. A
  // complete replacement revokes it instead of opening the new batch.
  let pendingAwayQualification: TriggerQualification | null = null;
  // A background refresh that arrived while the projection was stale waits for
  // the fresh projection instead of re-reading the pre-disconnect batch.
  let pendingBackgroundRefresh = false;
  let inflightBackgroundRefresh = false;
  let inflightRefreshKey: string | null = null;
  // A newer explicit ask observed while the same-batch card is temporarily
  // hidden; the next refresh uses it for the title instead of reading twice.
  let pendingCardTrigger: DigestTrigger | null = null;
  // A cold-start away/asked trigger parked until the first attention
  // projection binds the batch identity.
  let pendingFirstTrigger: DigestTrigger | null = null;
  // A projection from before a disconnect is stale: an away trigger waits for
  // the next applied attention projection instead of consuming the trigger
  // against the old cache.
  let projectionStale = false;
  let staleGeneration: number | null = null;
  let awaitingGeneration: number | null = null;
  // Increments whenever the connection drops. A background refresh that was
  // on the wire across a disconnect is stale even if a fresh same-member
  // projection cleared `projectionStale` before its answer landed.
  let connectionEpoch = 0;
  // A background refresh request that arrived while an explicit read with the
  // same projection signature was on the wire; a successful explicit read
  // covers it and only a failed one queues the follow-up.
  let absorbedBackgroundRefresh = false;
  // The qualification of the first-open read currently on the wire: its
  // trigger, original projection members, and generation. A complete
  // calibration that replaces every original member revokes it before commit.
  let inflightQualification: TriggerQualification | null = null;
  // A legitimate trigger (away/asked) that arrived while the mute table was
  // unconfirmed on an older Space. It is not rendered or counted; once the
  // table confirms, the same trigger is judged once against the trusted count,
  // but only while at least one recorded member of the original batch remains.
  let pendingQualification: PendingQualification | null = null;
  let cleanup: (() => void) | null = null;

  function retireBatch(): void {
    epoch += 1;
    nextTrigger = null;
    pendingAwayRefresh = false;
    pendingAwayQualification = null;
    pendingFirstTrigger = null;
    pendingQualification = null;
    inflightQualification = null;
    pendingBackgroundRefresh = false;
    pendingCardTrigger = null;
  }

  function retireCard(): void {
    const { currentBatch, unknown } = untrack(() => ({
      currentBatch: [...deps.batchMembers()],
      unknown: deps.unknownWaitingCount(),
    }));
    // Retiring the old card is not closing the session: keep independent
    // queued triggers whose own members still survive this projection, and
    // drop only a queued background refresh that described the old card.
    if (nextTrigger !== null) {
      if (nextTrigger.trigger === "refresh") {
        nextTrigger = null;
      } else if (
        nextTrigger.epoch !== epoch ||
        (digestBatchReplaced(nextTrigger.members, currentBatch) && unknown === 0)
      ) {
        nextTrigger.revoked = true;
      }
    }
    // A failed away retry is bound to the retired batch and is revoked with
    // it. Only an unbound return waiting for a fresh projection survives, so
    // an ordinary reconnect can open the new batch (Z6) but never replay a
    // failed qualification against a batch it never described.
    if (pendingAwayQualification !== null) {
      pendingAwayRefresh = false;
      pendingAwayQualification = null;
      awaitingGeneration = null;
    }
    if (
      pendingQualification !== null &&
      (pendingQualification.epoch !== epoch ||
        (digestBatchReplaced(pendingQualification.members, currentBatch) && unknown === 0))
    ) {
      pendingQualification = null;
    }
    if (
      inflightQualification !== null &&
      (inflightQualification.epoch !== epoch ||
        (digestBatchReplaced(inflightQualification.members, currentBatch) && unknown === 0))
    ) {
      inflightQualification.revoked = true;
      inflightQualification = null;
    }
    pendingBackgroundRefresh = false;
    pendingCardTrigger = null;
  }

  // An open card may keep its last actionable item after the backlog falls
  // below the opening threshold; the local projection supplies the item and
  // the card never asks the Space for a below-threshold summary.
  function keepLast(current: DigestCardState | null): boolean {
    if (current === null) return false;
    if (digestBatchReplaced(current.members, deps.batchMembers())) return false;
    return deps.waitingCount() > 0 || deps.retryableCount() > 0;
  }

  function parkQualification(trigger: DigestTrigger | "refresh", members: readonly string[]): void {
    if (trigger === "refresh") return;
    if (pendingQualification === null || trigger === "asked") {
      pendingQualification = { trigger, members: [...members], epoch, revoked: false };
    }
  }

  function rememberQualification(trigger: DigestTrigger): void {
    parkQualification(trigger, deps.batchMembers());
  }

  function qualificationReplaced(
    qualification: Pick<TriggerQualification | PendingQualification, "members">,
  ): boolean {
    return digestBatchReplaced(qualification.members, deps.batchMembers());
  }

  function qualificationUncertainGeneration(
    qualification: Pick<TriggerQualification, "generation">,
  ): boolean {
    return (
      deps.attentionGeneration() !== qualification.generation && deps.unknownWaitingCount() > 0
    );
  }

  // Keep the open card for its last actionable item, but an explicit progress
  // ask still renames the trigger to `asked` while keeping the old summary
  // and fingerprint.
  function keepCard(trigger: DigestTrigger | "refresh"): void {
    const snapshot = untrack(() => {
      const card = deps.chat.digest;
      if (card === null) return null;
      const plain = { ...card };
      return {
        current: plain,
        replaced: digestBatchReplaced(plain.members, deps.batchMembers()),
      };
    });
    if (snapshot === null) return;
    const { current, replaced } = snapshot;
    if (replaced) {
      pendingCardTrigger = null;
      return;
    }
    if ((trigger === "asked" || pendingCardTrigger === "asked") && current.trigger !== "asked") {
      deps.updateChat({ digest: { ...current, trigger: "asked" } });
    }
    pendingCardTrigger = null;
  }

  function confirmKeepLast(): void {
    const snapshot = untrack(() => {
      const card = deps.chat.digest;
      if (card === null) return null;
      const plain = { ...card };
      return {
        current: plain,
        replaced: digestBatchReplaced(plain.members, deps.batchMembers()),
      };
    });
    if (snapshot === null || snapshot.replaced) {
      pendingCardTrigger = null;
      return;
    }
    if (pendingCardTrigger !== null) keepCard("refresh");
  }

  function syncKeepLastDevices(devices: readonly ComputerUpdateNotice[]): void {
    untrack(() => {
      const card = deps.chat.digest;
      if (card === null) return;
      const plain = { ...card };
      if (digestBatchReplaced(plain.members, deps.batchMembers())) return;
      if (!keepLast(plain)) return;
      const currentKey = (plain.computerUpdates ?? [])
        .map((notice) => `${notice.computer_id}:${notice.status}`)
        .join(",");
      const nextKey = devices.map((notice) => `${notice.computer_id}:${notice.status}`).join(",");
      if (currentKey === nextKey) return;
      deps.updateChat({
        digest: { ...plain, computerUpdates: devices.map((notice) => ({ ...notice })) },
      });
    });
  }

  function explicitAskPending(): boolean {
    return (
      pendingFirstTrigger === "asked" ||
      pendingQualification?.trigger === "asked" ||
      nextTrigger?.trigger === "asked" ||
      pendingCardTrigger === "asked"
    );
  }

  function refreshKey(): string {
    return untrack(() => {
      if (deps.backgroundRefreshKey !== undefined) return deps.backgroundRefreshKey();
      return [
        `wait:${deps.waitingCount()}`,
        `unknown:${deps.unknownWaitingCount()}`,
        deps.batchMembers().join(","),
        deps.chat.recentOutcomes.map((outcome) => `${outcome.task}:${outcome.seq}`).join(","),
        (deps.chat.computerUpdates ?? [])
          .map((notice) => `${notice.computer_id}:${notice.status}`)
          .join(","),
      ].join("|");
    });
  }

  function contentKey(): string {
    return untrack(() => {
      if (deps.contentKey !== undefined) return deps.contentKey();
      return [
        deps.batchMembers().join(","),
        deps.chat.recentOutcomes.map((outcome) => `${outcome.task}:${outcome.seq}`).join(","),
        (deps.chat.computerUpdates ?? [])
          .map((notice) => `${notice.computer_id}:${notice.status}`)
          .join(","),
      ].join("|");
    });
  }

  function dispatchPendingBackgroundRefresh(): void {
    if (!pendingBackgroundRefresh) return;
    if (projectionStale || deps.commands.isConnected?.() === false) return;
    pendingBackgroundRefresh = false;
    const shouldRefresh = untrack(() => {
      const current = deps.chat.digest;
      if (current === null) return false;
      return !digestBatchReplaced(current.members, deps.batchMembers());
    });
    if (!shouldRefresh) return;
    void refresh("refresh");
  }

  // The local unmuted backlog the digest thresholds, keep-last, and signature
  // share. A snapshot that only counts muted waits must not open a card.
  function localBacklog(): number {
    return deps.waitingCount() + deps.chat.recentOutcomes.length;
  }

  // Unknown candidates can change the threshold only when the trusted backlog
  // is below two and at least one unknown candidate could still make it reach
  // two (or, for an open batch, could keep its last actionable item alive).
  function unknownAffectsThreshold(): boolean {
    const unknown = deps.unknownWaitingCount();
    if (unknown <= 0) return false;
    const backlog = localBacklog();
    if (backlog >= 2) return false;
    if (deps.chat.digest !== null) return true;
    return backlog + unknown >= 2;
  }

  async function runRefresh(trigger: DigestTrigger | "refresh"): Promise<void> {
    if (deps.commands.isConnected?.() === false) {
      if (trigger === "away") pendingAwayRefresh = true;
      return;
    }
    const requestEpoch = epoch;
    const requestConnectionEpoch = connectionEpoch;
    const requestBatch = trigger === "refresh" ? (deps.chat.digest?.fingerprint ?? null) : null;
    if (trigger === "refresh" && requestBatch === null) return;
    const requestRefreshKey = trigger === "refresh" ? refreshKey() : null;
    const qualification: TriggerQualification | null =
      trigger === "refresh"
        ? null
        : {
            trigger,
            members: [...deps.batchMembers()],
            generation: deps.attentionGeneration(),
            epoch: requestEpoch,
            revoked: false,
            contentKey: contentKey(),
          };
    if (qualification !== null) inflightQualification = qualification;
    let snapshot: DigestSnapshotResult;
    try {
      snapshot = await deps.commands.command(
        "digest_snapshot",
        { locale: locale() },
        undefined,
        undefined,
        { certainOnFrameError: true },
      );
    } catch {
      if (absorbedBackgroundRefresh) {
        pendingBackgroundRefresh = true;
        absorbedBackgroundRefresh = false;
      }
      if (requestEpoch !== epoch) return;
      // An older Space or a transient failure stays quiet: no card, no error.
      // An away return keeps its marker so a reconnect can try once more.
      if (trigger === "away") {
        if (qualification === null) {
          pendingAwayRefresh = true;
        } else if (inflightQualification === qualification && !qualification.revoked) {
          if (qualificationReplaced(qualification)) {
            if (deps.unknownWaitingCount() > 0) {
              parkQualification(qualification.trigger, qualification.members);
            }
          } else if (qualificationUncertainGeneration(qualification)) {
            parkQualification(qualification.trigger, qualification.members);
          } else {
            pendingAwayRefresh = true;
            pendingAwayQualification = qualification;
          }
        }
      }
      return;
    }
    if (requestEpoch !== epoch) return;
    // A background refresh may update only the same batch that started it; a
    // card withdrawn or replaced while the read was in flight stays gone.
    if (trigger === "refresh") {
      const current = deps.chat.digest;
      if (current === null || current.fingerprint !== requestBatch) return;
      if (projectionStale || deps.commands.isConnected?.() === false) {
        pendingBackgroundRefresh = true;
        return;
      }
    }
    const staleRefresh =
      trigger === "refresh" &&
      (connectionEpoch !== requestConnectionEpoch ||
        (requestRefreshKey !== null && refreshKey() !== requestRefreshKey));
    if (qualification !== null) {
      // Revalidate the original qualification before committing: a complete
      // calibration that replaced every member of the projection this read
      // described revokes the trigger; an unconfirmed replacement cannot be
      // painted under the old answer either.
      if (
        inflightQualification !== qualification ||
        qualification.revoked ||
        qualification.epoch !== epoch
      ) {
        return;
      }
      if (projectionStale) {
        // A first-open read that left before a disconnect cannot paint until a
        // fresh projection proves the same batch.
        parkQualification(qualification.trigger, qualification.members);
        return;
      }
      if (qualificationReplaced(qualification)) {
        return;
      }
      if (qualificationUncertainGeneration(qualification)) {
        // The generation changed while the mute table is unconfirmed: the
        // answer cannot be committed yet, but the original trigger stays
        // parked with its original members and is re-read once the table
        // confirms and the threshold still holds.
        parkQualification(qualification.trigger, qualification.members);
        return;
      }
      if (qualification.contentKey !== undefined && contentKey() !== qualification.contentKey) {
        // The trigger's qualification still holds (the batch intersects and
        // the threshold still passes), but the projection content it described
        // is no longer current. A shown card whose last actionable item
        // remains takes the newer explicit title in place without re-reading
        // or changing its fingerprint; otherwise drop the stale snapshot and
        // read once against the current projection.
        const card = untrack(() => deps.chat.digest);
        if (
          localBacklog() < 2 &&
          card !== null &&
          keepLast(card) &&
          !digestBatchReplaced(card.members, deps.batchMembers())
        ) {
          keepCard(qualification.trigger);
          return;
        }
        const stillEligible = localBacklog() >= 2 || keepLast(deps.chat.digest);
        if (stillEligible) {
          if (nextTrigger === null || nextTrigger.trigger === "refresh") {
            nextTrigger = {
              trigger: qualification.trigger,
              members: [...deps.batchMembers()],
              generation: deps.attentionGeneration(),
              epoch,
              revoked: false,
            };
          }
          return;
        }
      }
    }
    if (trigger === "away") {
      pendingAwayRefresh = false;
      pendingAwayQualification = null;
    }
    if (trigger === "asked") {
      pendingAwayRefresh = false;
      pendingAwayQualification = null;
      awaitingGeneration = null;
    }
    const localBelowThreshold = deps.chat.attentionLoaded && localBacklog() < 2;
    if (staleRefresh && !localBelowThreshold) {
      // The projection changed while this snapshot was in flight; do not
      // paint a stale snapshot over the newer members or devices. Follow up
      // once after this read settles, unless the card is retired meanwhile.
      pendingBackgroundRefresh = true;
      return;
    }
    if (
      localBelowThreshold ||
      snapshot.backlog < 2 ||
      snapshot.summary === null ||
      snapshot.summary === undefined ||
      snapshot.fingerprint === null ||
      snapshot.fingerprint === undefined
    ) {
      if (unknownAffectsThreshold()) {
        if (deps.chat.digest === null && trigger !== "refresh") {
          parkQualification(trigger, qualification?.members ?? deps.batchMembers());
        } else if (deps.chat.digest !== null && trigger !== "refresh") {
          // The same-batch card is only temporarily hidden behind unconfirmed
          // candidates. Keep the newer explicit intent so the next background
          // refresh titles the card once without a second read.
          if (trigger === "asked" || pendingCardTrigger === null) {
            pendingCardTrigger = trigger;
          }
        }
        return;
      }
      if (keepLast(deps.chat.digest)) {
        keepCard(trigger);
        return;
      }
      if (deps.chat.digest !== null) {
        retireBatch();
        deps.updateChat({ digest: null });
      }
      return;
    }
    if (staleRefresh) {
      pendingBackgroundRefresh = true;
      return;
    }
    const current = deps.chat.digest;
    const opened: DigestTrigger =
      trigger === "refresh"
        ? pendingCardTrigger === "asked"
          ? "asked"
          : (current?.trigger ?? "away")
        : trigger;
    const resolvedTrigger: DigestTrigger = explicitAskPending() ? "asked" : opened;
    const next: DigestCardState = {
      fingerprint: snapshot.fingerprint,
      summary: snapshot.summary,
      source: snapshot.summary_source === "model" ? "model" : "fallback",
      waiting: deps.waitingCount(),
      unreadOutcomes: snapshot.unread_outcomes,
      backlog: snapshot.backlog,
      collapsed: current?.collapsed ?? false,
      trigger: resolvedTrigger,
      computerUpdates: snapshot.computer_updates ?? [],
      members: [...deps.batchMembers()],
    };
    deps.updateChat({ digest: next });
    pendingQualification = null;
    pendingCardTrigger = null;
  }

  async function refresh(trigger: DigestTrigger | "refresh"): Promise<void> {
    let clearedForTrigger = false;
    if (trigger === "refresh") {
      // A shown card's background refresh must not re-read the pre-disconnect
      // batch while the projection is stale; run once the fresh projection
      // lands (or drop it if that projection replaced the batch).
      if (projectionStale) {
        pendingBackgroundRefresh = true;
        return;
      }
    } else {
      pendingBackgroundRefresh = false;
      const current = deps.chat.digest;
      if (
        deps.chat.attentionLoaded &&
        current !== null &&
        digestBatchReplaced(current.members, deps.batchMembers())
      ) {
        // This explicit trigger belongs to the current batch, not to a hidden
        // old card whose recorded members are all gone: retire the old card
        // and its own triggers before binding this one so its epoch cannot
        // cancel the new read. The store write may land on the next flush, so
        // this synchronous path also treats the card as already gone.
        retireCard();
        deps.updateChat({ digest: null });
        clearedForTrigger = true;
      }
      if (trigger === "asked") {
        // A newer explicit progress ask outranks an older parked automatic
        // return for the same batch and any return waiting for a reconnect.
        if (pendingQualification?.trigger === "away") pendingQualification = null;
        pendingAwayRefresh = false;
        pendingAwayQualification = null;
        awaitingGeneration = null;
      }
    }
    if (trigger !== "refresh") {
      const loaded = untrack(() => deps.chat.attentionLoaded);
      if (!loaded) {
        // The first projection binds the batch identity; a trigger that
        // arrives before it must not read a snapshot with no members.
        if (trigger === "asked" || pendingFirstTrigger === null) {
          pendingFirstTrigger = trigger;
        }
        return;
      }
      if (trigger === "away" && pendingFirstTrigger === "asked") return;
      if (trigger === "asked") {
        const stale = untrack(() => projectionStale || deps.commands.isConnected?.() === false);
        if (stale) {
          // The reconnect's fresh projection has not landed yet: bind the ask
          // to the new connection instead of reading the stale batch.
          pendingFirstTrigger = "asked";
          return;
        }
      }
    }
    if (trigger === "away") {
      const loaded = untrack(() => deps.chat.attentionLoaded);
      const generation = untrack(() => deps.attentionGeneration());
      if (loaded && (projectionStale || deps.commands.isConnected?.() === false)) {
        // The only projection we hold predates the return's reconnect. Keep
        // the real away trigger until the projection for this return lands;
        // never judge it against the pre-disconnect cache.
        if (!projectionStale) {
          projectionStale = true;
          staleGeneration = generation;
        }
        pendingAwayRefresh = true;
        pendingAwayQualification = null;
        pendingQualification = null;
        awaitingGeneration = staleGeneration ?? generation;
        return;
      }
      // A return with nothing to summarize and an attention table already read
      // needs no Model or command at all.
      const backlog = localBacklog();
      if (deps.chat.attentionLoaded && backlog < 2) {
        const currentCard = clearedForTrigger ? null : deps.chat.digest;
        if (unknownAffectsThreshold()) {
          if (currentCard === null) {
            rememberQualification(trigger);
          }
          return;
        }
        pendingAwayRefresh = false;
        pendingAwayQualification = null;
        if (keepLast(currentCard)) {
          keepCard(trigger);
          return;
        }
        if (currentCard !== null) {
          retireBatch();
          deps.updateChat({ digest: null });
        }
        return;
      }
    }
    if (trigger === "refresh") {
      const current = deps.chat.digest;
      if (current === null) return;
      if (
        deps.unknownWaitingCount() === 0 &&
        digestBatchReplaced(current.members, deps.batchMembers())
      ) {
        retireBatch();
        deps.updateChat({ digest: null });
        return;
      }
      const backlog = localBacklog();
      if (backlog < 2) {
        if (unknownAffectsThreshold()) return;
        if (keepLast(current)) {
          keepCard(trigger);
          return;
        }
        retireBatch();
        deps.updateChat({ digest: null });
        return;
      }
    }
    if (inflight) {
      // A refresh that arrives while a read is on its way runs once after it;
      // an explicit open outranks the refresh it interrupted. A queued open
      // keeps its own original qualification so a replaced batch cannot be
      // opened by the trigger that waited behind the first read. A newer
      // explicit progress ask outranks an automatic away queued before it.
      if (trigger === "refresh") {
        if (inflightRefreshKey !== null && refreshKey() === inflightRefreshKey) {
          // Any same-signature read in flight absorbs a background follow-up.
          // If it was an explicit read and it fails, the catch queues the
          // background retry; a successful explicit read already covers it.
          if (!inflightBackgroundRefresh) absorbedBackgroundRefresh = true;
          return;
        }
        if (inflightBackgroundRefresh) {
          // A changed signature while another background read is in flight is
          // a real follow-up.
          pendingBackgroundRefresh = true;
          return;
        }
        if (nextTrigger === null || nextTrigger.trigger === "refresh") {
          nextTrigger = {
            trigger: "refresh",
            members: [],
            generation: deps.attentionGeneration(),
            epoch,
            revoked: false,
          };
        }
        return;
      }
      const queued: TriggerQualification = {
        trigger,
        members: [...deps.batchMembers()],
        generation: deps.attentionGeneration(),
        epoch,
        revoked: false,
      };
      if (
        trigger === "asked" ||
        nextTrigger === null ||
        nextTrigger.revoked ||
        nextTrigger.epoch !== epoch ||
        nextTrigger.trigger !== "asked"
      ) {
        nextTrigger = queued;
      }
      return;
    }
    inflight = true;
    inflightBackgroundRefresh = trigger === "refresh";
    inflightRefreshKey = refreshKey();
    try {
      await runRefresh(trigger);
    } finally {
      inflight = false;
      inflightBackgroundRefresh = false;
      absorbedBackgroundRefresh = false;
      inflightQualification = null;
      inflightRefreshKey = null;
      const queued = nextTrigger;
      nextTrigger = null;
      if (queued !== null) {
        if (queued.trigger === "refresh") {
          pendingBackgroundRefresh = false;
          void refresh("refresh");
        } else if (queued.revoked || queued.epoch !== epoch) {
          // The queued trigger's own projection was fully replaced while it
          // waited; revoke it instead of opening a card for the new batch.
          dispatchPendingBackgroundRefresh();
        } else if (qualificationReplaced(queued)) {
          if (deps.unknownWaitingCount() > 0) {
            parkQualification(queued.trigger, queued.members);
          }
          dispatchPendingBackgroundRefresh();
        } else if (qualificationUncertainGeneration(queued)) {
          parkQualification(queued.trigger, queued.members);
          dispatchPendingBackgroundRefresh();
        } else {
          // An explicit ask outranks a queued background follow-up.
          pendingBackgroundRefresh = false;
          void refresh(queued.trigger);
        }
      } else {
        dispatchPendingBackgroundRefresh();
      }
    }
  }

  async function ack(): Promise<void> {
    // Mark only what the page actually showed. A Task that finished after the
    // snapshot keeps its newer seq and stays unread; with no shown outcome the
    // call advances nothing instead of swallowing new work.
    retireBatch();
    let upToSeq: string | null = null;
    for (const outcome of deps.chat.recentOutcomes) {
      if (upToSeq === null || compareSeq(outcome.seq, upToSeq) > 0) upToSeq = outcome.seq;
    }
    deps.updateChat({ digest: null, recentOutcomes: [] });
    if (upToSeq === null) return;
    try {
      await deps.commands.command("digest_ack", { up_to_seq: upToSeq }, undefined, undefined, {
        certainOnFrameError: true,
      });
      deps.refreshAttention();
    } catch {
      // An older Space keeps no watermark; the page stays quiet either way.
    }
  }

  function toggleCollapsed(): void {
    const current = deps.chat.digest;
    if (current === null) return;
    deps.updateChat({ digest: { ...current, collapsed: !current.collapsed } });
  }

  function dismiss(): void {
    void ack();
  }

  function noteUserMessage(text: string): void {
    if (!looksLikeProgressAsk(text)) return;
    const conversation = deps.activeConversation();
    if (conversation === null || isGroup(conversation)) return;
    const primary = primaryBotChatId(deps.chat, deps.accountId());
    if (primary === null || conversation.id !== primary) return;
    void refresh("asked");
  }

  function onReturn(): void {
    void refresh("away");
  }

  // The latest activity any tab of this account wrote. A tab that returns
  // while another tab stayed active reads that newer instant and stays quiet.
  function newestActive(): number {
    const stored = readLastActive(deps.accountId());
    return stored === null ? lastActive : Math.max(lastActive, stored);
  }

  function awaySince(now: number, last: number): boolean {
    // Both the hidden instant and the remembered activity must be old: a tab
    // another tab kept active in the last fifteen minutes is not away.
    const latest = Math.max(last, hiddenAt ?? 0);
    return latest > 0 && now - latest >= DIGEST_AWAY_MS;
  }

  function onVisibility(): void {
    const now = Date.now();
    if (document.visibilityState === "hidden") {
      hiddenAt = now;
      lastActive = now;
      writeLastActive(deps.accountId(), now);
      return;
    }
    // Decide before writing this visit's instant, so a hidden window that
    // returns after the threshold still notices it was away.
    const away = awaySince(now, newestActive());
    hiddenAt = null;
    lastActive = now;
    writeLastActive(deps.accountId(), now);
    if (away) onReturn();
  }

  function onFocus(): void {
    const now = Date.now();
    // A visible window on another display can lose focus for longer than the
    // threshold, and a closed lid wakes into focus; both decide before this
    // focus writes its own instant.
    const away = awaySince(now, newestActive());
    hiddenAt = null;
    lastActive = now;
    writeLastActive(deps.accountId(), now);
    if (away) onReturn();
  }

  function onBlur(): void {
    const now = Date.now();
    lastActive = now;
    writeLastActive(deps.accountId(), now);
  }

  function onPageHide(): void {
    const now = Date.now();
    lastActive = now;
    writeLastActive(deps.accountId(), now);
  }

  function touch(): void {
    const now = Date.now();
    if (now - lastActive >= DIGEST_AWAY_MS) onReturn();
    lastActive = now;
    if (now - lastSaved >= DIGEST_SAVE_INTERVAL_MS) {
      lastSaved = now;
      writeLastActive(deps.accountId(), now);
    }
  }

  function connectionChanged(connected: boolean): void {
    if (!connected) {
      connectionEpoch += 1;
      if (untrack(() => deps.chat.attentionLoaded)) {
        projectionStale = true;
        staleGeneration = untrack(() => deps.attentionGeneration());
      }
      return;
    }
    if (pendingBackgroundRefresh && !projectionStale) {
      dispatchPendingBackgroundRefresh();
      return;
    }
    if (!pendingAwayRefresh) return;
    if (projectionStale && untrack(() => deps.chat.attentionLoaded)) {
      // A reconnect notifies the connection before the recovery page lands.
      // Keep the away trigger until the new projection answers.
      awaitingGeneration = staleGeneration ?? untrack(() => deps.attentionGeneration());
      return;
    }
    flushPendingAway();
  }

  function flushPendingAway(): void {
    const qualification = pendingAwayQualification;
    pendingAwayRefresh = false;
    pendingAwayQualification = null;
    awaitingGeneration = null;
    if (qualification !== null) {
      if (qualification.revoked) return;
      if (qualificationReplaced(qualification)) {
        if (deps.unknownWaitingCount() > 0) {
          parkQualification(qualification.trigger, qualification.members);
        }
        return;
      }
      if (qualificationUncertainGeneration(qualification)) {
        parkQualification(qualification.trigger, qualification.members);
        return;
      }
    }
    void refresh("away");
  }

  function start(): void {
    if (started || typeof window === "undefined") return;
    started = true;
    const now = Date.now();
    lastActive = now;
    lastSaved = now;
    const stored = readLastActive(deps.accountId());
    // A visit that returns to a remembered active time after the threshold
    // opens the digest window. The first visit writes its own time.
    if (stored !== null && now - stored >= DIGEST_AWAY_MS) onReturn();
    writeLastActive(deps.accountId(), now);
    hiddenAt = document.visibilityState === "hidden" ? now : null;
    const listeners: Array<[string, EventListener, AddEventListenerOptions | undefined]> = [
      ["pointerdown", touch, { passive: true }],
      ["keydown", touch, { passive: true }],
      ["wheel", touch, { passive: true }],
      ["touchstart", touch, { passive: true }],
      ["focus", onFocus, undefined],
      ["blur", onBlur, undefined],
      ["pagehide", onPageHide, undefined],
    ];
    for (const [event, listener, options] of listeners) {
      window.addEventListener(event, listener, options);
    }
    document.addEventListener("visibilitychange", onVisibility);
    cleanup = () => {
      for (const [event, listener, options] of listeners) {
        window.removeEventListener(event, listener, options);
      }
      document.removeEventListener("visibilitychange", onVisibility);
      cleanup = null;
    };
  }

  function stop(): void {
    if (!started) return;
    started = false;
    hiddenAt = null;
    projectionStale = false;
    staleGeneration = null;
    awaitingGeneration = null;
    cleanup?.();
  }

  function dispose(): void {
    retireBatch();
    stop();
  }

  function retire(): void {
    retireBatch();
  }

  function recheckQualification(): void {
    untrack(() => {
      const generation = deps.attentionGeneration();
      if (projectionStale && staleGeneration !== null && generation !== staleGeneration) {
        projectionStale = false;
        staleGeneration = null;
      }
      // While the held projection predates a disconnect, a parked trigger must
      // wait for the fresh projection instead of re-reading the stale batch.
      if (projectionStale) return;
      if (pendingFirstTrigger !== null && deps.chat.attentionLoaded) {
        const trigger = pendingFirstTrigger;
        pendingFirstTrigger = null;
        // An explicit trigger reads the fresh snapshot once and also covers the
        // background follow-up waiting for the same projection.
        pendingBackgroundRefresh = false;
        void refresh(trigger);
        return;
      }
      if (pendingAwayRefresh) {
        const qualification = pendingAwayQualification;
        if (qualification !== null) {
          if (
            qualification.revoked ||
            qualification.epoch !== epoch ||
            (qualificationReplaced(qualification) && deps.unknownWaitingCount() === 0)
          ) {
            pendingAwayRefresh = false;
            pendingAwayQualification = null;
            awaitingGeneration = null;
          } else if (
            qualificationReplaced(qualification) ||
            qualificationUncertainGeneration(qualification)
          ) {
            pendingAwayRefresh = false;
            pendingAwayQualification = null;
            awaitingGeneration = null;
            parkQualification(qualification.trigger, qualification.members);
          } else if (
            awaitingGeneration !== null &&
            deps.chat.attentionLoaded &&
            generation !== awaitingGeneration
          ) {
            awaitingGeneration = null;
            pendingAwayRefresh = false;
            pendingAwayQualification = null;
            pendingBackgroundRefresh = false;
            void refresh("away");
            return;
          }
        } else if (
          awaitingGeneration !== null &&
          deps.chat.attentionLoaded &&
          generation !== awaitingGeneration
        ) {
          awaitingGeneration = null;
          pendingAwayRefresh = false;
          pendingBackgroundRefresh = false;
          void refresh("away");
          return;
        }
      }
      if (pendingBackgroundRefresh) {
        pendingBackgroundRefresh = false;
        const current = untrack(() => deps.chat.digest);
        if (current !== null && !digestBatchReplaced(current.members, deps.batchMembers())) {
          void refresh("refresh");
        }
      }
      // Each trigger keeps its own members and revocation: a full replacement
      // observed on any complete projection permanently revokes it, without
      // borrowing the in-flight read's conclusion for a newer queued trigger.
      if (inflightQualification !== null) {
        if (qualificationReplaced(inflightQualification) && deps.unknownWaitingCount() === 0) {
          inflightQualification.revoked = true;
          inflightQualification = null;
        }
      }
      if (nextTrigger !== null && nextTrigger.trigger !== "refresh" && !nextTrigger.revoked) {
        if (
          nextTrigger.epoch !== epoch ||
          (qualificationReplaced(nextTrigger) && deps.unknownWaitingCount() === 0)
        ) {
          nextTrigger.revoked = true;
        }
      }
      if (pendingQualification !== null) {
        if (unknownAffectsThreshold()) return;
        const pending = pendingQualification;
        pendingQualification = null;
        if (pending.revoked || pending.epoch !== epoch || qualificationReplaced(pending)) {
          pendingCardTrigger = null;
        } else if (localBacklog() >= 2) {
          pendingCardTrigger = null;
          void refresh(pending.trigger);
          return;
        } else {
          // The same batch is still shown with its last actionable item: apply
          // the newer explicit title in place and clean both intent channels
          // without a new read or a new fingerprint. A first open or replaced
          // batch is never widened here.
          const card = untrack(() => deps.chat.digest);
          if (
            card !== null &&
            keepLast(card) &&
            !digestBatchReplaced(card.members, deps.batchMembers())
          ) {
            keepCard(pending.trigger);
          } else {
            pendingCardTrigger = null;
          }
        }
      }
      if (pendingCardTrigger !== null) {
        if (unknownAffectsThreshold()) return;
        const trigger = pendingCardTrigger;
        const card = untrack(() => deps.chat.digest);
        if (
          card === null ||
          keepLast(card) === false ||
          digestBatchReplaced(card.members, deps.batchMembers())
        ) {
          pendingCardTrigger = null;
          return;
        }
        keepCard(trigger);
        pendingCardTrigger = null;
      }
    });
  }
  function isUncertain(): boolean {
    return unknownAffectsThreshold();
  }

  return {
    refresh,
    ack,
    toggleCollapsed,
    dismiss,
    noteUserMessage,
    connectionChanged,
    start,
    stop,
    dispose,
    retire,
    retireCard,
    recheckQualification,
    confirmKeepLast,
    isUncertain,
    syncKeepLastDevices,
  };
}
