import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import type {
  Account,
  Bot,
  CommandResultMap,
  Commands,
  Group,
  Message,
  ThreadSummary,
  VaultRequest,
} from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import ThreadView from "./ThreadView";

const account = { id: "u1", display_name: "Ada", is_admin: true, role: "owner" } as Account;
const bot = { id: "b1", owner: "u1", name: "Scout" } as unknown as Bot;
const group: Group = {
  id: "g1",
  owner: "u1",
  name: "Team",
  created: "2026-01-01T00:00:00.000Z",
  members: [{ member: { kind: "bot", id: "b1" } }, { member: { kind: "user", id: "u1" } }],
  status: "idle",
  active_runs: [],
};
const root: Message = {
  id: "t1",
  chat: "g1",
  thread_id: "t1",
  author: { kind: "user", id: "u1" },
  acting: "u1",
  text: "Research this",
  file: null,
  at: "2026-01-01T09:00:00.000Z",
  seq: "t1",
  run: null,
};
const background = [{ subagent: "s1", title: "Research", status: "running" as const, run: "sub1" }];

function summary(thread: string, items = background): ThreadSummary {
  return {
    thread: {
      id: thread,
      chat: "g1",
      author: { kind: "user", id: "u1" },
      preview: "Research this",
      created: "2026-01-01T09:00:00.000Z",
      created_seq: thread,
      reply_count: 0,
      participants: [{ kind: "user", id: "u1" }],
      last_activity: "2026-01-01T09:00:00.000Z",
      last_activity_seq: thread,
    },
    status: "idle",
    background: items,
  };
}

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

function threadView(
  options: {
    account?: Account;
    groupApprovals?: Parameters<typeof ThreadView>[0]["groupApprovals"];
    background?: typeof background;
    credentials?: VaultRequest[];
    processes?: CommandResultMap["process_session_list"]["sessions"];
  } = {},
) {
  const command = vi.fn(async (name: string, args?: { subagent?: string; thread?: string }) => {
    // A list answer is a fresh wire object every time, never the fixture the
    // previous answer handed back.
    if (name === "process_session_list") {
      return { sessions: (options.processes ?? []).map((session) => ({ ...session })) };
    }
    if (name === "process_session_inspect") {
      return {
        session_id: "s1",
        computer: "p1",
        bot: "b1",
        status: "running",
        pty: true,
        can_stop: true,
        label: "Test suite",
        command: "bun test",
        started_at: new Date().toISOString(),
        screen: {
          columns: 80,
          rows: 24,
          cursor_row: 1,
          cursor_col: 0,
          content: "$ bun test\nall green",
        },
      };
    }
    if (name === "conversation_read") return [root];
    if (name === "subagent_show") {
      return {
        subagent: args?.subagent,
        title: "Research",
        status: "running",
        acting: "u1",
        chat: "g1",
        run: "sub1",
        started_at: "2026-01-01T09:30:00.000Z",
        steps: 3,
        plan: 1,
        can_stop: true,
        output: "Thread output",
        error: null,
      };
    }
    if (name === "subagent_stop") {
      return { subagent: args?.subagent, status: "cancelled", runs: ["sub1"] };
    }
    throw new Error(`unexpected command ${name}`);
  });
  const commands = { command } as unknown as Commands;
  const [thread, setThread] = createSignal("t1");
  const [threadBackground, setThreadBackground] = createSignal(options.background ?? background);
  const viewer = options.account ?? account;
  const base = {
    conversationId: "g1:t1",
    conversationLoaded: true,
    account: viewer,
    users: [],
    commands,
    pageEvents: 0,
    bot: null,
    chat: null,
    group,
    bots: [bot],
    groupApprovals: options.groupApprovals ?? [],
    activities: [],
    groupWaitingOn: null,
    computer: null,
    localComputerId: null,
    messages: [],
    files: {},
    approvals: [],
    credentials: options.credentials ?? [],
    questions: {},
    submitting: false,
    status: "idle" as const,
    inFlightMode: "steer" as const,
    queue: null,
    busy: false,
    canStop: false,
    stopping: false,
    onStop: () => {},
    activity: null,
    stopped: null,
    focus: null,
    focusMessage: null,
    onFocused: () => {},
    screenOpen: false,
    onScreenToggle: () => {},
    waiting: null,
    waitingRun: null,
    claim: false,
    onClaimed: () => {},
    takeoverPending: false,
    onTakeover: () => {},
    deciding: null,
    answering: null,
    decidingQuestion: null,
    error: null,
    draft: "",
    edits: 0,
    onDraft: () => {},
    onEdit: () => {},
    onSend: async () => "sent" as const,
    onDecide: () => {},
    onDecideQuestion: () => {},
    onSaveCredential: () => {},
    onGrantCredential: () => {},
    onDeclineCredential: () => {},
    onAllowAll: () => {},
    onBack: () => {},
    onBot: () => {},
  };
  const Harness = () => (
    <ThreadView
      {...base}
      thread={thread()}
      summaries={[summary("t1", threadBackground()), summary("t2", [])]}
      tasks={[]}
      onPromoteTask={() => {}}
      onEditTask={() => {}}
      onTaskChanged={() => {}}
      onClose={() => {}}
      onOpenPage={() => {}}
    />
  );
  return { ...render(Harness), command, commands, setThread, setThreadBackground };
}

