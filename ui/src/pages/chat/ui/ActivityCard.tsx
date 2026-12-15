import type { JSX } from "@solidjs/web";
import {
  createEffect,
  createMemo,
  createSignal,
  createUniqueId,
  For,
  onSettled,
  Show,
} from "solid-js";
import type {
  BotPicture,
  Computer,
  FileSummary,
  PlanState,
  RunActivity,
  ToolAction,
} from "@/shared/api";
import { t } from "@/shared/i18n";
import { computerNameOf } from "@/shared/lib/computerIdentity";
import { hostedWorkerState } from "@/shared/lib/computerState";
import { holdFocusIn } from "@/shared/lib/focusTrap";
import {
  failureLooksLikeModel,
  failureLooksLikeOfflineComputer,
  offlineFailureBelongsToComputer,
} from "@/shared/lib/runFailure";
import { openCoveredLayer } from "@/shared/lib/shortcuts";
import { toolDisplayName } from "@/shared/lib/toolNames";
import { hasUsage } from "@/shared/lib/usage";
import { createNarrowViewport } from "@/shared/lib/viewport";
import BotAvatar from "@/shared/ui/BotAvatar";
import FileCard from "@/shared/ui/FileCard";
import Icon from "@/shared/ui/Icon";
import PageHeader from "@/shared/ui/PageHeader";
import UsageCounts from "@/shared/ui/UsageCounts";
import { isComputerTool } from "../model/computer";
import { planProgress, runFailure, runningTool, usedTools } from "../model/runs";
import "./ActivityCard.css";

export interface ActivityTarget {
  run: string;
  thread?: string;
  message?: string;
}

export interface ActivityNavigation {
  selected: () => ActivityTarget | null;
  open: (target: ActivityTarget, trigger: HTMLElement) => void;
  close: () => void;
}

interface ActivityCardProps {
  activity: RunActivity;
  navigation?: ActivityNavigation;
  thread?: string;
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
  // The Chat's Home Computer is this machine, and it is offline.
  thisComputerOffline?: boolean;
  // The id of that machine, to keep another Computer's action out.
  thisComputerId?: string | null;
}

// The live projection carries the Computer an action ran on, as the record
// spells it. A record written before a Run could reach more than one Computer
// replays it as absent, which reads as Home.
type LocatedAction = ToolAction & { computer?: string | null };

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

// Live activity uses only the projection already visible in Chat. It never
// requests the opt-in trace, which can contain reasoning and tool arguments.
export function ActivityPage(props: {
  botName: string;
  botPicture?: BotPicture | null;
  onClose: () => void;
  children: JSX.Element;
}) {
  const id = createUniqueId();
  const modal = createNarrowViewport();
  let root: HTMLDivElement | undefined;
  let back: HTMLButtonElement | undefined;
  onSettled(() => {
    back?.focus({ preventScroll: true });
    return openCoveredLayer({ id: "run-activity", close: props.onClose }, root);
  });
  createEffect(modal, (narrow) => {
    if (narrow) return holdFocusIn({ panel: () => root, fallback: () => back });
  });
  return (
    <div
      ref={root}
      class="activity-page page"
      role="dialog"
      aria-modal={modal() ? "true" : undefined}
      aria-labelledby={id}
    >
      <PageHeader
        titleId={id}
        title={t("runDetails.title")}
        sub={props.botName}
        start={<BotAvatar name={props.botName} picture={props.botPicture} size="md" />}
        backLabel={t("common.back")}
        backRef={(element) => {
          back = element;
        }}
        onBack={props.onClose}
      />
      <div class="page__body">{props.children}</div>
    </div>
  );
}

