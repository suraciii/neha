import { createEffect, createSignal, onCleanup, onSettled, Show } from "solid-js";
import { api, type ConnectPairResponse, type DeploymentConfig } from "@/shared/api";
import { formatDeviceCode, normalizeDeviceCode } from "@/shared/authentication";
import { localSpacePage, spacePageBridge } from "@/shared/desktop";
import { t } from "@/shared/i18n";
import { connectRateLimited, connectRequestGone } from "@/shared/lib/browser";
import Banner from "@/shared/ui/Banner";
import Button from "@/shared/ui/Button";
import DialogShell from "@/shared/ui/DialogShell";
import Disclosure from "@/shared/ui/Disclosure";
import { Field, Input } from "@/shared/ui/Field";
import VerificationCode from "@/shared/ui/VerificationCode";
import QrCode from "./QrCode";

type PairState = "opening" | "idle" | "waiting" | "approved" | "denied" | "expired" | "failed";

const POLL_MS = 2_000;
// The phone's code is eight characters, with or without the hyphen a terminal
// prints between them.
const CODE_LENGTH = 8;

function codeReady(value: string): boolean {
  return normalizeDeviceCode(value).replace(/-/g, "").length === CODE_LENGTH;
}

// Settings -> Personal -> Account: the computer's half of a Browser connect.
//
// The server says which Deployments can name a connect origin: a Local Space
// with an external origin, or a Hosted single-Space Deployment. The section is
// hidden otherwise; a Local Space without an origin says how to turn it on. A
// dialog's QR link carries a one-time nonce to the phone, and that nonce lives
// only in the dialog's memory.
export default function PhoneConnectSection(props: {
  deployment: DeploymentConfig | null;
  // The shell's "Connect phone…" request: open the dialog directly, whether the
  // request arrives before this pane mounts or while it is already open.
  autoOpen?: boolean;
  // The Settings pane opens the pairing in place as a subview instead of a
  // second dialog: it owns the open state and draws the subview's head. Omitted
  // (the Console page and the standalone tests) keeps the modal dialog.
  inline?: boolean;
  open?: boolean;
  onOpenChange?: (open: boolean) => void;
}) {
  const [localOpen, setLocalOpen] = createSignal(false);
  const open = () => props.open ?? localOpen();
  const setOpen = (next: boolean) => {
    if (props.onOpenChange !== undefined) props.onOpenChange(next);
    else setLocalOpen(next);
  };
  createEffect(
    () => props.autoOpen === true,
    (wanted) => {
      if (wanted) setOpen(true);
    },
  );
  const local = () => props.deployment?.deployment_mode === "local";
  const localSingle = () => local() && props.deployment?.address_mode === "single_origin";
  // The server says whether it can name a connect origin: a Local Space with
  // an external origin, or a Hosted single-Space deployment. The client only
  // shows the entry it can complete.
  const available = () => props.deployment?.connect_enabled === true;
  // A self-hosted direct Space without a web origin still lets the Neha app
  // pair over the encrypted tunnel. Older servers omit the field.
  const directAvailable = () => props.deployment?.direct_access === true;
  // Only the Local Space on this computer can open the shell's Remote Access
  // settings. A Space hosted on another computer has no desktop page to open,
  // so the button would click with no effect.
  const canOpenRemoteAccess = () =>
    localSpacePage() && typeof spacePageBridge()?.spaceOpenRemoteAccess === "function";

  async function openRemoteAccess(): Promise<void> {
    const bridge = spacePageBridge();
    const open = bridge?.spaceOpenRemoteAccess;
    if (typeof open !== "function") return;
    try {
      await open.call(bridge);
    } catch {
      // An older shell that cannot open the view leaves the note readable.
    }
  }

  return (
    <Show when={available() || localSingle()}>
      <Show
        when={available()}
        fallback={
          <Disclosure
            class="settings-account__device"
            summary={
              <>
                <span>{t("settings.account.phone.title")}</span>
                <span class="host__muted">{t("settings.account.phone.disabled")}</span>
              </>
            }
          >
            <div class="settings-account__device-body">
              <Show when={directAvailable()}>
                <DirectConnectPanel />
              </Show>
              <Show
                when={canOpenRemoteAccess()}
                fallback={
                  <p class="panel__note">
                    {t("settings.account.phone.off", {
                      domainCommand: "neha serve --domain <host>",
                      relayCommand: "neha serve --relay <url>",
                    })}
                  </p>
                }
              >
                <p class="panel__note">{t("settings.account.phone.offDesktop")}</p>
                <div class="invite__actions">
                  <Button variant="quiet" onClick={() => void openRemoteAccess()}>
                    {t("settings.account.phone.openRemoteAccess")}
                  </Button>
                </div>
              </Show>
            </div>
          </Disclosure>
        }
      >
        <Show
          when={props.inline === true && open()}
          fallback={
            <div class="settings-account__device">
              <div class="row">
                <span class="row__text">
                  <span class="row__name">{t("settings.account.phone.title")}</span>
                  <span class="row__meta">{t("settings.account.phone.note")}</span>
                </span>
                <div class="row__actions">
                  <Button variant="quiet" data-phone-connect-open="" onClick={() => setOpen(true)}>
                    {t("settings.account.phone.open")}
                  </Button>
                </div>
              </div>
              <Show when={props.inline !== true && open()}>
                <PhoneConnectView direct={directAvailable()} onClose={() => setOpen(false)} />
              </Show>
            </div>
          }
        >
          <PhoneConnectView inline direct={directAvailable()} onClose={() => setOpen(false)} />
        </Show>
      </Show>
    </Show>
  );
}

