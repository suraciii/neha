import { cleanup, fireEvent, render, screen, waitFor, within } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type {
  Account,
  Approval,
  Bot,
  Chat,
  ChatStatus,
  CommandResultMap,
  Commands,
  Computer,
  Group,
} from "@/shared/api";
import { setLocale, t } from "@/shared/i18n";
import {
  type AudioPlaybackController,
  closeShortcutLayer,
  createAudioPlaybackController,
  shortcutLayerCount,
} from "@/shared/lib/interaction";
import { domRect } from "@/test/readingLayout";
import { preloadScreenPanel } from "../preloadScreenPanel";
import ChatHeader from "./ChatHeader";
import { type ChatFlatProps, chatPortsFromFlat } from "./chatPorts.testkit";
import { ChatViewProvider } from "./context";
import { createChatIdentity } from "./identity";
import { createChatStatus } from "./status";
import type { WaitJumpSummary } from "./WaitJump";

// The preload is a chunk download, not the header's own work: the tests check
// when the header asks for it, and leave the download to the browser.
vi.mock("../preloadScreenPanel", async (importOriginal) => ({
  ...(await importOriginal<typeof import("../preloadScreenPanel")>()),
  preloadScreenPanel: vi.fn(),
}));

const account = { id: "u1", display_name: "Ada", is_admin: true, role: "owner" } as Account;
const bot = {
  id: "b1",
  owner: "u1",
  name: "Scout",
  picture: null,
} as unknown as Bot;
const chat = {
  id: "h1",
  owner: "u1",
  bot: "b1",
  bot_name: "Scout",
  bot_picture: null,
  bot_usable: true,
  status: "idle",
  active_run: null,
  plan: null,
  background: [
    { subagent: "s1", title: "Research", status: "running", run: "sub1" },
    { subagent: "s2", title: "Review", status: "queued", run: "sub2" },
  ],
} as Chat;

// The first action of a Bot on the User's own Computer: a waiting Card the
// header must name even when the Chat's projection has not caught up.
const firstUse: Approval = {
  approval: "a1",
  run: "r1",
  bot: "b1",
  chat: "h1",
  action: "act1",
  step: 1,
  tool: "shell",
  summary: "shell: printf hi > a.txt",
  reason: "first_use_local",
  rule: null,
  path_style: "posix",
};

type HeaderProps = Parameters<typeof ChatHeader>[0];

function element<T extends Element>(container: HTMLElement, selector: string): T {
  const found = container.querySelector<T>(selector);
  if (!found) throw new Error(`no ${selector} in the view`);
  return found;
}

// The Subagent panel is portaled into the body, outside the rendered view.
function panel(): HTMLElement | null {
  return document.querySelector<HTMLElement>(".chat__background-panel");
}

function inPanel<T extends Element>(selector: string): T {
  const found = panel()?.querySelector<T>(selector);
  if (!found) throw new Error(`no ${selector} in the Subagent panel`);
  return found;
}

function phoneViewport() {
  vi.stubGlobal("matchMedia", (query: string) => ({
    matches: query === "(max-width: 560px)",
    media: query,
    onchange: null,
    addEventListener: () => {},
    removeEventListener: () => {},
    addListener: () => {},
    removeListener: () => {},
    dispatchEvent: () => true,
  }));
}

function groupPhoneViewport() {
  vi.stubGlobal("matchMedia", (query: string) => ({
    matches: query === "(max-width: 900px)" || query === "(max-width: 560px)",
    media: query,
    onchange: null,
    addEventListener: () => {},
    removeEventListener: () => {},
    addListener: () => {},
    removeListener: () => {},
    dispatchEvent: () => true,
  }));
}

function header(
  options: {
    account?: Account;
    detailActing?: string;
    detailError?: string;
    background?: Chat["background"];
    narrowColumn?: boolean;
    status?: ChatStatus;
    approvals?: Approval[];
    busy?: boolean;
    canStop?: boolean;
    waitJump?: WaitJumpSummary | null;
    group?: Group;
    groupView?: HeaderProps["groupView"];
    onGroupView?: HeaderProps["onGroupView"];
    hasThreads?: boolean;
    taskCount?: number;
    unreadThreadCount?: number;
    hasWaitingThread?: boolean;
    canvasOpen?: boolean;
    onCanvasToggle?: HeaderProps["onCanvasToggle"];
    onGroupSettings?: ChatFlatProps["onGroupSettings"];
    computer?: Computer | null;
    localComputerId?: string | null;
    processes?:
      | CommandResultMap["background_process_list"]["sessions"]
      | (() => CommandResultMap["background_process_list"]["sessions"]);
    audioPlayback?: AudioPlaybackController;
    retiring?: boolean;
    codingAvailable?: boolean;
    codingRunning?: number;
    onOpenCoding?: () => void;
  } = {},
) {
  const command = vi.fn(async (name: string, args?: { subagent?: string; session_id?: string }) => {
    if (name === "background_process_list") {
      return {
        sessions:
          typeof options.processes === "function" ? options.processes() : (options.processes ?? []),
      };
    }
    if (name === "background_process_stop") {
      return { session_id: args?.session_id ?? "", stopped: true };
    }
    if (name === "subagent_show") {
      return {
        subagent: args?.subagent,
        title: "Research",
        status: "running",
        acting: options.detailActing ?? account.id,
        chat: "h1",
        run: "sub1",
        started_at: "2026-01-01T09:30:00.000Z",
        steps: 4,
        plan: 2,
        can_stop: (options.detailActing ?? account.id) === account.id,
        output: "Found the answer",
        error: options.detailError ?? null,
      };
    }
    if (name === "subagent_stop") {
      return { subagent: args?.subagent, status: "cancelled", runs: ["sub1", "sub2"] };
    }
    throw new Error(`unexpected command ${name}`);
  });
  const commands = { command } as unknown as Commands;
  const [conversationId, setConversationId] = createSignal("h1");
  const viewer = options.account ?? account;
  const shownChat = { ...chat, background: options.background ?? chat.background };
  const onGroupView = options.onGroupView ?? vi.fn();
  const onCanvasToggle = options.onCanvasToggle ?? vi.fn();
  const onGroupSettings = options.onGroupSettings ?? vi.fn();
  const base = {
    account: viewer,
    users: [],
    bots: [bot],
    bot,
    chat: shownChat,
    group: options.group ?? null,
    computer: options.computer ?? null,
    localComputerId: options.localComputerId ?? null,
    busy: options.busy ?? false,
    canStop: options.canStop ?? false,
    stopping: false,
    screenOpen: false,
    onStop: vi.fn(),
    onScreenToggle: vi.fn(),
    onBack: vi.fn(),
    onBot: vi.fn(),
    onBotSettings: vi.fn(),
    onJumpToWait: vi.fn(),
    waitJump: options.waitJump ?? null,
    onOpenMembers: vi.fn(),
    onGroupAction: vi.fn(),
    onGroupSettings,
    groupView: options.groupView ?? ("stream" as const),
    onGroupView,
    hasThreads: options.hasThreads,
    taskCount: options.taskCount,
    unreadThreadCount: options.unreadThreadCount,
    hasWaitingThread: options.hasWaitingThread,
    canvasOpen: options.canvasOpen ?? false,
    onCanvasToggle,
    audioPlayback: options.audioPlayback,
    retiring: options.retiring,
    messages: [],
    commands,
    threadRequest: null,
    get conversationId() {
      return conversationId();
    },
    status: options.status ?? "idle",
    queue: null,
    waiting: null,
    waitingRun: null,
    approvals: options.approvals ?? [],
    credentials: [],
    questions: {},
  };
  const groupNotifications = {
    busy: () => false,
    muted: () => false,
    toggle: async () => {},
    errorText: () => null,
  } as unknown as HeaderProps["groupNotifications"];
  const Harness = () => {
    const identity = createChatIdentity(base);
    const status = createChatStatus(base, identity);
    return (
      <ChatViewProvider value={chatPortsFromFlat(base)}>
        <ChatHeader
          {...base}
          narrowColumn={options.narrowColumn}
          codingAvailable={options.codingAvailable}
          codingRunning={options.codingRunning}
          onOpenCoding={options.onOpenCoding}
          status={status}
          groupNotifications={groupNotifications}
          onJumpToWait={base.onJumpToWait}
          waitJump={base.waitJump}
          onOpenMembers={base.onOpenMembers}
          onGroupAction={base.onGroupAction}
          groupView={base.groupView}
          onGroupView={base.onGroupView}
          hasThreads={base.hasThreads}
          taskCount={base.taskCount}
          unreadThreadCount={base.unreadThreadCount}
          hasWaitingThread={base.hasWaitingThread}
          canvasOpen={base.canvasOpen}
          onCanvasToggle={base.onCanvasToggle}
        />
      </ChatViewProvider>
    );
  };
  return {
    ...render(Harness),
    command,
    commands,
    setConversationId,
    onGroupView,
    onCanvasToggle,
    onGroupSettings,
    onScreenToggle: base.onScreenToggle,
    onStop: base.onStop,
  };
}

