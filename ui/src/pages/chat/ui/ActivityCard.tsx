import {
  createEffect,
  createMemo,
  createSignal,
  createUniqueId,
  For,
  onCleanup,
  Show,
  untrack,
} from "solid-js";
import { BotAvatar } from "@/entities/bot";
import { FileCard, FileLightbox } from "@/entities/file";
import type {
  BotPicture,
  Computer,
  FileSummary,
  PlanState,
  RunActivity,
  SubagentActivity,
  ToolAction,
  WebActivityRecord,
  WebActivityStep,
  WebSource,
  WindowPreviewView,
} from "@/shared/api";
import { isUserActiveError, windowPreviewUrl } from "@/shared/api";
import { locale, t } from "@/shared/i18n";
import {
  computerDisplayName,
  computerNameOf,
  createQueueSettle,
  hostedWorkerState,
  onlineLocalComputer,
  type QueueHintKind,
  queueHintKind,
} from "@/shared/lib/computers";
import {
  failedActionComputer,
  failureCodeOf,
  failureLooksLikeModel,
  failureLooksLikeOfflineComputer,
  failureLooksLikeQueueExhausted,
  failureLooksLikeWakeTimeout,
  isRestartRecoveredError,
  localizedFailureCopy,
  offlineFailureBelongsToComputer,
  quotaFailureOf,
  quotaFailureOffersSupport,
  quotaSupportLabelKey,
} from "@/shared/lib/errors";
import { cacheHitPercent, cleanWorkTitle, compactTokens } from "@/shared/lib/format";
import { createFinePointer, createNarrowViewport } from "@/shared/lib/interaction";
import { toolDisplayName, webActivityTarget, webSourcesOf } from "@/shared/lib/tools";
import Button from "@/shared/ui/Button";
import CreditSupportLink from "@/shared/ui/CreditSupportLink";
import Disclosure from "@/shared/ui/Disclosure";
import Icon from "@/shared/ui/Icon";
import QueueHint from "@/shared/ui/QueueHint";
import Spinner from "@/shared/ui/Spinner";
import { TooltipPopover, useTooltip } from "@/shared/ui/Tooltip";
import WebSources from "@/shared/ui/WebSources";
import {
  hidesInternalAppSummary,
  isAppDefaultSummary,
  isFreeIntentSummary,
  localizeActionFallback,
  localizeResultHint,
  normalizeFreeIntent,
} from "../model/actionIntent";
import { isComputerTool } from "../model/computer";
import { planStateOf } from "../model/planPeek";
import { planProgress, runFailure } from "../model/runs";
import type { DirectInspectTarget } from "../model/surface";
import "./ActivityCard.css";

export interface ActivityCardProps {
  activity: RunActivity;
  // Controlled by the parent: a Group's rows open one at a time, and the
  // reader's open panel stays open when its Run completes.
  expanded: boolean;
  onExpandChange: (open: boolean) => void;
  botName: string;
  botPicture?: BotPicture | null;
  // The Bot that owns this Run, when the activity itself does not name it.
  botId?: string | null;
  // The Chat's Files, so a produced File can name itself.
  files: Record<string, FileSummary>;
  // The Run failed; the summary and failure feedback stay visible while the
  // Step log stays collapsed until the reader opens it.
  failed: boolean;
  // The acting User stopped the Run. The row says so and takes no answer: a
  // stop is a recorded end, not a silent reset.
  stopped: boolean;
  // The Run's final Bot reply is in the stream. A truncated reply keeps its
  // generated portion as that Message, so the failure can point above it.
  hasReply?: boolean;
  // The previous transient failure from this Bot is still the latest word in
  // the stream, so the failure converges to the gentle repeated copy and Retry.
  repeatedFailure?: boolean;
  // A Group holds several Bots' Runs, so each activity row names its own Bot.
  showBot?: boolean;
  // The single Chat's live jobline: the leading mark is the work's state, and
  // the Stop control sits beside the summary instead of inside the text.
  jobline?: boolean;
  // A live voice conversation already names the work in its Dock, so the
  // jobline's active summary becomes a short Run-details entry instead.
  voiceJobline?: boolean;
  // The page cannot confirm live work while out of touch: the spinner pauses
  // without pretending the Run finished.
  paused?: boolean;
  onOpenRun?: (run: string, trigger: HTMLElement, focusAction?: string) => void;
  // Opens one action or the Run's usage in the direct inspection sheet.
  onInspect?: (run: string, target: DirectInspectTarget, trigger: HTMLElement) => void;
  // The single Chat's live jobline with a real plan opens the plan quick look.
  // The original inline actions, Files, and Subagents stay reachable through a
  // separate control when the Run has them.
  onOpenPlan?: (run: string, trigger: HTMLElement) => void;
  // A failed Run that looks like a Model or Provider problem offers the
  // Settings → Models shortcut beside its reason.
  onOpenSettingsModels?: () => void;
  // A failed Run in a writable Conversation offers a quick "Continue" shortcut
  // that sends a normal follow-up message to resume from prior work.
  onContinue?: () => unknown;
  // Overrides the failure-class default label when the caller's action is a
  // Retry of the preceding User message rather than a Continue prompt.
  continueLabel?: string;
  continueDisabled?: boolean;
  // The Computers the Chat knows, so an action on another machine names it.
  computers?: Computer[];
  computerNames?: Record<string, string>;
  // The Bot's Home Computer id. Acting there is the everyday case and carries
  // no prefix; only an action elsewhere says where it went.
  homeComputer?: string | null;
  // The Bot's Home Computer snapshot, when known.
  homeComputerView?: Computer | null;
  // The signed-in User's id, so a queued wake can tell whether the reader
  // owns the Bot and may change its Computer.
  viewerId?: string;
  // The Bot's owner, so only that reader is offered a Computer change while
  // its Hosted Computer queues.
  botOwner?: string | null;
  // Opens the Bot's own Computer settings, from a queued Hosted Computer's
  // hint, so the reader can switch the Bot to a Local Computer. It never
  // stops the Run or its queue entry.
  onOpenBotComputerSettings?: (botId: string) => void;
  // Opens Settings → Computers at its add-a-Computer flow, from a queued
  // Hosted Computer's hint. It never stops the Run or its queue entry.
  onOpenComputers?: () => void;
  // The Chat's Home Computer is this machine, and it is offline.
  thisComputerOffline?: boolean;
  // The id of that machine, to keep another Computer's action out.
  thisComputerId?: string | null;
  // Whether the reader administers this Space, so Deployment credit wording
  // never sends them back to a Space Admin.
  viewerIsAdmin?: boolean;
  // The optional Operator contact link for more Deployment credit.
  billingSupportUrl?: string | null;
}

// The live projection carries the Computer an action ran on, as the record
// spells it. A record written before a Run could reach more than one Computer
// replays it as absent, which reads as Home.
type LocatedAction = ToolAction & { computer?: string | null };

type FlowActionItem = { kind: "action"; items: ToolAction[]; time: number | null };
type FlowSubagentItem = { kind: "subagent"; node: SubagentActivity; time: number | null };
type FlowWebItem = {
  kind: "web";
  step: number;
  activity: WebActivityRecord;
  time: number | null;
};
type FlowItem = FlowActionItem | FlowSubagentItem | FlowWebItem;

type TitleKind = "immediate" | "running";

// How many sources a folded row names before the rest are counted. The run
// details show the whole list.
const CARD_SOURCE_LIMIT = 3;

// How many of the newest flow entries stay visible before the reader opens the
// earlier ones: the desktop column holds a few more than a phone.
export function visibleActionCount(narrow: boolean): number {
  return narrow ? 4 : 6;
}

// How one action ended, in the reader's language.
function statusLabel(status: ToolAction["status"]): string {
  if (status === "running") return t("chat.activity.running");
  if (status === "succeeded") return t("chat.activity.succeeded");
  if (status === "failed") return t("chat.activity.failed");
  return t("chat.activity.unknown");
}

function markClass(status: ToolAction["status"]): string {
  if (status === "running") return "running";
  if (status === "succeeded") return "succeeded";
  if (status === "failed") return "failed";
  return "unknown";
}

function planEntryClass(state: PlanState, completed = false): string {
  return state === "doing" && completed ? "stale" : state;
}

// The event time of one action or Subagent node, when it carries a valid one.
function timeOf(at: string | null | undefined): number | null {
  if (typeof at !== "string" || at.trim() === "") return null;
  const parsed = Date.parse(at);
  return Number.isFinite(parsed) ? parsed : null;
}

