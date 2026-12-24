import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { CommandResultMap, Commands } from "@/shared/api";
import { ProtocolError } from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import { closeShortcutLayer, forgetShortcutLayers, shortcutFor } from "@/shared/lib/interaction";
import { mockScrollIntoView } from "@/test/readingLayout";
import CodingConversationView, { ViewConversationButton } from "./CodingConversationView";

type Snapshot = CommandResultMap["process_session_inspect"];
type Conversation = NonNullable<Snapshot["conversation"]>;
type Turn = Conversation["turns"][number];

const AT = "2026-05-01T09:00:00.000Z";

function turn(overrides: Partial<Turn> = {}): Turn {
  return {
    process_session_id: "session-1",
    started_at: AT,
    status: "completed",
    prompt: "Fix the broken image preview after a paste.",
    replies: ["The root cause was the missing `blob:` rule."],
    ...overrides,
  };
}

function conversation(overrides: Partial<Conversation> = {}): Conversation {
  return {
    tool: "dsh",
    agent_session_id: "session-abc",
    cwd: "/workspace/neha/ui",
    status: "completed",
    resume_cmd: "session-abc",
    turns: [turn()],
    ...overrides,
  };
}

function snapshot(overrides: Partial<Snapshot> = {}): Snapshot {
  return {
    session_id: "session-1",
    computer: "p1",
    bot: "b1",
    status: "exited",
    pty: true,
    can_stop: false,
    label: "Fix the image preview",
    cwd: "/workspace/neha/ui",
    started_at: AT,
    exit_code: 0,
    conversation: conversation(),
    ...overrides,
  };
}

interface Harness {
  view: ReturnType<typeof render>;
  command: ReturnType<typeof vi.fn>;
  commands: Commands;
  calls: Array<{ name: string; args: Record<string, unknown> | undefined }>;
  onClose: ReturnType<typeof vi.fn>;
  onBack: ReturnType<typeof vi.fn>;
  onChanged: ReturnType<typeof vi.fn>;
}

function setup(
  answer: (name: string, args?: Record<string, unknown>) => unknown | Promise<unknown>,
  props: Partial<Parameters<typeof CodingConversationView>[0]> = {},
): Harness {
  const calls: Harness["calls"] = [];
  const command = vi.fn(async (name: string, args?: Record<string, unknown>) => {
    calls.push({ name, args });
    return (await answer(name, args)) as never;
  });
  const commands = { command } as unknown as Commands;
  const onClose = vi.fn();
  const onBack = vi.fn();
  const onChanged = vi.fn();
  const onKeyDown = (event: KeyboardEvent) => {
    const press = shortcutFor(event);
    if (press?.id !== "escape" || event.defaultPrevented) return;
    if (closeShortcutLayer()) event.preventDefault();
  };
  keyListeners.add(onKeyDown);
  document.addEventListener("keydown", onKeyDown);
  const view = render(() => (
    <CodingConversationView
      computer="p1"
      sessionId="session-1"
      commands={commands}
      onClose={onClose}
      onBack={onBack}
      onChanged={onChanged}
      {...props}
    />
  ));
  return { view, command, commands, calls, onClose, onBack, onChanged };
}

const keyListeners = new Set<(event: KeyboardEvent) => void>();

function element<T extends Element>(root: ParentNode, selector: string): T {
  const found = root.querySelector<T>(selector);
  if (!found) throw new Error(`no ${selector} in the view`);
  return found;
}

function inspectCalls(calls: Harness["calls"]) {
  return calls.filter((call) => call.name === "process_session_inspect");
}

function pressEscape(): void {
  const event = new KeyboardEvent("keydown", {
    key: "Escape",
    bubbles: true,
    cancelable: true,
  });
  document.activeElement?.dispatchEvent(event) ?? document.dispatchEvent(event);
}

beforeEach(() => setLocale("en-US"));

afterEach(() => {
  cleanup();
  forgetShortcutLayers();
  for (const listener of keyListeners) document.removeEventListener("keydown", listener);
  keyListeners.clear();
  vi.restoreAllMocks();
  vi.useRealTimers();
  setLocale("en-US");
});

