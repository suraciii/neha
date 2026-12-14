// The debounces one Chat page uses for authoritative reads. A burst of record
// events asks for one read of the Chat on screen; a Group Question or an
// authority change asks for one attention calibration. Both wait long enough
// for a burst to settle; a read that starts while another is still on its way
// is coalesced by the caller, not by this scheduler.
import type { Conversation } from "@/shared/api";
import type { RuntimeEpochs } from "./runtimeEpochs";

export interface RefreshSchedulerDeps {
  epochs: RuntimeEpochs;
  activeConversation: () => Conversation | null;
  refreshActive: (chat: Conversation, generation: number) => Promise<void>;
  queueCalibrate: () => void;
}

export interface RefreshScheduler {
  queueAttentionRefresh(): void;
  clearAttentionRefresh(): void;
  queueRefresh(): void;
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
  let refreshAgain = false;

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

  // Coalesces the record reads a burst of events asks for.
  function queueRefresh(): void {
    if (refreshTimer !== null) {
      refreshAgain = true;
      return;
    }
    refreshTimer = window.setTimeout(() => {
      refreshTimer = null;
      const chat = deps.activeConversation();
      const refresh = chat ? deps.refreshActive(chat, deps.epochs.run()) : Promise.resolve();
      void refresh.finally(() => {
        if (refreshAgain) {
          refreshAgain = false;
          queueRefresh();
        }
      });
    }, 50);
  }

  function clearRefresh(): void {
    if (refreshTimer !== null) {
      window.clearTimeout(refreshTimer);
      refreshTimer = null;
    }
    refreshAgain = false;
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
      unsupported = false;
    },
    dispose: () => {
      clearAttentionRefresh();
      // The original dispose left refreshAgain alone: a read already in
      // flight settles and decides on its own. Keep that exact behavior.
      if (refreshTimer !== null) {
        window.clearTimeout(refreshTimer);
        refreshTimer = null;
      }
    },
  };
}
