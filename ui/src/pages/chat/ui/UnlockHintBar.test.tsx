import { cleanup, fireEvent, render, screen } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { Computer, Message } from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import { messageOf } from "@/test/fakeSpace/fixtures";
import UnlockHintBar from "./UnlockHintBar";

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

function botReply(run = "r1", at = "2026-01-01T10:00:00.000Z"): Message {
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

beforeEach(() => {
  flush(() => setLocale("en-US"));
  vi.useFakeTimers();
  vi.setSystemTime(new Date("2026-01-01T10:05:00.000Z"));
});

afterEach(() => {
  cleanup();
  vi.useRealTimers();
  flush(() => setLocale("en-US"));
});

describe("UnlockHintBar", () => {
  it("shows one line for the refused reply and sends Continue only when clicked", () => {
    const [messages] = createSignal<Message[]>([botReply()]);
    const [computers] = createSignal<Computer[]>([computer()]);
    const [refusals] = createSignal<Readonly<Record<string, string>>>({ r1: "c1" });
    const [submitting] = createSignal(false);
    const onContinue = vi.fn();

    render(() => (
      <UnlockHintBar
        messages={messages}
        computers={computers}
        refusals={refusals}
        submitting={submitting}
        onContinue={onContinue}
      />
    ));

    expect(screen.getByText("IO is unlocked")).toBeTruthy();
    expect(onContinue).not.toHaveBeenCalled();
    fireEvent.click(screen.getByRole("button", { name: "Continue" }));
    expect(onContinue).toHaveBeenCalledTimes(1);
    expect(onContinue).toHaveBeenCalledWith("Continue");
  });

  it("disappears after a new message or when the fifteen-minute window closes", () => {
    const [messages, setMessages] = createSignal<Message[]>([botReply()]);
    const [computers] = createSignal<Computer[]>([computer()]);
    const [refusals] = createSignal<Readonly<Record<string, string>>>({ r1: "c1" });
    const [submitting] = createSignal(false);

    render(() => (
      <UnlockHintBar
        messages={messages}
        computers={computers}
        refusals={refusals}
        submitting={submitting}
        onContinue={() => {}}
      />
    ));

    expect(screen.queryByText("IO is unlocked")).toBeTruthy();
    // Ten more minutes cross the fifteen-minute window from the Bot reply.
    vi.advanceTimersByTime(10 * 60_000 + 20);
    flush();
    expect(screen.queryByText("IO is unlocked")).toBeNull();

    // A fresh refused reply starts the offer again; any later message ends it.
    setMessages([botReply("r2", "2026-01-01T10:15:00.000Z")]);
    flush();
    // The refusal map names r1, so r2 has no hint until its refusal is known.
    expect(screen.queryByText("IO is unlocked")).toBeNull();
    setMessages([
      botReply("r1", "2026-01-01T10:15:00.000Z"),
      messageOf({
        id: "m-user",
        author: { kind: "user", id: "u1" },
        text: "继续",
        at: "2026-01-01T10:16:00.000Z",
        seq: "3",
        run: "r2",
      }),
    ]);
    flush();
    expect(screen.queryByText("IO is unlocked")).toBeNull();
  });

  it("uses the Chinese copy and sends 继续 when the locale is Chinese", () => {
    flush(() => setLocale("zh-CN"));
    const [messages] = createSignal<Message[]>([botReply()]);
    const [computers] = createSignal<Computer[]>([computer()]);
    const [refusals] = createSignal<Readonly<Record<string, string>>>({ r1: "c1" });
    const [submitting] = createSignal(false);
    const onContinue = vi.fn();

    render(() => (
      <UnlockHintBar
        messages={messages}
        computers={computers}
        refusals={refusals}
        submitting={submitting}
        onContinue={onContinue}
      />
    ));

    expect(screen.getByText("「IO」已解锁")).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "继续" }));
    expect(onContinue).toHaveBeenCalledWith("继续");
  });
});
