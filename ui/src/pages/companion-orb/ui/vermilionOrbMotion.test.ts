import { describe, expect, it } from "vitest";
import { VermilionOrbMotionMachine, type VermilionOrbMotionSnapshot } from "./vermilionOrbMotion";

function snapshot(overrides: Partial<VermilionOrbMotionSnapshot> = {}): VermilionOrbMotionSnapshot {
  return {
    botKey: "local:b1",
    eligible: true,
    barDrafting: false,
    submitting: false,
    busy: false,
    botSucceeded: false,
    questionWaiting: false,
    quietWait: false,
    replyStatus: null,
    replyRequestId: null,
    hidden: false,
    ...overrides,
  };
}

describe("VermilionOrbMotionMachine", () => {
  it("stays silent for non-vermilion Bots and on initial hydration of already-finished replies", () => {
    const nonVermilion = new VermilionOrbMotionMachine();
    expect(nonVermilion.update(snapshot({ eligible: false }))).toBeNull();
    expect(nonVermilion.update(snapshot({ eligible: false, barDrafting: true }))).toBeNull();
    expect(nonVermilion.update(snapshot({ eligible: false, busy: true }))).toBeNull();
    expect(
      nonVermilion.update(snapshot({ eligible: false, busy: false, botSucceeded: true })),
    ).toBeNull();

    const alreadyDone = new VermilionOrbMotionMachine();
    expect(
      alreadyDone.update(snapshot({ replyStatus: "done", replyRequestId: "r-old" })),
    ).toBeNull();
  });

  it("plays typing -> work -> done across a full Quick Ask turn, recovers after an error, and stays quiet on stopped/background runs", () => {
    const machine = new VermilionOrbMotionMachine();
    expect(machine.update(snapshot())).toBeNull();

    // User types into Quick Ask -> holds pose 02 (`typing`).
    const typing = machine.update(snapshot({ barDrafting: true }));
    expect(typing?.cue).toBe("typing");

    // Clearing or closing Quick Ask without sending returns to 01.
    expect(machine.update(snapshot({ barDrafting: false }))).toBeNull();

    // Typing again and sending: shell-level `barSubmitting` bridges the gap before Space sets `replyStatus: "sending"`.
    const typingAgain = machine.update(snapshot({ barDrafting: true }));
    expect(typingAgain?.cue).toBe("typing");
    const bridged = machine.update(snapshot({ barDrafting: false, submitting: true }));
    expect(bridged).toEqual(typingAgain);

    // Space accepts -> plays `work` once (02 -> 01) and stays calm while streaming.
    const work = machine.update(
      snapshot({ busy: true, replyStatus: "working", replyRequestId: "r1" }),
    );
    expect(work?.cue).toBe("work");
    expect(
      machine.update(snapshot({ busy: true, replyStatus: "streaming", replyRequestId: "r1" })),
    ).toEqual(work);

    // Visible completion -> plays `done` once and never replays on duplicate pushes.
    const done = machine.update(
      snapshot({ busy: false, replyStatus: "done", replyRequestId: "r1" }),
    );
    expect(done?.cue).toBe("done");
    expect(
      machine.update(snapshot({ busy: false, replyStatus: "done", replyRequestId: "r1" })),
    ).toEqual(done);

    // A stopped/failed main-window Run (`busy: true` -> `busy: false, botSucceeded: false`) never plays `done`.
    const stoppedRun = new VermilionOrbMotionMachine();
    stoppedRun.update(snapshot());
    stoppedRun.update(snapshot({ busy: true }));
    expect(stoppedRun.update(snapshot({ busy: false, botSucceeded: false }))).toBeNull();

    // A background completion while the orb is hidden never plays `done`.
    const hiddenRun = new VermilionOrbMotionMachine();
    hiddenRun.update(snapshot());
    hiddenRun.update(snapshot({ busy: true }));
    hiddenRun.update(snapshot({ busy: true, hidden: true }));
    expect(
      hiddenRun.update(snapshot({ busy: false, botSucceeded: true, hidden: false })),
    ).toBeNull();

    // A Quick Ask error stays quiet without permanently muting the next Quick Ask draft.
    const errored = new VermilionOrbMotionMachine();
    errored.update(snapshot());
    errored.update(snapshot({ barDrafting: true }));
    errored.update(snapshot({ barDrafting: false, submitting: true }));
    expect(errored.update(snapshot({ replyStatus: "error", replyRequestId: "r-err" }))).toBeNull();
    expect(
      errored.update(snapshot({ barDrafting: true, replyStatus: "error", replyRequestId: "r-err" }))
        ?.cue,
    ).toBe("typing");
  });

  it("plays ask for real Questions without leaking typing -> work, stays quiet for Approvals, and resets on Bot switch", () => {
    const machine = new VermilionOrbMotionMachine();
    machine.update(snapshot());

    // Question arriving while drafting switches to `ask` (06) and clears `typingReadyForWork`
    // so answering the Question never plays `work` (02 -> 01) from pose 06.
    expect(machine.update(snapshot({ barDrafting: true }))?.cue).toBe("typing");
    const asking = machine.update(
      snapshot({ barDrafting: true, questionWaiting: true, replyStatus: "waiting" }),
    );
    expect(asking?.cue).toBe("ask");
    expect(machine.update(snapshot({ questionWaiting: false, busy: true }))).toBeNull();

    // Main-window Run completing with positive unread signal plays `done`.
    expect(machine.update(snapshot({ busy: false, botSucceeded: true }))?.cue).toBe("done");

    // Approval/Credential/Control request clears motion immediately.
    expect(machine.update(snapshot({ quietWait: true, replyStatus: "waiting" }))).toBeNull();

    // Switching Bots never fires a fake `done` from the previous Bot's busy state.
    const switcher = new VermilionOrbMotionMachine();
    switcher.update(snapshot({ botKey: "local:b1", busy: true }));
    expect(
      switcher.update(snapshot({ botKey: "local:b2", busy: false, botSucceeded: true })),
    ).toBeNull();
  });
});