afterEach(() => {
  cleanup();
  vi.unstubAllGlobals();
  flush(() => setLocale("en-US"));
});

beforeEach(() => {
  vi.mocked(preloadScreenPanel).mockClear();
});

describe("ChatHeader Subagent panel", () => {
  it("uses singular and plural counts and keeps live text outside controls", () => {
    const view = header();
    expect(view.container.querySelector(".chat__background-label")?.textContent).toBe(
      "2 Subagents",
    );
    const live = view.container.querySelector("[aria-live='polite']");
    expect(live?.className).toBe("chat__background-summary");
    expect(live?.querySelector("button")).toBeNull();
    view.unmount();

    const first = chat.background?.[0];
    if (!first) throw new Error("no background fixture");
    const one = header({ background: [first] });
    expect(one.container.querySelector(".chat__background-label")?.textContent).toBe("1 Subagent");

    flush(() => setLocale("zh-CN"));
    expect(t("chat.background.count.other", { count: 2 })).toBe("2 个子智能体");
    expect(t("approval.subagent", { title: "Research" })).toBe("来自子智能体 Research");
  });

  it("shows Stop immediately when the background projection grants it", async () => {
    const view = header({
      background: [
        { subagent: "s1", title: "Research", status: "running", run: "sub1", can_stop: true },
        { subagent: "s2", title: "Review", status: "running", run: "sub2", can_stop: false },
      ],
    });
    flush(() => fireEvent.click(element<HTMLButtonElement>(view.container, ".chat__background")));
    expect(inPanel("[data-subagent='s1'] .chat__agent-stop")).not.toBeNull();
    expect(panel()?.querySelector("[data-subagent='s2'] .chat__agent-stop")).toBeNull();
    expect(view.command).not.toHaveBeenCalledWith("subagent_show", expect.anything());
    fireEvent.click(inPanel<HTMLButtonElement>("[data-subagent='s1'] .chat__agent-stop"));
    await waitFor(() =>
      expect(view.command).toHaveBeenCalledWith("subagent_stop", { subagent: "s1" }),
    );
  });

  it("opens read-only acting details and stops one Subagent independently", async () => {
    const view = header();
    expect(view.container.querySelector(".chat__stop")).toBeNull();
    flush(() => fireEvent.click(element<HTMLButtonElement>(view.container, ".chat__background")));
    await waitFor(() => expect(panel()).not.toBeNull());
    await waitFor(() => expect(panel()?.querySelectorAll(".chat__agent-stop")).toHaveLength(0));
    // The row names its state; it carries no isolated dot of its own.
    expect(inPanel<HTMLElement>(".chat__agent-status").textContent).toBe("Working");

    fireEvent.click(inPanel<HTMLButtonElement>("[data-subagent='s1'] .chat__agent-summary"));
    await waitFor(() =>
      expect(panel()?.querySelector(".chat__agent-detail")?.textContent).toContain(
        "Found the answer",
      ),
    );
    const detail = panel()?.querySelector(".chat__agent-detail")?.textContent ?? "";
    expect(detail).toContain("sub1");
    expect(detail).toContain("Steps4");
    expect(detail).toContain("Plan entries2");
    expect(view.command).toHaveBeenCalledWith("subagent_show", { subagent: "s1" });

    fireEvent.click(inPanel<HTMLButtonElement>("[data-subagent='s2'] .chat__agent-summary"));
    await waitFor(() =>
      expect(panel()?.querySelector("[data-subagent='s2'] .chat__agent-stop")).not.toBeNull(),
    );
    fireEvent.click(inPanel<HTMLButtonElement>("[data-subagent='s2'] .chat__agent-stop"));
    await waitFor(() =>
      expect(view.command).toHaveBeenCalledWith("subagent_stop", { subagent: "s2" }),
    );
    expect(view.command).not.toHaveBeenCalledWith("run_stop", expect.anything());
    expect(view.container.querySelector(".chat__stop")).toBeNull();
  });

  it("shows only a summary and no Stop to a non-acting reader", async () => {
    const view = header({
      account: { ...account, id: "u2" },
      detailActing: "u1",
    });
    flush(() => fireEvent.click(element<HTMLButtonElement>(view.container, ".chat__background")));
    expect(panel()).not.toBeNull();
    expect(panel()?.querySelector(".chat__agent-stop")).toBeNull();
    fireEvent.click(inPanel<HTMLButtonElement>("[data-subagent='s1'] .chat__agent-summary"));
    await waitFor(() =>
      expect(panel()?.querySelector(".chat__agent-heading")?.textContent).toContain("Research"),
    );
    const detail = panel()?.querySelector(".chat__agent-detail")?.textContent ?? "";
    expect(detail).not.toContain("sub1");
    expect(detail).not.toContain("Found the answer");
  });

  it("shows the Acting User's failure reason", async () => {
    const view = header({ detailError: "The tool refused" });
    flush(() => fireEvent.click(element<HTMLButtonElement>(view.container, ".chat__background")));
    fireEvent.click(inPanel<HTMLButtonElement>("[data-subagent='s1'] .chat__agent-summary"));
    await waitFor(() =>
      expect(panel()?.querySelector(".chat__agent-output--error")?.textContent).toContain(
        "The tool refused",
      ),
    );
  });

  it("localizes Subagent budget failures without raw English or a continue prompt", async () => {
    const wallClock =
      "I stopped this run at its next safe point because it reached its wall-clock limit: 3600s elapsed (limit: 3600s).";
    const actions =
      "I stopped this run at its next safe point because it reached its Action limit: actions used: 1000 (limit: 1000).";
    const cases = [
      {
        locale: "zh-CN" as const,
        raw: wallClock,
        expected: "这个子智能体达到了单次时长上限（1 小时），已自动停止并通知主 Bot 接手处理。",
        forbidden: ["wall-clock", "1h", "继续", "continue"],
      },
      {
        locale: "zh-CN" as const,
        raw: actions,
        expected: "这个子智能体达到了单次操作上限（1000 步），已自动停止并通知主 Bot 接手处理。",
        forbidden: ["Action limit", "actions used", "继续", "continue"],
      },
      {
        locale: "en-US" as const,
        raw: wallClock,
        expected:
          "This subagent reached its single-run time limit (1h) and stopped automatically. The parent Bot has been notified to handle the next steps.",
        forbidden: ["wall-clock", "continue"],
      },
      {
        locale: "en-US" as const,
        raw: actions,
        expected:
          "This subagent reached its single-run action limit (1000) and stopped automatically. The parent Bot has been notified to handle the next steps.",
        forbidden: ["Action limit", "continue"],
      },
    ];
    for (const item of cases) {
      flush(() => setLocale(item.locale));
      const view = header({ detailError: item.raw });
      const trigger = view.getByRole("button", {
        name: item.locale === "zh-CN" ? /2 个子智能体/ : /2 Subagents/,
      });
      flush(() => fireEvent.click(trigger));
      const dialog = await screen.findByRole("dialog");
      fireEvent.click(within(dialog).getByRole("button", { name: /Research/ }));
      await within(dialog).findByText(item.expected);
      const text = dialog.textContent ?? "";
      for (const forbidden of item.forbidden) {
        expect(text).not.toContain(forbidden);
      }
      expect(text).not.toContain("I stopped this run");
      view.unmount();
    }
  });

  it("closes on outside pointer, Escape, and a Conversation switch", () => {
    const view = header();
    const trigger = element<HTMLButtonElement>(view.container, ".chat__background");
    flush(() => fireEvent.click(trigger));
    const portaled = panel();
    expect(portaled).not.toBeNull();
    // The portal keeps the panel outside the header, so a clipped ancestor
    // cannot cut the Subagent list again.
    expect(portaled?.closest(".chat__head")).toBeNull();
    expect(view.container.querySelector(".chat__head .chat__background-panel")).toBeNull();
    expect(trigger.getAttribute("aria-controls")).toBe(portaled?.id);
    expect(portaled?.getAttribute("aria-label")).toBe(t("chat.subagent.title"));
    expect(shortcutLayerCount()).toBeGreaterThan(0);
    flush(() => fireEvent.pointerDown(document.body));
    expect(panel()).toBeNull();
    expect(trigger.getAttribute("aria-expanded")).toBe("false");

    flush(() => fireEvent.click(trigger));
    expect(panel()).not.toBeNull();
    // The shell's one Escape dispatcher closes the top layer; the popover must
    // have registered itself as that layer.
    flush(() => closeShortcutLayer());
    expect(panel()).toBeNull();

    flush(() => fireEvent.click(trigger));
    flush(() => view.setConversationId("h2"));
    expect(panel()).toBeNull();

    // Focusing an embedded iframe (such as an AppCard) blurs the host window;
    // the popover must close instead of staying stranded over the iframe.
    flush(() => fireEvent.click(trigger));
    expect(panel()).not.toBeNull();
    const frame = document.createElement("iframe");
    document.body.append(frame);
    try {
      frame.focus();
      flush(() => window.dispatchEvent(new Event("blur")));
      expect(panel()).toBeNull();
    } finally {
      frame.remove();
    }
  });
});

