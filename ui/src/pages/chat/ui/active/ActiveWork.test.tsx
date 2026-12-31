import { cleanup, fireEvent, render, screen, waitFor } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { Bot, BotActiveRunsResult, Commands, RunListItem } from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import { forgetShortcutLayers } from "@/shared/lib/interaction";
import { stubMatchMedia } from "@/test/browserEnv";
import ActiveQueueRow from "./ActiveQueueRow";
import ActiveWorkDrawer from "./ActiveWorkDrawer";
import ActiveWorkList from "./ActiveWorkList";

const NOW = Date.parse("2026-01-01T10:06:00.000Z");

function run(overrides: Partial<RunListItem> = {}): RunListItem {
  return {
    run: "r1",
    chat: "h1",
    bot: "b1",
    message: "m1",
    origin: "user",
    status: "running",
    action_count: 0,
    has_reasoning: false,
    has_details: false,
    total_tokens: 0,
    ...overrides,
  };
}

function activeResult(overrides: Partial<BotActiveRunsResult> = {}): BotActiveRunsResult {
  return {
    bot: "b1",
    executing_main: 3,
    max_concurrent_runs_per_bot: 3,
    queued_main: 2,
    waiting_main: 1,
    opaque_busy_count: 1,
    runs: [
      run({
        run: "r-wait",
        chat: "h1",
        thread_id: "t2",
        title: "Refactor billing lock",
        status: "waiting",
        waiting_kind: "approval",
        waiting_target: "a1",
        started_at: "2026-01-01T10:02:00.000Z",
        can_stop: true,
        can_view_process: true,
      }),
      run({
        run: "r-run",
        chat: "h1",
        thread_id: "t1",
        title: "Clarify permissions",
        status: "running",
        current_step_kind: "command",
        started_at: "2026-01-01T10:00:00.000Z",
        can_stop: true,
        can_view_process: true,
      }),
      run({
        run: "r-auto",
        chat: "g1",
        title: "Release notes",
        conversation_name: "Releases",
        status: "running",
        origin: "automation",
        current_step_kind: "browsing",
        started_at: "2026-01-01T10:04:00.000Z",
        can_stop: false,
        can_view_process: true,
      }),
      run({
        run: "r-q1",
        chat: "h1",
        title: "Mobile input check",
        status: "queued",
        queue_reason: "slot",
        position: 1,
        queued_at: "2026-01-01T10:04:00.000Z",
        can_stop: true,
        can_view_process: true,
      }),
      run({
        run: "r-q2",
        chat: "g1",
        title: "Disk check",
        conversation_name: "Ops",
        status: "queued",
        origin: "automation",
        queue_reason: "computer_offline",
        computer_name: "pluto",
        queued_at: "2026-01-01T10:05:30.000Z",
        can_stop: true,
        can_view_process: true,
      }),
    ],
    ...overrides,
  };
}

function fakeCommands(): { commands: Commands; command: ReturnType<typeof vi.fn> } {
  const command = vi.fn(async () => ({ run: "r-run", status: "cancelled" }));
  return { commands: { command } as unknown as Commands, command };
}

function fakeActiveWork() {
  return {
    removeRun: vi.fn(),
    refresh: vi.fn(async () => {}),
  };
}

afterEach(() => {
  cleanup();
  flush(() => setLocale("en-US"));
  forgetShortcutLayers();
  vi.restoreAllMocks();
});

