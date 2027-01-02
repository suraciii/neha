import { createMemo, For, Match, Show, Switch } from "solid-js";
import { t } from "@/shared/i18n";
import {
  type WorkPlanSummary,
  type WorkProgressState,
  workProgressBriefs,
  workProgressDockAria,
  workProgressRemainingText,
} from "@/shared/lib/chat";
import Icon from "@/shared/ui/Icon";
import "./WorkProgress.css";

export interface WorkProgressTrackProps {
  summary: Pick<WorkPlanSummary, "done" | "total" | "doing_count">;
  state: WorkProgressState;
  variant?: "dock" | "overview" | "card" | "compact";
}

interface TrackSegment {
  role: "solid" | "doing" | "todo";
  count: number;
}

export function WorkProgressTrack(props: WorkProgressTrackProps) {
  const smooth = () => props.summary.total > 10;
  const discrete = createMemo(() => {
    if (smooth()) return [];
    const total = Math.max(0, props.summary.total);
    const done = Math.min(total, Math.max(0, props.summary.done));
    const doing = Math.min(total - done, Math.max(0, props.summary.doing_count));
    const cells: TrackSegment["role"][] = [];
    for (let index = 0; index < total; index += 1) {
      if (index < done) cells.push("solid");
      else if (index < done + doing) cells.push("doing");
      else cells.push("todo");
    }
    return cells;
  });
  const segments = createMemo<TrackSegment[]>(() => {
    const total = Math.max(0, props.summary.total);
    const done = Math.min(total, Math.max(0, props.summary.done));
    const doing = Math.min(total - done, Math.max(0, props.summary.doing_count));
    const todo = Math.max(0, total - done - doing);
    return [
      { role: "solid" as const, count: done },
      { role: "doing" as const, count: doing },
      { role: "todo" as const, count: todo },
    ].filter((segment) => segment.count > 0);
  });
  return (
    <span
      class={`work-progress__track work-progress__track--${props.variant ?? "dock"} work-progress__track--${props.state} ${
        smooth() ? "work-progress__track--smooth" : "work-progress__track--discrete"
      }`}
      aria-hidden="true"
      data-work-progress-track="true"
      data-total={props.summary.total}
      data-done={props.summary.done}
    >
      <Show
        when={smooth()}
        fallback={
          <For each={discrete()}>
            {(role) => (
              <i
                class={`work-progress__seg work-progress__seg--${role}`}
                data-segment-role={role}
              />
            )}
          </For>
        }
      >
        <For each={segments()}>
          {(segment) => (
            <i
              class={`work-progress__seg work-progress__seg--${segment.role}`}
              data-segment-role={segment.role}
              style={{ "--seg-grow": `${segment.count}` }}
            />
          )}
        </For>
      </Show>
    </span>
  );
}

export interface WorkProgressDockBarProps {
  summary: WorkPlanSummary;
  state: WorkProgressState;
  waitingOn?: number;
  waitingTitle?: string | null;
  expanded?: boolean;
  now?: number;
  onOpen?: (trigger: HTMLElement) => void;
  class?: string;
}

export function WorkProgressDockBar(props: WorkProgressDockBarProps) {
  const briefs = createMemo(() =>
    workProgressBriefs({
      summary: props.summary,
      state: props.state,
      waitingOn: props.waitingOn,
      waitingTitle: props.waitingTitle,
      now: props.now,
    }),
  );
  const remaining = createMemo(() => workProgressRemainingText(props.summary, props.state));
  const aria = createMemo(() =>
    workProgressDockAria({ summary: props.summary, state: props.state, briefs: briefs() }),
  );
  return (
    <button
      type="button"
      class={`work-progress__dock${props.class ? ` ${props.class}` : ""}`}
      data-work-progress-dock="true"
      aria-label={aria()}
      aria-haspopup="dialog"
      aria-expanded={props.expanded === true ? "true" : "false"}
      onClick={(event) => props.onOpen?.(event.currentTarget)}
    >
      <WorkProgressTrack summary={props.summary} state={props.state} variant="dock" />
      <span class="work-progress__fraction">
        {props.summary.done}/{props.summary.total}
      </span>
      <span class="work-progress__brief work-progress__brief--long">{briefs().long}</span>
      <span class="work-progress__brief work-progress__brief--short">{briefs().short}</span>
      <span class="work-progress__brief work-progress__brief--minimal">{briefs().minimal}</span>
      <span class="work-progress__remain">{remaining()}</span>
      <Icon
        name={props.expanded === true ? "chevron-up" : "chevron-down"}
        size="sm"
        class="work-progress__chevron"
      />
    </button>
  );
}

