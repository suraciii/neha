import {
  type Accessor,
  createEffect,
  createSignal,
  createTrackedEffect,
  For,
  onCleanup,
  Show,
} from "solid-js";
import type {
  Bot,
  ChatStatus,
  Commands,
  Computer,
  RunActivity,
  RunListItem,
  RunListResult,
} from "@/shared/api";
import { type MessageKey, t } from "@/shared/i18n";
import { cleanWorkTitle, dateTimeLabel, timeOfDay } from "@/shared/lib/format";
import { openShortcutLayer } from "@/shared/lib/interaction";
import { toolDisplayName } from "@/shared/lib/tools";
import Button from "@/shared/ui/Button";
import Row from "@/shared/ui/DetailRow";
import EmptyState from "@/shared/ui/EmptyState";
import Icon from "@/shared/ui/Icon";
import {
  type ActiveWorkFocus,
  conversationName,
  countsLabel,
  createActiveWorkController,
  isAggregateAt,
  resultIconOf,
  resultKindOf,
  resultLabelOf,
  shortDuration,
} from "../../model/activeWork";
import ActiveCounts from "../active/ActiveCounts";
import ActiveWorkSubpage from "../active/ActiveWorkSubpage";
import BotUsageGroup from "../BotUsageGroup";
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
}

