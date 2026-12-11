import { createSignal, onCleanup, Show } from "solid-js";
import { api, type BrowserConnectStarted, type DeploymentConfig } from "@/shared/api";
import { t } from "@/shared/i18n";
import { connectRateLimited, connectRequestGone } from "@/shared/lib/connect";
import { browserLocation } from "@/shared/lib/navigation";
import { markBrowserConnected } from "@/shared/lib/pwa";
import AuthShell from "./AuthShell";
import { formatDeviceCode } from "./model";

export interface ConnectViewProps {
  config: DeploymentConfig | null;
  pair: string | null;
  onAuthed: () => void;
}

type ConnectState = "idle" | "starting" | "waiting" | "approved" | "denied" | "expired" | "failed";

// The server names the poll cadence; a server that names none falls back to two
// seconds, which is the cadence the phone polls at.
const DEFAULT_INTERVAL_SECONDS = 2;

function countdown(seconds: number): string {
  const safe = Math.max(0, seconds);
  return `${Math.floor(safe / 60)}:${String(safe % 60).padStart(2, "0")}`;
}

// The phone's half of a Browser connect: ask for a code, show it, and poll the
// server until the signed-in computer approves or declines it. The Session
// lives in an HttpOnly cookie the server sets on approval, so this view never
// holds a credential; an approval leaves the page for the workspace.
export default function ConnectView(props: ConnectViewProps) {
  const [state, setState] = createSignal<ConnectState>("idle");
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
      setState("failed");
      setMessage(connectRateLimited(reason) ? t("connect.tooMany") : t("connect.failed"));
    }
  }

  onCleanup(() => {
    disposed = true;
    generation += 1;
    clearTimers();
  });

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
      default:
        return t("connect.hint");
    }
  };

  const signInLink = () => (
    <a class="auth__link" href="/login">
      {t("connect.password")}
    </a>
  );

  return (
    <AuthShell title={title()} hint={hint()}>
      <p class="connect__space">{t("connect.space", { space: spaceName() })}</p>
      <Show when={signedIn()}>
        <a class="auth__link" href="/">
          {t("connect.open")}
        </a>
      </Show>
      <Show when={!signedIn()}>
        <Show when={state() === "waiting"}>
          <div class="connect__status">
            <p class="connect__code" aria-live="polite">
              {formatDeviceCode(started()?.code ?? "")}
            </p>
            <p class="connect__countdown">
              {t("connect.expires", { time: countdown(remaining()) })}
            </p>
          </div>
        </Show>
        <Show when={state() === "idle"}>
          <button class="btn btn--primary btn--wide" type="button" onClick={() => void start()}>
            {t("connect.request")}
          </button>
          {signInLink()}
        </Show>
        <Show when={state() === "starting"}>
          <button class="btn btn--primary btn--wide" type="button" disabled>
            {t("connect.starting")}
          </button>
        </Show>
        <Show when={state() === "denied" || state() === "expired"}>
          <button class="btn btn--primary btn--wide" type="button" onClick={() => void start()}>
            {t("connect.retry")}
          </button>
          {signInLink()}
        </Show>
        <Show when={state() === "failed"}>
          <button class="btn btn--primary btn--wide" type="button" onClick={() => void start()}>
            {t("common.retry")}
          </button>
          {signInLink()}
        </Show>
      </Show>
    </AuthShell>
  );
}
