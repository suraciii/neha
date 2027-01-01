import { cleanup, fireEvent, render, screen, waitFor, within } from "@solidjs/testing-library";
import { createSignal, Show } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type {
  ActionDetail,
  ApprovalCard,
  Commands,
  RunContextResult,
  RunItemDetailResult,
  RunListItem,
  RunTraceResult,
  TraceAction,
  TraceText,
  Usage,
} from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import type { BackgroundProcessItem } from "@/shared/lib/computers";
import { compactTokens } from "@/shared/lib/format";
import { closeShortcutLayer, forgetShortcutLayers, shortcutFor } from "@/shared/lib/interaction";
import { stubClipboard } from "@/test/browserEnv";
import { declValue, findRules, readAllSheets } from "@/test/cssAudit";
import RunDetailSheet, { type DetailTarget } from "./RunDetailSheet";

function text(value?: string, inlined = true, bytes = value?.length ?? 4_096): TraceText {
  return { text: value, inlined, bytes };
}

function action(overrides: Partial<TraceAction> = {}): TraceAction {
  return {
    action: "a1",
    tool: "shell",
    status: "succeeded",
    summary: "cargo test -p neha",
    arguments: text('{"command":"cargo test -p neha"}'),
    output: text("hello"),
    truncated: false,
    omitted_bytes: 0,
    ...overrides,
  };
}

function runItem(overrides: Partial<RunListItem> = {}): RunListItem {
  return {
    run: "r1",
    chat: "h1",
    bot: "b1",
    message: "m1",
    origin: "user",
    status: "succeeded",
    action_count: 1,
    has_reasoning: false,
    has_details: true,
    total_tokens: 5_270_000,
    ...overrides,
  };
}

function runTrace(overrides: Partial<RunTraceResult> = {}): RunTraceResult {
  return {
    run: runItem(),
    step_count: 0,
    steps: [],
    has_earlier: false,
    has_later: false,
    ...overrides,
  };
}

const USAGE: Usage = {
  uncached_input: 2_710_000,
  cache_read: 2_490_000,
  cache_write: 0,
  output: 70_000,
  reasoning: 0,
  web_search_requests: 0,
};

const APPROVAL: ApprovalCard = {
  approval: "ap1",
  run: "r1",
  bot: "b1",
  chat: "h1",
  action: "a1",
  step: 1,
  tool: "shell",
  arguments: { command: "rm -rf target" },
  summary: "shell: rm -rf target",
  reason: "rule",
  cautions: ["changes_security", "shares_data"],
  cwd: "/home/ada/project",
};

type Answer = (name: string, args: unknown) => unknown | Promise<unknown>;

const keyListeners = new Set<(event: KeyboardEvent) => void>();

function setup(
  target: DetailTarget,
  options: {
    trace?: RunTraceResult;
    approvalCard?: ApprovalCard | null;
    answer?: Answer;
    cache?: Map<string, RunItemDetailResult>;
    processCache?: Map<string, BackgroundProcessItem | null>;
  } = {},
) {
  const calls: Array<{ name: string; args: unknown }> = [];
  const command = vi.fn(async (name: string, args?: object) => {
    calls.push({ name, args });
    if (options.answer) return (await options.answer(name, args)) as never;
    if (name === "background_process_list") return { sessions: [] } as never;
    throw new Error(`unexpected ${name}`);
  });
  const commands = { command } as unknown as Commands;
  const cache = options.cache ?? new Map<string, RunItemDetailResult>();
  const onClose = vi.fn();
  const onOpenConversation = vi.fn();
  const onOpenApproval = vi.fn();
  const onImage = vi.fn();
  let opener: HTMLButtonElement | undefined;
  let open!: () => void;
  let close!: () => void;
  const traceValue = options.trace ?? runTrace();

  const view = render(() => {
    const [current, setCurrent] = createSignal<DetailTarget | null>(target);
    open = () => setCurrent(target);
    close = () => setCurrent(null);
    return (
      <div>
        <button
          type="button"
          ref={(element) => {
            opener = element;
          }}
          onClick={open}
        >
          Trigger
        </button>
        <Show when={current()} keyed>
          {(value) => (
            <RunDetailSheet
              run="r1"
              commands={commands}
              target={value}
              trace={traceValue}
              approvalCard={options.approvalCard}
              cache={cache}
              processCache={options.processCache}
              opener={() => opener}
              onClose={() => {
                onClose();
                setCurrent(null);
              }}
              onOpenConversation={onOpenConversation}
              onOpenApproval={onOpenApproval}
              onImage={onImage}
            />
          )}
        </Show>
      </div>
    );
  });

  return {
    view,
    calls,
    command,
    cache,
    onClose,
    onOpenConversation,
    onOpenApproval,
    onImage,
    opener: () => opener,
    open: () => open(),
    close: () => close(),
    detailCalls: () => calls.filter((call) => call.name === "run_item_detail"),
  };
}

function pressEscape() {
  const event = new KeyboardEvent("keydown", { key: "Escape", bubbles: true, cancelable: true });
  const target = document.activeElement ?? document.body;
  target.dispatchEvent(event);
}

function stubNarrowViewport(): () => void {
  const original = window.matchMedia;
  window.matchMedia = ((query: string) => ({
    matches: query === "(max-width: 900px)",
    media: query,
    onchange: null,
    addEventListener: () => {},
    removeEventListener: () => {},
    addListener: () => {},
    removeListener: () => {},
    dispatchEvent: () => false,
  })) as unknown as typeof window.matchMedia;
  return () => {
    window.matchMedia = original;
  };
}

function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (error: unknown) => void;
  const promise = new Promise<T>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

beforeEach(() => {
  setLocale("en-US");
  history.replaceState({}, "");
  const onKeyDown = (event: KeyboardEvent) => {
    const press = shortcutFor(event);
    if (press?.id !== "escape" || event.defaultPrevented) return;
    if (closeShortcutLayer()) event.preventDefault();
  };
  keyListeners.add(onKeyDown);
  document.addEventListener("keydown", onKeyDown);
});

afterEach(() => {
  cleanup();
  forgetShortcutLayers();
  for (const listener of keyListeners) document.removeEventListener("keydown", listener);
  keyListeners.clear();
  vi.restoreAllMocks();
  setLocale("en-US");
});

