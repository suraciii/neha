// The dual-surface triage deck: a phone full-screen single card flow and a
// desktop centered overlay with the queue on the left and one card on the
// right. The deck upgrades the existing BoardRequestsSheet entry and keeps
// the queue suspended behind the shell's return bar while the reader visits a
// full conversation.
import type { JSX } from "@solidjs/web";
import { Portal } from "@solidjs/web";
import {
  createEffect,
  createMemo,
  createSignal,
  createTrackedEffect,
  createUniqueId,
  For,
  flush,
  Loading,
  onCleanup,
  Show,
  untrack,
} from "solid-js";
import { spaceEndpoints } from "@/generated/endpoints";
import type { ConversationCache, ThreadCache } from "@/pages/chat";
import type {
  Account,
  Approval,
  AttentionEntry,
  AttentionItem,
  BoardTaskOutcome,
  BoardView,
  Bot,
  BotPicture,
  Chat,
  Commands,
  Computer,
  ComputerUpdateNotice,
  ControlDecision,
  Group,
  GroupApproval,
  NotificationScope,
  OutgoingDraftValues,
  QuestionDecision,
  QuestionView,
  SummonAttentionItem,
  TaskRequestAttentionItem,
  TaskView,
  User,
  VaultEntry,
  VaultRequest,
} from "@/shared/api";
import {
  openSpaceFileInDesktop,
  localComputerId as readLocalComputerId,
  saveSpaceFileAsInDesktop,
  spacePageBridge,
} from "@/shared/desktop";
import { locale, t } from "@/shared/i18n";
import {
  isAudienceApproval,
  isHighRiskApproval,
  normalizeOutgoingDraftValues,
} from "@/shared/lib/chat";
import {
  computerUpdateAvailableHint,
  computerUpdateReason,
  computerUpdateStatusLabel,
} from "@/shared/lib/computers";
import {
  type AttentionGroups,
  type AttentionLocalHandled,
  type AttentionMuteLookup,
  type AttentionSheetTarget,
  attentionId,
  attentionMemberIdentities,
  localHandledCounts,
  outcomeDeliverables,
  projectAttentionGroups,
} from "@/shared/lib/domain";
import { localizedFailureCopy, messageFor } from "@/shared/lib/errors";
import { timeOfDay } from "@/shared/lib/format";
import {
  createMediaQuery,
  createNowTicker,
  holdFocusIn,
  isModalOpen,
  isTopShortcutLayer,
  openShortcutLayer,
  useReducedMotion,
} from "@/shared/lib/interaction";
import type { ActionTarget } from "@/shared/lib/navigation";
import { type CredentialSubmission, submitCredentialAnswer } from "@/shared/lib/vault";
import Button from "@/shared/ui/Button";
import DialogShell from "@/shared/ui/DialogShell";
import type { IconName } from "@/shared/ui/Icon";
import Icon from "@/shared/ui/Icon";
import IconButton from "@/shared/ui/IconButton";
import {
  CredentialDialog,
  type QuestionDraft,
  setQuestionShortcutHandoff,
  type TaskRefCardReference,
} from "@/widgets/answer-cards";
import PageViewer from "@/widgets/page-viewer";
import ConversationSlice, { type TriageConversationActions } from "./ConversationSlice";
import {
  approvalCanLast,
  buildTriageProjection,
  EXPIRY_SOON_MS,
  evaluateVerticalSwipe,
  moveKeyToEnd,
  nearestVisibleKey,
  partitionQueue,
  reconcileTriageOrder,
  machineOwnerFirstUse as sharedMachineOwnerFirstUse,
  type TriageConversationTarget,
  type TriageItem,
  triageProgress,
  triageRoundKey,
  unconfirmedAttentionCount,
} from "./triageQueue";
import { createTriageSliceReader } from "./useTriageSlice";
import "./TriageDeck.css";

const ADVANCE_MS = 450;
const MOTION_MS = 200;
const NOTICE_MS = 4_000;
const FLASH_MS = 3_000;
const INTERACTIVE_SELECTOR =
  "input, textarea, select, button, a, label, summary, [contenteditable]:not([contenteditable='false']), [role='button'], pre, code, .approval__steps, .approval__command, .question__option, .triage__reply";

export interface BoardRequestsSheetProps {
  // One attention item to land on when the deck opens from a 1:1 wait row.
  focusAttentionId?: string | null;
  entries: AttentionEntry[];
  outcomes: BoardTaskOutcome[];
  boards: BoardView[];
  groups?: Group[];
  chats?: Chat[];
  attentionGroups?: AttentionGroups;
  users?: User[];
  bots?: Bot[];
  computers?: Computer[];
  computerUpdates?: ComputerUpdateNotice[];
  account: Account;
  commands: Commands;
  vaultEntries?: VaultEntry[];
  summons?: SummonAttentionItem[];
  taskRequests?: TaskRequestAttentionItem[];
  attentionItems?: AttentionItem[];
  notificationMuted?: (scope: NotificationScope) => boolean;
  notificationMuteState?: AttentionMuteLookup;
  notificationMuteCurrent?: (scope: NotificationScope) => boolean;
  // The page's effective authoritative waiting count. A positive count that
  // the local queue cannot show (for example an old-generation mute whose
  // unmute event was missed) must not be reported as a cleared round.
  waitingRequests?: number;
  // Whether waitingRequests is a current-generation explicit total rather than
  // an older Space's local fallback. An explicit total is authoritative over
  // an older trusted count; the fallback keeps temporarily unknown members.
  waitingRequestsAuthoritative?: boolean;
  // The projection generation that produced waitingRequests and whether the
  // host already reconciled local answers into that number. A component host
  // can omit the generation; it then reconciles its own successes by member.
  waitingRequestsGeneration?: number;
  waitingRequestsReconciled?: boolean;
  // Reports a locally answered request key and the send-time projection
  // context so the host's shared effective remainder can deduct it once
  // before the next attention projection lands.
  onWaitingHandled?: (key: string, context?: AttentionLocalHandled) => void;
  tasks?: TaskView[];
  pageEvents?: number;
  soloLocal?: boolean;
  publicPagesEnabled?: boolean;
  conversationCache?: ConversationCache;
  threadCache?: ThreadCache;
  offline?: boolean;
  suspended?: boolean;
  // A one-shot group the digest asked this opening to bring forward.
  targetSection?: AttentionSheetTarget | null;
  onTargetConsumed?: () => void;
  onTriageState?: (state: { remaining: number; currentHandled: boolean }) => void;
  onRegisterBack?: (handler: (() => boolean) | null) => void;
  onOpenApprovalsSettings?: () => void;
  onOpen: (board: string, request: string) => void;
  onOpenConversation?: (entry: AttentionEntry) => void;
  onOpenFullConversation?: (target: TriageConversationTarget) => void;
  onOpenOutcome: (outcome: BoardTaskOutcome) => void;
  onOpenComputer?: (computer: string) => void;
  onOpenTaskRef?: (reference: TaskRefCardReference) => Promise<string | null> | string | null;
  onOpenAction?: (target: ActionTarget) => Promise<string | null> | string | null;
  onChanged: () => void;
  onMarkSeen?: () => void;
  onControlRequest?: (
    bot: string,
    run: string,
    request: string,
    decision: ControlDecision,
  ) => Promise<void> | void;
  onClose: () => void;
}

function parseTime(value: string | null | undefined): number | null {
  if (!value) return null;
  const parsed = Date.parse(value);
  return Number.isFinite(parsed) ? parsed : null;
}

function credentialRequestWaiting(request: VaultRequest): boolean {
  return (
    request.saved !== true &&
    request.declined !== true &&
    request.expired !== true &&
    request.granted_entry == null
  );
}

function isTypingTarget(target: EventTarget | null): boolean {
  if (!(target instanceof Element)) return false;
  if (target instanceof HTMLElement && target.isContentEditable) return true;
  return (
    target.closest("input, textarea, select, [contenteditable]:not([contenteditable='false'])") !==
    null
  );
}

function kindIcon(kind: TriageItem["kind"]): IconName {
  switch (kind) {
    case "approval":
      return "shield";
    case "question":
      return "message";
    case "credential":
      return "key";
    case "control_request":
      return "monitor";
    case "review":
      return "check";
    case "blocked":
    case "failed":
      return "alert";
    case "summon":
      return "message";
  }
}

