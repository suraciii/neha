import { cleanup, fireEvent, render, screen, waitFor, within } from "@solidjs/testing-library";
import { createRoot, createSignal, flush, Show } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { createRunDetailsOverlay } from "@/app/model/runDetailsOverlay";
import type {
  Commands,
  Computer,
  RunListItem,
  RunTraceResult,
  TraceAction,
  TraceText,
  Usage,
} from "@/shared/api";
import { setLocale, t } from "@/shared/i18n";
import { forgetShortcutLayers } from "@/shared/lib/interaction";
import { stubMatchMedia } from "@/test/browserEnv";
import type { DirectInspectTarget } from "../model/surface";
import DirectRunDetailSheet from "./DirectRunDetailSheet";
import RunDetailSheet from "./RunDetailSheet";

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
    action_count: 2,
    has_reasoning: false,
    has_details: true,
    total_tokens: 5_270_000,
    ...overrides,
  };
}

function runTrace(overrides: Partial<RunTraceResult> = {}): RunTraceResult {
  return {
    run: runItem(),
    step_count: 1,
    steps: [
      {
        step: 1,
        omitted_actions: 0,
        actions: [action()],
      },
    ],
    has_earlier: false,
    has_later: false,
    ...overrides,
  };
}

const USAGE: Usage = {
  uncached_input: 3_000,
  cache_read: 41_400,
  cache_write: 600,
  output: 3_200,
  reasoning: 0,
  web_search_requests: 0,
};

function deferred<T>() {
  let resolve!: (value: T) => void;
  let reject!: (error: unknown) => void;
  const promise = new Promise<T>((res, rej) => {
    resolve = res;
    reject = rej;
  });
  return { promise, resolve, reject };
}

type Handler = (name: string, args: unknown) => unknown | Promise<unknown>;

function setup(
  options: {
    run?: string;
    target?: DirectInspectTarget;
    answer?: Handler;
    opener?: HTMLButtonElement;
    onViewFullRun?: (trigger: HTMLElement) => void;
    computers?: Computer[];
    stepBackRef?: (fn: (() => boolean) | undefined) => void;
  } = {},
) {
  const calls: Array<{ name: string; args: unknown }> = [];
  const command = vi.fn(async (name: string, args?: object) => {
    calls.push({ name, args });
    if (options.answer) return (await options.answer(name, args)) as never;
    if (name === "run_trace") {
      return runTrace({
        usage: USAGE,
        steps: [
          {
            step: 1,
            omitted_actions: 0,
            actions: [
              action({ action: "a1", summary: "cargo test -p neha" }),
              action({ action: "a2", summary: "cargo fmt" }),
            ],
          },
        ],
      }) as never;
    }
    if (name === "run_context") {
      return { run: options.run ?? "r1" } as never;
    }
    if (name === "background_process_list") return { sessions: [] } as never;
    throw new Error(`unexpected ${name}`);
  });
  const commands = { command } as unknown as Commands;
  const onClose = vi.fn();
  const onViewFullRun = options.onViewFullRun ?? vi.fn();
  const [run, setRun] = createSignal(options.run ?? "r1");
  const [target, setTarget] = createSignal<DirectInspectTarget>(
    options.target ?? { kind: "usage" },
  );
  const [open, setOpen] = createSignal(true);
  const view = render(() => (
    <div>
      <Show when={open()}>
        <DirectRunDetailSheet
          run={run()}
          target={target()}
          commands={commands}
          computers={options.computers}
          opener={options.opener}
          stepBackRef={options.stepBackRef}
          onClose={() => {
            onClose();
            setOpen(false);
          }}
          onViewFullRun={onViewFullRun}
        />
      </Show>
    </div>
  ));
  flush();
  return {
    view,
    calls,
    command,
    onClose,
    onViewFullRun,
    setRun: (next: string) => flush(() => setRun(next)),
    setTarget: (next: DirectInspectTarget) => flush(() => setTarget(next)),
    close: () => setOpen(false),
    traceCalls: () => calls.filter((call) => call.name === "run_trace"),
  };
}

