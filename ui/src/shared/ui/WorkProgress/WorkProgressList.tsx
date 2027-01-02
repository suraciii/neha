import { createMemo, createSignal, createTrackedEffect, For, onSettled, Show } from "solid-js";
import { t } from "@/shared/i18n";
import {
  isTerminalWorkProgressState,
  type PlanEntry,
  type WorkPlanSummary,
  type WorkProgressState,
  workProgressAge,
  workProgressRemainingText,
  workProgressStateLabel,
  workProgressStepState,
} from "@/shared/lib/chat";
import Icon from "@/shared/ui/Icon";
import {
  stateLabel,
  WorkProgressMark,
  WorkProgressStateLine,
  WorkProgressTrack,
} from "./WorkProgressBar";
import "./WorkProgress.css";

type StepMode = ReturnType<typeof workProgressStepState>;

export interface WorkProgressStepRowProps {
  entry: PlanEntry;
  index: number;
  state: WorkProgressState;
  variant?: "list" | "delta";
}

export function WorkProgressStepRow(props: WorkProgressStepRowProps) {
  const [expanded, setExpanded] = createSignal(false);
  const [overflow, setOverflow] = createSignal(false);
  let noteEl: HTMLSpanElement | undefined;
  let titleEl: HTMLSpanElement | undefined;
  let rowEl: HTMLLIElement | undefined;

  const mode = createMemo(() => workProgressStepState(props.entry, props.state));
  const label = () => workProgressStateLabel(mode());

  function measure() {
    if (rowEl === undefined || !rowEl.isConnected) return;
    const noteOverflow =
      noteEl !== undefined &&
      ((noteEl.clientHeight > 0 && noteEl.scrollHeight > noteEl.clientHeight + 1) ||
        (noteEl.clientWidth > 0 && noteEl.scrollWidth > noteEl.clientWidth + 1));
    const titleOverflow =
      titleEl !== undefined &&
      ((titleEl.clientHeight > 0 && titleEl.scrollHeight > titleEl.clientHeight + 1) ||
        (titleEl.clientWidth > 0 && titleEl.scrollWidth > titleEl.clientWidth + 1));
    setOverflow(expanded() || noteOverflow || titleOverflow);
  }

  createTrackedEffect(() => {
    props.entry.title;
    props.entry.note;
    props.state;
    expanded();
    measure();
  });

  onSettled(() => {
    measure();
    const observer =
      typeof ResizeObserver === "undefined"
        ? null
        : new ResizeObserver(() => {
            measure();
          });
    if (rowEl) observer?.observe(rowEl);
    const onResize = () => measure();
    window.addEventListener("resize", onResize);
    return () => {
      observer?.disconnect();
      window.removeEventListener("resize", onResize);
    };
  });

  return (
    <li
      ref={(element) => {
        rowEl = element;
      }}
      class={`work-progress__step${
        props.variant === "delta" ? " work-progress__step--delta" : ""
      }${overflow() ? " work-progress__step--more" : ""}${
        expanded() ? " work-progress__step--expanded" : ""
      }`}
      data-work-progress-step="true"
      data-step={mode()}
      data-step-index={props.index}
      tabindex="-1"
      aria-current={mode() === "doing" ? "step" : undefined}
    >
      <span class="work-progress__step-mark" aria-hidden="true">
        <WorkProgressMark state={mode()} />
      </span>
      <span
        ref={(element) => {
          titleEl = element;
        }}
        class="work-progress__step-title"
        data-work-progress-step-title="true"
      >
        {props.entry.title}
      </span>
      <span class="work-progress__step-word" data-work-progress-step-word="true">
        {label()}
      </span>
      <Show when={props.entry.note}>
        {(note) => (
          <span
            ref={(element) => {
              noteEl = element;
            }}
            class="work-progress__note"
          >
            {note()}
          </span>
        )}
      </Show>
      <Show when={overflow()}>
        <button
          type="button"
          class="work-progress__unfold"
          data-work-progress-unfold="true"
          aria-expanded={expanded() ? "true" : "false"}
          aria-label={`${
            expanded() ? t("workProgress.collapseNote") : t("workProgress.expandNote")
          } · ${props.entry.title}`}
          onClick={(event) => {
            event.stopPropagation();
            setExpanded((value) => !value);
          }}
        >
          <Icon
            name={expanded() ? "chevron-up" : "chevron-down"}
            size="sm"
            class="work-progress__unfold-icon"
          />
        </button>
      </Show>
    </li>
  );
}

