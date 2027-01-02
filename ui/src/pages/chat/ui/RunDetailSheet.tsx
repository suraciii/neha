// The one detail card a Run row opens: a DialogShell that slides in from the
// right on desktop and rises as a bottom sheet on a phone. It owns the single
// scrolling body, the lazy run_item_detail read, and the summary/full modes;
// the Run list behind it never changes height.
import type { JSX } from "@solidjs/web";
import {
  createEffect,
  createMemo,
  createSignal,
  createUniqueId,
  For,
  onCleanup,
  onSettled,
  Show,
} from "solid-js";
import type { FileLightboxImage } from "@/entities/file";
import { spaceEndpoints } from "@/generated/endpoints";
import type {
  ActionDetail,
  ApprovalCard,
  Commands,
  RunContextBreakdown,
  RunItemDetailResult,
  RunTraceResult,
  StepReasoningDetail,
  TraceAction,
  TraceReasoning,
  WebActivityRecord,
} from "@/shared/api";
import { t } from "@/shared/i18n";
import { formatApprovalCwd, visibleApprovalCautions } from "@/shared/lib/chat";
import {
  type BackgroundProcessItem,
  hasReadableConversation,
  sessionsOf,
} from "@/shared/lib/computers";
import { isRestartRecoveredError } from "@/shared/lib/errors";
import { byteSize, cacheHitPercent, compactTokens } from "@/shared/lib/format";
import { createCopyFeedback, createNarrowViewport } from "@/shared/lib/interaction";
import { createHistoryDialog } from "@/shared/lib/navigation";
import {
  toolDisplayName,
  webActionSources,
  webActivityTarget,
  webSourcesOf,
} from "@/shared/lib/tools";
import { formatRunCost } from "@/shared/lib/usage";
import Badge from "@/shared/ui/Badge";
import Button from "@/shared/ui/Button";
import DialogShell from "@/shared/ui/DialogShell";
import Icon, { type IconName } from "@/shared/ui/Icon";
import IconButton from "@/shared/ui/IconButton";
import RunStatusMark from "@/shared/ui/RunStatusMark";
import { LoadingState } from "@/shared/ui/Spinner";
import WebSources from "@/shared/ui/WebSources";
import { ViewConversationButton } from "@/widgets/background-processes";
import { runContext } from "../model/surface";
import {
  actionErrorDetail,
  actionHeadline,
  actionStatusLabel,
  approvalTargetText,
  argumentText,
  processStartSession,
} from "./runDetailText";
import { actionRowStatus, sliceHeadTail, type TextSlice, utf8Bytes } from "./runTraceSlice";
import "./RunDetailSheet.css";

export type DetailTarget =
  | { kind: "reasoning"; step: number; reasoning?: TraceReasoning }
  | { kind: "web"; step: number; index: number; activity: WebActivityRecord }
  | { kind: "action"; step: number; action: TraceAction; computerName?: string | null }
  | { kind: "usage" }
  | { kind: "approval"; approval: string };

export interface ProcessConversationTarget {
  computer: string;
  computerName?: string;
  sessionId: string;
  item: BackgroundProcessItem;
}

export interface RunDetailSheetProps {
  run: string;
  commands: Commands;
  target: DetailTarget;
  trace: RunTraceResult;
  approvalCard?: ApprovalCard | null;
  // Session memory of run_item_detail answers, keyed by run + item.
  cache: Map<string, RunItemDetailResult>;
  // Session memory of process_start session lookups, keyed by run + computer + session.
  processCache?: Map<string, BackgroundProcessItem | null>;
  opener?: () => HTMLElement | undefined;
  stepBackRef?: (fn: (() => boolean) | undefined) => void;
  // Reuses the current mobile history entry instead of pushing a new one when
  // replacing an already-open sheet target directly.
  replaceHistory?: boolean;
  // Dismisses an overlay above the sheet (such as an image lightbox) before
  // mobile system Back steps back inside or closes the sheet.
  onDismissOverlay?: () => boolean;
  // The direct inspection sheet shares the outer overlay's single phone
  // history step; when false this sheet never pushes or pops its own entry.
  ownHistory?: boolean;
  // Opens the full Run reader from a direct inspection drawer.
  onViewFullRun?: (trigger: HTMLElement) => void;
  onClose: () => void;
  onOpenConversation: (target: ProcessConversationTarget, replaceHistory: boolean) => void;
  onOpenApproval: (approval: string) => void;
  onImage: (images: FileLightboxImage[], index: number) => void;
}

interface Chip {
  key: string;
  text: string;
  tone?: "danger";
}

