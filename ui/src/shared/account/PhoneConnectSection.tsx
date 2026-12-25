import type { JSX } from "@solidjs/web";
import { createEffect, createMemo, createSignal, onCleanup, onSettled, Show } from "solid-js";
import { api, type ConnectPairResponse, type DeploymentConfig } from "@/shared/api";
import { formatDeviceCode, normalizeDeviceCode } from "@/shared/authentication";
import { appDownloadStateFrom, resolveAppConnectability } from "@/shared/client-apps";
import { localSpacePage, spacePageBridge } from "@/shared/desktop";
import { t } from "@/shared/i18n";
import { connectRateLimited, connectRequestGone } from "@/shared/lib/browser";
import Banner from "@/shared/ui/Banner";
import Button from "@/shared/ui/Button";
import CopyableValue from "@/shared/ui/CopyableValue";
import DialogShell from "@/shared/ui/DialogShell";
import Disclosure from "@/shared/ui/Disclosure";
import { Field, Input } from "@/shared/ui/Field";
import VerificationCode from "@/shared/ui/VerificationCode";
import QrCode from "./QrCode";

type PairState = "opening" | "idle" | "waiting" | "approved" | "denied" | "expired" | "failed";
type DirectState = "opening" | "waiting" | "paired" | "expired" | "failed";

const POLL_MS = 2_000;
// The phone's code is eight characters, with or without the hyphen a terminal
// prints between them.
const CODE_LENGTH = 8;

function codeReady(value: string): boolean {
  return normalizeDeviceCode(value).replace(/-/g, "").length === CODE_LENGTH;
}

// How long a direct code stays usable, in whole minutes, never less than one.
function directCodeMinutes(expiresIn: number): number {
  return Math.max(1, Math.ceil(expiresIn / 60));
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
  // Opens Settings → Channels instead of pairing the Neha phone app.
  onOpenChannels?: () => void;
}) {
  const [localOpen, setLocalOpen] = createSignal(false);
  const open = () => props.open ?? localOpen();
  const setOpen = (next: boolean) => {
    if (props.onOpenChange !== undefined) props.onOpenChange(next);
    else setLocalOpen(next);
  };
  function openChannels(): void {
    setOpen(false);
    props.onOpenChannels?.();
  }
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
  // Either way completes a pairing, so either keeps the normal row; only a
  // Space with neither falls back to the guidance fold.
  const canConnect = () => available() || directAvailable();
  // The Android installer a phone can reach from here: the compact download
  // redirect, or the file itself. The same reachability rule the Get the app
  // dialog applies decides it, so a phone is never handed a loopback address.
  const androidDownload = createMemo(() => {
    const deployment = props.deployment;
    if (deployment === null) return null;
    return resolveAppConnectability({
      deployment,
      downloads: appDownloadStateFrom(deployment),
      location: {
        origin: window.location.origin,
        protocol: window.location.protocol,
        hostname: window.location.hostname,
      },
      standalone: false,
    }).androidQrTarget;
  });
  // Direct access without a web address: the one-time direct code is the whole
  // pairing, with no web link and no eight-character approval.
  const directOnly = () => directAvailable() && !available();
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
    <Show when={canConnect() || localSingle()}>
      <Show
        when={canConnect()}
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
              <Show when={props.onOpenChannels}>
                <div class="invite__actions">
                  <Button variant="link" onClick={openChannels}>
                    {t("channels.openChat")}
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
                  <span class="row__meta">
                    {t(
                      directOnly()
                        ? "settings.account.phone.directNote"
                        : "settings.account.phone.note",
                    )}
                  </span>
                </span>
                <div class="row__actions">
                  <Button variant="quiet" data-phone-connect-open="" onClick={() => setOpen(true)}>
                    {t("settings.account.phone.open")}
                  </Button>
                </div>
              </div>
              <Show when={props.inline !== true && open()}>
                <ConnectView
                  directOnly={directOnly()}
                  direct={directAvailable()}
                  androidDownload={androidDownload()}
                  onClose={() => setOpen(false)}
                  onOpenRemoteAccess={canOpenRemoteAccess() ? openRemoteAccess : undefined}
                  onOpenChannels={props.onOpenChannels ? openChannels : undefined}
                />
              </Show>
            </div>
          }
        >
          <ConnectView
            inline
            directOnly={directOnly()}
            direct={directAvailable()}
            androidDownload={androidDownload()}
            onClose={() => setOpen(false)}
            onOpenRemoteAccess={canOpenRemoteAccess() ? openRemoteAccess : undefined}
            onOpenChannels={props.onOpenChannels ? openChannels : undefined}
          />
        </Show>
      </Show>
    </Show>
  );
}

