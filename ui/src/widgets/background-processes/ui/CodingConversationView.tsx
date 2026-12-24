// One Coding Agent conversation, read as a calm transcript: the Bot's
// instructions on the right, the agent's replies on the left, and one
// transient status line while the agent still works. The view is strictly
// read-only: every action either copies the resume command, stops the process,
// or closes the surface.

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
import { type Commands, ProtocolError } from "@/shared/api";
import { locale, t } from "@/shared/i18n";
import {
  type CodingAgentKind,
  codingAgentKind,
  codingAgentLabel,
  commandHeadline,
  type ProcessSessionConversation,
  type ProcessSessionConversationTurn,
  type ProcessSessionItem,
  type ProcessSessionSnapshot,
  processTitle,
  shortCwd,
  shortSession,
  watchProcessChanges,
} from "@/shared/lib/computers";
import {
  dayLabel,
  durationLabel,
  effectiveTimeZone,
  timeOfDay,
  zonedDayNumber,
} from "@/shared/lib/format";
import { useReducedMotion } from "@/shared/lib/interaction";
import Badge from "@/shared/ui/Badge";
import Button from "@/shared/ui/Button";
import CopyButton from "@/shared/ui/CopyButton";
import DialogShell from "@/shared/ui/DialogShell";
import Icon from "@/shared/ui/Icon";
import IconButton from "@/shared/ui/IconButton";
import Markdown from "@/shared/ui/Markdown";
import RunStatusMark, { type RunMarkStatus } from "@/shared/ui/RunStatusMark";
import { LoadingState } from "@/shared/ui/Spinner";
import Tooltip from "@/shared/ui/Tooltip";
import "./CodingConversationView.css";

// The view polls gently while the process runs, and a wake from the Space
// reads immediately. Everything stops the moment the process ends or the
// surface closes.
const CONVERSATION_POLL_MS = 2_500;
const FOLLOW_THRESHOLD_PX = 48;
const TURN_SEPARATOR_MS = 5 * 60_000;
const PROMPT_LINE_LIMIT = 12;
const PROMPT_CHAR_LIMIT = 600;
const JUMP_SETTLE_MS = 600;

type ConversationStatus = ProcessSessionConversation["status"];
type ConversationFailure = "hidden" | "offline" | "expired";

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
  seed?: ProcessSessionItem | null;
  /** A host that keeps its own process list re-reads it after a stop. */
  onChanged?: () => void;
  /** Where focus returns when the dialog closes (a header pill, when it opened this view). */
  restoreFocus?: HTMLElement | null | (() => HTMLElement | undefined);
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
      icon="message"
      class={["coding-conv-entry", props.class ?? ""].filter(Boolean).join(" ")}
      ref={props.ref}
      onClick={props.onClick}
    >
      {t("chat.processes.conversation.open")}
    </Button>
  );
}

// The parser names a failure in the Computer's English sentence so the record
// keeps one authority for it. The sentences a reader sees are fixed, so the
// view answers those in the reader's language and only falls back to the raw
// text for a reason it does not know.
const TERMINATED_BY = /^The process was terminated by (.+)$/;
const DENIED_NAMED = /^The agent was denied permission for: (.+)$/;
const EXIT_CODE = /^The process exited with code (-?\d+)$/;
const STOPPED_WITH_REASON = /^The agent stopped with reason "(.*)"$/;
const STOPPED = /^The agent stopped: (.+)$/;
const ENDED_WITH_STATUS = /^The agent ended with status "(.*)"$/;
// dsh names this one as the run, not the agent: it is the `final.reason.kind`
// its stream reported when it did not complete.
const ENDED_WITH_REASON = /^The run ended with reason "(.*)"$/;

function failureText(error: string): string {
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
    // A failure line is a sentence, like every other mapping here, so it names
    // the exit code in a sentence too rather than in the row's own label.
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
  return error;
}

