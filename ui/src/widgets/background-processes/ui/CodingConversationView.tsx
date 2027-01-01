// One Coding Agent conversation, read as a calm transcript: the Bot's
// instructions on the right, the agent's replies on the left, and at most one
// neutral status line at the end. The view is strictly read-only; copying the
// safe resume handle and stopping this exact process live behind the header's
// info popover. Exiting a tool is not a user task: every ending reads the same.

import {
  createEffect,
  createMemo,
  createSignal,
  createUniqueId,
  For,
  Match,
  onCleanup,
  onSettled,
  Show,
  Switch,
  untrack,
} from "solid-js";
import { createDiagramLightbox } from "@/entities/file";
import { type Commands, ProtocolError } from "@/shared/api";
import { type Locale, locale, t } from "@/shared/i18n";
import {
  type BackgroundProcessConversation,
  type BackgroundProcessConversationTurn,
  type BackgroundProcessItem,
  type BackgroundProcessSnapshot,
  type CodingAgentKind,
  codingAgentKind,
  codingAgentLabel,
  watchProcessChanges,
} from "@/shared/lib/computers";
import {
  dateTimeLabel,
  dayLabel,
  effectiveTimeZone,
  timeOfDay,
  zonedDayNumber,
} from "@/shared/lib/format";
import { useReducedMotion } from "@/shared/lib/interaction";
import { createHistoryDialog } from "@/shared/lib/navigation";
import Button from "@/shared/ui/Button";
import CopyButton from "@/shared/ui/CopyButton";
import DialogShell from "@/shared/ui/DialogShell";
import Icon from "@/shared/ui/Icon";
import IconButton from "@/shared/ui/IconButton";
import Markdown from "@/shared/ui/Markdown";
import Popover from "@/shared/ui/Popover";
import RunStatusMark from "@/shared/ui/RunStatusMark";
import { LoadingState } from "@/shared/ui/Spinner";
import "./CodingConversationView.css";

// The view polls gently only while the process runs; a wake from the Space
// re-reads at any time while the surface is open, including after the end.
const CONVERSATION_POLL_MS = 2_500;
const RECENCY_TICK_MS = 15_000;
const FOLLOW_THRESHOLD_PX = 48;
const TURN_SEPARATOR_MINUTES = 5;
const PROMPT_LINE_LIMIT = 12;
const PROMPT_CHAR_LIMIT = 600;
const JUMP_SETTLE_MS = 600;

type ConversationFailure = "hidden" | "offline" | "expired" | "unsupported";

export interface CodingConversationViewProps {
  computer: string;
  /** The Computer session whose turn the reader asked for. */
  sessionId: string;
  commands: Commands;
  /** Dismisses the whole surface. */
  onClose: () => void;
  /** True when the view sits above another surface (a Run reader). */
  hasParent?: boolean;
  /** Returns to the surface underneath; absent when this view is the root. */
  onBack?: () => void;
  /** The turn to bring into view when the reader arrived from a Run. */
  focusProcessSessionId?: string | null;
  /** The row the reader opened, so its name and tool show while the first read is in flight. */
  seed?: BackgroundProcessItem | null;
  /** A host that keeps its own process list re-reads it after a stop. */
  onChanged?: () => void;
  /** Where focus returns when the dialog closes (a header pill, when it opened this view). */
  restoreFocus?: HTMLElement | null | (() => HTMLElement | undefined);
  /** The work name the directory or entry resolved; falls back to the snapshot label. */
  title?: string;
  /** The Bot shown in the subline and the info popover; omitted when unknown. */
  botName?: string;
  /** The Computer display name in the info popover; omitted when unknown. */
  computerName?: string;
  /** Shows the footer's Switch control; the host opens the switching directory. */
  onSwitchConversation?: () => void;
  /** Shows the footer's return control back to the source message or chat. */
  onReturnToOrigin?: () => void;
  /** The return control's words; defaults to the message wording. */
  returnLabel?: string;
  /** The reading position key; defaults to `${computer}\0${sessionId}`. */
  positionKey?: string;
  /** True on phones, where the reader owns one history step for system Back. */
  mobile?: boolean;
  /** Take over the current history entry instead of pushing a new step (opened from a dialog step). */
  replaceHistory?: boolean;
  /** The host asks this layer to step back over its own history entry. */
  closing?: boolean;
}

// The one entry control shared by a background process row and a Run's
// process_start detail: an icon and words, never a bare symbol.
export function ViewConversationButton(props: {
  onClick: () => void;
  class?: string;
  /** The button itself, for a host that returns focus to it after a child view. */
  ref?: (element: HTMLButtonElement) => void;
}) {
  return (
    <Button
      variant="link"
      size="sm"
      icon="coding"
      class={["coding-conv-entry", props.class ?? ""].filter(Boolean).join(" ")}
      ref={props.ref}
      onClick={props.onClick}
    >
      {t("chat.processes.conversation.open")}
    </Button>
  );
}

// The parser names a failure in the Computer's English sentence so the record
// keeps one authority for it. The info popover answers the fixed sentences in
// the reader's language; a reason it does not know is never shown raw.
const TERMINATED_BY = /^The process was terminated by (.+)$/;
const DENIED_NAMED = /^The agent was denied permission for: (.+)$/;
const EXIT_CODE = /^The process exited with code (-?\d+)$/;
const STOPPED_WITH_REASON = /^The agent stopped with reason "(.*)"$/;
const STOPPED = /^The agent stopped: (.+)$/;
const ENDED_WITH_STATUS = /^The agent ended with status "(.*)"$/;
// dsh names this one as the run, not the agent: it is the `final.reason.kind`
// its stream reported when it did not complete.
const ENDED_WITH_REASON = /^The run ended with reason "(.*)"$/;

function knownFailureText(error: string): string | null {
  if (error === "The run ended without a completion event") {
    return t("chat.processes.conversation.failure.completion");
  }
  if (error === "The agent was denied permission for an action") {
    return t("chat.processes.conversation.failure.denied");
  }
  if (error === "The agent reported an error" || error === "The run reported an error") {
    return t("chat.processes.conversation.failure.reported");
  }
  if (error === "The agent did not report a successful status") {
    return t("chat.processes.conversation.failure.unsuccessfulStatus");
  }
  if (error === "The run failed") {
    return t("chat.processes.conversation.failure.unknown");
  }
  if (error === "The run ended without a reason") {
    return t("chat.processes.conversation.failure.endedWithoutReason");
  }
  const terminated = TERMINATED_BY.exec(error);
  if (terminated !== null) {
    return t("chat.processes.conversation.failure.terminated", { signal: terminated[1] ?? "" });
  }
  const denied = DENIED_NAMED.exec(error);
  if (denied !== null) {
    return t("chat.processes.conversation.failure.deniedNamed", { actions: denied[1] ?? "" });
  }
  const exitCode = EXIT_CODE.exec(error);
  if (exitCode !== null) {
    return t("chat.processes.conversation.failure.exitCode", {
      code: Number.parseInt(exitCode[1] ?? "0", 10),
    });
  }
  const stoppedWithReason = STOPPED_WITH_REASON.exec(error);
  if (stoppedWithReason !== null) {
    return t("chat.processes.conversation.failure.stoppedWithReason", {
      reason: stoppedWithReason[1] ?? "",
    });
  }
  const stopped = STOPPED.exec(error);
  if (stopped !== null) {
    return t("chat.processes.conversation.failure.stopped", { reason: stopped[1] ?? "" });
  }
  const endedWithStatus = ENDED_WITH_STATUS.exec(error);
  if (endedWithStatus !== null) {
    return t("chat.processes.conversation.failure.endedWithStatus", {
      status: endedWithStatus[1] ?? "",
    });
  }
  const endedWithReason = ENDED_WITH_REASON.exec(error);
  if (endedWithReason !== null) {
    return t("chat.processes.conversation.failure.endedWithReason", {
      reason: endedWithReason[1] ?? "",
    });
  }
  return null;
}

function failureFor(error: unknown): ConversationFailure {
  const code = error instanceof ProtocolError ? error.code : "";
  if (code === "redaction_unavailable" || code === "forbidden") return "hidden";
  if (code === "not_found" || code === "expired") return "expired";
  if (code === "unsupported_version") return "unsupported";
  return "offline";
}

