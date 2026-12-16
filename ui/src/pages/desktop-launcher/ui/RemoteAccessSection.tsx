import { createSignal, createUniqueId, onSettled, Show } from "solid-js";
import type {
  LauncherBridge,
  RemoteAccessConfig,
  RemoteAccessMode,
  RemoteAccessTest,
  RemoteAccessView,
} from "@/shared/desktop";
import { t } from "@/shared/i18n";
import Checkbox from "@/shared/ui/Checkbox";
import CheckRow from "@/shared/ui/CheckRow";
import CommandSnippet from "@/shared/ui/CommandSnippet";
import Icon from "@/shared/ui/Icon";
import PageHeader from "@/shared/ui/PageHeader";
import SegmentedControl from "@/shared/ui/SegmentedControl";
import StatePill from "@/shared/ui/StatePill";

const DEFAULT_PORT = 7337;
const PORT_MIN = 1024;
const PORT_MAX = 65535;
const DEFAULT_MODE: RemoteAccessMode = "relay";
const DEFAULT_TRUSTED_PROXIES = "127.0.0.1,::1";

// What one failed probe says, in the reader's words.
const TEST_REASON_KEY = {
  invalid: "desktop.remoteAccess.test.invalid",
  tls: "desktop.remoteAccess.test.tls",
  host: "desktop.remoteAccess.test.host",
  timeout: "desktop.remoteAccess.test.timeout",
  unreachable: "desktop.remoteAccess.test.unreachable",
} as const;

type RelayPanelState =
  | "stopped"
  | "connected"
  | "connecting"
  | "disconnected"
  | "auth_failed"
  | "pending";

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