describe("CodingConversationView", () => {
  it("shows the scrubbed conversation directory over the recorded command one", async () => {
    const h = setup(() =>
      snapshot({
        cwd: "/elsewhere/recorded",
        conversation: conversation({ cwd: "/workspace/neha/scrubbed" }),
      }),
    );
    await waitFor(() =>
      expect(h.view.baseElement.querySelector(".coding-conv__meta")).toBeTruthy(),
    );
    const meta = element(h.view.baseElement, ".coding-conv__meta");
    expect(meta.textContent).toContain("…/neha/scrubbed");
    expect(meta.textContent).not.toContain("elsewhere");
  });

  it("reads the conversation, names the tool, and renders the prompt and Markdown reply", async () => {
    const h = setup(() => snapshot());
    await waitFor(() =>
      expect(h.view.baseElement.querySelector(".coding-conv__prompt")).toBeTruthy(),
    );

    expect(inspectCalls(h.calls)).toEqual([
      {
        name: "process_session_inspect",
        args: { computer: "p1", session_id: "session-1", view: "conversation" },
      },
    ]);
    expect(element(h.view.baseElement, ".coding-conv__title").textContent).toBe(
      "Fix the image preview",
    );
    expect(element(h.view.baseElement, ".coding-conv__tool").textContent).toBe("dsh");
    const meta = element(h.view.baseElement, ".coding-conv__meta");
    expect(meta.textContent).toContain("Completed");
    expect(meta.textContent).toContain("…/neha/ui");
    expect(meta.textContent).toContain("session-abc");
    expect(element(h.view.baseElement, ".coding-conv__prompt").textContent).toBe(
      "Fix the broken image preview after a paste.",
    );
    // The agent's reply is Markdown: its inline code is a rendered code span.
    expect(
      element(h.view.baseElement, ".coding-conv__reply-markdown .md-inline-code").textContent,
    ).toBe("blob:");
    expect(h.view.baseElement.textContent).toContain("Bot ·");
    expect(h.view.baseElement.textContent).toContain("dsh ·");
    // A read-only view states its one rule at the foot.
    expect(element(h.view.baseElement, ".coding-conv__foot-text").textContent).toContain(
      "Read-only view.",
    );
  });

  it("folds a long instruction to twelve lines and expands it again", async () => {
    const prompt = Array.from({ length: 20 }, (_, index) => `line ${index + 1}`).join("\n");
    const long = setup(() =>
      snapshot({ conversation: conversation({ turns: [turn({ prompt })] }) }),
    );
    const fold = await waitFor(() =>
      element<HTMLButtonElement>(long.view.baseElement, ".coding-conv__fold"),
    );
    expect(fold.textContent).toBe("Show full instruction");
    expect(fold.getAttribute("aria-expanded")).toBe("false");
    expect(
      element(long.view.baseElement, ".coding-conv__prompt").getAttribute("data-collapsed"),
    ).toBe("true");

    fireEvent.click(fold);
    await waitFor(() => expect(fold.getAttribute("aria-expanded")).toBe("true"));
    await waitFor(() => expect(fold.textContent).toBe("Collapse"));
    await waitFor(() =>
      expect(
        element(long.view.baseElement, ".coding-conv__prompt").getAttribute("data-collapsed"),
      ).toBe("false"),
    );
  });

  it("keeps a short instruction unfolded", async () => {
    const h = setup(() => snapshot());
    await waitFor(() =>
      expect(h.view.baseElement.querySelector(".coding-conv__prompt")).toBeTruthy(),
    );
    expect(h.view.baseElement.querySelector(".coding-conv__fold")).toBeNull();
  });

  it("shows a running status line the moment the turn ends, and stops polling", async () => {
    vi.useFakeTimers();
    let current = snapshot({
      status: "running",
      can_stop: true,
      exit_code: undefined,
      conversation: conversation({
        status: "running",
        turns: [
          turn({
            status: "running",
            replies: [],
            live_status: "running_command",
          }),
        ],
      }),
    });
    let release: (() => void) | undefined;
    const command = vi.fn(async (name: string) => {
      if (name !== "process_session_inspect") throw new Error(`unexpected ${name}`);
      if (release !== undefined) {
        await new Promise<void>((resolve) => {
          release = resolve;
        });
        release = undefined;
      }
      return current;
    });
    const commands = { command } as unknown as Commands;
    const view = render(() => (
      <CodingConversationView
        computer="p1"
        sessionId="session-1"
        commands={commands}
        onClose={vi.fn()}
      />
    ));
    try {
      await vi.advanceTimersByTimeAsync(0);
      expect(element(view.baseElement, ".coding-conv__live-text").textContent).toBe(
        "Running a command…",
      );

      // The agent finishes between polls: the next beat reports a terminal turn.
      current = snapshot({
        conversation: conversation({
          status: "completed",
          turns: [turn({ status: "completed", replies: ["Done."] })],
        }),
      });
      await vi.advanceTimersByTimeAsync(2_500);
      expect(view.baseElement.querySelector(".coding-conv__live")).toBeNull();
      expect(view.baseElement.textContent).toContain("Done.");

      // A finished process no longer asks the Space anything.
      const calls = command.mock.calls.length;
      await vi.advanceTimersByTimeAsync(10_000);
      expect(command).toHaveBeenCalledTimes(calls);
    } finally {
      view.unmount();
      vi.useRealTimers();
    }
  });

  it("waits for a slow answer instead of piling reads on top of it", async () => {
    vi.useFakeTimers();
    let slow = false;
    let release: (() => void) | undefined;
    const polling = snapshot({
      status: "running",
      can_stop: true,
      exit_code: undefined,
      conversation: conversation({
        status: "running",
        turns: [turn({ status: "running", replies: ["Working."] })],
      }),
    });
    const delivered = snapshot({
      status: "running",
      can_stop: true,
      exit_code: undefined,
      conversation: conversation({
        status: "running",
        turns: [turn({ status: "running", replies: ["Slow answer."] })],
      }),
    });
    const command = vi.fn(async (name: string) => {
      if (name !== "process_session_inspect") throw new Error(`unexpected ${name}`);
      if (!slow) return polling;
      await new Promise<void>((resolve) => {
        release = resolve;
      });
      return delivered;
    });
    const commands = { command } as unknown as Commands;
    const view = render(() => (
      <CodingConversationView
        computer="p1"
        sessionId="session-1"
        commands={commands}
        onClose={vi.fn()}
      />
    ));
    try {
      await vi.advanceTimersByTimeAsync(0);
      expect(view.baseElement.textContent).toContain("Working.");

      // One slow read owns the window: the beats that would replace its
      // answer with a newer request all wait instead.
      slow = true;
      await vi.advanceTimersByTimeAsync(2_500);
      expect(command).toHaveBeenCalledTimes(2);
      await vi.advanceTimersByTimeAsync(10_000);
      expect(command).toHaveBeenCalledTimes(2);

      // The answer still lands once it arrives, rather than being discarded
      // for a read that started after it.
      release?.();
      await vi.advanceTimersByTimeAsync(0);
      expect(view.baseElement.textContent).toContain("Slow answer.");

      // With the window free again, the next beat reads exactly once more.
      await vi.advanceTimersByTimeAsync(2_500);
      expect(command).toHaveBeenCalledTimes(3);
    } finally {
      view.unmount();
      vi.useRealTimers();
    }
  });

  it("keeps the rendered conversation when a running refresh fails, and retries inline", async () => {
    let fail = false;
    const command = vi.fn(async (name: string) => {
      if (name !== "process_session_inspect") throw new Error(`unexpected ${name}`);
      if (fail) throw new ProtocolError("unavailable", "the computer is unreachable");
      return snapshot({
        status: "running",
        can_stop: true,
        conversation: conversation({ status: "running", turns: [turn({ status: "running" })] }),
      });
    });
    const commands = { command } as unknown as Commands;
    const view = render(() => (
      <CodingConversationView
        computer="p1"
        sessionId="session-1"
        commands={commands}
        onClose={vi.fn()}
      />
    ));
    await waitFor(() =>
      expect(view.baseElement.querySelector(".coding-conv__prompt")).toBeTruthy(),
    );

    fail = true;
    // A live wake from the Space is the immediate refresh path.
    await waitFor(() => expect(commands.onBackgroundProcessesChanged).toBeTruthy());
    commands.onBackgroundProcessesChanged?.("p1");
    await waitFor(() =>
      expect(view.baseElement.querySelector(".coding-conv__refresh-error")).toBeTruthy(),
    );
    expect(view.baseElement.textContent).toContain("Could not refresh the latest progress.");
    // The transcript the reader already had stays on screen.
    expect(view.baseElement.querySelector(".coding-conv__prompt")).toBeTruthy();

    fail = false;
    fireEvent.click(
      element<HTMLButtonElement>(view.baseElement, ".coding-conv__refresh-error .btn"),
    );
    await waitFor(() =>
      expect(view.baseElement.querySelector(".coding-conv__refresh-error")).toBeNull(),
    );
    expect(view.baseElement.querySelector(".coding-conv__prompt")).toBeTruthy();
    view.unmount();
  });

  it("renders two turns in order with a quiet timestamp between long gaps", async () => {
    const h = setup(() =>
      snapshot({
        conversation: conversation({
          turns: [
            turn({
              process_session_id: "session-1",
              started_at: "2026-05-01T09:00:00.000Z",
              ended_at: "2026-05-01T09:02:00.000Z",
              prompt: "First instruction",
              replies: ["First reply"],
            }),
            turn({
              process_session_id: "session-2",
              started_at: "2026-05-01T09:20:00.000Z",
              ended_at: "2026-05-01T09:25:00.000Z",
              prompt: "Second instruction",
              replies: ["Second reply"],
            }),
          ],
        }),
      }),
    );
    await waitFor(() =>
      expect(h.view.baseElement.querySelector(".coding-conv__time-sep")).toBeTruthy(),
    );
    const turns = h.view.baseElement.querySelectorAll(".coding-conv__turn");
    expect(turns).toHaveLength(2);
    expect(turns[0]?.textContent).toContain("First instruction");
    expect(turns[1]?.textContent).toContain("Second instruction");
    expect(element(h.view.baseElement, ".coding-conv__time-sep").textContent).toBeTruthy();
  });

  it("omits the timestamp between turns a few minutes apart", async () => {
    const h = setup(() =>
      snapshot({
        conversation: conversation({
          turns: [
            turn({
              process_session_id: "session-1",
              started_at: "2026-05-01T09:00:00.000Z",
              ended_at: "2026-05-01T09:01:00.000Z",
            }),
            turn({
              process_session_id: "session-2",
              started_at: "2026-05-01T09:03:00.000Z",
              ended_at: "2026-05-01T09:04:00.000Z",
            }),
          ],
        }),
      }),
    );
    await waitFor(() =>
      expect(h.view.baseElement.querySelectorAll(".coding-conv__turn")).toHaveLength(2),
    );
    expect(h.view.baseElement.querySelector(".coding-conv__time-sep")).toBeNull();
  });

  it("shows the loading state before the first answer", async () => {
    let resolve: (() => void) | undefined;
    const command = vi.fn(async () => {
      await new Promise<void>((done) => {
        resolve = done;
      });
      return snapshot();
    });
    const commands = { command } as unknown as Commands;
    const view = render(() => (
      <CodingConversationView
        computer="p1"
        sessionId="session-1"
        commands={commands}
        onClose={vi.fn()}
      />
    ));
    await waitFor(() => expect(view.baseElement.querySelector(".loading-state")).toBeTruthy());
    expect(view.baseElement.textContent).toContain("Loading…");
    resolve?.();
    await waitFor(() =>
      expect(view.baseElement.querySelector(".coding-conv__prompt")).toBeTruthy(),
    );
    view.unmount();
  });

  it("explains a session with no structured conversation instead of an empty transcript", async () => {
    const h = setup(() =>
      snapshot({
        conversation: conversation({
          status: "completed",
          turns: [turn({ replies: undefined })],
        }),
      }),
    );
    await waitFor(() =>
      expect(element(h.view.baseElement, ".coding-conv__quiet").textContent).toContain(
        "No structured conversation was recorded",
      ),
    );
    expect(h.view.baseElement.querySelector(".coding-conv__bubble")).toBeNull();
    // The resume command stays available from the header.
    expect(h.view.baseElement.querySelector(".coding-conv__copy")).not.toBeNull();
  });

  it("offers a retry when the computer is unreachable", async () => {
    let attempts = 0;
    const h = setup(() => {
      attempts += 1;
      if (attempts === 1) throw new ProtocolError("unavailable", "offline");
      return snapshot();
    });
    await waitFor(() =>
      expect(element(h.view.baseElement, ".coding-conv__error").textContent).toBe(
        "The computer running this process is currently unreachable.",
      ),
    );
    fireEvent.click(element<HTMLButtonElement>(h.view.baseElement, ".coding-conv__retry"));
    await waitFor(() =>
      expect(h.view.baseElement.querySelector(".coding-conv__prompt")).toBeTruthy(),
    );
  });

  it("hides a conversation whose redaction rules cannot be verified", async () => {
    const h = setup(() => {
      throw new ProtocolError("redaction_unavailable", "redaction rules are unavailable");
    });
    await waitFor(() =>
      expect(element(h.view.baseElement, ".coding-conv__quiet").textContent).toBe(
        "Redaction rules for this process could not be verified, so its conversation is hidden.",
      ),
    );
    expect(h.view.baseElement.querySelector(".coding-conv__retry")).toBeNull();
  });

  it("hides a conversation the reader may not inspect", async () => {
    const h = setup(() => {
      throw new ProtocolError("forbidden", "only the owner reads this");
    });
    await waitFor(() =>
      expect(element(h.view.baseElement, ".coding-conv__quiet").textContent).toContain(
        "Redaction rules for this process could not be verified",
      ),
    );
    expect(h.view.baseElement.querySelector(".coding-conv__retry")).toBeNull();
  });

  it("explains an expired record without offering a retry", async () => {
    const h = setup(() => {
      throw new ProtocolError("not_found", "the record is gone");
    });
    await waitFor(() =>
      expect(element(h.view.baseElement, ".coding-conv__quiet").textContent).toBe(
        "This process has ended and its conversation record is no longer retained.",
      ),
    );
    expect(h.view.baseElement.querySelector(".coding-conv__retry")).toBeNull();
  });

  it("says when earlier turns were trimmed", async () => {
    const h = setup(() => snapshot({ conversation: conversation({ truncated: true }) }));
    await waitFor(() =>
      expect(element(h.view.baseElement, ".coding-conv__trimmed").textContent).toBe(
        "Earlier messages were trimmed to keep the view compact.",
      ),
    );
  });

  it("names a failed turn's reason in the danger ground", async () => {
    const h = setup(() =>
      snapshot({
        conversation: conversation({
          status: "failed",
          turns: [turn({ status: "failed", replies: [], error: "The change was refused." })],
        }),
      }),
    );
    await waitFor(() =>
      expect(element(h.view.baseElement, ".coding-conv__turn-error").textContent).toBe(
        "The change was refused.",
      ),
    );
  });

  it("states a failed turn that carries only a non-zero exit code", async () => {
    const h = setup(() =>
      snapshot({
        conversation: conversation({
          status: "failed",
          turns: [turn({ status: "failed", replies: [], exit_code: 2 })],
        }),
      }),
    );
    await waitFor(() =>
      expect(element(h.view.baseElement, ".coding-conv__turn-error").textContent).toBe(
        "The process exited with code 2.",
      ),
    );
    // The failure sentence is the explanation, not the quiet empty note.
    expect(h.view.baseElement.querySelector(".coding-conv__quiet")).toBeNull();
  });

  it("keeps the quiet note for an ended turn with no failure and no exit code", async () => {
    const h = setup(() =>
      snapshot({
        conversation: conversation({
          status: "failed",
          turns: [turn({ status: "failed", replies: [] })],
        }),
      }),
    );
    await waitFor(() =>
      expect(element(h.view.baseElement, ".coding-conv__quiet").textContent).toContain(
        "No structured conversation was recorded",
      ),
    );
    expect(h.view.baseElement.querySelector(".coding-conv__turn-error")).toBeNull();
  });

  it("answers a known failure sentence in the reader's language", async () => {
    setLocale("zh-CN");
    const h = setup(() =>
      snapshot({
        conversation: conversation({
          status: "failed",
          turns: [
            turn({
              status: "failed",
              replies: [],
              error: "The run ended without a completion event",
            }),
          ],
        }),
      }),
    );
    await waitFor(() =>
      expect(element(h.view.baseElement, ".coding-conv__turn-error").textContent).toBe(
        "没有收到完成事件就结束了。",
      ),
    );
    // Every fixed sentence the parser writes is answered in the reader's copy
    // too, so a Chinese reader never sees an English failure line.
    for (const [raw, expected] of [
      // Every literal is copied from `crates/neha/src/coding_conversation.rs`
      // so a renamed producer shows up here instead of silently staying English.
      ["The process exited with code 1", "进程以退出码 1 结束。"],
      ["The agent reported an error", "该代理报告了错误。"],
      ["The run reported an error", "该代理报告了错误。"],
      ["The run failed", "执行失败。"],
      ["The agent stopped: print_timeout", "该代理已停止：print_timeout。"],
      ['The agent stopped with reason "error"', "该代理因 error 停止。"],
      ['The agent ended with status "ERROR"', "该代理以状态 ERROR 结束。"],
      ['The run ended with reason "cancelled"', "该代理因 cancelled 结束。"],
      ["The agent did not report a successful status", "该代理没有报告成功状态。"],
      ["The run ended without a reason", "该代理没有给出原因就结束了。"],
    ] as const) {
      cleanup();
      const localized = setup(() =>
        snapshot({
          conversation: conversation({
            status: "failed",
            turns: [turn({ status: "failed", replies: [], error: raw })],
          }),
        }),
      );
      await waitFor(() =>
        expect(element(localized.view.baseElement, ".coding-conv__turn-error").textContent).toBe(
          expected,
        ),
      );
    }
    // A reason the view does not know keeps the parser's own wording.
    cleanup();
    const unknown = setup(() =>
      snapshot({
        conversation: conversation({
          status: "failed",
          turns: [turn({ status: "failed", replies: [], error: "The change was refused." })],
        }),
      }),
    );
    await waitFor(() =>
      expect(element(unknown.view.baseElement, ".coding-conv__turn-error").textContent).toBe(
        "The change was refused.",
      ),
    );
  });

  it("marks a turn with no prompt as a quiet separator instead of an empty bubble", async () => {
    const h = setup(() =>
      snapshot({
        conversation: conversation({
          turns: [turn({ prompt: undefined, replies: ["Working on it."] })],
        }),
      }),
    );
    await waitFor(() =>
      expect(h.view.baseElement.querySelector(".coding-conv__started")).toBeTruthy(),
    );
    const started = element(h.view.baseElement, ".coding-conv__started").textContent ?? "";
    expect(started).toContain("Bot ·");
    // The first turn names the task's label, never an empty bubble.
    expect(started).toContain("Fix the image preview");
    expect(h.view.baseElement.querySelector(".coding-conv__bubble")).toBeNull();
  });

  it("localizes the whole view in Chinese", async () => {
    setLocale("zh-CN");
    const h = setup(() =>
      snapshot({
        conversation: conversation({
          status: "running",
          turns: [turn({ status: "running", replies: [], live_status: "reading" })],
        }),
      }),
    );
    await waitFor(() =>
      expect(element(h.view.baseElement, ".coding-conv__live-text").textContent).toBe(
        "正在读取文件…",
      ),
    );
    expect(element(h.view.baseElement, ".coding-conv__foot-text").textContent).toContain("只读");
    expect(h.view.baseElement.textContent).toContain("运行中");
  });
});