type ToolLiveStatus = "reading" | "editing" | "running_command" | "searching";

function isToolLiveStatus(
  live: BackgroundProcessConversationTurn["live_status"],
): live is ToolLiveStatus {
  return (
    live === "reading" || live === "editing" || live === "running_command" || live === "searching"
  );
}

function toolLiveStatusText(live: ToolLiveStatus): string {
  switch (live) {
    case "reading":
      return t("chat.processes.conversation.live.reading");
    case "editing":
      return t("chat.processes.conversation.live.editing");
    case "running_command":
      return t("chat.processes.conversation.live.running_command");
    case "searching":
      return t("chat.processes.conversation.live.searching");
  }
}

// A prompt that is only an unexpanded shell expression is a command line,
// not something the Bot said: show no bubble for it. Natural language that
// merely contains code is left intact.
function dollarParenClosesAtEnd(text: string): boolean {
  let depth = 0;
  let quote: "'" | '"' | null = null;
  for (let index = 1; index < text.length; index += 1) {
    const char = text[index];
    if (quote !== null) {
      if (char === "\\" && quote === '"') {
        index += 1;
        continue;
      }
      if (char === quote) quote = null;
      continue;
    }
    if (char === "'" || char === '"') {
      quote = char;
      continue;
    }
    if (char === "\\") {
      index += 1;
      continue;
    }
    if (char === "(") {
      depth += 1;
    } else if (char === ")") {
      depth -= 1;
      if (depth === 0) return index === text.length - 1;
      if (depth < 0) return false;
    }
  }
  return false;
}

function backtickClosesAtEnd(text: string): boolean {
  for (let index = 1; index < text.length; index += 1) {
    const char = text[index];
    if (char === "\\") {
      index += 1;
      continue;
    }
    if (char === "`") return index === text.length - 1;
  }
  return false;
}

export function isShellExpressionPrompt(value: string): boolean {
  const text = value.trim();
  if (text === "") return false;
  if (text.startsWith("$(")) return dollarParenClosesAtEnd(text);
  if (text.startsWith("`")) return backtickClosesAtEnd(text);
  if (text.startsWith("${")) return /^\$\{[A-Za-z_][A-Za-z0-9_]*\}$/.test(text);
  if (text.startsWith("$")) return /^\$[A-Za-z_][A-Za-z0-9_]*$/.test(text);
  return false;
}

export function cleanPrompt(value: string | undefined): string {
  if (value === undefined) return "";
  const trimmed = value.trim();
  if (trimmed === "" || isShellExpressionPrompt(trimmed)) return "";
  return value;
}

export function localDuration(seconds: number): string {
  const whole = Math.max(0, Math.floor(seconds));
  if (whole < 60) {
    return t("chat.processes.conversation.duration.seconds", { seconds: whole });
  }
  if (whole < 3600) {
    return t("chat.processes.conversation.duration.minutes", {
      minutes: Math.floor(whole / 60),
    });
  }
  return t("chat.processes.conversation.duration.hours", {
    hours: Math.floor(whole / 3600),
  });
}

function activityRecencyText(lastActivityAt: string | undefined, now: number): string | null {
  const at = parseTime(lastActivityAt);
  if (at === null) return null;
  const ageMs = Math.max(0, now - at);
  if (ageMs < 60_000) {
    return t("chat.processes.conversation.live.activeJustNow");
  }
  const minutes = Math.floor(ageMs / 60_000);
  if (minutes < 60) {
    return t("chat.processes.conversation.live.activeMinutesAgo", { minutes });
  }
  const hours = Math.floor(minutes / 60);
  return t("chat.processes.conversation.live.activeHoursAgo", { hours });
}

function stampTime(value: string | undefined): string {
  if (value === undefined || value.trim() === "") return "";
  return timeOfDay(value);
}

function parseTime(value: string | undefined): number | null {
  if (value === undefined || value.trim() === "") return null;
  const at = Date.parse(value);
  return Number.isNaN(at) ? null : at;
}

// The quiet timestamp between two turns: compare the displayed minute buckets
// of their starts (five or more buckets apart), and keep the date when the
// calendar day changes.
export function turnSeparatorLabel(
  previousStartedAt: string | undefined,
  currentStartedAt: string | undefined,
  zone: string = effectiveTimeZone(),
  language: Locale = locale(),
): string | null {
  if (previousStartedAt === undefined || currentStartedAt === undefined) return null;
  const previousDate = new Date(previousStartedAt);
  const currentDate = new Date(currentStartedAt);
  if (Number.isNaN(previousDate.getTime()) || Number.isNaN(currentDate.getTime())) return null;
  const previousDay = zonedDayNumber(previousDate, zone);
  const currentDay = zonedDayNumber(currentDate, zone);
  if (!Number.isFinite(previousDay) || !Number.isFinite(currentDay)) return null;
  const time = timeOfDay(currentStartedAt, zone);
  if (time === "") return null;
  if (previousDay !== currentDay) {
    return `${dayLabel(currentStartedAt, language, zone)} · ${time}`;
  }
  const previousTime = timeOfDay(previousStartedAt, zone);
  if (previousTime === "") return null;
  const minutesOf = (clock: string): number => {
    const [hours, minutes] = clock.split(":").map(Number);
    return (hours ?? 0) * 60 + (minutes ?? 0);
  };
  if (minutesOf(time) - minutesOf(previousTime) < TURN_SEPARATOR_MINUTES) return null;
  return time;
}

export function conversationContentKey(current: BackgroundProcessConversation): string {
  return [
    current.status,
    current.truncated === true ? "1" : "0",
    ...current.turns.map((turn) =>
      [
        turn.process_session_id,
        turn.status,
        turn.started_at ?? "",
        turn.ended_at ?? "",
        turn.label ?? "",
        turn.output_redirected === true ? "1" : "0",
        turn.prompt ?? "",
        turn.prompt_source ?? "",
        turn.error ?? "",
        turn.live_status ?? "",
        String(turn.activity_count ?? 0),
        turn.unstructured_output === true ? "1" : "0",
        turn.last_activity_at ?? "",
        (turn.replies ?? []).join("\u0001"),
      ].join("\u0002"),
    ),
  ].join("\u0003");
}

function phraseSegments(text: string): string[] {
  return text.match(/[^，]+，?/g) ?? [text];
}

function PhraseText(props: { text: string }) {
  const chinese = () => locale().startsWith("zh");
  return (
    <Show when={chinese()} fallback={props.text}>
      <For each={phraseSegments(props.text)}>
        {(phrase) => <span class="coding-conv__phrase">{phrase}</span>}
      </For>
    </Show>
  );
}

function RedirectedPhrase() {
  return <PhraseText text={t("chat.processes.conversation.live.redirected")} />;
}

function UnstructuredPhrase(props: { recency: string }) {
  const text = () =>
    t("chat.processes.conversation.live.unstructured", { recency: props.recency }).trim();
  const parts = () => {
    if (!locale().startsWith("zh")) return null;
    if (props.recency.trim() === "") {
      return { before: "", phrase: text().replace(/^（/, "").replace(/）$/, "") };
    }
    const match = /^(.*?)(（[^）]*）)$/.exec(text());
    return match === null ? null : { before: match[1] ?? "", phrase: match[2] ?? "" };
  };
  return (
    <Show when={parts()} fallback={text()}>
      {(segments) => (
        <>
          {segments().before}
          <span class="coding-conv__phrase">{segments().phrase}</span>
        </>
      )}
    </Show>
  );
}

function promptSourceParts(file: string): { before: string; filename: string; after: string } {
  const marker = "\u0000";
  const template = t("chat.processes.conversation.promptSource", { file: marker });
  const index = template.indexOf(marker);
  if (index < 0) return { before: template, filename: file, after: "" };
  const beforeMarker = template.slice(0, index);
  const afterMarker = template.slice(index + marker.length);
  const open = beforeMarker.slice(-1);
  const close = afterMarker.slice(0, 1);
  if ((open === "（" && close === "）") || (open === "(" && close === ")")) {
    return {
      before: beforeMarker.slice(0, -1),
      filename: `${open}${file}${close}`,
      after: afterMarker.slice(1),
    };
  }
  return { before: beforeMarker, filename: file, after: afterMarker };
}

