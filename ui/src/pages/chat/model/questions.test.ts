import { describe, expect, it } from "vitest";
import { questionDecision } from "./questions";

describe("questionDecision", () => {
  it("keeps multi-select and form details from a live decision", () => {
    expect(questionDecision({ kind: "answered", text: "EU, Asia", options: [0, 2] })).toEqual({
      kind: "answered",
      text: "EU, Asia",
      options: [0, 2],
    });
    expect(
      questionDecision({
        kind: "answered",
        text: "Environment: Production",
        answers: [{ id: "env", option: 1 }],
      }),
    ).toEqual({
      kind: "answered",
      text: "Environment: Production",
      answers: [{ id: "env", option: 1 }],
    });
  });

  it("drops malformed option and answer details while keeping the summary", () => {
    expect(questionDecision({ kind: "answered", text: "Typed", options: [0, "1"] })).toEqual({
      kind: "answered",
      text: "Typed",
    });
    expect(questionDecision({ kind: "answered", text: "Typed", answers: [{ option: 1 }] })).toEqual(
      {
        kind: "answered",
        text: "Typed",
      },
    );
  });
});