interface LegendPart {
  role: "solid" | "doing" | "todo";
  label: string;
  count: number;
  state: StepMode;
  firstTitle: string;
  firstIndex: number;
}

export interface WorkProgressOverviewProps {
  summary: WorkPlanSummary;
  entries?: readonly PlanEntry[] | null;
  state: WorkProgressState;
  showHeading?: boolean;
  scopeTitle?: string;
  why?: string;
  now?: number;
  onJumpToStep?: (index: number) => void;
}

export function WorkProgressOverview(props: WorkProgressOverviewProps) {
  const [legendOpen, setLegendOpen] = createSignal(false);
  const panelState = (): WorkProgressState => (props.state === "cancel" ? "held" : props.state);
  const age = () => workProgressAge(props.summary.updated_at, props.now);
  const remaining = () =>
    props.state === "done" || props.state === "cancel"
      ? ""
      : workProgressRemainingText(props.summary, props.state);
  const parts = createMemo<LegendPart[]>(() => {
    const entries = props.entries ?? [];
    const done = props.summary.done;
    const doing = props.summary.doing_count;
    const pending = Math.max(0, props.summary.total - done - doing);
    const findIndex = (predicate: (entry: PlanEntry) => boolean) =>
      entries.findIndex((entry) => predicate(entry));
    const result: LegendPart[] = [];
    if (done > 0) {
      const index = findIndex((entry) => entry.state === "done");
      result.push({
        role: "solid",
        label: stateLabel("done"),
        count: done,
        state: "done",
        firstTitle: entries[index]?.title ?? "",
        firstIndex: index >= 0 ? index : 0,
      });
    }
    if (doing > 0) {
      const index = findIndex((entry) => entry.state === "doing");
      result.push({
        role: "doing",
        label: stateLabel(panelState()),
        count: doing,
        state: workProgressStepState({ title: "", state: "doing" }, props.state),
        firstTitle: entries[index]?.title ?? props.summary.current_title ?? "",
        firstIndex: index >= 0 ? index : done,
      });
    }
    if (pending > 0) {
      const index = findIndex((entry) => entry.state === "pending");
      result.push({
        role: "todo",
        label: stateLabel("pending"),
        count: pending,
        state: "pending",
        firstTitle: entries[index]?.title ?? props.summary.next_title ?? "",
        firstIndex: index >= 0 ? index : done + doing,
      });
    }
    return result;
  });
  const canJump = (part: LegendPart) =>
    props.entries !== undefined &&
    props.entries !== null &&
    part.firstIndex >= 0 &&
    part.firstIndex < (props.entries?.length ?? 0);
  const legendAria = () => {
    const brief = stateLabel(props.state);
    return t("workProgress.ariaLegend", {
      title: t("workProgress.title"),
      done: props.summary.done,
      total: props.summary.total,
      brief,
    });
  };
  return (
    <div class="work-progress__overview">
      <Show when={props.showHeading === true}>
        <div class="work-progress__heading">
          <h3 class="work-progress__heading-title">{t("workProgress.title")}</h3>
          <WorkProgressStateLine state={props.state} />
        </div>
      </Show>
      <Show when={props.scopeTitle && props.scopeTitle.trim() !== ""}>
        <p class="work-progress__scope" data-work-progress-scope="true">
          {props.scopeTitle}
        </p>
      </Show>
      <div class="work-progress__stats">
        <span class="work-progress__stat">
          <span class="work-progress__stat-done" data-work-progress-done="true">
            {props.summary.done}
          </span>
          <span class="work-progress__stat-total" data-work-progress-total="true">
            / {props.summary.total}
          </span>
        </span>
        <Show when={remaining() !== ""}>
          <span class="work-progress__remaining" data-work-progress-remaining="true">
            {remaining()}
          </span>
        </Show>
        <Show when={age() !== ""}>
          <time
            class="work-progress__updated"
            data-work-progress-updated="true"
            datetime={props.summary.updated_at}
          >
            {t("workProgress.updated", { time: age() })}
          </time>
        </Show>
      </div>
      <Show when={props.summary.total >= 2}>
        <button
          type="button"
          class="work-progress__rail"
          aria-label={legendAria()}
          aria-expanded={legendOpen() ? "true" : "false"}
          onClick={() => setLegendOpen((value) => !value)}
        >
          <WorkProgressTrack summary={props.summary} state={props.state} variant="overview" />
          <span class={`work-progress__legend work-progress__legend--${props.state}`}>
            <For each={parts()}>
              {(part) => (
                <span class="work-progress__legend-item">
                  <span class="work-progress__legend-mark" aria-hidden="true">
                    <WorkProgressMark state={part.state} />
                  </span>
                  <span>
                    {part.label} {part.count}
                  </span>
                </span>
              )}
            </For>
            <span class="work-progress__legend-push" />
            <Icon
              name={legendOpen() ? "chevron-up" : "chevron-down"}
              size="sm"
              class="work-progress__legend-toggle"
            />
          </span>
        </button>
        <Show when={legendOpen()}>
          <div class="work-progress__explain">
            <p>{t("workProgress.explain")}</p>
            <For each={parts()}>
              {(part) => (
                <Show
                  when={canJump(part) && props.onJumpToStep}
                  fallback={
                    <div class="work-progress__locate work-progress__locate--static">
                      <b>
                        {part.label} {part.count}
                      </b>
                      <span class="work-progress__locate-title">{part.firstTitle}</span>
                    </div>
                  }
                >
                  <button
                    type="button"
                    class="work-progress__locate"
                    aria-label={t("workProgress.jumpTo", { title: part.firstTitle })}
                    onClick={() => {
                      setLegendOpen(false);
                      props.onJumpToStep?.(part.firstIndex);
                    }}
                  >
                    <b>
                      {part.label} {part.count}
                    </b>
                    <span class="work-progress__locate-title">{part.firstTitle}</span>
                    <Icon name="chevron-right" size="sm" class="work-progress__locate-arrow" />
                  </button>
                </Show>
              )}
            </For>
          </div>
        </Show>
      </Show>
      <Show when={props.why && props.why.trim() !== ""}>
        <div class="work-progress__why" data-work-progress-why="true">
          <span class="work-progress__why-mark" aria-hidden="true">
            <WorkProgressMark
              state={
                props.state === "run" ? "doing" : props.state === "cancel" ? "held" : props.state
              }
            />
          </span>
          <span>{props.why}</span>
        </div>
      </Show>
    </div>
  );
}