// The Bot's Usage groups, in the contract's order. A group with no tokens keeps
// its five counters behind one quiet summary rather than five empty rows.
const USAGE_GROUPS: {
  key: "total" | "last_7_days" | "last_30_days";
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

// How one plan entry stands, in the reader's language.
function planStateOf(state: RunActivity["plan"][number]["state"]): string {
  if (state === "done") return t("chat.activity.plan.done");
  if (state === "doing") return t("chat.activity.plan.doing");
  return t("chat.activity.plan.pending");
}

// How one tool action ended, in the reader's language.
function actionStateOf(status: RunActivity["actions"][number]["status"]): string {
  if (status === "running") return t("chat.activity.running");
  if (status === "succeeded") return t("chat.activity.succeeded");
  if (status === "failed") return t("chat.activity.failed");
  return t("chat.activity.unknown");
}

export default function ActivityTab(props: ActivityTabProps) {
  const [recentState, setRecentState] = createSignal<"idle" | "loading" | "ready" | "failed">(
    "idle",
  );
  const [recentRuns, setRecentRuns] = createSignal<RunListItem[]>([]);
  const [recentCursor, setRecentCursor] = createSignal<string | null>(null);
  const [concurrency, setConcurrency] = createSignal<RunListResult["concurrency"] | null>(null);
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

  async function readRecentRuns(bot: string, before: string | null) {
    const generation = ++recentGeneration;
    setRecentState("loading");
    try {
      const answer = await props.commands.command("run_list", {
        bot,
        limit: 20,
        ...(before === null ? {} : { before_seq: before }),
      });
      if (generation !== recentGeneration) return;
      setRecentRuns((previous) => {
        const kept = before === null ? [] : previous;
        const seen = new Set(kept.map((entry) => entry.run));
        return [...kept, ...answer.runs.filter((entry) => !seen.has(entry.run))];
      });
      setRecentCursor(answer.next_cursor ?? null);
      setConcurrency(answer.concurrency ?? null);
      setRecentState("ready");
    } catch {
      if (generation === recentGeneration) {
        if (before === null) setConcurrency(null);
        setRecentState("failed");
      }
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
      if (active && bot !== "") void readRecentRuns(bot, null);
    },
  );
  onCleanup(() => {
    recentGeneration += 1;
  });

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
  function recentMeta(entry: RunListItem): string {
    return [
      conversationName(entry),
      entry.started_at ? timeOfDay(entry.started_at) : "",
      shortDuration(entry.duration_ms),
    ]
      .filter((part) => part !== "")
      .join(" · ");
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
  // The plan the Run holds, and how far it has come.
  const plan = () => props.activity()?.plan ?? [];
  const done = () => plan().filter((entry) => entry.state === "done").length;
  // The tools the Run used, each named once, in the order it used them.
  const tools = () => {
    const names: string[] = [];
    for (const action of props.activity()?.actions ?? []) {
      if (!names.includes(action.tool)) names.push(action.tool);
    }
    return names;
  };
  // Why the Run failed: its own reason, else the last action that failed.
  const failure = () => {
    const activity = props.activity();
    if (activity?.error) return activity.error;
    const failed = (activity?.actions ?? []).filter((action) => action.status === "failed");
    return failed.length > 0 ? (failed[failed.length - 1]?.error ?? null) : null;
  };

  return (
    <>
      <div class="bot-activity" hidden={drill()}>
        <section class="bot-section" aria-label={t("bot.activity.section.run")}>
          <h2 class="bot-section__title">{t("bot.activity.section.run")}</h2>
          <div class="detail-list">
            <Row label={t("bot.activity.status")}>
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
                  <Row label={t("bot.activity.concurrency")}>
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
            <Row label={t("bot.activity.computer")}>
              <span>
                {props.computer()?.space
                  ? t("computer.space")
                  : (props.computer()?.name ?? t("common.loading"))}
              </span>
            </Row>
            <Show when={plan().length > 0}>
              <Row label={t("bot.activity.plan")}>
                <span>{t("chat.activity.progress", { done: done(), total: plan().length })}</span>
              </Row>
            </Show>
            <Show when={failure()}>
              {(reason) => (
                <Row label={t("bot.activity.failure")}>
                  <span class="bot-status bot-status--failed">{reason()}</span>
                </Row>
              )}
            </Show>
          </div>
        </section>

        <Show when={plan().length > 0}>
          <section class="bot-section" aria-label={t("bot.activity.plan")}>
            <h2 class="bot-section__title">{t("bot.activity.plan")}</h2>
            <ol class="bot-plan">
              <For each={plan()}>
                {(entry) => (
                  <li class={`bot-plan__entry bot-plan__entry--${entry.state}`}>
                    <span class="bot-plan__mark" aria-hidden="true">
                      <Show when={entry.state === "done"}>
                        <Icon name="check" size="sm" />
                      </Show>
                    </span>
                    <span class="bot-plan__title">{entry.title}</span>
                    <span class="bot-plan__state">{planStateOf(entry.state)}</span>
                  </li>
                )}
              </For>
            </ol>
          </section>
        </Show>

        <Show when={tools().length > 0}>
          <section class="bot-section" aria-label={t("bot.activity.tools")}>
            <h2 class="bot-section__title">{t("bot.activity.tools")}</h2>
            <div class="detail-list">
              <For each={props.activity()?.actions ?? []}>
                {(action) => (
                  <Row
                    label={toolDisplayName(action.tool, action.server != null)}
                    note={t("chat.activity.step", { count: action.step })}
                  >
                    <span>{actionStateOf(action.status)}</span>
                  </Row>
                )}
              </For>
            </div>
          </section>
        </Show>

        <Show when={props.status() === "idle" && plan().length === 0}>
          <EmptyState
            size="sm"
            align="start"
            class="bot-panel__empty"
            title={t("bot.activity.empty.text")}
          />
        </Show>

        <Show when={props.active}>
          <section class="bot-section bot-recent-runs" aria-labelledby="bot-recent-runs-title">
            <h2 class="bot-section__title" id="bot-recent-runs-title">
              {t("runDetails.recentRuns")}
            </h2>
            <Show when={recentState() === "loading"}>
              <p class="rows__empty" role="status">
                {t("common.loading")}
              </p>
            </Show>
            <Show when={recentState() === "failed"}>
              <div class="bot-recent-runs__error" role="alert">
                <span>{t("runDetails.recentRunsFailed")}</span>
                <Button class="bot-recent-runs__retry" onClick={retryRecentRuns}>
                  {t("runDetails.retry")}
                </Button>
              </div>
            </Show>
            <Show when={recentState() === "ready" && recentRuns().length === 0}>
              <p class="rows__empty">{t("runDetails.recentRunsEmpty")}</p>
            </Show>
            <Show when={recentRuns().length > 0}>
              <div class="rows">
                <For each={recentRuns()}>
                  {(entry) => {
                    const kind = () => resultKindOf(entry);
                    const duration = () => shortDuration(entry.duration_ms);
                    return (
                      <button
                        class={`bot-recent-runs__row bot-recent-runs__row--${kind()}`}
                        type="button"
                        aria-label={`${recentTitle(entry)} · ${recentMeta(entry)} · ${resultLabelOf(kind())}`}
                        onClick={(event) => props.onOpenRun?.(entry.run, event.currentTarget)}
                      >
                        <span
                          class={`bot-recent-runs__result bot-recent-runs__result--${kind()}`}
                          role="img"
                          aria-label={resultLabelOf(kind())}
                        >
                          <Icon name={resultIconOf(kind())} size="sm" />
                        </span>
                        <span class="bot-recent-runs__text">
                          <span class="bot-recent-runs__title">{recentTitle(entry)}</span>
                          <span class="bot-recent-runs__meta">
                            <span>{conversationName(entry)}</span>
                            <Show when={entry.started_at}>
                              {(started) => (
                                <>
                                  <span aria-hidden="true">·</span>
                                  <span>{timeOfDay(started())}</span>
                                </>
                              )}
                            </Show>
                            <Show when={duration() !== ""}>
                              <span aria-hidden="true">·</span>
                              <time>{duration()}</time>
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
            <Show when={recentState() === "ready" && recentCursor() !== null}>
              <Button
                class="bot-recent-runs__more"
                onClick={() => {
                  const cursor = recentCursor();
                  const bot = props.botId();
                  if (cursor !== null && bot !== "") void readRecentRuns(bot, cursor);
                }}
              >
                {t("runDetails.loadMore")}
              </Button>
            </Show>
          </section>
        </Show>

        <section class="bot-section bot-usage" aria-label={t("usage.title")}>
          <h2 class="bot-section__title">{t("usage.title")}</h2>
          <Show when={props.usage().since}>
            {(since) => (
              <p class="bot-section__note">
                {t("bot.activity.usage.coverage", { time: dateTimeLabel(since()) })}
              </p>
            )}
          </Show>
          <Show
            when={props.usage().since}
            fallback={<p class="rows__empty">{t("bot.activity.usage.empty")}</p>}
          >
            <div class="bot-usage__groups">
              <For each={USAGE_GROUPS}>
                {(group) => (
                  <BotUsageGroup
                    group={group}
                    usage={props.usage()[group.key]}
                    costMicroUsd={props.usage()[group.costKey]}
                    deploymentCostMicroUsd={props.usage()[group.deploymentCostKey]}
                  />
                )}
              </For>
            </div>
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
