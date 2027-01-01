// The top-level Automations view: every Automation the signed-in User may
// manage, across the Bots they can use. It is the one complete management
// page: filter by Bot, pause or resume, run now, read recent firings, delete,
// and start a natural-language change in the Bot's own Chat. BotPanel and the
// Chat sidebar keep only a light preview that leads here.

import type { JSX } from "@solidjs/web";
import {
  type Accessor,
  createEffect,
  createMemo,
  createSignal,
  createUniqueId,
  For,
  onCleanup,
  Show,
  untrack,
} from "solid-js";
import { BotAvatar } from "@/entities/bot";
import type {
  Account,
  AutomationFireView,
  AutomationView,
  Bot,
  Commands,
  WebhookAuthMode,
  WebhookReachability,
} from "@/shared/api";
import { locale, t } from "@/shared/i18n";
import {
  AUTOMATIONS_PUSH_HINT_DISMISS_KEY,
  type DevicePushSettingController,
  dismiss as dismissHint,
  dismissed as hintDismissed,
  subscribeDismissSync,
} from "@/shared/lib/browser";
import { messageFor } from "@/shared/lib/errors";
import { compareSeq } from "@/shared/lib/primitives";
import ActionMenu from "@/shared/ui/ActionMenu";
import Badge from "@/shared/ui/Badge";
import Banner from "@/shared/ui/Banner";
import Button from "@/shared/ui/Button";
import EmptyState from "@/shared/ui/EmptyState";
import FilterChip from "@/shared/ui/FilterChip";
import IconButton from "@/shared/ui/IconButton";
import InlineConfirm from "@/shared/ui/InlineConfirm";
import { MenuItem, MenuPanel } from "@/shared/ui/Menu";
import PageHeader from "@/shared/ui/PageHeader";
import PushPromptBanner, {
  createPushPromptAttempt,
  pushPromptPermissionAllows,
} from "@/shared/ui/PushPromptBanner";
import { LoadingState } from "@/shared/ui/Spinner";
import Switch from "@/shared/ui/Switch";
import Tooltip from "@/shared/ui/Tooltip";
import {
  automationAbsolute,
  automationNext,
  automationWhen,
  automationWorkdayHint,
} from "../model/automation";
import WebhookSetup from "./WebhookSetup";
import "./AutomationsPage.css";

interface AutomationsPageProps {
  open: boolean;
  commands: Commands;
  bots: Bot[];
  // The signed-in Account: an owner/admin may pause and resume all
  // Automations; every other reader sees the status read-only.
  account?: Account;
  soloLocal?: boolean;
  // The live Space policy from the shell, when it has one. A SpaceUpdated
  // event answers here immediately; a read of the page answers when absent.
  spacePaused?: boolean | null;
  // Opens a Bot's Chat with the prompt the reader should finish. Creating or
  // changing an Automation is a conversation with the Bot, never a form here.
  onCompose: (bot: Bot, prefill: string) => void;
  // A tick raised when a record event may have changed Automation state, so an
  // open page refreshes the rows and any expanded history.
  events?: Accessor<number>;
  // The workspace's shared device push controller and Space notification state.
  // Optional so standalone renders and tests keep their quiet defaults.
  devicePush?: DevicePushSettingController;
  spaceMuted?: boolean;
  mutesLoaded?: boolean;
  // Suppresses this prompt while the PWA roster banner is already on screen.
  suppressNotifyHint?: boolean;
  // Whether the Space enabled Webhook triggers; setup stays hidden while off.
  webhookEnabled?: boolean;
  // What the Space's bootstrap says about external Webhook reachability.
  webhookReachability?: WebhookReachability;
  webhookBaseOrigin?: string | null;
  // Opens Remote Access in the desktop shell, when this shell exposes it.
  onOpenRemoteAccess?: () => void;
  // Opens Settings → Preferences with the concurrency fold expanded, for a
  // throttled Automation an admin can unblock by raising the Space limit.
  onOpenConcurrencySettings?: () => void;
  onOpenBot: (bot: Bot) => void;
  onBack: () => void;
  /** Declares the page's head to the Settings dialog that embeds it. */
  onHead?: (head: AutomationsHead | null) => void;
}

/** What Settings' fixed header shows while the Automations section owns the pane. */
export interface AutomationsHead {
  title?: string;
  action?: JSX.Element;
  backLabel?: string;
  onBack?: () => void;
  backDisabled?: boolean;
  subpageDepth?: 1 | 2;
}

