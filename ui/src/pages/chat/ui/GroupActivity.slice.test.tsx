// Slice tests for Group Run activities, observer coarse state, opened activity
// lifecycle, Group Approvals (actionable, spectator, one-time, lasting), and
// the Group wide Subagent panel — mounted directly on `ChatPage` + `createFakeSpace()`.
import { cleanup, fireEvent, render, screen, waitFor, within } from "@solidjs/testing-library";
import { createSignal, createStore, flush, Show } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import { createRecordFeed } from "@/app/model/record";
import type {
  Account,
  Approval,
  Author,
  Commands,
  Computer,
  Group,
  Message,
  Model,
  Provider,
  RecordEvent,
} from "@/shared/api";
import { attentionId, projectAttentionGroups } from "@/shared/lib/domain";
import { forgetShortcutLayers } from "@/shared/lib/interaction";
import { stubMatchMedia } from "@/test/browserEnv";
import { createFakeSpace, type FakeSpace, runListItem, runTraceResult } from "@/test/fakeSpace";
import { createChatRuntime } from "../model/runtime";
import { type ChatState, emptyChatState } from "../model/store";
import type { ChatPageDeps, ChatShellPorts } from "../model/surface";
import ChatPage from "./ChatPage";
import RunDetailsView from "./RunDetailsView";

const disposers: (() => void)[] = [];

afterEach(async () => {
  cleanup();
  for (const dispose of disposers.splice(0)) dispose();
  for (let turn = 0; turn < 3; turn += 1) {
    await new Promise<void>((resolve) => setImmediate(resolve));
  }
  forgetShortcutLayers();
  document.body.replaceChildren();
  localStorage.clear();
  history.replaceState(null, "", "/");
  vi.useRealTimers();
  vi.restoreAllMocks();
});

function groupFixture(): Group {
  return {
    id: "g1",
    owner: "u1",
    name: "Launch",
    created: "2026-01-01T00:00:00.000Z",
    members: [
      { member: { kind: "user", id: "u1" }, role: "manage" },
      { member: { kind: "user", id: "u3" }, role: "read" },
      { member: { kind: "bot", id: "b1" }, added_by: "u1", role: "post", subscription: "mentions" },
      { member: { kind: "bot", id: "b2" }, added_by: "u1", role: "post", subscription: "mentions" },
    ],
    status: "idle",
    active_runs: [],
  };
}

function groupMessage(
  id: string,
  text: string,
  author: "user" | "bot",
  member: string,
  at = "2026-01-01T09:00:00.000Z",
): Message {
  return {
    id,
    chat: "g1",
    author: { kind: author, id: member },
    acting: author === "bot" ? "u1" : null,
    text,
    at,
    seq: id,
    run: null,
    runs: [],
    mentions: [],
    all_bots: false,
    file: null,
  };
}

async function drain() {
  for (let turn = 0; turn < 4; turn += 1) await Promise.resolve();
}

interface ActivitySliceOptions {
  group?: Group;
  messages?: Message[];
  width?: number;
  setup?: (space: FakeSpace) => void;
}