export interface WorkProgressCardRowProps {
  summary: WorkPlanSummary;
  state: WorkProgressState;
  class?: string;
}

export function WorkProgressCardRow(props: WorkProgressCardRowProps) {
  const remaining = () => workProgressRemainingText(props.summary, props.state);
  return (
    <span
      class={`work-progress__card-row${props.class ? ` ${props.class}` : ""}`}
      data-work-progress-card="true"
    >
      <WorkProgressTrack summary={props.summary} state={props.state} variant="card" />
      <span class="work-progress__card-count">
        {props.summary.done}/{props.summary.total}
      </span>
      <span class="work-progress__card-left">· {remaining()}</span>
    </span>
  );
}

export interface WorkProgressInlineProps {
  summary: WorkPlanSummary;
  state: WorkProgressState;
  showCurrent?: boolean;
  class?: string;
}

export function WorkProgressInline(props: WorkProgressInlineProps) {
  const remaining = () => workProgressRemainingText(props.summary, props.state);
  const current = () => props.summary.current_title?.trim() ?? "";
  return (
    <span
      class={`work-progress__inline${props.class ? ` ${props.class}` : ""}`}
      data-work-progress-inline="true"
    >
      <WorkProgressTrack summary={props.summary} state={props.state} variant="compact" />
      <span class="work-progress__inline-count">
        {props.summary.done}/{props.summary.total}
      </span>
      <span class="work-progress__inline-left">· {remaining()}</span>
      <Show when={props.showCurrent !== false && current() !== ""}>
        <span class="work-progress__inline-current">· {current()}</span>
      </Show>
    </span>
  );
}

export function WorkProgressStateLine(props: { state: WorkProgressState }) {
  const tone = () =>
    props.state === "blocked" || props.state === "failed"
      ? "danger"
      : props.state === "done"
        ? "success"
        : "neutral";
  return (
    <span
      class={`work-progress__lead work-progress__lead--${tone()}`}
      data-work-progress-state={props.state}
    >
      <span class="work-progress__lead-mark" aria-hidden="true">
        <WorkProgressMark
          state={props.state === "run" ? "doing" : props.state === "cancel" ? "held" : props.state}
        />
      </span>
      <span>{stateLabel(props.state)}</span>
    </span>
  );
}

export function stateLabel(state: WorkProgressState): string {
  switch (state) {
    case "done":
      return t("workProgress.done");
    case "run":
      return t("workProgress.inProgress");
    case "pending":
      return t("workProgress.notStarted");
    case "blocked":
      return t("workProgress.blocked");
    case "paused":
      return t("workProgress.paused");
    case "idle":
      return t("workProgress.lastRecorded");
    case "failed":
      return t("workProgress.failed");
    case "waiting":
      return t("workProgress.waiting");
    case "cancel":
      return t("workProgress.canceled");
    case "held":
      return t("workProgress.unfinished");
  }
}

export function WorkProgressMark(props: {
  state:
    | "done"
    | "doing"
    | "pending"
    | "blocked"
    | "paused"
    | "idle"
    | "failed"
    | "waiting"
    | "held";
}) {
  return (
    <Switch fallback={<span class="work-progress__point" aria-hidden="true" />}>
      <Match when={props.state === "done"}>
        <Icon name="check" size="sm" class="work-progress__mark work-progress__mark--success" />
      </Match>
      <Match when={props.state === "blocked" || props.state === "failed"}>
        <Icon name="alert" size="sm" class="work-progress__mark work-progress__mark--danger" />
      </Match>
      <Match when={props.state === "paused"}>
        <Icon name="pause" size="sm" class="work-progress__mark work-progress__mark--muted" />
      </Match>
      <Match when={props.state === "waiting"}>
        <Icon name="clock" size="sm" class="work-progress__mark work-progress__mark--muted" />
      </Match>
      <Match when={props.state === "idle" || props.state === "held"}>
        <span class="work-progress__point work-progress__point--paused" aria-hidden="true" />
      </Match>
      <Match when={props.state === "doing"}>
        <span class="work-progress__point work-progress__point--on" aria-hidden="true" />
      </Match>
    </Switch>
  );
}
