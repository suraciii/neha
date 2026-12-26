// The Active lease. A client reports whether the User is actively using Neha
// and which Conversation they look at; no Message or work content leaves.
//
// A desktop that loses focus or hides stays at the client for a two-minute
// grace: it downgrades to an unfocused Active lease (`conversation: null`) and
// stops renewing, so the server's own lease TTL releases it without a timer
// having to survive a frozen tab. A phone is hidden at once when the OS puts
// it away, so hiding or leaving releases its lease immediately.
import { untrack } from "solid-js";
import type { Commands } from "@/shared/api";

export const PRESENCE_RENEW_MS = 60_000;
export const PRESENCE_IDLE_MS = 5 * 60_000;
export const DESKTOP_BLUR_DEBOUNCE_MS = 2_000;
export const DESKTOP_BLUR_GRACE_MS = 120_000;

/// The client's interaction class picks the state machine: a fine pointer
/// without touch follows focus, while a touch client follows visibility alone
/// because its OS focus signal is not dependable.
function desktopClient(): boolean {
  const touchPoints = navigator.maxTouchPoints ?? 0;
  if (touchPoints === 0) return true;
  return typeof window.matchMedia === "function" && window.matchMedia("(pointer: fine)").matches;
}

type Lease = { active: boolean; conversation: string | null; thread: string | null };

