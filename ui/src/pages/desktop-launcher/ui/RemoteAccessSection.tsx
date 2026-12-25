import { createSignal, createUniqueId, onSettled, Show } from "solid-js";
import {
  desktopErrorMessage,
  desktopWarningMessage,
  type LauncherBridge,
  type RelayProbeReason,
  type RemoteAccessConfig,
  type RemoteAccessMode,
  type RemoteAccessTest,
  type RemoteAccessView,
} from "@/shared/desktop";
import { type MessageKey, t } from "@/shared/i18n";
import Banner from "@/shared/ui/Banner";
import Button from "@/shared/ui/Button";
import Checkbox from "@/shared/ui/Checkbox";
import CommandSnippet from "@/shared/ui/CommandSnippet";
import Disclosure from "@/shared/ui/Disclosure";
import { Field, Input } from "@/shared/ui/Field";
import PageHeader from "@/shared/ui/PageHeader";
import PasswordInput from "@/shared/ui/PasswordInput";
import SegmentedControl from "@/shared/ui/SegmentedControl";
import StatePill from "@/shared/ui/StatePill";

const DEFAULT_PORT = 7337;
const PORT_MIN = 1024;
const PORT_MAX = 65535;
const DEFAULT_MODE: RemoteAccessMode = "relay";
const DEFAULT_TRUSTED_PROXIES = "127.0.0.1,::1";
// A relay certificate fingerprint, as the reader may type it: 64 hexadecimal
// digits in either case.
const DIRECT_CA_SHA256 = /^[0-9a-fA-F]{64}$/;

// What one failed probe says, in the reader's words.
const TEST_REASON_KEY = {
  invalid: "desktop.remoteAccess.test.invalid",
  tls: "desktop.remoteAccess.test.tls",
  host: "desktop.remoteAccess.test.host",
  timeout: "desktop.remoteAccess.test.timeout",
  unreachable: "desktop.remoteAccess.test.unreachable",
} as const;

// What a failed 15-second relay health probe tells the reader to check.
const RELAY_PROBE_REASON_KEY: Record<RelayProbeReason, MessageKey> = {
  tls: "desktop.remoteAccess.relayProbe.tls",
  host: "desktop.remoteAccess.relayProbe.host",
  timeout: "desktop.remoteAccess.relayProbe.timeout",
  unreachable: "desktop.remoteAccess.relayProbe.unreachable",
};

type RelayPanelState =
  "stopped" | "connected" | "connecting" | "disconnected" | "auth_failed" | "pending";

type RelayProbeViewState = "probing" | "ok" | "failed";

// A shell from before relay mode omits the field; its configuration was an
// external HTTPS proxy, so a missing mode stays that way.
function viewMode(view: RemoteAccessView | null | undefined): RemoteAccessMode {
  return view?.mode === "relay" ? "relay" : "proxy";
}

function viewRelayUrl(view: RemoteAccessView | null | undefined): string {
  const value = (view as { relayUrl?: unknown } | null | undefined)?.relayUrl;
  return typeof value === "string" ? value : "";
}

function viewExternalOrigin(view: RemoteAccessView | null | undefined): string {
  const value = (view as { externalOrigin?: unknown } | null | undefined)?.externalOrigin;
  return typeof value === "string" ? value : "";
}

function viewTrustedProxies(view: RemoteAccessView | null | undefined): string {
  const value = (view as { trustedProxies?: unknown } | null | undefined)?.trustedProxies;
  return typeof value === "string" ? value : DEFAULT_TRUSTED_PROXIES;
}

function viewPort(view: RemoteAccessView | null | undefined): number {
  const value = view?.port;
  return typeof value === "number" ? value : DEFAULT_PORT;
}

// Direct access is the Local Space's default capability. A shell from before
// it existed omits the field, which reads as on.
function viewDirect(view: RemoteAccessView | null | undefined): boolean {
  return view?.direct !== false;
}

function viewDirectRelayUrl(view: RemoteAccessView | null | undefined): string {
  const value = (view as { directRelayUrl?: unknown } | null | undefined)?.directRelayUrl;
  return typeof value === "string" ? value : "";
}

function viewDirectCaSha256(view: RemoteAccessView | null | undefined): string {
  const value = (view as { directCaSha256?: unknown } | null | undefined)?.directCaSha256;
  return typeof value === "string" ? value : "";
}

// A shell from before the 15-second probe omits the field. Its connected relay
// had already been reported as reachable, so a missing status stays "ok".
function viewRelayProbeStatus(view: RemoteAccessView | null | undefined): RelayProbeViewState {
  return view?.relayProbeStatus === "probing" || view?.relayProbeStatus === "failed"
    ? view.relayProbeStatus
    : "ok";
}

function viewRelayProbeReason(view: RemoteAccessView | null | undefined): RelayProbeReason {
  const reason = view?.relayProbeReason;
  return reason === "tls" || reason === "host" || reason === "timeout" || reason === "unreachable"
    ? reason
    : "unreachable";
}

// The saved settings whose change makes old save feedback stale. Runtime
// fields (relay status, probe result, latency, quit-on-close) are not part of
// it, so a push carrying only those leaves the form's own state alone; a
// Local Space that starts or stops still makes a "did not come back" warning
// stale.
function sameSavedConfig(left: RemoteAccessView, right: RemoteAccessView): boolean {
  return (
    left.enabled === right.enabled &&
    left.running === right.running &&
    viewMode(left) === viewMode(right) &&
    viewRelayUrl(left) === viewRelayUrl(right) &&
    viewExternalOrigin(left) === viewExternalOrigin(right) &&
    viewPort(left) === viewPort(right) &&
    left.preventSleep === right.preventSleep &&
    viewTrustedProxies(left) === viewTrustedProxies(right) &&
    viewDirect(left) === viewDirect(right) &&
    viewDirectRelayUrl(left) === viewDirectRelayUrl(right) &&
    viewDirectCaSha256(left) === viewDirectCaSha256(right) &&
    (left.hasRelayToken === true) === (right.hasRelayToken === true)
  );
}