function stateOf(
  work: AutomationView,
  spacePaused: boolean,
  soloLocal = false,
): { label: string; kind: string } {
  if (work.done) return { label: t("bot.automation.status.done"), kind: "done" };
  if (work.paused) return { label: t("bot.automation.status.paused"), kind: "paused" };
  if (work.failures > 0) {
    return {
      label:
        work.failures === 1
          ? t("bot.automation.status.failureOne")
          : t("bot.automation.status.failures", { count: work.failures }),
      kind: "failed",
    };
  }
  if (spacePaused) {
    return {
      label: t(
        soloLocal ? "automations.state.waitingSpacePersonal" : "automations.state.waitingSpace",
      ),
      kind: "active",
    };
  }
  return { label: t("automations.state.enabled"), kind: "active" };
}

// The switch names the change it applies, with the Automation it belongs to.
function pauseLabel(work: AutomationView): string {
  const action = work.paused ? t("automations.resume") : t("automations.pause");
  return `${action} ${work.name}`;
}

function outcomeOf(firing: AutomationFireView): { label: string; kind: string } {
  const outcome = firing.outcome;
  if (outcome.kind === "started") {
    return {
      label: t(
        outcome.check ? "bot.automation.outcome.startedChanged" : "bot.automation.outcome.started",
      ),
      kind: "started",
    };
  }
  if (outcome.kind === "checked") {
    return { label: t("bot.automation.outcome.checked"), kind: "checked" };
  }
  return { label: t(`bot.automation.skip.${outcome.reason}`), kind: "skipped" };
}

function runResult(firing: AutomationFireView): string | null {
  switch (firing.run_status) {
    case "failed":
      return t("bot.automation.run.failed");
    case "cancelled":
      return t("bot.automation.run.cancelled");
    case "succeeded":
      return t("bot.automation.run.succeeded");
    case "running":
      return t("bot.automation.run.running");
    case "waiting":
      return t("bot.automation.run.waiting");
    case "queued":
      return t("bot.automation.run.queued");
    default:
      return null;
  }
}

function webhookStatus(work: AutomationView, configured: boolean): string {
  const parts = [
    configured
      ? t("automations.webhook.status.secretReady")
      : t("automations.webhook.status.secretNeeded"),
  ];
  if (work.webhook_queued_count > 0) {
    parts.push(t("automations.webhook.status.queued", { count: work.webhook_queued_count }));
  }
  return parts.join(" · ");
}

function AutomationFiring(props: {
  firing: AutomationFireView;
  timeZone: string;
  canAdjustLimits: boolean;
  onAdjustConcurrency?: () => void;
}) {
  const outcome = () => outcomeOf(props.firing);
  const skipDetail = () =>
    props.firing.outcome.kind === "skipped" ? props.firing.outcome.detail || null : null;
  const throttled = () =>
    props.firing.outcome.kind === "skipped" && props.firing.outcome.reason === "throttled";
  const result = () => runResult(props.firing);
  const hasResult = () => props.firing.run_status !== undefined && props.firing.run_status !== null;
  return (
    <li class="automations-page__firing">
      <div class="automations-page__firing-head">
        <Badge class={`automations-page__outcome automations-page__outcome--${outcome().kind}`}>
          {outcome().label}
        </Badge>
        <time datetime={props.firing.fired_at}>
          {automationAbsolute(props.firing.fired_at, props.timeZone, locale())}
        </time>
      </div>
      <Show when={skipDetail()}>
        {(detail) => (
          <p class="automations-page__history-error" role="alert">
            {detail()}
          </p>
        )}
      </Show>
      <Show when={throttled() && props.canAdjustLimits && props.onAdjustConcurrency}>
        <div class="automations-page__firing-actions">
          <Button variant="link" size="sm" onClick={() => props.onAdjustConcurrency?.()}>
            {t("automations.throttled.adjustLimits")}
          </Button>
        </div>
      </Show>
      <Show when={hasResult()}>
        <Show when={result()}>
          {(label) => <p class="automations-page__run-result">{label()}</p>}
        </Show>
        <Show when={props.firing.run_error}>
          {(error) => (
            <p class="automations-page__history-error" role="alert">
              {error()}
            </p>
          )}
        </Show>
      </Show>
    </li>
  );
}

