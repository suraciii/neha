import { fireEvent, waitFor } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import type {
  Bot,
  Chat,
  CommandResultMap,
  Commands,
  Computer,
  Group,
  Message,
  Model,
  ResolvedEntity,
  RunActivity,
  TaskStatusEntryHydration,
} from "@/shared/api";
import { ProtocolError } from "@/shared/api";
import { t } from "@/shared/i18n";
import type { BackgroundProcessItem } from "@/shared/lib/computers";
import type { EntityRefResolver } from "@/shared/ui/Markdown";
import { fileOf, pageOf } from "@/test/builders";
import { clearPageOpenRequest, pageOpenRequest, requestPageOpen } from "../model/pageOpen";
import {
  bot,
  chatModel,
  computer,
  element,
  message,
  modelChoices,
  modelProviders,
  testGroup,
  useChatViewHooks,
  view,
} from "./ChatView.testkit";

useChatViewHooks();

describe("a Page another surface asked for", () => {
  // Lets the effect's microtask chains run before the test reads the view.
  async function settle() {
    for (let turn = 0; turn < 6; turn += 1) await Promise.resolve();
  }

  // The transport answers `page_show` with the Page it was asked for.
  function pageCommands() {
    const command = vi.fn(async (name: string, args: { page?: string }) =>
      name === "page_show" ? pageOf({ id: args.page ?? "", title: `Page ${args.page}` }) : {},
    );
    return { command } as unknown as Commands;
  }

  afterEach(() => {
    clearPageOpenRequest();
  });

  it("opens the Page once, leaves other conversations' requests alone, and swaps in a later Page", async () => {
    requestPageOpen("h1", "pg1");
    const screen = view({ commands: pageCommands() });
    const viewer = () => screen.container.querySelector("[data-page-viewer]");
    await waitFor(() => expect(viewer()?.getAttribute("data-page-viewer")).toBe("pg1"));
    await waitFor(() =>
      expect(screen.container.querySelector(".page-viewer__head h1")?.textContent).toBe("Page pg1"),
    );
    // Consumed: nothing reopens it when the reader closes the viewer.
    expect(pageOpenRequest()).toBeNull();
    flush(() =>
      fireEvent.click(
        screen.container.querySelector<HTMLButtonElement>(".page-viewer__head .icon-btn")!,
      ),
    );
    await waitFor(() => expect(viewer()).toBeNull());

    // A request for another conversation is not this Chat's to take.
    requestPageOpen("h2", "pg9");
    await settle();
    expect(viewer()).toBeNull();
    expect(pageOpenRequest()?.page).toBe("pg9");
    clearPageOpenRequest();

    // A later Page takes the open viewer's place rather than stacking.
    requestPageOpen("h1", "pg2");
    await waitFor(() => expect(viewer()?.getAttribute("data-page-viewer")).toBe("pg2"));
    expect(screen.container.querySelectorAll(".page-viewer")).toHaveLength(1);
  });

  it("replaces the top docked Page overlay when Page A changes to Page B", async () => {
    vi.stubGlobal("matchMedia", (query: string) => ({
      matches: query === "(min-width: 1080px)",
      media: query,
      onchange: null,
      addEventListener: () => {},
      removeEventListener: () => {},
      addListener: () => {},
      removeListener: () => {},
      dispatchEvent: () => true,
    }));
    requestPageOpen("h1", "pg1");
    const screen = view({ commands: pageCommands() });
    const viewer = () => screen.container.querySelector("[data-page-viewer]");
    await waitFor(() => expect(viewer()?.getAttribute("data-page-viewer")).toBe("pg1"));

    requestPageOpen("h1", "pg2");
    await waitFor(() => expect(viewer()?.getAttribute("data-page-viewer")).toBe("pg2"));
    await waitFor(() =>
      expect(screen.container.querySelector(".page-viewer__head h1")?.textContent).toBe("Page pg2"),
    );
    expect(screen.container.querySelectorAll(".page-viewer")).toHaveLength(1);
    expect(screen.container.querySelector(".chat__conversation")).toBeTruthy();

    // A docked Page exposes a resizable separator beside the conversation and
    // closes from its right-hand Close button.
    const resizer = screen.getByRole("separator", { name: "Page width" });
    expect(resizer.getAttribute("aria-controls")).toBe("page-viewer-pane");
    flush(() => fireEvent.keyDown(resizer, { key: "ArrowLeft", shiftKey: true }));
    expect(resizer.getAttribute("aria-valuenow")).not.toBe("0");

    // The replacement kept one Page layer: Close returns directly to the Chat
    // rather than revealing the Page A that was replaced.
    flush(() => fireEvent.click(screen.getByRole("button", { name: "Close" })));
    await waitFor(() => expect(viewer()).toBeNull());
    requestPageOpen("h1", "pg3");
    await waitFor(() => expect(viewer()?.getAttribute("data-page-viewer")).toBe("pg3"));
    expect(screen.container.querySelectorAll(".page-viewer")).toHaveLength(1);
  });

  it("replaces the compact Page overlay and history entry when Page A changes to Page B", async () => {
    history.replaceState({ chat: "h1" }, "");
    requestPageOpen("h1", "pg1");
    const screen = view({ commands: pageCommands(), mobile: true });
    const viewer = () => screen.container.querySelector("[data-page-viewer]");
    await waitFor(() => expect(viewer()?.getAttribute("data-page-viewer")).toBe("pg1"));
    expect((history.state as { nehaOverlay?: { page?: string } } | null)?.nehaOverlay?.page).toBe(
      "pg1",
    );

    requestPageOpen("h1", "pg2");
    await waitFor(() => expect(viewer()?.getAttribute("data-page-viewer")).toBe("pg2"));
    expect(screen.container.querySelectorAll(".page-viewer")).toHaveLength(1);
    expect((history.state as { nehaOverlay?: { page?: string } } | null)?.nehaOverlay?.page).toBe(
      "pg2",
    );

    // Back closes B to the Chat; Forward returns to the replaced entry B,
    // never to the Page A that B replaced.
    history.back();
    await waitFor(() => expect(viewer()).toBeNull());
    history.forward();
    await waitFor(() => expect(viewer()?.getAttribute("data-page-viewer")).toBe("pg2"));
    expect(screen.container.querySelectorAll(".page-viewer")).toHaveLength(1);
    await waitFor(() =>
      expect(screen.container.querySelector(".page-viewer__head h1")?.textContent).toBe("Page pg2"),
    );
    history.replaceState({}, "");
  });

  it("keeps a compact Page link on its target Page without stepping history back", async () => {
    const pageA = "0190a5b0-1234-7abc-8def-1234567890ab";
    const pageB = "01a2badf-226b-7770-9c89-89afef9eaf16";
    const descriptor = Object.getOwnPropertyDescriptor(navigator, "userActivation");
    Object.defineProperty(navigator, "userActivation", {
      configurable: true,
      value: { isActive: true },
    });
    history.replaceState({ chat: "h1" }, "");
    requestPageOpen("h1", pageA);
    const opened: ResolvedEntity[] = [];
    const resolver: EntityRefResolver = {
      lookup: () => ({ status: "loading" }),
      resolve: vi.fn(async (id, kind) => ({ id, kind, title: `Page ${id}`, navigable: true })),
      open: (entity) => {
        opened.push(entity);
        if (entity.kind === "page") requestPageOpen("h1", entity.id);
      },
    };
    const screen = view({ commands: pageCommands(), mobile: true, entityResolver: resolver });
    const viewer = () => screen.container.querySelector("[data-page-viewer]");
    try {
      await waitFor(() => expect(viewer()?.getAttribute("data-page-viewer")).toBe(pageA));
      const frame = (await waitFor(() => element(screen.container, "iframe"))) as HTMLIFrameElement;
      flush(() =>
        window.dispatchEvent(
          new MessageEvent("message", {
            source: frame.contentWindow,
            origin: "null",
            data: { neha: "page-open-link", url: `neha:page/${pageB}` },
          }),
        ),
      );
      await waitFor(() => expect(viewer()?.getAttribute("data-page-viewer")).toBe(pageB));
      await settle();
      expect(viewer()?.getAttribute("data-page-viewer")).toBe(pageB);
      expect(opened).toEqual([
        { id: pageB, kind: "page", title: `Page ${pageB}`, navigable: true },
      ]);
      expect((history.state as { nehaOverlay?: { page?: string } } | null)?.nehaOverlay?.page).toBe(
        pageB,
      );
      expect(screen.container.querySelectorAll("[data-page-viewer]")).toHaveLength(1);
      expect(pageOpenRequest()).toBeNull();
    } finally {
      if (descriptor) Object.defineProperty(navigator, "userActivation", descriptor);
      else Reflect.deleteProperty(navigator, "userActivation");
      history.replaceState({}, "");
    }
  });

  it("drops a request that waited too long for its conversation", async () => {
    vi.useFakeTimers({ toFake: ["Date"] });
    try {
      vi.setSystemTime(new Date("2026-01-01T00:00:00Z"));
      requestPageOpen("h1", "pg1");
      vi.setSystemTime(new Date("2026-01-01T00:00:11Z"));
      const screen = view({ commands: pageCommands() });
      await settle();
      expect(screen.container.querySelector(".page-viewer")).toBeNull();
      expect(pageOpenRequest()).toBeNull();
    } finally {
      vi.useRealTimers();
    }
  });

  it("closes a sheet over the Chat first, and opens over an open Thread", async () => {
    const group: Group = {
      id: "g1",
      owner: "u1",
      name: "Launch",
      created: "2026-01-01T00:00:00.000Z",
      members: [{ member: { kind: "user", id: "u1" } }, { member: { kind: "bot", id: "b1" } }],
      status: "idle",
      active_runs: [],
    };
    const command = vi.fn(async (name: string, args: { page?: string; group?: string }) => {
      if (name === "page_show") return pageOf({ id: args.page ?? "" });
      if (name === "group_threads_list" || name === "task_list") return [];
      return {};
    });
    const screen = view({
      conversationId: "g1",
      group,
      bots: [bot],
      messages: [message("reply to this", "bot", "2026-01-01T09:00:00.000Z", "m1")],
      commands: { command } as unknown as Commands,
    });
    await waitFor(() => expect(screen.container.querySelector(".chat__reply")).toBeTruthy());
    // The Members sheet covers the Chat: the request closes it, the way its own
    // Back would, and then opens the Page.
    flush(() => fireEvent.click(screen.container.querySelector(".chat__name--group")!));
    await waitFor(() => expect(document.querySelector(".group-sheet")).toBeTruthy());
    requestPageOpen("g1", "pg1");
    await waitFor(() =>
      expect(screen.container.querySelector("[data-page-viewer='pg1']")).toBeTruthy(),
    );
    await waitFor(() => expect(document.querySelector(".group-sheet")).toBeNull());

    // With a Thread open, the Page opens above it and the Thread stays beneath.
    flush(() =>
      fireEvent.click(
        screen.container.querySelector<HTMLButtonElement>(".page-viewer__head .icon-btn")!,
      ),
    );
    await waitFor(() => expect(screen.container.querySelector(".page-viewer")).toBeNull());
    flush(() => fireEvent.click(element<HTMLButtonElement>(screen.container, ".chat__reply")));
    await waitFor(() => expect(screen.container.querySelector(".thread-view")).toBeTruthy());
    requestPageOpen("g1", "pg2");
    await waitFor(() =>
      expect(screen.container.querySelector("[data-page-viewer='pg2']")).toBeTruthy(),
    );
    expect(screen.container.querySelector(".thread-view")).toBeTruthy();
  });

  it("switches an open Chat to Choose model when the live policy turns Personal Models off", async () => {
    const personalModel: Model = {
      ...chatModel("personal", "Personal model"),
      scope: "personal",
    };
    const [allow, setAllow] = createSignal<boolean | undefined>(true);
    const onSend = vi.fn(async () => "sent" as const);
    const screen = view({
      bot: { ...bot, model: "personal" },
      models: [...modelChoices, personalModel],
      providers: modelProviders,
      onBotModel: vi.fn(async () => true),
      onSend,
      allowPersonalProviders: allow,
    });
    const input = () => screen.container.querySelector<HTMLTextAreaElement>(".composer__input");

    await waitFor(() => expect(input()?.disabled).toBe(false));
    expect(screen.container.querySelector("[data-chat-onboarding]")).toBeNull();

    flush(() => setAllow(false));
    const trigger = await waitFor(() => screen.getByRole("button", { name: "Choose model" }));
    expect(trigger.classList.contains("bot-model__trigger--choose")).toBe(true);
    expect(screen.container.querySelector("[data-chat-onboarding]")).toBeNull();
    expect(screen.container.querySelector("[data-onboarding-switch-model]")).toBeNull();
    expect(screen.container.textContent).not.toContain(
      "Personal models are turned off in this Space. Switch to a Space model to continue.",
    );
    // The draft stays editable and sending only opens the chooser.
    const field = input();
    if (!field) throw new Error("no composer input");
    expect(field.disabled).toBe(false);
    flush(() => fireEvent.input(field, { target: { value: "draft stays" } }));
    flush(() => fireEvent.click(element<HTMLButtonElement>(screen.container, ".composer__send")));
    expect(document.querySelector(".bot-model__picker")).not.toBeNull();
    expect(onSend).not.toHaveBeenCalled();
    expect(field.value).toBe("draft stays");
    flush(() => fireEvent.click(trigger));
    await waitFor(() => expect(document.querySelector(".bot-model__picker")).toBeNull());

    // The policy returns: the same Bot is ready again without any write.
    flush(() => setAllow(true));
    await waitFor(() =>
      expect(screen.container.querySelector(".bot-model__trigger--choose")).toBeNull(),
    );
    await waitFor(() => expect(input()?.disabled).toBe(false));
  });

  it("opens the Model chooser from Choose model without offering Personal Models", async () => {
    const personalModel: Model = {
      ...chatModel("personal", "Personal model"),
      scope: "personal",
    };
    const onBotModel = vi.fn(async () => true);
    const screen = view({
      bot: { ...bot, model: "personal" },
      models: [...modelChoices, personalModel],
      providers: modelProviders,
      onBotModel,
      allowPersonalProviders: false,
    });

    const trigger = await waitFor(() => screen.getByRole("button", { name: "Choose model" }));
    expect(screen.container.querySelector("[data-chat-onboarding]")).toBeNull();
    flush(() => fireEvent.click(trigger));
    const picker = document.querySelector<HTMLElement>(".bot-model__picker");
    if (!picker) throw new Error("the Model chooser did not open");
    expect(picker.textContent).not.toContain("Personal model");
    expect(picker.textContent).toContain("GPT-4o");

    const row = [
      ...picker.querySelectorAll<HTMLLabelElement>(".bot-model__list--models .bot-model__row"),
    ].find((entry) => entry.textContent?.includes("GPT-4o"));
    if (!row) throw new Error("no GPT-4o row");
    flush(() =>
      fireEvent.click(
        row.querySelector<HTMLInputElement>('input[type="radio"]') as HTMLInputElement,
      ),
    );
    await waitFor(() => expect(onBotModel).toHaveBeenCalledWith("m2", null));
  });
});

