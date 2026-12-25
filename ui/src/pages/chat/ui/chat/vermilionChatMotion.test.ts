import { beforeEach, describe, expect, it } from "vitest";
import {
  resetVermilionEmptyChatsForTests,
  VermilionChatMotionMachine,
  type VermilionChatMotionSnapshot,
} from "./vermilionChatMotion";

function snapshot(
  overrides: Partial<VermilionChatMotionSnapshot> = {},
): VermilionChatMotionSnapshot {
  return {
    conversationId: "chat-primary",
    conversationLoaded: true,
    hasContent: false,
    emptyOnboarding: false,
    isGroup: false,
    botPrimary: true,
    botPictureEngine: "vermilion",
    unavailable: false,
    retiring: false,
    hidden: false,
    draft: "",
    composing: false,
    submitting: false,
    busy: false,
    stopping: false,
    stoppedRunId: null,
    failed: false,
    questionWaiting: false,
    quietWait: false,
    latestBotMessageId: null,
    ...overrides,
  };
}

describe("VermilionChatMotionMachine", () => {
  beforeEach(() => {
    resetVermilionEmptyChatsForTests();
  });

  it("stays completely still for historical raspberry Primary Bots, customized Primary Bots, non-Primary Bots named Neha, and Groups", () => {
    const ineligible: Partial<VermilionChatMotionSnapshot>[] = [
      { botPrimary: true, botPictureEngine: "gummy" },
      { botPrimary: true, botPictureEngine: "dice" },
      { botPrimary: false, botPictureEngine: "vermilion" },
      { isGroup: true },
      { unavailable: true },
      { retiring: true },
    ];
    for (const override of ineligible) {
      const machine = new VermilionChatMotionMachine();
      const first = machine.update(snapshot(override));
      expect(first).toEqual({ emptyCue: null, headerCue: null });
      const typed = machine.update(snapshot({ ...override, draft: "hello" }));
      expect(typed).toEqual({ emptyCue: null, headerCue: null });
    }
  });

  it("plays empty once, waits for Chinese IME commit, holds pose 02 across multi-word IME, and only plays work once the Space accepts the task", () => {
    const machine = new VermilionChatMotionMachine();

    // Not loaded or blocked by model onboarding: still.
    expect(machine.update(snapshot({ conversationLoaded: false }))).toEqual({
      emptyCue: null,
      headerCue: null,
    });
    expect(machine.update(snapshot({ emptyOnboarding: true }))).toEqual({
      emptyCue: null,
      headerCue: null,
    });

    // First genuinely usable empty render plays `empty` once in the center, never header.
    const opened = machine.update(snapshot());
    expect(opened.emptyCue?.cue).toBe("empty");
    expect(opened.headerCue).toBeNull();

    // Chinese IME composition must not trigger `typing` until compositionend commits.
    const imeInterim = machine.update(snapshot({ draft: "ni", composing: true }));
    expect(imeInterim.emptyCue).toEqual(opened.emptyCue);
    expect(imeInterim.headerCue).toBeNull();

    // First Chinese word commits -> plays `typing` once.
    const committed = machine.update(snapshot({ draft: "你好", composing: false }));
    expect(committed.emptyCue?.cue).toBe("typing");
    expect(committed.headerCue).toBeNull();

    // Starting and committing a second Chinese word keeps pose 02 without snapping back to 01 or replaying `typing`.
    const secondWordInterim = machine.update(snapshot({ draft: "你好shijie", composing: true }));
    expect(secondWordInterim.emptyCue).toEqual(committed.emptyCue);
    const secondWordCommitted = machine.update(snapshot({ draft: "你好世界", composing: false }));
    expect(secondWordCommitted.emptyCue).toEqual(committed.emptyCue);

    // Clearing the composer returns to 01 without replaying `empty`.
    const cleared = machine.update(snapshot({ draft: "" }));
    expect(cleared).toEqual({ emptyCue: null, headerCue: null });

    // A rejected send (`submitting: true` with optimistic message, then `submitting: false` without `busy`) never plays `work`.
    const typedAgain = machine.update(snapshot({ draft: "Run report" }));
    expect(typedAgain.emptyCue?.cue).toBe("typing");
    const optimistic = machine.update(snapshot({ draft: "", hasContent: true, submitting: true }));
    expect(optimistic).toEqual({ emptyCue: null, headerCue: null });
    const rejected = machine.update(snapshot({ draft: "", hasContent: true, submitting: false }));
    expect(rejected).toEqual({ emptyCue: null, headerCue: null });

    // Fresh conversation: accepted send (`busy: true`) transitions from center `typing` to header `work` once.
    const acceptedMachine = new VermilionChatMotionMachine();
    acceptedMachine.update(snapshot({ conversationId: "chat-2" }));
    acceptedMachine.update(snapshot({ conversationId: "chat-2", draft: "Run report" }));
    acceptedMachine.update(
      snapshot({ conversationId: "chat-2", draft: "", hasContent: true, submitting: true }),
    );
    const accepted = acceptedMachine.update(
      snapshot({ conversationId: "chat-2", draft: "", hasContent: true, busy: true }),
    );
    expect(accepted.emptyCue).toBeNull();
    expect(accepted.headerCue?.cue).toBe("work");

    // Streaming updates while busy do not replay `work`.
    const streaming = acceptedMachine.update(
      snapshot({
        conversationId: "chat-2",
        hasContent: true,
        busy: true,
        latestBotMessageId: "b-1",
      }),
    );
    expect(streaming.headerCue).toEqual(accepted.headerCue);

    // Visible completion with a new Bot message plays `done` once.
    const finished = acceptedMachine.update(
      snapshot({
        conversationId: "chat-2",
        hasContent: true,
        busy: false,
        latestBotMessageId: "b-1",
      }),
    );
    expect(finished.emptyCue).toBeNull();
    expect(finished.headerCue?.cue).toBe("done");

    // Subsequent turns start from 01 and do not jump to `work` (02 -> 01).
    const secondRun = acceptedMachine.update(
      snapshot({
        conversationId: "chat-2",
        hasContent: true,
        busy: true,
        latestBotMessageId: "b-1",
      }),
    );
    expect(secondRun.headerCue).toBeNull();

    // Remounting the same empty chat later in the session does not replay `empty`.
    const remounted = new VermilionChatMotionMachine();
    expect(remounted.update(snapshot())).toEqual({ emptyCue: null, headerCue: null });
  });

  it("does not replay empty after clearing a restored draft on first load", () => {
    const machine = new VermilionChatMotionMachine();
    const loaded = machine.update(snapshot({ conversationId: "chat-draft", draft: "Saved draft" }));
    expect(loaded.emptyCue?.cue).toBe("typing");
    const cleared = machine.update(snapshot({ conversationId: "chat-draft", draft: "" }));
    expect(cleared).toEqual({ emptyCue: null, headerCue: null });
    const settled = machine.update(snapshot({ conversationId: "chat-draft", draft: "" }));
    expect(settled).toEqual({ emptyCue: null, headerCue: null });
  });

  it("does not replay empty when a restored draft loaded in a hidden tab is later cleared", () => {
    const machine = new VermilionChatMotionMachine();
    const loadedHidden = machine.update(
      snapshot({ conversationId: "chat-hidden-draft", draft: "Saved draft", hidden: true }),
    );
    expect(loadedHidden.emptyCue?.cue).toBe("typing");

    const becameVisible = machine.update(
      snapshot({ conversationId: "chat-hidden-draft", draft: "Saved draft", hidden: false }),
    );
    expect(becameVisible.emptyCue).toEqual(loadedHidden.emptyCue);

    const cleared = machine.update(
      snapshot({ conversationId: "chat-hidden-draft", draft: "", hidden: false }),
    );
    expect(cleared).toEqual({ emptyCue: null, headerCue: null });
    const settled = machine.update(
      snapshot({ conversationId: "chat-hidden-draft", draft: "", hidden: false }),
    );
    expect(settled).toEqual({ emptyCue: null, headerCue: null });
  });

  it("plays ask only for real pending Questions and stays quiet for Approvals, external stops, prepended history, failures, and background completions", () => {
    const machine = new VermilionChatMotionMachine();
    // Opening an existing conversation with history never replays work/done.
    expect(machine.update(snapshot({ hasContent: true, latestBotMessageId: "b-2" }))).toEqual({
      emptyCue: null,
      headerCue: null,
    });

    // Live run starts and asks a real Question -> plays `ask`, then returns to 01 once answered.
    machine.update(snapshot({ hasContent: true, busy: true, latestBotMessageId: "b-2" }));
    const asked = machine.update(
      snapshot({ hasContent: true, busy: true, questionWaiting: true, latestBotMessageId: "b-2" }),
    );
    expect(asked.headerCue?.cue).toBe("ask");
    const answered = machine.update(
      snapshot({ hasContent: true, busy: true, questionWaiting: false, latestBotMessageId: "b-2" }),
    );
    expect(answered.headerCue).toBeNull();

    // An Approval / Credential / Control wait overrides and keeps the die still, yet preserves live-run tracking for later completion.
    const approval = machine.update(
      snapshot({ hasContent: true, busy: true, quietWait: true, latestBotMessageId: "b-2" }),
    );
    expect(approval.headerCue).toBeNull();
    const afterApprovalDone = machine.update(
      snapshot({ hasContent: true, busy: false, quietWait: false, latestBotMessageId: "b-3" }),
    );
    expect(afterApprovalDone.headerCue?.cue).toBe("done");

    // Externally stopped run (`stoppedRunId` changes without local `stopping`) must never play `done`.
    machine.update(snapshot({ hasContent: true, busy: true, latestBotMessageId: "b-3" }));
    const externallyStopped = machine.update(
      snapshot({
        hasContent: true,
        busy: false,
        stoppedRunId: "run-ext-stop",
        latestBotMessageId: "b-4",
      }),
    );
    expect(externallyStopped.headerCue).toBeNull();

    // Loading earlier paginated history does not change `latestBotMessageId`, so a reply-less run end does not play `done`.
    machine.update(
      snapshot({
        hasContent: true,
        busy: true,
        stoppedRunId: "run-ext-stop",
        latestBotMessageId: "b-4",
      }),
    );
    const noNewReply = machine.update(
      snapshot({
        hasContent: true,
        busy: false,
        stoppedRunId: "run-ext-stop",
        latestBotMessageId: "b-4",
      }),
    );
    expect(noNewReply.headerCue).toBeNull();

    // Failed run stays still.
    machine.update(
      snapshot({
        hasContent: true,
        busy: true,
        stoppedRunId: "run-ext-stop",
        latestBotMessageId: "b-4",
      }),
    );
    const failed = machine.update(
      snapshot({
        hasContent: true,
        busy: false,
        failed: true,
        stoppedRunId: "run-ext-stop",
        latestBotMessageId: "b-5",
      }),
    );
    expect(failed.headerCue).toBeNull();

    // Run completing while tab is hidden (background) does not replay `done` on return.
    machine.update(
      snapshot({
        hasContent: true,
        busy: true,
        stoppedRunId: "run-ext-stop",
        latestBotMessageId: "b-5",
      }),
    );
    machine.update(
      snapshot({
        hasContent: true,
        busy: true,
        hidden: true,
        stoppedRunId: "run-ext-stop",
        latestBotMessageId: "b-5",
      }),
    );
    const hiddenDone = machine.update(
      snapshot({
        hasContent: true,
        busy: false,
        hidden: true,
        stoppedRunId: "run-ext-stop",
        latestBotMessageId: "b-6",
      }),
    );
    expect(hiddenDone.headerCue).toBeNull();
    const tabBack = machine.update(
      snapshot({
        hasContent: true,
        busy: false,
        hidden: false,
        stoppedRunId: "run-ext-stop",
        latestBotMessageId: "b-6",
      }),
    );
    expect(tabBack.headerCue).toBeNull();
  });
});
