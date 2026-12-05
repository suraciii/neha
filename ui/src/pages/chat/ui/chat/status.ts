import { createMemo } from "solid-js";
import type { GroupApproval, InFlightMode } from "@/shared/api";
import { t } from "@/shared/i18n";
import { isWaitingApproval } from "../../model/approvals";
import type { ChatIdentity } from "./identity";
import type { ChatViewProps } from "./props";

type ChatStatusProps = Pick<
  ChatViewProps,
  | "account"
  | "group"
  | "bot"
  | "chat"
  | "groupApprovals"
  | "approvals"
  | "credentials"
  | "questions"
  | "status"
  | "queue"
  | "waiting"
  | "waitingRun"
  | "groupWaitingOn"
>;

// The one status projection the header, stream, and composer read. Keeping the
// precedence here prevents three surfaces from naming the same wait differently.
export function createChatStatus(props: ChatStatusProps, identity: ChatIdentity) {
  const approvalCards = (): GroupApproval[] =>
    props.group ? (props.groupApprovals ?? []) : props.approvals;
  const waiting = createMemo(() =>
    approvalCards().filter((approval) => isWaitingApproval(approval) && approval.expired !== true),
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
    approvalCards().some((approval) => approval.decided !== true && approval.decided !== false);
  const credentialWaiting = () =>
    props.credentials.some((request) => !request.saved && !request.declined && !request.expired);
  const questionWaiting = () =>
    Object.values(props.questions).some(
      (question) => !question.decision && !question.expired && !question.closed,
    );
  const myQuestionWaiting = () =>
    Object.values(props.questions).some(
      (question) =>
        question.acting === props.account.id &&
        !question.decision &&
        !question.expired &&
        !question.closed,
    );
  const waitingLabel = () =>
    waitingForAnswer() && questionWaiting()
      ? t("chat.waiting.question")
      : props.group
        ? props.groupWaitingOn === props.account.id
          ? t("group.waiting.you")
          : props.groupWaitingOn
            ? t("group.waiting.other", { name: identity.userNameOf(props.groupWaitingOn) })
            : t("group.waiting.another")
        : waitingForAnswer() && !approvalWaiting() && credentialWaiting()
          ? t("chat.waiting.credential")
          : t("chat.waiting");

  // What the wait is for: an Approval names no screen wait, so only a Run
  // waiting for its screen carries one.
  const waitingReason = () => (waitingForAnswer() && props.waiting ? props.waiting.reason : null);
  const attention = () => {
    if (waitingReason() === "takeover") {
      return { long: t("chat.waiting.takeover"), short: t("chat.waiting.takeover.short") };
    }
    if (waitingReason() === "control") {
      return { long: t("chat.waiting.control"), short: t("chat.waiting.control.short") };
    }
    return { long: waitingLabel(), short: t("chat.waiting.short") };
  };

  // The Card the User answers: a takeover request, including one the User
  // accepted and has not claimed the screen for. A request answered Not now
  // is over.
  const takeover = () => {
    const run = props.waitingRun;
    const wait = props.waiting;
    if (!run || !wait || wait.reason !== "takeover" || wait.answer === "not_now") return null;
    return { run, text: wait.text ?? null, accepted: wait.answer === "take_control" };
  };

  // What the composer says while the Run works or waits: a screen wait names the
  // screen, a waiting Run can only take a queued Run, and a working Run is
  // joined at its next step in Steer mode. Nothing here stops the Run.
  const sendReason = (mode: InFlightMode = "steer") => {
    if (myQuestionWaiting()) return t("chat.composer.question", { name: title() });
    if (waitingReason() === "control") return t("chat.composer.control", { name: title() });
    if (waitingReason() === "takeover") return t("chat.composer.takeover", { name: title() });
    if (waitingForAnswer() || mode === "queue") return t("chat.composer.queued", { name: title() });
    return t("chat.composer.steer", { name: title() });
  };

  // How many requests a waiting Run has ahead. A running Run shows the Bot
  // working instead, so the two never show together.
  const queueLabel = (): string | null => {
    const queue = props.queue;
    if (queue?.status !== "queued") return null;
    // The running run holds place 1, so place N has N - 1 requests ahead.
    const ahead = Math.max((queue.position ?? 1) - 1, 0);
    if (ahead === 0) return t("chat.queue.queued");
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
    takeover,
    sendReason,
    queueLabel,
  };
}

export type ChatStatusView = ReturnType<typeof createChatStatus>;
