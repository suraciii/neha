import { createEffect, createSignal, For, onCleanup, Show } from "solid-js";
import { QrCode } from "@/shared/account";
import {
  api,
  type ChannelAuthPoll,
  type ChannelAuthStarted,
  type ChannelSummary,
  type ChannelSyncMode,
} from "@/shared/api";
import { type MessageKey, t } from "@/shared/i18n";
import { openShortcutLayer } from "@/shared/lib/interaction";
import Banner from "@/shared/ui/Banner";
import Button from "@/shared/ui/Button";
import Icon from "@/shared/ui/Icon";
import InlineConfirm from "@/shared/ui/InlineConfirm";
import Radio from "@/shared/ui/Radio";
import { LoadingState } from "@/shared/ui/Spinner";
import StatePill, { type PillState } from "@/shared/ui/StatePill";
import SubpageHeader from "@/shared/ui/SubpageHeader";
import type { SettingsSectionHead } from "../SettingsDialog";
import "./ChannelsSection.css";
import "./SettingsGroup.css";

// The browser polls the login every two seconds. The Space names the code's own
// lifetime in seconds; a missing or zero answer falls back to the five minutes a
// QR login lives for.
const AUTH_POLL_MS = 2_000;
const AUTH_FALLBACK_MS = 5 * 60 * 1_000;

type ReadState = "idle" | "loading" | "ready" | "error";

interface Scan {
  authId: string;
  content: string;
  status: ChannelAuthPoll["status"];
}

function pillOf(connection: ChannelSummary): { label: string; state: PillState } {
  if (connection.status === "reauth_required") {
    return { label: t("settings.channels.state.reauth"), state: "attention" };
  }
  if (connection.status === "disabled") {
    return { label: t("settings.channels.state.disabled"), state: "idle" };
  }
  if (connection.status === "paused") {
    return { label: t("settings.channels.state.paused"), state: "attention" };
  }
  // The pill speaks for the connection's health alone. The 24-hour window is a
  // quieter line below, so a healthy connection never reads as a warning.
  return { label: t("settings.channels.state.connected"), state: "connected" };
}

function syncModeOf(connection: ChannelSummary): ChannelSyncMode {
  return connection.sync_mode === "wechat_only" ? "wechat_only" : "smart";
}

// Both modes answer messages the User starts in WeChat; they differ in what
// else may leave Neha for the phone. The consequences are shown before the
// switch is made, not after the save.
const SYNC_CHOICES: Record<ChannelSyncMode, { label: MessageKey; hint: MessageKey }> = {
  smart: {
    label: "settings.channels.sync.smart",
    hint: "settings.channels.sync.smart.note",
  },
  wechat_only: {
    label: "settings.channels.sync.wechat",
    hint: "settings.channels.sync.wechat.note",
  },
};
const SYNC_ORDER: ChannelSyncMode[] = ["smart", "wechat_only"];

// The QR lifetime is a duration in seconds. A non-positive or non-finite answer
// keeps the documented five-minute fallback instead of expiring the code at once.
function qrLifetimeMs(seconds: number): number {
  return Number.isFinite(seconds) && seconds > 0 ? seconds * 1_000 : AUTH_FALLBACK_MS;
}

// The state pill names the connection; this line adds what the 24-hour window
// means for a healthy one. A connection that needs a new scan or is paused says
// nothing about the window, because its real recovery is elsewhere.
function windowNoticeOf(connection: ChannelSummary): "first" | "asleep" | null {
  if (connection.status !== "active") return null;
  if (connection.last_inbound_at === null) return "first";
  return connection.proactive_window_active ? null : "asleep";
}

