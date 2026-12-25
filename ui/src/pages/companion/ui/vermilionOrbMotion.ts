import { createEffect, createSignal, onCleanup } from "solid-js";

import { type BotAvatarChatCue, VERMILION_CLIPS, type VermilionCue } from "@/entities/bot";
import type { CompanionReplyStatus } from "@/shared/desktop";

export interface VermilionOrbMotionSnapshot {
  /** Stable identifier for the active Space + Bot pair; changing it resets live tracking. */
  botKey: string | null;
  /** True only when the active Bot's picture is the official `vermilion` brand die. */
  eligible: boolean;
  /** True while the Quick Ask bar holds confirmed non-empty draft text. */
  barDrafting: boolean;
  /** True while a Quick Ask send command is in flight before the Space accepts it. */
  submitting: boolean;
  /** True while a Run is active for this Bot. */
  busy: boolean;
  /** True when the Bot reports a positive completed state (`done` or `unread`). */
  botSucceeded: boolean;
  /** True when a real Question is waiting for the User's answer. */
  questionWaiting: boolean;
  /** True when an Approval, Credential, Control request, or blocked wait must stay quiet. */
  quietWait: boolean;
  /** Latest tracked Quick Ask reply status for the active Bot, if any. */
  replyStatus: CompanionReplyStatus | null;
  /** Request id for the latest tracked Quick Ask reply, if any. */
  replyRequestId: string | null;
  /** True when the companion orb document is currently hidden. */
  hidden: boolean;
}

/**
 * Deterministic state machine for the desktop companion orb's vermilion brand
 * die responses (`typing`, `work`, `ask`, `done`).
 *
 * Reuses the exact same 5-clip handoff language without infinite scaling or
 * idle loops:
 * - Eligible ONLY when the orb displays a Bot using `vermilion`.
 * - Quick Ask confirmed text -> `typing` (01 -> 02); cleared/closed -> 01.
 * - Task accepted by the Space (`busy`) out of drafting -> `work` (02 -> 01),
 *   then calm 01 while working.
 * - Real pending `question` -> `ask` (01 -> 06); answered -> 01.
 * - Approvals, credentials, control requests, errors, and blocked states stay
 *   quiet at 01 so the corner dot carries the signal alone (and past Quick Ask
 *   errors never keep later drafts or Runs muted).
 * - Visible completion of a live witnessed Run with positive success signal ->
 *   `done` (01 -> 04 -> 01) once; stops and failures stay quiet.
 */
export class VermilionOrbMotionMachine {
  private seq = 0;
  private cue: BotAvatarChatCue | null = null;
  private botKey: string | null = null;
  private initialized = false;
  private prevDrafting = false;
  private prevSubmitting = false;
  private typingReadyForWork = false;
  private prevBusy = false;
  private prevQuestionWaiting = false;
  private liveRunActive = false;
  private lastDoneRequestId: string | null = null;
  private lastErrorKey: string | null = null;

  private nextCue(cue: VermilionCue): BotAvatarChatCue {
    this.seq += 1;
    return { cue, seq: this.seq };
  }

  private reset(botKey: string | null): void {
    this.botKey = botKey;
    this.initialized = false;
    this.cue = null;
    this.prevDrafting = false;
    this.prevSubmitting = false;
    this.typingReadyForWork = false;
    this.prevBusy = false;
    this.prevQuestionWaiting = false;
    this.liveRunActive = false;
    this.lastDoneRequestId = null;
    this.lastErrorKey = null;
  }

