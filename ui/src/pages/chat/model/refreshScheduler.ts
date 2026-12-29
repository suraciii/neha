// The debounces one Chat page uses for authoritative reads. A burst of record
// events asks for one read of the Chat on screen; a Group Question or an
// authority change asks for one attention calibration. Both wait long enough
// for a burst to settle; a read that starts while another is still on its way
// is coalesced by the caller, not by this scheduler.
import type { Conversation } from "@/shared/api";
import type { RuntimeEpochs } from "./runtimeEpochs";

// The parts of the open Chat's record one read covers. A caller that names no
// scope asks for every part; callers sharing one debounce window union their
// parts, and a full request subsumes every part beside it.
export type RefreshScope = Partial<
  Record<"messages" | "files" | "approvals" | "vault" | "run", true>
>;

export interface RefreshSchedulerDeps {
  epochs: RuntimeEpochs;
  activeConversation: () => Conversation | null;
  refreshActive: (chat: Conversation, generation: number, scope?: RefreshScope) => Promise<void>;
  queueCalibrate: () => void;
}

export interface RefreshScheduler {
  queueAttentionRefresh(): void;
  clearAttentionRefresh(): void;
  queueRefresh(scope?: RefreshScope): void;
  attentionUnsupported(): boolean;
  markAttentionUnsupported(): void;
  reset(): void;
  dispose(): void;
}

export function createRefreshScheduler(deps: RefreshSchedulerDeps): RefreshScheduler {
  let attentionRefreshTimer: number | null = null;
  // A Space that rejected attention_list once predates the command. The
  // session keeps using the reads it has instead of closing its command
  // connection again on every snapshot.
  let unsupported = false;
  let refreshTimer: number | null = null;
  // The union of the scopes queued for the pending read. `undefined` asks for
  // every part, like a caller that names no scope.
  let pendingScope: RefreshScope | undefined;

  function queueAttentionRefresh(): void {
    if (attentionRefreshTimer !== null) return;
    attentionRefreshTimer = window.setTimeout(() => {
      attentionRefreshTimer = null;
      // The read goes through the record feed so an event that lands while the
      // reads run is replayed over their answer, and so one session's queued
      // calibration cannot write into the next.
      deps.queueCalibrate();
    }, 120);
  }

  function clearAttentionRefresh(): void {
    if (attentionRefreshTimer === null) return;
    window.clearTimeout(attentionRefreshTimer);
    attentionRefreshTimer = null;
  }

  // Coalesces the record reads a burst of events asks for. Calls in one
  // debounce window merge their scopes into one read.
  function queueRefresh(scope?: RefreshScope): void {
    if (refreshTimer !== null) {
      pendingScope =
        pendingScope === undefined || scope === undefined
          ? undefined
          : { ...pendingScope, ...scope };
      return;
    }
    pendingScope = scope;
    refreshTimer = window.setTimeout(() => {
      const readScope = pendingScope;
      pendingScope = undefined;
      refreshTimer = null;
      const chat = deps.activeConversation();
      if (chat) void deps.refreshActive(chat, deps.epochs.run(), readScope);
    }, 50);
  }

  function clearRefresh(): void {
    // A read already in flight settles and decides on its own; only the
    // pending debounce window is discarded.
    if (refreshTimer !== null) {
      window.clearTimeout(refreshTimer);
      refreshTimer = null;
    }
    pendingScope = undefined;
  }

  return {
    queueAttentionRefresh,
    clearAttentionRefresh,
    queueRefresh,
    attentionUnsupported: () => unsupported,
    markAttentionUnsupported: () => {
      unsupported = true;
    },
    reset: () => {
      clearAttentionRefresh();
      clearRefresh();
      unsupported = false;
    },
    dispose: () => {
      clearAttentionRefresh();
      clearRefresh();
    },
  };
}
