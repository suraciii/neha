import { createEffect, createSignal, onCleanup } from "solid-js";

import { type BotAvatarChatCue, VERMILION_CLIPS, type VermilionCue } from "@/entities/bot";

export interface VermilionChatMotionSnapshot {
  /** Current Conversation id; changing it resets per-conversation live tracking. */
  conversationId: string;
  /** Whether the initial authoritative Conversation read has landed. */
  conversationLoaded: boolean;
  /** True when the Conversation already contains messages or cards. */
  hasContent: boolean;
  /** True when empty-state model onboarding occupies the hero instead of the usable welcome. */
  emptyOnboarding: boolean;
  /** True when this is a Group conversation (Groups never animate). */
  isGroup: boolean;
  /** True when the 1:1 Chat's Bot is the account's Primary Bot. */
  botPrimary: boolean;
  /** Engine id of the 1:1 Chat Bot's persisted picture, or null when absent. */
  botPictureEngine: string | null;
  /** True when the Bot left the Space or the Chat cannot be used. */
  unavailable: boolean;
  /** True when this Chat view is retiring / not the active visible Chat. */
  retiring: boolean;
  /** True when the browser tab/window is currently hidden. */
  hidden: boolean;
  /** Current composer draft text. */
  draft: string;
  /** True while an IME composition (e.g. Chinese pinyin) is in progress. */
  composing: boolean;
  /** True while a send command is in flight. */
  submitting: boolean;
  /** True while a Run is active on this Chat. */
  busy: boolean;
  /** True while a Stop command is in flight for the active Run. */
  stopping: boolean;
  /** Run id of the last stopped Run reported by the Space, or null when none. */
  stoppedRunId: string | null;
  /** True when the Chat status is failed. */
  failed: boolean;
  /** True when a Question is actively waiting for an answer. */
  questionWaiting: boolean;
  /** True when any Approval, Credential, or Control request is waiting (must stay quiet). */
  quietWait: boolean;
  /** Id of the newest Bot-authored message in the loaded stream, or null when none. */
  latestBotMessageId: string | null;
}

export interface VermilionChatMotionOutput {
  emptyCue: BotAvatarChatCue | null;
  headerCue: BotAvatarChatCue | null;
}

// Tracks Conversations that have already played the first usable empty-chat
// entrance in this page session so remounts, view switches, and reconnects
// never replay it.
const seenEmptyConversations = new Set<string>();

/** Resets per-session empty-chat tracking between unit tests. */
export function resetVermilionEmptyChatsForTests(): void {
  seenEmptyConversations.clear();
}

/**
 * Deterministic state machine for the vermilion Primary Bot's five one-shot
 * chat motions (`empty`, `typing`, `work`, `ask`, `done`).
 *
 * Rules enforced from the 2026-12-21 vermilion handoff:
 * - Eligible ONLY for a 1:1 usable Chat whose Primary Bot keeps the official
 *   `vermilion` picture identity.
 * - Never animates in two places at once (central empty hero vs header).
 * - `empty` plays once per usable empty Conversation session.
 * - `typing` plays once when confirmed non-empty text appears (after IME
 *   composition commits), stays in pose 02 across subsequent IME words, and
 *   resets to 01 only when cleared.
 * - `work` plays once when the Space actually accepts the first task (`busy`)
 *   out of `typing` (02 -> 01); rejected sends stay still and subsequent turns
 *   stay calm at 01 with no looping.
 * - `ask` plays once when a real pending Question appears (never for Approvals,
 *   Credentials, Control requests, or `?` punctuation) and returns to 01 once answered.
 * - Approvals, credentials, control requests, failures, cancellations, and stops
 *   (local or external) stay completely still.
 * - `done` plays once when a live Run witnessed in this visible Chat finishes
 *   with a newly visible latest Bot reply; prepended history, background
 *   completions, history replays, reconnects, and tab switches never replay.
 */
export class VermilionChatMotionMachine {
  private seq = 0;
  private emptyCue: BotAvatarChatCue | null = null;
  private headerCue: BotAvatarChatCue | null = null;

  private conversationId: string | null = null;
  private initializedLoaded = false;
  private prevConfirmedText = false;
  private typingReadyForWork = false;
  private prevBusy = false;
  private prevQuestionWaiting = false;
  private liveRunActive = false;
  private stoppedDuringRun = false;
  private runStartBotMessageId: string | null = null;
  private runStartStoppedRunId: string | null = null;

  private nextCue(cue: VermilionCue): BotAvatarChatCue {
    this.seq += 1;
    return { cue, seq: this.seq };
  }

