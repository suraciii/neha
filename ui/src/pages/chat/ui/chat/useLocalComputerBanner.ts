import { createEffect, createMemo, createSignal } from "solid-js";
import type { Computer } from "@/shared/api";
import { localSpacePage, spacePageBridge } from "@/shared/desktop";
import { t } from "@/shared/i18n";
import { resetAndReloadApp } from "@/shared/lib/browser";
import {
  failureLooksLikeOfflineComputer,
  offlineFailureBelongsToComputer,
} from "@/shared/lib/errors";
import { runFailure } from "../../model/runs";
import type { ChatViewProps } from "./props";

// The desktop shell's view of this machine's own Local Computer while it
// starts or pairs. Normalized to the phase word the shell uses for a finished
// connection, so an older shell's "online" reads the same as "connected".
type LocalComputerLink = { phase: string; message: string | null };
const LOCAL_CONNECTING_PHASES = new Set(["starting", "connecting", "pairing"]);
const LOCAL_CONNECTED_PHASES = new Set(["connected", "online"]);

function linkMessage(value: unknown): string | null {
  return typeof value === "string" && value.trim() !== "" ? value.trim() : null;
}

function linkPhase(value: unknown): string | null {
  return typeof value === "string" && value !== "" ? value : null;
}

// This machine's Local Computer link, the offline/retry banner state, and the
// error Banner's reload affordance. The view supplies the composer's error
// ownership so a failure the composer owns stays beside the draft instead of
// repeating in the top Banner.
export function useLocalComputerBanner(ports: ChatViewProps, composerOwnsError: () => boolean) {
  // This machine's Local Computer is the Local Space's execution environment.
  // When it is offline, name the fact and offer the one repair the shell has;
  // the machine card remains the primary surface when the panel is visible.
  const [reconnectingLocal, setReconnectingLocal] = createSignal(false);
  const [localLink, setLocalLink] = createSignal<LocalComputerLink | null>(null);
  // Bumped by every shell event and read answer, so an older status read never
  // overwrites a newer pairing state.
  let localLinkReply = 0;
  const localLinkBridge = () => (localSpacePage() ? spacePageBridge() : null);
  const applyLocalLink = (phaseValue: unknown, messageValue: unknown) => {
    const phase = linkPhase(phaseValue);
    if (phase === null) return;
    const normalized = LOCAL_CONNECTED_PHASES.has(phase) ? "connected" : phase;
    setLocalLink({
      phase: normalized,
      message: normalized === "connected" ? null : linkMessage(messageValue),
    });
    if (normalized === "connected") {
      const refresh = ports.workspace.onRefreshComputers;
      if (refresh) void Promise.resolve(refresh()).catch(() => {});
    }
  };
  const readLocalComputerStatus = (bridge = localLinkBridge()): void => {
    const read = bridge?.localComputerStatus;
    if (!read) return;
    const version = ++localLinkReply;
    void read()
      .then((status) => {
        if (version !== localLinkReply || !status || typeof status !== "object") return;
        localLinkReply += 1;
        if (status.online === true) applyLocalLink("connected", null);
        else if (LOCAL_CONNECTED_PHASES.has(status.phase)) {
          // The pairing record may hold a stale online phase while the daemon
          // is gone; connectivity is the online flag, not the word.
          applyLocalLink("offline", status.message);
        } else applyLocalLink(status.phase ?? "offline", status.message);
      })
      .catch(() => {});
  };
  createEffect(
    () => localLinkBridge(),
    (bridge) => {
      if (!bridge) {
        localLinkReply += 1;
        setLocalLink(null);
        return;
      }
      const read = bridge.localComputerStatus;
      const subscribe = bridge.onLocalComputerState;
      if (!read && !subscribe) {
        localLinkReply += 1;
        setLocalLink(null);
        return;
      }
      if (read) readLocalComputerStatus(bridge);
      if (subscribe) {
        const stop = subscribe((state) => {
          if (!state || typeof state !== "object") return;
          localLinkReply += 1;
          applyLocalLink(state.phase, state.message);
        });
        return () => {
          localLinkReply += 1;
          stop?.();
        };
      }
      return () => {
        localLinkReply += 1;
      };
    },
  );
  // Once the server's refreshed Computer record says Online, forget the shell
  // transition: a later drop must earn the reconnect surface again.
  createEffect(
    () => [localLink()?.phase, ports.session.computer()?.online === true] as const,
    ([phase, online]) => {
      if (online && phase === "connected") setLocalLink(null);
    },
  );
  const isThisMachineComputer = (computer: Computer | null | undefined) => {
    if (computer === null || computer === undefined || computer.kind !== "local") return false;
    if (!localSpacePage()) return false;
    const id = ports.session.localComputerId();
    return (id !== null && id !== undefined && computer.id === id) || computer.space === true;
  };
  const localComputerOffline = createMemo(() => {
    const computer = ports.session.computer();
    return computer !== null && !computer.online && isThisMachineComputer(computer);
  });
  const localLinkConnected = () =>
    localLink()?.phase === "connected" && localLink()?.message === null;
  // A refusal that named this machine's Local Computer is stale once the
  // shell reports it connected or the refreshed Computer list says it is
  // online. Remember the dismissed sentence so a later drop does not revive
  // the same old failure until a new error replaces it.
  let dismissedOfflineError: string | null = null;
  const offlineErrorIsStale = () => {
    const error = ports.workspace.error();
    if (!error || !failureLooksLikeOfflineComputer(error)) return false;
    const computer = ports.session.computer();
    if (!computer || !isThisMachineComputer(computer)) return false;
    if (computer.name && !error.includes(computer.name)) return false;
    return computer.online === true || localLinkConnected();
  };
  const shownError = () => {
    const error = ports.workspace.error();
    if (error === null || error === undefined) {
      dismissedOfflineError = null;
      return null;
    }
    if (offlineErrorIsStale()) {
      dismissedOfflineError = error;
      return null;
    }
    if (dismissedOfflineError === error) return null;
    dismissedOfflineError = null;
    return error;
  };
  // Only the composer-owned error is kept out of the Banner. A failed workspace
  // read still shows its own retry Banner.
  const bannerError = () => (composerOwnsError() ? null : shownError());
  // When the Space reports a sync/subscription error or the conversation is
  // not ready, offer a lossless cache-clearing reload directly on the banner.
  const [reloadingApp, setReloadingApp] = createSignal(false);
  const [reloadAppFailed, setReloadAppFailed] = createSignal(false);
  const conversationNotReady = () => {
    const loadState = ports.session.conversationLoadState;
    return loadState ? loadState() !== "ready" : !ports.session.conversationLoaded();
  };
  const canReloadFromBanner = () =>
    !ports.workspace.readFailed() &&
    bannerError() !== null &&
    (conversationNotReady() || ports.workspace.syncError() === true);
  createEffect(
    () => [ports.session.conversationId(), ports.workspace.error(), canReloadFromBanner()] as const,
    () => {
      setReloadAppFailed(false);
    },
  );
  async function reloadFromBanner(): Promise<void> {
    if (reloadingApp()) return;
    setReloadingApp(true);
    setReloadAppFailed(false);
    const started = await (ports.workspace.onReloadApp ?? resetAndReloadApp)();
    if (!started) {
      setReloadingApp(false);
      setReloadAppFailed(true);
    }
  }
  const canReconnectLocal = () =>
    localSpacePage() && typeof spacePageBridge()?.retryLocalComputer === "function";
  // Only a Chat failure that names this computer gets the reconnect surface;
  // a Provider error while this computer happens to be offline keeps its own
  // explanation, and an idle Chat stays quiet.
  const thisComputerId = () =>
    localComputerOffline() ? (ports.session.computer()?.id ?? null) : null;
  const chatBlockedByThisComputer = createMemo(() => {
    if (!localComputerOffline()) return false;
    if (failureLooksLikeOfflineComputer(ports.workspace.error())) return true;
    const activity = ports.session.activity();
    return (
      activity !== null &&
      failureLooksLikeOfflineComputer(runFailure(activity)) &&
      offlineFailureBelongsToComputer(activity, ports.session.computer()?.id, thisComputerId())
    );
  });
  const showReconnectBanner = () => chatBlockedByThisComputer() && canReconnectLocal();
  const localLinkConnecting = () => {
    const link = localLink();
    return link !== null && link.message === null && LOCAL_CONNECTING_PHASES.has(link.phase);
  };
  const offlineBannerText = () => {
    const link = localLink();
    return link?.message != null
      ? `${t("chat.computerOffline")} ${link.message}`
      : t("chat.computerOffline");
  };
  async function reconnectLocalComputer() {
    const bridge = localLinkBridge();
    const retry = bridge?.retryLocalComputer;
    if (!retry || reconnectingLocal()) return;
    setReconnectingLocal(true);
    setLocalLink({ phase: "connecting", message: null });
    const version = ++localLinkReply;
    try {
      const answer = await retry();
      if (version !== localLinkReply) return;
      if (answer?.cancelled) {
        setLocalLink(null);
      } else if (answer && answer.ok !== true) {
        setLocalLink({ phase: "failed", message: linkMessage(answer.message) });
      } else if (answer?.ok === true) {
        if (typeof bridge?.onLocalComputerState === "function") {
          // Keep the calm connecting state until the shell's terminal event.
        } else if (typeof bridge?.localComputerStatus === "function") {
          // An older shell reports no follow-up event; read its status once.
          readLocalComputerStatus(bridge);
        } else {
          // The oldest shell has neither status read nor event; refresh the
          // Computer list so the Space's own record answers.
          setLocalLink(null);
          const refresh = ports.workspace.onRefreshComputers;
          if (refresh) void Promise.resolve(refresh()).catch(() => {});
        }
      }
    } catch (reason) {
      if (version !== localLinkReply) return;
      setLocalLink({
        phase: "failed",
        message: linkMessage(reason instanceof Error ? reason.message : null),
      });
    } finally {
      setReconnectingLocal(false);
    }
  }

  return {
    bannerError,
    canReloadFromBanner,
    localLinkConnected,
    localLinkConnecting,
    offlineBannerText,
    reconnectLocalComputer,
    reconnectingLocal,
    reloadAppFailed,
    reloadFromBanner,
    reloadingApp,
    showReconnectBanner,
  };
}
