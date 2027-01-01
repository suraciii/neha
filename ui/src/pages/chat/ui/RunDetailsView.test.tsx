import { cleanup, fireEvent, render, screen, waitFor, within } from "@solidjs/testing-library";
import { createRoot, createSignal, Show } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, onTestFinished, vi } from "vitest";
import { createRunDetailsOverlay } from "@/app/model/runDetailsOverlay";
import type {
  ActionDetail,
  ApprovalCard,
  Commands,
  Computer,
  RunItemDetail,
  RunItemDetailResult,
  RunListItem,
  RunStatus,
  RunTrace,
  RunTraceResult,
  StepReasoningDetail,
  TraceAction,
  TraceStep,
  TraceText,
  Usage,
} from "@/shared/api";
import { ProtocolError } from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import {
  closeShortcutLayer,
  createNarrowViewport,
  forgetShortcutLayers,
  shortcutFor,
} from "@/shared/lib/interaction";
import { stubMatchMedia } from "@/test/browserEnv";
import RunDetailsView from "./RunDetailsView";

function text(value?: string, inlined = true): TraceText {
  return { text: value, inlined, bytes: value?.length ?? 4_096 };
}

const computers: Computer[] = [
  {
    id: "c1",
    owner: "u1",
    kind: "hosted",
    online: true,
    working_dir: "/work",
    name: "Default Computer",
    sharing: "shared",
    space: true,
    screen: false,
    app_control: false,
    permissions: [],
    asleep: false,
    starting: false,
    supports_grants: true,
    supports_full_access: false,
    supports_cwd: true,
    path_style: "posix",
  },
  {
    id: "c2",
    owner: "u1",
    kind: "local",
    online: true,
    working_dir: "/Users/ada",
    name: "My MacBook",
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
  },
];

function action(overrides: Partial<TraceAction> = {}): TraceAction {
  return {
    action: "a1",
    tool: "shell",
    status: "succeeded",
    summary: "printf hello",
    arguments: text('{"command":"printf hello"}'),
    output: text("hello"),
    truncated: false,
    omitted_bytes: 0,
    ...overrides,
  };
}

function step(overrides: Partial<TraceStep> = {}): TraceStep {
  return { step: 1, omitted_actions: 0, actions: [], ...overrides };
}

function reasonedStep(index: number): TraceStep {
  return step({
    step: index,
    usage: {
      uncached_input: 0,
      cache_read: 0,
      cache_write: 0,
      output: 0,
      reasoning: 1,
      web_search_requests: 0,
    },
    reasoning: { provided: false, redacted: true, inlined: false, bytes: 0, omitted_bytes: 0 },
  });
}

function runItem(overrides: Partial<RunListItem> = {}): RunListItem {
  return {
    run: "r1",
    chat: "h1",
    bot: "b1",
    message: "m1",
    origin: "user",
    status: "failed",
    action_count: 1,
    has_reasoning: false,
    has_details: true,
    total_tokens: 12_480,
    ...overrides,
  };
}

function trace(overrides: Partial<RunTraceResult> = {}): RunTraceResult {
  return {
    run: runItem(),
    step_count: 0,
    steps: [],
    has_earlier: false,
    has_later: false,
    ...overrides,
  };
}

type Answer = (name: string, args: unknown) => unknown | Promise<unknown>;

const keyListeners = new Set<(event: KeyboardEvent) => void>();

function setup(
  initial: RunTraceResult,
  answer?: Answer,
  onOpenRun?: (run: string, trigger: HTMLElement) => void,
  onOpenSettingsModels?: () => void,
  known: Computer[] = [],
  focusAction: string | null = null,
  bots: { id: string; name: string; computer?: string | null }[] = [],
  initialScrollTop: number | null = null,
) {
  const calls: Array<{ name: string; args: unknown }> = [];
  const command = vi.fn(async (name: string, args?: object) => {
    calls.push({ name, args });
    if (answer) return (await answer(name, args)) as never;
    if (name === "run_trace") return initial as never;
    throw new Error(`unexpected ${name}`);
  });
  const commands = { command } as unknown as Commands;
  const onClose = vi.fn();
  // The shell owns this dispatch in the client. Keep the same path so Escape
  // is checked against the real shortcut layer rather than a component listener.
  const onKeyDown = (event: KeyboardEvent) => {
    const press = shortcutFor(event);
    if (press?.id !== "escape" || event.defaultPrevented) return;
    if (closeShortcutLayer()) event.preventDefault();
  };
  keyListeners.add(onKeyDown);
  document.addEventListener("keydown", onKeyDown);
  const view = render(() => (
    <RunDetailsView
      run="r1"
      focusAction={focusAction}
      initialScrollTop={initialScrollTop}
      commands={commands}
      computers={known}
      bots={bots}
      onClose={onClose}
      onOpenRun={onOpenRun}
      onOpenSettingsModels={onOpenSettingsModels}
    />
  ));
  return { view, calls, command, onClose };
}

function setupResponsive(initial: RunTraceResult, initialWidth: number, answer?: Answer) {
  const media = stubMatchMedia({ width: initialWidth });
  history.replaceState({ chat: "h1" }, "");
  const calls: Array<{ name: string; args: unknown }> = [];
  const command = vi.fn(async (name: string, args?: object) => {
    calls.push({ name, args });
    if (name === "run_trace") return initial as never;
    if (answer) return (await answer(name, args)) as never;
    throw new Error(`unexpected ${name}`);
  });
  const commands = { command } as unknown as Commands;
  let trigger: HTMLButtonElement | undefined;
  let overlay!: ReturnType<typeof createRunDetailsOverlay>;
  let disposeOverlay!: () => void;
  createRoot((dispose) => {
    disposeOverlay = dispose;
    const isMobile = createNarrowViewport();
    overlay = createRunDetailsOverlay({ isMobile });
  });
  onTestFinished(() => disposeOverlay());
  const view = render(() => (
    <div>
      <button
        type="button"
        data-open-run
        ref={(element) => {
          trigger = element;
        }}
        onClick={() => {
          if (trigger) overlay.open("r1", trigger);
        }}
      >
        Open run
      </button>
      <button type="button" data-chat-visible>
        Chat entry
      </button>
      <Show when={overlay.run()} keyed>
        {(run) => (
          <RunDetailsView
            run={run}
            focusAction={overlay.focusAction()}
            initialScrollTop={overlay.restoreScroll()}
            commands={commands}
            onClose={overlay.close}
            onBack={overlay.back}
            hasParent={overlay.hasParent()}
            onOpenRun={overlay.open}
          />
        )}
      </Show>
    </div>
  ));
  return { view, calls, command, overlay, media, trigger: () => trigger };
}

function setupMobile(initial: RunTraceResult, answer?: Answer) {
  return setupResponsive(initial, 390, answer);
}

function element<T extends Element>(container: HTMLElement, selector: string): T {
  const found = container.querySelector<T>(selector);
  if (!found) throw new Error(`no ${selector} in the view`);
  return found;
}

function button(container: HTMLElement, label: string): HTMLButtonElement {
  const found = [...container.querySelectorAll<HTMLButtonElement>("button")].find(
    (known) => known.textContent?.trim() === label,
  );
  if (!found) throw new Error(`no ${label} button in the view`);
  return found;
}

async function openUsage(view: { baseElement: HTMLElement }): Promise<HTMLElement> {
  await waitFor(() => expect(view.baseElement.querySelector("[data-usage-entry]")).toBeTruthy());
  fireEvent.click(element(view.baseElement, "[data-usage-entry]"));
  return await waitFor(() => screen.getByRole("dialog", { name: /Model and usage|模型与用量/ }));
}

function traceCalls(calls: Array<{ name: string; args: unknown }>): RunTrace[] {
  return calls.filter((call) => call.name === "run_trace").map((call) => call.args as RunTrace);
}

function detailCalls(calls: Array<{ name: string; args: unknown }>): RunItemDetail[] {
  return calls
    .filter((call) => call.name === "run_item_detail")
    .map((call) => call.args as RunItemDetail);
}

beforeEach(() => setLocale("en-US"));

afterEach(() => {
  cleanup();
  forgetShortcutLayers();
  for (const listener of keyListeners) document.removeEventListener("keydown", listener);
  keyListeners.clear();
  vi.restoreAllMocks();
  setLocale("en-US");
});