async function mountGroupActivity(options: ActivitySliceOptions = {}) {
  const fake = createFakeSpace();
  const { space } = fake;
  const primaryGroup = options.group ?? groupFixture();
  space.extraBots = [
    space.otherBot,
    ...space.extraBots.filter((bot) => bot.id !== space.otherBot.id),
  ];
  space.groups = [primaryGroup];
  space.groupMessages = options.messages ?? [];
  options.setup?.(space);

  const width = options.width ?? 1024;
  const viewport = stubMatchMedia({ width, theme: "light" });
  const commands = fake.createCommands() as unknown as Commands;
  const [account] = createSignal<Account>(space.account as Account);
  const [providers, setProviders] = createSignal<Provider[]>(space.providers);
  const [models, setModels] = createSignal<Model[]>(space.models);
  const [workspace, setWorkspace] = createSignal<"opening" | "ready" | "failed">("ready");
  const [readFailed, setReadFailed] = createSignal(false);
  const [errorText, setErrorText] = createSignal<string | null>(null);
  const [taskEvents, setTaskEvents] = createSignal(0);
  const [peopleEvents, setPeopleEvents] = createSignal(0);
  const [openRunId, setOpenRunId] = createSignal<string | null>(null);
  const [chatState, setChatState] = createStore<ChatState>(emptyChatState());

  const updateChat = (patch: Partial<ChatState>) => {
    setChatState((draft) => {
      for (const [key, value] of Object.entries(patch)) {
        (draft as unknown as Record<string, unknown>)[key] = value;
      }
    });
  };
  const updateShell = (patch: {
    error?: unknown;
    models?: Model[];
    providers?: Provider[];
    readFailed?: boolean;
    workspace?: "opening" | "ready" | "failed";
  }) => {
    if ("error" in patch) setErrorText(patch.error ? String(patch.error) : null);
    if (patch.models) setModels(patch.models);
    if (patch.providers) setProviders(patch.providers);
    if (patch.readFailed !== undefined) setReadFailed(patch.readFailed);
    if (patch.workspace) setWorkspace(patch.workspace);
  };

  let recordFeed!: ReturnType<typeof createRecordFeed>;
  let runtime!: ReturnType<typeof createChatRuntime>;

  const view = render(() => {
    runtime = createChatRuntime({
      account,
      adoptVaultEntries: () => {},
      chatState,
      commands,
      errorText,
      isMobile: () => false,
      providers,
      readComputers: async () => {
        const computers = (await commands.command("computer_list")) as Computer[];
        updateChat({ computers });
        return computers;
      },
      remember: () => {},
      screenOf: () => ({ chat: chatState.activeGroup?.id ?? chatState.activeChat?.id ?? null }),
      setChatState,
      setLibraryEvents: () => {},
      setPeopleEvents,
      setProviderEvents: () => {},
      setComputerEvents: () => {},
      setTaskEvents,
      setBoardEvents: () => {},
      setBoardContentEvents: () => {},
      isBoardConversation: () => false,
      setView: () => {},
      settingsOpen: () => false,
      searchOpen: () => false,
      updateChat,
      updateSettings: () => {},
      updateShell,
      view: () => "chats",
      record: () => recordFeed,
    });
    recordFeed = createRecordFeed(runtime.recordHooks);

    const deps: ChatPageDeps = {
      runtime,
      chat: chatState,
      setChat: setChatState,
      commands,
      inFlightMode: () => "steer",
      vaultEntries: () => [],
      boards: () => [],
      account,
      attentionGroups: () =>
        projectAttentionGroups({
          entries: runtime.attentionEntries(),
          outcomes: chatState.recentOutcomes,
          boards: [],
          groups: chatState.groups,
          account: account(),
        }),
      taskEvents,
      threadRequest: () => null,
      providerBusy: () => false,
      saveChatBotModel: async () => true,
      previewProvider: async () => ({
        protocol: "openai_responses" as const,
        base_url: "",
        metadata_vendor: null,
        discovery_mode: "discover" as const,
        default_model: null,
        models: [],
      }),
      testProvider: async () => ({ ok: true, status: "ok" as const, latency_ms: 1 }),
    };

    const shell: ChatShellPorts = {
      soloLocal: () => false,
      publicPagesEnabled: () => false,
      templateLinks: {
        statusOf: () => undefined,
        refresh: async () => {},
      },
      session: { account },
      workspace: {
        state: workspace,
        readFailed,
        error: errorText,
        retry: () => {},
        recheck: async () => {},
        models,
        providers,
      },
      frame: {
        chatView: () => true,
        showChat: () => chatState.activeChat !== null || chatState.activeGroup !== null,
        chatSurface: () => true,
      },
      viewport: {
        isMobile: () => false,
        isWide: () => width >= 1200,
      },
      pane: {
        layout: () => ({
          viewport: width,
          roster: 280,
          rosterCollapsed: false,
          panel: width >= 1200 ? 320 : 0,
          panelPlacement: width >= 1200 ? "dock" : "hidden",
          chat: width >= 1200 ? width - 600 : width - 280,
        }),
        setPanelVisible: () => {},
        setRosterCollapsed: () => {},
      },
      overview: {
        open: () => false,
        onOpen: () => {},
        onClose: () => {},
      },
      surfaces: {
        failure: <div />,
        resizer: () => <div />,
      },
      navigate: {
        openBotPanel: () => {},
        onCreatedBot: () => {},
        onCreateBoard: () => {},
        onOpenBoardTask: () => {},
        onOpenRun: (run) => setOpenRunId(run),
        onOpenPlan: () => {},
        onOpenPlugins: () => {},
        onOpenModelsSettings: () => {},
        onOpenPersonalModelsSettings: () => {},
        onOpenApprovalsSettings: () => {},
        onAutomations: () => {},
        onOpenComputers: () => {},
        onOpenAttentionSheet: () => {},
        peopleEvents,
        onOpenAction: () => null,
        onGroupSettings: () => {},
        groupMembersRequest: () => null,
        clearGroupMembersRequest: () => {},
        templateSharePrompt: () => null,
        clearTemplateSharePrompt: () => {},
        onTemplateImported: () => {},
      },
    };

    return (
      <>
        <ChatPage deps={deps} shell={shell} />
        <Show keyed when={openRunId()}>
          {(runId) => (
            <RunDetailsView run={runId} commands={commands} onClose={() => setOpenRunId(null)} />
          )}
        </Show>
      </>
    );
  });

  disposers.push(() => {
    runtime.dispose();
    recordFeed.resetSession();
    viewport.clearListeners();
  });

  await recordFeed.loadWorkspace(false);
  await runtime.refreshComputers();
  await runtime.refreshAttention();
  await recordFeed.startFollowing();
  const waitingEntry = runtime
    .attentionEntries()
    .find(
      (entry) => entry.conversation?.id === primaryGroup.id && entry.kind !== "control_request",
    );
  await runtime.selectGroup(primaryGroup, waitingEntry ? attentionId(waitingEntry) : null);
  await waitFor(() =>
    expect(
      screen.getByRole("button", { name: `Open members of ${primaryGroup.name}` }),
    ).toBeTruthy(),
  );
  await waitFor(() => expect(view.container.querySelector("#group-stream-panel")).toBeTruthy());
  await drain();

  const emit = (kind: string, data: Record<string, unknown>, author?: Author) => {
    space.seq += 1;
    space.handlers?.onEvent?.({
      seq: String(space.seq),
      kind,
      version: 1,
      at: "2026-01-01T00:00:00.000Z",
      author: author ?? { kind: "bot", id: space.bot.id },
      acting: space.account.id,
      data,
    } as unknown as RecordEvent);
  };

  return { view, space, fake, runtime, chatState, emit };
}