// The relay origin is a bare https DNS host: the phone's address adds a slug
// subdomain, so an IP literal, localhost, a path, or credentials cannot work.
// A bare hostname such as relay.example.com means https://relay.example.com.
function canonicalRelayUrl(value: string): string | null {
  const raw = value.trim();
  if (raw === "" || raw.startsWith("/")) return null;
  const candidate = raw.includes("://") ? raw : `https://${raw}`;
  let url: URL;
  try {
    url = new URL(candidate);
  } catch {
    return null;
  }
  if (url.protocol !== "https:") return null;
  if (url.username !== "" || url.password !== "") return null;
  if (url.search !== "" || url.hash !== "") return null;
  if (url.pathname !== "/" && url.pathname !== "") return null;
  const host = url.hostname.toLowerCase();
  if (host === "" || host === "localhost" || host.endsWith(".localhost")) return null;
  if (host.startsWith("[") || /^\d{1,3}(?:\.\d{1,3}){3}$/.test(host)) return null;
  if (
    !/^(?=.{1,253}$)(?:[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?\.)+[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?$/.test(
      host,
    )
  ) {
    return null;
  }
  return url.origin;
}

function validRelayUrl(value: string): boolean {
  return canonicalRelayUrl(value) !== null;
}

// The self-hosted relay direct access dials is a bare https origin. Unlike
// public web relay, it may name an IP address or a private host, because the
// reader runs it themselves; the shell (`selection.js`) owns the rule and
// repeats it, so this only keeps an unusable draft from crossing the bridge.
function canonicalDirectRelayUrl(value: string): string | null {
  const raw = value.trim();
  if (raw === "" || !raw.includes("://")) return null;
  let url: URL;
  try {
    url = new URL(raw);
  } catch {
    return null;
  }
  if (url.protocol !== "https:") return null;
  if (url.username !== "" || url.password !== "") return null;
  if (url.search !== "" || url.hash !== "") return null;
  if (url.pathname !== "/") return null;
  return url.origin;
}

export interface RemoteAccessSectionProps {
  launcher: LauncherBridge;
  // The shell opened this page for Remote Access; focus the heading on entry.
  highlighted?: boolean;
  // Returns to the Space chooser view when embedded as a sub-view.
  onBack?: () => void;
  // Reports the latest saved state so the launcher's summary row stays current.
  onStatusChange?: (view: RemoteAccessView) => void;
}

// The Local Space's Remote Access settings. Only the desktop shell can change
// them: the bridge hides this view when the shell predates the feature, and
// the page never guesses the network configuration itself.
export default function RemoteAccessSection(props: RemoteAccessSectionProps) {
  const [view, setView] = createSignal<RemoteAccessView | null>(null);
  const [direct, setDirect] = createSignal(true);
  const [secondaryCollapsed, setSecondaryCollapsed] = createSignal(false);
  const [enabled, setEnabled] = createSignal(false);
  const [mode, setMode] = createSignal<RemoteAccessMode>(DEFAULT_MODE);
  const [relayUrl, setRelayUrl] = createSignal("");
  const [relayToken, setRelayToken] = createSignal("");
  const [externalOrigin, setExternalOrigin] = createSignal("");
  const [port, setPort] = createSignal(String(DEFAULT_PORT));
  const [preventSleep, setPreventSleep] = createSignal(true);
  const [trustedProxies, setTrustedProxies] = createSignal(DEFAULT_TRUSTED_PROXIES);
  const [saving, setSaving] = createSignal(false);
  const [saveError, setSaveError] = createSignal<string | null>(null);
  const [saveWarning, setSaveWarning] = createSignal<string | null>(null);
  const [saveNote, setSaveNote] = createSignal<string | null>(null);
  const [relayUrlError, setRelayUrlError] = createSignal<string | null>(null);
  const [tokenError, setTokenError] = createSignal<string | null>(null);
  const [portError, setPortError] = createSignal<string | null>(null);
  // The direct relay draft. Both fields save only through the form, so a
  // refused save leaves what the reader typed.
  const [directRelayUrl, setDirectRelayUrl] = createSignal("");
  const [directCaSha256, setDirectCaSha256] = createSignal("");
  const [directRelayUrlError, setDirectRelayUrlError] = createSignal<string | null>(null);
  const [directCaError, setDirectCaError] = createSignal<string | null>(null);
  // The draft a warning left behind: "Try again" resubmits exactly these
  // settings, which is how the shell retries an unchanged enabled Space.
  const [pendingRetry, setPendingRetry] = createSignal<RemoteAccessConfig | null>(null);
  const [testing, setTesting] = createSignal(false);
  const [rechecking, setRechecking] = createSignal(false);
  const [testMessage, setTestMessage] = createSignal<string | null>(null);
  const [testFailed, setTestFailed] = createSignal(false);
  const [securityHint, setSecurityHint] = createSignal(false);
  const [pairingBusy, setPairingBusy] = createSignal(false);
  const [pairingError, setPairingError] = createSignal<string | null>(null);
  let section: HTMLElement | undefined;
  let title: HTMLHeadingElement | undefined;
  const titleId = createUniqueId();

  // A port is saved only as a complete integer in the range the Local Space
  // accepts; a prefix such as "7337abc" or an out-of-range number never
  // silently becomes the default.
  const parsedPort = (): number | null => {
    const raw = port().trim();
    if (!/^\d+$/.test(raw)) return null;
    const value = Number(raw);
    return value >= PORT_MIN && value <= PORT_MAX ? value : null;
  };
  // The command keeps a usable address while the reader edits the field.
  const commandPort = () => parsedPort() ?? DEFAULT_PORT;
  const loopback = () => `http://127.0.0.1:${commandPort()}`;
  const tailscaleCommand = () => `tailscale serve --bg --https=443 ${loopback()}`;

  const savedEnabled = () => view()?.enabled === true;
  const savedMode = () => viewMode(view());
  const hasSavedToken = () => view()?.hasRelayToken === true;
  const relayProbeStatus = () => viewRelayProbeStatus(view());
  const relayProbeReason = () => viewRelayProbeReason(view());
  // A saved token belongs to the address it was saved for: typing another
  // relay address asks for that relay's invite token again (even while the
  // shell still has a token for the previous one).
  const relayAddressChanged = () => canonicalRelayUrl(relayUrl()) !== viewRelayUrl(view());
  const relayLatency = () => {
    const value = view()?.relayLatencyMs;
    return typeof value === "number" && Number.isFinite(value) ? Math.round(value) : null;
  };
  const relayPanel = () =>
    enabled() && savedEnabled() && savedMode() === "relay" && mode() === "relay";
  // The direct relay draft differs from what the shell saved. A fingerprint
  // is saved in lower case, so a draft that differs only in case is clean.
  const directRelayDirty = () =>
    directRelayUrl().trim() !== viewDirectRelayUrl(view()) ||
    directCaSha256().trim().toLowerCase() !== viewDirectCaSha256(view());
  // The QR action is the one primary action while the relay is reachable and
  // answers the shell's 15-second probe; the Save button takes over otherwise.
  const pairingAvailable = () =>
    relayPanel() && relayPanelState() === "connected" && relayProbeStatus() === "ok";
  const relayPanelState = (): RelayPanelState => {
    const current = view();
    if (current?.running !== true) return "stopped";
    switch (current.relayStatus) {
      case "connected":
        return "connected";
      case "connecting":
        return "connecting";
      case "disconnected":
        return "disconnected";
      case "auth_failed":
        return "auth_failed";
      default:
        return "pending";
    }
  };

  // Show the disable-confirm bar when turning an active config off, or the full
  // configuration form whenever the switch is on.
  const dirty = () => {
    const current = view();
    if (!current) return enabled() || !direct() || directRelayDirty();
    return (
      direct() !== viewDirect(current) ||
      directRelayDirty() ||
      enabled() !== current.enabled ||
      mode() !== viewMode(current) ||
      relayUrl().trim() !== viewRelayUrl(current) ||
      relayToken().trim() !== "" ||
      externalOrigin().trim() !== viewExternalOrigin(current) ||
      port().trim() !== String(current.port) ||
      preventSleep() !== current.preventSleep ||
      trustedProxies().trim() !== viewTrustedProxies(current)
    );
  };
  // The Save row appears for a dirty Direct switch even while Remote Access
  // stays off; otherwise it belongs to the web and relay controls.
  const showActions = () =>
    enabled() || savedEnabled() || direct() !== viewDirect(view()) || directRelayDirty();

  function apply(next: RemoteAccessView): void {
    setView(next);
    setDirect(viewDirect(next));
    setEnabled(next.enabled);
    const nextMode = viewMode(next);
    setMode(nextMode);
    setRelayUrl(viewRelayUrl(next));
    setRelayToken("");
    setExternalOrigin(viewExternalOrigin(next));
    setPort(String(next.port));
    setPreventSleep(next.preventSleep);
    // A list the shell returns is rendered verbatim, including the explicit
    // empty list that trusts no proxy. The default only stands in when a
    // shell omits the field.
    setTrustedProxies(viewTrustedProxies(next));
    setPortError(null);
    setRelayUrlError(null);
    setTokenError(null);
    setDirectRelayUrl(viewDirectRelayUrl(next));
    setDirectCaSha256(viewDirectCaSha256(next));
    setDirectRelayUrlError(null);
    setDirectCaError(null);
    setPairingError(null);
    setTestMessage(null);
    setTestFailed(false);
    props.onStatusChange?.(next);
  }

  function resetDraft(): void {
    const current = view();
    if (current) {
      apply(current);
    } else {
      setDirect(true);
      setEnabled(false);
      setMode(DEFAULT_MODE);
      setRelayUrl("");
      setRelayToken("");
      setExternalOrigin("");
      setPort(String(DEFAULT_PORT));
      setPreventSleep(true);
      setTrustedProxies(DEFAULT_TRUSTED_PROXIES);
      setPortError(null);
      setRelayUrlError(null);
      setTokenError(null);
      setDirectRelayUrl("");
      setDirectCaSha256("");
      setDirectRelayUrlError(null);
      setDirectCaError(null);
    }
    setSaveError(null);
    setSaveWarning(null);
    setSaveNote(null);
    setPendingRetry(null);
    setTestMessage(null);
    setSecurityHint(false);
    setPairingError(null);
  }

  async function load(): Promise<void> {
    const read = props.launcher.remoteAccess;
    if (!read) return;
    try {
      apply(await read());
    } catch {
      setSaveError(t("desktop.remoteAccess.loadFailed"));
    }
  }

  // A pushed view is the shell's saved state. Unsaved edits stay, and the
  // switch follows the shell only when the shell's own enabled state changed
  // (for example a menu "Turn off"), never on an unrelated preference push.
  // A push that only carries runtime state (relay latency, probe result,
  // quit-on-close) must not collapse an open proxy section or wipe a save
  // warning that still describes the saved configuration; only a changed
  // saved configuration makes that feedback stale.
  function applyPushed(next: RemoteAccessView): void {
    const current = view();
    const savedChanged = current === null || !sameSavedConfig(current, next);
    if (savedChanged) {
      setSaveError(null);
      setSaveWarning(null);
      setSaveNote(null);
      setPendingRetry(null);
      setPortError(null);
      setRelayUrlError(null);
      setTokenError(null);
      setDirectRelayUrlError(null);
      setDirectCaError(null);
      setPairingError(null);
    }
    if (!savedChanged) {
      setView(next);
      props.onStatusChange?.(next);
      return;
    }
    if (dirty()) {
      const savedEnabledChanged = current !== null && current.enabled !== next.enabled;
      setView(next);
      if (savedEnabledChanged) setEnabled(next.enabled);
      // The chooser's summary is the shell's saved state, not the draft, so it
      // must follow a push even while this form holds unsaved edits.
      props.onStatusChange?.(next);
      return;
    }
    apply(next);
  }

  // A shell that broadcasts a change without the new view leaves this page to
  // read it through the regular bridge call.
  function refreshFromPush(next?: RemoteAccessView): void {
    if (next === undefined || next === null) {
      const read = props.launcher.remoteAccess;
      if (!read) return;
      void read()
        .then((view) => applyPushed(view))
        .catch(() => {
          // Keep the current form when a read-only refresh fails.
        });
      return;
    }
    applyPushed(next);
  }

  onSettled(() => {
    void load().finally(() => {
      queueMicrotask(() => {
        if (props.highlighted) section?.scrollIntoView?.({ block: "start" });
        title?.focus();
      });
    });
    // The native menu and tray broadcast their saves, so an open page reflects
    // a "Turn off Remote Access" without a reload. An older shell omits the
    // subscription.
    return props.launcher.onRemoteAccessChanged?.((next) => refreshFromPush(next));
  });

  function toggleEnabled(next: boolean): void {
    setEnabled(next);
    setSaveNote(null);
    setSaveError(null);
    setPairingError(null);
    if (!next) {
      setSecurityHint(false);
      setPortError(null);
      setRelayUrlError(null);
      setTokenError(null);
      return;
    }
    setSecondaryCollapsed(false);
    // Turning it on for the first time warns once that the account is now
    // reachable from outside this computer.
    if (!savedEnabled()) setSecurityHint(true);
  }

  function toggleDirect(next: boolean): void {
    setDirect(next);
    setSaveError(null);
    setSaveNote(null);
    setPairingError(null);
    // The relay fold belongs to the switch: its draft stays for when Direct
    // access comes back on, but a stale refusal about it does not.
    setDirectRelayUrlError(null);
    setDirectCaError(null);
  }

  // The segmented control is the one connection-method switch. Changing it
  // edits the draft; only Save writes the mode to the shell, and no fold ever
  // changes what will be saved.
  function chooseMode(next: RemoteAccessMode): void {
    if (mode() === next) return;
    setMode(next);
    setSaveError(null);
    setSaveNote(null);
    setRelayUrlError(null);
    setTokenError(null);
    setPortError(null);
    setPairingError(null);
    if (next === "relay") {
      setTestMessage(null);
      setTestFailed(false);
    }
  }

  // Enter in a text field submits the settings, the way the form's own Save
  // control does.
  function submitOnEnter(event: KeyboardEvent): void {
    if (event.key !== "Enter") return;
    const target = event.currentTarget;
    if (!(target instanceof HTMLInputElement) || target.form === null) return;
    event.preventDefault();
    target.form.requestSubmit();
  }

  async function submitConfig(config: RemoteAccessConfig, note?: string): Promise<void> {
    const write = props.launcher.setRemoteAccess;
    if (!write || saving()) return;
    // The shell broadcasts the saved view around this call, and the push may
    // land before the answer does; capture the view being replaced first.
    const previous = view();
    setSaving(true);
    setSaveError(null);
    setSaveWarning(null);
    setSaveNote(null);
    try {
      const result = await write(config);
      if (!result.ok) {
        // A known refusal code selects its localized copy; an older shell's
        // bare message becomes this call site's localized fallback.
        setSaveError(desktopErrorMessage(result, "desktop.remoteAccess.failed"));
        setPendingRetry(null);
        return;
      }
      apply(result.view);
      // The write-only fields were consumed by this save (the token was
      // stored or cleared before the model write), so a retry must not carry
      // the token again or send a plaintext copy through page state.
      const { relayToken: _relayToken, clearRelayToken: _clearRelayToken, ...retryConfig } = config;
      if (
        (typeof result.warning === "string" && result.warning !== "") ||
        (typeof result.warningCode === "string" && result.warningCode !== "")
      ) {
        // The settings were saved, but the Local Space did not come back. The
        // same draft can be submitted again, which the shell retries without
        // another settings change.
        setSaveWarning(desktopWarningMessage(result, "desktop.remoteAccess.startFailed"));
        setPendingRetry(retryConfig);
        if (note !== undefined) setSaveNote(note);
        return;
      }
      setPendingRetry(null);
      setSecurityHint(false);
      if (note !== undefined) {
        setSaveNote(note);
        return;
      }
      // The note follows the shell's own restart rule: an on/off change, a
      // mode change, a relay address or invite token change in relay mode, a
      // change to what a running, enabled Space listens on in proxy mode, the
      // Direct switch, or the direct relay address or fingerprint beside a
      // Direct switch that stays on. A draft saved while Remote Access is off
      // (or only the sleep setting changed) restarts nothing else.
      const previousMode = previous ? viewMode(previous) : null;
      const nextMode = viewMode(result.view);
      const directRelayChanged =
        viewDirect(result.view) === true &&
        (viewDirectRelayUrl(previous) !== viewDirectRelayUrl(result.view) ||
          viewDirectCaSha256(previous) !== viewDirectCaSha256(result.view));
      const relayChanged =
        nextMode === "relay" &&
        (viewRelayUrl(previous) !== viewRelayUrl(result.view) ||
          (previous?.hasRelayToken === true) !== (result.view.hasRelayToken === true) ||
          (typeof config.relayToken === "string" && config.relayToken.trim() !== ""));
      const proxyChanged =
        nextMode === "proxy" &&
        (viewExternalOrigin(previous) !== viewExternalOrigin(result.view) ||
          previous?.port !== result.view.port ||
          viewTrustedProxies(previous) !== viewTrustedProxies(result.view));
      const directChanged = previous !== null && viewDirect(previous) !== viewDirect(result.view);
      const restart =
        previous !== null &&
        previous.running === true &&
        (directChanged ||
          directRelayChanged ||
          previous.enabled !== result.view.enabled ||
          (result.view.enabled && (previousMode !== nextMode || relayChanged || proxyChanged)));
      setSaveNote(t(restart ? "desktop.remoteAccess.savedRestart" : "desktop.remoteAccess.saved"));
    } catch {
      setSaveError(t("desktop.remoteAccess.failed"));
      setPendingRetry(null);
    } finally {
      setSaving(false);
    }
  }

  async function save(event: SubmitEvent): Promise<void> {
    event.preventDefault();
    if (saving()) return;
    setSaveError(null);
    setPortError(null);
    setRelayUrlError(null);
    setTokenError(null);
    setDirectRelayUrlError(null);
    setDirectCaError(null);

    const current = view();
    const nextEnabled = enabled();
    const nextMode = mode();
    const savedRelay = viewRelayUrl(current);
    const savedDirectRelay = viewDirectRelayUrl(current);
    const savedDirectCa = viewDirectCaSha256(current);
    const savedOrigin = viewExternalOrigin(current);
    const savedPort = typeof current?.port === "number" ? current.port : DEFAULT_PORT;
    const savedProxies = current ? viewTrustedProxies(current) : DEFAULT_TRUSTED_PROXIES;

    let relayUrlValue = savedRelay;
    let originValue = savedOrigin;
    let portValue = savedPort;
    let proxiesValue = savedProxies;
    let token: string | undefined;
    let clearToken = false;

    // The direct relay is its own setting beside Direct access. Its fold is
    // hidden while Direct access is off, so a save then keeps what the shell
    // saved instead of reading a draft the reader cannot see.
    let directRelayValue = savedDirectRelay;
    let directCaValue = savedDirectCa;
    if (direct()) {
      const relayDraft = directRelayUrl().trim();
      if (relayDraft === "") {
        // A fingerprint pins one relay's certificate: with no relay address
        // there is nothing to pin, so it is cleared whatever its field holds.
        directRelayValue = "";
        directCaValue = "";
      } else {
        const canonical = canonicalDirectRelayUrl(relayDraft);
        if (canonical === null) {
          setDirectRelayUrlError(t("desktop.remoteAccess.directRelay.urlError"));
          return;
        }
        directRelayValue = canonical;
        const caDraft = directCaSha256().trim();
        if (caDraft === "") {
          directCaValue = "";
        } else if (!DIRECT_CA_SHA256.test(caDraft)) {
          setDirectCaError(t("desktop.remoteAccess.directRelay.caError"));
          return;
        } else {
          directCaValue = caDraft.toLowerCase();
        }
      }
    }

    if (nextMode === "relay") {
      const candidate = relayUrl().trim();
      const canonical = canonicalRelayUrl(candidate);
      const relayChanged = canonical !== null && canonical !== savedRelay;
      if (nextEnabled) {
        if (!validRelayUrl(candidate) || canonical === null) {
          setRelayUrlError(t("desktop.remoteAccess.relayUrlError"));
          return;
        }
        const typed = relayToken().trim();
        // A token belongs to the relay address it was saved for. A changed
        // (or never saved) address always asks for its own invite token.
        if ((!hasSavedToken() || relayChanged) && typed === "") {
          setTokenError(
            t(
              hasSavedToken() && relayChanged
                ? "desktop.remoteAccess.relayTokenChanged"
                : "desktop.remoteAccess.relayTokenError",
            ),
          );
          return;
        }
        relayUrlValue = canonical;
        if (typed !== "") token = typed;
      } else {
        if (canonical !== null) {
          // Even while Remote Access is off, a changed address must never keep
          // the previous relay's token bound to the new relay: a typed token
          // binds the new address, otherwise the old token is cleared.
          const typed = relayToken().trim();
          relayUrlValue = canonical;
          if (typed !== "") token = typed;
          else if (hasSavedToken() && relayChanged) clearToken = true;
        }
      }
      // A relay save keeps the saved proxy-only fields canonical.
      originValue = savedOrigin;
      portValue = savedPort;
      proxiesValue = savedProxies;
    } else {
      if (nextEnabled) {
        const parsed = parsedPort();
        if (parsed === null) {
          // The draft stays as typed; an incomplete or out-of-range port never
          // reaches the shell.
          setPortError(t("desktop.remoteAccess.portError"));
          return;
        }
        portValue = parsed;
      } else {
        // Turning Remote Access off never fails on a hidden draft port: fall
        // back to the saved port so turning Remote Access off always succeeds.
        portValue = parsedPort() ?? savedPort;
      }
      originValue = externalOrigin().trim();
      proxiesValue = trustedProxies().trim();
      // A proxy save keeps the saved relay address canonical.
      relayUrlValue = savedRelay;
    }

    const config: RemoteAccessConfig = {
      direct: direct(),
      directRelayUrl: directRelayValue,
      directCaSha256: directCaValue,
      enabled: nextEnabled,
      mode: nextMode,
      relayUrl: relayUrlValue,
      externalOrigin: originValue,
      port: portValue,
      preventSleep: preventSleep(),
      trustedProxies: proxiesValue,
    };
    // Send the write-only token only when the User entered a new one.
    if (token !== undefined) config.relayToken = token;
    else if (clearToken) config.clearRelayToken = true;
    await submitConfig(config);
  }

  // Clears the saved invite token without echoing it. An enabled relay
  // configuration is turned off in the same save, since relay mode cannot be
  // enabled without an invite token; a disabled or proxy configuration keeps
  // its own state.
  async function clearSavedToken(): Promise<void> {
    const current = view();
    const write = props.launcher.setRemoteAccess;
    if (!current || !write || saving()) return;
    const savedMode = viewMode(current);
    const disabling = current.enabled && savedMode === "relay";
    const savedRelay = viewRelayUrl(current);
    const config: RemoteAccessConfig = {
      direct: viewDirect(current),
      directRelayUrl: viewDirectRelayUrl(current),
      directCaSha256: viewDirectCaSha256(current),
      enabled: disabling ? false : current.enabled,
      mode: savedMode,
      relayUrl: canonicalRelayUrl(savedRelay) ?? savedRelay,
      externalOrigin: viewExternalOrigin(current),
      port: viewPort(current),
      preventSleep: current.preventSleep,
      trustedProxies: viewTrustedProxies(current),
      clearRelayToken: true,
    };
    await submitConfig(
      config,
      t(
        disabling
          ? "desktop.remoteAccess.tokenClearedDisabled"
          : "desktop.remoteAccess.tokenCleared",
      ),
    );
  }

  // "Try again" resubmits the draft the warning left behind rather than reading
  // the editable fields, so the shell sees the same settings it saved.
  async function retrySave(): Promise<void> {
    const config = pendingRetry();
    if (config === null) return;
    await submitConfig(config);
  }

  async function testConnection(): Promise<void> {
    const probe = props.launcher.testRemoteAccess;
    if (!probe || testing()) return;
    setTesting(true);
    setTestMessage(null);
    try {
      const answer: RemoteAccessTest = await probe(externalOrigin().trim());
      if (answer.ok) {
        setTestFailed(false);
        setTestMessage(t("desktop.remoteAccess.testOk", { latency: Math.round(answer.latencyMs) }));
        return;
      }
      setTestFailed(true);
      setTestMessage(t(TEST_REASON_KEY[answer.reason]));
    } catch {
      setTestFailed(true);
      setTestMessage(t("desktop.remoteAccess.test.unreachable"));
    } finally {
      setTesting(false);
    }
  }

  async function recheckRelay(): Promise<void> {
    const probe = props.launcher.testRemoteAccess;
    if (!probe || rechecking() || saving()) return;
    setRechecking(true);
    try {
      await probe();
    } catch {
      // The shell reports probe status through remoteAccessChanged.
    } finally {
      setRechecking(false);
    }
  }

  async function openPairing(): Promise<void> {
    if (pairingBusy()) return;
    setPairingError(null);
    if (typeof props.launcher.showPhonePairing !== "function") {
      setPairingError(t("desktop.remoteAccess.pairingUnavailable"));
      return;
    }
    setPairingBusy(true);
    try {
      const result = await props.launcher.showPhonePairing();
      if (result && result.ok === false) {
        setPairingError(desktopErrorMessage(result, "desktop.remoteAccess.pairingFailed"));
      }
    } catch {
      setPairingError(t("desktop.remoteAccess.pairingFailed"));
    } finally {
      setPairingBusy(false);
    }
  }

  return (
    <Show
      when={
        props.launcher.remoteAccess !== undefined && props.launcher.setRemoteAccess !== undefined
      }
    >
      <section class="desktop__remote-access" ref={section} aria-labelledby={titleId}>
        <PageHeader
          variant="inline"
          measure="full"
          class="desktop__remote-head"
          headingLevel={2}
          titleId={titleId}
          titleClass="desktop__remote-title"
          titleRef={(element) => {
            title = element;
          }}
          titleTabIndex={-1}
          title={t("desktop.remoteAccess.title")}
          backLabel={t("common.back")}
          onBack={props.onBack}
          actions={
            <StatePill
              state={savedEnabled() || viewDirect(view()) ? "connected" : "idle"}
              label={t(
                savedEnabled()
                  ? "desktop.remoteAccess.statusOn"
                  : viewDirect(view())
                    ? "desktop.remoteAccess.statusDirect"
                    : "desktop.remoteAccess.statusOff",
              )}
            />
          }
        />

        <form class="desktop__remote-form" onSubmit={(event) => void save(event)}>
          {/* The hairline closes the whole Direct group: it moves from the
              switch to the relay fold while that fold is shown. */}
          <Checkbox
            class={
              direct() ? "desktop__remote-enable" : "desktop__remote-enable desktop__remote-direct"
            }
            name="remote_access_direct"
            checked={direct()}
            ariaLabel={t("desktop.remoteAccess.direct")}
            onChange={toggleDirect}
          >
            <span class="desktop__remote-enable-copy">
              <span class="desktop__remote-enable-label">{t("desktop.remoteAccess.direct")}</span>
              <span class="desktop__remote-enable-note">
                {t("desktop.remoteAccess.directHint")}
              </span>
            </span>
          </Checkbox>

          <Show when={direct()}>
            {/* Direct access needs no web address, so pairing is offered as
                soon as the Space runs with it. The relay panel's own pairing
                action, when it shows, is the same dialog and stands alone. */}
            <Show when={viewDirect(view()) && view()?.running === true && !pairingAvailable()}>
              <Button
                variant="primary"
                class="desktop__remote-pairing"
                type="button"
                disabled={pairingBusy()}
                onClick={() => void openPairing()}
              >
                {pairingBusy() ? t("common.working") : t("desktop.remoteAccess.connectDevice")}
              </Button>
              <Show when={pairingError()}>
                {(message) => <Banner tone="error">{message()}</Banner>}
              </Show>
            </Show>
            <Disclosure
              class="desktop__remote-direct"
              title={t("desktop.remoteAccess.directRelay.title")}
            >
              <div class="desktop__remote-proxy">
                <p class="desktop__remote-hint">{t("desktop.remoteAccess.directRelay.hint")}</p>
                <Field
                  label={t("desktop.remoteAccess.directRelay.url")}
                  hint={t("desktop.remoteAccess.directRelay.urlHint")}
                  error={directRelayUrlError() ?? undefined}
                >
                  <Input
                    class="mono"
                    name="remote_access_direct_relay_url"
                    inputmode="url"
                    autocomplete="off"
                    autocapitalize="off"
                    spellcheck={false}
                    placeholder={t("desktop.remoteAccess.directRelay.urlPlaceholder")}
                    value={directRelayUrl()}
                    onInput={(event) => {
                      setDirectRelayUrl(event.currentTarget.value);
                      setDirectRelayUrlError(null);
                      // A fingerprint pins one relay's certificate: clearing
                      // the address leaves nothing to pin, so its refusal goes.
                      if (event.currentTarget.value.trim() === "") setDirectCaError(null);
                      setSaveError(null);
                    }}
                    onKeyDown={submitOnEnter}
                  />
                </Field>
                <Field
                  label={t("desktop.remoteAccess.directRelay.ca")}
                  hint={
                    directRelayUrl().trim() === ""
                      ? t("desktop.remoteAccess.directRelay.caIdleHint")
                      : t("desktop.remoteAccess.directRelay.caHint")
                  }
                  error={directCaError() ?? undefined}
                >
                  <Input
                    class="mono"
                    name="remote_access_direct_ca_sha256"
                    autocomplete="off"
                    autocapitalize="characters"
                    spellcheck={false}
                    maxlength={64}
                    placeholder={t("desktop.remoteAccess.directRelay.caPlaceholder")}
                    value={directCaSha256()}
                    onInput={(event) => {
                      setDirectCaSha256(event.currentTarget.value);
                      setDirectCaError(null);
                      setSaveError(null);
                    }}
                    onKeyDown={submitOnEnter}
                  />
                </Field>
              </div>
            </Disclosure>
          </Show>

          <Checkbox
            class="desktop__remote-enable"
            name="remote_access_enabled"
            checked={enabled()}
            ariaLabel={t("desktop.remoteAccess.enable")}
            onChange={toggleEnabled}
          >
            <span class="desktop__remote-enable-copy">
              <span class="desktop__remote-enable-label">{t("desktop.remoteAccess.enable")}</span>
              <span class="desktop__remote-enable-note">
                {t("desktop.remoteAccess.enableHint")}
              </span>
            </span>
          </Checkbox>

          <Show when={enabled() && securityHint()}>
            <Banner tone="info" class="desktop__remote-security">
              <strong class="desktop__consent-title">
                {t("desktop.remoteAccess.security.title")}
              </strong>
              <span class="desktop__remote-note">{t("desktop.remoteAccess.security.text")}</span>
            </Banner>
          </Show>

          <Show when={enabled()}>
            <Disclosure
              class="desktop__remote-web"
              title={t("desktop.remoteAccess.web.title")}
              open={!secondaryCollapsed()}
              onToggle={(open) => setSecondaryCollapsed(!open)}
            >
              <Show when={!secondaryCollapsed()}>
                {/* The trust boundary belongs to every way of exposing this Space,
                and it is read before the first save or connection attempt. */}
                <p class="desktop__remote-note" role="note">
                  {t("desktop.remoteAccess.trustNote")}
                </p>
                <Field label={t("desktop.remoteAccess.mode")}>
                  <SegmentedControl<RemoteAccessMode>
                    label={t("desktop.remoteAccess.mode")}
                    value={mode()}
                    disabled={saving()}
                    items={[
                      { value: "relay", label: t("desktop.remoteAccess.mode.relay") },
                      { value: "proxy", label: t("desktop.remoteAccess.mode.proxy") },
                    ]}
                    onChange={chooseMode}
                  />
                </Field>
                <Show when={mode() === "relay"}>
                  <p class="desktop__remote-hint">{t("desktop.remoteAccess.relayGuide")}</p>
                  <Field
                    label={t("desktop.remoteAccess.relayUrl")}
                    hint={t("desktop.remoteAccess.relayUrlHint")}
                    error={relayUrlError() ?? undefined}
                  >
                    <Input
                      class="mono"
                      name="remote_access_relay_url"
                      inputmode="url"
                      autocomplete="off"
                      autocapitalize="off"
                      spellcheck={false}
                      placeholder={t("desktop.remoteAccess.relayUrlPlaceholder")}
                      value={relayUrl()}
                      onInput={(event) => {
                        setRelayUrl(event.currentTarget.value);
                        setRelayUrlError(null);
                        setSaveError(null);
                      }}
                      onKeyDown={submitOnEnter}
                    />
                  </Field>

                  <Field
                    label={t("desktop.remoteAccess.relayToken")}
                    hint={
                      hasSavedToken()
                        ? relayAddressChanged()
                          ? t("desktop.remoteAccess.relayTokenChanged")
                          : t("desktop.remoteAccess.relayTokenSaved")
                        : t("desktop.remoteAccess.relayTokenHint")
                    }
                    error={tokenError() ?? undefined}
                  >
                    <PasswordInput
                      name="remote_access_relay_token"
                      autocomplete="new-password"
                      spellcheck={false}
                      placeholder={
                        hasSavedToken() && !relayAddressChanged()
                          ? ""
                          : t("desktop.remoteAccess.relayTokenPlaceholder")
                      }
                      value={relayToken()}
                      onInput={(event) => {
                        setRelayToken(event.currentTarget.value);
                        setTokenError(null);
                        setSaveError(null);
                      }}
                      onKeyDown={submitOnEnter}
                      showLabel={t("common.showSecret")}
                      hideLabel={t("common.hideSecret")}
                    />
                  </Field>
                </Show>

                <Show when={mode() === "proxy"}>
                  <div class="desktop__remote-proxy">
                    <div class="desktop__remote-origin-field">
                      <Field
                        label={t("desktop.remoteAccess.origin")}
                        hint={t("desktop.remoteAccess.originHint")}
                      >
                        <div class="desktop__origin-row">
                          <Input
                            class="mono"
                            name="remote_access_origin"
                            inputmode="url"
                            autocomplete="off"
                            spellcheck={false}
                            placeholder={t("desktop.remoteAccess.originPlaceholder")}
                            value={externalOrigin()}
                            onInput={(event) => {
                              setExternalOrigin(event.currentTarget.value);
                              setTestMessage(null);
                            }}
                            onKeyDown={submitOnEnter}
                          />
                          <Show when={props.launcher.testRemoteAccess}>
                            <Button
                              variant="quiet"
                              type="button"
                              disabled={testing() || saving()}
                              onClick={() => void testConnection()}
                            >
                              {testing()
                                ? t("desktop.remoteAccess.testing")
                                : t("desktop.remoteAccess.test")}
                            </Button>
                          </Show>
                        </div>
                      </Field>
                      <Show when={testMessage()}>
                        {(message) => (
                          <Banner tone={testFailed() ? "error" : "success"}>{message()}</Banner>
                        )}
                      </Show>
                    </div>

                    <Field label={t("desktop.remoteAccess.port")} error={portError() ?? undefined}>
                      <Input
                        class="mono"
                        name="remote_access_port"
                        inputmode="numeric"
                        maxlength={5}
                        value={port()}
                        onInput={(event) => {
                          setPort(event.currentTarget.value);
                          setPortError(null);
                        }}
                        onKeyDown={submitOnEnter}
                      />
                    </Field>

                    <CommandSnippet
                      command={loopback()}
                      description="desktop.remoteAccess.loopback"
                    />

                    <Field
                      label={t("desktop.remoteAccess.proxies")}
                      hint={t("desktop.remoteAccess.proxiesHint")}
                    >
                      <Input
                        class="mono"
                        name="remote_access_proxies"
                        spellcheck={false}
                        value={trustedProxies()}
                        onInput={(event) => setTrustedProxies(event.currentTarget.value)}
                        onKeyDown={submitOnEnter}
                      />
                    </Field>

                    <div class="desktop__remote-guide">
                      <p class="desktop__remote-hint">{t("desktop.remoteAccess.proxyGuide")}</p>
                      <CommandSnippet
                        command={tailscaleCommand()}
                        description="desktop.remoteAccess.tailscale"
                      />
                      <p class="desktop__remote-note">{t("desktop.remoteAccess.tailscaleNote")}</p>
                    </div>
                  </div>
                </Show>

                <Field
                  hint={
                    view()?.quitOnClose === true ? t("desktop.remoteAccess.quitNote") : undefined
                  }
                >
                  <Checkbox
                    name="remote_access_prevent_sleep"
                    checked={preventSleep()}
                    onChange={setPreventSleep}
                  >
                    <span>{t("desktop.remoteAccess.preventSleep")}</span>
                  </Checkbox>
                </Field>
              </Show>
            </Disclosure>
          </Show>

          <Show when={hasSavedToken()}>
            <div class="desktop__remote-token">
              <span class="field__hint">{t("desktop.remoteAccess.clearTokenHint")}</span>
              <Button
                variant="quiet"
                type="button"
                disabled={saving()}
                onClick={() => void clearSavedToken()}
              >
                {t("desktop.remoteAccess.clearToken")}
              </Button>
            </div>
          </Show>

          <Show when={saveError()}>{(message) => <Banner tone="error">{message()}</Banner>}</Show>
          <Show when={saveWarning()}>
            {(message) => (
              <Banner
                tone="warning"
                role="alert"
                retryLabel={saving() ? t("common.working") : t("common.retry")}
                retryDisabled={saving()}
                onRetry={() => void retrySave()}
              >
                {message()}
              </Banner>
            )}
          </Show>
          <Show when={saveNote()}>
            {(message) => (
              <p class="desktop__remote-note" role="status">
                {message()}
              </p>
            )}
          </Show>

          <Show when={relayPanel()}>
            <div class="desktop__remote-relay">
              <Show when={relayPanelState() === "connected"}>
                <Show when={relayProbeStatus() === "probing"}>
                  <p class="desktop__relay-status" role="status">
                    {t("desktop.remoteAccess.relayChecking")}
                  </p>
                </Show>
                <Show when={relayProbeStatus() === "failed"}>
                  <Banner
                    tone="error"
                    class="desktop__relay-probe"
                    retryLabel={
                      props.launcher.testRemoteAccess
                        ? rechecking()
                          ? t("common.working")
                          : t("desktop.remoteAccess.recheck")
                        : undefined
                    }
                    retryDisabled={rechecking() || saving()}
                    onRetry={
                      props.launcher.testRemoteAccess ? () => void recheckRelay() : undefined
                    }
                  >
                    <strong class="desktop__relay-probe-title">
                      {t("desktop.remoteAccess.relayProbeFailed")}
                    </strong>
                    <span>{t(RELAY_PROBE_REASON_KEY[relayProbeReason()])}</span>
                  </Banner>
                </Show>
                <Show when={relayProbeStatus() === "ok"}>
                  <p class="desktop__relay-status" role="status">
                    {relayLatency() !== null
                      ? t("desktop.remoteAccess.relayConnectedLatency", {
                          latency: relayLatency() ?? 0,
                        })
                      : t("desktop.remoteAccess.relayConnected")}
                  </p>
                  <Button
                    variant="primary"
                    class="desktop__remote-pairing"
                    type="button"
                    disabled={pairingBusy()}
                    onClick={() => void openPairing()}
                  >
                    {pairingBusy() ? t("common.working") : t("desktop.remoteAccess.showPairing")}
                  </Button>
                  <Show when={pairingError()}>
                    {(message) => <Banner tone="error">{message()}</Banner>}
                  </Show>
                </Show>
              </Show>
              <Show when={relayPanelState() === "auth_failed"}>
                <Banner tone="error">{t("desktop.remoteAccess.relayAuthFailed")}</Banner>
              </Show>
              <Show when={relayPanelState() === "connecting"}>
                <p class="desktop__relay-status" role="status">
                  {t("desktop.remoteAccess.relayConnecting")}
                </p>
              </Show>
              <Show when={relayPanelState() === "disconnected"}>
                <p class="desktop__relay-status" role="status">
                  {t("desktop.remoteAccess.relayDisconnected")}
                </p>
              </Show>
              <Show when={relayPanelState() === "stopped"}>
                <p class="desktop__relay-status" role="status">
                  {t("desktop.remoteAccess.relayStopped")}
                </p>
              </Show>
              <Show when={relayPanelState() === "pending"}>
                <p class="desktop__relay-status" role="status">
                  {t("desktop.remoteAccess.relayPending")}
                </p>
              </Show>
            </div>
          </Show>

          <Show when={showActions()}>
            <div class="desktop__remote-actions">
              <Show when={dirty()}>
                <Button variant="quiet" type="button" disabled={saving()} onClick={resetDraft}>
                  {t("desktop.remoteAccess.reset")}
                </Button>
              </Show>
              <Button
                variant={pairingAvailable() ? "quiet" : "primary"}
                type="submit"
                disabled={saving()}
              >
                {saving() ? t("common.working") : t("desktop.remoteAccess.save")}
              </Button>
            </div>
          </Show>
        </form>
      </section>
    </Show>
  );
}
