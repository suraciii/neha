import { cleanup, fireEvent, render, waitFor, within } from "@solidjs/testing-library";
import { createSignal, createStore, flush } from "solid-js";
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";
import type { Commands, MemoryEntry, Model, Provider } from "@/shared/api";
import { ProtocolError } from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import { messageFor } from "@/shared/lib/errors";
import { forgetShortcutLayers } from "@/shared/lib/interaction";
import { createFakeSpace, type FakeSpace } from "@/test/fakeSpace";
import { drain, stubApi } from "@/test/view";
import { emptyAutomations } from "../../model/automation";
import { createBotPage } from "../../model/botPage";
import { createBotPageDeps } from "../../model/botPageWiring";
import { emptyChatState } from "../../model/store";
import BotPanel from "../BotPanel";

function memoryOf(overrides: Partial<MemoryEntry> = {}): MemoryEntry {
  const text = overrides.text ?? "";
  const entry: MemoryEntry = {
    memory: "mem1",
    kind: "rule",
    scope: "owner",
    scope_id: null,
    author: "u1",
    author_bot: false,
    source: "m1",
    source_kind: "message",
    size: Array.from(text).length,
    readable: true,
    removable: true,
    text,
    ...overrides,
  };
  if (!entry.readable) delete entry.text;
  return entry;
}

interface MountOptions {
  setup?: (space: FakeSpace) => void;
  waitLoaded?: boolean;
}

async function mountMemoryTab(options: MountOptions = {}) {
  const { space, createCommands } = createFakeSpace();
  options.setup?.(space);
  stubApi({ space });
  const typedCommands = createCommands() as unknown as Commands;

  const [chatState, setChatState] = createStore(emptyChatState());
  const [managing, setManaging] = createSignal(false);
  const [manageError, setManageError] = createSignal<unknown>(null);
  const [models, setModels] = createSignal<Model[]>(space.models);
  const [providers] = createSignal<Provider[]>(space.providers);

  const page = createBotPage(
    createBotPageDeps({
      commands: typedCommands,
      accountId: () => space.account.id,
      pageBot: () => chatState.pageBot,
      updateChat: (patch) => setChatState((draft) => Object.assign(draft, patch)),
      updateSettings: (patch) => {
        if ("managing" in patch && patch.managing !== undefined) setManaging(patch.managing);
        if ("manageError" in patch) setManageError(patch.manageError);
      },
      updateShell: (patch) => {
        if (patch.models !== undefined) setModels(patch.models);
      },
      refreshBots: async () => true,
    }),
  );

  const view = render(() => (
    <BotPanel
      bot={{
        bot: () => chatState.pageBot,
        computer: () => chatState.pageComputer,
        computers: () => chatState.computers,
        rules: () => chatState.rules,
        memories: () => chatState.memories,
        users: () => chatState.pageUsers,
        skills: () => chatState.pageSkills,
        mcps: () => chatState.pageMcps,
        packages: () => chatState.pagePackages,
        computeSupported: () => chatState.pageComputeSupported,
        standing: () => emptyAutomations(),
        status: () => "idle",
        activity: () => null,
        busy: managing,
        error: () => (manageError() ? messageFor(manageError()) : null),
        voiceConfig: () => undefined,
        groupIds: () => [],
        inGroup: () => undefined,
        vaultEvents: () => undefined,
      }}
      workspace={{
        account: () => space.account,
        soloLocal: () => undefined,
        mobile: () => undefined,
        boards: () => [],
        commands: typedCommands,
        models,
        providers,
        deploymentCredit: () => undefined,
        billingUrl: () => undefined,
        allowPersonalProviders: () => undefined,
        vendors: () => undefined,
        publicPagesEnabled: () => undefined,
        tempChatEnabled: () => undefined,
        templateLink: () => null,
        channelsEnabled: () => undefined,
        settingsOpen: () => false,
      }}
      actions={{
        renameBot: (name) => page.updateBot({ name }),
        saveBotDescription: async () => true,
        saveBotInstructions: async () => true,
        saveBotPicture: async () => true,
        updateBotAccess: (access, opts) => page.updateBotAccess(access, opts),
        setResponseMode: async () => true,
        saveBotModel: async () => true,
        grantFolder: () => {},
        dropGrant: () => {},
        grantReadFolder: () => {},
        dropReadGrant: () => {},
        setFullAccess: () => {},
        moveBotTo: () => {},
        resetWorkspace: () => {},
        removeRules: (rules) => page.removeRules(rules),
        saveMemory: (write) => page.saveMemory(write),
        removeMemory: (memory) => page.removeMemory(memory),
        loadAutomations: () => {},
      }}
      nav={{
        initialTab: () => "memory",
        intent: () => null,
        onClose: () => {},
        managePlugins: () => {},
        requestDelete: () => {},
      }}
      notifications={{
        muted: () => false,
        busy: () => false,
        change: async () => true,
      }}
    />
  ));

  const opening = page.selectPageBot(space.bot);
  if (options.waitLoaded !== false) {
    await opening;
    await waitFor(() => expect(view.getByRole("region", { name: "Memory" })).toBeTruthy());
  }

  return { view, space, page, opening };
}