// The relay origin is a bare https DNS host: the phone's address adds a slug
// subdomain, so an IP literal, localhost, a path, or credentials cannot work.
function validRelayUrl(value: string): boolean {
  const raw = value.trim();
  if (raw === "") return false;
  let url: URL;
  try {
    url = new URL(raw);
  } catch {
    return false;
  }
  if (url.protocol !== "https:") return false;
  if (url.username !== "" || url.password !== "") return false;
  if (url.search !== "" || url.hash !== "") return false;
  if (url.pathname !== "/" && url.pathname !== "") return false;
  const host = url.hostname.toLowerCase();
  if (host === "" || host === "localhost" || host.endsWith(".localhost")) return false;
  if (host.startsWith("[") || /^\d{1,3}(?:\.\d{1,3}){3}$/.test(host)) return false;
  return /^(?=.{1,253}$)(?:[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?\.)+[a-z0-9](?:[a-z0-9-]{0,61}[a-z0-9])?$/.test(
    host,
  );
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
  // The draft a warning left behind: "Try again" resubmits exactly these
  // settings, which is how the shell retries an unchanged enabled Space.
  const [pendingRetry, setPendingRetry] = createSignal<RemoteAccessConfig | null>(null);
  const [testing, setTesting] = createSignal(false);
  const [testMessage, setTestMessage] = createSignal<string | null>(null);
  const [testFailed, setTestFailed] = createSignal(false);
  const [securityHint, setSecurityHint] = createSignal(false);
  const [advancedOpen, setAdvancedOpen] = createSignal(false);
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
  const relayLatency = () => {
    const value = view()?.relayLatencyMs;
    return typeof value === "number" && Number.isFinite(value) ? Math.round(value) : null;
  };
  const relayPanel = () =>
    enabled() && savedEnabled() && savedMode() === "relay" && mode() === "relay";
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
    if (!current) return enabled();
    return (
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

  function apply(next: RemoteAccessView): void {
    setView(next);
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
    setPairingError(null);
    setTestMessage(null);
    setTestFailed(false);
    // Open the proxy's advanced settings for a saved proxy configuration
    // (including an older shell's view without a mode) so its fields are
    // editable; a relay configuration starts on the relay form.
    setAdvancedOpen(nextMode === "proxy");
    props.onStatusChange?.(next);
  }

  function resetDraft(): void {
    const current = view();
    if (current) {
      apply(current);
    } else {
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
      setAdvancedOpen(false);
    }
    setSaveError(null);
    setSaveWarning(null);
    setSaveNote(null);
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

  // A pushed view is the shell's saved state. Stale save status belongs to the
  // state it replaced, so it goes; unsaved edits stay, and the switch follows
  // the shell only when the shell's own enabled state changed (for example a
  // menu "Turn off"), never on an unrelated preference push.
  function applyPushed(next: RemoteAccessView): void {
    setSaveError(null);
    setSaveWarning(null);
    setSaveNote(null);
    setPendingRetry(null);
    setPortError(null);
    setRelayUrlError(null);
    setTokenError(null);
    setPairingError(null);
    if (dirty()) {
      const current = view();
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
      void load();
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
    // Turning it on for the first time warns once that the account is now
    // reachable from outside this computer.
    if (!savedEnabled()) setSecurityHint(true);
  }

  function selectMode(next: RemoteAccessMode): void {
    if (mode() === next) return;
    setMode(next);
    setSaveError(null);
    setSaveNote(null);
    setRelayUrlError(null);
    setTokenError(null);
    setPortError(null);
    setPairingError(null);
    if (next === "proxy") {
      setAdvancedOpen(true);
    } else {
      setAdvancedOpen(false);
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

  async function submitConfig(config: RemoteAccessConfig): Promise<void> {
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
        // The shell names its own refusal; the page repeats it as written.
        setSaveError(result.message);
        setPendingRetry(null);
        return;
      }
      apply(result.view);
      if (typeof result.warning === "string" && result.warning !== "") {
        // The settings were saved, but the Local Space did not come back. The
        // same draft can be submitted again, which the shell retries without
        // another settings change.
        setSaveWarning(result.warning);
        setPendingRetry(config);
        return;
      }
      setPendingRetry(null);
      setSecurityHint(false);
      // The note follows the shell's own restart rule: an on/off change, a
      // mode change, a relay address or invite token change in relay mode, or
      // a change to what a running, enabled Space listens on in proxy mode. A
      // draft saved while Remote Access is off (or only the sleep setting
      // changed) restarts nothing.
      const previousMode = previous ? viewMode(previous) : null;
      const nextMode = viewMode(result.view);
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
      const restart =
        previous !== null &&
        previous.running === true &&
        (previous.enabled !== result.view.enabled ||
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

    const current = view();
    const nextEnabled = enabled();
    const nextMode = mode();
    const savedRelay = viewRelayUrl(current);
    const savedOrigin = viewExternalOrigin(current);
    const savedPort = typeof current?.port === "number" ? current.port : DEFAULT_PORT;
    const savedProxies = current ? viewTrustedProxies(current) : DEFAULT_TRUSTED_PROXIES;

    let relayUrlValue = savedRelay;
    let originValue = savedOrigin;
    let portValue = savedPort;
    let proxiesValue = savedProxies;
    let token: string | undefined;

    if (nextMode === "relay") {
      const candidate = relayUrl().trim();
      if (nextEnabled) {
        if (!validRelayUrl(candidate)) {
          setRelayUrlError(t("desktop.remoteAccess.relayUrlError"));
          return;
        }
        const typed = relayToken().trim();
        if (!hasSavedToken() && typed === "") {
          setTokenError(t("desktop.remoteAccess.relayTokenError"));
          return;
        }
        relayUrlValue = new URL(candidate).origin;
        if (typed !== "") token = typed;
      } else if (validRelayUrl(candidate)) {
        relayUrlValue = new URL(candidate).origin;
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
          setAdvancedOpen(true);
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
    await submitConfig(config);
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
        setPairingError(t("desktop.remoteAccess.pairingFailed"));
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
              state={savedEnabled() ? "connected" : "idle"}
              label={t(
                savedEnabled() ? "desktop.remoteAccess.statusOn" : "desktop.remoteAccess.statusOff",
              )}
            />
          }
        />

        <form class="desktop__remote-form" onSubmit={(event) => void save(event)}>
          <CheckRow
            label={t("desktop.remoteAccess.enable")}
            note={t("desktop.remoteAccess.enableHint")}
            name="remote_access_enabled"
            checked={enabled()}
            status=""
            onChange={toggleEnabled}
          />

          <Show when={enabled() && securityHint()}>
            <div class="desktop__remote-security" role="note">
              <strong class="desktop__consent-title">
                {t("desktop.remoteAccess.security.title")}
              </strong>
              <p class="desktop__remote-note">{t("desktop.remoteAccess.security.text")}</p>
            </div>
          </Show>

          <Show when={enabled()}>
            <Show when={mode() === "relay"}>
              <div class="field">
                <label class="field__label" for={`${titleId}-relay-url`}>
                  {t("desktop.remoteAccess.relayUrl")}
                </label>
                <input
                  id={`${titleId}-relay-url`}
                  class="input mono"
                  name="remote_access_relay_url"
                  inputmode="url"
                  autocomplete="off"
                  autocapitalize="off"
                  spellcheck={false}
                  placeholder={t("desktop.remoteAccess.relayUrlPlaceholder")}
                  value={relayUrl()}
                  aria-invalid={relayUrlError() !== null ? "true" : "false"}
                  onInput={(event) => {
                    setRelayUrl(event.currentTarget.value);
                    setRelayUrlError(null);
                    setSaveError(null);
                  }}
                  onKeyDown={submitOnEnter}
                />
                <span class="field__hint">{t("desktop.remoteAccess.relayUrlHint")}</span>
                <Show when={relayUrlError()}>
                  {(message) => (
                    <p class="field__error" role="alert">
                      {message()}
                    </p>
                  )}
                </Show>
              </div>

              <div class="field">
                <label class="field__label" for={`${titleId}-relay-token`}>
                  {t("desktop.remoteAccess.relayToken")}
                </label>
                <input
                  id={`${titleId}-relay-token`}
                  class="input"
                  name="remote_access_relay_token"
                  type="password"
                  autocomplete="new-password"
                  spellcheck={false}
                  placeholder={
                    hasSavedToken() ? "" : t("desktop.remoteAccess.relayTokenPlaceholder")
                  }
                  value={relayToken()}
                  aria-invalid={tokenError() !== null ? "true" : "false"}
                  onInput={(event) => {
                    setRelayToken(event.currentTarget.value);
                    setTokenError(null);
                    setSaveError(null);
                  }}
                  onKeyDown={submitOnEnter}
                />
                <span class="field__hint">
                  {hasSavedToken()
                    ? t("desktop.remoteAccess.relayTokenSaved")
                    : t("desktop.remoteAccess.relayTokenHint")}
                </span>
                <Show when={tokenError()}>
                  {(message) => (
                    <p class="field__error" role="alert">
                      {message()}
                    </p>
                  )}
                </Show>
              </div>
            </Show>

            <details class="desktop__remote-proxy" data-mode={mode()} open={advancedOpen()}>
              {/* biome-ignore lint/a11y/noStaticElementInteractions: <summary> is the native disclosure control of <details>. */}
              <summary
                class="desktop__remote-disclosure"
                onClick={(event) => {
                  event.preventDefault();
                  setAdvancedOpen(!advancedOpen());
                }}
              >
                <Icon name="chevron-right" size="sm" />
                {mode() === "proxy"
                  ? t("desktop.remoteAccess.advancedProxyActive")
                  : t("desktop.remoteAccess.advancedProxy")}
              </summary>
              <div class="desktop__remote-advanced">
                <div class="desktop__remote-mode">
                  <span class="field__label">{t("desktop.remoteAccess.mode")}</span>
                  <SegmentedControl<RemoteAccessMode>
                    label={t("desktop.remoteAccess.mode")}
                    value={mode()}
                    items={[
                      { value: "relay", label: t("desktop.remoteAccess.mode.relay") },
                      { value: "proxy", label: t("desktop.remoteAccess.mode.proxy") },
                    ]}
                    onChange={selectMode}
                  />
                </div>
                <Show when={mode() === "proxy"}>
                  <div class="field">
                    <label class="field__label" for={`${titleId}-origin`}>
                      {t("desktop.remoteAccess.origin")}
                    </label>
                    <div class="desktop__origin-row">
                      <input
                        id={`${titleId}-origin`}
                        class="input mono"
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
                        <button
                          class="btn btn--quiet"
                          type="button"
                          disabled={testing() || saving()}
                          onClick={() => void testConnection()}
                        >
                          {testing()
                            ? t("desktop.remoteAccess.testing")
                            : t("desktop.remoteAccess.test")}
                        </button>
                      </Show>
                    </div>
                    <span class="field__hint">{t("desktop.remoteAccess.originHint")}</span>
                    <Show when={testMessage()}>
                      {(message) => (
                        <p
                          class={testFailed() ? "banner banner--error" : "desktop__remote-test-ok"}
                          role={testFailed() ? "alert" : "status"}
                        >
                          {message()}
                        </p>
                      )}
                    </Show>
                  </div>

                  <label class="field">
                    <span class="field__label">{t("desktop.remoteAccess.port")}</span>
                    <input
                      class="input mono"
                      name="remote_access_port"
                      inputmode="numeric"
                      maxlength={5}
                      aria-invalid={portError() !== null ? "true" : "false"}
                      value={port()}
                      onInput={(event) => {
                        setPort(event.currentTarget.value);
                        setPortError(null);
                      }}
                      onKeyDown={submitOnEnter}
                    />
                    <Show when={portError()}>
                      {(message) => (
                        <p class="field__error" role="alert">
                          {message()}
                        </p>
                      )}
                    </Show>
                  </label>

                  <CommandSnippet
                    command={loopback()}
                    description="desktop.remoteAccess.loopback"
                  />

                  <label class="field">
                    <span class="field__label">{t("desktop.remoteAccess.proxies")}</span>
                    <input
                      class="input mono"
                      name="remote_access_proxies"
                      spellcheck={false}
                      value={trustedProxies()}
                      onInput={(event) => setTrustedProxies(event.currentTarget.value)}
                      onKeyDown={submitOnEnter}
                    />
                    <span class="field__hint">{t("desktop.remoteAccess.proxiesHint")}</span>
                  </label>

                  <div class="desktop__remote-guide">
                    <p class="desktop__remote-hint">{t("desktop.remoteAccess.proxyGuide")}</p>
                    <CommandSnippet
                      command={tailscaleCommand()}
                      description="desktop.remoteAccess.tailscale"
                    />
                    <p class="desktop__remote-note">{t("desktop.remoteAccess.tailscaleNote")}</p>
                  </div>
                </Show>
              </div>
            </details>

            <div class="field">
              <Checkbox
                name="remote_access_prevent_sleep"
                checked={preventSleep()}
                onChange={setPreventSleep}
              >
                <span>{t("desktop.remoteAccess.preventSleep")}</span>
              </Checkbox>
              <Show when={view()?.quitOnClose === true}>
                <span class="field__hint">{t("desktop.remoteAccess.quitNote")}</span>
              </Show>
            </div>
          </Show>

          <Show when={saveError()}>
            {(message) => (
              <p class="banner banner--error" role="alert">
                {message()}
              </p>
            )}
          </Show>
          <Show when={saveWarning()}>
            {(message) => (
              <div class="banner" role="alert">
                <span class="banner__text">{message()}</span>
                <button
                  class="banner__retry"
                  type="button"
                  disabled={saving()}
                  onClick={() => void retrySave()}
                >
                  {saving() ? t("common.working") : t("common.retry")}
                </button>
              </div>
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
                <p class="desktop__relay-status" role="status">
                  {relayLatency() !== null
                    ? t("desktop.remoteAccess.relayConnectedLatency", {
                        latency: relayLatency() ?? 0,
                      })
                    : t("desktop.remoteAccess.relayConnected")}
                </p>
                <button
                  class="btn btn--primary desktop__remote-pairing"
                  type="button"
                  disabled={pairingBusy()}
                  onClick={() => void openPairing()}
                >
                  {pairingBusy() ? t("common.working") : t("desktop.remoteAccess.showPairing")}
                </button>
                <Show when={pairingError()}>
                  {(message) => (
                    <p class="banner banner--error" role="alert">
                      {message()}
                    </p>
                  )}
                </Show>
                <p class="desktop__remote-note">{t("desktop.remoteAccess.trustNote")}</p>
              </Show>
              <Show when={relayPanelState() === "auth_failed"}>
                <p class="banner banner--error" role="alert">
                  {t("desktop.remoteAccess.relayAuthFailed")}
                </p>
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

          <Show when={enabled() || savedEnabled()}>
            <div class="desktop__remote-actions">
              <Show when={dirty()}>
                <button
                  class="btn btn--quiet"
                  type="button"
                  disabled={saving()}
                  onClick={resetDraft}
                >
                  {t("desktop.remoteAccess.reset")}
                </button>
              </Show>
              <button
                class={
                  relayPanelState() === "connected" && relayPanel()
                    ? "btn btn--quiet"
                    : "btn btn--primary"
                }
                type="submit"
                disabled={saving()}
              >
                {saving() ? t("common.working") : t("desktop.remoteAccess.save")}
              </button>
            </div>
          </Show>
        </form>
      </section>
    </Show>
  );
}