describe("ChatHeader Subagent control", () => {
  it("keeps a glyph and a count badge beside a spoken label", () => {
    const view = header();
    const trigger = element<HTMLButtonElement>(view.container, ".chat__background");
    // The phone shape is one 40px control: a branch glyph and the count, both
    // decoration for the words the control still carries.
    const glyph = trigger.querySelector(".chat__background-glyph");
    expect(glyph?.getAttribute("aria-hidden")).toBe("true");
    expect(glyph?.querySelector("use")?.getAttribute("href")).toBe("/sprite.svg#i-branch");
    const badge = trigger.querySelector(".chat__background-count");
    expect(badge?.textContent).toBe("2");
    expect(badge?.getAttribute("aria-hidden")).toBe("true");
    expect(trigger.querySelector(".chat__background-label")?.textContent).toBe("2 Subagents");
    expect(trigger.getAttribute("aria-label")).toBeNull();
  });
});

describe("ChatHeader state precedence", () => {
  it("names a waiting Card before the Chat's projection catches up", () => {
    const view = header({
      status: "idle",
      approvals: [firstUse],
      waitJump: { total: 1, offscreen: 1, kind: "approval" },
    });
    expect(element(view.container, ".wait-jump")).toBeTruthy();
    expect(view.container.querySelector(".chat__state")).toBeNull();
  });

  it("shows no working pill while the Chat works, and a wait still shows", () => {
    const working = header({ status: "working", busy: true });
    expect(working.container.querySelector(".chat__state")).toBeNull();
    expect(working.container.querySelector(".wait-jump")).toBeNull();

    const waiting = header({
      status: "working",
      busy: true,
      approvals: [firstUse],
      waitJump: { total: 1, offscreen: 1, kind: "approval" },
    });
    expect(waiting.container.querySelector(".chat__state")).toBeNull();
    expect(element(waiting.container, ".wait-jump")).toBeTruthy();
  });

  it("renders no wait control when every direct card is on screen", () => {
    const view = header({ status: "waiting", waitJump: null });
    expect(view.container.querySelector(".wait-jump")).toBeNull();
  });

  it("names a single Chat's compact jump control for assistive tech", () => {
    const view = header({
      status: "waiting",
      approvals: [firstUse],
      waitJump: { total: 1, offscreen: 1, kind: "approval" },
    });
    const pill = element<HTMLButtonElement>(view.container, ".wait-jump");
    expect(pill.getAttribute("aria-label")).toBe("Approval needed");
    expect(pill.querySelector("use")?.getAttribute("href")).toBe("/sprite.svg#i-shield");
    expect(pill.querySelector(".sr-only")?.textContent).toBe("Approval needed");
  });

  it("keeps a failed Run ahead of a pending card", () => {
    const view = header({
      status: "failed",
      approvals: [firstUse],
      waitJump: { total: 1, offscreen: 1, kind: "approval" },
    });
    expect(element(view.container, ".chat__state--failed")).toBeTruthy();
    expect(view.container.querySelector(".wait-jump")).toBeNull();
  });

  it("keeps the failed pill as the only state", () => {
    const view = header({ status: "failed", busy: true });
    const failed = element(view.container, ".chat__state--failed");
    expect(failed.textContent).toContain("Failed");
    expect(view.container.querySelector(".wait-jump")).toBeNull();
    expect(view.container.querySelector(".chat__state:not(.chat__state--failed)")).toBeNull();
  });
});

describe("ChatHeader Screen preload", () => {
  const hosted = { kind: "hosted", screen: true, online: true } as unknown as Computer;
  const localHere = {
    id: "p1",
    owner: "u1",
    kind: "local",
    screen: true,
    online: true,
    supports_local_viewing: true,
  } as unknown as Computer;

  it("warms the Screen chunk from the Screen control's pointer and focus", () => {
    const view = header({ computer: hosted });
    const screen = element<HTMLButtonElement>(view.container, ".chat__screen");
    fireEvent(screen, new Event("pointerenter"));
    expect(preloadScreenPanel).toHaveBeenCalledTimes(1);
    screen.focus();
    expect(preloadScreenPanel).toHaveBeenCalledTimes(2);
  });

  it("shows no Screen control, and warms nothing, for the Local Computer paired here", () => {
    const view = header({ computer: localHere, localComputerId: "p1" });
    expect(view.container.querySelector(".chat__screen")).toBeNull();
    expect(preloadScreenPanel).not.toHaveBeenCalled();
  });
});