function PromptSource(props: { file: string }) {
  const parts = () => promptSourceParts(props.file);
  return (
    <>
      {parts().before}
      <span class="coding-conv__filename">{parts().filename}</span>
      {parts().after}
    </>
  );
}

function QuietState(props: { text: string; class?: string; hint?: string; phrases?: boolean }) {
  return (
    <div class={["coding-conv__notice", props.class ?? ""].filter(Boolean).join(" ")} role="status">
      <p class="coding-conv__quiet">
        <Show when={props.phrases === true} fallback={props.text}>
          <PhraseText text={props.text} />
        </Show>
      </p>
      <Show when={props.hint}>{(hint) => <p class="coding-conv__quiet">{hint()}</p>}</Show>
    </div>
  );
}

function turnEndReason(turn: BackgroundProcessConversationTurn): string | null {
  if (turn.status === "stopped") return t("chat.coding.reason.stopped");
  const error = turn.error?.trim() ?? "";
  if (error !== "") {
    const mapped = knownFailureText(error);
    if (mapped !== null) return mapped;
  }
  if (turn.status === "failed") {
    const code = turn.exit_code;
    if (code !== undefined && code !== 0) {
      return t("chat.processes.conversation.failure.exitCode", { code });
    }
  }
  return null;
}

interface CleanedTurn {
  turn: BackgroundProcessConversationTurn;
  prompt: string;
  replies: string[];
  promptSource: string;
  label: string;
}

interface LiveDetail {
  kind: "text" | "unit" | "unstructured" | "redirected";
  text: string;
}

interface LiveLine {
  status: string;
  unit: string | null;
  detail: LiveDetail | null;
}

function cleanTurn(turn: BackgroundProcessConversationTurn): CleanedTurn {
  return {
    turn,
    prompt: cleanPrompt(turn.prompt),
    replies: (turn.replies ?? []).filter((reply) => reply.trim() !== ""),
    promptSource: turn.prompt_source?.trim() ?? "",
    label: turn.label?.trim() ?? "",
  };
}

function turnSeparator(previous: CleanedTurn | undefined, current: CleanedTurn): string | null {
  return turnSeparatorLabel(previous?.turn.started_at, current.turn.started_at);
}

function ConversationTurn(props: {
  view: CleanedTurn;
  botName: string | null;
  toolLabel: string;
  isLast: boolean;
  conversationRunning: boolean;
}) {
  const promptId = createUniqueId();
  const diagramLightbox = createDiagramLightbox();
  const [expanded, setExpanded] = createSignal(false);
  // A refresh replaces the turn value in place, keeping this slot and the
  // reader's fold. When a trimmed history shifts a different process session
  // into the slot, the open prompt must not follow it.
  createEffect(
    () => props.view.turn.process_session_id,
    (sessionId, previous) => {
      if (previous !== undefined && previous !== sessionId) setExpanded(false);
    },
  );
  const turn = () => props.view.turn;
  const prompt = () => props.view.prompt;
  const hasPrompt = () => prompt().trim() !== "";
  const promptSource = () => props.view.promptSource;
  const promptLong = () => {
    const text = prompt();
    if ([...text].length > PROMPT_CHAR_LIMIT) return true;
    return text.split(/\r?\n/).length > PROMPT_LINE_LIMIT;
  };
  const promptTime = () => stampTime(turn().started_at);
  const replyTime = () => (turn().ended_at !== undefined ? stampTime(turn().ended_at) : "");
  const botName = () => {
    const known = props.botName?.trim() ?? "";
    return known !== "" ? known : t("chat.processes.conversation.bot");
  };
  const askStamp = () => {
    const time = promptTime();
    return time === "" ? botName() : `${botName()} · ${time}`;
  };
  // A missing prompt still says who asked and when, never an empty bubble.
  const startedStamp = () => {
    const parts = [botName()];
    const time = promptTime();
    if (time !== "") parts.push(time);
    const label = props.view.label;
    parts.push(label !== "" ? label : t("chat.processes.conversation.startedTask"));
    return parts.join(" · ");
  };
  const replies = () => props.view.replies;
  const replyStamp = () => {
    const time = replyTime();
    return time === "" ? props.toolLabel : `${props.toolLabel} · ${time}`;
  };
  const turnEnded = () => !props.conversationRunning || turn().status !== "running";
  const noReplyNote = (): string | null => {
    if (!turnEnded()) return null;
    if (hasPrompt()) {
      if (replies().length > 0) return null;
      return turn().output_redirected === true
        ? t("chat.processes.conversation.noReply.redirected")
        : t("chat.processes.conversation.noReply.text");
    }
    if (replies().length > 0) return null;
    return t("chat.processes.conversation.noReply.earlier");
  };
  // Once the conversation has ended, the last turn's terminal reason belongs in
  // the info popover beside the neutral transcript footer; earlier turns (or
  // finished turns above a live follow-up) surface their interrupted/failed
  // note inline so failures mid-session are not hidden.
  const turnEndNote = () => {
    if (props.isLast && !props.conversationRunning) return null;
    if (noReplyNote() !== null) return null;
    if (turn().status !== "failed" && turn().status !== "stopped") return null;
    return turnEndReason(turn()) ?? t("chat.processes.conversation.failure.unknown");
  };

  return (
    <div class="coding-conv__turn" data-turn={turn().process_session_id}>
      <Show
        when={hasPrompt()}
        fallback={
          <div class="coding-conv__started-group">
            <p class="coding-conv__started">{startedStamp()}</p>
            <Show when={promptSource() !== ""}>
              <p class="coding-conv__source" role="status">
                <PromptSource file={promptSource()} />
              </p>
            </Show>
          </div>
        }
      >
        <div class="coding-conv__user">
          <div class="coding-conv__bubble">
            <p
              id={promptId}
              class="coding-conv__prompt"
              data-collapsed={promptLong() && !expanded() ? "true" : "false"}
            >
              {prompt()}
            </p>
            <Show when={promptLong()}>
              <button
                type="button"
                class="coding-conv__fold"
                aria-expanded={expanded() ? "true" : "false"}
                aria-controls={promptId}
                onClick={() => setExpanded((value) => !value)}
              >
                {t(
                  expanded()
                    ? "chat.processes.conversation.collapse"
                    : "chat.processes.conversation.expand",
                )}
                <Icon name={expanded() ? "chevron-up" : "chevron-down"} size="xs" />
              </button>
            </Show>
          </div>
          <p class="coding-conv__stamp coding-conv__stamp--end">{askStamp()}</p>
        </div>
      </Show>
      <For each={replies()}>
        {(reply, index) => (
          <div class="coding-conv__reply">
            <Show when={index() === 0}>
              <p class="coding-conv__stamp">{replyStamp()}</p>
            </Show>
            <div class="coding-conv__reply-markdown">
              <Markdown text={reply} headingBase={3} onExpandDiagram={diagramLightbox.open} />
            </div>
          </div>
        )}
      </For>
      <Show when={noReplyNote()}>
        {(note) => (
          <p class="coding-conv__turn-note" role="status">
            {note()}
          </p>
        )}
      </Show>
      <Show when={turnEndNote()}>
        {(note) => (
          <p class="coding-conv__turn-note" role="status">
            {note()}
          </p>
        )}
      </Show>
      {diagramLightbox.host()}
    </div>
  );
}

interface ReadTarget {
  commands: Commands;
  computer: string;
  sessionId: string;
}

interface ReadingPosition {
  turnId: string | null;
  offset: number;
}

type CopyTarget = { kind: "session" | "resume"; value: string };

