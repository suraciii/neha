// The approvals and Questions one Chat page answers. A decision or expiry can
// arrive before its list read, so the page keeps the event until the Card
// appears and then applies it over any older projection. The Space decides who
// may answer a Group's request; this page never derives that rule.

import type { StoreSetter } from "solid-js";
import type {
  Approval,
  ApprovalAudienceView,
  Commands,
  OutgoingDraftValues,
  QuestionDecision,
  QuestionView,
} from "@/shared/api";
import { normalizeOutgoingDraftValues } from "@/shared/lib/chat";
import { isOlderSeq } from "@/shared/lib/primitives";
import { applyQuestionEvent, mergeQuestions, type QuestionEvent } from "./questions";
import type { RunRegistry } from "./runRegistry";
import type { RuntimeEpochs } from "./runtimeEpochs";
import type { ChatState } from "./store";
import { answerApproval, forgetAttention } from "./store";

export interface AttentionDeps {
  commands: Commands;
  epochs: RuntimeEpochs;
  chat: ChatState;
  setChatState: StoreSetter<ChatState>;
  updateChat(patch: Partial<ChatState>): void;
  updateShell(patch: { error?: unknown }): void;
  isGroupConversation(id: string): boolean;
  // Whether a lasting answer belongs to this card: its conversation is a Chat
  // or a solo Group/Board, or the card is the machine owner's own first use.
  lastingAllowed(card: Approval | ApprovalAudienceView): boolean;
  answerGroupApproval(
    approval: string,
    allowed: boolean,
    outgoingDraft?: OutgoingDraftValues,
  ): void;
  isFollowing(run: string): boolean;
  resumeRun(run: string): void;
  // The signed-in account; a Question another member acts for cannot be read
  // through `run_show` here.
  accountId?: () => string | null;
  // The page's Run identity table: a pending Question read from the record
  // can name a Run whose origin no live event named.
  runRegistry?: Pick<RunRegistry, "originOf" | "noteRunContext" | "markSubagent">;
}

export interface AttentionRuntime {
  readQuestions(conversation: string): Promise<QuestionView[] | null>;
  noteQuestionEvent(id: string, event: QuestionEvent): void;
  noteApprovalEvent(
    id: string,
    event: {
      seq: string;
      decided?: boolean;
      expired?: boolean;
      lasting?: boolean;
      outgoingDraft?: OutgoingDraftValues;
    },
  ): void;
  applyDecision(
    approval: string,
    run: string,
    allowed: boolean,
    seq?: string,
    lasting?: boolean,
    outgoingDraft?: OutgoingDraftValues,
  ): void;
  applyQuestionEvents(): void;
  adoptQuestions(questions: QuestionView[]): void;
  applyApprovalEvents(): void;
  decideApproval(
    approval: Approval | ApprovalAudienceView,
    allow: boolean,
    lasting: boolean,
    outgoingDraft?: OutgoingDraftValues,
  ): Promise<void>;
  decideQuestion(question: QuestionView, decision: QuestionDecision): Promise<void>;
  allowAllApprovals(cards: Approval[]): Promise<void>;
}

