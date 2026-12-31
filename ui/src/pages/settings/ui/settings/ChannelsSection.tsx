import { createEffect, createSignal, For, onCleanup, Show } from "solid-js";
import { QrCode } from "@/shared/account";
import type {
  Bot,
  ChannelAuthPoll,
  ChannelAuthStarted,
  ChannelSummary,
  ChannelSyncMode,
  TelegramAuthStarted,
} from "@/shared/api";
import { api } from "@/shared/http";
import { type MessageKey, t } from "@/shared/i18n";
import { activeChannelError, effectiveChannelStatus } from "@/shared/lib/domain";
import { openShortcutLayer } from "@/shared/lib/interaction";
import Banner from "@/shared/ui/Banner";
import Button from "@/shared/ui/Button";
import CopyableValue from "@/shared/ui/CopyableValue";
import { Select } from "@/shared/ui/Field";
import Icon from "@/shared/ui/Icon";
import InlineConfirm from "@/shared/ui/InlineConfirm";
import PageHeader from "@/shared/ui/PageHeader";
import PasswordInput from "@/shared/ui/PasswordInput";
import Radio from "@/shared/ui/Radio";
import { LoadingState } from "@/shared/ui/Spinner";
import StatePill, { type PillState } from "@/shared/ui/StatePill";
import type { SettingsSectionHead } from "../SettingsDialog";
import "./ChannelsSection.css";
import "./SettingsGroup.css";

const AUTH_POLL_MS = 2_000;
const AUTH_FALLBACK_MS = 5 * 60 * 1_000;
const FOLLOW_PRIMARY_VALUE = "__follow__";

type ReadState = "idle" | "loading" | "ready" | "error";
type ChannelKindId = "weixin" | "telegram";

interface WeixinScan {
  kind: "weixin";
  authId: string;
  content: string;
  status: ChannelAuthPoll["status"];
}

interface TelegramPair {
  kind: "telegram";
  authId: string;
  botUsername: string;
  deepLink: string;
  pairingCode: string;
  status: ChannelAuthPoll["status"];
}

type ActiveAuth = WeixinScan | TelegramPair;

function pillOf(connection: ChannelSummary): { label: string; state: PillState } {
  const status = effectiveChannelStatus(connection);
  if (status === "reauth_required") {
    return { label: t("settings.channels.state.reauth"), state: "attention" };
  }
  if (status === "disabled") {
    return { label: t("settings.channels.state.disabled"), state: "idle" };
  }
  if (status === "paused") {
    return { label: t("settings.channels.state.paused"), state: "attention" };
  }
  return { label: t("settings.channels.state.connected"), state: "connected" };
}

function channelErrorText(kind: ChannelKindId, raw: string): string {
  const code = raw.trim();
  const channel =
    kind === "telegram" ? t("bot.settings.channels.telegram") : t("bot.settings.channels.weixin");
  switch (code) {
    case "credentials_unavailable":
      return t("settings.channels.lastError.credentialsUnavailable");
    case "upstream_unreachable":
      return t("settings.channels.lastError.upstreamUnreachable", { channel });
    case "stale_token":
    case "stale token":
      return t("settings.channels.lastError.staleToken");
    case "egress_unavailable":
    case "client_failed":
    case "the channel egress pool is unavailable":
    case "the channel client could not be built":
      return t("settings.channels.lastError.blocked");
    case "rate_limited":
    case "rate limited":
      return t("settings.channels.lastError.rateLimited", { channel });
    default:
      return t("settings.channels.lastError", { message: raw });
  }
}

function isChannelOnly(mode: string): boolean {
  return mode === "wechat_only" || mode === "channel_only";
}

function syncModeOf(connection: ChannelSummary): "smart" | "only" {
  return isChannelOnly(connection.sync_mode) ? "only" : "smart";
}

function wireSyncMode(kind: ChannelKindId, choice: "smart" | "only"): ChannelSyncMode {
  if (choice === "smart") return "smart";
  return kind === "telegram" ? "channel_only" : "wechat_only";
}

function qrLifetimeMs(seconds: number): number {
  return Number.isFinite(seconds) && seconds > 0 ? seconds * 1_000 : AUTH_FALLBACK_MS;
}

