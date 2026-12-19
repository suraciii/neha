// The Screen panel is a chunk of its own: the frame buffer client that draws the
// picture is needed only once a viewer opens a screen. One cached load serves
// the reader's press and the silent warm-up that makes that press instant.
import { type Bot, type Computer, computerOffersScreen } from "@/shared/api";
import { holdSpeculativePreload } from "@/shared/lib/browser";
import { localComputerCanWatch } from "../model/computer";

type ScreenPanelModule = typeof import("./ScreenPanel");

// The wait a browser without an idle callback gives the Chat's own first read
// before the panel's chunk competes with it.
const PRELOAD_FALLBACK_MS = 1500;

// The bounded wait a reader's explicit open gives the panel's chunk before the
// Screen turns into a retryable failure. Idle warm-ups are never timed: they
// stay silent and cannot mark a screen the reader has not opened as failed.
export const SCREEN_PANEL_LOAD_TIMEOUT_MS = 15_000;

let panelLoad: Promise<ScreenPanelModule> | null = null;
// Releases the speculative-preload hold on the shared `panelLoad`. A reader
// opening the Screen releases it early so a user-triggered load that shares an
// in-flight warm-up can still recover if a rollout retired its chunk hash.
let releaseSpeculative: (() => void) | null = null;

function startScreenPanelLoad(speculative: boolean): Promise<ScreenPanelModule> {
  if (!speculative && releaseSpeculative !== null) {
    releaseSpeculative();
    releaseSpeculative = null;
  }
  if (panelLoad === null) {
    const release = speculative ? holdSpeculativePreload() : null;
    releaseSpeculative = release;
    panelLoad = import("./ScreenPanel")
      .then((module) => {
        if (!module?.default) {
          panelLoad = null;
          throw new Error("The screen panel chunk did not load.");
        }
        return module;
      })
      .catch((error: unknown) => {
        panelLoad = null;
        throw error;
      })
      .finally(() => {
        if (releaseSpeculative === release) releaseSpeculative = null;
        release?.();
      });
  }
  return panelLoad;
}

// The panel's chunk, loaded once. A failed load drops the cached promise so a
// later open can ask the network again; the open path reports the failure it
// receives.
export function loadScreenPanel(): Promise<ScreenPanelModule> {
  return startScreenPanelLoad(false);
}

// Warms the panel's chunk without taking the reader's attention. A failed
// warm-up is not the reader's error and must not trigger a preload reload:
// opening the Screen reports or recovers from the same failure when it matters.
// The loader is a parameter so a test can check the failure is swallowed
// without waiting on a network.
export function preloadScreenPanel(load?: () => Promise<ScreenPanelModule>): void {
  if (!load) {
    void startScreenPanelLoad(true).catch(() => undefined);
    return;
  }
  const release = holdSpeculativePreload();
  let pending: Promise<ScreenPanelModule>;
  try {
    pending = load();
  } catch {
    release();
    return;
  }
  void pending.catch(() => undefined).finally(release);
}

// Schedules a warm-up once the browser is idle, so it never delays the Chat's
// own first paint. A browser without an idle callback waits the fallback time;
// one without timers warms up at once.
export function preloadScreenPanelWhenIdle(warm: () => void = preloadScreenPanel): () => void {
  if (typeof window !== "undefined" && typeof window.requestIdleCallback === "function") {
    // The browser calls back with an IdleDeadline. The warm-up takes no
    // argument, and passing the deadline on would bind it to
    // preloadScreenPanel's loader instead of the default chunk loader.
    const handle = window.requestIdleCallback(() => warm());
    return () => window.cancelIdleCallback?.(handle);
  }
  if (typeof setTimeout !== "function") {
    warm();
    return () => undefined;
  }
  const timer = setTimeout(() => warm(), PRELOAD_FALLBACK_MS);
  return () => clearTimeout(timer);
}

// Whether this client may open a screen for this Chat: a Hosted Computer's
// screen, or a remote Local Computer this browser may watch. The Local Computer
// paired to this device is excluded: its screen stays on this device, and its
// Chat neither connects a viewer nor loads the frame buffer client.
export function screenAvailable(
  computer: Computer | null | undefined,
  bot: Bot | null | undefined,
  accountId: string,
  localComputerId: string | null | undefined,
): boolean {
  return (
    computerOffersScreen(computer) ||
    localComputerCanWatch(computer, bot, accountId, localComputerId)
  );
}