describe("ChatView queued Hosted Computer hint", () => {
  it("opens the Bot's Computer settings from the hint without stopping the queued Run", () => {
    vi.useFakeTimers();
    try {
      const onStop = vi.fn();
      const onOpenBotComputerSettings = vi.fn();
      const onOpenComputers = vi.fn();
      const queued: Computer = {
        ...computer,
        id: "p5",
        name: "Default Computer",
        kind: "hosted",
        space: false,
        screen: true,
        online: false,
        asleep: false,
        starting: true,
        queued: true,
      };
      const local: Computer = { ...computer, id: "p1", name: "Studio Laptop", online: true };
      const activity: RunActivity = {
        run: "r1",
        bot: "b1",
        step: 1,
        actions: [
          {
            action: "a1",
            step: 1,
            tool: "shell",
            server: null,
            computer: "p5",
            status: "running",
            error: null,
            image: null,
            summary: "检查部署配置",
          } as RunActivity["actions"][number],
        ],
        plan: [],
        files: [],
        error: null,
        usage: null,
      };
      const screen = view({
        busy: true,
        status: "working",
        canStop: true,
        onStop,
        computer: queued,
        bot: { ...bot, computer: "p5" },
        computers: [queued, local],
        onOpenBotComputerSettings,
        onOpenComputers,
        activity,
      });
      vi.advanceTimersByTime(5000);
      flush();
      const hint = screen.container.querySelector<HTMLElement>(".activity__queue-hint");
      expect(hint?.dataset.queueHint).toBe("useLocal");
      const link = screen.container.querySelector<HTMLButtonElement>(".queue-hint__link");
      expect(link).not.toBeNull();
      flush(() => fireEvent.click(link as HTMLButtonElement));
      expect(onOpenBotComputerSettings).toHaveBeenCalledTimes(1);
      expect(onOpenBotComputerSettings).toHaveBeenCalledWith("b1");
      expect(onStop).not.toHaveBeenCalled();
      expect(onOpenComputers).not.toHaveBeenCalled();
      expect(screen.container.querySelector(".activity--working")).not.toBeNull();
    } finally {
      vi.useRealTimers();
    }
  });

  it("keeps a Group's queued Computer hint out of the quiet main stream", () => {
    vi.useFakeTimers();
    try {
      const onOpenBotComputerSettings = vi.fn();
      const onOpenComputers = vi.fn();
      const queued: Computer = {
        ...computer,
        id: "p5",
        name: "Default Computer",
        kind: "hosted",
        space: false,
        screen: true,
        online: false,
        asleep: false,
        starting: true,
        queued: true,
      };
      const local: Computer = { ...computer, id: "p1", name: "Studio Laptop", online: true };
      const activity: RunActivity = {
        run: "r1",
        bot: "b1",
        step: 1,
        actions: [
          {
            action: "a1",
            step: 1,
            tool: "shell",
            server: null,
            computer: "p5",
            status: "running",
            error: null,
            image: null,
            summary: "检查部署配置",
          } as RunActivity["actions"][number],
        ],
        plan: [],
        files: [],
        error: null,
        usage: null,
      };
      const screen = view({
        group: testGroup(),
        bots: [bot],
        status: "working",
        busy: true,
        computer: queued,
        bot: { ...bot, computer: "p5" },
        computers: [queued, local],
        activities: [activity],
        onOpenBotComputerSettings,
        onOpenComputers,
      });
      vi.advanceTimersByTime(5000);
      flush();
      const hint = screen.container.querySelector<HTMLElement>(".activity__queue-hint");
      expect(hint).toBeNull();
      expect(screen.container.querySelector("[data-run]")).toBeNull();
      expect(onOpenBotComputerSettings).not.toHaveBeenCalled();
      expect(onOpenComputers).not.toHaveBeenCalled();
    } finally {
      vi.useRealTimers();
    }
  });
});

describe("ChatView computer list for a queued Hosted Computer", () => {
  const QUEUE_BUSY = "the Hosted Computer is busy and could not start right now";
  const queuedComputer: Computer = {
    ...computer,
    id: "p5",
    name: "Default Computer",
    kind: "hosted",
    space: false,
    screen: true,
    online: false,
    asleep: false,
    starting: true,
    queued: true,
  };
  const queuedActivity: RunActivity = {
    run: "r1",
    bot: "b1",
    step: 1,
    actions: [
      {
        action: "a1",
        step: 1,
        tool: "shell",
        server: null,
        computer: "p5",
        status: "running",
        error: null,
        image: null,
        summary: "检查部署配置",
      } as RunActivity["actions"][number],
    ],
    plan: [],
    files: [],
    error: null,
    usage: null,
  };

  it("reads the Computer list once when a queued Hosted Computer opens with no list", () => {
    const onRefreshComputers = vi.fn(async () => {});
    view({
      computers: [],
      computer: queuedComputer,
      bot: { ...bot, computer: "p5" },
      status: "working",
      busy: true,
      activity: queuedActivity,
      onRefreshComputers,
    });
    flush();
    expect(onRefreshComputers).toHaveBeenCalledTimes(1);
    // A later render with the same state asks for nothing more.
    flush();
    expect(onRefreshComputers).toHaveBeenCalledTimes(1);
  });

  it("reads the Computer list once when the failed Run says the queue was full", () => {
    const onRefreshComputers = vi.fn(async () => {});
    view({
      computers: [],
      computer: null,
      status: "failed",
      activity: {
        run: "r1",
        bot: "b1",
        step: 0,
        actions: [],
        plan: [],
        files: [],
        error: QUEUE_BUSY,
        failed: true,
        usage: null,
      },
      onRefreshComputers,
    });
    flush();
    expect(onRefreshComputers).toHaveBeenCalledTimes(1);
    flush();
    expect(onRefreshComputers).toHaveBeenCalledTimes(1);
  });

  it("does not read the Computer list when it is already loaded or the failure is not the queue", () => {
    const onRefreshComputers = vi.fn(async () => {});
    view({
      computers: [queuedComputer, computer],
      computer: queuedComputer,
      bot: { ...bot, computer: "p5" },
      status: "working",
      busy: true,
      activity: queuedActivity,
      onRefreshComputers,
    });
    flush();
    expect(onRefreshComputers).not.toHaveBeenCalled();

    view({
      computers: [],
      computer: null,
      status: "failed",
      activity: {
        run: "r2",
        bot: "b1",
        step: 0,
        actions: [],
        plan: [],
        files: [],
        error: "the shell exited with code 1",
        failed: true,
        usage: null,
      },
      onRefreshComputers,
    });
    flush();
    expect(onRefreshComputers).not.toHaveBeenCalled();
  });
});

