// One Run as a quiet reading surface: its status, reasoning, and merged tool
// calls. Large fields arrive only when a row opens; the Chat and Bot panel stay
// mounted behind this overlay.

import {
  createEffect,
  createSignal,
  createUniqueId,
  For,
  onCleanup,
  onSettled,
  Show,
  untrack,
} from "solid-js";
import type {
  ActionDetail,
  Commands,
  Computer,
  RunStatus,
  RunTraceResult,
  StepReasoningDetail,
  TraceAction,
  TraceDirection,
  TraceStep,
} from "@/shared/api";
import { t } from "@/shared/i18n";
import { holdFocusIn } from "@/shared/lib/focusTrap";
import { dateTimeLabel, durationLabel, tokenCount } from "@/shared/lib/format";
import { failureLooksLikeModel } from "@/shared/lib/runFailure";
import { openShortcutLayer } from "@/shared/lib/shortcuts";
import { actionSummary, toolDisplayName } from "@/shared/lib/toolNames";
import { formatRunCost } from "@/shared/lib/usage";
import { createNarrowViewport } from "@/shared/lib/viewport";
import FileLightbox from "@/shared/ui/FileLightbox";
import Icon from "@/shared/ui/Icon";
import PageHeader from "@/shared/ui/PageHeader";
import "./RunDetailsView.css";

interface RunDetailsViewProps {
  run: string;
  commands: Commands;
  onClose: () => void;
  onOpenRun?: (run: string, trigger: HTMLElement) => void;
  // Opens Settings → Models. A Run that failed on a Model or Provider uses it
  // to reach the place its Provider is repaired.
  onOpenSettingsModels?: () => void;
  // The Computers the Chat knows, so each Action row names the machine it ran
  // on. Without one of these sources no row gains a label: an older page keeps
  // the reader it had.
  computers?: Computer[];
  computerNames?: Record<string, string>;
  // The Bot's Home Computer. Its rows keep the plain tool line; only a granted
  // machine adds a name.
  homeComputer?: string | null;
}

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

interface ReasoningRowProps {
  step: TraceStep;
  expanded: boolean;
  detail?: StepReasoningDetail;
  loading: boolean;
  error: boolean;
  onToggle: () => void;
  onRetry: () => void;
}

interface ActionRowProps {
  action: TraceAction;
  actionRun: string;
  // The name of the Computer the action ran on, when it ran on one.
  computer?: string | null;
  expanded: boolean;
  detail?: ActionDetail;
  loading: boolean;
  error: boolean;
  onToggle: () => void;
  onRetry: () => void;
  onImage: (src: string, name: string) => void;
}

const PAGE_SIZE = 20;

function runStatusLabel(status: RunStatus): string {
  if (status === "queued") return t("runDetails.status.queued");
  if (status === "running") return t("runDetails.status.running");
  if (status === "waiting") return t("runDetails.status.waiting");
  if (status === "succeeded") return t("runDetails.status.succeeded");
  if (status === "failed") return t("runDetails.status.failed");
  return t("runDetails.status.cancelled");
}

function actionStatusLabel(status: TraceAction["status"]): string {
  if (status === "succeeded") return t("runDetails.status.succeeded");
  if (status === "failed") return t("runDetails.status.failed");
  if (status === "timed_out") return t("runDetails.status.timed_out");
  return t("runDetails.status.unknown");
}

function formatBytes(bytes: number): string {
  if (bytes < 1_024) return `${bytes} B`;
  if (bytes < 1_048_576) return `${(bytes / 1_024).toFixed(bytes < 10_240 ? 1 : 0)} KiB`;
  return `${(bytes / 1_048_576).toFixed(1)} MiB`;
}

function firstStep(steps: TraceStep[]): number | undefined {
  return steps.reduce<number | undefined>((first, step) => {
    if (first === undefined || step.step < first) return step.step;
    return first;
  }, undefined);
}

function lastStep(steps: TraceStep[]): number | undefined {
  return steps.reduce<number | undefined>((last, step) => {
    if (last === undefined || step.step > last) return step.step;
    return last;
  }, undefined);
}