describe("CodingConversationView stop", () => {
  function running() {
    return snapshot({
      status: "running",
      can_stop: true,
      exit_code: undefined,
      conversation: conversation({
        status: "running",
        turns: [turn({ status: "running" })],
      }),
    });
  }

  it("arms the confirmation with focus on Cancel, and Escape only disarms", async () => {
    const h = setup(() => running());
    const stop = await waitFor(() =>
      element<HTMLButtonElement>(h.view.baseElement, ".coding-conv__stop"),
    );
    fireEvent.click(stop);
    const cancel = await waitFor(() =>
      element<HTMLButtonElement>(h.view.baseElement, ".coding-conv__stop-actions .btn"),
    );
    await waitFor(() => expect(document.activeElement).toBe(cancel));
    expect(h.command).not.toHaveBeenCalledWith("process_session_stop", expect.anything());

    pressEscape();
    await waitFor(() =>
      expect(h.view.baseElement.querySelector(".coding-conv__stop-confirm")).toBeNull(),
    );
    // The dialog is still open: Escape unwound the confirmation, not the view.
    expect(
      h.view.baseElement.querySelector(".coding-conv__dialog, .dialog.coding-conv"),
    ).not.toBeNull();
    expect(h.onClose).not.toHaveBeenCalled();
    await waitFor(() =>
      expect(document.activeElement).toBe(element(h.view.baseElement, ".coding-conv__stop")),
    );
  });

  it("stops the process after confirmation and reads again", async () => {
    const h = setup((name) => {
      if (name === "process_session_stop") return { session_id: "session-1", stopped: true };
      return running();
    });
    fireEvent.click(
      await waitFor(() => element<HTMLButtonElement>(h.view.baseElement, ".coding-conv__stop")),
    );
    const confirm = await waitFor(() =>
      element<HTMLButtonElement>(h.view.baseElement, ".coding-conv__stop-actions .btn--primary"),
    );
    fireEvent.click(confirm);
    await waitFor(() =>
      expect(h.command).toHaveBeenCalledWith("process_session_stop", {
        computer: "p1",
        session_id: "session-1",
      }),
    );
    await waitFor(() => expect(h.onChanged).toHaveBeenCalled());
    await waitFor(() => expect(inspectCalls(h.calls).length).toBeGreaterThanOrEqual(2));
  });

  it("takes an armed Stop away when the process ends on its own", async () => {
    let current = running();
    const h = setup(() => current);
    fireEvent.click(
      await waitFor(() => element<HTMLButtonElement>(h.view.baseElement, ".coding-conv__stop")),
    );
    await waitFor(() =>
      expect(h.view.baseElement.querySelector(".coding-conv__stop-confirm")).not.toBeNull(),
    );

    // The agent finished between refreshes: the header loses its Stop, so the
    // confirmation that described it goes with it and no stop is ever sent.
    current = snapshot();
    await waitFor(() => expect(h.commands.onBackgroundProcessesChanged).toBeTruthy());
    h.commands.onBackgroundProcessesChanged?.("p1");
    await waitFor(() =>
      expect(h.view.baseElement.querySelector(".coding-conv__stop-confirm")).toBeNull(),
    );
    expect(h.view.baseElement.querySelector(".coding-conv__stop")).toBeNull();
    expect(h.view.baseElement.querySelector(".coding-conv__stop-error")).toBeNull();
    expect(element(h.view.baseElement, ".coding-conv__status-word").textContent).toContain(
      "Completed",
    );
    expect(h.command).not.toHaveBeenCalledWith("process_session_stop", expect.anything());
  });

  it("keeps a failed stop retryable and states it as an alert", async () => {
    const h = setup((name) => {
      if (name === "process_session_stop") throw new ProtocolError("unavailable", "offline");
      return running();
    });
    fireEvent.click(
      await waitFor(() => element<HTMLButtonElement>(h.view.baseElement, ".coding-conv__stop")),
    );
    const confirm = await waitFor(() =>
      element<HTMLButtonElement>(h.view.baseElement, ".coding-conv__stop-actions .btn--primary"),
    );
    fireEvent.click(confirm);
    await waitFor(() =>
      expect(element(h.view.baseElement, ".coding-conv__stop-error").textContent).toBe(
        "This process could not be stopped.",
      ),
    );
    expect(h.view.baseElement.querySelector(".coding-conv__stop-confirm")).not.toBeNull();
  });
});