// Merges the Run's actions with its Subagent key nodes into one stream. An
// action without a time keeps its place; a timed Subagent node sits before the
// first action that started later, otherwise at the end.
function buildFlow(
  actions: readonly ToolAction[],
  subagents: readonly SubagentActivity[],
  webSteps: readonly WebActivityStep[],
): FlowItem[] {
  const ordered: FlowItem[] = actions.map((action) => ({
    kind: "action",
    items: [action],
    time: timeOf(action.at),
  }));
  const children = subagents
    .map((node, index) => ({ node, index, time: timeOf(node.at) }))
    .sort((left, right) => {
      if (left.time === right.time) return left.index - right.index;
      if (left.time === null) return 1;
      if (right.time === null) return -1;
      return left.time - right.time;
    });
  for (const child of children) {
    const item: FlowItem = { kind: "subagent", node: child.node, time: child.time };
    const at = child.time;
    if (at !== null) {
      const index = ordered.findIndex(
        (entry) => entry.kind === "action" && entry.time !== null && entry.time > at,
      );
      if (index >= 0) {
        ordered.splice(index, 0, item);
        continue;
      }
    }
    ordered.push(item);
  }
  // A step's native web activity happened inside the Model reply, before the
  // step's actions. Each step is placed ahead of the first action at or after
  // it; a step with no actions keeps its place at the end.
  for (const entry of [...webSteps].sort((left, right) => left.step - right.step)) {
    for (const activity of entry.activities) {
      const item: FlowWebItem = { kind: "web", step: entry.step, activity, time: null };
      const index = ordered.findIndex(
        (known) =>
          known.kind === "action" &&
          known.items[0] !== undefined &&
          known.items[0].step >= entry.step,
      );
      if (index >= 0) ordered.splice(index, 0, item);
      else ordered.push(item);
    }
  }
  return mergeAdjacent(ordered);
}

// What two actions must share to read as one row: the same tool, server,
// Computer, and raw summary (the Space's or the client's deterministic
// fallback). The raw summary keeps the key stable across interface languages.
function mergeIdentity(action: ToolAction): string {
  return JSON.stringify([
    action.tool,
    action.server ?? null,
    (action as LocatedAction).computer ?? null,
    actionSummary(action),
  ]);
}

// The built-in desktop-app family: consecutive actions on one Computer with
// the same user-facing intent (or, without one, the same app/probe step) read
// as one row.
const DESKTOP_APP_TOOLS = new Set(["app_windows", "app_observe", "app_act"]);

// The built-in desktop-app calls that count as one completed category.
const APP_ACT_CATEGORY_TOOLS = new Set([
  "app_act",
  "app_click",
  "app_type",
  "app_type_secret",
  "app_set_value",
  "app_scroll",
]);

function isDesktopAppAction(action: ToolAction): boolean {
  return action.server == null && DESKTOP_APP_TOOLS.has(action.tool);
}

// The model-authored intent phrase of a desktop-app action, when it has one.
function desktopAppIntent(action: ToolAction): string | null {
  const summary = actionSummary(action);
  if (!summary) return null;
  if (hidesInternalAppSummary(action.tool, summary)) return null;
  if (!isFreeIntentSummary(action.tool, action.server, summary)) return null;
  const normalized = normalizeFreeIntent(summary);
  return normalized === "" ? null : normalized;
}

// The identity of a desktop-app action without a model intent. Only a probe
// step or an app name that can be read from the summary may merge: a bare
// action chain (`click → type`) names no application, so two different apps
// must not collapse into one row.
function desktopAppStepIdentity(action: ToolAction): string | null {
  const computer = (action as LocatedAction).computer ?? null;
  const summary = actionSummary(action);
  // A hidden legacy handle still identifies the same recorded target.
  if (summary && hidesInternalAppSummary(action.tool, summary)) {
    return JSON.stringify(["desktop_app_handle", computer, action.tool, summary]);
  }
  // The safe defaults and a missing summary name a default probe; consecutive
  // probes of the same tool merge.
  if (!summary || isAppDefaultSummary(action.tool, summary)) {
    return JSON.stringify(["desktop_app_probe", computer, action.tool]);
  }
  if (action.tool === "app_windows") {
    // `List app windows · query` is the same probe step for the same query.
    return JSON.stringify(["desktop_app_probe", computer, action.tool, summary]);
  }
  if (action.tool === "app_act") {
    // A bare action chain names no app: keep each call on its own row. A
    // resolved `AppName · click → type` merges by the app-name prefix.
    const marker = summary.indexOf(" · ");
    if (marker <= 0) return null;
    const app = summary.slice(0, marker).trim();
    if (app === "" || hidesInternalAppSummary(action.tool, app)) return null;
    if (!isFreeIntentSummary(action.tool, action.server, app)) return null;
    return JSON.stringify(["desktop_app_app", computer, action.tool, app]);
  }
  return JSON.stringify(["desktop_app_probe", computer, action.tool, summary]);
}

function desktopAppIdentity(action: ToolAction): string | null {
  const computer = (action as LocatedAction).computer ?? null;
  const intent = desktopAppIntent(action);
  if (intent !== null) return JSON.stringify(["desktop_app_intent", computer, intent]);
  return desktopAppStepIdentity(action);
}

// A desktop-app group is all succeeded, or earlier succeeded with its last
// action still running. A failed, waiting, or unknown action breaks the group.
function mergeableDesktopGroup(items: readonly ToolAction[]): boolean {
  if (items.length === 0) return false;
  for (let index = 0; index < items.length; index += 1) {
    const item = items[index];
    if (!item || !isDesktopAppAction(item)) return false;
    // A wait starts a new group, so only its first action may carry the mark.
    if (item.waited === true && index !== 0) return false;
    if (item.status === "succeeded") continue;
    if (item.status === "running" && index === items.length - 1) continue;
    return false;
  }
  return true;
}

function canMergeStandard(items: readonly ToolAction[], action: ToolAction): boolean {
  const first = items[0];
  if (!first || isDesktopAppAction(first) || isDesktopAppAction(action)) return false;
  return (
    action.waited !== true &&
    action.status === "succeeded" &&
    items.every(
      (item, index) => item.status === "succeeded" && (item.waited !== true || index === 0),
    ) &&
    mergeIdentity(first) === mergeIdentity(action)
  );
}

function canMergeDesktopApp(items: readonly ToolAction[], action: ToolAction): boolean {
  const first = items[0];
  if (!first || !isDesktopAppAction(action)) return false;
  // An action that waited for an Approval starts its own group.
  if (action.waited === true) return false;
  if (!mergeableDesktopGroup(items)) return false;
  // A running action is already the tail; nothing merges into it until it ends.
  if (items.at(-1)?.status === "running") return false;
  if (action.status !== "succeeded" && action.status !== "running") return false;
  const firstIdentity = desktopAppIdentity(first);
  const actionIdentity = desktopAppIdentity(action);
  return firstIdentity !== null && firstIdentity === actionIdentity;
}

// Consecutive actions with the same identity read as one row. Desktop-app
// actions use the family rule above; every other tool keeps the same-tool
// rule. Any failed or waiting outcome, an action that waited for an Approval
// before starting, another Computer or intent, and every Subagent node break
// the run.
function mergeAdjacent(entries: readonly FlowItem[]): FlowItem[] {
  const result: FlowItem[] = [];
  for (const entry of entries) {
    if (entry.kind !== "action") {
      result.push(entry);
      continue;
    }
    const action = entry.items[0];
    const last = result.at(-1);
    const first = last?.kind === "action" ? last.items[0] : undefined;
    if (
      action &&
      last?.kind === "action" &&
      last.items.length > 0 &&
      first !== undefined &&
      ((isDesktopAppAction(action) && canMergeDesktopApp(last.items, action)) ||
        (!isDesktopAppAction(action) && canMergeStandard(last.items, action)))
    ) {
      last.items.push(action);
    } else {
      result.push(entry);
    }
  }
  return result;
}

// The tool a row names when it has no summary, translated for a built-in and
// kept as the server spelled it for an external one.
function actionToolName(action: ToolAction): string {
  return toolDisplayName(action.tool, action.server != null);
}

function actionSummary(action: ToolAction): string | null {
  const value = action.summary?.trim();
  return value ? value : null;
}

// USER_ACTIVE is a cooperative yield, not a failed action. Match only the
// daemon's stable token (shared from Rust via `neha-wire`); a localized
// sentence or an arbitrary tool error keeps the ordinary failure presentation.
function isUserActiveAction(action: ToolAction | undefined): boolean {
  return (
    action?.tool === "app_act" &&
    action.server == null &&
    action.status === "failed" &&
    isUserActiveError(action.error)
  );
}

// A restart-closed action is the newest action while the Run picks up again:
// the Model has not started its next action yet. As soon as a newer action
// arrives, the ordinary working phrase takes over.
function isRestartRecoveredAction(action: ToolAction | undefined): boolean {
  return (
    action?.status === "unknown" && action.server == null && isRestartRecoveredError(action.error)
  );
}

// The resolved app summary is `AppName · action chain`. Only a prefix whose
// tail is a deterministic app chain is safe to read as an application name;
// model-authored intent phrases fall back to the generic app wording.
function userActiveSummaryApp(action: ToolAction): string | null {
  const summary = actionSummary(action);
  if (!summary) return null;
  const marker = summary.indexOf(" · ");
  if (marker <= 0) return null;
  const app = summary.slice(0, marker).trim();
  const chain = summary.slice(marker + 3).trim();
  const rawChain = /^[a-z][a-z0-9_]*(?:\s*→\s*[a-z][a-z0-9_]*)*$/.test(chain);
  if (
    app === "" ||
    chain === "" ||
    hidesInternalAppSummary(action.tool, app) ||
    isAppDefaultSummary(action.tool, app) ||
    (!rawChain && isFreeIntentSummary(action.tool, action.server, chain))
  ) {
    return null;
  }
  return app;
}

interface WindowPreviewOpening {
  run: string;
  preview: WindowPreviewView;
  trigger?: HTMLElement;
}

// ActivityCard unmounts when its Run ends. The viewer therefore lives outside
// that lifetime: MessageTimeline mounts one stable owner, and an open picture
// remains until the User closes it.
let currentWindowPreview: WindowPreviewOpening | null = null;
const windowPreviewListeners = new Set<(opening: WindowPreviewOpening | null) => void>();

