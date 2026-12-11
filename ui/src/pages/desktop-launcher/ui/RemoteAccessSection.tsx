import { createSignal, createUniqueId, onSettled, Show } from "solid-js";
import type {
  LauncherBridge,
  RemoteAccessConfig,
  RemoteAccessTest,
  RemoteAccessView,
} from "@/shared/desktop";
import { t } from "@/shared/i18n";
import CheckRow from "@/shared/ui/CheckRow";
import CommandSnippet from "@/shared/ui/CommandSnippet";
import Icon from "@/shared/ui/Icon";

const DEFAULT_PORT = 7337;
const PORT_MIN = 1024;
const PORT_MAX = 65535;
const DEFAULT_TRUSTED_PROXIES = "127.0.0.1,::1";
// The guide ships beside the app's docs; the trusted page cannot open a link
// across the `neha:` origin, so it names the path instead.
const DOCS_PATH = "docs/remote-access.md";

// What one failed probe says, in the reader's words.
const TEST_REASON_KEY = {
  invalid: "desktop.remoteAccess.test.invalid",
  tls: "desktop.remoteAccess.test.tls",
  host: "desktop.remoteAccess.test.host",
  timeout: "desktop.remoteAccess.test.timeout",
  unreachable: "desktop.remoteAccess.test.unreachable",
} as const;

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
  const [externalOrigin, setExternalOrigin] = createSignal("");
  const [port, setPort] = createSignal(String(DEFAULT_PORT));
  const [preventSleep, setPreventSleep] = createSignal(true);
  const [trustedProxies, setTrustedProxies] = createSignal(DEFAULT_TRUSTED_PROXIES);
  const [saving, setSaving] = createSignal(false);
  const [saveError, setSaveError] = createSignal<string | null>(null);
  const [saveWarning, setSaveWarning] = createSignal<string | null>(null);
  const [saveNote, setSaveNote] = createSignal<string | null>(null);
  const [portError, setPortError] = createSignal<string | null>(null);
  // The draft a warning left behind: "Try again" resubmits exactly these five
  // fields, which is how the shell retries an unchanged enabled Space.
  const [pendingRetry, setPendingRetry] = createSignal<RemoteAccessConfig | null>(null);
  const [testing, setTesting] = createSignal(false);
  const [testMessage, setTestMessage] = createSignal<string | null>(null);
  const [testFailed, setTestFailed] = createSignal(false);
  const [securityHint, setSecurityHint] = createSignal(false);
  const [tunnelOpen, setTunnelOpen] = createSignal(false);
  const [advancedOpen, setAdvancedOpen] = createSignal(false);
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
  // The commands keep a usable address while the reader edits the field.
  const commandPort = () => parsedPort() ?? DEFAULT_PORT;
  const loopback = () => `http://127.0.0.1:${commandPort()}`;
  const tailscaleCommand = () => `tailscale serve --bg --https=443 ${loopback()}`;
  const sshCommand = () =>
    `ssh -N -T -o ExitOnForwardFailure=yes -o ServerAliveInterval=30 -R 127.0.0.1:${commandPort()}:127.0.0.1:${commandPort()} <user>@<host>`;
  const cloudflaredCommand = () => `cloudflared tunnel --url ${loopback()}`;

  const savedEnabled = () => view()?.enabled === true;
  // Show the disable-confirm bar when turning an active config off, or the full
  // configuration form whenever the switch is on.
  const dirty = () => {
    const current = view();
    if (!current) return enabled();
    const savedProxies =
      typeof (current as { trustedProxies?: unknown }).trustedProxies === "string"
        ? current.trustedProxies
        : DEFAULT_TRUSTED_PROXIES;
    return (
      enabled() !== current.enabled ||
      externalOrigin().trim() !== current.externalOrigin ||
      port().trim() !== String(current.port) ||
      preventSleep() !== current.preventSleep ||
      trustedProxies().trim() !== savedProxies
    );
  };

  function apply(next: RemoteAccessView): void {
    setView(next);
    setEnabled(next.enabled);
    setExternalOrigin(next.externalOrigin);
    setPort(String(next.port));
    setPreventSleep(next.preventSleep);
    // A list the shell returns is rendered verbatim, including the explicit
    // empty list that trusts no proxy. The default only stands in when a
    // shell omits the field.
    const proxies = (next as { trustedProxies?: unknown }).trustedProxies;
    const resolvedProxies = typeof proxies === "string" ? proxies : DEFAULT_TRUSTED_PROXIES;
    setTrustedProxies(resolvedProxies);
    setPortError(null);
    // Reveal custom network settings automatically when non-default values are saved.
    if (next.port !== DEFAULT_PORT || resolvedProxies !== DEFAULT_TRUSTED_PROXIES) {
      setAdvancedOpen(true);
    }
    props.onStatusChange?.(next);
  }

  function resetDraft(): void {
    const current = view();
    if (current) {
      apply(current);
    } else {
      setEnabled(false);
      setExternalOrigin("");
      setPort(String(DEFAULT_PORT));
      setPreventSleep(true);
      setTrustedProxies(DEFAULT_TRUSTED_PROXIES);
      setPortError(null);
    }
    setSaveError(null);
    setSaveWarning(null);
    setSaveNote(null);
    setTestMessage(null);
    setSecurityHint(false);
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
    if (!next) {
      setSecurityHint(false);
      setPortError(null);
      return;
    }
    // Turning it on for the first time warns once that the account is now
    // reachable from outside this computer.
    if (!savedEnabled()) setSecurityHint(true);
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
      // The note follows the shell's own restart rule: an on/off change, or a
      // change to what a running, enabled Space listens on. A draft saved while
      // Remote Access is off (or only the sleep setting changed) restarts
      // nothing.
      const restart =
        previous !== null &&
        previous.running === true &&
        (previous.enabled !== result.view.enabled ||
          (result.view.enabled &&
            (previous.externalOrigin !== result.view.externalOrigin ||
              previous.port !== result.view.port ||
              previous.trustedProxies !== result.view.trustedProxies)));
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
    let portValue: number;
    if (enabled()) {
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
      // Disabling Remote Access never fails on a hidden draft port: fall back
      // to the saved port so turning Remote Access off always succeeds.
      portValue = parsedPort() ?? view()?.port ?? DEFAULT_PORT;
    }
    setPortError(null);
    await submitConfig({
      enabled: enabled(),
      externalOrigin: externalOrigin().trim(),
      port: portValue,
      preventSleep: preventSleep(),
      trustedProxies: trustedProxies().trim(),
    });
  }

  // "Try again" resubmits the draft the warning left behind rather than reading
  // the editable fields, so the shell sees the same five settings it saved.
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

  return (
    <Show
      when={
        props.launcher.remoteAccess !== undefined && props.launcher.setRemoteAccess !== undefined
      }
    >
      <section class="desktop__remote-access" ref={section} aria-labelledby={titleId}>
        <div class="desktop__remote-head">
          <Show when={props.onBack}>
            {(goBack) => (
              <button class="desktop__back" type="button" onClick={() => goBack()()}>
                <Icon name="chevron-left" size="sm" />
                <span>{t("desktop.remoteAccess.back")}</span>
              </button>
            )}
          </Show>
          <div class="desktop__remote-title-row">
            <h2 class="desktop__remote-title" id={titleId} tabindex="-1" ref={title}>
              {t("desktop.remoteAccess.title")}
            </h2>
            <span class={`badge${savedEnabled() ? " badge--default" : ""}`}>
              {t(
                savedEnabled() ? "desktop.remoteAccess.statusOn" : "desktop.remoteAccess.statusOff",
              )}
            </span>
          </div>
        </div>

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
                    {testing() ? t("desktop.remoteAccess.testing") : t("desktop.remoteAccess.test")}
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

            <div class="field">
              <label class="check">
                <input
                  type="checkbox"
                  name="remote_access_prevent_sleep"
                  checked={preventSleep()}
                  onChange={(event) => setPreventSleep(event.currentTarget.checked)}
                />
                <span>{t("desktop.remoteAccess.preventSleep")}</span>
              </label>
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

          <Show when={enabled()}>
            <div class="desktop__disclosures">
              <button
                class="desktop__tunnel-toggle"
                type="button"
                aria-expanded={advancedOpen() ? "true" : "false"}
                onClick={() => setAdvancedOpen(!advancedOpen())}
              >
                <Icon name={advancedOpen() ? "chevron-down" : "chevron-right"} size="sm" />
                {t("desktop.remoteAccess.advanced")}
              </button>
              <Show when={advancedOpen()}>
                <div class="desktop__remote-advanced">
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
                </div>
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
              <button class="btn btn--primary" type="submit" disabled={saving()}>
                {saving() ? t("common.working") : t("desktop.remoteAccess.save")}
              </button>
            </div>
          </Show>
        </form>

        <div class="desktop__remote-guide">
          <button
            class="desktop__tunnel-toggle"
            type="button"
            aria-expanded={tunnelOpen() ? "true" : "false"}
            onClick={() => setTunnelOpen(!tunnelOpen())}
          >
            <Icon name={tunnelOpen() ? "chevron-down" : "chevron-right"} size="sm" />
            {t("desktop.remoteAccess.tunnel")}
          </button>
          <Show when={tunnelOpen()}>
            <div class="desktop__tunnel">
              <p class="desktop__remote-hint">{t("desktop.remoteAccess.tunnelHint")}</p>
              <CommandSnippet
                command={tailscaleCommand()}
                description="desktop.remoteAccess.tailscale"
              />
              <p class="desktop__remote-note">{t("desktop.remoteAccess.tailscaleNote")}</p>
              <CommandSnippet command={sshCommand()} description="desktop.remoteAccess.ssh" />
              <p class="desktop__remote-note">{t("desktop.remoteAccess.sshNote")}</p>
              <CommandSnippet
                command={cloudflaredCommand()}
                description="desktop.remoteAccess.cloudflared"
              />
              <p class="desktop__remote-note">{t("desktop.remoteAccess.cloudflaredNote")}</p>
            </div>
          </Show>
          <p class="desktop__remote-note desktop__remote-docs">
            {t("desktop.remoteAccess.docs", { path: DOCS_PATH })}
          </p>
        </div>
      </section>
    </Show>
  );
}