describe("ChatHeader Group surface controls", () => {
  const group = (content?: string, present?: boolean): Group => ({
    id: "g1",
    owner: "u1",
    name: "Launch",
    created: "2026-01-01T00:00:00.000Z",
    members: [{ member: { kind: "user", id: "u1" } }],
    status: "idle",
    active_runs: [],
    ...(content === undefined
      ? {}
      : {
          canvas: {
            revision: 2,
            content,
            updated_at: "2026-01-02T09:00:00.000Z",
            updated_by: { kind: "user" as const, id: "u1" },
          },
        }),
    ...(present === undefined ? {} : { canvas_present: present }),
  });

  it("opens Canvas as a dialog and marks only a present Canvas", () => {
    const plain = header({ group: group() });
    const control = element<HTMLButtonElement>(plain.container, "#group-view-canvas");
    expect(control.getAttribute("role")).toBeNull();
    expect(control.getAttribute("aria-haspopup")).toBe("dialog");
    expect(control.getAttribute("aria-expanded")).toBe("false");
    expect(control.textContent?.trim()).toBe("");
    expect(control.getAttribute("aria-label")).toBe("Canvas");
    expect(control.getAttribute("title")).toBeNull();
    expect(control.querySelector(".chat__group-view-dot")).toBeNull();

    // A list names presence instead of carrying the body; a live Group may
    // still hold the body before its list entry catches up.
    expect(
      header({ group: group(undefined, true) }).container.querySelector(
        "#group-view-canvas .chat__group-view-dot",
      ),
    ).toBeTruthy();
    expect(
      header({ group: group("# Notes", true) }).container.querySelector(
        "#group-view-canvas .chat__group-view-dot",
      ),
    ).toBeTruthy();
    // A cleared Canvas is a real revision, but it has nothing to mark.
    const cleared = header({ group: group("", false) });
    expect(cleared.container.querySelector("#group-view-canvas .chat__group-view-dot")).toBeNull();
    expect(
      header({ group: group(undefined, false) }).container.querySelector(
        "#group-view-canvas .chat__group-view-dot",
      ),
    ).toBeNull();

    const selected = header({
      group: group("# Notes", true),
      canvasOpen: true,
      onCanvasToggle: vi.fn(),
    });
    const chosen = element<HTMLButtonElement>(selected.container, "#group-view-canvas");
    expect(chosen.getAttribute("aria-expanded")).toBe("true");
    expect(chosen.classList.contains("chat__canvas-entry--open")).toBe(true);
    flush(() => fireEvent.click(chosen));
    expect(selected.onCanvasToggle).toHaveBeenCalledTimes(1);

    const closed = header({ group: group(), onCanvasToggle: vi.fn() });
    flush(() =>
      fireEvent.click(element<HTMLButtonElement>(closed.container, "#group-view-canvas")),
    );
    expect(closed.onCanvasToggle).toHaveBeenCalledTimes(1);
  });

  it("opens the Thread directory from the Group menu", async () => {
    const view = header({ group: group(), groupView: "stream", onGroupView: vi.fn() });
    flush(() => fireEvent.click(element<HTMLButtonElement>(view.container, ".chat__group-more")));
    await waitFor(() =>
      expect(document.activeElement).toBe(
        element(view.baseElement, '[data-group-action="threads"]'),
      ),
    );
    flush(() =>
      fireEvent.click(
        element<HTMLButtonElement>(view.baseElement, '[data-group-action="threads"]'),
      ),
    );
    expect(view.onGroupView).toHaveBeenCalledWith("threads");
  });

  it("opens Group settings from the Group menu for a manager only", async () => {
    const onGroupSettings = vi.fn();
    const shown = group();
    const managed = header({ group: shown, onGroupSettings });
    flush(() =>
      fireEvent.click(element<HTMLButtonElement>(managed.container, ".chat__group-more")),
    );
    await waitFor(() =>
      expect(document.activeElement).toBe(
        element(managed.baseElement, '[data-group-action="threads"]'),
      ),
    );
    const settings = element<HTMLButtonElement>(
      managed.baseElement,
      '[data-group-action="settings"]',
    );
    expect(settings.textContent?.trim()).toBe(t("group.settings.open"));
    flush(() => fireEvent.click(settings));
    expect(onGroupSettings).toHaveBeenCalledWith(shown);

    // A member without Manage authority does not see the entry.
    const readOnly = header({
      group: {
        ...group(),
        owner: "u2",
        members: [{ member: { kind: "user", id: "u1" }, role: "post" }],
      },
    });
    flush(() =>
      fireEvent.click(element<HTMLButtonElement>(readOnly.container, ".chat__group-more")),
    );
    await waitFor(() =>
      expect(document.activeElement).toBe(
        element(readOnly.baseElement, '[data-group-action="threads"]'),
      ),
    );
    expect(readOnly.baseElement.querySelector('[data-group-action="settings"]')).toBeNull();
  });

  it("shows the view switch progressively and deduplicates the Group menu", async () => {
    const blank = header({ group: group() });
    expect(blank.container.querySelector('[aria-label="Group view"]')).toBeNull();
    flush(() => fireEvent.click(blank.getByRole("button", { name: "More actions for Launch" })));
    await waitFor(() =>
      expect(document.activeElement).toBe(
        element(blank.baseElement, '[data-group-action="threads"]'),
      ),
    );
    expect(blank.baseElement.querySelector('[data-group-action="board"]')).toBeTruthy();
    expect(blank.baseElement.querySelector('[data-group-action="stream"]')).toBeNull();
    cleanup();

    const withThreads = header({
      group: group(),
      hasThreads: true,
      onGroupView: vi.fn(),
    });
    const threadsSwitch = element<HTMLFieldSetElement>(
      withThreads.container,
      '[aria-label="Group view"]',
    );
    expect(
      [...threadsSwitch.querySelectorAll<HTMLButtonElement>("button")].map((button) =>
        button.textContent?.trim(),
      ),
    ).toEqual(["Chat", "Threads"]);
    expect(threadsSwitch.querySelector('[data-value="board"]')).toBeNull();
    flush(() =>
      fireEvent.click(element<HTMLButtonElement>(threadsSwitch, '[data-value="threads"]')),
    );
    expect(withThreads.onGroupView).toHaveBeenCalledWith("threads");
    flush(() =>
      fireEvent.click(withThreads.getByRole("button", { name: "More actions for Launch" })),
    );
    await waitFor(() =>
      expect(withThreads.baseElement.querySelector('[data-group-action="board"]')).toBeTruthy(),
    );
    expect(withThreads.baseElement.querySelector('[data-group-action="threads"]')).toBeNull();
    expect(withThreads.baseElement.querySelector('[data-group-action="stream"]')).toBeNull();
    cleanup();

    const withTasks = header({
      group: group(),
      hasThreads: true,
      taskCount: 1,
      onGroupView: vi.fn(),
    });
    const tasksSwitch = element<HTMLFieldSetElement>(
      withTasks.container,
      '[aria-label="Group view"]',
    );
    expect(
      [...tasksSwitch.querySelectorAll<HTMLButtonElement>("button")].map((button) =>
        button.textContent?.trim(),
      ),
    ).toEqual(["Chat", "Threads", "Board"]);
    flush(() => fireEvent.click(element<HTMLButtonElement>(tasksSwitch, '[data-value="board"]')));
    expect(withTasks.onGroupView).toHaveBeenCalledWith("board");
    flush(() =>
      fireEvent.click(withTasks.getByRole("button", { name: "More actions for Launch" })),
    );
    await waitFor(() =>
      expect(withTasks.baseElement.querySelector('[data-group-action="mute"]')).toBeTruthy(),
    );
    expect(withTasks.baseElement.querySelector('[data-group-action="threads"]')).toBeNull();
    expect(withTasks.baseElement.querySelector('[data-group-action="board"]')).toBeNull();
  });

  it("keeps the switch reachable on Threads and marks waiting over unread on the Threads item", () => {
    const threads = header({
      group: group(),
      hasThreads: true,
      groupView: "threads",
      hasWaitingThread: true,
      unreadThreadCount: 2,
    });
    const threadsSwitch = element<HTMLFieldSetElement>(
      threads.container,
      '[aria-label="Group view"]',
    );
    expect(threadsSwitch.querySelectorAll("button")).toHaveLength(2);
    const threadsButton = element<HTMLButtonElement>(threadsSwitch, '[data-value="threads"]');
    expect(threadsButton.getAttribute("aria-pressed")).toBe("true");
    expect(threadsButton.getAttribute("aria-label")).toBeNull();
    expect(threadsButton.querySelector("span[aria-hidden='true']")).toBeNull();
    cleanup();

    const waiting = header({
      group: group(),
      hasThreads: true,
      groupView: "stream",
      hasWaitingThread: true,
      unreadThreadCount: 2,
    });
    const waitingThreads = waiting.getByRole("button", { name: "Threads — Waiting on you" });
    expect(
      waitingThreads.querySelector("span[aria-hidden='true']")?.getAttribute("class"),
    ).toContain("segmented__dot--waiting");
    cleanup();

    const unread = header({
      group: group(),
      hasThreads: true,
      groupView: "board",
      hasWaitingThread: false,
      unreadThreadCount: 2,
    });
    const unreadThreads = unread.getByRole("button", { name: "Threads — New replies" });
    expect(
      unreadThreads.querySelector("span[aria-hidden='true']")?.getAttribute("class"),
    ).toContain("segmented__dot--default");
  });
});