describe("CodingConversationView navigation", () => {
  it("steps back to its parent on Back and on Escape, keeping the dialog it covers", async () => {
    const h = setup(() => snapshot(), { hasParent: true });
    const back = await waitFor(() =>
      element<HTMLButtonElement>(h.view.baseElement, ".coding-conv__back"),
    );
    fireEvent.click(back);
    expect(h.onBack).toHaveBeenCalledOnce();

    pressEscape();
    await waitFor(() => expect(h.onBack).toHaveBeenCalledTimes(2));
    expect(h.onClose).not.toHaveBeenCalled();
  });

  it("closes the whole surface from Close", async () => {
    const h = setup(() => snapshot());
    await waitFor(() => expect(h.view.baseElement.querySelector(".dialog__close")).toBeTruthy());
    fireEvent.click(element<HTMLButtonElement>(h.view.baseElement, ".dialog__close"));
    expect(h.onClose).toHaveBeenCalledOnce();
  });

  it("covers the page beneath it while the dialog is open", async () => {
    const host = document.createElement("div");
    document.body.append(host);
    try {
      const h = setup(() => snapshot());
      await waitFor(() => expect(h.view.baseElement.querySelector(".coding-conv")).toBeTruthy());
      expect(host.inert).toBe(true);
      h.view.unmount();
      await waitFor(() => expect(host.inert).toBe(false));
    } finally {
      host.remove();
    }
  });

  it("gives the entry control a message glyph and plain words", () => {
    const onClick = vi.fn();
    const view = render(() => <ViewConversationButton onClick={onClick} />);
    const button = element<HTMLButtonElement>(view.container, "button");
    expect(button.textContent).toBe("View conversation");
    expect(button.querySelector("use")?.getAttribute("href")).toBe("/sprite.svg#i-message");
    fireEvent.click(button);
    expect(onClick).toHaveBeenCalledOnce();
    view.unmount();
  });

  it("positions the scroll on the turn a Run asked for", async () => {
    const scrolled: string[] = [];
    const restore = mockScrollIntoView((target) => {
      scrolled.push((target as HTMLElement).dataset.turn ?? "");
    });
    try {
      const h = setup(
        () =>
          snapshot({
            conversation: conversation({
              turns: [
                turn({ process_session_id: "session-1" }),
                turn({ process_session_id: "session-2" }),
              ],
            }),
          }),
        { focusProcessSessionId: "session-2" },
      );
      await waitFor(() => expect(scrolled).toContain("session-2"));
      expect(h.view.baseElement.querySelectorAll(".coding-conv__turn")).toHaveLength(2);
    } finally {
      restore();
    }
  });
});