describe("ChatView coding conversations", () => {
  const AT = "2026-01-01T09:00:00.000Z";
  const ENDED_AT = "2026-01-01T09:09:00.000Z";

  function codingItem(overrides: Partial<BackgroundProcessItem> = {}): BackgroundProcessItem {
    return {
      session_id: "s1",
      computer: "p1",
      bot: "b1",
      status: "running",
      started_at: AT,
      can_inspect: true,
      can_stop: true,
      chat: "h1",
      label: "Fix the layout",
      command: "dsh --profile headless",
      cwd: "/work",
      pty: true,
      watch_armed: false,
      agent_tool: "dsh",
      agent_session_id: "as1",
      origin_message: "m1",
      ...overrides,
    };
  }

  function codingSnapshot(
    overrides: Partial<CommandResultMap["background_process_inspect"]> = {},
  ): CommandResultMap["background_process_inspect"] {
    return {
      session_id: "s1",
      computer: "p1",
      bot: "b1",
      status: "exited",
      pty: true,
      can_stop: false,
      label: "Fix the layout",
      cwd: "/work",
      started_at: AT,
      exit_code: 0,
      conversation: {
        tool: "dsh",
        agent_session_id: "as1",
        status: "completed",
        turns: [
          {
            process_session_id: "s1",
            started_at: AT,
            ended_at: ENDED_AT,
            status: "completed",
            prompt: "Please fix the layout.",
            replies: ["Fixed."],
          },
        ],
      },
      ...overrides,
    };
  }

  function codingCommands(
    sessions: () => BackgroundProcessItem[],
    inspect: () => CommandResultMap["background_process_inspect"] = () => codingSnapshot(),
  ): Commands {
    return {
      command: vi.fn(async (name: string) => {
        if (name === "background_process_list") return { sessions: sessions() };
        if (name === "background_process_inspect") return inspect();
        if (name === "group_threads_list" || name === "task_list") return [];
        if (name === "conversation_read") return { messages: [], has_more: false };
        return {};
      }),
    } as unknown as Commands;
  }

  function wake(commands: Commands, computer = "p1") {
    (
      commands as unknown as { onBackgroundProcessesChanged?: (changed: string) => void }
    ).onBackgroundProcessesChanged?.(computer);
  }

  it("offers one running conversation under the title and returns to its Message", async () => {
    const userMessage = message("Please fix the layout", "user", "2026-01-01T08:59:00.000Z", "m1");
    const commands = codingCommands(() => [codingItem()]);
    const screen = view({
      messages: [userMessage],
      commands,
      chat: { id: "h1", bot: "b1" } as Chat,
      computers: [computer],
    });
    const summary = await waitFor(() =>
      element<HTMLButtonElement>(screen.container, ".coding-summary"),
    );
    expect(summary.textContent).toContain("Coding chat");
    expect(summary.textContent).toContain("Fix the layout");
    expect(summary.textContent).toContain("Running");
    expect(
      (commands.command as unknown as ReturnType<typeof vi.fn>).mock.calls.filter(
        ([name]) => name === "background_process_list",
      ),
    ).toHaveLength(1);
    const entry = element<HTMLButtonElement>(
      screen.container,
      'article[data-message="m1"] .coding-entry--message',
    );
    expect(entry.getAttribute("aria-label")).toBe("View coding chat for Fix the layout");

    flush(() => fireEvent.click(summary));
    await waitFor(() => expect(document.body.querySelector(".coding-conv__prompt")).toBeTruthy());
    expect(commands.command).toHaveBeenCalledWith("background_process_inspect", {
      computer: "p1",
      session_id: "s1",
      view: "conversation",
    });
    expect(element<HTMLElement>(document.body, ".coding-conv__title").textContent).toBe(
      "Fix the layout",
    );
    expect(element<HTMLElement>(document.body, ".coding-conv__subtitle").textContent).toBe(
      "Scout with dsh · Read-only",
    );
    expect(element<HTMLElement>(document.body, ".coding-conv__ended").textContent).toBe(
      "Ended · 9 min",
    );
    expect(document.body.querySelector('.coding-conv [role="alert"]')).toBeNull();
    expect(document.body.querySelector(".coding-conv__switch")).toBeNull();

    flush(() => fireEvent.click(element<HTMLButtonElement>(document.body, ".coding-conv__more")));
    const info = await waitFor(() => element<HTMLElement>(document.body, ".coding-conv__info"));
    expect(info.textContent).toContain("Chat info");
    expect(info.textContent).toContain("Studio Laptop");
    expect(info.textContent).toContain("Scout");
    expect(info.querySelector(".coding-conv__info-copy")?.textContent).toContain("as1");
    expect(info.querySelector(".coding-conv__info-stop")).toBeNull();
    flush(() => fireEvent.click(element<HTMLButtonElement>(document.body, ".coding-conv__more")));

    flush(() => fireEvent.click(element<HTMLButtonElement>(document.body, ".coding-conv__return")));
    await waitFor(() => expect(document.body.querySelector(".coding-conv")).toBeNull());
    await waitFor(() => expect(document.activeElement?.getAttribute("data-message")).toBe("m1"));
    expect(screen.container.querySelector(".chat__coding-note")?.textContent).toBe(
      "Back at the original message",
    );
  });

  it("scopes a Group root Message's picker to its topic and keeps that scope while switching", async () => {
    const secondBot: Bot = { ...bot, id: "b2", name: "Neha Dev" };
    const root = message("Plan the release", "user", "2026-01-01T08:58:00.000Z", "m1");
    const otherRoot = message("Review the copy", "user", "2026-01-01T08:58:30.000Z", "m2");
    const sessions = () => [
      codingItem({
        chat: "g1",
        thread: "m1",
        session_id: "s1",
        bot: "b1",
        agent_session_id: "a1",
        label: "First work",
        origin_message: "m1",
      }),
      codingItem({
        chat: "g1",
        thread: "m1",
        session_id: "s2",
        bot: "b2",
        agent_tool: "codex",
        agent_session_id: "a2",
        label: "Second work",
        origin_message: "m1",
      }),
      codingItem({
        chat: "g1",
        thread: "m2",
        session_id: "s3",
        bot: "b1",
        agent_session_id: "a3",
        label: "Other work",
        origin_message: "m2",
      }),
    ];
    const commands = codingCommands(sessions);
    const screen = view({
      conversationId: "g1",
      group: testGroup(),
      bots: [bot, secondBot],
      messages: [root, otherRoot],
      commands,
    });
    expect(screen.container.querySelector(".coding-summary")).toBeNull();
    const more = await waitFor(() =>
      screen.getByRole("button", { name: "More actions for Launch" }),
    );
    flush(() => fireEvent.click(more));
    const codingEntry = await waitFor(() =>
      element<HTMLButtonElement>(screen.baseElement, '[data-phone-action="coding"]'),
    );
    expect(codingEntry.textContent).toContain("3 running");
    expect(screen.container.querySelectorAll(".coding-entry--message")).toHaveLength(0);
    const rootRow = await waitFor(() => screen.getByRole("button", { name: /Plan the release/ }));
    expect(rootRow.textContent).not.toContain("×2");
    expect(rootRow.textContent).toContain("View Thread");
    expect(rootRow.querySelector('use[href="/sprite.svg#i-coding"]')).toBeNull();
    flush(() => fireEvent.click(codingEntry));

    const directory = await waitFor(() => element<HTMLElement>(document.body, ".coding-dir"));
    expect(element<HTMLElement>(directory, ".dialog__title").textContent).toBe("Coding chats");
    const rows = [...directory.querySelectorAll<HTMLButtonElement>(".coding-dir__row")];
    expect(rows.map((row) => row.querySelector(".coding-dir__title")?.textContent)).toEqual([
      "First work",
      "Second work",
      "Other work",
    ]);

    fireEvent.click(rows[0]!);
    await waitFor(() =>
      expect(document.body.querySelector(".coding-conv__title")?.textContent).toBe("First work"),
    );
    const switchButton = element<HTMLButtonElement>(document.body, ".coding-conv__switch");
    fireEvent.click(switchButton);
    const picker = await waitFor(() => {
      const all = [...document.querySelectorAll<HTMLElement>(".coding-dir")];
      if (all.length < 2) throw new Error("the switch picker did not open");
      return all[all.length - 1]!;
    });
    const current = picker.querySelector<HTMLButtonElement>(
      '.coding-dir__row[aria-current="true"]',
    );
    expect(current?.querySelector(".coding-dir__title")?.textContent).toBe("First work");
    const pickerRows = [...picker.querySelectorAll<HTMLButtonElement>(".coding-dir__row")];
    expect(pickerRows.map((row) => row.querySelector(".coding-dir__title")?.textContent)).toEqual([
      "First work",
      "Second work",
      "Other work",
    ]);
    fireEvent.click(pickerRows[1]!);
    await waitFor(() =>
      expect(document.body.querySelector(".coding-conv__title")?.textContent).toBe("Second work"),
    );
    await waitFor(() => expect(document.querySelectorAll(".coding-dir")).toHaveLength(1));

    fireEvent.click(element<HTMLButtonElement>(document.body, ".coding-conv__back"));
    await waitFor(() => expect(document.body.querySelector(".coding-conv")).toBeNull());
    expect(document.querySelectorAll(".coding-dir")).toHaveLength(1);
    fireEvent.click(element<HTMLButtonElement>(document.body, ".coding-dir .dialog__close"));
    await waitFor(() => expect(document.querySelector(".coding-dir")).toBeNull());
  });

  it("confirms a named stop, then keeps the reader open when the session ends", async () => {
    let sessions = [codingItem()];
    let snapshot: CommandResultMap["background_process_inspect"] = codingSnapshot({
      status: "running",
      can_stop: true,
      exit_code: undefined,
      conversation: {
        tool: "dsh",
        agent_session_id: "as1",
        status: "running",
        turns: [
          {
            process_session_id: "s1",
            started_at: AT,
            status: "running",
            prompt: "Please fix the layout.",
            replies: ["Working."],
          },
        ],
      },
    });
    const commands = codingCommands(
      () => sessions,
      () => snapshot,
    );
    const screen = view({
      messages: [message("Please fix the layout", "user", "2026-01-01T08:59:00.000Z", "m1")],
      commands,
      chat: { id: "h1", bot: "b1" } as Chat,
    });
    const summary = await waitFor(() =>
      element<HTMLButtonElement>(screen.container, ".coding-summary"),
    );
    flush(() => fireEvent.click(summary));
    await waitFor(() => expect(document.body.querySelector(".coding-conv__prompt")).toBeTruthy());

    flush(() => fireEvent.click(element<HTMLButtonElement>(document.body, ".coding-conv__more")));
    const info = await waitFor(() => element<HTMLElement>(document.body, ".coding-conv__info"));
    const stopItem = await waitFor(() =>
      element<HTMLButtonElement>(info, ".coding-conv__info-stop"),
    );
    flush(() => fireEvent.click(stopItem));
    const confirm = await waitFor(() =>
      element<HTMLElement>(document.body, ".coding-conv__stop-confirm"),
    );
    expect(confirm.textContent).toContain('Stop "Fix the layout"?');
    await waitFor(() => expect(document.activeElement?.textContent).toBe("Cancel"));
    expect(commands.command).not.toHaveBeenCalledWith("background_process_stop", expect.anything());
    flush(() => fireEvent.click(element<HTMLButtonElement>(confirm, ".btn")));
    await waitFor(() =>
      expect(document.body.querySelector(".coding-conv__stop-confirm")).toBeNull(),
    );

    sessions = [
      codingItem({
        status: "exited",
        can_stop: false,
        ended_at: ENDED_AT,
      }),
    ];
    snapshot = codingSnapshot();
    wake(commands);
    await waitFor(() => expect(screen.container.querySelector(".coding-summary")).toBeNull());
    await waitFor(() =>
      expect(document.body.querySelector(".coding-conv__ended")?.textContent).toContain("Ended"),
    );
    expect(document.body.querySelector(".coding-conv")).not.toBeNull();
    expect(document.body.querySelector('.coding-conv [role="alert"]')).toBeNull();
  });

  it("keeps a Message-scoped picker to the conversations that share its origin", async () => {
    const userMessage = message("Do two checks", "user", "2026-01-01T08:59:00.000Z", "m1");
    const otherMessage = message("And another", "user", "2026-01-01T08:59:30.000Z", "m2");
    const sessions = [
      codingItem({
        session_id: "s1",
        label: "First check",
        agent_session_id: "a1",
        origin_message: "m1",
      }),
      codingItem({
        session_id: "s2",
        label: "Second check",
        agent_session_id: "a2",
        origin_message: "m1",
      }),
      codingItem({
        session_id: "s3",
        label: "Elsewhere",
        agent_session_id: "a3",
        origin_message: "m2",
      }),
    ];
    const commands = codingCommands(() => sessions);
    const screen = view({
      messages: [userMessage, otherMessage],
      commands,
      chat: { id: "h1", bot: "b1" } as Chat,
    });
    const entry = await waitFor(() =>
      element<HTMLButtonElement>(
        screen.container,
        'article[data-message="m1"] .coding-entry--message',
      ),
    );
    flush(() => fireEvent.click(entry));
    const directory = await waitFor(() => element<HTMLElement>(document.body, ".coding-dir"));
    const rows = [...directory.querySelectorAll<HTMLButtonElement>(".coding-dir__row")];
    expect(rows.map((row) => row.querySelector(".coding-dir__title")?.textContent)).toEqual([
      "First check",
      "Second check",
    ]);
    fireEvent.click(rows.find((row) => row.textContent?.includes("First check"))!);
    await waitFor(() =>
      expect(document.body.querySelector(".coding-conv__title")?.textContent).toBe("First check"),
    );
    fireEvent.click(element<HTMLButtonElement>(document.body, ".coding-conv__switch"));
    const picker = await waitFor(() => {
      const all = [...document.querySelectorAll<HTMLElement>(".coding-dir")];
      if (all.length < 2) throw new Error("the switch picker did not open");
      return all[all.length - 1]!;
    });
    const pickerRows = [...picker.querySelectorAll<HTMLButtonElement>(".coding-dir__row")];
    expect(pickerRows.map((row) => row.querySelector(".coding-dir__title")?.textContent)).toEqual([
      "First check",
      "Second check",
    ]);
    fireEvent.click(pickerRows[1]!);
    await waitFor(() =>
      expect(document.body.querySelector(".coding-conv__title")?.textContent).toBe("Second check"),
    );
  });

  it("closes the open reader and directory when the list read is refused", async () => {
    let refuse = false;
    const sessions = [
      codingItem({ session_id: "s1", label: "First work", agent_session_id: "a1" }),
      codingItem({ session_id: "s2", label: "Second work", agent_session_id: "a2" }),
    ];
    const commands = {
      command: vi.fn(async (name: string) => {
        if (name === "background_process_list") {
          if (refuse) throw new ProtocolError("forbidden", "grant revoked");
          return { sessions };
        }
        if (name === "background_process_inspect") return codingSnapshot();
        if (name === "group_threads_list" || name === "task_list") return [];
        if (name === "conversation_read") return { messages: [], has_more: false };
        return {};
      }),
    } as unknown as Commands;
    const screen = view({
      chat: { id: "h1", bot: "b1" } as Chat,
      messages: [message("Please fix the layout", "user", "2026-01-01T08:59:00.000Z", "m1")],
      commands,
    });
    const summary = await waitFor(() =>
      element<HTMLButtonElement>(screen.container, ".coding-summary"),
    );
    flush(() => fireEvent.click(summary));
    const directory = await waitFor(() => element<HTMLElement>(document.body, ".coding-dir"));
    fireEvent.click(element<HTMLButtonElement>(directory, ".coding-dir__row"));
    await waitFor(() => expect(document.body.querySelector(".coding-conv__prompt")).toBeTruthy());

    refuse = true;
    wake(commands);
    await waitFor(() => expect(document.body.querySelector(".coding-conv")).toBeNull());
    expect(document.body.querySelector(".coding-dir")).toBeNull();
    expect(screen.container.querySelector(".coding-summary")).toBeNull();
    expect(document.body.querySelector(".coding-conv__prompt")).toBeNull();
    // The refusal is a reading state on the chat, not a stale reader kept open.
    expect(document.body.querySelector(".coding-conv__quiet")).toBeNull();
  });

  it("steps Back over a switched conversation in one press on a phone", async () => {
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
    history.replaceState({ chat: "h1" }, "");
    const sessions = [
      codingItem({ session_id: "s1", label: "First work", agent_session_id: "a1" }),
      codingItem({ session_id: "s2", label: "Second work", agent_session_id: "a2" }),
    ];
    const commands = codingCommands(() => sessions);
    const screen = view({
      mobile: true,
      chat: { id: "h1", bot: "b1" } as Chat,
      messages: [message("Please fix the layout", "user", "2026-01-01T08:59:00.000Z", "m1")],
      commands,
    });
    const more = await waitFor(() => element<HTMLButtonElement>(screen.container, ".chat__more"));
    flush(() => fireEvent.click(more));
    const item = await waitFor(() =>
      element<HTMLButtonElement>(screen.baseElement, '[data-phone-action="coding"]'),
    );
    flush(() => fireEvent.click(item));
    const directory = await waitFor(() => element<HTMLElement>(document.body, ".coding-dir"));
    await waitFor(() => expect(history.state).toMatchObject({ nehaCodingDirectory: true }));
    const row = element<HTMLButtonElement>(directory, ".coding-dir__row");
    fireEvent.click(row);
    await waitFor(() => expect(document.body.querySelector(".coding-conv__prompt")).toBeTruthy());
    await waitFor(() => expect(history.state).toMatchObject({ nehaCodingConversation: true }));

    fireEvent.click(element<HTMLButtonElement>(document.body, ".coding-conv__switch"));
    await waitFor(() => expect(history.state).toMatchObject({ nehaCodingSwitch: true }));
    const picker = await waitFor(() => {
      const all = [...document.querySelectorAll<HTMLElement>(".coding-dir")];
      if (all.length < 2) throw new Error("the switch picker did not open");
      return all[all.length - 1]!;
    });
    expect(element<HTMLElement>(picker, ".dialog__title").textContent).toBe("Switch conversation");
    const rows = [...picker.querySelectorAll<HTMLButtonElement>(".coding-dir__row")];
    fireEvent.click(rows.find((row) => row.textContent?.includes("Second work"))!);
    await waitFor(() =>
      expect(document.body.querySelector(".coding-conv__title")?.textContent).toBe("Second work"),
    );
    // The picker stepped back over its own entry before the swap, so the
    // reader is the top of the stack again and one Back reaches it.
    await waitFor(() => expect(history.state).toMatchObject({ nehaCodingConversation: true }));
    await waitFor(() => expect(document.querySelectorAll(".coding-dir")).toHaveLength(1));

    history.back();
    await waitFor(() => expect(document.body.querySelector(".coding-conv")).toBeNull());
    expect(document.body.querySelector(".coding-dir")).not.toBeNull();
    await waitFor(() => expect(history.state).toMatchObject({ nehaCodingDirectory: true }));
    history.back();
    await waitFor(() => expect(document.body.querySelector(".coding-dir")).toBeNull());
    history.replaceState({}, "");
  });

  it("leaves no dead Back step after returning to the source message on a phone", async () => {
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
    history.replaceState({ chat: "h1" }, "");
    history.pushState({ surface: "chat" }, "");
    const sessions = [
      codingItem({ session_id: "s1", label: "First work", agent_session_id: "a1" }),
      codingItem({ session_id: "s2", label: "Second work", agent_session_id: "a2" }),
    ];
    const commands = codingCommands(() => sessions);
    const screen = view({
      mobile: true,
      chat: { id: "h1", bot: "b1" } as Chat,
      messages: [message("Please fix the layout", "user", "2026-01-01T08:59:00.000Z", "m1")],
      commands,
    });
    const more = await waitFor(() => element<HTMLButtonElement>(screen.container, ".chat__more"));
    flush(() => fireEvent.click(more));
    const item = await waitFor(() =>
      element<HTMLButtonElement>(screen.baseElement, '[data-phone-action="coding"]'),
    );
    flush(() => fireEvent.click(item));
    const directory = await waitFor(() => element<HTMLElement>(document.body, ".coding-dir"));
    await waitFor(() => expect(history.state).toMatchObject({ nehaCodingDirectory: true }));
    fireEvent.click(element<HTMLButtonElement>(directory, ".coding-dir__row"));
    await waitFor(() => expect(document.body.querySelector(".coding-conv__prompt")).toBeTruthy());
    await waitFor(() => expect(history.state).toMatchObject({ nehaCodingConversation: true }));

    flush(() => fireEvent.click(element<HTMLButtonElement>(document.body, ".coding-conv__return")));
    await waitFor(() => expect(document.body.querySelector(".coding-conv")).toBeNull());
    await waitFor(() => expect(document.body.querySelector(".coding-dir")).toBeNull());
    // The reader and the directory under it both stepped back over their own
    // entries, so the Chat's entry is current again.
    await waitFor(() => expect(history.state).toEqual({ surface: "chat" }));
    // One more Back reaches the Chat below, never a dead step the closed
    // reader or directory used to own.
    const landed = new Promise<void>((resolve) => {
      window.addEventListener("popstate", () => resolve(), { once: true });
    });
    history.back();
    await landed;
    expect(history.state).toEqual({ chat: "h1" });
    expect(document.body.querySelector(".coding-dir")).toBeNull();
    expect(document.body.querySelector(".coding-conv")).toBeNull();
    history.replaceState({}, "");
  });

  it("reaches ended coding history from the phone More menu with nothing running", async () => {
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
    const sessions = [codingItem({ status: "exited", can_stop: false, ended_at: ENDED_AT })];
    const commands = codingCommands(() => sessions);
    const screen = view({
      mobile: true,
      chat: { id: "h1", bot: "b1" } as Chat,
      messages: [],
      commands,
    });
    const more = await waitFor(() => element<HTMLButtonElement>(screen.container, ".chat__more"));
    flush(() => fireEvent.click(more));
    const item = await waitFor(() =>
      element<HTMLButtonElement>(screen.baseElement, '[data-phone-action="coding"]'),
    );
    flush(() => fireEvent.click(item));
    const dialog = await waitFor(() => element<HTMLElement>(document.body, ".coding-dir"));
    expect(element<HTMLElement>(dialog, ".dialog__title").textContent).toBe("Recent coding chats");
    const row = element<HTMLButtonElement>(dialog, ".coding-dir__row");
    expect(row.textContent).toContain("Fix the layout");
    expect(row.textContent).toContain("Ended");
    fireEvent.click(row);
    await waitFor(() => expect(document.body.querySelector(".coding-conv__prompt")).toBeTruthy());
  });

  it("closes both reader and underlying directory on Close while Back returns to the directory, and keeps Group root rows quiet beside an open Thread", async () => {
    const group: Group = {
      id: "g1",
      name: "Launch",
      owner: "u1",
      created: AT,
      members: [
        { member: { kind: "user", id: "u1" }, role: "owner" },
        { member: { kind: "bot", id: "b1" }, role: "post" },
      ],
    } as unknown as Group;
    const root1 = message("Topic one", "user", "2026-01-01T08:50:00.000Z", "m1");
    const root2 = message("Topic two", "user", "2026-01-01T08:51:00.000Z", "m2");
    const sessions = [
      codingItem({
        session_id: "s1",
        chat: "g1",
        thread: "m1",
        origin_message: "m1",
        label: "Work one",
        agent_session_id: "a1",
      }),
      codingItem({
        session_id: "s2",
        chat: "g1",
        thread: "m2",
        origin_message: "m2",
        label: "Work two",
        agent_session_id: "a2",
      }),
    ];
    const commands = codingCommands(() => sessions);
    const screen = view({
      group,
      chat: null,
      bot: undefined,
      conversationId: "g1",
      messages: [root1, root2],
      commands,
    });
    // Both roots stay quiet even with live coding work and 0 replies: no
    // coding count, no live mark, and no static coding button.
    const firstRoot = await waitFor(() => screen.getByRole("button", { name: /Topic one/ }));
    expect(firstRoot.textContent).not.toContain("×1");
    expect(firstRoot.textContent).toContain("View Thread");
    expect(firstRoot.querySelector('use[href$="i-coding"]')).toBeNull();
    const secondRoot = screen.getByRole("button", { name: /Topic two/ });
    expect(secondRoot.textContent).not.toContain("×1");
    expect(secondRoot.textContent).toContain("View Thread");
    expect(secondRoot.querySelector('use[href$="i-coding"]')).toBeNull();
    expect(screen.container.querySelectorAll(".coding-entry--message")).toHaveLength(0);

    // Open directory from the Group options -> select row -> Back (←) returns to the directory,
    // then select again -> Close (×) closes BOTH reader and directory.
    const more = await waitFor(() =>
      screen.getByRole("button", { name: "More actions for Launch" }),
    );
    flush(() => fireEvent.click(more));
    const codingEntry = await waitFor(() =>
      element<HTMLButtonElement>(screen.baseElement, '[data-phone-action="coding"]'),
    );
    expect(codingEntry.textContent).toContain("2 running");
    fireEvent.click(codingEntry);
    const dir = await waitFor(() => {
      const found = document.body.querySelector<HTMLElement>('[role="dialog"]');
      if (!found) throw new Error("expected directory dialog");
      return found;
    });
    const firstRow = dir.querySelector<HTMLButtonElement>("[data-coding-key]");
    if (!firstRow) throw new Error("expected directory row");
    fireEvent.click(firstRow);
    await waitFor(() => expect(document.body.textContent).toContain("Please fix the layout."));
    const backBtn = [...document.body.querySelectorAll<HTMLButtonElement>("button")].find(
      (button) => button.getAttribute("aria-label") === "Back",
    );
    if (!backBtn) throw new Error("expected reader Back button");
    fireEvent.click(backBtn);
    await waitFor(() => expect(document.body.querySelectorAll('[role="dialog"]')).toHaveLength(1));

    const rowAgain = document.body.querySelector<HTMLButtonElement>("[data-coding-key]");
    if (!rowAgain) throw new Error("expected directory row after Back");
    fireEvent.click(rowAgain);
    await waitFor(() => expect(document.body.textContent).toContain("Please fix the layout."));
    const dialogs = [...document.body.querySelectorAll<HTMLElement>('[role="dialog"]')];
    const readerDialog = dialogs[dialogs.length - 1];
    const readerClose = readerDialog?.querySelector<HTMLButtonElement>(
      'button[aria-label="Close"]',
    );
    if (!readerClose) throw new Error("expected reader close button");
    fireEvent.click(readerClose);
    await waitFor(() => expect(document.body.querySelectorAll('[role="dialog"]')).toHaveLength(0));

    // Open desktop side-by-side Thread for m1: Group root m2 stays quiet and
    // still has no static coding button.
    const replyBtn = screen.container.querySelector<HTMLButtonElement>(
      'article[data-message="m1"] button[aria-label*="Reply"]',
    );
    if (!replyBtn) throw new Error("expected Reply button on Group root m1");
    fireEvent.click(replyBtn);
    await waitFor(() =>
      expect(screen.getByRole("combobox", { name: "Reply in this Thread" })).toBeTruthy(),
    );
    expect(screen.getByRole("button", { name: /Topic two/ }).textContent).not.toContain("×1");
    expect(screen.container.querySelectorAll(".coding-entry--message")).toHaveLength(0);
  });

  it("returns from Board view back to the Group stream and locates the origin message, and keeps Switch current on late session id", async () => {
    const group: Group = {
      id: "g1",
      name: "Launch",
      owner: "u1",
      created: AT,
      members: [
        { member: { kind: "user", id: "u1" }, role: "owner" },
        { member: { kind: "bot", id: "b1" }, role: "post" },
      ],
    } as unknown as Group;
    const root1 = message("Ship checkout", "user", "2026-01-01T08:50:00.000Z", "m1");
    let sessions: BackgroundProcessItem[] = [
      codingItem({
        session_id: "s1",
        chat: "g1",
        thread: "m1",
        origin_message: "m1",
        label: "Checkout fix",
        agent_session_id: undefined,
      }),
      codingItem({
        session_id: "s2",
        chat: "g1",
        thread: "m1",
        origin_message: "m1",
        label: "Docs pass",
        agent_session_id: "as-2",
        started_at: "2026-01-01T09:01:00.000Z",
      }),
    ];
    const commands = codingCommands(() => sessions);
    const screen = view({
      group,
      chat: null,
      bot: undefined,
      conversationId: "g1",
      messages: [root1],
      commands,
    });
    expect(screen.container.querySelector(".coding-summary")).toBeNull();
    await waitFor(() =>
      expect(screen.getByRole("button", { name: "More actions for Launch" })).toBeTruthy(),
    );

    // Switch Group to Board view via More menu.
    flush(() => fireEvent.click(screen.getByRole("button", { name: "More actions for Launch" })));
    const boardAction = await waitFor(() =>
      element<HTMLButtonElement>(screen.baseElement, '[data-group-action="board"]'),
    );
    flush(() => fireEvent.click(boardAction));
    await waitFor(() => expect(screen.container.querySelector("#group-board-panel")).toBeTruthy());

    // Open directory from the Group options while in Board view -> open Checkout fix.
    flush(() => fireEvent.click(screen.getByRole("button", { name: "More actions for Launch" })));
    const codingEntry = await waitFor(() =>
      element<HTMLButtonElement>(screen.baseElement, '[data-phone-action="coding"]'),
    );
    expect(codingEntry.textContent).toContain("2 running");
    fireEvent.click(codingEntry);
    const dir = await waitFor(() => {
      const found = document.body.querySelector<HTMLElement>('[role="dialog"]');
      if (!found) throw new Error("expected directory dialog");
      return found;
    });
    const rows = [...dir.querySelectorAll<HTMLButtonElement>("[data-coding-key]")];
    const checkoutRow = rows.find((r) => r.textContent?.includes("Checkout fix"));
    if (!checkoutRow) throw new Error("expected Checkout fix row");
    fireEvent.click(checkoutRow);
    await waitFor(() => expect(document.body.textContent).toContain("Please fix the layout."));

    // Late agent_session_id arrives for s1, re-rooting its entry key; Switch picker
    // must still mark Checkout fix as aria-current="true".
    const [firstSession, secondSession] = sessions;
    if (!firstSession || !secondSession) throw new Error("expected two sessions");
    sessions = [{ ...firstSession, agent_session_id: "late-as-1" }, secondSession];
    wake(commands);
    const switchBtn = [...document.body.querySelectorAll<HTMLButtonElement>("button")].find((b) =>
      b.textContent?.includes("Switch conversation"),
    );
    if (!switchBtn) throw new Error("expected Switch conversation button");
    fireEvent.click(switchBtn);
    const picker = await waitFor(() => {
      const all = [...document.body.querySelectorAll<HTMLElement>('[role="dialog"]')];
      if (all.length < 3) throw new Error("no switch picker");
      return all[all.length - 1]!;
    });
    const current = picker.querySelector<HTMLButtonElement>(
      '[data-coding-key][aria-current="true"]',
    );
    expect(current?.textContent).toContain("Checkout fix");
    const pickerClose = picker.querySelector<HTMLButtonElement>('button[aria-label="Close"]');
    if (!pickerClose) throw new Error("expected picker close button");
    fireEvent.click(pickerClose);
    await waitFor(() => expect(document.body.querySelectorAll('[role="dialog"]')).toHaveLength(2));

    // Clicking Back to message switches Group out of Board view back into stream
    // and focuses m1.
    const returnBtn = [...document.body.querySelectorAll<HTMLButtonElement>("button")].find((b) =>
      b.textContent?.includes("Back to message"),
    );
    if (!returnBtn) throw new Error("expected Back to message button");
    flush(() => fireEvent.click(returnBtn));
    await waitFor(() => expect(document.body.querySelectorAll('[role="dialog"]')).toHaveLength(0));
    await waitFor(() => expect(screen.container.querySelector("#group-board-panel")).toBeNull());
    await waitFor(() => expect(screen.getByText("Back at the original message")).toBeTruthy());
    expect(document.activeElement).toBe(
      screen.container.querySelector('article[data-message="m1"]'),
    );
  });

  it("omits source_chat when tracking a message from an unavailable 1:1 Chat while keeping file_ids", async () => {
    const targetGroup: Group = {
      id: "g1",
      name: "Launch",
      owner: "u1",
      created: AT,
      members: [
        { member: { kind: "user", id: "u1" }, role: "owner" },
        { member: { kind: "bot", id: "b1" }, role: "post" },
      ],
    } as unknown as Group;
    const command = vi.fn(async (name: string, _args?: unknown) => {
      if (name === "task_create") return { task: "t-1", message: "m-root", state: "draft" };
      return [];
    });
    const commands = { command } as unknown as Commands;
    const msgWithFile: Message = {
      ...message("Ship the updated checklist", "user", AT, "m-src"),
      file: "f-1",
    };

    const screen = view({
      conversationId: "c1",
      chat: {
        id: "c1",
        bot: "b1",
        owner: "u1",
        status: "idle",
        active_run: null,
        plan: null,
        bot_usable: false,
      },
      groups: [targetGroup],
      bots: [bot],
      messages: [msgWithFile],
      files: { "f-1": fileOf({ id: "f-1", name: "checklist.png", media_type: "image/png" }) },
      commands,
    });

    const bubbleText = screen.getByText("Ship the updated checklist");
    flush(() =>
      bubbleText.dispatchEvent(
        new MouseEvent("contextmenu", {
          bubbles: true,
          cancelable: true,
          button: 2,
          clientX: 30,
          clientY: 40,
        }),
      ),
    );
    const trackItem = await waitFor(() => {
      const found = document.body.querySelector<HTMLButtonElement>(
        '[data-message-menu-action="promote"]',
      );
      if (!found) throw new Error("expected promote menu item");
      return found;
    });
    flush(() => fireEvent.click(trackItem));

    const destinationSelect = await waitFor(() => {
      const found = document.body.querySelector<HTMLSelectElement>('select[name="task_board"]');
      if (!found) throw new Error("expected destination select");
      return found;
    });
    flush(() => fireEvent.change(destinationSelect, { target: { value: "g1" } }));

    const saveBtn = await waitFor(() => {
      const found = [...document.body.querySelectorAll<HTMLButtonElement>("button")].find(
        (button) => button.getAttribute("type") === "submit" && !button.disabled,
      );
      if (!found) throw new Error("expected enabled create task submit button");
      return found;
    });
    flush(() => fireEvent.click(saveBtn));

    await waitFor(() => expect(command).toHaveBeenCalledWith("task_create", expect.any(Object)));
    const createCall = command.mock.calls.find(([name]) => name === "task_create");
    expect(createCall?.[1]).toMatchObject({
      group: "g1",
      file_ids: ["f-1"],
    });
    expect(createCall?.[1]).not.toHaveProperty("source_chat");
  });

  it("closes a blocking Group overlay before opening a threadRequest and clears the request only once opened", async () => {
    const group: Group = {
      id: "g1",
      name: "Launch",
      owner: "u1",
      created: AT,
      members: [
        { member: { kind: "user", id: "u1" }, role: "owner" },
        { member: { kind: "bot", id: "b1" }, role: "post" },
      ],
    } as unknown as Group;
    const root1 = message("Ship checkout", "user", AT, "m1");
    const command = vi.fn(async (name: string) => {
      if (name === "group_threads_list") return [];
      if (name === "task_list") return [];
      if (name === "group_thread_read") {
        return { root: root1, replies: [], status: "idle", active_run: null, plan: null };
      }
      if (name === "group_canvas_read") {
        return { content: "# Notes", version: 1, updated: AT, updated_by: "u1" };
      }
      return [];
    });
    const commands = { command } as unknown as Commands;
    const [threadRequest, setThreadRequest] = createSignal<{
      group: string;
      thread: string;
      request: number;
    } | null>(null);
    const onClearThreadRequest = vi.fn(() => setThreadRequest(null));

    const screen = view({
      conversationId: "g1",
      group,
      chat: null,
      bot: undefined,
      bots: [bot],
      messages: [root1],
      commands,
      threadRequest,
      onClearThreadRequest,
    });

    // Open the blocking Canvas overlay first via the header Canvas button.
    flush(() => fireEvent.click(screen.getByRole("button", { name: t("group.view.canvas") })));
    await waitFor(() => expect(document.body.querySelector('[role="dialog"]')).toBeTruthy());

    // Issue a threadRequest while Canvas is open: Canvas closes first, then Thread opens.
    flush(() => setThreadRequest({ group: "g1", thread: "m1", request: 1 }));

    await waitFor(() =>
      expect(screen.getByRole("combobox", { name: "Reply in this Thread" })).toBeTruthy(),
    );
    expect(document.body.querySelector('[role="dialog"]')).toBeNull();
    expect(onClearThreadRequest).toHaveBeenCalledTimes(1);
  });

  it("refreshes embedded Task Status Cards once per taskEvents burst through task_status_refresh", async () => {
    vi.useFakeTimers();
    try {
      const command = vi.fn(async (name: string, _args?: unknown) => {
        if (name === "task_status_refresh") {
          return {
            items: [
              {
                kind: "task",
                task: "t-live",
                group: "g1",
                thread: "m-root",
                title: "Live title",
                group_name: "Launch",
                group_bot_count: 1,
                state: "completed",
                activity: "idle",
                assignee_id: "b1",
                assignee_name: "Ada",
              },
            ],
          };
        }
        return {};
      });
      const commands = { command } as unknown as Commands;
      const taskRefMessage: Message = {
        ...message("", "bot", AT, "m-card"),
        card: {
          kind: "task_ref",
          input: {
            task: "t-live",
            group: "g1",
            thread: "m-root",
            title: "Initial title",
            state: "draft",
          },
        },
        task_status: {
          hidden: false,
          items: [
            {
              kind: "task",
              task: "t-live",
              group: "g1",
              thread: "m-root",
              title: "Initial title",
              group_name: "Launch",
              group_bot_count: 1,
              state: "draft",
              activity: "idle",
            },
          ],
        },
      };
      const [taskEvents, setTaskEvents] = createSignal(3);

      const screen = view({
        conversationId: "c1",
        messages: [taskRefMessage],
        commands,
        taskEvents,
      });

      // Mounting with pre-existing taskEvents > 0 and hydrated cards must not
      // trigger N+1 task_show calls.
      await vi.advanceTimersByTimeAsync(100);
      expect(command).not.toHaveBeenCalledWith("task_status_refresh", expect.anything());
      expect(screen.getByText("Initial title")).toBeTruthy();

      // A rapid burst of taskEvents advances coalesces into a single batch call.
      flush(() => setTaskEvents(4));
      flush(() => setTaskEvents(5));
      flush(() => setTaskEvents(6));
      await vi.advanceTimersByTimeAsync(100);

      const refreshCalls = command.mock.calls.filter(([name]) => name === "task_status_refresh");
      expect(refreshCalls).toHaveLength(1);
      expect(refreshCalls[0]?.[1]).toEqual({ tasks: ["t-live"] });
      await waitFor(() => expect(screen.getByText("Live title")).toBeTruthy());
    } finally {
      vi.useRealTimers();
    }
  });
  it("chunks task_status_refresh targets into bounded 40-target batches", async () => {
    vi.useFakeTimers();
    try {
      const command = vi.fn(async (name: string, _args?: unknown) => {
        if (name === "task_status_refresh") return { items: [] };
        return {};
      });
      const commands = { command } as unknown as Commands;
      const refs: Message[] = Array.from({ length: 41 }, (_, index) => {
        const id = `0190a5b0-0000-7000-8000-${String(index + 1).padStart(12, "0")}`;
        return {
          ...message("", "bot", AT, `m-card-${index}`),
          card: {
            kind: "task_ref",
            input: {
              task: id,
              group: "g1",
              thread: "m-root",
              title: `Task ${index}`,
              state: "draft",
            },
          },
        };
      });
      const [taskEvents, setTaskEvents] = createSignal(1);
      view({
        conversationId: "c1",
        messages: refs,
        commands,
        taskEvents,
      });
      await vi.advanceTimersByTimeAsync(100);
      const initialCalls = command.mock.calls
        .filter(([name]) => name === "task_status_refresh")
        .map(([, args]) => args as { tasks?: string[] });
      expect(initialCalls).toHaveLength(2);
      expect(initialCalls[0]?.tasks).toHaveLength(40);
      expect(initialCalls[1]?.tasks).toHaveLength(1);
      command.mockClear();
      flush(() => setTaskEvents(2));
      await vi.advanceTimersByTimeAsync(100);
      const calls = command.mock.calls
        .filter(([name]) => name === "task_status_refresh")
        .map(([, args]) => args as { tasks?: string[] });
      expect(calls).toHaveLength(2);
      expect(calls[0]?.tasks).toHaveLength(40);
      expect(calls[1]?.tasks).toHaveLength(1);
    } finally {
      vi.useRealTimers();
    }
  });

  it("refreshes a newly arrived live task_list card and hides raw snapshot rows until hydrated", async () => {
    vi.useFakeTimers();
    try {
      const liveTask = "0190a5b0-0000-7000-8000-000000000021";
      const liveGroup = "0190a5b0-0000-7000-8000-000000000022";
      const liveThread = "0190a5b0-0000-7000-8000-000000000023";
      const command = vi.fn(async (name: string, _args?: unknown) => {
        if (name === "task_status_refresh") {
          return {
            items: [
              {
                kind: "task",
                task: liveTask,
                group: liveGroup,
                thread: liveThread,
                title: "Live title",
                group_name: "Launch",
                group_bot_count: 1,
                state: "in_progress",
                activity: "idle",
              },
            ],
          };
        }
        return {};
      });
      const commands = { command } as unknown as Commands;
      const [messages, setMessages] = createSignal<Message[]>([message("", "user", AT, "m-root")]);
      const [taskEvents] = createSignal(0);
      const screen = view({
        conversationId: "c1",
        messages,
        commands,
        taskEvents,
      });
      const liveList: Message = {
        ...message("", "bot", AT, "m-live"),
        card: {
          kind: "task_list",
          input: {
            title: "Live plan",
            items: [
              {
                kind: "task",
                task: liveTask,
                group: liveGroup,
                thread: liveThread,
                title: "Raw title",
                state: "in_progress",
              },
            ],
            preserve_order: true,
          },
        },
      };
      flush(() => setMessages((current) => [...current, liveList]));
      // Before hydration arrives the live list card is fail-closed hidden.
      expect(screen.queryByText("Raw title")).toBeNull();
      await vi.advanceTimersByTimeAsync(100);
      const calls = command.mock.calls.filter(([name]) => name === "task_status_refresh");
      expect(calls).toHaveLength(1);
      expect(calls[0]?.[1]).toEqual({ tasks: [liveTask] });
      await waitFor(() => expect(screen.getByText("Live title")).toBeTruthy());
    } finally {
      vi.useRealTimers();
    }
  });
  it("offers a Reload action on the error banner for sync or unloaded errors and reports offline failure", async () => {
    const reload = vi.fn<() => Promise<boolean>>().mockResolvedValueOnce(false);
    const stuck = view({
      conversationLoaded: false,
      syncError: true,
      error: "The Space could not complete this request.",
      onReloadApp: reload,
    });

    const banner = stuck.getByRole("alert");
    expect(banner.textContent).toContain("The Space could not complete this request.");
    const retry = stuck.getByRole("button", { name: "Reload" });

    fireEvent.click(retry);
    await waitFor(() => {
      expect(reload).toHaveBeenCalledTimes(1);
      expect(banner.textContent).toContain("The reload did not finish. Try again.");
    });
    stuck.unmount();

    // A loaded conversation without syncError keeps a plain error banner with no page-reload button.
    const transient = view({
      conversationLoaded: true,
      syncError: false,
      error: "That action was refused.",
      onReloadApp: reload,
    });
    expect(transient.getByRole("alert").textContent).toContain("That action was refused.");
    expect(transient.queryByRole("button", { name: "Reload" })).toBeNull();
    transient.unmount();

    // A workspace read failure keeps its dedicated Retry action rather than switching to Reload.
    const retryWorkspace = vi.fn();
    const readFailed = view({
      conversationLoaded: false,
      readFailed: true,
      syncError: true,
      error: "This refresh did not finish.",
      onRetryWorkspace: retryWorkspace,
      onReloadApp: reload,
    });
    const retryBtn = readFailed.getByRole("button", { name: "Try again" });
    fireEvent.click(retryBtn);
    expect(retryWorkspace).toHaveBeenCalledTimes(1);
    expect(readFailed.queryByRole("button", { name: "Reload" })).toBeNull();
  });

  it("keeps root and Thread-internal Runs out of the quiet Group main stream", () => {
    const group: Group = {
      id: "g1",
      name: "Team",
      owner: "u1",
      created: AT,
      members: [
        { member: { kind: "user", id: "u1" }, role: "owner" },
        { member: { kind: "bot", id: "b1" }, role: "post" },
      ],
      status: "working",
      active_runs: [
        { run: "r-root", bot: "b1", thread_id: "m1", status: "running" },
        { run: "r-thread-followup", bot: "b1", thread_id: "m1", status: "running" },
      ],
    } as unknown as Group;
    const rootMessage: Message = {
      ...message("Start review", "user", AT, "m1"),
      run: null,
      runs: ["r-root"],
    };
    const screen = view({
      group,
      chat: null,
      bot: undefined,
      bots: [{ id: "b1", name: "Scout", owner: "u1" } as unknown as Bot],
      conversationId: "g1",
      messages: [rootMessage],
      activities: [
        {
          run: "r-root",
          bot: "b1",
          step: 2,
          actions: [
            {
              action: "a-root",
              step: 1,
              tool: "shell",
              status: "succeeded",
              summary: "Root check",
              error: null,
              image: null,
            },
          ],
          plan: [],
          files: [],
          error: null,
          usage: null,
        },
        {
          run: "r-thread-followup",
          bot: "b1",
          step: 36,
          actions: [
            {
              action: "a-thread",
              step: 36,
              tool: "shell",
              status: "succeeded",
              summary: "Thread work",
              error: null,
              image: null,
            },
          ],
          plan: [],
          files: [],
          error: null,
          usage: null,
        },
      ],
    });

    // The Group main stream carries no Activity card for either Run.
    expect(screen.queryByRole("button", { name: /Root check/ })).toBeNull();
    expect(screen.queryByText(/Step 36/)).toBeNull();
    expect(screen.container.querySelector("[data-run]")).toBeNull();
    expect(screen.container.textContent).toContain("Start review");
  });

  it("keeps stamped root and Thread runs out of the quiet Group main stream", () => {
    const group = {
      id: "g1",
      name: "Team",
      owner: "u1",
      status: "working",
      members: [
        { member: { kind: "user", id: "u1" }, role: "owner" },
        { member: { kind: "bot", id: "b1" }, role: "member" },
      ],
      active_runs: [],
    } as unknown as Group;
    const rootMessage: Message = {
      ...message("Start review", "user", AT, "m-root"),
      run: null,
      runs: [],
    };
    const screen = view({
      group,
      chat: null,
      bot: undefined,
      bots: [{ id: "b1", name: "Scout", owner: "u1" } as unknown as Bot],
      conversationId: "g1",
      messages: [rootMessage],
      activities: [
        {
          run: "r-new-root",
          bot: "b1",
          step: 11,
          threadId: "m-root",
          rootRun: true,
          actions: [
            {
              action: "a-root",
              step: 11,
              tool: "shell",
              status: "running",
              summary: "New root work",
              error: null,
              image: null,
            },
          ],
          plan: [],
          files: [],
          error: null,
          usage: null,
        },
        {
          run: "r-thread-live",
          bot: "b1",
          step: 22,
          threadId: "m-root",
          actions: [
            {
              action: "a-live",
              step: 22,
              tool: "shell",
              status: "running",
              summary: "Live thread reply work",
              error: null,
              image: null,
            },
          ],
          plan: [],
          files: [],
          error: null,
          usage: null,
        },
        {
          run: "r-thread-failed",
          bot: "b1",
          step: 33,
          threadId: "m-root",
          failed: true,
          actions: [
            {
              action: "a-failed",
              step: 33,
              tool: "shell",
              status: "failed",
              summary: "Failed thread reply work",
              error: "timeout",
              image: null,
            },
          ],
          plan: [],
          files: [],
          error: "timeout",
          usage: null,
        },
      ],
    });

    expect(screen.container.textContent).not.toContain("Step 11");
    expect(screen.container.textContent).not.toContain("Step 22");
    expect(screen.container.textContent).not.toContain("Step 33");
    expect(screen.container.querySelector("[data-run]")).toBeNull();
    expect(screen.container.textContent).toContain("Start review");
  });
});

