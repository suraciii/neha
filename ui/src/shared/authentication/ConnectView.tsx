import { createSignal, onCleanup, Show, untrack } from "solid-js";
import type { BrowserConnectStarted, DeploymentConfig } from "@/shared/api";
import { ApiError, api } from "@/shared/http";
import { t } from "@/shared/i18n";
import {
  clearPwaShellCache,
  connectRateLimited,
  connectRequestGone,
  lastKnownDeploymentMode,
  markBrowserConnected,
} from "@/shared/lib/browser";
import { browserLocation } from "@/shared/lib/navigation";
import Button from "@/shared/ui/Button";
import VerificationCode from "@/shared/ui/VerificationCode";
import AuthShell from "./AuthShell";
import InAppBrowserNotice from "./InAppBrowserNotice";
import { formatDeviceCode } from "./model";

export interface ConnectViewProps {
  config: DeploymentConfig | null;
  pair: string | null;
  onAuthed: () => void;
  // The first configuration read failed on a Local Space: show the offline
  // state until Retry reads the configuration again.
  initiallyOffline?: boolean;
  // Retry for that first read; the caller refetches the deployment config.
  onRetryConfig?: () => void;
}

type ConnectState =
  "idle" | "starting" | "waiting" | "approved" | "denied" | "expired" | "failed" | "offline";

// The server names the poll cadence; a server that names none falls back to two
// seconds, which is the cadence the phone polls at.
const DEFAULT_INTERVAL_SECONDS = 2;

function countdown(seconds: number): string {
  const safe = Math.max(0, seconds);
  return `${Math.floor(safe / 60)}:${String(safe % 60).padStart(2, "0")}`;
}

// A Local Space may be asleep or its computer may be off. A network failure and
// a proxy's upstream answer both look that way, so the phone says what to do
// instead of showing the generic connection failure.
function unreachable(reason: unknown): boolean {
  if (!(reason instanceof ApiError)) return true;
  return reason.status === 502 || reason.status === 503 || reason.status === 504;
}