export default function CodingConversationView(props: CodingConversationViewProps) {
  const titleId = createUniqueId();
  const infoId = createUniqueId();
  const [snapshot, setSnapshot] = createSignal<BackgroundProcessSnapshot | null>(null);
  const [loading, setLoading] = createSignal(true);
  const [failure, setFailure] = createSignal<ConversationFailure | null>(null);
  const [refreshFailed, setRefreshFailed] = createSignal(false);
  const [refreshing, setRefreshing] = createSignal(false);
  const [confirmingStop, setConfirmingStop] = createSignal(false);
  const [stoppingStop, setStoppingStop] = createSignal(false);
  const [stopFailed, setStopFailed] = createSignal(false);
  const [following, setFollowing] = createSignal(false);
  const [showJump, setShowJump] = createSignal(false);
  const [infoOpen, setInfoOpen] = createSignal(false);
  const [infoAnchor, setInfoAnchor] = createSignal<HTMLButtonElement>();
  const [nowMs, setNowMs] = createSignal(Date.now());
  const reducedMotion = useReducedMotion();

  let mounted = true;
  let generation = 0;
  let positioned = false;
  let stream: HTMLElement | undefined;
  let infoPanel: HTMLDivElement | undefined;
  let cancelStop: HTMLButtonElement | undefined;
  let confirmStopButton: HTMLButtonElement | undefined;
  let infoTrigger: HTMLButtonElement | undefined;
  let backButton: HTMLButtonElement | undefined;
  let closeButton: HTMLButtonElement | undefined;
  let restoreStopFocus = false;
  let suppressScroll = false;
  let scrollTimer: number | undefined;
  let backToParent = false;
  // The footer's return control leaves the whole reading stack for the source
  // Message. It unwinds the reader's history step first, so a phone keeps no
  // dead Back step, and the host is told from the dialog's own close.
  let returnToOrigin = false;
  const positions = new Map<string, ReadingPosition>();

  const conversation = createMemo(() => snapshot()?.conversation);
  const turns = createMemo(() => conversation()?.turns ?? []);
  const cleanedTurns = createMemo(() => turns().map(cleanTurn));
  // The process status decides first: a stale conversation or turn status
  // left over from a historical record never revives a live line or timer.
  const running = () => snapshot()?.status === "running";
  const permissionLost = () => failure() === "hidden" || failure() === "expired";

  const currentReadingKey = () => props.positionKey ?? `${props.computer}\0${props.sessionId}`;
  const keyOf = (target: ReadTarget & { positionKey?: string }) =>
    target.positionKey ?? `${target.computer}\0${target.sessionId}`;

  const title = () => {
    if (permissionLost()) return t("chat.coding.entry");
    const fromProps = props.title?.trim() ?? "";
    if (fromProps !== "") return fromProps;
    const fromSnapshot = snapshot()?.label?.trim() ?? "";
    if (fromSnapshot !== "") return fromSnapshot;
    const seed = props.seed;
    if (seed?.can_inspect) {
      const label = seed.label?.trim() ?? "";
      if (label !== "") return label;
    }
    return t("chat.coding.entry");
  };

  const viewerBotName = () => {
    if (permissionLost()) return null;
    const name = props.botName?.trim() ?? "";
    return name === "" ? null : name;
  };

  const computerName = () => {
    if (permissionLost()) return null;
    const name = props.computerName?.trim() ?? "";
    return name === "" ? null : name;
  };

  const toolKind = (): CodingAgentKind | null => {
    if (permissionLost()) return null;
    const fromConversation = conversation()?.tool;
    if (fromConversation !== undefined) return fromConversation;
    const seed = props.seed;
    return seed != null ? codingAgentKind(seed) : null;
  };
  const toolLabel = () => {
    const kind = toolKind();
    return kind === null ? null : codingAgentLabel(kind);
  };
  const subtitle = () => {
    const tool = toolLabel();
    if (tool === null) return null;
    const bot = viewerBotName();
    return bot === null
      ? t("chat.coding.reader.subtitleNoBot", { tool })
      : t("chat.coding.reader.subtitle", { bot, tool });
  };

  const targetTurn = () => {
    const list = turns();
    const exact = list.find((turn) => turn.process_session_id === props.sessionId);
    return exact ?? list[list.length - 1];
  };

  const activeTurn = () => {
    const list = turns();
    for (let index = list.length - 1; index >= 0; index -= 1) {
      const turn = list[index];
      if (turn?.status === "running") return turn;
    }
    return undefined;
  };

  const startedValue = () => {
    const turn = targetTurn();
    if (turn?.started_at === undefined || parseTime(turn.started_at) === null) return null;
    return turn.started_at;
  };

  // Only a verified end of this turn is a fact worth showing: a missing or
  // backwards end time is omitted rather than guessed from a viewing clock.
  const endedValue = () => {
    const turn = targetTurn();
    if (turn === undefined) return null;
    if (turn.status === "running" && running()) return null;
    const end = parseTime(turn.ended_at);
    if (end === null) return null;
    const start = parseTime(turn.started_at);
    if (start !== null && end < start) return null;
    return turn.ended_at ?? null;
  };

  const endedDuration = () => {
    if (running()) return null;
    const turn = targetTurn();
    if (turn === undefined) return null;
    const start = parseTime(turn.started_at);
    const end = parseTime(turn.ended_at);
    if (start === null || end === null || end < start) return null;
    return localDuration((end - start) / 1000);
  };

  const endedText = () => {
    const duration = endedDuration();
    return duration === null
      ? t("chat.coding.ended")
      : t("chat.coding.endedWithDuration", { duration });
  };

  const startedLabel = () => {
    const value = startedValue();
    if (value === null) return null;
    const text = dateTimeLabel(value);
    return text === "" ? null : text;
  };

  const endedLabel = () => {
    const value = endedValue();
    if (value === null) return null;
    const text = dateTimeLabel(value);
    return text === "" ? null : text;
  };

  // The end reason is only verifiable when the record names one the reader
  // can map to fixed copy; an unknown raw sentence is never shown.
  const endReason = () => {
    if (running()) return null;
    const turn = targetTurn();
    return turn === undefined ? null : turnEndReason(turn);
  };

  const cwdValue = () => {
    if (permissionLost()) return null;
    const fromConv = conversation()?.cwd?.trim() ?? "";
    if (fromConv !== "") return fromConv;
    const fromSnapshot = snapshot()?.cwd?.trim() ?? "";
    return fromSnapshot !== "" ? fromSnapshot : null;
  };

  let copyCodeEl: HTMLElement | undefined;
  let cwdCodeEl: HTMLElement | undefined;

  const copyTarget = (): CopyTarget | null => {
    const current = conversation();
    if (current === undefined) return null;
    const resume = current.resume_cmd?.trim() ?? "";
    const session = current.agent_session_id?.trim() ?? "";
    if (current.tool === "dsh") {
      const value = session !== "" ? session : resume;
      return value === "" ? null : { kind: "session", value };
    }
    return resume === "" ? null : { kind: "resume", value: resume };
  };

  const hasAnyText = () =>
    cleanedTurns().some((entry) => entry.prompt.trim() !== "" || entry.replies.length > 0);
  const emptyConversation = () => snapshot() !== null && !running() && !hasAnyText();
  const conversationRedirected = () => turns().some((turn) => turn.output_redirected === true);
  const safeResumeAvailable = () => {
    const resume = conversation()?.resume_cmd?.trim() ?? "";
    return resume !== "" && copyTarget() !== null;
  };

  const liveElapsedSeconds = (
    turn: BackgroundProcessConversationTurn | undefined,
    now: number,
  ): number | null => {
    if (turn === undefined) return null;
    const start = parseTime(turn.started_at);
    if (start === null) return null;
    return Math.max(0, Math.floor((now - start) / 1000));
  };

  const activeLiveLine = (): LiveLine => {
    const turn = activeTurn();
    const now = nowMs();
    const status = turn?.live_status;
    const elapsedSeconds = liveElapsedSeconds(turn, now);
    const elapsed =
      elapsedSeconds === null
        ? null
        : t("chat.processes.conversation.live.elapsed", {
            duration: localDuration(elapsedSeconds),
          });
    const recency = activityRecencyText(turn?.last_activity_at, now);
    if (isToolLiveStatus(status)) {
      const line: LiveLine = {
        status: toolLiveStatusText(status),
        unit: null,
        detail: null,
      };
      const count = turn?.activity_count ?? 0;
      if (count > 0) {
        line.unit = t(
          count === 1
            ? "chat.processes.conversation.live.actions.one"
            : "chat.processes.conversation.live.actions.other",
          { count },
        );
      }
      if (recency !== null) {
        line.detail = { kind: "text", text: recency };
      } else if (elapsed !== null) {
        if (line.unit === null) line.unit = elapsed;
        else line.detail = { kind: "unit", text: elapsed };
      }
      return line;
    }
    const ownProgress =
      turn !== undefined &&
      ((turn.replies ?? []).some((reply) => reply.trim() !== "") || (turn.activity_count ?? 0) > 0);
    if (turn?.unstructured_output === true && !ownProgress) {
      const line: LiveLine = {
        status: t("chat.processes.conversation.live.running"),
        unit: elapsed,
        detail: { kind: "unstructured", text: recency ?? "" },
      };
      return line;
    }
    if (status === "working" || ownProgress) {
      return {
        status: t("chat.processes.conversation.live.working"),
        unit: elapsed,
        detail: recency === null ? null : { kind: "text", text: recency },
      };
    }
    if (turn?.output_redirected === true) {
      return {
        status: t("chat.processes.conversation.live.running"),
        unit: elapsed,
        detail: { kind: "redirected", text: "" },
      };
    }
    if (elapsedSeconds !== null && elapsedSeconds > 30) {
      return {
        status: t("chat.processes.conversation.live.running"),
        unit: elapsed,
        detail: { kind: "text", text: t("chat.processes.conversation.live.noOutput") },
      };
    }
    return {
      status: t("chat.processes.conversation.live.waiting"),
      unit: elapsed,
      detail: null,
    };
  };

  const canStop = () => {
    const current = snapshot();
    if (current === null) return false;
    return current.can_stop && current.status === "running";
  };

  const canOpenInfo = () => snapshot() !== null && !permissionLost();
  const hasFooter = () =>
    props.onSwitchConversation !== undefined || props.onReturnToOrigin !== undefined;
  const returnText = () => {
    const label = props.returnLabel?.trim() ?? "";
    return label === "" ? t("chat.coding.backToMessage") : label;
  };

  const failureText = () => {
    const current = failure();
    if (current === "hidden") return t("chat.processes.conversation.hidden");
    if (current === "expired") return t("chat.processes.conversation.expired");
    if (current === "unsupported") return t("chat.processes.conversation.unsupported");
    return t("chat.processes.conversation.offline");
  };

  function focusInfoTrigger() {
    queueMicrotask(() => {
      if (infoTrigger?.isConnected && !infoTrigger.disabled) {
        infoTrigger.focus({ preventScroll: true });
      }
    });
  }

  function ownsStopFocus(): boolean {
    const active = document.activeElement;
    return (
      active === null ||
      active === document.body ||
      active === cancelStop ||
      active === confirmStopButton ||
      active === infoTrigger
    );
  }

  function armStop() {
    if (stoppingStop()) return;
    setStopFailed(false);
    setConfirmingStop(true);
  }

  function disarmStop(restore = true) {
    if (!confirmingStop()) return;
    restoreStopFocus = restore && ownsStopFocus();
    setConfirmingStop(false);
    setStopFailed(false);
  }

  function stopFromInfo() {
    if (stoppingStop()) return;
    setInfoOpen(false);
    const alreadyArmed = confirmingStop();
    armStop();
    if (alreadyArmed) {
      queueMicrotask(() => {
        if (cancelStop?.isConnected && !cancelStop.disabled) cancelStop.focus();
      });
    }
  }

  function closeInfo(restoreFocus: boolean) {
    if (!infoOpen()) return;
    setInfoOpen(false);
    if (restoreFocus) focusInfoTrigger();
  }

  async function stopProcess() {
    if (stoppingStop()) return;
    const current = snapshot();
    // The confirmation names one process: submit only when the snapshot still
    // is that live, stoppable process for the target this reader shows.
    if (
      current === null ||
      current.status !== "running" ||
      !current.can_stop ||
      current.computer !== props.computer ||
      current.session_id !== props.sessionId
    ) {
      disarmStop(false);
      return;
    }
    const targetComputer = current.computer;
    const targetSession = current.session_id;
    const sameTarget = () =>
      mounted && props.computer === targetComputer && props.sessionId === targetSession;
    setStoppingStop(true);
    setStopFailed(false);
    try {
      await props.commands.command("background_process_stop", {
        computer: targetComputer,
        session_id: targetSession,
      });
      if (!sameTarget()) return;
      const latest = snapshot();
      if (
        latest === null ||
        latest.computer !== targetComputer ||
        latest.session_id !== targetSession
      ) {
        return;
      }
      disarmStop();
      props.onChanged?.();
      void read(false);
    } catch {
      if (sameTarget()) setStopFailed(true);
    } finally {
      if (sameTarget()) setStoppingStop(false);
    }
  }

  function handleSwitch() {
    closeInfo(false);
    disarmStop();
    setStopFailed(false);
    props.onSwitchConversation?.();
  }

  function handleHeaderBack() {
    if (confirmingStop()) {
      if (!stoppingStop()) disarmStop(false);
      return;
    }
    // On a phone the reader owns a history step: step over it the same way
    // the system Back and Escape do, so the stack keeps no stale marker.
    if (props.mobile === true && dialog.open()) {
      backToParent = true;
      dialog.close();
      return;
    }
    props.onBack?.();
  }

  const dialog = createHistoryDialog({
    isMobile: () => props.mobile === true,
    key: "CodingConversation",
    onBack: () => {
      if (infoOpen()) {
        setInfoOpen(false);
        return true;
      }
      if (confirmingStop()) {
        if (!stoppingStop()) disarmStop();
        return true;
      }
      if (props.hasParent && props.onBack !== undefined) {
        backToParent = true;
      }
      return false;
    },
    onClose: () => {
      const toOrigin = returnToOrigin;
      const toParent = backToParent;
      returnToOrigin = false;
      backToParent = false;
      if (toOrigin && props.onReturnToOrigin !== undefined) props.onReturnToOrigin();
      else if (toParent && props.hasParent && props.onBack !== undefined) props.onBack();
      else props.onClose();
    },
  });
  onSettled(() => dialog.show({ replace: props.replaceHistory === true }));
  createEffect(
    () => props.closing === true,
    (closing) => {
      if (!closing) return;
      // A layer that never recorded a step has nothing to step back over; its
      // host is told directly so the unwind cannot stall.
      if (untrack(() => dialog.open())) untrack(() => dialog.close());
      else props.onClose();
    },
  );

  // Escape unwinds in LIFO order inside this dialog: the info popover owns its
  // own layer above this one; a stop confirmation gives up first; otherwise
  // the reader steps back to its parent or closes the whole surface.
  function handleEscape(): boolean {
    if (confirmingStop()) {
      if (!stoppingStop()) disarmStop();
      return false;
    }
    if (props.hasParent && props.onBack !== undefined) backToParent = true;
    dialog.close();
    return false;
  }

  function distanceToBottom(): number {
    if (stream === undefined) return 0;
    return stream.scrollHeight - stream.scrollTop - stream.clientHeight;
  }

  function syncFollowing() {
    const atBottom = distanceToBottom() <= FOLLOW_THRESHOLD_PX;
    setFollowing(atBottom);
    setShowJump(!atBottom);
  }

  function stickToBottom(smooth: boolean) {
    setFollowing(true);
    setShowJump(false);
    if (stream === undefined) return;
    if (smooth && !reducedMotion()) {
      suppressScroll = true;
      if (typeof stream.scrollTo === "function") {
        stream.scrollTo({ top: stream.scrollHeight, behavior: "smooth" });
      } else {
        stream.scrollTop = stream.scrollHeight;
      }
      if (scrollTimer !== undefined) window.clearTimeout(scrollTimer);
      scrollTimer = window.setTimeout(() => {
        suppressScroll = false;
        scrollTimer = undefined;
      }, JUMP_SETTLE_MS);
      return;
    }
    stream.scrollTop = stream.scrollHeight;
  }

  function handleScroll() {
    if (suppressScroll) return;
    syncFollowing();
  }

  function turnViewport(turn: HTMLElement): { top: number; bottom: number } | null {
    if (stream === undefined) return null;
    const streamRect = stream.getBoundingClientRect();
    const rect = turn.getBoundingClientRect();
    if (rect.height > 0 || rect.top !== 0 || rect.bottom !== 0) {
      return { top: rect.top - streamRect.top, bottom: rect.bottom - streamRect.top };
    }
    if (turn.offsetHeight > 0 || turn.offsetTop !== 0) {
      const top = turn.offsetTop - stream.offsetTop - stream.scrollTop;
      return { top, bottom: top + turn.offsetHeight };
    }
    return null;
  }

  // The reading position is the visible turn and its offset from the top of
  // the viewport. A layout-free test environment (no turn geometry at all)
  // remembers the scroll offset instead, so the behavior is still driven.
  function capturePosition(): ReadingPosition | null {
    if (stream === undefined) return null;
    const list = Array.from(stream.querySelectorAll<HTMLElement>("[data-turn]"));
    const measured = list.map((turn) => ({ turn, box: turnViewport(turn) }));
    const anyMeasured = measured.some((entry) => entry.box !== null);
    if (!anyMeasured) return { turnId: null, offset: stream.scrollTop };
    let chosenId: string | null = null;
    let chosenOffset = 0;
    let found = false;
    for (const entry of measured) {
      if (entry.box === null || entry.box.bottom <= 0) continue;
      chosenId = entry.turn.dataset.turn ?? null;
      chosenOffset = entry.box.top;
      found = true;
      break;
    }
    if (!found) {
      const last = measured[measured.length - 1];
      chosenId = last?.turn.dataset.turn ?? null;
      chosenOffset = last?.box?.top ?? stream.scrollTop;
    }
    return { turnId: chosenId, offset: chosenOffset };
  }

  function restorePosition(saved: ReadingPosition): boolean {
    if (stream === undefined) return false;
    if (saved.turnId === null) {
      stream.scrollTop = Math.max(0, saved.offset);
      syncFollowing();
      return true;
    }
    const target = Array.from(stream.querySelectorAll<HTMLElement>("[data-turn]")).find(
      (element) => element.dataset.turn === saved.turnId,
    );
    if (target === undefined) return false;
    const box = turnViewport(target);
    if (box === null) return false;
    stream.scrollTop = Math.max(0, stream.scrollTop + box.top - saved.offset);
    syncFollowing();
    return true;
  }

  async function read(
    initial: boolean,
    target?: { commands: Commands; computer: string; sessionId: string },
  ) {
    const commands = target?.commands ?? props.commands;
    const computer = target?.computer ?? props.computer;
    const sessionId = target?.sessionId ?? props.sessionId;
    const gen = ++generation;
    if (initial) {
      setLoading(true);
      setFailure(null);
      setRefreshFailed(false);
    } else {
      setRefreshing(true);
    }
    try {
      const answer = await commands.command("background_process_inspect", {
        computer,
        session_id: sessionId,
        view: "conversation",
      });
      if (!mounted || gen !== generation) return;
      setSnapshot(answer);
      setFailure(null);
      setRefreshFailed(false);
    } catch (error) {
      if (!mounted || gen !== generation) return;
      const kind = failureFor(error);
      if (kind === "offline") {
        if (snapshot() !== null) {
          setRefreshFailed(true);
        } else if (failure() === null || failure() === "offline") {
          setFailure("offline");
        }
      } else {
        // A refused or expired record leaves nothing behind: the snapshot, the
        // seed title, the copy handle, the stop action, and the info surface
        // go at once, even when the conversation had already ended.
        setSnapshot(null);
        setFailure(kind);
        setRefreshFailed(false);
        setConfirmingStop(false);
        setStopFailed(false);
        setInfoOpen(false);
        positioned = false;
      }
    } finally {
      if (mounted && gen === generation) {
        setLoading(false);
        setRefreshing(false);
      }
    }
  }

  // Every wake from the Space (including the transport's empty-id reconnect
  // wake) re-validates while the surface is open. The poll timer below is the
  // only timer, and it exists only while a process still runs.
  createEffect(
    () => [props.commands, props.computer] as const,
    ([commands, computer]) => {
      let stopped = false;
      const stopWatching = watchProcessChanges(commands, (changed) => {
        if (stopped) return;
        if (changed !== "" && changed !== computer) return;
        void read(false);
      });
      return () => {
        stopped = true;
        stopWatching();
      };
    },
  );

  createEffect(
    () => running(),
    (active) => {
      if (!active) return;
      setNowMs(Date.now());
      const tick = setInterval(() => {
        if (document.visibilityState === "hidden") return;
        setNowMs(Date.now());
      }, RECENCY_TICK_MS);
      const onVisibility = () => {
        if (document.visibilityState !== "hidden") setNowMs(Date.now());
      };
      const onForeground = () => {
        if (document.visibilityState !== "hidden") setNowMs(Date.now());
      };
      document.addEventListener("visibilitychange", onVisibility);
      window.addEventListener("focus", onForeground);
      return () => {
        clearInterval(tick);
        document.removeEventListener("visibilitychange", onVisibility);
        window.removeEventListener("focus", onForeground);
      };
    },
  );

  // Rung five changes from waiting to running just past thirty seconds; a
  // dedicated timer lands on that boundary instead of waiting for the next
  // fifteen-second or whole-minute beat.
  createEffect(
    () => [running(), activeTurn(), nowMs()] as const,
    ([isRunning, turn, now]) => {
      if (!isRunning || turn === undefined) return;
      const status = turn.live_status;
      if (isToolLiveStatus(status)) return;
      const ownProgress =
        (turn.replies ?? []).some((reply) => reply.trim() !== "") || (turn.activity_count ?? 0) > 0;
      if (turn.unstructured_output === true && !ownProgress) return;
      if (status === "working" || ownProgress) return;
      if (turn.output_redirected === true) return;
      const start = parseTime(turn.started_at);
      if (start === null) return;
      const elapsedMs = Math.max(0, now - start);
      const seconds = Math.floor(elapsedMs / 1000);
      if (seconds > 30) return;
      const delay = Math.max(0, 31_000 - elapsedMs);
      const timer = window.setTimeout(() => {
        if (document.visibilityState === "hidden") return;
        setNowMs(Date.now());
      }, delay);
      return () => window.clearTimeout(timer);
    },
  );

  createEffect(
    () => running(),
    (active) => {
      if (!active) return;
      let stopped = false;
      let timer: ReturnType<typeof setInterval> | undefined;
      const startTimer = () => {
        if (stopped || timer !== undefined) return;
        // One read at a time: a beat that fires while the Space is still
        // answering would start a second read and discard the answer the
        // first one is about to deliver. The next beat reads again instead.
        timer = setInterval(() => {
          if (document.visibilityState === "hidden") return;
          if (refreshing() || loading()) return;
          void read(false);
        }, CONVERSATION_POLL_MS);
      };
      const stopTimer = () => {
        if (timer === undefined) return;
        clearInterval(timer);
        timer = undefined;
      };
      const onVisibility = () => {
        if (stopped) return;
        if (document.visibilityState === "hidden") {
          stopTimer();
          return;
        }
        startTimer();
        void read(false);
      };
      if (document.visibilityState !== "hidden") startTimer();
      document.addEventListener("visibilitychange", onVisibility);
      return () => {
        stopped = true;
        stopTimer();
        document.removeEventListener("visibilitychange", onVisibility);
      };
    },
  );

  createEffect(
    () => ({
      commands: props.commands,
      computer: props.computer,
      sessionId: props.sessionId,
      positionKey: props.positionKey,
    }),
    (current, previous) => {
      if (previous !== undefined && untrack(snapshot) !== null) {
        const captured = capturePosition();
        if (captured !== null) positions.set(keyOf(previous), captured);
      }
      generation += 1;
      positioned = false;
      restoreStopFocus = false;
      setSnapshot(null);
      setFailure(null);
      setRefreshFailed(false);
      setFollowing(false);
      setShowJump(false);
      setConfirmingStop(false);
      setStoppingStop(false);
      setStopFailed(false);
      setInfoOpen(false);
      void read(true, current);
    },
  );

  createEffect(
    () => confirmingStop(),
    (armed, previous) => {
      if (armed && previous === false) {
        queueMicrotask(() => {
          if (cancelStop?.isConnected && !cancelStop.disabled) cancelStop.focus();
        });
      }
      if (!armed && previous === true) {
        const restore = restoreStopFocus;
        restoreStopFocus = false;
        if (restore) {
          queueMicrotask(() => {
            if (infoTrigger?.isConnected && !infoTrigger.disabled) {
              infoTrigger.focus({ preventScroll: true });
            }
          });
        }
      }
    },
  );

  // A process that ends on its own, loses permission, or clears the snapshot
  // takes an armed confirmation with it; only the confirmation's own Cancel
  // and Escape put focus back on the info trigger.
  createEffect(
    () => [canStop(), confirmingStop(), stopFailed()] as const,
    ([allowed, armed, failed]) => {
      if (allowed) return;
      if (armed) {
        restoreStopFocus = false;
        setConfirmingStop(false);
      }
      if (failed) setStopFailed(false);
    },
  );

  createEffect(
    () => infoOpen(),
    (open) => {
      if (!open) return;
      queueMicrotask(() => {
        if (!mounted || !infoOpen()) return;
        infoPanel?.focus({ preventScroll: true });
      });
    },
  );

  const contentKey = createMemo(() => {
    const current = conversation();
    if (current === undefined) return "";
    return conversationContentKey(current);
  });

  // The first content that arrives decides where the reader starts: a
  // remembered position for this key, the turn they asked for, the bottom of
  // a running process, or the top of a history.
  createEffect(
    () => snapshot(),
    (current) => {
      if (current === null || positioned) return;
      positioned = true;
      const key = untrack(currentReadingKey);
      queueMicrotask(() => {
        if (!mounted || stream === undefined) return;
        if (untrack(snapshot) === null || untrack(currentReadingKey) !== key) return;
        const saved = positions.get(key);
        if (saved !== undefined && restorePosition(saved)) return;
        const focus = untrack(() => props.focusProcessSessionId?.trim() ?? "");
        if (focus !== "") {
          const target = [...stream.querySelectorAll<HTMLElement>("[data-turn]")].find(
            (element) => element.dataset.turn === focus,
          );
          if (target !== undefined) {
            if (typeof target.scrollIntoView === "function") {
              target.scrollIntoView({ block: "center" });
            } else {
              stream.scrollTop = Math.max(0, target.offsetTop - stream.offsetTop - 48);
            }
            syncFollowing();
            return;
          }
        }
        if (untrack(running)) {
          stickToBottom(false);
        } else {
          stream.scrollTop = 0;
          setFollowing(false);
          setShowJump(false);
        }
      });
    },
  );

  // Once a reader is following the live tail, new content moves the view with
  // it. A reader who scrolled up keeps their place and gets the jump pill.
  createEffect(
    () => contentKey(),
    (key, previous) => {
      if (previous === undefined || key === previous) return;
      if (untrack(() => positioned && following())) stickToBottom(false);
    },
  );

  onCleanup(() => {
    mounted = false;
    generation += 1;
    if (scrollTimer !== undefined) {
      window.clearTimeout(scrollTimer);
      scrollTimer = undefined;
    }
  });

  return (
    <>
      <DialogShell
        class="coding-conv"
        layerClass="coding-conv-layer"
        rawBody
        size="lg"
        expandable
        inertSiblings
        labelledBy={titleId}
        closeLabel={t("common.close")}
        data-coding-conversation={props.sessionId}
        closeRef={(element) => {
          closeButton = element;
        }}
        initialFocus={() => (props.hasParent && props.onBack ? backButton : closeButton)}
        restoreFocus={props.restoreFocus}
        onEscape={handleEscape}
        onClose={() => dialog.close()}
        headerStart={
          <Show when={props.hasParent && props.onBack}>
            <IconButton
              class="coding-conv__back"
              icon="chevron-left"
              label={t("common.back")}
              ref={(element) => {
                backButton = element;
              }}
              onClick={handleHeaderBack}
            />
          </Show>
        }
        headerContent={() => (
          <div class="coding-conv__titles">
            <h2 class="coding-conv__title" id={titleId}>
              {title()}
            </h2>
            <Show when={subtitle()}>{(line) => <p class="coding-conv__subtitle">{line()}</p>}</Show>
          </div>
        )}
        headerActions={
          <Show when={canOpenInfo()}>
            <IconButton
              class="coding-conv__more"
              icon="more"
              label={t("chat.coding.reader.actions")}
              ariaHasPopup="dialog"
              ariaExpanded={infoOpen()}
              ariaControls={infoOpen() ? infoId : undefined}
              ref={(element) => {
                infoTrigger = element;
                setInfoAnchor(element);
              }}
              onClick={() => setInfoOpen((open) => !open)}
            />
          </Show>
        }
        customFooter={
          <Show when={hasFooter()}>
            <footer class="coding-conv__foot">
              <Show when={props.onSwitchConversation !== undefined}>
                <Button
                  variant="ghost"
                  icon="swap"
                  class="coding-conv__switch"
                  onClick={handleSwitch}
                >
                  {t("chat.coding.switch")}
                </Button>
              </Show>
              <Show when={props.onReturnToOrigin !== undefined}>
                <Button
                  variant="ghost"
                  icon="source"
                  class="coding-conv__return"
                  onClick={() => {
                    if (!dialog.open()) {
                      props.onReturnToOrigin?.();
                      return;
                    }
                    returnToOrigin = true;
                    dialog.close();
                  }}
                >
                  {returnText()}
                </Button>
              </Show>
            </footer>
          </Show>
        }
      >
        <div class="coding-conv__stop-tray" data-open={confirmingStop() ? "true" : undefined}>
          <div class="coding-conv__stop-tray-inner">
            <Show when={confirmingStop()}>
              <div class="coding-conv__stop-confirm">
                <p class="coding-conv__stop-question">
                  {t("chat.coding.stopConfirm", { name: title() })}
                </p>
                <div class="coding-conv__stop-actions">
                  <Button
                    ref={(element) => {
                      cancelStop = element;
                    }}
                    variant="quiet"
                    disabled={stoppingStop()}
                    onClick={() => disarmStop()}
                  >
                    {t("common.cancel")}
                  </Button>
                  <Button
                    ref={(element) => {
                      confirmStopButton = element;
                    }}
                    variant="primary"
                    loading={stoppingStop()}
                    disabled={stoppingStop()}
                    onClick={() => void stopProcess()}
                  >
                    {t("chat.processes.confirmStop")}
                  </Button>
                </div>
              </div>
            </Show>
            <Show when={stopFailed()}>
              <p class="coding-conv__stop-error" role="alert">
                {t("chat.processes.stopFailed")}
              </p>
            </Show>
          </div>
        </div>

        <div class="coding-conv__view">
          <section
            class="coding-conv__stream"
            ref={(element) => {
              stream = element;
            }}
            onScroll={handleScroll}
            // biome-ignore lint/a11y/noNoninteractiveTabindex: the transcript scroll region takes focus so keyboard users can scroll the conversation.
            tabindex="0"
            aria-label={t("chat.coding.entry")}
            aria-busy={loading() ? "true" : undefined}
          >
            <div class="coding-conv__column">
              <Show when={loading() && snapshot() === null}>
                <div class="coding-conv__notice">
                  <LoadingState label={t("common.loading")} />
                </div>
              </Show>

              <Show when={!loading() && snapshot() === null && failure() !== null}>
                <Show when={failure() === "offline"}>
                  <div class="coding-conv__notice">
                    <p class="coding-conv__error" role="status">
                      {failureText()}
                    </p>
                    <Button
                      variant="ghost"
                      class="coding-conv__retry"
                      disabled={loading()}
                      onClick={() => void read(true)}
                    >
                      {t("chat.coding.retry")}
                    </Button>
                  </div>
                </Show>
                <Show when={failure() !== null && failure() !== "offline"}>
                  <QuietState text={failureText()} />
                </Show>
              </Show>

              <Show when={snapshot() !== null}>
                <Show
                  when={!emptyConversation()}
                  fallback={
                    <QuietState
                      text={
                        conversationRedirected()
                          ? t("chat.coding.noDetails")
                          : t("chat.coding.noText")
                      }
                      phrases={conversationRedirected()}
                      hint={safeResumeAvailable() ? t("chat.coding.resumeHint") : undefined}
                    />
                  }
                >
                  <Show when={conversation()?.truncated === true}>
                    <p class="coding-conv__trimmed">{t("chat.processes.conversation.truncated")}</p>
                  </Show>
                  {/* keyed={false} keeps each turn's DOM (and open prompt)
                      when a poll answers with fresh turn objects. */}
                  <For each={cleanedTurns()} keyed={false}>
                    {(view, index) => (
                      <>
                        <Show when={turnSeparator(cleanedTurns()[index - 1], view())}>
                          {(label) => <p class="coding-conv__time-sep">{label()}</p>}
                        </Show>
                        <ConversationTurn
                          view={view()}
                          botName={viewerBotName()}
                          toolLabel={toolLabel() ?? ""}
                          isLast={index === cleanedTurns().length - 1}
                          conversationRunning={running()}
                        />
                      </>
                    )}
                  </For>
                </Show>
                <Show when={running()}>
                  <div class="coding-conv__live">
                    <RunStatusMark status="running" />
                    <span class="coding-conv__live-text">
                      <span role="status">{activeLiveLine().status}</span>
                      <Show when={activeLiveLine().unit}>
                        {(unit) => (
                          <>
                            {" · "}
                            <span class="coding-conv__live-unit">{unit()}</span>
                          </>
                        )}
                      </Show>
                      <Show when={activeLiveLine().detail}>
                        {(detail) => (
                          <>
                            {" · "}
                            <Switch>
                              <Match when={detail().kind === "redirected"}>
                                <RedirectedPhrase />
                              </Match>
                              <Match when={detail().kind === "unstructured"}>
                                <UnstructuredPhrase recency={detail().text} />
                              </Match>
                              <Match when={detail().kind === "unit"}>
                                <span class="coding-conv__live-unit">{detail().text}</span>
                              </Match>
                              <Match when={detail().kind === "text"}>{detail().text}</Match>
                            </Switch>
                          </>
                        )}
                      </Show>
                    </span>
                  </div>
                </Show>
                <Show when={!running()}>
                  <p class="coding-conv__ended" role="status">
                    {endedText()}
                  </p>
                </Show>
                <Show when={refreshFailed()}>
                  <div class="coding-conv__refresh-error" role="status">
                    <span>{t("chat.processes.conversation.refreshFailed")}</span>
                    <Button
                      variant="ghost"
                      class="coding-conv__retry"
                      disabled={refreshing()}
                      onClick={() => void read(false)}
                    >
                      {t("chat.coding.retry")}
                    </Button>
                  </div>
                </Show>
              </Show>
            </div>
          </section>
          <Show when={showJump()}>
            <button type="button" class="coding-conv__jump" onClick={() => stickToBottom(true)}>
              <Icon name="arrow-down" size="sm" />
              {t("chat.processes.conversation.jumpLatest")}
            </button>
          </Show>
        </div>
      </DialogShell>

      <Popover
        anchor={infoAnchor()}
        open={infoOpen()}
        onClose={(reason) => {
          setInfoOpen(false);
          if (reason === "escape") focusInfoTrigger();
        }}
        align="end"
        minWidth={260}
        maxWidth={340}
        role="dialog"
        label={t("chat.coding.info")}
        id={infoId}
        class="coding-conv__info"
        panelRef={(element) => {
          element.tabIndex = -1;
          infoPanel = element;
        }}
      >
        <h2 class="coding-conv__info-title">{t("chat.coding.info")}</h2>
        <dl class="coding-conv__info-list">
          <div class="coding-conv__info-row">
            <dt class="coding-conv__info-label">{t("chat.coding.info.work")}</dt>
            <dd class="coding-conv__info-value">{title()}</dd>
          </div>
          <Show when={viewerBotName()}>
            {(name) => (
              <div class="coding-conv__info-row">
                <dt class="coding-conv__info-label">{t("chat.coding.info.bot")}</dt>
                <dd class="coding-conv__info-value">{name()}</dd>
              </div>
            )}
          </Show>
          <Show when={toolLabel()}>
            {(tool) => (
              <div class="coding-conv__info-row">
                <dt class="coding-conv__info-label">{t("chat.coding.info.tool")}</dt>
                <dd class="coding-conv__info-value">{tool()}</dd>
              </div>
            )}
          </Show>
          <Show when={computerName()}>
            {(name) => (
              <div class="coding-conv__info-row">
                <dt class="coding-conv__info-label">{t("chat.coding.info.computer")}</dt>
                <dd class="coding-conv__info-value">{name()}</dd>
              </div>
            )}
          </Show>
          <Show when={cwdValue()}>
            {(cwd) => (
              <div class="coding-conv__info-row coding-conv__info-row--path">
                <dt class="coding-conv__info-label">{t("chat.coding.info.cwd")}</dt>
                <dd class="coding-conv__info-value coding-conv__info-path">
                  <code
                    ref={(element) => {
                      cwdCodeEl = element;
                    }}
                    tabindex="-1"
                    class="coding-conv__info-path-code"
                  >
                    {cwd()}
                  </code>
                  <CopyButton
                    class="coding-conv__copy-path"
                    size="sm"
                    value={cwd()}
                    fallbackElement={() => cwdCodeEl}
                    label={t("chat.processes.copyPath")}
                    copiedLabel={t("chat.processes.copied")}
                    failedLabel={t("chat.message.copyFailed")}
                  />
                </dd>
              </div>
            )}
          </Show>
          <Show when={startedLabel()}>
            {(started) => (
              <div class="coding-conv__info-row">
                <dt class="coding-conv__info-label">{t("chat.coding.info.started")}</dt>
                <dd class="coding-conv__info-value">{started()}</dd>
              </div>
            )}
          </Show>
          <div class="coding-conv__info-row">
            <dt class="coding-conv__info-label">{t("chat.coding.info.status")}</dt>
            <dd class="coding-conv__info-value">
              {running() ? t("chat.coding.running") : t("chat.coding.ended")}
            </dd>
          </div>
          <Show when={endedLabel()}>
            {(ended) => (
              <div class="coding-conv__info-row">
                <dt class="coding-conv__info-label">{t("chat.coding.info.ended")}</dt>
                <dd class="coding-conv__info-value">{ended()}</dd>
              </div>
            )}
          </Show>
          <Show when={endReason()}>
            {(reason) => (
              <div class="coding-conv__info-row">
                <dt class="coding-conv__info-label">{t("chat.coding.info.reason")}</dt>
                <dd class="coding-conv__info-value">{reason()}</dd>
              </div>
            )}
          </Show>
        </dl>
        <Show when={copyTarget()}>
          {(copy) => (
            <div class="coding-conv__info-copy">
              <span class="coding-conv__info-label">
                {copy().kind === "session"
                  ? t("chat.coding.info.session")
                  : t("chat.processes.copyResume")}
              </span>
              <code
                ref={(element) => {
                  copyCodeEl = element;
                }}
                tabindex="-1"
                class="coding-conv__info-code"
              >
                {copy().value}
              </code>
              <CopyButton
                class="coding-conv__copy"
                size="sm"
                value={copy().value}
                fallbackElement={() => copyCodeEl}
                label={t(
                  copy().kind === "session"
                    ? "chat.processes.copySession"
                    : "chat.processes.copyResume",
                )}
                copiedLabel={t("chat.processes.copied")}
                failedLabel={t("chat.message.copyFailed")}
              />
            </div>
          )}
        </Show>
        <Show when={canStop()}>
          <Button
            class="coding-conv__info-stop"
            variant="ghost-danger"
            icon="stop"
            disabled={stoppingStop()}
            onClick={stopFromInfo}
          >
            {t("chat.coding.stopItem")}
          </Button>
        </Show>
      </Popover>
    </>
  );
}