describe("CodingConversationView reading position", () => {
  function streaming(snapshotValue: Snapshot) {
    const command = vi.fn(async (name: string) => {
      if (name !== "process_session_inspect") throw new Error(`unexpected ${name}`);
      return snapshotValue;
    });
    const commands = { command } as unknown as Commands;
    const view = render(() => (
      <CodingConversationView
        computer="p1"
        sessionId="session-1"
        commands={commands}
        onClose={vi.fn()}
      />
    ));
    const stream = element<HTMLElement>(view.baseElement, ".coding-conv__stream");
    let top = 0;
    Object.defineProperty(stream, "scrollHeight", { configurable: true, value: 1_000 });
    Object.defineProperty(stream, "clientHeight", { configurable: true, value: 400 });
    Object.defineProperty(stream, "scrollTop", {
      configurable: true,
      get: () => top,
      set: (value: number) => {
        top = value;
      },
    });
    return { view, stream, top: () => top };
  }

  it("opens a running conversation at its latest message", async () => {
    const { view, top } = streaming(
      snapshot({
        status: "running",
        can_stop: true,
        conversation: conversation({
          status: "running",
          turns: [turn({ status: "running" })],
        }),
      }),
    );
    await waitFor(() =>
      expect(view.baseElement.querySelector(".coding-conv__prompt")).toBeTruthy(),
    );
    await waitFor(() => expect(top()).toBe(1_000));
  });

  it("yields the scrollbar to a reader who scrolls up, then returns them to the tail", async () => {
    const { view, stream, top } = streaming(
      snapshot({
        status: "running",
        can_stop: true,
        conversation: conversation({
          status: "running",
          turns: [turn({ status: "running" })],
        }),
      }),
    );
    await waitFor(() => expect(top()).toBe(1_000));
    // The pill only appears once the reader leaves the bottom band.
    expect(view.baseElement.querySelector(".coding-conv__jump")).toBeNull();

    stream.scrollTop = 300;
    fireEvent.scroll(stream);
    const jump = await waitFor(() =>
      element<HTMLButtonElement>(view.baseElement, ".coding-conv__jump"),
    );
    expect(jump.textContent).toBe("Jump to latest");

    // jsdom has no smooth scrolling; the shared fallback still lands at the tail.
    Reflect.set(stream, "scrollTo", undefined);
    fireEvent.click(jump);
    await waitFor(() => expect(top()).toBe(1_000));
    await waitFor(() => expect(view.baseElement.querySelector(".coding-conv__jump")).toBeNull());
  });

  it("waits quietly for the first reply instead of calling it empty", async () => {
    const h = setup(() =>
      snapshot({
        status: "running",
        can_stop: true,
        conversation: conversation({ status: "running", turns: [] }),
      }),
    );
    await waitFor(() =>
      expect(element(h.view.baseElement, ".coding-conv__live-text").textContent).toBe(
        "Waiting for a reply…",
      ),
    );
    expect(h.view.baseElement.querySelector(".coding-conv__quiet")).toBeNull();
  });
});

