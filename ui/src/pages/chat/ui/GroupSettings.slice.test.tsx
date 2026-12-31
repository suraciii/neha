// Slice tests for Group creation, Group settings, Group members, Group deletion,
// and Group row menu interactions — mounted directly against `ChatPage`,
// `NewGroupSheet`, `GroupSettingsSheet`, and `Roster` with an isolated fake Space.
import { cleanup, fireEvent, render, screen, waitFor, within } from "@solidjs/testing-library";
import { createSignal, createStore, flush, Show } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import { createRecordFeed } from "@/app/model/record";
import GroupSettingsSheet from "@/app/shell/GroupSettingsSheet";
import { NewGroupSheet } from "@/app/shell/Groups";
import Roster from "@/app/shell/Roster.testkit";
import type {
  Account,
  Commands,
  Computer,
  Group,
  Message,
  Model,
  Provider,
  RecordEvent,
} from "@/shared/api";
import { closeShortcutLayer, forgetShortcutLayers } from "@/shared/lib/interaction";
import { stubMatchMedia } from "@/test/browserEnv";
import { createFakeSpace, type FakeSpace } from "@/test/fakeSpace";
import { createChatRuntime } from "../model/runtime";
import { type ChatState, emptyChatState } from "../model/store";
import type { ChatPageDeps, ChatShellPorts } from "../model/surface";
import ChatPage from "./ChatPage";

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

function touchPointer(type: string, x = 0, y = 0): MouseEvent {
  const event = new MouseEvent(type, { bubbles: true, clientX: x, clientY: y });
  Object.defineProperties(event, {
    pointerId: { value: 1 },
    pointerType: { value: "touch" },
    isPrimary: { value: true },
  });
  return event;
}

async function drain() {
  for (let turn = 0; turn < 4; turn += 1) await Promise.resolve();
}

interface GroupSliceOptions {
  group?: Group;
  groups?: Group[];
  messages?: Message[];
  mobile?: boolean;
  setup?: (space: FakeSpace) => void;
}