beforeEach(() => {
  setLocale("en-US");
  history.replaceState({}, "");
});

afterEach(() => {
  cleanup();
  forgetShortcutLayers();
  vi.restoreAllMocks();
  setLocale("en-US");
  history.replaceState({}, "");
});

describe("DirectRunDetailSheet", () => {
  it("renders the shared sheet skeleton while loading, then the usage detail without the full reader", async () => {
    const gate = deferred<RunTraceResult>();
    const h = setup({
      answer: (name) => {
        if (name === "run_trace") return gate.promise;
        if (name === "run_context") return { run: "r1" };
        throw new Error(`unexpected ${name}`);
      },
    });
    await waitFor(() => expect(document.querySelector("[data-run-detail-sheet]")).not.toBeNull());
    expect(document.querySelector("[data-run-details]")).toBeNull();
    expect(
      document
        .querySelector("[data-run-detail-sheet]")
        ?.parentElement?.classList.contains("run-detail-sheet-layer"),
    ).toBe(true);
    expect(screen.getByRole("status").textContent).toContain("Loading…");
    expect(document.querySelector("[data-usage-legend]")).toBeNull();
    expect(h.traceCalls()).toHaveLength(1);
    expect(h.traceCalls()[0]?.args).toEqual({ run: "r1", direction: "backward", limit: 20 });

    gate.resolve(runTrace({ usage: USAGE }));
    const dialog = await waitFor(() => screen.getByRole("dialog", { name: "Model and usage" }));
    expect(dialog.classList.contains("run-detail-sheet")).toBe(true);
    expect(document.querySelector("[data-run-details]")).toBeNull();
    expect(dialog.querySelector("[data-usage-legend]")).not.toBeNull();
    expect(h.traceCalls()).toHaveLength(1);
  });

  it("keeps a calm error skeleton with Retry when the trace fails", async () => {
    let attempts = 0;
    const h = setup({
      answer: (name) => {
        if (name !== "run_trace") throw new Error(`unexpected ${name}`);
        attempts += 1;
        if (attempts === 1) return Promise.reject(new Error("offline"));
        return runTrace({ usage: USAGE });
      },
    });
    const alert = await waitFor(() => screen.getByRole("alert"));
    expect(alert.textContent).toContain("This could not be loaded.");
    expect(document.querySelector("[data-run-detail-sheet]")).not.toBeNull();
    expect(document.querySelector("[data-run-details]")).toBeNull();
    fireEvent.click(within(alert).getByRole("button", { name: "Try again" }));
    await waitFor(() =>
      expect(screen.getByRole("dialog", { name: "Model and usage" })).toBeTruthy(),
    );
    expect(h.traceCalls()).toHaveLength(2);
  });

  it("resolves an action in the first page and offers View full process to the caller", async () => {
    const opener = document.createElement("button");
    document.body.append(opener);
    opener.focus();
    const onViewFullRun = vi.fn();
    const h = setup({
      target: { kind: "action", action: "a2" },
      opener,
      onViewFullRun,
    });
    const dialog = await waitFor(() => screen.getByRole("dialog", { name: /Shell command/ }));
    expect(dialog.textContent).toContain("cargo fmt");
    expect(h.traceCalls()).toHaveLength(1);
    const viewFull = within(dialog).getByRole("button", { name: "View full process →" });
    fireEvent.click(viewFull);
    expect(onViewFullRun).toHaveBeenCalledWith(viewFull);
    fireEvent.click(within(dialog).getByRole("button", { name: "Close" }));
    await waitFor(() => expect(h.onClose).toHaveBeenCalledTimes(1));
    await waitFor(() => expect(document.activeElement).toBe(opener));
    opener.remove();
  });

  it("locates an action outside the first page with backward pages and renders it", async () => {
    const h = setup({
      target: { kind: "action", action: "a1" },
      answer: (name, args) => {
        if (name === "run_context") return { run: "r1" };
        if (name !== "run_trace") throw new Error(`unexpected ${name}`);
        const request = args as { step_cursor?: number };
        if (request.step_cursor === undefined) {
          return runTrace({
            step_count: 5,
            has_earlier: true,
            steps: [
              {
                step: 5,
                omitted_actions: 0,
                actions: [action({ action: "a5", summary: "latest action" })],
              },
            ],
          });
        }
        return runTrace({
          step_count: 5,
          has_earlier: false,
          steps: [
            {
              step: 4,
              omitted_actions: 0,
              actions: [action({ action: "a1", summary: "older action" })],
            },
          ],
        });
      },
    });
    const dialog = await waitFor(() => screen.getByRole("dialog", { name: /Shell command/ }));
    expect(dialog.textContent).toContain("older action");
    expect(h.traceCalls()).toHaveLength(2);
    expect(h.traceCalls()[1]?.args).toMatchObject({
      run: "r1",
      step_cursor: 4,
      direction: "backward",
      limit: 20,
    });
  });

  it("switches actions and usage in place without refetching run_trace", async () => {
    const h = setup({ target: { kind: "action", action: "a1" } });
    const first = await waitFor(() => screen.getByRole("dialog", { name: /Shell command/ }));
    expect(first.textContent).toContain("cargo test -p neha");
    expect(h.traceCalls()).toHaveLength(1);

    h.setTarget({ kind: "action", action: "a2" });
    await waitFor(() => {
      const dialog = screen.getByRole("dialog", { name: /Shell command/ });
      expect(dialog.textContent).toContain("cargo fmt");
    });
    expect(h.traceCalls()).toHaveLength(1);

    h.setTarget({ kind: "usage" });
    await waitFor(() =>
      expect(screen.getByRole("dialog", { name: "Model and usage" })).toBeTruthy(),
    );
    expect(h.traceCalls()).toHaveLength(1);
    expect(h.calls.filter((call) => call.name === "run_context")).toHaveLength(1);
  });

  it("ignores late trace and locate responses after switching Run or target", async () => {
    const firstTrace = deferred<RunTraceResult>();
    const h = setup({
      run: "r1",
      target: { kind: "action", action: "a9" },
      answer: (name, args) => {
        if (name === "run_context") return { run: "r2" };
        if (name !== "run_trace") throw new Error(`unexpected ${name}`);
        const request = args as { run?: string; step_cursor?: number };
        if (request.run === "r1") return firstTrace.promise;
        return runTrace({
          run: runItem({ run: "r2" }),
          usage: USAGE,
          steps: [
            {
              step: 1,
              omitted_actions: 0,
              actions: [action({ action: "a9", summary: "second run action" })],
            },
          ],
        });
      },
    });
    h.setRun("r2");
    const dialog = await waitFor(() => screen.getByRole("dialog", { name: /Shell command/ }));
    expect(dialog.textContent).toContain("second run action");
    expect(h.traceCalls().map((call) => (call.args as { run: string }).run)).toEqual(["r1", "r2"]);
    firstTrace.resolve(
      runTrace({
        run: runItem({ run: "r1" }),
        has_earlier: true,
        steps: [
          {
            step: 9,
            omitted_actions: 0,
            actions: [action({ action: "a9", summary: "stale first run" })],
          },
        ],
      }),
    );
    await Promise.resolve();
    expect(screen.getByRole("dialog", { name: /Shell command/ }).textContent).toContain(
      "second run action",
    );
    expect(screen.queryByText(/stale first run/)).toBeNull();
  });

  it("drops a late locate page when the target changes before it lands", async () => {
    const locate = deferred<RunTraceResult>();
    const h = setup({
      target: { kind: "action", action: "a9" },
      answer: (name, args) => {
        if (name === "run_context") return { run: "r1" };
        if (name !== "run_trace") throw new Error(`unexpected ${name}`);
        const request = args as { step_cursor?: number };
        if (request.step_cursor === undefined) {
          return runTrace({
            usage: USAGE,
            has_earlier: true,
            step_count: 3,
            steps: [
              {
                step: 3,
                omitted_actions: 0,
                actions: [action({ action: "a3", summary: "latest" })],
              },
            ],
          });
        }
        return locate.promise;
      },
    });
    await waitFor(() => expect(document.querySelector("[data-run-detail-sheet]")).not.toBeNull());
    h.setTarget({ kind: "usage" });
    const dialog = await waitFor(() => screen.getByRole("dialog", { name: "Model and usage" }));
    expect(dialog.querySelector("[data-usage-legend]")).not.toBeNull();
    locate.resolve(
      runTrace({
        step_count: 3,
        has_earlier: false,
        steps: [
          {
            step: 2,
            omitted_actions: 0,
            actions: [action({ action: "a9", summary: "late located action" })],
          },
        ],
      }),
    );
    await Promise.resolve();
    expect(screen.getByRole("dialog", { name: "Model and usage" })).toBeTruthy();
    expect(screen.queryByText(/late located action/)).toBeNull();
  });

  it("recovers when switching to a valid target after a target lookup fails", async () => {
    const h = setup({ target: { kind: "action", action: "a9" } });
    const alert = await waitFor(() => screen.getByRole("alert"));
    expect(alert.textContent).toContain("This could not be loaded.");
    expect(h.traceCalls()).toHaveLength(1);

    h.setTarget({ kind: "action", action: "a2" });
    const dialog = await waitFor(() => screen.getByRole("dialog", { name: /Shell command/ }));
    expect(dialog.textContent).toContain("cargo fmt");
    expect(h.traceCalls()).toHaveLength(1);

    h.setTarget({ kind: "usage" });
    await waitFor(() =>
      expect(screen.getByRole("dialog", { name: "Model and usage" })).toBeTruthy(),
    );
    expect(h.traceCalls()).toHaveLength(1);
  });

  it("reloads after an initial trace failure when the target changes", async () => {
    let attempts = 0;
    const h = setup({
      target: { kind: "usage" },
      answer: (name) => {
        if (name === "run_context") return { run: "r1" };
        if (name !== "run_trace") throw new Error(`unexpected ${name}`);
        attempts += 1;
        if (attempts === 1) return Promise.reject(new Error("offline"));
        return runTrace({ usage: USAGE });
      },
    });
    await waitFor(() => screen.getByRole("alert"));
    h.setTarget({ kind: "action", action: "a1" });
    const dialog = await waitFor(() => screen.getByRole("dialog", { name: /Shell command/ }));
    expect(dialog.textContent).toContain("cargo test -p neha");
    expect(h.traceCalls()).toHaveLength(2);
  });

  it("retries a missing action by fetching a fresh trace", async () => {
    let attempts = 0;
    const h = setup({
      target: { kind: "action", action: "a9" },
      answer: (name) => {
        if (name === "run_context") return { run: "r1" };
        if (name !== "run_trace") throw new Error(`unexpected ${name}`);
        attempts += 1;
        if (attempts === 1) {
          return runTrace({
            usage: USAGE,
            steps: [
              {
                step: 1,
                omitted_actions: 0,
                actions: [action({ action: "a1" })],
              },
            ],
          });
        }
        return runTrace({
          usage: USAGE,
          steps: [
            {
              step: 1,
              omitted_actions: 0,
              actions: [action({ action: "a9", summary: "recovered action" })],
            },
          ],
        });
      },
    });
    const alert = await waitFor(() => screen.getByRole("alert"));
    expect(h.traceCalls()).toHaveLength(1);
    fireEvent.click(within(alert).getByRole("button", { name: "Try again" }));
    const dialog = await waitFor(() => screen.getByRole("dialog", { name: /Shell command/ }));
    expect(dialog.textContent).toContain("recovered action");
    expect(h.traceCalls()).toHaveLength(2);
  });

  it("ignores a trace response that lands after unmount", async () => {
    const gate = deferred<RunTraceResult>();
    const h = setup({
      answer: (name) => {
        if (name === "run_trace") return gate.promise;
        if (name === "run_context") return { run: "r1" };
        throw new Error(`unexpected ${name}`);
      },
    });
    await waitFor(() => expect(document.querySelector("[data-run-detail-sheet]")).not.toBeNull());
    h.close();
    gate.resolve(runTrace({ usage: USAGE }));
    await Promise.resolve();
    await Promise.resolve();
    flush();
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(screen.queryByRole("status")).toBeNull();
  });

  it("ignores a locate page that lands after unmount", async () => {
    const locate = deferred<RunTraceResult>();
    const h = setup({
      target: { kind: "action", action: "a9" },
      answer: (name, args) => {
        if (name === "run_context") return { run: "r1" };
        if (name !== "run_trace") throw new Error(`unexpected ${name}`);
        const request = args as { step_cursor?: number };
        if (request.step_cursor === undefined) {
          return runTrace({
            usage: USAGE,
            has_earlier: true,
            step_count: 2,
            steps: [
              {
                step: 2,
                omitted_actions: 0,
                actions: [action({ action: "a2" })],
              },
            ],
          });
        }
        return locate.promise;
      },
    });
    await waitFor(() => expect(h.traceCalls()).toHaveLength(2));
    h.close();
    locate.resolve(
      runTrace({
        usage: USAGE,
        has_earlier: false,
        step_count: 2,
        steps: [
          {
            step: 1,
            omitted_actions: 0,
            actions: [action({ action: "a9", summary: "late located action" })],
          },
        ],
      }),
    );
    await Promise.resolve();
    await Promise.resolve();
    flush();
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(screen.queryByRole("alert")).toBeNull();
  });

  it("keeps the mounted sheet and context request when the same target is resent", async () => {
    const h = setup({ target: { kind: "usage" } });
    const first = await waitFor(() => screen.getByRole("dialog", { name: "Model and usage" }));
    await waitFor(() =>
      expect(h.calls.filter((call) => call.name === "run_context")).toHaveLength(1),
    );
    h.setTarget({ kind: "usage" });
    await Promise.resolve();
    flush();
    expect(screen.getByRole("dialog", { name: "Model and usage" })).toBe(first);
    expect(h.calls.filter((call) => call.name === "run_context")).toHaveLength(1);
  });

  it("uses the Computer display name for a cross-machine error", async () => {
    const pluto: Computer = {
      id: "p2",
      owner: "u1",
      kind: "local",
      online: true,
      working_dir: "/work",
      name: "Pluto",
      sharing: "exclusive",
      space: false,
      screen: true,
      app_control: true,
      permissions: [],
      asleep: false,
      starting: false,
      supports_grants: true,
      supports_full_access: false,
      supports_cwd: true,
      path_style: "posix",
    };
    const h = setup({
      target: { kind: "action", action: "a1" },
      computers: [pluto],
      answer: (name) => {
        if (name === "run_context") return { run: "r1" };
        if (name !== "run_trace") throw new Error(`unexpected ${name}`);
        return runTrace({
          usage: USAGE,
          steps: [
            {
              step: 1,
              omitted_actions: 0,
              actions: [
                action({
                  action: "a1",
                  computer: "p2",
                  status: "failed",
                  error: "this Bot has no grant for that Computer",
                }),
              ],
            },
          ],
        });
      },
    });
    const dialog = await waitFor(() => screen.getByRole("dialog", { name: /Shell command/ }));
    expect(dialog.textContent).toContain(
      t("chat.activity.computerNoAccessNamed", { computer: "Pluto" }),
    );
    expect(h.traceCalls()).toHaveLength(1);
  });

  it("forwards stepBackRef to the mounted RunDetailSheet", async () => {
    const stepBackRef = vi.fn();
    setup({ target: { kind: "usage" }, stepBackRef });
    await waitFor(() => screen.getByRole("dialog", { name: "Model and usage" }));
    expect(stepBackRef).toHaveBeenCalled();
    expect(typeof stepBackRef.mock.calls.at(-1)?.[0]).toBe("function");
  });

  it("keeps the direct sheet open when phone Back leaves full text", async () => {
    stubMatchMedia({ width: 390 });
    history.replaceState({}, "");
    const trigger = document.createElement("button");
    document.body.append(trigger);
    let overlay!: ReturnType<typeof createRunDetailsOverlay>;
    let dispose!: () => void;
    createRoot((stop) => {
      dispose = stop;
      overlay = createRunDetailsOverlay({ isMobile: () => true });
    });
    flush(() => overlay.openInspect("r1", { kind: "action", action: "a1" }, trigger));
    const longOutput = Array.from({ length: 240 }, (_, index) => `line ${index + 1}`).join("\n");
    const commands = {
      command: vi.fn(async (name: string) => {
        if (name === "run_trace") {
          return runTrace({
            usage: USAGE,
            steps: [
              {
                step: 1,
                omitted_actions: 0,
                actions: [action({ action: "a1", output: text(longOutput) })],
              },
            ],
          });
        }
        if (name === "run_context") return { run: "r1" };
        throw new Error(`unexpected ${name}`);
      }),
    } as unknown as Commands;
    render(() => (
      <DirectRunDetailSheet
        run="r1"
        target={{ kind: "action", action: "a1" }}
        commands={commands}
        stepBackRef={overlay.stepBackRef}
        onClose={overlay.close}
      />
    ));
    const dialog = await waitFor(() => screen.getByRole("dialog", { name: /Shell command/ }));
    fireEvent.click(within(dialog).getByRole("button", { name: "View full text" }));
    await waitFor(() => expect(within(dialog).getByRole("button", { name: "Back" })).toBeTruthy());
    const back = new Promise<void>((resolve) => {
      window.addEventListener("popstate", () => resolve(), { once: true });
    });
    history.back();
    await back;
    await Promise.resolve();
    flush();
    expect(screen.getByRole("dialog", { name: /Shell command/ })).toBeTruthy();
    expect(within(dialog).queryByRole("button", { name: "Back" })).toBeNull();
    expect(overlay.run()).toBe("r1");
    expect(history.state).toMatchObject({ nehaRunDetails: "r1" });
    dispose();
    trigger.remove();
    history.replaceState({}, "");
  });

  it("lets the direct shell footer wrap on a narrow screen", async () => {
    stubMatchMedia({ width: 390 });
    setup({ target: { kind: "action", action: "a1" }, onViewFullRun: vi.fn() });
    const dialog = await waitFor(() => screen.getByRole("dialog", { name: /Shell command/ }));
    const footer = dialog.querySelector("footer");
    expect(footer).not.toBeNull();
    expect(footer?.classList.contains("run-detail-sheet__foot--shell")).toBe(false);
    expect(within(dialog).getByRole("button", { name: "View full process →" })).toBeTruthy();
  });
});

