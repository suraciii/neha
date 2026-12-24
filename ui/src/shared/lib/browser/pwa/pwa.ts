// Registers the installed shell where a browser can own one.
//
// An installed Neha is served over HTTPS. A local Space uses
// `neha-<hash>.localhost` and the desktop shell owns its own native error
// surfaces and OS notifications, so neither registers a Service Worker.
// `localhost` and `127.0.0.1` stay testable without a certificate.

import { clearPwaShellCache } from "./shellCache";

function isDesktopShell(target: Window): boolean {
  return "nehaDesktop" in target && target.nehaDesktop != null;
}

export function shouldRegisterServiceWorker(
  location: { protocol: string; hostname: string },
  desktopShell = false,
): boolean {
  if (desktopShell) return false;
  if (location.protocol === "https:") return true;
  return location.hostname === "localhost" || location.hostname === "127.0.0.1";
}

function retireDesktopServiceWorkers(navigator: Navigator): void {
  void clearPwaShellCache();
  const container = navigator.serviceWorker;
  if (typeof container?.getRegistrations !== "function") return;
  void container
    .getRegistrations()
    .then((registrations) =>
      Promise.allSettled(registrations.map((registration) => registration.unregister())),
    )
    .catch(() => undefined);
}

export function registerServiceWorker(
  target: Window = window,
  navigator: Navigator = window.navigator,
): void {
  if (!("serviceWorker" in navigator)) return;
  if (isDesktopShell(target)) {
    retireDesktopServiceWorkers(navigator);
    return;
  }
  if (!shouldRegisterServiceWorker(target.location)) {
    return;
  }
  const register = () => {
    void navigator.serviceWorker.register("/sw.js").catch(() => undefined);
  };
  // This call sits at the end of the app module. A dependency with a top-level
  // await (noVNC's WebCodecs probe) can suspend the module until after `load`,
  // so waiting for `load` alone would never register the installed shell.
  if (target.document.readyState === "complete") {
    register();
    return;
  }
  target.addEventListener("load", register, { once: true });
}