  private resetConversation(conversationId: string): void {
    this.conversationId = conversationId;
    this.initializedLoaded = false;
    this.emptyCue = null;
    this.headerCue = null;
    this.prevConfirmedText = false;
    this.typingReadyForWork = false;
    this.prevBusy = false;
    this.prevQuestionWaiting = false;
    this.liveRunActive = false;
    this.stoppedDuringRun = false;
    this.runStartBotMessageId = null;
    this.runStartStoppedRunId = null;
  }

  update(snapshot: VermilionChatMotionSnapshot): VermilionChatMotionOutput {
    if (this.conversationId !== snapshot.conversationId) {
      this.resetConversation(snapshot.conversationId);
    }

    const eligible =
      !snapshot.isGroup &&
      !snapshot.unavailable &&
      !snapshot.retiring &&
      snapshot.botPrimary &&
      snapshot.botPictureEngine === "vermilion";

    if (!eligible) {
      this.emptyCue = null;
      this.headerCue = null;
      this.prevConfirmedText = false;
      this.typingReadyForWork = false;
      this.liveRunActive = false;
      this.stoppedDuringRun = false;
      this.prevBusy = snapshot.busy;
      this.prevQuestionWaiting = snapshot.questionWaiting;
      if (snapshot.conversationLoaded) this.initializedLoaded = true;
      return { emptyCue: null, headerCue: null };
    }

    if (!snapshot.conversationLoaded) {
      this.emptyCue = null;
      this.headerCue = null;
      return { emptyCue: null, headerCue: null };
    }

    const quietBlock = snapshot.failed || snapshot.quietWait;
    const hasText = snapshot.draft.trim().length > 0;
    const confirmedText = !snapshot.composing && hasText;
    const emptyUsable = !snapshot.hasContent && !snapshot.emptyOnboarding;

    // First authoritative loaded observation for this Conversation: establish
    // baseline for existing history so history replay / switching back never
    // fires stale `work`, `ask`, or `done`.
    if (!this.initializedLoaded) {
      this.initializedLoaded = true;
      this.prevBusy = snapshot.busy;
      this.prevQuestionWaiting = snapshot.questionWaiting;
      if (snapshot.hasContent && snapshot.busy && !snapshot.hidden) {
        this.liveRunActive = true;
        this.stoppedDuringRun = snapshot.stopping;
        this.runStartBotMessageId = snapshot.latestBotMessageId;
        this.runStartStoppedRunId = snapshot.stoppedRunId;
      }
      if (emptyUsable) {
        if (!snapshot.hidden) {
          const firstEmpty = !seenEmptyConversations.has(snapshot.conversationId);
          seenEmptyConversations.add(snapshot.conversationId);
          if (confirmedText) {
            this.prevConfirmedText = true;
            this.typingReadyForWork = true;
            this.emptyCue = this.nextCue("typing");
          } else if (firstEmpty) {
            this.emptyCue = this.nextCue("empty");
          }
        } else if (confirmedText) {
          seenEmptyConversations.add(snapshot.conversationId);
          this.prevConfirmedText = true;
          this.typingReadyForWork = true;
          this.emptyCue = this.nextCue("typing");
        }
      }
      return { emptyCue: this.emptyCue, headerCue: this.headerCue };
    }

    // Empty usable Chat: only the central hero responds; the header stays still.
    if (emptyUsable) {
      this.headerCue = null;
      this.liveRunActive = false;
      this.stoppedDuringRun = false;

      if (!this.prevConfirmedText && confirmedText) {
        this.prevConfirmedText = true;
        this.typingReadyForWork = true;
        this.emptyCue = this.nextCue("typing");
      } else if (this.prevConfirmedText && !hasText) {
        // Stay in pose 02 across subsequent IME composition words while text
        // remains in the draft; return to 01 only when the draft is cleared.
        this.prevConfirmedText = false;
        if (!snapshot.submitting && !snapshot.busy) {
          this.typingReadyForWork = false;
          this.emptyCue = null;
        }
      } else if (
        !this.prevConfirmedText &&
        !confirmedText &&
        !snapshot.hidden &&
        !seenEmptyConversations.has(snapshot.conversationId)
      ) {
        seenEmptyConversations.add(snapshot.conversationId);
        this.emptyCue = this.nextCue("empty");
      }

      this.prevBusy = snapshot.busy;
      this.prevQuestionWaiting = snapshot.questionWaiting;
      return { emptyCue: this.emptyCue, headerCue: null };
    }

    // Empty onboarding (needs model setup): stay completely still until usable.
    if (!snapshot.hasContent) {
      this.emptyCue = null;
      this.headerCue = null;
      this.prevConfirmedText = false;
      this.typingReadyForWork = false;
      this.prevBusy = snapshot.busy;
      this.prevQuestionWaiting = snapshot.questionWaiting;
      return { emptyCue: null, headerCue: null };
    }

    // Active conversation (`hasContent === true`): central hero is gone; only
    // the header avatar can respond.
    this.emptyCue = null;
    this.prevConfirmedText = false;

    // Keep live-run start/stop/visibility bookkeeping accurate even when a
    // quiet wait (e.g. Approval) arrives on the same transition as `busy`.
    if (snapshot.busy && !this.prevBusy) {
      this.liveRunActive = !snapshot.hidden;
      this.stoppedDuringRun = snapshot.stopping;
      this.runStartBotMessageId = snapshot.latestBotMessageId;
      this.runStartStoppedRunId = snapshot.stoppedRunId;
      if (this.headerCue && !VERMILION_CLIPS[this.headerCue.cue].holdEnd) {
        this.headerCue = null;
      }
    } else if (snapshot.busy && snapshot.hidden) {
      // If the tab hid before completion, background completion must not replay `done`.
      this.liveRunActive = false;
    }

    if (
      snapshot.stopping ||
      (snapshot.stoppedRunId !== null && snapshot.stoppedRunId !== this.runStartStoppedRunId)
    ) {
      this.stoppedDuringRun = true;
      this.headerCue = null;
    }

    if (quietBlock) {
      // Approvals, credentials, control requests, and failures must stay quiet.
      this.headerCue = null;
      this.typingReadyForWork = false;
      if (snapshot.failed) {
        this.liveRunActive = false;
      }
      this.prevBusy = snapshot.busy;
      this.prevQuestionWaiting = snapshot.questionWaiting;
      return { emptyCue: null, headerCue: null };
    }

    // First task accepted by the Space (`busy`, never optimistic `submitting`)
    // directly out of empty-chat typing -> gentle 02 -> 01 nod.
    if (this.typingReadyForWork && snapshot.busy) {
      this.typingReadyForWork = false;
      if (!snapshot.hidden) {
        this.headerCue = this.nextCue("work");
      }
    } else if (!snapshot.busy && !snapshot.submitting) {
      this.typingReadyForWork = false;
    }

    // Question transition: 01 -> 06 tilt-lean while awaiting the User's answer;
    // returns to 01 when answered or closed.
    if (snapshot.questionWaiting && !this.prevQuestionWaiting) {
      if (!snapshot.hidden) {
        this.headerCue = this.nextCue("ask");
      }
    } else if (!snapshot.questionWaiting && this.prevQuestionWaiting) {
      if (this.headerCue?.cue === "ask") {
        this.headerCue = null;
      }
    }

    // Run finished while visible: play `done` only when succeeded with a newly
    // visible latest Bot message and not cancelled/stopped/paused on a Question.
    if (!snapshot.busy && this.prevBusy) {
      const hasNewReply =
        snapshot.latestBotMessageId !== null &&
        snapshot.latestBotMessageId !== this.runStartBotMessageId;
      const succeededVisible =
        this.liveRunActive &&
        !this.stoppedDuringRun &&
        !snapshot.hidden &&
        !snapshot.questionWaiting &&
        hasNewReply;
      this.liveRunActive = false;
      this.stoppedDuringRun = false;
      if (succeededVisible) {
        this.headerCue = this.nextCue("done");
      }
    }

    this.prevBusy = snapshot.busy;
    this.prevQuestionWaiting = snapshot.questionWaiting;
    return { emptyCue: null, headerCue: this.headerCue };
  }
}