interface AutomationRowProps {
  work: AutomationView;
  bot: Bot | undefined;
  commands: Commands;
  spacePaused: boolean;
  soloLocal: boolean;
  busy: boolean;
  pendingPaused: boolean | undefined;
  armedDelete: boolean;
  expanded: boolean;
  history: AutomationFireView[] | undefined;
  historyError: string | null;
  webhookEnabled: boolean;
  webhookSetupOpen: boolean;
  webhookSecretConfigured: boolean;
  webhookReachability: WebhookReachability;
  webhookBaseOrigin: string | null;
  canAdjustLimits: boolean;
  onAdjustConcurrency?: () => void;
  onPause: (work: AutomationView, paused: boolean) => void;
  onRun: (work: string) => void;
  onOpenBot: (bot: Bot) => void;
  onChangeInChat: () => void;
  onToggleHistory: () => void;
  onRetryHistory: () => void;
  onArmDelete: () => void;
  onCancelDelete: () => void;
  onDelete: () => Promise<void>;
  onToggleWebhookSetup: () => void;
  onCloseWebhookSetup: () => void;
  onWebhookSecretConfigured: (mode: WebhookAuthMode) => void;
  onWebhookWorkChanged: (work: AutomationView) => Promise<void> | void;
  onOpenRemoteAccess?: () => void;
}

function AutomationRow(props: AutomationRowProps) {
  let menuTrigger: HTMLButtonElement | undefined;
  const setupId = createUniqueId();
  const state = () => stateOf(props.work, props.spacePaused, props.soloLocal);
  const canManage = () => props.work.can_manage === true;
  const isWebhook = () => props.work.trigger.kind === "webhook";
  const setupAvailable = () => canManage() && props.webhookEnabled && isWebhook();
  return (
    <li class="automations-page__row" data-work={props.work.work}>
      <div class="automations-page__text">
        <span class="automations-page__name">{props.work.name}</span>
        <span class="automations-page__meta">
          {automationWhen(props.work.trigger, props.work.time_zone, locale())}
        </span>
        <Show when={!isWebhook()}>
          <span class="automations-page__meta">
            {automationNext(props.work.next_due, props.work.time_zone, locale())}
          </span>
        </Show>
        <Show when={isWebhook()}>
          <span class="automations-page__hint" data-webhook-status={props.work.work}>
            {webhookStatus(props.work, props.webhookSecretConfigured)}
          </span>
        </Show>
        <Show
          when={automationWorkdayHint(
            props.work.trigger,
            props.work.next_due,
            props.work.time_zone,
            locale(),
            props.work.workday_calendar_known,
          )}
        >
          {(hint) => <span class="automations-page__hint">{hint()}</span>}
        </Show>
        <Show when={props.work.trigger.kind === "watch"}>
          <span class="automations-page__hint">{t("bot.automation.watcherHint")}</span>
        </Show>
      </div>
      <span class={`automations-page__state automations-page__state--${state().kind}`}>
        {state().label}
      </span>
      <div class="automations-page__actions">
        <Show when={!props.work.done && canManage()}>
          <Switch
            class="automations-page__switch"
            checked={!(props.pendingPaused === undefined ? props.work.paused : props.pendingPaused)}
            disabled={props.busy}
            ariaLabel={pauseLabel(props.work)}
            onChange={(on) => props.onPause(props.work, !on)}
          />
          <Show when={!props.work.paused && (!isWebhook() || props.webhookEnabled)}>
            <Tooltip content={t("automations.runPaused")} disabled={!props.spacePaused}>
              <Button
                variant="quiet"
                disabled={props.busy || props.spacePaused}
                onClick={() => props.onRun(props.work.work)}
              >
                {t("automations.runNow")}
              </Button>
            </Tooltip>
          </Show>
        </Show>
        <Show when={props.bot}>
          {(bot) => (
            <Button variant="quiet" onClick={() => props.onOpenBot(bot())}>
              {t("automations.openBot")}
            </Button>
          )}
        </Show>
        <Show when={setupAvailable()}>
          <Button
            variant="quiet"
            ariaExpanded={props.webhookSetupOpen}
            ariaControls={props.webhookSetupOpen ? setupId : undefined}
            onClick={props.onToggleWebhookSetup}
          >
            {props.webhookSetupOpen
              ? t("automations.webhook.setup.hide")
              : t("automations.webhook.setup")}
          </Button>
        </Show>
        <ActionMenu
          label={t("notify.rowMenu", { name: props.work.name })}
          actionSize="md"
          onTrigger={(element) => {
            menuTrigger = element;
          }}
          items={[
            {
              label: props.expanded
                ? t("bot.automation.action.hideHistory")
                : t("bot.automation.action.history"),
              icon: "clock",
              onSelect: props.onToggleHistory,
            },
            {
              label: t("automations.editInChat"),
              icon: "edit",
              onSelect: props.onChangeInChat,
            },
            ...(canManage()
              ? [
                  {
                    label: t("bot.automation.action.delete"),
                    icon: "trash" as const,
                    danger: true,
                    disabled: props.busy,
                    onSelect: props.onArmDelete,
                  },
                ]
              : []),
          ]}
        />
        <Show when={canManage()}>
          <InlineConfirm
            armed={props.armedDelete}
            label={t("bot.automation.action.delete")}
            confirmLabel={t("bot.automation.action.confirmDelete")}
            hint={t("bot.automation.delete.confirm", { name: props.work.name })}
            disabled={props.busy}
            hiddenTrigger
            fallback={() => menuTrigger}
            onArm={props.onArmDelete}
            onCancel={props.onCancelDelete}
            onConfirm={props.onDelete}
          />
        </Show>
      </div>
      <Show when={setupAvailable() && props.webhookSetupOpen}>
        <WebhookSetup
          id={setupId}
          work={props.work}
          commands={props.commands}
          bot={props.bot}
          reachability={props.webhookReachability}
          baseOrigin={props.webhookBaseOrigin}
          secretConfigured={props.webhookSecretConfigured}
          onSecretConfigured={props.onWebhookSecretConfigured}
          onWorkChanged={props.onWebhookWorkChanged}
          onOpenBot={props.onOpenBot}
          onOpenRemoteAccess={props.onOpenRemoteAccess}
          onClose={props.onCloseWebhookSetup}
        />
      </Show>
      <Show when={props.expanded}>
        <div class="automations-page__history" data-automations-history={props.work.work}>
          <div class="automations-page__history-head">
            <h3>{t("bot.automation.history.title")}</h3>
            <Show when={props.history}>
              {(rows) => (
                <span class="automations-page__history-count">
                  {t("bot.automation.history.count", { count: rows().length })}
                </span>
              )}
            </Show>
          </div>
          <Show
            when={props.history}
            fallback={
              <Show
                when={props.historyError}
                fallback={
                  <LoadingState
                    class="automations-page__history-note"
                    label={t("bot.automation.history.loading")}
                  />
                }
              >
                {(error) => (
                  <div class="automations-page__history-failed" role="alert">
                    <p>{error()}</p>
                    <Button variant="quiet" onClick={props.onRetryHistory}>
                      {t("bot.automation.retry")}
                    </Button>
                  </div>
                )}
              </Show>
            }
          >
            {(rows) => (
              <Show
                when={rows().length > 0}
                fallback={
                  <p class="automations-page__history-note" role="status">
                    {t("bot.automation.history.empty")}
                  </p>
                }
              >
                <ol class="automations-page__firings">
                  <For each={rows()}>
                    {(firing) => (
                      <AutomationFiring
                        firing={firing}
                        timeZone={props.work.time_zone}
                        canAdjustLimits={props.canAdjustLimits}
                        onAdjustConcurrency={props.onAdjustConcurrency}
                      />
                    )}
                  </For>
                </ol>
              </Show>
            )}
          </Show>
        </div>
      </Show>
    </li>
  );
}