describe("ChatHeader background processes", () => {
  const running: CommandResultMap["background_process_list"]["sessions"][number] = {
    session_id: "s1",
    computer: "p1",
    bot: "b1",
    status: "running",
    started_at: new Date(Date.now() - 2 * 60_000).toISOString(),
    can_inspect: true,
    can_stop: true,
    label: "Dev server",
    command: "bun dev",
    cwd: "/workspace/neha/ui",
    pty: true,
  };

  it("keeps the pill to the Conversation's running processes", async () => {
    const view = header({
      processes: [
        running,
        { ...running, session_id: "s2", label: "Build", status: "exited", exit_code: 0 },
      ],
    });
    await waitFor(() => expect(view.container.querySelector(".chat__processes")).not.toBeNull());
    expect(view.container.querySelector(".chat__processes-count")?.textContent).toBe("1");
    expect(view.container.querySelector(".chat__processes")?.getAttribute("aria-label")).toBe(
      "1 background process",
    );
    expect(view.command).toHaveBeenCalledWith("background_process_list", { chat: "h1" });

    fireEvent.click(element<HTMLButtonElement>(view.container, ".chat__processes"));
    const panel = await waitFor(() => {
      const found = document.querySelector<HTMLElement>(".chat__processes-panel");
      if (!found) throw new Error("the process panel did not open");
      return found;
    });
    expect(panel.querySelectorAll(".process-row")).toHaveLength(1);
    fireEvent.click(element<HTMLButtonElement>(panel, ".process-stop"));
    expect(view.command).not.toHaveBeenCalledWith("background_process_stop", expect.anything());
    const confirm = await waitFor(() => {
      const found = panel.querySelector<HTMLButtonElement>(".process-confirm-stop");
      if (!found) throw new Error("the stop control did not arm");
      return found;
    });
    fireEvent.click(confirm);
    await waitFor(() =>
      expect(view.command).toHaveBeenCalledWith("background_process_stop", {
        computer: "p1",
        session_id: "s1",
      }),
    );
  });

  it("keeps the pill out when every process of the Conversation ended", async () => {
    const view = header({
      processes: [{ ...running, status: "exited", exit_code: 1 }],
    });
    await waitFor(() =>
      expect(view.command).toHaveBeenCalledWith("background_process_list", { chat: "h1" }),
    );
    expect(view.container.querySelector(".chat__processes")).toBeNull();
  });
});

describe("ChatHeader unified control geometry", () => {
  const screenComputer = {
    id: "p1",
    owner: "u1",
    kind: "local",
    screen: true,
    online: true,
    supports_local_viewing: true,
    supports_local_control: true,
  } as unknown as Computer;
  const group: Group = {
    id: "g1",
    owner: "u1",
    name: "Launch",
    created: "2026-01-01T00:00:00.000Z",
    members: [{ member: { kind: "user", id: "u1" } }],
    status: "idle",
    active_runs: [],
  };

  it("draws the round icon actions with IconButton and keeps their names", () => {
    const view = header({ computer: screenComputer, group });
    const back = element<HTMLButtonElement>(view.container, ".chat__back");
    expect(back.classList.contains("icon-btn")).toBe(true);
    expect(back.classList.contains("icon-btn--circle")).toBe(true);
    expect(back.getAttribute("aria-label")).toBe(t("chat.back"));
    expect(back.querySelector("use")?.getAttribute("href")).toBe("/sprite.svg#i-chevron-left");

    expect(view.container.querySelector(".chat__bot-settings")).toBeNull();

    const more = element<HTMLButtonElement>(view.container, ".chat__group-more");
    expect(more.classList.contains("icon-btn--circle")).toBe(true);
    expect(more.classList.contains("icon-btn--sm")).toBe(true);
    expect(more.getAttribute("aria-haspopup")).toBe("menu");
    expect(more.getAttribute("aria-label")).toBe("More actions for Launch");
    expect(more.querySelector("use")?.getAttribute("href")).toBe("/sprite.svg#i-more");

    // Canvas shares the same 32px circular quiet control geometry and sits to
    // the left of the trailing More overflow trigger.
    const canvas = view.getByRole("button", { name: "Canvas" });
    expect(canvas.classList.contains("icon-btn--circle")).toBe(true);
    expect(canvas.classList.contains("icon-btn--sm")).toBe(true);
    expect(canvas.compareDocumentPosition(more) & Node.DOCUMENT_POSITION_FOLLOWING).toBeTruthy();
  });

  it("keeps the Screen control in the header and leaves a single Chat's Stop to the jobline", () => {
    const single = header({
      computer: screenComputer,
      status: "working",
      busy: true,
      canStop: true,
    });
    const screen = element<HTMLButtonElement>(single.container, ".chat__screen");
    expect(screen.classList.contains("icon-btn")).toBe(false);
    expect(screen.textContent).toContain("Screen");
    expect(screen.getAttribute("aria-label")).toBe("Screen");
    expect(screen.querySelector("use")?.getAttribute("href")).toBe("/sprite.svg#i-monitor");

    // A single Chat's Stop lives on the jobline above its composer, so the
    // header keeps no second one.
    expect(single.container.querySelector(".chat__stop")).toBeNull();
    expect(single.container.querySelector(".chat__head--stoppable")).toBeNull();

    // A Group still keeps the header Stop: several Bots' Runs share the one
    // stream, and the group composer is not their jobline.
    const group: Group = {
      id: "g1",
      owner: "u1",
      name: "Launch",
      created: "2026-01-01T00:00:00.000Z",
      members: [{ member: { kind: "user", id: "u1" } }],
      status: "working",
      active_runs: [],
    };
    const grouped = header({
      computer: screenComputer,
      group,
      status: "working",
      busy: true,
      canStop: true,
    });
    const stop = element<HTMLButtonElement>(grouped.container, ".chat__stop");
    expect(stop.closest(".chat__head")).toBeTruthy();
    expect(stop.classList.contains("icon-btn")).toBe(true);
    expect(stop.classList.contains("icon-btn--quiet")).toBe(true);
    expect(stop.textContent?.trim()).toBe("");
    expect(stop.getAttribute("aria-label")).toBe("Stop Launch");
    expect(stop.querySelector("use")?.getAttribute("href")).toBe("/sprite.svg#i-stop");
  });

  it("shows the failed state as the shared StatePill with the status role", () => {
    const view = header({ status: "failed" });
    const wrap = element<HTMLElement>(view.container, ".chat__state-wrap");
    expect(wrap.getAttribute("role")).toBe("status");
    expect(wrap.getAttribute("aria-label")).toBe("Failed");
    const pill = element(wrap, ".state-pill--failed");
    expect(pill.classList.contains("chat__state--failed")).toBe(true);
    expect(pill.textContent).toBe("Failed");
  });

  it("renders the warm jump capsule only while a direct card is off-screen", () => {
    const onJump = vi.fn();
    const jumpable = header({
      status: "waiting",
      waitJump: { total: 1, offscreen: 1, kind: "approval" },
    });
    const button = element<HTMLButtonElement>(jumpable.container, ".wait-jump");
    expect(button.tagName).toBe("BUTTON");
    expect(button.classList.contains("wait-jump--compact")).toBe(true);
    expect(button.querySelector("use")?.getAttribute("href")).toBe("/sprite.svg#i-shield");
    expect(button.getAttribute("aria-label")).toBe("Approval needed");

    const fixed = header({ status: "waiting", waitJump: null });
    expect(fixed.container.querySelector(".wait-jump")).toBeNull();
  });
});