describe("RunDetailsView", () => {
  it("labels an entirely unpriced Run instead of showing $0.00 or Unknown", async () => {
    const initial = trace({
      run: runItem({ cost_micro_usd: 0, unpriced_calls: 1, provider_scope: "space" }),
    });
    const h = setup(initial);
    const usage = await openUsage(h.view);
    expect(usage.textContent).toContain("— (Model unpriced)");
    expect(usage.textContent).not.toContain("Unknown");
    expect(usage.textContent).not.toContain("$0.00");
    expect(h.view.baseElement.textContent).not.toContain("Unpriced");
  });

  it("localizes an entirely unpriced Run's cost label", async () => {
    setLocale("zh-CN");
    const initial = trace({
      run: runItem({ cost_micro_usd: 0, unpriced_calls: 1, provider_scope: "space" }),
    });
    const h = setup(initial);
    const usage = await openUsage(h.view);
    expect(usage.textContent).toContain("—（模型未定价）");
    expect(usage.textContent).not.toContain("未知");
    expect(usage.textContent).not.toContain("$0.00");
  });

  it("marks a partly unpriced Run with a plus suffix", async () => {
    const initial = trace({
      run: runItem({ cost_micro_usd: 2_500_000, unpriced_calls: 1, provider_scope: "space" }),
    });
    const h = setup(initial);
    const usage = await openUsage(h.view);
    expect(usage.textContent).toContain("$2.50+");
    expect(usage.textContent).not.toContain("Unpriced");
  });

  it("keeps a priced Provider's zero cost visible", async () => {
    const initial = trace({
      run: runItem({ cost_micro_usd: 0, provider_scope: "space" }),
    });
    const h = setup(initial);
    const usage = await openUsage(h.view);
    expect(usage.textContent).toContain("$0.00");
  });

  it("omits the duration dash when an active Run has no duration", async () => {
    const initial = trace({ run: runItem({ status: "running" }) });
    const h = setup(initial);
    await waitFor(() =>
      expect(element(h.view.baseElement, ".run-details__meta").textContent).toContain(
        "In progress",
      ),
    );
    expect(element(h.view.baseElement, ".run-details__meta").textContent).not.toContain("—");
  });

  it("offers Models settings when a Run failed on its Provider", async () => {
    const onOpenSettingsModels = vi.fn();
    const initial = trace({
      run: runItem({
        error: "the Provider rejected the credential (HTTP 401): invalid API key",
      }),
      steps: [step({ actions: [action()] })],
    });
    const { view } = setup(initial, undefined, undefined, onOpenSettingsModels);
    await waitFor(() => expect(button(view.baseElement, "Open Models settings")).toBeTruthy());
    const glance = element<HTMLElement>(view.baseElement, "[data-run-glance]");
    const error = element<HTMLElement>(view.baseElement, ".run-details__run-error");
    const steps = element<HTMLElement>(view.baseElement, ".run-details__steps");
    expect(glance.compareDocumentPosition(error) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    expect(error.compareDocumentPosition(steps) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
    fireEvent.click(button(view.baseElement, "Open Models settings"));
    expect(onOpenSettingsModels).toHaveBeenCalledOnce();
  });

  it("explains a queue-exhausted Run failure in Chinese without the raw sentence", async () => {
    const QUEUE_BUSY = "the Hosted Computer is busy and could not start right now";
    setLocale("zh-CN");
    const onOpenSettingsModels = vi.fn();
    const initial = trace({ run: runItem({ error: QUEUE_BUSY }) });
    const { view } = setup(initial, undefined, undefined, onOpenSettingsModels);
    await waitFor(() =>
      expect(view.baseElement.querySelector(".run-details__run-error")).toBeTruthy(),
    );
    const error = element<HTMLElement>(view.baseElement, ".run-details__run-error");
    expect(error.textContent).toContain("托管电脑正忙，暂时无法启动。");
    expect(view.baseElement.textContent).not.toContain(QUEUE_BUSY);
    // A queue failure is not a Model failure, so Models settings stay hidden.
    expect(() => button(view.baseElement, "Open Models settings")).toThrow();
    expect(onOpenSettingsModels).not.toHaveBeenCalled();
  });

  it("explains a queue-exhausted action failure in Chinese without the raw sentence", async () => {
    const QUEUE_BUSY = "the Hosted Computer is busy and could not start right now";
    setLocale("zh-CN");
    const initial = trace({
      steps: [
        step({
          actions: [
            action({ action: "a1", status: "failed", error: QUEUE_BUSY, output: text("") }),
          ],
        }),
      ],
    });
    const h = setup(initial);
    await waitFor(() =>
      expect(h.view.baseElement.querySelector('[data-action="a1"]')).toBeTruthy(),
    );
    const row = element<HTMLElement>(h.view.baseElement, '[data-action="a1"]');
    expect(row.textContent).toContain("托管电脑正忙，暂时无法启动。");
    expect(h.view.baseElement.textContent).not.toContain(QUEUE_BUSY);
    fireEvent.click(element<HTMLButtonElement>(row, "button"));
    const sheet = await waitFor(() => screen.getByRole("dialog", { name: /终端命令/ }));
    expect(sheet.textContent).toContain("托管电脑正忙，暂时无法启动。");
    expect(sheet.textContent).not.toContain(QUEUE_BUSY);
  });

  it("opens at the backward tail and renders the Step and action", async () => {
    const initial = trace({
      steps: [
        step({
          step: 2,
          actions: [
            action({
              action: "a2",
              summary: "printf tail",
              exit_code: 2,
              truncated: true,
              omitted_bytes: 128,
            }),
          ],
        }),
      ],
      has_earlier: true,
    });
    const h = setup(initial);

    await waitFor(() =>
      expect(h.view.baseElement.querySelector('[data-action="a2"]')).toBeTruthy(),
    );
    expect(traceCalls(h.calls)).toEqual([{ run: "r1", direction: "backward", limit: 20 }]);
    // Step rails name the Step and its token totals, while the flow stays a
    // pure list with one chevron per actionable row.
    expect(h.view.baseElement.textContent).toContain("Step 2");
    expect(h.view.baseElement.textContent).not.toContain("Reasoning text not provided");
    expect(h.view.baseElement.textContent).toContain("Shell command");
    expect(h.view.baseElement.textContent).toContain("printf tail");
    expect(element(h.view.baseElement, "[data-usage-entry]").textContent).toContain("12.5K");
    const row = element<HTMLElement>(h.view.baseElement, '[data-action="a2"]');
    const toggle = element<HTMLButtonElement>(row, "button");
    expect(toggle.querySelector(".run-details__go")).toBeTruthy();
    expect(toggle.getAttribute("aria-expanded")).toBeNull();
    fireEvent.click(toggle);
    const sheet = await waitFor(() => screen.getByRole("dialog", { name: /Shell command/ }));
    expect(sheet.textContent).toContain("exit 2");
    expect(sheet.textContent).toContain("Output truncated; 128 B omitted.");
    expect(sheet.textContent).toContain("128 B");
    fireEvent.click(within(sheet).getByRole("button", { name: "Close" }));
    await waitFor(() => expect(screen.queryByRole("dialog", { name: /Shell command/ })).toBeNull());
    fireEvent.click(element(h.view.baseElement, "[data-usage-entry]"));
    const usage = await waitFor(() => screen.getByRole("dialog", { name: "Model and usage" }));
    expect(usage.textContent).toContain("No per-counter token usage was recorded.");
    expect(h.view.baseElement.querySelector(".run-details__tech-fold")).toBeNull();
  });

  it("renders a plain truncation notice when truncated with zero omitted bytes", async () => {
    const initial = trace({
      steps: [
        step({
          step: 1,
          actions: [
            action({
              action: "a-cap",
              tool: "read_file",
              summary: "Read big.txt",
              truncated: true,
              omitted_bytes: 0,
            }),
          ],
        }),
      ],
    });
    const h = setup(initial);

    const dialog = within(h.view.baseElement);
    const toggle = await dialog.findByRole("button", { name: /Read big\.txt/ });
    fireEvent.click(toggle);
    expect(await dialog.findByText("Output truncated.")).toBeTruthy();
    expect(h.view.baseElement.textContent).not.toContain("0 B");
  });

  it("groups contiguous Actions by Computer once and keeps each call's machine accessible", async () => {
    const initial = trace({
      steps: [
        step({
          actions: [
            action({ action: "a1", computer: "c1" }),
            action({ action: "a2", computer: "c2" }),
            action({ action: "a3" }),
            action({ action: "a4", computer: "c2" }),
          ],
        }),
        step({ step: 2, actions: [action({ action: "a5", computer: "c2" })] }),
      ],
    });
    const h = setup(initial, undefined, undefined, undefined, computers);
    await waitFor(() =>
      expect(h.view.baseElement.querySelector('[data-action="a1"]')).toBeTruthy(),
    );

    // One heading opens each contiguous group: the two calls on My MacBook
    // share one heading even across a Step, and the second call on the Home
    // Computer opens a fresh group after the record operation.
    const headings = [
      ...h.view.baseElement.querySelectorAll<HTMLElement>(".run-details__computer-group"),
    ].map((group) => group.querySelector(".run-details__computer-heading")?.textContent);
    expect(headings).toEqual(["On Default Computer", "On My MacBook", "On My MacBook"]);
    // The group heading is not a call, so it stays out of the ordered list.
    expect(
      [...h.view.baseElement.querySelectorAll<HTMLElement>(".run-details__computer-group")].every(
        (group) => group.getAttribute("role") === "presentation",
      ),
    ).toBe(true);
    const row = (id: string) => element<HTMLElement>(h.view.baseElement, `[data-action="${id}"]`);
    expect(row("a1").querySelector(".run-details__computer-sr")?.textContent).toBe(
      "On Default Computer",
    );
    expect(row("a2").querySelector(".run-details__computer-sr")?.textContent).toBe("On My MacBook");
    // An MCP call or record operation runs on no Computer, so it claims none.
    expect(row("a3").querySelector(".run-details__computer-sr")).toBeNull();
    // The heading belongs to the call that opens its group, not to every call.
    expect(
      [...h.view.baseElement.querySelectorAll<HTMLElement>(".run-details__computer-group")].length,
    ).toBe(3);
  });

  it("attributes Home Computer calls after switching back from a granted Computer and localizes wake timeout", async () => {
    const initial = trace({
      steps: [
        step({
          step: 1,
          actions: [
            action({
              action: "a1",
              tool: "shell",
              computer: "c2",
              summary: "check local",
            }),
            action({
              action: "a2",
              tool: "read_file",
              status: "failed",
              summary: "screen.png",
              error: "the Computer did not come online in time",
            }),
          ],
        }),
      ],
    });
    const h = setup(initial, undefined, undefined, undefined, computers, null, [
      { id: "b1", name: "Neha", computer: "c1" },
    ]);
    await waitFor(() =>
      expect(h.view.baseElement.querySelector('[data-action="a2"]')).toBeTruthy(),
    );
    const headings = [
      ...h.view.baseElement.querySelectorAll<HTMLElement>(".run-details__computer-group"),
    ].map((group) => group.querySelector(".run-details__computer-heading")?.textContent);
    expect(headings).toEqual(["On My MacBook", "On Default Computer"]);
    const failedRow = element<HTMLElement>(h.view.baseElement, '[data-action="a2"]');
    expect(failedRow.querySelector(".run-details__error-line")?.textContent).toBe(
      "Default Computer did not come online in time.",
    );
  });

  it("shows a neutral restart note for a restart-closed unknown row", async () => {
    const marker = "[Service restarted — action result unknown]";
    const initial = trace({
      run: runItem({ status: "running" }),
      steps: [
        step({
          step: 1,
          actions: [
            action({
              action: "a1",
              tool: "shell",
              status: "unknown",
              summary: "check state",
              error: marker,
            }),
            action({
              action: "a2",
              tool: "read_file",
              status: "succeeded",
              summary: "notes.md",
            }),
          ],
        }),
      ],
    });
    const h = setup(initial);
    await waitFor(() =>
      expect(h.view.baseElement.querySelector('[data-action="a1"]')).toBeTruthy(),
    );
    const row = element<HTMLElement>(h.view.baseElement, '[data-action="a1"]');
    const button = within(row).getByRole("button");
    expect(button?.classList).toContain("run-details__row--noted");
    expect(button?.classList).not.toContain("run-details__row--error");
    expect(row.textContent).toContain("Service restarted before this step returned");
    expect(row.textContent).not.toContain(marker);

    // An ordinary unknown action gets no restart note.
    const ordinary = setup(
      trace({
        run: runItem({ status: "running" }),
        steps: [
          step({
            actions: [
              action({
                action: "a9",
                tool: "shell",
                status: "unknown",
                error: "the Computer went offline",
              }),
            ],
          }),
        ],
      }),
    );
    await waitFor(() =>
      expect(ordinary.view.baseElement.querySelector('[data-action="a9"]')).toBeTruthy(),
    );
    const ordinaryRow = element<HTMLElement>(ordinary.view.baseElement, '[data-action="a9"]');
    expect(
      within(ordinaryRow).queryByText("Service restarted before this step returned"),
    ).toBeNull();
    expect(within(ordinaryRow).getByRole("button")?.classList).not.toContain(
      "run-details__row--error",
    );
  });

  it("opens a restart-closed action with a neutral localized note and no raw marker", async () => {
    const marker = "[Service restarted — action result unknown]";
    const initial = trace({
      run: runItem({ status: "running" }),
      steps: [
        step({
          step: 1,
          actions: [
            action({
              action: "a1",
              tool: "shell",
              status: "unknown",
              summary: "check state",
              error: marker,
              output: text(undefined, false),
            }),
          ],
        }),
      ],
    });
    let detailCalls = 0;
    const h = setup(initial, (name) => {
      if (name === "run_trace") return initial;
      if (name !== "run_item_detail") throw new Error(`unexpected ${name}`);
      detailCalls += 1;
      return {
        run: "r1",
        action: {
          action: "a1",
          tool: "shell",
          arguments: { command: "sleep 10" },
          output: "restarted",
          truncated: false,
          omitted_bytes: 0,
          error: marker,
        },
      } satisfies RunItemDetailResult;
    });
    await waitFor(() =>
      expect(h.view.baseElement.querySelector('[data-action="a1"]')).toBeTruthy(),
    );
    const row = element<HTMLElement>(h.view.baseElement, '[data-action="a1"]');
    fireEvent.click(within(row).getByRole("button"));
    const sheet = await waitFor(() => screen.getByRole("dialog", { name: /Shell command/ }));
    await waitFor(() => expect(detailCalls).toBe(1));
    await waitFor(() =>
      expect(sheet.textContent).toContain("Service restarted before this step returned"),
    );
    expect(sheet.getElementsByClassName("run-detail-sheet__error-line").length).toBe(0);
    expect(sheet.textContent).not.toContain(marker);
    expect(sheet.querySelector('[role="note"]')?.textContent).toBe(
      "Service restarted before this step returned",
    );
  });

  it("shows a running action only while in_progress is true", async () => {
    const initial = trace({
      steps: [
        step({
          actions: [
            action({ action: "a1", status: "unknown", in_progress: true }),
            action({ action: "a2", status: "unknown" }),
            action({ action: "a3", status: "failed", in_progress: false }),
            action({ action: "a4", status: "succeeded" }),
            action({ action: "a5", status: "unknown", in_progress: false }),
          ],
        }),
      ],
    });
    const h = setup(initial);
    await waitFor(() =>
      expect(h.view.baseElement.querySelector('[data-action="a4"]')).toBeTruthy(),
    );
    const status = (id: string) =>
      element<HTMLElement>(h.view.baseElement, `[data-action="${id}"] .run-details__status`)
        .textContent;
    expect(status("a1")).toBe("In progress");
    expect(status("a2")).toBe("Unknown");
    expect(status("a3")).toBe("Failed");
    expect(status("a4")).toBe("Succeeded");
    expect(status("a5")).toBe("Unknown");
    const mark = (id: string) =>
      element<HTMLElement>(h.view.baseElement, `[data-action="${id}"] .run-status-mark`).dataset
        .status;
    expect(mark("a1")).toBe("running");
    expect(mark("a2")).toBe("unknown");
    expect(mark("a3")).toBe("failed");
    expect(mark("a4")).toBe("succeeded");
    expect(mark("a5")).toBe("unknown");
    expect(
      h.view.baseElement.querySelector('[data-action="a1"] .run-status-mark .spinner'),
    ).toBeTruthy();
    expect(
      element<HTMLElement>(
        h.view.baseElement,
        '[data-action="a3"] .run-status-mark .icon use',
      ).getAttribute("href"),
    ).toBe("/sprite.svg#i-alert");
  });

  it("localizes an in-progress action as Running in Chinese", async () => {
    setLocale("zh-CN");
    const initial = trace({
      steps: [
        step({
          actions: [
            action({ action: "a1", status: "unknown", in_progress: true }),
            action({ action: "a2", status: "unknown" }),
          ],
        }),
      ],
    });
    const h = setup(initial);
    await waitFor(() =>
      expect(
        element(h.view.baseElement, '[data-action="a1"] .run-details__status').textContent,
      ).toBe("进行中"),
    );
    expect(element(h.view.baseElement, '[data-action="a2"] .run-details__status').textContent).toBe(
      "未知",
    );
  });

  it("opens failed and timed-out details in the sheet, caches them, and retries a failed read", async () => {
    const first = action({
      action: "a1",
      status: "failed",
      arguments: text(undefined, false),
      output: text(undefined, false),
    });
    const second = action({
      action: "a2",
      status: "timed_out",
      arguments: text(undefined, false),
      output: text(undefined, false),
    });
    const initial = trace({ steps: [step({ actions: [first, second] })] });
    let secondAttempts = 0;
    const h = setup(initial, (name, args) => {
      if (name === "run_trace") return initial;
      if (name !== "run_item_detail") throw new Error(`unexpected ${name}`);
      const target = (args as RunItemDetail).target;
      if (target.kind !== "action") throw new Error("expected an action");
      if (target.action === "a1") {
        return {
          run: "r1",
          action: {
            action: "a1",
            tool: "shell",
            arguments: { command: "false" },
            output: "first full output",
            truncated: false,
            omitted_bytes: 0,
          } satisfies ActionDetail,
        } satisfies RunItemDetailResult;
      }
      secondAttempts += 1;
      if (secondAttempts === 1) throw new Error("read failed");
      return {
        run: "r1",
        action: {
          action: "a2",
          tool: "shell",
          arguments: { command: "sleep 10" },
          output: "second full output",
          truncated: false,
          omitted_bytes: 0,
        } satisfies ActionDetail,
      } satisfies RunItemDetailResult;
    });

    await waitFor(() =>
      expect(h.view.baseElement.querySelector('[data-action="a2"]')).toBeTruthy(),
    );
    const detailCount = (actionId: string) =>
      detailCalls(h.calls).filter(
        (call) => call.target.kind === "action" && call.target.action === actionId,
      ).length;
    // No detail is fetched until the reader opens a row's sheet.
    expect(detailCalls(h.calls)).toEqual([]);
    expect(h.view.baseElement.textContent).not.toContain("first full output");
    expect(h.view.baseElement.textContent).not.toContain("second full output");
    const firstRow = element<HTMLElement>(h.view.baseElement, '[data-action="a1"]');
    const firstToggle = element<HTMLButtonElement>(firstRow, "button");
    expect(firstToggle.getAttribute("aria-expanded")).toBeNull();
    expect(firstRow.textContent).toContain("Failed");

    fireEvent.click(firstToggle);
    const firstSheet = await waitFor(() => screen.getByRole("dialog", { name: /Shell command/ }));
    await waitFor(() => expect(firstSheet.textContent).toContain("first full output"));
    expect(detailCount("a1")).toBe(1);

    fireEvent.click(within(firstSheet).getByRole("button", { name: "Close" }));
    await waitFor(() => expect(screen.queryByRole("dialog", { name: /Shell command/ })).toBeNull());
    fireEvent.click(element<HTMLButtonElement>(firstRow, "button"));
    const reopened = await waitFor(() => screen.getByRole("dialog", { name: /Shell command/ }));
    expect(reopened.textContent).toContain("first full output");
    expect(detailCount("a1")).toBe(1);
    fireEvent.click(within(reopened).getByRole("button", { name: "Close" }));
    await waitFor(() => expect(screen.queryByRole("dialog", { name: /Shell command/ })).toBeNull());

    const secondRow = element<HTMLElement>(h.view.baseElement, '[data-action="a2"]');
    const secondToggle = element<HTMLButtonElement>(secondRow, "button");
    expect(secondRow.textContent).toContain("Timed out");
    fireEvent.click(secondToggle);
    const secondSheet = await waitFor(() => screen.getByRole("dialog", { name: /Shell command/ }));
    await waitFor(() => expect(within(secondSheet).getByRole("alert")).toBeTruthy());
    expect(secondSheet.textContent).toContain("The action details could not be loaded.");
    expect(detailCount("a2")).toBe(1);
    fireEvent.click(within(secondSheet).getByRole("button", { name: "Try again" }));
    await waitFor(() => expect(secondSheet.textContent).toContain("second full output"));
    expect(detailCount("a2")).toBe(2);
    fireEvent.click(within(secondSheet).getByRole("button", { name: "Close" }));
    await waitFor(() => expect(screen.queryByRole("dialog", { name: /Shell command/ })).toBeNull());
    fireEvent.click(element<HTMLButtonElement>(secondRow, "button"));
    const secondAgain = await waitFor(() => screen.getByRole("dialog", { name: /Shell command/ }));
    expect(secondAgain.textContent).toContain("second full output");
    expect(detailCount("a2")).toBe(2);
  });

  it("loads earlier steps from the smallest Step and restores the viewport anchor", async () => {
    const initial = trace({
      steps: [reasonedStep(2), reasonedStep(3)],
      has_earlier: true,
    });
    const h = setup(initial, (name, args) => {
      if (name !== "run_trace") throw new Error(`unexpected ${name}`);
      const request = args as RunTrace;
      if (request.step_cursor === 1) {
        return trace({ steps: [reasonedStep(1)], has_earlier: false, has_later: true });
      }
      return initial;
    });
    await waitFor(() => expect(h.view.baseElement.querySelector('[data-step="3"]')).toBeTruthy());

    let anchorTop = 40;
    const rect = (top: number) =>
      ({
        top,
        bottom: top + 20,
        left: 0,
        right: 100,
        width: 100,
        height: 20,
        x: 0,
        y: top,
        toJSON: () => ({}),
      }) as DOMRect;
    vi.spyOn(Element.prototype, "getBoundingClientRect").mockImplementation(function (
      this: Element,
    ) {
      if (this.classList.contains("run-details__body")) {
        return { ...rect(0), top: 0, bottom: 800, height: 800 } as DOMRect;
      }
      if (this instanceof HTMLElement && this.dataset.stepTitle === "2") return rect(anchorTop);
      return rect(0);
    });
    const body = element<HTMLElement>(h.view.baseElement, ".run-details__body");
    body.scrollTop = 100;

    fireEvent.click(button(h.view.baseElement, "Load earlier steps"));
    expect(traceCalls(h.calls).at(-1)).toEqual({
      run: "r1",
      step_cursor: 1,
      direction: "backward",
      limit: 20,
    });
    anchorTop = 140;
    await waitFor(() => expect(h.view.baseElement.querySelector('[data-step="1"]')).toBeTruthy());
    await Promise.resolve();
    expect(body.scrollTop).toBe(200);
    expect(
      [...h.view.baseElement.querySelectorAll<HTMLElement>(".run-details__step")].map(
        (known) => known.dataset.step,
      ),
    ).toEqual(["1", "2", "3"]);
  });

  it("continues a backward action cursor inside the same Step", async () => {
    const initial = trace({
      steps: [
        step({
          step: 2,
          omitted_actions: 2,
          actions: [action({ action: "a3" }), action({ action: "a4" })],
        }),
      ],
      has_earlier: true,
      next_action_cursor: 2,
    });
    const h = setup(initial, (name, args) => {
      if (name !== "run_trace") throw new Error(`unexpected ${name}`);
      const request = args as RunTrace;
      if (request.action_cursor === 2) {
        return trace({
          steps: [
            step({
              step: 2,
              omitted_actions: 0,
              actions: [action({ action: "a1" }), action({ action: "a2" })],
            }),
          ],
          has_earlier: false,
          has_later: false,
        });
      }
      return initial;
    });
    await waitFor(() =>
      expect(h.view.baseElement.querySelector('[data-action="a4"]')).toBeTruthy(),
    );

    fireEvent.click(button(h.view.baseElement, "Load earlier steps"));
    expect(traceCalls(h.calls).at(-1)).toEqual({
      run: "r1",
      step_cursor: 2,
      action_cursor: 2,
      direction: "backward",
      limit: 20,
    });
    await waitFor(() =>
      expect(h.view.baseElement.querySelector('[data-action="a1"]')).toBeTruthy(),
    );
    expect(
      [...h.view.baseElement.querySelectorAll<HTMLElement>(".run-details__action")].map(
        (known) => known.dataset.action,
      ),
    ).toEqual(["a1", "a2", "a3", "a4"]);
    expect(h.view.baseElement.querySelectorAll(".run-details__step")).toHaveLength(1);
    expect(h.view.baseElement.querySelector(".run-details__page")).toBeNull();
  });

  it("keeps a redacted Thinking row static and loads a provided one once in the sheet", async () => {
    const initial = trace({
      steps: [
        step({
          step: 1,
          usage: {
            uncached_input: 0,
            cache_read: 0,
            cache_write: 0,
            output: 0,
            reasoning: 5,
            web_search_requests: 0,
          },
          reasoning: {
            provided: false,
            redacted: true,
            inlined: false,
            bytes: 0,
            omitted_bytes: 0,
          },
        }),
        step({
          step: 2,
          reasoning: {
            provided: true,
            redacted: true,
            preview: "First thought",
            inlined: false,
            bytes: 5_000,
            omitted_bytes: 128,
          },
        }),
        step({ step: 3 }),
      ],
    });
    const h = setup(initial, (name, args) => {
      if (name === "run_trace") return initial;
      if (name !== "run_item_detail") throw new Error(`unexpected ${name}`);
      const target = (args as RunItemDetail).target;
      if (target.kind !== "step" || target.step !== 2) throw new Error("wrong Step");
      return {
        run: "r1",
        reasoning: {
          step: 2,
          provided: true,
          redacted: true,
          text: "The full reasoning text.",
          omitted_bytes: 128,
        } satisfies StepReasoningDetail,
      } satisfies RunItemDetailResult;
    });

    await waitFor(() => expect(element(h.view.baseElement, '[data-step="2"]')).toBeTruthy());
    // A redacted Thinking row has no preview, no button, and no chevron.
    expect(h.view.baseElement.textContent).not.toContain("Reasoning text not provided");
    const missing = element<HTMLElement>(h.view.baseElement, '[data-reasoning="1"]');
    expect(missing.querySelector("button")).toBeNull();
    expect(missing.textContent).not.toContain("Reasoning text not provided");
    const provided = element<HTMLElement>(h.view.baseElement, '[data-reasoning="2"]');
    expect(provided.textContent).toContain("First thought");
    expect(provided.textContent).toContain("4.9 KB");
    const reasoningToggle = element<HTMLButtonElement>(provided, "button");
    expect(reasoningToggle.querySelector(".run-details__go")).toBeTruthy();
    fireEvent.click(reasoningToggle);
    const sheet = await waitFor(() => screen.getByRole("dialog", { name: "Reasoning" }));
    await waitFor(() => expect(sheet.textContent).toContain("The full reasoning text."));
    expect(sheet.textContent).toContain("128 B");
    expect(detailCalls(h.calls)).toEqual([{ run: "r1", target: { kind: "step", step: 2 } }]);
    fireEvent.click(within(sheet).getByRole("button", { name: "Close" }));
    await waitFor(() => expect(screen.queryByRole("dialog", { name: "Reasoning" })).toBeNull());
    fireEvent.click(element<HTMLButtonElement>(provided, "button"));
    const reopened = await waitFor(() => screen.getByRole("dialog", { name: "Reasoning" }));
    expect(reopened.textContent).toContain("The full reasoning text.");
    expect(detailCalls(h.calls)).toHaveLength(1);
    // A trailing Step with neither a call nor reasoning is the reply's own
    // closing text: it draws no empty "Step 3" row.
    expect(h.view.baseElement.querySelector('[data-step="3"]')).toBeNull();
  });

  it("opens an action screenshot in the root's FileLightbox without a download", async () => {
    const initial = trace({
      steps: [step({ actions: [action({ image: "sha256" })] })],
    });
    const h = setup(initial);
    await waitFor(() =>
      expect(h.view.baseElement.querySelector('[data-action="a1"]')).toBeTruthy(),
    );
    const row = element<HTMLElement>(h.view.baseElement, '[data-action="a1"]');
    fireEvent.click(element<HTMLButtonElement>(row, "button"));
    const sheet = await waitFor(() => screen.getByRole("dialog", { name: /Shell command/ }));
    fireEvent.click(within(sheet).getByRole("button", { name: "Screenshot" }));

    await waitFor(() =>
      expect(h.view.baseElement.querySelector(".file-lightbox [role='dialog']")).toBeTruthy(),
    );
    const lightbox = element<HTMLElement>(h.view.baseElement, ".file-lightbox [role='dialog']");
    const image = element<HTMLImageElement>(lightbox, "img");
    expect(image.getAttribute("src")).toBe("/api/runs/r1/actions/a1/image");
    expect(image.alt).toBe("Screenshot");
    expect(lightbox.querySelector("a[download]")).toBeNull();
    expect(document.body.contains(lightbox)).toBe(true);
    expect(sheet.compareDocumentPosition(lightbox) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
  });

  it("renders background work with a trusted title and opens the chosen child Run", async () => {
    const titled = runItem({
      run: "child-1",
      title: "Audit logs",
      status: "running",
      started_at: "2026-01-01T12:00:00.000Z",
      action_count: 2,
    });
    const untitled = runItem({
      run: "child-2",
      status: "succeeded",
      started_at: "2026-01-01T12:01:00.000Z",
      action_count: 1,
    });
    const onOpenRun = vi.fn();
    const h = setup(trace({ subagents: [titled, untitled] }), undefined, onOpenRun);

    await waitFor(() =>
      expect(h.view.baseElement.querySelector(".run-details__subagents")).toBeTruthy(),
    );
    expect(h.view.baseElement.textContent).toContain("Background work");
    const row = element<HTMLButtonElement>(
      h.view.baseElement,
      '[data-run-details-subagent="child-1"]',
    );
    expect(row.textContent).toContain("In progress");
    expect(row.textContent).toContain("2 calls");
    expect(row.textContent).toContain("Audit logs");
    expect(row.textContent).not.toContain("child-1");
    expect(row.textContent).not.toContain("—");
    const fallbackRow = element<HTMLButtonElement>(
      h.view.baseElement,
      '[data-run-details-subagent="child-2"]',
    );
    expect(fallbackRow.textContent).not.toContain("child-2");
    fireEvent.click(row);
    expect(onOpenRun).toHaveBeenCalledWith("child-1", row);
  });

  it("stops offering an edge once the loaded range covers it", async () => {
    const initial = trace({
      steps: [reasonedStep(2), reasonedStep(3)],
      has_earlier: true,
      has_later: false,
    });
    const h = setup(initial, (name, args) => {
      if (name !== "run_trace") throw new Error(`unexpected ${name}`);
      const request = args as RunTrace;
      if (request.step_cursor === 1) {
        return trace({ steps: [reasonedStep(1)], has_earlier: false, has_later: true });
      }
      return initial;
    });
    await waitFor(() => expect(element(h.view.baseElement, '[data-step="3"]')).toBeTruthy());
    fireEvent.click(button(h.view.baseElement, "Load earlier steps"));
    await waitFor(() => expect(element(h.view.baseElement, '[data-step="1"]')).toBeTruthy());
    expect(
      [...h.view.baseElement.querySelectorAll("button")].some(
        (known) => known.textContent?.trim() === "Load earlier steps",
      ),
    ).toBe(false);
    expect(
      [...h.view.baseElement.querySelectorAll("button")].some(
        (known) => known.textContent?.trim() === "Load newer steps",
      ),
    ).toBe(false);
  });

  it("stops offering a later edge once the loaded range covers it", async () => {
    const initial = trace({
      steps: [reasonedStep(1), reasonedStep(2)],
      has_earlier: false,
      has_later: true,
    });
    const h = setup(initial, (name, args) => {
      if (name !== "run_trace") throw new Error(`unexpected ${name}`);
      const request = args as RunTrace;
      if (request.step_cursor === 3) {
        return trace({ steps: [reasonedStep(3)], has_earlier: true, has_later: false });
      }
      return initial;
    });
    await waitFor(() => expect(element(h.view.baseElement, '[data-step="2"]')).toBeTruthy());
    fireEvent.click(button(h.view.baseElement, "Load newer steps"));
    await waitFor(() => expect(element(h.view.baseElement, '[data-step="3"]')).toBeTruthy());
    expect(
      [...h.view.baseElement.querySelectorAll("button")].some(
        (known) =>
          known.textContent?.trim() === "Load earlier steps" ||
          known.textContent?.trim() === "Load newer steps",
      ),
    ).toBe(false);
  });

  it("pages forward through a large Step without skipping its unloaded actions", async () => {
    const all = Array.from({ length: 50 }, (_, index) =>
      action({ action: `a${index + 1}`, summary: `printf ${index + 1}` }),
    );
    const page = (start: number, end: number, next?: number): RunTraceResult =>
      trace({
        steps: [
          step({
            step: 1,
            omitted_actions: all.length - (end - start),
            actions: all.slice(start, end),
          }),
        ],
        has_earlier: start > 0,
        has_later: next !== undefined,
        ...(next === undefined ? {} : { next_action_cursor: next }),
      });
    const initial = trace({
      steps: [step({ step: 1, omitted_actions: 30, actions: all.slice(30) })],
      has_earlier: true,
      has_later: true,
      next_action_cursor: 30,
    });
    const h = setup(initial, (name, args) => {
      if (name !== "run_trace") throw new Error(`unexpected ${name}`);
      const request = args as RunTrace;
      if (request.direction !== "forward") return initial;
      if (request.action_cursor === 40) return page(40, 50);
      if (request.action_cursor === 20) return page(20, 40, 40);
      if (request.action_cursor === undefined) return page(0, 20, 20);
      throw new Error(`unexpected cursor ${String(request.action_cursor)}`);
    });
    const actionIds = () =>
      [...h.view.baseElement.querySelectorAll<HTMLElement>(".run-details__action")].map(
        (row) => row.dataset.action,
      );
    await waitFor(() =>
      expect(h.view.baseElement.querySelector('[data-action="a50"]')).toBeTruthy(),
    );
    expect(actionIds()).toEqual(all.slice(30).map((entry) => entry.action));

    // The forward read starts at the cut Step from its first call, not at the
    // next Step, so no call between the tail and the new page is skipped.
    fireEvent.click(button(h.view.baseElement, "Load newer steps"));
    await waitFor(() =>
      expect(h.view.baseElement.querySelector('[data-action="a1"]')).toBeTruthy(),
    );
    expect(traceCalls(h.calls).at(-1)).toEqual({
      run: "r1",
      step_cursor: 1,
      direction: "forward",
      limit: 20,
    });
    expect(actionIds()).toEqual(
      [...all.slice(0, 20), ...all.slice(30)].map((entry) => entry.action),
    );

    fireEvent.click(button(h.view.baseElement, "Load newer steps"));
    await waitFor(() =>
      expect(h.view.baseElement.querySelectorAll(".run-details__action")).toHaveLength(50),
    );
    expect(traceCalls(h.calls).at(-1)).toEqual({
      run: "r1",
      step_cursor: 1,
      action_cursor: 20,
      direction: "forward",
      limit: 20,
    });
    expect(actionIds()).toEqual(all.map((entry) => entry.action));

    fireEvent.click(button(h.view.baseElement, "Load newer steps"));
    await waitFor(() =>
      expect(
        [...h.view.baseElement.querySelectorAll("button")].some(
          (known) => known.textContent?.trim() === "Load newer steps",
        ),
      ).toBe(false),
    );
    expect(traceCalls(h.calls).at(-1)).toEqual({
      run: "r1",
      step_cursor: 1,
      action_cursor: 40,
      direction: "forward",
      limit: 20,
    });
    expect(actionIds()).toEqual(all.map((entry) => entry.action));
    expect(traceCalls(h.calls).filter((call) => call.direction === "forward")).toEqual([
      { run: "r1", step_cursor: 1, direction: "forward", limit: 20 },
      { run: "r1", step_cursor: 1, action_cursor: 20, direction: "forward", limit: 20 },
      { run: "r1", step_cursor: 1, action_cursor: 40, direction: "forward", limit: 20 },
    ]);
  });

  it("moves forward past a completed edge and reads the following Step once", async () => {
    const firstActions = Array.from({ length: 8 }, (_, index) =>
      action({ action: `a${index + 1}`, summary: `printf ${index + 1}` }),
    );
    const secondActions = [action({ action: "b1" }), action({ action: "b2" })];
    const thirdActions = [action({ action: "c1" })];
    const initial = trace({
      steps: [step({ step: 1, omitted_actions: 4, actions: firstActions.slice(4) })],
      has_later: true,
    });
    const first = trace({
      steps: [
        step({ step: 1, omitted_actions: 0, actions: firstActions }),
        step({ step: 2, omitted_actions: 0, actions: secondActions }),
      ],
      has_later: true,
    });
    const last = trace({
      steps: [step({ step: 3, omitted_actions: 0, actions: thirdActions })],
      has_earlier: true,
      has_later: false,
    });
    const h = setup(initial, (name, args) => {
      if (name !== "run_trace") throw new Error(`unexpected ${name}`);
      const request = args as RunTrace;
      if (request.direction !== "forward") return initial;
      return request.step_cursor === 1 ? first : last;
    });
    const actionIds = () =>
      [...h.view.baseElement.querySelectorAll<HTMLElement>(".run-details__action")].map(
        (row) => row.dataset.action,
      );
    await waitFor(() =>
      expect(h.view.baseElement.querySelector('[data-action="a8"]')).toBeTruthy(),
    );

    fireEvent.click(button(h.view.baseElement, "Load newer steps"));
    await waitFor(() =>
      expect(h.view.baseElement.querySelector('[data-action="b2"]')).toBeTruthy(),
    );
    expect(traceCalls(h.calls).at(-1)).toEqual({
      run: "r1",
      step_cursor: 1,
      direction: "forward",
      limit: 20,
    });
    expect(actionIds()).toEqual([...firstActions, ...secondActions].map((entry) => entry.action));

    // The edge is complete now and the response reached a later Step, so the
    // next read starts beyond that Step instead of asking for the old edge.
    fireEvent.click(button(h.view.baseElement, "Load newer steps"));
    await waitFor(() =>
      expect(h.view.baseElement.querySelector('[data-action="c1"]')).toBeTruthy(),
    );
    expect(traceCalls(h.calls).at(-1)).toEqual({
      run: "r1",
      step_cursor: 3,
      direction: "forward",
      limit: 20,
    });
    expect(actionIds()).toEqual(
      [...firstActions, ...secondActions, ...thirdActions].map((entry) => entry.action),
    );
    expect(traceCalls(h.calls).filter((call) => call.direction === "forward")).toEqual([
      { run: "r1", step_cursor: 1, direction: "forward", limit: 20 },
      { run: "r1", step_cursor: 3, direction: "forward", limit: 20 },
    ]);
  });

  it("localizes the title, thinking level, and duration and closes from Close and Escape", async () => {
    setLocale("zh-CN");
    const h = setup(
      trace({
        run: runItem({
          model: "test-model",
          thinking: "off",
          duration_ms: 1_500,
        }),
      }),
    );
    await waitFor(() =>
      expect(element<HTMLElement>(h.view.baseElement, ".run-details__meta").textContent).toContain(
        "失败",
      ),
    );
    expect(element<HTMLElement>(h.view.baseElement, ".run-details__title").textContent).toBe(
      "处理详情",
    );
    expect(element<HTMLElement>(h.view.baseElement, ".run-details__glance").textContent).toContain(
      "2 s",
    );
    expect(
      element<HTMLElement>(h.view.baseElement, ".run-details__model-line").textContent,
    ).toContain("test-model");
    // A root card has no Back control: Close is the stable keyboard target.
    expect(h.view.baseElement.querySelector(".run-details__back")).toBeNull();
    const close = element<HTMLButtonElement>(h.view.baseElement, ".run-details__close");
    expect(close.getAttribute("aria-label")).toBe("关闭");
    expect(close.hasAttribute("data-run-details-close")).toBe(true);
    const dialog = element<HTMLElement>(h.view.baseElement, ".run-details");
    expect(dialog.getAttribute("role")).toBe("dialog");
    expect(dialog.getAttribute("aria-modal")).toBe("true");
    expect(dialog.getAttribute("aria-labelledby")).toBe(
      element<HTMLElement>(h.view.baseElement, ".run-details__title").id,
    );
    await waitFor(() => expect(document.activeElement).toBe(close));
    fireEvent.click(element(h.view.baseElement, "[data-usage-entry]"));
    const usage = await waitFor(() => screen.getByRole("dialog", { name: "模型与用量" }));
    expect(usage.textContent).toContain("test-model");
    expect(usage.textContent).toContain("关闭");
    fireEvent.click(within(usage).getByRole("button", { name: "关闭" }));
    await waitFor(() => expect(screen.queryByRole("dialog", { name: "模型与用量" })).toBeNull());
    fireEvent.click(close);
    expect(h.onClose).toHaveBeenCalledTimes(1);
    fireEvent.keyDown(document, { key: "Escape" });
    expect(h.onClose).toHaveBeenCalledTimes(2);
  });

  it("keeps header controls out of the Step action list and restores a recorded scroll", async () => {
    const initial = trace({
      steps: [
        step({
          actions: [action({ action: "a1" }), action({ action: "a2", summary: "printf second" })],
        }),
      ],
    });
    const h = setup(initial, undefined, undefined, undefined, [], null, [], 180);
    await waitFor(() => expect(element(h.view.baseElement, '[data-action="a2"]')).toBeTruthy());
    const headActions = element<HTMLElement>(
      h.view.baseElement,
      ".dialog__head > .run-details__head-actions",
    );
    expect(headActions.classList.contains("run-details__actions")).toBe(false);
    expect(headActions.contains(element(h.view.baseElement, ".run-details__close"))).toBe(true);
    const list = element<HTMLOListElement>(
      h.view.baseElement,
      ".run-details__steps .run-details__actions",
    );
    expect(list.tagName).toBe("OL");
    expect(list.querySelectorAll(":scope > .run-details__action")).toHaveLength(2);
    await waitFor(() =>
      expect(element<HTMLElement>(h.view.baseElement, ".run-details__body").scrollTop).toBe(180),
    );
  });

  it("shows Back only for a child Run and keeps Close as the dismissal", async () => {
    const onBack = vi.fn();
    const onClose = vi.fn();
    const initial = trace({ steps: [step({ actions: [action()] })] });
    const commands = {
      command: vi.fn(async () => initial as never),
    } as unknown as Commands;
    const view = render(() => (
      <RunDetailsView run="r1" commands={commands} hasParent onBack={onBack} onClose={onClose} />
    ));
    await waitFor(() => expect(view.baseElement.querySelector('[data-action="a1"]')).toBeTruthy());
    const back = element<HTMLButtonElement>(view.baseElement, ".run-details__back");
    expect(back.getAttribute("aria-label")).toBe("Back");
    expect(back.hasAttribute("data-run-details-back")).toBe(true);
    await waitFor(() => expect(document.activeElement).toBe(back));
    fireEvent.click(back);
    expect(onBack).toHaveBeenCalledOnce();
    expect(onClose).not.toHaveBeenCalled();
    fireEvent.click(element(view.baseElement, ".run-details__close"));
    expect(onClose).toHaveBeenCalledOnce();
  });

  it("shows a real Run title and names the Bot, start time, and status shape in the meta", async () => {
    const h = setup(
      trace({
        run: runItem({
          title: "Audit logs",
          status: "running",
          started_at: "2026-01-01T00:00:00.000Z",
          duration_ms: 1_000,
          bot: "b1",
          model: "deepseek-flash",
          thinking: "low",
        }),
      }),
      undefined,
      undefined,
      undefined,
      [],
      null,
      [{ id: "b1", name: "Scout" }],
    );
    await waitFor(() =>
      expect(element<HTMLElement>(h.view.baseElement, ".run-details__title").textContent).toBe(
        "Audit logs",
      ),
    );
    const meta = element<HTMLElement>(h.view.baseElement, ".run-details__meta");
    expect(meta.textContent).toContain("In progress");
    expect(meta.textContent).toContain("Scout");
    expect(meta.textContent).toContain("Started ");
    const glance = element<HTMLElement>(h.view.baseElement, ".run-details__glance");
    expect(glance.textContent).toContain("Duration");
    expect(glance.textContent).toContain("1 s");
    expect(glance.textContent).toContain("1 call");
    const model = element<HTMLElement>(h.view.baseElement, ".run-details__model-line");
    expect(model.textContent).toContain("deepseek-flash");
    expect(model.textContent).toContain("Thinking level: Low");
    const mark = element<HTMLElement>(meta, ".run-details__run-mark");
    expect(mark.dataset.status).toBe("running");
    expect(mark.querySelector(".spinner")).toBeTruthy();
  });

  it("shows duration, calls, tokens with cache share in Glance and omits missing metrics", async () => {
    const h = setup(
      trace({
        run: runItem({
          duration_ms: 13_000,
          action_count: 4,
          total_tokens: 5_270_000,
          model: "deepseek-flash",
          thinking: "max",
        }),
        usage: {
          uncached_input: 2_710_000,
          cache_read: 2_490_000,
          cache_write: 0,
          output: 70_000,
          reasoning: 0,
          web_search_requests: 0,
        },
      }),
    );
    await waitFor(() => expect(h.view.baseElement.querySelector("[data-run-glance]")).toBeTruthy());
    const glance = element(h.view.baseElement, "[data-run-glance]");
    expect(glance.textContent).toContain("Duration");
    expect(glance.textContent).toContain("13 s");
    expect(glance.textContent).toContain("Calls");
    expect(glance.textContent).toContain("4 calls");
    expect(glance.textContent).toContain("Tokens");
    expect(glance.textContent).toContain("5.27M");
    expect(glance.textContent).toContain("Cache 48%");
    const model = element(h.view.baseElement, ".run-details__model-line");
    expect(model.textContent).toContain("deepseek-flash");
    expect(model.textContent).toContain("Thinking level: Max");
    cleanup();

    const bare = setup(trace({ run: runItem({ action_count: 0, total_tokens: 0 }) }));
    await waitFor(() =>
      expect(bare.view.baseElement.querySelector(".run-details__meta")).toBeTruthy(),
    );
    expect(bare.view.baseElement.querySelector("[data-run-glance]")).toBeNull();
    expect(bare.view.baseElement.querySelector(".run-details__model-line")).toBeNull();
  });

  it("shows steps beside calls in Glance with singular forms and legacy fallback", async () => {
    const plural = setup(
      trace({
        step_count: 6,
        run: runItem({ action_count: 14 }),
      }),
    );
    await waitFor(() =>
      expect(plural.view.baseElement.querySelector("[data-run-glance]")).toBeTruthy(),
    );
    expect(
      element<HTMLElement>(plural.view.baseElement, "[data-run-glance]").textContent,
    ).toContain("6 steps · 14 calls");
    expect(
      element<HTMLElement>(plural.view.baseElement, "[data-run-glance]").textContent,
    ).toContain("Steps & calls");
    cleanup();

    const singular = setup(
      trace({
        step_count: 1,
        run: runItem({ action_count: 1 }),
      }),
    );
    await waitFor(() =>
      expect(singular.view.baseElement.querySelector("[data-run-glance]")).toBeTruthy(),
    );
    expect(
      element<HTMLElement>(singular.view.baseElement, "[data-run-glance]").textContent,
    ).toContain("1 step · 1 call");
    cleanup();

    setLocale("zh-CN");
    const chinese = setup(
      trace({
        step_count: 6,
        run: runItem({ action_count: 14 }),
      }),
    );
    await waitFor(() =>
      expect(chinese.view.baseElement.querySelector("[data-run-glance]")).toBeTruthy(),
    );
    const chineseGlance = element<HTMLElement>(chinese.view.baseElement, "[data-run-glance]");
    expect(chineseGlance.textContent).toContain("6 步 · 14 次");
    expect(chineseGlance.textContent).toContain("步骤与调用");
    expect(chineseGlance.textContent).not.toContain("次调用");
    cleanup();

    const chineseOne = setup(
      trace({
        step_count: 1,
        run: runItem({ action_count: 1 }),
      }),
    );
    await waitFor(() =>
      expect(chineseOne.view.baseElement.querySelector("[data-run-glance]")).toBeTruthy(),
    );
    expect(
      element<HTMLElement>(chineseOne.view.baseElement, "[data-run-glance]").textContent,
    ).toContain("1 步 · 1 次");
    cleanup();
    setLocale("en-US");

    const zeroSteps = setup(
      trace({
        step_count: 0,
        run: runItem({ action_count: 4 }),
      }),
    );
    await waitFor(() =>
      expect(zeroSteps.view.baseElement.querySelector("[data-run-glance]")).toBeTruthy(),
    );
    const zeroGlance = element<HTMLElement>(zeroSteps.view.baseElement, "[data-run-glance]");
    expect(zeroGlance.textContent).toContain("4 calls");
    expect(zeroGlance.textContent).toContain("Calls");
    expect(zeroGlance.textContent).not.toContain("Steps & calls");
    expect(zeroGlance.textContent).not.toContain("step");
    cleanup();

    const missingSteps = setup(
      trace({
        run: runItem({ action_count: 2 }),
        step_count: undefined as unknown as number,
      }),
    );
    await waitFor(() =>
      expect(missingSteps.view.baseElement.querySelector("[data-run-glance]")).toBeTruthy(),
    );
    const missingGlance = element<HTMLElement>(missingSteps.view.baseElement, "[data-run-glance]");
    expect(missingGlance.textContent).toContain("2 calls");
    expect(missingGlance.textContent).toContain("Calls");
    expect(missingGlance.textContent).not.toContain("Steps & calls");
    expect(missingGlance.textContent).not.toContain("step");
  });

  it("uses a compact mobile time, avoids orphaned separator dots, and isolates Stop from Close", async () => {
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
    try {
      const started = new Date().toISOString();
      const h = setup(
        trace({
          run: runItem({
            status: "running",
            started_at: started,
            model: "deepseek-flash",
            thinking: "low",
            action_count: 2,
          }),
        }),
      );
      await waitFor(() =>
        expect(h.view.baseElement.querySelector(".run-details__meta")).toBeTruthy(),
      );
      const meta = element(h.view.baseElement, ".run-details__meta");
      expect(meta.textContent).toContain("Today ");
      expect(meta.textContent).not.toContain("Started ");
      expect(meta.textContent).toContain("In progress\u00a0· Today ");
      // The separator sits outside the status chip so its baseline matches the facts.
      expect(element(h.view.baseElement, ".run-details__meta-status").textContent).toBe(
        "In progress",
      );
      expect(
        h.view.baseElement.querySelector(".run-details__head-actions .run-details__stop"),
      ).toBeNull();
      expect(
        h.view.baseElement.querySelector(".run-details__titles .run-details__stop"),
      ).toBeTruthy();
      expect(
        h.view.baseElement.querySelector(".run-details__head-actions .run-details__close"),
      ).toBeTruthy();
    } finally {
      window.matchMedia = original;
    }
  });

  it("draws one shape per Run status beside its short word", async () => {
    const cases: [RunStatus, string, string][] = [
      ["queued", "Queued", "clock"],
      ["running", "In progress", ""],
      ["waiting", "Waiting", "pause"],
      ["succeeded", "Succeeded", "check"],
      ["failed", "Failed", "alert"],
      ["cancelled", "Canceled", "stop"],
    ];
    for (const [status, label, icon] of cases) {
      const h = setup(trace({ run: runItem({ status }) }));
      await waitFor(() => expect(element(h.view.baseElement, ".run-details__meta")).toBeTruthy());
      expect(element<HTMLElement>(h.view.baseElement, ".run-details__meta").textContent).toContain(
        label,
      );
      const mark = element<HTMLElement>(h.view.baseElement, ".run-details__run-mark");
      expect(mark.dataset.status).toBe(status);
      if (icon === "") {
        expect(mark.querySelector(".spinner")).toBeTruthy();
      } else {
        expect(mark.querySelector("use")?.getAttribute("href")).toBe(`/sprite.svg#i-${icon}`);
      }
      cleanup();
    }
  });

  it("opens the action a live row asked for and loads its details", async () => {
    const target = action({
      action: "a2",
      summary: "check deploy",
      arguments: text(undefined, false),
      output: text(undefined, false),
    });
    const initial = trace({
      steps: [step({ actions: [action({ action: "a1" }), target] })],
    });
    const h = setup(
      initial,
      (name, args) => {
        if (name === "run_trace") return initial;
        if (name !== "run_item_detail") throw new Error(`unexpected ${name}`);
        const request = args as RunItemDetail;
        if (request.target.kind !== "action" || request.target.action !== "a2") {
          throw new Error("wrong action");
        }
        return {
          run: "r1",
          action: {
            action: "a2",
            tool: "shell",
            arguments: { command: "deploy" },
            output: "focused output",
            truncated: false,
            omitted_bytes: 0,
          } satisfies ActionDetail,
        } satisfies RunItemDetailResult;
      },
      undefined,
      undefined,
      [],
      "a2",
    );
    await waitFor(() => expect(h.view.baseElement.textContent).toContain("focused output"));
    const sheet = await waitFor(() => screen.getByRole("dialog", { name: /Shell command/ }));
    expect(sheet.textContent).toContain("focused output");
    const row = element<HTMLElement>(h.view.baseElement, '[data-action="a2"]');
    expect(element<HTMLButtonElement>(row, "button").getAttribute("aria-expanded")).toBeNull();
    expect(row.textContent).toContain("check deploy");
    expect(detailCalls(h.calls)).toEqual([{ run: "r1", target: { kind: "action", action: "a2" } }]);
    expect(traceCalls(h.calls)).toEqual([{ run: "r1", direction: "backward", limit: 20 }]);
  });

  it("pages back to an action in an earlier page and opens it", async () => {
    const initial = trace({
      steps: [step({ step: 2, actions: [action({ action: "a2" })] })],
      has_earlier: true,
    });
    const older = trace({
      steps: [
        step({
          step: 1,
          actions: [
            action({
              action: "a1",
              summary: "check deploy",
              arguments: text(undefined, false),
              output: text(undefined, false),
            }),
          ],
        }),
      ],
    });
    const h = setup(
      initial,
      (name, args) => {
        if (name === "run_trace") {
          const request = args as RunTrace;
          return request.step_cursor === 1 ? older : initial;
        }
        if (name !== "run_item_detail") throw new Error(`unexpected ${name}`);
        return {
          run: "r1",
          action: {
            action: "a1",
            tool: "shell",
            arguments: { command: "deploy" },
            output: "earlier output",
            truncated: false,
            omitted_bytes: 0,
          } satisfies ActionDetail,
        } satisfies RunItemDetailResult;
      },
      undefined,
      undefined,
      [],
      "a1",
    );
    await waitFor(() => expect(h.view.baseElement.textContent).toContain("earlier output"));
    const sheet = await waitFor(() => screen.getByRole("dialog", { name: /Shell command/ }));
    expect(sheet.textContent).toContain("earlier output");
    expect(traceCalls(h.calls)).toEqual([
      { run: "r1", direction: "backward", limit: 20 },
      { run: "r1", step_cursor: 1, direction: "backward", limit: 20 },
    ]);
    const row = element<HTMLElement>(h.view.baseElement, '[data-action="a1"]');
    expect(element<HTMLButtonElement>(row, "button").getAttribute("aria-expanded")).toBeNull();
    expect(detailCalls(h.calls)).toEqual([{ run: "r1", target: { kind: "action", action: "a1" } }]);
    expect(h.view.baseElement.querySelector('[data-action="a2"]')).toBeTruthy();
  });

  it("stops paging when the asked action is nowhere in the Run", async () => {
    const initial = trace({
      steps: [step({ step: 2, actions: [action({ action: "a2" })] })],
      has_earlier: true,
    });
    const older = trace({ steps: [step({ step: 1, actions: [action({ action: "a1" })] })] });
    const h = setup(
      initial,
      (name, args) => {
        if (name === "run_trace") {
          const request = args as RunTrace;
          return request.step_cursor === 1 ? older : initial;
        }
        throw new Error(`unexpected ${name}`);
      },
      undefined,
      undefined,
      [],
      "missing",
    );
    await waitFor(() =>
      expect(h.view.baseElement.querySelector('[data-action="a1"]')).toBeTruthy(),
    );
    expect(traceCalls(h.calls)).toHaveLength(2);
    expect(h.view.baseElement.querySelector('[data-action="a2"]')).toBeTruthy();
    expect(h.view.baseElement.querySelector(".run-details__load-error")).toBeNull();
    expect(detailCalls(h.calls)).toEqual([]);
  });

  it("puts Model, thinking, token counters, and cost in the usage sheet", async () => {
    const usage: Usage = {
      uncached_input: 1_234,
      cache_read: 0,
      cache_write: 56,
      output: 7,
      reasoning: 0,
      web_search_requests: 0,
    };
    const h = setup(
      trace({
        run: runItem({
          total_tokens: 1_297,
          model: "deepseek-flash",
          thinking: "max",
          cost_micro_usd: 2_500_000,
          unpriced_calls: 1,
          provider_scope: "space",
        }),
        usage,
      }),
    );
    await waitFor(() =>
      expect(h.view.baseElement.querySelector("[data-usage-entry]")).toBeTruthy(),
    );
    // The list row stays compact: total and cache share, not a token count.
    const entry = element<HTMLElement>(h.view.baseElement, "[data-usage-entry]");
    expect(entry.textContent).toContain("1.3K");
    expect(entry.textContent).not.toContain("tokens");
    fireEvent.click(entry);
    const sheet = await waitFor(() => screen.getByRole("dialog", { name: "Model and usage" }));
    expect(sheet.textContent).toContain("deepseek-flash");
    expect(sheet.textContent).toContain("Thinking level: Max");
    expect(sheet.textContent).toContain("Total 1.3K");
    expect(sheet.textContent).toContain("Uncached input");
    expect(sheet.textContent).toContain("1.23K");
    expect(sheet.textContent).toContain("95.1%");
    expect(sheet.textContent).toContain("Cache write");
    expect(sheet.textContent).toContain("56");
    expect(sheet.textContent).toContain("Output");
    expect(sheet.textContent).toContain("Cost");
    expect(sheet.textContent).toContain("$2.50+");
    // Zero counters are hidden, and 0% cache-hit is not shown.
    expect(sheet.textContent).not.toContain("Cache read");
    expect(sheet.textContent).not.toContain("Reasoning");
    expect(sheet.textContent).not.toContain("Web search requests");
    expect(sheet.textContent).not.toContain("Cache hit");
    expect(sheet.textContent).not.toContain("个 Token");
  });

  it("keeps the Cost row out when the Run records no cost", async () => {
    const h = setup(trace({ run: runItem({ model: "deepseek-flash" }) }));
    const sheet = await openUsage(h.view);
    expect(sheet.textContent).toContain("deepseek-flash");
    expect(sheet.textContent).toContain("No per-counter token usage was recorded.");
    expect(sheet.textContent).not.toContain("Cost");
    expect(sheet.textContent).not.toContain("Unpriced");
    expect(sheet.textContent).not.toContain("$0.00");
  });

  it("shows a queued Run's position and reason and offers Cancel queued", async () => {
    const initial = trace({
      run: runItem({ status: "queued" }),
      position: 1,
      busy_elsewhere: true,
    });
    const h = setup(initial, async (name) => {
      if (name === "run_trace") return initial;
      if (name === "run_stop") return { run: "r1", status: "cancelled" };
      throw new Error(`unexpected ${name}`);
    });
    await waitFor(() =>
      expect(element(h.view.baseElement, ".run-details__meta").textContent).toContain(
        "Queued · Position 1 (busy in other conversations)",
      ),
    );
    const stop = element<HTMLButtonElement>(h.view.baseElement, ".run-details__stop");
    expect(stop.getAttribute("aria-label")).toBe("Cancel queued");
    fireEvent.click(stop);
    await waitFor(() => expect(h.command).toHaveBeenCalledWith("run_stop", { run: "r1" }));
    await waitFor(() => expect(h.view.baseElement.querySelector(".run-details__stop")).toBeNull());
    expect(element(h.view.baseElement, ".run-details__meta").textContent).toContain("Canceled");
  });

  it("offers Stop while the Run is active and updates its state after run_stop", async () => {
    const initial = trace({ run: runItem({ status: "running" }) });
    let releaseStop!: (value: { run: string; status: "cancelled" }) => void;
    const stopGate = new Promise<{ run: string; status: "cancelled" }>((resolve) => {
      releaseStop = resolve;
    });
    const h = setup(initial, async (name) => {
      if (name === "run_trace") return initial;
      if (name === "run_stop") return await stopGate;
      throw new Error(`unexpected ${name}`);
    });
    await waitFor(() =>
      expect(h.view.baseElement.querySelector(".run-details__stop")).toBeTruthy(),
    );
    const stop = element<HTMLButtonElement>(h.view.baseElement, ".run-details__stop");
    // Icon-only Stop: the shared icon button carries the accessible name and
    // the filled square reads as the control.
    expect(stop.classList.contains("icon-btn")).toBe(true);
    expect(stop.textContent).toBe("");
    expect(stop.getAttribute("aria-label")).toBe("Stop");
    expect(stop.querySelector("use")?.getAttribute("href")).toBe("/sprite.svg#i-stop");
    fireEvent.click(stop);
    await waitFor(() => expect(h.command).toHaveBeenCalledWith("run_stop", { run: "r1" }));
    expect(stop.disabled).toBe(true);
    expect(stop.getAttribute("aria-label")).toBe("Stopping…");
    expect(stop.getAttribute("aria-busy")).toBe("true");
    expect(stop.querySelector(".spinner")).toBeTruthy();
    expect(h.calls.filter((call) => call.name === "run_stop")).toHaveLength(1);
    releaseStop({ run: "r1", status: "cancelled" });
    await waitFor(() => expect(h.view.baseElement.querySelector(".run-details__stop")).toBeNull());
    expect(element(h.view.baseElement, ".run-details__meta").textContent).toContain("Canceled");
    expect(traceCalls(h.calls)).toHaveLength(1);
  });

  it("keeps Stop retryable when run_stop fails and hides it once the Run is not active", async () => {
    let attempts = 0;
    const initial = trace({ run: runItem({ status: "waiting" }) });
    const h = setup(initial, async (name) => {
      if (name === "run_trace") return initial;
      if (name === "run_stop") {
        attempts += 1;
        if (attempts === 1) throw new Error("no");
        return { run: "r1", status: "cancelled" };
      }
      throw new Error(`unexpected ${name}`);
    });
    await waitFor(() =>
      expect(h.view.baseElement.querySelector(".run-details__stop")).toBeTruthy(),
    );
    const stop = element<HTMLButtonElement>(h.view.baseElement, ".run-details__stop");
    fireEvent.click(stop);
    await waitFor(() =>
      expect(h.view.baseElement.querySelector(".run-details__stop-error")).toBeTruthy(),
    );
    const error = element<HTMLElement>(h.view.baseElement, ".run-details__stop-error");
    const tray = element<HTMLElement>(h.view.baseElement, ".run-details__head-tray");
    expect(element(h.view.baseElement, ".dialog__head").contains(error)).toBe(false);
    expect(h.view.baseElement.querySelector(".page__titles .run-details__stop-error")).toBeNull();
    expect(tray.contains(error)).toBe(true);
    expect(tray.getAttribute("data-error")).toBe("true");
    expect(stop.disabled).toBe(false);
    fireEvent.click(stop);
    await waitFor(() => expect(h.view.baseElement.querySelector(".run-details__stop")).toBeNull());
  });

  it("reloads the Run when Stop answers that it already settled instead of showing an error", async () => {
    const initial = trace({ run: runItem({ status: "queued" }) });
    const settled = trace({ run: runItem({ status: "cancelled" }) });
    let reads = 0;
    const h = setup(initial, async (name) => {
      if (name === "run_trace") {
        reads += 1;
        return reads === 1 ? initial : settled;
      }
      if (name === "run_stop") {
        throw new ProtocolError(
          "invalid_argument",
          "the run already finished; there is nothing to stop",
        );
      }
      throw new Error(`unexpected ${name}`);
    });
    await waitFor(() =>
      expect(h.view.baseElement.querySelector(".run-details__stop")).toBeTruthy(),
    );
    fireEvent.click(element<HTMLButtonElement>(h.view.baseElement, ".run-details__stop"));
    await waitFor(() =>
      expect(element(h.view.baseElement, ".run-details__meta").textContent).toContain("Canceled"),
    );
    expect(h.view.baseElement.querySelector(".run-details__stop-error")).toBeNull();
    expect(traceCalls(h.calls)).toHaveLength(2);
  });

  it("leads each call with its human summary and result hint without repeating them", async () => {
    const initial = trace({
      steps: [
        step({
          actions: [
            action({ action: "a1", summary: "check deploy config", result_hint: "exit 2" }),
            action({
              action: "a2",
              tool: "space_list_computers",
              summary: "space_list_computers",
              result_hint: "3 found",
            }),
            action({
              action: "a3",
              tool: "read_file",
              summary: "config.toml · exit 2",
              result_hint: "exit 2",
            }),
            action({
              action: "a4",
              tool: "search",
              server: "s1",
              summary: "GitHub / search · issues",
              result_hint: "issues",
            }),
            action({
              action: "a5",
              tool: "shell",
              summary: "shell: printf hi",
            }),
            action({
              action: "a6",
              tool: "shell",
              summary: "shell on this Computer",
            }),
          ],
        }),
      ],
    });
    const h = setup(initial);
    await waitFor(() =>
      expect(h.view.baseElement.querySelector('[data-action="a6"]')).toBeTruthy(),
    );
    const text = (id: string) =>
      element<HTMLElement>(h.view.baseElement, `[data-action="${id}"]`).querySelector(
        ".run-details__action-text",
      )?.textContent ?? "";
    expect(text("a1")).toContain("Shell command");
    expect(text("a1")).toContain("check deploy config");
    expect(text("a1").match(/exit 2/g)).toHaveLength(1);
    expect(text("a2")).toContain("List Computers");
    expect(text("a2")).toContain("3 found");
    expect(text("a2")).not.toContain("space_list_computers");
    expect(text("a3")).toContain("config.toml");
    expect(text("a3").match(/exit 2/g)).toHaveLength(1);
    expect(text("a4")).toContain("GitHub / search · issues");
    expect(text("a4").match(/issues/g)).toHaveLength(1);
    expect(text("a4").startsWith("search")).toBe(false);
    expect(text("a5")).toBe("Shell command·printf hi");
    expect(text("a5").match(/Shell command/g)).toHaveLength(1);
    expect(text("a6")).toBe("Shell command on this Computer");
    expect(text("a6").match(/Shell command/g)).toHaveLength(1);
  });

  it("localizes a process_list session hint instead of showing an English summary", async () => {
    setLocale("zh-CN");
    const initial = trace({
      steps: [
        step({
          actions: [
            action({
              action: "p1",
              tool: "process_list",
              summary: "process_list",
              result_hint: "2 sessions",
            }),
            action({
              action: "p2",
              tool: "process_list",
              summary: "process_list",
              result_hint: "1 session",
            }),
          ],
        }),
      ],
    });
    const h = setup(initial);
    await waitFor(() =>
      expect(element(h.view.baseElement, ".run-details__title").textContent).toBe("处理详情"),
    );
    await waitFor(() =>
      expect(h.view.baseElement.querySelector('[data-action="p2"]')).toBeTruthy(),
    );
    const text = (id: string) =>
      element<HTMLElement>(h.view.baseElement, `[data-action="${id}"]`).querySelector(
        ".run-details__action-text",
      )?.textContent ?? "";
    expect(text("p1")).toContain("列出进程");
    expect(text("p1")).toContain("2 个会话");
    expect(text("p1")).not.toContain("2 sessions");
    expect(text("p2")).toContain("1 个会话");
  });

  it("folds localized legacy summary shapes without repeating the tool name", async () => {
    setLocale("zh-CN");
    const initial = trace({
      steps: [
        step({
          actions: [
            action({ action: "a1", tool: "shell", summary: "shell: printf hi" }),
            action({ action: "a2", tool: "shell", summary: "shell on this Computer" }),
            action({
              action: "a3",
              tool: "shell",
              summary: "shell: printf hi",
              result_hint: "exit 2",
            }),
            action({
              action: "a4",
              tool: "search",
              server: "s1",
              summary: "GitHub / search · issues",
              result_hint: "issues",
            }),
          ],
        }),
      ],
    });
    const h = setup(initial);
    await waitFor(() =>
      expect(element(h.view.baseElement, ".run-details__title").textContent).toBe("处理详情"),
    );
    await waitFor(() =>
      expect(h.view.baseElement.querySelector('[data-action="a4"]')).toBeTruthy(),
    );
    const text = (id: string) =>
      element<HTMLElement>(h.view.baseElement, `[data-action="${id}"]`).querySelector(
        ".run-details__action-text",
      )?.textContent ?? "";
    expect(text("a1")).toBe("终端命令·printf hi");
    expect(text("a1").match(/终端命令/g)).toHaveLength(1);
    expect(text("a2")).toBe("这台电脑上的终端命令");
    expect(text("a2").match(/终端命令/g)).toHaveLength(1);
    expect(text("a3")).toContain("printf hi");
    expect(text("a3")).toContain("退出码 2");
    expect(text("a3")).not.toContain("exit 2");
    expect(text("a3").match(/终端命令/g)).toHaveLength(1);
    expect(text("a4")).toBe("GitHub / search · issues");
    expect(text("a4").match(/issues/g)).toHaveLength(1);
  });

  it("keeps English result hints and screen action fallbacks as written", async () => {
    const initial = trace({
      steps: [
        step({
          actions: [
            action({
              action: "a1",
              tool: "shell",
              summary: "check deploy",
              result_hint: "exit 1",
            }),
            action({ action: "a2", tool: "screen_act", summary: "click → type → key" }),
            action({
              action: "a3",
              tool: "space_list_computers",
              summary: "space_list_computers",
              result_hint: "3 computers",
            }),
            action({
              action: "a4",
              tool: "search",
              server: "s1",
              summary: "GitHub / search · issues",
              result_hint: "issues",
            }),
          ],
        }),
      ],
    });
    const h = setup(initial);
    await waitFor(() =>
      expect(h.view.baseElement.querySelector('[data-action="a4"]')).toBeTruthy(),
    );
    const text = (id: string) =>
      element<HTMLElement>(h.view.baseElement, `[data-action="${id}"]`).querySelector(
        ".run-details__action-text",
      )?.textContent ?? "";
    expect(text("a1")).toBe("Shell command·check deploy·exit 1");
    expect(text("a2")).toBe("Screen actions·click → type → key");
    expect(text("a3")).toBe("List Computers·3 computers");
    expect(text("a4")).toBe("GitHub / search · issues");
    expect(text("a4").match(/issues/g)).toHaveLength(1);
  });

  it("localizes result hints and screen action fallbacks in Chinese without repeating them", async () => {
    setLocale("zh-CN");
    const initial = trace({
      steps: [
        step({
          actions: [
            action({
              action: "a1",
              tool: "shell",
              summary: "check deploy",
              result_hint: "exit 1",
            }),
            action({ action: "a2", tool: "screen_act", summary: "click → type → key" }),
            action({ action: "a3", tool: "screen_act", summary: "检查设置页面" }),
            action({
              action: "a4",
              tool: "space_list_computers",
              summary: "space_list_computers",
              result_hint: "3 computers",
            }),
            action({
              action: "a5",
              tool: "read_file",
              summary: "notes.txt",
              result_hint: "12 entries",
            }),
            action({
              action: "a6",
              tool: "read_file",
              summary: "notes.txt",
              result_hint: "2 bots",
            }),
            action({
              action: "a7",
              tool: "shell",
              summary: "config.toml · exit 2",
              result_hint: "exit 2",
            }),
            action({
              action: "a8",
              tool: "search",
              server: "s1",
              summary: "GitHub / search · issues",
              result_hint: "issues",
            }),
            action({
              action: "a9",
              tool: "screen_act",
              server: "s1",
              summary: "click → type",
            }),
            action({
              action: "a10",
              tool: "shell",
              summary: "退出码 2",
              result_hint: "exit 2",
            }),
          ],
        }),
      ],
    });
    const h = setup(initial);
    await waitFor(() =>
      expect(element(h.view.baseElement, ".run-details__title").textContent).toBe("处理详情"),
    );
    await waitFor(() =>
      expect(h.view.baseElement.querySelector('[data-action="a10"]')).toBeTruthy(),
    );
    const text = (id: string) =>
      element<HTMLElement>(h.view.baseElement, `[data-action="${id}"]`).querySelector(
        ".run-details__action-text",
      )?.textContent ?? "";
    expect(text("a1")).toBe("终端命令·check deploy·退出码 1");
    expect(text("a2")).toBe("屏幕操作·点击 → 输入 → 按键");
    expect(text("a2")).not.toContain("click");
    expect(text("a3")).toBe("屏幕操作·检查设置页面");
    expect(text("a4")).toBe("列出电脑·3 台电脑");
    expect(text("a5")).toBe("读取文件·notes.txt·12 项");
    expect(text("a6")).toBe("读取文件·notes.txt·2 个 Bot");
    expect(text("a7")).toBe("终端命令·config.toml · exit 2");
    expect(text("a8")).toBe("GitHub / search · issues");
    expect(text("a9")).toBe("click → type");
    expect(text("a9")).not.toContain("点击");
    expect(text("a10")).toBe("终端命令·退出码 2");
    expect(text("a10").match(/退出码 2/g)).toHaveLength(1);
  });

  it("shows the Step rails with token summaries and repeats the Step in the detail chips", async () => {
    const initial = trace({
      steps: [
        step({
          step: 1,
          usage: {
            uncached_input: 1_820_000,
            cache_read: 0,
            cache_write: 0,
            output: 12_000,
            reasoning: 0,
            web_search_requests: 0,
          },
          actions: [action({ action: "a1" })],
        }),
        step({ step: 2, actions: [action({ action: "a2" })] }),
      ],
    });
    const h = setup(initial);
    await waitFor(() =>
      expect(h.view.baseElement.querySelector('[data-action="a2"]')).toBeTruthy(),
    );
    const rails = Array.from(
      h.view.baseElement.querySelectorAll<HTMLElement>(".run-details__step-sep"),
    );
    expect(rails).toHaveLength(2);
    expect(rails[0]?.textContent).toContain("Step 1");
    expect(rails[0]?.textContent).toContain("1.82M in");
    expect(rails[0]?.textContent).toContain("12K out");
    expect(rails[1]?.textContent).toContain("Step 2");
    const row = element<HTMLElement>(h.view.baseElement, '[data-action="a2"]');
    fireEvent.click(element<HTMLButtonElement>(row, "button"));
    const sheet = await waitFor(() => screen.getByRole("dialog", { name: /Shell command/ }));
    expect(within(sheet).getByText("Step 2")).toBeTruthy();
  });
  it("keeps the list steady while a row opens its sheet and returns focus to the row on close", async () => {
    const initial = trace({
      steps: [
        step({
          actions: [
            action({ action: "a1", output: text("inline output") }),
            action({ action: "a2", summary: "printf two" }),
          ],
        }),
      ],
    });
    const h = setup(initial);
    await waitFor(() =>
      expect(h.view.baseElement.querySelector('[data-action="a2"]')).toBeTruthy(),
    );
    const body = element<HTMLElement>(h.view.baseElement, ".run-details__body");
    body.scrollTop = 120;
    const trigger = element<HTMLButtonElement>(h.view.baseElement, '[data-action="a1"] button');
    trigger.focus();
    fireEvent.click(trigger);
    const sheet = await waitFor(() => screen.getByRole("dialog", { name: /Shell command/ }));
    expect(sheet.textContent).toContain("inline output");
    expect(body.textContent).not.toContain("inline output");
    expect(h.view.baseElement.querySelectorAll("[data-action]")).toHaveLength(2);
    expect(trigger.getAttribute("aria-expanded")).toBeNull();
    expect(body.scrollTop).toBe(120);
    expect(detailCalls(h.calls)).toEqual([]);
    fireEvent.click(within(sheet).getByRole("button", { name: "Close" }));
    await waitFor(() => expect(screen.queryByRole("dialog", { name: /Shell command/ })).toBeNull());
    expect(document.activeElement).toBe(trigger);
    expect(body.scrollTop).toBe(120);
    expect(h.view.baseElement.querySelectorAll("[data-action]")).toHaveLength(2);
  });

  it("keeps the same detail sheet mounted and cached when its row is clicked again", async () => {
    const first = action({
      action: "a1",
      summary: "check deploy",
      arguments: text(undefined, false),
      output: text(undefined, false),
    });
    const second = action({
      action: "a2",
      summary: "second command",
      output: text("second inline output"),
    });
    const initial = trace({ steps: [step({ actions: [first, second] })] });
    const h = setup(initial, (name, args) => {
      if (name === "run_trace") return initial;
      if (name !== "run_item_detail") throw new Error(`unexpected ${name}`);
      const target = (args as RunItemDetail).target;
      if (target.kind !== "action" || target.action !== "a1") throw new Error("wrong action");
      return {
        run: "r1",
        action: {
          action: "a1",
          tool: "shell",
          arguments: { command: "deploy" },
          output: "first full output",
          truncated: false,
          omitted_bytes: 0,
        } satisfies ActionDetail,
      } satisfies RunItemDetailResult;
    });
    await waitFor(() =>
      expect(h.view.baseElement.querySelector('[data-action="a2"]')).toBeTruthy(),
    );
    const firstButton = element<HTMLButtonElement>(h.view.baseElement, '[data-action="a1"] button');
    fireEvent.click(firstButton);
    const sheet = await waitFor(() => screen.getByRole("dialog", { name: /Shell command/ }));
    await waitFor(() => expect(sheet.textContent).toContain("first full output"));
    expect(detailCalls(h.calls)).toHaveLength(1);

    fireEvent.click(firstButton);
    expect(screen.getByRole("dialog", { name: /Shell command/ })).toBe(sheet);
    expect(detailCalls(h.calls)).toHaveLength(1);

    fireEvent.click(element<HTMLButtonElement>(h.view.baseElement, '[data-action="a2"] button'));
    const nextSheet = await waitFor(() =>
      screen.getByRole("dialog", { name: /Shell command.*second command/ }),
    );
    expect(nextSheet.textContent).toContain("second inline output");
    expect(detailCalls(h.calls)).toHaveLength(1);
  });

  it("waits for an asynchronous drawer close and inert root before focusing the approval card", async () => {
    const initial = trace({ approval: "ap1" });
    const card: ApprovalCard = {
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
    };
    const commands = {
      command: vi.fn(async (name: string) => {
        if (name === "run_trace") return initial;
        if (name === "approval_list") return [card];
        throw new Error(`unexpected ${name}`);
      }),
    } as unknown as Commands;
    const h = render(() => {
      const [open, setOpen] = createSignal(true);
      const close = () => {
        // The phone overlay closes through history.back()/popstate, after the
        // callback returns; keep the drawer mounted and #root inert meanwhile.
        window.setTimeout(() => {
          const root = document.getElementById("root");
          if (root) {
            root.inert = false;
            root.removeAttribute("inert");
          }
          setOpen(false);
        }, 30);
      };
      return (
        <div id="root" inert>
          <Show when={open()}>
            <RunDetailsView run="r1" commands={commands} onClose={close} />
          </Show>
          <article data-approval="ap1" tabindex="-1">
            Approval target
          </article>
        </div>
      );
    });
    const target = element<HTMLElement>(h.baseElement, "[data-approval]");
    const scrolled = vi.fn();
    Object.assign(target, { scrollIntoView: scrolled });
    const row = await waitFor(() =>
      element<HTMLButtonElement>(h.baseElement, '[data-approval-row="ap1"]'),
    );
    await waitFor(() => expect(row.textContent).toContain("rm -rf target"));
    fireEvent.click(row);
    const sheet = await waitFor(() => screen.getByRole("dialog", { name: /Waiting for approval/ }));
    fireEvent.click(within(sheet).getByRole("button", { name: "Go to approval" }));
    expect(document.activeElement).not.toBe(target);
    await waitFor(() => expect(document.activeElement).toBe(target));
    expect(scrolled).toHaveBeenCalledWith({ block: "center" });
  });

  it("closes only the open sheet on a desktop backdrop press, then closes the list on the next", async () => {
    const initial = trace({
      steps: [step({ actions: [action({ output: text("inline output") })] })],
    });
    const h = setup(initial);
    await waitFor(() =>
      expect(h.view.baseElement.querySelector("[data-usage-entry]")).toBeTruthy(),
    );
    fireEvent.click(element(h.view.baseElement, "[data-usage-entry]"));
    const sheet = await waitFor(() => screen.getByRole("dialog", { name: "Model and usage" }));
    const panel = element<HTMLElement>(h.view.baseElement, '[data-run-details="r1"]');
    const layer = panel.parentElement;
    if (!layer) throw new Error("main layer missing");

    fireEvent.pointerDown(layer);
    await waitFor(() => expect(sheet.isConnected).toBe(false));
    expect(panel.isConnected).toBe(true);
    expect(h.onClose).not.toHaveBeenCalled();

    fireEvent.pointerDown(layer);
    expect(h.onClose).toHaveBeenCalledOnce();
  });

  it("steps back from full-text mode before closing the sheet on desktop backdrop presses", async () => {
    const longOutput = Array.from({ length: 240 }, (_, i) => `line ${i + 1}`).join("\n");
    const initial = trace({
      steps: [step({ actions: [action({ output: text(longOutput) })] })],
    });
    const h = setup(initial);
    await waitFor(() =>
      expect(h.view.baseElement.querySelector('[data-action="a1"]')).toBeTruthy(),
    );
    fireEvent.click(element<HTMLButtonElement>(h.view.baseElement, '[data-action="a1"] button'));
    const sheet = await waitFor(() => screen.getByRole("dialog", { name: /Shell command/ }));
    fireEvent.click(within(sheet).getByRole("button", { name: "View full text" }));
    await waitFor(() => expect(sheet.textContent).toContain("line 120"));

    const panel = element<HTMLElement>(h.view.baseElement, '[data-run-details="r1"]');
    const layer = panel.parentElement;
    if (!layer) throw new Error("main layer missing");

    fireEvent.pointerDown(layer);
    await waitFor(() => expect(sheet.textContent).not.toContain("line 120"));
    expect(sheet.isConnected).toBe(true);
    expect(h.onClose).not.toHaveBeenCalled();

    fireEvent.pointerDown(layer);
    await waitFor(() => expect(sheet.isConnected).toBe(false));
    expect(h.onClose).not.toHaveBeenCalled();

    fireEvent.pointerDown(layer);
    expect(h.onClose).toHaveBeenCalledOnce();
  });

  it("locates a focused action after loading finishes, scrolls it into view, and restores focus on close", async () => {
    const initial = trace({
      steps: [
        step({
          step: 1,
          actions: [
            action({ action: "a1", summary: "first command" }),
            action({ action: "a2", summary: "focused command", output: text("focused output") }),
          ],
        }),
      ],
    });
    const scrolled = vi.fn();
    const originalScroll = Element.prototype.scrollIntoView;
    Element.prototype.scrollIntoView = scrolled;
    try {
      const h = setup(initial, undefined, undefined, undefined, [], "a2");
      const sheet = await waitFor(() =>
        screen.getByRole("dialog", { name: /Shell command.*focused command/ }),
      );
      expect(sheet.textContent).toContain("focused output");
      expect(scrolled).toHaveBeenCalledWith({ block: "nearest" });
      const rowButton = element<HTMLButtonElement>(h.view.baseElement, '[data-action="a2"] button');
      fireEvent.click(within(sheet).getByRole("button", { name: "Close" }));
      await waitFor(() => expect(sheet.isConnected).toBe(false));
      expect(document.activeElement).toBe(rowButton);
    } finally {
      Element.prototype.scrollIntoView = originalScroll;
    }
  });

  it("uses singular call wording in the glance band and restores anchors with special action ids", async () => {
    const specialId = 'a"1]';
    const initial = trace({
      run: runItem({ action_count: 1 }),
      steps: [step({ step: 2, actions: [action({ action: specialId })] })],
      has_earlier: true,
    });
    const h = setup(initial, (name, args) => {
      if (name !== "run_trace") throw new Error(`unexpected ${name}`);
      const request = args as RunTrace;
      if (request.step_cursor === 1) {
        return trace({
          run: runItem({ action_count: 1 }),
          steps: [step({ step: 1, actions: [action({ action: "a0" })] })],
          has_earlier: false,
          has_later: true,
        });
      }
      return initial;
    });
    await waitFor(() => expect(h.view.baseElement.querySelector("[data-run-glance]")).toBeTruthy());
    expect(element(h.view.baseElement, "[data-run-glance]").textContent).toContain("1 call");
    expect(element(h.view.baseElement, "[data-run-glance]").textContent).not.toContain("1 calls");

    let anchorTop = 40;
    const rect = (top: number) =>
      ({
        top,
        bottom: top + 20,
        left: 0,
        right: 100,
        width: 100,
        height: 20,
        x: 0,
        y: top,
        toJSON: () => ({}),
      }) as DOMRect;
    vi.spyOn(Element.prototype, "getBoundingClientRect").mockImplementation(function (
      this: Element,
    ) {
      if (this.classList.contains("run-details__body")) {
        return { ...rect(0), top: 0, bottom: 800, height: 800 } as DOMRect;
      }
      if (this instanceof HTMLElement && this.dataset.action === specialId) return rect(anchorTop);
      return rect(-100);
    });
    const body = element<HTMLElement>(h.view.baseElement, ".run-details__body");
    body.scrollTop = 50;

    fireEvent.click(button(h.view.baseElement, "Load earlier steps"));
    anchorTop = 150;
    await waitFor(() =>
      expect(h.view.baseElement.querySelector('[data-action="a0"]')).toBeTruthy(),
    );
    await Promise.resolve();
    expect(body.scrollTop).toBe(160);
  });

  it("shows a pending approval row and sheet, then closes and focuses the approval card", async () => {
    const initial = trace({ approval: "ap1" });
    const card: ApprovalCard = {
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
      cautions: ["not_undoable"],
      cwd: "/home/ada/project",
    };
    const onClose = vi.fn();
    const commands = {
      command: vi.fn(async (name: string) => {
        if (name === "run_trace") return initial;
        if (name === "approval_list") return [card];
        throw new Error(`unexpected ${name}`);
      }),
    } as unknown as Commands;
    const h = render(() => {
      const [open, setOpen] = createSignal(true);
      return (
        <Show when={open()}>
          <RunDetailsView
            run="r1"
            commands={commands}
            onClose={() => {
              onClose();
              setOpen(false);
            }}
          />
        </Show>
      );
    });
    const approvalCard = document.createElement("article");
    approvalCard.dataset.approval = "ap1";
    approvalCard.tabIndex = -1;
    document.body.append(approvalCard);
    try {
      const row = await waitFor(() =>
        element<HTMLButtonElement>(h.baseElement, '[data-approval-row="ap1"]'),
      );
      await waitFor(() => expect(row.textContent).toContain("rm -rf target"));
      expect(row.textContent).toContain("Waiting for approval");
      fireEvent.click(row);
      const sheet = await waitFor(() =>
        screen.getByRole("dialog", { name: /Waiting for approval/ }),
      );
      expect(sheet.textContent).toContain("Pending");
      expect(sheet.textContent).toContain("rm -rf target");
      fireEvent.click(within(sheet).getByRole("button", { name: "Go to approval" }));
      await waitFor(() => expect(onClose).toHaveBeenCalledOnce());
      await waitFor(() => expect(document.activeElement).toBe(approvalCard));
    } finally {
      approvalCard.remove();
    }
  });
  it("steps phone Back from full text to the summary, the Run list, and Chat", async () => {
    const longOutput = Array.from({ length: 240 }, (_, i) => `line ${i + 1}`).join("\n");
    const initial = trace({
      steps: [step({ actions: [action({ output: text(longOutput) })] })],
    });
    const h = setupMobile(initial);
    const push = vi.spyOn(history, "pushState");
    fireEvent.click(element<HTMLButtonElement>(h.view.baseElement, "[data-open-run]"));
    await waitFor(() => expect(element(h.view.baseElement, '[data-action="a1"]')).toBeTruthy());
    expect(history.state).toMatchObject({
      chat: "h1",
      nehaDialog: true,
      nehaRunDetails: "r1",
    });
    expect(typeof history.state?.nehaRunDetailsSession).toBe("string");
    expect(push).toHaveBeenCalledTimes(1);

    fireEvent.click(element<HTMLButtonElement>(h.view.baseElement, '[data-action="a1"] button'));
    const sheet = await waitFor(() => screen.getByRole("dialog", { name: /Shell command/ }));
    expect(history.state).toMatchObject({
      chat: "h1",
      nehaDialog: true,
      nehaRunDetails: "r1",
      nehaRunDetailSheet: true,
    });
    expect(push).toHaveBeenCalledTimes(2);

    fireEvent.click(within(sheet).getByRole("button", { name: "View full text" }));
    await waitFor(() => expect(sheet.textContent).toContain("line 120"));
    history.back();
    await waitFor(() => expect(sheet.textContent).not.toContain("line 120"));
    expect(sheet.isConnected).toBe(true);
    expect(within(sheet).queryByRole("button", { name: "Back" })).toBeNull();
    await waitFor(() =>
      expect(document.activeElement).toBe(within(sheet).getByRole("button", { name: "Close" })),
    );
    expect(history.state).toMatchObject({
      nehaDialog: true,
      nehaRunDetails: "r1",
      nehaRunDetailSheet: true,
    });

    history.back();
    await waitFor(() => expect(document.querySelector("[data-run-detail-sheet]")).toBeNull());
    const list = element<HTMLElement>(h.view.baseElement, "[data-run-details]");
    expect(list.querySelector('[data-action="a1"]')).toBeTruthy();
    expect(history.state).toMatchObject({
      chat: "h1",
      nehaDialog: true,
      nehaRunDetails: "r1",
    });
    expect(history.state?.nehaRunDetailSheet).toBeUndefined();

    history.back();
    await waitFor(() => expect(document.querySelector("[data-run-details]")).toBeNull());
    expect(element(h.view.baseElement, "[data-chat-visible]")).toBeTruthy();
    expect(h.overlay.run()).toBeNull();
    expect(history.state).toEqual({ chat: "h1" });
  });

  it("keeps one detail-sheet history step when the same row is clicked again on a phone", async () => {
    const initial = trace({
      steps: [step({ actions: [action({ output: text("inline output") })] })],
    });
    const h = setupMobile(initial);
    fireEvent.click(element<HTMLButtonElement>(h.view.baseElement, "[data-open-run]"));
    await waitFor(() => expect(element(h.view.baseElement, '[data-action="a1"]')).toBeTruthy());
    const row = element<HTMLButtonElement>(h.view.baseElement, '[data-action="a1"] button');
    fireEvent.click(row);
    const sheet = await waitFor(() => screen.getByRole("dialog", { name: /Shell command/ }));
    expect(history.state).toMatchObject({ nehaRunDetailSheet: true });
    const push = vi.spyOn(history, "pushState");
    fireEvent.click(row);
    expect(screen.getByRole("dialog", { name: /Shell command/ })).toBe(sheet);
    expect(push).not.toHaveBeenCalled();
    expect(history.state).toMatchObject({ nehaRunDetailSheet: true });
  });

  it("closes the sheet and the Run list and focuses the approval card from a phone sheet", async () => {
    const initial = trace({ approval: "ap1" });
    const card: ApprovalCard = {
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
    };
    const h = setupMobile(initial, (name) => {
      if (name === "approval_list") return [card];
      throw new Error(`unexpected ${name}`);
    });
    history.replaceState({ view: "chats", chat: null }, "");
    history.pushState({ view: "chats", chat: "h1" }, "");
    const approvalCard = document.createElement("article");
    approvalCard.dataset.approval = "ap1";
    approvalCard.tabIndex = -1;
    approvalCard.textContent = "Approval card";
    const scrolled = vi.fn();
    Object.assign(approvalCard, { scrollIntoView: scrolled });
    document.body.append(approvalCard);
    onTestFinished(() => approvalCard.remove());

    fireEvent.click(element<HTMLButtonElement>(h.view.baseElement, "[data-open-run]"));
    const row = await waitFor(() =>
      element<HTMLButtonElement>(h.view.baseElement, '[data-approval-row="ap1"]'),
    );
    await waitFor(() => expect(row.textContent).toContain("rm -rf target"));
    fireEvent.click(row);
    const sheet = await waitFor(() => screen.getByRole("dialog", { name: /Waiting for approval/ }));
    expect(history.state).toMatchObject({
      view: "chats",
      chat: "h1",
      nehaDialog: true,
      nehaRunDetails: "r1",
      nehaRunDetailSheet: true,
    });
    fireEvent.click(within(sheet).getByRole("button", { name: "Go to approval" }));

    await waitFor(() => expect(document.querySelector("[data-run-details]")).toBeNull());
    await waitFor(() => expect(document.activeElement).toBe(approvalCard));
    expect(scrolled).toHaveBeenCalledWith({ block: "center" });
    expect(document.querySelector("[data-run-detail-sheet]")).toBeNull();
    expect(element(h.view.baseElement, "[data-chat-visible]")).toBeTruthy();
    expect(h.overlay.run()).toBeNull();
    expect(history.state).toEqual({ view: "chats", chat: "h1" });

    // One Back press returns directly to the Chats list (no duplicate Chat entry).
    const popped = new Promise<void>((resolve) => {
      window.addEventListener("popstate", () => resolve(), { once: true });
    });
    history.back();
    await popped;
    expect(document.querySelector("[data-run-details]")).toBeNull();
    expect(document.querySelector("[data-run-detail-sheet]")).toBeNull();
    expect(h.overlay.run()).toBeNull();
    expect(history.state).toEqual({ view: "chats", chat: null });

    // Stepping Forward lands cleanly on Chat with no leaked Run details marker.
    const forwarded = new Promise<void>((resolve) => {
      window.addEventListener("popstate", () => resolve(), { once: true });
    });
    history.forward();
    await forwarded;
    expect(document.querySelector("[data-run-details]")).toBeNull();
    expect(h.overlay.run()).toBeNull();
    expect(history.state).toEqual({ view: "chats", chat: "h1" });
  });

  it("gains phone Back steps when a wide-open Run card and detail sheet narrow", async () => {
    const longOutput = Array.from({ length: 240 }, (_, i) => `line ${i + 1}`).join("\n");
    const initial = trace({
      steps: [step({ actions: [action({ output: text(longOutput) })] })],
    });
    const h = setupResponsive(initial, 1280);
    fireEvent.click(element<HTMLButtonElement>(h.view.baseElement, "[data-open-run]"));
    await waitFor(() => expect(element(h.view.baseElement, '[data-action="a1"]')).toBeTruthy());
    fireEvent.click(element<HTMLButtonElement>(h.view.baseElement, '[data-action="a1"] button'));
    const sheet = await waitFor(() => screen.getByRole("dialog", { name: /Shell command/ }));
    fireEvent.click(within(sheet).getByRole("button", { name: "View full text" }));
    await waitFor(() => expect(sheet.textContent).toContain("line 120"));
    expect(history.state).toEqual({ chat: "h1" });

    h.media.setWidth(390);
    await waitFor(() =>
      expect(history.state).toMatchObject({
        chat: "h1",
        nehaDialog: true,
        nehaRunDetails: "r1",
        nehaRunDetailSheet: true,
      }),
    );

    // Back 1: full text -> summary.
    history.back();
    await waitFor(() => expect(sheet.textContent).not.toContain("line 120"));
    expect(sheet.isConnected).toBe(true);

    // Back 2: summary -> RunDetailsView.
    history.back();
    await waitFor(() => expect(document.querySelector("[data-run-detail-sheet]")).toBeNull());
    expect(document.querySelector("[data-run-details]")).toBeTruthy();

    // Back 3: RunDetailsView -> Chat.
    history.back();
    await waitFor(() => expect(document.querySelector("[data-run-details]")).toBeNull());
    expect(history.state).toEqual({ chat: "h1" });
  });

  it("closes an open image lightbox on mobile Back before closing the detail sheet", async () => {
    const initial = trace({
      steps: [step({ actions: [action({ image: "sha256" })] })],
    });
    const h = setupMobile(initial);
    fireEvent.click(element<HTMLButtonElement>(h.view.baseElement, "[data-open-run]"));
    await waitFor(() => expect(element(h.view.baseElement, '[data-action="a1"]')).toBeTruthy());
    fireEvent.click(element<HTMLButtonElement>(h.view.baseElement, '[data-action="a1"] button'));
    const sheet = await waitFor(() => screen.getByRole("dialog", { name: /Shell command/ }));
    const imageButton = within(sheet).getByRole("button", { name: "Screenshot" });
    imageButton.focus();
    fireEvent.click(imageButton);
    await waitFor(() => expect(document.querySelector(".file-lightbox")).toBeTruthy());

    // Back 1: closes the lightbox while keeping the sheet open and restoring focus.
    history.back();
    await waitFor(() => expect(document.querySelector(".file-lightbox")).toBeNull());
    expect(sheet.isConnected).toBe(true);
    expect(document.activeElement).toBe(imageButton);
    expect(history.state).toMatchObject({
      chat: "h1",
      nehaDialog: true,
      nehaRunDetails: "r1",
      nehaRunDetailSheet: true,
    });

    // Back 2: closes the detail sheet.
    history.back();
    await waitFor(() => expect(document.querySelector("[data-run-detail-sheet]")).toBeNull());
    expect(document.querySelector("[data-run-details]")).toBeTruthy();

    // Back 3: closes Run details.
    history.back();
    await waitFor(() => expect(document.querySelector("[data-run-details]")).toBeNull());
    expect(history.state).toEqual({ chat: "h1" });
  });

  it("reuses the mobile sheet history entry when swapping targets and resets after closing", async () => {
    const initial = trace({
      steps: [
        step({
          actions: [
            action({ action: "a1", summary: "first command", output: text("first output") }),
            action({ action: "a2", summary: "second command", output: text("second output") }),
          ],
        }),
      ],
    });
    const h = setupMobile(initial);
    const trigger = h.trigger();
    if (!trigger) throw new Error("missing trigger");

    h.overlay.open("r1", trigger, "a1");
    const firstSheet = await waitFor(() =>
      screen.getByRole("dialog", { name: /Shell command.*first command/ }),
    );
    await waitFor(() => expect(history.state).toMatchObject({ nehaRunDetailSheet: true }));
    expect(firstSheet.textContent).toContain("first output");
    const detailsLayer = element<HTMLElement>(document.body, ".run-details-layer");
    expect(detailsLayer.inert).toBe(true);
    const lengthAfterFirst = history.length;

    // Swapping focusAction while a sheet is open reuses its history entry.
    h.overlay.open("r1", trigger, "a2");
    const secondSheet = await waitFor(() =>
      screen.getByRole("dialog", { name: /Shell command.*second command/ }),
    );
    await waitFor(() => expect(history.state).toMatchObject({ nehaRunDetailSheet: true }));
    expect(secondSheet.textContent).toContain("second output");
    expect(history.length).toBe(lengthAfterFirst);

    // Closing the swapped sheet and opening a fresh one pushes a new step again.
    history.back();
    await waitFor(() => expect(document.querySelector("[data-run-detail-sheet]")).toBeNull());
    expect(detailsLayer.inert).toBe(false);
    expect(history.state).toMatchObject({ chat: "h1", nehaRunDetails: "r1" });
    expect(history.state?.nehaRunDetailSheet).toBeUndefined();

    const push = vi.spyOn(history, "pushState");
    fireEvent.click(element<HTMLButtonElement>(h.view.baseElement, '[data-action="a1"] button'));
    await waitFor(() => screen.getByRole("dialog", { name: /Shell command.*first command/ }));
    expect(push).toHaveBeenCalledTimes(1);
    const lengthAfterReopen = history.length;

    // Directly replacing the open sheet target reuses that entry too.
    fireEvent.click(element<HTMLButtonElement>(h.view.baseElement, '[data-action="a2"] button'));
    await waitFor(() => screen.getByRole("dialog", { name: /Shell command.*second command/ }));
    expect(push).toHaveBeenCalledTimes(1);
    expect(history.length).toBe(lengthAfterReopen);

    // Two Back presses unwind Sheet -> RunDetailsView -> Chat.
    history.back();
    await waitFor(() => expect(document.querySelector("[data-run-detail-sheet]")).toBeNull());
    expect(document.querySelector("[data-run-details]")).toBeTruthy();

    history.back();
    await waitFor(() => expect(document.querySelector("[data-run-details]")).toBeNull());
    expect(history.state).toEqual({ chat: "h1" });
  });
});

describe("RunDetailsView web activity", () => {
  it("lists a step's native searches and page reads with their sources", async () => {
    const initial = trace({
      steps: [
        step({
          step: 1,
          web_activities: [
            {
              kind: "search",
              queries: ["lisbon weather"],
              sources: [
                {
                  title: "Lisbon weather",
                  url: "https://weather.example/lisbon",
                  snippet: "Sunny",
                },
                { title: "Script", url: "javascript:alert(1)" },
              ],
            },
            { kind: "fetch", url: "https://example.com/page" },
          ],
        }),
      ],
    });
    const { view } = setup(initial);
    await waitFor(() => expect(view.baseElement.textContent).toContain("Web search"));
    const rows = Array.from(view.baseElement.querySelectorAll<HTMLElement>(".run-details__web"));
    expect(rows).toHaveLength(2);
    expect(rows[0]?.textContent).toContain("Web search");
    expect(rows[0]?.textContent).toContain("lisbon weather");
    expect(rows[0]?.textContent).toContain("1 source");
    // A page read without sources is a static row with no button or chevron.
    expect(rows[1]?.textContent).toContain("Read web page");
    expect(rows[1]?.textContent).toContain("https://example.com/page");
    expect(rows[1]?.querySelector("button")).toBeNull();
    fireEvent.click(element<HTMLButtonElement>(rows[0] as HTMLElement, "button"));
    const sheet = await waitFor(() => screen.getByRole("dialog", { name: /Web search/ }));
    const link = within(sheet).getByRole("link", { name: /Lisbon weather/ });
    expect(link.getAttribute("href")).toBe("https://weather.example/lisbon");
    expect(link.getAttribute("target")).toBe("_blank");
    expect(sheet.textContent).not.toContain("Script");
  });

  it("opens distinct sheets for two native web activities in the same step with identical targets", async () => {
    const initial = trace({
      steps: [
        step({
          step: 1,
          web_activities: [
            {
              kind: "search",
              queries: [],
              sources: [{ title: "First source", url: "https://example.com/first" }],
            },
            {
              kind: "search",
              queries: [],
              sources: [{ title: "Second source", url: "https://example.com/second" }],
            },
          ],
        }),
      ],
    });
    const { view } = setup(initial);
    await waitFor(() =>
      expect(view.baseElement.querySelectorAll(".run-details__web")).toHaveLength(2),
    );
    const rows = Array.from(view.baseElement.querySelectorAll<HTMLElement>(".run-details__web"));
    fireEvent.click(element<HTMLButtonElement>(rows[0] as HTMLElement, "button"));
    const firstSheet = await waitFor(() => screen.getByRole("dialog", { name: /Web search/ }));
    expect(firstSheet.textContent).toContain("First source");

    fireEvent.click(element<HTMLButtonElement>(rows[1] as HTMLElement, "button"));
    await waitFor(() =>
      expect(screen.getByRole("dialog", { name: /Web search/ }).textContent).toContain(
        "Second source",
      ),
    );
  });

  it("shows a web search action's sources inside its expanded details", async () => {
    const initial = trace({
      steps: [
        step({
          step: 1,
          actions: [
            action({
              tool: "web_search",
              summary: "weather in Lisbon",
              arguments: text('{"query":"weather in Lisbon"}'),
              output: text(
                JSON.stringify({
                  results: [
                    {
                      title: "Lisbon weather",
                      url: "https://weather.example/lisbon",
                      snippet: "Sunny",
                      summary: "It is sunny.",
                    },
                    { title: "Plain page", url: "http://plain.example/page" },
                  ],
                  note: "Use only these result URLs as sources; never invent links.",
                }),
              ),
            }),
          ],
        }),
      ],
    });
    const { view } = setup(initial);
    await waitFor(() => expect(view.baseElement.textContent).toContain("Web search"));
    const toggle = element<HTMLButtonElement>(
      element<HTMLElement>(view.baseElement, '[data-action="a1"]'),
      "button",
    );
    expect(toggle.textContent).toContain("2 sources");
    fireEvent.click(toggle);
    const sheet = await waitFor(() => screen.getByRole("dialog", { name: /Web search/ }));
    const links = within(sheet).getAllByRole("link");
    expect(links.map((link) => link.getAttribute("href"))).toContain(
      "https://weather.example/lisbon",
    );
    expect(sheet.textContent).toContain("Plain page");
  });
});

describe("RunDetailsView conversation entry", () => {
  function processStart(overrides: Partial<TraceAction> = {}): TraceAction {
    return action({
      action: "p1",
      tool: "process_start",
      computer: "c1",
      summary: "Start the coding agent",
      arguments: text('{"command":"dsh --profile headless","label":"Fix the preview"}'),
      output: text('{"session":"session-dsh","computer":"c1"}'),
      ...overrides,
    });
  }

  const session = (overrides: Record<string, unknown> = {}) => ({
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
    ...overrides,
  });

  const conversationSnapshot = {
    session_id: "session-dsh",
    computer: "c1",
    bot: "b1",
    status: "exited" as const,
    pty: true,
    can_stop: false,
    label: "Fix the preview",
    conversation: {
      tool: "dsh" as const,
      status: "completed" as const,
      agent_session_id: "session-abc",
      turns: [
        {
          process_session_id: "session-dsh",
          status: "completed" as const,
          prompt: "Fix the preview.",
          replies: ["Fixed."],
        },
      ],
    },
  };

  it("offers the conversation from a process_start sheet whose session is inspectable", async () => {
    const initial = trace({
      steps: [step({ step: 1, actions: [processStart()] })],
    });
    const h = setup(initial, (name) => {
      if (name === "run_trace") return initial;
      if (name === "background_process_list") return { sessions: [session()] };
      if (name === "background_process_inspect") return conversationSnapshot;
      throw new Error(`unexpected ${name}`);
    });
    await waitFor(() =>
      expect(h.view.baseElement.querySelector('[data-action="p1"]')).toBeTruthy(),
    );
    fireEvent.click(element<HTMLButtonElement>(h.view.baseElement, '[data-action="p1"] button'));
    const sheet = await waitFor(() =>
      screen.getByRole("dialog", { name: /Start the coding agent/ }),
    );
    const entry = await waitFor(() => within(sheet).getByRole("button", { name: "Coding chat" }));
    expect(entry.textContent).toBe("Coding chat");

    fireEvent.click(entry);
    const dialog = await waitFor(() => element<HTMLElement>(document.body, ".coding-conv"));
    expect(dialog).toBeTruthy();
    await waitFor(() =>
      expect(h.view.baseElement.querySelector(".coding-conv__prompt")).toBeTruthy(),
    );
    expect(h.command).toHaveBeenCalledWith("background_process_inspect", {
      computer: "c1",
      session_id: "session-dsh",
      view: "conversation",
    });
  });

  it("keeps the row quiet when the session list fails or names no coding agent", async () => {
    const initial = trace({ steps: [step({ step: 1, actions: [processStart()] })] });
    const failing = setup(initial, (name) => {
      if (name === "run_trace") return initial;
      if (name === "background_process_list") throw new Error("offline");
      throw new Error(`unexpected ${name}`);
    });
    await waitFor(() =>
      expect(failing.view.baseElement.querySelector('[data-action="p1"]')).toBeTruthy(),
    );
    fireEvent.click(
      element<HTMLButtonElement>(failing.view.baseElement, '[data-action="p1"] button'),
    );
    const failingSheet = await waitFor(() =>
      screen.getByRole("dialog", { name: /Start the coding agent/ }),
    );
    await waitFor(() =>
      expect(failing.calls.some((call) => call.name === "background_process_list")).toBe(true),
    );
    await Promise.resolve();
    expect(within(failingSheet).queryByRole("button", { name: "Coding chat" })).toBeNull();
    cleanup();

    const ordinary = setup(initial, (name) => {
      if (name === "run_trace") return initial;
      if (name === "background_process_list")
        // No coding agent is named by the record or its command line.
        return { sessions: [session({ agent_tool: undefined, command: "bun dev" })] };
      throw new Error(`unexpected ${name}`);
    });
    await waitFor(() =>
      expect(ordinary.view.baseElement.querySelector('[data-action="p1"]')).toBeTruthy(),
    );
    fireEvent.click(
      element<HTMLButtonElement>(ordinary.view.baseElement, '[data-action="p1"] button'),
    );
    const ordinarySheet = await waitFor(() =>
      screen.getByRole("dialog", { name: /Start the coding agent/ }),
    );
    await waitFor(() =>
      expect(ordinary.calls.some((call) => call.name === "background_process_list")).toBe(true),
    );
    await Promise.resolve();
    expect(within(ordinarySheet).queryByRole("button", { name: "Coding chat" })).toBeNull();
  });

  it("offers the conversation for a legacy session that records only its command", async () => {
    // An older Space answered no `agent_tool` key: the command line still
    // names the agent, so the row must offer its conversation.
    const initial = trace({ steps: [step({ step: 1, actions: [processStart()] })] });
    const h = setup(initial, (name) => {
      if (name === "run_trace") return initial;
      if (name === "background_process_list")
        return { sessions: [session({ agent_tool: undefined })] };
      if (name === "background_process_inspect") return conversationSnapshot;
      throw new Error(`unexpected ${name}`);
    });
    await waitFor(() =>
      expect(h.view.baseElement.querySelector('[data-action="p1"]')).toBeTruthy(),
    );
    fireEvent.click(element<HTMLButtonElement>(h.view.baseElement, '[data-action="p1"] button'));
    const entry = await waitFor(() => screen.getByRole("button", { name: "Coding chat" }));
    expect(entry.textContent).toBe("Coding chat");
  });

  it("reads no session from an output that is not a whole JSON object", async () => {
    const truncated = trace({
      steps: [
        step({
          step: 1,
          actions: [
            processStart({
              output: text('{"session":"session-dsh"', true),
            }),
          ],
        }),
      ],
    });
    const h = setup(truncated, (name) => {
      if (name === "run_trace") return truncated;
      throw new Error(`unexpected ${name}`);
    });
    await waitFor(() =>
      expect(h.view.baseElement.querySelector('[data-action="p1"]')).toBeTruthy(),
    );
    fireEvent.click(element<HTMLButtonElement>(h.view.baseElement, '[data-action="p1"] button'));
    await waitFor(() =>
      expect(screen.getByRole("dialog", { name: /Start the coding agent/ })).toBeTruthy(),
    );
    await Promise.resolve();
    expect(h.calls.some((call) => call.name === "background_process_list")).toBe(false);
    expect(screen.queryByRole("button", { name: "Coding chat" })).toBeNull();
  });

  it("returns to the Run from Back and Escape, and closes the whole layer from Close", async () => {
    const initial = trace({ steps: [step({ step: 1, actions: [processStart()] })] });
    const h = setup(initial, (name) => {
      if (name === "run_trace") return initial;
      if (name === "background_process_list") return { sessions: [session()] };
      if (name === "background_process_inspect") return conversationSnapshot;
      throw new Error(`unexpected ${name}`);
    });
    await waitFor(() =>
      expect(h.view.baseElement.querySelector('[data-action="p1"]')).toBeTruthy(),
    );
    fireEvent.click(element<HTMLButtonElement>(h.view.baseElement, '[data-action="p1"] button'));
    fireEvent.click(await waitFor(() => screen.getByRole("button", { name: "Coding chat" })));
    await waitFor(() => expect(document.querySelector(".coding-conv")).toBeTruthy());

    // Escape steps back to the Run it covers and restores focus to the process row.
    const rowButton = element<HTMLButtonElement>(h.view.baseElement, '[data-action="p1"] button');
    const press = (key: string) => {
      const event = new KeyboardEvent("keydown", { key, bubbles: true, cancelable: true });
      document.activeElement?.dispatchEvent(event) ?? document.dispatchEvent(event);
    };
    press("Escape");
    await waitFor(() => expect(document.querySelector(".coding-conv")).toBeNull());
    expect(document.querySelector(".run-details")).toBeTruthy();
    expect(document.activeElement).toBe(rowButton);
    expect(h.onClose).not.toHaveBeenCalled();

    // Reopening and pressing Close closes the Run beneath it too.
    fireEvent.click(element<HTMLButtonElement>(h.view.baseElement, '[data-action="p1"] button'));
    fireEvent.click(await waitFor(() => screen.getByRole("button", { name: "Coding chat" })));
    const dialog = await waitFor(() => element<HTMLElement>(document.body, ".coding-conv"));
    fireEvent.click(element<HTMLButtonElement>(dialog, ".dialog__close"));
    expect(h.onClose).toHaveBeenCalledOnce();
  });

  it("hands the sheet's phone step to the coding chat and returns to the Run list on Back", async () => {
    const initial = trace({ steps: [step({ step: 1, actions: [processStart()] })] });
    const h = setupMobile(initial, (name) => {
      if (name === "background_process_list") return { sessions: [session()] };
      if (name === "background_process_inspect") return conversationSnapshot;
      throw new Error(`unexpected ${name}`);
    });
    fireEvent.click(element<HTMLButtonElement>(h.view.baseElement, "[data-open-run]"));
    await waitFor(() =>
      expect(h.view.baseElement.querySelector('[data-action="p1"]')).toBeTruthy(),
    );
    fireEvent.click(element<HTMLButtonElement>(h.view.baseElement, '[data-action="p1"] button'));
    const sheet = await waitFor(() =>
      screen.getByRole("dialog", { name: /Start the coding agent/ }),
    );
    const entry = await waitFor(() => within(sheet).getByRole("button", { name: "Coding chat" }));
    expect(history.state).toMatchObject({
      nehaDialog: true,
      nehaRunDetails: "r1",
      nehaRunDetailSheet: true,
    });

    const push = vi.spyOn(history, "pushState");
    fireEvent.click(entry);
    await waitFor(() => expect(document.querySelector(".coding-conv")).toBeTruthy());
    await waitFor(() => expect(document.querySelector(".coding-conv__prompt")).toBeTruthy());
    expect(document.querySelector("[data-run-detail-sheet]")).toBeNull();
    expect(push).not.toHaveBeenCalled();
    expect(history.state).toMatchObject({
      chat: "h1",
      nehaDialog: true,
      nehaRunDetails: "r1",
      nehaCodingConversation: true,
    });
    expect(history.state?.nehaRunDetailSheet).toBeUndefined();

    history.back();
    await waitFor(() => expect(document.querySelector(".coding-conv")).toBeNull());
    expect(document.querySelector("[data-run-details]")).toBeTruthy();
    expect(document.querySelector("[data-run-detail-sheet]")).toBeNull();
    expect(history.state).toMatchObject({
      chat: "h1",
      nehaDialog: true,
      nehaRunDetails: "r1",
    });
    expect(history.state?.nehaCodingConversation).toBeUndefined();
    expect(history.state?.nehaRunDetailSheet).toBeUndefined();

    history.back();
    await waitFor(() => expect(document.querySelector("[data-run-details]")).toBeNull());
    expect(history.state).toEqual({ chat: "h1" });
  });

  it("returns to Run details on Back after a wide-open sheet narrows and opens Coding chat", async () => {
    const initial = trace({ steps: [step({ step: 1, actions: [processStart()] })] });
    const h = setupResponsive(initial, 1280, (name) => {
      if (name === "background_process_list") return { sessions: [session()] };
      if (name === "background_process_inspect") return conversationSnapshot;
      throw new Error(`unexpected ${name}`);
    });
    fireEvent.click(element<HTMLButtonElement>(h.view.baseElement, "[data-open-run]"));
    await waitFor(() =>
      expect(h.view.baseElement.querySelector('[data-action="p1"]')).toBeTruthy(),
    );
    fireEvent.click(element<HTMLButtonElement>(h.view.baseElement, '[data-action="p1"] button'));
    const sheet = await waitFor(() =>
      screen.getByRole("dialog", { name: /Start the coding agent/ }),
    );
    const entry = await waitFor(() => within(sheet).getByRole("button", { name: "Coding chat" }));
    expect(history.state).toEqual({ chat: "h1" });

    h.media.setWidth(390);
    await waitFor(() =>
      expect(history.state).toMatchObject({
        chat: "h1",
        nehaDialog: true,
        nehaRunDetails: "r1",
        nehaRunDetailSheet: true,
      }),
    );

    const push = vi.spyOn(history, "pushState");
    fireEvent.click(entry);
    await waitFor(() => expect(document.querySelector(".coding-conv")).toBeTruthy());
    await waitFor(() => expect(document.querySelector(".coding-conv__prompt")).toBeTruthy());
    expect(push).not.toHaveBeenCalled();
    expect(history.state).toMatchObject({
      chat: "h1",
      nehaDialog: true,
      nehaRunDetails: "r1",
      nehaCodingConversation: true,
    });
    expect(history.state?.nehaRunDetailSheet).toBeUndefined();

    // Back returns to RunDetailsView rather than closing RunDetailsView.
    history.back();
    await waitFor(() => expect(document.querySelector(".coding-conv")).toBeNull());
    expect(document.querySelector("[data-run-details]")).toBeTruthy();
    expect(history.state).toMatchObject({
      chat: "h1",
      nehaDialog: true,
      nehaRunDetails: "r1",
    });

    history.back();
    await waitFor(() => expect(document.querySelector("[data-run-details]")).toBeNull());
    expect(history.state).toEqual({ chat: "h1" });
  });

  it("localizes budget timeout errors, explains internal-only steps, and hides dead earlier-page buttons", async () => {
    setLocale("zh-CN");
    const rawTimeout =
      "I stopped this run at its next safe point because it reached its wall-clock limit: 3731.533s elapsed (limit: 3600s).";
    setup(
      trace({
        run: runItem({
          status: "failed",
          error: rawTimeout,
          action_count: 0,
          total_tokens: 755_000,
        }),
        step_count: 24,
        steps: [],
        has_earlier: true,
      }),
    );
    const alert = await screen.findByRole("alert");
    expect(alert.textContent).toContain("1 小时");
    expect(alert.textContent).not.toContain("wall-clock limit");
    expect(alert.textContent).toContain("发送「继续」");
    expect(alert.textContent).not.toContain("子智能体");
    expect(screen.getByText(/共进行了 24 步内部处理/)).toBeTruthy();
    // Even if an older server reports has_earlier with an empty page, never
    // render a dead no-op Load earlier button.
    expect(screen.queryByRole("button", { name: "加载更早步骤" })).toBeNull();
  });

  it("uses honest background work budget copy in Chinese and English without a continue prompt", async () => {
    const wallClock =
      "I stopped this run at its next safe point because it reached its wall-clock limit: 3600s elapsed (limit: 3600s).";
    const actions =
      "I stopped this run at its next safe point because it reached its Action limit: actions used: 1000 (limit: 1000).";
    const cases = [
      {
        locale: "zh-CN" as const,
        raw: wallClock,
        expected: "这项后台处理达到了单次时长上限（1 小时），已自动停止并通知 Bot 接手处理。",
        forbidden: ["wall-clock", "1h", "继续", "continue"],
      },
      {
        locale: "zh-CN" as const,
        raw: actions,
        expected: "这项后台处理达到了单次操作上限（1000 步），已自动停止并通知 Bot 接手处理。",
        forbidden: ["Action limit", "actions used", "继续", "continue"],
      },
      {
        locale: "en-US" as const,
        raw: wallClock,
        expected:
          "This background work reached its single-run time limit (1h) and stopped automatically. The Bot has been notified to handle the next steps.",
        forbidden: ["wall-clock", "continue"],
      },
      {
        locale: "en-US" as const,
        raw: actions,
        expected:
          "This background work reached its single-run action limit (1000) and stopped automatically. The Bot has been notified to handle the next steps.",
        forbidden: ["Action limit", "continue"],
      },
    ];
    for (const item of cases) {
      setLocale(item.locale);
      setup(
        trace({
          run: runItem({
            origin: "subagent",
            status: "failed",
            error: item.raw,
            action_count: 0,
          }),
        }),
      );
      const alert = await screen.findByRole("alert");
      expect(alert.textContent).toContain(item.expected);
      for (const forbidden of item.forbidden) {
        expect(alert.textContent).not.toContain(forbidden);
      }
      cleanup();
    }
  });
});
