import { createEffect, createSignal, For, Show } from "solid-js";
import type {
  BotPicture,
  Computer,
  FileSummary,
  PlanState,
  RunActivity,
  ToolAction,
} from "@/shared/api";
import { t } from "@/shared/i18n";
import { hostedWorkerState } from "@/shared/lib/computerState";
import { failureLooksLikeModel } from "@/shared/lib/runFailure";
import { toolDisplayName } from "@/shared/lib/toolNames";
import { hasUsage } from "@/shared/lib/usage";
import BotAvatar from "@/shared/ui/BotAvatar";
import FileCard from "@/shared/ui/FileCard";
import Icon from "@/shared/ui/Icon";
import UsageCounts from "@/shared/ui/UsageCounts";
import { isComputerTool } from "../model/computer";
import { planProgress, runFailure, usedTools } from "../model/runs";
import "./ActivityCard.css";

interface ActivityCardProps {
  activity: RunActivity;
  botName: string;
  botPicture?: BotPicture | null;
  // The Chat's Files, so a produced File can name itself.
  files: Record<string, FileSummary>;
  // The Run failed; the card opens itself, because the reason is why it failed
  // and the User must not have to go looking for it.
  failed: boolean;
  // The acting User stopped the Run. The row says so and takes no answer: a
  // stop is a recorded end, not a silent reset.
  stopped: boolean;
  // A Group holds several Bots' Runs, so each activity row names its own Bot.
  showBot?: boolean;
  onOpenRun?: (run: string, trigger: HTMLElement) => void;
  // A failed Run that looks like a Model or Provider problem offers the
  // Settings → Models shortcut beside its reason.
  onOpenSettingsModels?: () => void;
  // The Computers the Chat knows, so an action on another machine names it.
  // Without one of these sources a row stays as it was: a single-machine Chat
  // adds no noise, and the page that has not wired names shows no wrong one.
  computers?: Computer[];
  computerNames?: Record<string, string>;
  // The Bot's Home Computer id. Acting there is the everyday case and carries
  // no prefix; only an action elsewhere says where it went.
  homeComputer?: string | null;
  // The Bot's Home Computer snapshot, when known (needed for shared Bots whose
  // Home Computer is not in the viewer's own `computers` list).
  homeComputerView?: Computer | null;
}

// The live projection carries the Computer an action ran on, as the record
// spells it. A record written before a Run could reach more than one Computer
// replays it as absent, which reads as Home.
type LocatedAction = ToolAction & { computer?: string | null };

// The name the page knows for a Computer. A full record names it best; a
// caller with only names still labels it; an id the map does not know is shown
// whole, because a time-ordered identifier's leading part is shared by
// Computers paired close together.
function computerNameOf(
  id: string,
  computers: Computer[] | undefined,
  names: Record<string, string> | undefined,
): string | null {
  // A page that has told this component nothing about Computers keeps its old
  // rows: an id alone is not a name a reader can use.
  if (computers === undefined && names === undefined) return null;
  const known = computers?.find((computer) => computer.id === id);
  if (known) return known.name;
  const named = names?.[id];
  if (named !== undefined && named.trim() !== "") return named;
  return id.trim() === "" ? null : id;
}

// How one action ended, in the reader's language.
function statusOf(action: ToolAction): string {
  if (action.status === "running") return t("chat.activity.running");
  if (action.status === "succeeded") return t("chat.activity.succeeded");
  if (action.status === "failed") return t("chat.activity.failed");
  return t("chat.activity.unknown");
}

// How one plan entry stands, in the reader's language.
function planStateOf(state: PlanState): string {
  if (state === "done") return t("chat.activity.plan.done");
  if (state === "doing") return t("chat.activity.plan.doing");
  return t("chat.activity.plan.pending");
}