function memorySection(container: HTMLElement): HTMLElement {
  return within(container).getByRole("region", { name: "Memory" });
}

function memoryTextarea(container: HTMLElement, name = "memory_text"): HTMLTextAreaElement {
  const found = container.querySelector<HTMLTextAreaElement>(`textarea[name="${name}"]`);
  if (!found) throw new Error(`no textarea[name="${name}"]`);
  return found;
}

function closestForm(element: HTMLElement): HTMLFormElement {
  const form = element.closest("form");
  if (!form) throw new Error("no enclosing form");
  return form;
}

function memoryEntryRow(container: HTMLElement, text: string): HTMLElement {
  const section = memorySection(container);
  const match = within(section).getByText(text);
  let node: HTMLElement | null = match;
  while (node?.parentElement && node.parentElement !== section) {
    if (
      node.querySelector('button[aria-label="Remove this memory entry"]') ||
      node.parentElement.previousElementSibling?.querySelector("h4")
    ) {
      return node;
    }
    node = node.parentElement;
  }
  throw new Error(`no memory row containing "${text}"`);
}

beforeAll(() => setLocale("en-US"));
beforeEach(() => setLocale("en-US"));
afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
  forgetShortcutLayers();
});

describe("BotPanel Memory slice", () => {
  it("lists a Bot's memory and clears an entry", async () => {
    const rule = memoryOf({ memory: "mem1", text: "Always answer briefly." });
    const note = memoryOf({
      memory: "mem2",
      kind: "note",
      author: "b1",
      author_bot: true,
      source: "r7",
      source_kind: "run",
      text: "The project runs on Node 22.",
    });
    const { view, space } = await mountMemoryTab({
      setup: (s) => {
        s.memories = { b1: [rule, note] };
      },
    });

    const text = () => memorySection(view.container).textContent ?? "";
    expect(text().indexOf("Guidelines")).toBeLessThan(text().indexOf("Notes"));
    expect(text()).toContain("Always answer briefly.");
    expect(text()).toContain("The project runs on Node 22.");
    expect(text()).not.toMatch(/\d+ B\b/);
    expect(text()).not.toContain("/ 4000");
    expect(memorySection(view.container).querySelector("[data-memory-near-full]")).toBeNull();

    const ruleRow = memoryEntryRow(view.container, "Always answer briefly.");
    expect(ruleRow.textContent).toContain("Owner");
    expect(ruleRow.textContent).toContain("From a message m1");
    const noteRow = memoryEntryRow(view.container, "The project runs on Node 22.");
    expect(noteRow.textContent).toContain("Bot");
    expect(noteRow.textContent).toContain("From a run r7");

    flush(() =>
      fireEvent.click(within(ruleRow).getByRole("button", { name: "Remove this memory entry" })),
    );
    await waitFor(() => expect(space.memoryRemoves).toEqual([{ bot: "b1", memory: "mem1" }]));
    await waitFor(() => expect(text()).not.toContain("Always answer briefly."));
    expect(text()).toContain("The project runs on Node 22.");

    flush(() =>
      fireEvent.click(
        within(memoryEntryRow(view.container, "The project runs on Node 22.")).getByRole("button", {
          name: "Remove this memory entry",
        }),
      ),
    );
    await waitFor(() =>
      expect(space.memoryRemoves).toEqual([
        { bot: "b1", memory: "mem1" },
        { bot: "b1", memory: "mem2" },
      ]),
    );
    await waitFor(() => expect(text()).toContain("Ask the Bot in a Chat to remember something."));
    expect(text()).not.toContain(" / 4000");
    expect(text()).not.toContain(" / 16000");
  });

  it("groups memory by kind and then by the scope it applies in", async () => {
    const userRule = memoryOf({
      memory: "mem5",
      scope: "user",
      scope_id: "h9",
      text: "Keep replies short.",
    });
    const secondUserRule = memoryOf({
      memory: "mem9",
      scope: "user",
      scope_id: "h10",
      text: "Prefer short answers.",
    });
    const ownerRule = memoryOf({ memory: "mem6", text: "Always answer briefly." });
    const secondOwnerRule = memoryOf({ memory: "mem8", text: "Use metric units." });
    const ownerNote = memoryOf({
      memory: "mem7",
      kind: "note",
      author: "b1",
      author_bot: true,
      text: "Project uses Node 22.",
    });
    const { view } = await mountMemoryTab({
      setup: (s) => {
        s.memories = {
          b1: [userRule, secondUserRule, ownerRule, secondOwnerRule, ownerNote],
        };
      },
    });

    const text = memorySection(view.container).textContent ?? "";
    expect(text.indexOf("Guidelines · Owner")).toBeGreaterThanOrEqual(0);
    expect(text.indexOf("Guidelines · User")).toBeGreaterThanOrEqual(0);
    expect(text.indexOf("Guidelines · Owner")).toBeLessThan(text.indexOf("Guidelines · User"));
    expect(text.indexOf("Guidelines · User")).toBeLessThan(text.indexOf("Notes · Owner"));
    expect(text).toContain("Guidelines · User (h9)");
    expect(text).toContain("Guidelines · User (h10)");
    expect(text).not.toContain("Guidelines · Group");
    expect(text).not.toContain("Notes · User");
    expect(memorySection(view.container).querySelector("[data-memory-near-full]")).toBeNull();
    expect(text).not.toContain(" / 4000");
    expect(text).not.toContain(" / 16000");
    expect(memoryEntryRow(view.container, "Always answer briefly.").textContent).toContain("Owner");
    expect(memoryEntryRow(view.container, "Keep replies short.").textContent).toContain("User");
  });

  it("shows removal only for a memory entry the User may clear", async () => {
    const { view } = await mountMemoryTab({
      setup: (s) => {
        s.memories = {
          b1: [
            memoryOf({ memory: "mem9", text: "The owner may clear this." }),
            memoryOf({
              memory: "mem10",
              text: "The owner may not clear this.",
              removable: false,
            }),
          ],
        };
      },
    });

    const removable = memoryEntryRow(view.container, "The owner may clear this.");
    const retained = memoryEntryRow(view.container, "The owner may not clear this.");
    expect(
      within(removable).getByRole("button", { name: "Remove this memory entry" }),
    ).toBeTruthy();
    expect(within(retained).queryByRole("button", { name: "Remove this memory entry" })).toBeNull();
    expect(within(removable).getByRole("button", { name: "Edit this memory entry" })).toBeTruthy();
    expect(within(retained).queryByRole("button", { name: "Edit this memory entry" })).toBeNull();
    expect(within(retained).getByText("The owner may not clear this.")).toBeTruthy();
  });

  it("shows a memory entry it does not read with its metadata only", async () => {
    const { view, space } = await mountMemoryTab({
      setup: (s) => {
        s.memories = {
          b1: [
            memoryOf({
              memory: "mem3",
              scope: "user",
              scope_id: "h9",
              author: "u2",
              readable: false,
              size: 777,
            }),
          ],
        };
      },
    });

    const row = memoryEntryRow(view.container, "User · From a message m1");
    expect(row.textContent).toContain("User");
    expect(row.textContent).toContain("From a message m1");
    expect(row.textContent).not.toContain("777");
    expect(within(row).queryByRole("button", { name: "Edit this memory entry" })).toBeNull();

    flush(() =>
      fireEvent.click(within(row).getByRole("button", { name: "Remove this memory entry" })),
    );
    await waitFor(() => expect(space.memoryRemoves).toEqual([{ bot: "b1", memory: "mem3" }]));
  });

  it("offers the add form with no entry and names what each kind may hold", async () => {
    const { view } = await mountMemoryTab();
    const section = memorySection(view.container);
    const text = section.textContent ?? "";
    expect(text).toContain("Ask the Bot in a Chat to remember something.");
    expect(text).toContain("Guidelines");
    expect(text).toContain("Notes");
    expect(text).not.toContain(" / 4000");
    expect(text).not.toContain(" / 16000");

    const kindGroup = within(section).getByRole("group", { name: "Kind" });
    const kindButtons = within(kindGroup).getAllByRole("button");
    expect(kindButtons[0]?.getAttribute("aria-pressed")).toBe("true");
    expect(kindButtons[1]?.getAttribute("aria-pressed")).toBe("false");
    const textarea = section.querySelector<HTMLTextAreaElement>('textarea[name="memory_text"]');
    expect(textarea?.value).toBe("");
    expect(
      within(section).getByRole<HTMLButtonElement>("button", { name: "Add memory" }).disabled,
    ).toBe(true);
  });

  it("adds an owner memory entry and reads the list again", async () => {
    const { view, space } = await mountMemoryTab();
    const section = memorySection(view.container);
    const textarea = memoryTextarea(section);
    flush(() => fireEvent.input(textarea, { target: { value: "Always answer briefly." } }));
    flush(() => fireEvent.click(within(section).getByRole("button", { name: "Add memory" })));

    await waitFor(() =>
      expect(space.memorySaves).toEqual([
        {
          bot: "b1",
          kind: "rule",
          scope: "owner",
          scope_id: null,
          text: "Always answer briefly.",
        },
      ]),
    );
    await waitFor(() => expect(section.textContent).toContain("Always answer briefly."));
    await waitFor(() => expect(textarea.value).toBe(""));
  });

  it("sends no memory write for text that is only space", async () => {
    const { view, space } = await mountMemoryTab();
    const section = memorySection(view.container);
    const textarea = memoryTextarea(section);
    flush(() => fireEvent.input(textarea, { target: { value: "   \n  " } }));
    const add = within(section).getByRole<HTMLButtonElement>("button", { name: "Add memory" });
    expect(add.disabled).toBe(true);
    flush(() => fireEvent.click(add));
    await drain();
    expect(space.memorySaves).toEqual([]);
  });

  it("adds a user entry for a User who does not own the Bot", async () => {
    const { view, space } = await mountMemoryTab({
      setup: (s) => {
        s.bot.owner = "u2";
        s.bot.access = { kind: "named", users: ["u1"] };
      },
    });
    const section = memorySection(view.container);
    const textarea = memoryTextarea(section);
    flush(() => fireEvent.input(textarea, { target: { value: "Keep replies short." } }));
    flush(() => fireEvent.click(within(section).getByRole("button", { name: "Add memory" })));

    await waitFor(() =>
      expect(space.memorySaves).toEqual([
        {
          bot: "b1",
          kind: "rule",
          scope: "user",
          scope_id: null,
          text: "Keep replies short.",
        },
      ]),
    );
  });

  it("edits a memory entry with its own kind, scope, and replacement", async () => {
    const { view, space } = await mountMemoryTab({
      setup: (s) => {
        s.memories = {
          b1: [
            memoryOf({
              memory: "mem5",
              scope: "owner",
              scope_id: null,
              text: "Keep replies short.",
            }),
          ],
        };
      },
    });

    const row = memoryEntryRow(view.container, "Keep replies short.");
    flush(() =>
      fireEvent.click(within(row).getByRole("button", { name: "Edit this memory entry" })),
    );
    const editor = memoryTextarea(view.container, "memory_edit_text");
    expect(editor.value).toBe("Keep replies short.");
    flush(() => fireEvent.input(editor, { target: { value: "Keep replies brief." } }));
    const save = within(closestForm(editor)).getByRole("button", { name: "Save" });
    flush(() => fireEvent.click(save));

    await waitFor(() =>
      expect(space.memorySaves).toEqual([
        {
          bot: "b1",
          kind: "rule",
          scope: "owner",
          scope_id: null,
          text: "Keep replies brief.",
          replaces: "mem5",
        },
      ]),
    );
    await waitFor(() =>
      expect(memorySection(view.container).textContent).toContain("Keep replies brief."),
    );
    expect(memorySection(view.container).textContent).not.toContain("Keep replies short.");
    expect(view.container.querySelector('[name="memory_edit_text"]')).toBeNull();
  });

  it("keeps the edit draft when the Space refuses the save", async () => {
    const { view, space } = await mountMemoryTab({
      setup: (s) => {
        s.memories = {
          b1: [memoryOf({ memory: "mem5", text: "Keep replies short." })],
        };
      },
    });

    const row = memoryEntryRow(view.container, "Keep replies short.");
    flush(() =>
      fireEvent.click(within(row).getByRole("button", { name: "Edit this memory entry" })),
    );
    const editor = memoryTextarea(view.container, "memory_edit_text");
    flush(() => fireEvent.input(editor, { target: { value: "Keep replies brief." } }));
    space.refuse.memory_save = new ProtocolError("forbidden", "The Space does not allow that.");
    flush(() => fireEvent.click(within(closestForm(editor)).getByRole("button", { name: "Save" })));

    await waitFor(() =>
      expect(view.getByRole("alert").textContent).toContain(
        "This Space does not allow that change.",
      ),
    );
    expect(editor.value).toBe("Keep replies brief.");
  });

  it("clears an accepted add draft when the follow-up read fails", async () => {
    const { view, space } = await mountMemoryTab();
    const section = memorySection(view.container);
    const textarea = memoryTextarea(section);
    flush(() => fireEvent.input(textarea, { target: { value: "Always answer briefly." } }));
    space.refuse.memory_list = new ProtocolError("internal", "The list is unavailable.");
    flush(() => fireEvent.click(within(section).getByRole("button", { name: "Add memory" })));

    await waitFor(() => expect(space.memorySaves).toHaveLength(1));
    await waitFor(() => expect(textarea.value).toBe(""));
  });

  it("shows a memory entry another client wrote", async () => {
    const { view, space, page } = await mountMemoryTab();
    const text = () => memorySection(view.container).textContent ?? "";
    expect(text()).toContain("Ask the Bot in a Chat to remember something.");

    space.memories = {
      b1: [
        memoryOf({
          memory: "mem4",
          kind: "note",
          author: "b1",
          author_bot: true,
          source: "r8",
          source_kind: "run",
          text: "Deploys run from main.",
        }),
      ],
    };
    page.memoryChanged("b1");
    await waitFor(() => expect(text()).toContain("Deploys run from main."));

    space.memories = { b1: [] };
    page.memoryChanged(null);
    await waitFor(() => expect(text()).toContain("Ask the Bot in a Chat to remember something."));
  });

  it("keeps the newest memory answer when two reads land out of order", async () => {
    const { view, space, page, opening } = await mountMemoryTab({
      setup: (s) => {
        s.memories = { b1: [memoryOf({ memory: "mem1", text: "Old rule." })] };
        s.holdMemories();
      },
      waitLoaded: false,
    });
    await waitFor(() => expect(space.memoryHolds).toHaveLength(1));

    space.memories = { b1: [memoryOf({ memory: "mem2", text: "New rule." })] };
    page.memoryChanged("b1");
    await waitFor(() => expect(space.memoryHolds).toHaveLength(2));

    // Newer read resolves first, older opening read resolves after it and is dropped.
    space.releaseMemoryRead(1);
    await drain();
    space.releaseMemoryRead(0);
    space.releaseMemories();
    await opening;

    await waitFor(() => expect(memorySection(view.container).textContent).toContain("New rule."));
    expect(memorySection(view.container).textContent).not.toContain("Old rule.");
  });

  it("does not lose a memory entry that lands while the page is opening", async () => {
    const { view, space, page, opening } = await mountMemoryTab({
      setup: (s) => {
        s.memories = { b1: [memoryOf({ memory: "mem1", text: "Old rule." })] };
        s.holdRules("b1");
      },
      waitLoaded: false,
    });
    await waitFor(() => expect(space.asked).toContain("memory_list"));
    await drain();
    expect(view.getByRole("status").textContent).toContain("Loading the Bot…");

    space.memories = { b1: [memoryOf({ memory: "mem2", text: "New rule." })] };
    page.memoryChanged("b1");
    await waitFor(() =>
      expect(space.asked.filter((name) => name === "memory_list")).toHaveLength(2),
    );

    space.releaseRules();
    await opening;
    await waitFor(() => expect(memorySection(view.container).textContent).toContain("New rule."));
    expect(memorySection(view.container).textContent).not.toContain("Old rule.");
  });
});