function uniqueActions(actions: TraceAction[]): TraceAction[] {
  const seen = new Set<string>();
  return actions.filter((action) => {
    if (seen.has(action.action)) return false;
    seen.add(action.action);
    return true;
  });
}

// A closing Step that only wrote the reply's text holds no call and no
// reasoning; a Space that still sends one keeps its row out of the reader.
function stepHasContent(step: TraceStep): boolean {
  return (
    step.actions.length > 0 || step.reasoning !== undefined || (step.usage?.reasoning ?? 0) > 0
  );
}

// A page may repeat the Step whose action cursor it continued. Keep one Step,
// put its calls in chronological order, and take the server's newer omitted
// count rather than adding counts that describe the same remaining suffix.
function mergeSteps(
  current: TraceStep[],
  incoming: TraceStep[],
  direction: TraceDirection,
): TraceStep[] {
  const merged = new Map<number, TraceStep>();
  for (const step of current) merged.set(step.step, step);
  for (const step of incoming) {
    const existing = merged.get(step.step);
    if (!existing) {
      merged.set(step.step, step);
      continue;
    }
    const actions =
      direction === "backward"
        ? uniqueActions([...step.actions, ...existing.actions])
        : uniqueActions([...existing.actions, ...step.actions]);
    merged.set(step.step, {
      ...existing,
      actions,
      omitted_actions: step.omitted_actions,
      usage: step.usage ?? existing.usage,
      reasoning: step.reasoning ?? existing.reasoning,
    });
  }
  return [...merged.values()].sort((left, right) => left.step - right.step);
}

function mergeTrace(
  current: RunTraceResult,
  incoming: RunTraceResult,
  direction: TraceDirection,
): RunTraceResult {
  // A page read toward one edge still reports work on the other edge. That
  // work is already loaded, so only the edge the page extended decides its
  // button; otherwise the two buttons recreate each other forever.
  return {
    ...incoming,
    steps: mergeSteps(current.steps, incoming.steps, direction),
    has_earlier: direction === "backward" ? incoming.has_earlier : current.has_earlier,
    has_later: direction === "forward" ? incoming.has_later : current.has_later,
  };
}

function reasoningText(step: TraceStep, detail?: StepReasoningDetail): string | undefined {
  if (detail) return detail.text;
  return step.reasoning?.inlined ? step.reasoning.text : undefined;
}

function argumentText(action: TraceAction, detail?: ActionDetail): string {
  const value = detail ? detail.arguments : action.arguments.text;
  if (action.tool === "shell") {
    let candidate = value;
    if (typeof candidate === "string") {
      const source = candidate;
      try {
        candidate = JSON.parse(source) as unknown;
      } catch {
        return source;
      }
    }
    if (candidate !== null && typeof candidate === "object" && "command" in candidate) {
      const command = (candidate as { command?: unknown }).command;
      if (typeof command === "string") return command;
    }
  }
  if (typeof value === "string") return value;
  if (value === undefined) return "";
  return JSON.stringify(value, null, 2);
}

