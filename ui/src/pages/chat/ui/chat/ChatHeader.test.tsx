import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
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
import { closeShortcutLayer, shortcutLayerCount } from "@/shared/lib/shortcuts";
import { preloadScreenPanel } from "../preloadScreenPanel";
import ChatHeader from "./ChatHeader";
import { createChatIdentity } from "./identity";
import { createChatStatus } from "./status";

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

function header(
  options: {
    account?: Account;
    detailActing?: string;
    detailError?: string;
    background?: Chat["background"];
    status?: ChatStatus;
    approvals?: Approval[];
    busy?: boolean;
    canStop?: boolean;
    canJump?: boolean;
    group?: Group;
    groupView?: HeaderProps["groupView"];
    onGroupView?: HeaderProps["onGroupView"];
    computer?: Computer | null;
    localComputerId?: string | null;
    processes?: CommandResultMap["process_session_list"]["sessions"];
  } = {},
) {
  const command = vi.fn(async (name: string, args?: { subagent?: string; session_id?: string }) => {
    if (name === "process_session_list") return { sessions: options.processes ?? [] };
    if (name === "process_session_stop") {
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
    onJumpToWait: vi.fn(),
    canJumpToWait: () => options.canJump ?? true,
    onOpenMembers: vi.fn(),
    onGroupAction: vi.fn(),
    groupView: options.groupView ?? ("stream" as const),
    onGroupView,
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
    groupWaitingOn: null,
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
      <ChatHeader
        {...base}
        status={status}
        groupNotifications={groupNotifications}
        onJumpToWait={base.onJumpToWait}
        canJumpToWait={base.canJumpToWait}
        onOpenMembers={base.onOpenMembers}
        onGroupAction={base.onGroupAction}
        groupView={base.groupView}
        onGroupView={base.onGroupView}
      />
    );
  };
  return { ...render(Harness), command, setConversationId, onGroupView };
}

afterEach(() => {
  cleanup();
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
    expect(t("chat.background.count.other", { count: 2 })).toBe("2 个 Subagent");
    expect(t("approval.subagent", { title: "Research" })).toBe("来自 Subagent Research");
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
    const view = header({ status: "idle", approvals: [firstUse] });
    expect(element(view.container, ".chat__attention")).toBeTruthy();
    expect(view.container.querySelector(".chat__state")).toBeNull();
  });

  it("shows the working pill while the Chat works, and the wait replaces it", () => {
    const working = header({ status: "working", busy: true });
    expect(element(working.container, ".chat__state").textContent).toContain("Working");
    expect(working.container.querySelector(".chat__attention")).toBeNull();

    const waiting = header({ status: "working", busy: true, approvals: [firstUse] });
    expect(waiting.container.querySelector(".chat__state")).toBeNull();
    expect(element(waiting.container, ".chat__attention")).toBeTruthy();
  });

  it("shows a noninteractive waiting label when no card is answerable", () => {
    const view = header({ status: "waiting", canJump: false });
    const attention = element(view.container, ".chat__attention");
    expect(attention.tagName).not.toBe("BUTTON");
    expect(attention.getAttribute("role")).toBe("status");
  });

  it("keeps a failed Run ahead of a pending card", () => {
    const view = header({ status: "failed", approvals: [firstUse], canJump: true });
    expect(element(view.container, ".chat__state--failed")).toBeTruthy();
    expect(view.container.querySelector(".chat__attention")).toBeNull();
  });

  it("keeps the failed pill as the only state", () => {
    const view = header({ status: "failed", busy: true });
    const failed = element(view.container, ".chat__state--failed");
    expect(failed.textContent).toContain("Failed");
    expect(view.container.querySelector(".chat__attention")).toBeNull();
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

describe("ChatHeader Group Canvas tab", () => {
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

  it("adds the fourth tab with its panel, selection, and a dot only for a present Canvas", () => {
    const plain = header({ group: group() });
    const tab = element<HTMLButtonElement>(plain.container, "#group-view-canvas");
    expect(tab.getAttribute("role")).toBe("tab");
    // Only the selected tab points at a mounted panel; an inactive tab keeps
    // its roving tabindex instead of a dangling id.
    expect(tab.getAttribute("aria-controls")).toBeNull();
    expect(tab.getAttribute("tabindex")).toBe("-1");
    expect(tab.getAttribute("aria-selected")).toBe("false");
    expect(tab.textContent).toBe("Canvas");
    expect(tab.querySelector(".chat__group-view-dot")).toBeNull();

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
      groupView: "canvas",
      onGroupView: vi.fn(),
    });
    const chosen = element<HTMLButtonElement>(selected.container, "#group-view-canvas");
    expect(chosen.getAttribute("aria-selected")).toBe("true");
    expect(chosen.getAttribute("aria-controls")).toBe("group-canvas-panel");
    expect(chosen.getAttribute("tabindex")).toBe("0");
    flush(() => fireEvent.click(chosen));
    expect(selected.onGroupView).toHaveBeenCalledWith("canvas");
  });

  it("roves the four tabs with the arrow keys, Home, and End", () => {
    const view = header({ group: group(), groupView: "stream" });
    const stream = element<HTMLButtonElement>(view.container, "#group-view-stream");
    stream.focus();

    fireEvent.keyDown(stream, { key: "ArrowRight" });
    expect(view.onGroupView).toHaveBeenLastCalledWith("threads");
    expect(document.activeElement).toBe(element(view.container, "#group-view-threads"));

    fireEvent.keyDown(document.activeElement as HTMLElement, { key: "End" });
    expect(view.onGroupView).toHaveBeenLastCalledWith("canvas");
    expect(document.activeElement).toBe(element(view.container, "#group-view-canvas"));

    fireEvent.keyDown(document.activeElement as HTMLElement, { key: "ArrowRight" });
    expect(view.onGroupView).toHaveBeenLastCalledWith("stream");

    fireEvent.keyDown(document.activeElement as HTMLElement, { key: "ArrowLeft" });
    expect(view.onGroupView).toHaveBeenLastCalledWith("canvas");

    fireEvent.keyDown(document.activeElement as HTMLElement, { key: "Home" });
    expect(view.onGroupView).toHaveBeenLastCalledWith("stream");
    expect(document.activeElement).toBe(element(view.container, "#group-view-stream"));
  });
});

describe("ChatHeader background processes", () => {
  const running: CommandResultMap["process_session_list"]["sessions"][number] = {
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
    expect(view.command).toHaveBeenCalledWith("process_session_list", { chat: "h1" });

    fireEvent.click(element<HTMLButtonElement>(view.container, ".chat__processes"));
    const panel = await waitFor(() => {
      const found = document.querySelector<HTMLElement>(".chat__processes-panel");
      if (!found) throw new Error("the process panel did not open");
      return found;
    });
    expect(panel.querySelectorAll(".process-row")).toHaveLength(1);
    fireEvent.click(element<HTMLButtonElement>(panel, ".process-stop"));
    expect(view.command).not.toHaveBeenCalledWith("process_session_stop", expect.anything());
    const confirm = await waitFor(() => {
      const found = panel.querySelector<HTMLButtonElement>(".process-confirm-stop");
      if (!found) throw new Error("the stop control did not arm");
      return found;
    });
    fireEvent.click(confirm);
    await waitFor(() =>
      expect(view.command).toHaveBeenCalledWith("process_session_stop", {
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
      expect(view.command).toHaveBeenCalledWith("process_session_list", { chat: "h1" }),
    );
    expect(view.container.querySelector(".chat__processes")).toBeNull();
  });
});
