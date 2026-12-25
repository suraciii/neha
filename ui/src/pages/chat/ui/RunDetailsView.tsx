// One Run as a quiet card over the mounted Chat: its status, reasoning, and
// merged tool calls. Every Step starts folded and its large fields arrive only
// when the reader opens that row.

import {
  createEffect,
  createMemo,
  createSignal,
  createUniqueId,
  For,
  onCleanup,
  Show,
} from "solid-js";
import { FileLightbox } from "@/entities/file";
import UsageCounts from "@/entities/usage";
import type {
  ActionDetail,
  Commands,
  Computer,
  ProviderScope,
  RunStatus,
  RunTrace,
  RunTraceResult,
  StepReasoningDetail,
  TraceAction,
  TraceDirection,
  TraceStep,
  WebActivityRecord,
} from "@/shared/api";
import { t } from "@/shared/i18n";
import {
  type BackgroundProcessItem,
  computerNameOf,
  hasReadableConversation,
  sessionsOf,
} from "@/shared/lib/computers";
import { failureLooksLikeModel, failureLooksLikeQueueExhausted } from "@/shared/lib/errors";
import { dateTimeLabel, durationLabel, escapeControls, tokenCount } from "@/shared/lib/format";
import {
  actionSummary,
  toolDisplayName,
  webActionSources,
  webActivitiesOf,
  webActivityTarget,
  webSourcesOf,
} from "@/shared/lib/tools";
import { formatRunCost } from "@/shared/lib/usage";
import Button from "@/shared/ui/Button";
import CodeBlock from "@/shared/ui/CodeBlock";
import DialogShell from "@/shared/ui/DialogShell";
import Disclosure from "@/shared/ui/Disclosure";
import Icon from "@/shared/ui/Icon";
import IconButton from "@/shared/ui/IconButton";
import RunStatusMark, { type RunMarkStatus } from "@/shared/ui/RunStatusMark";
import { LoadingState } from "@/shared/ui/Spinner";
import WebSources from "@/shared/ui/WebSources";
import { CodingConversationView, ViewConversationButton } from "@/widgets/background-processes";
import { localizeResultHint, localizeScreenActFallback } from "../model/actionIntent";
import "./RunDetailsView.css";

interface RunDetailsViewProps {
  run: string;
  // The action a live row asked to land on. Absent when the reader opens the
  // Run from its start.
  focusAction?: string | null;
  commands: Commands;
  // Dismisses the whole card. Escape, the scrim, and Close all take this path.
  onClose: () => void;
  // Returns from a child Run to the parent card; absent when this is the root.
  onBack?: () => void;
  hasParent?: boolean;
  // The parent card's body scroll recorded before a child Run opened over it.
  initialScrollTop?: number | null;
  onOpenRun?: (run: string, trigger: HTMLElement, focusAction?: string) => void;
  // Opens Settings → Models. A Run that failed on a Model or Provider uses it
  // to reach the place its Provider is repaired.
  onOpenSettingsModels?: (model?: string, scope?: ProviderScope) => void;
  // The Bots the Space knows, so the meta line names the Bot that ran it.
  bots?: { id: string; name: string }[];
  // The Computers the Chat knows, so each Action row names the machine it ran
  // on. Without one of these sources no row gains a label: an older page keeps
  // the reader it had.
  computers?: Computer[];
  computerNames?: Record<string, string>;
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
  step: number;
  // Show the call's Step only inside its opened details: a reader looking at
  // one call still knows where it sits, while the flow keeps no numbered heads.
  showStep: boolean;
  // The name of the Computer the action ran on, when it ran on one. The list
  // prints the name once above a contiguous group; each call keeps its own
  // Computer for assistive technology.
  computer?: string | null;
  expanded: boolean;
  detail?: ActionDetail;
  loading: boolean;
  error: boolean;
  onToggle: () => void;
  onRetry: () => void;
  onImage: (src: string, name: string) => void;
  commands: Commands;
  onOpenConversation: (target: ProcessConversationTarget) => void;
}

