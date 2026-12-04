import { type Accessor, For, Show } from "solid-js";
import type { Bot, ChatStatus, Computer, RunActivity } from "@/shared/api";
import { type MessageKey, t } from "@/shared/i18n";
import { dateTimeLabel } from "@/shared/lib/format";
import Icon from "@/shared/ui/Icon";
import BotUsageGroup from "../BotUsageGroup";
import Row from "./Row";

interface ActivityTabProps {
  // BotPanel.status: what the Bot's Chat is doing now.
  status: Accessor<ChatStatus>;
  // BotPanel.computer: the Computer the Run works on.
  computer: Accessor<Computer | null>;
  // BotPanel.activity: the Run the page follows.
  activity: Accessor<RunActivity | null>;
  // BotPanel's Show callback: bot().usage, the Bot's retained Usage totals.
  usage: Accessor<Bot["usage"]>;
}

// The Bot's Usage groups, in the contract's order. A group with no tokens keeps
// its five counters behind one quiet summary rather than five empty rows.
const USAGE_GROUPS: { key: "total" | "last_7_days" | "last_30_days"; label: MessageKey }[] = [
  { key: "total", label: "bot.activity.usage.total" },
  { key: "last_7_days", label: "bot.activity.usage.last7" },
  { key: "last_30_days", label: "bot.activity.usage.last30" },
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
      <section class="bot-section" aria-label={t("bot.activity.section.run")}>
        <h2 class="bot-section__title">{t("bot.activity.section.run")}</h2>
        <div class="detail-list">
          <Row label={t("bot.activity.status")}>
            <span class={`bot-status bot-status--${props.status()}`}>{runStatus()}</span>
          </Row>
          <Row label={t("bot.activity.computer")}>
            <span>{props.computer()?.name ?? t("common.loading")}</span>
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
                <Row label={action.tool} note={t("chat.activity.step", { count: action.step })}>
                  <span>{actionStateOf(action.status)}</span>
                </Row>
              )}
            </For>
          </div>
        </section>
      </Show>

      <Show when={props.status() === "idle" && plan().length === 0}>
        <div class="side-empty bot-panel__empty">
          <p class="side-empty__title">{t("bot.activity.empty.title")}</p>
          <p class="side-empty__text">{t("bot.activity.empty.text")}</p>
        </div>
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
              {(group) => <BotUsageGroup group={group} usage={props.usage()[group.key]} />}
            </For>
          </div>
        </Show>
      </section>
    </>
  );
}
