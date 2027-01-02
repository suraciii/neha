// The record feed: the one record subscription, the cursor it resumes from,
// snapshot replay, the calibration coalescing that asks the page to read the
// Space's word after a gap, and the workspace load. The Chat page owns what a
// record event means and what calibration reads; this module owns when the page
// hears an event and how its reads are sequenced. The shell composes it with the
// chat runtime's fold through `RecordFeedDeps`.

import type { ChatState } from "@/pages/chat";
import type {
  Bot,
  Chat,
  Commands,
  Conversation,
  Group,
  LabFlagView,
  Model,
  Provider,
  QuotaStatusResult,
  RecordEvent,
  SpaceSettings,
} from "@/shared/api";
import { clearCursor, isCursor, readCursor, saveCursor } from "@/shared/lib/browser";
import { hasRestorableScreen } from "@/shared/lib/navigation";
import type { Screen as ChatRouteScreen } from "./route";
import type { FlagsStatus } from "./store";

/** The app-facing surface: the subscription, calibration sequencing, and the
 * workspace lifecycle. */
export interface RecordFeed {
  /** Subscribes to the record and resumes from the saved cursor. */
  startFollowing(): Promise<void>;
  /** Routes one record event into the calibration buffer and the page fold. */
  handleRecordEvent(event: RecordEvent): void;
  /** Coalesces the calibrations a burst of snapshot frames asks for and
   * replays what landed during the page's reads. */
  queueCalibrate(): void;
  /** Reads the six workspace lists, coalescing overlapping reads. */
  loadWorkspace(selectTarget?: boolean): Promise<void>;
  /** Re-reads quota and Deployment credit state without refetching workspace lists. */
  refreshQuotaStatus(): Promise<void>;
  /** Reads the caller's feature-flag snapshot when the Space supports it. */
  loadFeatureFlags(): Promise<void>;
  /** Refreshes feature flags after a live Labs or role event, coalescing with in-flight saves. */
  refreshFeatureFlags(): void;
  /** Saves a Labs toggle (`null` resets to default) through the versioned flags arbiter. */
  setLabFlag(key: string, enabled: boolean | null): Promise<boolean>;
  /** Registers the session's first-success work. */
  setWorkspaceReadyHandler(handler: () => Promise<void>): void;
  /** Whether the restored screen should replace the one the page opens on. */
  shouldRestoreScreen(): boolean;
  /** Drops the subscription and workspaces of the session that just ended. */
  resetSession(): void;
}

/**
 * What the Chat page hands the feed: its event fold, the reads calibration and
 * the workspace load publish through, and the connection-side notices the page
 * shows.
 */