describe("ActiveQueueRow", () => {
  function renderRow(options: {
    multiBot?: boolean;
    botName?: string;
    uncertain?: boolean;
    position?: number;
    activeWork?: BotActiveRunsResult | null;
    busyElsewhere?: boolean;
  }) {
    const [queue] = createSignal({
      status: "queued" as const,
      position: options.position ?? 1,
      ...(options.busyElsewhere === true ? { busyElsewhere: true } : {}),
    });
    const [activeWork] = createSignal(
      options.activeWork === undefined
        ? activeResult({
            executing_main: 3,
            max_concurrent_runs_per_bot: 3,
            queued_main: 2,
            waiting_main: 1,
          })
        : options.activeWork,
    );
    const onOpen = vi.fn();
    const rendered = render(() => (
      <ActiveQueueRow
        queue={queue}
        botName={() => options.botName ?? null}
        multiBot={() => options.multiBot === true}
        uncertain={() => options.uncertain === true}
        activeWork={activeWork}
        onOpen={onOpen}
      />
    ));
    return { ...rendered, onOpen };
  }

  it("shows the private, multi-Bot, same-thread, and offline forms", () => {
    const privateRow = renderRow({ botName: "Neha Dev" });
    const privateButton = privateRow.getByRole("button", { name: "Queued · 3/3" });
    expect(privateButton.classList.contains("composer__queue")).toBe(true);
    fireEvent.click(privateButton);
    expect(privateRow.onOpen).toHaveBeenCalledWith(privateButton);
    privateRow.unmount();

    const multi = renderRow({ multiBot: true, botName: "Neha Dev" });
    expect(multi.getByRole("button", { name: "Neha Dev · Queued 3/3" })).toBeTruthy();
    multi.unmount();

    const ahead = renderRow({ multiBot: true, botName: "Neha Dev", position: 3 });
    expect(ahead.getByRole("button", { name: "Queued · 2 ahead" })).toBeTruthy();
    ahead.unmount();

    const offline = renderRow({ multiBot: true, botName: "Neha Dev", uncertain: true });
    expect(offline.getByRole("button", { name: "Offline" })).toBeTruthy();
  });

  it("omits the ratio without busy capacity and keeps the queued word for a multi-Bot group", () => {
    const partial = activeResult({ executing_main: 1, queued_main: 0, waiting_main: 0 });
    const noData = renderRow({ multiBot: true, botName: "Neha Dev", activeWork: null });
    expect(noData.getByRole("button", { name: "Neha Dev · Queued" })).toBeTruthy();
    noData.unmount();
    const partialMulti = renderRow({
      multiBot: true,
      botName: "Neha Dev",
      activeWork: partial,
    });
    expect(partialMulti.getByRole("button", { name: "Neha Dev · Queued" })).toBeTruthy();
    partialMulti.unmount();
    const partialPrivate = renderRow({ botName: "Neha Dev", activeWork: partial });
    expect(partialPrivate.getByRole("button", { name: "Queued" })).toBeTruthy();
    partialPrivate.unmount();
    const elsewhere = renderRow({
      multiBot: true,
      botName: "Neha Dev",
      activeWork: partial,
      busyElsewhere: true,
    });
    expect(elsewhere.getByRole("button", { name: "Neha Dev · Queued 1/3" })).toBeTruthy();
  });

  it("keeps the Chinese queue copy", () => {
    flush(() => setLocale("zh-CN"));
    const privateRow = renderRow({ botName: "Neha Dev" });
    expect(privateRow.getByRole("button", { name: "排队 · 3/3" })).toBeTruthy();
    privateRow.unmount();
    const multi = renderRow({ multiBot: true, botName: "Neha Dev" });
    expect(multi.getByRole("button", { name: "Neha Dev · 排队 3/3" })).toBeTruthy();
    multi.unmount();
    const ahead = renderRow({ position: 3 });
    expect(ahead.getByRole("button", { name: "排队 · 前 2" })).toBeTruthy();
    ahead.unmount();
    const offline = renderRow({ uncertain: true });
    expect(offline.getByRole("button", { name: "已离线" })).toBeTruthy();
    offline.unmount();
    const noData = renderRow({ multiBot: true, botName: "Neha Dev", activeWork: null });
    expect(noData.getByRole("button", { name: "Neha Dev · 排队" })).toBeTruthy();
  });
});

