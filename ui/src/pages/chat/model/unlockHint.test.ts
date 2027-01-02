import { describe, expect, it } from "vitest";
import type { Computer } from "@/shared/api";
import { messageOf } from "@/test/fakeSpace/fixtures";
import { UNLOCK_HINT_WINDOW_MS, unlockHintFor } from "./unlockHint";

function computer(overrides: Partial<Computer> = {}): Computer {
  return {
    id: "c1",
    owner: "u1",
    kind: "local",
    online: true,
    working_dir: "C:/Users/ada",
    name: "IO",
    sharing: "exclusive",
    space: false,
    screen: false,
    app_control: true,
    permissions: [{ kind: "desktop_session", state: "unlocked" }],
    asleep: false,
    starting: false,
    supports_grants: true,
    supports_full_access: false,
    supports_cwd: true,
    path_style: "windows",
    paired: true,
    execution_policy: "ask_first",
    ...overrides,
  } as Computer;
}

const AT = "2026-01-01T10:00:00.000Z";
const NOW = Date.parse(AT);

function botReply(run: string | null = "r1", at = AT) {
  return messageOf({
    id: "m-bot",
    author: { kind: "bot", id: "b1" },
    acting: "u1",
    text: "IO is locked, unlock it and tell me to continue.",
    at,
    seq: "2",
    run,
  });
}

describe("unlockHintFor", () => {
  it("offers the hint for the latest Bot reply refused on an unlocked Computer", () => {
    expect(
      unlockHintFor({
        messages: [botReply()],
        computers: [computer()],
        refusals: { r1: "c1" },
        now: NOW + UNLOCK_HINT_WINDOW_MS - 1,
      }),
    ).toEqual({ computer: "IO", computerId: "c1", run: "r1" });
  });

  it("hides after fifteen minutes, after a new message, or when the Computer is not ready", () => {
    const messages = [botReply()];
    expect(
      unlockHintFor({
        messages,
        computers: [computer()],
        refusals: { r1: "c1" },
        now: NOW + UNLOCK_HINT_WINDOW_MS,
      }),
    ).toBeNull();
    expect(
      unlockHintFor({
        messages: [
          ...messages,
          messageOf({
            id: "m-user",
            author: { kind: "user", id: "u1" },
            text: "继续",
            at: "2026-01-01T10:05:00.000Z",
            seq: "3",
            run: "r2",
          }),
        ],
        computers: [computer()],
        refusals: { r1: "c1" },
        now: NOW + 5 * 60_000,
      }),
    ).toBeNull();
    expect(
      unlockHintFor({
        messages: [botReply()],
        computers: [computer({ online: false })],
        refusals: { r1: "c1" },
        now: NOW,
      }),
    ).toBeNull();
    expect(
      unlockHintFor({
        messages: [botReply()],
        computers: [computer({ permissions: [{ kind: "desktop_session", state: "locked" }] })],
        refusals: { r1: "c1" },
        now: NOW,
      }),
    ).toBeNull();
    expect(
      unlockHintFor({
        messages: [botReply()],
        computers: [computer()],
        refusals: {},
        now: NOW,
      }),
    ).toBeNull();
    expect(
      unlockHintFor({
        messages: [botReply(null)],
        computers: [computer()],
        refusals: { r1: "c1" },
        now: NOW,
      }),
    ).toBeNull();
  });
});