function ReasoningRow(props: ReasoningRowProps) {
  const reasoning = () => props.step.reasoning;
  const provided = () => {
    const current = props.detail ?? reasoning();
    return current?.provided === true;
  };
  const preview = () => reasoning()?.preview ?? reasoning()?.text?.slice(0, 160) ?? "";
  const omitted = () => props.detail?.omitted_bytes ?? reasoning()?.omitted_bytes ?? 0;

  return (
    <Show
      when={provided()}
      fallback={
        <p class="run-details__missing" role="note">
          {t("runDetails.reasoningMissing")}
        </p>
      }
    >
      <button
        class="run-details__toggle run-details__toggle--reasoning"
        type="button"
        aria-expanded={props.expanded ? "true" : "false"}
        onClick={props.onToggle}
      >
        <span class="run-details__toggle-label">{t("runDetails.reasoning")}</span>
        <span class="run-details__preview">{preview()}</span>
        <Icon name="chevron-down" size="sm" class="run-details__chev" />
      </button>
      <Show when={props.expanded}>
        <div class="run-details__reasoning-body">
          <Show
            when={reasoningText(props.step, props.detail) !== undefined}
            fallback={
              <Show
                when={props.error}
                fallback={
                  <p class="run-details__state" role="status">
                    {t("common.loading")}
                  </p>
                }
              >
                <div class="run-details__detail-error" role="alert">
                  <span>{t("runDetails.loadFailed")}</span>
                  <button
                    class="run-details__retry"
                    type="button"
                    disabled={props.loading}
                    onClick={props.onRetry}
                  >
                    {t("runDetails.retry")}
                  </button>
                </div>
              </Show>
            }
          >
            <p class="run-details__prose">{reasoningText(props.step, props.detail)}</p>
          </Show>
          <Show when={omitted() > 0}>
            <p class="run-details__omitted">
              {t("runDetails.reasoningOmitted", { bytes: formatBytes(omitted()) })}
            </p>
          </Show>
        </div>
      </Show>
    </Show>
  );
}

function ActionRow(props: ActionRowProps) {
  const action = () => props.action;
  const detail = () => props.detail;
  const needsDetail = () => !action().arguments.inlined || !action().output.inlined;
  const output = () => detail()?.output ?? action().output.text ?? "";
  const exitCode = () => detail()?.exit_code ?? action().exit_code;
  const truncated = () => detail()?.truncated ?? action().truncated;
  const omitted = () => detail()?.omitted_bytes ?? action().omitted_bytes;
  const statusClass = () => {
    const status = action().status;
    return status === "failed" || status === "timed_out" ? "run-details__status--danger" : "";
  };

  return (
    <li class="run-details__action" data-action={action().action}>
      <button
        class="run-details__toggle run-details__toggle--action"
        type="button"
        aria-expanded={props.expanded ? "true" : "false"}
        onClick={props.onToggle}
      >
        <span class="run-details__action-name">
          <span class="run-details__tool">
            {toolDisplayName(action().tool, action().server != null)}
          </span>
          {/* The target Computer is a label on the call itself, not a step
              title: a step may reach several machines. */}
          <Show when={props.computer}>
            {(computer) => (
              <span class="run-details__computer">
                {t("chatActions.runDetails.computer", { computer: computer() })}
              </span>
            )}
          </Show>
        </span>
        <span class="run-details__summary">
          {actionSummary(action().tool, action().summary, action().server != null)}
        </span>
        <span class={`run-details__status ${statusClass()}`}>
          {actionStatusLabel(action().status)}
        </span>
        <Icon name="chevron-down" size="sm" class="run-details__chev" />
      </button>
      <Show when={props.expanded}>
        <div class="run-details__action-body">
          <Show
            when={!needsDetail() || detail() !== undefined}
            fallback={
              <Show
                when={props.error}
                fallback={
                  <p class="run-details__state" role="status">
                    {t("common.loading")}
                  </p>
                }
              >
                <div class="run-details__detail-error" role="alert">
                  <span>{t("runDetails.actionError")}</span>
                  <button
                    class="run-details__retry"
                    type="button"
                    disabled={props.loading}
                    onClick={props.onRetry}
                  >
                    {t("runDetails.retry")}
                  </button>
                </div>
              </Show>
            }
          >
            <section class="run-details__field" aria-label={t("runDetails.input")}>
              <h4 class="run-details__field-label">{t("runDetails.input")}</h4>
              <pre class="run-details__code">{argumentText(action(), detail())}</pre>
            </section>
            <section class="run-details__field" aria-label={t("runDetails.output")}>
              <h4 class="run-details__field-label">{t("runDetails.output")}</h4>
              <pre class="run-details__code">{output()}</pre>
              <Show when={exitCode() !== undefined && exitCode() !== 0}>
                <p class="run-details__exit">{t("runDetails.exit", { code: exitCode() ?? 0 })}</p>
              </Show>
              <Show when={truncated() || omitted() > 0}>
                <p class="run-details__omitted">
                  {t("runDetails.truncated", { bytes: formatBytes(omitted()) })}
                </p>
              </Show>
            </section>
            <Show when={detail()?.error ?? action().error}>
              {(error) => <p class="run-details__action-error">{error()}</p>}
            </Show>
            <Show when={action().image !== undefined}>
              {(_) => (
                <button
                  class="run-details__image"
                  type="button"
                  aria-label={t("runDetails.image")}
                  onClick={() =>
                    props.onImage(
                      `/api/runs/${encodeURIComponent(props.actionRun)}/actions/${encodeURIComponent(action().action)}/image`,
                      t("runDetails.image"),
                    )
                  }
                >
                  <img
                    src={`/api/runs/${encodeURIComponent(props.actionRun)}/actions/${encodeURIComponent(action().action)}/image`}
                    alt={t("runDetails.image")}
                    loading="lazy"
                    decoding="async"
                  />
                </button>
              )}
            </Show>
          </Show>
        </div>
      </Show>
    </li>
  );
}