export function createVermilionChatMotion(
  readSnapshot: () => Omit<VermilionChatMotionSnapshot, "hidden">,
): {
  emptyCue: () => BotAvatarChatCue | null;
  headerCue: () => BotAvatarChatCue | null;
} {
  const machine = new VermilionChatMotionMachine();
  const [emptyCue, setEmptyCue] = createSignal<BotAvatarChatCue | null>(null);
  const [headerCue, setHeaderCue] = createSignal<BotAvatarChatCue | null>(null);
  const [hidden, setHidden] = createSignal(
    typeof document !== "undefined" ? document.hidden : false,
  );

  if (typeof document !== "undefined") {
    const onVisibility = () => setHidden(document.hidden);
    document.addEventListener("visibilitychange", onVisibility);
    onCleanup(() => document.removeEventListener("visibilitychange", onVisibility));
  }

  createEffect(
    () => ({ ...readSnapshot(), hidden: hidden() }),
    (snapshot) => {
      const next = machine.update(snapshot);
      setEmptyCue((current) =>
        current?.cue === next.emptyCue?.cue && current?.seq === next.emptyCue?.seq
          ? current
          : next.emptyCue,
      );
      setHeaderCue((current) =>
        current?.cue === next.headerCue?.cue && current?.seq === next.headerCue?.seq
          ? current
          : next.headerCue,
      );
    },
  );

  return { emptyCue, headerCue };
}