function windowNoticeOf(connection: ChannelSummary): "first" | "asleep" | null {
  if (connection.kind !== "weixin") return null;
  if (effectiveChannelStatus(connection) !== "active") return null;
  if (connection.last_inbound_at === null) return "first";
  return connection.proactive_window_active ? null : "asleep";
}

function targetOf(connection: ChannelSummary): {
  kind: "following" | "missing" | "chosen" | "legacy";
  text: string;
  hint: string | null;
} {
  const name = connection.target_bot_name ?? t("settings.channels.target.none");
  if (connection.target_follows_primary === true) {
    if (connection.target_bot_id === null) {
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

function channelDisplayName(connection: ChannelSummary): string {
  if (connection.kind === "telegram") {
    return connection.external_bot_username
      ? t("settings.channels.telegram.nameWithHandle", {
          username: connection.external_bot_username,
        })
      : t("settings.channels.telegram.name");
  }
  return t("settings.channels.weixin.name");
}

function syncChoicesFor(kind: ChannelKindId): Array<{
  value: "smart" | "only";
  label: MessageKey;
  hint: MessageKey;
}> {
  if (kind === "telegram") {
    return [
      {
        value: "smart",
        label: "settings.channels.sync.smart",
        hint: "settings.channels.sync.telegram.smart.note",
      },
      {
        value: "only",
        label: "settings.channels.sync.telegram.only",
        hint: "settings.channels.sync.telegram.only.note",
      },
    ];
  }
  return [
    {
      value: "smart",
      label: "settings.channels.sync.smart",
      hint: "settings.channels.sync.smart.note",
    },
    {
      value: "only",
      label: "settings.channels.sync.wechat",
      hint: "settings.channels.sync.wechat.note",
    },
  ];
}

// Settings -> Personal -> Channels. WeChat and Telegram live as peer 1:1
// private channels; a User may connect either or both with independent target
// Bot, sync mode, and lifecycle controls.
export default function ChannelsSection(props: {
  shown: boolean;
  /** Usable Bots in this Space, powering the graphical target Bot selector. */
  bots?: Bot[];
  /** Names the open QR scan or Telegram pairing in the Settings head. */
  onHead?: (head: SettingsSectionHead | null) => void;
}) {
  const [read, setRead] = createSignal<ReadState>("idle");
  const [loaded, setLoaded] = createSignal(false);
  const [weixinEnabled, setWeixinEnabled] = createSignal(true);
  const [telegramEnabled, setTelegramEnabled] = createSignal(true);
  const [weixinConnection, setWeixinConnection] = createSignal<ChannelSummary | null>(null);
  const [telegramConnection, setTelegramConnection] = createSignal<ChannelSummary | null>(null);
  const [busyKind, setBusyKind] = createSignal<ChannelKindId | null>(null);
  const [connectingKind, setConnectingKind] = createSignal<ChannelKindId | null>(null);
  const [actionError, setActionError] = createSignal<string | null>(null);
  const [armedDisconnect, setArmedDisconnect] = createSignal<ChannelKindId | null>(null);
  const [activeAuth, setActiveAuth] = createSignal<ActiveAuth | null>(null);
  const [syncDrafts, setSyncDrafts] = createSignal<
    Partial<Record<ChannelKindId, "smart" | "only">>
  >({});
  const [telegramToken, setTelegramToken] = createSignal("");
  const [editingTelegramToken, setEditingTelegramToken] = createSignal(false);

  let mounted = true;
  let pollTimer: ReturnType<typeof setInterval> | undefined;
  let deadline = 0;
  let pollGeneration = 0;
  let pollInFlight = false;
  let authOperation = 0;
  let readGeneration = 0;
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
      const section = document.querySelector<HTMLElement>(".channels-section");
      const action = [...(section?.querySelectorAll<HTMLButtonElement>("button") ?? [])].find(
        (button) => {
          if (button.disabled) return false;
          const label = button.textContent?.trim();
          return (
            label === t("settings.channels.connect") ||
            label === t("settings.channels.rescan") ||
            label === t("settings.channels.telegram.connect")
          );
        },
      );
      action?.focus();
    });
  }

  function closeAuth(restoreFocus = true) {
    const wasOpen = restoreFocus && activeAuth() !== null;
    authOperation += 1;
    stopPolling();
    setConnectingKind(null);
    setActiveAuth(null);
    setActionError(null);
    if (wasOpen) returnScanFocus();
  }

  onCleanup(() => {
    mounted = false;
    stopPolling();
  });

  createEffect(
    () => {
      const auth = props.shown ? activeAuth() : null;
      return {
        onHead: props.onHead,
        head:
          auth !== null
            ? {
                title:
                  auth.kind === "telegram"
                    ? t("settings.channels.telegram.pair.title")
                    : t("settings.channels.scan.title"),
                backLabel:
                  auth.kind === "telegram"
                    ? t("settings.channels.telegram.pair.cancel")
                    : t("settings.channels.scan.close"),
                subpageDepth: 1 as const,
              }
            : null,
      };
    },
    ({ onHead, head }) => {
      onHead?.(head ? { ...head, onBack: closeAuth } : null);
    },
  );
  createEffect(
    () => props.onHead,
    (onHead) => (onHead ? () => onHead(null) : undefined),
  );
  createEffect(
    () => (props.shown ? activeAuth() : null),
    (current) => {
      if (current === null) return;
      return openShortcutLayer({ id: "channel-scan", close: closeAuth });
    },
  );

  function setConnectionFor(kind: ChannelKindId, value: ChannelSummary | null) {
    if (kind === "telegram") setTelegramConnection(value);
    else setWeixinConnection(value);
  }

  function connectionFor(kind: ChannelKindId): ChannelSummary | null {
    return kind === "telegram" ? telegramConnection() : weixinConnection();
  }

  // Both channels on Smart sync push the same proactive notice to two chats.
  // Say so in one quiet line, never as an alert, and only while both are
  // actually connected and following Smart sync.
  const bothSmart = () => {
    const weixin = weixinConnection();
    const telegram = telegramConnection();
    return (
      weixin !== null &&
      telegram !== null &&
      effectiveChannelStatus(weixin) === "active" &&
      effectiveChannelStatus(telegram) === "active" &&
      syncModeOf(weixin) === "smart" &&
      syncModeOf(telegram) === "smart"
    );
  };

  async function load() {
    const generation = ++readGeneration;
    setRead("loading");
    setActionError(null);
    try {
      const answer = await api.channels();
      if (!mounted || generation !== readGeneration) return;
      const kinds = Array.isArray(answer.enabled_kinds)
        ? answer.enabled_kinds
        : answer.enabled
          ? ["weixin", "telegram"]
          : [];
      setWeixinEnabled(answer.enabled && kinds.includes("weixin"));
      setTelegramEnabled(answer.enabled && kinds.includes("telegram"));
      setWeixinConnection(
        answer.channels.find((channel) => channel.connected && channel.kind === "weixin") ?? null,
      );
      setTelegramConnection(
        answer.channels.find((channel) => channel.connected && channel.kind === "telegram") ?? null,
      );
      setLoaded(true);
      setRead("ready");
    } catch {
      if (!mounted || generation !== readGeneration) return;
      setRead("error");
    }
  }

  createEffect(
    () => props.shown,
    (shown) => {
      if (shown) void load();
      else {
        setArmedDisconnect(null);
        setEditingTelegramToken(false);
        readGeneration += 1;
        authOperation += 1;
        closeAuth(false);
      }
    },
  );

  function expireAuth() {
    stopTimer();
    setActiveAuth((current) =>
      current && current.status !== "confirmed" ? { ...current, status: "expired" } : current,
    );
  }

  function startPolling(kind: ChannelKindId, id: string) {
    const generation = pollGeneration;
    pollTimer = setInterval(() => {
      if (Date.now() >= deadline) {
        expireAuth();
        return;
      }
      void poll(kind, id, generation);
    }, AUTH_POLL_MS);
  }

  function showWeixinScan(started: ChannelAuthStarted) {
    setActiveAuth({
      kind: "weixin",
      authId: started.auth_id,
      content: started.qrcode_content,
      status: "wait",
    });
    deadline = Date.now() + qrLifetimeMs(started.expires_in);
    startPolling("weixin", started.auth_id);
  }

  function showTelegramPair(started: TelegramAuthStarted) {
    setActiveAuth({
      kind: "telegram",
      authId: started.auth_id,
      botUsername: started.bot_username,
      deepLink: started.deep_link,
      pairingCode: started.pairing_code,
      status: "wait",
    });
    deadline = Date.now() + qrLifetimeMs(started.expires_in);
    startPolling("telegram", started.auth_id);
  }

  async function poll(kind: ChannelKindId, id: string, generation: number) {
    if (!mounted || generation !== pollGeneration || activeAuth()?.authId !== id) return;
    if (Date.now() >= deadline) {
      expireAuth();
      return;
    }
    if (pollInFlight) return;
    pollInFlight = true;
    try {
      const answer =
        kind === "telegram" ? await api.pollTelegramAuth(id) : await api.pollChannelAuth(id);
      if (!mounted || generation !== pollGeneration || activeAuth()?.authId !== id) return;
      setActionError(null);
      if (answer.status === "confirmed") {
        stopPolling();
        setActiveAuth(null);
        setTelegramToken("");
        setEditingTelegramToken(false);
        returnScanFocus();
        if (answer.connection) {
          setConnectionFor(kind, answer.connection);
          setRead("ready");
          setLoaded(true);
        } else {
          void load();
        }
        return;
      }
      if (generation !== pollGeneration) return;
      if (answer.status === "expired" || Date.now() >= deadline) {
        expireAuth();
        return;
      }
      setActiveAuth((current) => (current ? { ...current, status: answer.status } : current));
    } catch {
      if (!mounted || generation !== pollGeneration) return;
      setActionError(
        kind === "telegram"
          ? t("settings.channels.telegram.error.poll")
          : t("settings.channels.error.poll"),
      );
    } finally {
      if (generation === pollGeneration) pollInFlight = false;
    }
  }

  async function beginWeixinAuth() {
    if (connectingKind() !== null || busyKind() !== null) return;
    const trigger = scanTrigger;
    closeAuth();
    scanTrigger = trigger;
    const operation = ++authOperation;
    readGeneration += 1;
    setConnectingKind("weixin");
    setActionError(null);
    try {
      const started = await api.startChannelAuth();
      if (operation !== authOperation || !mounted || !props.shown) return;
      showWeixinScan(started);
    } catch {
      if (mounted && operation === authOperation) {
        setActionError(t("settings.channels.error.connect"));
      }
    } finally {
      if (mounted && operation === authOperation) setConnectingKind(null);
    }
  }

  async function refreshWeixinAuth() {
    if (connectingKind() !== null || busyKind() !== null) return;
    const operation = ++authOperation;
    readGeneration += 1;
    stopPolling();
    setConnectingKind("weixin");
    setActionError(null);
    try {
      const started = await api.startChannelAuth();
      if (operation !== authOperation || !mounted || !props.shown) return;
      showWeixinScan(started);
    } catch {
      if (mounted && operation === authOperation) {
        setActionError(t("settings.channels.error.connect"));
      }
    } finally {
      if (mounted && operation === authOperation) setConnectingKind(null);
    }
  }

  async function beginTelegramAuth() {
    const token = telegramToken().trim();
    if (!token || connectingKind() !== null || busyKind() !== null) return;
    const trigger = scanTrigger;
    closeAuth();
    scanTrigger = trigger;
    const operation = ++authOperation;
    readGeneration += 1;
    setConnectingKind("telegram");
    setActionError(null);
    try {
      const started = await api.startTelegramAuth({ bot_token: token });
      if (operation !== authOperation || !mounted || !props.shown) return;
      showTelegramPair(started);
    } catch {
      if (mounted && operation === authOperation) {
        setActionError(t("settings.channels.telegram.error.connect"));
      }
    } finally {
      if (mounted && operation === authOperation) setConnectingKind(null);
    }
  }

  async function patchChannel(
    kind: ChannelKindId,
    values: { target_bot_id?: string; sync_mode?: ChannelSyncMode; follow_primary?: boolean },
  ) {
    const current = connectionFor(kind);
    if (!current || busyKind() !== null || connectingKind() !== null) return;
    readGeneration += 1;
    setBusyKind(kind);
    setActionError(null);
    try {
      const updated = await api.patchChannel(current.kind, values);
      if (mounted) setConnectionFor(kind, updated);
    } catch {
      if (mounted) setActionError(t("settings.channels.error.save"));
    } finally {
      if (mounted) {
        setSyncDrafts((prev) => {
          const next = { ...prev };
          delete next[kind];
          return next;
        });
        setBusyKind(null);
      }
    }
  }

  async function disconnectChannel(kind: ChannelKindId) {
    const current = connectionFor(kind);
    if (!current || busyKind() !== null || connectingKind() !== null) return;
    authOperation += 1;
    readGeneration += 1;
    closeAuth();
    setBusyKind(kind);
    setActionError(null);
    try {
      await api.disconnectChannel(current.kind);
      if (!mounted) return;
      setConnectionFor(kind, null);
      setArmedDisconnect(null);
      if (kind === "telegram") {
        setEditingTelegramToken(false);
        setTelegramToken("");
      }
    } catch {
      if (mounted) {
        setActionError(
          kind === "telegram"
            ? t("settings.channels.telegram.error.disconnect")
            : t("settings.channels.error.disconnect"),
        );
      }
    } finally {
      if (mounted) {
        setSyncDrafts((prev) => {
          const next = { ...prev };
          delete next[kind];
          return next;
        });
        setBusyKind(null);
      }
    }
  }

  const weixinStatusText = (current: WeixinScan) =>
    current.status === "scanned"
      ? t("settings.channels.scan.scanned")
      : t("settings.channels.scan.waiting");

  const primaryBotName = () => {
    const primary = props.bots?.find((bot) => bot.primary);
    return primary?.name ?? null;
  };

  function renderTargetRow(kind: ChannelKindId, current: ChannelSummary) {
    const bots = props.bots;
    const disabled = () => busyKind() !== null || connectingKind() !== null;
    if (bots && bots.length > 0) {
      const selectedValue = () =>
        current.target_follows_primary || !current.target_bot_id
          ? FOLLOW_PRIMARY_VALUE
          : current.target_bot_id;
      const primaryName = primaryBotName();
      const followOptionLabel = primaryName
        ? t("settings.channels.target.followOptionNamed", { name: primaryName })
        : t("settings.channels.target.followOption");
      const channelLabel =
        kind === "telegram"
          ? t("settings.channels.telegram.name")
          : t("settings.channels.weixin.name");
      return (
        <div class="row">
          <div class="row__text">
            <span class="row__name">{t("settings.channels.target.label")}</span>
            <span class="row__meta">{t("settings.channels.target.note")}</span>
          </div>
          <Select
            inline
            size="sm"
            name={`${kind}_target_bot`}
            ariaLabel={t("settings.channels.target.selectLabel", { channel: channelLabel })}
            value={selectedValue()}
            disabled={disabled()}
            onChange={(event) => {
              const value = event.currentTarget.value;
              if (value === FOLLOW_PRIMARY_VALUE) {
                void patchChannel(kind, { follow_primary: true });
              } else {
                void patchChannel(kind, { target_bot_id: value });
              }
            }}
          >
            <option value={FOLLOW_PRIMARY_VALUE}>{followOptionLabel}</option>
            <For each={bots}>{(bot) => <option value={bot.id}>{bot.name}</option>}</For>
          </Select>
        </div>
      );
    }

    const info = targetOf(current);
    return (
      <div class="row">
        <div class="row__text">
          <Show
            when={info.kind !== "legacy"}
            fallback={
              <>
                <span class="row__name">{t("settings.channels.target.label")}</span>
                <span class="row__meta">{t("settings.channels.target.note")}</span>
              </>
            }
          >
            <span class="row__name">{info.text}</span>
            <Show when={info.hint}>{(hint) => <span class="row__meta">{hint()}</span>}</Show>
          </Show>
        </div>
        <Show
          when={info.kind === "legacy"}
          fallback={
            <Show when={info.kind === "chosen"}>
              <div class="row__actions">
                <Button
                  variant="quiet"
                  size="sm"
                  disabled={disabled()}
                  onClick={() => void patchChannel(kind, { follow_primary: true })}
                >
                  {t("settings.channels.target.follow")}
                </Button>
              </div>
            </Show>
          }
        >
          <span class="channels-section__value">{info.text}</span>
        </Show>
      </div>
    );
  }

  function renderSyncGroup(kind: ChannelKindId, current: ChannelSummary) {
    const choices = syncChoicesFor(kind);
    const activeChoice = () => syncDrafts()[kind] ?? syncModeOf(current);
    const disabled = () => busyKind() !== null || connectingKind() !== null;
    return (
      <div class="settings-group">
        <h3 class="settings-group__title">
          {kind === "telegram"
            ? t("settings.channels.sync.telegram.title")
            : t("settings.channels.sync.title")}
        </h3>
        <p class="settings-group__note">
          {kind === "telegram"
            ? t("settings.channels.sync.telegram.privacy")
            : t("settings.channels.sync.privacy")}
        </p>
        <div class="rows" role="radiogroup" aria-label={t("settings.channels.sync.label")}>
          <For each={choices}>
            {(choice) => (
              <Radio
                class="row"
                name={`${kind}_channel_sync_mode`}
                value={choice.value}
                checked={activeChoice() === choice.value}
                disabled={disabled()}
                onChange={() => {
                  if (choice.value !== syncModeOf(current)) {
                    setSyncDrafts((prev) => ({ ...prev, [kind]: choice.value }));
                    void patchChannel(kind, { sync_mode: wireSyncMode(kind, choice.value) });
                  }
                }}
              >
                <span class="row__text">
                  <span class="row__name">{t(choice.label)}</span>
                  <span class="row__meta">{t(choice.hint)}</span>
                </span>
              </Radio>
            )}
          </For>
        </div>
      </div>
    );
  }

  function renderTelegramTokenForm(isReconnect: boolean) {
    const busy = () => busyKind() !== null || connectingKind() !== null;
    return (
      <form
        class="channels-telegram__form"
        onSubmit={(event) => {
          event.preventDefault();
          void beginTelegramAuth();
        }}
      >
        <p class="row__meta">{t("settings.channels.telegram.steps")}</p>
        <div class="channels-telegram__controls">
          <PasswordInput
            name="telegram_bot_token"
            size="sm"
            value={telegramToken()}
            placeholder={t("settings.channels.telegram.token.placeholder")}
            ariaLabel={t("settings.channels.telegram.token.label")}
            showLabel={t("settings.channels.telegram.token.show")}
            hideLabel={t("settings.channels.telegram.token.hide")}
            autocomplete="off"
            spellcheck={false}
            disabled={busy()}
            onInput={(event) => setTelegramToken(event.currentTarget.value)}
          />
          <div class="channels-telegram__actions">
            <Show when={isReconnect}>
              <Button
                variant="quiet"
                size="sm"
                disabled={busy()}
                onClick={() => {
                  setEditingTelegramToken(false);
                  setTelegramToken("");
                  setActionError(null);
                }}
              >
                {t("settings.channels.telegram.pair.cancel")}
              </Button>
            </Show>
            <Button
              type="submit"
              variant="primary"
              size="sm"
              disabled={busy() || telegramToken().trim().length === 0}
              onClick={(event) => {
                scanTrigger = event.currentTarget;
              }}
            >
              {connectingKind() === "telegram"
                ? t("settings.channels.telegram.connecting")
                : t("settings.channels.telegram.connect")}
            </Button>
          </div>
        </div>
      </form>
    );
  }

  return (
    <Show when={props.shown}>
      <section
        class="settings-section channels-section"
        aria-busy={read() === "loading" ? "true" : "false"}
      >
        <Show
          when={activeAuth()}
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
                {/* WeChat (ClawBot) channel */}
                <Show
                  when={weixinEnabled()}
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
                    when={weixinConnection()}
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
                            disabled={connectingKind() !== null || busyKind() !== null}
                            onClick={(event) => {
                              scanTrigger = event.currentTarget;
                              void beginWeixinAuth();
                            }}
                          >
                            {connectingKind() === "weixin"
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
                              <span class="row__name">{channelDisplayName(current())}</span>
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

                          <Show when={activeChannelError(current())}>
                            {(message) => (
                              <div class="row" role="status">
                                <span class="row__meta">
                                  {channelErrorText("weixin", message())}
                                </span>
                              </div>
                            )}
                          </Show>

                          {renderTargetRow("weixin", current())}

                          <div class="row">
                            <div class="row__actions">
                              <Button
                                variant={
                                  current().status === "reauth_required" ? "primary" : "quiet"
                                }
                                disabled={busyKind() !== null || connectingKind() !== null}
                                onClick={(event) => {
                                  scanTrigger = event.currentTarget;
                                  void beginWeixinAuth();
                                }}
                              >
                                {connectingKind() === "weixin"
                                  ? t("settings.channels.scan.connecting")
                                  : t("settings.channels.rescan")}
                              </Button>
                              <InlineConfirm
                                armed={armedDisconnect() === "weixin"}
                                label={t("settings.channels.disconnect")}
                                confirmLabel={t("settings.channels.disconnect.confirm")}
                                hint={t("settings.channels.disconnect.hint")}
                                disabled={busyKind() !== null || connectingKind() !== null}
                                working={busyKind() === "weixin"}
                                onArm={() => {
                                  setActionError(null);
                                  setArmedDisconnect("weixin");
                                }}
                                onCancel={() => {
                                  setActionError(null);
                                  setArmedDisconnect(null);
                                }}
                                onConfirm={() => disconnectChannel("weixin")}
                              />
                            </div>
                          </div>
                        </div>

                        {renderSyncGroup("weixin", current())}
                      </>
                    )}
                  </Show>
                </Show>

                {/* Telegram channel */}
                <div class="settings-group channels-section__provider">
                  <Show
                    when={telegramEnabled()}
                    fallback={
                      <div class="rows">
                        <div class="row">
                          <span class="channels-section__icon">
                            <Icon name="message" size="sm" />
                          </span>
                          <div class="row__text">
                            <span class="row__name">{t("settings.channels.telegram.name")}</span>
                            <span class="row__meta">
                              {t("settings.channels.telegram.disabled")}
                            </span>
                          </div>
                        </div>
                      </div>
                    }
                  >
                    <Show
                      when={telegramConnection()}
                      fallback={
                        <div class="rows">
                          <div class="row channels-telegram__header">
                            <span class="channels-section__icon">
                              <Icon name="message" size="sm" />
                            </span>
                            <div class="row__text">
                              <span class="row__name">{t("settings.channels.telegram.name")}</span>
                              <span class="row__meta">{t("settings.channels.telegram.intro")}</span>
                            </div>
                          </div>
                          <div class="row">{renderTelegramTokenForm(false)}</div>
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
                                <span class="row__name">{channelDisplayName(current())}</span>
                              </div>
                              <StatePill
                                state={pillOf(current()).state}
                                label={pillOf(current()).label}
                              />
                            </div>

                            <Show when={activeChannelError(current())}>
                              {(message) => (
                                <div class="row" role="status">
                                  <span class="row__meta">
                                    {channelErrorText("telegram", message())}
                                  </span>
                                </div>
                              )}
                            </Show>

                            {renderTargetRow("telegram", current())}

                            <Show when={editingTelegramToken()}>
                              <div class="row">{renderTelegramTokenForm(true)}</div>
                            </Show>

                            <div class="row">
                              <div class="row__actions">
                                <Show when={!editingTelegramToken()}>
                                  <Button
                                    variant={
                                      current().status === "reauth_required" ? "primary" : "quiet"
                                    }
                                    disabled={busyKind() !== null || connectingKind() !== null}
                                    onClick={() => {
                                      setActionError(null);
                                      setEditingTelegramToken(true);
                                    }}
                                  >
                                    {t("settings.channels.telegram.reconnect")}
                                  </Button>
                                </Show>
                                <InlineConfirm
                                  armed={armedDisconnect() === "telegram"}
                                  label={t("settings.channels.disconnect")}
                                  confirmLabel={t("settings.channels.disconnect.confirm")}
                                  hint={t("settings.channels.telegram.disconnect.hint")}
                                  disabled={busyKind() !== null || connectingKind() !== null}
                                  working={busyKind() === "telegram"}
                                  onArm={() => {
                                    setActionError(null);
                                    setArmedDisconnect("telegram");
                                  }}
                                  onCancel={() => {
                                    setActionError(null);
                                    setArmedDisconnect(null);
                                  }}
                                  onConfirm={() => disconnectChannel("telegram")}
                                />
                              </div>
                            </div>
                          </div>

                          {renderSyncGroup("telegram", current())}
                        </>
                      )}
                    </Show>
                  </Show>
                </div>
              </Show>

              <Show when={bothSmart()}>
                <p class="channels-section__notice channels-section__notice--quiet" role="note">
                  <Icon name="info" size="sm" />
                  <span>{t("settings.channels.bothSmart")}</span>
                </p>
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
          {(auth) => (
            <Show
              when={auth().kind === "telegram"}
              fallback={(() => {
                const current = () => auth() as WeixinScan;
                return (
                  <div class="channels-scan">
                    <Show when={!props.onHead}>
                      <PageHeader
                        variant="subpage"
                        class="channels-scan__head"
                        title={t("settings.channels.scan.title")}
                        backLabel={t("settings.channels.scan.close")}
                        onBack={() => closeAuth()}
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
                          when={connectingKind() === "weixin"}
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
                        {weixinStatusText(current())}
                      </p>
                    </Show>
                    <footer class="channels-scan__foot">
                      <Button variant="quiet" onClick={() => closeAuth()}>
                        {t("settings.channels.scan.close")}
                      </Button>
                      <Show when={current().status === "expired"}>
                        <Button
                          variant="primary"
                          disabled={connectingKind() !== null}
                          onClick={() => void refreshWeixinAuth()}
                        >
                          {connectingKind() === "weixin"
                            ? t("settings.channels.scan.connecting")
                            : t("settings.channels.scan.refresh")}
                        </Button>
                      </Show>
                    </footer>
                  </div>
                );
              })()}
            >
              {(() => {
                const current = () => auth() as TelegramPair;
                return (
                  <div class="channels-scan">
                    <Show when={!props.onHead}>
                      <PageHeader
                        variant="subpage"
                        class="channels-scan__head"
                        title={t("settings.channels.telegram.pair.title")}
                        backLabel={t("settings.channels.telegram.pair.cancel")}
                        onBack={() => closeAuth()}
                      />
                    </Show>
                    <div class="channels-scan__notes">
                      <p>
                        {t("settings.channels.telegram.pair.instructions", {
                          username: current().botUsername,
                        })}
                      </p>
                      <p>{t("settings.channels.sync.telegram.privacy")}</p>
                    </div>
                    <Show when={actionError()}>
                      {(message) => <Banner tone="error">{message()}</Banner>}
                    </Show>
                    <Show
                      when={current().status !== "expired"}
                      fallback={
                        <p class="channels-scan__expired" role="status">
                          {t("settings.channels.telegram.pair.expired")}
                        </p>
                      }
                    >
                      <QrCode
                        value={current().deepLink}
                        label={t("settings.channels.telegram.pair.qr")}
                      />
                      <CopyableValue
                        class="channels-telegram__link-row"
                        valueClass="channels-telegram__link"
                        value={current().deepLink}
                        href={current().deepLink}
                        copyLabel={t("settings.channels.telegram.pair.copy")}
                        copiedLabel={t("settings.channels.telegram.pair.copied")}
                        failedLabel={t("settings.channels.telegram.pair.copyFailed")}
                      />
                      <p class="channels-scan__status" role="status">
                        {t("settings.channels.telegram.pair.waiting")}
                      </p>
                    </Show>
                    <footer class="channels-scan__foot">
                      <Button variant="quiet" onClick={() => closeAuth()}>
                        {t("settings.channels.telegram.pair.cancel")}
                      </Button>
                      <Show when={current().status !== "expired"}>
                        <Button
                          variant="primary"
                          href={current().deepLink}
                          target="_blank"
                          rel="noopener noreferrer"
                        >
                          {t("settings.channels.telegram.pair.open")}
                        </Button>
                      </Show>
                    </footer>
                  </div>
                );
              })()}
            </Show>
          )}
        </Show>
      </section>
    </Show>
  );
}