describe("RunDetailSheet", () => {
  it("opens with its head and chips, shows a loading spinner while loading, then renders detail", async () => {
    const gate = deferred<RunItemDetailResult>();
    const h = setup(
      {
        kind: "action",
        step: 1,
        action: action({
          status: "failed",
          exit_code: 101,
          arguments: text(undefined, false),
          output: text(undefined, false),
        }),
      },
      {
        answer: (name) => {
          if (name !== "run_item_detail") throw new Error(`unexpected ${name}`);
          return gate.promise;
        },
      },
    );
    const dialog = await waitFor(() => screen.getByRole("dialog", { name: /Shell command/ }));
    expect(within(dialog).getByText("exit 101")).toBeTruthy();
    const status = within(dialog).getByRole("status");
    expect(status.textContent).toContain("Loading…");
    expect(status.classList.contains("loading-state")).toBe(true);
    expect(within(dialog).queryByText("recovered output")).toBeNull();
    expect(h.detailCalls()).toHaveLength(1);

    gate.resolve({
      run: "r1",
      action: {
        action: "a1",
        tool: "shell",
        arguments: { command: "cargo test -p neha" },
        output: "recovered output",
        truncated: false,
        omitted_bytes: 0,
      },
    });
    await waitFor(() => expect(within(dialog).getByText("recovered output")).toBeTruthy());
    expect(within(dialog).queryByRole("status")).toBeNull();
    expect(within(dialog).getAllByText("cargo test -p neha").length).toBeGreaterThan(0);

    h.close();
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
    h.open();
    const reopened = await waitFor(() => screen.getByRole("dialog", { name: /Shell command/ }));
    expect(within(reopened).getByText("recovered output")).toBeTruthy();
    expect(within(reopened).queryByRole("status")).toBeNull();
    expect(h.detailCalls()).toHaveLength(1);
  });

  it("shows a retry in place when the lazy detail read fails", async () => {
    let attempts = 0;
    const auth = action({
      arguments: text(undefined, false),
      output: text(undefined, false),
    });
    const h = setup(
      { kind: "action", step: 1, action: auth },
      {
        answer: (name) => {
          if (name !== "run_item_detail") throw new Error(`unexpected ${name}`);
          attempts += 1;
          if (attempts === 1) throw new Error("no");
          return {
            run: "r1",
            action: {
              action: "a1",
              tool: "shell",
              arguments: { command: "echo ok" },
              output: "second answer",
              truncated: false,
              omitted_bytes: 0,
            } satisfies ActionDetail,
          } satisfies RunItemDetailResult;
        },
      },
    );
    const dialog = await waitFor(() => screen.getByRole("dialog", { name: /Shell command/ }));
    await waitFor(() => expect(within(dialog).getByRole("alert")).toBeTruthy());
    expect(within(dialog).getByText("The action details could not be loaded.")).toBeTruthy();
    expect(within(dialog).queryByText("second answer")).toBeNull();
    fireEvent.click(within(dialog).getByRole("button", { name: "Try again" }));
    await waitFor(() => expect(within(dialog).getByText("second answer")).toBeTruthy());
    expect(h.detailCalls()).toHaveLength(2);
  });

  it("windows long output to eight head lines, an omitted marker, and eight tail lines, with full text on demand", async () => {
    const { writeText } = stubClipboard();
    const long = Array.from({ length: 300 }, (_, index) => `line ${index + 1}`).join("\n");
    const h = setup({
      kind: "action",
      step: 1,
      action: action({ output: text(long, true, long.length) }),
    });
    const dialog = await waitFor(() => screen.getByRole("dialog", { name: /Shell command/ }));
    expect(dialog.textContent).toContain("line 1\nline 2");
    expect(dialog.textContent).toContain("line 8");
    expect(dialog.textContent).toContain("line 293");
    expect(dialog.textContent).toContain("line 300");
    expect(dialog.textContent).not.toContain("line 150");
    expect(within(dialog).getByText(/284 lines omitted/)).toBeTruthy();

    fireEvent.click(within(dialog).getByRole("button", { name: "Copy output" }));
    await waitFor(() => expect(writeText).toHaveBeenCalledWith(long));

    fireEvent.click(within(dialog).getByRole("button", { name: "View full text" }));
    await waitFor(() => expect(dialog.textContent).toContain("line 150"));
    expect(within(dialog).queryByText(/lines omitted/)).toBeNull();
    expect(within(dialog).getByRole("button", { name: "Back" })).toBeTruthy();

    fireEvent.click(within(dialog).getByRole("button", { name: "Back" }));
    await waitFor(() => expect(dialog.textContent).not.toContain("line 150"));
    expect(within(dialog).getByText(/284 lines omitted/)).toBeTruthy();

    fireEvent.click(within(dialog).getByRole("button", { name: "View full text" }));
    await waitFor(() => expect(dialog.textContent).toContain("line 150"));
    pressEscape();
    await waitFor(() => expect(dialog.textContent).not.toContain("line 150"));
    expect(within(dialog).getByRole("button", { name: "View full text" })).toBeTruthy();
    expect(h.onClose).not.toHaveBeenCalled();
    pressEscape();
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
    expect(h.onClose).toHaveBeenCalledOnce();
  });

  it("windows a non-shell tool's 300-line arguments to eight head and eight tail lines with full text", async () => {
    const lines = Array.from({ length: 300 }, (_, index) => `content line ${index + 1}`);
    const h = setup({
      kind: "action",
      step: 1,
      action: action({
        tool: "write_file",
        summary: "big.txt",
        arguments: text(lines.join("\n")),
        output: text("written"),
      }),
    });
    const dialog = await waitFor(() => screen.getByRole("dialog", { name: /Write file/ }));
    expect(within(dialog).getByText("Parameters")).toBeTruthy();
    expect(dialog.textContent).toContain("content line 1\ncontent line 2");
    expect(dialog.textContent).toContain("content line 8");
    expect(dialog.textContent).toContain("content line 293");
    expect(dialog.textContent).toContain("content line 300");
    expect(dialog.textContent).not.toContain("content line 150");
    expect(within(dialog).getByText(/284 lines omitted/)).toBeTruthy();
    expect(dialog.textContent).not.toContain("0 lines omitted");
    expect(h.detailCalls()).toHaveLength(0);

    fireEvent.click(within(dialog).getByRole("button", { name: "View full text" }));
    await waitFor(() => expect(dialog.textContent).toContain("content line 150"));
    expect(within(dialog).queryByText(/lines omitted/)).toBeNull();
    expect(dialog.textContent).toContain("written");
    fireEvent.click(within(dialog).getByRole("button", { name: "Back" }));
    await waitFor(() => expect(dialog.textContent).not.toContain("content line 150"));
    expect(within(dialog).getByText(/284 lines omitted/)).toBeTruthy();
  });

  it("never prints a zero-line omitted marker for ten long lines over the byte cap", async () => {
    const longLines = Array.from({ length: 10 }, (_, index) => `${index}:${"x".repeat(1_499)}`);
    setup({
      kind: "action",
      step: 1,
      action: action({
        tool: "edit_file",
        summary: "big.txt",
        arguments: text(longLines.join("\n")),
        output: text("ok"),
      }),
    });
    const dialog = await waitFor(() => screen.getByRole("dialog", { name: /Edit file/ }));
    expect(dialog.textContent).not.toContain("lines omitted");
    expect(dialog.textContent).toContain(`${"x".repeat(150)}…`);
    fireEvent.click(within(dialog).getByRole("button", { name: "View full text" }));
    await waitFor(() => expect(dialog.textContent).toContain(longLines[0] as string));
  });

  it("shows reasoning prose with head/tail slicing, its omitted note, and full text", async () => {
    stubClipboard();
    const full = Array.from({ length: 240 }, (_, index) => `thought ${index + 1}`).join("\n");
    const trace = runTrace();
    const h = setup(
      {
        kind: "reasoning",
        step: 2,
        reasoning: {
          provided: true,
          redacted: false,
          preview: "First thought",
          text: full,
          inlined: true,
          bytes: 5_000,
          omitted_bytes: 128,
        },
      },
      { trace },
    );
    const dialog = await waitFor(() => screen.getByRole("dialog", { name: "Reasoning" }));
    expect(within(dialog).getByText("Step 2")).toBeTruthy();
    expect(within(dialog).getByText("4.9 KB")).toBeTruthy();
    expect(within(dialog).getByText(/thought 1\b/)).toBeTruthy();
    expect(dialog.textContent).toContain("thought 240");
    expect(dialog.textContent).not.toContain("thought 120");
    expect(within(dialog).getByText(/224 lines omitted/)).toBeTruthy();
    expect(within(dialog).getByText("Reasoning truncated; 128 B omitted.")).toBeTruthy();
    expect(within(dialog).getByRole("button", { name: "View full text" })).toBeTruthy();
    expect(h.detailCalls()).toHaveLength(0);
  });

  it("shows a quiet note for reasoning the Provider did not return", async () => {
    const h = setup({
      kind: "reasoning",
      step: 1,
      reasoning: { provided: false, redacted: true, inlined: false, bytes: 0, omitted_bytes: 0 },
    });
    const dialog = await waitFor(() => screen.getByRole("dialog", { name: "Reasoning" }));
    expect(within(dialog).getByText("Reasoning text not provided by the Provider")).toBeTruthy();
    expect(h.detailCalls()).toHaveLength(0);
    expect(within(dialog).getByRole("button", { name: "Copy" }).hasAttribute("disabled")).toBe(
      true,
    );
  });

  it("loads non-inlined reasoning once and caches it", async () => {
    const gate = deferred<RunItemDetailResult>();
    const h = setup(
      {
        kind: "reasoning",
        step: 3,
        reasoning: {
          provided: true,
          redacted: false,
          preview: "Preview",
          inlined: false,
          bytes: 4_000,
          omitted_bytes: 0,
        },
      },
      {
        answer: (name) => {
          if (name !== "run_item_detail") throw new Error(`unexpected ${name}`);
          return gate.promise;
        },
      },
    );
    const dialog = await waitFor(() => screen.getByRole("dialog", { name: "Reasoning" }));
    expect(within(dialog).getByRole("status").textContent).toContain("Loading…");
    expect(h.detailCalls().map((call) => call.args)).toEqual([
      { run: "r1", target: { kind: "step", step: 3 } },
    ]);
    gate.resolve({
      run: "r1",
      reasoning: {
        step: 3,
        provided: true,
        redacted: false,
        text: "the loaded reasoning",
        omitted_bytes: 0,
      },
    });
    await waitFor(() => expect(within(dialog).getByText("the loaded reasoning")).toBeTruthy());
    h.close();
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
    h.open();
    const reopened = await waitFor(() => screen.getByRole("dialog", { name: "Reasoning" }));
    expect(within(reopened).getByText("the loaded reasoning")).toBeTruthy();
    expect(within(reopened).queryByRole("status")).toBeNull();
    expect(h.detailCalls()).toHaveLength(1);
  });

  it("keeps a Skill sheet meta-only until the explicit load, then opens full text and caches the answer", async () => {
    const skillBody = "SKILL BODY: full coding instructions";
    const h = setup(
      {
        kind: "action",
        step: 1,
        action: action({
          tool: "skill",
          summary: "coding",
          arguments: text('{"name":"coding"}'),
          output: text(undefined, false, 4_915),
        }),
      },
      {
        answer: (name) => {
          if (name !== "run_item_detail") throw new Error(`unexpected ${name}`);
          return {
            run: "r1",
            action: {
              action: "a1",
              tool: "skill",
              arguments: { name: "coding" },
              output: skillBody,
              truncated: false,
              omitted_bytes: 0,
            },
          } satisfies RunItemDetailResult;
        },
      },
    );
    const dialog = await waitFor(() => screen.getByRole("dialog", { name: /Skill/ }));
    expect(within(dialog).getByText("Name")).toBeTruthy();
    expect(within(dialog).getByText("Size")).toBeTruthy();
    expect(within(dialog).getAllByText("4.8 KB").length).toBeGreaterThan(0);
    expect(within(dialog).getAllByText("Body not loaded automatically").length).toBeGreaterThan(0);
    expect(dialog.textContent).not.toContain('{"name"');
    expect(within(dialog).queryByText(skillBody)).toBeNull();
    expect(h.detailCalls()).toHaveLength(0);
    const load = within(dialog).getByRole("button", { name: "Load and view full text" });

    fireEvent.click(load);
    await waitFor(() => expect(within(dialog).getByText(skillBody)).toBeTruthy());
    expect(h.detailCalls()).toHaveLength(1);
    expect(within(dialog).getByRole("button", { name: "Back" })).toBeTruthy();
    expect(within(dialog).queryByRole("button", { name: "Load and view full text" })).toBeNull();

    h.close();
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
    h.open();
    const reopened = await waitFor(() => screen.getByRole("dialog", { name: /Skill/ }));
    expect(within(reopened).getAllByText("Body not loaded automatically").length).toBeGreaterThan(
      0,
    );
    expect(reopened.textContent).not.toContain('{"name"');
    expect(within(reopened).queryByText(skillBody)).toBeNull();
    expect(h.detailCalls()).toHaveLength(1);
    fireEvent.click(within(reopened).getByRole("button", { name: "Load and view full text" }));
    await waitFor(() => expect(within(reopened).getByText(skillBody)).toBeTruthy());
    expect(h.detailCalls()).toHaveLength(1);
  });

  it("shows extra Skill arguments as readable metadata rows instead of raw JSON", async () => {
    const h = setup({
      kind: "action",
      step: 1,
      action: action({
        tool: "skill",
        summary: "coding",
        arguments: text('{"name":"coding","script":"check.sh","verbose":true}'),
        output: text(undefined, false, 4_915),
      }),
    });
    const dialog = await waitFor(() => screen.getByRole("dialog", { name: /Skill/ }));
    const bodyText = dialog.textContent ?? "";
    expect(bodyText).not.toContain('{"name"');
    expect(bodyText).not.toContain('"script":');
    expect(within(dialog).getAllByText("coding").length).toBeGreaterThanOrEqual(2);
    expect(within(dialog).getByText("script")).toBeTruthy();
    expect(within(dialog).getByText("check.sh")).toBeTruthy();
    expect(within(dialog).getByText("verbose")).toBeTruthy();
    expect(within(dialog).getByText("true")).toBeTruthy();
    expect(h.detailCalls()).toHaveLength(0);
  });

  it("recovers from a failed Skill load with Try again", async () => {
    let attempts = 0;
    const h = setup(
      {
        kind: "action",
        step: 1,
        action: action({
          tool: "skill",
          summary: "coding",
          arguments: text('{"name":"coding"}'),
          output: text(undefined, false, 4_915),
        }),
      },
      {
        answer: (name) => {
          if (name !== "run_item_detail") throw new Error(`unexpected ${name}`);
          attempts += 1;
          if (attempts === 1) throw new Error("no");
          return {
            run: "r1",
            action: {
              action: "a1",
              tool: "skill",
              arguments: { name: "coding" },
              output: "skill body after retry",
              truncated: false,
              omitted_bytes: 0,
            },
          } satisfies RunItemDetailResult;
        },
      },
    );
    const dialog = await waitFor(() => screen.getByRole("dialog", { name: /Skill/ }));
    fireEvent.click(within(dialog).getByRole("button", { name: "Load and view full text" }));
    await waitFor(() => expect(within(dialog).getByRole("alert")).toBeTruthy());
    expect(within(dialog).getByText("The action details could not be loaded.")).toBeTruthy();
    expect(within(dialog).queryByText("skill body after retry")).toBeNull();
    fireEvent.click(within(dialog).getByRole("button", { name: "Try again" }));
    await waitFor(() => expect(within(dialog).getByText("skill body after retry")).toBeTruthy());
    expect(h.detailCalls()).toHaveLength(2);
  });

  it("treats a Skill script as an ordinary action that loads its output", async () => {
    const h = setup(
      {
        kind: "action",
        step: 1,
        action: action({
          tool: "run_skill_script",
          summary: "coding / check.sh",
          arguments: text(undefined, false),
          output: text(undefined, false),
        }),
      },
      {
        answer: (name) => {
          if (name !== "run_item_detail") throw new Error(`unexpected ${name}`);
          return {
            run: "r1",
            action: {
              action: "a1",
              tool: "run_skill_script",
              arguments: { skill: "coding", script: "check.sh" },
              output: "script finished",
              truncated: false,
              omitted_bytes: 0,
            },
          } satisfies RunItemDetailResult;
        },
      },
    );
    const dialog = await waitFor(() => screen.getByRole("dialog", { name: /Skill script/ }));
    await waitFor(() => expect(within(dialog).getByText("script finished")).toBeTruthy());
    expect(within(dialog).queryByRole("button", { name: "Load and view full text" })).toBeNull();
    expect(h.detailCalls()).toHaveLength(1);
  });

  it("shows the shell failure line, exit chip, and copy actions", async () => {
    const { writeText } = stubClipboard();
    const h = setup({
      kind: "action",
      step: 1,
      action: action({
        status: "failed",
        exit_code: 101,
        error: "mismatched types\nstack detail",
        arguments: text('{"command":"cargo test -p neha --lib"}'),
        output: text("line one\nline two"),
        truncated: true,
        omitted_bytes: 128,
      }),
    });
    const dialog = await waitFor(() => screen.getByRole("dialog", { name: /Shell command/ }));
    expect(within(dialog).getByText("exit 101")).toBeTruthy();
    expect(within(dialog).getByText(/mismatched types/)).toBeTruthy();
    expect(within(dialog).getByText("cargo test -p neha --lib")).toBeTruthy();
    expect(within(dialog).getByText("Output truncated; 128 B omitted.")).toBeTruthy();
    fireEvent.click(within(dialog).getByRole("button", { name: "Copy command" }));
    await waitFor(() => expect(writeText).toHaveBeenCalledWith("cargo test -p neha --lib"));
    fireEvent.click(within(dialog).getByRole("button", { name: "Copy output" }));
    await waitFor(() => expect(writeText).toHaveBeenCalledWith("line one\nline two"));
    expect(h.detailCalls()).toHaveLength(0);
  });

  it("does not repeat a generic shell exit message that only restates the exit chip", async () => {
    setup({
      kind: "action",
      step: 1,
      action: action({
        status: "failed",
        exit_code: 101,
        error: "the command exited with code 101",
        arguments: text('{"command":"false"}'),
        output: text("output"),
      }),
    });
    const dialog = await waitFor(() => screen.getByRole("dialog", { name: /Shell command/ }));
    expect(within(dialog).getByText("exit 101")).toBeTruthy();
    expect(within(dialog).queryByRole("note")).toBeNull();
    expect(dialog.textContent).not.toContain("the command exited with code 101");
    expect(dialog.textContent).toContain("output");
  });

  it("keeps shell copy actions icon-only with accessible names on narrow viewports", async () => {
    const restore = stubNarrowViewport();
    try {
      const h = setup({
        kind: "action",
        step: 1,
        action: action({
          status: "failed",
          exit_code: 101,
          error: "mismatched types",
          arguments: text('{"command":"cargo test"}'),
          output: text(Array.from({ length: 300 }, (_, index) => `line ${index + 1}`).join("\n")),
        }),
      });
      const dialog = await waitFor(() => screen.getByRole("dialog", { name: /Shell command/ }));
      const copyCommand = within(dialog).getByRole("button", { name: "Copy command" });
      const copyOutput = within(dialog).getByRole("button", { name: "Copy output" });
      expect(copyCommand.textContent?.trim()).toBe("");
      expect(copyOutput.textContent?.trim()).toBe("");
      // Icon-only copy buttons still have to tell command and output apart.
      expect(copyCommand.querySelector("use")?.getAttribute("href")).toContain("i-terminal");
      expect(copyOutput.querySelector("use")?.getAttribute("href")).toContain("i-copy");
      fireEvent.click(within(dialog).getByRole("button", { name: "View full text" }));
      await waitFor(() =>
        expect(within(dialog).getByRole("button", { name: "Copy command" }).textContent).toContain(
          "Copy command",
        ),
      );
      expect(within(dialog).getByRole("button", { name: "Copy output" }).textContent).toContain(
        "Copy output",
      );
      expect(h.detailCalls()).toHaveLength(0);
    } finally {
      restore();
    }
  });

  it("shows a plain truncation notice without a zero-byte size", async () => {
    setup({
      kind: "action",
      step: 1,
      action: action({
        tool: "read_file",
        summary: "Read big.txt",
        truncated: true,
        omitted_bytes: 0,
        output: text("partial"),
      }),
    });
    const dialog = await waitFor(() => screen.getByRole("dialog", { name: /Read file/ }));
    expect(within(dialog).getByText("Output truncated.")).toBeTruthy();
    expect(within(dialog).queryByText("0 B")).toBeNull();
  });

  it("shows the usage ratio bar, nonzero counters, cache hit, cwd, cost, and copied stats", async () => {
    const { writeText } = stubClipboard();
    const trace = runTrace({
      run: runItem({
        model: "deepseek-flash",
        thinking: "max",
        cost_micro_usd: 2_500_000,
        unpriced_calls: 1,
        provider_scope: "space",
      }),
      usage: USAGE,
      cwd: "/work/project",
    });
    setup({ kind: "usage" }, { trace });
    const dialog = await waitFor(() => screen.getByRole("dialog", { name: "Model and usage" }));
    expect(within(dialog).getByText("deepseek-flash")).toBeTruthy();
    expect(within(dialog).getByText("Thinking level: Max")).toBeTruthy();
    expect(within(dialog).getByText("Total 5.27M")).toBeTruthy();
    expect(within(dialog).getByText("Uncached input")).toBeTruthy();
    expect(within(dialog).getByText("2.71M")).toBeTruthy();
    expect(within(dialog).getByText("Cache read")).toBeTruthy();
    expect(within(dialog).getByText("2.49M")).toBeTruthy();
    expect(within(dialog).getByText("Output")).toBeTruthy();
    expect(within(dialog).getByText("70K")).toBeTruthy();
    expect(within(dialog).getByText("Cache hit")).toBeTruthy();
    expect(within(dialog).getByText("47.9%")).toBeTruthy();
    expect(within(dialog).queryByText("Cache write")).toBeNull();
    expect(within(dialog).queryByText("Reasoning")).toBeNull();
    expect(within(dialog).getByText("Working directory")).toBeTruthy();
    expect(within(dialog).getByText("/work/project")).toBeTruthy();
    expect(within(dialog).getByText("Cost")).toBeTruthy();
    expect(within(dialog).getByText("$2.50+")).toBeTruthy();
    expect(dialog.querySelectorAll("[data-usage-legend]")).toHaveLength(3);
    const bar = within(dialog).getByText("Uncached input").closest("div")?.parentElement;
    expect(bar).toBeTruthy();

    fireEvent.click(within(dialog).getByRole("button", { name: "Copy stats" }));
    await waitFor(() => expect(writeText).toHaveBeenCalled());
    const copied = String(writeText.mock.calls[0]?.[0]);
    expect(copied).toContain("5.27M");
    expect(copied).toContain("47.9%");
    expect(copied).toContain("$2.50+");
    expect(copied).not.toContain("个 Token");
    expect(copied).not.toContain("5,270,000");
  });

  it("shows a muted unpriced note instead of a zero or Unknown cost", async () => {
    const trace = runTrace({
      run: runItem({
        model: "deepseek-flash",
        cost_micro_usd: 0,
        unpriced_calls: 2,
        provider_scope: "space",
      }),
      usage: USAGE,
    });
    setup({ kind: "usage" }, { trace });
    const dialog = await waitFor(() => screen.getByRole("dialog", { name: "Model and usage" }));
    expect(within(dialog).getByText("— (Model unpriced)")).toBeTruthy();
    expect(within(dialog).queryByText("Cost")).toBeNull();
    expect(within(dialog).queryByText(/\$0\.00/)).toBeNull();
    expect(within(dialog).queryByText("Unknown")).toBeNull();
  });

  it("shows zero cost for a priced Provider and omits cost when the Run records none", async () => {
    const priced = runTrace({
      run: runItem({ model: "deepseek-flash", cost_micro_usd: 0, provider_scope: "space" }),
      usage: USAGE,
    });
    const first = setup({ kind: "usage" }, { trace: priced });
    const dialog = await waitFor(() => screen.getByRole("dialog", { name: "Model and usage" }));
    expect(within(dialog).getByText("$0.00")).toBeTruthy();
    first.close();
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
    cleanup();

    const free = runTrace({ run: runItem({ model: "deepseek-flash" }) });
    setup({ kind: "usage" }, { trace: free });
    const second = await waitFor(() => screen.getByRole("dialog", { name: "Model and usage" }));
    expect(within(second).queryByText("Cost")).toBeNull();
    expect(within(second).queryByText(/Unpriced/)).toBeNull();
    expect(within(second).queryByText(/\$0\.00/)).toBeNull();
    expect(within(second).getByText("No per-counter token usage was recorded.")).toBeTruthy();
  });

  it("shows the pending approval target, cautions, directory, and opens the approval", async () => {
    const { writeText } = stubClipboard();
    const h = setup(
      { kind: "approval", approval: "ap1" },
      { approvalCard: APPROVAL, answer: () => [] },
    );
    const dialog = await waitFor(() =>
      screen.getByRole("dialog", { name: /Waiting for approval/ }),
    );
    expect(within(dialog).getByText("Pending")).toBeTruthy();
    expect(dialog.textContent).not.toContain("ap1");
    expect(within(dialog).getByText("Shell command")).toBeTruthy();
    expect(within(dialog).getAllByText("rm -rf target").length).toBeGreaterThan(0);
    expect(within(dialog).getByText("Changes security settings")).toBeTruthy();
    expect(within(dialog).getByText("Sends data externally")).toBeTruthy();
    expect(within(dialog).getByText("ada / project")).toBeTruthy();
    fireEvent.click(within(dialog).getByRole("button", { name: "Copy command" }));
    await waitFor(() => expect(writeText).toHaveBeenCalledWith("rm -rf target"));
    fireEvent.click(within(dialog).getByRole("button", { name: "Go to approval" }));
    expect(h.onOpenApproval).toHaveBeenCalledWith("ap1");
  });

  it("lists web activity sources and drops unsafe links", async () => {
    const h = setup(
      {
        kind: "web",
        step: 2,
        index: 0,
        activity: {
          kind: "search",
          queries: ["lisbon weather"],
          sources: [
            { title: "Lisbon weather", url: "https://weather.example/lisbon", snippet: "Sunny" },
            { title: "Script", url: "javascript:alert(1)" },
          ],
        },
      },
      { answer: () => [] },
    );
    const dialog = await waitFor(() => screen.getByRole("dialog", { name: /Web search/ }));
    const link = within(dialog).getByRole("link", { name: /Lisbon weather/ });
    expect(link.getAttribute("href")).toBe("https://weather.example/lisbon");
    expect(link.getAttribute("target")).toBe("_blank");
    expect(within(dialog).queryByText("Script")).toBeNull();
    expect(h.detailCalls()).toHaveLength(0);
  });

  it("offers a coding conversation for an inspectable process_start session", async () => {
    const sessionItem = {
      session_id: "session-dsh",
      computer: "c1",
      bot: "b1",
      status: "running" as const,
      started_at: "2026-01-01T00:00:00.000Z",
      can_inspect: true,
      can_stop: true,
      label: "Fix the preview",
      command: "dsh --profile headless",
      cwd: "/workspace/neha/ui",
      agent_tool: "dsh" as const,
      agent_session_id: "session-abc",
    };
    const h = setup(
      {
        kind: "action",
        step: 1,
        action: action({
          tool: "process_start",
          computer: "c1",
          summary: "Start the coding agent",
          arguments: text('{"command":"dsh --profile headless","label":"Fix the preview"}'),
          output: text('{"session":"session-dsh","computer":"c1"}'),
        }),
      },
      {
        answer: (name) => {
          if (name !== "background_process_list") throw new Error(`unexpected ${name}`);
          return { sessions: [sessionItem] };
        },
      },
    );
    const dialog = await waitFor(() =>
      screen.getByRole("dialog", { name: /Start the coding agent/ }),
    );
    const entry = await waitFor(() => within(dialog).getByRole("button", { name: "Coding chat" }));
    expect(h.calls.filter((call) => call.name === "background_process_list")).toEqual([
      { name: "background_process_list", args: { computer: "c1", session: "session-dsh" } },
    ]);
    fireEvent.click(entry);
    expect(h.onOpenConversation).toHaveBeenCalledWith(
      {
        computer: "c1",
        sessionId: "session-dsh",
        item: sessionItem,
      },
      false,
    );
  });

  it("caches the process session lookup across sheet opens", async () => {
    const sessionItem: BackgroundProcessItem = {
      session_id: "session-dsh",
      computer: "c1",
      bot: "b1",
      status: "running",
      started_at: "2026-01-01T00:00:00.000Z",
      can_inspect: true,
      can_stop: true,
      label: "Fix the preview",
      command: "dsh --profile headless",
      cwd: "/workspace/neha/ui",
      agent_tool: "dsh",
      agent_session_id: "session-abc",
    };
    const processCache = new Map<string, BackgroundProcessItem | null>();
    const h = setup(
      {
        kind: "action",
        step: 1,
        action: action({
          tool: "process_start",
          computer: "c1",
          summary: "Start the coding agent",
          arguments: text('{"command":"dsh --profile headless"}'),
          output: text('{"session":"session-dsh","computer":"c1"}'),
        }),
      },
      {
        answer: (name) => {
          if (name !== "background_process_list") throw new Error(`unexpected ${name}`);
          return { sessions: [sessionItem] };
        },
        processCache,
      },
    );
    const dialog = await waitFor(() =>
      screen.getByRole("dialog", { name: /Start the coding agent/ }),
    );
    await waitFor(() =>
      expect(within(dialog).getByRole("button", { name: "Coding chat" })).toBeTruthy(),
    );
    expect(h.calls.filter((call) => call.name === "background_process_list")).toHaveLength(1);
    h.close();
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
    h.open();
    const reopened = await waitFor(() =>
      screen.getByRole("dialog", { name: /Start the coding agent/ }),
    );
    await waitFor(() =>
      expect(within(reopened).getByRole("button", { name: "Coding chat" })).toBeTruthy(),
    );
    expect(h.calls.filter((call) => call.name === "background_process_list")).toHaveLength(1);
  });

  it("keeps the conversation entry out when no readable session matches", async () => {
    setup(
      {
        kind: "action",
        step: 1,
        action: action({
          tool: "process_start",
          computer: "c1",
          summary: "Start the coding agent",
          arguments: text('{"command":"bun dev"}'),
          output: text('{"session":"session-dsh"}'),
        }),
      },
      {
        answer: (name) => {
          if (name !== "background_process_list") throw new Error(`unexpected ${name}`);
          return {
            sessions: [
              {
                session_id: "session-dsh",
                computer: "c1",
                bot: "b1",
                status: "running",
                started_at: "2026-01-01T00:00:00.000Z",
                can_inspect: true,
                can_stop: true,
                label: "Dev",
                command: "bun dev",
              },
            ],
          };
        },
      },
    );
    const dialog = await waitFor(() =>
      screen.getByRole("dialog", { name: /Start the coding agent/ }),
    );
    await Promise.resolve();
    expect(within(dialog).queryByRole("button", { name: "Coding chat" })).toBeNull();
  });

  it("opens the image through the callback", async () => {
    const h = setup({
      kind: "action",
      step: 1,
      action: action({ image: "sha256" }),
    });
    const dialog = await waitFor(() => screen.getByRole("dialog", { name: /Shell command/ }));
    fireEvent.click(within(dialog).getByRole("button", { name: "Screenshot" }));
    expect(h.onImage).toHaveBeenCalledWith(
      [
        {
          id: "",
          name: "Screenshot",
          src: "/api/runs/r1/actions/a1/image",
          caption: "Shell command · cargo test -p neha",
        },
      ],
      0,
    );
  });

  it("passes every image-bearing step of the Run in order with step captions", async () => {
    const trace = runTrace({
      steps: [
        {
          step: 1,
          omitted_actions: 0,
          actions: [action({ action: "a1", image: "sha1", summary: "first step" })],
        },
        {
          step: 2,
          omitted_actions: 0,
          actions: [
            action({ action: "a2", tool: "browser", summary: "second step", image: "sha2" }),
            action({ action: "a3", summary: "no picture" }),
          ],
        },
      ],
    });
    const h = setup({ kind: "action", step: 1, action: trace.steps[0]!.actions[0]! }, { trace });
    const dialog = await waitFor(() => screen.getByRole("dialog", { name: /Shell command/ }));
    fireEvent.click(within(dialog).getByRole("button", { name: "Screenshot" }));
    expect(h.onImage).toHaveBeenCalledWith(
      [
        {
          id: "",
          name: "Screenshot",
          src: "/api/runs/r1/actions/a1/image",
          caption: "Shell command · first step",
        },
        {
          id: "",
          name: "Screenshot",
          src: "/api/runs/r1/actions/a2/image",
          caption: "browser · second step",
        },
      ],
      0,
    );
  });

  it("restores focus to the opener when Close closes the sheet", async () => {
    const h = setup({ kind: "usage" });
    const trigger = h.opener();
    if (!trigger) throw new Error("no opener");
    trigger.focus();
    const dialog = await waitFor(() => screen.getByRole("dialog", { name: "Model and usage" }));
    fireEvent.click(within(dialog).getByRole("button", { name: "Close" }));
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
    expect(h.onClose).toHaveBeenCalledOnce();
    expect(document.activeElement).toBe(trigger);
  });

  it("steps system Back out of full text before closing the phone sheet", async () => {
    const restore = stubNarrowViewport();
    try {
      history.replaceState({ chat: "h1" }, "");
      const push = vi.spyOn(history, "pushState");
      const longOutput = Array.from({ length: 240 }, (_, i) => `line ${i + 1}`).join("\n");
      const h = setup({
        kind: "action",
        step: 1,
        action: action({ output: text(longOutput) }),
      });
      const dialog = await waitFor(() => screen.getByRole("dialog", { name: /Shell command/ }));
      await waitFor(() =>
        expect(history.state).toMatchObject({
          chat: "h1",
          nehaDialog: true,
          nehaRunDetailSheet: true,
        }),
      );
      expect(push).toHaveBeenCalledTimes(1);

      fireEvent.click(within(dialog).getByRole("button", { name: "View full text" }));
      await waitFor(() => expect(dialog.textContent).toContain("line 120"));
      history.back();
      await waitFor(() => expect(dialog.textContent).not.toContain("line 120"));
      expect(dialog.isConnected).toBe(true);
      expect(h.onClose).not.toHaveBeenCalled();
      expect(history.state).toMatchObject({
        chat: "h1",
        nehaDialog: true,
        nehaRunDetailSheet: true,
      });
      await waitFor(() =>
        expect(document.activeElement).toBe(within(dialog).getByRole("button", { name: "Close" })),
      );

      history.back();
      await waitFor(() => expect(h.onClose).toHaveBeenCalledOnce());
      await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
      expect(history.state).toEqual({ chat: "h1" });
    } finally {
      restore();
    }
  });

  it.each(["Close", "Escape", "drag"] as const)(
    "closes the phone sheet with one history step from %s",
    async (path) => {
      const restore = stubNarrowViewport();
      try {
        history.replaceState({ chat: "h1" }, "");
        const h = setup({ kind: "usage" });
        const dialog = await waitFor(() => screen.getByRole("dialog", { name: "Model and usage" }));
        await waitFor(() =>
          expect(history.state).toMatchObject({ chat: "h1", nehaRunDetailSheet: true }),
        );
        const push = vi.spyOn(history, "pushState");
        const back = vi.spyOn(history, "back");
        if (path === "Close") {
          fireEvent.click(within(dialog).getByRole("button", { name: "Close" }));
        } else if (path === "Escape") {
          pressEscape();
        } else {
          const heading = within(dialog).getByRole("heading", { name: "Model and usage" });
          const down = (y: number) =>
            new MouseEvent("pointerdown", {
              bubbles: true,
              clientX: 100,
              clientY: y,
              button: 0,
            });
          const move = (y: number) =>
            new MouseEvent("pointermove", { bubbles: true, clientX: 100, clientY: y });
          const up = (y: number) =>
            new MouseEvent("pointerup", { bubbles: true, clientX: 100, clientY: y });
          heading.dispatchEvent(down(100));
          window.dispatchEvent(move(220));
          window.dispatchEvent(up(220));
        }
        await waitFor(() => expect(h.onClose).toHaveBeenCalledOnce());
        expect(back).toHaveBeenCalledTimes(1);
        expect(push).not.toHaveBeenCalled();
        expect(history.state).toEqual({ chat: "h1" });
      } finally {
        restore();
      }
    },
  );

  it("keeps the desktop sheet off history and steps Escape from full to summary first", async () => {
    history.replaceState({ chat: "h1" }, "");
    const longOutput = Array.from({ length: 240 }, (_, i) => `line ${i + 1}`).join("\n");
    const h = setup({
      kind: "action",
      step: 1,
      action: action({ output: text(longOutput) }),
    });
    const before = history.length;
    const push = vi.spyOn(history, "pushState");
    const dialog = await waitFor(() => screen.getByRole("dialog", { name: /Shell command/ }));
    await Promise.resolve();
    expect(history.length).toBe(before);
    expect(push).not.toHaveBeenCalled();
    expect(history.state).toEqual({ chat: "h1" });

    fireEvent.click(within(dialog).getByRole("button", { name: "View full text" }));
    await waitFor(() => expect(dialog.textContent).toContain("line 120"));
    pressEscape();
    await waitFor(() => expect(dialog.textContent).not.toContain("line 120"));
    expect(dialog.isConnected).toBe(true);
    expect(h.onClose).not.toHaveBeenCalled();
    pressEscape();
    await waitFor(() => expect(h.onClose).toHaveBeenCalledOnce());
    expect(history.length).toBe(before);
    expect(history.state).toEqual({ chat: "h1" });
  });

  it("closes on a downward drag beyond 80px on narrow viewports and snaps back below it", async () => {
    const restore = stubNarrowViewport();
    try {
      const h = setup({ kind: "usage" });
      const dialog = await waitFor(() => screen.getByRole("dialog", { name: "Model and usage" }));
      const heading = within(dialog).getByRole("heading", { name: "Model and usage" });
      const down = (y: number) =>
        new MouseEvent("pointerdown", {
          bubbles: true,
          clientX: 100,
          clientY: y,
          button: 0,
        });
      const move = (y: number) =>
        new MouseEvent("pointermove", { bubbles: true, clientX: 100, clientY: y });
      const up = (y: number) =>
        new MouseEvent("pointerup", { bubbles: true, clientX: 100, clientY: y });

      heading.dispatchEvent(down(100));
      window.dispatchEvent(move(150));
      window.dispatchEvent(up(150));
      expect(h.onClose).not.toHaveBeenCalled();
      expect(dialog.style.transform).toBe("");

      heading.dispatchEvent(down(100));
      window.dispatchEvent(move(220));
      expect(dialog.style.transform).toBe("translateY(120px)");
      window.dispatchEvent(up(220));
      await waitFor(() => expect(h.onClose).toHaveBeenCalledOnce());
    } finally {
      restore();
    }
  });

  it("ignores touch drags on wide viewports", async () => {
    const h = setup({ kind: "usage" });
    const dialog = await waitFor(() => screen.getByRole("dialog", { name: "Model and usage" }));
    const heading = within(dialog).getByRole("heading", { name: "Model and usage" });
    const touch = (type: string, y: number) => {
      const event = new MouseEvent(type, {
        bubbles: true,
        cancelable: true,
        clientX: 100,
        clientY: y,
        button: 0,
      });
      Object.defineProperty(event, "pointerId", { value: 3 });
      Object.defineProperty(event, "pointerType", { value: "touch" });
      Object.defineProperty(event, "isPrimary", { value: true });
      return event;
    };
    heading.dispatchEvent(touch("pointerdown", 100));
    window.dispatchEvent(touch("pointermove", 240));
    expect(dialog.style.transform).toBe("");
    window.dispatchEvent(touch("pointerup", 240));
    expect(h.onClose).not.toHaveBeenCalled();
  });

  it("captures the pointer and resets without closing when a touch drag is cancelled", async () => {
    const restore = stubNarrowViewport();
    try {
      const h = setup({ kind: "usage" });
      const dialog = await waitFor(() => screen.getByRole("dialog", { name: "Model and usage" }));
      const heading = within(dialog).getByRole("heading", { name: "Model and usage" });
      const capture = vi.fn();
      const release = vi.fn();
      Object.assign(dialog, { setPointerCapture: capture, releasePointerCapture: release });
      const touch = (type: string, y: number) => {
        const event = new MouseEvent(type, {
          bubbles: true,
          cancelable: true,
          clientX: 100,
          clientY: y,
          button: 0,
        });
        Object.defineProperty(event, "pointerId", { value: 7 });
        Object.defineProperty(event, "pointerType", { value: "touch" });
        Object.defineProperty(event, "isPrimary", { value: true });
        return event;
      };
      heading.dispatchEvent(touch("pointerdown", 100));
      expect(capture).toHaveBeenCalledWith(7);
      window.dispatchEvent(touch("pointermove", 220));
      expect(dialog.style.transform).toBe("translateY(120px)");
      window.dispatchEvent(touch("pointercancel", 220));
      expect(dialog.style.transform).toBe("");
      expect(release).toHaveBeenCalledWith(7);
      expect(h.onClose).not.toHaveBeenCalled();
      window.dispatchEvent(touch("pointerup", 220));
      expect(h.onClose).not.toHaveBeenCalled();
    } finally {
      restore();
    }
  });

  it("renders full output above 1,000 lines as a single text node while keeping highlights at or below the cap", async () => {
    const huge = Array.from({ length: 1_200 }, (_, i) =>
      i === 500 ? "error: boom at 500" : `line ${i + 1}`,
    ).join("\n");
    const first = setup({
      kind: "action",
      step: 1,
      action: action({ output: text(huge, true, huge.length) }),
    });
    const dialog = await waitFor(() => screen.getByRole("dialog", { name: /Shell command/ }));
    fireEvent.click(within(dialog).getByRole("button", { name: "View full text" }));
    await waitFor(() => expect(dialog.textContent).toContain("error: boom at 500"));
    const hugePre = dialog.querySelector("pre");
    expect(hugePre?.childElementCount).toBe(0);
    first.close();
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
    cleanup();

    const moderate = Array.from({ length: 250 }, (_, i) =>
      i === 100 ? "error: boom at 100" : `line ${i + 1}`,
    ).join("\n");
    setup({
      kind: "action",
      step: 1,
      action: action({ output: text(moderate, true, moderate.length) }),
    });
    const secondDialog = await waitFor(() => screen.getByRole("dialog", { name: /Shell command/ }));
    fireEvent.click(within(secondDialog).getByRole("button", { name: "View full text" }));
    await waitFor(() => expect(secondDialog.textContent).toContain("error: boom at 100"));
    const moderatePre = secondDialog.querySelector("pre");
    const errorSpans = moderatePre?.querySelectorAll("span") ?? [];
    expect(errorSpans).toHaveLength(1);
    expect(errorSpans[0]?.textContent).toBe("error: boom at 100");
  });

  it("preserves multi-line errors, slices huge errors, and shows errors and truncation for skill actions", async () => {
    const longError = Array.from({ length: 220 }, (_, i) => `err line ${i + 1}`).join("\n");
    const first = setup({
      kind: "action",
      step: 1,
      action: action({
        status: "failed",
        exit_code: 2,
        error: longError,
        output: text(""),
      }),
    });
    const dialog = await waitFor(() => screen.getByRole("dialog", { name: /Shell command/ }));
    expect(dialog.textContent).toContain("err line 1\nerr line 2");
    expect(dialog.textContent).toContain("err line 220");
    expect(dialog.textContent).not.toContain("err line 110");
    expect(within(dialog).getByText(/204 lines omitted/)).toBeTruthy();
    fireEvent.click(within(dialog).getByRole("button", { name: "View full text" }));
    await waitFor(() => expect(dialog.textContent).toContain("err line 110"));
    first.close();
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
    cleanup();

    setup({
      kind: "action",
      step: 1,
      action: action({
        tool: "skill",
        status: "failed",
        summary: "coding",
        error: "skill failed\nsecond line",
        truncated: true,
        omitted_bytes: 64,
        arguments: text('{"name":"coding"}'),
        output: text(undefined, false, 128),
      }),
    });
    const skillDialog = await waitFor(() => screen.getByRole("dialog", { name: /Skill/ }));
    expect(skillDialog.textContent).toContain("skill failed\nsecond line");
    expect(within(skillDialog).getByText("Output truncated; 64 B omitted.")).toBeTruthy();
  });

  it("clips long single-line shell commands and windows heredoc shell commands in summary mode", async () => {
    const longLine = `echo ${"a".repeat(220)}`;
    const first = setup({
      kind: "action",
      step: 1,
      action: action({
        arguments: text(JSON.stringify({ command: longLine })),
        output: text("ok"),
      }),
    });
    const dialog = await waitFor(() => screen.getByRole("dialog", { name: /Shell command/ }));
    expect(dialog.textContent).not.toContain(longLine);
    expect(dialog.textContent).toContain("…");
    fireEvent.click(within(dialog).getByRole("button", { name: "View full text" }));
    await waitFor(() => expect(dialog.textContent).toContain(longLine));
    first.close();
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
    cleanup();

    const heredoc = [
      "cat <<'EOF' > out.txt",
      ...Array.from({ length: 220 }, (_, i) => `body ${i + 1}`),
      "EOF",
    ].join("\n");
    setup({
      kind: "action",
      step: 1,
      action: action({
        arguments: text(JSON.stringify({ command: heredoc })),
        output: text("ok"),
      }),
    });
    const secondDialog = await waitFor(() => screen.getByRole("dialog", { name: /Shell command/ }));
    expect(secondDialog.textContent).toContain("cat <<'EOF' > out.txt");
    expect(secondDialog.textContent).not.toContain("body 110");
    expect(within(secondDialog).getByText(/206 lines omitted/)).toBeTruthy();
    fireEvent.click(within(secondDialog).getByRole("button", { name: "View full text" }));
    await waitFor(() => expect(secondDialog.textContent).toContain("body 110"));
  });

  it("does not treat MCP tools with built-in names as shell, skill, or process_start", async () => {
    const h = setup({
      kind: "action",
      step: 1,
      action: action({
        tool: "skill",
        server: "mcp-1",
        summary: "mcp-1: skill",
        arguments: text('{"name":"remote"}'),
        output: text("remote output"),
      }),
    });
    const dialog = await waitFor(() => screen.getByRole("dialog", { name: /mcp-1: skill/ }));
    expect(within(dialog).getByText("remote output")).toBeTruthy();
    expect(within(dialog).queryByRole("button", { name: "Load and view full text" })).toBeNull();
    expect(within(dialog).getByRole("button", { name: "Copy" })).toBeTruthy();
    expect(h.detailCalls()).toHaveLength(0);
  });

  it("clears and re-announces the live region on consecutive copies", async () => {
    const firstCopy = deferred<void>();
    const secondCopy = deferred<void>();
    let copyCount = 0;
    const writeText = vi.fn(() => {
      copyCount += 1;
      return copyCount === 1 ? firstCopy.promise : secondCopy.promise;
    });
    const originalClipboard = Object.getOwnPropertyDescriptor(navigator, "clipboard");
    Object.defineProperty(navigator, "clipboard", {
      configurable: true,
      value: { writeText },
    });
    try {
      setup({ kind: "usage" }, { trace: runTrace({ usage: USAGE }) });
      const dialog = await waitFor(() => screen.getByRole("dialog", { name: "Model and usage" }));
      const live = dialog.querySelector('[aria-live="polite"]');
      if (!live) throw new Error("missing live region");
      const copyButton = within(dialog).getByRole("button", { name: "Copy stats" });

      fireEvent.click(copyButton);
      firstCopy.resolve();
      await waitFor(() => expect(live.textContent).toBe("Copied"));

      fireEvent.click(copyButton);
      await waitFor(() => expect(live.textContent).toBe(""));
      secondCopy.resolve();
      await waitFor(() => expect(live.textContent).toBe("Copied"));
    } finally {
      if (originalClipboard) Object.defineProperty(navigator, "clipboard", originalClipboard);
      else Reflect.deleteProperty(navigator, "clipboard");
    }
  });

  it("shows step and source chips on a web/action sheet and renders localized labels", async () => {
    setLocale("zh-CN");
    const trace = runTrace({ run: runItem({ status: "succeeded" }) });
    setup(
      {
        kind: "action",
        step: 1,
        action: action({
          status: "failed",
          exit_code: 2,
          error: "失败原因",
          arguments: text('{"command":"false"}'),
          output: text(""),
        }),
      },
      { trace },
    );
    const dialog = await waitFor(() => screen.getByRole("dialog", { name: /终端命令/ }));
    expect(within(dialog).getByText("退出码 2")).toBeTruthy();
    expect(within(dialog).getByText("第 1 步")).toBeTruthy();
  });

  it("marks sibling layers inert on narrow viewports while keeping desktop siblings interactive", async () => {
    const wide = setup({ kind: "usage" });
    await waitFor(() => screen.getByRole("dialog", { name: "Model and usage" }));
    expect(Boolean(wide.view.container.inert)).toBe(false);
    cleanup();

    const restore = stubNarrowViewport();
    try {
      const mobile = setup({ kind: "usage" });
      await waitFor(() => screen.getByRole("dialog", { name: "Model and usage" }));
      expect(mobile.view.container.inert).toBe(true);
    } finally {
      restore();
    }
  });

  const CONTEXT = {
    step: 2,
    used: 53_760,
    limit: 128_000,
    fixed: 10_752,
    memory: 5_376,
    conversation: 29_568,
    actions: 8_064,
  };

  function contextAnswer(
    overrides: Partial<typeof CONTEXT> | null = CONTEXT,
    run = "r1",
  ): RunContextResult {
    return overrides === null ? { run } : { run, context: { ...CONTEXT, ...overrides } };
  }

  it("lazily loads run_context once for the usage target and folds the breakdown with the keyboard", async () => {
    const h = setup(
      { kind: "usage" },
      {
        trace: runTrace({ usage: USAGE }),
        answer: (name) => {
          if (name === "run_context") return contextAnswer();
          throw new Error(`unexpected ${name}`);
        },
      },
    );
    const dialog = await waitFor(() => screen.getByRole("dialog", { name: "Model and usage" }));
    const toggle = await waitFor(() =>
      within(dialog).getByRole("button", { name: /Current context/ }),
    );
    expect(h.calls.filter((call) => call.name === "run_context")).toHaveLength(1);
    expect(toggle.tagName).toBe("BUTTON");
    expect(toggle.getAttribute("type")).toBe("button");
    expect(toggle.getAttribute("aria-expanded")).toBe("false");
    expect(toggle.textContent).toContain("42%");
    const controls = toggle.getAttribute("aria-controls");
    expect(controls).toBeTruthy();
    const panel = dialog.querySelector(`#${controls}`) as HTMLElement | null;
    expect(panel).toBeTruthy();
    expect(panel?.hidden).toBe(true);
    expect(within(dialog).queryByText("Fixed instructions and tools")).toBeNull();

    fireEvent.click(toggle);
    await waitFor(() => expect(toggle.getAttribute("aria-expanded")).toBe("true"));
    expect(panel?.hidden).toBe(false);
    expect(within(dialog).getByText("53.8K of 128K used")).toBeTruthy();
    expect(within(dialog).getByText("Fixed instructions and tools")).toBeTruthy();
    expect(within(dialog).getByText("Memory")).toBeTruthy();
    expect(within(dialog).getByText("Conversation and files")).toBeTruthy();
    expect(within(dialog).getByText("Action results")).toBeTruthy();
    expect(within(dialog).getByText(compactTokens(CONTEXT.fixed))).toBeTruthy();
    expect(within(dialog).getByText(compactTokens(CONTEXT.memory))).toBeTruthy();
    expect(within(dialog).getByText(compactTokens(CONTEXT.conversation))).toBeTruthy();
    expect(within(dialog).getByText(compactTokens(CONTEXT.actions))).toBeTruthy();
    const segments = dialog.querySelectorAll("[data-context-seg]");
    expect(segments).toHaveLength(4);
    expect((segments[0] as HTMLElement).style.getPropertyValue("--context-grow")).toBe(
      String(CONTEXT.fixed),
    );
    expect(within(dialog).getByLabelText("Breakdown of current usage")).toBeTruthy();

    fireEvent.keyDown(toggle, { key: "Enter", repeat: true });
    fireEvent.keyDown(toggle, { key: " ", ctrlKey: true });
    expect(toggle.getAttribute("aria-expanded")).toBe("true");
    fireEvent.keyDown(toggle, { key: "Enter" });
    await waitFor(() => expect(toggle.getAttribute("aria-expanded")).toBe("false"));
    expect(panel?.hidden).toBe(true);
    fireEvent.keyDown(toggle, { key: " " });
    await waitFor(() => expect(toggle.getAttribute("aria-expanded")).toBe("true"));
    expect(panel?.hidden).toBe(false);

    pressEscape();
    await waitFor(() => expect(h.onClose).toHaveBeenCalledOnce());
  });

  it("omits zero-value segments from the bar while keeping all four rows", async () => {
    setup(
      { kind: "usage" },
      {
        trace: runTrace({ usage: USAGE }),
        answer: (name) => {
          if (name === "run_context") return contextAnswer({ memory: 0, actions: 0 });
          throw new Error(`unexpected ${name}`);
        },
      },
    );
    const dialog = await waitFor(() => screen.getByRole("dialog", { name: "Model and usage" }));
    const toggle = await waitFor(() =>
      within(dialog).getByRole("button", { name: /Current context/ }),
    );
    fireEvent.click(toggle);
    await waitFor(() => expect(toggle.getAttribute("aria-expanded")).toBe("true"));
    const segments = dialog.querySelectorAll("[data-context-seg]");
    expect(segments).toHaveLength(2);
    expect(dialog.querySelector('[data-context-seg="fixed"]')).not.toBeNull();
    expect(dialog.querySelector('[data-context-seg="conversation"]')).not.toBeNull();
    expect(dialog.querySelector('[data-context-seg="memory"]')).toBeNull();
    expect(dialog.querySelector('[data-context-seg="actions"]')).toBeNull();
    const rows = within(dialog).getByLabelText("Breakdown of current usage");
    expect(rows.querySelectorAll("[data-context-swatch]")).toHaveLength(4);
    expect(within(rows).getAllByText("0")).toHaveLength(2);
  });

  it("does not prefetch run_context for other detail targets", async () => {
    const h = setup(
      { kind: "action", step: 1, action: action() },
      {
        answer: (name) => {
          throw new Error(`unexpected ${name}`);
        },
      },
    );
    await waitFor(() => screen.getByRole("dialog", { name: /Shell command/ }));
    expect(h.calls.filter((call) => call.name === "run_context")).toHaveLength(0);
  });

  it("renders nothing while context is missing, loading, failed, or incomplete", async () => {
    const absent = setup(
      { kind: "usage" },
      {
        trace: runTrace({ usage: USAGE }),
        answer: (name) => {
          if (name === "run_context") return contextAnswer(null);
          throw new Error(`unexpected ${name}`);
        },
      },
    );
    let dialog = await waitFor(() => screen.getByRole("dialog", { name: "Model and usage" }));
    await waitFor(() =>
      expect(absent.calls.some((call) => call.name === "run_context")).toBe(true),
    );
    await Promise.resolve();
    expect(dialog.querySelector("[data-run-context]")).toBeNull();
    expect(within(dialog).queryByRole("button", { name: /Current context/ })).toBeNull();
    cleanup();

    const gate = deferred<RunContextResult>();
    const loading = setup(
      { kind: "usage" },
      {
        trace: runTrace({ usage: USAGE }),
        answer: (name) => {
          if (name === "run_context") return gate.promise;
          throw new Error(`unexpected ${name}`);
        },
      },
    );
    dialog = await waitFor(() => screen.getByRole("dialog", { name: "Model and usage" }));
    expect(dialog.querySelector("[data-run-context]")).toBeNull();
    expect(dialog.textContent).not.toContain("Loading");
    gate.resolve(contextAnswer({ limit: 0 }));
    await waitFor(() =>
      expect(loading.calls.some((call) => call.name === "run_context")).toBe(true),
    );
    await Promise.resolve();
    expect(dialog.querySelector("[data-run-context]")).toBeNull();
    cleanup();

    const failed = setup(
      { kind: "usage" },
      {
        trace: runTrace({ usage: USAGE }),
        answer: (name) => {
          if (name === "run_context") return Promise.reject(new Error("boom"));
          throw new Error(`unexpected ${name}`);
        },
      },
    );
    dialog = await waitFor(() => screen.getByRole("dialog", { name: "Model and usage" }));
    await waitFor(() =>
      expect(failed.calls.some((call) => call.name === "run_context")).toBe(true),
    );
    await Promise.resolve();
    expect(dialog.querySelector("[data-run-context]")).toBeNull();
    expect(within(dialog).queryByRole("alert")).toBeNull();
  });

  it("ignores a late run_context answer after switching Runs", async () => {
    const first = deferred<RunContextResult>();
    const second = deferred<RunContextResult>();
    const command = vi.fn(async (name: string, args?: object) => {
      if (name !== "run_context") throw new Error(`unexpected ${name}`);
      return (args as { run?: string } | undefined)?.run === "r1" ? first.promise : second.promise;
    });
    const commands = { command } as unknown as Commands;
    let setRun!: (value: string) => void;
    render(() => {
      const [run, set] = createSignal("r1");
      setRun = set;
      return (
        <Show when={run()} keyed>
          {(value) => (
            <RunDetailSheet
              run={value}
              commands={commands}
              target={{ kind: "usage" }}
              trace={runTrace({ usage: USAGE })}
              cache={new Map()}
              onClose={() => {}}
              onOpenConversation={() => {}}
              onOpenApproval={() => {}}
              onImage={() => {}}
            />
          )}
        </Show>
      );
    });
    await waitFor(() => screen.getByRole("dialog", { name: "Model and usage" }));
    await waitFor(() => expect(command).toHaveBeenCalledTimes(1));
    setRun("r2");
    await waitFor(() => expect(command).toHaveBeenCalledTimes(2));
    second.resolve(contextAnswer({ limit: 64_000 }, "r2"));
    const nextDialog = await waitFor(() => screen.getByRole("dialog", { name: "Model and usage" }));
    const toggle = await waitFor(() =>
      within(nextDialog).getByRole("button", { name: /Current context/ }),
    );
    expect(toggle.textContent).toContain("84%");
    first.resolve(contextAnswer({ limit: 128_000 }, "r1"));
    await Promise.resolve();
    await Promise.resolve();
    expect(toggle.textContent).toContain("84%");
    fireEvent.click(toggle);
    await waitFor(() => expect(toggle.getAttribute("aria-expanded")).toBe("true"));
    expect(within(nextDialog).getByText("53.8K of 64K used")).toBeTruthy();
    expect(within(nextDialog).queryByText("53.8K of 128K used")).toBeNull();
  });

  it("refreshes run_context when the same Run advances and keeps the open fold", async () => {
    const first = contextAnswer({
      step: 1,
      used: 50_000,
      fixed: 5_000,
      memory: 0,
      conversation: 40_000,
      actions: 5_000,
    });
    const second = contextAnswer({
      step: 2,
      used: 60_000,
      fixed: 6_000,
      memory: 0,
      conversation: 48_000,
      actions: 6_000,
    });
    let calls = 0;
    const command = vi.fn(async (name: string) => {
      if (name !== "run_context") throw new Error(`unexpected ${name}`);
      calls += 1;
      return calls === 1 ? first : second;
    });
    const commands = { command } as unknown as Commands;
    const [trace, setTrace] = createSignal(runTrace({ usage: USAGE, step_count: 1 }));
    render(() => (
      <RunDetailSheet
        run="r1"
        commands={commands}
        target={{ kind: "usage" }}
        trace={trace()}
        cache={new Map()}
        onClose={() => {}}
        onOpenConversation={() => {}}
        onOpenApproval={() => {}}
        onImage={() => {}}
      />
    ));
    const dialog = await waitFor(() => screen.getByRole("dialog", { name: "Model and usage" }));
    const toggle = await waitFor(() =>
      within(dialog).getByRole("button", { name: /Current context/ }),
    );
    expect(toggle.textContent).toContain("39%");
    fireEvent.click(toggle);
    await waitFor(() => expect(toggle.getAttribute("aria-expanded")).toBe("true"));
    expect(within(dialog).getByText("50K of 128K used")).toBeTruthy();

    // The same Run advances: both step_count and input usage change.
    setTrace(
      runTrace({
        usage: {
          ...USAGE,
          uncached_input: USAGE.uncached_input + 1_000_000,
        },
        step_count: 2,
      }),
    );
    await waitFor(() => expect(calls).toBe(2));
    await waitFor(() => expect(toggle.textContent).toContain("47%"));
    expect(toggle.getAttribute("aria-expanded")).toBe("true");
    expect(within(dialog).getByText("60K of 128K used")).toBeTruthy();

    // A trace update with the same progress signature does not refetch.
    setTrace(
      runTrace({
        usage: {
          ...USAGE,
          uncached_input: USAGE.uncached_input + 1_000_000,
        },
        step_count: 2,
        cwd: "/work/project",
      }),
    );
    await Promise.resolve();
    expect(calls).toBe(2);
  });

  it("resets the context fold when the sheet switches Runs", async () => {
    const requested: string[] = [];
    const command = vi.fn(async (name: string, args?: object) => {
      if (name !== "run_context") throw new Error(`unexpected ${name}`);
      const run = (args as { run: string }).run;
      requested.push(run);
      return contextAnswer({}, run);
    });
    const commands = { command } as unknown as Commands;
    const [run, setRun] = createSignal("r1");
    render(() => (
      <Show when={run()} keyed>
        {(value) => (
          <RunDetailSheet
            run={value}
            commands={commands}
            target={{ kind: "usage" }}
            trace={runTrace({ usage: USAGE })}
            cache={new Map()}
            onClose={() => {}}
            onOpenConversation={() => {}}
            onOpenApproval={() => {}}
            onImage={() => {}}
          />
        )}
      </Show>
    ));
    const dialog = await waitFor(() => screen.getByRole("dialog", { name: "Model and usage" }));
    const toggle = await waitFor(() =>
      within(dialog).getByRole("button", { name: /Current context/ }),
    );
    fireEvent.click(toggle);
    await waitFor(() => expect(toggle.getAttribute("aria-expanded")).toBe("true"));
    setRun("r2");
    await waitFor(() => expect(requested).toEqual(["r1", "r2"]));
    const nextToggle = await waitFor(() =>
      within(screen.getByRole("dialog", { name: "Model and usage" })).getByRole("button", {
        name: /Current context/,
      }),
    );
    await waitFor(() => expect(nextToggle.getAttribute("aria-expanded")).toBe("false"));
  });

  it("copies stats by visible range and formats the breakdown with compactTokens", async () => {
    const { writeText } = stubClipboard();
    setup(
      { kind: "usage" },
      {
        trace: runTrace({ usage: USAGE, run: runItem({ model: "deepseek-flash" }) }),
        answer: (name) => {
          if (name === "run_context") return contextAnswer();
          throw new Error(`unexpected ${name}`);
        },
      },
    );
    const dialog = await waitFor(() => screen.getByRole("dialog", { name: "Model and usage" }));
    const toggle = await waitFor(() =>
      within(dialog).getByRole("button", { name: /Current context/ }),
    );
    const copyButton = within(dialog).getByRole("button", { name: "Copy stats" });
    fireEvent.click(copyButton);
    await waitFor(() => expect(writeText).toHaveBeenCalledTimes(1));
    let copied = String(writeText.mock.calls[0]?.[0]);
    expect(copied).toContain("Current context: 42% (53.8K / 128K)");
    expect(copied).not.toContain("Fixed instructions and tools:");
    expect(copied).not.toContain("53,760");
    expect(copied).not.toContain("10,752");

    fireEvent.click(toggle);
    await waitFor(() => expect(within(dialog).getByText("53.8K of 128K used")).toBeTruthy());
    fireEvent.click(copyButton);
    await waitFor(() => expect(writeText).toHaveBeenCalledTimes(2));
    copied = String(writeText.mock.calls[1]?.[0]);
    expect(copied).toContain("Current context: 42% (53.8K / 128K)");
    expect(copied).toContain(`Fixed instructions and tools: ${compactTokens(CONTEXT.fixed)}`);
    expect(copied).toContain(`Memory: ${compactTokens(CONTEXT.memory)}`);
    expect(copied).toContain(`Conversation and files: ${compactTokens(CONTEXT.conversation)}`);
    expect(copied).toContain(`Action results: ${compactTokens(CONTEXT.actions)}`);
    expect(copied).not.toContain("10,752");
    expect(copied).not.toContain("53,760");
  });

  it("keeps copy stats unchanged without a complete context breakdown", async () => {
    const { writeText } = stubClipboard();
    setup(
      { kind: "usage" },
      {
        trace: runTrace({ usage: USAGE, run: runItem({ model: "deepseek-flash" }) }),
        answer: (name) => {
          if (name === "run_context") return contextAnswer(null);
          throw new Error(`unexpected ${name}`);
        },
      },
    );
    const dialog = await waitFor(() => screen.getByRole("dialog", { name: "Model and usage" }));
    await waitFor(() =>
      expect(within(dialog).queryByRole("button", { name: /Current context/ })).toBeNull(),
    );
    fireEvent.click(within(dialog).getByRole("button", { name: "Copy stats" }));
    await waitFor(() => expect(writeText).toHaveBeenCalledTimes(1));
    const copied = String(writeText.mock.calls[0]?.[0]);
    expect(copied).toContain("Model: deepseek-flash");
    expect(copied).toContain("Usage: 5.27M");
    expect(copied).toContain("Cache hit: 47.9%");
    expect(copied).not.toContain("Current context");
  });

  it("uses the approved copy with no forbidden terms or exclamation marks in both locales", async () => {
    for (const locale of ["zh-CN", "en-US"] as const) {
      setLocale(locale);
      setup(
        { kind: "usage" },
        {
          trace: runTrace({ usage: USAGE }),
          answer: (name) => {
            if (name === "run_context") return contextAnswer();
            throw new Error(`unexpected ${name}`);
          },
        },
      );
      const dialog = await waitFor(() =>
        screen.getByRole("dialog", { name: locale === "zh-CN" ? "模型与用量" : "Model and usage" }),
      );
      const toggle = await waitFor(() =>
        within(dialog).getByRole("button", {
          name: locale === "zh-CN" ? /当前上下文/ : /Current context/,
        }),
      );
      fireEvent.click(toggle);
      await waitFor(() => expect(toggle.getAttribute("aria-expanded")).toBe("true"));
      const section = toggle.closest("section");
      expect(section).toBeTruthy();
      const text = section?.textContent ?? "";
      if (locale === "zh-CN") {
        expect(within(dialog).getByLabelText("已用部分的构成")).toBeTruthy();
        expect(text).toContain("当前上下文");
        expect(text).toContain("已用 53.8K / 128K");
        expect(text).toContain("固定设定与工具");
        expect(text).toContain("记忆");
        expect(text).toContain("对话与文件");
        expect(text).toContain("操作结果");
      } else {
        expect(within(dialog).getByLabelText("Breakdown of current usage")).toBeTruthy();
        expect(text).toContain("Current context");
        expect(text).toContain("53.8K of 128K used");
        expect(text).toContain("Fixed instructions and tools");
        expect(text).toContain("Memory");
        expect(text).toContain("Conversation and files");
        expect(text).toContain("Action results");
      }
      expect(text).not.toMatch(/[!！]/);
      expect(text).not.toMatch(/System Prompt|Schema|Token Envelope|KV Cache|Token/i);
      cleanup();
    }
  });

  it("keeps the phone hit area, forced-colors border, and reduced motion on the context row", () => {
    const sheets = readAllSheets();
    const path = "pages/chat/ui/RunDetailSheet.css";
    const base = findRules(".run-detail-sheet__context-toggle", { path }, sheets);
    expect(base.some((rule) => declValue(rule, "min-height") === "var(--h-ctl-md)")).toBe(true);
    const phone = findRules(
      ".run-detail-sheet__context-toggle",
      { path, media: "(max-width: 900px)" },
      sheets,
    );
    expect(phone.some((rule) => declValue(rule, "min-height") === "var(--h-ctl-lg)")).toBe(true);
    expect(phone.some((rule) => declValue(rule, "min-width") === "var(--h-ctl-lg)")).toBe(true);
    const forced = findRules(
      ".run-detail-sheet__context-toggle",
      { path, media: /forced-colors\s*:\s*active/ },
      sheets,
    );
    expect(forced.some((rule) => declValue(rule, "border") === "1px solid ButtonText")).toBe(true);
    const reduced = findRules(
      ".run-detail-sheet__context-chevron",
      { path, media: /prefers-reduced-motion\s*:\s*reduce/ },
      sheets,
    );
    expect(reduced.some((rule) => declValue(rule, "transition") === "none")).toBe(true);
    const bar = findRules(".run-detail-sheet__context-bar", { path }, sheets);
    expect(bar.some((rule) => declValue(rule, "height") === "var(--sp-2)")).toBe(true);
    expect(bar.some((rule) => declValue(rule, "gap") === "2px")).toBe(true);
    expect(bar.some((rule) => declValue(rule, "background") === "var(--raised)")).toBe(true);
    const seg = findRules(".run-detail-sheet__context-seg", { path }, sheets);
    expect(seg.some((rule) => declValue(rule, "flex-grow") === "var(--context-grow)")).toBe(true);
    expect(seg.some((rule) => declValue(rule, "flex-basis") === "0")).toBe(true);
  });
});