describe("Group activity, approvals, and subagent side panel slices", () => {
  it("keeps following a Group Run when a new Message has one target", async () => {
    const started = groupMessage("m1", "first", "user", "u1");
    started.runs = ["r7"];
    started.run = "r7";
    const group: Group = {
      ...groupFixture(),
      status: "working",
      active_runs: [{ run: "r7", bot: "b1", status: "running" }],
    };
    const { view, space, emit } = await mountGroupActivity({ messages: [started], group });
    space.runs.r7 = { status: "running", position: 1 };
    space.statuses.g1 = "working";
    space.activeRuns.g1 = "r7";
    emit("neha.run.started", { chat: "g1", run: "r7", bot: "b1" });

    const runCard = await waitFor(() => {
      const found = view.container.querySelector<HTMLElement>('[data-run="r7"]');
      if (!found) throw new Error("no r7 activity");
      return found;
    });
    expect(runCard.textContent).toContain("Scout");

    const input = screen.getByRole<HTMLTextAreaElement>("combobox");
    flush(() => fireEvent.input(input, { target: { value: "@" } }));
    const listbox = screen.getByRole("listbox", { name: "Mention a member" });
    flush(() => fireEvent.click(within(listbox).getByRole("option", { name: /Quill/ })));
    flush(() => fireEvent.input(input, { target: { value: "@Quill more" } }));
    fireEvent.submit(input.closest("form")!);

    await waitFor(() => expect(space.sent).toHaveLength(1));
    const newRun = Object.keys(space.runs).find((run) => run !== "r7");
    expect(newRun).toBeTruthy();
    emit("neha.run.started", { chat: "g1", run: newRun, bot: "b2" });
    await drain();

    const stillFollowed = view.container.querySelector<HTMLElement>('[data-run="r7"]')!;
    expect(stillFollowed.textContent).toContain("Scout");
    expect(stillFollowed.textContent).toContain("Thinking…");
  });

  it("opens the viewer's actionable Approval first and keeps spectator cards readable", async () => {
    await mountGroupActivity({
      group: { ...groupFixture(), status: "waiting" },
      setup: (space) => {
        space.groupApprovals = [
          {
            approval: "a-1-other",
            conversation: "g1",
            bot: "b1",
            tool: "shell",
            cautions: [],
            waiting_on: "u2",
            decided: null,
            can_answer: false,
          },
          {
            approval: "a-2-mine",
            run: "r1",
            bot: "b2",
            chat: "g1",
            action: "act1",
            step: 1,
            tool: "write_file",
            summary: "write notes",
            reason: "rule",
            rule: null,
            acting: "u1",
          },
        ];
      },
    });
    expect(screen.getByRole("button", { name: "Allow once" })).toBeTruthy();
    flush(() => fireEvent.click(screen.getByRole("button", { name: "Previous approval" })));
    await waitFor(() => expect(document.querySelector('[data-approval="a-1-other"]')).toBeTruthy());
    expect(screen.queryByRole("button", { name: "Allow once" })).toBeNull();
    flush(() => fireEvent.click(screen.getByRole("button", { name: "Next approval" })));
    await waitFor(() => expect(screen.getByRole("button", { name: "Allow once" })).toBeTruthy());
  });

  it("keeps the Computer panel and an empty Group Subagent panel out of a wide Group", async () => {
    const { view } = await mountGroupActivity({ width: 1280 });
    expect(view.container.querySelector("#group-subagents")).toBeNull();
    expect(screen.queryByRole("complementary")).toBeNull();
  });

  it("lists a Group's background Subagents in the wide side panel", async () => {
    const { view } = await mountGroupActivity({
      width: 1280,
      group: {
        ...groupFixture(),
        background: [
          {
            subagent: "s-group",
            title: "Group research",
            status: "running",
            run: "run-group",
          },
        ],
      },
    });
    await waitFor(() =>
      expect(view.container.querySelector("#group-subagents")?.textContent).toContain(
        "Group research",
      ),
    );
  });

  it("shows recent Group Subagents and de-duplicates the active row", async () => {
    const { view } = await mountGroupActivity({
      width: 1280,
      group: {
        ...groupFixture(),
        background: [
          {
            subagent: "s-group",
            title: "Group research",
            status: "running",
            run: "run-group",
          },
        ],
      },
      setup: (space) => {
        space.subagentRows = [
          { subagent: "s-group", title: "Old title", status: "succeeded", runs: 1 },
          { subagent: "s-old", title: "Recent research", status: "succeeded", runs: 1 },
        ];
      },
    });
    const panel = await waitFor(() => {
      const found = view.container.querySelector<HTMLElement>("#group-subagents");
      expect(found?.textContent).toContain("Recent research");
      return found!;
    });
    expect(panel.textContent).toContain("Group research");
    expect(panel.textContent).not.toContain("Old title");
    // Two subagent summary rows: active + recent (de-duplicated on s-group).
    expect(within(panel).getAllByRole("button", { name: /research/i })).toHaveLength(2);
  });

  it("shows a spectator a read-only Group Approval with no private action details", async () => {
    await mountGroupActivity({
      group: { ...groupFixture(), status: "waiting" },
      setup: (space) => {
        space.groupApprovals = [
          {
            approval: "a1",
            conversation: "g1",
            bot: "b1",
            tool: "shell",
            cautions: ["shares_data"],
            waiting_on: "u2",
            decided: null,
            can_answer: false,
          },
        ];
      },
    });
    const card = await waitFor(() => {
      const found = document.querySelector<HTMLElement>('[data-approval="a1"]');
      if (!found) throw new Error("no spectator approval card");
      return found;
    });
    expect(card.textContent).toContain("Scout");
    expect(card.textContent).toContain("Shell command");
    expect(card.textContent).toContain("Waiting for Grace to approve");
    expect(card.textContent).toContain("Sends data externally");
    expect(within(card).queryByRole("button", { name: "Allow once" })).toBeNull();
    expect(card.textContent).not.toContain("Always allow");
    expect(screen.queryByRole("button", { name: "Approval needed" })).toBeNull();
  });

  it("keeps a shared Group's answer one-time", async () => {
    const approval: Approval = {
      approval: "a1",
      run: "r1",
      bot: "b1",
      chat: "g1",
      action: "act1",
      step: 1,
      tool: "shell",
      summary: "printf secret",
      reason: "first_use_local",
      rule: null,
      path_style: "posix",
      lasting_scope: { local_computer: { computer: "c1" } },
      acting: "u1",
    };
    const { space } = await mountGroupActivity({
      group: { ...groupFixture(), status: "waiting" },
      setup: (s) => {
        s.groupApprovals = [approval];
      },
    });
    expect(screen.getByRole("button", { name: "Approval needed" })).toBeTruthy();
    expect(document.body.textContent).not.toContain("Allow all my Bots");
    fireEvent.click(screen.getByRole("button", { name: "Allow once" }));
    await waitFor(() => expect(space.decisions).toHaveLength(1));
    expect(space.decisions[0]).toEqual({ approval: "a1", allow: true, lasting: false });
  });

  it("lets the machine owner allow every Bot from a shared Group", async () => {
    const approval: Approval = {
      approval: "a1",
      run: "r1",
      bot: "b1",
      chat: "g1",
      action: "act1",
      step: 1,
      tool: "shell",
      summary: "printf hi > notes.txt",
      reason: "first_use_local",
      rule: null,
      path_style: "posix",
      computer: "p9",
      lasting_scope: { local_computer: { computer: "p9" } },
      acting: "u1",
    };
    const { space } = await mountGroupActivity({
      group: { ...groupFixture(), status: "waiting" },
      setup: (s) => {
        s.groupApprovals = [approval];
      },
    });
    fireEvent.click(screen.getByRole("button", { name: "Allow all Bots on Laptop" }));
    await waitFor(() => expect(space.decisions).toHaveLength(1));
    expect(space.decisions[0]).toEqual({ approval: "a1", allow: true, lasting: true });
  });

  it("offers a solo Group the lasting answer and sends it", async () => {
    const solo: Group = {
      ...groupFixture(),
      members: groupFixture().members.filter(
        (entry) => entry.member.kind === "bot" || entry.member.id === "u1",
      ),
      status: "waiting",
    };
    const { space } = await mountGroupActivity({
      group: solo,
      setup: (s) => {
        s.groupApprovals = [
          {
            approval: "a1",
            run: "r1",
            bot: "b1",
            chat: "g1",
            action: "act1",
            step: 1,
            tool: "shell",
            summary: "printf hi > notes.txt",
            reason: "first_use_local",
            rule: null,
            path_style: "posix",
            lasting_scope: { local_computer: { computer: "c1" } },
            acting: "u1",
          },
        ];
      },
    });
    fireEvent.click(screen.getByRole("button", { name: "Allow all my Bots" }));
    await waitFor(() => expect(space.decisions).toHaveLength(1));
    expect(space.decisions[0]).toEqual({ approval: "a1", allow: true, lasting: true });
  });

  it("shows one activity row per Run in a multi-Bot Group", async () => {
    const { view, space, emit } = await mountGroupActivity();
    const input = screen.getByRole<HTMLTextAreaElement>("combobox");
    flush(() => fireEvent.input(input, { target: { value: "@" } }));
    const listbox = screen.getByRole("listbox", { name: "Mention a member" });
    flush(() => fireEvent.click(within(listbox).getByRole("option", { name: /All Bots/ })));
    flush(() => fireEvent.input(input, { target: { value: "@all work" } }));
    fireEvent.submit(input.closest("form")!);

    await waitFor(() => expect(Object.keys(space.runs)).toHaveLength(2));
    const runs = Object.keys(space.runs);
    space.groups = [
      {
        ...groupFixture(),
        status: "working",
        active_runs: runs.map((run, index) => ({
          run,
          bot: index === 0 ? "b1" : "b2",
          status: "running",
          position: 1,
        })),
      },
    ];
    for (const [index, run] of runs.entries()) {
      emit("neha.run.started", { chat: "g1", run, bot: index === 0 ? "b1" : "b2" });
      emit("neha.action.started", {
        run,
        step: 1,
        action: `act-${index}`,
        tool: index === 0 ? "shell" : "write_file",
      });
    }

    await waitFor(() => {
      const cards = [...view.container.querySelectorAll<HTMLElement>("[data-run]")];
      expect(cards).toHaveLength(2);
      expect(cards[0]?.textContent).toContain("Scout");
      expect(cards[1]?.textContent).toContain("Quill");
    });

    const firstRun = runs[0]!;
    space.runTraces[firstRun] = runTraceResult(
      runListItem({ run: firstRun, bot: "b1", message: "gm1" }),
      {
        steps: [
          {
            step: 1,
            omitted_actions: 0,
            actions: [
              {
                action: "act-0",
                tool: "shell",
                status: "succeeded",
                summary: "printf approved",
                arguments: { text: "{}", inlined: true, bytes: 2 },
                output: { text: "", inlined: true, bytes: 0 },
                truncated: false,
                omitted_bytes: 0,
              },
            ],
          },
        ],
      },
    );
    await waitFor(() =>
      expect(view.container.querySelector('article[data-message="gm1"]')).toBeTruthy(),
    );

    const scout = screen.getByRole("button", { name: /Scout.*Shell command/ });
    flush(() => fireEvent.click(scout));
    expect(scout.getAttribute("aria-expanded")).toBe("true");

    const quill = screen.getByRole("button", { name: /Quill.*Write file/ });
    flush(() => fireEvent.click(quill));
    expect(scout.getAttribute("aria-expanded")).toBe("false");
    expect(quill.getAttribute("aria-expanded")).toBe("true");

    flush(() => fireEvent.click(scout));
    expect(screen.queryByRole("dialog", { name: "Run details" })).toBeNull();
    const scoutRow = view.container.querySelector<HTMLButtonElement>('[data-action="act-0"]');
    if (!scoutRow) throw new Error("no act-0 action row");
    flush(() => fireEvent.click(scoutRow));

    const dialog = await waitFor(() => screen.getByRole("dialog", { name: "Run details" }));
    expect(dialog.getAttribute("data-run-details")).toBe(firstRun);
    expect(dialog.textContent).not.toContain("Write file");
    flush(() => fireEvent.click(within(dialog).getByRole("button", { name: "Close" })));
    await waitFor(() => expect(screen.queryByRole("dialog", { name: "Run details" })).toBeNull());

    emit("neha.action.finished", {
      run: firstRun,
      step: 1,
      action: "act-0",
      status: "succeeded",
    });
    await waitFor(() =>
      expect(
        view.container.querySelector('[data-action="act-0"] [role="img"][aria-label="Succeeded"]'),
      ).toBeTruthy(),
    );

    emit("neha.approval.requested", {
      approval: "a-scout",
      chat: "g1",
      run: firstRun,
      bot: "b1",
      action: "act-next",
      step: 2,
      tool: "shell",
      summary: "printf approved",
      reason: "rule",
    });
    await waitFor(() =>
      expect(view.container.querySelector(`[data-run="${firstRun}"]`)).toBeNull(),
    );
    expect(view.container.querySelector(`[data-run="${runs[1]}"]`)?.textContent).toContain("Quill");
    expect(view.container.querySelector("#group-stream-panel")?.closest("[inert]")).toBeNull();
  });

  it("keeps another member's Group Run at coarse state for an observer", async () => {
    const started = groupMessage("gm1", "@Scout check logs", "user", "u3");
    started.runs = ["r8"];
    const { view, space, emit } = await mountGroupActivity({
      messages: [started],
      group: {
        ...groupFixture(),
        status: "working",
        active_runs: [{ run: "r8", bot: "b1", status: "running" }],
      },
    });
    space.runs.r8 = { status: "running" };
    space.statuses.g1 = "working";
    space.activeRuns.g1 = "r8";
    emit("neha.run.started", { chat: "g1", run: "r8", bot: "b1" });
    emit("neha.action.started", {
      run: "r8",
      step: 1,
      action: "a1",
      tool: "shell",
      arguments: { command: "cat secret.txt" },
    });

    const card = await waitFor(() => {
      const found = view.container.querySelector<HTMLElement>('[data-run="r8"]');
      if (!found) throw new Error("no r8 activity");
      return found;
    });
    expect(card.textContent).toContain("Scout");
    expect(within(card).queryByRole("button")).toBeNull();
    expect(card.textContent).not.toContain("secret.txt");
    expect(card.textContent).toContain("Thinking…");
  });

  it("keeps the viewer's opened Group activity across another member's new Message", async () => {
    const request = groupMessage("gm-own-keep", "please work", "user", "u1");
    request.run = "r1";
    request.runs = ["r1"];
    const { view, space, emit } = await mountGroupActivity({
      messages: [request],
      group: {
        ...groupFixture(),
        status: "working",
        active_runs: [{ run: "r1", bot: "b1", status: "running" }],
      },
      setup: (s) => {
        s.runs.r1 = { status: "running" };
      },
    });
    space.statuses.g1 = "working";
    space.activeRuns.g1 = "r1";
    emit("neha.run.started", { chat: "g1", run: "r1", bot: "b1" });
    emit("neha.action.started", {
      run: "r1",
      step: 1,
      action: "a1",
      tool: "shell",
      arguments: { command: "printf hi" },
    });

    const head = await waitFor(() => screen.getByRole("button", { name: /Scout.*Shell command/ }));
    flush(() => fireEvent.click(head));
    expect(head.getAttribute("aria-expanded")).toBe("true");
    expect(view.container.querySelector('[data-action="a1"]')).toBeTruthy();

    emit(
      "neha.message.added",
      {
        chat: "g1",
        message: "gm-other-keep",
        text: "Another member wrote this.",
        file: null,
        run: null,
        runs: [],
        mentions: [],
        all_bots: false,
        reply_to: null,
      },
      { kind: "user", id: "u3" },
    );
    await waitFor(() =>
      expect(view.container.querySelector('article[data-message="gm-other-keep"]')).toBeTruthy(),
    );
    expect(head.getAttribute("aria-expanded")).toBe("true");
    expect(view.container.querySelector('[data-action="a1"]')).toBeTruthy();

    space.runs.r1 = { status: "succeeded" };
    space.activeRuns.g1 = null;
    space.statuses.g1 = "idle";
    space.groups = space.groups.map((known) =>
      known.id === "g1" ? { ...known, status: "idle", active_runs: [] } : known,
    );
    emit("neha.run.finished", { run: "r1", status: "succeeded", reply: null, usage: null });
    await waitFor(() =>
      expect(view.container.querySelector('[data-run="r1"]')?.className).toContain(
        "activity--completed",
      ),
    );

    emit(
      "neha.message.added",
      {
        chat: "g1",
        message: "gm-other-keep-2",
        text: "One more from another member.",
        file: null,
        run: null,
        runs: [],
        mentions: [],
        all_bots: false,
        reply_to: null,
      },
      { kind: "user", id: "u3" },
    );
    await waitFor(() =>
      expect(view.container.querySelector('article[data-message="gm-other-keep-2"]')).toBeTruthy(),
    );
    expect(view.container.querySelector('[data-run="r1"]')?.className).toContain(
      "activity--completed",
    );
    expect(view.container.querySelector('[data-action="a1"]')).toBeTruthy();
    expect(
      view.container
        .querySelector<HTMLButtonElement>('[data-run="r1"] button[aria-expanded]')
        ?.getAttribute("aria-expanded"),
    ).toBe("true");
  });

  it("clears the viewer's opened Group activity when the viewer sends the next Message", async () => {
    const request = groupMessage("gm-own-clear", "please work", "user", "u1");
    request.run = "r1";
    request.runs = ["r1"];
    const { view, space, emit } = await mountGroupActivity({
      messages: [request],
      group: {
        ...groupFixture(),
        status: "working",
        active_runs: [{ run: "r1", bot: "b1", status: "running" }],
      },
      setup: (s) => {
        s.runs.r1 = { status: "running" };
      },
    });
    space.statuses.g1 = "working";
    space.activeRuns.g1 = "r1";
    emit("neha.run.started", { chat: "g1", run: "r1", bot: "b1" });
    emit("neha.action.started", {
      run: "r1",
      step: 1,
      action: "a1",
      tool: "shell",
      arguments: { command: "printf hi" },
    });

    const head = await waitFor(() => screen.getByRole("button", { name: /Scout.*Shell command/ }));
    flush(() => fireEvent.click(head));
    expect(head.getAttribute("aria-expanded")).toBe("true");

    space.runs.r1 = { status: "succeeded" };
    space.activeRuns.g1 = null;
    space.statuses.g1 = "idle";
    space.groups = space.groups.map((known) =>
      known.id === "g1" ? { ...known, status: "idle", active_runs: [] } : known,
    );
    emit("neha.run.finished", { run: "r1", status: "succeeded", reply: null, usage: null });
    await waitFor(() =>
      expect(view.container.querySelector('[data-run="r1"]')?.className).toContain(
        "activity--completed",
      ),
    );

    emit(
      "neha.message.added",
      {
        chat: "g1",
        message: "gm-mine-clear",
        text: "My next question.",
        file: null,
        run: null,
        runs: [],
        mentions: [],
        all_bots: false,
        reply_to: null,
      },
      { kind: "user", id: "u1" },
    );
    await waitFor(() =>
      expect(view.container.querySelector('article[data-message="gm-mine-clear"]')).toBeTruthy(),
    );
    await waitFor(() => expect(view.container.querySelector('[data-run="r1"]')).toBeNull());
  });

  it("moves a Group's background Subagent to Waiting while it asks", async () => {
    const { emit } = await mountGroupActivity({
      group: {
        ...groupFixture(),
        background: [{ subagent: "s1", title: "Research", status: "running", run: "sub1" }],
      },
    });
    await waitFor(() => expect(document.body.textContent).toContain("Research · Working"));

    emit("neha.approval.requested", {
      approval: "a1",
      run: "sub1",
      bot: "b1",
      chat: "g1",
      action: "act1",
      step: 1,
      tool: "shell",
      summary: "shell: printf hi",
      reason: "rule",
    });
    await waitFor(() => expect(document.body.textContent).toContain("Research · Waiting"));

    emit("neha.approval.decided", { approval: "a1", run: "sub1", decided: true, allow: true });
    await waitFor(() => expect(document.body.textContent).toContain("Research · Working"));
  });
});