async function mountGroupPage(options: GroupSliceOptions = {}) {
  const fake = createFakeSpace();
  const { space } = fake;
  const primaryGroup = options.group ?? groupFixture();
  space.extraBots = [
    space.otherBot,
    ...space.extraBots.filter((bot) => bot.id !== space.otherBot.id),
  ];
  space.groups = options.groups ?? [primaryGroup];
  space.groupMessages = options.messages ?? [];
  options.setup?.(space);

  const viewport = stubMatchMedia({ width: options.mobile ? 390 : 1024, theme: "light" });
  const commands = fake.createCommands() as unknown as Commands;
  const [account] = createSignal<Account>(space.account as Account);
  const [providers, setProviders] = createSignal<Provider[]>(space.providers);
  const [models, setModels] = createSignal<Model[]>(space.models);
  const [workspace, setWorkspace] = createSignal<"opening" | "ready" | "failed">("ready");
  const [readFailed, setReadFailed] = createSignal(false);
  const [errorText, setErrorText] = createSignal<string | null>(null);
  const [isMobile, setIsMobile] = createSignal(options.mobile ?? false);
  const [taskEvents, setTaskEvents] = createSignal(0);
  const [peopleEvents, setPeopleEvents] = createSignal(0);
  const [groupSettings, setGroupSettings] = createSignal<Group | null>(null);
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
      isMobile,
      providers,
      readComputers: async () => (await commands.command("computer_list")) as Computer[],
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
        isMobile,
        isWide: () => !isMobile(),
      },
      pane: {
        layout: () => ({
          viewport: isMobile() ? 390 : 1024,
          roster: isMobile() ? 0 : 280,
          rosterCollapsed: false,
          panel: 0,
          panelPlacement: "hidden",
          chat: isMobile() ? 390 : 744,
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
        onOpenRun: () => {},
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
        onGroupSettings: (group) => setGroupSettings(group),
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
        <Show keyed when={groupSettings()}>
          {(editing) => (
            <GroupSettingsSheet
              group={editing}
              onSave={(name, description) =>
                runtime.updateGroupDetails(editing.id, name, description)
              }
              onSaved={() => setGroupSettings(null)}
              onClose={() => setGroupSettings(null)}
            />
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
  await recordFeed.startFollowing();
  await runtime.selectGroup(primaryGroup);
  await waitFor(() =>
    expect(
      screen.getByRole("button", { name: `Open members of ${primaryGroup.name}` }),
    ).toBeTruthy(),
  );
  await waitFor(() => expect(view.container.querySelector('[role="status"]')).toBeNull());
  await drain();

  return {
    view,
    space,
    fake,
    runtime,
    chatState,
    setGroupSettings,
    setIsMobile,
    viewport,
    emit: (kind: string, data: Record<string, unknown>, author?: RecordEvent["author"]) => {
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
    },
  };
}

describe("Group creation, settings, members, and row menu slices", () => {
  it("opens a Users-only Group even when the Space lists no Bots", async () => {
    const fake = createFakeSpace();
    const { space } = fake;
    space.chats = [];
    space.extraBots = [];
    space.users = space.users.filter((user) => user.id === space.account.id);
    const commands = fake.createCommands() as unknown as Commands;

    const onCreate = vi.fn(
      async (
        name: string,
        users: string[],
        bots: string[],
        isPublic: boolean,
        description?: string,
      ) => {
        await commands.command("group_create", {
          name,
          users,
          bots,
          public: isPublic,
          ...(description ? { description } : {}),
        });
        return null;
      },
    );

    render(() => (
      <NewGroupSheet
        account={space.account as Account}
        users={space.users}
        bots={[]}
        computers={space.computers}
        onCreate={onCreate}
        onClose={() => {}}
      />
    ));

    const dialog = screen.getByRole("dialog", { name: "Create a Group" });
    expect(within(dialog).queryByText("Users")).toBeNull();
    const nameInput = dialog.querySelector<HTMLInputElement>('input[name="group_name"]');
    if (!nameInput) throw new Error("no Group name input");
    flush(() => fireEvent.input(nameInput, { target: { value: "People" } }));
    const form = dialog.querySelector<HTMLFormElement>("form");
    if (!form) throw new Error("no New Group form");
    fireEvent.submit(form);

    await waitFor(() =>
      expect(space.groupCreates).toEqual([{ name: "People", users: [], bots: [], public: false }]),
    );
  });

  it("warns gently only when a Local Bot joins a shared new Group", async () => {
    const fake = createFakeSpace();
    const { space } = fake;

    render(() => (
      <NewGroupSheet
        account={space.account as Account}
        users={space.users}
        bots={[space.bot]}
        computers={space.computers}
        onCreate={async () => null}
        onClose={() => {}}
      />
    ));

    const dialog = screen.getByRole("dialog", { name: "Create a Group" });
    const scoutCheckbox = within(dialog).getByRole("checkbox", { name: /Scout/ });
    const graceCheckbox = within(dialog).getByRole("checkbox", { name: /Grace/ });
    const publicCheckbox = within(dialog).getByRole("checkbox", { name: /Public to Everyone/ });

    // A private Group with only its creator runs the Local Bot for the creator.
    flush(() => fireEvent.click(scoutCheckbox));
    expect(dialog.querySelector("[data-local-bot-note]")).toBeNull();

    // Another member or a public Group shares the Bot's machine.
    flush(() => fireEvent.click(graceCheckbox));
    await waitFor(() =>
      expect(dialog.querySelector("[data-local-bot-note]")?.textContent).toBe(
        "This Bot runs on a local computer; other members' requests won't run there automatically. A Hosted Computer is recommended for collaboration.",
      ),
    );
    flush(() => fireEvent.click(graceCheckbox));
    expect(dialog.querySelector("[data-local-bot-note]")).toBeNull();
    flush(() => fireEvent.click(publicCheckbox));
    expect(dialog.querySelector("[data-local-bot-note]")).not.toBeNull();
  });

  it("creates a Group with a description and shows it under its name", async () => {
    const { space, runtime } = await mountGroupPage();
    const [sheetOpen, setSheetOpen] = createSignal(true);
    const sheetView = render(() => (
      <Show when={sheetOpen()}>
        <NewGroupSheet
          account={space.account as Account}
          users={space.users}
          bots={[space.bot]}
          computers={space.computers}
          onCreate={async (name, users, bots, isPublic, description) => {
            const refused = await runtime.createGroup(name, users, bots, isPublic, description);
            if (refused === null) setSheetOpen(false);
            return refused;
          }}
          onClose={() => setSheetOpen(false)}
        />
      </Show>
    ));

    const dialog = screen.getByRole("dialog", { name: "Create a Group" });
    flush(() =>
      fireEvent.input(dialog.querySelector<HTMLInputElement>('input[name="group_name"]')!, {
        target: { value: "Launch crew" },
      }),
    );
    flush(() =>
      fireEvent.input(dialog.querySelector<HTMLInputElement>('input[name="group_description"]')!, {
        target: { value: " Ships the launch. " },
      }),
    );
    fireEvent.submit(dialog.querySelector<HTMLFormElement>("form")!);

    await waitFor(() =>
      expect(screen.getByRole("button", { name: "Open members of Launch crew" })).toBeTruthy(),
    );
    expect(space.groupCreates.at(-1)).toMatchObject({
      name: "Launch crew",
      description: "Ships the launch.",
    });
    await waitFor(() =>
      expect(screen.queryByRole("dialog", { name: "Create a Group" })).toBeNull(),
    );
    flush(() =>
      fireEvent.click(screen.getByRole("button", { name: "Open members of Launch crew" })),
    );
    await waitFor(() => expect(document.querySelector("[data-group-description]")).toBeTruthy());
    expect(document.querySelector("[data-group-description]")?.textContent).toBe(
      "Ships the launch.",
    );
    sheetView.unmount();
  });

  it("renames a Group and clears its description", async () => {
    const { space, chatState, setGroupSettings } = await mountGroupPage();

    flush(() => setGroupSettings(chatState.activeGroup));
    const dialog = await waitFor(() => screen.getByRole("dialog", { name: "Group settings" }));
    const nameInput = dialog.querySelector<HTMLInputElement>('input[name="group_name"]')!;
    const descInput = dialog.querySelector<HTMLInputElement>('input[name="group_description"]')!;
    expect(nameInput.value).toBe("Launch");
    expect(descInput.value).toBe("");
    flush(() => fireEvent.input(nameInput, { target: { value: "Launch crew" } }));
    flush(() => fireEvent.input(descInput, { target: { value: "Ships the launch." } }));
    fireEvent.submit(dialog.querySelector<HTMLFormElement>("form")!);

    await waitFor(() =>
      expect(space.groupUpdates.at(-1)).toMatchObject({
        group: "g1",
        name: "Launch crew",
        description: "Ships the launch.",
      }),
    );
    await waitFor(() =>
      expect(screen.queryByRole("dialog", { name: "Group settings" })).toBeNull(),
    );
    await waitFor(() =>
      expect(screen.getByRole("button", { name: "Open members of Launch crew" })).toBeTruthy(),
    );

    // An emptied field goes back to no line at all, not to an empty one.
    flush(() => setGroupSettings(chatState.activeGroup));
    const reopened = await waitFor(() => screen.getByRole("dialog", { name: "Group settings" }));
    const cleared = reopened.querySelector<HTMLInputElement>('input[name="group_description"]')!;
    expect(cleared.value).toBe("Ships the launch.");
    flush(() => fireEvent.input(cleared, { target: { value: "" } }));
    fireEvent.submit(reopened.querySelector<HTMLFormElement>("form")!);
    await waitFor(() =>
      expect(space.groupUpdates.at(-1)).toMatchObject({ group: "g1", clear_description: true }),
    );
    await waitFor(() =>
      expect(screen.queryByRole("dialog", { name: "Group settings" })).toBeNull(),
    );
    flush(() =>
      fireEvent.click(screen.getByRole("button", { name: "Open members of Launch crew" })),
    );
    await waitFor(() => expect(screen.getByRole("dialog", { name: "Group members" })).toBeTruthy());
    expect(document.querySelector("[data-group-description]")).toBeNull();
  });

  it("opens Group settings from the Group header menu", async () => {
    const { space } = await mountGroupPage();

    flush(() => fireEvent.click(screen.getByRole("button", { name: "More actions for Launch" })));
    const item = await waitFor(() => {
      const found = document.querySelector<HTMLButtonElement>('[data-group-action="settings"]');
      if (!found) throw new Error("no Group settings item in the header menu");
      return found;
    });
    expect(item.textContent?.trim()).toBe("Group settings");
    flush(() => fireEvent.click(item));

    const dialog = await waitFor(() => screen.getByRole("dialog", { name: "Group settings" }));
    flush(() =>
      fireEvent.input(dialog.querySelector<HTMLInputElement>('input[name="group_name"]')!, {
        target: { value: "Launch room" },
      }),
    );
    flush(() =>
      fireEvent.input(dialog.querySelector<HTMLInputElement>('input[name="group_description"]')!, {
        target: { value: "Where launch work happens." },
      }),
    );
    fireEvent.submit(dialog.querySelector<HTMLFormElement>("form")!);

    await waitFor(() =>
      expect(space.groupUpdates.at(-1)).toMatchObject({
        group: "g1",
        name: "Launch room",
        description: "Where launch work happens.",
      }),
    );
    await waitFor(() =>
      expect(screen.queryByRole("dialog", { name: "Group settings" })).toBeNull(),
    );
    await waitFor(() =>
      expect(screen.getByRole("button", { name: "Open members of Launch room" })).toBeTruthy(),
    );
  });

  it("returns the keyboard to the Group row menu after its settings close", async () => {
    const fake = createFakeSpace();
    const { space } = fake;
    const group = groupFixture();
    const [editing, setEditing] = createSignal<Group | null>(null);

    const view = render(() => (
      <>
        <Roster
          account={space.account as Account}
          bots={[space.bot]}
          chats={[space.chat]}
          groups={[group]}
          users={space.users}
          activeChat={null}
          activeGroup={group}
          previews={{}}
          statuses={{}}
          progress={{}}
          unread={{}}
          attention={[]}
          libraryOpen={false}
          computers={[]}
          canCreateBot={false}
          mobile={false}
          onCreateBot={async () => null}
          onChat={() => {}}
          onGroup={() => {}}
          onGroupSettings={(target) => setEditing(target)}
          onDetails={() => {}}
          onDelete={() => {}}
          onStart={() => {}}
          onNameBot={() => {}}
          onSearch={() => {}}
          searchOpen={false}
          newBotRequest={0}
          onPlugins={() => {}}
          onSettings={() => {}}
          onSignOut={() => {}}
          notificationBusy={() => false}
          notificationMuted={() => false}
          onNotificationMute={async () => true}
          workspaceFailed={false}
          readFailed={false}
          onRetryWorkspace={() => {}}
        />
        <Show keyed when={editing()}>
          {(target) => (
            <GroupSettingsSheet
              group={target}
              onSave={async () => null}
              onSaved={() => setEditing(null)}
              onClose={() => setEditing(null)}
            />
          )}
        </Show>
      </>
    ));

    const trigger = view.container.querySelector<HTMLButtonElement>('[data-group-menu="g1"]');
    if (!trigger) throw new Error("no row menu for Launch");
    flush(() => fireEvent.click(trigger));
    const item = screen.getByRole("menuitem", { name: "Group settings" });
    flush(() => fireEvent.click(item));

    const dialog = await waitFor(() => screen.getByRole("dialog", { name: "Group settings" }));
    const close = within(dialog).getByRole("button", { name: "Close Group settings" });
    flush(() => fireEvent.click(close));

    await waitFor(() =>
      expect(screen.queryByRole("dialog", { name: "Group settings" })).toBeNull(),
    );
    await waitFor(() => expect(document.activeElement).toBe(trigger));
  });

  it("mutes a Group from its row menu and keeps a refused mute inline", async () => {
    const fake = createFakeSpace();
    const { space } = fake;
    const commands = fake.createCommands() as unknown as Commands;
    const group = groupFixture();
    const [muted, setMuted] = createSignal(false);

    const view = render(() => (
      <Roster
        account={space.account as Account}
        bots={[space.bot]}
        chats={[space.chat]}
        groups={[group]}
        users={space.users}
        activeChat={null}
        activeGroup={group}
        previews={{}}
        statuses={{}}
        progress={{}}
        unread={{}}
        attention={[]}
        libraryOpen={false}
        computers={[]}
        canCreateBot={false}
        mobile={false}
        onCreateBot={async () => null}
        onChat={() => {}}
        onGroup={() => {}}
        onDetails={() => {}}
        onDelete={() => {}}
        onStart={() => {}}
        onNameBot={() => {}}
        onSearch={() => {}}
        searchOpen={false}
        newBotRequest={0}
        onPlugins={() => {}}
        onSettings={() => {}}
        onSignOut={() => {}}
        notificationBusy={() => false}
        notificationMuted={() => muted()}
        onNotificationMute={async (scope, nextMuted) => {
          try {
            await commands.command("notification_mute", { scope, muted: nextMuted });
            setMuted(nextMuted);
            return true;
          } catch {
            return false;
          }
        }}
        workspaceFailed={false}
        readFailed={false}
        onRetryWorkspace={() => {}}
      />
    ));

    const open = () =>
      flush(() =>
        fireEvent.click(view.container.querySelector<HTMLButtonElement>('[data-group-menu="g1"]')!),
      );
    open();
    await waitFor(() =>
      expect(document.querySelector('[data-group-menu-panel="g1"]')).toBeTruthy(),
    );
    const muteButton = document.querySelector<HTMLButtonElement>('[data-group-mute="g1"]')!;
    expect(muteButton.textContent).toContain("Mute notifications");
    flush(() => fireEvent.click(muteButton));

    await waitFor(() =>
      expect(space.notificationMutes).toContainEqual({
        scope: { kind: "group", group: "g1" },
        muted: true,
      }),
    );
    await waitFor(() => expect(document.querySelector('[data-group-menu-panel="g1"]')).toBeNull());

    open();
    await waitFor(() =>
      expect(document.querySelector('[data-group-mute="g1"]')?.textContent).toContain(
        "Unmute notifications",
      ),
    );
    space.refuse.notification_mute = new Error("the Space said no");
    const refused = document.querySelector<HTMLButtonElement>('[data-group-mute="g1"]')!;
    flush(() => refused.focus());
    flush(() => fireEvent.click(refused));
    await waitFor(() =>
      expect(document.querySelector('[data-group-menu-panel="g1"] [role="alert"]')).toBeTruthy(),
    );
    expect(document.querySelector('[data-group-menu-panel="g1"]')?.textContent).toContain(
      "Unmute notifications",
    );
    expect(document.activeElement).toBe(refused);
  });

  it("opens a Group row menu on a touch long press and swallows the following click", async () => {
    const fake = createFakeSpace();
    const { space } = fake;
    const active = groupFixture();
    const other: Group = { ...groupFixture(), id: "g2", name: "Ops" };
    const onGroup = vi.fn();

    const view = render(() => (
      <Roster
        account={space.account as Account}
        bots={[space.bot]}
        chats={[space.chat]}
        groups={[active, other]}
        users={space.users}
        activeChat={null}
        activeGroup={active}
        previews={{}}
        statuses={{}}
        progress={{}}
        unread={{}}
        attention={[]}
        libraryOpen={false}
        computers={[]}
        canCreateBot={false}
        mobile={false}
        onCreateBot={async () => null}
        onChat={() => {}}
        onGroup={onGroup}
        onDetails={() => {}}
        onDelete={() => {}}
        onStart={() => {}}
        onNameBot={() => {}}
        onSearch={() => {}}
        searchOpen={false}
        newBotRequest={0}
        onPlugins={() => {}}
        onSettings={() => {}}
        onSignOut={() => {}}
        notificationBusy={() => false}
        notificationMuted={() => false}
        onNotificationMute={async () => true}
        workspaceFailed={false}
        readFailed={false}
        onRetryWorkspace={() => {}}
      />
    ));

    const opsRow = view.container.querySelector<HTMLButtonElement>('[data-group-row="g2"]');
    if (!opsRow) throw new Error("no Ops Group row");

    vi.useFakeTimers({ toFake: ["setTimeout", "clearTimeout"] });
    try {
      fireEvent(opsRow, touchPointer("pointerdown"));
      vi.advanceTimersByTime(500);
      await drain();
      expect(document.querySelector('[data-group-menu-panel="g2"]')).toBeTruthy();
      fireEvent(opsRow, touchPointer("pointerup"));
      fireEvent.mouseDown(opsRow, { button: 0 });
      flush(() => fireEvent.click(opsRow));
      await drain();
      // The long press suppressed the click, so the Group selection never moved.
      expect(onGroup).not.toHaveBeenCalled();
      expect(document.querySelector('[data-group-menu-panel="g2"]')).toBeTruthy();
      flush(() => expect(closeShortcutLayer()).toBe(true));
      await drain();
      expect(document.querySelector('[data-group-menu-panel="g2"]')).toBeNull();
    } finally {
      vi.useRealTimers();
    }
  });

  it("confirms before the Group Owner deletes the Group", async () => {
    const { space } = await mountGroupPage();

    flush(() => fireEvent.click(screen.getByRole("button", { name: "More actions for Launch" })));
    const deleteItem = await waitFor(() => {
      const found = document.querySelector<HTMLButtonElement>('[data-group-action="delete"]');
      if (!found) throw new Error("no Delete Group menu item");
      return found;
    });
    flush(() => fireEvent.click(deleteItem));

    const dialog = await waitFor(() => screen.getByRole("alertdialog"));
    expect(dialog.textContent).toContain("Delete Launch?");
    expect(space.groupDeletes).toEqual([]);
    flush(() => fireEvent.click(within(dialog).getByRole("button", { name: "Delete Group" })));

    await waitFor(() => expect(space.groupDeletes).toEqual(["g1"]));
    await waitFor(() =>
      expect(screen.queryByRole("button", { name: "Open members of Launch" })).toBeNull(),
    );
    expect(screen.getByRole("heading", { name: "Select a Chat to open it." })).toBeTruthy();
  });

  it("manages Group members from the header sheet", async () => {
    const { space } = await mountGroupPage();
    const trigger = screen.getByRole<HTMLButtonElement>("button", {
      name: "Open members of Launch",
    });
    trigger.focus();
    flush(() => fireEvent.click(trigger));

    const dialog = await waitFor(() => screen.getByRole("dialog", { name: "Group members" }));
    // Threads is a page-level link inside the dialog, not a header button beside Close.
    const threadsButton = within(dialog).getByRole("button", { name: "Threads" });
    expect(threadsButton).toBeTruthy();

    const usersSection = dialog.querySelector("#group-members-users")?.closest("section");
    if (!usersSection) throw new Error("no User members section");
    flush(() =>
      fireEvent.change(
        usersSection.querySelector<HTMLSelectElement>('select[aria-label="Choose a Member"]')!,
        { target: { value: "u2" } },
      ),
    );
    flush(() => fireEvent.click(within(usersSection).getByRole("button", { name: "Add" })));
    await waitFor(() => expect(space.groupMemberAdds).toHaveLength(1));
    expect(space.groupMemberAdds[0]).toEqual({ group: "g1", member: { kind: "user", id: "u2" } });

    await waitFor(() =>
      expect(within(usersSection).getByRole("button", { name: "Role for Grace" })).toBeTruthy(),
    );
    await waitFor(() =>
      expect(
        within(dialog).getByRole<HTMLButtonElement>("button", { name: "Revoke Quill" }).disabled,
      ).toBe(false),
    );
    flush(() => fireEvent.click(within(dialog).getByRole("button", { name: "Revoke Quill" })));
    const confirmRevoke = await waitFor(() =>
      within(dialog).getByRole<HTMLButtonElement>("button", { name: "Revoke" }),
    );
    flush(() => fireEvent.click(confirmRevoke));
    await waitFor(() => expect(space.groupGrantRevokes).toHaveLength(1));
    expect(space.groupGrantRevokes[0]).toEqual({
      group: "g1",
      principal: { kind: "bot", id: "b2" },
    });

    const close = within(dialog).getByRole<HTMLButtonElement>("button", {
      name: "Close Group members",
    });
    await waitFor(() => expect(close.disabled).toBe(false));
    flush(() => fireEvent.click(close));
    await waitFor(() => expect(document.activeElement).toBe(trigger));
  });

  it("renders member roles and keeps Bot and Everyone grants within their roles", async () => {
    const { space } = await mountGroupPage({
      group: { ...groupFixture(), everyone: "post" },
    });
    flush(() => fireEvent.click(screen.getByRole("button", { name: "Open members of Launch" })));
    const dialog = await waitFor(() => screen.getByRole("dialog", { name: "Group members" }));

    const usersSection = dialog.querySelector("#group-members-users")?.closest("section");
    const botsSection = dialog.querySelector("#group-members-bots")?.closest("section");
    const everyoneSection = dialog.querySelector("#group-members-everyone")?.closest("section");
    if (!usersSection || !botsSection || !everyoneSection) {
      throw new Error("missing Group members sections");
    }

    expect(dialog.textContent).toContain("Ada");
    expect(dialog.textContent).toContain("Manage");
    const linusRole = within(usersSection).getByRole<HTMLButtonElement>("button", {
      name: "Role for Linus",
    });
    expect(linusRole.textContent).toContain("Post");
    expect(botsSection.textContent).toContain("Scout");
    expect(botsSection.textContent).toContain("Post");
    expect(botsSection.textContent).not.toContain("Manage");

    const scoutSubscription = within(botsSection).getByRole<HTMLSelectElement>("combobox", {
      name: "How Scout answers",
    });
    expect(scoutSubscription.value).toBe("mentions");
    expect([...scoutSubscription.options].map((option) => option.value)).toEqual([
      "mentions",
      "new_threads",
    ]);

    const everyoneSelect = everyoneSection.querySelector<HTMLSelectElement>("select");
    expect(everyoneSelect?.value).toBe("post");
    expect([...(everyoneSelect?.options ?? [])].map((option) => option.value)).toEqual([
      "read",
      "post",
    ]);

    flush(() => fireEvent.click(linusRole));
    const manage = await waitFor(() => {
      const item = [
        ...document.querySelectorAll<HTMLElement>('[role="menuitem"], [role="menuitemradio"]'),
      ].find((known) => known.textContent?.startsWith("Manage"));
      if (!item) throw new Error("no Manage role item");
      return item;
    });
    flush(() => fireEvent.click(manage));
    await waitFor(() => expect(space.groupGrants).toHaveLength(1));
    expect(space.groupGrants[0]).toEqual({
      group: "g1",
      principal: { kind: "user", id: "u3" },
      role: "manage",
    });
    await waitFor(() =>
      expect(
        within(usersSection).getByRole("button", { name: "Role for Linus" }).textContent,
      ).toContain("Manage"),
    );
  });

  it("opens Threads from Members without pushing a duplicate mobile closer", async () => {
    history.replaceState({ chat: "g1" }, "");
    await mountGroupPage({ mobile: true });
    const push = vi.spyOn(history, "pushState");
    const back = vi.spyOn(history, "back");

    flush(() => fireEvent.click(screen.getByRole("button", { name: "Open members of Launch" })));
    const dialog = await waitFor(() => screen.getByRole("dialog", { name: "Group members" }));
    expect(push).toHaveBeenCalledTimes(1);

    flush(() => fireEvent.click(within(dialog).getByRole("button", { name: "Threads" })));
    await waitFor(() =>
      expect(document.querySelector('[aria-label="Threads of Launch"]')).toBeTruthy(),
    );
    await waitFor(() => expect(screen.queryByRole("dialog", { name: "Group members" })).toBeNull());
    expect(push).toHaveBeenCalledTimes(1);
    expect(back).toHaveBeenCalledTimes(1);
    expect(history.state?.nehaOverlay).not.toEqual({ kind: "threads" });
  });

  it("offers no Leave in a public Group", async () => {
    const publicGroup: Group = {
      ...groupFixture(),
      owner: "u3",
      everyone: "read",
      members: [
        { member: { kind: "user", id: "u3" }, role: "manage" },
        { member: { kind: "user", id: "u1" }, role: "read" },
      ],
    };
    await mountGroupPage({ group: publicGroup });

    flush(() => fireEvent.click(screen.getByRole("button", { name: "More actions for Launch" })));
    await waitFor(() => expect(document.querySelector('[data-group-action="mute"]')).toBeTruthy());
    expect(document.querySelector('[data-group-action="leave"]')).toBeNull();
    expect(document.querySelector('[data-group-action="delete"]')).toBeNull();
  });

  it("closes the Group members sheet before the Chat on a phone Back", async () => {
    history.replaceState({ chat: "g1" }, "");
    await mountGroupPage({ mobile: true });

    flush(() => fireEvent.click(screen.getByRole("button", { name: "Open members of Launch" })));
    await waitFor(() => expect(screen.getByRole("dialog", { name: "Group members" })).toBeTruthy());
    expect(history.state?.nehaOverlay).toMatchObject({ kind: "members" });

    history.back();
    await waitFor(() => expect(screen.queryByRole("dialog", { name: "Group members" })).toBeNull());
    expect(screen.getByRole("button", { name: "Open members of Launch" })).toBeTruthy();
    expect(history.state?.chat).toBe("g1");
  });

  it("closes the Group members sheet from its own control on a phone", async () => {
    history.replaceState({ chat: "g1" }, "");
    await mountGroupPage({ mobile: true });

    flush(() => fireEvent.click(screen.getByRole("button", { name: "Open members of Launch" })));
    const dialog = await waitFor(() => screen.getByRole("dialog", { name: "Group members" }));

    flush(() =>
      fireEvent.click(within(dialog).getByRole("button", { name: "Close Group members" })),
    );
    await waitFor(() => expect(screen.queryByRole("dialog", { name: "Group members" })).toBeNull());
    expect(screen.getByRole("button", { name: "Open members of Launch" })).toBeTruthy();
    expect(history.state?.chat).toBe("g1");
  });
});