describe("ActiveWorkList", () => {
  function renderList(
    options: {
      data?: BotActiveRunsResult;
      offline?: boolean;
      isAdmin?: boolean;
      current?: { chat: string; thread: string | null } | null;
    } = {},
  ) {
    const data = options.data ?? activeResult();
    const { commands, command } = fakeCommands();
    const activeWork = fakeActiveWork();
    const onOpenConversation = vi.fn();
    const onOpenTrace = vi.fn();
    const onOpenLimit = vi.fn();
    const rendered = render(() => (
      <ActiveWorkList
        data={data}
        commands={commands}
        activeWork={activeWork}
        offline={options.offline === true}
        current={options.current ?? { chat: "h1", thread: "t1" }}
        isAdmin={options.isAdmin !== false}
        now={() => NOW}
        onOpenConversation={onOpenConversation}
        onOpenTrace={onOpenTrace}
        onOpenLimit={onOpenLimit}
      />
    ));
    return { ...rendered, command, activeWork, onOpenConversation, onOpenTrace, onOpenLimit };
  }

  it("draws only non-empty groups, the opaque line, and the limit entry", () => {
    const view = renderList();
    expect(view.getByText("Waiting").parentElement?.textContent).toBe("Waiting1");
    expect(view.getByText("Running").parentElement?.textContent).toBe("Running2");
    expect(view.getByText("Queued").parentElement?.textContent).toBe("Queued2");
    expect(view.container.textContent).toContain("Other · 1");
    expect(view.container.textContent).toContain("Refactor billing lock");
    expect(view.container.textContent).toContain("Clarify permissions");
    expect(view.container.textContent).toContain("Release notes");
    expect(view.container.textContent).toContain("Mobile input check");
    expect(view.container.textContent).toContain("Disk check");
    expect(view.container.textContent).toContain("pluto offline");
    expect(view.container.textContent).toContain("Auto");
    expect(view.container.textContent).toContain("Releases");
    expect(view.container.textContent).toContain("Ops");

    const currentRow = view.getByRole("button", { name: /^Clarify permissions · / });
    expect(currentRow.getAttribute("aria-current")).toBe("location");
    expect(currentRow.textContent).toContain("Here");
    expect(currentRow.textContent).toContain("6m");
    expect(view.getAllByText("Here")).toHaveLength(1);
    expect(view.getByRole("button", { name: /^Refactor billing lock · / }).textContent).toContain(
      "Approval",
    );
    expect(view.getByRole("button", { name: /^Release notes · / }).textContent).toContain("Auto");

    const limit = view.getByRole("button", { name: "Limit 3" });
    fireEvent.click(limit);
    expect(view.onOpenLimit).toHaveBeenCalledTimes(1);
  });

  it("opens details, asks inline before stopping, and cancels a queued Run in one press", async () => {
    const view = renderList();
    fireEvent.click(view.getByRole("button", { name: "More actions · Refactor billing lock" }));
    const waitingMenu = await waitFor(() => screen.getByRole("menu"));
    expect(waitingMenu.textContent).toContain("Details");
    expect(waitingMenu.textContent).not.toContain("Stop");
    fireEvent.click(screen.getByRole("menuitem", { name: "Details" }));
    expect(view.onOpenTrace).toHaveBeenCalledTimes(1);

    fireEvent.click(view.getByRole("button", { name: "More actions · Clarify permissions" }));
    await waitFor(() => screen.getByRole("menu"));
    fireEvent.click(screen.getByRole("menuitem", { name: "Stop" }));
    const cancel = await waitFor(() => screen.getByRole("button", { name: "Cancel" }));
    await waitFor(() => expect(document.activeElement).toBe(cancel));
    expect(view.container.textContent).toContain("Stop run?");
    fireEvent.click(cancel);
    await waitFor(() => expect(view.container.textContent).not.toContain("Stop run?"));
    expect(view.command).not.toHaveBeenCalled();

    fireEvent.click(view.getByRole("button", { name: "More actions · Clarify permissions" }));
    await waitFor(() => screen.getByRole("menu"));
    fireEvent.click(screen.getByRole("menuitem", { name: "Stop" }));
    await waitFor(() => expect(view.container.textContent).toContain("Stop run?"));
    fireEvent.click(view.getByRole("button", { name: "Stop" }));
    await waitFor(() => expect(view.command).toHaveBeenCalledWith("run_stop", { run: "r-run" }));
    expect(view.activeWork.removeRun).toHaveBeenCalledWith(
      expect.objectContaining({ run: "r-run" }),
    );

    fireEvent.click(view.getByRole("button", { name: "More actions · Mobile input check" }));
    const queuedMenu = await waitFor(() => screen.getByRole("menu"));
    expect(queuedMenu.textContent).not.toContain("Details");
    fireEvent.click(screen.getByRole("menuitem", { name: "Cancel" }));
    await waitFor(() => expect(view.command).toHaveBeenCalledWith("run_stop", { run: "r-q1" }));
    expect(view.container.textContent).not.toContain("Stop run?");
    expect(view.activeWork.removeRun).toHaveBeenCalledWith(
      expect.objectContaining({ run: "r-q1" }),
    );
  });

  it("hides Stop for a Run the reader cannot stop", async () => {
    const view = renderList();
    fireEvent.click(view.getByRole("button", { name: "More actions · Release notes" }));
    const menu = await waitFor(() => screen.getByRole("menu"));
    expect(menu.textContent).toContain("Details");
    expect(menu.textContent).not.toContain("Stop");
  });

  it("freezes mutations while offline and keeps only the read path", () => {
    const view = renderList({ offline: true });
    expect(view.getByText("Offline")).toBeTruthy();
    expect(view.queryByRole("button", { name: /More actions/ })).toBeNull();
    expect(view.queryByRole("button", { name: /^Limit/ })).toBeNull();
    expect(view.container.firstElementChild?.classList.contains("active-work-list--paused")).toBe(
      true,
    );
    fireEvent.click(view.getByRole("button", { name: /Clarify permissions/ }));
    expect(view.onOpenConversation).toHaveBeenCalledTimes(1);
  });

  it("hides the limit entry from a member and renders the Chinese copy", async () => {
    const member = renderList({ isAdmin: false });
    expect(member.queryByRole("button", { name: /^Limit/ })).toBeNull();
    member.unmount();

    flush(() => setLocale("zh-CN"));
    const view = renderList();
    expect(view.container.textContent).toContain("待处理");
    expect(view.container.textContent).toContain("处理中");
    expect(view.container.textContent).toContain("排队中");
    expect(view.container.textContent).toContain("其他会话 · 1");
    expect(view.container.textContent).toContain("当前");
    expect(view.getByRole("button", { name: "并发上限 3" })).toBeTruthy();
    fireEvent.click(view.getByRole("button", { name: "更多操作 · Refactor billing lock" }));
    await waitFor(() => screen.getByRole("menu"));
    expect(screen.getByRole("menuitem", { name: "查看过程" })).toBeTruthy();
    expect(screen.queryByRole("menuitem", { name: "停止" })).toBeNull();
    fireEvent.click(screen.getByRole("menuitem", { name: "查看过程" }));
    fireEvent.click(view.getByRole("button", { name: "更多操作 · Clarify permissions" }));
    await waitFor(() => screen.getByRole("menu"));
    fireEvent.click(screen.getByRole("menuitem", { name: "停止" }));
    await waitFor(() => expect(view.container.textContent).toContain("确认停止？"));
    expect(view.getByRole("button", { name: "取消" })).toBeTruthy();
    expect(view.getByRole("button", { name: "停止" })).toBeTruthy();
  });
});