export interface RecordFeedDeps {
  commands: Commands;
  updateShell: (patch: {
    busy?: boolean;
    error?: unknown;
    models?: Model[];
    providers?: Provider[];
    quotaStatus?: QuotaStatusResult | null;
    readFailed?: boolean;
    syncError?: boolean;
    workspace?: "opening" | "ready" | "failed";
  }) => void;
  /** Clears the shell error only when it was owned by a prior subscription error. */
  clearSyncError?: () => void;
  updateFlags?: (patch: {
    featureFlags?: Record<string, boolean>;
    labs?: LabFlagView[];
    flagsStatus?: FlagsStatus;
  }) => void;
  /** Applies a single authoritative `labs_set` result without clobbering sibling keys. */
  applyLabFlag?: (lab: LabFlagView) => void;
  updateChat: (patch: Partial<ChatState>) => void;
  /** Applies one record event to the page. A historical page event comes from
   * a resumed snapshot that predates this generation's mute table read. */
  applyRecordEvent(event: RecordEvent, options?: { historical?: boolean }): void;
  /** Applies a mute event that arrived in a snapshot that was not resumed. */
  applyMutedEvent(event: RecordEvent): void;
  /** Reads every waiting answer after a resumed snapshot. */
  calibrate(options?: { skipListsAndActive?: boolean }): Promise<void>;
  /** Snapshots every Conversation's active Runs before a list read starts. */
  snapshotActiveRuns?: () => Record<string, ReadonlySet<string>>;
  /** Reconciles active Run projections from freshly loaded workspace lists. */
  reconcileRunsFromLists?: (
    chats: readonly Chat[],
    groups: readonly Group[],
    groupsRead: boolean,
    knownBeforeRead: Record<string, ReadonlySet<string>>,
  ) => void;
  /** Whether any Conversation still holds an active Run. */
  hasActiveRuns?: () => boolean;
  /** Whether the page has confirmed it is out of touch with the Space. */
  connectionUncertain?: () => boolean;
  /** Re-reads ephemeral Computer notices after a resumed snapshot. */
  refreshAfterResume(): Promise<void>;
  /** Marks every cached Conversation snapshot as needing a full read after a gap. */
  markAllGapped?: () => void;
  /** Drops derived caches that another session may have changed before a reconnect. */
  onResumed?: () => void;
  /** Reads this User's notification mutes. */
  loadMutes(): Promise<void>;
  /** Drops the previous connection's unmuted admissions before new state lands. */
  invalidateMutes?: () => void;
  /** Reads this User's persisted read watermarks and direct-unread projections. */
  loadReadState?: () => Promise<void>;
  /** Starts the presence reporter. */
  startPresence(): void;
  /** Records whether the Space supports Automation. */
  setAutomationsSupported(supported: boolean): void;
  /** Marks the mutes of this session as read, so a reconnect reloads them. */
  markMutesLoaded(): void;
  orderBots(bots: Bot[]): Bot[];
  seedChats(chats: Chat[]): void;
  seedGroups(groups: Group[]): void;
  activeConversation(): Conversation | null;
  activeId(): string | null;
  /** The open Conversation's visual load state, so only a failed one auto-retries. */
  conversationLoadState?: () => ChatState["conversationLoadState"];
  /** Whether a ready Conversation's auxiliary first read degraded. */
  conversationAuxDegraded?: () => boolean;
  /** Whether the ready Conversation's background refresh failed. */
  conversationRefreshFailed?: () => boolean;
  /** Monotonic generation of the open Conversation selection. */
  conversationGeneration?: () => number;
  isMobile(): boolean;
  remember(screen: ChatRouteScreen, force?: boolean, replace?: boolean): void;
  selectConversation(
    conversation: Conversation,
    focus?: string | null,
    message?: string | null,
    thread?: string | null,
    options?: { recordHistory?: boolean; overlayHistoryMode?: "push" | "replace" },
  ): Promise<void>;
  /** Silently re-reads the ready Conversation without forcing a reconnect. */
  retryConversationRefresh?: (reconnect?: boolean) => Promise<void>;
  /** Opens a standalone Board from a notification or push deep link. */
  openBoard?: (board: string, thread?: string | null, message?: string | null) => void;
  /** Receives the Space settings read alongside the workspace lists. */
  onSpaceSettings?: (settings: SpaceSettings) => void;
}

function creditGateSignature(quotaStatus: QuotaStatusResult | null | undefined): string {
  const credit = quotaStatus?.deployment_credit;
  if (!credit) return "none";
  return `${credit.suspended ? 1 : 0}:${credit.global_paused ? 1 : 0}:${credit.exhausted ? 1 : 0}`;
}