describe("ChatHeader narrow controls", () => {
  const screenComputer = {
    id: "p1",
    owner: "u1",
    kind: "local",
    screen: true,
    online: true,
    supports_local_viewing: true,
    supports_local_control: true,
  } as unknown as Computer;
  const group: Group = {
    id: "g1",
    owner: "u1",
    name: "Launch",
    created: "2026-01-01T00:00:00.000Z",
    members: [{ member: { kind: "user", id: "u1" } }],
    status: "idle",
    active_runs: [],
  };
  const running: CommandResultMap["background_process_list"]["sessions"][number] = {
    session_id: "s1",
    computer: "p1",
    bot: "b1",
    status: "running",
    started_at: "2026-01-01T09:30:00.000Z",
    can_inspect: true,
    can_stop: true,
    label: "Dev server",
    command: "bun dev",
    cwd: "/workspace/neha/ui",
    pty: true,
  };

  it("keeps only primary actions direct and folds the Group's secondary controls into More", async () => {
    phoneViewport();
    const view = header({
      computer: screenComputer,
      group,
      status: "waiting",
      busy: true,
      canStop: true,
      waitJump: { total: 1, offscreen: 1, kind: "approval" },
      processes: [running],
    });
    await waitFor(() =>
      expect(view.command).toHaveBeenCalledWith("background_process_list", { chat: "h1" }),
    );

    expect(element(view.container, ".wait-jump")).toBeTruthy();
    expect(element(view.container, ".chat__stop")).toBeTruthy();
    expect(view.container.querySelector(".chat__background")).toBeNull();
    expect(view.container.querySelector(".chat__processes")).toBeNull();
    expect(view.container.querySelector(".chat__screen")).toBeNull();
    expect(view.container.querySelector("#group-view-canvas")).toBeNull();
    expect(view.container.querySelector(".chat__more")).toBeNull();

    const more = element<HTMLButtonElement>(view.container, ".chat__group-more");
    expect(more.getAttribute("aria-label")).toBe("More actions for Launch");
    flush(() => fireEvent.click(more));
    const item = (action: string) =>
      element<HTMLButtonElement>(view.baseElement, `[data-phone-action="${action}"]`);

    await waitFor(() => expect(item("canvas").textContent).toBe("Canvas"));
    expect(item("screen").textContent).toBe("Screen");
    expect(item("subagents").querySelector(".action-menu__count")?.textContent).toBe("2");
    expect(item("processes").querySelector(".action-menu__count")?.textContent).toBe("1");
    expect(view.baseElement.querySelector('[data-group-action="threads"]')).toBeTruthy();
    expect(view.baseElement.querySelector('[data-group-action="mute"]')).toBeTruthy();
    expect(view.baseElement.querySelector('[data-group-action="delete"]')).toBeTruthy();

    flush(() => fireEvent.click(item("canvas")));
    expect(view.onCanvasToggle).toHaveBeenCalledTimes(1);

    flush(() => fireEvent.click(more));
    await waitFor(() => expect(item("screen")).toBeTruthy());
    flush(() => fireEvent.click(item("screen")));
    expect(view.onScreenToggle).toHaveBeenCalledTimes(1);
    expect(preloadScreenPanel).toHaveBeenCalledTimes(1);

    flush(() => fireEvent.click(more));
    await waitFor(() => expect(item("subagents")).toBeTruthy());
    flush(() => fireEvent.click(item("subagents")));
    const subagents = await waitFor(() => {
      const panel = document.querySelector<HTMLElement>(".chat__background-panel");
      if (!panel) throw new Error("no Subagent panel");
      return panel;
    });
    expect(subagents.querySelectorAll(".chat__agent")).toHaveLength(2);
    flush(() => closeShortcutLayer());
    await waitFor(() => expect(document.querySelector(".chat__background-panel")).toBeNull());

    flush(() => fireEvent.click(more));
    await waitFor(() => expect(item("processes")).toBeTruthy());
    flush(() => fireEvent.click(item("processes")));
    const processes = await waitFor(() => {
      const panel = document.querySelector<HTMLElement>(".chat__processes-panel");
      if (!panel) throw new Error("no background process panel");
      return panel;
    });
    expect(processes.textContent).toContain("Dev server");
    flush(() => closeShortcutLayer());
    await waitFor(() => expect(document.querySelector(".chat__processes-panel")).toBeNull());
  });

  it("folds a single Chat's secondary actions into a compact More menu", async () => {
    phoneViewport();
    const view = header({ computer: screenComputer, background: [] });
    expect(view.container.querySelector(".chat__screen")).toBeNull();
    expect(view.container.querySelector(".chat__group-more")).toBeNull();
    const more = element<HTMLButtonElement>(view.container, ".chat__more");
    expect(more.getAttribute("aria-label")).toBe("More actions");
    flush(() => fireEvent.click(more));
    const screen = await waitFor(() =>
      element<HTMLButtonElement>(view.baseElement, '[data-phone-action="screen"]'),
    );
    expect(view.baseElement.querySelector('[data-phone-action="canvas"]')).toBeNull();
    expect(view.baseElement.querySelector('[data-phone-action="subagents"]')).toBeNull();
    flush(() => fireEvent.click(screen));
    expect(view.onScreenToggle).toHaveBeenCalledTimes(1);
  });

  it("keeps background work and Screen reachable in a narrow desktop Chat", async () => {
    const view = header({ narrowColumn: true, computer: screenComputer, processes: [running] });
    await waitFor(() =>
      expect(view.command).toHaveBeenCalledWith("background_process_list", { chat: "h1" }),
    );
    expect(
      view.container.querySelector(".chat__background, .chat__processes, .chat__screen"),
    ).toBeNull();
    flush(() => fireEvent.click(element<HTMLButtonElement>(view.container, ".chat__more")));
    for (const action of ["subagents", "processes", "screen"]) {
      await waitFor(() =>
        expect(view.baseElement.querySelector(`[data-phone-action="${action}"]`)).toBeTruthy(),
      );
    }
  });

  it("adds no overflow trigger to a quiet single Chat with no secondary controls", () => {
    phoneViewport();
    const view = header({ background: [] });
    expect(view.container.querySelector(".chat__more")).toBeNull();
    expect(view.container.querySelector(".chat__group-more")).toBeNull();
  });

  it("shows Coding chat in the More menu on a wide desktop single Chat even with zero running processes", async () => {
    const onOpenCoding = vi.fn();
    const view = header({
      background: [],
      codingAvailable: true,
      onOpenCoding,
    });
    const more = view.getByRole("button", { name: "More actions" });
    flush(() => fireEvent.click(more));
    const codingItem = await waitFor(() =>
      element<HTMLButtonElement>(view.baseElement, '[data-phone-action="coding"]'),
    );
    // Wide desktop does not duplicate compact-only items inside the overflow menu.
    expect(view.baseElement.querySelector('[data-phone-action="screen"]')).toBeNull();
    expect(view.baseElement.querySelector('[data-phone-action="processes"]')).toBeNull();
    flush(() => fireEvent.click(codingItem));
    expect(onOpenCoding).toHaveBeenCalledTimes(1);
  });

  it("closes the phone processes panel when the last running process exits", async () => {
    phoneViewport();
    let sessions: CommandResultMap["background_process_list"]["sessions"] = [running];
    const view = header({
      background: [],
      processes: () => sessions,
    });

    const more = await waitFor(() => element<HTMLButtonElement>(view.container, ".chat__more"));
    flush(() => fireEvent.click(more));
    const processesItem = await waitFor(() =>
      element<HTMLButtonElement>(view.baseElement, '[data-phone-action="processes"]'),
    );
    flush(() => fireEvent.click(processesItem));
    const panel = await waitFor(() => {
      const found = document.querySelector<HTMLElement>(".chat__processes-panel");
      if (!found) throw new Error("no background process panel");
      return found;
    });
    expect(panel.textContent).toContain("Dev server");
    expect(panel.querySelector(".process-expand")).toBeNull();
    expect(panel.querySelector(".process-dialog-open")).toBeNull();

    // The last process ends: the panel closes and the More menu disappears.
    sessions = [{ ...running, status: "exited", exit_code: 0 }];
    view.commands.onBackgroundProcessesChanged?.("p1");
    await waitFor(() => {
      expect(document.querySelector(".chat__processes-panel")).toBeNull();
      expect(view.container.querySelector(".chat__more")).toBeNull();
    });
    expect(view.command).not.toHaveBeenCalledWith("background_process_inspect", expect.anything());
  });
});