const ERROR_LINE = /^\s*(?:error(?:\[|:|\b)|fatal(?:\[|:|\b)|panicked\b|test result: FAILED)/i;
const MAX_HIGHLIGHTED_LINES = 1_000;

function keyFor(run: string, target: DetailTarget): string | null {
  if (target.kind === "action") return `${run}:action:${target.action.action}`;
  if (target.kind === "reasoning") return `${run}:step:${target.step}`;
  return null;
}

function matchesTarget(target: DetailTarget, value: RunItemDetailResult | undefined): boolean {
  if (!value) return false;
  if (target.kind === "action") return value.action?.action === target.action.action;
  if (target.kind === "reasoning") return value.reasoning?.step === target.step;
  return false;
}

function normalizeLineEndings(text: string): string {
  return text.replace(/\r\n/g, "\n").replace(/\r/g, "\n");
}

function shareLabel(value: number, total: number): string {
  if (total <= 0) return "";
  const percent = Math.round((value / total) * 1000) / 10;
  return Number.isInteger(percent) ? `${percent}%` : `${percent.toFixed(1)}%`;
}

function percentLabel(value: number): string {
  return Number.isInteger(value) ? String(value) : value.toFixed(1);
}

// The screenshot's caption in the viewer names the step it came from: the
// same tool + summary line the Run list shows, with the raw summary as the
// fallback when the localized headline is empty.
function traceImageCaption(action: TraceAction): string {
  const headline = actionHeadline(action);
  const label = [headline.lead, headline.body]
    .filter((part): part is string => part !== null && part !== "")
    .join(" · ");
  return label !== "" ? label : action.summary.trim() || action.tool;
}

function CodeLines(props: { lines: string[] }) {
  return (
    <For each={props.lines}>
      {(line, index) => (
        <>
          {index() > 0 ? "\n" : ""}
          {ERROR_LINE.test(line) ? <span class="run-detail-sheet__line--error">{line}</span> : line}
        </>
      )}
    </For>
  );
}

function OutputBlock(props: { text: string; full: boolean; slice: TextSlice }) {
  const normalizedFullText = createMemo(() => (props.full ? normalizeLineEndings(props.text) : ""));
  const fullLines = createMemo(() => {
    if (!props.full || props.slice.totalLines > MAX_HIGHLIGHTED_LINES) return null;
    const lines = normalizedFullText().split("\n");
    return lines.length > MAX_HIGHLIGHTED_LINES ? null : lines;
  });
  return (
    <div class="run-detail-sheet__output">
      <Show
        when={!props.full && props.slice.windowed}
        fallback={
          <Show
            when={props.full && fullLines() === null}
            fallback={
              <pre class="run-detail-sheet__pre">
                <CodeLines lines={props.full ? (fullLines() ?? []) : props.slice.head} />
              </pre>
            }
          >
            <pre class="run-detail-sheet__pre">{normalizedFullText()}</pre>
          </Show>
        }
      >
        <pre class="run-detail-sheet__pre">
          <CodeLines lines={props.slice.head} />
        </pre>
        <p class="run-detail-sheet__omitted">
          {t("runDetails.omittedLines", {
            count: props.slice.omittedLines,
            bytes: byteSize(props.slice.omittedBytes),
          })}
        </p>
        <pre class="run-detail-sheet__pre">
          <CodeLines lines={props.slice.tail} />
        </pre>
      </Show>
    </div>
  );
}

function ProseBlock(props: { text: string; full: boolean }) {
  const slice = createMemo(() => sliceHeadTail(props.text));
  return (
    <Show
      when={!props.full && slice().windowed}
      fallback={
        <pre class="run-detail-sheet__text run-detail-sheet__text--prose">
          {props.full ? props.text : slice().head.join("\n")}
        </pre>
      }
    >
      <pre class="run-detail-sheet__text run-detail-sheet__text--prose">
        {slice().head.join("\n")}
      </pre>
      <p class="run-detail-sheet__omitted">
        {t("runDetails.omittedLines", {
          count: slice().omittedLines,
          bytes: byteSize(slice().omittedBytes),
        })}
      </p>
      <pre class="run-detail-sheet__text run-detail-sheet__text--prose">
        {slice().tail.join("\n")}
      </pre>
    </Show>
  );
}

function parseSkillArguments(
  action: TraceAction,
  detail: ActionDetail | undefined,
): { name: string; extras: [string, string][] } {
  const raw = detail ? detail.arguments : action.arguments.text;
  let parsed: Record<string, unknown> | null = null;
  if (raw !== null && typeof raw === "object" && !Array.isArray(raw)) {
    parsed = raw as Record<string, unknown>;
  } else if (typeof raw === "string" && raw.trim() !== "") {
    try {
      const value: unknown = JSON.parse(raw);
      if (value !== null && typeof value === "object" && !Array.isArray(value)) {
        parsed = value as Record<string, unknown>;
      }
    } catch {
      // Plain non-JSON skill arguments carry no structured metadata.
    }
  }
  if (parsed === null) return { name: "", extras: [] };
  const name = typeof parsed.name === "string" ? parsed.name.trim() : "";
  const extras: [string, string][] = [];
  for (const [key, value] of Object.entries(parsed)) {
    if (key === "name" || value === undefined || value === null) continue;
    let text = "";
    if (typeof value === "string") text = value;
    else if (typeof value === "number" || typeof value === "boolean") text = String(value);
    else {
      try {
        text = JSON.stringify(value) ?? "";
      } catch {
        text = "";
      }
    }
    if (text !== "") extras.push([key, text]);
  }
  return { name, extras };
}

function usageLegendTone(key: string): string {
  if (key === "uncached_input") return "uncached";
  if (key === "cache_read") return "cache-read";
  if (key === "cache_write") return "cache-write";
  if (key === "output") return "output";
  return "";
}

export default function RunDetailSheet(props: RunDetailSheetProps) {
  const titleId = createUniqueId();
  const contextPanelId = createUniqueId();
  const narrow = createNarrowViewport();
  const target = props.target;
  const actionTarget = target.kind === "action" ? target : null;
  const reasoningTarget = target.kind === "reasoning" ? target : null;
  const webTarget = target.kind === "web" ? target : null;
  const usageTarget = target.kind === "usage";
  const approvalTarget = target.kind === "approval" ? target : null;
  const key = keyFor(props.run, target);
  const ownHistory = () => props.ownHistory !== false;

  const [full, setFull] = createSignal(false);
  const [failed, setFailed] = createSignal(false);
  const [loading, setLoading] = createSignal(false);
  const [result, setResult] = createSignal<RunItemDetailResult | undefined>(
    matchesTarget(target, key === null ? undefined : props.cache.get(key))
      ? props.cache.get(key as string)
      : undefined,
  );
  const [announcement, setAnnouncement] = createSignal("");
  const [context, setContext] = createSignal<RunContextBreakdown | undefined>(undefined);
  const [contextOpen, setContextOpen] = createSignal(false);

  let generation = 0;
  let contextGeneration = 0;
  let contextFor: string | null = null;
  let contextSignature: string | null = null;
  let inflight: Promise<boolean> | null = null;
  let panel: HTMLDivElement | undefined;
  let backButton: HTMLButtonElement | undefined;
  let closeButton: HTMLButtonElement | undefined;
  let dragStart: number | null = null;
  let dragPointerId: number | null = null;

  const copyCommand = createCopyFeedback();
  const copyOutput = createCopyFeedback();
  const copyStats = createCopyFeedback();

  const actionDetail = (): ActionDetail | undefined => {
    if (!actionTarget) return undefined;
    const loaded = result();
    return loaded?.action?.action === actionTarget.action.action ? loaded.action : undefined;
  };
  const imageGallery = createMemo<FileLightboxImage[]>(() => {
    const list: FileLightboxImage[] = [];
    const seen = new Set<string>();
    const push = (action: TraceAction, hasImage: boolean) => {
      if (!hasImage || seen.has(action.action)) return;
      seen.add(action.action);
      list.push({
        id: "",
        name: t("runDetails.image"),
        src: spaceEndpoints.runsByRunActionsByActionImage(props.run, action.action),
        caption: traceImageCaption(action),
      });
    };
    for (const step of props.trace.steps) {
      for (const action of step.actions) push(action, action.image !== undefined);
    }
    if (actionTarget) {
      const current = actionTarget.action;
      push(current, current.image !== undefined || actionDetail()?.image !== undefined);
    }
    return list;
  });
  const reasoningDetail = (): StepReasoningDetail | undefined => {
    if (!reasoningTarget) return undefined;
    const loaded = result();
    return loaded?.reasoning?.step === reasoningTarget.step ? loaded.reasoning : undefined;
  };
  const headline = () =>
    actionTarget ? actionHeadline(actionTarget.action) : { lead: null, body: null, hint: null };
  const isBuiltin = (tool: string) =>
    actionTarget?.action.server == null && actionTarget?.action.tool === tool;
  // Only the tool that loads a Skill body is meta-only; a Skill script call is
  // an ordinary action whose output is the script's result.
  const isSkill = () => isBuiltin("skill");
  const isShell = () => isBuiltin("shell");
  const outputText = (): string => {
    if (!actionTarget) return "";
    const loaded = actionDetail();
    if (loaded) return loaded.output ?? "";
    return actionTarget.action.output.inlined ? (actionTarget.action.output.text ?? "") : "";
  };
  const argument = (): string =>
    actionTarget ? argumentText(actionTarget.action, actionDetail()) : "";
  const isRestartNote = (): boolean => {
    if (!actionTarget) return false;
    const current = actionTarget.action;
    const loaded = actionDetail();
    return (
      actionRowStatus(current) === "unknown" &&
      current.server == null &&
      isRestartRecoveredError(loaded?.error ?? current.error)
    );
  };
  const errorDetailText = (): string => {
    if (!actionTarget || isRestartNote()) return "";
    const current = actionTarget.action;
    const loaded = actionDetail();
    const status = actionRowStatus(current);
    const exit = loaded?.exit_code ?? current.exit_code;
    const error = loaded?.error ?? current.error;
    const failed =
      status === "failed" ||
      status === "timed_out" ||
      (error !== undefined && error.trim() !== "") ||
      (exit !== undefined && exit !== 0);
    return failed ? actionErrorDetail(current, loaded, actionTarget.computerName) : "";
  };
  const outputSlice = createMemo(() => sliceHeadTail(outputText()));
  const argumentSlice = createMemo(() => sliceHeadTail(argument()));
  const exitCode = (): number | undefined =>
    actionDetail()?.exit_code ?? actionTarget?.action.exit_code;
  const skillFacts = (): { name: string; extras: [string, string][] } => {
    if (!actionTarget || !isSkill()) return { name: "", extras: [] };
    const facts = parseSkillArguments(actionTarget.action, actionDetail());
    if (facts.name !== "") return facts;
    const parts = headline();
    return { name: parts.body ?? parts.lead ?? "", extras: facts.extras };
  };
  const skillName = (): string => skillFacts().name;
  const skillExtras = (): [string, string][] => skillFacts().extras;
  const displayErrorText = (): string => {
    const text = errorDetailText();
    if (text === "") return "";
    const exit = exitCode();
    if (exit !== undefined && exit !== 0) {
      const label = t("runDetails.exit", { code: exit });
      let rest = text;
      if (rest.startsWith(label))
        rest = rest
          .slice(label.length)
          .replace(/^\s*·\s*/, "")
          .trim();
      if (rest === "") return "";
      // The shell's generic exit message repeats the exit chip with no detail.
      if (new RegExp(`^the command exited with code ${exit}\\.?$`, "i").test(rest)) return "";
    }
    return text;
  };
  const errorSlice = createMemo(() => sliceHeadTail(displayErrorText()));
  const truncated = (): boolean =>
    actionDetail()?.truncated ?? actionTarget?.action.truncated ?? false;
  const omitted = (): number =>
    actionDetail()?.omitted_bytes ?? actionTarget?.action.omitted_bytes ?? 0;
  const outputBytes = (): number => {
    const stored = actionTarget?.action.output.bytes ?? 0;
    if (stored > 0) return stored;
    const text = outputText();
    return text === "" ? 0 : utf8Bytes(text);
  };
  const webSources = () =>
    actionTarget
      ? webActionSources(actionTarget.action.tool, actionTarget.action.server, outputText())
      : [];
  const conversationComputer = () => actionTarget?.action.computer?.trim() ?? "";
  const processSession = (): string | null => {
    if (!actionTarget || !isBuiltin("process_start")) return null;
    if (conversationComputer() === "") return null;
    const loaded = actionDetail();
    if (loaded) {
      if (loaded.tool !== "process_start" || loaded.truncated || loaded.omitted_bytes > 0) {
        return null;
      }
      return processStartSession(loaded.output);
    }
    const current = actionTarget.action;
    if (!current.output.inlined || current.truncated || current.omitted_bytes > 0) return null;
    return processStartSession(current.output.text ?? "");
  };

  const reasoningProvided = (): boolean => {
    const loaded = reasoningDetail();
    if (loaded) return loaded.provided;
    return reasoningTarget?.reasoning?.provided === true;
  };
  const reasoningText = (): string | undefined => {
    const loaded = reasoningDetail();
    if (loaded) return loaded.text ?? "";
    const current = reasoningTarget?.reasoning;
    if (current?.provided === true && current.inlined) return current.text ?? "";
    return undefined;
  };
  const reasoningOmitted = (): number =>
    reasoningDetail()?.omitted_bytes ?? reasoningTarget?.reasoning?.omitted_bytes ?? 0;

  const usageRecord = () => props.trace.usage ?? null;
  const runInfo = () => props.trace.run;
  const totalTokens = (): number => {
    const usage = usageRecord();
    if (usage) {
      return usage.uncached_input + usage.cache_read + usage.cache_write + usage.output;
    }
    return runInfo().total_tokens;
  };
  const contextInputTokens = (): number => {
    const usage = usageRecord();
    if (usage) {
      return usage.uncached_input + usage.cache_read + usage.cache_write;
    }
    return runInfo().total_tokens;
  };
  const cacheHit = (): number | null => {
    const usage = usageRecord();
    return usage ? cacheHitPercent(usage) : null;
  };
  const usageSegments = () => {
    const usage = usageRecord();
    const total = totalTokens();
    if (!usage || total <= 0) return [];
    return [
      { key: "uncached", value: usage.uncached_input },
      { key: "cache-read", value: usage.cache_read },
      { key: "cache-write", value: usage.cache_write },
      { key: "output", value: usage.output },
    ].filter((segment) => segment.value > 0);
  };
  const usageCounters = () => {
    const usage = usageRecord();
    if (!usage) return [];
    const total = totalTokens();
    const rows = [
      {
        key: "uncached_input",
        label: t("usage.counter.uncachedInput"),
        value: usage.uncached_input,
        share: true,
      },
      {
        key: "cache_read",
        label: t("usage.counter.cacheRead"),
        value: usage.cache_read,
        share: true,
      },
      {
        key: "cache_write",
        label: t("usage.counter.cacheWrite"),
        value: usage.cache_write,
        share: true,
      },
      { key: "output", label: t("usage.counter.output"), value: usage.output, share: true },
      {
        key: "reasoning",
        label: t("usage.counter.reasoning"),
        value: usage.reasoning,
        share: false,
      },
      {
        key: "web_search_requests",
        label: t("usage.counter.webSearchRequests"),
        value: usage.web_search_requests,
        share: false,
      },
    ];
    return rows
      .filter((row) => row.value > 0)
      .map((row) => ({
        ...row,
        share: row.share && total > 0 ? shareLabel(row.value, total) : "",
      }));
  };
  const costInfo = (): { kind: "priced"; label: string } | { kind: "unpriced" } | null => {
    const run = runInfo();
    const cost = run.cost_micro_usd;
    if (cost === undefined) return null;
    const unpriced = run.unpriced_calls ?? 0;
    if (unpriced > 0 && cost === 0) return { kind: "unpriced" };
    if (cost > 0 || unpriced > 0 || run.provider_scope !== undefined) {
      return { kind: "priced", label: formatRunCost(cost, unpriced, run.provider_scope) };
    }
    return null;
  };
  const cwdText = () => props.trace.cwd?.trim() ?? "";

  const contextReady = (): RunContextBreakdown | undefined => {
    const value = context();
    if (!value || !(value.used > 0) || !(value.limit > 0)) return undefined;
    const parts = [value.fixed, value.memory, value.conversation, value.actions];
    if (!parts.every((part) => typeof part === "number" && Number.isFinite(part) && part >= 0)) {
      return undefined;
    }
    return value;
  };
  const contextPercent = (): number => {
    const value = contextReady();
    if (!value) return 0;
    return Math.round((value.used / value.limit) * 100);
  };
  const contextParts = () => {
    const value = contextReady();
    if (!value) return [];
    return [
      { key: "fixed", label: t("runDetails.contextFixed"), value: value.fixed },
      { key: "memory", label: t("runDetails.contextMemory"), value: value.memory },
      {
        key: "conversation",
        label: t("runDetails.contextConversation"),
        value: value.conversation,
      },
      { key: "actions", label: t("runDetails.contextActions"), value: value.actions },
    ];
  };
  const contextBarParts = () => contextParts().filter((part) => part.value > 0);

  const statsText = (): string => {
    const lines: string[] = [];
    const run = runInfo();
    const model = run.model?.trim();
    if (model) lines.push(`${t("bot.section.model")}: ${model}`);
    if (run.thinking) {
      lines.push(`${t("bot.model.thinking")}: ${t(`level.${run.thinking}`)}`);
    }
    const total = totalTokens();
    if (total > 0) lines.push(`${t("runDetails.usage")}: ${compactTokens(total)}`);
    for (const row of usageCounters()) {
      lines.push(
        `${row.label}: ${compactTokens(row.value)}${row.share === "" ? "" : ` (${row.share})`}`,
      );
    }
    const hit = cacheHit();
    if (hit !== null) lines.push(`${t("runDetails.cacheHit")}: ${percentLabel(hit)}%`);
    const breakdown = contextReady();
    if (breakdown) {
      lines.push(
        `${t("runDetails.contextTitle")}: ${contextPercent()}% (${compactTokens(breakdown.used)} / ${compactTokens(breakdown.limit)})`,
      );
      if (contextOpen()) {
        for (const part of contextParts()) {
          lines.push(`${part.label}: ${compactTokens(part.value)}`);
        }
      }
    }
    const cwd = cwdText();
    if (cwd) lines.push(`${t("runDetails.workingDir")}: ${cwd}`);
    const cost = costInfo();
    if (cost?.kind === "priced") lines.push(`${t("runDetails.cost")}: ${cost.label}`);
    else if (cost?.kind === "unpriced") {
      lines.push(`${t("runDetails.cost")}: ${t("runDetails.costUnpricedNote")}`);
    }
    return lines.join("\n");
  };

  const approvalText = (): string => approvalTargetText(props.approvalCard ?? null);
  const approvalCautions = () => {
    const card = props.approvalCard;
    if (!card) return [];
    return visibleApprovalCautions({
      tool: card.tool,
      server: card.server ?? null,
      summary: card.summary ?? null,
      arguments: card.arguments ?? null,
      cautions: card.cautions ?? null,
      cwd: card.cwd ?? null,
    });
  };

  const titleParts = (): { lead: string | null; body: string | null } => {
    if (actionTarget) {
      const current = actionTarget.action;
      const parts = headline();
      if (isSkill()) {
        return { lead: t("runDetails.skill"), body: parts.body };
      }
      return {
        lead: parts.lead ?? toolDisplayName(current.tool, current.server != null),
        body: parts.body,
      };
    }
    if (reasoningTarget) return { lead: t("runDetails.reasoning"), body: null };
    if (webTarget) {
      return {
        lead: webTarget.activity.kind === "search" ? t("tool.webSearch") : t("tool.webFetch"),
        body: webActivityTarget(webTarget.activity),
      };
    }
    if (approvalTarget) {
      const text = approvalText();
      return { lead: t("runDetails.approval"), body: text === "" ? null : text };
    }
    return { lead: t("runDetails.modelUsage"), body: null };
  };

  const chips = (): Chip[] => {
    const list: Chip[] = [];
    if (actionTarget) {
      const current = actionTarget.action;
      const exit = exitCode();
      const status = actionRowStatus(current);
      if (exit !== undefined && exit !== 0) {
        list.push({ key: "exit", text: t("runDetails.exit", { code: exit }), tone: "danger" });
      } else if (status === "failed" || status === "timed_out") {
        list.push({ key: "status", text: actionStatusLabel(current), tone: "danger" });
      } else if (status === "running") {
        list.push({ key: "status", text: actionStatusLabel(current) });
      }
      const exitText =
        exit !== undefined && exit !== 0 ? t("runDetails.exit", { code: exit }) : null;
      const hint = headline().hint;
      if (hint !== null && hint !== exitText) list.push({ key: "hint", text: hint });
      const bytes = outputBytes();
      if (bytes > 0) {
        const text = sizeChipText(bytes);
        list.push({ key: "size", text });
      }
      if (isSkill() && !full()) {
        list.push({ key: "skill", text: t("runDetails.skillMetaOnly") });
      }
      list.push({ key: "step", text: t("runDetails.step", { count: actionTarget.step }) });
    } else if (reasoningTarget) {
      list.push({ key: "step", text: t("runDetails.step", { count: reasoningTarget.step }) });
      const bytes = reasoningTarget.reasoning?.bytes ?? 0;
      if (bytes > 0) list.push({ key: "bytes", text: byteSize(bytes) });
    } else if (webTarget) {
      const count = webSourcesOf(webTarget.activity.sources).length;
      if (count > 0) {
        list.push({
          key: "sources",
          text: t(count === 1 ? "chat.activity.hint.sources.one" : "chat.activity.hint.sources", {
            count,
          }),
        });
      }
      list.push({ key: "step", text: t("runDetails.step", { count: webTarget.step }) });
    } else if (usageTarget) {
      const run = runInfo();
      const model = run.model?.trim();
      if (model) list.push({ key: "model", text: model });
      if (run.thinking) {
        list.push({
          key: "thinking",
          text: t("runDetails.thinkingLevel", { level: t(`level.${run.thinking}`) }),
        });
      }
      const total = totalTokens();
      if (total > 0) {
        list.push({
          key: "total",
          text: t("runDetails.usageTotal", { tokens: compactTokens(total) }),
        });
      }
    } else if (approvalTarget) {
      list.push({ key: "pending", text: t("runDetails.approvalPending"), tone: "danger" });
      const card = props.approvalCard;
      if (card) {
        list.push({ key: "tool", text: toolDisplayName(card.tool, card.server != null) });
      }
    }
    return list;
  };

  function sizeChipText(bytes: number): string {
    if (isSkill() && !full()) return byteSize(bytes);
    if (outputText() !== "") {
      const slice = outputSlice();
      if (slice.totalLines > 1) {
        return t("runDetails.lineCount", {
          lines: slice.totalLines.toLocaleString(),
          bytes: byteSize(bytes),
        });
      }
    }
    return byteSize(bytes);
  }

  const autoNeeds = (): boolean => {
    if (actionTarget) {
      if (isSkill()) return false;
      return !actionTarget.action.arguments.inlined || !actionTarget.action.output.inlined;
    }
    if (reasoningTarget) {
      return reasoningTarget.reasoning?.provided === true && !reasoningTarget.reasoning.inlined;
    }
    return false;
  };
  const waiting = () => autoNeeds() && result() === undefined && !failed();

  const hasFullText = (): boolean => {
    if (actionTarget) {
      if (actionDetail() !== undefined) return true;
      return actionTarget.action.arguments.inlined && actionTarget.action.output.inlined;
    }
    if (reasoningTarget) {
      if (reasoningDetail() !== undefined) return true;
      return reasoningTarget.reasoning?.provided === true && reasoningTarget.reasoning.inlined;
    }
    return false;
  };

  async function fetchDetail(): Promise<boolean> {
    if (key === null) return false;
    const cached = props.cache.get(key);
    if (matchesTarget(target, cached)) {
      setResult(cached);
      return true;
    }
    if (inflight) return inflight;
    const gen = generation;
    setLoading(true);
    setFailed(false);
    const request =
      target.kind === "action"
        ? { kind: "action" as const, action: target.action.action }
        : { kind: "step" as const, step: reasoningTarget?.step ?? 0 };
    const pending = (async () => {
      try {
        const answer = await props.commands.command("run_item_detail", {
          run: props.run,
          target: request,
        });
        if (gen !== generation) return false;
        if (!matchesTarget(target, answer)) throw new Error("mismatched detail");
        props.cache.set(key, answer);
        setResult(answer);
        return true;
      } catch {
        if (gen === generation) setFailed(true);
        return false;
      } finally {
        if (gen === generation) {
          setLoading(false);
          inflight = null;
        }
      }
    })();
    inflight = pending;
    return pending;
  }

  async function loadFull() {
    if (hasFullText()) {
      setFull(true);
      return;
    }
    const ok = await fetchDetail();
    if (ok) setFull(true);
  }

  function retry() {
    if (isSkill()) void loadFull();
    else void fetchDetail();
  }

  async function loadContext(run: string) {
    const gen = ++contextGeneration;
    try {
      const answer = await runContext(props.commands, run);
      if (gen !== contextGeneration || props.run !== run) return;
      if (answer.run !== run) return;
      setContext(answer.context);
    } catch {
      if (gen === contextGeneration && props.run === run) setContext(undefined);
    }
  }

  // Lazy context read: only the usage target asks the Space, once per Run and
  // again when the Run's progress or input usage advances. Switching Runs
  // resets the breakdown and its fold; a later Step of the same Run keeps the
  // open state and refreshes silently.
  createEffect(
    () => ({
      run: props.run,
      signature: `${props.trace.step_count ?? 0}:${contextInputTokens()}`,
    }),
    (current) => {
      if (!usageTarget) return;
      const runChanged = contextFor !== current.run;
      if (!runChanged && contextSignature === current.signature) return;
      contextFor = current.run;
      contextSignature = current.signature;
      if (runChanged) {
        setContext(undefined);
        setContextOpen(false);
      }
      void loadContext(current.run);
    },
  );
  onCleanup(() => {
    contextGeneration += 1;
  });

  function stepBack(): boolean {
    if (full()) {
      setFull(false);
      queueMicrotask(() => closeButton?.focus());
      return false;
    }
    return true;
  }

  props.stepBackRef?.(stepBack);

  let pendingApproval: string | null = null;
  const dialog = createHistoryDialog({
    isMobile: narrow,
    key: "RunDetailSheet",
    // A system Back first dismisses an overlay above the sheet (such as a
    // lightbox), then steps back from full text to summary, matching Escape.
    onBack: () => {
      if (props.onDismissOverlay?.()) return true;
      return stepBack() === false;
    },
    onClose: () => {
      const approval = pendingApproval;
      pendingApproval = null;
      if (approval !== null) {
        props.onOpenApproval(approval);
        return;
      }
      props.onClose();
    },
  });
  onSettled(() => {
    if (ownHistory()) dialog.show({ replace: props.replaceHistory === true });
  });

  function requestClose() {
    if (ownHistory()) dialog.close();
    else props.onClose();
  }

  // Unwind the sheet's own history step first on mobile before asking the
  // parent Run card to close and focus the approval card in Chat.
  function openApprovalTarget(approval: string) {
    if (!dialog.open()) {
      props.onOpenApproval(approval);
      return;
    }
    pendingApproval = approval;
    dialog.close();
  }

  function showFull() {
    setFull(true);
    queueMicrotask(() => backButton?.focus());
  }

  function copyLabel(feedback: ReturnType<typeof createCopyFeedback>, idle: string): string {
    const state = feedback.state();
    if (state === "copied") return t("common.copied");
    if (state === "failed") return t("common.copyFailed");
    return idle;
  }

  function copyIcon(
    feedback: ReturnType<typeof createCopyFeedback>,
    idle: IconName = "copy",
  ): IconName {
    const state = feedback.state();
    if (state === "copied") return "check";
    if (state === "failed") return "alert";
    return idle;
  }

  async function runCopy(feedback: ReturnType<typeof createCopyFeedback>, value: string) {
    setAnnouncement("");
    const outcome = await feedback.copy(value);
    if (outcome === "copied") setAnnouncement(t("common.copied"));
    else if (outcome === "failed") setAnnouncement(t("common.copyFailed"));
  }

  const canExpandReasoning = () => {
    if (full()) return false;
    const text = reasoningText();
    if (text === undefined) return false;
    const slice = sliceHeadTail(text);
    return slice.windowed || slice.clipped;
  };
  const canExpandAction = () => {
    if (!actionTarget || isSkill() || full()) return false;
    const output = outputSlice();
    const args = argumentSlice();
    const error = errorSlice();
    return (
      output.windowed ||
      output.clipped ||
      args.windowed ||
      args.clipped ||
      error.windowed ||
      error.clipped
    );
  };
  const footerVisible = () => !webTarget;

  const footer = (): JSX.Element => {
    if (approvalTarget) {
      return (
        <>
          <Button
            variant="quiet"
            size="sm"
            icon={copyIcon(copyCommand)}
            disabled={approvalText() === ""}
            onClick={() => void runCopy(copyCommand, approvalText())}
          >
            {copyLabel(copyCommand, t("runDetails.copyCommand"))}
          </Button>
          <Button
            variant="primary"
            size="sm"
            iconEnd="arrow-up-right"
            onClick={() => openApprovalTarget(approvalTarget.approval)}
          >
            {t("runDetails.approvalGo")}
          </Button>
        </>
      );
    }
    if (usageTarget) {
      return (
        <Button
          variant="quiet"
          size="sm"
          icon={copyIcon(copyStats)}
          disabled={statsText() === ""}
          onClick={() => void runCopy(copyStats, statsText())}
        >
          {copyLabel(copyStats, t("runDetails.copyStats"))}
        </Button>
      );
    }
    if (reasoningTarget) {
      return (
        <>
          <Button
            variant="quiet"
            size="sm"
            icon={copyIcon(copyOutput)}
            disabled={reasoningText() === undefined || reasoningText() === ""}
            onClick={() => void runCopy(copyOutput, reasoningText() ?? "")}
          >
            {copyLabel(copyOutput, t("common.copy"))}
          </Button>
          <Show when={canExpandReasoning()}>
            <Button variant="primary" size="sm" iconEnd="arrow-up-right" onClick={showFull}>
              {t("runDetails.viewFull")}
            </Button>
          </Show>
        </>
      );
    }
    if (actionTarget) {
      return (
        <Show
          when={isSkill()}
          fallback={
            <>
              <Show when={isShell()}>
                <Button
                  variant="quiet"
                  size="sm"
                  icon={
                    narrow() && !full() ? copyIcon(copyCommand, "terminal") : copyIcon(copyCommand)
                  }
                  ariaLabel={
                    narrow() && !full()
                      ? copyLabel(copyCommand, t("runDetails.copyCommand"))
                      : undefined
                  }
                  disabled={argument() === ""}
                  onClick={() => void runCopy(copyCommand, argument())}
                >
                  <Show when={!narrow() || full()}>
                    {copyLabel(copyCommand, t("runDetails.copyCommand"))}
                  </Show>
                </Button>
                <Button
                  variant="quiet"
                  size="sm"
                  icon={copyIcon(copyOutput)}
                  ariaLabel={
                    narrow() && !full()
                      ? copyLabel(copyOutput, t("runDetails.copyOutput"))
                      : undefined
                  }
                  disabled={outputText() === ""}
                  onClick={() => void runCopy(copyOutput, outputText())}
                >
                  <Show when={!narrow() || full()}>
                    {copyLabel(copyOutput, t("runDetails.copyOutput"))}
                  </Show>
                </Button>
              </Show>
              <Show when={!isShell()}>
                <Button
                  variant="quiet"
                  size="sm"
                  icon={copyIcon(copyOutput)}
                  disabled={outputText() === "" && argument() === ""}
                  onClick={() =>
                    void runCopy(copyOutput, outputText() !== "" ? outputText() : argument())
                  }
                >
                  {copyLabel(copyOutput, t("common.copy"))}
                </Button>
              </Show>
              <Show when={canExpandAction()}>
                <Button variant="primary" size="sm" iconEnd="arrow-up-right" onClick={showFull}>
                  {t("runDetails.viewFull")}
                </Button>
              </Show>
            </>
          }
        >
          <Show
            when={full()}
            fallback={
              <Button
                variant="primary"
                size="sm"
                loading={loading()}
                disabled={loading()}
                onClick={() => void loadFull()}
              >
                {t("runDetails.loadAndViewFull")}
              </Button>
            }
          >
            <Button
              variant="quiet"
              size="sm"
              icon={copyIcon(copyOutput)}
              disabled={outputText() === ""}
              onClick={() => void runCopy(copyOutput, outputText())}
            >
              {copyLabel(copyOutput, t("runDetails.copyOutput"))}
            </Button>
          </Show>
        </Show>
      );
    }
    return null;
  };

  // Lazy detail read: only non-inlined actions (except Skill) and non-inlined
  // reasoning text ask the Space; cached answers arrive with no request.
  createEffect(
    () => ({ needs: autoNeeds(), loaded: result() !== undefined, failed: failed() }),
    ({ needs, loaded, failed: isFailed }) => {
      if (needs && !loaded && !isFailed) void fetchDetail();
    },
  );

  // A process_start that names a Computer session offers its coding chat once
  // the session list answers; a missing or offline list stays quiet.
  const [conversationItem, setConversationItem] = createSignal<BackgroundProcessItem | null>(null);
  let conversationGeneration = 0;
  createEffect(
    () => ({
      computer: conversationComputer(),
      sessionId: processSession(),
    }),
    ({ computer, sessionId }) => {
      const gen = ++conversationGeneration;
      if (computer === "" || sessionId === null) {
        setConversationItem(null);
        return;
      }
      const cacheKey = `${props.run}:${computer}:${sessionId}`;
      const cached = props.processCache?.get(cacheKey);
      if (cached !== undefined) {
        setConversationItem(cached);
        return;
      }
      // Name the session so an ended coding process older than the list's
      // window still resolves; the list answers only recent ended rows.
      void props.commands
        .command("background_process_list", { computer, session: sessionId })
        .then((answer) => {
          if (gen !== conversationGeneration) return;
          const match =
            sessionsOf(answer).find(
              (item) => item.session_id === sessionId && hasReadableConversation(item),
            ) ?? null;
          props.processCache?.set(cacheKey, match);
          setConversationItem(match);
        })
        .catch(() => {
          if (gen === conversationGeneration) setConversationItem(null);
        });
    },
  );

  let bodyRef: HTMLDivElement | undefined;
  createEffect(
    () => full(),
    () => {
      if (bodyRef) bodyRef.scrollTop = 0;
    },
  );

  function dragMatches(event: PointerEvent): boolean {
    return (
      dragPointerId === null || event.pointerId === undefined || event.pointerId === dragPointerId
    );
  }

  function stopDrag() {
    dragStart = null;
    window.removeEventListener("pointermove", dragMove);
    window.removeEventListener("pointerup", dragEnd);
    window.removeEventListener("pointercancel", dragCancel);
    if (panel && dragPointerId !== null) {
      try {
        panel.releasePointerCapture?.(dragPointerId);
      } catch {
        // Capture may already be gone after the pointer ends.
      }
    }
    dragPointerId = null;
  }

  function dragMove(event: PointerEvent) {
    if (dragStart === null || !panel || !dragMatches(event)) return;
    const delta = event.clientY - dragStart;
    panel.style.transform = delta > 0 ? `translateY(${delta}px)` : "";
  }

  function dragEnd(event: PointerEvent) {
    if (dragStart === null || !dragMatches(event)) return;
    const delta = event.clientY - dragStart;
    stopDrag();
    if (panel) panel.style.transform = "";
    if (delta > 80) requestClose();
  }

  function dragCancel(event: PointerEvent) {
    if (dragStart === null || !dragMatches(event)) return;
    // The browser took over the gesture (scroll/refresh/cancel): snap back
    // and keep the card open.
    stopDrag();
    if (panel) panel.style.transform = "";
  }

  function dragStartHandler(event: PointerEvent) {
    if (!narrow() || full() || dragStart !== null) return;
    const eventTarget = event.target;
    if (!(eventTarget instanceof Element)) return;
    if (!eventTarget.closest(".dialog__head") || eventTarget.closest("button")) return;
    if (event.pointerType === "mouse") return;
    if (event.isPrimary === false) return;
    dragStart = event.clientY;
    dragPointerId = event.pointerId ?? null;
    if (panel && dragPointerId !== null) {
      try {
        panel.setPointerCapture?.(dragPointerId);
      } catch {
        // Synthetic events and older engines may not own a real pointer.
      }
    }
    event.preventDefault();
    window.addEventListener("pointermove", dragMove);
    window.addEventListener("pointerup", dragEnd);
    window.addEventListener("pointercancel", dragCancel);
  }

  function setPanel(element: HTMLDivElement) {
    if (panel && panel !== element) panel.removeEventListener("pointerdown", dragStartHandler);
    panel = element;
    element.addEventListener("pointerdown", dragStartHandler);
  }

  onCleanup(() => {
    pendingApproval = null;
    generation += 1;
    conversationGeneration += 1;
    props.stepBackRef?.(undefined);
    panel?.removeEventListener("pointerdown", dragStartHandler);
    stopDrag();
    if (panel) panel.style.transform = "";
  });

  const title = () => titleParts();
  const sheetClass = () =>
    full() ? "run-detail-sheet run-detail-sheet--full" : "run-detail-sheet";

  return (
    <DialogShell
      class={sheetClass()}
      layerClass="run-detail-sheet-layer"
      rawBody
      hideClose={false}
      inertSiblings={narrow()}
      closeLabel={t("common.close")}
      labelledBy={titleId}
      data-run-detail-sheet={target.kind}
      panelRef={setPanel}
      closeRef={(element) => {
        closeButton = element;
      }}
      restoreFocus={() => props.opener?.()}
      onClose={requestClose}
      onEscape={stepBack}
      onBackdrop={stepBack}
      headerStart={
        <Show when={full()}>
          <IconButton
            class="run-detail-sheet__back"
            data-run-detail-sheet-back
            icon="chevron-left"
            label={t("common.back")}
            ref={(element) => {
              backButton = element;
            }}
            onClick={() => {
              setFull(false);
              queueMicrotask(() => closeButton?.focus());
            }}
          />
        </Show>
      }
      headerContent={() => (
        <div class="run-detail-sheet__head">
          <span class="run-detail-sheet__grabber" aria-hidden="true" />
          <div class="run-detail-sheet__title-row">
            <Show
              when={actionTarget}
              fallback={
                <Show
                  when={approvalTarget}
                  fallback={
                    <Show
                      when={reasoningTarget}
                      fallback={
                        <Icon
                          name={
                            webTarget?.activity.kind === "search"
                              ? "search"
                              : webTarget
                                ? "globe"
                                : "gear"
                          }
                          size="sm"
                          class="run-detail-sheet__mark"
                        />
                      }
                    >
                      <Icon name="sparkles" size="sm" class="run-detail-sheet__mark" />
                    </Show>
                  }
                >
                  <Icon
                    name="alert"
                    size="sm"
                    class="run-detail-sheet__mark run-detail-sheet__mark--danger"
                  />
                </Show>
              }
            >
              {(current) => (
                <RunStatusMark
                  status={actionRowStatus(current().action)}
                  class="run-detail-sheet__mark"
                />
              )}
            </Show>
            <h2 class="run-detail-sheet__title" id={titleId}>
              <Show when={title().lead}>
                {(lead) => <span class="run-detail-sheet__lead">{lead()}</span>}
              </Show>
              <Show when={title().body}>
                {(body) => (
                  <>
                    <Show when={title().lead}>
                      <span class="run-detail-sheet__title-sep" aria-hidden="true">
                        ·
                      </span>
                    </Show>
                    <span class="run-detail-sheet__target">{body()}</span>
                  </>
                )}
              </Show>
            </h2>
          </div>
          <Show when={chips().length > 0}>
            <div class="run-detail-sheet__chips">
              <For each={chips()}>
                {(chip) => <Badge tone={chip.tone ?? "neutral"}>{chip.text}</Badge>}
              </For>
            </div>
          </Show>
        </div>
      )}
      customFooter={
        <Show when={footerVisible()}>
          <footer
            class={`run-detail-sheet__foot${
              actionTarget && isShell() && !props.onViewFullRun
                ? " run-detail-sheet__foot--shell"
                : ""
            }`}
          >
            {footer()}
            <Show when={props.onViewFullRun}>
              {(viewFull) => (
                <Button
                  variant="ghost"
                  size="sm"
                  onClick={(event) => viewFull()(event.currentTarget)}
                >
                  {t("chat.activity.viewFull")}
                </Button>
              )}
            </Show>
            <span class="sr-only" aria-live="polite">
              {announcement()}
            </span>
          </footer>
        </Show>
      }
    >
      <div class="run-detail-sheet__body" ref={bodyRef}>
        <Show when={actionTarget}>
          <Show when={waiting()}>
            <LoadingState class="run-detail-sheet__loading" label={t("common.loading")} />
          </Show>
          <Show when={failed()}>
            <div class="run-detail-sheet__error" role="alert">
              <span>{t("runDetails.actionError")}</span>
              <Button variant="ghost" size="sm" disabled={loading()} onClick={retry}>
                {t("runDetails.retry")}
              </Button>
            </div>
          </Show>
          <Show when={!waiting() && !failed()}>
            <Show when={displayErrorText() !== ""}>
              <Show
                when={!full() && errorSlice().windowed}
                fallback={
                  <p class="run-detail-sheet__error-line" role="note">
                    {full() ? displayErrorText() : errorSlice().head.join("\n")}
                  </p>
                }
              >
                <div class="run-detail-sheet__output" role="note">
                  <p class="run-detail-sheet__error-line">{errorSlice().head.join("\n")}</p>
                  <p class="run-detail-sheet__omitted">
                    {t("runDetails.omittedLines", {
                      count: errorSlice().omittedLines,
                      bytes: byteSize(errorSlice().omittedBytes),
                    })}
                  </p>
                  <p class="run-detail-sheet__error-line">{errorSlice().tail.join("\n")}</p>
                </div>
              </Show>
            </Show>
            <Show when={isRestartNote()}>
              <p class="run-detail-sheet__note" role="note">
                {t("runDetails.action.interruptedByRestart")}
              </p>
            </Show>
            <Show when={isSkill() && !full()}>
              <dl class="run-detail-sheet__facts">
                <Show when={skillName() !== ""}>
                  <div class="run-detail-sheet__fact">
                    <dt>{t("skills.name")}</dt>
                    <dd>{skillName()}</dd>
                  </div>
                </Show>
                <Show when={outputBytes() > 0}>
                  <div class="run-detail-sheet__fact">
                    <dt>{t("runDetails.skillSize")}</dt>
                    <dd>{byteSize(outputBytes())}</dd>
                  </div>
                </Show>
              </dl>
              <p class="run-detail-sheet__note">{t("runDetails.skillMetaOnly")}</p>
              <Show when={skillExtras().length > 0}>
                <section class="run-detail-sheet__section">
                  <h3 class="run-detail-sheet__label">{t("runDetails.parameters")}</h3>
                  <dl class="run-detail-sheet__facts">
                    <For each={skillExtras()}>
                      {(entry) => (
                        <div class="run-detail-sheet__fact">
                          <dt>{entry[0]}</dt>
                          <dd>{entry[1]}</dd>
                        </div>
                      )}
                    </For>
                  </dl>
                </section>
              </Show>
            </Show>
            <Show when={isSkill() && full()}>
              <Show when={outputText() !== ""}>
                <section class="run-detail-sheet__section">
                  <h3 class="run-detail-sheet__label">{t("runDetails.output")}</h3>
                  <OutputBlock text={outputText()} full slice={outputSlice()} />
                </section>
              </Show>
            </Show>
            <Show when={!isSkill()}>
              <Show when={conversationItem()}>
                {(item) => {
                  const sessionId = () => item().session_id;
                  return (
                    <ViewConversationButton
                      onClick={() => {
                        const replaceHistory = dialog.leave();
                        props.onOpenConversation(
                          {
                            computer: conversationComputer(),
                            computerName: actionTarget?.computerName ?? undefined,
                            sessionId: sessionId(),
                            item: item(),
                          },
                          replaceHistory,
                        );
                      }}
                    />
                  );
                }}
              </Show>
              <Show when={isShell() && argument().trim() !== ""}>
                <Show
                  when={!full() && argumentSlice().windowed}
                  fallback={
                    <div class="run-detail-sheet__command">
                      <span class="run-detail-sheet__prompt" aria-hidden="true">
                        $
                      </span>
                      <span class="run-detail-sheet__command-text">
                        {full() ? argument() : argumentSlice().head.join("\n")}
                      </span>
                    </div>
                  }
                >
                  <div class="run-detail-sheet__output">
                    <div class="run-detail-sheet__command">
                      <span class="run-detail-sheet__prompt" aria-hidden="true">
                        $
                      </span>
                      <span class="run-detail-sheet__command-text">
                        {argumentSlice().head.join("\n")}
                      </span>
                    </div>
                    <p class="run-detail-sheet__omitted">
                      {t("runDetails.omittedLines", {
                        count: argumentSlice().omittedLines,
                        bytes: byteSize(argumentSlice().omittedBytes),
                      })}
                    </p>
                    <pre class="run-detail-sheet__pre">{argumentSlice().tail.join("\n")}</pre>
                  </div>
                </Show>
              </Show>
              <Show when={!isShell() && argument().trim() !== ""}>
                <section class="run-detail-sheet__section">
                  <h3 class="run-detail-sheet__label">{t("runDetails.parameters")}</h3>
                  <OutputBlock text={argument()} full={full()} slice={argumentSlice()} />
                </section>
              </Show>
              <Show when={outputText() !== ""}>
                <section class="run-detail-sheet__section">
                  <h3 class="run-detail-sheet__label">{t("runDetails.output")}</h3>
                  <OutputBlock text={outputText()} full={full()} slice={outputSlice()} />
                </section>
              </Show>
              <Show when={webSources().length > 0}>
                <section class="run-detail-sheet__section">
                  <h3 class="run-detail-sheet__label">{t("chat.activity.sources")}</h3>
                  <WebSources sources={webSources()} detail />
                </section>
              </Show>
              <Show
                when={
                  actionTarget &&
                  (actionTarget.action.image !== undefined || actionDetail()?.image !== undefined)
                }
              >
                <button
                  type="button"
                  class="run-detail-sheet__image"
                  aria-label={t("runDetails.image")}
                  onClick={() => {
                    const current = actionTarget?.action;
                    if (!current) return;
                    const src = spaceEndpoints.runsByRunActionsByActionImage(
                      props.run,
                      current.action,
                    );
                    const images = imageGallery();
                    const index = Math.max(
                      0,
                      images.findIndex((image) => image.src === src),
                    );
                    props.onImage(images, index);
                  }}
                >
                  <img
                    src={spaceEndpoints.runsByRunActionsByActionImage(
                      props.run,
                      actionTarget?.action.action ?? "",
                    )}
                    alt={t("runDetails.image")}
                    loading="lazy"
                    decoding="async"
                  />
                </button>
              </Show>
            </Show>
            <Show when={truncated() || omitted() > 0}>
              <p class="run-detail-sheet__note">
                {omitted() > 0
                  ? t("runDetails.truncated", { bytes: byteSize(omitted()) })
                  : t("runDetails.truncatedNoBytes")}
              </p>
            </Show>
          </Show>
        </Show>

        <Show when={reasoningTarget}>
          <Show when={!reasoningProvided()}>
            <p class="run-detail-sheet__note" role="note">
              {t("runDetails.reasoningMissing")}
            </p>
          </Show>
          <Show when={reasoningProvided()}>
            <Show when={waiting()}>
              <LoadingState class="run-detail-sheet__loading" label={t("common.loading")} />
            </Show>
            <Show when={failed()}>
              <div class="run-detail-sheet__error" role="alert">
                <span>{t("runDetails.loadFailed")}</span>
                <Button variant="ghost" size="sm" disabled={loading()} onClick={retry}>
                  {t("runDetails.retry")}
                </Button>
              </div>
            </Show>
            <Show when={!waiting() && !failed()}>
              <Show
                when={reasoningText() !== undefined}
                fallback={
                  <p class="run-detail-sheet__note" role="note">
                    {t("runDetails.reasoningMissing")}
                  </p>
                }
              >
                <ProseBlock text={reasoningText() ?? ""} full={full()} />
              </Show>
              <Show when={reasoningOmitted() > 0}>
                <p class="run-detail-sheet__note">
                  {t("runDetails.reasoningOmitted", { bytes: byteSize(reasoningOmitted()) })}
                </p>
              </Show>
            </Show>
          </Show>
        </Show>

        <Show when={webTarget}>
          {(current) => {
            const sources = () => webSourcesOf(current().activity.sources);
            return (
              <Show when={sources().length > 0}>
                <section class="run-detail-sheet__section">
                  <h3 class="run-detail-sheet__label">{t("chat.activity.sources")}</h3>
                  <WebSources sources={sources()} detail />
                </section>
              </Show>
            );
          }}
        </Show>

        <Show when={usageTarget}>
          <Show when={usageSegments().length > 0}>
            <div class="run-detail-sheet__bar" aria-hidden="true">
              <For each={usageSegments()}>
                {(segment) => (
                  <span
                    class={`run-detail-sheet__bar-seg run-detail-sheet__bar-seg--${segment.key}`}
                    style={{ width: `${(segment.value / totalTokens()) * 100}%` }}
                  />
                )}
              </For>
            </div>
          </Show>
          <Show when={usageRecord() === null}>
            <p class="run-detail-sheet__note">{t("runDetails.usageUnavailable")}</p>
          </Show>
          <Show when={usageCounters().length > 0 || (cacheHit() ?? 0) > 0}>
            <div class="run-detail-sheet__usage-grid">
              <For each={usageCounters()}>
                {(row) => (
                  <div class="run-detail-sheet__usage-item">
                    <span class="run-detail-sheet__usage-label">
                      <Show when={usageLegendTone(row.key) !== ""}>
                        <span
                          class={`run-detail-sheet__legend-dot run-detail-sheet__legend-dot--${usageLegendTone(row.key)}`}
                          data-usage-legend={row.key}
                          aria-hidden="true"
                        />
                      </Show>
                      {row.label}
                    </span>
                    <span class="run-detail-sheet__usage-value">
                      {compactTokens(row.value)}
                      <Show when={row.share !== ""}>
                        <span class="run-detail-sheet__usage-share"> {row.share}</span>
                      </Show>
                    </span>
                  </div>
                )}
              </For>
              <Show when={(cacheHit() ?? 0) > 0}>
                <div class="run-detail-sheet__usage-item">
                  <span class="run-detail-sheet__usage-label">{t("runDetails.cacheHit")}</span>
                  <span class="run-detail-sheet__usage-value">
                    {percentLabel(cacheHit() ?? 0)}%
                  </span>
                </div>
              </Show>
            </div>
          </Show>
          <Show when={contextReady()}>
            {(shown) => (
              <section class="run-detail-sheet__context" data-run-context>
                <button
                  type="button"
                  class="run-detail-sheet__context-toggle"
                  aria-expanded={contextOpen() ? "true" : "false"}
                  aria-controls={contextPanelId}
                  onClick={() => setContextOpen((open) => !open)}
                  onKeyDown={(event) => {
                    if (event.repeat || event.altKey || event.ctrlKey || event.metaKey) return;
                    if (event.key === "Enter" || event.key === " ") {
                      event.preventDefault();
                      setContextOpen((open) => !open);
                    }
                  }}
                >
                  <span class="run-detail-sheet__context-title">
                    {t("runDetails.contextTitle")}
                  </span>{" "}
                  <span class="run-detail-sheet__context-value">{contextPercent()}%</span>
                  <Icon name="chevron-down" size="sm" class="run-detail-sheet__context-chevron" />
                </button>
                <div
                  id={contextPanelId}
                  class="run-detail-sheet__context-panel"
                  hidden={!contextOpen()}
                >
                  <Show when={contextOpen()}>
                    <div class="run-detail-sheet__context-head">
                      <span class="run-detail-sheet__context-used">
                        {t("runDetails.contextUsed", {
                          used: compactTokens(shown().used),
                          limit: compactTokens(shown().limit),
                        })}
                      </span>
                      <div class="run-detail-sheet__context-bar" aria-hidden="true">
                        <For each={contextBarParts()}>
                          {(part) => (
                            <span
                              class={`run-detail-sheet__context-seg run-detail-sheet__context-seg--${part.key}`}
                              data-context-seg={part.key}
                              style={{ "--context-grow": String(part.value) }}
                            />
                          )}
                        </For>
                      </div>
                    </div>
                    <dl
                      class="run-detail-sheet__context-parts"
                      aria-label={t("runDetails.contextBreakdown")}
                    >
                      <For each={contextParts()}>
                        {(part) => (
                          <div class="run-detail-sheet__context-part">
                            <dt>
                              <span
                                class={`run-detail-sheet__context-swatch run-detail-sheet__context-swatch--${part.key}`}
                                data-context-swatch={part.key}
                                aria-hidden="true"
                              />
                              {part.label}
                            </dt>
                            <dd>{compactTokens(part.value)}</dd>
                          </div>
                        )}
                      </For>
                    </dl>
                  </Show>
                </div>
              </section>
            )}
          </Show>
          <Show when={cwdText() !== "" || costInfo() !== null}>
            <dl class="run-detail-sheet__facts">
              <Show when={cwdText() !== ""}>
                <div class="run-detail-sheet__fact">
                  <dt>{t("runDetails.workingDir")}</dt>
                  <dd>{cwdText()}</dd>
                </div>
              </Show>
              <Show when={costInfo()?.kind === "priced"}>
                <div class="run-detail-sheet__fact">
                  <dt>{t("runDetails.cost")}</dt>
                  <dd>
                    {costInfo()?.kind === "priced" ? (costInfo() as { label: string }).label : ""}
                  </dd>
                </div>
              </Show>
            </dl>
          </Show>
          <Show when={costInfo()?.kind === "unpriced"}>
            <p class="run-detail-sheet__note">{t("runDetails.costUnpricedNote")}</p>
          </Show>
        </Show>

        <Show when={approvalTarget}>
          <Show when={approvalText() !== ""}>
            <pre class="run-detail-sheet__command">{approvalText()}</pre>
          </Show>
          <Show when={approvalCautions().length > 0}>
            <ul class="run-detail-sheet__cautions">
              <For each={approvalCautions()}>
                {(caution) => (
                  <li class="run-detail-sheet__caution">
                    <Icon name="alert" size="sm" />
                    <span>{cautionLabel(caution)}</span>
                  </li>
                )}
              </For>
            </ul>
          </Show>
          <Show when={approvalCwd() !== ""}>
            <dl class="run-detail-sheet__facts">
              <div class="run-detail-sheet__fact">
                <dt>{t("runDetails.workingDir")}</dt>
                <dd>{approvalCwd()}</dd>
              </div>
            </dl>
          </Show>
        </Show>
      </div>
    </DialogShell>
  );

  function approvalCwd(): string {
    const card = props.approvalCard;
    if (!card) return "";
    return formatApprovalCwd(card.cwd) ?? "";
  }
}

function cautionLabel(caution: string): string {
  if (caution === "deletes_files") return t("approval.caution.deletesFiles");
  if (caution === "not_undoable") return t("approval.caution.irreversible");
  if (caution === "changes_security") return t("approval.caution.changesSecurity");
  if (caution === "shares_data") return t("approval.caution.sharesData");
  return "";
}