function failureFor(error: unknown): ConversationFailure {
  const code = error instanceof ProtocolError ? error.code : "";
  if (code === "redaction_unavailable" || code === "forbidden") return "hidden";
  if (code === "not_found") return "expired";
  return "offline";
}

function markStatus(status: ConversationStatus): RunMarkStatus {
  switch (status) {
    case "running":
      return "running";
    case "completed":
      return "succeeded";
    case "failed":
      return "failed";
    case "stopped":
      return "cancelled";
  }
}

function statusText(status: ConversationStatus): string {
  switch (status) {
    case "running":
      return t("chat.processes.conversation.status.running");
    case "completed":
      return t("chat.processes.conversation.status.completed");
    case "failed":
      return t("chat.processes.conversation.status.failed");
    case "stopped":
      return t("chat.processes.conversation.status.stopped");
  }
}

function liveStatusText(
  status: ConversationStatus,
  live: ProcessSessionConversationTurn["live_status"],
  hasReplies: boolean,
): string | null {
  if (status !== "running") return null;
  switch (live) {
    case "waiting":
      return t("chat.processes.conversation.live.waiting");
    case "reading":
      return t("chat.processes.conversation.live.reading");
    case "editing":
      return t("chat.processes.conversation.live.editing");
    case "running_command":
      return t("chat.processes.conversation.live.running_command");
    case "searching":
      return t("chat.processes.conversation.live.searching");
    case "working":
      return t("chat.processes.conversation.live.working");
    default:
      return hasReplies
        ? t("chat.processes.conversation.live.working")
        : t("chat.processes.conversation.live.waiting");
  }
}

function stampTime(value: string | undefined): string {
  if (value === undefined || value.trim() === "") return "";
  return timeOfDay(value);
}

// The quiet timestamp between two turns: only when they are more than five
// minutes apart or a calendar day divides them.
function turnSeparator(
  previous: ProcessSessionConversationTurn | undefined,
  current: ProcessSessionConversationTurn,
): string | null {
  const currentAt = current.started_at;
  if (previous === undefined || currentAt === undefined) return null;
  const previousAt = previous.ended_at ?? previous.started_at;
  if (previousAt === undefined) return null;
  const currentDate = new Date(currentAt);
  const previousDate = new Date(previousAt);
  if (Number.isNaN(currentDate.getTime()) || Number.isNaN(previousDate.getTime())) return null;
  const zone = effectiveTimeZone();
  const crossedDay = zonedDayNumber(previousDate, zone) !== zonedDayNumber(currentDate, zone);
  const gap = currentDate.getTime() - previousDate.getTime();
  if (!crossedDay && gap <= TURN_SEPARATOR_MS) return null;
  const time = timeOfDay(currentAt);
  if (!crossedDay) return time;
  return `${dayLabel(currentAt, locale())} · ${time}`;
}

function QuietState(props: { text: string; class?: string }) {
  return (
    <div class={["coding-conv__notice", props.class ?? ""].filter(Boolean).join(" ")} role="status">
      <p class="coding-conv__quiet">{props.text}</p>
    </div>
  );
}

// A meta fact whose full value is longer than the row can show. The shared
// tooltip carries the whole path or session id beside the shortened form, so
// neither the pointer nor the keyboard meets a native title.
function MetaFact(props: { text: string; full?: string; class?: string }) {
  const full = () => {
    const value = props.full?.trim() ?? "";
    return value === "" || value === props.text ? undefined : value;
  };
  const body = (
    <span class={["coding-conv__meta-part", props.class ?? ""].filter(Boolean).join(" ")}>
      <span class="coding-conv__meta-text">{props.text}</span>
    </span>
  );
  return (
    <Show when={full()} fallback={body}>
      {(value) => (
        <Tooltip content={value()} class="coding-conv__meta-tip">
          {body}
        </Tooltip>
      )}
    </Show>
  );
}

