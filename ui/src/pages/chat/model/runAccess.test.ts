import { describe, expect, it } from "vitest";
import type { Message } from "@/shared/api";
import { canReadRun } from "./runAccess";

function message(overrides: Partial<Message>): Message {
  return {
    author: { kind: "user", id: "ada" },
    run: null,
    runs: [],
    ...overrides,
  } as Message;
}

describe("Run details access from the timeline", () => {
  it("accepts a Run the signed-in User's own Message started", () => {
    expect(canReadRun([message({ runs: ["run-1"] })], "ada", "run-1")).toBe(true);
    expect(canReadRun([message({ run: "run-1" })], "ada", "run-1")).toBe(true);
  });

  it("rejects another Group member's active Run", () => {
    expect(
      canReadRun(
        [message({ author: { kind: "user", id: "bob" }, runs: ["run-1"] })],
        "ada",
        "run-1",
      ),
    ).toBe(false);
  });

  it("accepts a Bot reply the Space marked readable", () => {
    expect(
      canReadRun(
        [
          message({
            author: { kind: "bot", id: "bot-1" },
            run: "run-1",
            run_summary: {
              run: "run-1",
              action_count: 1,
              has_reasoning: false,
              has_details: true,
            },
          }),
        ],
        "ada",
        "run-1",
      ),
    ).toBe(true);
  });
});