describe("ChatView Task Status refresh boundaries", () => {
  const AT = "2026-01-01T09:00:00.000Z";
  const GROUP = "0190a5b0-0000-7000-8000-000000000003";
  const THREAD = "0190a5b0-0000-7000-8000-000000000005";
  const entry = (overrides: Partial<TaskStatusEntryHydration> = {}): TaskStatusEntryHydration => ({
    kind: "task",
    group: "0190a5b0-0000-7000-8000-000000000003",
    thread: "0190a5b0-0000-7000-8000-000000000005",
    title: "Ship login",
    group_name: "Launch",
    group_bot_count: 1,
    state: "in_progress",
    activity: "idle",
    ...overrides,
  });

  it("does not refresh when async initial load or loadEarlier lands hydrated cards", async () => {
    vi.useFakeTimers();
    try {
      const command = vi.fn(async () => ({}));
      const commands = { command } as unknown as Commands;
      const [messages, setMessages] = createSignal<Message[]>([message("", "user", AT, "m-root")]);
      const [taskEvents] = createSignal(0);
      const hydrated = (id: string, task: string, title: string): Message => ({
        ...message("", "bot", AT, id),
        card: {
          kind: "task_ref",
          input: { task, group: "g1", thread: "m-root", title: "Snapshot", state: "ready" },
        },
        task_status: {
          hidden: false,
          items: [entry({ task, title, state: "completed" })],
        },
      });
      const screen = view({ conversationId: "c1", messages, commands, taskEvents });
      flush(() =>
        setMessages((current) => [...current, hydrated("m-ref", "t1", "Hydrated history")]),
      );
      await vi.advanceTimersByTimeAsync(100);
      expect(command).not.toHaveBeenCalledWith("task_status_refresh", expect.anything());
      expect(screen.getByText("Hydrated history")).toBeTruthy();

      flush(() =>
        setMessages((current) => [hydrated("m-earlier", "t2", "Earlier history"), ...current]),
      );
      await vi.advanceTimersByTimeAsync(100);
      expect(command).not.toHaveBeenCalledWith("task_status_refresh", expect.anything());
      expect(screen.getByText("Earlier history")).toBeTruthy();
    } finally {
      vi.useRealTimers();
    }
  });

  it("refreshes a cached unhydrated live task_list when switching back to its conversation", async () => {
    vi.useFakeTimers();
    try {
      const taskId = "0190a5b0-0000-7000-8000-000000000021";
      const command = vi.fn(async (name: string) =>
        name === "task_status_refresh"
          ? { items: [entry({ task: taskId, title: "Hydrated title" })] }
          : {},
      );
      const commands = { command } as unknown as Commands;
      const liveList: Message = {
        ...message("", "bot", AT, "m-live"),
        card: {
          kind: "task_list",
          input: {
            title: "Live plan",
            items: [
              {
                kind: "task",
                task: taskId,
                group: "0190a5b0-0000-7000-8000-000000000003",
                thread: "0190a5b0-0000-7000-8000-000000000005",
                title: "Raw title",
                state: "in_progress",
              },
            ],
            preserve_order: true,
          },
        },
      };
      const [conversationId, setConversationId] = createSignal("c1");
      const [taskEvents] = createSignal(0);
      const screen = view({
        conversationId,
        messages: () => (conversationId() === "c1" ? [liveList] : []),
        commands,
        taskEvents,
      });
      await vi.advanceTimersByTimeAsync(100);
      expect(command).toHaveBeenCalledWith("task_status_refresh", { tasks: [taskId] });
      command.mockClear();

      flush(() => setConversationId("c2"));
      await vi.advanceTimersByTimeAsync(100);
      expect(command).not.toHaveBeenCalledWith("task_status_refresh", expect.anything());

      flush(() => setConversationId("c1"));
      await vi.advanceTimersByTimeAsync(100);
      expect(command).toHaveBeenCalledWith("task_status_refresh", { tasks: [taskId] });
      await waitFor(() => expect(screen.getByText("Hydrated title")).toBeTruthy());
    } finally {
      vi.useRealTimers();
    }
  });

  it("refreshes an unhydrated live task_list on first mount", async () => {
    vi.useFakeTimers();
    try {
      const taskId = "0190a5b0-0000-7000-8000-000000000022";
      const command = vi.fn(async (name: string) =>
        name === "task_status_refresh"
          ? { items: [entry({ task: taskId, title: "Hydrated on mount" })] }
          : {},
      );
      const commands = { command } as unknown as Commands;
      const liveList: Message = {
        ...message("", "bot", AT, "m-live-mount"),
        card: {
          kind: "task_list",
          input: {
            title: "Mounted plan",
            items: [
              {
                kind: "task",
                task: taskId,
                group: "0190a5b0-0000-7000-8000-000000000003",
                thread: "0190a5b0-0000-7000-8000-000000000005",
                title: "Raw title",
                state: "in_progress",
              },
            ],
            preserve_order: true,
          },
        },
      };
      const screen = view({
        conversationId: "c1",
        messages: [liveList],
        commands,
        taskEvents: 0,
      });
      await vi.advanceTimersByTimeAsync(100);
      expect(command).toHaveBeenCalledWith("task_status_refresh", { tasks: [taskId] });
      await waitFor(() => expect(screen.getByText("Hydrated on mount")).toBeTruthy());
    } finally {
      vi.useRealTimers();
    }
  });

  it("refreshes an unhydrated task_detail card and hides it when the refresh omits the task", async () => {
    vi.useFakeTimers();
    try {
      const taskId = "0190a5b0-0000-7000-8000-000000000023";
      let include = true;
      const command = vi.fn(async (name: string) =>
        name === "task_status_refresh"
          ? {
              items: include
                ? [
                    entry({
                      task: taskId,
                      title: "Hydrated detail",
                      group: GROUP,
                      thread: THREAD,
                      state: "completed",
                    }),
                  ]
                : [],
            }
          : {},
      );
      const commands = { command } as unknown as Commands;
      const detail: Message = {
        ...message("", "bot", AT, "m-detail"),
        card: {
          kind: "task_detail",
          input: {
            task: taskId,
            group: GROUP,
            thread: THREAD,
            state: "in_progress",
            completed: [{ text: "One" }, { text: "Two" }],
            next_steps: [],
          },
        },
      };
      const [taskEvents, setTaskEvents] = createSignal(0);
      const screen = view({
        conversationId: "c1",
        messages: [detail],
        commands,
        taskEvents,
      });
      await vi.advanceTimersByTimeAsync(100);
      expect(command).toHaveBeenCalledWith("task_status_refresh", { tasks: [taskId] });
      await waitFor(() => expect(screen.getByText("Hydrated detail")).toBeTruthy());
      command.mockClear();

      include = false;
      flush(() => setTaskEvents(1));
      await vi.advanceTimersByTimeAsync(100);
      expect(command).toHaveBeenCalledWith("task_status_refresh", { tasks: [taskId] });
      await waitFor(() => expect(screen.container.querySelector("[data-task-status]")).toBeNull());
    } finally {
      vi.useRealTimers();
    }
  });

  it("chunks more than 40 thread targets into bounded task_status_refresh batches", async () => {
    vi.useFakeTimers();
    try {
      const command = vi.fn(async (name: string, _args?: unknown) =>
        name === "task_status_refresh" ? { items: [] } : {},
      );
      const commands = { command } as unknown as Commands;
      const lists: Message[] = Array.from({ length: 41 }, (_, index) => {
        const thread = `0190a5b0-0000-7000-8000-${String(index + 1).padStart(12, "0")}`;
        return {
          ...message("", "bot", AT, `m-list-${index}`),
          card: {
            kind: "task_list",
            input: {
              title: `List ${index}`,
              items: [{ kind: "thread", group: GROUP, thread, title: `Thread ${index}` }],
              preserve_order: true,
            },
          },
        };
      });
      const [taskEvents, setTaskEvents] = createSignal(1);
      view({ conversationId: "c1", messages: lists, commands, taskEvents });
      await vi.advanceTimersByTimeAsync(100);
      const initialCalls = command.mock.calls
        .filter(([name]) => name === "task_status_refresh")
        .map(([, args]) => args as { threads?: unknown[] });
      expect(initialCalls).toHaveLength(2);
      expect(initialCalls[0]?.threads).toHaveLength(40);
      expect(initialCalls[1]?.threads).toHaveLength(1);
      command.mockClear();
      flush(() => setTaskEvents(2));
      await vi.advanceTimersByTimeAsync(100);
      const calls = command.mock.calls
        .filter(([name]) => name === "task_status_refresh")
        .map(([, args]) => args as { threads?: unknown[] });
      expect(calls).toHaveLength(2);
      expect(calls[0]?.threads).toHaveLength(40);
      expect(calls[1]?.threads).toHaveLength(1);
    } finally {
      vi.useRealTimers();
    }
  });

  it("prunes revoked list entries and hides a fully revoked card", async () => {
    vi.useFakeTimers();
    try {
      const taskA = "0190a5b0-0000-7000-8000-000000000031";
      const taskB = "0190a5b0-0000-7000-8000-000000000032";
      const threadA = "0190a5b0-0000-7000-8000-000000000033";
      const threadB = "0190a5b0-0000-7000-8000-000000000034";
      let round = 0;
      const command = vi.fn(async (name: string) => {
        if (name !== "task_status_refresh") return {};
        round += 1;
        if (round === 1) {
          return {
            items: [
              entry({ task: taskA, thread: threadA, title: "Task A live" }),
              entry({ task: taskB, thread: threadB, title: "Task B live" }),
            ],
          };
        }
        if (round === 2) {
          return {
            items: [entry({ task: taskA, thread: threadA, title: "Task A live" })],
          };
        }
        return { items: [] };
      });
      const commands = { command } as unknown as Commands;
      const list: Message = {
        ...message("", "bot", AT, "m-live"),
        card: {
          kind: "task_list",
          input: {
            title: "Plan",
            items: [
              {
                kind: "task",
                task: taskA,
                group: GROUP,
                thread: threadA,
                title: "A",
                state: "in_progress",
              },
              {
                kind: "task",
                task: taskB,
                group: GROUP,
                thread: threadB,
                title: "B",
                state: "in_progress",
              },
            ],
            preserve_order: true,
          },
        },
      };
      const [taskEvents, setTaskEvents] = createSignal(1);
      const screen = view({ conversationId: "c1", messages: [list], commands, taskEvents });
      await vi.advanceTimersByTimeAsync(100);
      await waitFor(() => expect(screen.getByText("Task A live")).toBeTruthy());
      expect(screen.getByText("Task B live")).toBeTruthy();

      flush(() => setTaskEvents(2));
      await vi.advanceTimersByTimeAsync(100);
      await waitFor(() => expect(screen.queryByText("Task B live")).toBeNull());
      expect(screen.getByText("Task A live")).toBeTruthy();

      flush(() => setTaskEvents(3));
      await vi.advanceTimersByTimeAsync(100);
      await waitFor(() => expect(screen.queryByText("Task A live")).toBeNull());
      expect(screen.queryByRole("heading", { name: "Plan" })).toBeNull();
    } finally {
      vi.useRealTimers();
    }
  });

  it("ignores a stale refresh response after a newer refresh starts", async () => {
    vi.useFakeTimers();
    try {
      const taskId = "0190a5b0-0000-7000-8000-000000000041";
      const resolvers: Array<(value: unknown) => void> = [];
      const command = vi.fn((name: string) => {
        if (name !== "task_status_refresh") return Promise.resolve({});
        return new Promise((resolve) => resolvers.push(resolve));
      });
      const commands = { command } as unknown as Commands;
      const list: Message = {
        ...message("", "bot", AT, "m-live"),
        card: {
          kind: "task_list",
          input: {
            title: "Plan",
            items: [
              {
                kind: "task",
                task: taskId,
                group: GROUP,
                thread: THREAD,
                title: "A",
                state: "in_progress",
              },
            ],
            preserve_order: true,
          },
        },
      };
      const [taskEvents, setTaskEvents] = createSignal(1);
      const screen = view({ conversationId: "c1", messages: [list], commands, taskEvents });
      await vi.advanceTimersByTimeAsync(100);
      flush(() => setTaskEvents(2));
      await vi.advanceTimersByTimeAsync(100);
      flush(() => setTaskEvents(3));
      await vi.advanceTimersByTimeAsync(100);
      expect(resolvers).toHaveLength(3);

      resolvers[2]?.({
        items: [entry({ task: taskId, thread: THREAD, title: "New title" })],
      });
      await waitFor(() => expect(screen.getByText("New title")).toBeTruthy());
      resolvers[0]?.({
        items: [entry({ task: taskId, thread: THREAD, title: "Stale title" })],
      });
      await Promise.resolve();
      await Promise.resolve();
      expect(screen.queryByText("Stale title")).toBeNull();
      expect(screen.getByText("New title")).toBeTruthy();
    } finally {
      vi.useRealTimers();
    }
  });

  it("renders no empty card host for a hidden task_list in a 1:1 Chat", async () => {
    vi.useFakeTimers();
    try {
      const command = vi.fn(async () => ({}));
      const commands = { command } as unknown as Commands;
      const hidden: Message = {
        ...message("Reply text", "bot", AT, "m-reply"),
        card: {
          kind: "task_list",
          input: {
            title: "Hidden",
            items: [
              {
                kind: "task",
                task: "0190a5b0-0000-7000-8000-000000000001",
                group: GROUP,
                thread: THREAD,
                title: "Raw",
                state: "ready",
              },
            ],
            preserve_order: true,
          },
        },
      };
      const screen = view({ conversationId: "c1", messages: [hidden], commands });
      await vi.advanceTimersByTimeAsync(100);
      expect(screen.getByText("Reply text")).toBeTruthy();
      expect(screen.queryByText("Raw")).toBeNull();
      expect(screen.container.querySelector('[data-dm-last-block="card"]')).toBeNull();
      expect(screen.container.querySelector('[data-dm-last-block="bubble"]')).toBeTruthy();
    } finally {
      vi.useRealTimers();
    }
  });

  it("filters a bare hidden task_list row from the stream", async () => {
    vi.useFakeTimers();
    try {
      const hidden: Message = {
        ...message("", "bot", AT, "m-bare-hidden"),
        task_status: { hidden: true, items: [] },
        card: {
          kind: "task_list",
          input: {
            title: "Hidden plan",
            items: [
              {
                kind: "task",
                task: "0190a5b0-0000-7000-8000-000000000001",
                group: GROUP,
                thread: THREAD,
                title: "Raw item",
                state: "ready",
              },
            ],
            preserve_order: true,
          },
        },
      };
      const screen = view({
        conversationId: "c1",
        messages: [hidden],
        commands: { command: vi.fn(async () => ({})) } as unknown as Commands,
      });
      await vi.advanceTimersByTimeAsync(100);
      expect(screen.queryByText("Hidden plan")).toBeNull();
      expect(screen.queryByText("Raw item")).toBeNull();
      expect(screen.container.querySelector('article[data-message="m-bare-hidden"]')).toBeNull();
    } finally {
      vi.useRealTimers();
    }
  });

  it("filters a bare task_list row after a live refresh revokes every entry", async () => {
    vi.useFakeTimers();
    try {
      const taskId = "0190a5b0-0000-7000-8000-000000000051";
      let round = 0;
      const command = vi.fn(async (name: string) => {
        if (name !== "task_status_refresh") return {};
        round += 1;
        return round === 1
          ? { items: [entry({ task: taskId, thread: THREAD, title: "Visible title" })] }
          : { items: [] };
      });
      const list: Message = {
        ...message("", "bot", AT, "m-bare-revoked"),
        card: {
          kind: "task_list",
          input: {
            title: "Plan",
            items: [
              {
                kind: "task",
                task: taskId,
                group: GROUP,
                thread: THREAD,
                title: "Raw title",
                state: "in_progress",
              },
            ],
            preserve_order: true,
          },
        },
      };
      const [taskEvents, setTaskEvents] = createSignal(1);
      const screen = view({
        conversationId: "c1",
        messages: [list],
        commands: { command } as unknown as Commands,
        taskEvents,
      });
      await vi.advanceTimersByTimeAsync(100);
      await waitFor(() => expect(screen.getByText("Visible title")).toBeTruthy());
      expect(screen.container.querySelector('article[data-message="m-bare-revoked"]')).toBeTruthy();

      flush(() => setTaskEvents(2));
      await vi.advanceTimersByTimeAsync(100);
      await waitFor(() =>
        expect(screen.container.querySelector('article[data-message="m-bare-revoked"]')).toBeNull(),
      );
    } finally {
      vi.useRealTimers();
    }
  });

  it("keeps a hidden task_list row that still carries created Bot results", async () => {
    vi.useFakeTimers();
    try {
      const createdBot = { ...bot, id: "b2", name: "Researcher" };
      const withBot: Message = {
        ...message("", "bot", AT, "m-hidden-with-bot"),
        task_status: { hidden: true, items: [] },
        run_summary: {
          run: "r1",
          action_count: 1,
          has_reasoning: false,
          has_details: true,
          created_bots: [{ bot: "b2", instructions_failed: false }],
        },
        card: {
          kind: "task_list",
          input: {
            title: "Hidden plan",
            items: [
              {
                kind: "task",
                task: "0190a5b0-0000-7000-8000-000000000052",
                group: GROUP,
                thread: THREAD,
                title: "Raw item",
                state: "ready",
              },
            ],
            preserve_order: true,
          },
        },
      };
      const screen = view({
        conversationId: "c1",
        messages: [withBot],
        bots: [bot, createdBot],
        onCreatedBot: vi.fn(),
        commands: { command: vi.fn(async () => ({})) } as unknown as Commands,
      });
      await vi.advanceTimersByTimeAsync(100);
      expect(
        screen.container.querySelector('article[data-message="m-hidden-with-bot"]'),
      ).toBeTruthy();
      expect(screen.getByRole("button", { name: /Researcher/ })).toBeTruthy();
    } finally {
      vi.useRealTimers();
    }
  });
});
