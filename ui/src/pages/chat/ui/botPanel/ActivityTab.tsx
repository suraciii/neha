import {
  type Accessor,
  createEffect,
  createSignal,
  createTrackedEffect,
  createUniqueId,
  For,
  onCleanup,
  Show,
} from "solid-js";
import type {
  Bot,
  ChatStatus,
  Commands,
  Computer,
  PlanEntry,
  RunActivity,
  RunListItem,
  RunListResult,
  WorkPlanSummary,
} from "@/shared/api";
import { type Locale, locale, type MessageKey, t } from "@/shared/i18n";
import { workProgressStateOf } from "@/shared/lib/chat";
import { localizedFailureCopy } from "@/shared/lib/errors";
import { cleanWorkTitle, dateTimeLabel, effectiveTimeZone, timeOfDay } from "@/shared/lib/format";
import { createNowTicker, openShortcutLayer } from "@/shared/lib/interaction";
import { toolDisplayName } from "@/shared/lib/tools";
import Button from "@/shared/ui/Button";
import Row from "@/shared/ui/DetailRow";
import EmptyState from "@/shared/ui/EmptyState";
import Icon, { type IconName } from "@/shared/ui/Icon";
import { WorkProgressList } from "@/shared/ui/WorkProgress";
import {
  type ActiveWorkFocus,
  conversationName,
  countsLabel,
  createActiveWorkController,
  historyDuration,
  historyTimeLabel,
  isAggregateAt,
  resultKindOf,
  resultLabelOf,
} from "../../model/activeWork";
import ActiveCounts from "../active/ActiveCounts";
import ActiveWorkSubpage from "../active/ActiveWorkSubpage";
import BotUsageGroup, { type BotUsageGroupKey, type BotUsageGroupState } from "../BotUsageGroup";
import "./ActivityTab.css";

interface ActivityTabProps {
  commands: Commands;
  // BotPanel.status: what the Bot's Chat is doing now.
  status: Accessor<ChatStatus>;
  // BotPanel.computer: the Computer the Run works on.
  computer: Accessor<Computer | null>;
  // BotPanel.activity: the Run the page follows.
  activity: Accessor<RunActivity | null>;
  // BotPanel's Show callback: bot().usage, the Bot's retained Usage totals.
  usage: Accessor<Bot["usage"]>;
  // Recent runs reads only while this tab is visible.
  active: boolean;
  botId: Accessor<string>;
  groupIds: string[];
  onOpenRun?: (run: string, trigger: HTMLElement) => void;
  runEvents?: Accessor<number>;
  connectionUncertain?: Accessor<boolean>;
  current?: Accessor<ActiveWorkFocus | null>;
  isAdmin?: Accessor<boolean>;
  onOpenActiveRun?: (run: RunListItem) => void;
  onOpenLimit?: () => void;
  onDrillChange?: (drilled: boolean) => void;
  // The Bot's Chat work-progress snapshot, when the store has one.
  workPlan?: Accessor<{ summary: WorkPlanSummary; entries: PlanEntry[] | null } | null>;
  onNeedPlan?: () => Promise<boolean>;
}

// The Bot's Usage groups, in the contract's order. Every group opens to its
// five counters, including a group whose counters are all zero.
const USAGE_GROUPS: {
  key: BotUsageGroupKey;
  costKey: "total_cost_micro_usd" | "last_7_days_cost_micro_usd" | "last_30_days_cost_micro_usd";
  deploymentCostKey:
    | "total_deployment_cost_micro_usd"
    | "last_7_days_deployment_cost_micro_usd"
    | "last_30_days_deployment_cost_micro_usd";
  label: MessageKey;
}[] = [
  {
    key: "total",
    costKey: "total_cost_micro_usd",
    deploymentCostKey: "total_deployment_cost_micro_usd",
    label: "bot.activity.usage.total",
  },
  {
    key: "last_7_days",
    costKey: "last_7_days_cost_micro_usd",
    deploymentCostKey: "last_7_days_deployment_cost_micro_usd",
    label: "bot.activity.usage.last7",
  },
  {
    key: "last_30_days",
    costKey: "last_30_days_cost_micro_usd",
    deploymentCostKey: "last_30_days_deployment_cost_micro_usd",
    label: "bot.activity.usage.last30",
  },
];