// The pairing the row opens: a Space with direct access and no web address
// pairs through its one-time direct code alone; every other Space keeps the
// web QR, with the direct code appended to its link when direct access exists.
function ConnectView(props: {
  inline?: boolean;
  directOnly: boolean;
  direct: boolean;
  // The Android installer address a phone can reach, when the Deployment
  // serves one; null keeps the view without the installer fold.
  androidDownload: string | null;
  onClose: () => void;
  onOpenRemoteAccess?: () => void;
  onOpenChannels?: () => void;
}) {
  return (
    <Show
      when={props.directOnly}
      fallback={
        <PhoneConnectView
          inline={props.inline}
          direct={props.direct}
          androidDownload={props.androidDownload}
          onClose={props.onClose}
          onOpenChannels={props.onOpenChannels}
        />
      }
    >
      <DirectPhoneConnectView
        inline={props.inline}
        androidDownload={props.androidDownload}
        onClose={props.onClose}
        onOpenRemoteAccess={props.onOpenRemoteAccess}
        onOpenChannels={props.onOpenChannels}
      />
    </Show>
  );
}

// The installer fold under a pairing code: a phone without the app scans the
// download code first, then the pairing code beside it.
function AndroidInstallerFold(props: { href: string; title: string }) {
  return (
    <Disclosure class="phone-connect__fallback" title={props.title}>
      <div class="phone-connect__fallback-body">
        <QrCode value={props.href} label={t("clientApps.qr.android")} />
        <Button variant="link" href={props.href} icon="download">
          {t("clientApps.android.apk")}
        </Button>
      </div>
    </Disclosure>
  );
}

// One direct pairing code as the view holds it: the code a device scans or
// pastes, the opaque id only this session may poll, and its lifetime.
interface DirectPair {
  code: string;
  // Empty when a server predates the state read: the view then shows the code
  // without asking whether it was redeemed.
  pairId: string;
  expiresIn: number;
}

// The frame both pairing views share: Settings swaps the pane for a focusable
// subview, and every other surface opens the modal dialog.
function ConnectViewFrame(props: {
  inline?: boolean;
  onClose: () => void;
  onOpenChannels?: () => void;
  children?: JSX.Element;
}) {
  let page: HTMLDivElement | undefined;
  // A pane subview takes the keyboard when it replaces the row that opened
  // it; the modal shell focuses its own panel.
  onSettled(() => {
    if (props.inline) page?.focus({ preventScroll: true });
  });
  const channelsLink = (
    <Show when={props.onOpenChannels}>
      <div class="invite__actions">
        <Button variant="link" onClick={() => props.onOpenChannels?.()}>
          {t("channels.openChat")}
        </Button>
      </div>
    </Show>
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
        {props.children}
        {channelsLink}
      </div>
    );
  }
  return (
    <DialogShell
      title={t("settings.account.phone.title")}
      closeLabel={t("settings.account.phone.close")}
      onClose={props.onClose}
    >
      {props.children}
      {channelsLink}
    </DialogShell>
  );
}

