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
  // The shell opened this page for Remote Access; bring the section into view.
  highlighted?: boolean;
}

// The Local Space's Remote Access settings. Only the desktop shell can change
// them: the bridge hides this section when the shell predates the feature, and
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
    setTrustedProxies(typeof proxies === "string" ? proxies : DEFAULT_TRUSTED_PROXIES);
    setPortError(null);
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

  // The shell's menu entry opens this page with `?remote-access=1`: the section
  // is the destination, so it comes into view and takes the keyboard.
  onSettled(() => {
    void load().finally(() => {
      if (!props.highlighted) return;
      queueMicrotask(() => {
        section?.scrollIntoView?.({ block: "start" });
        title?.focus();
      });
    });
  });

  function toggleEnabled(next: boolean): void {
    setEnabled(next);
    setSaveNote(null);
    // Turning it on for the first time warns once that the account is now
    // reachable from outside this computer.
    if (next) setSecurityHint(true);
  }

  async function submitConfig(config: RemoteAccessConfig): Promise<void> {
    const write = props.launcher.setRemoteAccess;
    if (!write || saving()) return;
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
      const previous = view();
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
      // The shell restarts a running Local Space when the network settings it
      // listens on change. A view that came back stopped says the same thing.
      const restart =
        previous?.running === true &&
        (result.view.running === false ||
          previous.enabled !== result.view.enabled ||
          previous.externalOrigin !== result.view.externalOrigin ||
          previous.port !== result.view.port ||
          previous.trustedProxies !== result.view.trustedProxies);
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
    const portValue = parsedPort();
    if (portValue === null) {
      // The draft stays as typed; an incomplete or out-of-range port never
      // reaches the shell.
      setPortError(t("desktop.remoteAccess.portError"));
      return;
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
        <h3 class="desktop__remote-title" id={titleId} tabindex="-1" ref={title}>
          {t("desktop.remoteAccess.title")}
        </h3>
        <p class="desktop__remote-hint">{t("desktop.remoteAccess.enableHint")}</p>

        <CheckRow
          label={t("desktop.remoteAccess.enable")}
          name="remote_access_enabled"
          checked={enabled()}
          status=""
          onChange={toggleEnabled}
        />

        <Show when={securityHint() && enabled()}>
          <div class="desktop__remote-security" role="note">
            <span class="desktop__consent-title">{t("desktop.remoteAccess.security.title")}</span>
            <span class="desktop__consent-text">{t("desktop.remoteAccess.security.text")}</span>
          </div>
        </Show>

        <form class="form desktop__remote-form" onSubmit={(event) => void save(event)}>
          <label class="field">
            <span class="field__label">{t("desktop.remoteAccess.origin")}</span>
            <input
              class="input"
              name="remote_access_origin"
              inputmode="url"
              autocomplete="url"
              spellcheck={false}
              placeholder={t("desktop.remoteAccess.originPlaceholder")}
              value={externalOrigin()}
              onInput={(event) => setExternalOrigin(event.currentTarget.value)}
            />
            <span class="field__hint">{t("desktop.remoteAccess.originHint")}</span>
          </label>

          <div class="desktop__remote-actions">
            <Show when={props.launcher.testRemoteAccess !== undefined}>
              <button
                class="btn btn--quiet"
                type="button"
                disabled={testing()}
                onClick={() => void testConnection()}
              >
                {testing() ? t("desktop.remoteAccess.testing") : t("desktop.remoteAccess.test")}
              </button>
            </Show>
            <button class="btn btn--primary" type="submit" disabled={saving()}>
              {saving() ? t("common.working") : t("desktop.remoteAccess.save")}
            </button>
          </div>

          <Show when={testMessage()}>
            {(message) => (
              <p
                class={testFailed() ? "banner banner--error" : "desktop__remote-note"}
                role={testFailed() ? "alert" : "status"}
              >
                {message()}
              </p>
            )}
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
            />
            <Show when={portError()}>
              {(message) => (
                <p class="field__error" role="alert">
                  {message()}
                </p>
              )}
            </Show>
          </label>
          <CommandSnippet command={loopback()} description="desktop.remoteAccess.loopback" />

          <CheckRow
            label={t("desktop.remoteAccess.preventSleep")}
            name="remote_access_prevent_sleep"
            checked={preventSleep()}
            status=""
            onChange={setPreventSleep}
          />
        </form>

        <p class="desktop__remote-note">{t("desktop.remoteAccess.quitNote")}</p>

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
          <label class="field desktop__remote-advanced">
            <span class="field__label">{t("desktop.remoteAccess.proxies")}</span>
            <input
              class="input mono"
              name="remote_access_proxies"
              spellcheck={false}
              value={trustedProxies()}
              onInput={(event) => setTrustedProxies(event.currentTarget.value)}
            />
            <span class="field__hint">{t("desktop.remoteAccess.proxiesHint")}</span>
          </label>
        </Show>

        <p class="desktop__remote-note">{t("desktop.remoteAccess.docs", { path: DOCS_PATH })}</p>
      </section>
    </Show>
  );
}