// The phone's half of a Browser connect: ask for a code, show it, and poll the
// server until the signed-in computer approves or declines it. The Session
// lives in an HttpOnly cookie the server sets on approval, so this view never
// holds a credential; an approval leaves the page for the workspace.
export default function ConnectView(props: ConnectViewProps) {
  const [state, setState] = createSignal<ConnectState>(
    untrack(() => (props.initiallyOffline === true ? "offline" : "idle")),
  );
  const [started, setStarted] = createSignal<BrowserConnectStarted | null>(null);
  const [remaining, setRemaining] = createSignal(0);
  const [message, setMessage] = createSignal<string | null>(null);
  let pollTimer: ReturnType<typeof setTimeout> | undefined;
  let tickTimer: ReturnType<typeof setTimeout> | undefined;
  let deadline = 0;
  // One generation covers the request, its poll timer, and its countdown: a
  // retry or a cleanup bumps it, so no older answer can touch this page.
  let generation = 0;
  let polling = false;
  let disposed = false;

  // The configuration already says this browser is signed in. The caller leaves
  // for the workspace; the view only stays brief and says why.
  const signedIn = () => (props.config?.account ?? null) !== null;

  // A supplied configuration is authoritative: a missing deployment_mode there
  // is a Hosted Space. Only when the configuration could not be read at all
  // does this browser's last successful read stand in.
  const isLocalSpace = () =>
    props.config === null
      ? lastKnownDeploymentMode() === "local"
      : props.config.deployment_mode === "local";

  // The Space the phone is about to sign in to. The configuration names it, an
  // older server's domain stands in, and "Neha" is the neutral last resort when
  // the configuration could not be read at all.
  const spaceName = () => {
    const named = props.config?.space_name?.trim() ?? "";
    if (named !== "") return named;
    const domain = props.config?.domain?.trim() ?? "";
    return domain === "" ? "Neha" : domain;
  };

  function clearTimers(): void {
    if (pollTimer !== undefined) {
      clearTimeout(pollTimer);
      pollTimer = undefined;
    }
    if (tickTimer !== undefined) {
      clearTimeout(tickTimer);
      tickTimer = undefined;
    }
  }

  function countdownRun(run: number): void {
    tickTimer = setTimeout(() => {
      tickTimer = undefined;
      if (disposed || run !== generation) return;
      const left = Math.max(0, Math.ceil((deadline - Date.now()) / 1000));
      setRemaining(left);
      if (left <= 0) {
        // A poll already on the wire must not revive the expired page when it
        // lands, so the lifetime's end starts a new generation.
        generation += 1;
        clearTimers();
        setState("expired");
        return;
      }
      countdownRun(run);
    }, 1000);
  }

  function schedulePoll(device: string, interval: number, run: number): void {
    const seconds = Number.isFinite(interval) && interval > 0 ? interval : DEFAULT_INTERVAL_SECONDS;
    pollTimer = setTimeout(() => {
      pollTimer = undefined;
      if (disposed || run !== generation) return;
      void poll(device, run);
    }, seconds * 1000);
  }

  async function poll(device: string, run: number): Promise<void> {
    if (disposed || run !== generation) return;
    if (polling) {
      // An older generation's request still holds the wire. Keep this
      // generation's timer alive rather than dropping it: once the old request
      // settles, the current one still has a next poll to run.
      schedulePoll(device, started()?.interval ?? DEFAULT_INTERVAL_SECONDS, run);
      return;
    }
    polling = true;
    try {
      const answer = await api.connectPoll(device);
      if (disposed || run !== generation) return;
      if (answer.status === "approved") {
        clearTimers();
        setState("approved");
        markBrowserConnected();
        props.onAuthed();
        await clearPwaShellCache();
        browserLocation.replace("/");
        return;
      }
      if (answer.status === "denied") {
        clearTimers();
        setState("denied");
        return;
      }
      setState("waiting");
      schedulePoll(device, started()?.interval ?? DEFAULT_INTERVAL_SECONDS, run);
    } catch (reason) {
      if (disposed || run !== generation) return;
      clearTimers();
      if (isLocalSpace() && unreachable(reason)) {
        setState("offline");
        return;
      }
      if (connectRequestGone(reason)) {
        setState("expired");
        return;
      }
      setState("failed");
      setMessage(connectRateLimited(reason) ? t("connect.tooMany") : t("connect.failed"));
    } finally {
      polling = false;
    }
  }

  async function start(): Promise<void> {
    if (state() === "starting" || state() === "waiting") return;
    clearTimers();
    const run = ++generation;
    setStarted(null);
    setMessage(null);
    setState("starting");
    try {
      const answer = await api.connectStart(props.pair);
      if (disposed || run !== generation) return;
      setStarted(answer);
      deadline = Date.now() + Math.max(1, answer.expires_in) * 1000;
      setRemaining(Math.max(0, Math.ceil((deadline - Date.now()) / 1000)));
      setState("waiting");
      countdownRun(run);
      schedulePoll(answer.device, answer.interval, run);
    } catch (reason) {
      if (disposed || run !== generation) return;
      if (isLocalSpace() && unreachable(reason)) {
        setState("offline");
        return;
      }
      setState("failed");
      setMessage(connectRateLimited(reason) ? t("connect.tooMany") : t("connect.failed"));
    }
  }

  onCleanup(() => {
    disposed = true;
    generation += 1;
    clearTimers();
  });

  // Retry after a transient failure. A request a device already started stays
  // the one on the computer's screen: resuming its poll keeps the binding and
  // the countdown, where a fresh ceremony would replace both. Only a page with
  // no started device (a failed first request, or a request that is gone)
  // starts again.
  function retry(): void {
    if (state() === "starting" || state() === "waiting") return;
    const current = started();
    if (current !== null) {
      // The lifetime kept running while the page could not poll; a request
      // whose time is up needs a fresh code, not a resumed poll.
      if (Date.now() >= deadline) {
        generation += 1;
        clearTimers();
        setState("expired");
        return;
      }
      clearTimers();
      setMessage(null);
      setState("waiting");
      setRemaining(Math.max(0, Math.ceil((deadline - Date.now()) / 1000)));
      const run = generation;
      countdownRun(run);
      schedulePoll(current.device, current.interval, run);
      return;
    }
    // A page with no request may also have no configuration: the first read
    // failed, yet the reader still asked for a code and the request failed
    // before a device existed. Only then is the deployment read again.
    if (props.config === null && props.onRetryConfig) {
      props.onRetryConfig();
      return;
    }
    void start();
  }

  const title = () => {
    if (signedIn()) return t("connect.approved.title");
    switch (state()) {
      case "waiting":
        return t("connect.waiting.title");
      case "approved":
        return t("connect.approved.title");
      case "denied":
        return t("connect.denied.title");
      case "expired":
        return t("connect.expired.title");
      case "failed":
        return t("connect.failed.title");
      case "offline":
        return t("boot.offline.local.title");
      default:
        return t("connect.title");
    }
  };

  const hint = () => {
    if (signedIn()) return t("connect.approved.hint");
    switch (state()) {
      case "starting":
        return t("connect.starting");
      case "waiting":
        return t("connect.waiting.hint");
      case "approved":
        return t("connect.approved.hint");
      case "denied":
        return t("connect.denied.hint");
      case "expired":
        return t("connect.expired.hint");
      case "failed":
        return message() ?? t("connect.failed.hint");
      case "offline":
        return t("boot.offline.local.text");
      default:
        return t("connect.hint");
    }
  };

  const signInLink = () => (
    <Button variant="link" href="/login" class="auth__link">
      {t("connect.password")}
    </Button>
  );

  return (
    <AuthShell title={title()} hint={hint()}>
      <p class="connect__space">{t("connect.space", { space: spaceName() })}</p>
      <Show when={signedIn()}>
        <Button variant="link" href="/" class="auth__link">
          {t("connect.open")}
        </Button>
      </Show>
      <Show when={!signedIn()}>
        <InAppBrowserNotice />
        <Show when={state() === "waiting"}>
          <div class="connect__status">
            <VerificationCode
              size="lg"
              live
              code={formatDeviceCode(started()?.code ?? "")}
              copyLabel={t("device.code.copy")}
              copiedLabel={t("device.code.copied")}
              failedLabel={t("device.code.copyFailed")}
            />
            <p class="connect__countdown">
              {t("connect.expires", { time: countdown(remaining()) })}
            </p>
          </div>
        </Show>
        <Show when={state() === "idle"}>
          <Button variant="primary" wide type="button" onClick={() => void start()}>
            {t("connect.request")}
          </Button>
          {signInLink()}
        </Show>
        <Show when={state() === "starting"}>
          <Button variant="primary" wide type="button" disabled>
            {t("connect.starting")}
          </Button>
        </Show>
        <Show when={state() === "denied" || state() === "expired"}>
          <Button variant="primary" wide type="button" onClick={() => void start()}>
            {t("connect.retry")}
          </Button>
          {signInLink()}
        </Show>
        <Show when={state() === "failed"}>
          <Button variant="primary" wide type="button" onClick={retry}>
            {t("common.retry")}
          </Button>
          {signInLink()}
        </Show>
        <Show when={state() === "offline"}>
          <Button variant="primary" wide type="button" onClick={retry}>
            {t("common.retry")}
          </Button>
          {signInLink()}
        </Show>
      </Show>
    </AuthShell>
  );
}