// The computer's half of a direct pairing, for a Space that offers direct
// access and no web address: one single-use code the Neha app scans, and the
// view follows that code until a device redeems it or it expires.
//
// There is no web link to mint first and no eight-character approval: the
// code itself admits the device, so this view never calls the web pairing
// endpoints and never shows the typed-code controls.
function DirectPhoneConnectView(props: {
  inline?: boolean;
  androidDownload: string | null;
  onClose: () => void;
  // The Desktop shell's way into Remote Access settings; absent in a browser,
  // on another computer's Space, or on an older shell.
  onOpenRemoteAccess?: () => void;
  onOpenChannels?: () => void;
}) {
  const [state, setState] = createSignal<DirectState>("opening");
  const [pair, setPair] = createSignal<DirectPair | null>(null);
  const [error, setError] = createSignal<string | null>(null);
  // A failed state read while the code is still live. The view says what
  // happened and keeps checking instead of dropping a code the device can
  // still scan.
  const [checkError, setCheckError] = createSignal<string | null>(null);
  let timer: ReturnType<typeof setTimeout> | undefined;
  let expiryTimer: ReturnType<typeof setTimeout> | undefined;
  // One generation covers the minting request, its poll timer, and its expiry
  // timer: "New code" and closing the view both bump it, so an older answer
  // cannot land on a newer code.
  let generation = 0;
  let disposed = false;

  function clearTimers(): void {
    if (timer !== undefined) {
      clearTimeout(timer);
      timer = undefined;
    }
    if (expiryTimer !== undefined) {
      clearTimeout(expiryTimer);
      expiryTimer = undefined;
    }
  }

  function schedulePoll(run: number): void {
    if (timer !== undefined) clearTimeout(timer);
    timer = setTimeout(() => {
      timer = undefined;
      if (disposed || run !== generation) return;
      void poll(run);
    }, POLL_MS);
  }

  async function poll(run: number): Promise<void> {
    if (disposed || run !== generation) return;
    const current = pair();
    if (current === null) return;
    try {
      const answer = await api.directPairState(current.pairId);
      if (disposed || run !== generation) return;
      if (answer.state === "paired") {
        clearTimers();
        setState("paired");
        return;
      }
      if (answer.state === "expired") {
        clearTimers();
        setState("expired");
        return;
      }
      setCheckError(null);
      schedulePoll(run);
    } catch (reason) {
      if (disposed || run !== generation) return;
      if (connectRequestGone(reason)) {
        // A code the Space no longer knows, or one this session did not
        // mint, is as good as expired to the reader.
        clearTimers();
        setState("expired");
        return;
      }
      setCheckError(
        connectRateLimited(reason)
          ? t("connect.tooMany")
          : t("settings.account.phone.directCheckFailed"),
      );
      schedulePoll(run);
    }
  }

  async function createCode(): Promise<void> {
    clearTimers();
    const run = ++generation;
    setPair(null);
    setError(null);
    setCheckError(null);
    setState("opening");
    try {
      const answer = await api.directPair(false);
      if (disposed || run !== generation) return;
      if (typeof answer.code !== "string" || answer.code === "") {
        throw new Error("the Space answered without a direct code");
      }
      // A server that predates the state read omits the id; its code is still
      // shown, only without the paired feedback.
      const pairId = typeof answer.pair_id === "string" ? answer.pair_id : "";
      setPair({ code: answer.code, pairId, expiresIn: answer.expires_in });
      setState("waiting");
      // The Space's own word ends the wait; the local clock only makes sure a
      // dead code never lingers when the Space cannot be asked.
      // An answer without a usable lifetime leaves the wait to the Space alone.
      const lifetimeMs = Number.isFinite(answer.expires_in) ? answer.expires_in * 1_000 : null;
      if (lifetimeMs !== null) {
        expiryTimer = setTimeout(
          () => {
            expiryTimer = undefined;
            if (disposed || run !== generation || state() !== "waiting") return;
            clearTimers();
            setState("expired");
          },
          Math.max(0, lifetimeMs),
        );
      }
      if (pairId !== "") schedulePoll(run);
    } catch (reason) {
      if (disposed || run !== generation) return;
      clearTimers();
      setState("failed");
      setError(
        connectRateLimited(reason) ? t("connect.tooMany") : t("settings.account.phone.failed"),
      );
    }
  }

  onSettled(() => {
    void createCode();
  });

  onCleanup(() => {
    disposed = true;
    generation += 1;
    clearTimers();
  });

  // A direct code opens the Space in the Neha app. A phone browser needs a
  // web address, which only Remote Access can add; the Desktop shell can take
  // the reader there directly.
  const webNote = () => (
    <>
      <p class="panel__note">{t("settings.account.phone.directWebHint")}</p>
      <Show when={typeof props.onOpenRemoteAccess === "function"}>
        <div class="invite__actions">
          <Button variant="quiet" onClick={() => props.onOpenRemoteAccess?.()}>
            {t("settings.account.phone.openRemoteAccess")}
          </Button>
        </div>
      </Show>
    </>
  );

  const newCode = (variant: "quiet" | "primary") => (
    <div class="invite__actions">
      <Button variant={variant} onClick={() => void createCode()}>
        {t("settings.account.phone.newCode")}
      </Button>
    </div>
  );

  return (
    <ConnectViewFrame
      inline={props.inline}
      onClose={props.onClose}
      onOpenChannels={props.onOpenChannels}
    >
      <div class="panel__form" aria-busy={state() === "opening" ? "true" : "false"}>
        <Show when={state() === "opening"}>
          <p class="panel__note" role="status">
            {t("settings.account.phone.opening")}
          </p>
        </Show>

        <Show when={state() === "waiting" && pair()}>
          {(current) => (
            <>
              <div class="phone-connect__qr">
                <p class="panel__note">{t("settings.account.phone.directScan")}</p>
                <QrCode value={current().code} label={t("settings.account.phone.directQr")} />
                <p class="panel__note">
                  {t("settings.account.phone.directOnce", {
                    minutes: directCodeMinutes(current().expiresIn),
                  })}
                </p>
              </div>
              <Show when={props.androidDownload}>
                {(href) => (
                  <AndroidInstallerFold href={href()} title={t("clientApps.android.directFold")} />
                )}
              </Show>
              <CopyableValue
                value={current().code}
                copyLabel={t("settings.account.phone.directCopy")}
                copiedLabel={t("settings.account.phone.directCopied")}
                failedLabel={t("settings.account.phone.directCopyFailed")}
              />
              <Show when={checkError()}>
                {(message) => <Banner tone="error">{message()}</Banner>}
              </Show>
              {newCode("quiet")}
              {webNote()}
            </>
          )}
        </Show>

        <Show when={state() === "paired"}>
          <p class="panel__note" role="status">
            {t("settings.account.phone.directConnected")}
          </p>
          <p class="panel__note">{t("settings.account.phone.directConnected.hint")}</p>
        </Show>

        <Show when={state() === "expired"}>
          <p class="panel__note" role="status">
            {t("settings.account.phone.expired")}
          </p>
          <p class="panel__note">{t("settings.account.phone.expired.hint")}</p>
          {newCode("primary")}
          {webNote()}
        </Show>

        <Show when={state() === "failed"}>
          <Show when={error()}>{(message) => <Banner tone="error">{message()}</Banner>}</Show>
          {newCode("primary")}
          {webNote()}
        </Show>
      </div>
    </ConnectViewFrame>
  );
}

function PhoneConnectView(props: {
  inline?: boolean;
  direct?: boolean;
  androidDownload: string | null;
  onClose: () => void;
  onOpenChannels?: () => void;
}) {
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
            {/* The browser scan stays the main path; the installer and the
                Home Screen step stay folded under it. */}
            {/* The browser scan stays the main path; the installer stays
                folded under it. The Home Screen note is about the iPhone the
                reader may also hold, so it does not depend on an Android
                installer existing. */}
            <Show when={props.androidDownload}>
              {(href) => <AndroidInstallerFold href={href()} title={t("clientApps.android.apk")} />}
            </Show>
            <p class="panel__note">{t("clientApps.other.iosHint")}</p>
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

  return (
    <ConnectViewFrame
      inline={props.inline}
      onClose={props.onClose}
      onOpenChannels={props.onOpenChannels}
    >
      {body}
    </ConnectViewFrame>
  );
}