function ConversationTurn(props: {
  turn: ProcessSessionConversationTurn;
  toolLabel: string;
  label: string;
  first: boolean;
}) {
  const [expanded, setExpanded] = createSignal(false);
  const prompt = () => props.turn.prompt ?? "";
  const hasPrompt = () => prompt().trim() !== "";
  const promptLong = () => {
    const text = prompt();
    if ([...text].length > PROMPT_CHAR_LIMIT) return true;
    return text.split(/\r?\n/).length > PROMPT_LINE_LIMIT;
  };
  const promptTime = () => stampTime(props.turn.started_at);
  const replyTime = () => stampTime(props.turn.ended_at ?? props.turn.started_at);
  const botName = () => t("chat.processes.conversation.bot");
  const askStamp = () => {
    const time = promptTime();
    return time === "" ? botName() : `${botName()} · ${time}`;
  };
  // A missing prompt still says who asked and when, never an empty bubble.
  const startedStamp = () => {
    const parts = [botName()];
    const time = promptTime();
    if (time !== "") parts.push(time);
    const label = props.label.trim();
    parts.push(props.first && label !== "" ? label : t("chat.processes.conversation.startedTask"));
    return parts.join(" · ");
  };
  const replies = () => props.turn.replies ?? [];
  const replyStamp = () => {
    const time = replyTime();
    return time === "" ? props.toolLabel : `${props.toolLabel} · ${time}`;
  };
  const live = () =>
    liveStatusText(props.turn.status, props.turn.live_status, replies().length > 0);
  const failure = () => {
    const error = props.turn.error?.trim() ?? "";
    if (error !== "") return failureText(error);
    if (props.turn.status !== "failed") return null;
    const code = props.turn.exit_code;
    if (code === undefined || code === 0) return null;
    return t("chat.processes.conversation.failure.exitCode", { code });
  };

  return (
    <div class="coding-conv__turn" data-turn={props.turn.process_session_id}>
      <Show when={hasPrompt()} fallback={<p class="coding-conv__started">{startedStamp()}</p>}>
        <div class="coding-conv__user">
          <div class="coding-conv__bubble">
            <p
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
                onClick={() => setExpanded((value) => !value)}
              >
                {t(
                  expanded()
                    ? "chat.processes.conversation.collapse"
                    : "chat.processes.conversation.expand",
                )}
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
              <Markdown text={reply} headingBase={3} />
            </div>
          </div>
        )}
      </For>
      <Show when={live()}>
        {(text) => (
          <div class="coding-conv__live">
            <RunStatusMark status="running" />
            <span class="coding-conv__live-text">{text()}</span>
          </div>
        )}
      </Show>
      <Show when={failure()}>
        {(text) => (
          <p class="coding-conv__turn-error" role="alert">
            {text()}
          </p>
        )}
      </Show>
    </div>
  );
}