describe("CodingConversationView copy action", () => {
  it("copies a dsh session id and another agent's resume command", async () => {
    const dsh = setup(() => snapshot());
    await waitFor(() =>
      expect(dsh.view.baseElement.querySelector(".coding-conv__copy")).toBeTruthy(),
    );
    expect(element(dsh.view.baseElement, ".coding-conv__copy").getAttribute("aria-label")).toBe(
      "Copy session ID",
    );
    cleanup();

    const pi = setup(() =>
      snapshot({
        conversation: conversation({ tool: "pi", resume_cmd: "pi --session session-pi" }),
      }),
    );
    await waitFor(() =>
      expect(pi.view.baseElement.querySelector(".coding-conv__copy")).toBeTruthy(),
    );
    expect(element(pi.view.baseElement, ".coding-conv__copy").getAttribute("aria-label")).toBe(
      "Copy resume command",
    );
    expect(pi.view.baseElement.querySelector(".coding-conv__tool")?.textContent).toBe("pi");
  });
});

describe("CodingConversationView reduced motion", () => {
  it("keeps the transcript still under prefers-reduced-motion", async () => {
    const original = window.matchMedia;
    Object.defineProperty(window, "matchMedia", {
      configurable: true,
      value: (query: string) => ({
        matches: query.includes("prefers-reduced-motion: reduce"),
        media: query,
        onchange: null,
        addEventListener: () => {},
        removeEventListener: () => {},
        addListener: () => {},
        removeListener: () => {},
        dispatchEvent: () => false,
      }),
    });
    try {
      const view = render(() => (
        <CodingConversationView
          computer="p1"
          sessionId="session-1"
          commands={{ command: vi.fn(async () => snapshot()) } as unknown as Commands}
          onClose={vi.fn()}
        />
      ));
      await waitFor(() =>
        expect(view.baseElement.querySelector(".coding-conv__prompt")).toBeTruthy(),
      );
      const stream = element<HTMLElement>(view.baseElement, ".coding-conv__stream");
      // The static path never asks the browser for an animated scroll.
      let smoothAsked = false;
      Reflect.set(stream, "scrollTo", (options: ScrollToOptions) => {
        smoothAsked = options.behavior === "smooth";
      });
      fireEvent.scroll(stream);
      expect(smoothAsked).toBe(false);
      view.unmount();
    } finally {
      Object.defineProperty(window, "matchMedia", { configurable: true, value: original });
    }
  });
});