const RECENT_PAGE_SIZE = 6;

function emptyUsageState(): Record<BotUsageGroupKey, BotUsageGroupState> {
  return {
    total: { expanded: false, exact: false },
    last_7_days: { expanded: false, exact: false },
    last_30_days: { expanded: false, exact: false },
  };
}

// How one tool action ended, in the reader's language.
function actionStateOf(status: RunActivity["actions"][number]["status"]): string {
  if (status === "running") return t("chat.activity.running");
  if (status === "succeeded") return t("chat.activity.succeeded");
  if (status === "failed") return t("chat.activity.failed");
  return t("chat.activity.unknown");
}

// The Activity history row uses the shared minus/check marks and a plain x for
// a failed Run; the shared resultIconOf keeps its alert mark for other surfaces.
function historyResultIcon(kind: ReturnType<typeof resultKindOf>): IconName {
  if (kind === "failed") return "x";
  return kind === "completed" ? "check" : "minus";
}

function actionIconOf(status: RunActivity["actions"][number]["status"]): IconName {
  if (status === "succeeded") return "check";
  if (status === "failed") return "x";
  return "dot";
}

function ActionStatusMark(props: { action: RunActivity["actions"][number]; pulse: boolean }) {
  return (
    <span
      class={`bot-activity__mark bot-activity__mark--${props.action.status}`}
      role="img"
      aria-label={actionStateOf(props.action.status)}
    >
      <Show
        when={props.action.status === "running"}
        fallback={<Icon name={actionIconOf(props.action.status)} size="sm" />}
      >
        <span
          class={`bot-activity__dot${props.pulse ? " bot-activity__dot--pulse" : ""}`}
          aria-hidden="true"
        />
      </Show>
    </span>
  );
}

const usageDateFormatters = new Map<string, Intl.DateTimeFormat>();

function usageDateFormatter(
  key: string,
  tz: string,
  options: Intl.DateTimeFormatOptions,
): Intl.DateTimeFormat {
  let formatter = usageDateFormatters.get(key);
  if (formatter === undefined) {
    try {
      formatter = new Intl.DateTimeFormat("en-US", { ...options, timeZone: tz });
    } catch {
      formatter = new Intl.DateTimeFormat("en-US", options);
    }
    usageDateFormatters.set(key, formatter);
  }
  return formatter;
}

function usageDateLabel(value: string, language: Locale, tz: string): string {
  const date = new Date(value);
  if (Number.isNaN(date.getTime())) return "";
  if (language === "zh-CN") {
    const parts = usageDateFormatter(`${tz}|numeric`, tz, {
      year: "numeric",
      month: "2-digit",
      day: "2-digit",
    }).formatToParts(date);
    const field = (type: string): string => parts.find((part) => part.type === type)?.value ?? "";
    return `${field("year")}-${field("month")}-${field("day")}`;
  }
  return usageDateFormatter(`${tz}|short`, tz, {
    year: "numeric",
    month: "short",
    day: "numeric",
  }).format(date);
}

