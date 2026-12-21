import { cleanup, fireEvent, render, waitFor, within } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";
import type { Bot, BotAccess, Commands, Computer, MemoryList, Model } from "@/shared/api";
import { setLocale, t } from "@/shared/i18n";
import { closeShortcutLayer, forgetShortcutLayers } from "@/shared/lib/interaction";
import { FakeCommands, space } from "@/test/fakeSpace";
import { emptyStandingWork } from "../../model/standing";
import BotPanel from "../BotPanel";

const memories = (): MemoryList => ({ entries: [], used: {}, limits: {} });

interface Options {
  bot?: Bot;
  initialTab?: "info" | "share";
  soloLocal?: boolean;
  mobile?: boolean;
  memories?: MemoryList;
  models?: Model[];
  allowPersonalProviders?: boolean;
  computer?: Computer | null;
  computers?: Computer[];
  onRename?: (name: string) => Promise<boolean>;
  onInstructions?: (text: string) => Promise<boolean>;
  onRequestDelete?: () => void;
  onAccess?: (access: BotAccess) => void | Promise<unknown>;
  onOpenComputerSettings?: (computer: string) => void;
  standingSupported?: boolean;
}

function renderPanel(options: Options = {}) {
  const commands = new FakeCommands() as unknown as Commands;
  const answer = vi.fn(async () => true);
  const standing = emptyStandingWork();
  standing.supported = options.standingSupported ?? true;
  return render(() => (
    <BotPanel
      initialTab={options.initialTab}
      soloLocal={options.soloLocal}
      mobile={options.mobile}
      account={space.account}
      boards={[]}
      commands={commands}
      bot={options.bot ?? space.bot}
      computer={options.computer ?? null}
      computers={options.computers ?? []}
      models={options.models ?? []}
      providers={[]}
      allowPersonalProviders={options.allowPersonalProviders}
      rules={[]}
      memories={options.memories ?? memories()}
      users={[]}
      skills={[]}
      mcps={[]}
      status="idle"
      activity={null}
      busy={false}
      error={null}
      onClose={() => {}}
      onRename={options.onRename ?? answer}
      onDescription={answer}
      onInstructions={options.onInstructions ?? answer}
      onPicture={answer}
      onAccess={options.onAccess ?? (() => {})}
      onResponseMode={answer}
      onManagePlugins={() => {}}
      onOpenComputerSettings={options.onOpenComputerSettings}
      onRequestDelete={options.onRequestDelete ?? (() => {})}
      onModel={answer}
      onGrantAdd={() => {}}
      onGrantRemove={() => {}}
      onReadGrantAdd={() => {}}
      onReadGrantRemove={() => {}}
      onFullAccess={() => {}}
      onMove={() => {}}
      onReset={() => {}}
      onRuleAdd={() => {}}
      onRulesRemove={() => {}}
      onMemoryRemove={() => {}}
      onMemorySave={answer}
      standing={standing}
      onStandingLoad={() => {}}
      onStandingHistory={() => {}}
      onStandingPause={() => {}}
      onStandingRun={() => {}}
      onStandingRemove={async () => {}}
      onStandingEdit={() => {}}
      notificationBusy={() => false}
      notificationMuted={() => false}
      onNotificationMute={answer}
      groupIds={[]}
    />
  ));
}

function panel(view: { container: HTMLElement }): HTMLElement {
  const element = view.container.querySelector<HTMLElement>(".bot-panel");
  if (!element) throw new Error("no Bot settings panel");
  return element;
}

function field(
  view: { container: HTMLElement },
  name: string,
): HTMLInputElement | HTMLTextAreaElement {
  const element = view.container.querySelector<HTMLInputElement | HTMLTextAreaElement>(
    `[name="${name}"]`,
  );
  if (!element) throw new Error(`no field ${name}`);
  return element;
}

function type(view: { container: HTMLElement }, name: string, value: string): void {
  flush(() => fireEvent.input(field(view, name), { target: { value } }));
}

function leave(view: { container: HTMLElement }, name: string): void {
  flush(() => fireEvent.blur(field(view, name)));
}

beforeAll(() => {
  setLocale("en-US");
});

beforeEach(() => {
  setLocale("en-US");
  space.reset();
  space.holds = {};
  space.refuse = {};
});

