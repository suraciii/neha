import { createMemo } from "solid-js";
import type {
  Account,
  Approval,
  Bot,
  Chat,
  ChatStatus,
  Group,
  GroupApproval,
  QuestionView,
  RunProgress,
  RunWait,
  VaultRequest,
} from "@/shared/api";
import { t } from "@/shared/i18n";
import { isWaitingApproval } from "@/shared/lib/chat";
import { isRequestAnswered } from "../../model/credentials";
import type { ChatIdentity } from "./identity";

// The status projection's flat live source: the Conversation's records, run
// state, and the Group-level wait it belongs to.
export interface ChatStatusProps {
  account: Account;
  group?: Group | null;
  bot: Bot | null;
  chat?: Chat | null;
  groupApprovals?: GroupApproval[];
  approvals: Approval[];
  credentials: VaultRequest[];
  questions: Record<string, QuestionView>;
  // Looks up a Run's origin and whether it is a Subagent, so only a foreground
  // Run's Question turns the Chat's send into its direct answer. A Group or
  // Board Thread may also directly answer a BoardTask Run's Question; the
  // Group main stream cannot answer a Thread's Question.
  runOriginOf?: (run: string) => string | undefined;
  isSubagentRun?: (run: string) => boolean;
  threaded?: boolean;
  status: ChatStatus;
  queue: RunProgress | null;
  waiting: RunWait | null;
  waitingRun: string | null;
}

// The one status projection the header, stream, and composer read. Keeping the
// precedence here prevents three surfaces from naming the same wait differently.
export function createChatStatus(props: ChatStatusProps, _identity: ChatIdentity) {
  const approvalCards = (): GroupApproval[] =>
    props.group ? (props.groupApprovals ?? []) : props.approvals;
  const waiting = createMemo(() =>
    approvalCards().filter((approval) => isWaitingApproval(approval) && approval.expired !== true),
  );
  // A Subagent's Approval Card joins the stream, but it is not the Chat's own
  // wait: the Chat stays idle and the composer says nothing about it.
  const chatApprovalsWaiting = () =>
    waiting().filter(
      (approval) => !("subagent_title" in approval) || approval.subagent_title == null,
    );
  const ended = createMemo(() =>
    approvalCards().filter((approval) => !isWaitingApproval(approval) || approval.expired === true),
  );

  const title = () =>
    props.group?.name ?? props.bot?.name ?? props.chat?.bot_name ?? t("chat.title");
  const botName = () => props.bot?.name ?? props.chat?.bot_name ?? "Bot";
  const waitingForAnswer = () => props.status === "waiting";
  const failed = () => props.status === "failed";
  const approvalWaiting = () =>
    approvalCards().some(
      (approval) =>
        approval.decided !== true && approval.decided !== false && approval.expired !== true,
    );
  const credentialWaiting = () =>
    props.credentials.some((request) => !isRequestAnswered(request) && request.expired !== true);
  const questionWaiting = () =>
    Object.values(props.questions).some(
      (question) => !question.decision && !question.expired && !question.closed,
    );
  const foregroundQuestion = (question: QuestionView) => {
    if (props.isSubagentRun?.(question.run) === true) return false;
    const origin = props.runOriginOf?.(question.run);
    if (props.threaded !== true) {
      return props.group == null && origin === "user";
    }
    return origin === "user" || origin === "board_task";
  };
  const myQuestionWaiting = () =>
    Object.values(props.questions).some(
      (question) =>
        question.acting === props.account.id &&
        !question.decision &&
        !question.expired &&
        !question.closed &&
        foregroundQuestion(question),
    );
  // Name the kind of wait that actually stands, not the projection's stale
  // "working" word: the jobline's icon and its label choose the same wait.
  const waitingLabel = () =>
    questionWaiting()
      ? t("chat.waiting.question")
      : !approvalWaiting() && credentialWaiting()
        ? t("chat.waiting.credential")
        : t("chat.waiting");

  // What the wait is for: an Approval names no screen wait, so only a Run
  // waiting for its screen carries one.
  const waitingReason = () => (waitingForAnswer() && props.waiting ? props.waiting.reason : null);
  const attention = () => {
    if (waitingReason() === "control_request") {
      return {
        long: t("chat.waiting.controlRequest"),
        short: t("chat.waiting.controlRequest.short"),
      };
    }
    if (waitingReason() === "control") {
      return { long: t("chat.waiting.control"), short: t("chat.waiting.control.short") };
    }
    return { long: waitingLabel(), short: t("chat.waiting.short") };
  };

  // The Card the User answers: a takeover request, including one the User
  // accepted and has not claimed the screen for. A request answered Not now
  // is over.
  const controlRequest = () => {
    const run = props.waitingRun;
    const wait = props.waiting;
    if (!run || !wait || wait.reason !== "control_request" || wait.answer === "not_now")
      return null;
    return {
      run,
      request: wait.request ?? null,
      text: wait.text ?? null,
      accepted: wait.answer === "take_control",
    };
  };

  // The one notice the composer still needs: a wait changes what sending does,
  // or the Message answers the Bot's Question. A plain working Run has one
  // recorded behavior, so it needs no caption.
  const sendNotice = (): string | null => {
    if (myQuestionWaiting()) return t("chat.composer.question", { name: title() });
    if (waitingReason() === "control") return t("chat.composer.control", { name: title() });
    if (waitingReason() === "control_request")
      return t("chat.composer.controlRequest", { name: title() });
    // An Approval waits: the separate approval notice already says that an
    // ordinary Message queues without answering the Card.
    if (waitingForAnswer() && chatApprovalsWaiting().length > 0) return null;
    if (waitingForAnswer()) return t("chat.composer.queued", { name: title() });
    return null;
  };

  // Sending a Message while an Approval Card waits never answers that Card.
  // The warning stays beside the queue place, which is a different fact.
  const approvalNotice = (): string | null =>
    waitingForAnswer() && chatApprovalsWaiting().length > 0
      ? t("chat.composer.approvalNotice")
      : null;

  // How many requests a waiting Run has ahead. A running Run shows the Bot
  // working instead, so the two never show together.
  const queueLabel = (): string | null => {
    const queue = props.queue;
    if (queue?.status !== "queued") return null;
    // The running run holds place 1, so place N has N - 1 requests ahead.
    const ahead = Math.max((queue.position ?? 1) - 1, 0);
    if (ahead === 0) {
      return queue.busyElsewhere ? t("chat.queue.busyElsewhere") : t("chat.queue.queued");
    }
    return t(ahead === 1 ? "chat.queue.waiting.one" : "chat.queue.waiting.many", { count: ahead });
  };

  return {
    approvalCards,
    waiting,
    ended,
    title,
    botName,
    waitingForAnswer,
    failed,
    approvalWaiting,
    credentialWaiting,
    questionWaiting,
    myQuestionWaiting,
    waitingLabel,
    waitingReason,
    attention,
    controlRequest,
    sendNotice,
    approvalNotice,
    chatApprovalsWaiting,
    queueLabel,
  };
}

export type ChatStatusView = ReturnType<typeof createChatStatus>;