interface ProcessConversationTarget {
  computer: string;
  sessionId: string;
  item: BackgroundProcessItem;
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

function actionStatusLabel(action: TraceAction): string {
  if (action.in_progress === true) return t("runDetails.status.running");
  if (action.status === "succeeded") return t("runDetails.status.succeeded");
  if (action.status === "failed") return t("runDetails.status.failed");
  if (action.status === "timed_out") return t("runDetails.status.timed_out");
  return t("runDetails.status.unknown");
}

// The shape beside the status word: a call in flight moves, the ended calls
// keep their outcome shape, and an unreadable record stays one quiet dot.
function actionMarkStatus(action: TraceAction): RunMarkStatus {
  if (action.in_progress === true) return "running";
  if (action.status === "succeeded") return "succeeded";
  if (action.status === "failed") return "failed";
  if (action.status === "timed_out") return "timed_out";
  return "unknown";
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

function findAction(trace: RunTraceResult, action: string): TraceAction | undefined {
  for (const step of trace.steps) {
    for (const candidate of step.actions) {
      if (candidate.action === action) return candidate;
    }
  }
  return undefined;
}

// A closing Step that only wrote the reply's text holds no call and no
// reasoning; a Space that still sends one keeps its row out of the reader.
function stepHasContent(step: TraceStep): boolean {
  return (
    step.actions.length > 0 ||
    (step.web_activities?.length ?? 0) > 0 ||
    step.reasoning !== undefined ||
    (step.usage?.reasoning ?? 0) > 0
  );
}

type ActionOrderRequest = Pick<RunTrace, "step_cursor" | "action_cursor">;

function actionOrderKey(step: number, action: string): string {
  return `${step}\u0000${action}`;
}

// Records where each loaded call sits inside its Step. A page that re-reads a
// Step from the other edge can overlap calls the trace already holds; the
// ordinal lets the merge put both slices back in the server's order.
function recordActionOrder(
  order: Map<string, number>,
  result: RunTraceResult,
  direction: TraceDirection,
  request: ActionOrderRequest,
): void {
  for (const step of result.steps) {
    if (step.actions.length === 0) continue;
    let start: number;
    if (direction === "forward") {
      start =
        request.step_cursor !== undefined && step.step === request.step_cursor
          ? (request.action_cursor ?? 0)
          : 0;
    } else if (request.action_cursor !== undefined && step.step === request.step_cursor) {
      start = Math.max(0, request.action_cursor - step.actions.length);
    } else {
      // A backward page that cuts a Step keeps its newest calls, so the Step's
      // omitted count is where the loaded slice begins.
      start = step.omitted_actions;
    }
    step.actions.forEach((entry, offset) => {
      const key = actionOrderKey(step.step, entry.action);
      if (!order.has(key)) order.set(key, start + offset);
    });
  }
}

// A page may repeat the Step whose action cursor it continued. Keep one Step,
// put its calls in chronological order, and count only the calls neither page
// loaded as omitted.
function mergeSteps(
  current: TraceStep[],
  incoming: TraceStep[],
  direction: TraceDirection,
  order: ReadonlyMap<string, number>,
): TraceStep[] {
  const merged = new Map<number, TraceStep>();
  for (const step of current) merged.set(step.step, step);
  for (const step of incoming) {
    const existing = merged.get(step.step);
    if (!existing) {
      merged.set(step.step, step);
      continue;
    }
    const deduped =
      direction === "backward"
        ? uniqueActions([...step.actions, ...existing.actions])
        : uniqueActions([...existing.actions, ...step.actions]);
    const allOrdered =
      order.size > 0 &&
      deduped.every((entry) => order.has(actionOrderKey(step.step, entry.action)));
    const actions = allOrdered
      ? [...deduped].sort(
          (left, right) =>
            (order.get(actionOrderKey(step.step, left.action)) ?? 0) -
            (order.get(actionOrderKey(step.step, right.action)) ?? 0),
        )
      : deduped;
    // The Step's full call count is knowable from either page: the calls the
    // page included plus those it omitted. A merged Step omits only the calls
    // neither side loaded.
    const total = Math.max(
      existing.actions.length + existing.omitted_actions,
      step.actions.length + step.omitted_actions,
    );
    merged.set(step.step, {
      ...existing,
      actions,
      omitted_actions: Math.max(0, total - actions.length),
      usage: step.usage ?? existing.usage,
      reasoning: step.reasoning ?? existing.reasoning,
      ...(step.web_activities !== undefined && step.web_activities.length > 0
        ? { web_activities: step.web_activities }
        : {}),
    });
  }
  return [...merged.values()].sort((left, right) => left.step - right.step);
}

function mergeTrace(
  current: RunTraceResult,
  incoming: RunTraceResult,
  direction: TraceDirection,
  order: ReadonlyMap<string, number>,
): RunTraceResult {
  // A page read toward one edge still reports work on the other edge. That
  // work is already loaded, so only the edge the page extended decides its
  // button; otherwise the two buttons recreate each other forever.
  return {
    ...incoming,
    steps: mergeSteps(current.steps, incoming.steps, direction, order),
    has_earlier: direction === "backward" ? incoming.has_earlier : current.has_earlier,
    has_later:
      direction === "forward"
        ? incoming.has_later || incoming.next_action_cursor !== undefined
        : current.has_later,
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

// A `process_start` answer names the Computer session it opened. Only a whole
// JSON object names that session; a truncated or plain-text answer offers no
// conversation to open.
function processStartSession(output: string): string | null {
  try {
    const parsed: unknown = JSON.parse(output);
    if (parsed === null || typeof parsed !== "object") return null;
    const session = (parsed as { session?: unknown }).session;
    return typeof session === "string" && session.trim() !== "" ? session.trim() : null;
  } catch {
    return null;
  }
}

// One call's readable line: the tool's name, its human summary, and a short
// result cue, with the duplicate shapes an older Space wrote folded away.
function actionHeadline(action: TraceAction): {
  lead: string | null;
  body: string | null;
  hint: string | null;
} {
  const external = action.server != null;
  const tool = toolDisplayName(action.tool, external);
  const raw = action.summary?.trim() ?? "";
  const summary = actionSummary(action.tool, raw, external).trim();
  const displaySummary = localizeScreenActFallback(action.tool, summary, external) ?? summary;
  let lead: string | null = null;
  let body: string | null = null;
  if (displaySummary === "" || displaySummary === tool || displaySummary === action.tool) {
    lead = tool;
  } else if (external) {
    // An MCP summary already names its server and tool; prefixing the tool
    // again would repeat the same call.
    body = displaySummary;
  } else if (displaySummary.startsWith(`${tool}:`) || displaySummary.startsWith(`${tool}：`)) {
    // A localized summary shape uses the catalog's colon (`终端命令：…`) while
    // an English or older one keeps ASCII `:`.
    lead = tool;
    body = displaySummary.slice(tool.length + 1).trim() || null;
  } else if (
    displaySummary === t("tool.summary.computer", { tool }) ||
    displaySummary.startsWith(`${tool} `)
  ) {
    body = displaySummary;
  } else {
    lead = tool;
    body = displaySummary;
  }
  const rawHint = action.result_hint?.trim() ?? "";
  const displayHint = rawHint === "" ? null : localizeResultHint(rawHint);
  const hint =
    displayHint !== null &&
    !displaySummary.includes(rawHint) &&
    !raw.includes(rawHint) &&
    !displaySummary.includes(displayHint) &&
    !raw.includes(displayHint)
      ? escapeControls(displayHint)
      : null;
  return { lead, body, hint };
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
    <>
      <Button
        variant="ghost"
        class="run-details__toggle run-details__toggle--reasoning"
        ariaExpanded={props.expanded}
        onClick={props.onToggle}
      >
        <span class="run-details__toggle-label">{t("runDetails.reasoning")}</span>
        <span class="run-details__preview">{preview()}</span>
        <Icon name="chevron-down" size="sm" class="run-details__chev" />
      </Button>
      <Show when={props.expanded}>
        <div class="run-details__reasoning-body">
          <Show
            when={provided()}
            fallback={
              <p class="run-details__missing" role="note">
                {t("runDetails.reasoningMissing")}
              </p>
            }
          >
            <Show
              when={reasoningText(props.step, props.detail) !== undefined}
              fallback={
                <Show
                  when={props.error}
                  fallback={<LoadingState class="run-details__state" label={t("common.loading")} />}
                >
                  <div class="run-details__detail-error" role="alert">
                    <span>{t("runDetails.loadFailed")}</span>
                    <Button
                      variant="ghost"
                      class="run-details__retry"
                      disabled={props.loading}
                      onClick={props.onRetry}
                    >
                      {t("runDetails.retry")}
                    </Button>
                  </div>
                </Show>
              }
            >
              <p class="run-details__prose">{reasoningText(props.step, props.detail)}</p>
            </Show>
          </Show>
          <Show when={omitted() > 0}>
            <p class="run-details__omitted">
              {t("runDetails.reasoningOmitted", { bytes: formatBytes(omitted()) })}
            </p>
          </Show>
        </div>
      </Show>
    </>
  );
}

function ActionRow(props: ActionRowProps) {
  const action = () => props.action;
  const headline = () => actionHeadline(action());
  const detail = () => props.detail;
  const needsDetail = () => !action().arguments.inlined || !action().output.inlined;
  const output = () => detail()?.output ?? action().output.text ?? "";
  const exitCode = () => detail()?.exit_code ?? action().exit_code;
  const truncated = () => detail()?.truncated ?? action().truncated;
  const omitted = () => detail()?.omitted_bytes ?? action().omitted_bytes;
  const statusClass = () => {
    if (action().in_progress === true) return "";
    const status = action().status;
    return status === "failed" || status === "timed_out" ? "run-details__status--danger" : "";
  };
  // The links a finished built-in web tool left behind: a search's result list
  // or the page a fetch read. An MCP tool that borrows the name carries none.
  const webSources = () => webActionSources(action().tool, action().server, output());
  const [conversationItem, setConversationItem] = createSignal<BackgroundProcessItem | null>(null);
  let conversationGeneration = 0;

  const processStartSessionId = () => {
    if (action().tool !== "process_start") return null;
    const computer = action().computer?.trim() ?? "";
    if (computer === "") return null;
    const loaded = detail();
    if (loaded !== undefined) {
      if (loaded.tool !== "process_start" || loaded.truncated || loaded.omitted_bytes > 0) {
        return null;
      }
      return processStartSession(loaded.output);
    }
    // A short answer stays inlined in the trace, so its detail row is never
    // fetched. The same session then comes straight from the trace's output.
    if (!action().output.inlined || action().truncated || action().omitted_bytes > 0) return null;
    return processStartSession(action().output.text ?? "");
  };

  // An expanded coding `process_start` matches its session against the
  // Computer's current sessions. A missing or offline answer keeps the row
  // quiet: no button, no error, nothing to retry here.
  createEffect(
    () => ({
      open: props.expanded,
      computer: action().computer?.trim() ?? "",
      sessionId: processStartSessionId(),
    }),
    ({ open, computer, sessionId }) => {
      const gen = ++conversationGeneration;
      if (!open || computer === "" || sessionId === null) {
        setConversationItem(null);
        return;
      }
      void props.commands
        .command("background_process_list", { computer })
        .then((answer) => {
          if (gen !== conversationGeneration) return;
          const match =
            sessionsOf(answer).find(
              (item) => item.session_id === sessionId && hasReadableConversation(item),
            ) ?? null;
          setConversationItem(match);
        })
        .catch(() => {
          if (gen === conversationGeneration) setConversationItem(null);
        });
    },
  );
  onCleanup(() => {
    conversationGeneration += 1;
  });

  return (
    <li class="run-details__action" data-action={action().action}>
      <Button
        variant="ghost"
        class="run-details__toggle run-details__toggle--action"
        ariaExpanded={props.expanded}
        onClick={props.onToggle}
      >
        <RunStatusMark status={actionMarkStatus(action())} class="run-details__action-mark" />
        <span class="run-details__action-main">
          <span class="run-details__action-text">
            <Show when={headline().lead}>
              {(lead) => <span class="run-details__tool">{lead()}</span>}
            </Show>
            <Show when={headline().body}>
              {(body) => (
                <>
                  <Show when={headline().lead}>
                    <span class="run-details__dot" aria-hidden="true">
                      ·
                    </span>
                  </Show>
                  <span class="run-details__summary">{body()}</span>
                </>
              )}
            </Show>
            <Show when={headline().hint}>
              {(hint) => (
                <>
                  <Show when={headline().lead || headline().body}>
                    <span class="run-details__dot" aria-hidden="true">
                      ·
                    </span>
                  </Show>
                  <span class="run-details__hint">{hint()}</span>
                </>
              )}
            </Show>
          </span>
        </span>
        {/* The visible group heading above the list names the machine once;
            each call keeps that fact in its accessible name. */}
        <Show when={props.computer}>
          {(computer) => (
            <span class="run-details__computer-sr sr-only">
              {t("runDetails.computerGroup", { computer: computer() })}
            </span>
          )}
        </Show>
        <span class={`run-details__status ${statusClass()}`}>{actionStatusLabel(action())}</span>
        <Icon name="chevron-down" size="sm" class="run-details__chev" />
      </Button>
      <Show when={props.expanded}>
        <div class="run-details__action-body">
          <Show when={conversationItem()}>
            {(target) => (
              <div class="run-details__action-head">
                <ViewConversationButton
                  onClick={() =>
                    props.onOpenConversation({
                      computer: target().computer,
                      sessionId: target().session_id,
                      item: target(),
                    })
                  }
                />
              </div>
            )}
          </Show>
          <Show when={props.showStep}>
            <p class="run-details__step-note">{t("runDetails.step", { count: props.step })}</p>
          </Show>
          <Show
            when={!needsDetail() || detail() !== undefined}
            fallback={
              <Show
                when={props.error}
                fallback={<LoadingState class="run-details__state" label={t("common.loading")} />}
              >
                <div class="run-details__detail-error" role="alert">
                  <span>{t("runDetails.actionError")}</span>
                  <Button
                    variant="ghost"
                    class="run-details__retry"
                    disabled={props.loading}
                    onClick={props.onRetry}
                  >
                    {t("runDetails.retry")}
                  </Button>
                </div>
              </Show>
            }
          >
            <section class="run-details__field" aria-label={t("runDetails.input")}>
              <CodeBlock
                code={argumentText(action(), detail())}
                label={t("runDetails.input")}
                wrap
                copyLabel={t("runDetails.copyInput")}
                copiedLabel={t("chat.markdown.copied")}
                failedLabel={t("chat.message.copyFailed")}
              />
            </section>
            <section class="run-details__field" aria-label={t("runDetails.output")}>
              <CodeBlock
                code={output()}
                label={t("runDetails.output")}
                wrap
                copyLabel={t("chat.processes.copyOutput")}
                copiedLabel={t("chat.markdown.copied")}
                failedLabel={t("chat.message.copyFailed")}
              />
              <Show when={exitCode() !== undefined && exitCode() !== 0}>
                <p class="run-details__exit">{t("runDetails.exit", { code: exitCode() ?? 0 })}</p>
              </Show>
              <Show when={truncated() || omitted() > 0}>
                <p class="run-details__omitted">
                  {omitted() > 0
                    ? t("runDetails.truncated", { bytes: formatBytes(omitted()) })
                    : t("runDetails.truncatedNoBytes")}
                </p>
              </Show>
            </section>
            <Show when={webSources().length > 0}>
              <section class="run-details__field" aria-label={t("chat.activity.sources")}>
                <span class="run-details__field-label">{t("chat.activity.sources")}</span>
                <WebSources sources={webSources()} detail />
              </section>
            </Show>
            <Show when={detail()?.error ?? action().error}>
              {(error) => (
                <p class="run-details__action-error">
                  {failureLooksLikeQueueExhausted(error())
                    ? t("chat.activity.queueExhausted")
                    : error()}
                </p>
              )}
            </Show>
            <Show when={action().image !== undefined}>
              {(_) => (
                <Button
                  variant="ghost"
                  class="run-details__image"
                  ariaLabel={t("runDetails.image")}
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
                </Button>
              )}
            </Show>
          </Show>
        </div>
      </Show>
    </li>
  );
}

// One native web search or page read a Step's Model ran inside its reply. The
// record is not a tool call, so the row names the built-in tool it stood in
// for and folds its sources without a status mark or a Computer group.
function WebActivityRow(props: { activity: WebActivityRecord }) {
  const activity = () => props.activity;
  const sources = () => webSourcesOf(activity().sources);
  const tool = () => (activity().kind === "search" ? t("tool.webSearch") : t("tool.webFetch"));
  const target = () => webActivityTarget(activity());
  const count = () =>
    t(sources().length === 1 ? "chat.activity.hint.sources.one" : "chat.activity.hint.sources", {
      count: sources().length,
    });
  const head = () => (
    <span class="run-details__web-head">
      <Icon
        name={activity().kind === "search" ? "search" : "globe"}
        size="sm"
        class="run-details__web-icon"
      />
      <span class="run-details__web-text">
        <span class="run-details__web-tool">{tool()}</span>
        <Show when={target()}>
          {(value) => (
            <>
              <span class="run-details__dot" aria-hidden="true">
                ·
              </span>
              <span class="run-details__web-target">{value()}</span>
            </>
          )}
        </Show>
      </span>
      <Show when={sources().length > 0}>
        <span class="run-details__web-count">{count()}</span>
      </Show>
    </span>
  );
  return (
    <li class="run-details__web" data-web-activity={activity().kind}>
      <Show
        when={sources().length > 0}
        fallback={<div class="run-details__web-static">{head()}</div>}
      >
        <Disclosure class="run-details__web-fold" summary={head()}>
          <div class="run-details__web-body">
            <WebSources sources={sources()} detail />
          </div>
        </Disclosure>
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
  const [stopping, setStopping] = createSignal(false);
  const [stopError, setStopError] = createSignal(false);
  const [conversation, setConversation] = createSignal<ProcessConversationTarget | null>(null);

  let body: HTMLDivElement | undefined;
  let restoredScroll = false;
  let backButton: HTMLButtonElement | undefined;
  let closeButton: HTMLButtonElement | undefined;
  let generation = 0;
  const reasoningPending = new Set<number>();
  const actionPending = new Set<string>();
  const actionOrder = new Map<string, number>();
  // The last loaded Step whose newer calls may still be unloaded: a backward
  // tail that cut the Step leaves omitted_actions > 0, so the next forward
  // read starts from that Step instead of jumping past it.
  let laterProbeStep: number | null = null;
  // The Step a forward action cursor continues inside.
  let laterCursorStep: number | null = null;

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
    setStopping(false);
    setStopError(false);
    setConversation(null);
    reasoningPending.clear();
    actionPending.clear();
    actionOrder.clear();
    laterProbeStep = null;
    laterCursorStep = null;
  }

  // A live row that asked for one action: read back as far as the action
  // lives, open it, fetch its details, and bring it into view once.
  async function locateFocus(gen: number, focus: string, initial: RunTraceResult) {
    let current = initial;
    let earlierCursor = initial.next_action_cursor;
    const seen = new Set<string>();
    while (findAction(current, focus) === undefined) {
      if (gen !== generation) return;
      const edge = firstStep(current.steps);
      if (edge === undefined) break;
      if (earlierCursor === undefined && !current.has_earlier) break;
      const stepCursor = earlierCursor === undefined ? edge - 1 : edge;
      const key = `${stepCursor}:${earlierCursor ?? ""}`;
      if (seen.has(key)) break;
      seen.add(key);
      const requestActionCursor = earlierCursor;
      setPaging("earlier");
      try {
        const next = await props.commands.command("run_trace", {
          run: props.run,
          step_cursor: stepCursor,
          ...(requestActionCursor === undefined ? {} : { action_cursor: requestActionCursor }),
          direction: "backward",
          limit: PAGE_SIZE,
        });
        if (gen !== generation) return;
        recordActionOrder(actionOrder, next, "backward", {
          step_cursor: stepCursor,
          ...(requestActionCursor === undefined ? {} : { action_cursor: requestActionCursor }),
        });
        current = mergeTrace(current, next, "backward", actionOrder);
        earlierCursor = next.next_action_cursor;
        setTrace(current);
        setEarlierActionCursor(next.next_action_cursor);
      } catch {
        if (gen === generation) setPageError(true);
        break;
      } finally {
        if (gen === generation) setPaging(null);
      }
    }
    if (gen !== generation) return;
    const found = findAction(current, focus);
    if (found === undefined) return;
    setActionExpanded((expanded) => ({ ...expanded, [focus]: true }));
    void loadAction(found);
    queueMicrotask(() => {
      if (gen !== generation) return;
      const row = [...(body?.querySelectorAll<HTMLElement>("[data-action]") ?? [])].find(
        (element) => element.dataset.action === focus,
      );
      if (!row) return;
      if (typeof row.scrollIntoView === "function") row.scrollIntoView({ block: "nearest" });
      else if (body) body.scrollTop = Math.max(0, row.offsetTop - body.offsetTop);
    });
  }

  async function loadInitial(run = props.run, focus = props.focusAction?.trim() || null) {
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
      recordActionOrder(actionOrder, next, "backward", {});
      setTrace(next);
      setEarlierActionCursor(next.next_action_cursor);
      setLaterActionCursor(undefined);
      laterCursorStep = null;
      const edgeStep = next.steps.reduce<TraceStep | undefined>(
        (last, item) => (last === undefined || item.step > last.step ? item : last),
        undefined,
      );
      laterProbeStep =
        next.has_later && edgeStep !== undefined && edgeStep.omitted_actions > 0
          ? edgeStep.step
          : null;
      if (focus !== null) await locateFocus(gen, focus, next);
    } catch {
      if (gen !== generation) return;
    } finally {
      if (gen === generation) setLoading(false);
    }
  }

  createEffect(
    () => ({
      run: props.run,
      focusAction: props.focusAction?.trim() || null,
      commands: props.commands,
    }),
    ({ run, focusAction }) => {
      void loadInitial(run, focusAction);
    },
  );

  // Stepping back from a child Run remounts this card: put the body back where
  // the reader left it once the parent trace has rendered.
  createEffect(
    () => ({
      ready: !loading() && trace() !== null,
      target: props.initialScrollTop ?? null,
    }),
    ({ ready, target }) => {
      if (restoredScroll || !ready || target === null) return;
      restoredScroll = true;
      queueMicrotask(() => {
        if (!body?.isConnected) return;
        body.scrollTop = Math.max(0, target);
      });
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

  function reasoningOpen(step: TraceStep): boolean {
    return reasoningExpanded()[step.step] ?? false;
  }

  function actionOpen(action: TraceAction): boolean {
    return actionExpanded()[action.action] ?? false;
  }

  function toggleReasoning(step: TraceStep) {
    const open = !reasoningOpen(step);
    setReasoningExpanded((current) => ({ ...current, [step.step]: open }));
    if (open && step.reasoning?.provided === true) void loadReasoning(step);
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
    // on a Step's separator or on an action, whichever is the first on screen.
    const candidates = [
      ...panel.querySelectorAll<HTMLElement>("[data-action], .run-details__step-sep"),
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
    const edge = earlier ? firstStep(current.steps) : lastStep(current.steps);
    if (edge === undefined) return;
    let stepCursor: number;
    let actionCursor: number | undefined;
    if (earlier) {
      actionCursor = earlierActionCursor();
      if (actionCursor === undefined && !current.has_earlier) return;
      // A wire page includes its step cursor. After the edge Step's calls are
      // complete, the next page starts beyond it, not on it again.
      stepCursor = actionCursor === undefined ? edge - 1 : edge;
    } else {
      const laterCursor = laterActionCursor();
      if (laterCursor !== undefined) {
        actionCursor = laterCursor;
        stepCursor = laterCursorStep ?? edge;
      } else if (laterProbeStep !== null && current.has_later) {
        // A backward tail that cut the newest Step still has newer calls in
        // that Step: read it from its first call before moving past it.
        stepCursor = laterProbeStep;
      } else {
        if (!current.has_later) return;
        stepCursor = edge + 1;
      }
    }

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
      recordActionOrder(actionOrder, next, direction, {
        step_cursor: stepCursor,
        ...(actionCursor === undefined ? {} : { action_cursor: actionCursor }),
      });
      setTrace((known) => (known ? mergeTrace(known, next, direction, actionOrder) : next));
      if (earlier) {
        setEarlierActionCursor(next.next_action_cursor);
        restoreAnchor(anchor);
      } else if (next.next_action_cursor !== undefined) {
        setLaterActionCursor(next.next_action_cursor);
        laterCursorStep = lastStep(next.steps) ?? stepCursor;
        laterProbeStep = null;
      } else {
        setLaterActionCursor(undefined);
        laterCursorStep = null;
        laterProbeStep = null;
      }
    } catch {
      if (gen === generation) setPageError(true);
    } finally {
      if (gen === generation) setPaging(null);
    }
  }

  async function stopRun() {
    if (stopping()) return;
    const run = props.run;
    const gen = generation;
    setStopping(true);
    setStopError(false);
    try {
      const answer = await props.commands.command("run_stop", { run });
      if (gen !== generation) return;
      setTrace((current) =>
        current ? { ...current, run: { ...current.run, status: answer.status } } : current,
      );
    } catch {
      if (gen === generation) setStopError(true);
    } finally {
      if (gen === generation) setStopping(false);
    }
  }

  const run = () => trace()?.run;
  const usage = () => trace()?.usage ?? null;
  const contentSteps = () => (trace()?.steps ?? []).filter(stepHasContent);
  const runActive = () => {
    const status = run()?.status;
    return status === "running" || status === "waiting" || status === "queued";
  };
  const canLoadEarlier = () => trace()?.has_earlier === true || earlierActionCursor() !== undefined;
  const canLoadLater = () => trace()?.has_later === true || laterActionCursor() !== undefined;

  const botName = (): string | null => {
    const current = run();
    if (!current) return null;
    const known = props.bots?.find((bot) => bot.id === current.bot);
    const name = known?.name.trim() ?? "";
    return name === "" ? null : name;
  };

  // The meta line names who and when; the Model and usage facts live in their
  // own fold below the timeline.
  const metaParts = (): string[] => {
    const current = run();
    if (!current) return [];
    const parts: string[] = [];
    const name = botName();
    if (name !== null) parts.push(name);
    const started = current.started_at?.trim() ?? "";
    if (started !== "") parts.push(t("runDetails.started", { time: dateTimeLabel(started) }));
    if (current.duration_ms !== undefined && current.duration_ms !== null) {
      parts.push(durationLabel(current.duration_ms));
    }
    return parts;
  };

  // The Computer one call ran on, named the way the Chat names it. A call that
  // recorded no Computer (an MCP tool or a record operation) belongs to no
  // machine group.
  const actionComputer = (action: TraceAction): { id: string; name: string } | null => {
    const id = action.computer?.trim() ?? "";
    if (id === "") return null;
    const name = computerNameOf(id, props.computers, props.computerNames);
    return name === null || name === "" ? null : { id, name };
  };

  // Contiguous calls on one Computer share one heading. The map remembers
  // whether an action opens a group and which group it belongs to; a call on
  // another machine, or one on none, closes the group and the next call on
  // that machine opens a fresh one.
  const computerGroups = createMemo(() => {
    const groups = new Map<string, { id: string; name: string; starts: boolean }>();
    let previous: string | null = null;
    let current = { id: "", name: "" };
    for (const step of contentSteps()) {
      for (const action of step.actions) {
        const computer = actionComputer(action);
        if (computer === null) {
          previous = null;
          continue;
        }
        if (computer.id !== previous) {
          previous = computer.id;
          current = { id: computer.id, name: computer.name };
          groups.set(action.action, { ...current, starts: true });
        } else {
          groups.set(action.action, { ...current, starts: false });
        }
      }
    }
    return groups;
  });

  const costLabel = (): string | null => {
    const current = run();
    if (!current) return null;
    const cost = current.cost_micro_usd;
    if (cost === undefined) return null;
    const unpriced = current.unpriced_calls ?? 0;
    if (unpriced > 0 && cost === 0) return t("runDetails.cost.unpriced");
    if (cost > 0 || unpriced > 0 || current.provider_scope !== undefined) {
      return formatRunCost(cost, unpriced, current.provider_scope);
    }
    return null;
  };

  onCleanup(() => {
    generation += 1;
  });

  const title = () => run()?.title?.trim() || t("runDetails.title");

  return (
    <>
      <DialogShell
        class="run-details"
        layerClass="run-details-layer"
        rawBody
        hideClose
        inertSiblings
        labelledBy={titleId}
        closeLabel={t("common.close")}
        data-run-details={props.run}
        title={title()}
        initialFocus={() => (props.hasParent ? backButton : closeButton) ?? closeButton}
        headerStart={
          <Show when={props.hasParent && props.onBack}>
            <IconButton
              class="run-details__back"
              data-run-details-back
              icon="chevron-left"
              label={t("common.back")}
              ref={(element) => {
                backButton = element;
              }}
              onClick={() => props.onBack?.()}
            />
          </Show>
        }
        headerContent={() => (
          <div class="run-details__titles">
            <h2 class="run-details__title" id={titleId}>
              {title()}
            </h2>
            <Show when={run()}>
              {(current) => (
                <div class="run-details__meta">
                  <span class="run-details__meta-group run-details__meta-group--lead">
                    <span class="run-details__meta-part">
                      <RunStatusMark status={current().status} class="run-details__run-mark" />
                      <span class="run-details__meta-text">{runStatusLabel(current().status)}</span>
                    </span>
                    <For each={metaParts()}>
                      {(part) => (
                        <span class="run-details__meta-part">
                          <span class="run-details__dot" aria-hidden="true">
                            ·
                          </span>
                          <span class="run-details__meta-text">{part}</span>
                        </span>
                      )}
                    </For>
                  </span>
                </div>
              )}
            </Show>
          </div>
        )}
        headerActions={
          <div class="run-details__head-actions">
            <Show when={runActive()}>
              <IconButton
                class="run-details__stop"
                variant="soft"
                shape="circle"
                icon="stop"
                label={stopping() ? t("chat.stopping") : t("chat.stop")}
                loading={stopping()}
                disabled={stopping()}
                onClick={() => void stopRun()}
              />
            </Show>
            <IconButton
              class="run-details__close"
              data-run-details-close
              icon="x"
              label={t("common.close")}
              ref={(element) => {
                closeButton = element;
              }}
              onClick={props.onClose}
            />
          </div>
        }
        onClose={props.onClose}
      >
        <div class="run-details__head-tray" data-error={stopError() ? "true" : undefined}>
          <div class="run-details__head-tray-inner">
            <Show when={stopError()}>
              <p class="run-details__stop-error" role="alert">
                {t("runDetails.stopFailed")}
              </p>
            </Show>
          </div>
        </div>

        <div class="run-details__body" ref={body}>
          <div class="run-details__column">
            <Show
              when={!loading()}
              fallback={
                <div class="run-details__page-shell">
                  <LoadingState class="run-details__state" label={t("common.loading")} />
                </div>
              }
            >
              <Show
                when={trace()}
                fallback={
                  <div class="run-details__page-shell">
                    <div class="run-details__load-error" role="alert">
                      <p>{t("runDetails.loadFailed")}</p>
                      <Button
                        variant="ghost"
                        class="run-details__retry"
                        onClick={() => void loadInitial()}
                      >
                        {t("runDetails.retry")}
                      </Button>
                    </div>
                  </div>
                }
              >
                {(shown) => (
                  <>
                    <Show when={(shown().subagents?.length ?? 0) > 0}>
                      <section
                        class="run-details__subagents"
                        aria-label={t("runDetails.subagents")}
                      >
                        <h2 class="run-details__subagents-title">{t("runDetails.subagents")}</h2>
                        <For each={shown().subagents ?? []}>
                          {(child) => (
                            <Button
                              variant="ghost"
                              class="run-details__subagent"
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
                            </Button>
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
                      <Button
                        variant="ghost"
                        class="run-details__page"
                        disabled={paging() !== null}
                        onClick={() => void loadPage("backward")}
                      >
                        {paging() === "earlier" ? t("common.working") : t("runDetails.loadEarlier")}
                      </Button>
                    </Show>
                    <Show
                      when={contentSteps().length > 0}
                      fallback={
                        <div class="run-details__page-shell">
                          <p class="run-details__state">{t("runDetails.empty")}</p>
                        </div>
                      }
                    >
                      <ol class="run-details__steps">
                        <For each={contentSteps()}>
                          {(step) => (
                            <li class="run-details__step" data-step={step.step}>
                              <span
                                class="run-details__step-sep"
                                data-step-title={step.step}
                                aria-hidden="true"
                              />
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
                              <Show when={(step.web_activities?.length ?? 0) > 0}>
                                <ol
                                  class="run-details__web-list"
                                  aria-label={t("runDetails.webActivity")}
                                >
                                  <For each={webActivitiesOf(step.web_activities)}>
                                    {(activity) => <WebActivityRow activity={activity} />}
                                  </For>
                                </ol>
                              </Show>
                              <Show when={step.actions.length > 0}>
                                <ol class="run-details__actions">
                                  <For each={step.actions}>
                                    {(action) => {
                                      const group = () => computerGroups().get(action.action);
                                      return (
                                        <>
                                          <Show when={group()}>
                                            {(entry) => (
                                              <Show when={entry().starts}>
                                                <li
                                                  class="run-details__computer-group"
                                                  data-computer={entry().id}
                                                  role="presentation"
                                                >
                                                  <Icon name="monitor" size="sm" />
                                                  <span class="run-details__computer-heading">
                                                    {t("runDetails.computerGroup", {
                                                      computer: entry().name,
                                                    })}
                                                  </span>
                                                </li>
                                              </Show>
                                            )}
                                          </Show>
                                          <ActionRow
                                            action={action}
                                            actionRun={shown().run.run}
                                            step={step.step}
                                            showStep={contentSteps().length > 1}
                                            computer={group()?.name ?? null}
                                            expanded={actionOpen(action)}
                                            detail={actionDetails()[action.action]}
                                            loading={actionLoading()[action.action] ?? false}
                                            error={actionErrors()[action.action] ?? false}
                                            onToggle={() => toggleAction(action)}
                                            onRetry={() => void loadAction(action)}
                                            onImage={(src, name) => setLightbox({ src, name })}
                                            commands={props.commands}
                                            onOpenConversation={setConversation}
                                          />
                                        </>
                                      );
                                    }}
                                  </For>
                                </ol>
                              </Show>
                            </li>
                          )}
                        </For>
                      </ol>
                    </Show>
                    <Show when={canLoadLater()}>
                      <Button
                        variant="ghost"
                        class="run-details__page"
                        disabled={paging() !== null}
                        onClick={() => void loadPage("forward")}
                      >
                        {paging() === "later" ? t("common.working") : t("runDetails.loadLater")}
                      </Button>
                    </Show>
                    <Show when={shown().run.error}>
                      {(error) => (
                        <>
                          <p class="run-details__run-error" role="alert">
                            <span class="run-details__run-error-label">
                              {t("runDetails.failed")}
                            </span>
                            {failureLooksLikeQueueExhausted(error())
                              ? t("chat.activity.queueExhausted")
                              : error()}
                          </p>
                          <Show
                            when={
                              props.onOpenSettingsModels !== undefined &&
                              failureLooksLikeModel(error())
                            }
                          >
                            <Button
                              variant="quiet"
                              onClick={() =>
                                props.onOpenSettingsModels?.(
                                  shown().run.model ?? undefined,
                                  shown().run.provider_scope ?? undefined,
                                )
                              }
                            >
                              {t("runDetails.openModels")}
                            </Button>
                          </Show>
                        </>
                      )}
                    </Show>
                    <section class="run-details__tech" aria-label={t("runDetails.modelUsage")}>
                      <Disclosure
                        class="run-details__tech-fold"
                        summary={
                          <span class="run-details__tech-head">
                            <span class="run-details__tech-title">
                              <Icon name="cpu" size="sm" />
                              <span>{t("runDetails.modelUsage")}</span>
                            </span>
                            <span class="run-details__tech-total">
                              {tokenCount(shown().run.total_tokens)}
                            </span>
                          </span>
                        }
                      >
                        <div class="run-details__tech-body">
                          <dl class="run-details__tech-list">
                            <Show when={shown().run.model?.trim()}>
                              {(model) => (
                                <div class="run-details__tech-row">
                                  <dt>{t("bot.section.model")}</dt>
                                  <dd>{model()}</dd>
                                </div>
                              )}
                            </Show>
                            <Show when={shown().run.thinking}>
                              {(thinking) => (
                                <div class="run-details__tech-row">
                                  <dt>{t("bot.model.thinking")}</dt>
                                  <dd>{t(`level.${thinking()}`)}</dd>
                                </div>
                              )}
                            </Show>
                          </dl>
                          <Show
                            when={usage()}
                            fallback={
                              <p class="run-details__missing">{t("runDetails.usageUnavailable")}</p>
                            }
                          >
                            {(currentUsage) => (
                              <>
                                <h3 class="run-details__usage-title">
                                  {t("runDetails.tokenBreakdown")}
                                </h3>
                                <UsageCounts usage={currentUsage()} />
                              </>
                            )}
                          </Show>
                          <Show when={costLabel()}>
                            {(cost) => (
                              <dl class="run-details__tech-list">
                                <div class="run-details__tech-row">
                                  <dt>{t("runDetails.cost")}</dt>
                                  <dd>{cost()}</dd>
                                </div>
                              </dl>
                            )}
                          </Show>
                        </div>
                      </Disclosure>
                    </section>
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
      </DialogShell>
      <Show when={conversation()} keyed>
        {(target) => (
          <CodingConversationView
            commands={props.commands}
            computer={target.computer}
            sessionId={target.sessionId}
            focusProcessSessionId={target.sessionId}
            seed={target.item}
            hasParent
            onBack={() => setConversation(null)}
            onClose={() => {
              setConversation(null);
              props.onClose();
            }}
          />
        )}
      </Show>
    </>
  );
}