// The connection follows the User's built-in Primary Bot unless another
// target was chosen outside this page. Every Member keeps a Primary Bot, so
// a following connection without one is only a legacy 0-Bot Space waiting for
// its restore: the row still names the Primary Bot. The section reports which
// Bot is talking and lets the User return to the Primary Bot, but it never
// offers a target chooser.
function targetOf(connection: ChannelSummary): {
  kind: "following" | "missing" | "chosen" | "legacy";
  text: string;
  hint: string | null;
} {
  const name = connection.target_bot_name ?? t("settings.channels.target.none");
  if (connection.target_follows_primary === true) {
    if (connection.target_bot_id === null) {
      // The extreme fallback for a legacy 0-Bot Space, not a step the User
      // takes: the Primary Bot is built in and WeChat follows it.
      return {
        kind: "missing",
        text: t("settings.channels.target.missing"),
        hint: t("settings.channels.target.missing.note"),
      };
    }
    return {
      kind: "following",
      text: t("settings.channels.target.following", { name }),
      hint: null,
    };
  }
  if (connection.target_follows_primary === false) {
    if (connection.target_bot_id === null) {
      // A target chosen outside this page whose Bot is gone must still offer
      // the way back to following the Primary Bot instead of trapping the
      // stale choice.
      return {
        kind: "chosen",
        text: t("settings.channels.target.gone"),
        hint: t("settings.channels.target.gone.note"),
      };
    }
    return {
      kind: "chosen",
      text: t("settings.channels.target.chosen", { name }),
      hint: null,
    };
  }
  return {
    kind: "legacy",
    text: name,
    hint: t("settings.channels.target.note"),
  };
}

