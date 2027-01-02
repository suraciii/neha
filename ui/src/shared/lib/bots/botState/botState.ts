import type { ChatStatus } from "@/shared/api";
import { t } from "@/shared/i18n";
import type { WorkProgressCount } from "@/shared/lib/chat";

// The one precedence a Bot's state follows wherever the client names it: a wait
// for the User (an Approval or a Question) outranks work in progress, and work
// in progress outranks an idle Bot. Unread is the idle row's own mark, so it
// never outranks work and never changes the tone of a wait.
//
// `status` is the Space's projection of the Chat; `waiting` is the page's own
// knowledge of an unanswered request, which can arrive before that projection
// does. A caller hands in both and reads one answer, so the roster row, the Chat
// header, and the Thread cannot disagree about the same Bot.
export type BotTone = "attention" | "running" | "idle";

/** The corner mark the Bot's picture carries for that state. */
export type BotMark = "waiting" | "working" | "unread" | "idle";

export interface BotStateInput {
  /** The Space's projection of the Bot's Chat. */
  status?: ChatStatus | null;
  /** Whether an Approval, Question, Credential, or Control request waits. */
  waiting?: boolean;
  /** Whether a Bot Message landed while this Chat was not on screen. */
  unread?: boolean;
  /** What the wait is for, when the caller can name it. */
  detail?: string | null;
  /** How many plan entries are done, when the Bot is running. */
  progress?: WorkProgressCount | null;
}

export interface BotState {
  /** The state that wins: attention, running, or idle. */
  tone: BotTone;
  /** The mark the Bot's picture draws for that state. */
  mark: BotMark;
  /** The row's one state line, or null when an idle row shows the preview. */
  text: string | null;
}

export function botStateOf(input: BotStateInput): BotState {
  if (input.waiting === true || input.status === "waiting") {
    return {
      tone: "attention",
      mark: "waiting",
      text: input.detail
        ? t("roster.waiting.reason", { reason: input.detail })
        : t("roster.waiting"),
    };
  }
  if (input.status === "working") {
    return {
      tone: "running",
      mark: input.unread === true ? "unread" : "working",
      text:
        input.progress && input.progress.done > 0
          ? t("chat.working.plan", { done: input.progress.done, total: input.progress.total })
          : t("chat.working"),
    };
  }
  if (input.unread === true) {
    return { tone: "idle", mark: "unread", text: null };
  }
  return { tone: "idle", mark: "idle", text: null };
}