export function createRecordFeed(deps: RecordFeedDeps): RecordFeed {
  const {
    commands,
    updateShell,
    clearSyncError,
    updateFlags,
    applyLabFlag,
    updateChat,
    applyRecordEvent,
    applyMutedEvent,
    calibrate,
    snapshotActiveRuns,
    reconcileRunsFromLists,
    hasActiveRuns,
    connectionUncertain,
    refreshAfterResume,
    markAllGapped,
    onResumed,
    loadMutes,
    invalidateMutes,
    loadReadState,
    startPresence,
    setAutomationsSupported,
    markMutesLoaded,
    orderBots,
    seedChats,
    seedGroups,
    activeConversation,
    activeId,
    isMobile,
    remember,
    selectConversation,
    openBoard,
    onSpaceSettings,
  } = deps;

  let following = false;
  let calibrating = false;
  let calibrateAgain = false;
  let calibrateAgainFull = false;
  let initialSnapshotHandled = false;
  let mutesLoadedThisSession = false;
  let readStateLoadedThisSession = false;
  let presenceStartedThisSession = false;
  let presencePending = false;
  // A calibration belongs to the session that asked for it: the events that
  // landed while it read must not replay over a workspace that replaced it.
  let calibrateGeneration = 0;
  // The events that land while a calibration read runs: the answer describes
  // the record as it was when the reads were sent, so what landed since is
  // replayed over it, in order, once the reads answer.
  let calibrateEvents: RecordEvent[] | null = null;

  // The workspace read's own generation and whether its lists have ever
  // committed. A stale answer must not relabel a newer session, and a reread
  // that fails keeps the last successful snapshot instead of claiming the
  // Space was never read.
  let workspaceLoad = 0;
  let workspaceRead = false;
  let quotaGeneration = 0;
  let lastCreditGate: string | null = null;
  let flagsSession = 0;
  let flagsVersion = 0;
  let inFlightLabWrites = 0;
  let pendingFlagsRefresh = false;
  const labWriteVersions = new Map<string, number>();
  // A workspace read reads six lists together; overlapping reads would publish
  // orders they did not see together. A call while one is in flight queues one
  // reread and remembers whether it must open the first Chat.
  let workspaceLoading = false;
  let workspaceAgain = false;
  let workspaceAgainSelect = false;
  // Callers that ask for a read while another read is running wait for the
  // coalesced read to finish, not for their queue slot to be accepted.
  let workspaceWaiters: (() => void)[] = [];
  // The callers that joined during the previous read wait for this coalesced
  // read to finish; resolving them on every read end prevents starvation when
  // reads keep coalescing into another reread.
  let currentReadWaiters: (() => void)[] = [];
  // The session's first-success work (restore the phone's screen, read the
  // vendors) runs once, even when the first read failed and a queued reread
  // succeeded later.
  let workspaceReadyHandler: (() => Promise<void>) | null = null;
  // Recovery signals (online edge, WS reconnect) retry a failed Conversation
  // once, debounced and guarded by the Conversation generation.
  let failedConversationTimer: number | null = null;
  let recoveryOnline = typeof navigator === "undefined" ? true : navigator.onLine !== false;
  let recoveryCleanup: (() => void) | null = null;
  // When the tab went to the background and whether a reconnect already
  // calibrated while it was hidden. Returning after a long absence only asks
  // for a light calibration when no reconnect already answered for the gap.
  let hiddenSince: number | null = null;
  let reconnectedWhileHidden = false;
  const FAILED_CONVERSATION_RETRY_DELAY_MS = 300;
  // A link that named a Chat or Message is the screen the new page opens; the
  // phone's saved screen must not replace it after the first successful read.
  let skipRestore = false;

  function resolveWaiters(waiters: (() => void)[]): void {
    for (const resolve of waiters) resolve();
  }

  function resolveWorkspaceWaiters(): void {
    const waiters = workspaceWaiters;
    workspaceWaiters = [];
    resolveWaiters(waiters);
  }

  function clearFailedConversationTimer(): void {
    if (failedConversationTimer !== null) {
      window.clearTimeout(failedConversationTimer);
      failedConversationTimer = null;
    }
  }

  function conversationRecovery(): "failed" | "degraded" | null {
    const loadState = deps.conversationLoadState?.() ?? "idle";
    if (loadState === "failed") return "failed";
    if (
      loadState === "ready" &&
      (deps.conversationAuxDegraded?.() === true || deps.conversationRefreshFailed?.() === true)
    ) {
      return "degraded";
    }
    return null;
  }

  function scheduleFailedConversationReload(): void {
    if (failedConversationTimer !== null) return;
    const conversation = activeConversation();
    if (conversation === null) return;
    if (conversationRecovery() === null) return;
    const generation = deps.conversationGeneration?.() ?? 0;
    failedConversationTimer = window.setTimeout(() => {
      failedConversationTimer = null;
      const current = activeConversation();
      if (current === null || current.id !== conversation.id) return;
      if ((deps.conversationGeneration?.() ?? 0) !== generation) return;
      const recovery = conversationRecovery();
      if (recovery === "failed") void selectConversation(current);
      else if (recovery === "degraded") void deps.retryConversationRefresh?.(false);
    }, FAILED_CONVERSATION_RETRY_DELAY_MS);
  }

  function installRecoverySignals(): void {
    if (recoveryCleanup !== null) return;
    recoveryOnline = typeof navigator === "undefined" ? true : navigator.onLine !== false;
    hiddenSince = null;
    reconnectedWhileHidden = false;
    const onOffline = () => {
      recoveryOnline = false;
    };
    const onOnline = () => {
      const wasOffline = !recoveryOnline;
      recoveryOnline = true;
      if (!wasOffline) return;
      scheduleFailedConversationReload();
    };
    const onVisibility = () => {
      if (document.visibilityState === "hidden") {
        hiddenSince = Date.now();
        reconnectedWhileHidden = false;
        return;
      }
      if (document.visibilityState !== "visible") return;
      const away = hiddenSince === null ? 0 : Date.now() - hiddenSince;
      const reconnected = reconnectedWhileHidden;
      hiddenSince = null;
      reconnectedWhileHidden = false;
      if (away >= 5_000) scheduleFailedConversationReload();
      if (
        away >= 30_000 &&
        !reconnected &&
        connectionUncertain?.() !== true &&
        hasActiveRuns?.() === true
      ) {
        queueCalibrate();
      }
    };
    window.addEventListener("offline", onOffline);
    window.addEventListener("online", onOnline);
    document.addEventListener("visibilitychange", onVisibility);
    const removeConnectionListener = commands.addConnectionListener?.((connected) => {
      if (connected && (commands.connectionRevision?.() ?? 0) > 1) {
        if (hiddenSince !== null) reconnectedWhileHidden = true;
        scheduleFailedConversationReload();
      }
    });
    recoveryCleanup = () => {
      window.removeEventListener("offline", onOffline);
      window.removeEventListener("online", onOnline);
      document.removeEventListener("visibilitychange", onVisibility);
      removeConnectionListener?.();
      recoveryCleanup = null;
    };
  }

  function handleRecordEvent(event: RecordEvent): void {
    calibrateEvents?.push(event);
    applyRecordEvent(event);
  }

  async function loadFeatureFlags(): Promise<void> {
    // Never overlap a full snapshot read with an in-flight local `labs_set`:
    // defer one coalesced snapshot read until all local writes settle so a
    // pre-commit read cannot clobber the newly saved Lab state.
    if (inFlightLabWrites > 0) {
      pendingFlagsRefresh = true;
      return;
    }
    const version = ++flagsVersion;
    if (!commands.supportsFeatureFlags?.()) {
      updateFlags?.({ featureFlags: {}, labs: [], flagsStatus: "ready" });
      return;
    }
    try {
      const snapshot = await commands.command("feature_flags");
      if (version !== flagsVersion) return;
      updateFlags?.({
        featureFlags: snapshot.flags,
        labs: snapshot.labs,
        flagsStatus: "ready",
      });
    } catch {
      if (version !== flagsVersion) return;
      // Preserve previously loaded flags so transient failures do not hide
      // active capabilities or block workspace opening.
      updateFlags?.({ flagsStatus: "error" });
    }
  }

  function refreshFeatureFlags(): void {
    // A local `labs_set` save owns its own result while in flight; queue one
    // follow-up snapshot read once all local writes settle so any concurrent
    // remote change converges cleanly without racing the save's own echo.
    if (inFlightLabWrites > 0) {
      pendingFlagsRefresh = true;
      return;
    }
    void loadFeatureFlags();
  }

  async function setLabFlag(key: string, enabled: boolean | null): Promise<boolean> {
    if (!commands.supportsLabs?.()) return false;
    const session = flagsSession;
    // Invalidate any earlier full-snapshot read so a slow `feature_flags`
    // response from before this write cannot overwrite the saved state.
    flagsVersion += 1;
    const writeVersion = (labWriteVersions.get(key) ?? 0) + 1;
    labWriteVersions.set(key, writeVersion);
    inFlightLabWrites += 1;
    try {
      const result = await commands.command("labs_set", { key, enabled });
      if (session !== flagsSession) return false;
      if (labWriteVersions.get(key) === writeVersion) {
        flagsVersion += 1;
        applyLabFlag?.(result.lab);
      }
      return true;
    } catch {
      return false;
    } finally {
      if (session === flagsSession) {
        inFlightLabWrites = Math.max(0, inFlightLabWrites - 1);
        if (inFlightLabWrites === 0 && pendingFlagsRefresh) {
          pendingFlagsRefresh = false;
          void loadFeatureFlags();
        }
      }
    }
  }

  async function startFollowing(): Promise<void> {
    if (following) return;
    following = true;
    installRecoverySignals();
    try {
      await commands.subscribe(
        {
          // A page that asked to continue reads the events it missed: the gap
          // is bounded, and the page was gone for it. A page that asked for no
          // cursor has nothing to catch up on, so it takes the Space's word
          // instead of reading the whole record.
          onSnapshot: (events, cursor, resumed) => {
            if (hiddenSince !== null) reconnectedWhileHidden = true;
            const wasInitialHandled = initialSnapshotHandled;
            const isInitialWorkspaceSnapshot =
              !wasInitialHandled && (workspaceLoading || workspaceRead);
            // Any snapshot after the first, a resumed snapshot, or a gap
            // snapshot starts a new mute-confirmation generation before its
            // events and the calibration that follows are applied.
            const invalidatedMutes = wasInitialHandled || resumed;
            if (invalidatedMutes) invalidateMutes?.();
            const page = events ?? [];
            try {
              if (resumed) {
                let applied: string | null = null;
                try {
                  for (const event of page) {
                    // A resumed page replays record history from before this
                    // generation's mute table read: its mutes may hide a scope
                    // conservatively, but cannot prove a current-generation
                    // unmute or block the table merge.
                    applyRecordEvent(event, { historical: true });
                    applied = event.seq;
                  }
                } catch (reason) {
                  // Keep the progress of the events this page applied. Persisting
                  // the page cursor here would skip every event after the one
                  // that failed when the next page resumes from it.
                  if (applied !== null) saveCursor(applied);
                  throw reason;
                }
                // The page cursor also counts the events the Space filtered out
                // of the page; a page without one resumes after its last event.
                saveCursor(isCursor(cursor) ? cursor : (applied ?? cursor));
              } else {
                // A page that did not resume from its cursor missed an unknown
                // span of the record: no cached Conversation may accept live
                // patches until a full read replaces it.
                markAllGapped?.();
                for (const event of page) {
                  if (event.kind === "neha.notification.muted") {
                    applyMutedEvent(event);
                  }
                }
                saveCursor(cursor);
              }
            } finally {
              if (invalidatedMutes) {
                // A generation change is bound to a read for that generation:
                // the first resumed snapshot, a cursor gap, and a repeated
                // snapshot while an earlier read is still unsettled all ensure
                // the newest generation asks for its own table. Taking the
                // read's record baseline after the page's historical events
                // are folded keeps a pre-request event from being mistaken for
                // a newer event that skips the table merge; a page that throws
                // still ensures the new generation asks for its table.
                void loadMutes();
              }
            }
            initialSnapshotHandled = true;
            queueCalibrate(isInitialWorkspaceSnapshot);
            if (clearSyncError) clearSyncError();
            else updateShell({ syncError: false });
            // A mid-session reconnect snapshot (resumed or gapped) may have
            // missed ephemeral Computer notices, mute updates, Board changes,
            // feature flag changes, or Deployment credit transitions while
            // disconnected. On initial page boot, `loadWorkspace()` and
            // `startFollowing()` already read those fresh over this
            // newly-opened socket.
            if (!isInitialWorkspaceSnapshot && (resumed || wasInitialHandled)) {
              onResumed?.();
              void refreshAfterResume();
              if (mutesLoadedThisSession) {
                void loadReadState?.();
              }
              if (wasInitialHandled) {
                void loadFeatureFlags();
                void refreshQuotaStatus();
              }
            }
          },
          onEvent: (event) => {
            // Apply before persisting: a handler that throws must not leave
            // the cursor ahead of the state this page actually folded.
            handleRecordEvent(event);
            saveCursor(event.seq);
            if (clearSyncError) clearSyncError();
            else updateShell({ syncError: false });
          },
          onCursorExpired: () => {
            invalidateMutes?.();
            void loadMutes();
            clearCursor();
          },
          onError: (reason) => {
            initialSnapshotHandled = true;
            updateShell({ error: reason, syncError: true });
          },
        },
        { cursor: readCursor() },
      );
      if (workspaceLoading && !workspaceRead) {
        presencePending = true;
      } else if (!presenceStartedThisSession) {
        presenceStartedThisSession = true;
        startPresence();
      }
      await Promise.all([
        loadMutes(),
        !readStateLoadedThisSession && loadReadState
          ? loadReadState().then(() => {
              readStateLoadedThisSession = true;
            })
          : Promise.resolve(),
      ]);
      mutesLoadedThisSession = true;
      markMutesLoaded();
      setAutomationsSupported(commands.supportsAutomations());
      if (!workspaceLoading && !workspaceRead) {
        void loadFeatureFlags();
      }
    } catch (reason) {
      initialSnapshotHandled = true;
      following = false;
      updateShell({ error: reason, syncError: true });
    }
  }

  // Coalesces the calibrations a burst of snapshot frames asks for: the page
  // takes the Space's word now, and once more after the last frame has landed.
  function queueCalibrate(skipListsAndActive = false): void {
    if (calibrating) {
      calibrateAgain = true;
      if (!skipListsAndActive) calibrateAgainFull = true;
      return;
    }
    calibrating = true;
    const generation = calibrateGeneration;
    const during: RecordEvent[] = [];
    calibrateEvents = during;
    void calibrate(skipListsAndActive ? { skipListsAndActive: true } : undefined)
      .catch(() => {})
      .finally(() => {
        if (generation !== calibrateGeneration) return;
        calibrating = false;
        if (calibrateEvents === during) calibrateEvents = null;
        // What landed while the reads ran is replayed over the answer, so an
        // answer the User has already given stays given. Mute events were
        // already folded into the notification state, which calibration does
        // not replace; replaying them would apply a historical fact after the
        // newer table answer and let it win.
        for (const event of during) {
          if (event.kind === "neha.notification.muted") continue;
          handleRecordEvent(event);
        }
        if (calibrateAgain) {
          const runFull = calibrateAgainFull;
          calibrateAgain = false;
          calibrateAgainFull = false;
          queueCalibrate(!runFull && skipListsAndActive);
        }
      });
  }

  async function refreshQuotaStatus(): Promise<void> {
    const gen = ++quotaGeneration;
    const loadGen = workspaceLoad;
    try {
      const quotaStatus = await commands.command("quota_status");
      if (gen !== quotaGeneration || loadGen !== workspaceLoad) return;
      const nextGate = creditGateSignature(quotaStatus);
      const prevGate = lastCreditGate;
      if (prevGate !== null && prevGate !== nextGate) {
        try {
          const models = await commands.command("model_list");
          if (gen !== quotaGeneration || loadGen !== workspaceLoad) return;
          lastCreditGate = nextGate;
          updateShell({ quotaStatus, models });
          return;
        } catch {
          // Never publish a new quota beside the old Model list: keep the last
          // consistent pair and let the next refresh retry the gate change.
          return;
        }
      }
      lastCreditGate = nextGate;
      updateShell({ quotaStatus });
    } catch {
      // Older Spaces or transient failures keep the last known quota snapshot.
    }
  }

  async function loadWorkspace(selectTarget = true): Promise<void> {
    if (workspaceLoading) {
      workspaceAgain = true;
      workspaceAgainSelect = workspaceAgainSelect || selectTarget;
      return new Promise<void>((resolve) => workspaceWaiters.push(resolve));
    }
    workspaceLoading = true;
    currentReadWaiters = workspaceWaiters;
    workspaceWaiters = [];
    const generation = ++workspaceLoad;
    const quotaGen = ++quotaGeneration;
    updateShell({ busy: true, error: null, readFailed: false });
    const knownActiveRunsBeforeRead = snapshotActiveRuns?.() ?? {};
    try {
      const [providers, models, bots, chats, groups, users, spaceSettings, quotaRead] =
        await Promise.all([
          commands.command("provider_list"),
          commands.command("model_list"),
          commands.command("bot_list"),
          commands.command("chat_list"),
          commands.command("group_list"),
          // The Space's Users name the owner of a Bot this User does not own, so
          // the roster reads them with the Bots it lists.
          commands.command("user_list"),
          // Read Space settings with the workspace snapshot so the shell adopts
          // the server's authoritative `solo_local` flag on boot. A refused read
          // must not block booting the workspace.
          commands.command("space_settings").catch(() => null),
          // Read quota status alongside the workspace snapshot so Roster, Chat,
          // and Bot settings share one authoritative credit view and `Check again`
          // sees fresh Deployment credits without adding a second startup RPC.
          commands.command("quota_status").then(
            (value) => ({ ok: true as const, value }),
            () => ({ ok: false as const }),
          ),
        ]);
      if (generation !== workspaceLoad) return;
      if (spaceSettings !== null) onSpaceSettings?.(spaceSettings);
      if (quotaRead.ok && quotaGen === quotaGeneration) {
        lastCreditGate = creditGateSignature(quotaRead.value);
        updateShell({ providers, models, quotaStatus: quotaRead.value });
      } else {
        updateShell({ providers, models });
      }
      void loadFeatureFlags();
      const orderedBots = orderBots(bots);
      const orderedChats = [...chats].sort((left, right) => left.id.localeCompare(right.id));
      const orderedGroups = [...groups].sort((left, right) => left.id.localeCompare(right.id));
      // The workspace snapshot names every Subagent working in each
      // Conversation: take them into the page's own record before a read of
      // one Chat or Group answers with only its own copy.
      seedChats(orderedChats);
      seedGroups(orderedGroups);
      updateChat({
        bots: orderedBots,
        chats: orderedChats,
        groups: orderedGroups,
        users,
      });
      reconcileRunsFromLists?.(orderedChats, orderedGroups, true, knownActiveRunsBeforeRead);
      const firstSuccess = !workspaceRead;
      workspaceRead = true;
      // The workspace lists are ready; opening the first Conversation can take
      // its own read, so the shell is no longer busy while that runs.
      updateShell({ workspace: "ready", busy: false });
      const query = new URLSearchParams(location.search);
      const requested = query.get("chat");
      const requestedLanding = query.get("landing");
      const requestedApproval = query.get("approval");
      const requestedMessage = query.get("message");
      const requestedThread = query.get("thread");
      const requestedCredential = query.get("credential");
      const requestedQuestion = query.get("question");
      const hasRequest = Boolean(
        requested ||
          requestedApproval ||
          requestedMessage ||
          requestedThread ||
          requestedCredential ||
          requestedQuestion,
      );
      // A link that a failed first read never consumed is still the page's
      // screen: the first successful read, even one an event triggered, opens it.
      // That same first success on a wide window with no Conversation open also
      // chooses the default Chat, so a background reread after the entry read
      // failed never strands the main area on its empty "Select a Chat" state.
      const firstReadOpensDefault = firstSuccess && !isMobile() && activeConversation() === null;
      if (!selectTarget && !(firstSuccess && hasRequest) && !firstReadOpensDefault) {
        if (firstSuccess) queueMicrotask(() => void runWorkspaceReady());
        return;
      }
      if (hasRequest) {
        history.replaceState(history.state, "", `${location.pathname}${location.hash}`);
      }
      if (firstSuccess && hasRequest) skipRestore = true;
      const active = activeConversation()
        ? [...chats, ...groups].find((chat) => chat.id === activeId())
        : undefined;
      const primaryChat = orderedBots.find((bot) => bot.primary === true)?.viewer_chat;
      const defaultChat = primaryChat
        ? orderedChats.find((chat) => chat.id === primaryChat)
        : undefined;
      // A refresh reads the Chat that is open again. A wide window then follows
      // a link, opens the Primary Bot's Chat, or falls back to the first Chat.
      // On a phone's very first entry with no default Model yet (including a
      // hosted Space whose Deployment credit is not yet active) and no restored
      // screen in history, open the Primary Bot's Chat directly so onboarding
      // happens in-chat; Back returns cleanly to the Roster and preserves the
      // Android root-screen contract once a Model is ready.
      const hasDefaultModel = models.some((model) => model.is_default);
      const mobileFirstRun =
        isMobile() &&
        firstSuccess &&
        !hasDefaultModel &&
        !requested &&
        !requestedLanding &&
        history.state == null;
      let matchedConversation = requested
        ? [...chats, ...groups].find((chat) => chat.id === requested)
        : undefined;
      // A wide window reloading on a screen this client wrote restores that
      // screen through completeWorkspaceEntry instead of first opening the
      // default Chat over it (which would overwrite the kept history entry).
      const restoreDesktop =
        !isMobile() && !hasRequest && !requestedLanding && hasRestorableScreen(history.state);
      let openedBoard = false;
      if (!active && requested && !matchedConversation && openBoard) {
        try {
          const shown = await commands.command("board_show", { board: requested });
          if (generation !== workspaceLoad) return;
          if (shown && shown.standalone !== false) {
            openBoard(shown.board, requestedThread, requestedMessage);
            openedBoard = true;
            if (selectTarget || (firstSuccess && hasRequest)) workspaceAgainSelect = false;
          }
        } catch {
          // Not a readable standalone Board; fall through to the default Chat.
        }
      }
      if (!active && requested && !matchedConversation && !openedBoard) {
        // A Thread link may name a Group outside the active workspace list
        // (for example an archived Group). Confirm it directly before falling
        // back to the default Chat.
        try {
          const shown = await commands.command("group_show", { group: requested });
          if (generation !== workspaceLoad) return;
          if (shown && typeof shown === "object" && "id" in shown) {
            const fetched = shown;
            if (!orderedGroups.some((group) => group.id === fetched.id)) {
              orderedGroups.push(fetched);
              orderedGroups.sort((left, right) => left.id.localeCompare(right.id));
              seedGroups(orderedGroups);
              updateChat({ groups: [...orderedGroups] });
            }
            matchedConversation = fetched;
          }
        } catch {
          // Not a readable Group; fall through to the default Chat.
        }
      }
      const target = openedBoard
        ? undefined
        : (active ??
          matchedConversation ??
          (!requestedLanding && !restoreDesktop && (!isMobile() || mobileFirstRun)
            ? (defaultChat ?? orderedChats[0])
            : undefined));
      // The Chat a link or mobile first-run entry names is a step of its own
      // the way choosing one is, so the entry it landed on records it before
      // it opens: the restore that follows reads it there rather than closing
      // the Chat.
      if ((requested || mobileFirstRun) && target) {
        remember(
          {
            chat: target.id,
            view: "chats",
            settings: false,
            search: false,
            section: null,
            bot: null,
          },
          false,
          !isMobile(),
        );
      } else if (
        target &&
        !isMobile() &&
        !active &&
        !matchedConversation &&
        !restoreDesktop &&
        !requestedLanding
      ) {
        // A fresh wide window anchors its default Chat as the bottom of the
        // history stack without growing it.
        remember(
          {
            chat: target.id,
            view: "chats",
            settings: false,
            search: false,
            section: null,
            bot: null,
          },
          false,
          true,
        );
      }
      // A notification names the Card it is about: an Approval or a credential
      // request. Both are Cards in the stream, so the Chat's focus path takes
      // either identifier.
      if (target) {
        // A wide window that already opened a target from its lists or a deep
        // link is on its screen; the entry restore must not re-apply an older
        // step after the first paint. Only a reload that skipped its default
        // target falls through to restoreScreen().
        if (!isMobile()) skipRestore = true;
        if (!readStateLoadedThisSession && loadReadState) {
          await loadReadState();
          if (generation !== workspaceLoad) return;
          readStateLoadedThisSession = true;
        }
        if (hasRequest) {
          await selectConversation(
            target,
            requestedQuestion ?? requestedApproval ?? requestedCredential,
            requestedMessage,
            requestedThread,
            { overlayHistoryMode: "push" },
          );
        } else {
          await selectConversation(target, null, null, null);
        }
        // This read consumed the first-open intent; a queued event reread must
        // not reopen the Chat and clear the focus the deep link just set.
        if (selectTarget || (firstSuccess && hasRequest) || firstReadOpensDefault) {
          workspaceAgainSelect = false;
        }
      }
      if (presencePending && !presenceStartedThisSession) {
        presencePending = false;
        presenceStartedThisSession = true;
        startPresence();
      }
      // The store writes above are batched; entry work reads the store, so it
      // must run after the batch, not inside this turn.
      if (firstSuccess) queueMicrotask(() => void runWorkspaceReady());
    } catch (reason) {
      if (generation !== workspaceLoad) return;
      updateShell({
        error: reason,
        readFailed: true,
        workspace: workspaceRead ? "ready" : "failed",
      });
    } finally {
      // A reset session already cleared the flags; an older read must not clear
      // the lock a newer session's read holds.
      if (generation === workspaceLoad) {
        workspaceLoading = false;
        if (presencePending && !presenceStartedThisSession) {
          presencePending = false;
          presenceStartedThisSession = true;
          startPresence();
        }
        const waiters = currentReadWaiters;
        currentReadWaiters = [];
        resolveWaiters(waiters);
        if (workspaceAgain) {
          const select = workspaceAgainSelect;
          workspaceAgain = false;
          workspaceAgainSelect = false;
          void loadWorkspace(select);
        } else {
          updateShell({ busy: false });
          // Callers that joined while this read ran have their answer now.
          resolveWorkspaceWaiters();
        }
      }
    }
  }

  // The entry steps that follow the session's first successful read. A failure
  // here must not turn the read that succeeded into a failed read.
  async function runWorkspaceReady(): Promise<void> {
    const handler = workspaceReadyHandler;
    if (!handler) return;
    try {
      await handler();
    } catch {
      // The lists are read; restoring a route or loading vendors can still fail
      // without making the workspace unread.
    }
  }

  function setWorkspaceReadyHandler(handler: () => Promise<void>): void {
    workspaceReadyHandler = handler;
  }

  function shouldRestoreScreen(): boolean {
    return !skipRestore;
  }

  function resetSession(): void {
    workspaceLoad += 1;
    workspaceRead = false;
    quotaGeneration += 1;
    lastCreditGate = null;
    flagsSession += 1;
    flagsVersion += 1;
    inFlightLabWrites = 0;
    pendingFlagsRefresh = false;
    labWriteVersions.clear();
    workspaceReadyHandler = null;
    skipRestore = false;
    workspaceLoading = false;
    workspaceAgain = false;
    workspaceAgainSelect = false;
    clearFailedConversationTimer();
    recoveryCleanup?.();
    recoveryCleanup = null;
    recoveryOnline = typeof navigator === "undefined" ? true : navigator.onLine !== false;
    hiddenSince = null;
    reconnectedWhileHidden = false;
    resolveWorkspaceWaiters();
    resolveWaiters(currentReadWaiters);
    currentReadWaiters = [];
    calibrating = false;
    calibrateAgain = false;
    calibrateAgainFull = false;
    calibrateEvents = null;
    calibrateGeneration += 1;
    initialSnapshotHandled = false;
    mutesLoadedThisSession = false;
    readStateLoadedThisSession = false;
    presenceStartedThisSession = false;
    presencePending = false;
    following = false;
  }

  return {
    startFollowing,
    handleRecordEvent,
    queueCalibrate,
    loadWorkspace,
    refreshQuotaStatus,
    loadFeatureFlags,
    refreshFeatureFlags,
    setLabFlag,
    setWorkspaceReadyHandler,
    shouldRestoreScreen,
    resetSession,
  };
}