export function createAttentionRuntime(deps: AttentionDeps): AttentionRuntime {
  // Terminal events can arrive before their Card's list read. Keep the event
  // until the Card appears, then apply it over any older pending projection.
  const questionEvents = new Map<string, QuestionEvent>();
  const approvalEvents = new Map<
    string,
    {
      seq: string;
      decided?: boolean;
      expired?: boolean;
      lasting?: boolean;
      outgoingDraft?: OutgoingDraftValues;
    }
  >();
  const pendingOriginReads = new Set<string>();

  function readQuestions(conversation: string): Promise<QuestionView[] | null> {
    return deps.commands.command("question_list", { conversation }).catch(() => null);
  }

  function noteQuestionEvent(id: string, event: QuestionEvent): void {
    questionEvents.set(id, event);
  }

  function noteApprovalEvent(
    id: string,
    event: {
      seq: string;
      decided?: boolean;
      expired?: boolean;
      lasting?: boolean;
      outgoingDraft?: OutgoingDraftValues;
    },
  ): void {
    approvalEvents.set(id, event);
  }

  // Applies a decision the page heard about. Either answer lets the Run work
  // again: a deny rejects the waiting action alone, and the Run continues.
  function applyDecision(
    approval: string,
    run: string,
    allowed: boolean,
    seq?: string,
    lasting?: boolean,
    outgoingDraft?: OutgoingDraftValues,
  ): void {
    answerApproval(deps.setChatState, approval, allowed, seq, lasting, outgoingDraft);
    if (lasting !== undefined) {
      deps.setChatState((draft) => {
        for (const cards of Object.values(draft.groupApprovals)) {
          for (const card of cards) {
            if (card.approval === approval && "run" in card) card.decidedLasting = lasting;
          }
        }
      });
    }
    deps.answerGroupApproval(approval, allowed, outgoingDraft);
    if (!deps.isFollowing(run)) return;
    deps.resumeRun(run);
  }

  function applyQuestionEvents(): void {
    if (questionEvents.size === 0) return;
    deps.setChatState((draft) => {
      for (const [id, event] of questionEvents) applyQuestionEvent(draft.questions, id, event);
    });
  }

  function adoptQuestions(questions: QuestionView[]): void {
    let merged: QuestionView[] = [];
    deps.setChatState((draft) => {
      draft.questions = mergeQuestions(questions, draft.questions);
      for (const [id, event] of questionEvents) applyQuestionEvent(draft.questions, id, event);
      merged = Object.values(draft.questions);
    });
    hydrateQuestionOrigins(merged);
  }

  // A pending Question read from the record can name a Run whose origin this
  // page never heard in a live event (for example a reload with an older
  // background wait and a newer foreground Question). Read each unknown Run
  // once so the Chat knows whether an ordinary Message would answer it. The
  // read belongs to the signed-in session, not the selected Conversation, and
  // another member's Question cannot be read through `run_show`.
  function hydrateQuestionOrigins(questions: QuestionView[]): void {
    const registry = deps.runRegistry;
    if (!registry) return;
    const viewer = deps.accountId?.() ?? null;
    for (const question of questions) {
      if (question.decision || question.expired || question.closed) continue;
      if (viewer !== null && question.acting !== viewer) continue;
      if (registry.originOf?.(question.run) !== undefined) continue;
      if (pendingOriginReads.has(question.run)) continue;
      pendingOriginReads.add(question.run);
      const generation = deps.epochs.session();
      void deps.commands
        .command("run_show", { run: question.run }, 10_000)
        .then((view) => {
          if (generation !== deps.epochs.session()) return;
          if (view.subagent) registry.markSubagent?.(view.id);
          registry.noteRunContext?.(view.id, view.origin);
        })
        .catch(() => undefined)
        .finally(() => {
          pendingOriginReads.delete(question.run);
        });
    }
  }

  function applyApprovalEvents(): void {
    if (approvalEvents.size === 0) return;
    deps.setChatState((draft) => {
      for (const [id, event] of approvalEvents) {
        const apply = (card: Approval) => {
          if (isOlderSeq(event.seq, card.seq)) return;
          if (event.decided !== undefined) card.decided = event.decided;
          if (event.lasting !== undefined) card.decidedLasting = event.lasting;
          if (event.outgoingDraft !== undefined) card.decided_outgoing_draft = event.outgoingDraft;
          if (event.expired) card.expired = true;
          card.seq = event.seq;
        };
        for (const card of draft.approvals) if (card.approval === id) apply(card);
        for (const cards of Object.values(draft.groupApprovals)) {
          for (const card of cards) {
            if (card.approval !== id) continue;
            if ("run" in card) apply(card);
            else {
              if (event.expired) card.expired = true;
              if (event.decided !== undefined) card.decided = event.decided;
              if (event.outgoingDraft !== undefined)
                card.decided_outgoing_draft = event.outgoingDraft;
            }
          }
        }
        const pending = draft.pending[id];
        if (pending) apply(pending);
      }
    });
  }

  // Answers one approval. The card waits for the Space and keeps the verdict.
  async function decideApproval(
    approval: Approval | ApprovalAudienceView,
    allow: boolean,
    lasting: boolean,
    outgoingDraft?: OutgoingDraftValues,
  ): Promise<void> {
    if (deps.chat.deciding) return;
    const generation = deps.epochs.run();
    const carriesDraft = approval.outgoing_draft !== undefined && approval.outgoing_draft !== null;
    // A draft can only be sent right now: it never becomes a lasting rule,
    // and a decline never carries edited values.
    const lasted = !carriesDraft && allow && deps.lastingAllowed(approval) && lasting;
    const values =
      allow && carriesDraft && outgoingDraft !== undefined
        ? normalizeOutgoingDraftValues(outgoingDraft)
        : undefined;
    deps.updateChat({ deciding: approval.approval });
    deps.updateShell({ error: null });
    try {
      const decision = await deps.commands.command("approval_decide", {
        approval: approval.approval,
        allow,
        lasting: lasted,
        ...(values !== undefined ? { outgoing_draft: values } : {}),
      });
      if (generation !== deps.epochs.run()) return;
      if (decision.status === "expired") forgetAttention(deps.setChatState, decision.approval);
      else
        applyDecision(
          decision.approval,
          decision.run,
          decision.status === "allowed",
          undefined,
          lasted,
          values,
        );
    } catch (reason) {
      if (generation === deps.epochs.run()) deps.updateShell({ error: reason });
    } finally {
      if (generation === deps.epochs.run()) deps.updateChat({ deciding: null });
    }
  }

  // Sends one Question answer. Applies the authoritative decision returned by
  // the Space before clearing `decidingQuestion`, so the Card freezes without a
  // re-arm gap before the SSE `neha.question.decided` event arrives. An expiry
  // still waits for `neha.question.expired`.
  async function decideQuestion(question: QuestionView, decision: QuestionDecision): Promise<void> {
    if (deps.chat.decidingQuestion) return;
    const generation = deps.epochs.run();
    deps.updateChat({ decidingQuestion: question.question });
    deps.updateShell({ error: null });
    try {
      const outcome = await deps.commands.command("question_decide", {
        question: question.question,
        decision,
      });
      if (generation !== deps.epochs.run()) return;
      if (outcome.status !== "expired" && outcome.decision) {
        const recorded = outcome.decision;
        deps.setChatState((draft) => {
          const known = draft.questions[outcome.question];
          if (known && known.decision === null && !known.expired) {
            known.decision = recorded;
          }
        });
      }
    } catch (reason) {
      if (generation === deps.epochs.run()) deps.updateShell({ error: reason });
    } finally {
      if (generation === deps.epochs.run()) deps.updateChat({ decidingQuestion: null });
    }
  }

  // Answers every card that still waits, one answer after another: the page
  // sends one decision at a time, and each card takes its own outcome. A solo
  // Group or Board reaches this path like a Chat; a bulk answer stays one-time.
  async function allowAllApprovals(cards: Approval[]): Promise<void> {
    for (const approval of cards) {
      // A cross-Computer pivot and a system-permission card are one-time
      // consent by design; a bulk answer must not carry them, so their cards
      // stay for the User.
      if (
        approval.reason !== "cross_computer_pivot" &&
        approval.reason !== "computer_permission" &&
        approval.reason !== "app_access" &&
        approval.reason !== "app_foreground" &&
        (approval.outgoing_draft === undefined || approval.outgoing_draft === null) &&
        (approval.http_fill_origin === undefined || approval.http_fill_origin === null)
      ) {
        await decideApproval(approval, true, false);
      }
    }
  }

  return {
    readQuestions,
    noteQuestionEvent,
    noteApprovalEvent,
    applyDecision,
    applyQuestionEvents,
    adoptQuestions,
    applyApprovalEvents,
    decideApproval,
    decideQuestion,
    allowAllApprovals,
  };
}