afterEach(() => {
  cleanup();
  forgetShortcutLayers();
  history.replaceState(null, "", "/");
});

describe("the Bot settings home", () => {
  it("opens on the identity, instructions, and preference rows", async () => {
    space.bot.instructions = "Keep answers brief.";
    const view = renderPanel();

    expect(panel(view).getAttribute("data-bot-section")).toBe("info");
    expect(view.container.querySelector(".page__titles h1")?.textContent).toBe("Bot settings");
    expect(field(view, "bot_name").value).toBe("Scout");
    expect((field(view, "bot_instructions") as HTMLTextAreaElement).value).toBe(
      "Keep answers brief.",
    );
    expect(view.container.textContent).toContain("Memory");
    expect(view.container.textContent).toContain("Model");
    expect(view.container.textContent).toContain("My notifications");
    expect(view.container.textContent).toContain("Who can use it");
    expect(view.container.querySelector('[data-bot-tab="share"]')).toBeTruthy();
    expect(view.container.querySelector('[data-bot-tab="standing"]')).toBeTruthy();
    expect(view.container.textContent).toContain("Usage & runs");
    // Low-frequency tools and permissions stay folded until asked for.
    expect(view.container.querySelector("[data-bot-advanced-panel]")).toBeNull();
    flush(() =>
      fireEvent.click(view.container.querySelector("[data-bot-advanced]") as HTMLButtonElement),
    );
    await waitFor(() =>
      expect(view.container.querySelector('[data-bot-tab="computer"]')).toBeTruthy(),
    );
    expect(view.container.textContent).toContain("Run Computer");
    expect(view.container.textContent).toContain("Tools & credentials");
    expect(view.container.textContent).toContain("Usage & runs");
    expect(view.container.textContent).toContain("Approval rules");
    expect(view.container.textContent).toContain("Automations");
  });

  it("keeps Advanced folded after returning from Usage & runs or Automations", async () => {
    const view = renderPanel();
    expect(view.container.querySelector("[data-bot-advanced-panel]")).toBeNull();

    for (const tab of ["activity", "standing"] as const) {
      const row = view.container.querySelector<HTMLButtonElement>(`[data-bot-tab="${tab}"]`);
      if (!row) throw new Error(`no ${tab} row`);
      flush(() => fireEvent.click(row));
      await waitFor(() => expect(panel(view).getAttribute("data-bot-section")).toBe(tab));
      const back = view.container.querySelector<HTMLButtonElement>("[data-bot-back]");
      if (!back) throw new Error("no back control");
      flush(() => fireEvent.click(back));
      await waitFor(() => expect(panel(view).getAttribute("data-bot-section")).toBe("info"));
      expect(view.container.querySelector("[data-bot-advanced-panel]")).toBeNull();
      expect(
        view.container.querySelector("[data-bot-advanced]")?.getAttribute("aria-expanded"),
      ).toBe("false");
    }
  });

  it("hides who can use it and sends the access page home in a personal Local Deployment", () => {
    const view = renderPanel({ soloLocal: true, initialTab: "share" });
    expect(panel(view).getAttribute("data-bot-section")).toBe("info");
    expect(view.container.querySelector('[data-bot-tab="share"]')).toBeNull();
    expect(view.container.textContent).not.toContain("Who can use it");
    // The Group response mode stays reachable on the settings home.
    expect(view.container.querySelector('fieldset[aria-label="Group response mode"]')).toBeTruthy();
    view.unmount();

    // A phone section recorded before this Deployment also falls back home.
    history.pushState({ view: "bots", bot: space.bot.id, nehaBotSection: "share" }, "");
    const remembered = renderPanel({ soloLocal: true, mobile: true });
    expect(panel(remembered).getAttribute("data-bot-section")).toBe("info");
    expect(
      remembered.container.querySelector('fieldset[aria-label="Group response mode"]'),
    ).toBeTruthy();
  });

  it("keeps Personal Models available to a saved-private Bot after an unsaved sharing draft", async () => {
    const base = space.models[0];
    if (!base) throw new Error("no default Model");
    const personal: Model = {
      ...base,
      id: "personal-1",
      name: "personal-1",
      display_name: "Personal One",
      scope: "personal",
      is_default: false,
    };
    space.bot.access = { kind: "owner_only" };
    space.bot.model = personal.id;
    const view = renderPanel({ mobile: true, initialTab: "share", models: [personal] });
    const everyone = view.getByRole("radio", {
      name: t("bot.access.everyone"),
    }) as HTMLInputElement;
    flush(() => fireEvent.click(everyone));
    await waitFor(() =>
      expect(view.container.textContent).toContain(t("bot.access.personalModelWarning")),
    );

    const back = view.container.querySelector<HTMLButtonElement>(".bot-panel__back");
    if (!back) throw new Error("no back control");
    flush(() => fireEvent.click(back));
    await waitFor(() => expect(panel(view).getAttribute("data-bot-section")).toBe("info"));
    const trigger = view.container.querySelector<HTMLButtonElement>(".bot-model__trigger");
    if (!trigger) throw new Error("no Model trigger");
    flush(() => fireEvent.click(trigger));
    await waitFor(() => expect(document.querySelector(".bot-model__picker")).toBeTruthy());
    const picker = document.querySelector<HTMLElement>(".bot-model__picker")!;
    expect(picker.textContent).toContain("Personal One");
  });

  it("shows saved memory and Personal Model notes only when access shares", async () => {
    const base = space.models[0];
    if (!base) throw new Error("no default Model");
    const personal: Model = {
      ...base,
      id: "personal-1",
      name: "personal-1",
      display_name: "Personal One",
      scope: "personal",
      is_default: false,
    };
    space.bot.owner_memory_count = 2;
    space.bot.uses_personal_model = true;
    const view = renderPanel({ initialTab: "share", models: [personal] });

    // A private Bot stays quiet.
    expect(view.container.querySelector("[data-shared-memory-note]")).toBeNull();
    expect(view.container.querySelector("[data-personal-model-note]")).toBeNull();

    const everyone = view.getByRole("radio", {
      name: t("bot.access.everyone"),
    }) as HTMLInputElement;
    flush(() => fireEvent.click(everyone));

    await waitFor(() =>
      expect(view.container.querySelector("[data-shared-memory-note]")?.textContent).toContain(
        t("bot.share.memoryNote", { count: 2 }),
      ),
    );
    expect(view.container.querySelector("[data-personal-model-note]")?.textContent).toContain(
      t("bot.share.switchModel"),
    );

    // The Model switch opens the settings home where the Model lives.
    const switchModel = [...view.container.querySelectorAll<HTMLButtonElement>("button")].find(
      (button) => button.textContent?.trim() === t("bot.share.switchModel"),
    );
    if (!switchModel) throw new Error("no switch-model control");
    flush(() => fireEvent.click(switchModel));
    await waitFor(() => expect(panel(view).getAttribute("data-bot-section")).toBe("info"));
    expect(view.container.querySelector(".bot-model__trigger")).toBeTruthy();

    // The memory action opens the Memory page.
    flush(() =>
      fireEvent.click(view.container.querySelector('[data-bot-tab="share"]') as HTMLButtonElement),
    );
    await waitFor(() => expect(panel(view).getAttribute("data-bot-section")).toBe("share"));
    const memoryAction = [...view.container.querySelectorAll<HTMLButtonElement>("button")].find(
      (button) => button.textContent?.trim() === t("bot.share.memoryAction"),
    );
    if (!memoryAction) throw new Error("no memory action control");
    flush(() => fireEvent.click(memoryAction));
    await waitFor(() => expect(panel(view).getAttribute("data-bot-section")).toBe("memory"));
  });

  it("omits Personal Models from the chooser when the Space policy disables them", async () => {
    const base = space.models[0];
    if (!base) throw new Error("no default Model");
    const personal: Model = {
      ...base,
      id: "personal-1",
      name: "personal-1",
      display_name: "Personal One",
      scope: "personal",
      is_default: false,
    };
    const view = renderPanel({
      models: [...space.models, personal],
      allowPersonalProviders: false,
    });
    const trigger = view.container.querySelector<HTMLButtonElement>(".bot-model__trigger");
    if (!trigger) throw new Error("no Model trigger");
    flush(() => fireEvent.click(trigger));
    await waitFor(() => expect(document.querySelector(".bot-model__picker")).toBeTruthy());
    const picker = document.querySelector<HTMLElement>(".bot-model__picker");
    expect(picker?.textContent).not.toContain("Personal One");
    expect(picker?.textContent).toContain(space.models[0]?.display_name ?? "");
  });

  it("saves the instructions when the editor loses focus and swaps Undo and Redo", async () => {
    space.bot.instructions = "Keep answers brief.";
    const onInstructions = vi.fn(async () => true);
    const view = renderPanel({ onInstructions });

    const instructions = field(view, "bot_instructions") as HTMLTextAreaElement;
    type(view, "bot_instructions", "Keep answers brief.\nUse one example.");
    leave(view, "bot_instructions");
    expect(instructions.value).toBe("Keep answers brief.\nUse one example.");

    await waitFor(() =>
      expect(onInstructions).toHaveBeenLastCalledWith("Keep answers brief.\nUse one example."),
    );
    await waitFor(() =>
      expect(view.container.querySelector("[data-bot-instructions-saved]")?.textContent).toContain(
        "Saved",
      ),
    );
    const undo = view.container.querySelector<HTMLButtonElement>("[data-bot-instructions-undo]");
    expect(undo?.textContent).toBe("Undo");

    flush(() => fireEvent.click(undo as HTMLButtonElement));
    await waitFor(() => expect(onInstructions).toHaveBeenLastCalledWith("Keep answers brief."));
    await waitFor(() =>
      expect(view.container.querySelector("[data-bot-instructions-undo]")?.textContent).toBe(
        "Redo",
      ),
    );

    flush(() =>
      fireEvent.click(
        view.container.querySelector("[data-bot-instructions-undo]") as HTMLButtonElement,
      ),
    );
    await waitFor(() =>
      expect(onInstructions).toHaveBeenLastCalledWith("Keep answers brief.\nUse one example."),
    );
    await waitFor(() =>
      expect(view.container.querySelector("[data-bot-instructions-undo]")?.textContent).toBe(
        "Undo",
      ),
    );
  });

  it("keeps the typed instructions when the Space refuses the save", async () => {
    space.bot.instructions = "Keep answers brief.";
    const onInstructions = vi.fn(async () => false);
    const view = renderPanel({ onInstructions });

    const instructions = field(view, "bot_instructions") as HTMLTextAreaElement;
    type(view, "bot_instructions", "Say less.");
    leave(view, "bot_instructions");

    await waitFor(() =>
      expect(view.container.querySelector("[data-bot-instructions-error]")).toBeTruthy(),
    );
    expect(instructions.value).toBe("Say less.");
  });

  it("renames the Bot on blur and never sends an empty name", async () => {
    const onRename = vi.fn(async () => true);
    const view = renderPanel({ onRename });

    type(view, "bot_name", "Nova");
    leave(view, "bot_name");
    expect(onRename).toHaveBeenCalledWith("Nova");

    await waitFor(() => expect(field(view, "bot_name").disabled).toBe(false));
    type(view, "bot_name", "");
    leave(view, "bot_name");
    expect(onRename).toHaveBeenCalledTimes(1);
    expect(view.container.textContent).toContain("Give the Bot a name.");
  });

  it("puts the name back when the Space refuses the rename", async () => {
    const view = renderPanel({ onRename: vi.fn(async () => false) });

    type(view, "bot_name", "Nova");
    leave(view, "bot_name");

    await waitFor(() => expect(field(view, "bot_name").value).toBe("Scout"));
  });

  it("folds the owner-only actions into the more menu", async () => {
    const onRequestDelete = vi.fn();
    const view = renderPanel({ onRequestDelete });
    const trigger = view.container.querySelector<HTMLButtonElement>("[data-bot-more] button");
    expect(trigger).toBeTruthy();
    flush(() => fireEvent.click(trigger as HTMLButtonElement));
    await waitFor(() =>
      expect(view.baseElement.querySelectorAll('[role="menuitem"]').length).toBeGreaterThan(0),
    );
    const labels = [...view.baseElement.querySelectorAll('[role="menuitem"]')].map(
      (item) => item.textContent,
    );
    expect(labels).not.toContain("Set as Primary Bot");
    expect(labels).toContain("Manage plugins");
    expect(labels).toContain("Delete Bot");
    const remove = [
      ...view.baseElement.querySelectorAll<HTMLButtonElement>('[role="menuitem"]'),
    ].find((item) => item.textContent === "Delete Bot");
    flush(() => fireEvent.click(remove as HTMLButtonElement));
    expect(onRequestDelete).toHaveBeenCalled();
  });

  it("shows a Bot shared with another User read-only", () => {
    const view = renderPanel({ bot: { ...space.bot, owner: "u2" } });

    expect(view.container.querySelector('[name="bot_name"]')).toBeNull();
    expect(view.container.querySelector("[data-bot-picture]")).toBeNull();
    expect(view.container.querySelector("[data-bot-more]")).toBeNull();
    expect(view.container.textContent).toContain("No instructions.");
  });

  it("opens a detail page and steps back to the home", async () => {
    const view = renderPanel();

    flush(() =>
      fireEvent.click(view.container.querySelector('[data-bot-tab="memory"]') as HTMLButtonElement),
    );
    await waitFor(() => expect(panel(view).getAttribute("data-bot-section")).toBe("memory"));
    await waitFor(() =>
      expect(view.container.querySelector('[data-bot-page="memory"] h2')?.textContent).toBe(
        "Memory",
      ),
    );

    flush(() =>
      fireEvent.click(view.container.querySelector("[data-bot-back]") as HTMLButtonElement),
    );
    await waitFor(() => expect(panel(view).getAttribute("data-bot-section")).toBe("info"));
    expect(view.container.querySelector(".page__titles h1")?.textContent).toBe("Bot settings");
  });

  it("steps a detail page back with Escape", async () => {
    const view = renderPanel();
    flush(() =>
      fireEvent.click(view.container.querySelector('[data-bot-tab="memory"]') as HTMLButtonElement),
    );
    await waitFor(() => expect(panel(view).getAttribute("data-bot-section")).toBe("memory"));

    flush(() => expect(closeShortcutLayer()).toBe(true));
    await waitFor(() => expect(panel(view).getAttribute("data-bot-section")).toBe("info"));
  });

  it("reports how many memories the Bot keeps", () => {
    const view = renderPanel({
      memories: {
        used: { rule: 0, note: 0 },
        limits: { rule: 4096, note: 4096 },
        entries: [
          {
            memory: "m1",
            kind: "note",
            scope: "owner",
            scope_id: null,
            author: "u1",
            author_bot: false,
            text: "One",
            size: 3,
            removable: true,
            readable: true,
            source_kind: "message",
            source: "h1",
          },
          {
            memory: "m2",
            kind: "note",
            scope: "owner",
            scope_id: null,
            author: "u1",
            author_bot: false,
            text: "Two",
            size: 3,
            removable: true,
            readable: true,
            source_kind: "message",
            source: "h1",
          },
        ],
      },
    });
    expect(view.container.querySelector('[data-bot-tab="memory"]')?.textContent).toContain(
      "2 entries",
    );
  });

  it("explains beside the Bot that the Primary Bot manages the Space", () => {
    const primary = renderPanel({ bot: { ...space.bot, primary: true } });
    expect(primary.container.querySelector("[data-bot-primary-note]")?.textContent).toContain(
      "let it manage your Bots, Groups, and Boards",
    );
    cleanup();
    const other = renderPanel();
    expect(other.container.querySelector("[data-bot-primary-note]")).toBeNull();
  });

  it("hides the access editor and Delete action for the Primary Bot", async () => {
    const view = renderPanel({ bot: { ...space.bot, primary: true }, initialTab: "share" });
    expect(panel(view).getAttribute("data-bot-section")).toBe("info");
    expect(view.container.querySelector('[data-bot-tab="share"]')).toBeNull();
    expect(view.container.textContent).not.toContain("Who can use it");
    expect(view.container.querySelector("[data-bot-primary-shared]")).toBeNull();

    const trigger = view.container.querySelector<HTMLButtonElement>("[data-bot-more] button");
    flush(() => fireEvent.click(trigger as HTMLButtonElement));
    await waitFor(() =>
      expect(view.baseElement.querySelectorAll('[role="menuitem"]').length).toBeGreaterThan(0),
    );
    const labels = [...view.baseElement.querySelectorAll('[role="menuitem"]')].map((item) =>
      item.textContent?.trim(),
    );
    expect(labels).toContain("Manage plugins");
    expect(labels).not.toContain("Delete Bot");
    expect(labels).not.toContain("Set as Primary Bot");
    expect(labels).not.toContain("Primary Bot");
  });

  it("offers to take back an earlier share on the Primary Bot in one press", async () => {
    const onAccess = vi.fn(async () => {});
    const view = renderPanel({
      bot: {
        ...space.bot,
        primary: true,
        access: { kind: "named", users: ["u2"] },
      },
      onAccess,
    });
    const block = view.container.querySelector<HTMLElement>("[data-bot-primary-shared]");
    if (!block) throw new Error("no primary share block");
    expect(block.textContent).toContain(
      "This Primary Bot keeps an earlier share setting. Take it back so only you can use it.",
    );
    const reclaim = block.querySelector<HTMLButtonElement>("button");
    if (!reclaim) throw new Error("no reclaim button");
    flush(() => fireEvent.click(reclaim));
    await waitFor(() => expect(onAccess).toHaveBeenCalledWith({ kind: "owner_only" }));
  });
});