function DirectConnectPanel() {
  const [code, setCode] = createSignal<string | null>(null);
  const [failed, setFailed] = createSignal(false);
  const [busy, setBusy] = createSignal(false);
  async function create(): Promise<void> {
    if (busy()) return;
    setBusy(true);
    setFailed(false);
    try {
      const answer = await api.directPair(false);
      if (answer.code) setCode(answer.code);
    } catch {
      setFailed(true);
    } finally {
      setBusy(false);
    }
  }
  return (
    <div class="phone-connect__qr">
      <p class="panel__note">{t("settings.account.phone.directHint")}</p>
      <Show
        when={code()}
        fallback={
          <>
            <div class="invite__actions">
              <Button variant="quiet" disabled={busy()} onClick={() => void create()}>
                {busy() ? t("common.working") : t("settings.account.phone.directAction")}
              </Button>
            </div>
            <Show when={failed()}>
              <p class="panel__note" role="alert">
                {t("settings.account.phone.directFailed")}
              </p>
            </Show>
          </>
        }
      >
        {(value) => (
          <>
            <QrCode value={value()} label={t("settings.account.phone.directQr")} />
            <code class="invite__link mono">{value()}</code>
          </>
        )}
      </Show>
    </div>
  );
}

function PhoneConnectView(props: { inline?: boolean; direct?: boolean; onClose: () => void }) {
  const [state, setState] = createSignal<PairState>("opening");
  const [pair, setPair] = createSignal<ConnectPairResponse | null>(null);
  const [waiting, setWaiting] = createSignal<{ code: string; client: string } | null>(null);
  const [manual, setManual] = createSignal("");
  const [manualPreview, setManualPreview] = createSignal<{ client: string; code: string } | null>(
    null,
  );
  const [manualBusy, setManualBusy] = createSignal(false);
  const [manualError, setManualError] = createSignal<string | null>(null);
  const [busy, setBusy] = createSignal(false);
  const [error, setError] = createSignal<string | null>(null);
  let timer: ReturnType<typeof setTimeout> | undefined;
  // One generation covers the pairing request and its poll timer: "New code"
  // and closing the dialog both bump it, so an older answer cannot land.
  let generation = 0;
  let polling = false;
  let disposed = false;

  function clearTimer(): void {
    if (timer !== undefined) {
      clearTimeout(timer);
      timer = undefined;
    }
  }

  function schedulePoll(run: number): void {
    clearTimer();
    timer = setTimeout(() => {
      timer = undefined;
      if (disposed || run !== generation) return;
      void poll(run);
    }, POLL_MS);
  }

  async function poll(run: number): Promise<void> {
    if (disposed || run !== generation) return;
    if (polling) {
      // An older generation's read still holds the wire. Keep this generation's
      // timer alive rather than dropping it: once the old read settles, the
      // current pairing still has a next poll to run.
      schedulePoll(run);
      return;
    }
    const current = pair();
    if (current === null) return;
    polling = true;
    try {
      const answer = await api.connectPairState(current.nonce);
      if (disposed || run !== generation) return;
      if (answer.state === "approved") {
        clearTimer();
        setState("approved");
        return;
      }
      if (answer.state === "denied") {
        clearTimer();
        setState("denied");
        return;
      }
      if (answer.state === "expired") {
        clearTimer();
        setState("expired");
        return;
      }
      if (answer.state === "waiting") {
        setWaiting({ code: answer.code ?? "", client: answer.client ?? "" });
        setState("waiting");
      } else {
        setState("idle");
      }
      schedulePoll(run);
    } catch (reason) {
      if (disposed || run !== generation) return;
      clearTimer();
      if (connectRequestGone(reason)) {
        setState("expired");
        return;
      }
      setState("failed");
      setError(
        connectRateLimited(reason) ? t("connect.tooMany") : t("settings.account.phone.failed"),
      );
    } finally {
      polling = false;
    }
  }

  async function createPair(): Promise<void> {
    clearTimer();
    const run = ++generation;
    setPair(null);
    setWaiting(null);
    setError(null);
    setState("opening");
    try {
      const answer = await api.connectPair();
      if (disposed || run !== generation) return;
      let connectUrl = answer.connect_url;
      if (props.direct === true) {
        try {
          const direct = await api.directPair(false);
          if (direct.code) connectUrl = `${connectUrl}#p2p=${direct.code}`;
        } catch {
          // A server without direct access still answers the web pairing.
        }
      }
      setPair({ ...answer, connect_url: connectUrl });
      setState("idle");
      schedulePoll(run);
    } catch (reason) {
      if (disposed || run !== generation) return;
      setState("failed");
      setError(
        connectRateLimited(reason) ? t("connect.tooMany") : t("settings.account.phone.failed"),
      );
    }
  }

  async function decide(approve: boolean, code: string): Promise<void> {
    if (busy()) return;
    const normalized = normalizeDeviceCode(code);
    if (!codeReady(normalized)) return;
    setBusy(true);
    setError(null);
    try {
      if (approve) await api.deviceApprove(normalized);
      else await api.deviceDeny(normalized);
      if (disposed) return;
      clearTimer();
      generation += 1;
      setState(approve ? "approved" : "denied");
    } catch (reason) {
      if (disposed) return;
      if (connectRequestGone(reason)) {
        clearTimer();
        setState("expired");
        return;
      }
      setError(
        connectRateLimited(reason) ? t("connect.tooMany") : t("settings.account.phone.failed"),
      );
    } finally {
      setBusy(false);
    }
  }

  function cancelManual(): void {
    setManualPreview(null);
    setManualError(null);
  }

  // A typed code is not yet a known phone: read who it belongs to before the
  // second press can approve it, so the reader sees the device they are
  // admitting rather than an opaque string.
  async function lookUpManual(): Promise<void> {
    if (busy() || manualBusy()) return;
    const normalized = normalizeDeviceCode(manual());
    if (!codeReady(normalized)) return;
    setManualBusy(true);
    setManualError(null);
    try {
      const preview = await api.devicePreview(normalized);
      if (disposed) return;
      setManualPreview({ client: preview.client, code: normalized });
    } catch (reason) {
      if (disposed) return;
      setManualError(
        connectRequestGone(reason)
          ? t("settings.account.phone.invalid")
          : t("settings.account.phone.failed"),
      );
    } finally {
      setManualBusy(false);
    }
  }

  async function approveManual(): Promise<void> {
    const preview = manualPreview();
    if (preview === null || busy()) return;
    const normalized = normalizeDeviceCode(preview.code);
    if (!codeReady(normalized)) return;
    setBusy(true);
    setManualError(null);
    try {
      await api.deviceApprove(normalized);
      if (disposed) return;
      // The manual approval is the one deed that ends this dialog's wait: the
      // scanned request, if any, is moot now.
      clearTimer();
      generation += 1;
      setState("approved");
      setManual("");
      setManualPreview(null);
    } catch (reason) {
      if (disposed) return;
      // A typed code can expire after its preview while a scanned request is
      // still waiting. This failure speaks for the typed code alone: the QR's
      // state and its poll timer stay untouched.
      setManualPreview(null);
      setManualError(
        connectRequestGone(reason)
          ? t("settings.account.phone.invalid")
          : connectRateLimited(reason)
            ? t("connect.tooMany")
            : t("settings.account.phone.failed"),
      );
    } finally {
      setBusy(false);
    }
  }

  onSettled(() => {
    void createPair();
    // A pane subview takes the keyboard when it replaces the row that opened
    // it; the modal shell focuses its own panel.
    if (props.inline) page?.focus({ preventScroll: true });
  });

  onCleanup(() => {
    disposed = true;
    generation += 1;
    clearTimer();
  });

  // The typed-code path stays reachable in both the QR state and while a
  // scanned request waits, because a phone that opened /connect without the
  // nonce still shows a code the reader can type here. A lookup names the
  // device; only a second press approves it.
  const manualEntry = () => (
    <div class="phone-connect__manual">
      <Show
        when={manualPreview()}
        fallback={
          <>
            <Field label={t("settings.account.phone.manual")}>
              <Input
                class="mono"
                name="phone_connect_code"
                autocomplete="one-time-code"
                autocapitalize="characters"
                spellcheck={false}
                maxlength={9}
                placeholder={t("settings.account.phone.manualPlaceholder")}
                value={manual()}
                onInput={(event) => {
                  setManual(event.currentTarget.value);
                  setManualError(null);
                }}
                onKeyDown={(event) => {
                  if (event.key !== "Enter") return;
                  event.preventDefault();
                  void lookUpManual();
                }}
              />
            </Field>
            <div class="invite__actions">
              <Button
                variant="quiet"
                disabled={manualBusy() || busy() || !codeReady(manual())}
                onClick={() => void lookUpManual()}
              >
                {manualBusy() ? t("common.working") : t("settings.account.phone.lookup")}
              </Button>
            </div>
          </>
        }
      >
        {(preview) => (
          <>
            <p class="panel__note" role="status">
              {t("settings.account.phone.preview", { client: preview().client })}
            </p>
            <VerificationCode
              class="phone-connect__code"
              code={formatDeviceCode(preview().code)}
              copyLabel={t("device.code.copy")}
              copiedLabel={t("device.code.copied")}
              failedLabel={t("device.code.copyFailed")}
            />
            <div class="invite__actions">
              <Button variant="quiet" disabled={busy()} onClick={cancelManual}>
                {t("common.cancel")}
              </Button>
              <Button variant="primary" disabled={busy()} onClick={() => void approveManual()}>
                {t("settings.account.phone.manualApprove")}
              </Button>
            </div>
          </>
        )}
      </Show>
      <Show when={manualError()}>{(message) => <Banner tone="error">{message()}</Banner>}</Show>
    </div>
  );

  let page: HTMLDivElement | undefined;

  const body = (
    <div class="panel__form" aria-busy={busy() ? "true" : "false"}>
      <Show when={state() === "opening"}>
        <p class="panel__note" role="status">
          {t("settings.account.phone.opening")}
        </p>
      </Show>

      <Show when={state() === "idle" && pair()}>
        {(answer) => (
          <>
            <div class="phone-connect__qr">
              <p class="panel__note">{t("settings.account.phone.scan")}</p>
              <QrCode value={answer().connect_url} label={t("settings.account.phone.qr")} />
            </div>
            <Disclosure
              class="phone-connect__fallback"
              title={t("settings.account.phone.cantScan")}
            >
              <div class="phone-connect__fallback-body">
                <div class="field">
                  <span class="field__label">{t("settings.account.phone.url")}</span>
                  <code class="invite__link mono">{answer().connect_url}</code>
                </div>
                {manualEntry()}
              </div>
            </Disclosure>
          </>
        )}
      </Show>

      <Show when={state() === "waiting" && waiting()}>
        {(entry) => (
          <>
            <p class="panel__note" role="status">
              {t("settings.account.phone.waiting", { client: entry().client })}
            </p>
            <VerificationCode
              class="phone-connect__code"
              code={formatDeviceCode(entry().code)}
              copyLabel={t("device.code.copy")}
              copiedLabel={t("device.code.copied")}
              failedLabel={t("device.code.copyFailed")}
            />
            <div class="invite__actions">
              <Button
                variant="quiet"
                disabled={busy()}
                onClick={() => void decide(false, entry().code)}
              >
                {t("settings.account.phone.deny")}
              </Button>
              <Button
                variant="primary"
                disabled={busy()}
                onClick={() => void decide(true, entry().code)}
              >
                {t("settings.account.phone.approve")}
              </Button>
            </div>
            {manualEntry()}
          </>
        )}
      </Show>

      <Show when={state() === "approved"}>
        <p class="panel__note" role="status">
          {t("settings.account.phone.approved")}
        </p>
        <p class="panel__note">{t("settings.account.phone.approved.hint")}</p>
      </Show>

      <Show when={state() === "denied"}>
        <p class="panel__note" role="status">
          {t("settings.account.phone.denied")}
        </p>
        <p class="panel__note">{t("settings.account.phone.denied.hint")}</p>
        <div class="invite__actions">
          <Button variant="primary" onClick={() => void createPair()}>
            {t("settings.account.phone.newCode")}
          </Button>
        </div>
      </Show>

      <Show when={state() === "expired"}>
        <p class="panel__note" role="status">
          {t("settings.account.phone.expired")}
        </p>
        <p class="panel__note">{t("settings.account.phone.expired.hint")}</p>
        <div class="invite__actions">
          <Button variant="primary" onClick={() => void createPair()}>
            {t("settings.account.phone.newCode")}
          </Button>
        </div>
      </Show>

      <Show when={state() === "failed"}>
        <Show when={error()}>{(message) => <Banner tone="error">{message()}</Banner>}</Show>
        <div class="invite__actions">
          <Button variant="primary" onClick={() => void createPair()}>
            {t("settings.account.phone.newCode")}
          </Button>
        </div>
      </Show>

      <Show when={state() === "waiting" || state() === "idle"}>
        <Show when={error()}>{(message) => <Banner tone="error">{message()}</Banner>}</Show>
      </Show>
    </div>
  );

  if (props.inline) {
    return (
      <div
        class="phone-connect-page"
        tabindex={-1}
        ref={(element) => {
          page = element;
        }}
      >
        {body}
      </div>
    );
  }
  return (
    <DialogShell
      title={t("settings.account.phone.title")}
      closeLabel={t("settings.account.phone.close")}
      onClose={props.onClose}
    >
      {body}
    </DialogShell>
  );
}