// Settings → Personal → Channels. One WeChat account is the User's own trust
// zone: the connection posts to the Bot it follows, and the sync mode changes
// without another scan. The component owns the channel read and QR poll because
// both belong to this one section and stop when it leaves the screen.
export default function ChannelsSection(props: {
  shown: boolean;
  /** Names the open QR scan in the Settings head instead of a nested dialog. */
  onHead?: (head: SettingsSectionHead | null) => void;
}) {
  const [read, setRead] = createSignal<ReadState>("idle");
  const [loaded, setLoaded] = createSignal(false);
  const [enabled, setEnabled] = createSignal(true);
  const [connection, setConnection] = createSignal<ChannelSummary | null>(null);
  const [busy, setBusy] = createSignal(false);
  const [connecting, setConnecting] = createSignal(false);
  const [actionError, setActionError] = createSignal<string | null>(null);
  const [armedDisconnect, setArmedDisconnect] = createSignal(false);
  const [scan, setScan] = createSignal<Scan | null>(null);
  const [syncModeDraft, setSyncModeDraft] = createSignal<ChannelSyncMode | null>(null);

  let mounted = true;
  let pollTimer: ReturnType<typeof setInterval> | undefined;
  let deadline = 0;
  // Every scan owns one generation. A later scan (or a closed dialog) bumps it
  // so an in-flight answer from the older poll cannot touch the new one.
  let pollGeneration = 0;
  // One poll per generation is in flight at a time; a slow answer makes the
  // interval skip instead of stacking requests.
  let pollInFlight = false;
  // A QR-create POST and a channel write must not both win: the later action
  // invalidates an earlier response that is still in flight.
  let authOperation = 0;
  // A section read must not overwrite a newer read or a write's answer.
  let readGeneration = 0;
  // The control that opened the scan gets the keyboard back when the in-pane
  // subpage closes, as the old dialog's restoreFocus did.
  let scanTrigger: HTMLButtonElement | undefined;

  function stopTimer() {
    if (pollTimer !== undefined) {
      clearInterval(pollTimer);
      pollTimer = undefined;
    }
  }

  function stopPolling() {
    pollGeneration += 1;
    pollInFlight = false;
    stopTimer();
  }

  function returnScanFocus() {
    const trigger = scanTrigger;
    scanTrigger = undefined;
    setTimeout(() => {
      if (trigger?.isConnected) {
        trigger.focus();
        return;
      }
      // The scan subpage replaces the channel controls, so the opener is gone
      // by the time the pane returns: land on the same action's new control.
      const section = document.querySelector<HTMLElement>(".channels-section");
      const action = [...(section?.querySelectorAll<HTMLButtonElement>("button") ?? [])].find(
        (button) => {
          if (button.disabled) return false;
          const label = button.textContent?.trim();
          return (
            label === t("settings.channels.connect") || label === t("settings.channels.rescan")
          );
        },
      );
      action?.focus();
    });
  }

  function closeScan(restoreFocus = true) {
    const wasOpen = restoreFocus && scan() !== null;
    // Closing the dialog invalidates a QR-create request that is still in
    // flight, so its late answer cannot reopen the surface the User dismissed.
    authOperation += 1;
    stopPolling();
    setConnecting(false);
    setScan(null);
    setActionError(null);
    if (wasOpen) returnScanFocus();
  }

  onCleanup(() => {
    mounted = false;
    stopPolling();
  });

  // The scan is an in-pane subpage: the head names it and offers Close as Back,
  // and Escape steps back to the channel before it.
  createEffect(
    () => ({
      onHead: props.onHead,
      head:
        props.shown && scan() !== null
          ? {
              title: t("settings.channels.scan.title"),
              backLabel: t("settings.channels.scan.close"),
              subpageDepth: 1 as const,
            }
          : null,
    }),
    ({ onHead, head }) => {
      onHead?.(head ? { ...head, onBack: closeScan } : null);
    },
  );
  createEffect(
    () => props.onHead,
    (onHead) => (onHead ? () => onHead(null) : undefined),
  );
  createEffect(
    () => (props.shown ? scan() : null),
    (current) => {
      if (current === null) return;
      return openShortcutLayer({ id: "channel-scan", close: closeScan });
    },
  );

  async function load() {
    const generation = ++readGeneration;
    setRead("loading");
    setActionError(null);
    try {
      const answer = await api.channels();
      if (!mounted || generation !== readGeneration) return;
      setEnabled(answer.enabled);
      setConnection(answer.channels.find((channel) => channel.connected) ?? null);
      setLoaded(true);
      setRead("ready");
    } catch {
      if (!mounted || generation !== readGeneration) return;
      setRead("error");
    }
  }

  // The channel belongs to one section, so its read starts when the section
  // shows and a phone's Back tears the poll down with the pane.
  createEffect(
    () => props.shown,
    (shown) => {
      if (shown) void load();
      else {
        setArmedDisconnect(false);
        readGeneration += 1;
        authOperation += 1;
        closeScan(false);
      }
    },
  );

  // A local timeout only stops the next request. It keeps the current
  // generation so a confirmation that was already in flight can still land:
  // the phone may confirm at 4:59 while the answer arrives after 5:00.
  function expireScan() {
    stopTimer();
    setScan((current) =>
      current && current.status !== "confirmed" ? { ...current, status: "expired" } : current,
    );
  }

  function startPolling(id: string) {
    const generation = pollGeneration;
    pollTimer = setInterval(() => {
      if (Date.now() >= deadline) {
        expireScan();
        return;
      }
      void poll(id, generation);
    }, AUTH_POLL_MS);
  }

  // One answer from `auth/start` becomes the visible code and its poll. Both the
  // first scan and a refresh end here, so they cannot drift apart.
  function showScan(started: ChannelAuthStarted) {
    setScan({
      authId: started.auth_id,
      content: started.qrcode_content,
      status: "wait",
    });
    deadline = Date.now() + qrLifetimeMs(started.expires_in);
    startPolling(started.auth_id);
  }

  async function poll(id: string, generation: number) {
    if (!mounted || generation !== pollGeneration || scan()?.authId !== id) return;
    if (Date.now() >= deadline) {
      expireScan();
      return;
    }
    if (pollInFlight) return;
    pollInFlight = true;
    try {
      const answer = await api.pollChannelAuth(id);
      if (!mounted || generation !== pollGeneration || scan()?.authId !== id) return;
      // A valid answer clears the previous transient failure.
      setActionError(null);
      if (answer.status === "confirmed") {
        stopPolling();
        setScan(null);
        returnScanFocus();
        if (answer.connection) {
          setConnection(answer.connection);
          setRead("ready");
          setLoaded(true);
        } else {
          void load();
        }
        return;
      }
      // A stop already cleared this scan; do not revive it.
      if (generation !== pollGeneration) return;
      // The deadline may pass while the request is in flight. Only a
      // confirmation may still close the dialog; a late `wait` or `scanned`
      // must become expired instead of leaving a QR nobody polls.
      if (answer.status === "expired" || Date.now() >= deadline) {
        expireScan();
        return;
      }
      setScan((current) => (current ? { ...current, status: answer.status } : current));
    } catch {
      if (!mounted || generation !== pollGeneration) return;
      // Keep polling through a transient read failure, but tell the User so a
      // persistently silent poll is not mistaken for a waiting phone.
      setActionError(t("settings.channels.error.poll"));
    } finally {
      if (generation === pollGeneration) pollInFlight = false;
    }
  }

  async function beginAuth() {
    if (connecting() || busy()) return;
    const trigger = scanTrigger;
    closeScan();
    scanTrigger = trigger;
    const operation = ++authOperation;
    readGeneration += 1;
    setConnecting(true);
    setActionError(null);
    try {
      const started = await api.startChannelAuth();
      // A disconnect or another scan may win while the POST is in flight; a
      // hidden pane never starts a poll it would not show.
      if (operation !== authOperation || !mounted || !props.shown) return;
      showScan(started);
    } catch {
      if (mounted && operation === authOperation) {
        setActionError(t("settings.channels.error.connect"));
      }
    } finally {
      if (mounted && operation === authOperation) setConnecting(false);
    }
  }

  // A refresh keeps the dialog and the User's place. The expired code stays on
  // screen while the footer shows the request in flight, and the new code
  // replaces it in place; a refused request leaves the retry visible.
  async function refreshAuth() {
    if (connecting() || busy()) return;
    const operation = ++authOperation;
    readGeneration += 1;
    // Stop the old code's poll before the new one starts; its late answer must
    // not leak into the replacement.
    stopPolling();
    setConnecting(true);
    setActionError(null);
    try {
      const started = await api.startChannelAuth();
      if (operation !== authOperation || !mounted || !props.shown) return;
      showScan(started);
    } catch {
      if (mounted && operation === authOperation) {
        setActionError(t("settings.channels.error.connect"));
      }
    } finally {
      if (mounted && operation === authOperation) setConnecting(false);
    }
  }

  async function patchChannel(values: { sync_mode?: ChannelSyncMode; follow_primary?: boolean }) {
    const current = connection();
    if (!current || busy() || connecting()) return;
    readGeneration += 1;
    setBusy(true);
    setActionError(null);
    try {
      const updated = await api.patchChannel(current.kind, values);
      if (mounted) setConnection(updated);
    } catch {
      if (mounted) setActionError(t("settings.channels.error.save"));
    } finally {
      if (mounted) {
        setSyncModeDraft(null);
        setBusy(false);
      }
    }
  }

  async function disconnect() {
    const current = connection();
    if (!current || busy() || connecting()) return;
    authOperation += 1;
    readGeneration += 1;
    closeScan();
    setBusy(true);
    setActionError(null);
    try {
      await api.disconnectChannel(current.kind);
      if (!mounted) return;
      setConnection(null);
      setArmedDisconnect(false);
    } catch {
      // Keeping the confirmation armed lets the User press the same action
      // again instead of re-arming it one step away.
      if (mounted) setActionError(t("settings.channels.error.disconnect"));
    } finally {
      if (mounted) {
        setSyncModeDraft(null);
        setBusy(false);
      }
    }
  }

  const statusText = (current: Scan) =>
    current.status === "scanned"
      ? t("settings.channels.scan.scanned")
      : t("settings.channels.scan.waiting");

  return (
    <Show when={props.shown}>
      <section
        class="settings-section channels-section"
        aria-busy={read() === "loading" ? "true" : "false"}
      >
        <Show
          when={scan()}
          fallback={
            <>
              <h2 class="settings-section__title">{t("settings.section.channels")}</h2>

              <Show when={read() === "error"}>
                <Banner
                  tone="error"
                  retryLabel={t("settings.channels.retry")}
                  onRetry={() => void load()}
                >
                  {t("settings.channels.load.error")}
                </Banner>
              </Show>

              <Show when={!loaded() && read() !== "error"}>
                <LoadingState class="panel__note" label={t("settings.channels.loading")} />
              </Show>

              <Show when={loaded()}>
                <Show
                  when={enabled()}
                  fallback={
                    <div class="rows">
                      <div class="row">
                        <span class="channels-section__icon">
                          <Icon name="message" size="sm" />
                        </span>
                        <div class="row__text">
                          <span class="row__name">{t("settings.channels.weixin.name")}</span>
                          <span class="row__meta">{t("settings.channels.disabled")}</span>
                        </div>
                      </div>
                    </div>
                  }
                >
                  <Show
                    when={connection()}
                    fallback={
                      <div class="rows">
                        <div class="row">
                          <span class="channels-section__icon">
                            <Icon name="message" size="sm" />
                          </span>
                          <div class="row__text">
                            <span class="row__name">{t("settings.channels.weixin.name")}</span>
                            <span class="row__meta">{t("settings.channels.weixin.intro")}</span>
                            <span class="row__meta">{t("settings.channels.scan.requirement")}</span>
                          </div>
                          <Button
                            variant="primary"
                            disabled={connecting()}
                            onClick={(event) => {
                              scanTrigger = event.currentTarget;
                              void beginAuth();
                            }}
                          >
                            {connecting()
                              ? t("settings.channels.scan.connecting")
                              : t("settings.channels.connect")}
                          </Button>
                        </div>
                      </div>
                    }
                  >
                    {(current) => (
                      <>
                        <div class="rows">
                          <div class="row">
                            <span class="channels-section__icon">
                              <Icon name="message" size="sm" />
                            </span>
                            <div class="row__text">
                              <span class="row__name">{t("settings.channels.weixin.name")}</span>
                            </div>
                            <StatePill
                              state={pillOf(current()).state}
                              label={pillOf(current()).label}
                            />
                          </div>

                          <Show when={windowNoticeOf(current())}>
                            {(notice) => (
                              <div class="row channels-section__notice" role="status">
                                <Icon name={notice() === "first" ? "message" : "bell"} size="sm" />
                                <span class="row__meta">
                                  {notice() === "first"
                                    ? t("settings.channels.proactive.firstStep")
                                    : t("settings.channels.proactive.dormant")}
                                </span>
                              </div>
                            )}
                          </Show>

                          <Show when={current().last_error}>
                            {(message) => (
                              <div class="row">
                                <span class="row__meta">
                                  {t("settings.channels.lastError", { message: message() })}
                                </span>
                              </div>
                            )}
                          </Show>

                          <div class="row">
                            <div class="row__text">
                              <Show
                                when={targetOf(current()).kind !== "legacy"}
                                fallback={
                                  <>
                                    <span class="row__name">
                                      {t("settings.channels.target.label")}
                                    </span>
                                    <span class="row__meta">
                                      {t("settings.channels.target.note")}
                                    </span>
                                  </>
                                }
                              >
                                <span class="row__name">{targetOf(current()).text}</span>
                                <Show when={targetOf(current()).hint}>
                                  {(hint) => <span class="row__meta">{hint()}</span>}
                                </Show>
                              </Show>
                            </div>
                            <Show
                              when={targetOf(current()).kind === "legacy"}
                              fallback={
                                <Show when={targetOf(current()).kind === "chosen"}>
                                  <div class="row__actions">
                                    <Button
                                      variant="quiet"
                                      size="sm"
                                      disabled={busy() || connecting()}
                                      onClick={() => void patchChannel({ follow_primary: true })}
                                    >
                                      {t("settings.channels.target.follow")}
                                    </Button>
                                  </div>
                                </Show>
                              }
                            >
                              <span class="channels-section__value">
                                {targetOf(current()).text}
                              </span>
                            </Show>
                          </div>

                          <div class="row">
                            <div class="row__actions">
                              <Button
                                variant={
                                  current().status === "reauth_required" ? "primary" : "quiet"
                                }
                                disabled={busy() || connecting()}
                                onClick={(event) => {
                                  scanTrigger = event.currentTarget;
                                  void beginAuth();
                                }}
                              >
                                {connecting()
                                  ? t("settings.channels.scan.connecting")
                                  : t("settings.channels.rescan")}
                              </Button>
                              <InlineConfirm
                                armed={armedDisconnect()}
                                label={t("settings.channels.disconnect")}
                                confirmLabel={t("settings.channels.disconnect.confirm")}
                                hint={t("settings.channels.disconnect.hint")}
                                disabled={busy() || connecting()}
                                working={busy()}
                                onArm={() => {
                                  setActionError(null);
                                  setArmedDisconnect(true);
                                }}
                                onCancel={() => {
                                  setActionError(null);
                                  setArmedDisconnect(false);
                                }}
                                onConfirm={disconnect}
                              />
                            </div>
                          </div>
                        </div>

                        <div class="settings-group">
                          <h3 class="settings-group__title">{t("settings.channels.sync.title")}</h3>
                          <p class="settings-group__note">{t("settings.channels.sync.privacy")}</p>
                          <div
                            class="rows"
                            role="radiogroup"
                            aria-label={t("settings.channels.sync.label")}
                          >
                            <For each={SYNC_ORDER}>
                              {(mode) => (
                                <Radio
                                  class="row"
                                  name="channel_sync_mode"
                                  value={mode}
                                  checked={(syncModeDraft() ?? syncModeOf(current())) === mode}
                                  disabled={busy() || connecting()}
                                  onChange={() => {
                                    if (mode !== syncModeOf(current())) {
                                      setSyncModeDraft(mode);
                                      void patchChannel({ sync_mode: mode });
                                    }
                                  }}
                                >
                                  <span class="row__text">
                                    <span class="row__name">{t(SYNC_CHOICES[mode].label)}</span>
                                    <span class="row__meta">{t(SYNC_CHOICES[mode].hint)}</span>
                                  </span>
                                </Radio>
                              )}
                            </For>
                          </div>
                        </div>
                      </>
                    )}
                  </Show>
                </Show>
              </Show>

              <Show when={actionError()}>
                {(message) => (
                  <Banner tone="error" class="channels-section__error">
                    {message()}
                  </Banner>
                )}
              </Show>
            </>
          }
        >
          {(current) => (
            <div class="channels-scan">
              <Show when={!props.onHead}>
                <SubpageHeader
                  class="channels-scan__head"
                  title={t("settings.channels.scan.title")}
                  backLabel={t("settings.channels.scan.close")}
                  onBack={() => closeScan()}
                />
              </Show>
              <div class="channels-scan__notes">
                <p>{t("settings.channels.scan.requirement")}</p>
                <p>{t("settings.channels.scan.privacy")}</p>
              </div>
              <Show when={actionError()}>
                {(message) => <Banner tone="error">{message()}</Banner>}
              </Show>
              <Show
                when={current().status !== "expired"}
                fallback={
                  <Show
                    when={connecting()}
                    fallback={
                      <p class="channels-scan__expired" role="status">
                        {t("settings.channels.scan.expired")}
                      </p>
                    }
                  >
                    <LoadingState
                      class="channels-scan__loading"
                      label={t("settings.channels.scan.connecting")}
                      ariaBusy
                    />
                  </Show>
                }
              >
                <QrCode
                  value={current().content}
                  label={t("settings.channels.scan.qr")}
                  save={{
                    label: t("settings.channels.scan.save"),
                    fileName: "wechat-clawbot-qr.png",
                  }}
                />
                <p class="channels-scan__status" role="status">
                  {statusText(current())}
                </p>
              </Show>
              <footer class="channels-scan__foot">
                <Button variant="quiet" onClick={() => closeScan()}>
                  {t("settings.channels.scan.close")}
                </Button>
                <Show when={current().status === "expired"}>
                  <Button
                    variant="primary"
                    disabled={connecting()}
                    onClick={() => void refreshAuth()}
                  >
                    {connecting()
                      ? t("settings.channels.scan.connecting")
                      : t("settings.channels.scan.refresh")}
                  </Button>
                </Show>
              </footer>
            </div>
          )}
        </Show>
      </section>
    </Show>
  );
}
