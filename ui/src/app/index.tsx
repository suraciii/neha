/* @refresh reload */
import "@/shared/styles/base.css";
import "./styles.css";
import { render } from "@solidjs/web";

import { hydrateDesktopPreferences } from "@/shared/desktop";
import { prefetchSpaceBoot } from "@/shared/http";
import { useCatalogs } from "@/shared/i18n";
import {
  installPreloadReload,
  installPromptCapture,
  redeemBrowserHandoff,
  registerServiceWorker,
  reloadAfterBrowserHandoff,
  restoreShellRoute,
} from "@/shared/lib/browser";
import { installInputModality } from "@/shared/lib/interaction";
import { isConsoleAddress } from "@/shared/lib/navigation";
import FaultBoundary from "@/shared/ui/FaultBoundary";
import App from "./App";

installPreloadReload();
restoreShellRoute();
installInputModality();

const root = document.getElementById("root");
if (!root) throw new Error("The root element is missing.");
const mount = root;

registerServiceWorker();
// Hold the browser's install offer for the Get the app dialog, so the reader
// chooses when it appears instead of the browser showing its own banner.
installPromptCapture();

// On touch, :active can be delayed until release and :hover can stick. Keep
// the native click and scroll gestures, but paint a row only while held. Use
// the actual pointer on hybrid devices; portalled menus live outside #root.
let held: Element | null = null;
function release() {
  held?.removeAttribute("data-touch-press");
  held = null;
}
document.addEventListener(
  "pointerover",
  (event) => {
    document.documentElement.toggleAttribute("data-touch", event.pointerType === "touch");
  },
  true,
);
document.addEventListener(
  "pointerdown",
  (event) => {
    if (!event.isPrimary || event.pointerType !== "touch" || !(event.target instanceof Element))
      return;
    release();
    held = event.target.closest("button, a");
    held?.setAttribute("data-touch-press", "");
  },
  true,
);
document.addEventListener("pointerup", release, true);
document.addEventListener("pointercancel", release, true);
window.addEventListener("blur", release);

// The entry stylesheets are deliberately non-blocking so index.html can paint
// its loading surface on a slow connection. Activate them before the app takes
// over, otherwise the first app paint would be an unstyled flash.
function activateStyles(): Promise<void> {
  // boot.css belongs to the static loader; it may arrive late without holding
  // the app back. Only the app's own entry stylesheets gate the first app
  // paint.
  const links = Array.from(
    document.querySelectorAll<HTMLLinkElement>('link[data-neha-style][href^="/assets/"]'),
  );
  return Promise.all(
    links.map(
      (link) =>
        new Promise<void>((resolve) => {
          const activate = () => {
            link.media = "all";
            resolve();
          };
          if (link.sheet) {
            activate();
            return;
          }
          link.addEventListener("load", activate, { once: true });
          link.addEventListener("error", activate, { once: true });
        }),
    ),
  ).then(() => undefined);
}

function start(): void {
  render(
    () => (
      <FaultBoundary>
        <App />
      </FaultBoundary>
    ),
    mount,
  );
  // The static boot surface was painted by index.html before this module could
  // arrive. The app now owns the opening state (its Boot fallback), so retire
  // the static one and let the app answer for itself from here.
  document.getElementById("boot")?.remove();
  (window as Window & { __nehaBootDone?: () => void }).__nehaBootDone?.();
}

// Start activating the deferred entry stylesheets right away so they load in
// parallel with desktop preference hydration, i18n catalogs, and API boot
// prefetching instead of waiting in sequence after catalogs settle.
const stylesReady: Promise<void> = document.querySelector('link[data-neha-style][href^="/assets/"]')
  ? activateStyles()
  : Promise.resolve();

function startWhenReady(): void {
  void stylesReady.then(start, start);
}

// Kick off the Space boot reads while catalogs and styles finish loading.
// Special routes (`/connect`, `/device`, auth forms, `/console*`) keep their
// own entry paths without speculating on `/api/me`.
function startBootPrefetch(): void {
  const path = location.pathname.replace(/\/+$/, "") || "/";
  if (path === "/connect") return;
  const skipMe =
    path === "/device" ||
    path === "/setup" ||
    path === "/login" ||
    path === "/reset" ||
    path === "/register" ||
    path === "/space-invite" ||
    isConsoleAddress(path);
  prefetchSpaceBoot(!skipMe);
}

// The desktop shell's saved language and time zone are read before the first
// catalog loads, so a Local Space on a fresh random port opens in the language
// the reader chose rather than the device default. A browser resolves at once.
// The Console copy loads only when the root fallback or the Console entry asks
// for it.
void hydrateDesktopPreferences()
  // A Desktop "Open in browser" handoff sets the Host Session cookie before
  // the app reads its signed-in state, so the first boot lands signed in.
  .then(() => redeemBrowserHandoff())
  .then(async (redeemed) => {
    // The cookie cannot change the signed-out HTML this page already parsed;
    // reload so the Space renders its name into the Home Screen title.
    if (await reloadAfterBrowserHandoff(redeemed)) return false;
    startBootPrefetch();
    await Promise.all([useCatalogs("core", "app"), stylesReady]);
    return true;
  })
  .then(
    (shouldStart) => {
      if (shouldStart) start();
    },
    () => startWhenReady(),
  );
