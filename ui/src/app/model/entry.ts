// Entry resolution and application boot: reading the device/connect entries
// from the address bar, syncing auth steps on history changes, and choosing
// which deployment (Space shell, Console fallback, connect or setup page) the
// page shows before any signed-in surface mounts.

import {
  applySpaceBootstrap,
  type DeploymentConfig,
  isLocalDeployment,
  type SpaceBootstrap,
} from "@/shared/api";
import {
  ApiError,
  api,
  clearSpaceBootPrefetch,
  deploymentFromSpaceBootstrap,
  spaceServesPublicPages,
} from "@/shared/http";
import { rememberDeploymentMode } from "@/shared/lib/browser";
import {
  browserLocation,
  fragmentToken,
  isConsoleAddress,
  normalizeDeviceCode,
  oauthErrorCode,
  returnToFromLocation,
  safeReturnTo,
} from "@/shared/lib/navigation";
import type { AuthStep } from "./session";

// The device route owns the address bar until a decision. Reading it from the
// URL on every history change keeps Back, Forward and a refresh on the page the
// address bar names.
export function readDeviceRoute(): string | null | undefined {
  if (location.pathname !== "/device") return undefined;
  const params = new URLSearchParams(location.search);
  // `code` is canonical; `user_code` is the CLI's spelling and an alias.
  const code = (params.get("code") ?? params.get("user_code") ?? "").trim();
  return code === "" ? null : code;
}

// The connect entry is one page the server owns: the phone opens it before it
// has a session, so the client renders it without booting the workspace.
export const atConnectRoute = () => location.pathname.replace(/\/+$/, "") === "/connect";

// The pair nonce is read once per visit; a missing nonce still starts a code
// the phone can have approved by typing it on the computer.
export function readConnectPair(): string | null {
  const pair = (new URLSearchParams(location.search).get("pair") ?? "").trim();
  return pair === "" ? null : pair;
}

export function initialConnectPair(): string | null | undefined {
  return atConnectRoute() ? readConnectPair() : undefined;
}

// The shell opens a Local Space at `#connect-phone` for its menu's "Connect
// phone…" entry. The fragment is one request: remove it so a refresh does not
// repeat the dialog, and keep the request until the workspace says who is
// signed in.
export function consumePhoneConnectDeepLink(onRequested: () => void): void {
  if (location.hash !== "#connect-phone") return;
  history.replaceState(history.state, "", `${location.pathname}${location.search}`);
  onRequested();
}

const ADD_COMPUTER_PENDING_KEY = "neha.addComputer.pending";

export function rememberAddComputerRequest(): void {
  try {
    window.sessionStorage.setItem(ADD_COMPUTER_PENDING_KEY, "1");
  } catch {
    // Restricted storage keeps the request in memory for this document only.
  }
}

export function hasPendingAddComputerRequest(): boolean {
  try {
    return window.sessionStorage.getItem(ADD_COMPUTER_PENDING_KEY) === "1";
  } catch {
    return false;
  }
}

export function clearPendingAddComputerRequest(): void {
  try {
    window.sessionStorage.removeItem(ADD_COMPUTER_PENDING_KEY);
  } catch {
    // Nothing to clear when sessionStorage is unavailable.
  }
}

// Opening a Hosted Space via `neha://open?origin=...&action=add-computer` lands
// on `#add-computer`. Clear the one-shot fragment so a refresh never replays it,
// and persist the pending request in sessionStorage so a signed-out login reload
// or OIDC round-trip still opens Add Computer once the workspace is ready.
export function consumeAddComputerDeepLink(onRequested: () => void): void {
  if (location.hash !== "#add-computer") return;
  history.replaceState(history.state, "", `${location.pathname}${location.search}`);
  rememberAddComputerRequest();
  onRequested();
}

// The address bar names the entry the page shows. Reading it on every history
// change keeps Back, Forward and a refresh on the page it names.
export function syncEntryRoute(
  setAuthSecret: (value: string) => void,
  setAuthMode: (mode: AuthStep) => void,
): void {
  const path = location.pathname.replace(/\/+$/, "") || "/";
  setAuthSecret(fragmentToken());
  if (path === "/setup") setAuthMode("setup");
  else if (path === "/reset") setAuthMode("reset");
  else if (path === "/space-invite") setAuthMode("space-invite");
  else if (path === "/register") setAuthMode("register");
  else setAuthMode("login");
}

// A device sign-in that leaves for an identity provider comes back through
// the provider's redirect, which carries `return_to` but not the code, so the
// approval page writes the code into that path whenever nothing else names it.
export function deviceLoginReturnTo(pendingCode: string | null | undefined): string {
  const known = returnToFromLocation();
  if (known !== "") return known;
  const code = normalizeDeviceCode(pendingCode ?? "");
  return code === "" ? "" : safeReturnTo(`/device?code=${encodeURIComponent(code)}`);
}

export interface EntryBootDeps {
  atConnectRoute: () => boolean;
  bootSpace: () => Promise<void>;
  loadConsole: () => Promise<unknown>;
  readDeviceRoute: () => string | null | undefined;
  session: { setOffline: (offline: boolean) => void };
  setAuthMode: (mode: AuthStep) => void;
  setDeployment: (config: DeploymentConfig) => void;
  setHostFallback: (fallback: boolean) => void;
  setPendingDeviceCode: (code: string | null | undefined) => void;
  setPublicPagesEnabled: (enabled: boolean) => void;
  setReady: (ready: boolean) => void;
  syncEntryRoute: () => void;
  updateSettings: (patch: { deployment: DeploymentConfig }) => void;
}