function publishWindowPreview(opening: WindowPreviewOpening | null): void {
  currentWindowPreview = opening;
  for (const listener of windowPreviewListeners) listener(opening);
}

function subscribeWindowPreview(
  listener: (opening: WindowPreviewOpening | null) => void,
): () => void {
  windowPreviewListeners.add(listener);
  return () => windowPreviewListeners.delete(listener);
}

export function closeWindowPreview(): void {
  publishWindowPreview(null);
}

function openWindowPreview(opening: WindowPreviewOpening): void {
  publishWindowPreview(opening);
}

function windowPreviewName(preview: WindowPreviewView): string {
  const title = preview.window_title?.trim();
  return title ? `${preview.app_name} · ${title}` : preview.app_name;
}

function WindowPreviewCard(props: { run: string; preview: WindowPreviewView }) {
  const [failed, setFailed] = createSignal(false);
  createEffect(
    () => ({
      run: props.run,
      preview: props.preview,
      key: `${props.preview.id ?? ""}:${props.preview.updated_at}`,
    }),
    ({ run, preview }) => {
      setFailed(false);
      if (
        currentWindowPreview &&
        currentWindowPreview.run === run &&
        preview.id &&
        currentWindowPreview.preview.id === preview.id &&
        (currentWindowPreview.preview.updated_at !== preview.updated_at ||
          currentWindowPreview.preview.window_title !== preview.window_title)
      ) {
        publishWindowPreview({
          ...currentWindowPreview,
          preview,
        });
      }
    },
  );
  const pictured = () => !failed() && Boolean(props.preview.id);
  const name = () => windowPreviewName(props.preview);
  return (
    <Show
      when={pictured()}
      fallback={
        <div class="activity__preview-chip" data-window-preview-chip={props.preview.app_name}>
          <span>{name()}</span>
        </div>
      }
    >
      <button
        type="button"
        class="activity__preview"
        aria-label={t("chat.activity.openWindowPreview", { name: name() })}
        data-window-preview={props.preview.id}
        onClick={(event) =>
          openWindowPreview({
            run: props.run,
            preview: props.preview,
            trigger: event.currentTarget,
          })
        }
      >
        <img
          class="activity__preview-image"
          src={windowPreviewUrl(props.run, props.preview.id ?? "", props.preview.updated_at)}
          alt=""
          decoding="async"
          draggable={false}
          onError={() => setFailed(true)}
        />
        <span class="activity__preview-caption">{name()}</span>
      </button>
    </Show>
  );
}

export function WindowPreviewLightbox() {
  const [opening, setOpening] = createSignal(currentWindowPreview);
  const unsubscribe = subscribeWindowPreview(setOpening);
  onCleanup(() => {
    unsubscribe();
    queueMicrotask(() => {
      if (currentWindowPreview) closeWindowPreview();
    });
  });
  return (
    <Show when={opening()}>
      {(item) => {
        const trigger = untrack(() => item().trigger);
        return (
          <FileLightbox
            id={null}
            src={windowPreviewUrl(item().run, item().preview.id ?? "", item().preview.updated_at)}
            name={windowPreviewName(item().preview)}
            restoreFocus={() => (trigger?.isConnected ? trigger : undefined)}
            historyKey="WindowPreview"
            onClose={closeWindowPreview}
          />
        );
      }}
    </Show>
  );
}

// The summary a surface displays: a deterministic kind chain is localized,
// while a model-authored phrase stays as written. A recorded live handle is
// never shown; the row falls back to the tool's own name.
function displaySummary(action: ToolAction): string | null {
  const summary = actionSummary(action);
  if (!summary) return null;
  const external = action.server != null;
  if (hidesInternalAppSummary(action.tool, summary, external)) return null;
  return localizeActionFallback(action.tool, summary, external) ?? summary;
}

// The human label of one action row: the tool's name and its intent phrase,
// with no repetition when the phrase already names the tool.
function actionLabel(action: ToolAction): string {
  const name = actionToolName(action);
  const summary = displaySummary(action);
  if (!summary) return name;
  if (summary === action.tool || summary === name) return name;
  if (action.server != null && summary.toLowerCase().includes(action.tool.toLowerCase())) {
    return summary;
  }
  return `${name} · ${summary}`;
}

// The label of one native web activity: the built-in tool's name and the
// query or URL it reached, the same shape a client web action row reads.
function webActivityLabel(activity: WebActivityRecord): string {
  const name = activity.kind === "search" ? t("tool.webSearch") : t("tool.webFetch");
  const target = webActivityTarget(activity);
  return target === null ? name : `${name} · ${target}`;
}

// The target a tool-verb phrase carries for a structural summary (a path, a
// command fallback, a screen kind chain, an MCP argument). An MCP summary that
// already names its tool drops the repeated tool so the prefix stays once.
function workingTarget(action: ToolAction): string | null {
  const summary = displaySummary(action);
  if (!summary) return null;
  const name = actionToolName(action);
  if (summary === action.tool || summary === name) return null;
  if (action.server != null) {
    const own = `${action.tool} · `;
    if (summary.startsWith(own)) {
      const rest = summary.slice(own.length).trim();
      return rest === "" ? null : rest;
    }
    const separator = ` / ${action.tool}`;
    const index = summary.indexOf(separator);
    if (index >= 0) {
      const server = summary.slice(0, index).trim();
      const tail = summary.slice(index + separator.length).trim();
      const rest = tail.startsWith("·") ? tail.slice(1).trim() : tail;
      const parts = [server, rest].filter((part) => part !== "");
      return parts.length === 0 ? null : parts.join(" · ");
    }
  }
  return summary;
}

// The Space's merged template carries `×{count}`; a missing placeholder in a
// catalog still leaves the count visible to the reader.
function mergedText(label: string, count: number): string {
  const text = t("chat.activity.merged", { label, count });
  return text.includes(`×${count}`) ? text : `${text} ×${count}`;
}

function percentLabel(value: number): string {
  return Number.isInteger(value) ? String(value) : value.toFixed(1);
}

