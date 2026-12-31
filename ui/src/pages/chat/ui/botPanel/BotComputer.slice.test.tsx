import { cleanup, fireEvent, render, waitFor, within } from "@solidjs/testing-library";
import { createSignal, createStore, flush } from "solid-js";
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";
import type { Commands, Model, Provider } from "@/shared/api";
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

async function mountComputerTab(setup?: (space: FakeSpace) => void) {
  const { space, createCommands } = createFakeSpace();
  setup?.(space);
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
        grantFolder: async (path) => {
          await page.updateBot({ grant_add: path });
        },
        dropGrant: async (path) => {
          await page.updateBot({ grant_remove: path });
        },
        grantReadFolder: async (path) => {
          await page.updateBot({ read_grant_add: path });
        },
        dropReadGrant: async (path) => {
          await page.updateBot({ read_grant_remove: path });
        },
        setFullAccess: async (on) => {
          await page.updateBot(
            on ? { full_access: true, full_access_consent: 1 } : { full_access: false },
          );
        },
        moveBotTo: (computer) => page.moveBotTo(computer),
        resetWorkspace: async () => {
          const computer = chatState.pageBot?.computer;
          if (!computer) return;
          setManaging(true);
          try {
            await typedCommands.command("computer_reset", { computer });
          } finally {
            setManaging(false);
          }
        },
        removeRules: (rules) => page.removeRules(rules),
        saveMemory: (write) => page.saveMemory(write),
        removeMemory: (memory) => page.removeMemory(memory),
        loadAutomations: () => {},
      }}
      nav={{
        initialTab: () => "computer",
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

  await page.selectPageBot(space.bot);
  await waitFor(() =>
    expect(
      view.container.querySelector<HTMLElement>("[data-bot-section]")?.dataset.botSection,
    ).toBe("computer"),
  );
  await waitFor(() => expect(view.getByRole("region", { name: "Computer" })).toBeTruthy());

  return { view, space };
}

function detailValue(section: HTMLElement, label: string): string {
  const labelNode = Array.from(section.querySelectorAll<HTMLElement>("span")).find(
    (node) => node.textContent === label && node.parentElement?.nextElementSibling !== null,
  );
  const valueNode = labelNode?.parentElement?.nextElementSibling;
  if (!valueNode) throw new Error(`no value for row ${label}`);
  return valueNode.textContent ?? "";
}

beforeAll(() => setLocale("en-US"));
beforeEach(() => setLocale("en-US"));
afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
  forgetShortcutLayers();
});