afterEach(() => {
  cleanup();
  flush(() => setLocale("en-US"));
});

describe("ThreadView Subagent panel", () => {
  it("opens details and stops only the selected background Subagent", async () => {
    const view = threadView();
    await waitFor(() =>
      expect(view.container.querySelector(".thread-view__head .chat__background")).not.toBeNull(),
    );
    flush(() =>
      fireEvent.click(
        element<HTMLButtonElement>(view.container, ".thread-view__head .chat__background"),
      ),
    );
    fireEvent.click(inPanel<HTMLButtonElement>(".chat__agent-summary"));
    await waitFor(() =>
      expect(panel()?.querySelector(".chat__agent-detail")?.textContent).toContain("Thread output"),
    );
    await waitFor(() => expect(panel()?.querySelector(".chat__agent-stop")).not.toBeNull());
    fireEvent.click(inPanel<HTMLButtonElement>(".chat__agent-stop"));
    await waitFor(() =>
      expect(view.command).toHaveBeenCalledWith("subagent_stop", { subagent: "s1" }),
    );
    expect(view.command).not.toHaveBeenCalledWith("run_stop", expect.anything());
  });

  it("keeps a non-acting reader on the summary and closes when the Thread changes", async () => {
    const view = threadView({ account: { ...account, id: "u2" } });
    await waitFor(() =>
      expect(view.container.querySelector(".thread-view__head .chat__background")).not.toBeNull(),
    );
    const trigger = element<HTMLButtonElement>(
      view.container,
      ".thread-view__head .chat__background",
    );
    flush(() => fireEvent.click(trigger));
    expect(panel()).not.toBeNull();
    expect(panel()?.querySelector(".chat__agent-stop")).toBeNull();
    fireEvent.click(inPanel<HTMLButtonElement>(".chat__agent-summary"));
    await waitFor(() =>
      expect(panel()?.querySelector(".chat__agent-heading")?.textContent).toContain("Research"),
    );
    expect(panel()?.querySelector(".chat__agent-detail")?.textContent).not.toContain(
      "Thread output",
    );

    flush(() => view.setThread("t2"));
    expect(panel()).toBeNull();
  });

  it("keeps an answered Subagent Approval Card in its Thread after background clears", async () => {
    const view = threadView({
      background: [],
      groupApprovals: [
        {
          approval: "a-sub",
          run: "sub-finished",
          bot: "b1",
          chat: "g1",
          thread: "t1",
          subagent_title: "Research",
          acting: "u1",
          action: "act-1",
          step: 1,
          tool: "shell",
          summary: "shell: ls",
          reason: "rule",
          decided: true,
        },
        {
          approval: "a-other",
          run: "sub-other",
          bot: "b1",
          chat: "g1",
          thread: "t2",
          subagent_title: "Other",
          acting: "u1",
          action: "act-2",
          step: 1,
          tool: "shell",
          summary: "shell: pwd",
          reason: "rule",
          decided: true,
        },
      ],
    });
    await waitFor(() => expect(view.container.textContent).toContain("Shell command: ls"));
    expect(view.container.textContent).toContain("From Subagent Research");
    expect(view.container.textContent).not.toContain("Shell command: pwd");
  });

  it("keeps a live answered Subagent Approval Card anchored when background clears before reload", async () => {
    const view = threadView({
      groupApprovals: [
        {
          approval: "a-live-sub",
          run: "sub1",
          bot: "b1",
          chat: "g1",
          subagent_title: "Research",
          acting: "u1",
          action: "act-live",
          step: 1,
          tool: "shell",
          summary: "shell: live-check",
          reason: "rule",
          decided: true,
        },
      ],
    });
    await waitFor(() => expect(view.container.textContent).toContain("Shell command: live-check"));
    flush(() => view.setThreadBackground([]));
    expect(view.container.textContent).toContain("Shell command: live-check");
    flush(() => view.setThread("t2"));
    expect(view.container.textContent).not.toContain("Shell command: live-check");
  });

  it("shows the credential requests of its own Runs, and only those", async () => {
    const view = threadView({
      credentials: [
        {
          request: "v1",
          run: "sub1",
          chat: "g1",
          bot: "b1",
          kind: "secret",
          name: "site-key",
          label: "Site key",
          purpose: "Sign in to the site.",
          saved: false,
          declined: false,
        },
        {
          request: "v2",
          run: "r-other",
          chat: "g1",
          bot: "b1",
          kind: "secret",
          name: "other-key",
          label: "Other key",
          purpose: "Another Thread's work.",
          saved: false,
          declined: false,
        },
      ],
    });

    // A Vault request names no Thread, so the Thread anchors it by the Run it
    // waits on: the Subagent working here belongs, the other Run does not.
    await waitFor(() => expect(view.container.querySelectorAll(".credential")).toHaveLength(1));
    expect(view.container.textContent).toContain("Site key");
    expect(view.container.textContent).not.toContain("Other key");
    expect(element(view.container, ".credential .credential__meta").textContent).toContain("Scout");
  });

  it("names a waiting credential in the Thread header", async () => {
    const view = threadView({
      credentials: [
        {
          request: "v1",
          run: "sub1",
          chat: "g1",
          bot: "b1",
          kind: "secret",
          name: "site-key",
          label: "Site key",
          purpose: "Sign in to the site.",
          saved: false,
          declined: false,
        },
      ],
    });

    // The Thread's Card asks the User for a value, so its header names the
    // wait even while the Thread's own projection still reads idle.
    await waitFor(() => expect(view.container.querySelector(".credential")).toBeTruthy());
    const status = element(view.container, ".thread-view__status");
    expect(status.classList.contains("thread-view__status--attention")).toBe(true);
    expect(status.textContent).toBe("Waiting");
  });
});