export default function CodingConversationView(props: CodingConversationViewProps) {
  const titleId = createUniqueId();
  const [snapshot, setSnapshot] = createSignal<ProcessSessionSnapshot | null>(null);
  const [loading, setLoading] = createSignal(true);
  const [failure, setFailure] = createSignal<ConversationFailure | null>(null);
  const [refreshFailed, setRefreshFailed] = createSignal(false);
  const [refreshing, setRefreshing] = createSignal(false);
  const [now, setNow] = createSignal(Date.now());
  const [confirmingStop, setConfirmingStop] = createSignal(false);
  const [stoppingStop, setStoppingStop] = createSignal(false);
  const [stopFailed, setStopFailed] = createSignal(false);
  const [following, setFollowing] = createSignal(false);
  const [showJump, setShowJump] = createSignal(false);
  const reducedMotion = useReducedMotion();

  let mounted = true;
  let generation = 0;
  let positioned = false;
  let stream: HTMLDivElement | undefined;
  let cancelStop: HTMLButtonElement | undefined;
  let confirmStopButton: HTMLButtonElement | undefined;
  let stopTrigger: HTMLButtonElement | undefined;
  let backButton: HTMLButtonElement | undefined;
  let closeButton: HTMLButtonElement | undefined;
  let restoreStopFocus = false;
  let suppressScroll = false;
  let scrollTimer: number | undefined;

  const conversation = createMemo(() => snapshot()?.conversation);
  const turns = createMemo(() => conversation()?.turns ?? []);
  const running = () => snapshot()?.status === "running" || conversation()?.status === "running";
  const hasAnyReply = () => turns().some((turn) => (turn.replies?.length ?? 0) > 0);
  // A session that ended without any reply is a plain text or otherwise
  // unstructured run: the reader gets the quiet explanation, not empty turns.
  const unstructured = () => {
    if (snapshot() === null) return false;
    if (conversation() === undefined) return !running();
    // A failed turn without a reply still says why it failed, even when the
    // record carries only a non-zero exit code: only a session with neither a
    // reply nor a failure is a plain unstructured run.
    const failed = turns().some(
      (turn) =>
        (turn.error?.trim() ?? "") !== "" ||
        (turn.status === "failed" && turn.exit_code !== undefined && turn.exit_code !== 0),
    );
    return !running() && !hasAnyReply() && !failed;
  };

  const statusKind = createMemo<ConversationStatus | null>(() => {
    const current = conversation();
    if (current !== undefined) return current.status;
    const currentSnapshot = snapshot();
    if (currentSnapshot === null) return null;
    return currentSnapshot.status === "running" ? "running" : null;
  });

  const title = () => {
    const current = snapshot();
    if (current !== null) {
      const label = current.label?.trim() ?? "";
      if (label !== "") return label;
      const command = current.command?.trim() ?? "";
      if (command !== "") return commandHeadline(command);
    }
    const seed = props.seed;
    if (seed?.can_inspect) return processTitle(seed);
    return shortSession(props.sessionId);
  };

  const toolKind = (): CodingAgentKind | null => {
    const fromConversation = conversation()?.tool;
    if (fromConversation !== undefined) return fromConversation;
    const seed = props.seed;
    return seed != null ? codingAgentKind(seed) : null;
  };
  const toolLabel = () => {
    const kind = toolKind();
    return kind === null ? null : codingAgentLabel(kind);
  };

  // The Space scrubs the conversation's own `cwd`, while the envelope one is
  // the recorded command summary's directory: prefer the scrubbed copy.
  const cwd = () => {
    const fromConversation = conversation()?.cwd?.trim() ?? "";
    if (fromConversation !== "") return fromConversation;
    const fromSnapshot = snapshot()?.cwd?.trim() ?? "";
    return fromSnapshot === "" ? null : fromSnapshot;
  };

  const agentSessionId = () => {
    const id = conversation()?.agent_session_id?.trim() ?? "";
    return id === "" ? null : id;
  };

  const resumeCmd = () => {
    const value = conversation()?.resume_cmd?.trim() ?? "";
    return value === "" ? null : value;
  };

  const copyLabel = () =>
    t(conversation()?.tool === "dsh" ? "chat.processes.copySession" : "chat.processes.copyResume");

  const canStop = () => {
    const current = snapshot();
    if (current === null) return false;
    return current.can_stop && current.status === "running";
  };

  const runningStart = () => {
    if (!running()) return undefined;
    const activeTurn = [...turns()].reverse().find((turn) => turn.status === "running");
    return activeTurn?.started_at ?? snapshot()?.started_at;
  };

  const runningDuration = () => {
    if (!running()) return null;
    const started = runningStart();
    if (started === undefined) return null;
    const at = Date.parse(started);
    if (Number.isNaN(at)) return null;
    return durationLabel(Math.max(0, now() - at));
  };

  const terminalAnnouncement = () => {
    const status = statusKind();
    if (status === null || status === "running") return "";
    return statusText(status);
  };

  const displayLabel = () => {
    const fromSnapshot = snapshot()?.label?.trim() ?? "";
    if (fromSnapshot !== "") return fromSnapshot;
    const seed = props.seed;
    if (seed?.can_inspect) return seed.label?.trim() ?? "";
    return "";
  };

  const failureText = () => {
    const current = failure();
    if (current === "hidden") return t("chat.processes.conversation.hidden");
    if (current === "expired") return t("chat.processes.conversation.expired");
    return t("chat.processes.conversation.offline");
  };

  watchProcessLifecycle({
    commands: () => props.commands,
    computer: () => props.computer,
    running,
    read: () => void read(false),
  });

  const contentKey = createMemo(() => {
    const current = conversation();
    if (current === undefined) return "";
    return [
      current.status,
      current.truncated === true ? "1" : "0",
      ...current.turns.map((turn) =>
        [
          turn.process_session_id,
          turn.status,
          turn.started_at ?? "",
          turn.ended_at ?? "",
          turn.prompt ?? "",
          turn.error ?? "",
          turn.live_status ?? "",
          (turn.replies ?? []).join("\u0001"),
        ].join("\u0002"),
      ),
    ].join("\u0003");
  });

  // The first read hands the target it was opened for, so the effect that
  // opens the surface never reads props outside its own tracking scope.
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
      const answer = await commands.command("process_session_inspect", {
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
      if (snapshot() === null) setFailure(failureFor(error));
      else setRefreshFailed(true);
    } finally {
      if (mounted && gen === generation) {
        setLoading(false);
        setRefreshing(false);
      }
    }
  }

  // A watcher whose lifetime follows the process status: it is attached only
  // while the surface is open and the process still runs.
  function watchProcessLifecycle(scope: {
    commands: () => Commands;
    computer: () => string;
    running: () => boolean;
    read: () => void;
  }) {
    createEffect(
      () => [scope.running(), scope.commands(), scope.computer()] as const,
      ([active, commands, computer]) => {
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
            scope.read();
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
          scope.read();
        };
        if (document.visibilityState !== "hidden") startTimer();
        document.addEventListener("visibilitychange", onVisibility);
        const stopWatching = watchProcessChanges(commands, (changed) => {
          if (stopped) return;
          if (changed !== "" && changed !== computer) return;
          scope.read();
        });
        return () => {
          stopped = true;
          stopTimer();
          document.removeEventListener("visibilitychange", onVisibility);
          stopWatching();
        };
      },
    );
  }

  createEffect(
    () => ({
      commands: props.commands,
      computer: props.computer,
      sessionId: props.sessionId,
    }),
    ({ commands, computer, sessionId }) => {
      generation += 1;
      positioned = false;
      setSnapshot(null);
      setFailure(null);
      setRefreshFailed(false);
      setFollowing(false);
      setShowJump(false);
      setConfirmingStop(false);
      setStoppingStop(false);
      setStopFailed(false);
      void read(true, { commands, computer, sessionId });
    },
  );

  createEffect(
    () => running(),
    (active) => {
      if (!active) return;
      setNow(Date.now());
      const timer = setInterval(() => setNow(Date.now()), 1_000);
      return () => clearInterval(timer);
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
            if (stopTrigger?.isConnected && !stopTrigger.disabled) stopTrigger.focus();
          });
        }
      }
    },
  );

  // A process that ends on its own takes an armed Stop with it: the header's
  // control is gone, so the confirmation under it must not stay behind. A stop
  // already in flight keeps its confirmation until it answers, then disarms.
  createEffect(
    () => [canStop(), stoppingStop()] as const,
    ([allowed, stopping]) => {
      if (!allowed && !stopping) {
        setConfirmingStop(false);
        setStopFailed(false);
      }
    },
  );

  // The first content that arrives decides where the reader starts: the turn
  // they asked for, the bottom of a running process, or the top of a history.
  createEffect(
    () => snapshot(),
    (current) => {
      if (current === null || positioned) return;
      positioned = true;
      queueMicrotask(() => {
        if (!mounted || stream === undefined) return;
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
            const atBottom = distanceToBottom() <= FOLLOW_THRESHOLD_PX;
            setFollowing(atBottom);
            setShowJump(!atBottom);
            return;
          }
        }
        if (untrack(running)) {
          stickToBottom(false);
        } else {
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

  function distanceToBottom(): number {
    if (stream === undefined) return 0;
    return stream.scrollHeight - stream.scrollTop - stream.clientHeight;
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
    const atBottom = distanceToBottom() <= FOLLOW_THRESHOLD_PX;
    setFollowing(atBottom);
    setShowJump(!atBottom);
  }

  function ownsStopFocus(): boolean {
    const active = document.activeElement;
    return (
      active === null ||
      active === document.body ||
      active === cancelStop ||
      active === confirmStopButton ||
      active === stopTrigger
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

  async function stopProcess() {
    if (stoppingStop()) return;
    setStoppingStop(true);
    setStopFailed(false);
    try {
      await props.commands.command("process_session_stop", {
        computer: props.computer,
        session_id: snapshot()?.session_id ?? props.sessionId,
      });
      if (!mounted) return;
      disarmStop();
      props.onChanged?.();
      void read(false);
    } catch {
      if (mounted) setStopFailed(true);
    } finally {
      if (mounted) setStoppingStop(false);
    }
  }

  // Escape unwinds in LIFO order inside this dialog: an armed Stop gives up
  // its confirmation first, a child view steps back to its parent second, and
  // only then does the dialog itself close.
  function handleEscape(): boolean {
    if (confirmingStop()) {
      if (!stoppingStop()) disarmStop();
      return false;
    }
    if (props.hasParent && props.onBack !== undefined) {
      props.onBack();
      return false;
    }
    return true;
  }

  onCleanup(() => {
    mounted = false;
    generation += 1;
    if (scrollTimer !== undefined) {
      window.clearTimeout(scrollTimer);
      scrollTimer = undefined;
    }
  });

  return (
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
      onClose={props.onClose}
      headerStart={
        <Show when={props.hasParent && props.onBack}>
          <IconButton
            class="coding-conv__back"
            icon="arrow-left"
            label={t("common.back")}
            ref={(element) => {
              backButton = element;
            }}
            onClick={() => props.onBack?.()}
          />
        </Show>
      }
      headerContent={() => (
        <div class="coding-conv__titles">
          <div class="coding-conv__title-row">
            <h2 class="coding-conv__title" id={titleId}>
              {title()}
            </h2>
            <Show when={toolLabel()}>
              {(tool) => (
                <Badge tone="subtle" class="coding-conv__tool">
                  {tool()}
                </Badge>
              )}
            </Show>
          </div>
          <Show when={statusKind()}>
            {(status) => (
              <div class="coding-conv__meta">
                <span class="coding-conv__meta-part">
                  <RunStatusMark status={markStatus(status())} class="coding-conv__mark" />
                  <span class="coding-conv__status-word">
                    {statusText(status())}
                    <Show when={runningDuration()}>{(duration) => <span> {duration()}</span>}</Show>
                  </span>
                </span>
                <Show when={cwd()}>
                  {(path) => (
                    <>
                      <span class="coding-conv__sep" aria-hidden="true">
                        ·
                      </span>
                      <MetaFact
                        text={shortCwd(path())}
                        full={path()}
                        class="coding-conv__fact mono"
                      />
                    </>
                  )}
                </Show>
                <Show when={agentSessionId()}>
                  {(id) => (
                    <>
                      <span class="coding-conv__sep" aria-hidden="true">
                        ·
                      </span>
                      <MetaFact
                        text={shortSession(id())}
                        full={id()}
                        class="coding-conv__fact mono"
                      />
                    </>
                  )}
                </Show>
              </div>
            )}
          </Show>
        </div>
      )}
      headerActions={
        <div class="coding-conv__head-actions">
          <Show when={resumeCmd()}>
            {(value) => (
              <CopyButton
                class="coding-conv__copy"
                size="sm"
                value={value()}
                label={copyLabel()}
                copiedLabel={t("chat.processes.copied")}
                failedLabel={t("chat.message.copyFailed")}
              />
            )}
          </Show>
          <Show when={canStop()}>
            <IconButton
              class="coding-conv__stop"
              variant="soft"
              shape="circle"
              icon="stop"
              label={t("chat.processes.stopAria", { name: title() })}
              loading={stoppingStop()}
              disabled={stoppingStop()}
              ref={(element) => {
                stopTrigger = element;
              }}
              onClick={armStop}
            />
          </Show>
        </div>
      }
      customFooter={
        <footer class="coding-conv__foot">
          <p class="coding-conv__foot-text">{t("chat.processes.conversation.foot")}</p>
        </footer>
      }
    >
      <div class="coding-conv__stop-tray" data-open={confirmingStop() ? "true" : undefined}>
        <div class="coding-conv__stop-tray-inner">
          <Show when={confirmingStop()}>
            <div class="coding-conv__stop-confirm">
              <p class="coding-conv__stop-question">
                {t("chat.processes.conversation.stopConfirm")}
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
        <div
          class="coding-conv__stream"
          ref={(element) => {
            stream = element;
          }}
          onScroll={handleScroll}
          aria-busy={loading() ? "true" : undefined}
        >
          <div class="coding-conv__column">
            <span class="sr-only" role="status">
              {terminalAnnouncement()}
            </span>

            <Show when={loading() && snapshot() === null}>
              <div class="coding-conv__notice">
                <LoadingState label={t("common.loading")} />
              </div>
            </Show>

            <Show when={!loading() && snapshot() === null && failure() !== null}>
              <Show when={failure() === "offline"}>
                <div class="coding-conv__notice">
                  <p class="coding-conv__error" role="alert">
                    {t("chat.processes.conversation.offline")}
                  </p>
                  <Button
                    variant="ghost"
                    class="coding-conv__retry"
                    disabled={loading()}
                    onClick={() => void read(true)}
                  >
                    {t("chat.processes.conversation.retry")}
                  </Button>
                </div>
              </Show>
              <Show when={failure() !== null && failure() !== "offline"}>
                <QuietState text={failureText()} />
              </Show>
            </Show>

            <Show when={snapshot() !== null}>
              <Show
                when={!unstructured()}
                fallback={<QuietState text={t("chat.processes.conversation.empty")} />}
              >
                <Show when={conversation()?.truncated === true}>
                  <p class="coding-conv__trimmed">{t("chat.processes.conversation.truncated")}</p>
                </Show>
                <For each={turns()}>
                  {(turn, index) => (
                    <>
                      <Show when={turnSeparator(turns()[index() - 1], turn)}>
                        {(label) => <p class="coding-conv__time-sep">{label()}</p>}
                      </Show>
                      <ConversationTurn
                        turn={turn}
                        toolLabel={toolLabel() ?? ""}
                        label={displayLabel()}
                        first={index() === 0}
                      />
                    </>
                  )}
                </For>
                <Show when={running() && turns().length === 0}>
                  <div class="coding-conv__live">
                    <RunStatusMark status="running" />
                    <span class="coding-conv__live-text">
                      {t("chat.processes.conversation.live.waiting")}
                    </span>
                  </div>
                </Show>
              </Show>
              <Show when={refreshFailed()}>
                <div class="coding-conv__refresh-error" role="alert">
                  <span>{t("chat.processes.conversation.refreshFailed")}</span>
                  <Button
                    variant="ghost"
                    class="coding-conv__retry"
                    disabled={refreshing()}
                    onClick={() => void read(false)}
                  >
                    {t("chat.processes.conversation.retry")}
                  </Button>
                </div>
              </Show>
            </Show>
          </div>
        </div>
        <Show when={showJump()}>
          <button type="button" class="coding-conv__jump" onClick={() => stickToBottom(true)}>
            <Icon name="arrow-down" size="sm" />
            {t("chat.processes.conversation.jumpLatest")}
          </button>
        </Show>
      </div>
    </DialogShell>
  );
}