// The deployment decides which entry the page shows before the Space's own
// session: a Space origin answers `/api/space/bootstrap` without touching
// `/api/host/config`, a SingleOrigin Space then loads its Control Plane
// config, and a multi-Space root reached via `index.html` falls through to
// the lazy ConsoleApp.
export async function bootApp(deps: EntryBootDeps): Promise<void> {
  const {
    atConnectRoute,
    bootSpace,
    loadConsole,
    readDeviceRoute,
    session,
    setAuthMode,
    setDeployment,
    setHostFallback,
    setPendingDeviceCode,
    setPublicPagesEnabled,
    setReady,
    syncEntryRoute,
    updateSettings,
  } = deps;
  session.setOffline(false);
  setReady(false);
  try {
    // `/connect` only exists on SingleOrigin: read Control Plane config
    // directly in one round trip and keep the offline-Local UX intact.
    if (atConnectRoute()) {
      try {
        const config = await api.deploymentConfig();
        setDeployment(config);
        updateSettings({ deployment: config });
        rememberDeploymentMode(config.deployment_mode);
        if (config.account !== null) {
          browserLocation.replace("/");
          return;
        }
        setReady(true);
        return;
      } catch {
        // The configuration is unavailable. The connect page is the phone's
        // entry: it renders from the view's own state without opening the
        // workspace's command socket, which would fail the same way.
        setReady(true);
        return;
      }
    }

    let bootstrap: SpaceBootstrap | null = null;
    try {
      bootstrap = await api.spaceBootstrap();
    } catch (reason) {
      if (!(reason instanceof ApiError) || (reason.status !== 404 && reason.status !== 503)) {
        session.setOffline(true);
        setReady(true);
        return;
      }
    }
    setPublicPagesEnabled(spaceServesPublicPages(bootstrap));
    applySpaceBootstrap(bootstrap);

    if (bootstrap !== null && bootstrap.address_mode === "subdomain") {
      const derived = deploymentFromSpaceBootstrap(bootstrap, location.origin);
      setDeployment(derived);
      updateSettings({ deployment: derived });
      rememberDeploymentMode(bootstrap.deployment_mode);
      setHostFallback(false);
      if (location.pathname === "/device" || location.pathname === "/space-invite") {
        browserLocation.replace(
          `${bootstrap.root_origin.replace(/\/$/, "")}${location.pathname}${location.search}${location.hash}`,
        );
        return;
      }
      await bootSpace();
      return;
    }

    let config: DeploymentConfig;
    try {
      config = await api.deploymentConfig();
    } catch (reason) {
      if (bootstrap === null && reason instanceof ApiError && reason.status === 404) {
        // The Space has no `/api/space/bootstrap` and no `/api/host/config`:
        // fail closed on `/device` without opening a throwaway WebSocket probe,
        // and boot the Space on normal routes.
        if (location.pathname === "/device") {
          session.setOffline(true);
          setReady(true);
          return;
        }
        await bootSpace();
        return;
      }
      session.setOffline(true);
      setReady(true);
      return;
    }

    setDeployment(config);
    updateSettings({ deployment: config });
    rememberDeploymentMode(config.deployment_mode);
    const atDeploymentRoot = config.root_origin.replace(/\/$/, "") === location.origin;
    // A Local Space has no Console: an entry from an earlier release, or a
    // bookmark to a Hosted address, still reaches this Space's shell, which
    // puts the reader back on the Space root rather than on a page that never
    // shows there. A Hosted root keeps its Console addresses.
    if (atDeploymentRoot && isLocalDeployment(config) && isConsoleAddress(location.pathname)) {
      history.replaceState(null, "", "/");
    }
    if (
      atDeploymentRoot &&
      (config.ux_mode === "multi" ||
        (config.initialized && config.default_space_id === null) ||
        (!isLocalDeployment(config) && isConsoleAddress(location.pathname)))
    ) {
      // A rolling upgrade can still serve a Space entry for a Console path;
      // load its copy before the lazy Console takes the page.
      await loadConsole().catch(() => undefined);
      setHostFallback(true);
      // A root return names the Space to enter after signing in (`?space=`).
      // Keep that address and its query for the Console to consume instead
      // of replacing it with a plain Your Spaces entry.
      if (location.pathname === "/" && new URLSearchParams(location.search).get("space") === null) {
        history.replaceState(null, "", "/console/spaces");
      }
      setReady(true);
      return;
    }
    setHostFallback(false);
    if (!config.initialized) {
      if (location.pathname !== "/setup") history.replaceState(null, "", "/setup");
      setAuthMode("setup");
      setReady(true);
      return;
    }
    if (location.pathname === "/setup") {
      history.replaceState(null, "", "/");
      setAuthMode("login");
    }
    const returnTo = returnToFromLocation();
    // A failed Provider sign-in answers on `/login` with the reason and where
    // the visitor was going. Rewriting the address would swallow both, so
    // only a signed-in visitor, or a page with no failure to explain, leaves
    // `/login` for the value it carries.
    if (
      returnTo !== "" &&
      location.pathname === "/login" &&
      (config.account !== null || oauthErrorCode() === null)
    ) {
      history.replaceState(null, "", returnTo);
      syncEntryRoute();
      const returnedPath = new URL(location.href).pathname;
      if (returnedPath === "/device") setPendingDeviceCode(readDeviceRoute());
      if (
        returnedPath === "/space-invite" ||
        returnedPath === "/register" ||
        returnedPath === "/reset"
      ) {
        setReady(true);
        return;
      }
    }
    if (location.pathname === "/device") setPendingDeviceCode(readDeviceRoute());
    if (
      location.pathname === "/space-invite" ||
      location.pathname === "/register" ||
      location.pathname === "/reset"
    ) {
      setReady(true);
      return;
    }
    await bootSpace();
  } catch {
    setReady(true);
    session.setOffline(true);
  } finally {
    clearSpaceBootPrefetch();
  }
}