export default function RunDetailsView(props: RunDetailsViewProps) {
  const titleId = createUniqueId();
  const [trace, setTrace] = createSignal<RunTraceResult | null>(null);
  const [loading, setLoading] = createSignal(true);
  const [pageError, setPageError] = createSignal(false);
  const [paging, setPaging] = createSignal<"earlier" | "later" | null>(null);
  const [earlierActionCursor, setEarlierActionCursor] = createSignal<number | undefined>();
  const [laterActionCursor, setLaterActionCursor] = createSignal<number | undefined>();
  const [reasoningExpanded, setReasoningExpanded] = createSignal<Record<number, boolean>>({});
  const [actionExpanded, setActionExpanded] = createSignal<Record<string, boolean>>({});
  const [reasoningDetails, setReasoningDetails] = createSignal<Record<number, StepReasoningDetail>>(
    {},
  );
  const [actionDetails, setActionDetails] = createSignal<Record<string, ActionDetail>>({});
  const [reasoningLoading, setReasoningLoading] = createSignal<Record<number, boolean>>({});
  const [actionLoading, setActionLoading] = createSignal<Record<string, boolean>>({});
  const [reasoningErrors, setReasoningErrors] = createSignal<Record<number, boolean>>({});
  const [actionErrors, setActionErrors] = createSignal<Record<string, boolean>>({});
  const [lightbox, setLightbox] = createSignal<{ src: string; name: string } | null>(null);

  let root: HTMLDivElement | undefined;
  let body: HTMLDivElement | undefined;
  let back: HTMLButtonElement | undefined;
  let generation = 0;
  const reasoningPending = new Set<number>();
  const actionPending = new Set<string>();

  function resetForRun() {
    setTrace(null);
    setPageError(false);
    setPaging(null);
    setEarlierActionCursor(undefined);
    setLaterActionCursor(undefined);
    setReasoningExpanded({});
    setActionExpanded({});
    setReasoningDetails({});
    setActionDetails({});
    setReasoningLoading({});
    setActionLoading({});
    setReasoningErrors({});
    setActionErrors({});
    setLightbox(null);
    reasoningPending.clear();
    actionPending.clear();
  }

  async function loadInitial() {
    const run = props.run;
    const gen = ++generation;
    resetForRun();
    setLoading(true);
    try {
      const next = await props.commands.command("run_trace", {
        run,
        direction: "backward",
        limit: PAGE_SIZE,
      });
      if (gen !== generation) return;
      setTrace(next);
      setEarlierActionCursor(next.next_action_cursor);
      setLaterActionCursor(undefined);
    } catch {
      if (gen !== generation) return;
    } finally {
      if (gen === generation) setLoading(false);
    }
  }

  createEffect(
    () => ({ run: props.run, commands: props.commands }),
    () => {
      void loadInitial();
    },
  );

  async function loadReasoning(step: TraceStep) {
    if (
      reasoningPending.has(step.step) ||
      reasoningDetails()[step.step] !== undefined ||
      step.reasoning?.inlined
    ) {
      return;
    }
    const run = props.run;
    const gen = generation;
    reasoningPending.add(step.step);
    setReasoningLoading((current) => ({ ...current, [step.step]: true }));
    setReasoningErrors((current) => ({ ...current, [step.step]: false }));
    try {
      const result = await props.commands.command("run_item_detail", {
        run,
        target: { kind: "step", step: step.step },
      });
      if (gen !== generation) return;
      const reasoning = result.reasoning;
      if (!reasoning || reasoning.step !== step.step) throw new Error("missing step");
      setReasoningDetails((current) => ({ ...current, [step.step]: reasoning }));
    } catch {
      if (gen === generation) {
        setReasoningErrors((current) => ({ ...current, [step.step]: true }));
      }
    } finally {
      reasoningPending.delete(step.step);
      if (gen === generation) {
        setReasoningLoading((current) => ({ ...current, [step.step]: false }));
      }
    }
  }

  async function loadAction(action: TraceAction) {
    if (
      actionPending.has(action.action) ||
      actionDetails()[action.action] !== undefined ||
      (action.arguments.inlined && action.output.inlined)
    ) {
      return;
    }
    const run = props.run;
    const gen = generation;
    actionPending.add(action.action);
    setActionLoading((current) => ({ ...current, [action.action]: true }));
    setActionErrors((current) => ({ ...current, [action.action]: false }));
    try {
      const result = await props.commands.command("run_item_detail", {
        run,
        target: { kind: "action", action: action.action },
      });
      if (gen !== generation) return;
      const detail = result.action;
      if (!detail || detail.action !== action.action) throw new Error("missing action");
      setActionDetails((current) => ({ ...current, [action.action]: detail }));
    } catch {
      if (gen === generation) {
        setActionErrors((current) => ({ ...current, [action.action]: true }));
      }
    } finally {
      actionPending.delete(action.action);
      if (gen === generation) {
        setActionLoading((current) => ({ ...current, [action.action]: false }));
      }
    }
  }

  // Failed and timed-out calls open themselves. Their large fields follow the
  // same lazy path as a call the reader opens, without waiting for a click.
  createEffect(
    () => trace(),
    (current) => {
      if (!current) return;
      for (const step of current.steps) {
        for (const action of step.actions) {
          if (action.status === "failed" || action.status === "timed_out") {
            void untrack(() => loadAction(action));
          }
        }
      }
    },
  );

  function reasoningOpen(step: TraceStep): boolean {
    return reasoningExpanded()[step.step] ?? false;
  }

  function actionOpen(action: TraceAction): boolean {
    return (
      actionExpanded()[action.action] ??
      (action.status === "failed" || action.status === "timed_out")
    );
  }

  function toggleReasoning(step: TraceStep) {
    const open = !reasoningOpen(step);
    setReasoningExpanded((current) => ({ ...current, [step.step]: open }));
    if (open) void loadReasoning(step);
  }

  function toggleAction(action: TraceAction) {
    const open = !actionOpen(action);
    setActionExpanded((current) => ({ ...current, [action.action]: open }));
    if (open) void loadAction(action);
  }

  function captureAnchor(): { selector: string; offset: number } | null {
    const panel = body;
    if (!panel) return null;
    const bounds = panel.getBoundingClientRect();
    // A Step contains its actions, so its wrapper's top starts above the
    // viewport even when a visible action is what the reader looks at. Anchor
    // on a Step's title or on an action, whichever is the first on screen.
    const candidates = [
      ...panel.querySelectorAll<HTMLElement>("[data-action], .run-details__step-title"),
    ].map((element) => ({
      element,
      selector:
        element.dataset.action !== undefined
          ? `[data-action="${element.dataset.action}"]`
          : `[data-step-title="${element.dataset.stepTitle}"]`,
    }));
    const first = candidates.find((candidate) => {
      const rect = candidate.element.getBoundingClientRect();
      return rect.bottom > bounds.top && rect.top < bounds.bottom;
    });
    if (!first) return null;
    return {
      selector: first.selector,
      offset: first.element.getBoundingClientRect().top - bounds.top,
    };
  }

  function restoreAnchor(anchor: { selector: string; offset: number } | null) {
    if (!anchor) return;
    queueMicrotask(() => {
      const panel = body;
      const target = panel?.querySelector<HTMLElement>(anchor.selector);
      if (!panel || !target) return;
      const nextOffset = target.getBoundingClientRect().top - panel.getBoundingClientRect().top;
      panel.scrollTop += nextOffset - anchor.offset;
    });
  }

  async function loadPage(direction: TraceDirection) {
    const current = trace();
    if (!current || paging() !== null) return;
    const earlier = direction === "backward";
    const actionCursor = earlier ? earlierActionCursor() : laterActionCursor();
    const edge = earlier ? firstStep(current.steps) : lastStep(current.steps);
    if (edge === undefined) return;
    // A wire page includes its step cursor. After the edge Step's calls are
    // complete, the next page starts beyond it, not on it again.
    const stepCursor = actionCursor === undefined ? (earlier ? edge - 1 : edge + 1) : edge;
    if (actionCursor === undefined && !(earlier ? current.has_earlier : current.has_later)) return;

    const gen = generation;
    const anchor = earlier ? captureAnchor() : null;
    setPaging(earlier ? "earlier" : "later");
    setPageError(false);
    try {
      const next = await props.commands.command("run_trace", {
        run: props.run,
        step_cursor: stepCursor,
        ...(actionCursor === undefined ? {} : { action_cursor: actionCursor }),
        direction,
        limit: PAGE_SIZE,
      });
      if (gen !== generation) return;
      setTrace((known) => (known ? mergeTrace(known, next, direction) : next));
      if (earlier) setEarlierActionCursor(next.next_action_cursor);
      else setLaterActionCursor(next.next_action_cursor);
      if (earlier) restoreAnchor(anchor);
    } catch {
      if (gen === generation) setPageError(true);
    } finally {
      if (gen === generation) setPaging(null);
    }
  }

  const run = () => trace()?.run;
  const canLoadEarlier = () => trace()?.has_earlier === true || earlierActionCursor() !== undefined;
  const canLoadLater = () => trace()?.has_later === true || laterActionCursor() !== undefined;

  const meta = (): string[] => {
    const current = run();
    if (!current) return [];
    const parts = [runStatusLabel(current.status)];
    const model = current.model?.trim();
    const thinking = current.thinking;
    const thinkingLabel = thinking ? t(`level.${thinking}`) : null;
    if (model && thinkingLabel) {
      parts.push(`${model} · ${thinkingLabel}`);
    } else if (model) {
      parts.push(model);
    } else if (thinkingLabel) {
      parts.push(thinkingLabel);
    }
    parts.push(durationLabel(current.duration_ms));
    parts.push(tokenCount(current.total_tokens));
    if (
      current.cost_micro_usd !== undefined &&
      (current.cost_micro_usd > 0 ||
        (current.unpriced_calls ?? 0) > 0 ||
        current.provider_scope !== undefined)
    ) {
      parts.push(formatRunCost(current.cost_micro_usd, current.unpriced_calls ?? 0));
    }
    return parts;
  };

  onSettled(() => {
    back?.focus();
    const remove = openShortcutLayer({ id: "run-details", close: props.onClose });
    // `.main` is the reader's parent; its other children are the covered Chat
    // and panels. The Roster is outside `.main` and stays reachable.
    // Mark every covered sibling on the way up to `.main`: the Page viewer is
    // nested in the Chat pane, so the Computer panel beside that pane is
    // covered too. The Roster is outside `.main` and stays reachable.
    const main = root?.closest(".main");
    const covered: Element[] = [];
    let node: Element | null = root ?? null;
    while (node) {
      const parent = node.parentElement;
      if (!parent) break;
      for (const sibling of [...parent.children]) {
        if (sibling !== node) covered.push(sibling);
      }
      if (parent === main) break;
      node = parent;
    }
    for (const element of covered) element.setAttribute("inert", "");
    return () => {
      remove();
      for (const element of covered) element.removeAttribute("inert");
    };
  });
  // A phone sheet is modal; the desktop reader covers only `.main`, so the
  // Roster beside it keeps the keyboard.
  const modal = createNarrowViewport();
  createEffect(
    () => modal(),
    (narrow) => {
      if (!narrow) return;
      return holdFocusIn({ panel: () => root, fallback: () => back });
    },
  );
  // Returning from a Subagent run remounts this reader: the child row that
  // held focus is gone, so the stable Back control takes it back.
  let shownRun: string | undefined;
  createEffect(
    () => props.run,
    (run) => {
      if (shownRun !== undefined && run !== shownRun) {
        queueMicrotask(() => {
          if (!root || root.contains(document.activeElement)) return;
          back?.focus();
        });
      }
      shownRun = run;
    },
  );
  onCleanup(() => {
    generation += 1;
  });

  return (
    <div
      class="run-details"
      ref={root}
      role="dialog"
      aria-modal={modal() ? "true" : undefined}
      aria-labelledby={titleId}
      data-run-details={props.run}
    >
      <PageHeader
        class="run-details__head"
        measure="read"
        backClass="run-details__back"
        backDataAttr="data-run-details-back"
        backLabel={t("common.back")}
        backRef={(element) => {
          back = element;
        }}
        onBack={props.onClose}
        title={t("runDetails.title")}
        titleId={titleId}
        titleClass="run-details__title"
        sub={
          <Show when={meta().length > 0}>
            <span class="run-details__meta">
              <For each={meta()}>
                {(part, index) => (
                  <>
                    <Show when={index() > 0}>
                      <span class="run-details__dot" aria-hidden="true">
                        ·
                      </span>
                    </Show>
                    <span>{part}</span>
                  </>
                )}
              </For>
            </span>
          </Show>
        }
      />

      <div class="run-details__body" ref={body}>
        <div class="run-details__column">
          <Show
            when={!loading()}
            fallback={
              <p class="run-details__state" role="status">
                {t("common.loading")}
              </p>
            }
          >
            <Show
              when={trace()}
              fallback={
                <div class="run-details__load-error" role="alert">
                  <p>{t("runDetails.loadFailed")}</p>
                  <button
                    class="run-details__retry"
                    type="button"
                    onClick={() => void loadInitial()}
                  >
                    {t("runDetails.retry")}
                  </button>
                </div>
              }
            >
              {(shown) => (
                <>
                  <Show when={(shown().subagents?.length ?? 0) > 0}>
                    <section class="run-details__subagents" aria-label={t("runDetails.subagents")}>
                      <h2 class="run-details__subagents-title">{t("runDetails.subagents")}</h2>
                      <For each={shown().subagents ?? []}>
                        {(child) => (
                          <button
                            class="run-details__subagent"
                            type="button"
                            data-run-details-subagent={child.run}
                            disabled={props.onOpenRun === undefined}
                            onClick={(event) => {
                              const trigger = event.currentTarget;
                              if (trigger instanceof HTMLElement) {
                                props.onOpenRun?.(child.run, trigger);
                              }
                            }}
                          >
                            <span
                              class={`run-details__subagent-status ${
                                child.status === "failed"
                                  ? "run-details__subagent-status--danger"
                                  : ""
                              }`}
                            >
                              {runStatusLabel(child.status)}
                            </span>
                            <span class="run-details__subagent-time">
                              {child.started_at ? dateTimeLabel(child.started_at) : "—"}
                            </span>
                            <span class="run-details__subagent-calls">
                              {t(
                                child.action_count === 1
                                  ? "runDetails.calls.one"
                                  : "runDetails.calls",
                                { count: child.action_count },
                              )}
                            </span>
                            <Show
                              when={child.title?.trim()}
                              fallback={<span class="run-details__subagent-id">{child.run}</span>}
                            >
                              {(title) => (
                                <span class="run-details__subagent-title">{title()}</span>
                              )}
                            </Show>
                          </button>
                        )}
                      </For>
                    </section>
                  </Show>
                  <Show when={pageError()}>
                    <p class="run-details__page-error" role="alert">
                      {t("runDetails.loadFailed")}
                    </p>
                  </Show>
                  <Show when={canLoadEarlier()}>
                    <button
                      class="run-details__page"
                      type="button"
                      disabled={paging() !== null}
                      onClick={() => void loadPage("backward")}
                    >
                      {paging() === "earlier" ? t("common.working") : t("runDetails.loadEarlier")}
                    </button>
                  </Show>
                  <Show
                    when={shown().steps.some(stepHasContent)}
                    fallback={<p class="run-details__state">{t("runDetails.empty")}</p>}
                  >
                    <ol class="run-details__steps">
                      <For each={shown().steps.filter(stepHasContent)}>
                        {(step) => (
                          <li class="run-details__step" data-step={step.step}>
                            <h2 class="run-details__step-title" data-step-title={step.step}>
                              {t("runDetails.step", { count: step.step })}
                            </h2>
                            <Show
                              when={
                                step.reasoning !== undefined || (step.usage?.reasoning ?? 0) > 0
                              }
                            >
                              <ReasoningRow
                                step={step}
                                expanded={reasoningOpen(step)}
                                detail={reasoningDetails()[step.step]}
                                loading={reasoningLoading()[step.step] ?? false}
                                error={reasoningErrors()[step.step] ?? false}
                                onToggle={() => toggleReasoning(step)}
                                onRetry={() => void loadReasoning(step)}
                              />
                            </Show>
                            <Show when={step.actions.length > 0}>
                              <ol class="run-details__actions">
                                <For each={step.actions}>
                                  {(action) => (
                                    <ActionRow
                                      action={action}
                                      actionRun={shown().run.run}
                                      computer={
                                        action.computer && action.computer !== props.homeComputer
                                          ? computerNameOf(
                                              action.computer,
                                              props.computers,
                                              props.computerNames,
                                            )
                                          : null
                                      }
                                      expanded={actionOpen(action)}
                                      detail={actionDetails()[action.action]}
                                      loading={actionLoading()[action.action] ?? false}
                                      error={actionErrors()[action.action] ?? false}
                                      onToggle={() => toggleAction(action)}
                                      onRetry={() => void loadAction(action)}
                                      onImage={(src, name) => setLightbox({ src, name })}
                                    />
                                  )}
                                </For>
                              </ol>
                            </Show>
                          </li>
                        )}
                      </For>
                    </ol>
                  </Show>
                  <Show when={canLoadLater()}>
                    <button
                      class="run-details__page"
                      type="button"
                      disabled={paging() !== null}
                      onClick={() => void loadPage("forward")}
                    >
                      {paging() === "later" ? t("common.working") : t("runDetails.loadLater")}
                    </button>
                  </Show>
                  <Show when={shown().run.error}>
                    {(error) => (
                      <>
                        <p class="run-details__run-error" role="alert">
                          <span class="run-details__run-error-label">{t("runDetails.failed")}</span>
                          {error()}
                        </p>
                        <Show
                          when={
                            props.onOpenSettingsModels !== undefined &&
                            failureLooksLikeModel(error())
                          }
                        >
                          <button
                            class="btn btn--quiet"
                            type="button"
                            onClick={() => props.onOpenSettingsModels?.()}
                          >
                            {t("runDetails.openModels")}
                          </button>
                        </Show>
                      </>
                    )}
                  </Show>
                </>
              )}
            </Show>
          </Show>
        </div>
      </div>

      <Show when={lightbox()}>
        {(image) => (
          <FileLightbox
            id={null}
            src={image().src}
            name={image().name}
            onClose={() => setLightbox(null)}
          />
        )}
      </Show>
    </div>
  );
}
