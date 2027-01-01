import { cleanup, fireEvent, render, waitFor, within } from "@solidjs/testing-library";
import { createSignal, flush, Show } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { CommandResultMap, Commands } from "@/shared/api";
import { ProtocolError } from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import { dateTimeLabel, timeOfDay } from "@/shared/lib/format";
import {
  closeShortcutLayer,
  forgetShortcutLayers,
  shortcutFor,
  shortcutLayerCount,
} from "@/shared/lib/interaction";
import { domRect, mockScrollIntoView } from "@/test/readingLayout";
import CodingConversationView, {
  cleanPrompt,
  conversationContentKey,
  isShellExpressionPrompt,
  localDuration,
  turnSeparatorLabel,
  ViewConversationButton,
} from "./CodingConversationView";

type Snapshot = CommandResultMap["background_process_inspect"];
type Conversation = NonNullable<Snapshot["conversation"]>;
type Turn = Conversation["turns"][number];

const AT = "2026-05-01T09:00:00.000Z";
const FIVE_MINUTES_LATER = "2026-05-01T09:05:00.000Z";
const NINE_MINUTES_LATER = "2026-05-01T09:09:00.000Z";
const NOW = "2026-06-01T12:00:00.000Z";
const NOW_MS = Date.parse(NOW);

function atOffset(milliseconds: number): string {
  return new Date(NOW_MS + milliseconds).toISOString();
}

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

function runningSnapshot(overrides: Partial<Snapshot> = {}): Snapshot {
  return snapshot({
    status: "running",
    can_stop: true,
    exit_code: undefined,
    conversation: conversation({
      status: "running",
      turns: [turn({ status: "running", replies: ["Working."] })],
    }),
    ...overrides,
  });
}

interface Call {
  name: string;
  args: Record<string, unknown> | undefined;
}

interface Harness {
  view: ReturnType<typeof render>;
  command: ReturnType<typeof vi.fn>;
  commands: Commands;
  calls: Call[];
  onClose: ReturnType<typeof vi.fn>;
  onBack: ReturnType<typeof vi.fn>;
  onChanged: ReturnType<typeof vi.fn>;
}

function makeCommands(
  answer: (name: string, args?: Record<string, unknown>) => unknown | Promise<unknown>,
) {
  const calls: Call[] = [];
  const command = vi.fn(async (name: string, args?: Record<string, unknown>) => {
    calls.push({ name, args });
    return (await answer(name, args)) as never;
  });
  const commands = { command } as unknown as Commands;
  return { calls, command, commands };
}