  update(snapshot: VermilionOrbMotionSnapshot): BotAvatarChatCue | null {
    if (this.botKey !== snapshot.botKey) {
      this.reset(snapshot.botKey);
    }

    const errorKey =
      snapshot.replyStatus === "error" ? (snapshot.replyRequestId ?? "__error__") : null;

    if (!snapshot.eligible) {
      this.cue = null;
      this.prevDrafting = false;
      this.prevSubmitting = false;
      this.typingReadyForWork = false;
      this.liveRunActive = false;
      this.prevBusy = snapshot.busy;
      this.prevQuestionWaiting = snapshot.questionWaiting;
      if (snapshot.replyStatus === "done" && snapshot.replyRequestId) {
        this.lastDoneRequestId = snapshot.replyRequestId;
      }
      this.lastErrorKey = errorKey;
      this.initialized = true;
      return null;
    }

    if (!this.initialized) {
      this.initialized = true;
      this.prevBusy = snapshot.busy;
      this.prevQuestionWaiting = snapshot.questionWaiting;
      this.prevSubmitting = snapshot.submitting;
      this.lastErrorKey = errorKey;
      if (snapshot.replyStatus === "done" && snapshot.replyRequestId) {
        this.lastDoneRequestId = snapshot.replyRequestId;
      }
      if (snapshot.busy && !snapshot.hidden && !snapshot.quietWait) {
        this.liveRunActive = true;
      }
      if (
        !snapshot.quietWait &&
        !snapshot.busy &&
        !snapshot.questionWaiting &&
        snapshot.barDrafting
      ) {
        this.prevDrafting = true;
        this.typingReadyForWork = true;
        this.cue = this.nextCue("typing");
      }
      return this.cue;
    }

    // A newly observed Quick Ask error cancels the failed turn quietly without
    // permanently muting subsequent drafts or Runs.
    const freshError = errorKey !== null && errorKey !== this.lastErrorKey;
    if (freshError) {
      this.lastErrorKey = errorKey;
      this.cue = null;
      this.typingReadyForWork = false;
      this.liveRunActive = false;
    } else if (errorKey === null) {
      this.lastErrorKey = null;
    }

    if (snapshot.busy && !this.prevBusy) {
      this.liveRunActive = !snapshot.hidden;
      if (this.cue && !VERMILION_CLIPS[this.cue.cue].holdEnd) {
        this.cue = null;
      }
    } else if (snapshot.busy && snapshot.hidden) {
      this.liveRunActive = false;
    }

    if (snapshot.quietWait) {
      this.cue = null;
      this.typingReadyForWork = false;
      this.prevDrafting = snapshot.barDrafting;
      this.prevSubmitting = snapshot.submitting;
      this.prevBusy = snapshot.busy;
      this.prevQuestionWaiting = snapshot.questionWaiting;
      if (snapshot.replyStatus === "done" && snapshot.replyRequestId) {
        this.lastDoneRequestId = snapshot.replyRequestId;
      }
      return null;
    }

    // Space accepted the drafted Quick Ask task (`busy` out of `typing`) -> 02 -> 01 nod.
    if (this.typingReadyForWork && snapshot.busy) {
      this.typingReadyForWork = false;
      if (!snapshot.hidden) {
        this.cue = this.nextCue("work");
      } else {
        this.cue = null;
      }
    } else if (!snapshot.busy && !snapshot.submitting && !snapshot.barDrafting) {
      this.typingReadyForWork = false;
      if (this.cue?.cue === "typing") {
        this.cue = null;
      }
    }

    // Confirmed Quick Ask draft while idle -> hold pose 02 (`typing`).
    if (!snapshot.busy && !snapshot.questionWaiting && !freshError) {
      if (snapshot.barDrafting && !this.prevDrafting) {
        this.typingReadyForWork = true;
        this.cue = this.nextCue("typing");
      } else if (!snapshot.barDrafting && this.prevDrafting && !snapshot.submitting) {
        this.typingReadyForWork = false;
        if (this.cue?.cue === "typing") {
          this.cue = null;
        }
      }
    }

    // Real pending Question -> hold pose 06 (`ask`); clears any prior drafting
    // latch so answering the Question never plays `work` (02 -> 01) from pose 06.
    if (snapshot.questionWaiting && !this.prevQuestionWaiting) {
      this.typingReadyForWork = false;
      if (!snapshot.hidden) {
        this.cue = this.nextCue("ask");
      }
    } else if (!snapshot.questionWaiting && this.prevQuestionWaiting) {
      if (this.cue?.cue === "ask") {
        this.cue = null;
      }
    }

    // Live Run finished visibly with a positive success signal -> play `done` once.
    const freshReplyDone =
      snapshot.replyStatus === "done" &&
      snapshot.replyRequestId !== null &&
      snapshot.replyRequestId !== this.lastDoneRequestId;
    const replyDone =
      !snapshot.busy && freshReplyDone && (this.liveRunActive || this.prevSubmitting);
    const botDone = !snapshot.busy && this.prevBusy && this.liveRunActive && snapshot.botSucceeded;
    if (!snapshot.busy && (this.prevBusy || replyDone)) {
      const succeededVisible =
        !snapshot.hidden && !snapshot.questionWaiting && !freshError && (replyDone || botDone);
      this.liveRunActive = false;
      if (freshReplyDone) {
        this.lastDoneRequestId = snapshot.replyRequestId;
      }
      if (succeededVisible) {
        this.typingReadyForWork = false;
        this.cue = this.nextCue("done");
      }
    }

    this.prevDrafting = snapshot.barDrafting;
    this.prevSubmitting = snapshot.submitting;
    this.prevBusy = snapshot.busy;
    this.prevQuestionWaiting = snapshot.questionWaiting;
    return this.cue;
  }
}

export function createVermilionOrbMotion(
  readSnapshot: () => Omit<VermilionOrbMotionSnapshot, "hidden">,
): () => BotAvatarChatCue | null {
  const machine = new VermilionOrbMotionMachine();
  const [cue, setCue] = createSignal<BotAvatarChatCue | null>(null);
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
      setCue((current) =>
        current?.cue === next?.cue && current?.seq === next?.seq ? current : next,
      );
    },
  );

  return cue;
}