describe("ChatHeader audio playing out of view", () => {
  let tokens = 0;

  // The real browser answers intersection from layout; jsdom has none, so the
  // test owns the answer and checks what the header asked to watch.
  class TestIntersectionObserver implements IntersectionObserver {
    static all: TestIntersectionObserver[] = [];
    readonly root: Element | Document | null;
    readonly rootMargin = "0px";
    readonly scrollMargin = "0px";
    readonly thresholds: ReadonlyArray<number>;
    readonly callback: IntersectionObserverCallback;
    readonly elements = new Set<Element>();
    disconnected = false;

    constructor(callback: IntersectionObserverCallback, options: IntersectionObserverInit = {}) {
      this.callback = callback;
      this.root = options.root ?? null;
      const threshold = options.threshold;
      this.thresholds = Array.isArray(threshold) ? threshold : [threshold ?? 0];
      TestIntersectionObserver.all.push(this);
    }
    observe(target: Element) {
      this.elements.add(target);
    }
    unobserve(target: Element) {
      this.elements.delete(target);
    }
    disconnect() {
      this.disconnected = true;
      this.elements.clear();
    }
    takeRecords(): IntersectionObserverEntry[] {
      return [];
    }
    report(
      target: Element,
      isIntersecting: boolean,
      options: { bounding?: DOMRect; root?: DOMRect | null } = {},
    ) {
      this.callback(
        [
          {
            isIntersecting,
            intersectionRatio: isIntersecting ? 1 : 0,
            boundingClientRect: options.bounding ?? domRect(0, 40, 300),
            rootBounds: options.root === undefined ? domRect(0, 400, 300) : options.root,
            intersectionRect: domRect(0, isIntersecting ? 40 : 0, 300),
            target,
            time: 0,
          } as IntersectionObserverEntry,
        ],
        this,
      );
    }
  }

  beforeEach(() => {
    tokens = 0;
    TestIntersectionObserver.all = [];
    vi.stubGlobal("IntersectionObserver", TestIntersectionObserver);
  });

  function observerFor(element: Element): TestIntersectionObserver {
    const found = TestIntersectionObserver.all.find((observer) => observer.elements.has(element));
    if (!found) throw new Error("no IntersectionObserver for the audio element");
    return found;
  }

  function report(
    element: Element,
    isIntersecting: boolean,
    options?: { bounding?: DOMRect; root?: DOMRect | null },
  ) {
    observerFor(element).report(element, isIntersecting, options);
  }

  function streamOf(container: HTMLElement): HTMLElement {
    const existing = container.querySelector<HTMLElement>(".chat__stream");
    if (existing) return existing;
    const stream = document.createElement("div");
    stream.className = "chat__stream";
    container.append(stream);
    return stream;
  }

  function stubAudio(
    playback: AudioPlaybackController,
    stream: HTMLElement,
    options: { name: string; conversation?: string; playing?: boolean },
  ) {
    const [playing, setPlaying] = createSignal(options.playing ?? true);
    const element = document.createElement("div");
    element.className = "audio-player";
    stream.append(element);
    tokens += 1;
    const pause = vi.fn(() => setPlaying(false));
    const unregister = playback.register({
      token: `header-audio-${tokens}`,
      conversation: () => options.conversation ?? "h1",
      name: () => options.name,
      playing,
      element: () => element,
      pause,
    });
    return { element, pause, setPlaying, unregister };
  }

  it("pauses the one off-screen playing instance by its own name and leaves the rest alone", async () => {
    const playback = createAudioPlaybackController();
    const view = header({ audioPlayback: playback });
    const stream = streamOf(view.container);
    const target = stubAudio(playback, stream, { name: "voice.mp3" });
    const onScreen = stubAudio(playback, stream, { name: "shown.mp3" });
    const paused = stubAudio(playback, stream, { name: "quiet.mp3", playing: false });
    const otherChat = stubAudio(playback, stream, { name: "elsewhere.mp3", conversation: "h2" });
    await waitFor(() => expect(TestIntersectionObserver.all).toHaveLength(2));
    expect(TestIntersectionObserver.all.every((observer) => observer.root === stream)).toBe(true);
    expect(
      TestIntersectionObserver.all.every(
        (observer) => observer.thresholds.length === 1 && observer.thresholds[0] === 0,
      ),
    ).toBe(true);
    expect(
      TestIntersectionObserver.all.some((observer) => observer.elements.has(paused.element)),
    ).toBe(false);
    expect(
      TestIntersectionObserver.all.some((observer) => observer.elements.has(otherChat.element)),
    ).toBe(false);
    const targetObserver = observerFor(target.element);
    const onScreenObserver = observerFor(onScreen.element);
    flush(() => {
      report(target.element, false);
      report(onScreen.element, true);
    });
    const button = await waitFor(() =>
      element<HTMLButtonElement>(view.container, "[data-audio-topbar-pause]"),
    );
    expect(button.closest(".chat__head")).toBeTruthy();
    expect(button.getAttribute("aria-label")).toBe("Pause voice.mp3");
    expect(button.getAttribute("title")).toBeNull();

    fireEvent.click(button);
    await waitFor(() => expect(target.pause).toHaveBeenCalledTimes(1));
    expect(onScreen.pause).not.toHaveBeenCalled();
    expect(paused.pause).not.toHaveBeenCalled();
    expect(otherChat.pause).not.toHaveBeenCalled();
    await waitFor(() => expect(targetObserver.disconnected).toBe(true));
    expect(onScreenObserver.disconnected).toBe(false);
    await waitFor(() =>
      expect(view.container.querySelector("[data-audio-topbar-pause]")).toBeNull(),
    );
  });

  it("names the count and pauses every off-screen playing instance when more than one plays", async () => {
    const playback = createAudioPlaybackController();
    const view = header({ audioPlayback: playback });
    const stream = streamOf(view.container);
    const first = stubAudio(playback, stream, { name: "one.mp3" });
    const second = stubAudio(playback, stream, { name: "two.mp3" });
    const onScreen = stubAudio(playback, stream, { name: "three.mp3" });
    await waitFor(() => expect(TestIntersectionObserver.all).toHaveLength(3));
    flush(() => {
      report(first.element, false);
      report(second.element, false);
      report(onScreen.element, true);
    });
    const button = await waitFor(() =>
      element<HTMLButtonElement>(view.container, "[data-audio-topbar-pause]"),
    );
    expect(button.getAttribute("aria-label")).toBe("Pause 2 off-screen audio players");

    fireEvent.click(button);
    await waitFor(() => expect(first.pause).toHaveBeenCalledTimes(1));
    expect(second.pause).toHaveBeenCalledTimes(1);
    expect(onScreen.pause).not.toHaveBeenCalled();
    await waitFor(() =>
      expect(view.container.querySelector("[data-audio-topbar-pause]")).toBeNull(),
    );
  });

  it("hides while the control returns to or overlaps the stream view and shows again when it leaves", async () => {
    const playback = createAudioPlaybackController();
    const view = header({ audioPlayback: playback });
    const stream = streamOf(view.container);
    const audio = stubAudio(playback, stream, { name: "voice.mp3" });
    const observer = await waitFor(() => observerFor(audio.element));
    flush(() => report(audio.element, false));
    await waitFor(() =>
      expect(view.container.querySelector("[data-audio-topbar-pause]")).toBeTruthy(),
    );
    // The control overlapping or returning to the stream view hides the entry;
    // so does a hidden stream or player, which is not a scrolled-away place.
    flush(() => report(audio.element, true));
    expect(view.container.querySelector("[data-audio-topbar-pause]")).toBeNull();
    flush(() => report(audio.element, true));
    expect(view.container.querySelector("[data-audio-topbar-pause]")).toBeNull();
    flush(() => report(audio.element, false, { bounding: domRect(0, 0, 0) }));
    expect(view.container.querySelector("[data-audio-topbar-pause]")).toBeNull();
    flush(() => report(audio.element, false, { root: domRect(0, 0, 0) }));
    expect(view.container.querySelector("[data-audio-topbar-pause]")).toBeNull();
    flush(() => report(audio.element, false));
    expect(view.container.querySelector("[data-audio-topbar-pause]")).toBeTruthy();

    flush(() => audio.setPlaying(false));
    await waitFor(() => expect(observer.disconnected).toBe(true));
    expect(view.container.querySelector("[data-audio-topbar-pause]")).toBeNull();
  });

  it("is absent in a Group, on a retiring view, and when the Conversation changes", async () => {
    const playback = createAudioPlaybackController();
    const groupView = header({
      audioPlayback: playback,
      group: {
        id: "g1",
        owner: "u1",
        name: "Launch",
        created: "2026-01-01T00:00:00.000Z",
        members: [{ member: { kind: "user", id: "u1" } }],
      } as unknown as Group,
    });
    const groupStream = streamOf(groupView.container);
    const grouped = stubAudio(playback, groupStream, { name: "voice.mp3" });
    await waitFor(() => expect(playback.instances()).toHaveLength(1));
    flush();
    expect(TestIntersectionObserver.all).toHaveLength(0);
    expect(groupView.container.querySelector("[data-audio-topbar-pause]")).toBeNull();
    grouped.unregister();

    const retiring = header({ audioPlayback: playback, retiring: true });
    const retiringStream = streamOf(retiring.container);
    const stale = stubAudio(playback, retiringStream, { name: "old.mp3" });
    flush();
    expect(TestIntersectionObserver.all).toHaveLength(0);
    expect(retiring.container.querySelector("[data-audio-topbar-pause]")).toBeNull();
    stale.unregister();

    const view = header({ audioPlayback: playback });
    const stream = streamOf(view.container);
    const own = stubAudio(playback, stream, { name: "voice.mp3" });
    const observer = await waitFor(() => observerFor(own.element));
    flush(() => report(own.element, false));
    await waitFor(() =>
      expect(view.container.querySelector("[data-audio-topbar-pause]")).toBeTruthy(),
    );
    flush(() => view.setConversationId("h2"));
    await waitFor(() =>
      expect(view.container.querySelector("[data-audio-topbar-pause]")).toBeNull(),
    );
    await waitFor(() => expect(observer.disconnected).toBe(true));
    expect(own.pause).not.toHaveBeenCalled();
    expect(stale.pause).not.toHaveBeenCalled();
  });

  it("watches a player only while it plays and disconnects when the header leaves", async () => {
    const playback = createAudioPlaybackController();
    const view = header({ audioPlayback: playback });
    const stream = streamOf(view.container);
    const audio = stubAudio(playback, stream, { name: "voice.mp3", playing: false });
    flush();
    expect(TestIntersectionObserver.all).toHaveLength(0);
    expect(view.container.querySelector("[data-audio-topbar-pause]")).toBeNull();

    flush(() => audio.setPlaying(true));
    const observer = await waitFor(() => observerFor(audio.element));
    expect(observer.root).toBe(stream);
    expect([...observer.elements]).toEqual([audio.element]);
    flush(() => report(audio.element, false));
    await waitFor(() =>
      expect(view.container.querySelector("[data-audio-topbar-pause]")).toBeTruthy(),
    );

    flush(() => audio.setPlaying(false));
    await waitFor(() => expect(observer.disconnected).toBe(true));
    expect(view.container.querySelector("[data-audio-topbar-pause]")).toBeNull();

    flush(() => audio.setPlaying(true));
    const again = await waitFor(() => observerFor(audio.element));
    view.unmount();
    expect(again.disconnected).toBe(true);
  });
});