export function createPresenceReporter(deps: {
  commands: Commands;
  activeId: () => string | null;
  activeThread?: () => string | null;
}) {
  let started = false;
  let connected = true;
  let visible = document.visibilityState !== "hidden";
  let focused = document.hasFocus();
  let lastInteraction = 0;
  let lastRenewal = 0;
  let lastSent: Lease | null = null;
  let sending = false;
  let queued = false;
  let renewTimer: number | null = null;
  let blurTimer: number | null = null;
  let graceTimer: number | null = null;

  // A Conversation the caller named is used as given; only an omitted one
  // reads the reactive active Conversation, which an effect must not do.
  const supportsThreadPresence = (): boolean => deps.commands.supportsReadState?.() === true;
  const activeLease = (conversation?: string | null, thread?: string | null): Lease => {
    const resolvedConv = conversation === undefined ? untrack(deps.activeId) : conversation;
    const resolvedThread =
      resolvedConv === null || !supportsThreadPresence()
        ? null
        : thread === undefined
          ? deps.activeThread
            ? untrack(deps.activeThread)
            : null
          : thread;
    return {
      active: true,
      conversation: resolvedConv,
      thread: resolvedThread,
    };
  };
  const idle = (): boolean => performance.now() - lastInteraction <= PRESENCE_IDLE_MS;
  const desktopViewing = (): boolean => desktopClient() && visible && focused && idle();

  async function send(target: Lease, renew = true): Promise<void> {
    if (!started || !connected) return;
    const now = performance.now();
    const changed =
      lastSent === null ||
      lastSent.active !== target.active ||
      lastSent.conversation !== target.conversation ||
      lastSent.thread !== target.thread;
    const due = renew && target.active && now - lastRenewal >= PRESENCE_RENEW_MS;
    if (!changed && !due) return;
    if (sending) {
      queued = true;
      return;
    }
    sending = true;
    lastSent = target;
    lastRenewal = now;
    try {
      await deps.commands.command("presence_report", {
        active: target.active,
        conversation: target.conversation,
        ...(target.thread !== null && supportsThreadPresence() ? { thread: target.thread } : {}),
      });
    } catch {
      // Presence is best effort. A disconnected client cannot release a lease;
      // the Space releases it when the socket closes, and the next hello renews.
      if (
        lastSent?.active === target.active &&
        lastSent.conversation === target.conversation &&
        lastSent.thread === target.thread
      ) {
        lastSent = null;
      }
    } finally {
      sending = false;
      if (queued) {
        queued = false;
        void report();
      }
    }
  }

  async function clearAll(): Promise<void> {
    if (desktopClient()) {
      clearDesktopTimers();
    }
    if (!started) return;
    await send({ active: false, conversation: null, thread: null });
  }

  function clearDesktopTimers(): void {
    if (blurTimer !== null) {
      window.clearTimeout(blurTimer);
      blurTimer = null;
    }
    if (graceTimer !== null) {
      window.clearTimeout(graceTimer);
      graceTimer = null;
    }
  }

  /// Reports the lease the current state calls for.
  async function report(conversation?: string | null, thread?: string | null): Promise<void> {
    if (!started || !connected) return;
    if (!desktopClient()) {
      // A touch client follows visibility: while it is on screen the User is
      // looking at Neha; hiding it locks the WebView at once, so no grace.
      if (visible && idle()) {
        await send(activeLease(conversation, thread));
      } else {
        await send({ active: false, conversation: null, thread: null });
      }
      return;
    }
    if (desktopViewing()) {
      clearDesktopTimers();
      await send(activeLease(conversation, thread));
      return;
    }
    if (graceTimer !== null) {
      // The debounced downgrade already holds an unfocused lease; only a lost
      // connection re-establishes it, and it is never renewed every minute.
      if (lastSent === null) await send({ active: true, conversation: null, thread: null }, false);
      return;
    }
    if (blurTimer !== null) return;
    await send({ active: false, conversation: null, thread: null });
  }

  function scheduleBlurGrace(): void {
    if (!desktopClient()) return;
    if (blurTimer !== null || graceTimer !== null) return;
    if (!idle()) {
      void clearAll();
      return;
    }
    blurTimer = window.setTimeout(() => {
      blurTimer = null;
      if (desktopViewing()) return;
      if (!idle()) {
        void clearAll();
        return;
      }
      // Stay reported as at the client with no Conversation, then let the
      // server's own lease TTL (and this timer, when it survives) release it.
      void send({ active: true, conversation: null, thread: null });
      graceTimer = window.setTimeout(() => {
        graceTimer = null;
        void clearAll();
      }, DESKTOP_BLUR_GRACE_MS);
    }, DESKTOP_BLUR_DEBOUNCE_MS);
  }

  function interact(): void {
    lastInteraction = performance.now();
    if (!started) return;
    if (desktopClient()) {
      if (visible && focused) {
        clearDesktopTimers();
        void report();
      }
      return;
    }
    if (visible) void report();
  }

  function onFocus(): void {
    focused = true;
    if (!started || !desktopClient() || !visible) return;
    clearDesktopTimers();
    void report();
  }

  function onBlur(): void {
    focused = false;
    if (!started || !desktopClient()) return;
    scheduleBlurGrace();
  }

  function onVisibility(): void {
    visible = document.visibilityState !== "hidden";
    if (!started) return;
    if (!visible) {
      // A hidden phone may be suspended at once; release before that can
      // happen, with no timer in between.
      if (desktopClient()) {
        scheduleBlurGrace();
      } else {
        void clearAll();
      }
      return;
    }
    if (desktopClient()) {
      if (focused) {
        clearDesktopTimers();
        void report();
      } else if (blurTimer === null && graceTimer === null) {
        scheduleBlurGrace();
      }
      return;
    }
    void report();
  }

  function onPageHide(): void {
    if (!started) return;
    void clearAll();
  }

  function onRenew(): void {
    if (!started || !connected) return;
    if (desktopClient()) {
      // A debouncing or downgraded desktop is not renewing: it is finishing
      // the two-minute grace on the server's clock.
      if (blurTimer !== null || graceTimer !== null) return;
      if (!desktopViewing()) {
        void clearAll();
        return;
      }
      void report();
      return;
    }
    if (!visible) return;
    void report();
  }

  function start(): void {
    if (started) return;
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
    window.addEventListener("pagehide", onPageHide);
    document.addEventListener("visibilitychange", onVisibility);
    renewTimer = window.setInterval(onRenew, PRESENCE_RENEW_MS);
    void report();
  }

  function stop(): void {
    if (!started) return;
    started = false;
    lastSent = null;
    lastRenewal = 0;
    queued = false;
    clearDesktopTimers();
    if (renewTimer !== null) window.clearInterval(renewTimer);
    renewTimer = null;
    window.removeEventListener("pointerdown", interact);
    window.removeEventListener("keydown", interact);
    window.removeEventListener("wheel", interact);
    window.removeEventListener("touchstart", interact);
    window.removeEventListener("focus", onFocus);
    window.removeEventListener("blur", onBlur);
    window.removeEventListener("pagehide", onPageHide);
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