// What the followed Run is doing: one live row the User can open. It never
// shows a tool's arguments; it names the state, the plan and its progress or
// the step and tools, how each action ended, and the Files the Run produced. It
// starts folded, so the stream stays calm while the Run works, and a failed Run
// opens itself to show its reason.
export default function ActivityCard(props: ActivityCardProps) {
  const [opened, setOpened] = createSignal(false);
  // A failed Run opens itself: its reason is what the User came to read.
  createEffect(
    () => props.failed,
    (failed) => {
      if (failed) setOpened(true);
    },
  );

  const expanded = () => opened();
  // The plan the Run holds now, and how far it has come. Its entries are the
  // whole list, oldest first, so the count and the bar follow the record's
  // newest write; the Computer panel reads the same count.
  const plan = () => props.activity.plan;
  const progress = () => planProgress(plan());
  const done = () => progress().done;
  const total = () => progress().total;
  // The share of the bar to fill. A plan with no entry has nothing to show, so
  // the bar only renders for one with entries.
  const percent = () => (total() === 0 ? 0 : Math.round((done() / total()) * 100));
  // A Run with a plan states its progress instead of its step: the plan is the
  // better answer to how far the work has come.
  const title = () => {
    const label = props.stopped
      ? t("chat.stopped")
      : props.failed
        ? t("chat.failed")
        : t("chat.working");
    if (total() > 0) return label;
    const step = props.activity.step;
    return step > 0 ? `${label} · ${t("chat.activity.step", { count: step })}` : label;
  };
  // Why the Run failed: its own reason, else the last action that failed.
  const reason = () => runFailure(props.activity);
  // Only a failure that names the Model or Provider layer sends the reader to
  // Settings → Models; a failed tool has its own explanation here.
  const needsModelsSettings = () => failureLooksLikeModel(reason());
  const usage = () => (hasUsage(props.activity.usage) ? props.activity.usage : null);

  // The Hosted Computer one running action is waiting to wake, when any.
  const wakingTargetOf = (action: ToolAction): Computer | null => {
    if (props.failed || props.stopped || action.status !== "running") return null;
    const explicit = (action as LocatedAction).computer ?? null;
    const targetId =
      explicit ??
      (isComputerTool(action.tool, action.server)
        ? (props.homeComputer ?? props.homeComputerView?.id ?? null)
        : null);
    if (!targetId) return null;
    const known =
      props.computers?.find((computer) => computer.id === targetId) ??
      (props.homeComputerView?.id === targetId ? props.homeComputerView : null);
    const state = hostedWorkerState(known, false);
    if (state === "starting" || state === "asleep") return known;
    return null;
  };
  const wakingComputer = (): Computer | null => {
    const actions = props.activity.actions;
    for (let index = actions.length - 1; index >= 0; index -= 1) {
      const action = actions[index];
      if (!action) continue;
      const target = wakingTargetOf(action);
      if (target) return target;
    }
    return null;
  };
  const wakingLabel = (): string | null => {
    const computer = wakingComputer();
    if (!computer) return null;
    const name = computer.space ? t("computer.space") : computer.name;
    return t("chat.activity.waking", { computer: name });
  };

  // The machine one action ran on, when it is not Home. A Chat whose page has
  // not said where Home is leaves the row alone: prefixing every Computer
  // action would put a machine name back on the everyday line.
  const actionComputer = (action: ToolAction): string | null => {
    const home = props.homeComputer;
    const target = (action as LocatedAction).computer;
    if (!home || !target || target === home) return null;
    return computerNameOf(target, props.computers, props.computerNames);
  };

  return (
    <article
      class={`activity activity--${props.stopped ? "stopped" : props.failed ? "failed" : "working"}`}
      aria-live="polite"
    >
      <button
        class="activity__head"
        type="button"
        aria-expanded={expanded() ? "true" : "false"}
        onClick={() => setOpened(!opened())}
      >
        {/* The picture is decorative: the row sits inside the Bot's Chat, whose
            header names the Bot, and this button's own name is the Run's
            state. The picture never carries the Bot's identity alone. */}
        <BotAvatar
          name={props.botName}
          picture={props.botPicture}
          state={props.failed ? "blocked" : props.stopped ? "idle" : "working"}
          pose={props.failed || props.stopped ? "still" : "front"}
          showDot={false}
          size="sm"
        />
        <Show when={props.showBot}>
          <span class="activity__bot">{props.botName}</span>
        </Show>
        <Show when={!props.failed && !props.stopped}>
          <span class="work-bars" aria-hidden="true">
            <i />
            <i />
            <i />
          </span>
        </Show>
        <Show when={props.failed}>
          <Icon name="alert" size="sm" />
        </Show>
        <Show when={props.stopped}>
          <Icon name="stop" size="sm" />
        </Show>
        <span class="activity__title">{title()}</span>
        <Show
          when={total() > 0}
          fallback={
            <Show
              when={wakingLabel()}
              fallback={<span class="activity__tools">{usedTools(props.activity.actions)}</span>}
            >
              {(waking) => <span class="activity__waking">{waking()}</span>}
            </Show>
          }
        >
          <span
            class="activity__progress"
            role="progressbar"
            aria-label={t("chat.activity.plan")}
            aria-valuemin={0}
            aria-valuemax={total()}
            aria-valuenow={done()}
            aria-valuetext={t("chat.activity.progress", { done: done(), total: total() })}
          >
            <span class="activity__progress-fill" style={{ width: `${percent()}%` }} />
          </span>
          <span class="activity__count">
            {t("chat.activity.plan.count", { done: done(), total: total() })}
          </span>
        </Show>
        <Icon name="chevron-down" size="sm" class="activity__chev" />
      </button>
      <Show when={total() > 0 && wakingLabel()}>
        {(waking) => <p class="activity__waking-banner">{waking()}</p>}
      </Show>
      <Show when={expanded()}>
        <Show when={total() > 0}>
          <ol class="activity__plan" aria-label={t("chat.activity.plan")}>
            <For each={plan()}>
              {(entry) => (
                <li class={`activity__plan-entry activity__plan-entry--${entry.state}`}>
                  <span class="activity__plan-mark" aria-hidden="true">
                    <Show when={entry.state === "done"} fallback={<i class="activity__plan-dot" />}>
                      <Icon name="check" size="sm" />
                    </Show>
                  </span>
                  <span class="activity__plan-title">{entry.title}</span>
                  <span class="activity__plan-state">{planStateOf(entry.state)}</span>
                </li>
              )}
            </For>
          </ol>
          <Show when={props.activity.actions.length > 0}>
            <p class="activity__label">{t("chat.activity.actions")}</p>
          </Show>
        </Show>
        <ol class="activity__steps">
          <For each={props.activity.actions}>
            {(action) => (
              <li class="activity__step">
                <span
                  class={`activity__mark activity__mark--${action.status}`}
                  aria-hidden="true"
                />
                <span class="activity__step-no">
                  {t("chat.activity.step", { count: action.step })}
                </span>
                <Show when={actionComputer(action)}>
                  {(computer) => (
                    <span class="activity__computer">
                      {t("chatActions.action.computer", { computer: computer() })}
                    </span>
                  )}
                </Show>
                <span class="activity__tool">
                  {toolDisplayName(action.tool, action.server != null)}
                </span>
                <span class="activity__status">
                  {wakingTargetOf(action) ? t("chat.activity.wakingShort") : statusOf(action)}
                </span>
                <Show when={action.image}>
                  {(_image) => (
                    <img
                      class="activity__image"
                      src={`/api/runs/${props.activity.run}/actions/${action.action}/image`}
                      alt={t("chat.activity.screenshot")}
                      loading="lazy"
                      width="48"
                      height="30"
                    />
                  )}
                </Show>
                <Show when={action.status !== "failed" && action.error}>
                  {(note) => <span class="activity__note">{note()}</span>}
                </Show>
              </li>
            )}
          </For>
        </ol>
        <Show when={usage()}>
          {(usage) => (
            <section class="activity__usage" aria-label={t("usage.title")}>
              <p class="activity__label">{t("usage.title")}</p>
              <UsageCounts usage={usage()} />
            </section>
          )}
        </Show>
        <Show when={props.activity.files.length > 0}>
          <div class="activity__files">
            <For each={props.activity.files}>
              {(id) => <FileCard id={id} file={props.files[id] ?? null} />}
            </For>
          </div>
        </Show>
        <Show when={reason()}>
          {(why) => <p class="activity__reason">{t("chat.activity.reason", { reason: why() })}</p>}
        </Show>
        <Show when={props.failed && needsModelsSettings() && props.onOpenSettingsModels}>
          <button
            class="activity__details"
            type="button"
            onClick={() => props.onOpenSettingsModels?.()}
          >
            {t("runDetails.openModels")}
          </button>
        </Show>
        <Show when={props.onOpenRun}>
          <button
            class="activity__details"
            type="button"
            onClick={(event) => props.onOpenRun?.(props.activity.run, event.currentTarget)}
          >
            {t("runDetails.viewDetails")}
          </button>
        </Show>
      </Show>
    </article>
  );
}