describe("RunDetailSheet direct history ownership", () => {
  it("skips its own phone history step when ownHistory is false and still shows View full process", async () => {
    stubMatchMedia({ queries: { "(max-width: 900px)": true }, width: 390 });
    const push = vi.spyOn(history, "pushState");
    const onClose = vi.fn();
    const onViewFullRun = vi.fn();
    const commands = {
      command: vi.fn(async (name: string) => {
        if (name === "run_context") return { run: "r1" };
        throw new Error(`unexpected ${name}`);
      }),
    } as unknown as Commands;
    render(() => (
      <RunDetailSheet
        run="r1"
        commands={commands}
        target={{ kind: "usage" }}
        trace={runTrace({ usage: USAGE })}
        cache={new Map()}
        ownHistory={false}
        onViewFullRun={onViewFullRun}
        onClose={onClose}
        onOpenConversation={vi.fn()}
        onOpenApproval={vi.fn()}
        onImage={vi.fn()}
      />
    ));
    const dialog = await waitFor(() => screen.getByRole("dialog", { name: "Model and usage" }));
    expect(push).not.toHaveBeenCalled();
    expect(history.state).toEqual({});
    const viewFull = within(dialog).getByRole("button", { name: "View full process →" });
    fireEvent.click(viewFull);
    expect(onViewFullRun).toHaveBeenCalledWith(viewFull);
    fireEvent.click(within(dialog).getByRole("button", { name: "Close" }));
    expect(onClose).toHaveBeenCalledTimes(1);
    expect(push).not.toHaveBeenCalled();
  });
});