describe("ActiveWorkDrawer", () => {
  const bot = { id: "b1", name: "Scout" } as Bot;

  function renderDrawer(
    options: {
      width?: number;
      onClose?: () => void;
      onOpenTrace?: (run: RunListItem, trigger: HTMLElement) => void;
      onOpenLimit?: () => void;
    } = {},
  ) {
    const viewport = stubMatchMedia({ width: options.width ?? 1440, theme: "light" });
    const { commands } = fakeCommands();
    const activeWork = fakeActiveWork();
    const onClose = options.onClose ?? vi.fn();
    const onOpenTrace = options.onOpenTrace ?? vi.fn();
    const rendered = render(() => (
      <ActiveWorkDrawer
        bot={bot}
        data={activeResult()}
        loading={false}
        offline={false}
        current={{ chat: "h1", thread: "t1" }}
        isAdmin
        commands={commands}
        activeWork={activeWork}
        onClose={onClose}
        onOpenConversation={vi.fn()}
        onOpenTrace={onOpenTrace}
        onOpenLimit={options.onOpenLimit}
      />
    ));
    return { ...rendered, viewport, onClose, onOpenTrace };
  }

  it("opens as a desktop right drawer with the shared header and close", async () => {
    const view = renderDrawer();
    const dialog = await waitFor(() => screen.getByRole("dialog", { name: "Scout · Active" }));
    expect(dialog.classList.contains("active-drawer--drawer")).toBe(true);
    expect(screen.getByRole("img", { name: "Waiting 1 · Running 3/3 · Queued 2" })).toBeTruthy();
    fireEvent.click(screen.getByRole("button", { name: "Close" }));
    await waitFor(() => expect(view.onClose).toHaveBeenCalledTimes(1));
  });

  it("opens as a phone bottom sheet and expands or collapses by the Bot name", async () => {
    const view = renderDrawer({ width: 390 });
    const dialog = await waitFor(() => screen.getByRole("dialog", { name: "Scout · Active" }));
    expect(dialog.classList.contains("active-drawer--sheet")).toBe(true);
    expect(screen.queryByRole("button", { name: "Close" })).toBeNull();
    const handle = screen.getByRole("button", { name: "Expand to full screen" });
    expect(handle.getAttribute("aria-expanded")).toBe("false");
    // A drag that starts on the handle leaves the button's click in charge.
    fireEvent.pointerDown(handle, { pointerId: 9, pointerType: "touch", clientY: 400 });
    fireEvent.pointerMove(handle, { pointerId: 9, pointerType: "touch", clientY: 320 });
    fireEvent.pointerUp(handle, { pointerId: 9, pointerType: "touch", clientY: 320 });
    expect(dialog.style.height).toBe("");
    fireEvent.click(handle);
    await waitFor(() => expect(dialog.classList.contains("active-drawer--full")).toBe(true));
    expect(handle.getAttribute("aria-expanded")).toBe("true");
    expect(handle.getAttribute("aria-label")).toBe("Collapse panel");
    fireEvent.click(handle);
    await waitFor(() => expect(dialog.classList.contains("active-drawer--full")).toBe(false));
    expect(view.onClose).not.toHaveBeenCalled();
  });

  it("expands on an upward drag and closes on a downward drag from the sheet header", async () => {
    const view = renderDrawer({ width: 390 });
    const dialog = await waitFor(() => screen.getByRole("dialog", { name: "Scout · Active" }));
    const head = () =>
      screen.getByRole("button", { name: /^(Expand to full screen|Collapse panel)$/ })
        .parentElement!;
    fireEvent.pointerDown(head(), { pointerId: 1, pointerType: "touch", clientY: 400 });
    fireEvent.pointerMove(head(), { pointerId: 1, pointerType: "touch", clientY: 320 });
    fireEvent.pointerUp(head(), { pointerId: 1, pointerType: "touch", clientY: 320 });
    await waitFor(() => expect(dialog.classList.contains("active-drawer--full")).toBe(true));
    fireEvent.pointerDown(head(), { pointerId: 2, pointerType: "touch", clientY: 200 });
    fireEvent.pointerMove(head(), { pointerId: 2, pointerType: "touch", clientY: 300 });
    fireEvent.pointerUp(head(), { pointerId: 2, pointerType: "touch", clientY: 300 });
    await waitFor(() => expect(dialog.classList.contains("active-drawer--full")).toBe(false));
    fireEvent.pointerDown(head(), { pointerId: 3, pointerType: "touch", clientY: 200 });
    fireEvent.pointerMove(head(), { pointerId: 3, pointerType: "touch", clientY: 300 });
    fireEvent.pointerUp(head(), { pointerId: 3, pointerType: "touch", clientY: 300 });
    await waitFor(() => expect(view.onClose).toHaveBeenCalledTimes(1));
  });
});