export default function TriageDeck(props: BoardRequestsSheetProps) {
  const titleId = createUniqueId();
  const opener = document.activeElement instanceof HTMLElement ? document.activeElement : null;
  const localizedFailure = (raw: string): string => {
    const copy = localizedFailureCopy(
      raw,
      undefined,
      locale(),
      props.account.role === "owner" || props.account.role === "admin",
    );
    return copy === null ? raw : t(copy.key, copy.params);
  };
  const phone = createMediaQuery("(max-width: 900px)");
  const reducedMotion = useReducedMotion();
  const now = createNowTicker(30_000);

  const queueProjection = createMemo(() =>
    buildTriageProjection({
      entries: props.entries,
      summons: props.summons,
      taskRequests: props.taskRequests,
      boards: props.boards,
      groups: props.groups,
      chats: props.chats,
      bots: props.bots,
      tasks: props.tasks,
      attentionItems: props.attentionItems,
      notificationMuted: props.notificationMuted,
      notificationMuteState: props.notificationMuteState,
      notificationMuteCurrent: props.notificationMuteCurrent,
      now: now(),
    }),
  );
  // The request identities currently named by the projection, shared by the
  // local handled context, expiry pruning, and round-aware focus checks.
  const memberIdentities = createMemo(() =>
    attentionMemberIdentities({
      entries: props.entries,
      summons: props.summons,
      taskRequests: props.taskRequests,
      attentionItems: props.attentionItems,
    }),
  );
  const [expiredRounds, setExpiredRounds] = createSignal<Set<string>>(new Set(), {
    ownedWrite: true,
  });
  const items = createMemo(() =>
    queueProjection().items.filter((item) => !expiredRounds().has(triageRoundKey(item))),
  );
  const withheld = createMemo(() =>
    queueProjection().withheld.filter((item) => !expiredRounds().has(triageRoundKey(item))),
  );
  const mutedKeys = createMemo(() => new Set(queueProjection().mutedKeys));
  const unconfirmed = createMemo(() =>
    unconfirmedAttentionCount({
      entries: props.entries,
      summons: props.summons,
      taskRequests: props.taskRequests,
      boards: props.boards,
      groups: props.groups,
      chats: props.chats,
      bots: props.bots,
      tasks: props.tasks,
      attentionItems: props.attentionItems,
      notificationMuted: props.notificationMuted,
      notificationMuteState: props.notificationMuteState,
      notificationMuteCurrent: props.notificationMuteCurrent,
    }),
  );
  const itemsByKey = createMemo(() => new Map(items().map((item) => [item.key, item])));
  const liveKeys = createMemo(() => items().map((item) => item.key));
  const withheldByKey = createMemo(() => new Map(withheld().map((item) => [item.key, item])));
  // Items temporarily hidden by an unconfirmed or muted scope stay known: they
  // keep their order slot and selected key, never render, and restore in place
  // once the projection confirms them. Only an item gone from both lists is a
  // real removal (answered elsewhere, expired, or dismissed).
  const hiddenKeys = createMemo(() => {
    const visible = itemsByKey();
    const hidden = new Set<string>();
    for (const item of withheld()) {
      if (!visible.has(item.key)) hidden.add(item.key);
    }
    return hidden;
  });
  const knownKeys = createMemo(() => {
    const seen = new Set<string>();
    const keys: string[] = [];
    for (const key of liveKeys()) {
      if (seen.has(key)) continue;
      seen.add(key);
      keys.push(key);
    }
    for (const item of withheld()) {
      if (seen.has(item.key)) continue;
      seen.add(item.key);
      keys.push(item.key);
    }
    return keys;
  });
  const projection = createMemo<AttentionGroups>(() => {
    if (props.attentionGroups !== undefined) return props.attentionGroups;
    return projectAttentionGroups({
      entries: props.entries,
      outcomes: props.outcomes,
      boards: props.boards,
      groups: props.groups ?? [],
      account: props.account,
    });
  });

  const [order, setOrder] = createSignal<string[]>([]);
  const visibleOrder = createMemo(() => order().filter((key) => !hiddenKeys().has(key)));
  // The key the reader was on before it was temporarily withheld. It is kept
  // apart from currentKey (which is always an operable, visible card) so a
  // confirmed mute can move the deck to the nearest visible card while the
  // hidden card can still restore in place when the reader has not chosen
  // another card since.
  const [restoreKeys, setRestoreKeys] = createSignal<string[]>([]);
  const [currentKey, setCurrentKey] = createSignal<string | null>(
    untrack(() => {
      const focus = props.focusAttentionId ?? null;
      return focus !== null && knownKeys().includes(focus) ? focus : null;
    }),
  );
  // Handled marks are round identities, not bare keys: a Task's next blocked
  // round under the same key must remain reachable after the previous round
  // was handled.
  const [handledRounds, setHandledRounds] = createSignal<Set<string>>(new Set());
  const handledSnapshots = new Map<string, TriageItem>();
  const [handledCount, setHandledCount] = createSignal(0);
  const [itemSnapshots, setItemSnapshots] = createSignal<Map<string, TriageItem>>(new Map());
  const [initialized, setInitialized] = createSignal(false);
  const [busyKey, setBusyKey] = createSignal<string | null>(null);
  const [settling, setSettling] = createSignal<{
    key: string;
    identity: string;
    label: string;
  } | null>(null);
  const [error, setError] = createSignal<{
    key: string;
    identity: string;
    message: string;
  } | null>(null);
  const [removedNotice, setRemovedNotice] = createSignal<
    { key: "triage.status.expired" | "triage.status.elsewhere" } | { text: string } | null
  >(null);
  const [plusFlash, setPlusFlash] = createSignal(0);
  const [moved, setMoved] = createSignal<{ key: string; previousOrder: string[] } | null>(null);
  const [motion, setMotion] = createSignal<{ outgoing: string; incoming: string } | null>(null);
  const [moving, setMoving] = createSignal(false);
  const [directoryOpen, setDirectoryOpen] = createSignal(false);
  const [helpOpen, setHelpOpen] = createSignal(false);
  const [finishPreview, setFinishPreview] = createSignal(false);
  // Which non-waiting section the current preview was opened for, so its
  // neutral title names the group without retaining the one-shot target prop.
  const [previewSection, setPreviewSection] = createSignal<AttentionSheetTarget | null>(null);
  const [previewPage, setPreviewPage] = createSignal<string | null>(null);
  const [replyFocusToken, setReplyFocusToken] = createSignal(0);
  const [replyBusy, setReplyBusy] = createSignal(false, { ownedWrite: true });
  const [replyFocused, setReplyFocused] = createSignal(false, { ownedWrite: true });
  const [fileBusy, setFileBusy] = createSignal<string | null>(null);
  const [fileNotice, setFileNotice] = createSignal<string | null>(null);
  const [finishError, setFinishError] = createSignal<string | null>(null);
  const [outcomeBusy, setOutcomeBusy] = createSignal<string | null>(null);
  const [localComputer, setLocalComputer] = createSignal<string | null | undefined>(undefined);
  const [loadedComputers, setLoadedComputers] = createSignal<Computer[] | undefined>(undefined);
  const [otherSpacesWaiting, setOtherSpacesWaiting] = createSignal(0);
  const [suspendedHandled, setSuspendedHandled] = createSignal(false);
  const questionDrafts = new Map<string, QuestionDraft>();
  const replyDrafts = new Map<string, string>();
  const outgoingDrafts = new Map<string, OutgoingDraftValues>();
  const [localHandledGeneration, setLocalHandledGeneration] = createSignal(
    new Map<string, AttentionLocalHandled>(),
  );
  const [credentialEdit, setCredentialEdit] = createSignal<{
    key: string;
    request: VaultRequest;
    botName: string;
    botPicture?: BotPicture | null;
  } | null>(null);
  let credentialTrigger: HTMLButtonElement | undefined;
  let credentialReturnKey: string | null = null;
  let credentialCommandKey: string | null = null;
  const [drag, setDrag] = createSignal<{ dx: number; dy: number } | null>(null);

  const roundKeyForItemKey = (key: string): string => {
    const item = itemsByKey().get(key) ?? withheldByKey().get(key) ?? itemSnapshots().get(key);
    return item === undefined ? key : triageRoundKey(item);
  };
  const isHandledRound = (key: string): boolean => handledRounds().has(roundKeyForItemKey(key));

  createEffect(
    () => props.focusAttentionId,
    (focus) => {
      if (focus === null || focus === undefined) return;
      if (untrack(() => knownKeys()).includes(focus) && !untrack(() => isHandledRound(focus))) {
        setCurrentKey(focus);
        setFinishPreview(false);
        setDirectoryOpen(false);
      }
    },
  );

  let panel: HTMLDivElement | undefined;
  let finishTitle: HTMLElement | undefined;
  let lastPanelFocus: HTMLElement | null = null;
  let advanceTimer: number | undefined;
  let noticeTimer: number | undefined;
  let noticeTarget: string | null = null;
  let credentialLossNoticeKey: string | null = null;
  let flashTimer: number | undefined;
  let motionTimer: number | undefined;
  let suspendedKey: string | null = null;
  let suspendedHidden = false;
  let pendingSelection: string | null = null;
  let lastHiddenKeys = new Set<string>();
  let computersRequested = false;
  let disposed = false;

  const reader = createTriageSliceReader({
    commands: props.commands,
    conversationCache: props.conversationCache,
    threadCache: props.threadCache,
    chats: () => props.chats ?? [],
    groups: () => props.groups ?? [],
  });

  const offline = () =>
    props.offline === true || (typeof navigator !== "undefined" && navigator.onLine === false);
  const phoneOffline = offline;

  const computers = () => {
    const known = props.computers;
    return known !== undefined && known.length > 0 ? known : loadedComputers();
  };

  createEffect(
    () => (props.computers?.length ?? 0) > 0,
    (shellHasComputers) => {
      if (computersRequested || shellHasComputers) return;
      computersRequested = true;
      void props.commands.command("computer_list").then(
        (list) => {
          if (!disposed) setLoadedComputers(list);
        },
        () => {},
      );
    },
  );

  createEffect(
    () => true,
    () => {
      void readLocalComputerId().then(
        (id) => {
          if (!disposed) setLocalComputer(id);
        },
        () => {
          if (!disposed) setLocalComputer(null);
        },
      );
    },
  );

  createEffect(
    () => {
      const bridge = spacePageBridge();
      return bridge;
    },
    (bridge) => {
      if (bridge === null) return;
      return bridge.onSpaceAttention((attention) => setOtherSpacesWaiting(attention.waiting));
    },
  );

  const orderedItems = createMemo(() => {
    const map = itemsByKey();
    const snapshots = itemSnapshots();
    const settlingKey = settling()?.key ?? null;
    return visibleOrder()
      .map((key) => map.get(key) ?? (key === settlingKey ? snapshots.get(key) : undefined))
      .filter((item): item is TriageItem => item !== undefined);
  });
  const focusedKey = createMemo(() => {
    const focus = props.focusAttentionId ?? null;
    if (focus === null || isHandledRound(focus)) return null;
    return liveKeys().includes(focus) ? focus : null;
  });
  const queueGroups = createMemo(() => {
    const groups = partitionQueue(orderedItems());
    const focus = focusedKey();
    if (focus === null) return groups;
    const pinFirst = (list: TriageItem[]): TriageItem[] => {
      const index = list.findIndex((item) => item.key === focus);
      const item = list[index];
      if (index <= 0 || item === undefined) return list;
      return [item, ...list.slice(0, index), ...list.slice(index + 1)];
    };
    return {
      expiring: pinFirst(groups.expiring),
      pending: pinFirst(groups.pending),
    };
  });
  createEffect(
    () => focusedKey(),
    (focus) => {
      if (focus === null) return;
      queueMicrotask(() => {
        if (!panel?.isConnected) return;
        for (const row of panel.querySelectorAll<HTMLElement>("[data-attention-item]")) {
          if (row.dataset.attentionItem !== focus) continue;
          row.scrollIntoView?.({ block: "nearest" });
          break;
        }
      });
    },
  );
  const currentItem = createMemo(() => {
    const key = currentKey();
    if (key === null || hiddenKeys().has(key)) return null;
    return itemsByKey().get(key) ?? itemSnapshots().get(key) ?? null;
  });
  const motionItems = createMemo(() => {
    const state = motion();
    if (state === null) return null;
    return { outgoing: state.outgoing, incoming: state.incoming };
  });
  const progress = createMemo(() => triageProgress(visibleOrder(), currentKey(), handledCount()));
  // The User's remaining work: the effective authoritative count the card and
  // inbox read, never below the operable cards or a temporarily unconfirmed
  // card the reader last saw unmuted. A confirmed mute that turns unknown with
  // a new generation is not counted back; a real removal still deducts.
  const trustedUnmuted = new Set<string>();
  const remainingCount = createMemo(() => {
    const orderKeys = order();
    const known = new Set(orderKeys);
    const visibleKeys = visibleOrder();
    const muted = mutedKeys();
    const hidden = hiddenKeys();
    for (const key of [...trustedUnmuted]) {
      if (!known.has(key) || muted.has(key)) trustedUnmuted.delete(key);
    }
    for (const key of visibleKeys) trustedUnmuted.add(key);
    let retainedUnknown = 0;
    for (const key of orderKeys) {
      if (hidden.has(key) && !muted.has(key) && trustedUnmuted.has(key)) retainedUnknown += 1;
    }
    const authoritative = props.waitingRequests;
    if (authoritative === undefined) {
      return orderKeys.filter((key) => !muted.has(key)).length;
    }
    if (props.waitingRequestsAuthoritative === true) {
      // A current-generation explicit total is the same number the card and
      // inbox read; deduct only the local successes still contained in that
      // total, and let a newer reconciled count take over without a second
      // deduction. Unhydrated requests are never zero, and the local order is
      // never a cap.
      return Math.max(visibleKeys.length, effectiveAuthoritative());
    }
    return Math.max(visibleKeys.length, Math.min(authoritative, orderKeys.length), retainedUnknown);
  });
  function roundOfHandled(key: string, context: AttentionLocalHandled): string {
    return key.startsWith("task:") ? context.identity : key;
  }
  function localHandledContext(key: string): AttentionLocalHandled {
    const identities = memberIdentities();
    return {
      generation: props.waitingRequestsGeneration ?? 0,
      identity: identities.get(key) ?? key,
      members: [...identities.keys()],
    };
  }
  function effectiveAuthoritative(): number {
    const authoritative = props.waitingRequests ?? 0;
    if (props.waitingRequestsAuthoritative !== true) return authoritative;
    if (props.waitingRequestsReconciled === true) return authoritative;
    const generation = props.waitingRequestsGeneration ?? 0;
    const identities = memberIdentities();
    const handled = localHandledCounts(Object.fromEntries(localHandledGeneration()), {
      generation,
      identities,
      mutedKeys: mutedKeys(),
    });
    return Math.max(0, authoritative - handled.active);
  }
  const showFinish = () => visibleOrder().length === 0 || finishPreview() || currentItem() === null;
  const canMoveEnd = () => {
    const list = visibleOrder();
    const key = currentKey();
    return (
      key !== null && !hiddenKeys().has(key) && list.length > 1 && list[list.length - 1] !== key
    );
  };
  const previousKey = () => {
    const list = visibleOrder();
    const index = list.indexOf(currentKey() ?? "");
    return index > 0 ? (list[index - 1] ?? null) : null;
  };
  const settledLabel = () => {
    const state = settling();
    const item = currentItem();
    return state !== null &&
      item !== null &&
      state.key === item.key &&
      state.identity === triageRoundKey(item)
      ? state.label
      : null;
  };
  const currentError = () => {
    const state = error();
    const item = currentItem();
    return state !== null &&
      item !== null &&
      state.key === item.key &&
      state.identity === triageRoundKey(item)
      ? state.message
      : null;
  };
  const pending = () => {
    const key = currentKey();
    if (key === null) return false;
    const item = currentItem();
    const state = settling();
    return (
      busyKey() === key ||
      (state !== null &&
        item !== null &&
        state.key === item.key &&
        state.identity === triageRoundKey(item))
    );
  };

  const done = () => projection().done;
  const failedOutcomes = () => [...projection().retryable, ...projection().progress];
  const canMarkSeen = () =>
    done().length > 0 && projection().retryable.length === 0 && projection().progress.length === 0;
  const hasResults = () =>
    done().length > 0 || failedOutcomes().length > 0 || (props.computerUpdates?.length ?? 0) > 0;
  const sectionAvailable = (section: AttentionSheetTarget): boolean => {
    if (section === "waiting") return visibleOrder().length > 0;
    if (section === "retryable") return projection().retryable.length > 0;
    if (section === "progress") return projection().progress.length > 0;
    if (section === "computers") return (props.computerUpdates?.length ?? 0) > 0;
    return false;
  };
  const activePreviewSection = (): AttentionSheetTarget | null => {
    const section = previewSection();
    if (section === null || section === "waiting") return null;
    return sectionAvailable(section) ? section : null;
  };
  // The finish card is a results preview while the queue still waits or a
  // failure/update remains unresolved; only a genuinely cleared round shows
  // the success title, check mark, and receipt.
  // The effective authoritative count already accounts for confirmed mutes
  // newer than its projection (the card and inbox read the same number). Any
  // part the visible queue cannot explain keeps the round neutral; a pending
  // or unconfirmed mute is not allowed to explain it away.
  const unexplainedWaiting = () => Math.max(0, effectiveAuthoritative() - visibleOrder().length);
  const finishCleared = () =>
    visibleOrder().length === 0 &&
    failedOutcomes().length === 0 &&
    (props.computerUpdates?.length ?? 0) === 0 &&
    unconfirmed() === 0 &&
    unexplainedWaiting() === 0;
  const finishNeutralTitle = () => {
    const section = activePreviewSection();
    if (section === "computers") return t("attention.section.computers");
    if (section === "retryable" || section === "progress") {
      return t("triage.finish.failedHeading");
    }
    if (failedOutcomes().length > 0) return t("triage.finish.failedHeading");
    if ((props.computerUpdates?.length ?? 0) > 0) return t("attention.section.computers");
    if (unconfirmed() > 0 || unexplainedWaiting() > 0) {
      return t("attention.sheet.title");
    }
    if (done().length > 0) return t("attention.section.done");
    return t("attention.sheet.title");
  };
  const handledSummary = () => {
    const bots = new Set<string>();
    for (const identity of handledRounds()) {
      const botId = handledSnapshots.get(identity)?.botId;
      if (botId !== null && botId !== undefined) bots.add(botId);
    }
    return { handled: handledRounds().size, bots: bots.size };
  };

  function clearAdvanceTimer() {
    if (advanceTimer !== undefined) {
      window.clearTimeout(advanceTimer);
      advanceTimer = undefined;
    }
  }

  // An explicit selection, full-conversation opening, answer, or note edit is
  // the reader taking over: the old automatic restore intent is cancelled so
  // unmuting a previous card never pulls them away from what they are doing.
  function takeOver(): void {
    setRestoreKeys([]);
  }

  function rememberQuestionDraft(questionId: string, draft: QuestionDraft): void {
    questionDrafts.set(questionId, draft);
  }

  function clearQuestionDraft(key: string): void {
    const item = itemSnapshots().get(key);
    const questionId = item?.entry?.kind === "question" ? item.entry.question.question : null;
    if (questionId !== null) questionDrafts.delete(questionId);
  }

  function rememberReplyDraft(round: string, text: string): void {
    if (text === "") replyDrafts.delete(round);
    else replyDrafts.set(round, text);
  }

  function rememberOutgoingDraft(round: string, values: OutgoingDraftValues): void {
    outgoingDrafts.set(round, values);
  }

  function clearRoundDrafts(round: string): void {
    replyDrafts.delete(round);
    outgoingDrafts.delete(round);
  }

  function clearKeyDrafts(key: string): void {
    for (const round of [...replyDrafts.keys()]) {
      if (round === key || round.startsWith(`${key}|`)) replyDrafts.delete(round);
    }
    for (const round of [...outgoingDrafts.keys()]) {
      if (round === key || round.startsWith(`${key}|`)) outgoingDrafts.delete(round);
    }
  }

  function clearNotice(): void {
    if (noticeTimer !== undefined) {
      window.clearTimeout(noticeTimer);
      noticeTimer = undefined;
    }
    noticeTarget = null;
    credentialLossNoticeKey = null;
    setRemovedNotice(null);
  }

  function showKeyNotice(
    key: "triage.status.expired" | "triage.status.elsewhere",
    targetKey: string,
  ): void {
    credentialLossNoticeKey = null;
    setRemovedNotice({ key });
    noticeTarget = targetKey;
    if (noticeTimer !== undefined) window.clearTimeout(noticeTimer);
    noticeTimer = window.setTimeout(() => {
      noticeTimer = undefined;
      noticeTarget = null;
      credentialLossNoticeKey = null;
      setRemovedNotice(null);
    }, NOTICE_MS);
  }

  function flashNotice(message: string | null, targetKey: string | null = null) {
    credentialLossNoticeKey = null;
    setRemovedNotice(message === null ? null : { text: message });
    noticeTarget = message === null ? null : targetKey;
    if (noticeTimer !== undefined) window.clearTimeout(noticeTimer);
    noticeTimer = undefined;
    if (message === null) return;
    noticeTimer = window.setTimeout(() => {
      noticeTimer = undefined;
      noticeTarget = null;
      credentialLossNoticeKey = null;
      setRemovedNotice(null);
    }, NOTICE_MS);
  }

  function flashCredentialInvalidated(key: string): void {
    flashNotice(
      untrack(() => t("chat.credential.invalidated")),
      key,
    );
    credentialLossNoticeKey = key;
  }

  // A credential editor lives above the card queue so a temporarily unknown
  // item does not unmount an open secure form mid-typing. Secrets stay inside
  // CredentialDialog's own signals; this session keeps only the request key
  // and metadata. A confirmed loss closes the form and scrubs the draft.
  function openCredentialEditor(
    item: TriageItem,
    request: VaultRequest,
    trigger: HTMLButtonElement | undefined,
  ) {
    if (item.key !== currentKey()) return;
    credentialTrigger = trigger;
    credentialReturnKey = item.key;
    setCredentialEdit({
      key: item.key,
      request,
      botName: item.botName,
      botPicture: props.bots?.find((bot) => bot.id === item.botId)?.picture ?? null,
    });
  }

  const credentialDialog = createMemo(() => {
    const session = credentialEdit();
    if (session === null) return null;
    const item = itemsByKey().get(session.key) ?? itemSnapshots().get(session.key) ?? null;
    const entry = item?.entry?.kind === "credential" ? item.entry : null;
    return {
      session,
      item,
      request: entry?.request ?? session.request,
      botName: item?.botName ?? session.botName,
      botPicture:
        (item?.botId ? props.bots?.find((bot) => bot.id === item.botId)?.picture : undefined) ??
        session.botPicture,
      paused: hiddenKeys().has(session.key),
    };
  });

  createEffect(
    () => {
      const session = credentialEdit();
      if (session === null) return null;
      const live = itemsByKey().get(session.key) ?? null;
      const item = live ?? itemSnapshots().get(session.key) ?? null;
      const entry = item?.entry?.kind === "credential" ? item.entry : null;
      const authorized =
        entry !== null &&
        entry.waitingOn === props.account.id &&
        credentialRequestWaiting(entry.request);
      return {
        session,
        suspended: props.suspended === true,
        known: knownKeys().includes(session.key),
        muted: mutedKeys().has(session.key),
        authorized,
        ownCommand: credentialCommandKey === session.key,
      };
    },
    (value) => {
      if (value === null) return;
      if (value.suspended) {
        setCredentialEdit(null);
        return;
      }
      if (value.known && !value.muted && value.authorized) return;
      if (value.ownCommand) {
        // Our own command is completing: close and scrub the form now, but let
        // the command result choose the one notice (success vs expired).
        setCredentialEdit(null);
        return;
      }
      setCredentialEdit(null);
      flashCredentialInvalidated(value.session.key);
    },
  );

  // Forget a local expiry once the Space's projection no longer names that
  // request round, so a later round that reuses the same Task key can appear
  // normally while an unchanged round stays hidden.
  createEffect(
    () => [...queueProjection().items, ...queueProjection().withheld].map(triageRoundKey),
    (rounds) => {
      const present = new Set(rounds);
      setExpiredRounds((current) => {
        let changed = false;
        const next = new Set(current);
        for (const round of current) {
          if (!present.has(round)) {
            next.delete(round);
            changed = true;
          }
        }
        return changed ? next : current;
      });
    },
  );

  function markExpired(key: string, round: string = roundKeyForItemKey(key)): void {
    setExpiredRounds((current) => {
      const next = new Set(current);
      next.add(round);
      return next;
    });
    clearQuestionDraft(key);
    clearRoundDrafts(round);
  }

  const noticeText = createMemo(() => {
    const current = removedNotice();
    if (current === null) return null;
    return "key" in current ? t(current.key) : current.text;
  });

  function fail(key: string, reason: unknown, round?: string) {
    setError({
      key,
      identity: round ?? roundKeyForItemKey(key),
      message: messageFor(reason),
    });
    setOrder((current) => (current.includes(key) ? current : [...current, key]));
    setCurrentKey(key);
  }

  function settleSuccess(
    key: string,
    label: string,
    context: AttentionLocalHandled = localHandledContext(key),
  ) {
    clearAdvanceTimer();
    setLocalHandledGeneration((current) => {
      const next = new Map(current);
      next.set(key, context);
      return next;
    });
    props.onWaitingHandled?.(key, context);
    const pendingNotice = untrack(removedNotice);
    if (noticeTarget === key && pendingNotice !== null && "key" in pendingNotice) {
      clearNotice();
    }
    const isTaskKey = key.startsWith("task:");
    const round = isTaskKey ? context.identity : key;
    const liveItem = itemsByKey().get(key) ?? null;
    if (liveItem !== null && triageRoundKey(liveItem) !== round) {
      // The command belonged to an earlier Task round that was already
      // replaced while it was in flight. Settle only that old round; the new
      // round keeps its card, draft, and reachability.
      const oldSnapshot = itemSnapshots().get(key);
      if (oldSnapshot !== undefined) handledSnapshots.set(round, oldSnapshot);
      clearRoundDrafts(round);
      setHandledRounds((known) => {
        if (known.has(round)) return known;
        const next = new Set(known);
        next.add(round);
        return next;
      });
      setHandledCount((count) => count + 1);
      if (untrack(settling)?.identity === round) setSettling(null);
      if (untrack(busyKey) === key) setBusyKey(null);
      return;
    }
    setSettling({ key, identity: round, label });
    setError(null);
    setMoved(null);
    advanceTimer = window.setTimeout(() => {
      advanceTimer = undefined;
      const live = untrack(itemsByKey).get(key) ?? null;
      const sameRound = live === null || triageRoundKey(live) === round;
      const snapshot = untrack(itemSnapshots).get(key) ?? live ?? undefined;
      if (snapshot !== undefined) handledSnapshots.set(round, snapshot);
      if (!sameRound) {
        // A new round of the same Task took this key while the receipt was on
        // screen. The old receipt settles only its own round; the new round
        // stays in the queue and on screen.
        clearRoundDrafts(round);
        setHandledRounds((known) => {
          const next = new Set(known);
          next.add(round);
          return next;
        });
        setHandledCount((count) => count + 1);
        if (untrack(settling)?.identity === round) setSettling(null);
        if (untrack(busyKey) === key) setBusyKey(null);
        return;
      }
      const currentOrder = untrack(order);
      const nextOrder = currentOrder.filter((known) => known !== key);
      const active = untrack(currentKey);
      const visible = new Set(untrack(visibleOrder).filter((candidate) => candidate !== key));
      const requested = pendingSelection;
      pendingSelection = null;
      let nextKey = active;
      if (
        requested !== null &&
        requested !== key &&
        nextOrder.includes(requested) &&
        visible.has(requested)
      ) {
        // A manual choice made during the receipt animation wins when its
        // target is still visible and queued; a hidden or removed target falls
        // back to the answered card's nearest visible neighbour.
        nextKey = requested;
      } else if (
        active === key ||
        active === null ||
        !nextOrder.includes(active) ||
        untrack(hiddenKeys).has(active)
      ) {
        // Anchor at the answered card in the pre-answer order so the next
        // visible neighbour wins instead of falling back to the queue head.
        nextKey = nearestVisibleKey(currentOrder, key, visible);
      }
      clearQuestionDraft(key);
      clearRoundDrafts(round);
      setHandledRounds((known) => {
        const next = new Set(known);
        next.add(round);
        return next;
      });
      setHandledCount((count) => count + 1);
      setOrder(nextOrder);
      setCurrentKey(nextKey);
      setRestoreKeys([]);
      if (untrack(() => props.suspended) === true && suspendedKey === key) {
        setSuspendedHandled(true);
      }
      if (untrack(settling)?.identity === round) setSettling(null);
      setBusyKey(null);
    }, ADVANCE_MS);
  }

  // The authoritative live set reconciles the session order: new T1 appends
  // with a gentle +1, an item answered elsewhere or expired leaves the queue,
  // and the current card moves to its nearest remaining neighbour.
  createEffect(
    () => ({
      keys: knownKeys(),
      map: itemsByKey(),
      withheldMap: withheldByKey(),
      hidden: hiddenKeys(),
      busy: busyKey(),
      expired: [...expiredRounds()],
    }),
    ({ keys, map, withheldMap, hidden, busy, expired }) => {
      const previousSnapshots = untrack(itemSnapshots);
      const previousCurrent = untrack(currentKey);
      const previousSnapshot =
        previousCurrent === null ? undefined : previousSnapshots.get(previousCurrent);
      const previousRound =
        previousCurrent === null
          ? null
          : previousSnapshot === undefined
            ? previousCurrent
            : triageRoundKey(previousSnapshot);
      // A new round of the same key clears the old round's drafts and settles
      // any receipt that belonged to it without touching the new round.
      for (const [key, item] of map) {
        const old = previousSnapshots.get(key);
        if (old === undefined) continue;
        const oldRound = triageRoundKey(old);
        const newRound = triageRoundKey(item);
        if (oldRound === newRound) continue;
        clearRoundDrafts(oldRound);
        const state = untrack(settling);
        if (state?.key === key && state.identity === oldRound) {
          clearAdvanceTimer();
          handledSnapshots.set(oldRound, old);
          setHandledRounds((known) => {
            if (known.has(oldRound)) return known;
            const next = new Set(known);
            next.add(oldRound);
            return next;
          });
          setSettling(null);
          setHandledCount((count) => count + 1);
          if (untrack(busyKey) === key) setBusyKey(null);
        }
      }
      setItemSnapshots((current) => {
        const next = new Map(current);
        for (const [key, item] of withheldMap) next.set(key, item);
        for (const [key, item] of map) next.set(key, item);
        return next;
      });
      const wasInitialized = untrack(initialized);
      const previousOrder = untrack(order);
      const previousRestore = untrack(restoreKeys);
      const previousHidden = lastHiddenKeys;
      lastHiddenKeys = new Set(hidden);
      // A command in flight already owns the card it is settling; wait for its
      // own success/failure path instead of advancing under it when the live
      // list drops the item first.
      if (
        busy !== null &&
        busy === previousCurrent &&
        !keys.includes(busy) &&
        untrack(settling) === null
      ) {
        return;
      }
      const result = reconcileTriageOrder({
        previousOrder,
        liveKeys: keys,
        currentKey: previousCurrent,
        handledKeys: untrack(handledRounds),
        handledRounds: untrack(handledRounds),
        liveIdentities: new Map(
          keys.map((key) => {
            const item = map.get(key) ?? withheldMap.get(key);
            return [key, item === undefined ? key : triageRoundKey(item)];
          }),
        ),
        settlingKey: untrack(settling)?.key ?? null,
        initialized: wasInitialized,
      });
      for (const removedKey of result.removed) {
        clearKeyDrafts(removedKey);
      }
      const known = new Set(keys);
      const settlingState = untrack(settling);
      const settlingKey = settlingState?.key ?? null;
      const settlingIdentity = settlingState?.identity ?? null;
      const visible = new Set(map.keys());
      if (
        settlingKey !== null &&
        result.order.includes(settlingKey) &&
        !hidden.has(settlingKey) &&
        ((map.get(settlingKey) !== undefined &&
          triageRoundKey(map.get(settlingKey)!) === settlingIdentity) ||
          (untrack(itemSnapshots).get(settlingKey) !== undefined &&
            triageRoundKey(untrack(itemSnapshots).get(settlingKey)!) === settlingIdentity))
      ) {
        visible.add(settlingKey);
      }
      // A withheld card keeps its restore slot only while it is still known and
      // hidden. It restores in place once visible again unless the reader has
      // explicitly selected another card in the meantime.
      const restoreVisible =
        previousRestore.find((key) => known.has(key) && !hidden.has(key) && visible.has(key)) ??
        null;
      let nextRestore = previousRestore.filter(
        (key) => key !== restoreVisible && known.has(key) && hidden.has(key),
      );
      if (
        previousCurrent !== null &&
        hidden.has(previousCurrent) &&
        !nextRestore.includes(previousCurrent)
      ) {
        nextRestore = [...nextRestore, previousCurrent];
      }
      let nextCurrent: string | null;
      if (restoreVisible !== null) {
        nextCurrent = restoreVisible;
        nextRestore = nextRestore.filter((key) => key !== restoreVisible);
      } else if (
        previousCurrent !== null &&
        !hidden.has(previousCurrent) &&
        visible.has(previousCurrent)
      ) {
        nextCurrent = previousCurrent;
      } else {
        nextCurrent =
          nearestVisibleKey(previousOrder, previousCurrent, visible) ??
          nearestVisibleKey(result.order, null, visible);
      }
      setInitialized(result.initialized);
      setOrder(result.order);
      setCurrentKey(nextCurrent);
      setRestoreKeys(nextRestore);
      const visibleAdded = result.added.filter((key) => map.has(key));
      if (wasInitialized && visibleAdded.length > 0) {
        setPlusFlash(visibleAdded.length);
        setFinishPreview(false);
        setPreviewSection(null);
        if (flashTimer !== undefined) window.clearTimeout(flashTimer);
        flashTimer = window.setTimeout(() => {
          flashTimer = undefined;
          setPlusFlash(0);
        }, FLASH_MS);
      }
      if (
        result.currentRemoved &&
        previousCurrent !== null &&
        previousRound !== null &&
        !expired.includes(previousRound)
      ) {
        let showedFailureNotice = false;
        const failedError = untrack(error);
        if (failedError?.key === previousCurrent && failedError.identity === previousRound) {
          showedFailureNotice = true;
          if (result.order.length === 0) setFinishError(failedError.message);
          else flashNotice(failedError.message, previousCurrent);
          setError(null);
        }
        const snapshot = previousSnapshots.get(previousCurrent) ?? map.get(previousCurrent);
        const deadline = parseTime(snapshot?.expiresAt ?? null);
        const expired = deadline !== null && deadline <= Date.now();
        const suspendedCurrent =
          untrack(() => props.suspended) === true && previousCurrent === suspendedKey;
        if (suspendedCurrent) {
          setSuspendedHandled(true);
          if (!expired) {
            const already = untrack(handledRounds).has(previousRound);
            if (!already) {
              if (snapshot !== undefined) handledSnapshots.set(previousRound, snapshot);
              setHandledRounds((known) => {
                const next = new Set(known);
                next.add(previousRound);
                return next;
              });
              setHandledCount((count) => count + 1);
            }
          }
        }
        if ((!suspendedCurrent || expired) && !showedFailureNotice) {
          // Keep a credential clear notice that the credential effect already
          // issued for this request; the generic "elsewhere" line must not
          // overwrite the specific loss receipt.
          const currentNotice = untrack(removedNotice);
          const invalidatedText = untrack(() => t("chat.credential.invalidated"));
          const keepCredentialNotice =
            credentialLossNoticeKey === previousCurrent ||
            (noticeTarget === previousCurrent &&
              currentNotice !== null &&
              "text" in currentNotice) ||
            (currentNotice !== null &&
              "text" in currentNotice &&
              currentNotice.text === invalidatedText);
          if (!keepCredentialNotice) {
            showKeyNotice(
              expired ? "triage.status.expired" : "triage.status.elsewhere",
              previousCurrent,
            );
          }
        }
      }
      if (untrack(() => props.suspended) === true && suspendedKey !== null) {
        if (hidden.has(suspendedKey)) suspendedHidden = true;
        else if (visible.has(suspendedKey)) suspendedHidden = false;
      }
      const suspendedRemoved =
        untrack(() => props.suspended) === true &&
        suspendedKey !== null &&
        suspendedKey !== previousCurrent &&
        !keys.includes(suspendedKey) &&
        !suspendedHidden &&
        !previousHidden.has(suspendedKey);
      if (suspendedRemoved && suspendedKey !== null) {
        const removedKey = suspendedKey;
        const snapshot = previousSnapshots.get(removedKey);
        const removedRound = snapshot === undefined ? removedKey : triageRoundKey(snapshot);
        const deadline = parseTime(snapshot?.expiresAt ?? null);
        const expired = deadline !== null && deadline <= Date.now();
        setSuspendedHandled(true);
        if (!expired && !untrack(handledRounds).has(removedRound)) {
          if (snapshot !== undefined) handledSnapshots.set(removedRound, snapshot);
          setHandledRounds((knownKeys) => {
            const next = new Set(knownKeys);
            next.add(removedRound);
            return next;
          });
          setHandledCount((count) => count + 1);
        }
        if (expired) {
          const currentNotice = untrack(removedNotice);
          const invalidatedText = untrack(() => t("chat.credential.invalidated"));
          const keepCredentialNotice =
            credentialLossNoticeKey === removedKey ||
            (currentNotice !== null &&
              "text" in currentNotice &&
              currentNotice.text === invalidatedText);
          if (!keepCredentialNotice) showKeyNotice("triage.status.expired", removedKey);
        }
      }
    },
  );

  createEffect(
    () => currentKey(),
    () => {
      setReplyBusy(false);
      setReplyFocused(false);
    },
  );

  createEffect(
    () => props.suspended === true,
    (suspended) => {
      setQuestionShortcutHandoff(suspended);
      if (suspended) {
        if (suspendedKey === null) {
          suspendedKey = untrack(currentKey);
          suspendedHidden = false;
          setSuspendedHandled(false);
        }
        setDirectoryOpen(false);
        setHelpOpen(false);
        setPreviewPage(null);
      } else {
        suspendedKey = null;
        suspendedHidden = false;
        setSuspendedHandled(false);
      }
    },
  );

  // A digest row opens the deck at the group it named: waiting shows the
  // waiting card, while retryable, read-only progress, and Computer updates
  // show the finish card at that section and move focus there. The target is
  // one-shot and never retries, approves, or marks anything seen.
  let appliedTarget: AttentionSheetTarget | null = null;
  function focusTarget(element: Element | null | undefined): void {
    if (!(element instanceof HTMLElement)) return;
    if (typeof element.scrollIntoView === "function") {
      element.scrollIntoView({ block: "start", inline: "nearest" });
    }
    if (!element.hasAttribute("tabindex")) element.setAttribute("tabindex", "-1");
    element.focus({ preventScroll: true });
  }
  function applyTargetSection(target: AttentionSheetTarget): void {
    if (target === "waiting") {
      setFinishPreview(false);
      setPreviewSection(null);
      flush();
      focusTarget(panel?.querySelector<HTMLElement>("[data-triage-card]") ?? panel);
      return;
    }
    setFinishPreview(true);
    if (!sectionAvailable(target)) {
      setPreviewSection(null);
      flush();
      focusTarget(
        finishTitle ?? panel?.querySelector<HTMLElement>("[data-triage-finish]") ?? panel,
      );
      return;
    }
    setPreviewSection(target);
    flush();
    const finish = panel?.querySelector<HTMLElement>("[data-triage-finish]");
    if (!finish) {
      focusTarget(panel);
      return;
    }
    if (target === "computers") {
      focusTarget(
        finish.querySelector<HTMLElement>('[data-triage-section="computers"]') ??
          finishTitle ??
          finish,
      );
      return;
    }
    focusTarget(
      finish.querySelector<HTMLElement>(`[data-outcome-group="${target}"]`) ??
        finish.querySelector<HTMLElement>('[data-triage-section="failed"]') ??
        finishTitle ??
        finish,
    );
  }
  // A preview target can disappear while the reader is still looking at it
  // (another device resolved it). Drop the stale heading and return focus from
  // the removed row to the remaining title/panel instead of BODY.
  createTrackedEffect(() => {
    const section = previewSection();
    if (section === null || section === "waiting" || props.suspended === true) return;
    if (!showFinish() || sectionAvailable(section)) return;
    setPreviewSection(null);
    const active = document.activeElement;
    const lost =
      active === null ||
      active === document.body ||
      !(active instanceof HTMLElement) ||
      !panel?.contains(active);
    if (!lost) return;
    queueMicrotask(() => {
      if (disposed || !showFinish()) return;
      focusTarget(
        finishTitle ?? panel?.querySelector<HTMLElement>("[data-triage-finish]") ?? panel,
      );
    });
  });
  // The waiting card or a preview row can be removed by a reactive update while
  // it holds focus, which drops the keyboard to BODY. Return focus to the
  // surviving card, neutral finish heading, or the panel while this deck is
  // still the top foreground layer; never steal focus from a later choice, a
  // covering layer, or a suspended deck.
  createEffect(
    () => true,
    () => {
      const onFocus = (event: FocusEvent) => {
        const target = event.target;
        if (target instanceof HTMLElement && panel?.contains(target)) {
          lastPanelFocus = target;
        } else if (target instanceof HTMLElement && target !== document.body) {
          lastPanelFocus = null;
        }
      };
      document.addEventListener("focus", onFocus, true);
      return () => document.removeEventListener("focus", onFocus, true);
    },
  );
  const focusCurrentDeckTarget = () => {
    if (showFinish()) {
      focusTarget(
        finishTitle ?? panel?.querySelector<HTMLElement>("[data-triage-finish]") ?? panel,
      );
      return;
    }
    focusTarget(panel?.querySelector<HTMLElement>("[data-triage-card]") ?? panel);
  };
  createTrackedEffect(() => {
    const tracked = {
      current: currentKey(),
      visible: visibleOrder().length,
      hidden: hiddenKeys().size,
      finish: showFinish(),
      preview: previewSection(),
      settling: settling()?.key ?? null,
      handled: handledCount(),
      suspended: props.suspended === true,
    };
    if (tracked.suspended || disposed || !panel?.isConnected) return;
    const held = lastPanelFocus;
    if (held === null || held.isConnected) return;
    queueMicrotask(() => {
      if (disposed || props.suspended === true || !panel?.isConnected) return;
      if (!isTopShortcutLayer("triage")) return;
      const active = document.activeElement;
      if (
        active !== null &&
        active !== document.body &&
        active instanceof HTMLElement &&
        active.isConnected
      ) {
        return;
      }
      focusCurrentDeckTarget();
    });
  });
  createTrackedEffect(() => {
    const target = props.targetSection ?? null;
    if (target === null) {
      appliedTarget = null;
      return;
    }
    if (appliedTarget === target || props.suspended === true || !initialized()) return;
    appliedTarget = target;
    queueMicrotask(() => {
      if (disposed) return;
      applyTargetSection(target);
      props.onTargetConsumed?.();
    });
  });

  createEffect(
    () => ({
      remaining: remainingCount(),
      currentHandled: suspendedHandled(),
      suspended: props.suspended === true,
      report: props.onTriageState,
    }),
    ({ remaining, currentHandled, report }) => {
      report?.({ remaining, currentHandled });
    },
  );

  // Prefetch the next two cards so moving to them paints from memory.
  createEffect(
    () => ({ list: order(), active: currentKey(), map: itemsByKey() }),
    ({ list, active, map }) => {
      if (active === null) return;
      const index = list.indexOf(active);
      if (index < 0) return;
      const next = list
        .slice(index + 1, index + 3)
        .map((key) => map.get(key))
        .filter((item): item is TriageItem => item !== undefined);
      if (next.length > 0) reader.prefetch(next);
    },
  );

  onCleanup(() => {
    disposed = true;
    reader.dispose();
    clearAdvanceTimer();
    if (noticeTimer !== undefined) window.clearTimeout(noticeTimer);
    if (flashTimer !== undefined) window.clearTimeout(flashTimer);
    if (motionTimer !== undefined) window.clearTimeout(motionTimer);
  });

  function guardWrite(key: string): boolean {
    if (offline()) {
      fail(key, t("triage.offline"));
      return false;
    }
    if (busyKey() === key || settling() !== null || moving()) return false;
    return true;
  }

  function deckForeground(): boolean {
    return (
      props.suspended !== true &&
      !helpOpen() &&
      !directoryOpen() &&
      previewPage() === null &&
      !isModalOpen() &&
      isTopShortcutLayer("triage")
    );
  }

  async function decideApproval(
    entry: AttentionEntry,
    approval: GroupApproval,
    allow: boolean,
    lasting: boolean,
    outgoingDraft?: OutgoingDraftValues,
  ): Promise<void> {
    const key = attentionId(entry);
    if (entry.kind !== "approval" || entry.approval.approval !== approval.approval) return;
    if (currentKey() !== key || !deckForeground()) return;
    takeOver();
    if (!guardWrite(key)) return;
    const handled = localHandledContext(key);
    setBusyKey(key);
    setError(null);
    try {
      const audience = isAudienceApproval(approval);
      const carriesDraft =
        approval.outgoing_draft !== undefined && approval.outgoing_draft !== null;
      const sentLasting = audience
        ? allow && approval.can_last === true && lasting
        : !carriesDraft &&
          allow &&
          (approvalCanLast(entry, approval, props.boards, props.bots, props.account.id) ||
            sharedMachineOwnerFirstUse(approval, computers(), props.account.id)) &&
          lasting;
      const draftEditable = props.commands.supportsOutgoingDraftEdits?.() ?? false;
      const values =
        allow && carriesDraft && outgoingDraft !== undefined && draftEditable
          ? normalizeOutgoingDraftValues(outgoingDraft)
          : undefined;
      const decision = await props.commands.command("approval_decide", {
        approval: approval.approval,
        allow,
        lasting: sentLasting,
        ...(values !== undefined ? { outgoing_draft: values } : {}),
      });
      if (decision.status === "expired") {
        markExpired(key, roundOfHandled(key, handled));
        flashNotice(t("triage.status.expired"));
        props.onChanged();
        return;
      }
      settleSuccess(key, allow ? t("triage.allowed") : t("triage.denied"), handled);
      props.onChanged();
    } catch (reason) {
      fail(key, reason, roundOfHandled(key, handled));
    } finally {
      setBusyKey(null);
    }
  }

  async function decideQuestion(
    entry: AttentionEntry,
    question: QuestionView,
    decision: QuestionDecision,
  ): Promise<void> {
    const key = attentionId(entry);
    if (entry.kind !== "question" || entry.question.question !== question.question) return;
    if (currentKey() !== key || !deckForeground()) return;
    takeOver();
    if (!guardWrite(key)) return;
    const handled = localHandledContext(key);
    setBusyKey(key);
    setError(null);
    try {
      const result = await props.commands.command("question_decide", {
        question: question.question,
        decision,
      });
      if (result.status === "expired") {
        markExpired(key, roundOfHandled(key, handled));
        flashNotice(t("triage.status.expired"));
        props.onChanged();
        return;
      }
      settleSuccess(key, t("triage.answered"), handled);
      props.onChanged();
    } catch (reason) {
      fail(key, reason, roundOfHandled(key, handled));
    } finally {
      setBusyKey(null);
    }
  }

  async function answerCredential(
    entry: AttentionEntry,
    run: () => Promise<{ status?: string } | void>,
    label: string = t("triage.submitted"),
  ): Promise<string | null> {
    const key = attentionId(entry);
    takeOver();
    if (offline()) return t("triage.offline");
    if (busyKey() === key || settling()?.key === key) return null;
    const handled = localHandledContext(key);
    const hadDialog = untrack(credentialEdit)?.key === key;
    credentialCommandKey = key;
    setBusyKey(key);
    setError(null);
    try {
      const result = await run();
      if (result?.status === "expired") {
        setCredentialEdit((current) => (current?.key === key ? null : current));
        markExpired(key, roundOfHandled(key, handled));
        flashCredentialInvalidated(key);
        props.onChanged();
        return null;
      }
      setCredentialEdit((current) => (current?.key === key ? null : current));
      settleSuccess(key, label, handled);
      props.onChanged();
      return null;
    } catch (reason) {
      const message = messageFor(reason);
      if (hadDialog && untrack(credentialEdit)?.key !== key) {
        // The dialog already closed (for example the request left the
        // projection while the command was in flight): surface the accurate
        // failure notice instead of leaving a stale generic removal line.
        flashNotice(message, key);
        return null;
      }
      return message;
    } finally {
      if (credentialCommandKey === key) credentialCommandKey = null;
      setBusyKey(null);
    }
  }

  async function decideControl(
    entry: AttentionEntry,
    takeControl: boolean,
    localAssistance = false,
  ): Promise<void> {
    if (entry.kind !== "control_request") return;
    const key = attentionId(entry);
    takeOver();
    if (!guardWrite(key)) return;
    const wait = entry.wait;
    const request = wait.request ?? null;
    const botId =
      entry.bot ??
      (entry.conversation !== null && !("members" in entry.conversation)
        ? entry.conversation.bot
        : null);
    if (request === null || botId === null) {
      fail(key, t("chat.controlRequest.stale"));
      props.onChanged();
      return;
    }
    const handled = localHandledContext(key);
    setBusyKey(key);
    setError(null);
    try {
      const decision = await props.commands.command("control_decide", {
        run: entry.run,
        request,
        take_control: takeControl,
        ...(localAssistance && takeControl ? { handled: true } : {}),
      });
      if (localAssistance && takeControl && decision.status !== "declined") {
        const stale = decision.status === "stale_request" || decision.status === "already_resolved";
        throw new Error(t(stale ? "chat.controlRequest.stale" : "chat.controlRequest.unavailable"));
      }
      if (takeControl && !localAssistance) {
        if (!props.onControlRequest) throw new Error(t("chat.controlRequest.unavailable"));
        await props.onControlRequest(botId, entry.run, request, decision);
        props.onChanged();
        settleSuccess(key, t("triage.done"), handled);
        return;
      }
      settleSuccess(key, takeControl ? t("triage.handled") : t("triage.denied"), handled);
      props.onChanged();
    } catch (reason) {
      fail(key, reason, roundOfHandled(key, handled));
      if (takeControl) props.onChanged();
    } finally {
      setBusyKey(null);
    }
  }

  async function ackSummon(item: TriageItem): Promise<void> {
    if (item.summon === undefined) return;
    takeOver();
    if (!guardWrite(item.key)) return;
    const handled = localHandledContext(item.key);
    setBusyKey(item.key);
    setError(null);
    try {
      await props.commands.command("summon_dismiss", { summon: item.summon.summon });
      settleSuccess(item.key, t("triage.done"), handled);
      props.onChanged();
    } catch (reason) {
      fail(item.key, reason, roundOfHandled(item.key, handled));
    } finally {
      setBusyKey(null);
    }
  }

  async function acceptReview(item: TriageItem): Promise<void> {
    if (item.summon === undefined) return;
    const tasks = item.summon.tasks ?? [];
    if (tasks.length === 0) return;
    takeOver();
    if (!guardWrite(item.key)) return;
    const handled = localHandledContext(item.key);
    setBusyKey(item.key);
    setError(null);
    try {
      for (const task of tasks) {
        await props.commands.command("task_complete", { task });
      }
      settleSuccess(item.key, t("triage.accepted"), handled);
      props.onChanged();
    } catch (reason) {
      fail(item.key, reason, roundOfHandled(item.key, handled));
    } finally {
      setBusyKey(null);
    }
  }

  async function dismissTask(item: TriageItem): Promise<void> {
    if (item.taskRequest === undefined) return;
    takeOver();
    if (!guardWrite(item.key)) return;
    const handled = localHandledContext(item.key);
    setBusyKey(item.key);
    setError(null);
    try {
      await props.commands.command("summon_dismiss", { summon: item.taskRequest.task });
      settleSuccess(item.key, t("triage.done"), handled);
      props.onChanged();
    } catch (reason) {
      fail(item.key, reason, roundOfHandled(item.key, handled));
    } finally {
      setBusyKey(null);
    }
  }

  async function continueTask(item: TriageItem): Promise<void> {
    if (item.taskRequest === undefined) return;
    takeOver();
    if (!guardWrite(item.key)) return;
    const handled = localHandledContext(item.key);
    setBusyKey(item.key);
    setError(null);
    try {
      if (item.botId !== null) {
        await props.commands.command("message_send", {
          chat: item.conversationId,
          text: `@${item.botName} ${t("chat.activity.continuePrompt")}`,
          mentions: [item.botId],
          ...(item.threadId ? { reply_to: item.threadId } : {}),
          locale: locale(),
        });
      } else {
        await props.commands.command("task_reopen", { task: item.taskRequest.task });
      }
      settleSuccess(item.key, t("triage.handled"), handled);
      props.onChanged();
    } catch (reason) {
      fail(item.key, reason, roundOfHandled(item.key, handled));
    } finally {
      setBusyKey(null);
    }
  }

  async function sendReply(item: TriageItem, text: string): Promise<void> {
    takeOver();
    if (offline()) throw new Error(t("triage.offline"));
    if (busyKey() !== null || settling() !== null || moving()) {
      throw new Error(t("triage.reply.failed"));
    }
    const handled = localHandledContext(item.key);
    setBusyKey(item.key);
    setError(null);
    try {
      await props.commands.command("message_send", {
        chat: item.conversationId,
        text,
        ...(item.threadId ? { reply_to: item.threadId } : {}),
        locale: locale(),
      });
      settleSuccess(item.key, t("triage.sent"), handled);
      props.onChanged();
    } catch (reason) {
      fail(item.key, reason, roundOfHandled(item.key, handled));
      throw reason;
    } finally {
      setBusyKey(null);
    }
  }

  function openFullConversationFor(item: TriageItem | null): void {
    if (item === null) return;
    takeOver();
    if (props.onOpenFullConversation) {
      props.onOpenFullConversation({
        conversationId: item.conversationId,
        conversationKind: item.conversationKind,
        threadId: item.threadId,
        messageId: item.focusMessageId,
        requestId: item.entry ? attentionId(item.entry) : null,
        taskId: item.taskRequest?.task ?? item.summon?.tasks?.[0] ?? null,
      });
      return;
    }
    if (item.entry && props.onOpenConversation) {
      props.onOpenConversation(item.entry);
      return;
    }
    if (item.conversationKind === "board") {
      props.onOpen(item.conversationId, item.entry ? attentionId(item.entry) : "");
    }
  }

  const actions: TriageConversationActions = {
    decideApproval: (entry, approval, allow, lasting, outgoingDraft) =>
      void decideApproval(entry, approval, allow, lasting, outgoingDraft),
    decideQuestion: (entry, question, decision) => void decideQuestion(entry, question, decision),
    saveCredential: (entry, request, submission: CredentialSubmission) =>
      answerCredential(entry, () => submitCredentialAnswer(props.commands, request, submission)),
    grantCredential: (entry, request, entryId, persistent) =>
      answerCredential(entry, () =>
        props.commands.command("vault_submit_scoped", {
          request: request.request,
          grant: { entry: entryId, persistent },
          ephemeral: false,
        }),
      ),
    declineCredential: (entry, request) =>
      answerCredential(
        entry,
        () => props.commands.command("vault_decline", { request: request.request }),
        t("triage.denied"),
      ),
    decideControl: (entry, takeControl, localAssistance) =>
      void decideControl(entry, takeControl, localAssistance),
    ackSummon: (item) => void ackSummon(item),
    acceptReview: (item) => void acceptReview(item),
    dismissTask: (item) => void dismissTask(item),
    continueTask: (item) => void continueTask(item),
    sendReply,
    openFullConversation: () => openFullConversationFor(currentItem()),
    openPage: (page) => setPreviewPage(page),
    openTaskRef: props.onOpenTaskRef,
    openAction: props.onOpenAction,
    openApprovalsSettings: props.onOpenApprovalsSettings,
  };

  function selectKey(key: string | null): boolean {
    if (key === null) return false;
    if (hiddenKeys().has(key)) return false;
    if (settling() !== null) {
      const settlingKey = settling()?.key ?? null;
      // Clicking the card that is already in its receipt is not a valid
      // target: reject it before touching the directory, selection, error, or
      // preview state so the last valid choice and an open directory stay put.
      if (key === settlingKey) return false;
      pendingSelection = key;
      setError(null);
      setFinishPreview(false);
      setPreviewSection(null);
      setDirectoryOpen(false);
      return true;
    }
    if (busyKey() !== null || moving()) return false;
    pendingSelection = null;
    if (key !== currentKey()) setCurrentKey(key);
    // An explicit choice (even selecting the same card again) outranks a card
    // that was withheld earlier: when it comes back it joins the queue without
    // pulling the reader away.
    setRestoreKeys([]);
    setError(null);
    setFinishPreview(false);
    setPreviewSection(null);
    setDirectoryOpen(false);
    return true;
  }

  function goNext(): void {
    const list = visibleOrder();
    const index = list.indexOf(currentKey() ?? "");
    if (index >= 0 && index < list.length - 1) selectKey(list[index + 1] ?? null);
    else if (index < 0 && list.length > 0) selectKey(list[0] ?? null);
  }

  function goPrevious(): void {
    const list = visibleOrder();
    const index = list.indexOf(currentKey() ?? "");
    if (index > 0) selectKey(list[index - 1] ?? null);
  }

  function moveCurrentToEnd(): void {
    const key = currentKey();
    if (key === null || hiddenKeys().has(key) || !canMoveEnd()) return;
    if (moving() || busyKey() !== null || settling() !== null) return;
    const currentOrder = order();
    const nextOrder = moveKeyToEnd(currentOrder, key);
    const visible = new Set(visibleOrder());
    visible.delete(key);
    const nextKey = nearestVisibleKey(currentOrder, key, visible) ?? key;
    setRestoreKeys([]);
    setError(null);
    setMoved(null);
    if (reducedMotion() || nextKey === null) {
      setOrder(nextOrder);
      setCurrentKey(nextKey);
      setMoved({ key, previousOrder: currentOrder });
      return;
    }
    setMoving(true);
    setMotion({ outgoing: key, incoming: nextKey });
    if (motionTimer !== undefined) window.clearTimeout(motionTimer);
    motionTimer = window.setTimeout(() => {
      motionTimer = undefined;
      const currentOrder = untrack(order);
      const live = new Set(liveKeys());
      if (!live.has(key) || !currentOrder.includes(key)) {
        setMotion(null);
        setMoving(false);
        return;
      }
      const latestOrder = moveKeyToEnd(currentOrder, key);
      const visible = new Set(untrack(visibleOrder));
      visible.delete(key);
      const latestKey = nearestVisibleKey(currentOrder, key, visible) ?? key;
      setOrder(latestOrder);
      setCurrentKey(latestKey);
      setMoved({ key, previousOrder: currentOrder });
      setMotion(null);
      setMoving(false);
    }, MOTION_MS);
  }

  function undoMove(): void {
    const state = moved();
    if (state === null) return;
    if (busyKey() !== null || settling() !== null || moving()) return;
    const live = new Set(knownKeys());
    const restored = state.previousOrder.filter((key) => live.has(key) && key !== state.key);
    for (const key of order()) {
      if (live.has(key) && key !== state.key && !restored.includes(key)) restored.push(key);
    }
    if (live.has(state.key)) {
      const originalIndex = state.previousOrder.indexOf(state.key);
      const insertAt = Math.max(0, Math.min(originalIndex, restored.length));
      restored.splice(insertAt, 0, state.key);
    }
    const visible = new Set(
      restored.filter((key) => !hiddenKeys().has(key) && itemsByKey().has(key)),
    );
    setOrder(restored);
    setCurrentKey(
      live.has(state.key) && visible.has(state.key)
        ? state.key
        : nearestVisibleKey(restored, null, visible),
    );
    setRestoreKeys([]);
    setMoved(null);
  }

  function routineApproval(): Approval | null {
    const item = currentItem();
    if (item?.kind !== "approval" || item.entry?.kind !== "approval") return null;
    const approval = item.entry.approval;
    if (isAudienceApproval(approval)) return null;
    if (approval.expired === true || approval.decided === true || approval.decided === false) {
      return null;
    }
    if (approval.outgoing_draft !== undefined && approval.outgoing_draft !== null) return null;
    if (isHighRiskApproval(approval)) return null;
    return approval;
  }

  function onDocumentKeyDown(event: KeyboardEvent): void {
    if (props.suspended === true) return;
    if (event.defaultPrevented) return;
    if (!isTopShortcutLayer("triage")) return;
    const target = event.target;
    const typing = isTypingTarget(target);
    const onControl =
      target instanceof Element &&
      target.closest("button, a, [role='button'], summary, input, textarea, select") !== null;
    if (event.key === "Escape") return;
    if (typing) return;
    const key = event.key.toLowerCase();
    const mod = event.metaKey || event.ctrlKey;
    if (mod || event.altKey) return;
    if (event.key === "?") {
      event.preventDefault();
      openHelp();
      return;
    }
    if (key === "j" || event.key === "ArrowDown") {
      event.preventDefault();
      goNext();
      return;
    }
    if (key === "k" || event.key === "ArrowUp") {
      event.preventDefault();
      goPrevious();
      return;
    }
    if (key === "s") {
      event.preventDefault();
      moveCurrentToEnd();
      return;
    }
    if (key === "o") {
      event.preventDefault();
      openFullConversationFor(currentItem());
      return;
    }
    if (key === "r") {
      const item = currentItem();
      if (
        item !== null &&
        (item.kind === "summon" ||
          item.kind === "review" ||
          item.kind === "blocked" ||
          item.kind === "failed")
      ) {
        event.preventDefault();
        setReplyFocusToken((token) => token + 1);
      }
      return;
    }
    if (event.key === "Enter") {
      if (onControl) return;
      if (showFinish()) {
        event.preventDefault();
        props.onClose();
        return;
      }
      const approval = routineApproval();
      if (approval !== null && !offline() && !pending()) {
        event.preventDefault();
        const item = currentItem();
        if (item?.entry?.kind === "approval") {
          void decideApproval(item.entry, approval, true, false);
        }
        return;
      }
      const item = currentItem();
      if (item?.kind === "failed" && !offline() && !pending()) {
        event.preventDefault();
        void continueTask(item);
      }
    }
  }

  createEffect(
    () => props.suspended === true,
    (suspended) => {
      if (suspended) {
        if (panel?.contains(document.activeElement)) {
          (document.activeElement as HTMLElement | null)?.blur();
        }
        return;
      }
      const releaseTrap = holdFocusIn({ panel: () => panel, fallback: () => panel });
      let releaseLayer = () => {};
      const shortcutLayer = {
        id: "triage",
        close: () => {
          const active = document.activeElement;
          if (
            active instanceof HTMLElement &&
            panel?.contains(active) &&
            active.closest(
              "textarea, input, select, [contenteditable]:not([contenteditable='false'])",
            )
          ) {
            active.blur();
            // The shortcut layer popped before asking; put it back so the
            // next Escape still closes the deck and no key leaks through.
            releaseLayer = openShortcutLayer(shortcutLayer);
            return;
          }
          props.onClose();
        },
      };
      releaseLayer = openShortcutLayer(shortcutLayer);
      document.addEventListener("keydown", onDocumentKeyDown);
      const focusPanel = () => {
        if (!panel?.isConnected) return;
        if (panel.contains(document.activeElement)) return;
        panel.focus({ preventScroll: true });
      };
      queueMicrotask(focusPanel);
      return () => {
        document.removeEventListener("keydown", onDocumentKeyDown);
        releaseLayer();
        releaseTrap();
      };
    },
  );

  // Make the shell behind the portal inert while the deck is showing, and
  // return focus to the control that opened it when the deck closes.
  createEffect(
    () => props.suspended === true,
    (suspended) => {
      if (suspended) return;
      const root = document.getElementById("root");
      if (root === null || root.inert) return;
      root.inert = true;
      return () => {
        root.inert = false;
      };
    },
  );
  onCleanup(() => {
    setQuestionShortcutHandoff(false);
    if (opener?.isConnected) opener.focus({ preventScroll: true });
  });

  createEffect(
    () => props.onRegisterBack,
    (register) => {
      if (register === undefined) return;
      const handler = () => {
        if (previewPage() !== null) {
          setPreviewPage(null);
          return true;
        }
        if (helpOpen()) {
          setHelpOpen(false);
          return true;
        }
        if (directoryOpen()) {
          setDirectoryOpen(false);
          return true;
        }
        return false;
      };
      register(handler);
      return () => register(null);
    },
  );

  // Mobile vertical swipe: up puts the current card last; down returns to the
  // previous card (or pulls a just-moved card back from the receipt).
  let gesture: {
    pointerId: number;
    startX: number;
    startY: number;
    startedAt: number;
    fromScrollable: boolean;
    atTop: boolean;
    atBottom: boolean;
    fromReceipt: boolean;
    lastDx: number;
    lastDy: number;
  } | null = null;

  function onPointerDown(event: PointerEvent & { currentTarget: HTMLDivElement }): void {
    if (!phone() || props.suspended === true || event.isPrimary === false) return;
    if (showFinish() || moving() || settling() !== null || busyKey() !== null) return;
    if (replyFocused() || replyBusy()) return;
    if (document.activeElement?.closest(".triage__reply")) return;
    if (isTypingTarget(document.activeElement)) return;
    if (!isTopShortcutLayer("triage")) return;
    const target = event.target instanceof Element ? event.target : null;
    if (target?.closest(INTERACTIVE_SELECTOR)) return;
    const scrollable = target?.closest(".triage__slice, .triage__request") as
      | HTMLElement
      | null
      | undefined;
    const fromScrollable = scrollable !== null && scrollable !== undefined;
    const atTop = fromScrollable ? scrollable.scrollTop <= 0 : true;
    const atBottom = fromScrollable
      ? scrollable.scrollTop + scrollable.clientHeight >= scrollable.scrollHeight - 1
      : true;
    const fromReceipt =
      target?.closest(".triage__receipt, .triage__dock, .triage__footer") !== null &&
      target?.closest(".triage__receipt, .triage__dock, .triage__footer") !== undefined;
    gesture = {
      pointerId: event.pointerId,
      startX: event.clientX,
      startY: event.clientY,
      startedAt: Date.now(),
      fromScrollable,
      atTop,
      atBottom,
      fromReceipt,
      lastDx: 0,
      lastDy: 0,
    };
  }

  function onPointerMove(event: PointerEvent & { currentTarget: HTMLDivElement }): void {
    const active = gesture;
    if (active === null || event.pointerId !== active.pointerId) return;
    const dx = event.clientX - active.startX;
    const dy = event.clientY - active.startY;
    active.lastDx = dx;
    active.lastDy = dy;
    if (drag() === null && Math.abs(dy) < 8) return;
    if (drag() === null && Math.abs(dy) < Math.abs(dx)) return;
    if (active.fromScrollable && ((dy < 0 && !active.atBottom) || (dy > 0 && !active.atTop))) {
      if (Math.abs(dy) > 12) {
        gesture = null;
        setDrag(null);
      }
      return;
    }
    // Reduced motion and a single-card round never paint a free drag offset;
    // the gesture still evaluates on release.
    if (reducedMotion() || order().length <= 1) return;
    setDrag({ dx, dy });
  }

  function onPointerUp(event: PointerEvent): void {
    const active = gesture;
    if (active === null || event.pointerId !== active.pointerId) return;
    gesture = null;
    const offset =
      drag() ??
      (active.lastDx !== 0 || active.lastDy !== 0
        ? { dx: active.lastDx, dy: active.lastDy }
        : null);
    setDrag(null);
    if (offset === null) return;
    const action = evaluateVerticalSwipe({
      dx: offset.dx,
      dy: offset.dy,
      elapsedMs: Date.now() - active.startedAt,
      fromScrollable: active.fromScrollable,
      atTop: active.atTop,
      atBottom: active.atBottom,
      interactive: false,
      hasPrevious: previousKey() !== null,
      canMoveEnd: canMoveEnd(),
      receiptActive: moved() !== null,
      fromReceipt: active.fromReceipt,
    });
    if (action === "move-end") moveCurrentToEnd();
    else if (action === "previous") goPrevious();
    else if (action === "restore-moved") undoMove();
  }

  function onPointerCancel(): void {
    gesture = null;
    setDrag(null);
  }

  const slideStyle = (): JSX.CSSProperties | undefined => {
    const offset = drag();
    if (offset === null) return undefined;
    return { transform: `translateY(${offset.dy}px)` };
  };

  function jumpToQueue(key: string): void {
    if (!selectKey(key)) return;
    setFinishPreview(false);
    setPreviewSection(null);
  }

  let dialogOpener: HTMLElement | null = null;
  function currentDialogOpener(): HTMLElement | null {
    const active = document.activeElement;
    return active instanceof HTMLElement && active !== document.body ? active : null;
  }
  function openQueueDirectory(): void {
    dialogOpener = currentDialogOpener();
    setDirectoryOpen(true);
  }
  function openHelp(): void {
    dialogOpener = currentDialogOpener();
    setHelpOpen(true);
  }
  // A deck-owned dialog (help or directory) hands focus back to its opener
  // while it still exists, otherwise to the surviving card, finish heading, or
  // panel. It never steals focus while the deck is suspended or covered.
  function restoreDeckDialogFocus(): HTMLElement | undefined {
    if (props.suspended === true || disposed || !panel?.isConnected) return undefined;
    if (!isTopShortcutLayer("triage")) return undefined;
    const opener = dialogOpener;
    dialogOpener = null;
    if (opener !== null && opener !== document.body && opener.isConnected) return opener;
    const active = document.activeElement;
    if (
      active instanceof HTMLElement &&
      active !== document.body &&
      active.isConnected &&
      !panel?.contains(active) &&
      active.closest(".dialog-layer") === null
    ) {
      return undefined;
    }
    const focusable = (element: HTMLElement): HTMLElement => {
      if (!element.hasAttribute("tabindex")) element.setAttribute("tabindex", "-1");
      return element;
    };
    if (showFinish()) {
      return focusable(
        finishTitle ?? panel?.querySelector<HTMLElement>("[data-triage-finish]") ?? panel,
      );
    }
    return focusable(panel?.querySelector<HTMLElement>("[data-triage-card]") ?? panel);
  }

  function queueTime(item: TriageItem): string | null {
    const current = now();
    const deadline = parseTime(item.expiresAt);
    if (deadline !== null && deadline - current <= EXPIRY_SOON_MS) {
      if (deadline <= current) return t("triage.expired");
      return t("triage.expiresIn", {
        minutes: Math.max(1, Math.ceil((deadline - current) / 60_000)),
      });
    }
    const at = parseTime(item.createdAt);
    if (at === null) return null;
    const minutes = Math.floor(Math.max(0, current - at) / 60_000);
    if (minutes < 60) return t("triage.age.minutes", { count: minutes });
    const hours = Math.floor(minutes / 60);
    if (hours < 24) return t("triage.age.hours", { count: hours });
    return t("triage.age.days", { count: Math.floor(hours / 24) });
  }

  const desktopFiles = () => {
    const bridge = spacePageBridge();
    return (
      typeof bridge?.openSpaceFile === "function" && typeof bridge?.saveSpaceFileAs === "function"
    );
  };

  async function openOutcomeFile(file: { id: string; name?: string | null }): Promise<void> {
    if (fileBusy() !== null) return;
    const label = file.name ?? t("digest.file");
    setFileBusy(file.id);
    setFileNotice(null);
    try {
      const answer = await openSpaceFileInDesktop(file.id, label);
      if (answer.revealed) setFileNotice(t("file.revealed"));
      else if (answer.ok === false) {
        setFileNotice(
          answer.error ? t("file.openFailed", { error: answer.error }) : t("file.unavailable"),
        );
      }
    } finally {
      setFileBusy(null);
    }
  }

  async function saveOutcomeFile(file: { id: string; name?: string | null }): Promise<void> {
    if (fileBusy() !== null) return;
    const label = file.name ?? t("digest.file");
    setFileBusy(file.id);
    setFileNotice(null);
    try {
      const answer = await saveSpaceFileAsInDesktop(file.id, label);
      if (answer.ok === false && !answer.canceled) {
        setFileNotice(
          answer.error ? t("file.saveFailed", { error: answer.error }) : t("file.unavailable"),
        );
      }
    } finally {
      setFileBusy(null);
    }
  }

  async function retryOutcome(outcome: BoardTaskOutcome): Promise<void> {
    if (outcomeBusy() !== null || offline()) return;
    setOutcomeBusy(outcome.task);
    setFinishError(null);
    try {
      await props.commands.command("task_reopen", { task: outcome.task });
      props.onChanged();
      setFileNotice(t("attention.retry.queued"));
    } catch (reason) {
      setFinishError(messageFor(reason));
      props.onChanged();
    } finally {
      setOutcomeBusy(null);
    }
  }

  function finishPrimary(): void {
    if (canMarkSeen()) props.onMarkSeen?.();
    props.onClose();
  }

  function computerNoticeReason(notice: ComputerUpdateNotice): string {
    if (notice.status === "update_available") {
      return computerUpdateAvailableHint(notice.missing_capabilities);
    }
    return computerUpdateReason(notice.status) ?? t("computer.update.reason.offline");
  }

  function computerNoticeLabel(notice: ComputerUpdateNotice): string {
    return computerUpdateStatusLabel(notice.status) ?? t("chat.online");
  }

  function openSpacesFromFinish(event: MouseEvent & { currentTarget: HTMLButtonElement }): void {
    const bridge = spacePageBridge();
    if (bridge === null) return;
    const rect = event.currentTarget.getBoundingClientRect();
    bridge.openSpaces({ x: rect.x, y: rect.y, width: rect.width, height: rect.height }, locale());
  }

  const progressPercent = () => {
    const state = progress();
    if (state.total <= 0) return 0;
    return Math.max(0, Math.min(100, (state.position / state.total) * 100));
  };

  const progressAria = () =>
    t("triage.queue.open", {
      position: progress().position,
      total: progress().total,
    });

  const queueRow = (item: TriageItem): JSX.Element => {
    const time = () => queueTime(item);
    const expiring = () => {
      const deadline = parseTime(item.expiresAt);
      return deadline !== null && deadline - now() <= EXPIRY_SOON_MS;
    };
    return (
      <button
        type="button"
        class={`triage__qitem${
          item.key === currentKey() && !showFinish() ? " triage__qitem--active" : ""
        }`}
        data-attention-item={item.key}
        data-triage-queue-item={item.key}
        onClick={() => jumpToQueue(item.key)}
      >
        <Icon name={kindIcon(item.kind)} size="sm" />
        <span class="triage__qcopy">
          <span class="triage__qhead">
            <b>{item.botName}</b>
            <Show when={time()}>
              {(label) => (
                <time class={expiring() ? "triage__qtime--soon" : undefined}>{label()}</time>
              )}
            </Show>
          </span>
          <span class="triage__qsubject">{item.summary}</span>
        </span>
      </button>
    );
  };

  const queuePanel = (includeWrapUp: boolean): JSX.Element => (
    <div class="triage__queue-scroll">
      <Show when={queueGroups().expiring.length > 0}>
        <h3 class="triage__qgroup">
          {t("triage.directory.expiring")} · {queueGroups().expiring.length}
        </h3>
        <For each={queueGroups().expiring}>{(item) => queueRow(item)}</For>
      </Show>
      <Show when={queueGroups().pending.length > 0}>
        <h3 class="triage__qgroup">
          {t("triage.directory.pending")} · {queueGroups().pending.length}
        </h3>
        <For each={queueGroups().pending}>{(item) => queueRow(item)}</For>
      </Show>
      <Show when={includeWrapUp && done().length > 0}>
        <button
          type="button"
          class="triage__qwrap"
          data-triage-wrap-up
          onClick={() => {
            setPreviewSection(null);
            setFinishPreview(true);
            setDirectoryOpen(false);
          }}
        >
          <Icon name="check" size="sm" />
          <span>{t("triage.directory.wrapUp", { count: done().length })}</span>
          <Icon name="chevron-right" size="sm" />
        </button>
      </Show>
    </div>
  );

  const finishCard = (): JSX.Element => (
    <section
      class="triage__finish"
      data-triage-finish
      data-triage-finish-state={finishCleared() ? "cleared" : "preview"}
    >
      <Show when={finishCleared()}>
        <div class="triage__finish-mark" data-triage-finish-mark aria-hidden="true">
          <Icon name="check" size="md" />
        </div>
      </Show>
      <h2
        class="triage__finish-title"
        data-triage-finish-title
        ref={(element) => {
          finishTitle = element;
        }}
      >
        {finishCleared()
          ? handledCount() > 0 && hasResults()
            ? t("triage.finish.cleared", { count: handledCount() })
            : t("triage.finish.allDone")
          : finishNeutralTitle()}
      </h2>
      <Show when={finishCleared() && !hasResults() && handledCount() > 0}>
        <p class="triage__finish-receipt">
          {t("triage.finish.receipt", {
            count: handledSummary().handled,
            bots: handledSummary().bots,
          })}
        </p>
      </Show>
      <Show when={finishError()}>
        {(said) => (
          <p class="triage__finish-error" role="alert">
            {said()}
          </p>
        )}
      </Show>
      <Show when={fileNotice()}>
        {(notice) => (
          <p class="triage__finish-notice" role="status">
            {notice()}
          </p>
        )}
      </Show>
      <Show when={done().length > 0}>
        <section
          class="triage__finish-section"
          data-triage-section="done"
          aria-label={t("attention.section.done")}
        >
          <h3 class="triage__finish-heading">
            {t(
              done().length === 1
                ? "triage.finish.doneHeading.one"
                : "triage.finish.doneHeading.other",
              { count: done().length },
            )}
          </h3>
          <ul class="triage__outcomes">
            <For each={done()}>
              {(outcome) => {
                const deliverables = () => outcomeDeliverables([outcome], 4);
                const title = createMemo(() =>
                  localizedFailure(outcome.title ?? outcome.board_name),
                );
                return (
                  <li class="triage__outcome" data-completed-task={outcome.task}>
                    <div class="triage__outcome-head">
                      <div class="triage__outcome-copy">
                        <strong>{title()}</strong>
                        <span>
                          {outcome.board_name}
                          <Show when={outcome.at}>
                            {" · "}
                            {timeOfDay(outcome.at)}
                          </Show>
                        </span>
                      </div>
                      <Button
                        variant="quiet"
                        size="sm"
                        data-open-outcome={outcome.task}
                        onClick={() => props.onOpenOutcome(outcome)}
                      >
                        {t("attention.openTask")}
                      </Button>
                    </div>
                    <Show when={deliverables().length > 0}>
                      <div class="triage__outcome-links">
                        <For each={outcome.pages ?? []}>
                          {(page) => (
                            <Button
                              variant="quiet"
                              size="sm"
                              icon="presentation"
                              data-outcome-page={page.id}
                              onClick={() => setPreviewPage(page.id)}
                            >
                              {page.title ?? t("digest.page")}
                            </Button>
                          )}
                        </For>
                        <For each={outcome.files ?? []}>
                          {(file) => {
                            const name = () => file.name ?? t("digest.file");
                            return (
                              <Show
                                when={desktopFiles()}
                                fallback={
                                  <Button
                                    variant="quiet"
                                    size="sm"
                                    icon="download"
                                    href={spaceEndpoints.filesById(file.id)}
                                    download={name()}
                                    ariaLabel={t("chat.file.download", { name: name() })}
                                    data-outcome-file={file.id}
                                  >
                                    {name()}
                                  </Button>
                                }
                              >
                                <span class="triage__file-name">{name()}</span>
                                <IconButton
                                  variant="quiet"
                                  size="sm"
                                  icon="external"
                                  label={t("file.openNamed", { name: name() })}
                                  loading={fileBusy() === file.id}
                                  disabled={fileBusy() !== null}
                                  data-outcome-file={file.id}
                                  onClick={() => void openOutcomeFile(file)}
                                />
                                <IconButton
                                  variant="quiet"
                                  size="sm"
                                  icon="download"
                                  label={t("file.saveAsNamed", { name: name() })}
                                  disabled={fileBusy() !== null}
                                  data-outcome-file-save={file.id}
                                  onClick={() => void saveOutcomeFile(file)}
                                />
                              </Show>
                            );
                          }}
                        </For>
                      </div>
                    </Show>
                  </li>
                );
              }}
            </For>
          </ul>
        </section>
      </Show>
      <Show when={failedOutcomes().length > 0}>
        <section
          class="triage__finish-section"
          data-triage-section="failed"
          aria-label={t("triage.finish.failedHeading")}
        >
          <h3 class="triage__finish-heading">
            {t("triage.finish.failedHeading")} · {failedOutcomes().length}
          </h3>
          <ul class="triage__outcomes">
            <For each={failedOutcomes()}>
              {(outcome) => {
                const retryable = () =>
                  projection().retryable.some((known) => known.task === outcome.task);
                const title = createMemo(() =>
                  localizedFailure(outcome.title ?? outcome.board_name),
                );
                const hint = createMemo(() =>
                  outcome.result_hint ? localizedFailure(outcome.result_hint) : null,
                );
                return (
                  <li
                    class="triage__outcome"
                    data-failed-outcome={outcome.task}
                    data-outcome-group={retryable() ? "retryable" : "progress"}
                  >
                    <div class="triage__outcome-head">
                      <div class="triage__outcome-copy">
                        <strong>{title()}</strong>
                        <span>{outcome.board_name}</span>
                      </div>
                      <Show when={retryable()}>
                        <Button
                          variant="primary"
                          size="sm"
                          loading={outcomeBusy() === outcome.task}
                          disabled={outcomeBusy() !== null || offline()}
                          data-retry-task={outcome.task}
                          onClick={() => void retryOutcome(outcome)}
                        >
                          {t("task.retry")}
                        </Button>
                      </Show>
                      <Button
                        variant="quiet"
                        size="sm"
                        data-open-outcome={outcome.task}
                        onClick={() => props.onOpenOutcome(outcome)}
                      >
                        {t("attention.openTask")}
                      </Button>
                    </div>
                    <Show when={hint()}>
                      {(value) => <p class="triage__outcome-hint">{value()}</p>}
                    </Show>
                  </li>
                );
              }}
            </For>
          </ul>
        </section>
      </Show>
      <Show when={(props.computerUpdates?.length ?? 0) > 0}>
        <section
          class="triage__finish-section"
          data-triage-section="computers"
          aria-label={t("attention.section.computers")}
        >
          <h3 class="triage__finish-heading">
            {t("attention.section.computers")} · {props.computerUpdates?.length ?? 0}
          </h3>
          <ul class="triage__outcomes">
            <For each={props.computerUpdates ?? []}>
              {(notice) => (
                <li
                  class="triage__outcome"
                  data-computer-update={notice.computer_id}
                  data-update-status={notice.status}
                >
                  <div class="triage__outcome-head">
                    <div class="triage__outcome-copy">
                      <strong>{notice.name}</strong>
                      <span>{computerNoticeReason(notice)}</span>
                    </div>
                    <span class="triage__outcome-label">{computerNoticeLabel(notice)}</span>
                    <Show when={props.onOpenComputer}>
                      <Button
                        variant="quiet"
                        size="sm"
                        data-open-computer={notice.computer_id}
                        onClick={() => props.onOpenComputer?.(notice.computer_id)}
                      >
                        {t("computer.update.open")}
                      </Button>
                    </Show>
                  </div>
                </li>
              )}
            </For>
          </ul>
        </section>
      </Show>
      <div class="triage__finish-actions">
        <Button
          variant="primary"
          class="triage__finish-primary"
          disabled={offline() && canMarkSeen()}
          onClick={finishPrimary}
        >
          {canMarkSeen() ? t("triage.finish.ack") : t("triage.finish.backToChat")}
        </Button>
      </div>
      <Show when={otherSpacesWaiting() > 0}>
        <button type="button" class="triage__other-spaces" onClick={openSpacesFromFinish}>
          <span>{t("triage.finish.otherSpaces", { count: otherSpacesWaiting() })}</span>
          <span aria-hidden="true">→</span>
        </button>
      </Show>
    </section>
  );

  const slideFor = (
    key: string,
    options: { pending?: boolean; active?: boolean; class?: string },
  ): JSX.Element => {
    const item = createMemo(() =>
      hiddenKeys().has(key) ? null : (itemsByKey().get(key) ?? itemSnapshots().get(key) ?? null),
    );
    return (
      <Show when={item()}>
        {(resolved) => (
          <Show when={triageRoundKey(resolved())} keyed>
            {(_round) => (
              <div class={`triage__slide-host${options.class ? ` ${options.class}` : ""}`}>
                <ConversationSlice
                  item={resolved()}
                  reader={reader}
                  commands={props.commands}
                  account={props.account}
                  users={props.users}
                  bots={props.bots}
                  computers={computers()}
                  groups={props.groups}
                  boards={props.boards}
                  vaultEntries={props.vaultEntries}
                  tasks={props.tasks}
                  pageEvents={props.pageEvents}
                  active={
                    options.active !== false &&
                    props.suspended !== true &&
                    !helpOpen() &&
                    !directoryOpen() &&
                    previewPage() === null
                  }
                  pending={options.pending === true || pending()}
                  offline={offline()}
                  localComputer={localComputer()}
                  now={now()}
                  settledLabel={options.active !== false ? settledLabel() : null}
                  error={options.active !== false ? currentError() : null}
                  focusReplyToken={options.active !== false ? replyFocusToken() : 0}
                  questionDraft={(questionId) => questionDrafts.get(questionId)}
                  onQuestionDraftChange={(questionId, draft) =>
                    rememberQuestionDraft(questionId, draft)
                  }
                  replyDraft={(round) => replyDrafts.get(round)}
                  onReplyDraftChange={(round, text) => rememberReplyDraft(round, text)}
                  outgoingDraft={(round) => outgoingDrafts.get(round)}
                  onOutgoingDraftChange={(round, values) => rememberOutgoingDraft(round, values)}
                  onOpenCredential={openCredentialEditor}
                  shortcutsEnabled={
                    options.active !== false
                      ? () =>
                          props.suspended !== true &&
                          !helpOpen() &&
                          !directoryOpen() &&
                          previewPage() === null &&
                          !isModalOpen() &&
                          isTopShortcutLayer("triage")
                      : undefined
                  }
                  onTakeOver={options.active !== false ? takeOver : undefined}
                  onReplyBusyChange={(busy) => {
                    if (options.active !== false) setReplyBusy(busy);
                  }}
                  onReplyFocusChange={(focused) => {
                    if (options.active !== false) setReplyFocused(focused);
                  }}
                  actions={actions}
                />
              </div>
            )}
          </Show>
        )}
      </Show>
    );
  };

  return (
    <>
      <Portal>
        <div
          class="triage-layer"
          hidden={props.suspended === true}
          onPointerDown={onPointerDown}
          onPointerMove={onPointerMove}
          onPointerUp={onPointerUp}
          onPointerCancel={onPointerCancel}
        >
          <div
            class={`triage-panel${phone() ? " triage-panel--phone" : ""}`}
            ref={panel}
            role="dialog"
            aria-modal="true"
            aria-labelledby={titleId}
            data-focus-owner={titleId}
            tabindex={-1}
            data-triage-deck
          >
            <h2 id={titleId} class="sr-only">
              {t("triage.title")}
            </h2>
            <Show
              when={phone()}
              fallback={
                <header class="triage__top">
                  <div class="triage__top-lead">
                    <h2 class="triage__heading">{t("triage.title")}</h2>
                    <Show when={!showFinish() || visibleOrder().length > 0}>
                      <span class="triage__progress triage__progress--static">
                        <span>
                          {progress().position} / {progress().total}
                        </span>
                      </span>
                    </Show>
                    <Show when={plusFlash() > 0}>
                      <span class="triage__plus" role="status">
                        +{plusFlash()}
                      </span>
                    </Show>
                  </div>
                  <div class="triage__top-actions">
                    <button
                      type="button"
                      class="triage__help"
                      aria-label={t("triage.keys.title")}
                      onClick={openHelp}
                    >
                      <span>{t("triage.keys.title")}</span>
                      <kbd>?</kbd>
                    </button>
                    <button
                      type="button"
                      class="triage__close"
                      aria-label={t("common.close")}
                      onClick={props.onClose}
                    >
                      <Icon name="x" size="md" />
                      <kbd>Esc</kbd>
                    </button>
                  </div>
                  <Show when={!showFinish() || visibleOrder().length > 0}>
                    <div class="triage__meter" aria-hidden="true">
                      <i style={{ width: `${progressPercent()}%` }} />
                    </div>
                  </Show>
                </header>
              }
            >
              <header class="triage__mtop">
                <button
                  type="button"
                  class="triage__icon-btn"
                  aria-label={t("common.close")}
                  onClick={props.onClose}
                >
                  <Icon name="x" size="md" />
                </button>
                <Show
                  when={!showFinish() || visibleOrder().length > 0}
                  fallback={<span class="triage__mtop-title">{t("triage.title")}</span>}
                >
                  <button
                    type="button"
                    class="triage__progress"
                    aria-label={progressAria()}
                    onClick={openQueueDirectory}
                  >
                    <span>
                      {progress().position} / {progress().total}
                    </span>
                    <Icon name="chevron-down" size="sm" />
                  </button>
                </Show>
                <Show when={plusFlash() > 0}>
                  <span class="triage__plus" role="status">
                    +{plusFlash()}
                  </span>
                </Show>
                <Show
                  when={!showFinish() && currentItem() !== null}
                  fallback={<span class="triage__full-spacer" aria-hidden="true" />}
                >
                  <button
                    type="button"
                    class="triage__full-link"
                    data-triage-full-top
                    onClick={() => openFullConversationFor(currentItem())}
                  >
                    <Icon name="arrow-up-right" size="sm" />
                    <span>{t("triage.fullChat")}</span>
                  </button>
                </Show>
                <Show when={!showFinish() || visibleOrder().length > 0}>
                  <div class="triage__meter" aria-hidden="true">
                    <i style={{ width: `${progressPercent()}%` }} />
                  </div>
                </Show>
              </header>
            </Show>

            <div class="triage__body">
              <Show when={!phone() && visibleOrder().length > 0 && !showFinish()}>
                <aside class="triage__queue" aria-label={t("triage.queue.label")}>
                  {queuePanel(true)}
                </aside>
              </Show>
              <div class="triage__focus">
                <Show when={noticeText()}>
                  {(notice) => (
                    <p class="triage__notice" role="status">
                      {notice()}
                    </p>
                  )}
                </Show>
                <Show when={phoneOffline()}>
                  <p class="triage__offline" role="status">
                    {t("triage.offline")}
                  </p>
                </Show>
                <Show
                  when={showFinish()}
                  fallback={
                    <div class="triage__deck">
                      <Show
                        when={motionItems()}
                        keyed
                        fallback={
                          <div
                            class={`triage__stage${
                              drag() !== null ? " triage__slide-host--dragging" : ""
                            }`}
                            data-triage-section="waiting"
                            style={slideStyle()}
                          >
                            <Show when={currentKey()} keyed>
                              {(key) => slideFor(key, {})}
                            </Show>
                          </div>
                        }
                      >
                        {(pair) => (
                          <>
                            <Show when={pair.outgoing} keyed>
                              {(key) =>
                                slideFor(key, {
                                  active: false,
                                  pending: true,
                                  class: "triage__slide-host--outgoing",
                                })
                              }
                            </Show>
                            <Show when={pair.incoming} keyed>
                              {(key) =>
                                slideFor(key, {
                                  active: false,
                                  pending: true,
                                  class: "triage__slide-host--incoming",
                                })
                              }
                            </Show>
                          </>
                        )}
                      </Show>
                      <footer class="triage__dock">
                        <Show when={moved()}>
                          {(state) => (
                            <div
                              class="triage__receipt"
                              role="status"
                              data-triage-moved={state().key}
                            >
                              <span>{t("triage.moved")}</span>
                              <span aria-hidden="true">·</span>
                              <button type="button" class="triage__link-button" onClick={undoMove}>
                                {t("triage.undo")}
                              </button>
                            </div>
                          )}
                        </Show>
                        <Show when={!phone()}>
                          <div class="triage__dock-row">
                            <button
                              type="button"
                              class="triage__later"
                              disabled={!canMoveEnd() || pending()}
                              onClick={moveCurrentToEnd}
                            >
                              <span>{t("triage.later")}</span>
                              <kbd>S</kbd>
                            </button>
                            <span class="triage__hints">
                              <span>
                                <kbd>J/K</kbd> {t("triage.hints.switch")}
                              </span>
                              <span aria-hidden="true">·</span>
                              <span>
                                <kbd>O</kbd> {t("triage.hints.full")}
                              </span>
                              <span aria-hidden="true">·</span>
                              <span>
                                <kbd>Esc</kbd> {t("triage.hints.exit")}
                              </span>
                            </span>
                          </div>
                        </Show>
                        <Show when={phone() && moved() === null && !isReplyItem(currentItem())}>
                          <Show when={canMoveEnd()}>
                            <p class="triage__swipe-hint">{t("triage.swipeSkip")}</p>
                          </Show>
                        </Show>
                      </footer>
                    </div>
                  }
                >
                  {finishCard()}
                </Show>
              </div>
            </div>

            <Show when={directoryOpen()}>
              <DialogShell
                title={t("triage.title")}
                closeLabel={t("common.close")}
                size="md"
                restoreFocus={() => restoreDeckDialogFocus()}
                onClose={() => setDirectoryOpen(false)}
              >
                <div class="triage__directory">{queuePanel(true)}</div>
              </DialogShell>
            </Show>

            <Show when={helpOpen()}>
              <DialogShell
                title={t("triage.keys.title")}
                closeLabel={t("common.close")}
                size="sm"
                restoreFocus={() => restoreDeckDialogFocus()}
                onClose={() => setHelpOpen(false)}
              >
                <dl class="triage__keys">
                  <div class="triage__key-row">
                    <dt>{t("triage.keys.queue")}</dt>
                    <dd>
                      <kbd>Ctrl / ⌘ + J</kbd>
                    </dd>
                  </div>
                  <div class="triage__key-row">
                    <dt>{t("triage.keys.nextPrev")}</dt>
                    <dd>
                      <kbd>J / K</kbd>
                    </dd>
                  </div>
                  <div class="triage__key-row">
                    <dt>{t("triage.keys.moveEnd")}</dt>
                    <dd>
                      <kbd>S</kbd>
                    </dd>
                  </div>
                  <div class="triage__key-row">
                    <dt>{t("triage.keys.full")}</dt>
                    <dd>
                      <kbd>O</kbd>
                    </dd>
                  </div>
                  <div class="triage__key-row">
                    <dt>{t("triage.keys.reply")}</dt>
                    <dd>
                      <kbd>R</kbd>
                    </dd>
                  </div>
                  <div class="triage__key-row">
                    <dt>{t("triage.keys.select")}</dt>
                    <dd>
                      <kbd>A–F</kbd>
                    </dd>
                  </div>
                  <div class="triage__key-row">
                    <dt>{t("triage.keys.submit")}</dt>
                    <dd>
                      <kbd>Ctrl / ⌘ + Enter</kbd>
                    </dd>
                  </div>
                  <div class="triage__key-row">
                    <dt>{t("triage.keys.enter")}</dt>
                    <dd>
                      <kbd>Enter</kbd>
                    </dd>
                  </div>
                  <div class="triage__key-row">
                    <dt>{t("triage.keys.escape")}</dt>
                    <dd>
                      <kbd>Esc</kbd>
                    </dd>
                  </div>
                </dl>
              </DialogShell>
            </Show>

            <Show when={previewPage()}>
              {(page) => (
                <Loading fallback={null}>
                  <PageViewer
                    page={page()}
                    commands={props.commands}
                    account={props.account}
                    users={props.users ?? []}
                    groups={props.groups ?? []}
                    boards={props.boards}
                    soloLocal={props.soloLocal}
                    publicPagesEnabled={props.publicPagesEnabled}
                    pageEvents={props.pageEvents ?? 0}
                    onClose={() => {
                      setPreviewPage(null);
                    }}
                  />
                </Loading>
              )}
            </Show>
          </div>
        </div>
      </Portal>
      <Show when={credentialEdit()}>
        {(session) => (
          <CredentialDialog
            request={session().request}
            botName={session().botName}
            botPicture={session().botPicture}
            entries={props.vaultEntries}
            pending={busyKey() === session().key}
            offline={offline()}
            paused={hiddenKeys().has(session().key)}
            restoreFocus={() => {
              if (credentialTrigger?.isConnected) return credentialTrigger;
              if (credentialReturnKey !== null) {
                const card = panel?.querySelector<HTMLElement>(
                  `[data-triage-card="${credentialReturnKey}"]`,
                );
                if (card !== undefined && card !== null) return card;
              }
              return panel;
            }}
            onTakeOver={takeOver}
            onClose={() => setCredentialEdit(null)}
            onSave={(request, submission) => {
              const entry = credentialDialog()?.item?.entry;
              if (entry?.kind !== "credential" || entry.request.request !== request.request) {
                return Promise.resolve(null);
              }
              return actions.saveCredential(entry, request, submission);
            }}
            onGrant={(request, entryId, persistent) => {
              const entry = credentialDialog()?.item?.entry;
              if (entry?.kind !== "credential" || entry.request.request !== request.request) {
                return Promise.resolve(null);
              }
              return actions.grantCredential(entry, request, entryId, persistent);
            }}
            onDecline={(request) => {
              const entry = credentialDialog()?.item?.entry;
              if (entry?.kind !== "credential" || entry.request.request !== request.request) {
                return Promise.resolve(null);
              }
              return actions.declineCredential(entry, request);
            }}
          />
        )}
      </Show>
    </>
  );
}

function isReplyItem(item: TriageItem | null): boolean {
  if (item === null) return false;
  return (
    item.kind === "summon" ||
    item.kind === "review" ||
    item.kind === "blocked" ||
    item.kind === "failed"
  );
}
