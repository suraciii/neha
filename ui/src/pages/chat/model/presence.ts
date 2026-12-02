// The desktop Active lease. It reports only whether this client is actively
// reading and the id of that Conversation; no Message or work content leaves.
import type { Commands } from "@/shared/api";

export const PRESENCE_RENEW_MS = 60_000;
export const PRESENCE_IDLE_MS = 5 * 60_000;
export const PRESENCE_GRACE_MS = 5_000;

function desktopClient(): boolean {
  const touchPoints = navigator.maxTouchPoints ?? 0;
  if (touchPoints === 0) return true;
  return typeof window.matchMedia === "function" && window.matchMedia("(pointer: fine)").matches;
}

export function createPresenceReporter(deps: {
  commands: Commands;
  activeId: () => string | null;
}) {
  let started = false;
  let connected = true;
  let visible = document.visibilityState !== "hidden";
  let focused = document.hasFocus();
  let lastInteraction = 0;
  let lastRenewal = 0;
  let lastSent: { active: boolean; conversation: string | null } | null = null;
  let sending = false;
  let queued = false;
  let renewTimer: number | null = null;
  let stopTimer: number | null = null;

  const eligible = (): boolean =>
    desktopClient() &&
    visible &&
    focused &&
    performance.now() - lastInteraction <= PRESENCE_IDLE_MS;

  async function report(conversation?: string | null): Promise<void> {
    if (!started || !connected || !desktopClient()) return;
    const active = eligible();
    const current = conversation === undefined ? deps.activeId() : conversation;
    const named = active ? current : null;
    const now = performance.now();
    const changed =
      lastSent === null || lastSent.active !== active || lastSent.conversation !== named;
    const due = active && now - lastRenewal >= PRESENCE_RENEW_MS;
    if (!changed && !due) return;
    if (sending) {
      queued = true;
      return;
    }
    sending = true;
    lastSent = { active, conversation: named };
    lastRenewal = now;
    try {
      await deps.commands.command("presence_report", {
        active,
        conversation: named,
      });
    } catch {
      // Presence is best effort. A disconnected client cannot release a lease;
      // the Space releases it when the socket closes, and the next hello renews.
      if (lastSent?.active === active && lastSent.conversation === named) lastSent = null;
    } finally {
      sending = false;
      if (queued) {
        queued = false;
        void report();
      }
    }
  }

  function clearStop(): void {
    if (stopTimer === null) return;
    window.clearTimeout(stopTimer);
    stopTimer = null;
  }

  function stopSoon(): void {
    if (stopTimer !== null) return;
    stopTimer = window.setTimeout(() => {
      stopTimer = null;
      void report();
    }, PRESENCE_GRACE_MS);
  }

  function interact(): void {
    lastInteraction = performance.now();
    clearStop();
    void report();
  }

  function onFocus(): void {
    focused = true;
    clearStop();
    void report();
  }

  function onBlur(): void {
    focused = false;
    stopSoon();
  }

  function onVisibility(): void {
    visible = document.visibilityState !== "hidden";
    if (visible) {
      clearStop();
      void report();
    } else {
      stopSoon();
    }
  }

  function start(): void {
    if (started) return;
    if (!desktopClient()) return;
    started = true;
    visible = document.visibilityState !== "hidden";
    focused = document.hasFocus();
    lastInteraction = performance.now();
    lastRenewal = 0;
    lastSent = null;
    window.addEventListener("pointerdown", interact, { passive: true });
    window.addEventListener("keydown", interact, { passive: true });
    window.addEventListener("wheel", interact, { passive: true });
    window.addEventListener("touchstart", interact, { passive: true });
    window.addEventListener("focus", onFocus);
    window.addEventListener("blur", onBlur);
    document.addEventListener("visibilitychange", onVisibility);
    renewTimer = window.setInterval(() => void report(), PRESENCE_RENEW_MS);
    void report();
  }

  function stop(): void {
    if (!started) return;
    started = false;
    lastSent = null;
    lastRenewal = 0;
    queued = false;
    clearStop();
    if (renewTimer !== null) window.clearInterval(renewTimer);
    renewTimer = null;
    window.removeEventListener("pointerdown", interact);
    window.removeEventListener("keydown", interact);
    window.removeEventListener("wheel", interact);
    window.removeEventListener("touchstart", interact);
    window.removeEventListener("focus", onFocus);
    window.removeEventListener("blur", onBlur);
    document.removeEventListener("visibilitychange", onVisibility);
  }

  function connectionChanged(next: boolean): void {
    connected = next;
    if (!next) {
      lastSent = null;
      lastRenewal = 0;
      queued = false;
      return;
    }
    void report();
  }

  return { start, stop, report, connectionChanged };
}