export default function ActivityTab(props: ActivityTabProps) {
  const [recentState, setRecentState] = createSignal<"idle" | "loading" | "ready" | "failed">(
    "idle",
  );
  const [recentRuns, setRecentRuns] = createSignal<RunListItem[]>([]);
  const [recentCursor, setRecentCursor] = createSignal<string | null>(null);
  const [visibleCount, setVisibleCount] = createSignal(RECENT_PAGE_SIZE);
  const [concurrency, setConcurrency] = createSignal<RunListResult["concurrency"] | null>(null);
  const [usageState, setUsageState] = createSignal<Record<BotUsageGroupKey, BotUsageGroupState>>(
    emptyUsageState(),
  );
  const [toolsOpen, setToolsOpen] = createSignal(false);
  const toolsId = `bot-activity-tools-${createUniqueId()}`;
  const now = createNowTicker();
  const rowRefs = new Map<string, HTMLButtonElement>();
  let recentGeneration = 0;
  const activeWork = createActiveWorkController({
    commands: props.commands,
    botId: () => props.botId(),
    tick: props.runEvents,
    uncertain: props.connectionUncertain,
  });
  const offline = () => props.connectionUncertain?.() ?? false;
  const isAdmin = () => props.isAdmin?.() ?? false;
  const currentFocus = () => props.current?.() ?? null;
  const showEntry = () => {
    const data = activeWork.data();
    return data !== null && isAggregateAt(data, currentFocus());
  };
  const [drill, setDrill] = createSignal(false);
  let entryTrigger: HTMLButtonElement | undefined;
  let backButton: HTMLButtonElement | undefined;
  let savedScroll = 0;
  function focusAfterRender(target: () => HTMLElement | undefined) {
    const focus = () => target()?.focus();
    if (typeof requestAnimationFrame === "function") requestAnimationFrame(focus);
    else setTimeout(focus, 0);
  }
  function drillDown() {
    if (!showEntry()) return;
    savedScroll = entryTrigger?.closest<HTMLElement>(".page__body")?.scrollTop ?? 0;
    setDrill(true);
    props.onDrillChange?.(true);
    focusAfterRender(() => backButton);
  }
  function drillBack() {
    if (!drill()) return;
    setDrill(false);
    props.onDrillChange?.(false);
    focusAfterRender(() => {
      const body = entryTrigger?.closest<HTMLElement>(".page__body");
      if (body) body.scrollTop = savedScroll;
      return entryTrigger;
    });
  }
  createTrackedEffect(() => {
    if (!drill()) return;
    return openShortcutLayer({ id: "active-work-subpage", close: drillBack });
  });

  async function readRecentRuns(bot: string, before: string | null): Promise<RunListItem[] | null> {
    const generation = ++recentGeneration;
    setRecentState("loading");
    try {
      const answer = await props.commands.command("run_list", {
        bot,
        limit: 20,
        ...(before === null ? {} : { before_seq: before }),
      });
      if (generation !== recentGeneration) return null;
      let added: RunListItem[] = [];
      let total = 0;
      setRecentRuns((previous) => {
        const kept = before === null ? [] : previous;
        const seen = new Set(kept.map((entry) => entry.run));
        added = answer.runs.filter((entry) => !seen.has(entry.run));
        total = kept.length + added.length;
        return [...kept, ...added];
      });
      if (before === null) {
        setVisibleCount(RECENT_PAGE_SIZE);
      } else if (added.length > 0) {
        setVisibleCount(total);
        const firstNew = added[0];
        if (firstNew) focusAfterRender(() => rowRefs.get(firstNew.run));
      }
      setRecentCursor(answer.next_cursor ?? null);
      setConcurrency(answer.concurrency ?? null);
      setRecentState("ready");
      return added;
    } catch {
      if (generation === recentGeneration) {
        if (before === null) setConcurrency(null);
        setRecentState("failed");
      }
      return null;
    }
  }

  createEffect(
    () => [props.active, props.botId()] as const,
    ([active, bot]) => {
      recentGeneration += 1;
      setRecentRuns([]);
      setRecentCursor(null);
      setConcurrency(null);
      setRecentState("idle");
      setVisibleCount(RECENT_PAGE_SIZE);
      setUsageState(emptyUsageState());
      rowRefs.clear();
      if (active && bot !== "") void readRecentRuns(bot, null);
    },
  );
  onCleanup(() => {
    recentGeneration += 1;
  });

  // A different Run in the followed Chat starts with both folds closed.
  createEffect(
    () => props.activity()?.run,
    () => {
      setToolsOpen(false);
    },
  );

  const visibleRuns = () => recentRuns().slice(0, visibleCount());
  const showMore = () =>
    recentState() === "ready" && (visibleCount() < recentRuns().length || recentCursor() !== null);

  function recentOrigin(run: RunListItem): string {
    if (run.origin === "automation" || run.origin === "board_task") {
      return t("runDetails.origin.automatic");
    }
    if (run.origin === "user" && props.groupIds.includes(run.chat)) {
      return t("runDetails.origin.group");
    }
    return t("runDetails.origin.chat");
  }
  function recentTitle(entry: RunListItem): string {
    return cleanWorkTitle(entry.title) || recentOrigin(entry);
  }
  function isPlainChat(entry: RunListItem): boolean {
    return (
      entry.origin === "user" &&
      !props.groupIds.includes(entry.chat) &&
      !(entry.conversation_name?.trim() ?? "")
    );
  }
  // Hide the repeated "Chat" place when every visible row is an ordinary 1:1
  // Chat; any Group, Board, or Automation row keeps the place on every row.
  const showPlace = () => visibleRuns().some((entry) => !isPlainChat(entry));

  function recentRecordLabel(entry: RunListItem, kind: ReturnType<typeof resultKindOf>): string {
    const title = recentTitle(entry);
    const status = resultLabelOf(kind);
    const source = entry.conversation_name?.trim() || recentOrigin(entry);
    const time = entry.started_at ? dateTimeLabel(entry.started_at) : "";
    const duration = historyDuration(entry.duration_ms);
    if (time !== "" && duration !== "") {
      return t("bot.activity.openRecord", { title, status, source, time, duration });
    }
    return [title, status, source, time, duration].filter((part) => part !== "").join(" · ");
  }

  async function loadMoreRuns(): Promise<void> {
    if (recentState() !== "ready") return;
    const runs = recentRuns();
    const shown = visibleCount();
    if (shown < runs.length) {
      const firstNew = runs[shown];
      setVisibleCount(runs.length);
      if (firstNew) focusAfterRender(() => rowRefs.get(firstNew.run));
      return;
    }
    const cursor = recentCursor();
    const bot = props.botId();
    if (cursor === null || bot === "") return;
    await readRecentRuns(bot, cursor);
  }

  function retryRecentRuns() {
    const bot = props.botId();
    if (bot !== "") void readRecentRuns(bot, recentCursor());
  }

  // What the Chat shows the Bot doing: the Run's own word, and why it failed.
  const runStatus = (): string => {
    if (props.status() === "working") return t("chat.working");
    if (props.status() === "waiting") return t("roster.waiting");
    if (props.status() === "failed") return t("chat.failed");
    return t("bot.activity.status.idle");
  };
  const workPlan = () => props.workPlan?.() ?? null;
  const [planFailed, setPlanFailed] = createSignal(false);
  let planRequestKey: string | null = null;
  let planGeneration = 0;
  function requestWorkPlan() {
    const current = workPlan();
    if (!props.active || current === null || current.entries !== null) return;
    if (props.onNeedPlan === undefined) return;
    const key = `${props.botId()}\u0000${current.summary.updated_at}`;
    if (planRequestKey === key) return;
    planRequestKey = key;
    const generation = ++planGeneration;
    setPlanFailed(false);
    void props.onNeedPlan().then(
      (ok) => {
        if (generation === planGeneration && !ok) setPlanFailed(true);
      },
      () => {
        if (generation === planGeneration) setPlanFailed(true);
      },
    );
  }
  function retryWorkPlan() {
    planRequestKey = null;
    planGeneration += 1;
    requestWorkPlan();
  }
  createTrackedEffect(() => {
    const active = props.active;
    const bot = props.botId();
    const current = workPlan();
    const entries = current?.entries ?? null;
    const updatedAt = current?.summary.updated_at ?? null;
    if (!active || bot === "" || current === null || entries !== null) {
      planGeneration += 1;
      planRequestKey = null;
      setPlanFailed(false);
      return;
    }
    void updatedAt;
    requestWorkPlan();
  });
  const workState = () =>
    workProgressStateOf({
      surface: "chat",
      chatStatus: props.status(),
    });
  const actions = () => props.activity()?.actions ?? [];
  const lastAction = () => {
    const list = actions();
    return list.length > 0 ? (list[list.length - 1] ?? null) : null;
  };
  const lastToolName = () => {
    const last = lastAction();
    return last ? toolDisplayName(last.tool, last.server != null) : "";
  };
  const callsText = () => {
    const count = actions().length;
    return t(count === 1 ? "runDetails.calls.one" : "runDetails.calls", { count });
  };
  const toolsLabel = () => {
    const last = lastAction();
    return t("bot.activity.toolsLabel", {
      calls: callsText(),
      tool: lastToolName(),
      status: last ? actionStateOf(last.status) : "",
    });
  };
  // Why the Run failed: its own reason, else the last action that failed.
  const failure = () => {
    const activity = props.activity();
    if (activity?.error) return activity.error;
    const failed = (activity?.actions ?? []).filter((action) => action.status === "failed");
    return failed.length > 0 ? (failed[failed.length - 1]?.error ?? null) : null;
  };
  const failureText = () => {
    const why = failure();
    if (!why) return null;
    const copy = localizedFailureCopy(why, props.activity()?.errorCode, locale(), isAdmin());
    return copy === null ? why : t(copy.key, copy.params);
  };
  const allEmpty = () =>
    props.status() === "idle" &&
    workPlan() === null &&
    actions().length === 0 &&
    failure() === null &&
    !showEntry() &&
    (concurrency()?.active_main ?? 0) === 0 &&
    (concurrency()?.queued_main ?? 0) === 0 &&
    recentState() === "ready" &&
    recentRuns().length === 0 &&
    !props.usage().since;

  const anyUsageExpanded = () => Object.values(usageState()).some((entry) => entry.expanded);
  function usageSinceText(since: string): string {
    const dateText = usageDateLabel(since, locale(), effectiveTimeZone());
    const base = t("bot.activity.usage.since", { time: dateText });
    if (!anyUsageExpanded()) return base;
    const time = timeOfDay(since);
    return locale() === "zh-CN" ? `${base} ${time}` : `${base}, ${time}`;
  }

  return (
    <>
      <div class="bot-activity" hidden={drill()}>
        <section class="bot-section" aria-label={t("bot.activity.section.run")}>
          <h2 class="bot-section__title">{t("bot.activity.section.run")}</h2>
          <div class="detail-list bot-activity__current">
            <Row class="bot-activity__fact" label={t("bot.activity.status")}>
              <span class={`bot-status bot-status--${props.status()}`}>{runStatus()}</span>
            </Row>
            <Show when={showEntry()}>
              <button
                ref={(element) => {
                  entryTrigger = element;
                }}
                type="button"
                class="bot-activity__active-row"
                aria-label={`${t("active.title")} · ${countsLabel(activeWork.data(), offline())}`}
                onClick={drillDown}
              >
                <span class="bot-activity__active-label">{t("active.title")}</span>
                <span class="bot-activity__active-value">
                  <ActiveCounts data={activeWork.data()} offline={offline()} />
                  <Icon name="chevron-right" size="sm" />
                </span>
              </button>
            </Show>
            <Show when={!showEntry() && concurrency()}>
              {(current) => (
                <Show when={current().active_main > 0 || current().queued_main > 0}>
                  <Row class="bot-activity__fact" label={t("bot.activity.concurrency")}>
                    <span class="bot-activity__concurrency">
                      {current().queued_main > 0
                        ? t("bot.activity.concurrency.queued", {
                            active: current().active_main,
                            limit: current().effective_limit,
                            count: current().queued_main,
                          })
                        : t("bot.activity.concurrency.value", {
                            active: current().active_main,
                            limit: current().effective_limit,
                          })}
                    </span>
                  </Row>
                </Show>
              )}
            </Show>
            <Row class="bot-activity__fact" label={t("bot.activity.computer")}>
              <span>
                {props.computer()?.space
                  ? t("computer.space")
                  : (props.computer()?.name ?? t("common.loading"))}
              </span>
            </Row>
            <Show when={workPlan()}>
              {(current) => (
                <div class="bot-activity__work" data-bot-activity-work="true">
                  <WorkProgressList
                    summary={current().summary}
                    entries={current().entries}
                    state={workState()}
                    embedded
                    showHeading
                    now={now()}
                    entriesFailed={planFailed()}
                    onRetryEntries={retryWorkPlan}
                  />
                </div>
              )}
            </Show>
            <Show when={failureText()}>
              {(reason) => (
                <Row class="bot-activity__fact" label={t("bot.activity.failure")}>
                  <span class="bot-status bot-status--failed">{reason()}</span>
                </Row>
              )}
            </Show>
            <Show when={actions().length > 0}>
              <button
                type="button"
                class="bot-activity__tools"
                aria-expanded={toolsOpen() ? "true" : "false"}
                aria-controls={toolsOpen() ? toolsId : undefined}
                aria-label={toolsLabel()}
                onClick={() => setToolsOpen(!toolsOpen())}
              >
                <span class="bot-activity__row-label">{t("bot.activity.tools")}</span>
                <span class="bot-activity__row-value">
                  <Show
                    when={toolsOpen()}
                    fallback={
                      <>
                        <Show when={lastAction()}>
                          {(action) => <ActionStatusMark action={action()} pulse={!showEntry()} />}
                        </Show>
                        <span class="bot-activity__tool-name">{lastToolName()}</span>
                      </>
                    }
                  >
                    <span>{callsText()}</span>
                  </Show>
                  <Icon
                    name={toolsOpen() ? "chevron-up" : "chevron-down"}
                    size="sm"
                    class="bot-activity__chev"
                  />
                </span>
              </button>
              <Show when={toolsOpen()}>
                <div class="bot-activity__steps" id={toolsId}>
                  <For each={actions()}>
                    {(action) => (
                      <div class="bot-activity__step">
                        <ActionStatusMark action={action} pulse={!showEntry()} />
                        <span class="bot-activity__step-name">
                          {toolDisplayName(action.tool, action.server != null)}
                        </span>
                        <span class="bot-activity__step-index">
                          {t("chat.activity.step", { count: action.step })}
                        </span>
                      </div>
                    )}
                  </For>
                </div>
              </Show>
            </Show>
          </div>
        </section>

        <Show when={props.active}>
          <section class="bot-section bot-recent-runs" aria-labelledby="bot-recent-runs-title">
            <h2 class="bot-section__title" id="bot-recent-runs-title">
              {t("bot.activity.section.recent")}
            </h2>
            <Show when={recentState() === "loading"}>
              <p class="rows__empty" role="status">
                {t("common.loading")}
              </p>
            </Show>
            <Show when={recentState() === "failed"}>
              <div class="bot-recent-runs__error" role="alert">
                <span>{t("runDetails.recentRunsFailed")}</span>
                <Button variant="ghost" class="bot-recent-runs__retry" onClick={retryRecentRuns}>
                  {t("runDetails.retry")}
                </Button>
              </div>
            </Show>
            <Show when={recentState() === "ready" && recentRuns().length === 0}>
              <EmptyState
                size="sm"
                align="start"
                class="bot-panel__empty"
                title={t("runDetails.recentRunsEmpty")}
                description={allEmpty() ? t("bot.activity.empty.text") : undefined}
              />
            </Show>
            <Show when={recentRuns().length > 0}>
              <div class="rows">
                <For each={visibleRuns()}>
                  {(entry) => {
                    const kind = () => resultKindOf(entry);
                    const duration = () => historyDuration(entry.duration_ms);
                    const when = () => historyTimeLabel(entry.started_at);
                    return (
                      <button
                        ref={(element) => {
                          rowRefs.set(entry.run, element);
                        }}
                        class={`bot-recent-runs__row bot-recent-runs__row--${kind()}`}
                        type="button"
                        aria-label={recentRecordLabel(entry, kind())}
                        onClick={(event) => props.onOpenRun?.(entry.run, event.currentTarget)}
                      >
                        <span
                          class={`bot-recent-runs__result bot-recent-runs__result--${kind()}`}
                          role="img"
                          aria-label={resultLabelOf(kind())}
                        >
                          <Icon name={historyResultIcon(kind())} size="sm" />
                        </span>
                        <span class="bot-recent-runs__text">
                          <span class="bot-recent-runs__title">{recentTitle(entry)}</span>
                          <span class="bot-recent-runs__meta">
                            <Show when={showPlace()}>
                              <span class="bot-recent-runs__place">{conversationName(entry)}</span>
                            </Show>
                            <Show when={when() !== ""}>
                              <Show when={showPlace()}>
                                <span aria-hidden="true">·</span>
                              </Show>
                              <time datetime={entry.started_at}>{when()}</time>
                            </Show>
                            <Show when={duration() !== ""}>
                              <Show when={showPlace() || when() !== ""}>
                                <span aria-hidden="true">·</span>
                              </Show>
                              <span class="bot-recent-runs__duration">{duration()}</span>
                            </Show>
                          </span>
                        </span>
                        <span class="bot-recent-runs__chev" aria-hidden="true">
                          <Icon name="chevron-right" size="sm" />
                        </span>
                      </button>
                    );
                  }}
                </For>
              </div>
            </Show>
            <Show when={showMore()}>
              <Button
                variant="ghost"
                iconEnd="chevron-down"
                class="bot-recent-runs__more"
                onClick={() => void loadMoreRuns()}
              >
                {t("runDetails.loadMore")}
              </Button>
            </Show>
          </section>
        </Show>

        <section class="bot-section bot-usage" aria-label={t("usage.title")}>
          <Show
            when={props.usage().since}
            fallback={
              <>
                <h2 class="bot-section__title">{t("usage.title")}</h2>
                <p class="rows__empty">{t("bot.activity.usage.empty")}</p>
              </>
            }
          >
            {(since) => (
              <>
                <h2 class="bot-section__title bot-usage__title">
                  <span class="bot-usage__caption">
                    <span>{t("usage.title")}</span>
                    <span class="bot-usage__unit">· {t("runDetails.glanceTokens")}</span>
                  </span>
                  {/* biome-ignore lint/a11y/useAriaPropsSupportedByRole: the time element names its full coverage range for assistive technology. */}
                  <time
                    class="bot-usage__coverage"
                    datetime={since()}
                    aria-label={t("bot.activity.usage.coverage", {
                      time: dateTimeLabel(since()),
                    })}
                  >
                    {usageSinceText(since())}
                  </time>
                </h2>
                <div class="bot-usage__groups">
                  <For each={USAGE_GROUPS}>
                    {(group) => (
                      <BotUsageGroup
                        group={group}
                        usage={props.usage()[group.key]}
                        costMicroUsd={props.usage()[group.costKey]}
                        deploymentCostMicroUsd={props.usage()[group.deploymentCostKey]}
                        state={usageState()[group.key]}
                        onChange={(next) =>
                          setUsageState((previous) => ({ ...previous, [group.key]: next }))
                        }
                      />
                    )}
                  </For>
                </div>
              </>
            )}
          </Show>
        </section>
      </div>
      <Show when={drill()}>
        <ActiveWorkSubpage
          data={activeWork.data()}
          loading={activeWork.loading()}
          offline={offline()}
          current={currentFocus()}
          isAdmin={isAdmin()}
          commands={props.commands}
          activeWork={activeWork}
          onBack={drillBack}
          backRef={(element) => {
            backButton = element;
          }}
          onOpenConversation={(run) => props.onOpenActiveRun?.(run)}
          onOpenTrace={(run, trigger) => props.onOpenRun?.(run.run, trigger)}
          onOpenLimit={props.onOpenLimit}
        />
      </Show>
    </>
  );
}