export interface WorkProgressListProps {
  summary: WorkPlanSummary;
  entries?: readonly PlanEntry[] | null;
  state: WorkProgressState;
  archive?: boolean;
  embedded?: boolean;
  showHeading?: boolean;
  scopeTitle?: string;
  why?: string;
  now?: number;
  class?: string;
  entriesFailed?: boolean;
  onRetryEntries?: () => void;
}

export default function WorkProgressList(props: WorkProgressListProps) {
  const [archiveOpen, setArchiveOpen] = createSignal(false);
  const [completedOpen, setCompletedOpen] = createSignal(false);
  let stepsEl: HTMLUListElement | undefined;
  const archive = () => props.archive === true;
  const open = () => !archive() || archiveOpen();
  const foldCompleted = () =>
    !archive() &&
    !isTerminalWorkProgressState(props.state) &&
    props.summary.done > 3 &&
    props.summary.done < props.summary.total;
  const hiddenCompleted = () => foldCompleted() && !completedOpen();
  const visibleEntries = createMemo(() => {
    const entries = props.entries ?? [];
    if (!hiddenCompleted()) return entries.map((entry, index) => ({ entry, index }));
    return entries
      .map((entry, index) => ({ entry, index }))
      .filter(({ entry }) => entry.state !== "done");
  });
  const archiveLabel = () =>
    props.state === "done" ||
    (props.state !== "cancel" &&
      props.state !== "failed" &&
      props.summary.done >= props.summary.total)
      ? t("workProgress.completed")
      : t("workProgress.archived");

  function jumpToStep(index: number) {
    if (hiddenCompleted()) {
      const entry = props.entries?.[index];
      if (entry?.state === "done") setCompletedOpen(true);
    }
    queueMicrotask(() => {
      const row = stepsEl?.querySelector<HTMLElement>(`[data-step-index="${index}"]`);
      row?.scrollIntoView?.({ block: "center" });
      row?.focus({ preventScroll: true });
    });
  }

  return (
    <section
      class={`work-progress${props.class ? ` ${props.class}` : ""}`}
      aria-label={t("workProgress.title")}
      data-work-progress-list="true"
    >
      <Show when={archive()}>
        <button
          type="button"
          class="work-progress__archive"
          data-work-progress-archive="true"
          aria-expanded={archiveOpen() ? "true" : "false"}
          aria-label={t("workProgress.archiveAria", {
            title: t("workProgress.title"),
            done: props.summary.done,
            total: props.summary.total,
            state: archiveLabel(),
          })}
          onClick={() => setArchiveOpen((value) => !value)}
        >
          <strong class="work-progress__archive-title">{t("workProgress.title")}</strong>
          <span class="work-progress__archive-count">
            · {props.summary.done}/{props.summary.total}
          </span>
          <span class="work-progress__archive-state"> {archiveLabel()}</span>
          <span class="work-progress__archive-push" />
          <Icon
            name={archiveOpen() ? "chevron-up" : "chevron-down"}
            size="sm"
            class="work-progress__archive-toggle"
          />
        </button>
      </Show>
      <Show when={open()}>
        <WorkProgressOverview
          summary={props.summary}
          entries={props.entries}
          state={props.state}
          showHeading={props.showHeading === true && !archive()}
          scopeTitle={props.scopeTitle}
          why={props.why}
          now={props.now}
          onJumpToStep={jumpToStep}
        />
        <Show
          when={props.entriesFailed === true}
          fallback={
            <Show
              when={props.entries !== undefined && props.entries !== null}
              fallback={
                <p class="work-progress__loading" data-work-progress-loading="true">
                  {t("common.loading")}
                </p>
              }
            >
              <div class="work-progress__steps-wrap">
                <Show when={foldCompleted()}>
                  <button
                    type="button"
                    class="work-progress__fold"
                    data-work-progress-fold="true"
                    aria-expanded={completedOpen() ? "true" : "false"}
                    onClick={() => setCompletedOpen((value) => !value)}
                  >
                    <span class="work-progress__fold-mark" aria-hidden="true">
                      <WorkProgressMark state="done" />
                    </span>
                    <span>
                      {completedOpen()
                        ? t("workProgress.hideCompleted", { count: props.summary.done })
                        : t("workProgress.showCompleted", { count: props.summary.done })}
                    </span>
                    <span class="work-progress__fold-push" />
                    <Icon
                      name={completedOpen() ? "chevron-up" : "chevron-down"}
                      size="sm"
                      class="work-progress__fold-toggle"
                    />
                  </button>
                </Show>
                <ul
                  class="work-progress__steps"
                  ref={(element) => {
                    stepsEl = element;
                  }}
                >
                  <For each={visibleEntries()}>
                    {({ entry, index }) => (
                      <WorkProgressStepRow
                        entry={entry}
                        index={index}
                        state={props.state}
                        variant="list"
                      />
                    )}
                  </For>
                </ul>
              </div>
            </Show>
          }
        >
          <div class="work-progress__error" data-work-progress-error="true" role="alert">
            <span>{t("workProgress.loadFailed")}</span>
            <Show when={props.onRetryEntries}>
              <button
                type="button"
                class="work-progress__retry"
                data-work-progress-retry="true"
                onClick={() => props.onRetryEntries?.()}
              >
                {t("common.retry")}
              </button>
            </Show>
          </div>
        </Show>
      </Show>
    </section>
  );
}