describe("the Bot's Home Computer", () => {
  const localComputer = (overrides: Partial<Computer> = {}): Computer => ({
    id: "p1",
    owner: "u1",
    kind: "local",
    online: true,
    workspace: "/work",
    name: "Studio Laptop",
    sharing: "exclusive",
    space: false,
    screen: false,
    app_control: false,
    permissions: [],
    asleep: false,
    starting: false,
    supports_grants: true,
    supports_full_access: true,
    supports_cwd: true,
    path_style: "posix",
    sandboxed: false,
    ...overrides,
  });

  it("warns about an unpaired Home Computer and opens the move flow", async () => {
    const unpaired = localComputer({ paired: false, online: true });
    const other = localComputer({
      id: "p9",
      name: "Travel Laptop",
      paired: true,
      online: false,
    });
    const view = renderPanel({
      bot: { ...space.bot, computer: "p1" },
      computer: unpaired,
      computers: [unpaired, other],
    });

    const warning = view.container.querySelector<HTMLElement>("[data-bot-unpaired]");
    if (!warning) throw new Error("no unpaired Computer warning");
    expect(warning.textContent).toContain(
      "This Bot's computer is no longer paired with this Space.",
    );

    // The home's Computer row also refuses to present the machine as runnable.
    flush(() =>
      fireEvent.click(view.container.querySelector("[data-bot-advanced]") as HTMLButtonElement),
    );
    await waitFor(() =>
      expect(view.container.querySelector('[data-bot-tab="computer"]')).toBeTruthy(),
    );
    expect(view.container.querySelector('[data-bot-tab="computer"]')?.textContent).toContain(
      "Not paired",
    );

    // The banner's direct entry opens the Computer page, where the existing
    // move control lists the other paired Computer.
    flush(() => fireEvent.click(view.getByRole("button", { name: "Move computer" })));
    await waitFor(() => expect(panel(view).getAttribute("data-bot-section")).toBe("computer"));
    const detail = await waitFor(() => {
      const page = view.container.querySelector<HTMLElement>('[data-bot-page="computer"]');
      if (!page) throw new Error("no Computer page");
      return page;
    });
    expect(detail.textContent).toContain("Not paired");
    expect(detail.textContent).not.toContain("Online");
    const target = detail.querySelector<HTMLSelectElement>('select[name="move_target"]');
    expect([...(target?.options ?? [])].map((option) => option.value)).toEqual(["", "p9"]);
  });

  it("shows no unpaired warning for a paired Home Computer", () => {
    const paired = localComputer({ paired: true });
    const view = renderPanel({
      bot: { ...space.bot, computer: "p1" },
      computer: paired,
      computers: [paired],
    });
    expect(view.container.querySelector("[data-bot-unpaired]")).toBeNull();
    expect(view.queryByRole("button", { name: "Move computer" })).toBeNull();
  });

  it("keeps the warning when only the refreshed Computer list says unpaired", () => {
    const stale = localComputer({ paired: true, online: true });
    const refreshed = localComputer({ paired: false, online: false });
    const view = renderPanel({
      bot: { ...space.bot, computer: "p1" },
      computer: stale,
      computers: [refreshed],
    });
    expect(view.container.querySelector("[data-bot-unpaired]")).toBeTruthy();
  });

  it("shows local tools from the Bot's Computer and opens that Computer's settings", async () => {
    const onOpenComputerSettings = vi.fn();
    const computer = localComputer({
      mcp_servers: [
        { name: "alpha", state: "running", tool_count: 3 },
        { name: "beta", state: "idle" },
      ],
    });
    const view = renderPanel({
      bot: { ...space.bot, computer: "p1" },
      computer,
      computers: [computer],
      onOpenComputerSettings,
    });
    flush(() =>
      fireEvent.click(view.container.querySelector("[data-bot-advanced]") as HTMLButtonElement),
    );
    await waitFor(() =>
      expect(view.container.querySelector('[data-bot-tab="tools"]')).toBeTruthy(),
    );
    flush(() =>
      fireEvent.click(view.container.querySelector('[data-bot-tab="tools"]') as HTMLButtonElement),
    );
    const group = await waitFor(() => {
      const found = view.container.querySelector<HTMLElement>(".bot-tools-computer");
      if (!found) throw new Error("no local tools group");
      return found;
    });
    expect(group.textContent).toContain("Local tools from Studio Laptop");
    expect(group.textContent).toContain("alpha");
    expect(group.textContent).toContain("Running");
    expect(group.textContent).toContain("3 tools");
    expect(group.textContent).toContain("beta");
    expect(group.textContent).toContain("Idle");
    expect(group.textContent).toContain("Tool count unavailable");
    // The Space's own plugins stay above the Computer's local tools.
    expect(view.container.textContent).toContain("Manage plugins");
    flush(() =>
      fireEvent.click(within(group).getByRole("button", { name: "Open Studio Laptop settings" })),
    );
    expect(onOpenComputerSettings).toHaveBeenCalledWith("p1");
  });

  it("keeps the local-tools group hidden when the Computer reported no MCP servers", async () => {
    const computer = localComputer({ mcp_servers: [] });
    const view = renderPanel({
      bot: { ...space.bot, computer: "p1" },
      computer,
      computers: [computer],
    });
    flush(() =>
      fireEvent.click(view.container.querySelector("[data-bot-advanced]") as HTMLButtonElement),
    );
    await waitFor(() =>
      expect(view.container.querySelector('[data-bot-tab="tools"]')).toBeTruthy(),
    );
    flush(() =>
      fireEvent.click(view.container.querySelector('[data-bot-tab="tools"]') as HTMLButtonElement),
    );
    await waitFor(() =>
      expect(view.container.querySelector(".bot-panel")?.getAttribute("data-bot-section")).toBe(
        "tools",
      ),
    );
    expect(view.container.querySelector(".bot-tools-computer")).toBeNull();
    expect(view.container.textContent).not.toContain("Local tools from");
  });

  it("shows a refused local MCP configuration with a link into the Computer's settings", async () => {
    const onOpenComputerSettings = vi.fn();
    const computer = localComputer({
      mcp_servers: [],
      mcp_error: "mcp.json must be private to its owner (run `chmod 600 /home/ada/.neha/mcp.json`)",
    });
    const view = renderPanel({
      bot: { ...space.bot, computer: "p1" },
      computer,
      computers: [computer],
      onOpenComputerSettings,
    });
    flush(() =>
      fireEvent.click(view.container.querySelector("[data-bot-advanced]") as HTMLButtonElement),
    );
    await waitFor(() =>
      expect(view.container.querySelector('[data-bot-tab="tools"]')).toBeTruthy(),
    );
    flush(() =>
      fireEvent.click(view.container.querySelector('[data-bot-tab="tools"]') as HTMLButtonElement),
    );
    const group = await waitFor(() => {
      const found = view.container.querySelector<HTMLElement>(".bot-tools-computer");
      if (!found) throw new Error("no local tools group");
      return found;
    });
    expect(group.querySelector(".bot-tools-computer__error")?.textContent).toBe(
      "The Computer's MCP configuration was refused: the MCP configuration must be private to its owner",
    );
    expect(group.textContent).not.toContain("mcp.json");
    expect(group.textContent).not.toContain("/home/ada");
    flush(() =>
      fireEvent.click(within(group).getByRole("button", { name: "Open Studio Laptop settings" })),
    );
    expect(onOpenComputerSettings).toHaveBeenCalledWith("p1");
  });
});