describe("ChatHeader phone Group coding count", () => {
  const group: Group = {
    id: "g1",
    owner: "u1",
    name: "Launch",
    created: "2026-01-01T00:00:00.000Z",
    members: [{ member: { kind: "user", id: "u1" } }],
    status: "idle",
    active_runs: [],
  };

  it("shows the running count badge and opens Coding on a phone Group only", () => {
    groupPhoneViewport();
    const onOpenCoding = vi.fn();
    const view = header({ group, codingRunning: 2, onOpenCoding });
    const badge = view.getByRole("button", { name: "2 running" });
    expect(badge.textContent?.trim()).toBe("2");
    expect(badge.querySelector("span[aria-hidden='true']")).toBeTruthy();
    flush(() => fireEvent.click(badge));
    expect(onOpenCoding).toHaveBeenCalledTimes(1);
  });

  it("hides the badge with zero running conversations and on a wide desktop Group", () => {
    groupPhoneViewport();
    const idle = header({ group, codingRunning: 0, onOpenCoding: vi.fn() });
    expect(idle.queryByRole("button", { name: "0 running" })).toBeNull();
    idle.unmount();

    vi.unstubAllGlobals();
    const desktop = header({ group, codingRunning: 2, onOpenCoding: vi.fn() });
    expect(desktop.queryByRole("button", { name: "2 running" })).toBeNull();
  });
});