function setup(
  answer: (name: string, args?: Record<string, unknown>) => unknown | Promise<unknown>,
  props: Partial<Parameters<typeof CodingConversationView>[0]> = {},
): Harness {
  const { calls, command, commands } = makeCommands(answer);
  const onClose = vi.fn();
  const onBack = vi.fn();
  const onChanged = vi.fn();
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

interface TargetProps {
  computer: string;
  sessionId: string;
  positionKey?: string;
}

function setupReactive(
  answer: (name: string, args?: Record<string, unknown>) => unknown | Promise<unknown>,
  initial: TargetProps,
  extra: Partial<Parameters<typeof CodingConversationView>[0]> = {},
) {
  const { calls, command, commands } = makeCommands(answer);
  const onClose = vi.fn();
  const onBack = vi.fn();
  const onChanged = vi.fn();
  const [target, setTarget] = createSignal(initial);
  const view = render(() => (
    <CodingConversationView
      computer={target().computer}
      sessionId={target().sessionId}
      positionKey={target().positionKey}
      commands={commands}
      onClose={onClose}
      onBack={onBack}
      onChanged={onChanged}
      {...extra}
    />
  ));
  return { view, command, commands, calls, onClose, onBack, onChanged, setTarget };
}

const clipboardDescriptor = Object.getOwnPropertyDescriptor(navigator, "clipboard");

function setClipboard(writeText: ReturnType<typeof vi.fn>) {
  Object.defineProperty(navigator, "clipboard", {
    configurable: true,
    value: { writeText },
  });
}

function element<T extends Element>(root: ParentNode, selector: string): T {
  const found = root.querySelector<T>(selector);
  if (!found) throw new Error(`no ${selector} in the view`);
  return found;
}

function runningLineText(): string {
  const status = within(document.body).getByText(/^(Running|运行中)$/);
  return status.parentElement?.textContent ?? "";
}

function absenceMarker(): HTMLElement | null {
  const text = within(document.body).queryByText(
    /^(Live replies unavailable|No reply recorded|实时回复不可见|未记录到回复)$/,
  );
  return text?.closest("p") ?? null;
}

function inspectCalls(calls: Call[]) {
  return calls.filter((call) => call.name === "background_process_inspect");
}

function pressEscape(): void {
  const event = new KeyboardEvent("keydown", {
    key: "Escape",
    bubbles: true,
    cancelable: true,
  });
  document.activeElement?.dispatchEvent(event) ?? document.dispatchEvent(event);
}

async function openInfo(): Promise<HTMLElement> {
  fireEvent.click(element<HTMLButtonElement>(document.body, ".coding-conv__more"));
  return waitFor(() => element<HTMLElement>(document.body, ".coding-conv__info"));
}

function infoRowValue(info: HTMLElement, label: string): string | null {
  for (const row of Array.from(info.querySelectorAll<HTMLElement>(".coding-conv__info-row"))) {
    if (row.querySelector(".coding-conv__info-label")?.textContent === label) {
      return row.querySelector(".coding-conv__info-value")?.textContent ?? "";
    }
  }
  return null;
}

async function armStop(): Promise<HTMLElement> {
  const info = await openInfo();
  fireEvent.click(element<HTMLButtonElement>(info, ".coding-conv__info-stop"));
  return waitFor(() => element<HTMLElement>(document.body, ".coding-conv__stop-confirm"));
}

function stopButtons(confirm: HTMLElement): {
  cancel: HTMLButtonElement;
  confirm: HTMLButtonElement;
} {
  const buttons = Array.from(
    confirm.querySelectorAll<HTMLButtonElement>(".coding-conv__stop-actions .btn"),
  );
  const cancel = buttons[0];
  const confirmButton = buttons[1];
  if (!cancel || !confirmButton) throw new Error("no stop confirmation buttons");
  return { cancel, confirm: confirmButton };
}

async function drainHistory() {
  for (let turn = 0; turn < 3; turn += 1) {
    await new Promise<void>((resolve) => setImmediate(resolve));
  }
  history.replaceState(null, "", "/");
}

let keydownListener: ((event: KeyboardEvent) => void) | undefined;

beforeEach(() => {
  setLocale("en-US");
  keydownListener = (event) => {
    const press = shortcutFor(event);
    if (press?.id !== "escape" || event.defaultPrevented) return;
    if (closeShortcutLayer()) event.preventDefault();
  };
  document.addEventListener("keydown", keydownListener);
});

afterEach(async () => {
  cleanup();
  if (keydownListener) document.removeEventListener("keydown", keydownListener);
  keydownListener = undefined;
  forgetShortcutLayers();
  if (clipboardDescriptor) {
    Object.defineProperty(navigator, "clipboard", clipboardDescriptor);
  } else {
    Reflect.deleteProperty(navigator, "clipboard");
  }
  vi.restoreAllMocks();
  vi.useRealTimers();
  await drainHistory();
  setLocale("en-US");
});

describe("CodingConversationView pure helpers", () => {
  it("formats local durations with whole seconds, floored minutes, and floored hours", () => {
    setLocale("en-US");
    expect(localDuration(0)).toBe("0s");
    expect(localDuration(59)).toBe("59s");
    expect(localDuration(60)).toBe("1 min");
    expect(localDuration(201)).toBe("3 min");
    expect(localDuration(3599)).toBe("59 min");
    expect(localDuration(3600)).toBe("1 hr");
    expect(localDuration(7259)).toBe("2 hr");
    flush(() => setLocale("zh-CN"));
    expect(localDuration(59)).toBe("59 秒");
    expect(localDuration(201)).toBe("3 分钟");
    expect(localDuration(3600)).toBe("1 小时");
    flush(() => setLocale("en-US"));
  });

  it("compares displayed minute buckets for turn separators and keeps dates across days", () => {
    expect(
      turnSeparatorLabel("2026-03-10T22:21:30.000Z", "2026-03-10T22:26:10.000Z", "UTC", "en-US"),
    ).toBe("22:26");
    expect(
      turnSeparatorLabel("2026-03-10T22:21:59.000Z", "2026-03-10T22:26:00.000Z", "UTC", "en-US"),
    ).toBe("22:26");
    expect(
      turnSeparatorLabel("2026-03-10T22:22:36.000Z", "2026-03-10T22:26:08.000Z", "UTC", "en-US"),
    ).toBeNull();
    expect(
      turnSeparatorLabel("2026-03-10T22:26:00.000Z", "2026-03-10T22:21:00.000Z", "UTC", "en-US"),
    ).toBeNull();
    const crossDay = turnSeparatorLabel(
      "2020-02-10T23:59:00.000Z",
      "2020-02-11T00:00:00.000Z",
      "UTC",
      "en-US",
    );
    expect(crossDay).toMatch(/Feb 11/);
    expect(crossDay?.endsWith("00:00")).toBe(true);
    expect(turnSeparatorLabel(undefined, "2026-03-10T22:26:00.000Z", "UTC", "en-US")).toBeNull();
    expect(turnSeparatorLabel("not a time", "2026-03-10T22:26:00.000Z", "UTC", "en-US")).toBeNull();
  });

  it("rejects only whole shell expressions as prompts", () => {
    for (const expression of [
      "$(cat $WS/file.txt)",
      "  $(echo $(date))  ",
      '$(printf "a)b")',
      "`cat file`",
      "$HOME",
      ["$", "{WS}"].join(""),
    ]) {
      expect(isShellExpressionPrompt(expression), expression).toBe(true);
      expect(cleanPrompt(expression), expression).toBe("");
    }
    for (const natural of [
      "Please run $(cat file) and fix it.",
      "Fix the `foo` bug",
      "Cost is $5",
      "$HOME/file",
      "`unclosed",
      "$(unclosed",
      "Use $VAR in scripts",
    ]) {
      expect(isShellExpressionPrompt(natural), natural).toBe(false);
      expect(cleanPrompt(natural), natural).toBe(natural);
    }
    expect(cleanPrompt(undefined)).toBe("");
    expect(cleanPrompt("   ")).toBe("");
  });

  it("keys turn content by each turn's label, reply times, and live-replies fact", () => {
    const base = conversationContentKey(
      conversation({
        turns: [turn({ label: "First", reply_times: [null], live_replies_unavailable: false })],
      }),
    );
    expect(
      conversationContentKey(
        conversation({
          turns: [turn({ label: "First", reply_times: [null], live_replies_unavailable: false })],
        }),
      ),
    ).toBe(base);
    expect(
      conversationContentKey(
        conversation({
          turns: [turn({ label: "Second", reply_times: [null], live_replies_unavailable: false })],
        }),
      ),
    ).not.toBe(base);
    expect(
      conversationContentKey(
        conversation({
          turns: [
            turn({
              label: "First",
              reply_times: ["2026-05-01T09:03:00.000Z"],
              live_replies_unavailable: false,
            }),
          ],
        }),
      ),
    ).not.toBe(base);
    expect(
      conversationContentKey(
        conversation({
          turns: [turn({ label: "First", reply_times: [null], live_replies_unavailable: true })],
        }),
      ),
    ).not.toBe(base);
  });
});

describe("CodingConversationView header", () => {
  it("reads the conversation and renders the safe header, prompt, and Markdown reply", async () => {
    const h = setup(() => snapshot());
    await waitFor(() => expect(document.body.querySelector(".coding-conv__prompt")).toBeTruthy());

    expect(inspectCalls(h.calls)).toEqual([
      {
        name: "background_process_inspect",
        args: { computer: "p1", session_id: "session-1", view: "conversation" },
      },
    ]);
    expect(element(document.body, ".coding-conv__title").textContent).toBe("Fix the image preview");
    expect(element(document.body, ".coding-conv__subtitle").textContent).toBe("dsh · Read-only");
    expect(document.body.querySelector(".coding-conv__meta")).toBeNull();
    expect(element(document.body, ".coding-conv__prompt").textContent).toBe(
      "Fix the broken image preview after a paste.",
    );
    expect(element(document.body, ".coding-conv__reply-markdown .md-inline-code").textContent).toBe(
      "blob:",
    );
    expect(document.body.textContent).toContain("Bot ·");
    expect(document.body.textContent).toContain("dsh ·");
    // No persistent copy or stop actions remain in the header.
    expect(document.body.querySelector(".coding-conv__copy")).toBeNull();
    expect(document.body.querySelector(".coding-conv__stop")).toBeNull();
    const more = element<HTMLButtonElement>(document.body, ".coding-conv__more");
    expect(more.getAttribute("aria-label")).toBe("Conversation info and actions");
    expect(more.getAttribute("aria-haspopup")).toBe("dialog");
    // The read-only note is no longer a permanent footer.
    expect(document.body.querySelector(".coding-conv__foot")).toBeNull();
    expect(document.body.querySelector(".coding-conv__foot-text")).toBeNull();
    // A neutral ending line announces only that the conversation ended.
    expect(element(document.body, ".coding-conv__ended").textContent).toBe("Ended");
    expect(document.body.querySelector(".coding-conv__live")).toBeNull();
  });

  it("never uses the command line, path, or session id as the title", async () => {
    setup(() =>
      snapshot({
        session_id: "session-1",
        label: undefined,
        command: "dsh --profile headless --session-id session-1",
        cwd: "/workspace/neha/ui",
        conversation: conversation({ agent_session_id: "session-abc" }),
      }),
    );
    await waitFor(() => expect(document.body.querySelector(".coding-conv__prompt")).toBeTruthy());
    expect(element(document.body, ".coding-conv__title").textContent).toBe("Coding chat");
    expect(document.body.textContent).not.toContain("dsh --profile headless");

    cleanup();
    setup(
      () =>
        snapshot({
          label: undefined,
          command: "dsh --profile headless --session-id session-1",
        }),
      {
        seed: {
          session_id: "session-1",
          computer: "p1",
          bot: "b1",
          status: "running",
          pty: true,
          can_inspect: true,
          can_stop: true,
          label: "Seed work",
          command: "dsh --profile headless",
        },
      },
    );
    await waitFor(() => expect(document.body.querySelector(".coding-conv__prompt")).toBeTruthy());
    expect(element(document.body, ".coding-conv__title").textContent).toBe("Seed work");

    cleanup();
    setup(
      () =>
        snapshot({
          label: undefined,
          command: "dsh --profile headless --session-id session-1",
        }),
      {
        seed: {
          session_id: "session-1",
          computer: "p1",
          bot: "b1",
          status: "running",
          pty: true,
          can_inspect: true,
          can_stop: true,
          command: "dsh --profile headless",
        },
      },
    );
    await waitFor(() => expect(document.body.querySelector(".coding-conv__prompt")).toBeTruthy());
    expect(element(document.body, ".coding-conv__title").textContent).toBe("Coding chat");
  });

  it("prefers the resolved title prop over the snapshot label", async () => {
    setup(() => snapshot(), { title: "Resolved work" });
    await waitFor(() => expect(document.body.querySelector(".coding-conv__prompt")).toBeTruthy());
    expect(element(document.body, ".coding-conv__title").textContent).toBe("Resolved work");
  });

  it("shows the Bot with the tool in the subline only when the Bot is known", async () => {
    setup(() => snapshot(), { botName: "Neha Dev" });
    await waitFor(() => expect(document.body.querySelector(".coding-conv__prompt")).toBeTruthy());
    expect(element(document.body, ".coding-conv__subtitle").textContent).toBe(
      "Neha Dev with dsh · Read-only",
    );
    cleanup();

    setup(() =>
      snapshot({ conversation: conversation({ tool: "codex", resume_cmd: "codex resume s" }) }),
    );
    await waitFor(() => expect(document.body.querySelector(".coding-conv__prompt")).toBeTruthy());
    expect(element(document.body, ".coding-conv__subtitle").textContent).toBe("Codex · Read-only");
  });

  it("keeps the safe session handle out of the header and inside the info popover", async () => {
    setup(() =>
      snapshot({
        cwd: "/elsewhere/recorded",
        conversation: conversation({ cwd: "/workspace/neha/scrubbed" }),
      }),
    );
    await waitFor(() => expect(document.body.querySelector(".coding-conv__prompt")).toBeTruthy());
    const header = element(document.body, ".dialog__head");
    expect(header.textContent).not.toContain("elsewhere");
    expect(header.textContent).not.toContain("session-abc");
    const info = await openInfo();
    expect(element<HTMLElement>(info, ".coding-conv__copy").getAttribute("aria-label")).toBe(
      "Copy session ID",
    );
    expect(element(document.body, ".coding-conv__info-code").textContent).toBe("session-abc");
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

  it("keeps expanded turns mounted as replies stream, but not when history shifts", async () => {
    vi.useFakeTimers();
    const prompt = "A long instruction.\n".repeat(20);
    let truncated = false;
    let replies = ["Working."];
    const { view } = setup(() => {
      const previous = turn({ prompt, replies: ["Earlier."] });
      const live = turn({ process_session_id: "session-2", status: "running", prompt, replies });
      return runningSnapshot({
        conversation: conversation({
          status: "running",
          truncated,
          turns: truncated ? [live] : [previous, live],
        }),
      });
    });
    const body = within(document.body);
    try {
      await vi.advanceTimersByTimeAsync(0);
      const buttons = body.getAllByRole("button", { name: "Show full instruction" });
      expect(buttons).toHaveLength(2);
      for (const button of buttons) fireEvent.click(button);
      const earlier = body.getByText("Earlier.");
      replies = ["Working.", "Streamed reply."];
      await vi.advanceTimersByTimeAsync(2_500);
      expect(body.getByText("Streamed reply.")).toBeTruthy();
      expect(body.getByText("Earlier.")).toBe(earlier);
      const expanded = body.getAllByRole("button", { name: "Collapse" });
      expect(expanded[0]).toBe(buttons[0]);
      expect(expanded[1]).toBe(buttons[1]);

      truncated = true;
      await vi.advanceTimersByTimeAsync(2_500);
      expect(body.queryByText("Earlier.")).toBeNull();
      expect(
        body.getByRole("button", { name: "Show full instruction" }).getAttribute("aria-expanded"),
      ).toBe("false");
    } finally {
      view.unmount();
      vi.useRealTimers();
    }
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
    // A turn without its own label names the started task, never borrowing the
    // opened target's title.
    expect(started).toContain("Started this task");
    expect(started).not.toContain("Fix the image preview");
    expect(h.view.baseElement.querySelector(".coding-conv__bubble")).toBeNull();
  });

  it("localizes the whole view in Chinese", async () => {
    setLocale("zh-CN");
    const h = setup(() =>
      snapshot({
        conversation: conversation({
          status: "running",
          turns: [turn({ status: "running", replies: [] })],
        }),
        status: "running",
        can_stop: true,
        exit_code: undefined,
      }),
    );
    await waitFor(() => expect(runningLineText()).toContain("运行中"));
    expect(runningLineText()).not.toContain("正在读取文件");
    expect(element(h.view.baseElement, ".coding-conv__subtitle").textContent).toContain("只读");
    expect(document.body.querySelector(".coding-conv__foot-text")).toBeNull();
    const info = await openInfo();
    expect(element(info, ".coding-conv__info-title").textContent).toBe("对话信息");
    expect(infoRowValue(info, "状态")).toBe("进行中");
  });
});

describe("CodingConversationView neutral ending", () => {
  it("renders completed, failed, and stopped endings with the same neutral status", async () => {
    for (const status of ["completed", "failed", "stopped"] as const) {
      cleanup();
      const h = setup(() =>
        snapshot({
          conversation: conversation({
            status,
            turns: [
              turn({
                status,
                replies: ["The real reply stays."],
                error: "The change was refused.",
                exit_code: status === "failed" ? 2 : 0,
              }),
            ],
          }),
        }),
      );
      await waitFor(() => expect(document.body.querySelector(".coding-conv__prompt")).toBeTruthy());
      expect(element(document.body, ".coding-conv__ended").textContent).toBe("Ended");
      expect(document.body.querySelector(".coding-conv__turn-error")).toBeNull();
      expect(document.body.querySelector('[role="alert"]')).toBeNull();
      expect(document.body.querySelector(".run-status-mark--failed")).toBeNull();
      expect(document.body.querySelector(".run-status-mark--cancelled")).toBeNull();
      expect(document.body.querySelector(".run-status-mark--succeeded")).toBeNull();
      expect(document.body.querySelector(".coding-conv__live")).toBeNull();
      expect(document.body.textContent).toContain("The real reply stays.");
      expect(document.body.textContent).not.toContain("The change was refused.");
      expect(document.body.textContent).not.toContain("Failed");
      expect(document.body.textContent).not.toContain("Stopped");
      expect(document.body.textContent).not.toContain("Completed");
      expect(h.onClose).not.toHaveBeenCalled();
      // The neutral status region only names the ending.
      const ended = element(document.body, ".coding-conv__ended");
      expect(ended.getAttribute("role")).toBe("status");
      expect(ended.textContent).toBe("Ended");
    }
  });

  it("shows an ended duration only from trusted turn times", async () => {
    setup(() =>
      snapshot({
        conversation: conversation({
          turns: [turn({ started_at: AT, ended_at: "2026-05-01T09:03:21.000Z" })],
        }),
      }),
    );
    await waitFor(() => expect(document.body.querySelector(".coding-conv__ended")).toBeTruthy());
    expect(element(document.body, ".coding-conv__ended").textContent).toBe("Ended · 3 min");
    cleanup();

    setup(() =>
      snapshot({
        conversation: conversation({
          turns: [turn({ started_at: AT, ended_at: "2026-05-01T08:55:00.000Z" })],
        }),
      }),
    );
    await waitFor(() => expect(document.body.querySelector(".coding-conv__ended")).toBeTruthy());
    expect(element(document.body, ".coding-conv__ended").textContent).toBe("Ended");
    cleanup();

    setup(() =>
      snapshot({
        conversation: conversation({ turns: [turn({ started_at: AT, ended_at: undefined })] }),
      }),
    );
    await waitFor(() => expect(document.body.querySelector(".coding-conv__ended")).toBeTruthy());
    expect(element(document.body, ".coding-conv__ended").textContent).toBe("Ended");
    cleanup();

    setLocale("zh-CN");
    setup(() =>
      snapshot({
        conversation: conversation({
          turns: [turn({ started_at: AT, ended_at: "2026-05-01T09:03:21.000Z" })],
        }),
      }),
    );
    await waitFor(() =>
      expect(within(document.body).getByText("已结束 · 用时 3 分钟")).toBeTruthy(),
    );
    setLocale("en-US");
  });

  it("measures the duration of the target turn, or the last turn when it is absent", async () => {
    setup(
      () =>
        snapshot({
          session_id: "session-2",
          conversation: conversation({
            turns: [
              turn({
                process_session_id: "session-2",
                started_at: AT,
                ended_at: FIVE_MINUTES_LATER,
              }),
              turn({
                process_session_id: "session-3",
                started_at: "2026-05-01T09:10:00.000Z",
                ended_at: "2026-05-01T09:30:00.000Z",
              }),
            ],
          }),
        }),
      { sessionId: "session-2" },
    );
    await waitFor(() => expect(document.body.querySelector(".coding-conv__ended")).toBeTruthy());
    expect(element(document.body, ".coding-conv__ended").textContent).toBe("Ended · 5 min");
    cleanup();

    setup(
      () =>
        snapshot({
          session_id: "session-missing",
          conversation: conversation({
            turns: [
              turn({
                process_session_id: "session-2",
                started_at: AT,
                ended_at: FIVE_MINUTES_LATER,
              }),
              turn({
                process_session_id: "session-3",
                started_at: "2026-05-01T09:10:00.000Z",
                ended_at: "2026-05-01T09:30:00.000Z",
              }),
            ],
          }),
        }),
      { sessionId: "session-missing" },
    );
    await waitFor(() => expect(document.body.querySelector(".coding-conv__ended")).toBeTruthy());
    expect(element(document.body, ".coding-conv__ended").textContent).toBe("Ended · 20 min");
  });

  it("renders one running line with elapsed time while running, then a neutral ending line", async () => {
    vi.useFakeTimers({ now: new Date(AT) });
    let current = runningSnapshot({
      conversation: conversation({
        status: "running",
        turns: [
          turn({
            process_session_id: "session-1",
            status: "completed",
            replies: ["Earlier reply."],
          }),
          turn({
            process_session_id: "session-2",
            status: "running",
            replies: [],
          }),
        ],
      }),
    });
    const question = snapshot({
      session_id: "session-1",
      conversation: conversation({ turns: [turn()] }),
    });
    void question;
    const { calls, command, commands } = makeCommands(() => current);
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
      expect(within(view.baseElement).getByText("Running").getAttribute("role")).toBe("status");
      expect(runningLineText()).toBe("Running · 0s");
      expect(document.body.querySelector(".coding-conv__ended")).toBeNull();
      expect(inspectCalls(calls)).toHaveLength(1);

      current = snapshot({
        conversation: conversation({
          status: "completed",
          turns: [turn({ status: "completed", replies: ["Done."] })],
        }),
      });
      await vi.advanceTimersByTimeAsync(2_500);
      expect(within(document.body).queryByText("Running")).toBeNull();
      expect(element(document.body, ".coding-conv__ended").textContent).toBe("Ended");
      expect(document.body.textContent).toContain("Done.");

      // A finished process no longer asks the Space anything on a timer.
      const reads = command.mock.calls.length;
      await vi.advanceTimersByTimeAsync(10_000);
      expect(command).toHaveBeenCalledTimes(reads);
    } finally {
      view.unmount();
      vi.useRealTimers();
    }
  });

  it("waits for a slow answer instead of piling reads on top of it", async () => {
    vi.useFakeTimers();
    let slow = false;
    let release: (() => void) | undefined;
    const polling = runningSnapshot({
      conversation: conversation({
        status: "running",
        turns: [turn({ status: "running", replies: ["Working."] })],
      }),
    });
    const delivered = runningSnapshot({
      conversation: conversation({
        status: "running",
        turns: [turn({ status: "running", replies: ["Slow answer."] })],
      }),
    });
    const command = vi.fn(async (name: string) => {
      if (name !== "background_process_inspect") throw new Error(`unexpected ${name}`);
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

  it("waits quietly for the first reply instead of calling it empty", async () => {
    const h = setup(() =>
      snapshot({
        status: "running",
        can_stop: true,
        exit_code: undefined,
        conversation: conversation({ status: "running", turns: [] }),
      }),
    );
    await waitFor(() => expect(runningLineText()).toBe("Running"));
    expect(within(h.view.baseElement).queryByText("No messages recorded")).toBeNull();
  });

  it("revalidates on a wake after the conversation ended, without a poll timer", async () => {
    vi.useFakeTimers();
    let current = snapshot();
    const { calls, commands } = makeCommands(() => current);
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
      expect(view.baseElement.textContent).toContain("The root cause was the missing");
      expect(inspectCalls(calls)).toHaveLength(1);

      await vi.advanceTimersByTimeAsync(10_000);
      expect(inspectCalls(calls)).toHaveLength(1);

      // The end does not strand the view: a reconnect wake (empty Computer)
      // revalidates it, while another Computer's wake is left alone.
      current = snapshot({
        conversation: conversation({
          turns: [turn({ replies: ["A later reply."] })],
        }),
      });
      waitFor(() => expect(commands.onBackgroundProcessesChanged).toBeTruthy());
      await vi.advanceTimersByTimeAsync(0);
      commands.onBackgroundProcessesChanged?.("p1");
      await vi.advanceTimersByTimeAsync(0);
      expect(inspectCalls(calls)).toHaveLength(2);
      expect(view.baseElement.textContent).toContain("A later reply.");

      commands.onBackgroundProcessesChanged?.("");
      await vi.advanceTimersByTimeAsync(0);
      expect(inspectCalls(calls)).toHaveLength(3);
      commands.onBackgroundProcessesChanged?.("other");
      await vi.advanceTimersByTimeAsync(0);
      expect(inspectCalls(calls)).toHaveLength(3);
    } finally {
      view.unmount();
      vi.useRealTimers();
    }
  });
});

describe("CodingConversationView transcript states", () => {
  it("shows the neutral empty note only when there is no prompt or reply", async () => {
    const cases = [
      {
        name: "no text at all",
        snapshot: snapshot({
          conversation: conversation({
            turns: [turn({ prompt: undefined, replies: undefined })],
          }),
        }),
        expectNote: true,
        expectPrompt: false,
        expectReply: false,
      },
      {
        name: "prompt only",
        snapshot: snapshot({
          conversation: conversation({ turns: [turn({ prompt: "Only an input.", replies: [] })] }),
        }),
        expectNote: false,
        expectPrompt: true,
        expectReply: false,
      },
      {
        name: "reply only",
        snapshot: snapshot({
          conversation: conversation({
            turns: [turn({ prompt: undefined, replies: ["Only a reply."] })],
          }),
        }),
        expectNote: false,
        expectPrompt: false,
        expectReply: true,
      },
    ] as const;
    for (const sample of cases) {
      cleanup();
      setup(() => sample.snapshot);
      await waitFor(() => expect(document.body.querySelector(".coding-conv__ended")).toBeTruthy());
      const note = document.body.querySelector(".coding-conv__quiet");
      if (sample.expectNote) {
        expect(note?.textContent, sample.name).toBe("No messages recorded");
      } else {
        expect(note, sample.name).toBeNull();
      }
      expect(document.body.querySelector(".coding-conv__prompt") !== null, sample.name).toBe(
        sample.expectPrompt,
      );
      expect(document.body.querySelector(".coding-conv__reply") !== null, sample.name).toBe(
        sample.expectReply,
      );
    }
  });

  it("keeps the transcript and input when a running turn has no replies yet", async () => {
    const recent = new Date(Date.now() - 15_000).toISOString();
    setup(() =>
      snapshot({
        status: "running",
        can_stop: true,
        exit_code: undefined,
        conversation: conversation({
          status: "running",
          turns: [turn({ status: "running", replies: [], started_at: recent })],
        }),
      }),
    );
    await waitFor(() => expect(runningLineText()).toBe("Running · 15s"));
    expect(within(document.body).queryByText("No messages recorded")).toBeNull();
    expect(
      within(document.body).getByText("Fix the broken image preview after a paste."),
    ).toBeTruthy();
  });

  it("says when earlier turns were trimmed", async () => {
    setup(() => snapshot({ conversation: conversation({ truncated: true }) }));
    await waitFor(() =>
      expect(element(document.body, ".coding-conv__trimmed").textContent).toBe(
        "Earlier messages were trimmed to keep the view compact.",
      ),
    );
  });

  it("renders two turns in order with a quiet timestamp between long gaps", async () => {
    setup(() =>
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
    await waitFor(() => expect(document.body.querySelector(".coding-conv__time-sep")).toBeTruthy());
    const turns = document.body.querySelectorAll(".coding-conv__turn");
    expect(turns).toHaveLength(2);
    expect(turns[0]?.textContent).toContain("First instruction");
    expect(turns[1]?.textContent).toContain("Second instruction");
    expect(element(document.body, ".coding-conv__time-sep").textContent).toBeTruthy();
  });

  it("omits the timestamp between turns a few minutes apart", async () => {
    setup(() =>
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
      expect(document.body.querySelectorAll(".coding-conv__turn")).toHaveLength(2),
    );
    expect(document.body.querySelector(".coding-conv__time-sep")).toBeNull();
  });

  it("shows the loading state before the first answer", async () => {
    let resolve: (() => void) | undefined;
    const { commands } = makeCommands(async () => {
      await new Promise<void>((done) => {
        resolve = done;
      });
      return snapshot();
    });
    const view = render(() => (
      <CodingConversationView
        computer="p1"
        sessionId="session-1"
        commands={commands}
        onClose={vi.fn()}
      />
    ));
    await waitFor(() => expect(document.body.querySelector(".loading-state")).toBeTruthy());
    expect(document.body.textContent).toContain("Loading…");
    resolve?.();
    await waitFor(() => expect(document.body.querySelector(".coding-conv__prompt")).toBeTruthy());
    view.unmount();
  });
});

describe("CodingConversationView honest states", () => {
  async function waitForEndedLine(): Promise<HTMLElement> {
    return waitFor(() => {
      const ended = [...document.body.querySelectorAll<HTMLElement>('[role="status"]')].find(
        (element) =>
          element.textContent?.startsWith("Ended") === true ||
          element.textContent?.startsWith("已结束") === true,
      );
      if (ended === undefined) throw new Error("the ended line did not appear");
      return ended;
    });
  }

  function activeRunning(overrides: Partial<Turn> = {}): Snapshot {
    return runningSnapshot({
      conversation: conversation({
        status: "running",
        turns: [
          turn({
            status: "running",
            replies: [],
            started_at: atOffset(-120_000),
            ...overrides,
          }),
        ],
      }),
    });
  }

  it("renders only Running and the real elapsed time in both languages", async () => {
    vi.useFakeTimers({ now: new Date(NOW) });
    try {
      const cases: { name: string; overrides: Partial<Turn>; expected: string }[] = [
        {
          name: "seconds",
          overrides: { started_at: atOffset(-15_000) },
          expected: "Running · 15s",
        },
        {
          name: "one minute",
          overrides: { started_at: atOffset(-60_000) },
          expected: "Running · 1 min",
        },
        {
          name: "two minutes",
          overrides: { started_at: atOffset(-120_000) },
          expected: "Running · 2 min",
        },
        {
          name: "hours",
          overrides: { started_at: atOffset(-7_200_000) },
          expected: "Running · 2 hr",
        },
      ];
      for (const sample of cases) {
        setup(() => activeRunning(sample.overrides));
        await vi.advanceTimersByTimeAsync(0);
        const stream = within(document.body).getByRole("region", { name: "Coding chat" });
        expect(runningLineText(), sample.name).toBe(sample.expected);
        expect(stream.textContent, sample.name).not.toMatch(
          /Reading files|Editing files|Running a command|Searching|Working…|Waiting for a reply|steps|active just now|live chat unavailable|No live output/,
        );
        cleanup();
      }

      setup(() => activeRunning({ started_at: undefined }));
      await vi.advanceTimersByTimeAsync(0);
      expect(runningLineText()).toBe("Running");
      cleanup();

      setLocale("zh-CN");
      setup(() => activeRunning({ started_at: atOffset(-120_000) }));
      await vi.advanceTimersByTimeAsync(0);
      expect(runningLineText()).toBe("运行中 · 已运行 2 分钟");
      setLocale("en-US");
    } finally {
      vi.useRealTimers();
    }
  });

  it("keeps the running line independent of live-replies visibility and replies", async () => {
    vi.useFakeTimers({ now: new Date(NOW) });
    try {
      setup(() =>
        activeRunning({
          replies: ["Streamed reply."],
          live_replies_unavailable: true,
          started_at: atOffset(-120_000),
        }),
      );
      await vi.advanceTimersByTimeAsync(0);
      expect(runningLineText()).toBe("Running · 2 min");
      expect(absenceMarker()).toBeNull();
      cleanup();
    } finally {
      vi.useRealTimers();
    }
  });

  it("ticks the local clock without replacing the status node or stealing focus", async () => {
    vi.useFakeTimers({ now: new Date(NOW) });
    try {
      const prompt = Array.from({ length: 20 }, (_, index) => `line ${index + 1}`).join("\n");
      setup(() =>
        activeRunning({
          prompt,
          started_at: atOffset(-59_000),
        }),
      );
      await vi.advanceTimersByTimeAsync(0);
      const stream = within(document.body).getByRole("region", { name: "Coding chat" });
      expect(stream.textContent).toContain("Running · 59s");
      const status = within(document.body).getByText("Running");
      expect(status.getAttribute("role")).toBe("status");
      const fold = within(document.body).getByRole("button", { name: "Show full instruction" });
      fold.focus();
      expect(document.activeElement).toBe(fold);

      await vi.advanceTimersByTimeAsync(15_000);
      expect(within(document.body).getByText("Running")).toBe(status);
      expect(status.getAttribute("role")).toBe("status");
      expect(document.activeElement).toBe(fold);
      expect(stream.textContent).toContain("Running · 1 min");
    } finally {
      vi.useRealTimers();
    }
  });

  it("refreshes the elapsed duration every 15 seconds and on visibility and foreground", async () => {
    vi.useFakeTimers({ now: new Date(NOW) });
    const visibility = vi.spyOn(document, "visibilityState", "get").mockReturnValue("visible");
    try {
      setup(() => activeRunning({ started_at: atOffset(0) }));
      await vi.advanceTimersByTimeAsync(0);
      const live = () => runningLineText();
      expect(live()).toBe("Running · 0s");

      await vi.advanceTimersByTimeAsync(15_000);
      expect(live()).toBe("Running · 15s");

      visibility.mockReturnValue("hidden");
      document.dispatchEvent(new Event("visibilitychange"));
      await vi.advanceTimersByTimeAsync(60_000);
      expect(live()).toBe("Running · 15s");

      visibility.mockReturnValue("visible");
      document.dispatchEvent(new Event("visibilitychange"));
      await vi.advanceTimersByTimeAsync(0);
      expect(live()).toBe("Running · 1 min");

      visibility.mockReturnValue("hidden");
      document.dispatchEvent(new Event("visibilitychange"));
      await vi.advanceTimersByTimeAsync(60_000);
      expect(live()).toBe("Running · 1 min");

      visibility.mockReturnValue("visible");
      window.dispatchEvent(new Event("focus"));
      await vi.advanceTimersByTimeAsync(0);
      expect(live()).toBe("Running · 2 min");
    } finally {
      vi.restoreAllMocks();
      vi.useRealTimers();
    }
  });

  it("removes the running line and timer when the process exited even if the turn still says running", async () => {
    vi.useFakeTimers({ now: new Date(NOW) });
    try {
      const h = setup(() =>
        snapshot({
          status: "exited",
          conversation: conversation({
            status: "running",
            turns: [
              turn({
                status: "running",
                replies: ["Partial."],
                live_replies_unavailable: true,
                started_at: atOffset(-15_000),
              }),
            ],
          }),
        }),
      );
      await vi.advanceTimersByTimeAsync(0);
      const stream = within(document.body).getByRole("region", { name: "Coding chat" });
      expect(within(document.body).queryByText("Running")).toBeNull();
      expect(stream.textContent).not.toContain("Running ·");
      expect(absenceMarker()).toBeNull();
      expect(within(document.body).getByText("Ended").getAttribute("role")).toBe("status");
      expect(inspectCalls(h.calls)).toHaveLength(1);
      await vi.advanceTimersByTimeAsync(10_000);
      expect(inspectCalls(h.calls)).toHaveLength(1);
    } finally {
      vi.useRealTimers();
    }
  });

  it("shows No reply recorded when the process exited even if the turn still says running", async () => {
    vi.useFakeTimers({ now: new Date(NOW) });
    try {
      setup(() =>
        snapshot({
          status: "exited",
          conversation: conversation({
            status: "running",
            turns: [
              turn({
                status: "running",
                replies: [],
                live_replies_unavailable: true,
                started_at: atOffset(-15_000),
              }),
            ],
          }),
        }),
      );
      await vi.advanceTimersByTimeAsync(0);
      const stream = within(document.body).getByRole("region", { name: "Coding chat" });
      expect(within(document.body).queryByText("Running")).toBeNull();
      expect(stream.textContent).not.toContain("Running ·");
      const absence = absenceMarker();
      if (absence === null) throw new Error("no absence marker");
      expect(absence.getAttribute("role")).toBe("status");
      expect(absence.textContent).toBe("No reply recorded");
      expect(absence.querySelector("use")).toBeNull();
      expect(within(document.body).getByText("Ended").getAttribute("role")).toBe("status");
    } finally {
      vi.useRealTimers();
    }
  });

  it("uses only the active turn's start time for the running line", async () => {
    vi.useFakeTimers({ now: new Date(NOW) });
    try {
      setup(() =>
        snapshot({
          status: "running",
          can_stop: true,
          exit_code: undefined,
          conversation: conversation({
            status: "running",
            turns: [
              turn({
                process_session_id: "session-0",
                status: "completed",
                prompt: "Earlier",
                replies: ["Earlier reply."],
                started_at: atOffset(-600_000),
              }),
              turn({
                process_session_id: "session-1",
                status: "running",
                prompt: "Current",
                replies: [],
                started_at: atOffset(-15_000),
              }),
            ],
          }),
        }),
      );
      await vi.advanceTimersByTimeAsync(0);
      const status = within(document.body).getByText("Running");
      expect(status.getAttribute("role")).toBe("status");
      expect(status.parentElement?.textContent).toBe("Running · 15s");
      expect(status.parentElement?.textContent).not.toContain("10 min");
    } finally {
      vi.useRealTimers();
    }
  });

  it("shows the quiet empty state with a copy hint only for a real resume command", async () => {
    // dsh copies its session id; the empty state must not point at a resume command.
    setup(() =>
      snapshot({
        conversation: conversation({
          turns: [
            turn({
              prompt: undefined,
              replies: undefined,
              started_at: AT,
              ended_at: "2026-05-01T09:03:21.000Z",
            }),
          ],
        }),
      }),
    );
    await waitForEndedLine();
    expect(within(document.body).getByText("No messages recorded")).toBeTruthy();
    expect(within(document.body).queryByText("Copy the resume command from “…”")).toBeNull();
    expect(
      within(document.body)
        .getByText("No messages recorded")
        .classList.contains("coding-conv__quiet--empty"),
    ).toBe(true);
    expect(within(document.body).getByText("Ended · 3 min").getAttribute("role")).toBe("status");
    expect(document.body.querySelectorAll("[data-turn]")).toHaveLength(0);
    expect(within(document.body).queryByRole("alert")).toBeNull();
    expect(within(document.body).queryByRole("button", { name: "Read again" })).toBeNull();
    const info = await openInfo();
    expect(within(info).getByRole("button", { name: "Copy session ID" })).toBeTruthy();
    cleanup();

    // A non-dsh resume command enables the hint.
    setup(() =>
      snapshot({
        conversation: conversation({
          tool: "pi",
          agent_session_id: undefined,
          resume_cmd: "pi --session session-pi",
          turns: [turn({ prompt: undefined, replies: undefined })],
        }),
      }),
    );
    await waitForEndedLine();
    expect(within(document.body).getByText("No messages recorded")).toBeTruthy();
    expect(within(document.body).getByText("Copy the resume command from “…”")).toBeTruthy();
    const piInfo = await openInfo();
    expect(within(piInfo).getByRole("button", { name: "Copy resume command" })).toBeTruthy();
    cleanup();

    setup(() =>
      snapshot({
        conversation: conversation({
          agent_session_id: undefined,
          resume_cmd: undefined,
          turns: [turn({ prompt: undefined, replies: undefined })],
        }),
      }),
    );
    await waitForEndedLine();
    expect(within(document.body).getByText("No messages recorded")).toBeTruthy();
    expect(within(document.body).queryByText("Copy the resume command from “…”")).toBeNull();
    const bareInfo = await openInfo();
    expect(within(bareInfo).queryByRole("button", { name: "Copy session ID" })).toBeNull();
    expect(within(bareInfo).queryByRole("button", { name: "Copy resume command" })).toBeNull();
  });

  it("renders the Chinese empty state and resume hint without phrase spans", async () => {
    setLocale("zh-CN");
    setup(() =>
      snapshot({
        conversation: conversation({
          tool: "pi",
          agent_session_id: undefined,
          resume_cmd: "pi --session session-pi",
          turns: [turn({ prompt: undefined, replies: undefined })],
        }),
      }),
    );
    await waitForEndedLine();
    const stream = within(document.body).getByRole("region", { name: "编程对话" });
    expect(stream.textContent).toContain("无对话记录");
    expect(stream.textContent).toContain("在「…」中复制恢复命令");
    expect(stream.textContent).not.toContain("这段对话的详细过程");
  });

  it("shows a dash and No reply recorded for an ended turn without replies", async () => {
    setup(() =>
      snapshot({
        conversation: conversation({
          turns: [
            turn({
              prompt: "Do the thing",
              replies: [],
              started_at: AT,
              ended_at: "2026-05-01T09:03:21.000Z",
            }),
          ],
        }),
      }),
    );
    await waitForEndedLine();
    expect(within(document.body).getByText("Do the thing")).toBeTruthy();
    const absence = absenceMarker();
    if (absence === null) throw new Error("no absence marker");
    expect(absence.getAttribute("role")).toBe("status");
    expect(absence.textContent).toBe("No reply recorded");
    const mark = element<HTMLElement>(absence, "[aria-hidden='true']");
    expect(mark.textContent).toBe("");
    expect(mark.querySelector("use")).toBeNull();
    const stream = within(document.body).getByRole("region", { name: "Coding chat" });
    expect(stream.textContent).not.toContain("dsh ·");
    expect(within(document.body).getByText("Ended · 3 min")).toBeTruthy();
    cleanup();

    vi.useFakeTimers({ now: new Date(NOW) });
    try {
      setup(() =>
        runningSnapshot({
          conversation: conversation({
            status: "running",
            turns: [
              turn({
                status: "running",
                prompt: "Do the thing",
                replies: [],
                started_at: atOffset(-15_000),
              }),
            ],
          }),
        }),
      );
      await vi.advanceTimersByTimeAsync(0);
      expect(absenceMarker()).toBeNull();
      expect(runningLineText()).toBe("Running · 15s");
    } finally {
      vi.useRealTimers();
    }
  });

  it("marks live replies unavailable only on the active running turn without replies", async () => {
    vi.useFakeTimers({ now: new Date(NOW) });
    try {
      setup(() =>
        activeRunning({
          live_replies_unavailable: true,
          replies: [],
          started_at: atOffset(-120_000),
        }),
      );
      await vi.advanceTimersByTimeAsync(0);
      const marker = absenceMarker();
      if (marker === null) throw new Error("no absence marker");
      expect(marker.getAttribute("role")).toBe("status");
      expect(marker.textContent).toBe("Live replies unavailable");
      const mark = element<HTMLElement>(marker, "[aria-hidden='true']");
      expect(mark.getAttribute("aria-hidden")).toBe("true");
      expect(mark.querySelector("use")?.getAttribute("href")).toContain("i-eye-off");
      expect(runningLineText()).toBe("Running · 2 min");
      cleanup();

      // A visible reply replaces the marker in place.
      setup(() =>
        activeRunning({
          live_replies_unavailable: true,
          replies: ["Now visible."],
          started_at: atOffset(-120_000),
        }),
      );
      await vi.advanceTimersByTimeAsync(0);
      expect(absenceMarker()).toBeNull();
      expect(within(document.body).getByText("Now visible.")).toBeTruthy();
      cleanup();

      // No evidence leaves the reply position blank.
      setup(() =>
        activeRunning({
          live_replies_unavailable: false,
          replies: [],
          started_at: atOffset(-120_000),
        }),
      );
      await vi.advanceTimersByTimeAsync(0);
      expect(absenceMarker()).toBeNull();
      cleanup();

      // An ended turn never borrows the running-only eye mark.
      setup(() =>
        snapshot({
          conversation: conversation({
            turns: [
              turn({
                status: "completed",
                replies: [],
                live_replies_unavailable: true,
              }),
            ],
          }),
        }),
      );
      await vi.advanceTimersByTimeAsync(0);
      const endedMarker = absenceMarker();
      if (endedMarker === null) throw new Error("no absence marker");
      expect(endedMarker.textContent).toBe("No reply recorded");
      expect(endedMarker.querySelector("use")).toBeNull();
      cleanup();
    } finally {
      vi.useRealTimers();
    }
  });

  it("never lets an earlier running turn borrow the live-replies-unavailable mark", async () => {
    vi.useFakeTimers({ now: new Date(NOW) });
    try {
      const earlier = turn({
        process_session_id: "session-0",
        status: "running",
        prompt: "Earlier",
        replies: [],
        live_replies_unavailable: true,
        started_at: atOffset(-120_000),
      });
      const current = (unavailable: boolean) =>
        turn({
          process_session_id: "session-1",
          status: "running",
          prompt: "Current",
          replies: [],
          live_replies_unavailable: unavailable,
          started_at: atOffset(-15_000),
        });
      setup(() =>
        runningSnapshot({
          conversation: conversation({
            status: "running",
            turns: [earlier, current(false)],
          }),
        }),
      );
      await vi.advanceTimersByTimeAsync(0);
      expect(absenceMarker()).toBeNull();
      cleanup();

      setup(() =>
        runningSnapshot({
          conversation: conversation({
            status: "running",
            turns: [earlier, current(true)],
          }),
        }),
      );
      await vi.advanceTimersByTimeAsync(0);
      expect(within(document.body).getAllByText("Live replies unavailable")).toHaveLength(1);
      const earlierTurn = document.body.querySelector('[data-turn="session-0"]');
      const activeTurn = document.body.querySelector('[data-turn="session-1"]');
      expect(earlierTurn?.textContent).not.toContain("Live replies unavailable");
      expect(activeTurn?.textContent).toContain("Live replies unavailable");
      cleanup();
    } finally {
      vi.useRealTimers();
    }
  });

  it("stamps each reply with its own recorded time or only the tool name", async () => {
    const firstAt = "2026-05-01T09:03:00.000Z";
    const secondAt = "2026-05-01T09:04:00.000Z";
    setup(() =>
      snapshot({
        conversation: conversation({
          turns: [
            turn({
              replies: ["First.", "Second.", "Third."],
              reply_times: [firstAt, null, secondAt],
            }),
          ],
        }),
      }),
    );
    await waitForEndedLine();
    const stream = within(document.body).getByRole("region", { name: "Coding chat" });
    const stamps = within(stream)
      .getAllByText(/^dsh(?: · .+)?$/)
      .map((node) => node.textContent);
    expect(stamps).toEqual([`dsh · ${timeOfDay(firstAt)}`, "dsh", `dsh · ${timeOfDay(secondAt)}`]);
    expect(document.body.textContent).toContain("First.");
    expect(document.body.textContent).toContain("Second.");
    expect(document.body.textContent).toContain("Third.");
  });

  it("never falls back to ended_at for reply stamps when reply_times are absent", async () => {
    setup(() =>
      snapshot({
        conversation: conversation({
          turns: [
            turn({
              replies: ["First.", "Second."],
              started_at: AT,
              ended_at: FIVE_MINUTES_LATER,
            }),
          ],
        }),
      }),
    );
    await waitForEndedLine();
    const stream = within(document.body).getByRole("region", { name: "Coding chat" });
    const stamps = within(stream)
      .getAllByText(/^dsh(?: · .+)?$/)
      .map((node) => node.textContent);
    expect(stamps).toEqual(["dsh", "dsh"]);
  });

  it("aligns reply times by index after filtering blank replies and drops mismatched times", async () => {
    const firstAt = "2026-05-01T09:03:00.000Z";
    const secondAt = "2026-05-01T09:04:00.000Z";
    const thirdAt = "2026-05-01T09:05:00.000Z";
    setup(() =>
      snapshot({
        conversation: conversation({
          turns: [
            turn({
              replies: ["", "  ", "Second."],
              reply_times: [firstAt, secondAt, thirdAt],
            }),
          ],
        }),
      }),
    );
    await waitForEndedLine();
    const stream = within(document.body).getByRole("region", { name: "Coding chat" });
    const stamps = within(stream)
      .getAllByText(/^dsh(?: · .+)?$/)
      .map((node) => node.textContent);
    expect(stamps).toEqual([`dsh · ${timeOfDay(thirdAt)}`]);
    expect(stream.textContent).toContain("Second.");
    cleanup();

    setup(() =>
      snapshot({
        conversation: conversation({
          turns: [
            turn({
              replies: ["First.", "Second."],
              reply_times: [firstAt],
            }),
          ],
        }),
      }),
    );
    await waitForEndedLine();
    const mismatched = within(document.body).getByRole("region", { name: "Coding chat" });
    const mismatchedStamps = within(mismatched)
      .getAllByText(/^dsh(?: · .+)?$/)
      .map((node) => node.textContent);
    expect(mismatchedStamps).toEqual(["dsh", "dsh"]);
  });

  it("shows an earlier turn's own label and no-reply note without downgrading the conversation", async () => {
    setup(() =>
      snapshot({
        session_id: "session-2",
        label: "Opened target",
        conversation: conversation({
          status: "completed",
          turns: [
            turn({
              process_session_id: "session-1",
              label: "Early question",
              prompt: undefined,
              replies: [],
              status: "completed",
              started_at: "2026-05-01T09:21:30.000Z",
              ended_at: "2026-05-01T09:22:00.000Z",
            }),
            turn({
              process_session_id: "session-2",
              label: "Later task",
              prompt: "Second instruction",
              replies: ["Second reply"],
              status: "completed",
              started_at: "2026-05-01T09:26:10.000Z",
              ended_at: "2026-05-01T09:29:29.000Z",
            }),
          ],
        }),
      }),
    );
    await waitForEndedLine();
    const stream = within(document.body).getByRole("region", { name: "Coding chat" });
    expect(stream.textContent).toContain("Early question");
    expect(stream.textContent).not.toContain("Opened target");
    const absence = absenceMarker();
    if (absence === null) throw new Error("no absence marker");
    expect(absence.getAttribute("role")).toBe("status");
    expect(absence.textContent).toBe("No reply recorded");
    expect(stream.textContent).toContain("Second instruction");
    expect(stream.textContent).toContain("Second reply");
    expect(within(stream).queryByText("No messages recorded")).toBeNull();
  });

  it("keeps one neutral note on an earlier failed turn without a reply", async () => {
    setup(() =>
      snapshot({
        conversation: conversation({
          turns: [
            turn({
              process_session_id: "session-1",
              prompt: "Failed attempt",
              replies: [],
              status: "failed",
              exit_code: 2,
              error: "The process exited with code 2",
              started_at: AT,
              ended_at: FIVE_MINUTES_LATER,
            }),
            turn({
              process_session_id: "session-2",
              prompt: "Second attempt",
              replies: ["Second reply."],
              started_at: NINE_MINUTES_LATER,
            }),
          ],
        }),
      }),
    );
    await waitForEndedLine();
    expect(within(document.body).getByText("The process exited with code 2.")).toBeTruthy();
    expect(within(document.body).queryByText("No reply recorded")).toBeNull();
  });

  it("rejects a pure shell-expression prompt without hiding natural language that contains code", async () => {
    setup(() =>
      snapshot({
        conversation: conversation({
          turns: [turn({ prompt: "$(cat $WS/file.txt)", replies: ["Real reply."] })],
        }),
      }),
    );
    await waitForEndedLine();
    const stream = within(document.body).getByRole("region", { name: "Coding chat" });
    expect(within(stream).queryByText("$(cat $WS/file.txt)")).toBeNull();
    expect(stream.textContent).toContain("Started this task");
    expect(stream.textContent).toContain("Real reply.");
    cleanup();

    const natural = "Please run $(cat $WS/file.txt) and fix it.";
    setup(() =>
      snapshot({
        conversation: conversation({
          turns: [turn({ prompt: natural, replies: ["Done."] })],
        }),
      }),
    );
    await waitForEndedLine();
    expect(within(document.body).getByText(natural)).toBeTruthy();
    cleanup();

    setup(() =>
      snapshot({
        conversation: conversation({
          agent_session_id: undefined,
          resume_cmd: undefined,
          turns: [turn({ prompt: "`cat file`", replies: [] })],
        }),
      }),
    );
    await waitForEndedLine();
    expect(within(document.body).queryByText("`cat file`")).toBeNull();
    expect(within(document.body).getByText("No messages recorded")).toBeTruthy();
    expect(within(document.body).queryByText("No reply recorded")).toBeNull();
    expect(document.body.querySelectorAll("[data-turn]")).toHaveLength(0);
  });

  it("shows the prompt source note only when a source file is known", async () => {
    setup(() =>
      snapshot({
        conversation: conversation({
          turns: [turn({ prompt: undefined, prompt_source: undefined, replies: ["Reply."] })],
        }),
      }),
    );
    await waitForEndedLine();
    expect(within(document.body).queryByText(/Instruction sent via file/)).toBeNull();
    cleanup();

    setup(() =>
      snapshot({
        conversation: conversation({
          turns: [turn({ prompt: undefined, prompt_source: "handoff.md", replies: ["Reply."] })],
        }),
      }),
    );
    await waitForEndedLine();
    const stream = within(document.body).getByRole("region", { name: "Coding chat" });
    expect(stream.textContent).toContain("Instruction sent via file (handoff.md)");
    const filenames = [...stream.querySelectorAll("span")]
      .filter((element) => element.classList.contains("coding-conv__filename"))
      .map((element) => element.textContent);
    expect(filenames).toEqual(["(handoff.md)"]);
  });

  it("preserves an open fold and focus when a same-turn refresh changes its label", async () => {
    vi.useFakeTimers({ now: new Date(NOW) });
    try {
      const prompt = Array.from({ length: 20 }, (_, index) => `line ${index + 1}`).join("\n");
      let label = "First label";
      setup(() =>
        activeRunning({
          prompt,
          label,
          started_at: atOffset(-15_000),
        }),
      );
      await vi.advanceTimersByTimeAsync(0);
      const fold = within(document.body).getByRole("button", { name: "Show full instruction" });
      fireEvent.click(fold);
      await vi.advanceTimersByTimeAsync(0);
      expect(fold.getAttribute("aria-expanded")).toBe("true");
      fold.focus();

      label = "Second label";
      await vi.advanceTimersByTimeAsync(2_500);
      const expanded = within(document.body).getByRole("button", { name: "Collapse" });
      expect(expanded).toBe(fold);
      expect(expanded.getAttribute("aria-expanded")).toBe("true");
      expect(document.activeElement).toBe(fold);
    } finally {
      vi.useRealTimers();
    }
  });
});

describe("CodingConversationView info popover", () => {
  it("shows verified facts and only the fields the host knows", async () => {
    setup(
      () =>
        snapshot({
          conversation: conversation({
            turns: [turn({ started_at: AT, ended_at: NINE_MINUTES_LATER })],
          }),
        }),
      { title: "Fix image preview", botName: "Neha Dev", computerName: "pluto" },
    );
    await waitFor(() => expect(document.body.querySelector(".coding-conv__prompt")).toBeTruthy());
    const info = await openInfo();
    await waitFor(() => expect(document.activeElement).toBe(info));
    expect(info.getAttribute("role")).toBe("dialog");
    expect(info.getAttribute("aria-label")).toBe("Chat info");
    expect(element(info, ".coding-conv__info-title").textContent).toBe("Chat info");
    expect(infoRowValue(info, "Work")).toBe("Fix image preview");
    expect(infoRowValue(info, "Bot")).toBe("Neha Dev");
    expect(infoRowValue(info, "Coding tool")).toBe("dsh");
    expect(infoRowValue(info, "Computer")).toBe("pluto");
    expect(infoRowValue(info, "Started")).toBe(dateTimeLabel(AT));
    expect(infoRowValue(info, "Status")).toBe("Ended");
    expect(infoRowValue(info, "Ended")).toBe(dateTimeLabel(NINE_MINUTES_LATER));
    expect(infoRowValue(info, "End reason")).toBeNull();
    cleanup();

    setup(() => snapshot(), { title: "Bare work" });
    await waitFor(() => expect(document.body.querySelector(".coding-conv__prompt")).toBeTruthy());
    const bare = await openInfo();
    expect(infoRowValue(bare, "Bot")).toBeNull();
    expect(infoRowValue(bare, "Computer")).toBeNull();
    expect(infoRowValue(bare, "Ended")).toBeNull();
    expect(infoRowValue(bare, "End reason")).toBeNull();
  });

  it("reveals verifiable end reasons only in the info popover", async () => {
    const cases = [
      {
        name: "manual stop",
        turn: turn({ status: "stopped", replies: ["Paused mid-way."] }),
        reason: "Stopped",
        hidden: "Stopped",
      },
      {
        name: "known mapped error",
        turn: turn({
          status: "failed",
          replies: [],
          error: "The run ended without a completion event",
        }),
        reason: "The agent ended without reporting a completed turn.",
        hidden: "The run ended without a completion event",
      },
      {
        name: "failed with exit code and unknown error",
        turn: turn({
          status: "failed",
          replies: [],
          exit_code: 2,
          error: "The change was refused.",
        }),
        reason: "The process exited with code 2.",
        hidden: "The change was refused.",
      },
      {
        name: "failed with no recorded reason",
        turn: turn({ status: "failed", replies: [] }),
        reason: null,
        hidden: "The run failed",
      },
    ] as const;
    for (const sample of cases) {
      cleanup();
      setup(() =>
        snapshot({
          conversation: conversation({
            status: sample.turn.status,
            turns: [sample.turn],
          }),
        }),
      );
      await waitFor(() => expect(document.body.querySelector(".coding-conv__ended")).toBeTruthy());
      expect(document.body.querySelector(".coding-conv__turn-error")).toBeNull();
      expect(document.body.querySelector('[role="alert"]')).toBeNull();
      expect(document.body.textContent).not.toContain(sample.hidden);
      const info = await openInfo();
      expect(infoRowValue(info, "End reason"), sample.name).toBe(sample.reason);
      if (sample.reason === null) {
        expect(info.textContent, sample.name).not.toContain(sample.hidden);
      }
    }
  });

  it("omits an untrusted end time and end reason from the info popover", async () => {
    setup(() =>
      snapshot({
        conversation: conversation({
          status: "failed",
          turns: [
            turn({
              status: "failed",
              started_at: AT,
              ended_at: "2026-05-01T08:55:00.000Z",
              error: "An unknown raw sentence.",
            }),
          ],
        }),
      }),
    );
    await waitFor(() => expect(document.body.querySelector(".coding-conv__ended")).toBeTruthy());
    const info = await openInfo();
    expect(infoRowValue(info, "Ended")).toBeNull();
    expect(infoRowValue(info, "End reason")).toBeNull();
    expect(info.textContent).not.toContain("An unknown raw sentence.");
  });

  it("maps every known failure sentence in the reader's language inside info", async () => {
    setLocale("zh-CN");
    const cases = [
      ["The run ended without a completion event", "没有收到完成事件就结束了。"],
      ["The agent was denied permission for an action", "该动作没有获得授权。"],
      ["The agent reported an error", "该智能体报告了错误。"],
      ["The run reported an error", "该智能体报告了错误。"],
      ["The run failed", "运行失败。"],
      ["The agent stopped: print_timeout", "该智能体已停止：print_timeout。"],
      ['The agent stopped with reason "error"', "该智能体因 error 停止。"],
      ['The agent ended with status "ERROR"', "该智能体以状态 ERROR 结束。"],
      ['The run ended with reason "cancelled"', "该智能体因 cancelled 结束。"],
      ["The agent did not report a successful status", "该智能体没有报告成功状态。"],
      ["The run ended without a reason", "该智能体没有给出原因就结束了。"],
      ["The process exited with code 1", "进程以退出码 1 结束。"],
    ] as const;
    for (const [raw, expected] of cases) {
      cleanup();
      setup(() =>
        snapshot({
          conversation: conversation({
            status: "failed",
            turns: [turn({ status: "failed", replies: [], error: raw })],
          }),
        }),
      );
      await waitFor(() => expect(document.body.querySelector(".coding-conv__ended")).toBeTruthy());
      const info = await openInfo();
      expect(infoRowValue(info, "结束原因"), raw).toBe(expected);
      expect(info.textContent, raw).not.toContain(raw);
    }
    // A reason the view does not know keeps the parser's own wording out of
    // the surface entirely.
    cleanup();
    setup(() =>
      snapshot({
        conversation: conversation({
          status: "failed",
          turns: [turn({ status: "failed", replies: [], error: "The change was refused." })],
        }),
      }),
    );
    await waitFor(() => expect(document.body.querySelector(".coding-conv__ended")).toBeTruthy());
    const unknown = await openInfo();
    expect(infoRowValue(unknown, "结束原因")).toBeNull();
    expect(unknown.textContent).not.toContain("The change was refused.");
  });

  it("offers safe copy only from verified conversation values", async () => {
    const writeText = vi.fn(async () => {});
    setClipboard(writeText);
    setup(() => snapshot());
    await waitFor(() => expect(document.body.querySelector(".coding-conv__prompt")).toBeTruthy());
    let info = await openInfo();
    let copy = element<HTMLButtonElement>(info, ".coding-conv__copy");
    expect(copy.getAttribute("aria-label")).toBe("Copy session ID");
    expect(copy.getAttribute("title")).toBeNull();
    expect(element(info, ".coding-conv__info-code").textContent).toBe("session-abc");
    fireEvent.click(copy);
    await waitFor(() => expect(writeText).toHaveBeenCalledWith("session-abc"));
    await waitFor(() => expect(copy.getAttribute("aria-label")).toBe("Copied"));
    cleanup();

    setClipboard(writeText);
    setup(() =>
      snapshot({
        conversation: conversation({ tool: "pi", resume_cmd: "pi --session session-pi" }),
      }),
    );
    await waitFor(() => expect(document.body.querySelector(".coding-conv__prompt")).toBeTruthy());
    info = await openInfo();
    copy = element<HTMLButtonElement>(info, ".coding-conv__copy");
    expect(copy.getAttribute("aria-label")).toBe("Copy resume command");
    expect(element(info, ".coding-conv__info-code").textContent).toBe("pi --session session-pi");
    fireEvent.click(copy);
    await waitFor(() => expect(writeText).toHaveBeenCalledWith("pi --session session-pi"));
    cleanup();

    // A failed copy reads through the button's own label, never silently.
    writeText.mockRejectedValueOnce(new Error("clipboard denied"));
    setClipboard(writeText);
    setup(() =>
      snapshot({
        conversation: conversation({
          agent_session_id: undefined,
          resume_cmd: undefined,
        }),
      }),
    );
    await waitFor(() => expect(document.body.querySelector(".coding-conv__prompt")).toBeTruthy());
    info = await openInfo();
    expect(info.querySelector(".coding-conv__copy")).toBeNull();
    cleanup();

    setClipboard(writeText);
    setup(() => snapshot());
    await waitFor(() => expect(document.body.querySelector(".coding-conv__prompt")).toBeTruthy());
    info = await openInfo();
    copy = element<HTMLButtonElement>(info, ".coding-conv__copy");
    writeText.mockRejectedValueOnce(new Error("clipboard denied"));
    fireEvent.click(copy);
    await waitFor(() => expect(copy.getAttribute("aria-label")).toBe("Copy failed"));
  });

  it("shows the stop item only for a running, stoppable snapshot", async () => {
    setup(() => runningSnapshot());
    await waitFor(() => expect(document.body.querySelector(".coding-conv__prompt")).toBeTruthy());
    let info = await openInfo();
    expect(element<HTMLButtonElement>(info, ".coding-conv__info-stop").textContent).toBe(
      "Stop this conversation",
    );
    cleanup();

    setup(() => runningSnapshot({ can_stop: false }));
    await waitFor(() => expect(document.body.querySelector(".coding-conv__prompt")).toBeTruthy());
    info = await openInfo();
    expect(info.querySelector(".coding-conv__info-stop")).toBeNull();
    cleanup();

    setup(() => snapshot({ can_stop: true }));
    await waitFor(() => expect(document.body.querySelector(".coding-conv__prompt")).toBeTruthy());
    info = await openInfo();
    expect(info.querySelector(".coding-conv__info-stop")).toBeNull();
  });

  it("closes info on Escape before the reader and returns focus to the trigger", async () => {
    setup(() => snapshot());
    await waitFor(() => expect(document.body.querySelector(".coding-conv__prompt")).toBeTruthy());
    await openInfo();
    pressEscape();
    await waitFor(() => expect(document.body.querySelector(".coding-conv__info")).toBeNull());
    expect(document.body.querySelector(".coding-conv")).not.toBeNull();
    await waitFor(() =>
      expect(document.activeElement).toBe(element(document.body, ".coding-conv__more")),
    );
    // The trigger toggles the popover as well.
    const info = await openInfo();
    expect(info).toBeTruthy();
    fireEvent.click(element<HTMLButtonElement>(document.body, ".coding-conv__more"));
    await waitFor(() => expect(document.body.querySelector(".coding-conv__info")).toBeNull());
  });
});

describe("CodingConversationView stop", () => {
  it("arms a named confirmation with Cancel focused on the left, and Escape only disarms", async () => {
    const h = setup(() => runningSnapshot());
    await waitFor(() => expect(document.body.querySelector(".coding-conv__prompt")).toBeTruthy());
    const confirm = await armStop();
    expect(element(confirm, ".coding-conv__stop-question").textContent).toBe(
      'Stop "Fix the image preview"?',
    );
    const { cancel, confirm: submit } = stopButtons(confirm);
    expect(cancel.textContent).toBe("Cancel");
    expect(submit.textContent).toBe("Stop process");
    await waitFor(() => expect(document.activeElement).toBe(cancel));
    expect(document.body.querySelector(".coding-conv__info")).toBeNull();
    expect(h.command).not.toHaveBeenCalledWith("background_process_stop", expect.anything());

    pressEscape();
    await waitFor(() =>
      expect(document.body.querySelector(".coding-conv__stop-confirm")).toBeNull(),
    );
    // The dialog is still open: Escape unwound the confirmation, not the view.
    expect(document.body.querySelector(".coding-conv")).not.toBeNull();
    expect(h.onClose).not.toHaveBeenCalled();
    await waitFor(() =>
      expect(document.activeElement).toBe(element(document.body, ".coding-conv__more")),
    );
  });

  it("stops exactly the confirmed process and waits for the authoritative read", async () => {
    let current = runningSnapshot();
    const h = setup((name) => {
      if (name === "background_process_stop") return { session_id: "session-1", stopped: true };
      return current;
    });
    await waitFor(() => expect(document.body.querySelector(".coding-conv__prompt")).toBeTruthy());
    await armStop();
    const { confirm: submit } = stopButtons(element(document.body, ".coding-conv__stop-confirm"));
    fireEvent.click(submit);
    await waitFor(() =>
      expect(h.command).toHaveBeenCalledWith("background_process_stop", {
        computer: "p1",
        session_id: "session-1",
      }),
    );
    await waitFor(() => expect(h.onChanged).toHaveBeenCalled());
    await waitFor(() => expect(inspectCalls(h.calls).length).toBeGreaterThanOrEqual(2));
    // The request is not treated as exit: the snapshot still reports running.
    await waitFor(() =>
      expect(document.body.querySelector(".coding-conv__stop-confirm")).toBeNull(),
    );
    expect(document.body.querySelector(".coding-conv__live")).not.toBeNull();
    expect(document.body.querySelector(".coding-conv__ended")).toBeNull();

    // Only the next authoritative answer turns the view neutral.
    current = snapshot();
    await waitFor(() => expect(h.commands.onBackgroundProcessesChanged).toBeTruthy());
    h.commands.onBackgroundProcessesChanged?.("p1");
    await waitFor(() =>
      expect(element(document.body, ".coding-conv__ended").textContent).toBe("Ended"),
    );
    expect(document.body.querySelector(".coding-conv__live")).toBeNull();
    expect(
      h.command.mock.calls.filter(([name]) => name === "background_process_stop"),
    ).toHaveLength(1);
  });

  it("does not send a stop when the snapshot no longer matches the target", async () => {
    let current = runningSnapshot();
    const h = setup(() => current);
    await waitFor(() => expect(document.body.querySelector(".coding-conv__prompt")).toBeTruthy());
    await armStop();
    // A refresh delivers a row whose identity does not match the target this
    // reader shows: the confirmation must not stop another process.
    current = runningSnapshot({ session_id: "session-9", label: "Another process" });
    h.commands.onBackgroundProcessesChanged?.("p1");
    await waitFor(() =>
      expect(element(document.body, ".coding-conv__title").textContent).toBe("Another process"),
    );
    expect(document.body.querySelector(".coding-conv__stop-confirm")).not.toBeNull();
    const { confirm: submit } = stopButtons(element(document.body, ".coding-conv__stop-confirm"));
    fireEvent.click(submit);
    await waitFor(() =>
      expect(document.body.querySelector(".coding-conv__stop-confirm")).toBeNull(),
    );
    expect(h.command).not.toHaveBeenCalledWith("background_process_stop", expect.anything());
  });

  it("takes an armed stop away when the process ends on its own", async () => {
    let current = runningSnapshot();
    const h = setup(() => current);
    await waitFor(() => expect(document.body.querySelector(".coding-conv__prompt")).toBeTruthy());
    await armStop();
    current = snapshot();
    h.commands.onBackgroundProcessesChanged?.("p1");
    await waitFor(() =>
      expect(document.body.querySelector(".coding-conv__stop-confirm")).toBeNull(),
    );
    expect(document.body.querySelector(".coding-conv__stop-error")).toBeNull();
    expect(element(document.body, ".coding-conv__ended").textContent).toBe("Ended");
    expect(h.command).not.toHaveBeenCalledWith("background_process_stop", expect.anything());
  });

  it("keeps a failed stop retryable and states the operation error as an alert", async () => {
    const h = setup((name) => {
      if (name === "background_process_stop") throw new ProtocolError("unavailable", "offline");
      return runningSnapshot();
    });
    await waitFor(() => expect(document.body.querySelector(".coding-conv__prompt")).toBeTruthy());
    await armStop();
    const { confirm: submit } = stopButtons(element(document.body, ".coding-conv__stop-confirm"));
    fireEvent.click(submit);
    await waitFor(() =>
      expect(element(document.body, ".coding-conv__stop-error").textContent).toBe(
        "This process could not be stopped.",
      ),
    );
    expect(element(document.body, ".coding-conv__stop-error").getAttribute("role")).toBe("alert");
    expect(document.body.querySelector(".coding-conv__stop-confirm")).not.toBeNull();
    expect(document.body.querySelector(".coding-conv__ended")).toBeNull();
    fireEvent.click(stopButtons(element(document.body, ".coding-conv__stop-confirm")).cancel);
    await waitFor(() =>
      expect(document.body.querySelector(".coding-conv__stop-confirm")).toBeNull(),
    );
    expect(document.body.querySelector(".coding-conv__stop-error")).toBeNull();
    void h;
  });

  it("disarms before the host opens the switch directory", async () => {
    const onSwitchConversation = vi.fn();
    setup(() => runningSnapshot(), { onSwitchConversation });
    await waitFor(() => expect(document.body.querySelector(".coding-conv__prompt")).toBeTruthy());
    await armStop();
    fireEvent.click(element<HTMLButtonElement>(document.body, ".coding-conv__switch"));
    expect(onSwitchConversation).toHaveBeenCalledOnce();
    await waitFor(() =>
      expect(document.body.querySelector(".coding-conv__stop-confirm")).toBeNull(),
    );
  });

  it("clears confirmation, stop errors, and info when the target changes", async () => {
    const current = runningSnapshot();
    const h = setupReactive(
      (name, args) => {
        if (name === "background_process_stop") throw new ProtocolError("unavailable", "offline");
        if (args?.session_id === "session-1") return current;
        return snapshot({
          computer: "p2",
          session_id: "session-2",
          label: "Second work",
          conversation: conversation({ turns: [turn({ process_session_id: "session-2" })] }),
        });
      },
      { computer: "p1", sessionId: "session-1", positionKey: "conversation-a" },
    );
    await waitFor(() => expect(document.body.querySelector(".coding-conv__prompt")).toBeTruthy());
    await armStop();
    fireEvent.click(stopButtons(element(document.body, ".coding-conv__stop-confirm")).confirm);
    await waitFor(() =>
      expect(element(document.body, ".coding-conv__stop-error").textContent).toBe(
        "This process could not be stopped.",
      ),
    );
    await openInfo();
    expect(document.body.querySelector(".coding-conv__info")).not.toBeNull();

    h.setTarget({ computer: "p2", sessionId: "session-2", positionKey: "conversation-b" });
    await waitFor(() =>
      expect(element(document.body, ".coding-conv__title").textContent).toBe("Second work"),
    );
    expect(document.body.querySelector(".coding-conv__stop-confirm")).toBeNull();
    expect(document.body.querySelector(".coding-conv__stop-error")).toBeNull();
    expect(document.body.querySelector(".coding-conv__info")).toBeNull();
    expect(document.body.querySelector(".coding-conv__prompt")).not.toBeNull();
  });
});

describe("CodingConversationView footer and navigation", () => {
  it("renders the footer only for hosts that pass exit callbacks", async () => {
    setup(() => snapshot());
    await waitFor(() => expect(document.body.querySelector(".coding-conv__prompt")).toBeTruthy());
    expect(document.body.querySelector(".coding-conv__foot")).toBeNull();
    cleanup();

    const onSwitchConversation = vi.fn();
    setup(() => snapshot(), { onSwitchConversation });
    await waitFor(() => expect(document.body.querySelector(".coding-conv__prompt")).toBeTruthy());
    const switchButton = element<HTMLButtonElement>(document.body, ".coding-conv__switch");
    expect(switchButton.textContent).toBe("Switch conversation");
    expect(switchButton.querySelector("use")?.getAttribute("href")).toBe("/sprite.svg#i-swap");
    expect(document.body.querySelector(".coding-conv__return")).toBeNull();
    fireEvent.click(switchButton);
    expect(onSwitchConversation).toHaveBeenCalledOnce();
    cleanup();

    const onReturnToOrigin = vi.fn();
    setup(() => snapshot(), { onReturnToOrigin, returnLabel: "Back to the group" });
    await waitFor(() => expect(document.body.querySelector(".coding-conv__prompt")).toBeTruthy());
    const returnButton = element<HTMLButtonElement>(document.body, ".coding-conv__return");
    expect(returnButton.textContent).toBe("Back to the group");
    expect(returnButton.querySelector("use")?.getAttribute("href")).toBe("/sprite.svg#i-source");
    expect(document.body.querySelector(".coding-conv__switch")).toBeNull();
    fireEvent.click(returnButton);
    expect(onReturnToOrigin).toHaveBeenCalledOnce();
    cleanup();

    const onSwitchBoth = vi.fn();
    const onReturnBoth = vi.fn();
    setup(() => snapshot(), {
      onSwitchConversation: onSwitchBoth,
      onReturnToOrigin: onReturnBoth,
    });
    await waitFor(() => expect(document.body.querySelector(".coding-conv__prompt")).toBeTruthy());
    expect(element(document.body, ".coding-conv__return").textContent).toBe("Back to message");
    expect(element(document.body, ".coding-conv__switch").textContent).toBe("Switch conversation");
  });

  it("gives the entry control a coding glyph and plain words", () => {
    const onClick = vi.fn();
    const view = render(() => <ViewConversationButton onClick={onClick} />);
    const button = element<HTMLButtonElement>(view.container, "button");
    expect(button.textContent).toBe("Coding chat");
    expect(button.querySelector("use")?.getAttribute("href")).toBe("/sprite.svg#i-coding");
    fireEvent.click(button);
    expect(onClick).toHaveBeenCalledOnce();
    view.unmount();
  });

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

  it("unwinds Escape in LIFO order: info, then the stop confirmation, then the reader", async () => {
    const h = setup(() => runningSnapshot(), { hasParent: true });
    await waitFor(() => expect(document.body.querySelector(".coding-conv__prompt")).toBeTruthy());

    await openInfo();
    pressEscape();
    await waitFor(() => expect(document.body.querySelector(".coding-conv__info")).toBeNull());
    expect(document.body.querySelector(".coding-conv")).not.toBeNull();
    expect(h.onBack).not.toHaveBeenCalled();

    await armStop();
    pressEscape();
    await waitFor(() =>
      expect(document.body.querySelector(".coding-conv__stop-confirm")).toBeNull(),
    );
    expect(document.body.querySelector(".coding-conv")).not.toBeNull();
    expect(h.onBack).not.toHaveBeenCalled();

    pressEscape();
    await waitFor(() => expect(h.onBack).toHaveBeenCalledOnce());
    expect(h.onClose).not.toHaveBeenCalled();
  });

  it("closes the root reader on Escape once inner layers are gone", async () => {
    const h = setup(() => snapshot());
    await waitFor(() => expect(document.body.querySelector(".coding-conv__prompt")).toBeTruthy());
    await openInfo();
    pressEscape();
    await waitFor(() => expect(document.body.querySelector(".coding-conv__info")).toBeNull());
    expect(h.onClose).not.toHaveBeenCalled();
    pressEscape();
    await waitFor(() => expect(h.onClose).toHaveBeenCalledOnce());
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

  it("exits cleanly on Escape and Close without leaving an escape layer behind", async () => {
    const onClose = vi.fn();
    const view = render(() => {
      const [open, setOpen] = createSignal(true);
      return (
        <Show when={open()}>
          <CodingConversationView
            computer="p1"
            sessionId="session-1"
            commands={makeCommands(() => snapshot()).commands}
            onClose={() => {
              setOpen(false);
              onClose();
            }}
            hasParent
            onBack={() => setOpen(false)}
          />
        </Show>
      );
    });
    await waitFor(() => expect(document.body.querySelector(".coding-conv__prompt")).toBeTruthy());
    pressEscape();
    await waitFor(() => expect(document.body.querySelector(".coding-conv")).toBeNull());
    await waitFor(() => expect(shortcutLayerCount()).toBe(0));

    const second = render(() => {
      const [open, setOpen] = createSignal(true);
      return (
        <Show when={open()}>
          <CodingConversationView
            computer="p1"
            sessionId="session-1"
            commands={makeCommands(() => snapshot()).commands}
            onClose={() => {
              setOpen(false);
              onClose();
            }}
          />
        </Show>
      );
    });
    await waitFor(() => expect(document.body.querySelector(".coding-conv__prompt")).toBeTruthy());
    fireEvent.click(element<HTMLButtonElement>(document.body, ".dialog__close"));
    await waitFor(() => expect(document.body.querySelector(".coding-conv")).toBeNull());
    await waitFor(() => expect(shortcutLayerCount()).toBe(0));
    view.unmount();
    second.unmount();
  });
});

describe("CodingConversationView reading position", () => {
  function streaming(snapshotValue: Snapshot) {
    const { commands } = makeCommands(() => snapshotValue);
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
    const { view, top } = streaming(runningSnapshot());
    await waitFor(() =>
      expect(view.baseElement.querySelector(".coding-conv__prompt")).toBeTruthy(),
    );
    await waitFor(() => expect(top()).toBe(1_000));
  });

  it("opens an ended conversation at the top without a jump pill", async () => {
    const { view, top } = streaming(snapshot());
    await waitFor(() =>
      expect(view.baseElement.querySelector(".coding-conv__prompt")).toBeTruthy(),
    );
    await waitFor(() => expect(document.body.querySelector(".coding-conv__ended")).toBeTruthy());
    expect(top()).toBe(0);
    expect(document.body.querySelector(".coding-conv__jump")).toBeNull();
  });

  it("yields the scrollbar to a reader who scrolls up, then returns them to the tail", async () => {
    const { view, stream, top } = streaming(runningSnapshot());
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

  it("does not yank a reader who scrolled up when new content arrives", async () => {
    let current = runningSnapshot({
      conversation: conversation({
        status: "running",
        turns: [turn({ status: "running", replies: ["First."] })],
      }),
    });
    const { commands } = makeCommands(() => current);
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
    await waitFor(() => expect(top).toBe(1_000));
    stream.scrollTop = 250;
    fireEvent.scroll(stream);
    await waitFor(() => expect(document.body.querySelector(".coding-conv__jump")).not.toBeNull());

    current = runningSnapshot({
      conversation: conversation({
        status: "running",
        turns: [turn({ status: "running", replies: ["First.", "Second."] })],
      }),
    });
    await waitFor(() => expect(commands.onBackgroundProcessesChanged).toBeTruthy());
    commands.onBackgroundProcessesChanged?.("p1");
    await waitFor(() => expect(document.body.textContent).toContain("Second."));
    expect(top).toBe(250);
    expect(document.body.querySelector(".coding-conv__jump")).not.toBeNull();
  });

  it("restores the remembered visible turn and offset when switching back", async () => {
    const tops: Record<string, number> = {
      "a-1": 0,
      "a-2": 200,
      "a-3": 400,
      "b-1": 0,
      "b-2": 150,
    };
    const originalRect = HTMLElement.prototype.getBoundingClientRect;
    HTMLElement.prototype.getBoundingClientRect = function (this: HTMLElement) {
      if (this.classList.contains("coding-conv__stream")) return domRect(0, 400, 600);
      if (this.dataset.turn !== undefined) {
        const streamElement = this.closest<HTMLElement>(".coding-conv__stream");
        const scrollTop = streamElement?.scrollTop ?? 0;
        const top = (tops[this.dataset.turn] ?? 0) - scrollTop;
        return domRect(top, 100, 500);
      }
      return originalRect.call(this);
    };
    const snapshotA = runningSnapshot({
      computer: "p1",
      session_id: "session-a",
      label: "Work A",
      conversation: conversation({
        status: "running",
        turns: [
          turn({ process_session_id: "a-1", prompt: "A1", replies: ["A1 reply"] }),
          turn({ process_session_id: "a-2", prompt: "A2", replies: ["A2 reply"] }),
          turn({ process_session_id: "a-3", prompt: "A3", replies: ["A3 reply"] }),
        ],
      }),
    });
    const snapshotB = snapshot({
      computer: "p1",
      session_id: "session-b",
      label: "Work B",
      conversation: conversation({
        status: "completed",
        turns: [
          turn({ process_session_id: "b-1", prompt: "B1", replies: ["B1 reply"] }),
          turn({ process_session_id: "b-2", prompt: "B2", replies: ["B2 reply"] }),
        ],
      }),
    });
    const currentA = snapshotA;
    const h = setupReactive(
      (_name, args) => (args?.session_id === "session-a" ? currentA : snapshotB),
      { computer: "p1", sessionId: "session-a", positionKey: "conv-a" },
    );
    try {
      const stream = element<HTMLElement>(h.view.baseElement, ".coding-conv__stream");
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
      await waitFor(() => expect(document.body.querySelector(".coding-conv__prompt")).toBeTruthy());
      // The running A opened at its tail; now the reader scrolls up to A2.
      await waitFor(() => expect(top).toBe(1_000));
      stream.scrollTop = 260;
      fireEvent.scroll(stream);
      await waitFor(() => expect(document.body.querySelector(".coding-conv__jump")).not.toBeNull());

      // Switch to B: B opens at its top, and A's reading position is kept.
      h.setTarget({ computer: "p1", sessionId: "session-b", positionKey: "conv-b" });
      await waitFor(() => expect(document.body.textContent).toContain("B1"));
      await waitFor(() => expect(top).toBe(0));
      stream.scrollTop = 80;
      fireEvent.scroll(stream);

      // Back to A: restore the turn and offset rather than jumping to A's tail
      // even though A is still running.
      h.setTarget({ computer: "p1", sessionId: "session-a", positionKey: "conv-a" });
      await waitFor(() => expect(document.body.textContent).toContain("A2"));
      await waitFor(() => expect(top).toBe(260));
      expect(document.body.querySelector(".coding-conv__live")).not.toBeNull();
      expect(document.body.querySelector(".coding-conv__jump")).not.toBeNull();
    } finally {
      HTMLElement.prototype.getBoundingClientRect = originalRect;
    }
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

describe("CodingConversationView failures", () => {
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
    expect(element(h.view.baseElement, ".coding-conv__error").getAttribute("role")).toBe("status");
    expect(h.view.baseElement.querySelector('[role="alert"]')).toBeNull();
    fireEvent.click(element<HTMLButtonElement>(h.view.baseElement, ".coding-conv__retry"));
    await waitFor(() =>
      expect(h.view.baseElement.querySelector(".coding-conv__prompt")).toBeTruthy(),
    );
  });

  it("hides a conversation whose redaction rules cannot be verified", async () => {
    const h = setup(
      () => {
        throw new ProtocolError("redaction_unavailable", "redaction rules are unavailable");
      },
      {
        title: "Secret work",
        botName: "Neha Dev",
        computerName: "pluto",
        seed: {
          session_id: "session-1",
          computer: "p1",
          bot: "b1",
          status: "running",
          pty: true,
          can_inspect: true,
          can_stop: true,
          label: "Seed secret",
        },
      },
    );
    await waitFor(() =>
      expect(element(h.view.baseElement, ".coding-conv__quiet").textContent).toBe(
        "Redaction rules for this process could not be verified, so its conversation is hidden.",
      ),
    );
    expect(element(h.view.baseElement, ".coding-conv__notice").getAttribute("role")).toBe("status");
    expect(h.view.baseElement.querySelector(".coding-conv__retry")).toBeNull();
    expect(h.view.baseElement.querySelector(".coding-conv__more")).toBeNull();
    expect(h.view.baseElement.querySelector(".coding-conv__copy")).toBeNull();
    expect(h.view.baseElement.querySelector(".coding-conv__stop-confirm")).toBeNull();
    expect(element(h.view.baseElement, ".coding-conv__title").textContent).toBe("Coding chat");
    expect(h.view.baseElement.querySelector(".coding-conv__subtitle")).toBeNull();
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

  it("explains an outdated Computer without claiming it is unreachable and preserves header context", async () => {
    const h = setup(
      () => {
        throw new ProtocolError(
          "unsupported_version",
          "this Computer cannot show this conversation; update its software",
        );
      },
      {
        title: "agy · Run details design",
        botName: "Neha Dev",
        seed: {
          session_id: "session-1",
          computer: "p1",
          bot: "b1",
          status: "running",
          pty: true,
          can_inspect: true,
          can_stop: true,
          agent_tool: "agy",
          label: "agy · Run details design",
        },
      },
    );
    const body = within(h.view.baseElement);
    await waitFor(() =>
      expect(
        body.getByText(
          "The computer running this process needs a newer version of Neha before new coding conversations can be shown.",
        ),
      ).toBeTruthy(),
    );
    expect(body.getByRole("heading", { name: "agy · Run details design" })).toBeTruthy();
    expect(body.getByText("Neha Dev with Antigravity · Read-only")).toBeTruthy();
    expect(body.queryByRole("button", { name: "Read again" })).toBeNull();
  });

  it("shows the real Bot name on prompt stamps, displays cwd in info, and scopes end reason to the selected turn", async () => {
    setup(
      () =>
        snapshot({
          session_id: "turn-2",
          status: "exited",
          cwd: "/workspace/neha",
          conversation: conversation({
            status: "completed",
            cwd: "/workspace/neha",
            turns: [
              turn({
                process_session_id: "turn-1",
                status: "failed",
                started_at: AT,
                ended_at: NINE_MINUTES_LATER,
                error: "The run ended without a completion event",
                prompt: "First attempt",
                replies: ["Hit a snag."],
              }),
              turn({
                process_session_id: "turn-2",
                status: "completed",
                started_at: "2026-05-01T09:15:00.000Z",
                ended_at: "2026-05-01T09:20:00.000Z",
                prompt: "Second attempt",
                replies: ["All fixed."],
              }),
            ],
          }),
        }),
      { sessionId: "turn-2", title: "Two turns", botName: "Neha Dev", computerName: "pluto" },
    );
    const body = within(document.body);
    await waitFor(() => expect(body.getByText("Second attempt")).toBeTruthy());
    expect(body.getAllByText(/^Neha Dev · /).length).toBeGreaterThanOrEqual(1);
    const info = await openInfo();
    expect(infoRowValue(info, "Working directory")).toContain("/workspace/neha");
    expect(within(info).getByRole("button", { name: "Copy path" })).toBeTruthy();
    // Turn 2 completed cleanly, so turn 1's failure must not leak into End reason.
    expect(infoRowValue(info, "End reason")).toBeNull();
  });

  it("omits prompt started_at from an in-progress turn's reply stamp", async () => {
    setup(
      () =>
        runningSnapshot({
          conversation: conversation({
            status: "running",
            turns: [
              turn({
                status: "running",
                started_at: AT,
                ended_at: undefined,
                prompt: "Check logs",
                replies: ["Streaming answer…"],
              }),
            ],
          }),
        }),
      { title: "Live work", botName: "Neha Dev" },
    );
    const body = within(document.body);
    await waitFor(() => expect(body.getByText("Streaming answer…")).toBeTruthy());
    expect(body.getByText("dsh")).toBeTruthy();
    expect(body.queryByText(/^dsh · /)).toBeNull();
  });

  it("explains an expired record without offering a retry", async () => {
    for (const code of ["not_found", "expired"] as const) {
      cleanup();
      const h = setup(() => {
        throw new ProtocolError(code, "the record is gone");
      });
      await waitFor(() =>
        expect(element(h.view.baseElement, ".coding-conv__quiet").textContent).toBe(
          "This process has ended and its conversation record is no longer retained.",
        ),
      );
      expect(h.view.baseElement.querySelector(".coding-conv__retry")).toBeNull();
    }
  });

  it("keeps the rendered conversation when a running refresh fails, and retries inline", async () => {
    let fail = false;
    const h = setup(() => {
      if (fail) throw new ProtocolError("unavailable", "the computer is unreachable");
      return runningSnapshot();
    });
    await waitFor(() => expect(document.body.querySelector(".coding-conv__prompt")).toBeTruthy());

    fail = true;
    // A live wake from the Space is the immediate refresh path.
    await waitFor(() => expect(h.commands.onBackgroundProcessesChanged).toBeTruthy());
    h.commands.onBackgroundProcessesChanged?.("p1");
    await waitFor(() =>
      expect(document.body.querySelector(".coding-conv__refresh-error")).toBeTruthy(),
    );
    const notice = element(document.body, ".coding-conv__refresh-error");
    expect(notice.textContent).toContain("Could not refresh the latest progress.");
    expect(notice.getAttribute("role")).toBe("status");
    expect(document.body.querySelector('[role="alert"]')).toBeNull();
    // The transcript the reader already had stays on screen.
    expect(document.body.querySelector(".coding-conv__prompt")).toBeTruthy();

    fail = false;
    fireEvent.click(element<HTMLButtonElement>(notice, ".btn"));
    await waitFor(() =>
      expect(document.body.querySelector(".coding-conv__refresh-error")).toBeNull(),
    );
    expect(document.body.querySelector(".coding-conv__prompt")).toBeTruthy();
  });

  it("clears the snapshot and actions immediately when a refresh is refused or expired", async () => {
    for (const code of ["forbidden", "redaction_unavailable", "not_found", "expired"] as const) {
      cleanup();
      let fail = false;
      const h = setup(
        () => {
          if (fail) throw new ProtocolError(code, "gone");
          return runningSnapshot({
            label: "Private work",
            conversation: conversation({
              turns: [turn()],
            }),
          });
        },
        { title: "Host title", botName: "Neha Dev", computerName: "pluto" },
      );
      await waitFor(() => expect(document.body.querySelector(".coding-conv__prompt")).toBeTruthy());
      await openInfo();
      fail = true;
      h.commands.onBackgroundProcessesChanged?.("p1");
      await waitFor(() => expect(document.body.querySelector(".coding-conv__quiet")).toBeTruthy());
      const quiet = element(document.body, ".coding-conv__quiet");
      expect(quiet.textContent).toBe(
        code === "not_found" || code === "expired"
          ? "This process has ended and its conversation record is no longer retained."
          : "Redaction rules for this process could not be verified, so its conversation is hidden.",
      );
      expect(document.body.querySelector(".coding-conv__prompt")).toBeNull();
      expect(document.body.querySelector(".coding-conv__info")).toBeNull();
      expect(document.body.querySelector(".coding-conv__more")).toBeNull();
      expect(document.body.querySelector(".coding-conv__copy")).toBeNull();
      expect(document.body.querySelector(".coding-conv__stop-confirm")).toBeNull();
      expect(document.body.querySelector(".coding-conv__live")).toBeNull();
      expect(element(document.body, ".coding-conv__title").textContent).toBe("Coding chat");
      expect(document.body.querySelector(".coding-conv__subtitle")).toBeNull();
      expect(document.body.querySelector(".coding-conv__retry")).toBeNull();
    }
  });

  it("takes an armed stop away when permission is lost", async () => {
    let fail = false;
    const h = setup(() => {
      if (fail) throw new ProtocolError("forbidden", "gone");
      return runningSnapshot();
    });
    await waitFor(() => expect(document.body.querySelector(".coding-conv__prompt")).toBeTruthy());
    await armStop();
    fail = true;
    h.commands.onBackgroundProcessesChanged?.("p1");
    await waitFor(() => expect(document.body.querySelector(".coding-conv__quiet")).toBeTruthy());
    expect(document.body.querySelector(".coding-conv__stop-confirm")).toBeNull();
    expect(document.body.querySelector(".coding-conv__stop-error")).toBeNull();
    expect(h.command).not.toHaveBeenCalledWith("background_process_stop", expect.anything());
  });
});

describe("CodingConversationView mobile history", () => {
  it("keeps one history step and lets Back close the reader", async () => {
    const h = setup(() => snapshot(), { mobile: true });
    await waitFor(() => expect(document.body.querySelector(".coding-conv__prompt")).toBeTruthy());
    await waitFor(() =>
      expect(history.state).toMatchObject({
        nehaDialog: true,
        nehaCodingConversation: true,
      }),
    );
    history.back();
    await waitFor(() => expect(h.onClose).toHaveBeenCalledOnce());
    await waitFor(() =>
      expect(
        (history.state as Record<string, unknown> | null)?.nehaCodingConversation,
      ).toBeUndefined(),
    );
  });

  it("returns to its parent layer on Back when it has one", async () => {
    const h = setup(() => snapshot(), { mobile: true, hasParent: true });
    await waitFor(() => expect(document.body.querySelector(".coding-conv__prompt")).toBeTruthy());
    await waitFor(() => expect(history.state).toMatchObject({ nehaCodingConversation: true }));
    history.back();
    await waitFor(() => expect(h.onBack).toHaveBeenCalledOnce());
    expect(h.onClose).not.toHaveBeenCalled();
  });

  it("consumes Back for the info popover and the stop confirmation first", async () => {
    const h = setup(() => runningSnapshot(), { mobile: true, hasParent: true });
    await waitFor(() => expect(document.body.querySelector(".coding-conv__prompt")).toBeTruthy());
    await waitFor(() => expect(history.state).toMatchObject({ nehaCodingConversation: true }));

    await openInfo();
    history.back();
    await waitFor(() => expect(document.body.querySelector(".coding-conv__info")).toBeNull());
    expect(document.body.querySelector(".coding-conv")).not.toBeNull();
    expect(h.onBack).not.toHaveBeenCalled();
    await waitFor(() => expect(history.state).toMatchObject({ nehaCodingConversation: true }));

    await armStop();
    history.back();
    await waitFor(() =>
      expect(document.body.querySelector(".coding-conv__stop-confirm")).toBeNull(),
    );
    expect(document.body.querySelector(".coding-conv")).not.toBeNull();
    expect(h.onBack).not.toHaveBeenCalled();
    await waitFor(() => expect(history.state).toMatchObject({ nehaCodingConversation: true }));

    history.back();
    await waitFor(() => expect(h.onBack).toHaveBeenCalledOnce());
  });

  it("pops the history step from Close and clears the marker on unmount", async () => {
    const h = setup(() => snapshot(), { mobile: true, hasParent: true });
    await waitFor(() => expect(document.body.querySelector(".coding-conv__prompt")).toBeTruthy());
    await waitFor(() => expect(history.state).toMatchObject({ nehaCodingConversation: true }));
    fireEvent.click(element<HTMLButtonElement>(document.body, ".dialog__close"));
    // Close closes the whole surface, not merely the parent step.
    await waitFor(() => expect(h.onClose).toHaveBeenCalledOnce());
    expect(h.onBack).not.toHaveBeenCalled();
    cleanup();
    await waitFor(() =>
      expect(
        (history.state as Record<string, unknown> | null)?.nehaCodingConversation,
      ).toBeUndefined(),
    );
  });
});

describe("CodingConversationView late responses and cleanup", () => {
  it("drops a late answer from the previous target", async () => {
    let releaseA: (() => void) | undefined;
    const snapshotA = snapshot({
      session_id: "session-a",
      label: "Work A",
      conversation: conversation({
        turns: [turn({ process_session_id: "session-a", prompt: "A prompt" })],
      }),
    });
    const snapshotB = snapshot({
      session_id: "session-b",
      label: "Work B",
      conversation: conversation({
        turns: [turn({ process_session_id: "session-b", prompt: "B prompt" })],
      }),
    });
    const h = setupReactive(
      async (_name, args) => {
        if (args?.session_id === "session-a") {
          await new Promise<void>((resolve) => {
            releaseA = resolve;
          });
          return snapshotA;
        }
        return snapshotB;
      },
      { computer: "p1", sessionId: "session-a", positionKey: "conv-a" },
    );
    await waitFor(() =>
      expect(document.body.querySelectorAll(".loading-state").length).toBeGreaterThan(0),
    );
    h.setTarget({ computer: "p1", sessionId: "session-b", positionKey: "conv-b" });
    await waitFor(() => expect(document.body.textContent).toContain("B prompt"));
    releaseA?.();
    await waitFor(() =>
      expect(element(document.body, ".coding-conv__title").textContent).toBe("Work B"),
    );
    expect(document.body.textContent).toContain("B prompt");
    expect(document.body.textContent).not.toContain("A prompt");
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
      await waitFor(() => expect(document.body.querySelector(".coding-conv__prompt")).toBeTruthy());
      const stream = element<HTMLElement>(document.body, ".coding-conv__stream");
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

  it("shows an inline failure or stopped note on earlier interrupted turns without duplicating the footer", async () => {
    const h = setup(() =>
      snapshot({
        status: "running",
        conversation: {
          tool: "agy",
          agent_session_id: "conv-1",
          status: "running",
          turns: [
            turn({
              process_session_id: "p-1",
              started_at: AT,
              ended_at: FIVE_MINUTES_LATER,
              status: "failed",
              exit_code: 2,
              prompt: "First attempt",
              replies: ["Started checking files."],
              error: "The process exited with code 2",
            }),
            turn({
              process_session_id: "p-1b",
              started_at: FIVE_MINUTES_LATER,
              ended_at: FIVE_MINUTES_LATER,
              status: "failed",
              prompt: "Second attempt",
              replies: ["Checked config."],
              error: "internal raw trace secret-xyz",
            }),
            turn({
              process_session_id: "p-2",
              started_at: NINE_MINUTES_LATER,
              status: "running",
              prompt: "Retry after fix",
              replies: [],
            }),
          ],
        },
      }),
    );
    const body = within(h.view.baseElement);
    await waitFor(() => {
      expect(body.getByText("Started checking files.")).toBeTruthy();
    });
    expect(body.getByText("The process exited with code 2.")).toBeTruthy();
    expect(body.getByText("The agent's run failed.")).toBeTruthy();
    expect(body.queryByText(/secret-xyz/)).toBeNull();
    expect(body.getByText("Running")).toBeTruthy();
    h.view.unmount();
  });

  it("shows the input file source and running line when prompt is omitted", async () => {
    const startedAt = new Date(Date.now() - 125_000).toISOString();
    const h = setup(
      () =>
        runningSnapshot({
          conversation: conversation({
            status: "running",
            turns: [
              turn({
                status: "running",
                prompt: undefined,
                prompt_source: "handoff.md",
                replies: [],
                started_at: startedAt,
              }),
            ],
          }),
        }),
      { botName: "Neha Dev" },
    );
    const body = within(h.view.baseElement);
    await waitFor(() => {
      expect(h.view.baseElement.textContent).toContain("Instruction sent via file (handoff.md)");
    });
    expect(body.getByText("Running")).toBeTruthy();
    expect(runningLineText()).toContain("Running · 2 min");
    expect(h.view.baseElement.textContent).not.toMatch(/Editing files|steps|active/);
    h.view.unmount();
  });

  it("shows the Chinese live-replies marker without protocol jargon", async () => {
    setLocale("zh-CN");
    const startedAt = new Date(Date.now() - 65_000).toISOString();
    const h = setup(() =>
      runningSnapshot({
        conversation: conversation({
          status: "running",
          turns: [
            turn({
              status: "running",
              started_at: startedAt,
              prompt: undefined,
              prompt_source: "spec.md",
              replies: [],
              live_replies_unavailable: true,
            }),
          ],
        }),
      }),
    );
    const body = within(h.view.baseElement);
    await waitFor(() => {
      expect(h.view.baseElement.textContent).toContain("通过文件传入指令（spec.md）");
    });
    expect(body.getByText("运行中")).toBeTruthy();
    expect(runningLineText()).toBe("运行中 · 已运行 1 分钟");
    const marker = absenceMarker();
    if (marker === null) throw new Error("no absence marker");
    expect(marker.textContent).toBe("实时回复不可见");
    const mark = element<HTMLElement>(marker, "[aria-hidden='true']");
    expect(element(mark, "use").getAttribute("href")).toContain("i-eye-off");
    expect(h.view.baseElement.textContent).not.toContain("暂无法实时展示对话");
    h.view.unmount();
  });

  it("leaves the reply position blank without visibility evidence", async () => {
    setLocale("zh-CN");
    const startedAt = new Date(Date.now() - 65_000).toISOString();
    const h = setup(() =>
      runningSnapshot({
        conversation: conversation({
          status: "running",
          turns: [
            turn({
              status: "running",
              started_at: startedAt,
              prompt: undefined,
              prompt_source: "spec.md",
              replies: [],
              live_replies_unavailable: false,
            }),
          ],
        }),
      }),
    );
    await waitFor(() => {
      expect(h.view.baseElement.textContent).toContain("通过文件传入指令（spec.md）");
    });
    expect(absenceMarker()).toBeNull();
    expect(runningLineText()).toBe("运行中 · 已运行 1 分钟");
    expect(h.view.baseElement.textContent).not.toContain("实时回复不可见");
    h.view.unmount();
  });
});