export default function ActivityCard(props: ActivityCardProps) {
  const panelId = createUniqueId();
  const narrow = createNarrowViewport();
  const finePointer = createFinePointer();
  const plan = () => props.activity.plan;
  const progress = createMemo(() => planProgress(plan()));
  const done = () => progress().done;
  const total = () => progress().total;
  // A Group's non-acting viewer sees only coarse state: no plan, actions,
  // Files, or failure details of someone else's Run.
  const observer = () => Boolean(props.showBot) && !props.onOpenRun;
  // Why the Run failed: its own reason, else the last action that failed. Only
  // a failed Run names a failure reason; an intermediate tool error during a
  // working, completed, or stopped Run belongs to that action row, not the Run.
  // A Local Computer that is offline answers with a server sentence meant for
  // the Model; the reader gets the same fact in their own language instead.
  const failure = () => {
    if (observer() || !props.failed) return null;
    return runFailure(props.activity);
  };
  const isOfflineComputerFailure = () => {
    const why = failure();
    if (!why) return false;
    const homeId = props.homeComputer ?? props.homeComputerView?.id ?? null;
    return (
      Boolean(props.thisComputerOffline) &&
      offlineFailureBelongsToComputer(props.activity, homeId, props.thisComputerId) &&
      failureLooksLikeOfflineComputer(why)
    );
  };
  const isQueueExhausted = () => failureLooksLikeQueueExhausted(failure());
  const reason = () => {
    const why = failure();
    if (!why) return null;
    if (props.repeatedFailure === true) {
      return t("chat.failure.repeated");
    }
    if (isOfflineComputerFailure()) {
      return t("chat.computerOfflineReason");
    }
    if (failureLooksLikeWakeTimeout(why)) {
      const failedComputer = failedActionComputer(props.activity);
      const name =
        typeof failedComputer === "string" && failedComputer.trim() !== ""
          ? (computerNameOf(failedComputer, props.computers, props.computerNames) ?? "")
          : (props.homeComputerView?.name?.trim() ?? "");
      return name !== ""
        ? t("chat.activity.wakeTimeoutNamed", { computer: name })
        : t("chat.activity.wakeTimeout");
    }
    const copy = localizedFailureCopy(
      why,
      props.activity.errorCode,
      locale(),
      props.viewerIsAdmin === true,
    );
    if (copy === null) return why;
    if (copy.key === "chat.failure.truncated" && props.hasReply) {
      return t("chat.failure.truncated.partial");
    }
    return t(copy.key, copy.params);
  };
  const quotaSupport = () => {
    const why = failure();
    if (!why) return null;
    const quota = quotaFailureOf(props.activity.errorCode, why);
    if (quota === null || !quotaFailureOffersSupport(quota, props.viewerIsAdmin === true)) {
      return null;
    }
    const href = props.billingSupportUrl ?? null;
    return href === null ? null : { href, label: t(quotaSupportLabelKey(quota)) };
  };
  // Only a failure that names the Model or Provider layer sends the reader to
  // Settings → Models; a failed tool has its own explanation here.
  const needsModelsSettings = () => failureLooksLikeModel(failure());
  const continueLabel = () => {
    if (props.continueLabel !== undefined) return props.continueLabel;
    if (props.repeatedFailure === true) return t("chat.failure.retry");
    const code = failureCodeOf(props.activity.errorCode, failure());
    if (code === "empty_reply") return t("chat.failure.retry");
    if (code === "truncated") return t("chat.failure.continue");
    if (code === "interrupted") return t("chat.failure.interrupted.continue");
    return t("chat.activity.continue");
  };

  // The Run is still working: a normal completion or a stop ends the live
  // state, and the panel then freezes what the record holds.
  const working = () => !props.failed && !props.stopped && !props.activity.completed;

  // The reader's own online Local Computer, when they have one to switch to.
  const localComputer = (): Computer | null => onlineLocalComputer(props.computers, props.viewerId);
  const localComputerName = (): string => {
    const local = localComputer();
    return local === null ? "" : computerDisplayName(local, props.computers ?? [local]);
  };
  const isBotOwner = (): boolean =>
    props.viewerId !== undefined && props.viewerId === props.botOwner;
  const runBotId = (): string | null => props.activity.bot ?? props.botId ?? null;
  // The quiet hint under a queued wake, chosen by who the reader is and what
  // they have at hand. A missing link target falls back to the plain sentence.
  const queueHintOf = (): QueueHintKind | null => {
    return queueHintKind({
      live: working(),
      settled: queueSettled(),
      botOwner: isBotOwner(),
      queueExhausted: isQueueExhausted(),
      local: localComputer(),
      narrow: narrow(),
      canOpenBotComputer: props.onOpenBotComputerSettings !== undefined && runBotId() !== null,
      canOpenComputers: props.onOpenComputers !== undefined,
    });
  };
  const liveQueueHint = (): QueueHintKind | null => (working() ? queueHintOf() : null);
  const failedQueueHint = (): QueueHintKind | null => (props.failed ? queueHintOf() : null);

  // The Hosted Computer one running action is waiting to wake, when any.
  const wakingTargetOf = (action: ToolAction): Computer | null => {
    if (!working() || action.status !== "running") return null;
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
    if (state === "restoring" || state === "queued" || state === "starting" || state === "asleep") {
      return known;
    }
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
  // A queued wake keeps the ordinary phrase for the first five seconds. A
  // target change, leaving the queue, or the Run ending cancels the wait.
  const queuedTargetKey = createMemo(() => {
    if (!working()) return null;
    const computer = wakingComputer();
    if (!computer || hostedWorkerState(computer, false) !== "queued") return null;
    return `${props.activity.run}:${computer.id}`;
  });
  const queueSettled = createQueueSettle(queuedTargetKey);
  const wakingLabel = (): string | null => {
    const computer = wakingComputer();
    if (!computer) return null;
    const name = computer.space ? t("computer.space") : computer.name;
    if (queueSettled()) return t("chat.activity.queued", { computer: name });
    return t("chat.activity.waking", { computer: name });
  };

  const lastRunningAction = (): ToolAction | null => {
    const actions = props.activity.actions;
    for (let index = actions.length - 1; index >= 0; index -= 1) {
      const action = actions[index];
      if (action?.status === "running") return action;
    }
    return null;
  };

  // Only the newest action can own the gentle state. As soon as the Bot starts
  // or finishes another action, the ordinary working phrase takes over.
  const userActiveAction = (): ToolAction | null => {
    const actions = props.activity.actions;
    const last = actions.at(-1);
    return isUserActiveAction(last) ? (last ?? null) : null;
  };
  const resumedAfterRestart = (): ToolAction | null => {
    if (!working()) return null;
    const last = props.activity.actions.at(-1);
    return isRestartRecoveredAction(last) ? (last ?? null) : null;
  };
  const showingResumedAfterRestart = (): boolean =>
    working() &&
    !props.voiceJobline &&
    wakingLabel() === null &&
    !observer() &&
    lastRunningAction() === null &&
    userActiveAction() === null &&
    resumedAfterRestart() !== null;
  const latestWindowPreview = () => props.activity.windowPreviews?.[0] ?? null;
  const userActiveLabel = (): string => {
    const action = userActiveAction();
    if (!action) return "";
    const previewApp = latestWindowPreview()?.app_name;
    const app = previewApp?.trim() || userActiveSummaryApp(action) || t("chat.activity.thisApp");
    return t("chat.activity.userActive", { app });
  };

  const afterActionSummary = (): string | null => {
    const actions = props.activity.actions;
    const last = actions[actions.length - 1];
    if (!last) return null;
    const summary = actionSummary(last);
    if (summary && isFreeIntentSummary(last.tool, last.server, summary)) {
      return normalizeFreeIntent(summary);
    }
    return actionLabel(last);
  };

  // The first three activity categories of a completed Run, counted before
  // adjacent rows merge. Actions, native web activity, and Subagents keep
  // separate namespaces, and an external tool never borrows a built-in name.
  const categorySummary = createMemo<{ names: string[]; more: boolean } | null>(() => {
    if (observer() || !props.activity.completed || props.failed || props.stopped) return null;
    if (props.activity.actions.length === 0) return null;
    const counts = new Map<string, { name: string; count: number; first: number }>();
    let order = 0;
    const add = (key: string, name: string) => {
      const display = name.trim();
      if (display === "") return;
      const first = order;
      order += 1;
      const known = counts.get(key);
      if (known) known.count += 1;
      else counts.set(key, { name: display, count: 1, first });
    };
    const seenActions = new Set<string>();
    for (const action of props.activity.actions) {
      if (seenActions.has(action.action)) continue;
      seenActions.add(action.action);
      if (action.server == null && APP_ACT_CATEGORY_TOOLS.has(action.tool)) {
        add("builtin:appAct", t("tool.appAct"));
      } else if (action.server != null) {
        add(`external:${action.server}\u0000${action.tool}`, toolDisplayName(action.tool, true));
      } else {
        add(`builtin:${action.tool}`, toolDisplayName(action.tool, false));
      }
    }
    const seenWeb = new Set<string>();
    for (const entry of props.activity.webActivities ?? []) {
      (entry.activities ?? []).forEach((activity, index) => {
        const key = `${entry.step}:${index}`;
        if (seenWeb.has(key)) return;
        seenWeb.add(key);
        const tool = activity.kind === "search" ? "web_search" : "web_fetch";
        add(`builtin:${tool}`, toolDisplayName(tool, false));
      });
    }
    const seenSubagents = new Set<string>();
    for (const node of props.activity.subagents ?? []) {
      if (seenSubagents.has(node.run)) continue;
      seenSubagents.add(node.run);
      add("subagents", t("runDetails.subagents"));
    }
    if (counts.size === 0) return null;
    const sorted = [...counts.values()].sort(
      (left, right) => right.count - left.count || left.first - right.first,
    );
    const names: string[] = [];
    for (const item of sorted) {
      if (names.includes(item.name)) continue;
      names.push(item.name);
    }
    if (names.length === 0) return null;
    return { names: names.slice(0, 3), more: names.length > 3 };
  });

  const categoriesText = (): string => {
    const summary = categorySummary();
    if (!summary) return "";
    const separator = locale() === "zh-CN" ? "、" : ", ";
    const list = summary.names.join(separator);
    return summary.more ? t("chat.activity.categoriesMore", { categories: list }) : list;
  };

  const completedLabel = (): string => {
    const count = props.activity.actions.length;
    return count === 1 ? t("chat.activity.completed.one") : t("chat.activity.completed", { count });
  };

  const completedFullTitle = (): string => {
    const categories = categoriesText();
    return categories === ""
      ? completedLabel()
      : t("chat.activity.withCategories", { completed: completedLabel(), categories });
  };

  // The hidden full sentence is the overflow probe's stable source: when the
  // expanded title falls back to its count, the probe keeps the same width so
  // the measurement cannot oscillate. ActivityTitle owns the DOM probe and
  // reports whether the full sentence exceeds the title's available width.
  const [overflowing, setOverflowing] = createSignal(false);
  const completedVisualTitle = (): string =>
    categorySummary() && props.expanded && overflowing() ? completedLabel() : completedFullTitle();

  // The quiet L0 line: one human phrase in strict priority order, never a
  // bare step number. A Group observer sees only the coarse state.
  const rawTitle = createMemo<{ text: string; kind: TitleKind }>(() => {
    if (working()) {
      const waking = wakingLabel();
      if (waking) return { text: waking, kind: "immediate" };
      if (observer()) return { text: t("chat.activity.thinking"), kind: "immediate" };
      const running = lastRunningAction();
      if (running) {
        const summary = actionSummary(running);
        if (summary) {
          if (isFreeIntentSummary(running.tool, running.server, summary)) {
            return {
              text: t("chat.activity.workingIntent", { intent: normalizeFreeIntent(summary) }),
              kind: "running",
            };
          }
          const target = workingTarget(running);
          if (target) {
            return {
              text: t("chat.activity.workingToolTarget", {
                tool: actionToolName(running),
                target,
              }),
              kind: "running",
            };
          }
        }
        return {
          text: t("chat.activity.workingTool", { tool: actionToolName(running) }),
          kind: "running",
        };
      }
      if (userActiveAction()) return { text: userActiveLabel(), kind: "immediate" };
      if (showingResumedAfterRestart()) {
        return { text: t("chat.activity.resumedAfterRestart"), kind: "immediate" };
      }
      const after = afterActionSummary();
      const doing = plan().find((entry) => entry.state === "doing");
      if (doing && done() > 0) {
        return {
          text: t("chat.activity.planDoing", {
            title: doing.title,
            done: done(),
            total: total(),
          }),
          kind: "immediate",
        };
      }
      if (after) {
        return { text: t("chat.activity.afterAction", { summary: after }), kind: "immediate" };
      }
      if (doing) return { text: doing.title, kind: "immediate" };
      return { text: t("chat.activity.thinking"), kind: "immediate" };
    }
    if (props.stopped) {
      return {
        text: `${t("chat.activity.stopped.title")} · ${t("chat.activity.stopped.kept")}`,
        kind: "immediate",
      };
    }
    if (props.failed) return { text: t("chat.failed"), kind: "immediate" };
    if (props.activity.completed) return { text: completedVisualTitle(), kind: "immediate" };
    return { text: t("chat.working"), kind: "immediate" };
  });
  const title = () => rawTitle().text;

  // Keep a running action title on screen for at least 150ms when it changes
  // to another running title; plan, after-action, resumed, failure, stop,
  // completion, waking, user-active, and locale changes replace it immediately.
  const [shownTitle, setShownTitle] = createSignal(untrack(title));
  let titleShownAt = Date.now();
  let shownTitleKind: TitleKind = untrack(() => rawTitle().kind);
  let shownLocale = untrack(locale);
  let titleTimer: ReturnType<typeof setTimeout> | null = null;
  const commitTitle = (next: string, kind: TitleKind) => {
    setShownTitle(next);
    titleShownAt = Date.now();
    shownTitleKind = kind;
  };
  createEffect(
    () => ({ next: rawTitle(), currentLocale: locale() }),
    ({ next, currentLocale }) => {
      const localeChanged = currentLocale !== shownLocale;
      if (localeChanged) shownLocale = currentLocale;
      if (next.text === untrack(shownTitle)) {
        shownTitleKind = next.kind;
        if (titleTimer !== null) {
          clearTimeout(titleTimer);
          titleTimer = null;
        }
        return;
      }
      const immediate = localeChanged || next.kind !== "running" || shownTitleKind !== "running";
      const elapsed = Date.now() - titleShownAt;
      if (immediate || elapsed >= 150) {
        if (titleTimer !== null) {
          clearTimeout(titleTimer);
          titleTimer = null;
        }
        commitTitle(next.text, next.kind);
        return;
      }
      if (titleTimer === null) {
        titleTimer = setTimeout(() => {
          titleTimer = null;
          const latest = untrack(rawTitle);
          commitTitle(latest.text, latest.kind);
        }, 150 - elapsed);
      }
    },
  );

  onCleanup(() => {
    if (titleTimer !== null) clearTimeout(titleTimer);
  });

  // A row with no real process details is text only: no chevron, no button,
  // and no click. A non-zero Usage counter alone is not a detail.
  const inlineExtras = () =>
    props.activity.actions.length > 0 ||
    (props.activity.subagents?.length ?? 0) > 0 ||
    (props.activity.webActivities?.length ?? 0) > 0 ||
    props.activity.files.length > 0;
  const hasDetails = () => !observer() && (total() > 0 || inlineExtras());

  // A live plan-bearing jobline opens the plan quick look. The original inline
  // panel stays for actions, Files, Subagents, and a failure reason, so nothing
  // the reader could see before becomes unreachable.
  const planPeek = () =>
    props.jobline === true &&
    props.onOpenPlan !== undefined &&
    !props.voiceJobline &&
    working() &&
    plan().length > 0;
  const toggleDetails = () => props.onExpandChange?.(!props.expanded);

  // The elapsed clock runs only while the Run works, and only after 10s does
  // it take any room beside the phrase. It counts active time: the segment
  // since `startedAt` plus what the runtime banked before each Approval or
  // Question wait, so a resumed Run keeps its earlier work and the wait never
  // reads as thinking time.
  const startedMs = (): number | null => {
    const value = props.activity.startedAt;
    if (typeof value !== "string" || value.trim() === "") return null;
    const parsed = Date.parse(value);
    return Number.isFinite(parsed) ? parsed : null;
  };
  const activeMs = () => props.activity.activeMs ?? 0;
  const [now, setNow] = createSignal(Date.now());
  let pausedFor = 0;
  let pausedAt: number | null = null;
  let lastStart: number | null = null;
  createEffect(
    () => (working() && !props.paused ? startedMs() : null),
    (start) => {
      if (start === null) {
        const pausedWorking = untrack(() => working() && props.paused === true);
        if (pausedAt === null && pausedWorking) pausedAt = Date.now();
        else if (!untrack(working)) pausedAt = null;
        return;
      }
      if (lastStart !== start) {
        pausedFor = 0;
        pausedAt = null;
        lastStart = start;
      }
      if (pausedAt !== null) {
        pausedFor += Math.max(0, Date.now() - pausedAt);
        pausedAt = null;
      }
      setNow(Date.now() - pausedFor);
      const timer = setInterval(() => setNow(Date.now() - pausedFor), 1000);
      return () => clearInterval(timer);
    },
  );
  const elapsedSeconds = (): number => {
    if (!working()) return 0;
    const start = startedMs();
    if (start === null) return 0;
    return Math.max(0, Math.floor((activeMs() + now() - start) / 1000));
  };
  const elapsedLabel = (): string | null => {
    const seconds = elapsedSeconds();
    if (seconds < 10) return null;
    if (seconds < 60) return `${seconds}s`;
    if (seconds < 3600) return `${Math.floor(seconds / 60)}m ${seconds % 60}s`;
    return `${Math.floor(seconds / 3600)}h ${Math.floor((seconds % 3600) / 60)}m`;
  };
  // The step the Run is on, by the record's own count, shown only while the
  // Run works: a Run that has not reached its first step, and every ended
  // Run, names none.
  const stepLabel = (): string | null => {
    const step = props.activity.step;
    return working() && step > 0 ? t("chat.activity.step", { count: step }) : null;
  };

  const subagentList = () => props.activity.subagents ?? [];
  const webSteps = () => props.activity.webActivities ?? [];
  const flow = createMemo(() => buildFlow(props.activity.actions, subagentList(), webSteps()));
  const limit = () => visibleActionCount(narrow());
  const [earlierOpen, setEarlierOpen] = createSignal(false);
  const [continuing, setContinuing] = createSignal(false);
  const handleContinue = () => {
    if (continuing() || props.continueDisabled || !props.onContinue) return;
    setContinuing(true);
    void Promise.resolve(props.onContinue()).finally(() => setContinuing(false));
  };
  const earlierCount = () => Math.max(0, flow().length - limit());
  const visibleEntries = () => (earlierOpen() ? flow() : flow().slice(-limit()));
  // Only another Run folds the earlier list back; new actions keep what the
  // reader opened on this Run.
  let shownRun: string | undefined;
  createEffect(
    () => props.activity.run,
    (run) => {
      if (shownRun !== undefined && run !== shownRun) setEarlierOpen(false);
      shownRun = run;
    },
  );

  // The machine one action ran on, when it is not Home. A Chat whose page has
  // not said where Home is leaves the row alone.
  const actionComputer = (action: ToolAction): string | null => {
    const home = props.homeComputer;
    const target = (action as LocatedAction).computer;
    if (!home || !target || target === home) return null;
    return computerNameOf(target, props.computers, props.computerNames);
  };

  // A new flow entry keeps the open panel pinned to the action flow's bottom
  // edge. Opening the earlier list does not change this signature, and a
  // reader who scrolled up or opened the earlier list is never pulled down.
  const streamSignature = () =>
    flow()
      .map((entry) =>
        entry.kind === "action"
          ? `a:${entry.items.map((action) => `${action.action}:${action.status}:${action.resultHint ?? ""}`).join(",")}`
          : entry.kind === "web"
            ? `w:${entry.step}:${entry.activity.kind}:${webActivityTarget(entry.activity) ?? ""}`
            : `s:${entry.node.run}:${entry.node.status}`,
      )
      .join("|");
  let panelElement: HTMLDivElement | undefined;
  let flowElement: HTMLOListElement | undefined;
  let boundScroller: HTMLElement | undefined;
  let pinnedToFlow = true;
  let programmaticScrollTop: number | null = null;
  let lastScrollTop = 0;
  let expandedOnce = false;
  let expandedRun: string | undefined;
  let lastStreamSignature: string | null = null;
  const flowBottom = (scroller: HTMLElement): number | null => {
    const flow = flowElement;
    if (!flow) return null;
    return (
      flow.getBoundingClientRect().bottom -
      scroller.getBoundingClientRect().top +
      scroller.scrollTop
    );
  };
  const nearFlowBottom = (scroller: HTMLElement): boolean => {
    const bottom = flowBottom(scroller);
    if (bottom === null) return true;
    return scroller.scrollTop + scroller.clientHeight >= bottom - 4;
  };
  function onScrollerScroll() {
    const scroller = boundScroller;
    if (!scroller) return;
    const top = scroller.scrollTop;
    if (programmaticScrollTop !== null && Math.abs(top - programmaticScrollTop) < 1) {
      programmaticScrollTop = null;
      lastScrollTop = top;
      return;
    }
    programmaticScrollTop = null;
    if (top < lastScrollTop - 1) pinnedToFlow = false;
    else pinnedToFlow = nearFlowBottom(scroller);
    lastScrollTop = top;
  }
  function bindScroller(scroller: HTMLElement | undefined) {
    if (boundScroller === scroller) return;
    boundScroller?.removeEventListener("scroll", onScrollerScroll);
    boundScroller = scroller;
    if (scroller) {
      lastScrollTop = scroller.scrollTop;
      scroller.addEventListener("scroll", onScrollerScroll);
    }
  }
  function alignToFlow() {
    queueMicrotask(() => {
      if (!panelElement?.isConnected || !flowElement?.isConnected) return;
      const scroller = panelElement.closest<HTMLElement>(".chat__live");
      if (!scroller) {
        bindScroller(undefined);
        return;
      }
      bindScroller(scroller);
      const bottom = flowBottom(scroller);
      if (bottom === null) return;
      const next = Math.max(0, bottom - scroller.clientHeight + 4);
      programmaticScrollTop = next;
      scroller.scrollTop = next;
      programmaticScrollTop = scroller.scrollTop;
      lastScrollTop = scroller.scrollTop;
    });
  }
  createEffect(
    () => {
      const open = props.expanded && hasDetails();
      return {
        open,
        signature: open ? streamSignature() : null,
        run: props.activity.run,
        earlier: earlierOpen(),
      };
    },
    ({ open, signature, run, earlier }) => {
      if (!open || signature === null) {
        expandedOnce = false;
        lastStreamSignature = null;
        bindScroller(undefined);
        return;
      }
      if (!expandedOnce || expandedRun !== run) {
        expandedOnce = true;
        expandedRun = run;
        pinnedToFlow = true;
        programmaticScrollTop = null;
        lastStreamSignature = signature;
        alignToFlow();
        return;
      }
      if (signature === lastStreamSignature) return;
      lastStreamSignature = signature;
      if (pinnedToFlow && !earlier) alignToFlow();
    },
  );
  onCleanup(() => bindScroller(undefined));

  const showLive = () =>
    working() &&
    userActiveAction() === null &&
    !props.activity.actions.some((action) => action.status === "running");
  const liveText = () =>
    props.activity.actions.length === 0 && subagentList().length === 0 && webSteps().length === 0
      ? t("chat.activity.thinking")
      : t("chat.activity.thinkingNext");

  const botState = () =>
    props.failed ? "blocked" : props.stopped ? "idle" : working() ? "working" : "idle";
  const avatarPose = (): "still" | "front" => {
    const engine = props.botPicture?.engine;
    if (engine === "cat_coats" || engine === "cat_ears") return "still";
    return working() ? "front" : "still";
  };
  const summaryTitle = () =>
    props.voiceJobline && props.jobline && working() ? t("runDetails.viewProcess") : shownTitle();
  const tooltipTitle = () => (categorySummary() ? completedFullTitle() : title());

  const Summary = () => (
    <>
      <Show
        when={props.jobline}
        fallback={
          <BotAvatar
            name={props.botName}
            picture={props.botPicture}
            state={botState()}
            pose={avatarPose()}
            showDot={false}
            size="sm"
          />
        }
      >
        <Show
          when={working()}
          fallback={
            <Icon
              name={props.failed ? "alert" : props.stopped ? "stop" : "check"}
              size="sm"
              class="activity__job-mark"
            />
          }
        >
          <Spinner size="sm" class="activity__job-spin" paused={props.paused} />
        </Show>
      </Show>
      <Show when={props.showBot}>
        <span class="activity__bot">{props.botName}</span>
      </Show>
      <Show when={props.failed && !props.jobline}>
        <Icon name="alert" size="sm" />
      </Show>
      <ActivityTitle
        summary={summaryTitle()}
        full={tooltipTitle()}
        measure={categorySummary() ? completedFullTitle() : undefined}
        onOverflow={(overflow) => setOverflowing(overflow)}
      />
      {/* The quiet pace is visual only: aria-hidden keeps the step count and
          each second out of the polite live region while the phrase still
          announces. */}
      <Show when={stepLabel() || elapsedLabel()}>
        <span class="activity__pace" aria-hidden="true">
          <Show when={stepLabel()}>{(step) => <span class="activity__step">{step()}</span>}</Show>
          <Show when={stepLabel() !== null && elapsedLabel() !== null}> · </Show>
          <Show when={elapsedLabel()}>
            {(label) => <span class="activity__elapsed">{label()}</span>}
          </Show>
        </span>
      </Show>
    </>
  );

  // The sources a web tool's row left behind, folded behind one quiet control
  // so a long result list never makes the row unreadable.
  const SourcesFold = (fold: { sources: readonly WebSource[] }) => (
    <Show when={fold.sources.length > 0}>
      <Disclosure class="activity__sources" summary={t("chat.activity.sources")}>
        <WebSources sources={fold.sources} limit={CARD_SOURCE_LIMIT} />
      </Disclosure>
    </Show>
  );

  const usageTotal = (): number => {
    const usage = props.activity.usage;
    if (!usage) return 0;
    return [usage.uncached_input, usage.cache_read, usage.cache_write, usage.output].reduce<number>(
      (total, value) => total + (Number.isFinite(value) ? Math.max(0, value) : 0),
      0,
    );
  };
  const usageCacheHit = (): number | null => {
    const usage = props.activity.usage;
    if (!usage) return null;
    const hit = cacheHitPercent(usage);
    return hit !== null && hit > 0 ? hit : null;
  };
  const showUsage = () =>
    props.activity.completed === true &&
    !props.failed &&
    !props.stopped &&
    hasDetails() &&
    props.onInspect !== undefined &&
    usageTotal() > 0;
  const UsageRow = () => {
    const [narrowUsage, setNarrowUsage] = createSignal(untrack(() => narrow()));
    let button: HTMLButtonElement | undefined;
    let observer: ResizeObserver | undefined;
    let disposed = false;
    const measure = () => {
      if (!button) return;
      const panel = button.closest<HTMLElement>(".activity__panel");
      const width = button.clientWidth > 0 ? button.clientWidth : (panel?.clientWidth ?? 0);
      if (width <= 0) return;
      setNarrowUsage(width <= 280);
    };
    createEffect(
      () => props.activity.run,
      () => {
        if (button && typeof ResizeObserver !== "undefined") {
          observer?.disconnect();
          observer = new ResizeObserver(() => measure());
          observer.observe(button);
          const panel = button.closest<HTMLElement>(".activity__panel");
          if (panel) observer.observe(panel);
        }
        queueMicrotask(() => {
          if (!disposed) measure();
        });
      },
    );
    onCleanup(() => {
      disposed = true;
      observer?.disconnect();
    });
    const body = () => {
      const tokens = t("chat.activity.usageTokens", { tokens: compactTokens(usageTotal()) });
      const hit = usageCacheHit();
      if (hit === null) return tokens;
      return `${tokens} · ${t("runDetails.cachePercent", { percent: percentLabel(hit) })}`;
    };
    const label = () => `${t("runDetails.usage")} · ${body()}`;
    const showPrefix = () => !(locale() === "en-US" && narrowUsage());
    return (
      <Button
        variant="ghost"
        class="activity__usage"
        ariaHasPopup="dialog"
        ariaLabel={label()}
        ref={(element) => {
          button = element;
        }}
        onClick={(event) =>
          props.onInspect?.(props.activity.run, { kind: "usage" }, event.currentTarget)
        }
      >
        <span class="activity__usage-text">
          <Show when={showPrefix()}>
            <span>{t("runDetails.usage")} · </span>
          </Show>
          {body()}
        </span>
        <Icon name="chevron-right" size="sm" />
      </Button>
    );
  };

  const ActionRow = (row: { item: FlowActionItem }) => {
    const first = () => row.item.items[0];
    const desktopApp = () => {
      const action = first();
      return action ? isDesktopAppAction(action) : false;
    };
    // A merged desktop-app row shows the live tail's state rather than the
    // state its first action settled in.
    const status = () => {
      const items = row.item.items;
      if (items.some((item) => item.status === "running")) return "running";
      if (items.some((item) => item.status === "failed")) return "failed";
      return first()?.status ?? "unknown";
    };
    const yielded = () => row.item.items.length === 1 && isUserActiveAction(first());
    const userActive = () => yielded() && userActiveAction()?.action === first()?.action;
    // The recorded failure stays intact for details and data-status; only its
    // presentation becomes a neutral cooperative-yield state.
    const displayStatus = (): ToolAction["status"] => (yielded() ? "unknown" : status());
    // The Action the full record lands on: the group's first action, or its
    // latest failure if one ever belongs to the row.
    const focusAction = () => {
      const items = row.item.items;
      for (let index = items.length - 1; index >= 0; index -= 1) {
        const action = items[index];
        if (action?.status === "failed") return action.action;
      }
      return items[0]?.action;
    };
    const sources = () => (row.item.items.length === 1 ? webSourcesOf(first()?.sources) : []);
    const desktopIntent = () => {
      const action = first();
      return action && desktopApp() ? desktopAppIntent(action) : null;
    };
    const label = () => {
      const action = first();
      if (!action) return "";
      if (userActive()) {
        const previewApp = latestWindowPreview()?.app_name;
        const app =
          previewApp?.trim() || userActiveSummaryApp(action) || t("chat.activity.thisApp");
        return t("chat.activity.userActive", { app });
      }
      if (desktopApp()) {
        const name = t("chat.activity.computerActions");
        const count = row.item.items.length;
        const intent = desktopIntent();
        if (intent !== null) {
          return count > 1
            ? t("chat.activity.computerActions.intentCount", {
                label: name,
                count,
                intent,
              })
            : t("chat.activity.computerActions.intent", { label: name, intent });
        }
        const rawFallback = displaySummary(action);
        const defaultName = actionToolName(action);
        const fallback =
          rawFallback !== null &&
          rawFallback !== action.tool &&
          rawFallback !== defaultName &&
          rawFallback !== name
            ? count > 1 && action.tool === "app_act" && rawFallback.includes(" · ")
              ? rawFallback.slice(0, rawFallback.indexOf(" · ")).trim() || null
              : rawFallback
            : null;
        if (fallback !== null) {
          return count > 1
            ? t("chat.activity.computerActions.intentCount", {
                label: name,
                count,
                intent: fallback,
              })
            : t("chat.activity.computerActions.intent", { label: name, intent: fallback });
        }
        return count > 1 ? t("chat.activity.computerActions.count", { label: name, count }) : name;
      }
      if (row.item.items.length > 1) {
        return mergedText(actionLabel(action), row.item.items.length);
      }
      return actionLabel(action);
    };
    const hint = () => {
      if (yielded()) return null;
      // A merged row names several actions, so one step's cue would misstate
      // the group; only a single row carries its localized result cue.
      if (row.item.items.length > 1) return null;
      const action = first();
      if (!action) return null;
      const rawHint = action.resultHint?.trim() ?? "";
      const displayHint = rawHint === "" ? null : localizeResultHint(rawHint);
      if (displayHint === null) return null;
      // A summary that already says what the cue says (for instance a shell
      // summary `exit 3` and its `exit 3` result hint) must not repeat below it.
      const rawSummary = actionSummary(action) ?? "";
      const shownSummary = displaySummary(action) ?? rawSummary;
      return shownSummary.includes(rawHint) ||
        rawSummary.includes(rawHint) ||
        shownSummary.includes(displayHint) ||
        rawSummary.includes(displayHint)
        ? null
        : displayHint;
    };
    const computer = () => {
      const action = first();
      return action ? actionComputer(action) : null;
    };
    const modifierClasses = () =>
      [
        yielded() ? "activity__row--user-active" : "",
        displayStatus() === "failed" ? "activity__row--failed" : "",
        displayStatus() === "running" ? "activity__row--running" : "",
      ]
        .filter((name) => name !== "")
        .join(" ");
    const rowClass = () =>
      ["activity__row", "activity__row--action", modifierClasses()].filter(Boolean).join(" ");
    const buttonClass = () =>
      ["activity__row-btn", "activity__row--action", modifierClasses()].filter(Boolean).join(" ");
    const canInspect = () =>
      finePointer() && (props.onInspect !== undefined || props.onOpenRun !== undefined);
    const body = () => (
      <>
        <Show
          when={desktopApp()}
          fallback={
            <span
              class={`activity__mark activity__mark--${markClass(displayStatus())}`}
              role="img"
              aria-label={yielded() ? label() : statusLabel(displayStatus())}
            />
          }
        >
          <span
            class={`activity__app-mark activity__app-mark--${markClass(displayStatus())}`}
            role="img"
            aria-label={yielded() ? label() : statusLabel(displayStatus())}
          >
            <Icon name="pointer" size="sm" />
          </span>
        </Show>
        <Show when={computer()}>
          {(name) => (
            <span class="activity__computer">
              {t("chatActions.action.computer", { computer: name() })}
            </span>
          )}
        </Show>
        <span class="activity__row-text">
          <span class="activity__row-label">{label()}</span>
          <Show when={hint()}>{(value) => <span class="activity__hint"> · {value()}</span>}</Show>
        </span>
      </>
    );
    return (
      <>
        <Show
          when={canInspect()}
          fallback={
            <div
              class={rowClass()}
              data-action={first()?.action}
              data-status={status()}
              data-count={row.item.items.length > 1 ? row.item.items.length : undefined}
            >
              {body()}
            </div>
          }
        >
          <Button
            variant="ghost"
            class={buttonClass()}
            data-action={first()?.action}
            data-status={status()}
            data-count={row.item.items.length > 1 ? String(row.item.items.length) : undefined}
            ariaHasPopup="dialog"
            onClick={(event) => {
              const action = focusAction();
              if (props.onInspect && action !== undefined) {
                props.onInspect(
                  props.activity.run,
                  { kind: "action", action },
                  event.currentTarget,
                );
              } else {
                props.onOpenRun?.(props.activity.run, event.currentTarget, action);
              }
            }}
          >
            {body()}
            <Icon name="chevron-down" size="sm" class="activity__row-chev" />
          </Button>
        </Show>
        <SourcesFold sources={sources()} />
      </>
    );
  };

  // One native web search or page read the Model ran inside its reply. It is
  // never a tool action, so the row says what it reached and folds its sources
  // without pretending the Bot called a Computer.
  const WebRow = (row: { item: FlowWebItem }) => {
    const activity = () => row.item.activity;
    const sources = () => webSourcesOf(activity().sources);
    const label = () => webActivityLabel(activity());
    const hint = () =>
      sources().length === 0
        ? null
        : t(
            sources().length === 1
              ? "chat.activity.hint.sources.one"
              : "chat.activity.hint.sources",
            { count: sources().length },
          );
    return (
      <>
        <div class="activity__row activity__row--web" data-web-activity={activity().kind}>
          <span class="activity__web-mark" aria-hidden="true">
            <Icon name={activity().kind === "search" ? "search" : "globe"} size="sm" />
          </span>
          <span class="activity__row-text">
            <span class="activity__row-label">{label()}</span>
            <Show when={hint()}>{(value) => <span class="activity__hint"> · {value()}</span>}</Show>
          </span>
        </div>
        <SourcesFold sources={sources()} />
      </>
    );
  };

  const SubagentRow = (row: { node: SubagentActivity }) => {
    const title = () => cleanWorkTitle(row.node.title);
    const status = () => row.node.status;
    const label = () => {
      const named = title();
      if (status() === "running") {
        return named
          ? t("chat.activity.subagentRunning", { title: named })
          : t("chat.activity.subagentRunningOnly");
      }
      if (status() === "succeeded") {
        return named
          ? t("chat.activity.subagentSucceeded", { title: named })
          : t("chat.activity.subagentSucceededOnly");
      }
      if (status() === "failed") {
        return named
          ? t("chat.activity.subagentFailed", { title: named })
          : t("chat.activity.subagentFailedOnly");
      }
      return named
        ? t("chat.activity.subagentStopped", { title: named })
        : t("chat.activity.subagentStoppedOnly");
    };
    const rowClass = () =>
      [
        "activity__row",
        "activity__row--subagent",
        status() === "failed" ? "activity__row--failed" : "",
      ]
        .filter((name) => name !== "")
        .join(" ");
    const buttonClass = () =>
      [
        "activity__row-btn",
        "activity__row--subagent",
        status() === "failed" ? "activity__row--failed" : "",
      ]
        .filter((name) => name !== "")
        .join(" ");
    const body = () => (
      <>
        <span
          class={`activity__mark activity__mark--${status() === "stopped" ? "stopped" : status()}`}
          aria-hidden="true"
        />
        <span class="activity__row-text">
          <span class="activity__row-label">{label()}</span>
        </span>
      </>
    );
    return (
      <Show
        when={finePointer() && props.onOpenRun !== undefined}
        fallback={
          <div class={rowClass()} data-subagent={row.node.run} data-status={status()}>
            {body()}
          </div>
        }
      >
        <Button
          variant="ghost"
          class={buttonClass()}
          data-subagent={row.node.run}
          data-status={status()}
          ariaHasPopup="dialog"
          onClick={(event) => props.onOpenRun?.(row.node.run, event.currentTarget)}
        >
          {body()}
          <Icon name="chevron-down" size="sm" class="activity__row-chev" />
        </Button>
      </Show>
    );
  };

  // The hinted next step opens the Bot's own Computer settings (or the
  // Computer add flow). Neither path stops the Run or its queue entry.
  const openBotComputerSettings = () => {
    const bot = runBotId();
    if (bot !== null) props.onOpenBotComputerSettings?.(bot);
  };

  return (
    <article
      class={`activity activity--${
        props.failed ? "failed" : props.stopped ? "stopped" : working() ? "working" : "completed"
      }${showingResumedAfterRestart() ? " activity--resumed" : ""}`}
      data-run={props.activity.run}
    >
      <div
        class={`activity__summary${props.jobline ? " activity__summary--jobline" : ""}`}
        aria-live="polite"
      >
        <Show
          when={hasDetails()}
          fallback={
            <div class="activity__head">
              <Summary />
            </div>
          }
        >
          <Button
            variant="ghost"
            class={planPeek() ? "activity__head activity__head--plan" : "activity__head"}
            ariaLabel={
              categorySummary()
                ? props.showBot
                  ? `${props.botName} · ${completedFullTitle()}`
                  : completedFullTitle()
                : undefined
            }
            ariaHasPopup={planPeek() ? "dialog" : undefined}
            ariaExpanded={planPeek() ? undefined : props.expanded}
            ariaControls={planPeek() ? undefined : panelId}
            onClick={(event) => {
              if (planPeek()) props.onOpenPlan?.(props.activity.run, event.currentTarget);
              else toggleDetails();
            }}
          >
            <Summary />
            <Icon
              name={planPeek() ? "chevron-right" : "chevron-down"}
              size="sm"
              class="activity__chev"
            />
          </Button>
          <Show when={planPeek() && (inlineExtras() || props.expanded)}>
            <Button
              variant="ghost"
              class="activity__plan-details"
              ariaExpanded={props.expanded}
              ariaControls={panelId}
              onClick={toggleDetails}
            >
              {props.expanded ? t("approval.showLess") : t("runDetails.viewDetails")}
            </Button>
          </Show>
        </Show>
      </div>
      <Show when={working() && !observer() && (props.activity.windowPreviews?.length ?? 0) > 0}>
        <section class="activity__previews" aria-label={t("chat.activity.windowPreviews")}>
          <For each={(props.activity.windowPreviews ?? []).slice(0, 2)}>
            {(preview) => <WindowPreviewCard run={props.activity.run} preview={preview} />}
          </For>
        </section>
      </Show>
      <Show when={liveQueueHint()}>
        {(kind) => (
          <QueueHint
            class="activity__queue-hint"
            data-queue-hint={kind()}
            live
            kind={kind()}
            localComputer={localComputerName()}
            onUseLocal={openBotComputerSettings}
            onAddLocal={() => props.onOpenComputers?.()}
          />
        )}
      </Show>
      <Show when={props.failed && !observer() && failure() !== null}>
        <div class="activity__failure">
          <Show when={reason()}>
            {(why) => (
              <p class="activity__reason" role="alert">
                {t("chat.activity.reason", { reason: why() })}
              </p>
            )}
          </Show>
          <Show when={failedQueueHint()}>
            {(kind) => (
              <QueueHint
                class="activity__queue-hint activity__queue-hint--panel"
                data-queue-hint={kind()}
                live={false}
                kind={kind()}
                localComputer={localComputerName()}
                onUseLocal={openBotComputerSettings}
                onAddLocal={() => props.onOpenComputers?.()}
              />
            )}
          </Show>
          <Show when={quotaSupport()}>
            {(support) => <CreditSupportLink href={support().href} label={support().label} />}
          </Show>
          <Show when={props.failed && props.onContinue && !isOfflineComputerFailure()}>
            <Button
              variant="ghost"
              class="activity__details"
              disabled={continuing() || props.continueDisabled === true}
              onClick={handleContinue}
            >
              {continueLabel()}
            </Button>
          </Show>
          <Show when={props.failed && needsModelsSettings() && props.onOpenSettingsModels}>
            <Button
              variant="ghost"
              class="activity__details"
              onClick={() => props.onOpenSettingsModels?.()}
            >
              {t("runDetails.openModels")}
            </Button>
          </Show>
        </div>
      </Show>
      <Show when={props.stopped && !observer() && props.onContinue}>
        <div class="activity__stopped">
          <Button
            variant="ghost"
            class="activity__details"
            disabled={continuing() || props.continueDisabled === true}
            onClick={handleContinue}
          >
            {continueLabel()}
          </Button>
        </div>
      </Show>
      <Show when={props.expanded && hasDetails()}>
        <div
          id={panelId}
          class="activity__panel"
          ref={(element) => {
            panelElement = element;
            bindScroller(element.closest<HTMLElement>(".chat__live") ?? undefined);
          }}
        >
          <Show when={categorySummary() && overflowing() && props.expanded}>
            <p class="activity__full-kinds" data-activity-full-kinds aria-hidden="true">
              {categoriesText()}
            </p>
          </Show>
          <Show when={!planPeek() && plan().length > 0}>
            <p class="activity__label">
              <span>{t("chat.activity.plan")}</span>
              <span class="activity__label-count">
                {t("chat.activity.plan.count", { done: done(), total: total() })}
              </span>
            </p>
            <ol class="activity__plan" aria-label={t("chat.activity.plan")}>
              <For each={plan()}>
                {(entry) => (
                  <li
                    class={`activity__plan-entry activity__plan-entry--${planEntryClass(
                      entry.state,
                      props.activity.completed === true,
                    )}`}
                  >
                    <span class="activity__plan-mark" aria-hidden="true">
                      <Show
                        when={entry.state === "done"}
                        fallback={<i class="activity__plan-dot" />}
                      >
                        <Icon name="check" size="sm" />
                      </Show>
                    </span>
                    <span class="activity__plan-title">{entry.title}</span>
                    <span class="activity__plan-state">
                      {planStateOf(entry.state, props.activity.completed === true)}
                    </span>
                  </li>
                )}
              </For>
            </ol>
          </Show>
          <div class="activity__stream">
            <Show when={earlierCount() > 0 && !earlierOpen()}>
              <Button
                variant="ghost"
                class="activity__earlier"
                onClick={() => setEarlierOpen(true)}
              >
                {t(earlierCount() === 1 ? "chat.activity.earlier.one" : "chat.activity.earlier", {
                  count: earlierCount(),
                })}
              </Button>
            </Show>
            <Show when={visibleEntries().length > 0}>
              <ol
                class="activity__flow"
                ref={(element) => {
                  flowElement = element;
                }}
              >
                <For each={visibleEntries()}>
                  {(item) => (
                    <li class="activity__flow-item">
                      {item.kind === "action" ? (
                        <ActionRow item={item} />
                      ) : item.kind === "web" ? (
                        <WebRow item={item} />
                      ) : (
                        <SubagentRow node={item.node} />
                      )}
                    </li>
                  )}
                </For>
              </ol>
            </Show>
          </div>
          <Show when={props.activity.files.length > 0}>
            <div class="activity__files">
              <For each={props.activity.files}>
                {(id) => <FileCard id={id} file={props.files[id] ?? null} />}
              </For>
            </div>
          </Show>
          <Show when={showLive()}>
            <p class="activity__live">
              <Spinner size="sm" class="activity__live-mark" paused={props.paused} />
              <span>{liveText()}</span>
            </p>
          </Show>
          <Show when={showUsage()}>
            <UsageRow />
          </Show>
          <Show when={props.onOpenRun}>
            <Button
              variant="ghost"
              class="activity__view-full"
              ariaHasPopup="dialog"
              onClick={(event) => props.onOpenRun?.(props.activity.run, event.currentTarget)}
            >
              {t("chat.activity.viewFull")}
            </Button>
          </Show>
        </div>
      </Show>
    </article>
  );
}

function ActivityTitle(props: {
  summary: string;
  full: string;
  measure?: string;
  onOverflow?: (overflow: boolean) => void;
}) {
  const [anchor, setAnchor] = createSignal<HTMLSpanElement>();
  const tip = useTooltip({
    content: () => props.full,
    anchor,
    describe: () => false,
  });
  let wrapElement: HTMLSpanElement | undefined;
  let titleElement: HTMLSpanElement | undefined;
  let measureElement: HTMLSpanElement | undefined;
  let observer: ResizeObserver | undefined;
  let disposed = false;
  const measureOverflow = () => {
    if (disposed) return;
    const title = titleElement;
    const measure = measureElement;
    if (!title || !measure || !props.measure) {
      props.onOverflow?.(false);
      return;
    }
    const widthOf = (element: HTMLElement | null | undefined): number => {
      if (!element) return 0;
      const rect = element.getBoundingClientRect().width;
      return rect > 0 ? rect : element.clientWidth;
    };
    const wrap = wrapElement;
    const head = wrap?.parentElement ?? null;
    const summary = head?.parentElement ?? null;
    const titleWidth = widthOf(title);
    const available = (widthOf(wrap) || titleWidth) + Math.max(0, widthOf(summary) - widthOf(head));
    props.onOverflow?.(measure.scrollWidth > available + 1);
  };
  const observe = () => {
    observer?.disconnect();
    observer = undefined;
    if (!props.measure || typeof ResizeObserver === "undefined") return;
    observer = new ResizeObserver(() => measureOverflow());
    const targets = [
      wrapElement,
      titleElement,
      measureElement,
      wrapElement?.parentElement,
      wrapElement?.parentElement?.parentElement,
    ];
    for (const target of targets) {
      if (target) observer.observe(target);
    }
  };
  createEffect(
    () => props.measure,
    () => {
      queueMicrotask(() => {
        if (disposed) return;
        observe();
        measureOverflow();
      });
    },
  );
  if (typeof document !== "undefined" && document.fonts?.ready) {
    void document.fonts.ready.then(() => {
      if (!disposed) measureOverflow();
    });
  }
  if (typeof window !== "undefined") {
    window.addEventListener("resize", measureOverflow);
  }
  onCleanup(() => {
    disposed = true;
    observer?.disconnect();
    if (typeof window !== "undefined") {
      window.removeEventListener("resize", measureOverflow);
    }
  });
  return (
    <>
      <span
        class="activity__title-wrap"
        data-activity-title-wrap
        ref={(element) => {
          wrapElement = element;
        }}
      >
        {/* biome-ignore lint/a11y/noStaticElementInteractions: hover-only tooltip revealing the full activity title when shortened. */}
        <span
          ref={(element) => {
            setAnchor(element);
            titleElement = element;
          }}
          class="activity__title"
          data-activity-title
          onMouseEnter={tip.onMouseEnter}
          onMouseLeave={tip.onMouseLeave}
          onPointerDown={tip.onPointerDown}
        >
          {props.summary}
        </span>
        <Show when={props.measure}>
          {(text) => (
            <span
              class="activity__title-measure"
              data-activity-title-measure
              aria-hidden="true"
              ref={(element) => {
                measureElement = element;
              }}
            >
              {text()}
            </span>
          )}
        </Show>
      </span>
      <TooltipPopover
        anchor={anchor()}
        open={tip.open()}
        tooltipId={tip.tooltipId}
        content={props.full}
        onClose={tip.hide}
      />
    </>
  );
}