describe("ThreadView background processes", () => {
  it("scopes the pill to the Group container and the open Thread", async () => {
    const view = threadView({
      processes: [
        {
          session_id: "s1",
          computer: "p1",
          bot: "b1",
          status: "running",
          started_at: new Date(Date.now() - 60_000).toISOString(),
          can_inspect: true,
          can_stop: true,
          label: "Test suite",
          command: "bun test",
          cwd: "/workspace/neha/ui",
          pty: true,
        },
        {
          session_id: "s2",
          computer: "p1",
          bot: "b1",
          status: "exited",
          can_inspect: true,
          can_stop: true,
        },
      ],
    });
    await waitFor(() =>
      expect(view.container.querySelector(".thread-view__head .chat__processes")).not.toBeNull(),
    );
    expect(view.container.querySelector(".chat__processes-count")?.textContent).toBe("1");
    expect(view.command).toHaveBeenCalledWith("process_session_list", {
      chat: "g1",
      thread: "t1",
    });
  });

  it("keeps a process's open output in the pill across a live wake", async () => {
    const view = threadView({
      processes: [
        {
          session_id: "s1",
          computer: "p1",
          bot: "b1",
          status: "running",
          started_at: new Date(Date.now() - 60_000).toISOString(),
          can_inspect: true,
          can_stop: true,
          label: "Test suite",
          command: "bun test",
          cwd: "/workspace/neha/ui",
          pty: true,
        },
      ],
    });
    await waitFor(() =>
      expect(view.container.querySelector(".thread-view__head .chat__processes")).not.toBeNull(),
    );
    fireEvent.click(
      element<HTMLButtonElement>(view.container, ".thread-view__head .chat__processes"),
    );
    const panel = await waitFor(() => {
      const found = document.querySelector<HTMLElement>(".chat__processes-panel");
      if (!found) throw new Error("the process panel did not open");
      return found;
    });
    fireEvent.click(
      [...panel.querySelectorAll<HTMLButtonElement>(".process-expand")].find(
        (button) => button.textContent === "Show terminal",
      )!,
    );
    await waitFor(() =>
      expect(panel.querySelector(".process-screen")?.textContent).toContain("all green"),
    );

    // The Group Thread receives a live wake. The refreshed list carries a new
    // object for the same session; its open terminal must stay where it is.
    view.commands.onBackgroundProcessesChanged?.("p1");
    await waitFor(
      () =>
        expect(
          view.command.mock.calls.filter(([name]) => name === "process_session_list").length,
        ).toBeGreaterThanOrEqual(2),
      { timeout: 2000 },
    );
    await waitFor(() =>
      expect(panel.querySelector(".process-screen")?.textContent).toContain("all green"),
    );
    expect(panel.querySelector(".process-expand")?.getAttribute("aria-expanded")).toBe("true");
  });
});