export default function AutomationsPage(props: AutomationsPageProps) {
  const [rows, setRows] = createSignal<AutomationView[]>([]);
  const [spacePaused, setSpacePaused] = createSignal(false);
  const [armingPauseAll, setArmingPauseAll] = createSignal(false);
  const [savingPauseAll, setSavingPauseAll] = createSignal(false);
  const [loading, setLoading] = createSignal(false);
  const [loaded, setLoaded] = createSignal(false);
  // A refused read and a refused action are different failures: only the read
  // can be answered by reading again, so only the read owns a retry.
  const [readError, setReadError] = createSignal<string | null>(null);
  const [actionError, setActionError] = createSignal<string | null>(null);
  const [busy, setBusy] = createSignal<string | null>(null);
  const [pendingPause, setPendingPause] = createSignal<{ work: string; paused: boolean } | null>(
    null,
  );
  // Which Bot the list is narrowed to; null shows every Bot.
  const [botFilter, setBotFilter] = createSignal<string | null>(null);
  // One row's recent firings, read on demand and kept while the page stays open.
  const [expanded, setExpanded] = createSignal<Record<string, boolean>>({});
  const [histories, setHistories] = createSignal<Record<string, AutomationFireView[]>>({});
  const [historyErrors, setHistoryErrors] = createSignal<Record<string, string | null>>({});
  const [armedDelete, setArmedDelete] = createSignal<string | null>(null);
  // One Webhook setup panel at a time; closing or switching rows drops its
  // one-time secret with the component instance.
  const [expandedWebhook, setExpandedWebhook] = createSignal<string | null>(null);
  // A freshly issued secret answers as configured before the next list read,
  // keyed by the auth mode it was issued for so a mode switch retires it.
  const [webhookConfigured, setWebhookConfigured] = createSignal<Record<string, WebhookAuthMode>>(
    {},
  );
  const [newBotMenu, setNewBotMenu] = createSignal(false);
  let newBotTrigger: HTMLButtonElement | undefined;
  let reads = 0;
  let policyVersion = 0;
  let historyGeneration = 0;
  let seenEvents: number | undefined;
  const historyReads: Record<string, number> = {};

  // The shell's live pause state reaches this page from a SpaceUpdated event
  // without a reload; this page's own policy read stays the fallback while
  // the shell has not heard one yet.
  createEffect(
    () => props.spacePaused,
    (live) => {
      if (typeof live !== "boolean") return;
      policyVersion += 1;
      setSpacePaused(live);
    },
  );

  const canManagePolicy = () => props.account?.is_admin === true || props.account?.role === "owner";

  async function load(): Promise<void> {
    const read = ++reads;
    const policyAtRead = policyVersion;
    setLoading(true);
    setReadError(null);
    try {
      const [works, space] = await Promise.all([
        props.commands.command("automation_list", {}),
        props.commands.command("space_settings"),
      ]);
      if (read !== reads) return;
      setRows(Array.isArray(works) ? works : []);
      if (policyAtRead === policyVersion) {
        setSpacePaused(space.automations_paused === true);
      }
      setLoaded(true);
    } catch {
      if (read !== reads) return;
      setReadError(t("automations.loadFailed"));
      if (!loaded()) setRows([]);
    } finally {
      if (read === reads) setLoading(false);
    }
  }

  createEffect(
    () => props.open,
    (open) => {
      if (!open) return;
      // Opening the page starts from a clean slate; a refusal the reader
      // already dismissed with Back does not follow them in.
      setActionError(null);
      setBotFilter(null);
      setExpanded({});
      setHistories({});
      setHistoryErrors({});
      setArmedDelete(null);
      setExpandedWebhook(null);
      setWebhookConfigured({});
      historyGeneration += 1;
      void load();
    },
  );

  createEffect(
    () => props.webhookEnabled,
    (enabled) => {
      if (enabled !== true) setExpandedWebhook(null);
    },
  );

  // A live Firing or Run finish re-reads the rows and any history the reader
  // already opened, so an expanded history follows its Run without reopening.
  createEffect(
    () => props.events?.(),
    (tick) => {
      if (tick === undefined) return;
      if (seenEvents === undefined) {
        seenEvents = tick;
        return;
      }
      if (tick === seenEvents) return;
      seenEvents = tick;
      if (!untrack(() => props.open)) return;
      void load();
      const refresh = untrack(() =>
        Object.entries(expanded())
          .filter(([work, open]) => open && histories()[work] !== undefined)
          .map(([work]) => work),
      );
      for (const work of refresh) {
        void loadHistory(work);
      }
    },
  );

  const groups = createMemo(() => {
    const byBot = new Map<string, AutomationView[]>();
    for (const row of rows()) {
      const known = byBot.get(row.bot);
      if (known) known.push(row);
      else byBot.set(row.bot, [row]);
    }
    return [...byBot.entries()].map(([id, works]) => ({
      id,
      bot: props.bots.find((known) => known.id === id),
      works: works.sort((left, right) => compareSeq(left.seq, right.seq)),
    }));
  });

  // The Bot filter only offers Bots that currently have an Automation. A Bot
  // whose last Automation was deleted drops its narrowing with it.
  const filterOptions = createMemo(() => {
    const counts = new Map<string, number>();
    for (const row of rows()) counts.set(row.bot, (counts.get(row.bot) ?? 0) + 1);
    return [...counts.entries()].map(([id, count]) => ({
      id,
      count,
      name: props.bots.find((known) => known.id === id)?.name ?? id,
    }));
  });
  const activeFilter = () => {
    const filter = botFilter();
    return filter !== null && rows().some((row) => row.bot === filter) ? filter : null;
  };
  const filteredGroups = () => {
    const filter = activeFilter();
    return filter === null ? groups() : groups().filter((group) => group.id === filter);
  };

  const [notifyHintDismissed, setNotifyHintDismissed] = createSignal(
    hintDismissed(AUTOMATIONS_PUSH_HINT_DISMISS_KEY),
  );
  const notifyHintAttempt = createPushPromptAttempt(() => props.devicePush);
  onCleanup(
    subscribeDismissSync(AUTOMATIONS_PUSH_HINT_DISMISS_KEY, (value) =>
      setNotifyHintDismissed(value),
    ),
  );
  const activeAutomation = () => !spacePaused() && rows().some((row) => !row.paused && !row.done);
  const notifyHintApplies = () => props.open && loaded() && !readError() && activeAutomation();
  const notifyHintTrigger = () =>
    notifyHintApplies() &&
    !notifyHintDismissed() &&
    props.suppressNotifyHint !== true &&
    props.devicePush !== undefined &&
    props.devicePush.permission() === "default";
  const notifyHintVisible = () => {
    const controller = props.devicePush;
    return (
      controller !== undefined &&
      notifyHintApplies() &&
      !notifyHintDismissed() &&
      props.suppressNotifyHint !== true &&
      props.mutesLoaded === true &&
      props.spaceMuted !== true &&
      controller.state() === "off" &&
      pushPromptPermissionAllows(controller, notifyHintAttempt.attempted())
    );
  };
  const notifyHintController = () => (notifyHintVisible() ? (props.devicePush ?? null) : null);
  let notifyHintInitialising = false;
  createEffect(
    () => {
      const controller = props.devicePush;
      if (controller === undefined) return null;
      const loading = controller.state() === "loading";
      return { controller, loading, trigger: loading && notifyHintTrigger() };
    },
    (state) => {
      if (state === null || !state.loading) {
        notifyHintInitialising = false;
        return;
      }
      if (!state.trigger || notifyHintInitialising) return;
      notifyHintInitialising = true;
      void state.controller.initialise();
    },
  );
  function dismissNotifyHint() {
    notifyHintAttempt.reset();
    dismissHint(AUTOMATIONS_PUSH_HINT_DISMISS_KEY);
    setNotifyHintDismissed(true);
  }

  async function setPaused(work: AutomationView, paused: boolean): Promise<void> {
    if (busy() !== null) return;
    setBusy(work.work);
    setPendingPause({ work: work.work, paused });
    setActionError(null);
    try {
      await props.commands.command("automation_update", { work: work.work, paused });
      await load();
    } catch (reason) {
      setActionError(messageFor(reason));
    } finally {
      setPendingPause(null);
      setBusy(null);
    }
  }

  async function runNow(work: string): Promise<void> {
    if (busy() !== null || spacePaused()) return;
    setBusy(work);
    setActionError(null);
    try {
      await props.commands.command("automation_run", { work });
      await load();
    } catch (reason) {
      setActionError(messageFor(reason));
    } finally {
      setBusy(null);
    }
  }

  async function remove(work: AutomationView): Promise<void> {
    if (busy() !== null) return;
    setBusy(work.work);
    setActionError(null);
    try {
      await props.commands.command("automation_remove", { work: work.work });
      setArmedDelete(null);
      await load();
    } catch (reason) {
      setActionError(messageFor(reason));
    } finally {
      setBusy(null);
    }
  }

  async function loadHistory(work: string): Promise<void> {
    const generation = historyGeneration;
    const read = (historyReads[work] ?? 0) + 1;
    historyReads[work] = read;
    setHistoryErrors((current) => ({ ...current, [work]: null }));
    try {
      const history = await props.commands.command("automation_history", {
        work,
        limit: 20,
      });
      if (generation !== historyGeneration || read !== historyReads[work]) return;
      setHistories((current) => ({
        ...current,
        [work]: Array.isArray(history) ? history : [],
      }));
    } catch (reason) {
      if (generation !== historyGeneration || read !== historyReads[work]) return;
      setHistoryErrors((current) => ({ ...current, [work]: messageFor(reason) }));
    }
  }

  function toggleHistory(work: string): void {
    const open = !expanded()[work];
    setExpanded((current) => ({ ...current, [work]: open }));
    if (open && histories()[work] === undefined) void loadHistory(work);
  }

  function toggleWebhookSetup(work: string): void {
    setExpandedWebhook((current) => (current === work ? null : work));
  }

  function closeWebhookSetup(): void {
    setExpandedWebhook(null);
  }

  function markWebhookSecretConfigured(work: string, authMode: WebhookAuthMode): void {
    setWebhookConfigured((current) => ({ ...current, [work]: authMode }));
  }

  function webhookSecretConfigured(work: AutomationView): boolean {
    if (work.webhook_secret_configured) return true;
    if (work.trigger.kind !== "webhook") return false;
    return webhookConfigured()[work.work] === work.trigger.auth_mode;
  }

  async function applyWebhookWork(updated: AutomationView): Promise<void> {
    setWebhookConfigured((current) => {
      if (!(updated.work in current)) return current;
      const next = { ...current };
      delete next[updated.work];
      return next;
    });
    setRows((current) => current.map((row) => (row.work === updated.work ? updated : row)));
    await load();
  }

  function composeCreate(bot: Bot): void {
    setNewBotMenu(false);
    props.onCompose(bot, t("chat.sidebar.scheduleDraft"));
  }

  function composeEdit(bot: Bot, work: AutomationView): void {
    props.onCompose(bot, t("automations.draft.edit", { name: work.name }));
  }

  async function setSpacePausedAll(paused: boolean): Promise<void> {
    if (savingPauseAll()) return;
    setSavingPauseAll(true);
    setActionError(null);
    try {
      const answer = await props.commands.command("space_update", {
        automations_paused: paused,
      });
      policyVersion += 1;
      const next =
        typeof answer?.automations_paused === "boolean" ? answer.automations_paused : paused;
      setSpacePaused(next);
      setArmingPauseAll(false);
    } catch (reason) {
      setActionError(messageFor(reason));
    } finally {
      setSavingPauseAll(false);
    }
  }

  const newAction = (
    <Show when={props.bots.length > 0}>
      <IconButton
        class="automations-page__new"
        variant="quiet"
        icon="plus"
        label={t("automations.new")}
        ref={(element) => {
          newBotTrigger = element;
        }}
        ariaHasPopup="menu"
        ariaExpanded={newBotMenu()}
        onClick={() => setNewBotMenu((open) => !open)}
      />
      <MenuPanel
        anchor={newBotTrigger}
        open={newBotMenu()}
        onClose={() => setNewBotMenu(false)}
        align="end"
        minWidth={200}
        maxWidth={280}
        label={t("automations.new")}
      >
        <For each={props.bots}>
          {(bot) => (
            <MenuItem
              label={bot.name}
              icon="message"
              hint={t("automations.new.hint")}
              onSelect={() => composeCreate(bot)}
            />
          )}
        </For>
      </MenuPanel>
    </Show>
  );

  createEffect(
    () => ({ onHead: props.onHead, title: t("automations.title") }),
    ({ onHead, title }) => {
      if (onHead === undefined) return;
      onHead({ title, action: newAction });
    },
  );
  createEffect(
    () => props.onHead,
    (onHead) => (onHead ? () => onHead(null) : undefined),
  );

  return (
    <Show when={props.open}>
      <section class="automations-page" aria-label={t("automations.title")}>
        <Show when={props.onHead === undefined}>
          <PageHeader
            class="automations-page__head"
            measure="wide"
            backClass="automations-page__back"
            backLabel={t("chat.back")}
            onBack={props.onBack}
            title={t("automations.title")}
            actions={newAction}
          />
        </Show>
        <div class="automations-page__body">
          <div class="automations-page__column">
            <Show when={notifyHintController()}>
              {(controller) => (
                <PushPromptBanner
                  controller={controller()}
                  title={t("notify.prompt.automations.title")}
                  hint={t("notify.prompt.automations.hint")}
                  enableLabel={t("notify.prompt.enable")}
                  enablingLabel={t("notify.prompt.enabling")}
                  dismissLabel={t("notify.prompt.dismiss")}
                  wide
                  onDismiss={dismissNotifyHint}
                  onEnableAttempt={notifyHintAttempt.begin}
                />
              )}
            </Show>
            <Show when={spacePaused() || (loaded() && !readError())}>
              <section
                class="automations-page__policy"
                data-automations-policy={spacePaused() ? "paused" : "running"}
              >
                <Show
                  when={spacePaused()}
                  fallback={
                    <>
                      <div class="automations-page__policy-copy">
                        <p class="automations-page__policy-title">{t("automations.running")}</p>
                        <p class="automations-page__policy-note">{t("automations.running.hint")}</p>
                      </div>
                      <Show when={canManagePolicy()}>
                        <InlineConfirm
                          class="automations-page__policy-action"
                          actionClass="automations-page__policy-action"
                          actionVariant="quiet"
                          tone="neutral"
                          armed={armingPauseAll()}
                          label={t("automations.pauseAll")}
                          confirmLabel={t("automations.pauseAll")}
                          hint={t("automations.pauseAll.confirm")}
                          detail={t("automations.pauseAll.hint")}
                          disabled={savingPauseAll()}
                          working={savingPauseAll()}
                          onArm={() => setArmingPauseAll(true)}
                          onCancel={() => setArmingPauseAll(false)}
                          onConfirm={() => setSpacePausedAll(true)}
                        />
                      </Show>
                    </>
                  }
                >
                  <div class="automations-page__policy-copy">
                    <Banner tone="info">
                      {props.soloLocal
                        ? t("automations.spacePausedPersonal")
                        : t("automations.spacePaused")}
                    </Banner>
                    <p class="automations-page__policy-note" role="status">
                      {t("automations.runPaused")}
                    </p>
                  </div>
                  <Show when={canManagePolicy()}>
                    <Button
                      class="automations-page__policy-action"
                      variant="quiet"
                      loading={savingPauseAll()}
                      onClick={() => void setSpacePausedAll(false)}
                    >
                      {t("automations.resumeAll")}
                    </Button>
                  </Show>
                </Show>
              </section>
            </Show>
            <Show when={readError()}>
              {(said) => (
                <Banner
                  tone="error"
                  retryLabel={t("automations.retry")}
                  onRetry={() => void load()}
                >
                  {said()}
                </Banner>
              )}
            </Show>
            {/* An action the Space refused is its own message: reading the
                list again cannot retry the change the User asked for. */}
            <Show when={actionError()}>{(said) => <Banner tone="error">{said()}</Banner>}</Show>
            <Show when={!readError() && loading() && !loaded()}>
              <LoadingState class="automations-page__empty" label={t("common.loading")} />
            </Show>
            <Show when={!readError() && loaded() && rows().length === 0}>
              <EmptyState
                class="automations-page__empty"
                align="start"
                title={t("automations.empty")}
                description={t("automations.empty.hint")}
              />
            </Show>
            <Show when={rows().length > 0}>
              <fieldset class="automations-page__filters">
                <legend class="sr-only">{t("automations.filterLabel")}</legend>
                <FilterChip
                  active={activeFilter() === null}
                  count={rows().length}
                  onClick={() => setBotFilter(null)}
                >
                  {t("automations.filterAll")}
                </FilterChip>
                <For each={filterOptions()}>
                  {(option) => (
                    <FilterChip
                      active={activeFilter() === option.id}
                      count={option.count}
                      onClick={() => setBotFilter(option.id)}
                    >
                      {option.name}
                    </FilterChip>
                  )}
                </For>
              </fieldset>
            </Show>
            <For each={filteredGroups()} keyed={(group) => group.id}>
              {(group) => (
                <section class="automations-page__group">
                  <Show when={group().bot}>
                    {(bot) => (
                      <div class="automations-page__bot-row">
                        <h2 class="automations-page__bot">
                          <BotAvatar name={bot().name} picture={bot().picture} size="sm" />
                          <span>{bot().name}</span>
                        </h2>
                        <IconButton
                          icon="plus"
                          variant="quiet"
                          label={t("automations.newFor", { name: bot().name })}
                          title={t("automations.new")}
                          onClick={() => composeCreate(bot())}
                        />
                      </div>
                    )}
                  </Show>
                  <ul class="automations-page__list">
                    <For each={group().works} keyed={(work) => work.work}>
                      {(work) => (
                        <AutomationRow
                          work={work()}
                          bot={group().bot}
                          commands={props.commands}
                          spacePaused={spacePaused()}
                          soloLocal={props.soloLocal === true}
                          busy={busy() !== null}
                          pendingPaused={
                            pendingPause()?.work === work().work
                              ? pendingPause()?.paused
                              : undefined
                          }
                          armedDelete={armedDelete() === work().work}
                          expanded={expanded()[work().work] === true}
                          history={histories()[work().work]}
                          historyError={historyErrors()[work().work] ?? null}
                          webhookEnabled={props.webhookEnabled === true}
                          webhookSetupOpen={expandedWebhook() === work().work}
                          webhookSecretConfigured={webhookSecretConfigured(work())}
                          webhookReachability={props.webhookReachability ?? "local_only"}
                          webhookBaseOrigin={props.webhookBaseOrigin ?? null}
                          canAdjustLimits={canManagePolicy()}
                          onAdjustConcurrency={props.onOpenConcurrencySettings}
                          onPause={(target, paused) => void setPaused(target, paused)}
                          onRun={(target) => void runNow(target)}
                          onOpenBot={props.onOpenBot}
                          onChangeInChat={() => {
                            const bot = group().bot;
                            if (bot) composeEdit(bot, work());
                          }}
                          onToggleHistory={() => toggleHistory(work().work)}
                          onRetryHistory={() => void loadHistory(work().work)}
                          onArmDelete={() => setArmedDelete(work().work)}
                          onCancelDelete={() => setArmedDelete(null)}
                          onDelete={() => remove(work())}
                          onToggleWebhookSetup={() => toggleWebhookSetup(work().work)}
                          onCloseWebhookSetup={closeWebhookSetup}
                          onWebhookSecretConfigured={(mode) =>
                            markWebhookSecretConfigured(work().work, mode)
                          }
                          onWebhookWorkChanged={applyWebhookWork}
                          onOpenRemoteAccess={props.onOpenRemoteAccess}
                        />
                      )}
                    </For>
                  </ul>
                </section>
              )}
            </For>
          </div>
        </div>
      </section>
    </Show>
  );
}