describe("BotPanel Computer tab slice", () => {
  it("grants a folder and takes the grant away", async () => {
    const { view, space } = await mountComputerTab((s) => {
      s.bot.grants = ["/data"];
    });
    const permissions = () => view.getByRole("region", { name: "What it may do" });
    expect(permissions().textContent).toContain("/data");

    flush(() => fireEvent.click(view.getByRole("button", { name: "Remove /data" })));
    await waitFor(() => expect(space.updates).toHaveLength(1));
    expect(space.updates[0]).toMatchObject({ bot: "b1", grant_remove: "/data" });
    await waitFor(() => expect(permissions().textContent).toContain("No folder is granted."));

    const grantInput = view.container.querySelector<HTMLInputElement>('input[name="grant_path"]');
    if (!grantInput) throw new Error("no grant_path input");
    flush(() => fireEvent.input(grantInput, { target: { value: "/data/project" } }));
    const grantForm = grantInput.closest("form");
    if (!grantForm) throw new Error("no grant form");
    const addButton = within(grantForm).getByRole<HTMLButtonElement>("button", {
      name: "Add",
    });
    await waitFor(() => expect(addButton.disabled).toBe(false));
    flush(() => fireEvent.click(addButton));
    await waitFor(() => expect(space.updates).toHaveLength(2));
    expect(space.updates[1]).toMatchObject({ grant_add: "/data/project" });
    await waitFor(() => expect(permissions().textContent).toContain("/data/project"));
  });

  it("keeps read-only grants in their own list and can revoke them", async () => {
    const { view, space } = await mountComputerTab((s) => {
      s.bot.grants = ["/data"];
      s.bot.read_grants = ["/data/reference"];
    });
    const permissions = view.getByRole("region", { name: "What it may do" });
    expect(permissions.textContent).toContain("Read & write folders");
    expect(permissions.textContent).toContain("Read-only folders");
    expect(permissions.textContent).toContain("/data/reference");

    flush(() =>
      fireEvent.click(
        view.getByRole("button", { name: "Remove read-only access to /data/reference" }),
      ),
    );
    await waitFor(() => expect(space.updates).toHaveLength(1));
    expect(space.updates[0]).toMatchObject({
      bot: "b1",
      read_grant_remove: "/data/reference",
    });

    const readInput = view.container.querySelector<HTMLInputElement>(
      'input[name="read_grant_path"]',
    );
    if (!readInput) throw new Error("no read_grant_path input");
    flush(() => fireEvent.input(readInput, { target: { value: "/data/docs" } }));
    const addButton = readInput
      .closest("form")
      ?.querySelector<HTMLButtonElement>('button[type="submit"]');
    if (!addButton) throw new Error("no read-only grant submit button");
    await waitFor(() => expect(addButton.disabled).toBe(false));
    flush(() => fireEvent.click(addButton));
    await waitFor(() => expect(space.updates).toHaveLength(2));
    expect(space.updates[1]).toMatchObject({ bot: "b1", read_grant_add: "/data/docs" });
  });

  it("asks twice before it lets a Bot write everywhere", async () => {
    const { view, space } = await mountComputerTab();
    const fullAccess = view.container.querySelector<HTMLInputElement>('input[name="full_access"]');
    if (!fullAccess) throw new Error("no full_access switch");
    const fullAccessStatus = () => fullAccess.closest("label")?.textContent ?? "";

    // The switch arms the risk first and writes nothing yet.
    flush(() => fireEvent.click(fullAccess));
    expect(space.updates).toHaveLength(0);
    const risk = () => view.container.querySelector("fieldset legend")?.textContent ?? "";
    await waitFor(() => expect(risk()).toContain("read and change any file"));
    expect(fullAccessStatus()).toContain("Full access is off.");
    expect(fullAccessStatus()).not.toContain("Full access is on.");
    expect(risk()).toContain("saved pairing");
    expect(risk()).toContain("machine token");
    expect(risk()).toContain("command-line sign-in sessions");
    expect(risk()).not.toContain("~/.config/neha");
    expect(view.getByRole("button", { name: "Turn on full access" })).toBeTruthy();

    // Canceling leaves the Bot untouched.
    flush(() => fireEvent.click(view.getByRole("button", { name: "Cancel" })));
    await waitFor(() => expect(view.container.querySelector("fieldset")).toBeNull());
    expect(space.updates).toHaveLength(0);

    // Confirming sends the owner's consent at the current version.
    flush(() => fireEvent.click(fullAccess));
    expect(fullAccessStatus()).toContain("Full access is off.");
    flush(() => fireEvent.click(view.getByRole("button", { name: "Turn on full access" })));
    await waitFor(() => expect(space.updates).toHaveLength(1));
    expect(space.updates[0]).toMatchObject({
      bot: "b1",
      full_access: true,
      full_access_consent: 1,
    });
    await waitFor(() =>
      expect(view.getByRole("region", { name: "What it may do" }).textContent).toContain(
        "Full access is on.",
      ),
    );
    await waitFor(() => expect(fullAccess.disabled).toBe(false));

    // Turning it off needs no confirmation and sends no consent.
    const releaseDisable = space.holdCommand("bot_update");
    flush(() => fireEvent.click(fullAccess));
    await waitFor(() => expect(fullAccess.disabled).toBe(true));
    expect(fullAccessStatus()).toContain("Full access is on.");
    releaseDisable();
    await waitFor(() => expect(space.updates).toHaveLength(2));
    expect(space.updates[1]).toMatchObject({ full_access: false });
    expect(space.updates[1]).not.toHaveProperty("full_access_consent");
    await waitFor(() => expect(fullAccessStatus()).toContain("Full access is off."));
  });

  it("asks twice before it resets a Hosted Computer's Workspace", async () => {
    const { view, space } = await mountComputerTab((s) => {
      s.computer.kind = "hosted";
    });
    await waitFor(() =>
      expect(view.getByRole("button", { name: "Reset working directory" })).toBeTruthy(),
    );

    expect(view.getByRole("region", { name: "What it may do" }).textContent).toContain(
      "A Hosted Computer works only in its working directory",
    );
    expect(view.container.querySelector('[name="full_access"]')).toBeNull();
    expect(view.container.querySelector('[name="grant_path"]')).toBeNull();

    flush(() => fireEvent.click(view.getByRole("button", { name: "Reset working directory" })));
    expect(space.resets).toHaveLength(0);
    await waitFor(() => {
      const confirmGroup = view.container.querySelector<HTMLElement>("fieldset");
      if (!confirmGroup) throw new Error("no confirmation fieldset");
      expect(
        within(confirmGroup).getByRole("button", { name: "Reset working directory" }).className,
      ).toContain("btn--primary");
      expect(confirmGroup.className).toContain("inline-confirm--neutral");
    });

    flush(() => fireEvent.click(view.getByRole("button", { name: "Reset working directory" })));
    await waitFor(() => expect(space.resets).toEqual(["p1"]));
  });

  it("distinguishes two move targets with the same name", async () => {
    const { view, space } = await mountComputerTab((s) => {
      s.otherComputer.name = "Twin";
      s.otherComputer.space = false;
      s.hostedComputer.name = "Twin";
      s.hostedComputer.space = false;
    });

    const target = view.container.querySelector<HTMLSelectElement>('select[name="move_target"]');
    if (!target) throw new Error("no move_target select");
    const labels = Array.from(target.options).map((option) => option.textContent ?? "");
    expect(labels[1]).toBe(`Twin · ${space.otherComputer.id}`);
    expect(labels[2]).toBe(`Twin · ${space.hostedComputer.id}`);
  });

  it("moves a Bot to another Computer", async () => {
    const { view, space } = await mountComputerTab((s) => {
      s.bot.working_dir = "Scout";
    });
    const computerSection = () => view.getByRole("region", { name: "Computer" });
    expect(detailValue(computerSection(), "Name")).toBe("Workstation");
    expect(detailValue(computerSection(), "Sharing")).toBe("Shared");

    const target = view.container.querySelector<HTMLSelectElement>('select[name="move_target"]');
    if (!target) throw new Error("no move_target select");
    expect(target.options).toHaveLength(3);
    expect(Array.from(target.options).map((option) => option.textContent)).toEqual([
      "Choose a Computer",
      "Laptop",
      "Default Computer",
    ]);

    flush(() => fireEvent.change(target, { target: { value: "p9" } }));
    flush(() => fireEvent.click(view.getByRole("button", { name: "Move to another Computer" })));
    expect(space.moves).toHaveLength(0);
    await waitFor(() => expect(view.getByRole("button", { name: "Move" })).toBeTruthy());

    flush(() => fireEvent.click(view.getByRole("button", { name: "Move" })));
    await waitFor(() => expect(space.moves).toEqual([{ bot: "b1", computer: "p9" }]));
    await waitFor(() => expect(detailValue(computerSection(), "Name")).toBe("Laptop"));
    expect(detailValue(computerSection(), "Folder")).toBe("/other/Scout");
    expect(detailValue(computerSection(), "Status")).toBe("Offline");
  });

  it("moves a Bot from a Hosted Computer", async () => {
    const { view, space } = await mountComputerTab((s) => {
      s.computer.kind = "hosted";
    });
    const target = view.container.querySelector<HTMLSelectElement>('select[name="move_target"]');
    if (!target) throw new Error("no move_target select");
    expect(view.getByRole("region", { name: "Computer" }).textContent).toContain(
      "Moving does not carry files",
    );

    flush(() => fireEvent.change(target, { target: { value: "p9" } }));
    flush(() => fireEvent.click(view.getByRole("button", { name: "Move to another Computer" })));
    await waitFor(() => expect(view.getByRole("button", { name: "Move" })).toBeTruthy());
    flush(() => fireEvent.click(view.getByRole("button", { name: "Move" })));
    await waitFor(() => expect(space.moves).toEqual([{ bot: "b1", computer: "p9" }]));
  });

  it("offers no Reset for the built-in Space Computer, but does for a created Hosted one", async () => {
    const builtIn = await mountComputerTab((s) => {
      s.bot.computer = "p5";
    });
    const section = builtIn.view.getByRole("region", { name: "Computer" });
    expect(detailValue(section, "Kind")).toBe("Hosted Computer");
    expect(detailValue(section, "Default Computer")).toBe("Yes");
    expect(builtIn.view.queryByRole("button", { name: "Reset working directory" })).toBeNull();
    cleanup();

    const created = await mountComputerTab((s) => {
      s.bot.computer = "p5";
      s.hostedComputer.space = false;
    });
    expect(created.view.getByRole("button", { name: "Reset working directory" })).toBeTruthy();
  });

  it("offers no grant or full access a Computer's daemon refuses", async () => {
    const { view, space } = await mountComputerTab((s) => {
      s.computer.supports_grants = false;
      s.computer.supports_full_access = false;
    });

    expect(view.getByRole("region", { name: "What it may do" }).textContent).toContain(
      "What this Computer allows is decided by its machine.",
    );
    expect(view.container.querySelector('[name="grant_path"]')).toBeNull();
    expect(view.container.querySelector('[name="full_access"]')).toBeNull();
    expect(space.updates).toHaveLength(0);
  });

  it("takes a grant away from a Computer that takes no new one", async () => {
    const { view, space } = await mountComputerTab((s) => {
      s.computer.supports_grants = false;
      s.bot.grants = ["/data/one", "/data/two"];
    });

    expect(view.getByRole("region", { name: "What it may do" }).textContent).toContain("/data/one");
    const grantRemovals = () =>
      view.container.querySelectorAll<HTMLButtonElement>('button[aria-label^="Remove /data/"]');
    expect(grantRemovals()).toHaveLength(2);
    expect(view.container.querySelector('[name="grant_path"]')).toBeNull();

    flush(() => fireEvent.click(grantRemovals()[0] as HTMLButtonElement));
    await waitFor(() => expect(grantRemovals()).toHaveLength(1));
    expect(space.updates.at(-1)).toMatchObject({ bot: "b1", grant_remove: "/data/one" });
    await drain();
  });

  it("turns full access off on a Computer that cannot run without its sandbox", async () => {
    const { view, space } = await mountComputerTab((s) => {
      s.computer.supports_full_access = false;
      s.bot.full_access = true;
    });

    const box = view.container.querySelector<HTMLInputElement>('input[name="full_access"]');
    if (!box) throw new Error("no full_access input");
    expect(box.checked).toBe(true);
    expect(box.disabled).toBe(false);
    expect(view.getByRole("region", { name: "What it may do" }).textContent).toContain(
      "Full access is on.",
    );
    expect(view.container.querySelector("fieldset")).toBeNull();

    flush(() => fireEvent.click(box));
    await waitFor(() =>
      expect(view.getByRole("region", { name: "What it may do" }).textContent).not.toContain(
        "Full access is on.",
      ),
    );
    expect(space.updates.at(-1)).toMatchObject({ bot: "b1", full_access: false });
    expect(space.updates.at(-1)).not.toHaveProperty("full_access_consent");
    await drain();
  });
});