// Keep a failure's reason visible in the stream. During work the same details
// open on their own page without displacing the draft or the last Message.
export default function ActivityCard(props: ActivityCardProps) {
  const [opened, setOpened] = createSignal(false);
  // A failed Run opens itself: its reason is what the User came to read.
  createEffect(
    () => props.failed,
    (failed) => {
      if (failed) setOpened(true);
    },
  );

  // The plan the Run holds now, and how far it has come. Its entries are the
  // whole list, oldest first, so the count and the bar follow the record's
  // newest write; the Computer panel reads the same count.
  const plan = () => props.activity.plan;
  const progress = createMemo(() => planProgress(plan()));
  const done = () => progress().done;
  const total = () => progress().total;
  // The share of the bar to fill. A plan with no entry has nothing to show, so
  // the bar only renders for one with entries.
  const percent = () => (total() === 0 ? 0 : Math.round((done() / total()) * 100));
  // Why the Run failed: its own reason, else the last action that failed.
  // A Local Computer that is offline answers with a server sentence meant for
  // the Model; the reader gets the same fact in their own language instead.
  const reason = () => {
    const why = runFailure(props.activity);
    if (!why) return null;
    const homeId = props.homeComputer ?? props.homeComputerView?.id ?? null;
    return props.thisComputerOffline &&
      offlineFailureBelongsToComputer(props.activity, homeId, props.thisComputerId) &&
      failureLooksLikeOfflineComputer(why)
      ? t("chat.computerOfflineReason")
      : why;
  };
  // Only a failure that names the Model or Provider layer sends the reader to
  // Settings → Models; a failed tool has its own explanation here.
  const needsModelsSettings = () => failureLooksLikeModel(reason());
  const usage = () => (hasUsage(props.activity.usage) ? props.activity.usage : null);
  const hasActivity = () =>
    total() > 0 ||
    props.activity.actions.length > 0 ||
    props.activity.files.length > 0 ||
    !!usage() ||
    !!reason();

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
    if (state === "restoring" || state === "starting" || state === "asleep") return known;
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

  // Name the work in progress, not the history of tools that already finished.
  // The plan can say more about the task than the underlying tool does.
  const working = () => !props.failed && !props.stopped;
  const onPage = () => {
    const selected = props.navigation?.selected();
    return (
      working() &&
      selected?.run === props.activity.run &&
      !selected.message &&
      selected.thread === props.thread
    );
  };
  function open(trigger: HTMLButtonElement) {
    if (!working()) setOpened(!opened());
    else if (!hasActivity() && props.onOpenRun) props.onOpenRun(props.activity.run, trigger);
    else props.navigation?.open({ run: props.activity.run, thread: props.thread }, trigger);
  }
  const title = createMemo(() => {
    if (working()) {
      const doing = plan().find((entry) => entry.state === "doing");
      const focus = wakingLabel() || doing?.title.trim() || runningTool(props.activity.actions);
      if (focus) return focus;
    }
    const label = props.stopped
      ? t("chat.stopped")
      : props.failed
        ? t("chat.failed")
        : t("chat.working");
    const step = props.activity.step;
    return total() === 0 && step > 0
      ? `${label} · ${t("chat.activity.step", { count: step })}`
      : label;
  });

  // The machine one action ran on, when it is not Home. A Chat whose page has
  // not said where Home is leaves the row alone: prefixing every Computer
  // action would put a machine name back on the everyday line.
  const actionComputer = (action: ToolAction): string | null => {
    const home = props.homeComputer;
    const target = (action as LocatedAction).computer;
    if (!home || !target || target === home) return null;
    return computerNameOf(target, props.computers, props.computerNames);
  };

  const Summary = () => (
    <>
      <BotAvatar
        name={props.botName}
        picture={props.botPicture}
        state={props.failed ? "blocked" : props.stopped ? "idle" : "working"}
        pose={working() ? "front" : "still"}
        showDot={false}
        size="sm"
      />
      <Show when={props.showBot}>
        <span class="activity__bot">{props.botName}</span>
      </Show>
      <Show when={props.failed}>
        <Icon name="alert" size="sm" />
      </Show>
      <span class="activity__title" title={title()}>
        {title()}
      </span>
      <Show when={!working() && total() === 0 && props.activity.actions.length > 0}>
        <span class="activity__history">{usedTools(props.activity.actions)}</span>
      </Show>
      <Show when={total() > 0}>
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
    </>
  );

  const Details = () => (
    <>
      <Show when={total() > 0}>
        <Show when={working()}>
          <h2 class="activity-page__heading">
            {t("chat.activity.plan")}
            <span>{t("chat.activity.progress", { done: done(), total: total() })}</span>
          </h2>
        </Show>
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
      </Show>
      <Show when={props.activity.actions.length > 0}>
        <Show when={working() || total() > 0}>
          <p class="activity__label">{t("chat.activity.actions")}</p>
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
      </Show>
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
          {t(working() ? "runDetails.viewProcess" : "runDetails.viewDetails")}
        </button>
      </Show>
    </>
  );

  return (
    <article
      class={`activity activity--${props.stopped ? "stopped" : props.failed ? "failed" : "working"}`}
    >
      <div class="activity__summary" aria-live="polite">
        <Show
          when={(hasActivity() && (!working() || !!props.navigation)) || !!props.onOpenRun}
          fallback={
            <div class="activity__head">
              <Summary />
            </div>
          }
        >
          <button
            class="activity__head"
            type="button"
            aria-haspopup={working() ? "dialog" : undefined}
            aria-expanded={working() ? undefined : opened() ? "true" : "false"}
            onClick={(event) => open(event.currentTarget)}
          >
            <Summary />
            <Icon
              name={!working() && opened() ? "chevron-down" : "chevron-right"}
              size="sm"
              class="activity__chev"
            />
          </button>
        </Show>
      </div>
      <Show when={!working() && opened()}>
        <Details />
      </Show>
      <Show when={onPage() && props.navigation}>
        {(navigation) => (
          <ActivityPage
            botName={props.botName}
            botPicture={props.botPicture}
            onClose={navigation().close}
          >
            <Show when={hasActivity() || props.onOpenRun} fallback={<p class="muted">{title()}</p>}>
              <Details />
            </Show>
          </ActivityPage>
        )}
      </Show>
    </article>
  );
}
