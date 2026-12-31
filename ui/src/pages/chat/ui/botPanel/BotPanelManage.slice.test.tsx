import { cleanup, fireEvent, render, waitFor, within } from "@solidjs/testing-library";
import { createSignal, createStore, flush, Show } from "solid-js";
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";
import type { Bot, Commands, Model, Provider, Rule, ThinkingLevel } from "@/shared/api";
import { ProtocolError } from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import { messageFor } from "@/shared/lib/errors";
import { forgetShortcutLayers } from "@/shared/lib/interaction";
import { createFakeSpace, type FakeSpace } from "@/test/fakeSpace";
import { drain, stubApi } from "@/test/view";
import { emptyAutomations } from "../../model/automation";
import { createBotPage } from "../../model/botPage";
import { createBotPageDeps } from "../../model/botPageWiring";
import type { BotPanelEntry } from "../../model/panels";
import { emptyChatState } from "../../model/store";
import BotPanel from "../BotPanel";

function sends(...levels: ThinkingLevel[]): Model["thinking"] {
  return {
    levels: levels.map((level) => ({ level, api: level === "off" ? null : level })),
  };
}

const thinker: Model = {
  id: "m1",
  provider: "v1",
  name: "Atlas",
  context_limit: 400_000,
  max_output: 128_000,
  reads_images: true,
  thinks: true,
  tools: true,
  is_default: true,
  thinking: sends("minimal", "medium", "high"),
  thinking_levels: ["minimal", "medium", "high"],
};

const plain: Model = {
  id: "m3",
  provider: "v1",
  name: "Atlas plain",
  context_limit: 200_000,
  max_output: 16_000,
  reads_images: false,
  thinks: false,
  tools: true,
  is_default: false,
  thinking: null,
  thinking_levels: [],
};

const quiet: Model = {
  id: "m2",
  provider: "v1",
  name: "Atlas mini",
  context_limit: 100_000,
  max_output: 8_000,
  reads_images: false,
  thinks: false,
  tools: false,
  is_default: false,
  thinking: null,
  thinking_levels: [],
};

function askRule(overrides: Partial<Rule> = {}): Rule {
  return {
    rule: "rule1",
    bot: "b1",
    user: "u1",
    seq: "1",
    effect: "ask",
    tool: "shell",
    command_prefix: "git",
    path_prefix: null,
    screen: false,
    ...overrides,
  };
}

interface MountOptions {
  setup?: (space: FakeSpace) => void;
  initialTab?: BotPanelEntry;
  waitLoaded?: boolean;
}

async function mountBotPanel(options: MountOptions = {}) {
  const { space, createCommands } = createFakeSpace();
  options.setup?.(space);
  stubApi({ space });
  const typedCommands = createCommands() as unknown as Commands;

  const [chatState, setChatState] = createStore(emptyChatState());
  const [managing, setManaging] = createSignal(false);
  const [manageError, setManageError] = createSignal<unknown>(null);
  const [models, setModels] = createSignal<Model[]>(space.models);
  const [providers] = createSignal<Provider[]>(space.providers);
  const [open, setOpen] = createSignal(true);
  const [initialTab] = createSignal<BotPanelEntry | undefined>(options.initialTab);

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

  async function saveBotModel(model: string | null, thinking: ThinkingLevel | null) {
    const patch: Record<string, unknown> = {};
    if (model !== (chatState.pageBot?.model ?? null)) {
      if (model === null) patch.reset_model = true;
      else patch.model = model;
    }
    if (thinking !== (chatState.pageBot?.thinking ?? null)) {
      if (thinking === null) patch.reset_thinking = true;
      else patch.thinking = thinking;
    }
    if (Object.keys(patch).length === 0) return true;
    return page.updateBot(patch);
  }

  function closePanel() {
    page.closeBotPage();
    setOpen(false);
  }

  const view = render(() => (
    <Show when={open()}>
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
          saveBotDescription: (text) => {
            const trimmed = text.trim();
            return page.updateBot(
              trimmed === "" ? { clear_description: true } : { description: trimmed },
            );
          },
          saveBotInstructions: (text) => {
            const trimmed = text.trim();
            return page.updateBot(
              trimmed === "" ? { clear_instructions: true } : { instructions: trimmed },
            );
          },
          saveBotPicture: (picture) => page.updateBot({ picture }, { surfaceError: false }),
          updateBotAccess: (access, opts) => page.updateBotAccess(access, opts),
          setResponseMode: (mode) => page.updateBot({ response_mode: mode }),
          saveBotModel,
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
            if (computer) await typedCommands.command("computer_reset", { computer });
          },
          removeRules: (rules) => page.removeRules(rules),
          saveMemory: (write) => page.saveMemory(write),
          removeMemory: (memory) => page.removeMemory(memory),
          loadAutomations: () => {},
        }}
        nav={{
          initialTab,
          intent: () => null,
          onClose: closePanel,
          managePlugins: () => {},
          requestDelete: () => {},
        }}
        notifications={{
          muted: () => false,
          busy: () => false,
          change: async () => true,
        }}
      />
    </Show>
  ));

  const opening = page.selectPageBot(space.bot);
  if (options.waitLoaded !== false) {
    await opening;
    await waitFor(() => expect(view.container.querySelector("[data-bot-section]")).toBeTruthy());
    if ((options.initialTab ?? "info") === "info") {
      await waitFor(() => expect(view.container.querySelector("[data-bot-home]")).toBeTruthy());
    }
  }

  return { view, space, page, openBot: (bot: Bot) => page.selectPageBot(bot) };
}

function modelTrigger(container: HTMLElement): HTMLButtonElement {
  const trigger = container.querySelector<HTMLButtonElement>('button[aria-haspopup="dialog"]');
  if (!trigger) throw new Error("no Model trigger in the Bot panel");
  return trigger;
}

function modelPicker(): HTMLElement | null {
  return document.querySelector<HTMLElement>('[role="dialog"]');
}

function openModelPicker(container: HTMLElement): HTMLElement {
  flush(() => fireEvent.click(modelTrigger(container)));
  const picker = modelPicker();
  if (!picker) throw new Error("the Model chooser did not open");
  return picker;
}

function ensureModelPicker(container: HTMLElement): HTMLElement {
  return modelPicker() ?? openModelPicker(container);
}

function pickerRows(picker: HTMLElement): HTMLLabelElement[] {
  const group = within(picker).getByRole("radiogroup");
  return within(group)
    .getAllByRole<HTMLInputElement>("radio")
    .map((radio) => {
      const label = radio.closest("label");
      if (!label) throw new Error("radio without label");
      return label;
    });
}

function followSwitch(picker: HTMLElement): HTMLInputElement {
  return within(picker).getByRole<HTMLInputElement>("switch");
}

function thinkingButtons(picker: HTMLElement): HTMLButtonElement[] {
  const fieldset = picker.querySelector<HTMLFieldSetElement>(
    'fieldset[aria-label="Thinking level"]',
  );
  if (!fieldset) throw new Error("no thinking segmented control");
  return within(fieldset).getAllByRole<HTMLButtonElement>("button");
}

function thinkingButton(picker: HTMLElement, label: string): HTMLButtonElement {
  const found = thinkingButtons(picker).find((btn) => btn.textContent?.trim() === label);
  if (!found) throw new Error(`no ${label} thinking button`);
  return found;
}

function pickModel(container: HTMLElement, name: string) {
  const picker = ensureModelPicker(container);
  const row = pickerRows(picker).find((label) => label.textContent?.includes(name));
  if (!row) throw new Error(`no ${name} model row`);
  const radio = within(row).getByRole("radio");
  flush(() => fireEvent.click(radio));
}

function pickThinking(container: HTMLElement, label: string) {
  flush(() => fireEvent.click(thinkingButton(ensureModelPicker(container), label)));
}

function toggleFollow(container: HTMLElement) {
  flush(() => fireEvent.click(followSwitch(ensureModelPicker(container))));
}

function openIdentityEditor(container: HTMLElement): HTMLInputElement {
  const toggle = container.querySelector<HTMLButtonElement>("[data-bot-identity-edit]");
  if (toggle && toggle.getAttribute("aria-expanded") !== "true") {
    flush(() => fireEvent.click(toggle));
  }
  const input = container.querySelector<HTMLInputElement>('input[name="bot_name"]');
  if (!input) throw new Error("no bot_name input");
  return input;
}

function openInstructionsEditor(container: HTMLElement): HTMLTextAreaElement {
  const toggle = container.querySelector<HTMLButtonElement>("[data-bot-instructions]");
  if (toggle && toggle.getAttribute("aria-expanded") !== "true") {
    flush(() => fireEvent.click(toggle));
  }
  const textarea = container.querySelector<HTMLTextAreaElement>(
    'textarea[name="bot_instructions"]',
  );
  if (!textarea) throw new Error("no bot_instructions textarea");
  return textarea;
}

function displayedBotName(container: HTMLElement): string {
  const input = container.querySelector<HTMLInputElement>('input[name="bot_name"]');
  if (input) return input.value;
  const identity = container.querySelector("[data-bot-identity]");
  return identity?.querySelector("h2")?.textContent?.trim() ?? "";
}

function requireElement(container: ParentNode, selector: string): HTMLElement {
  const found = container.querySelector<HTMLElement>(selector);
  if (!found) throw new Error(`no ${selector}`);
  return found;
}

async function openSection(container: HTMLElement, tab: string) {
  const panel = container.querySelector<HTMLElement>("[data-bot-section]");
  if (panel?.dataset.botSection === tab) return;
  if (panel?.dataset.botSection !== "info") {
    flush(() => fireEvent.click(requireElement(container, "[data-bot-back]")));
    await waitFor(() =>
      expect(container.querySelector<HTMLElement>("[data-bot-section]")?.dataset.botSection).toBe(
        "info",
      ),
    );
  }
  if (tab === "info") return;
  const target = container.querySelector<HTMLElement>(`[data-bot-tab="${tab}"]`);
  if (!target || target.closest("[hidden]")) {
    flush(() => fireEvent.click(requireElement(container, "[data-bot-advanced]")));
  }
  flush(() => fireEvent.click(requireElement(container, `[data-bot-tab="${tab}"]`)));
  await waitFor(() =>
    expect(container.querySelector<HTMLElement>("[data-bot-section]")?.dataset.botSection).toBe(
      tab,
    ),
  );
}

beforeAll(() => setLocale("en-US"));
beforeEach(() => setLocale("en-US"));
afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
  forgetShortcutLayers();
});

describe("BotPanel management slice", () => {
  it("saves and clears a Bot's instructions from Info", async () => {
    const { view, space } = await mountBotPanel({
      setup: (s) => {
        s.bot.instructions = "Keep answers brief.";
      },
    });
    const instructions = openInstructionsEditor(view.container);
    expect(instructions.value).toBe("Keep answers brief.");
    const saves = () => space.frames.filter((frame) => frame.name === "bot_update");

    // Padding spaces alone do not count as a change, so leaving the field writes nothing.
    flush(() => fireEvent.input(instructions, { target: { value: "  Keep answers brief.  " } }));
    flush(() => fireEvent.blur(instructions));
    await drain();
    expect(saves()).toHaveLength(0);

    flush(() =>
      fireEvent.input(instructions, {
        target: { value: "Keep answers brief.\nUse one example." },
      }),
    );
    flush(() => fireEvent.blur(instructions));
    await waitFor(() =>
      expect(saves().at(-1)).toEqual({
        name: "bot_update",
        args: { bot: "b1", instructions: "Keep answers brief.\nUse one example." },
      }),
    );
    await waitFor(() =>
      expect(view.container.querySelector("[data-bot-instructions-saved]")?.textContent).toBe(
        "Saved",
      ),
    );
    await waitFor(() => expect(instructions.disabled).toBe(false));

    flush(() => fireEvent.input(instructions, { target: { value: "" } }));
    flush(() => fireEvent.blur(instructions));
    await waitFor(() =>
      expect(saves().at(-1)).toEqual({
        name: "bot_update",
        args: { bot: "b1", clear_instructions: true },
      }),
    );
    await waitFor(() => {
      expect(instructions.value).toBe("");
      expect(instructions.disabled).toBe(false);
    });

    // Whitespace-only input on an already empty instructions field saves nothing.
    flush(() => fireEvent.input(instructions, { target: { value: "   " } }));
    flush(() => fireEvent.blur(instructions));
    await drain();
    expect(saves()).toHaveLength(2);
  });

  it("saves the Model a Bot uses and how much it thinks", async () => {
    const { view, space } = await mountBotPanel({
      setup: (s) => {
        s.providers = [
          { id: "v1", protocol: "chat_completions", base_url: "http://manual", vendor: null },
        ];
        s.models = [thinker, quiet];
      },
    });

    const picker = openModelPicker(view.container);
    expect(within(picker).getByRole("group", { name: "manual" })).toBeTruthy();
    const models = pickerRows(picker);
    expect(models).toHaveLength(1);
    expect(models[0]?.textContent).toContain("Atlas");
    // The chooser keeps capability marks without the context metadata wall.
    expect(models[0]?.textContent).not.toContain("400K");
    expect(models[0]?.querySelector('[aria-label="Reads images"]')).toBeTruthy();
    expect(models[0]?.querySelector('[aria-label="Calls tools"]')).toBeTruthy();
    // A Model that cannot call tools is not offered at all.
    expect(picker.textContent).not.toContain("Atlas mini");

    // Pinning the effective default turns the follow switch off, saves at once,
    // and keeps the chooser open so thinking can change in the same step.
    flush(() => fireEvent.click(followSwitch(picker)));
    await waitFor(() => expect(space.updates).toHaveLength(1));
    expect(space.updates[0]).toMatchObject({ bot: "b1", model: "m1" });
    expect(modelPicker()).toBeTruthy();
    await waitFor(() => expect(modelTrigger(view.container).textContent).toContain("Atlas"));
    await waitFor(() => expect(modelTrigger(view.container).disabled).toBe(false));

    const thinking = ensureModelPicker(view.container);
    const levels = thinkingButtons(thinking);
    expect(levels).toHaveLength(4);
    expect(levels[0]?.textContent).toContain("Default");
    flush(() => fireEvent.click(thinkingButton(thinking, "Medium")));
    await waitFor(() => expect(space.updates).toHaveLength(2));
    expect(space.updates[1]).toMatchObject({ bot: "b1", thinking: "medium" });
    await waitFor(() =>
      expect(modelTrigger(view.container).textContent).toContain("Atlas · Medium"),
    );

    // Choosing what the Bot already holds sends nothing.
    await waitFor(() => expect(modelTrigger(view.container).disabled).toBe(false));
    pickThinking(view.container, "Medium");
    await drain();
    expect(space.updates).toHaveLength(2);
  });

  it("shows the Space's effective default thinking and Model warnings", async () => {
    const { view, space } = await mountBotPanel({
      setup: (s) => {
        s.defaultThinking = "low";
        s.models = [
          thinker,
          {
            ...plain,
            status: "deprecated",
            source: { kind: "fallback" },
          },
        ];
      },
    });

    await waitFor(() =>
      expect(modelTrigger(view.container).textContent).toBe("Space default · runs at Low"),
    );
    const picker = openModelPicker(view.container);
    const rows = pickerRows(picker);
    expect(rows).toHaveLength(2);
    expect(rows[0]?.textContent).toContain("Atlas");
    expect(rows[1]?.querySelector('[aria-label="Reads images"]')).toBeNull();
    expect(rows[1]?.textContent).toContain("deprecated");
    expect(thinkingButton(picker, "Default").getAttribute("aria-pressed")).toBe("true");
    // The thinking section heading names the resolved Space default level.
    const thinkingBlock = picker.querySelector(
      'fieldset[aria-label="Thinking level"]',
    )?.parentElement;
    expect(thinkingBlock?.textContent).toContain("Low");
    expect(space.updates).toEqual([]);
  });

  it("keeps only a level the newly chosen Model accepts", async () => {
    const { view, space } = await mountBotPanel({
      setup: (s) => {
        s.models = [
          thinker,
          {
            ...quiet,
            thinks: true,
            tools: true,
            thinking: sends("minimal", "low", "medium"),
            thinking_levels: ["minimal", "low", "medium"],
          },
        ];
      },
    });

    toggleFollow(view.container);
    await waitFor(() => expect(space.updates).toHaveLength(1));
    await waitFor(() => expect(modelTrigger(view.container).disabled).toBe(false));
    pickThinking(view.container, "High");
    await waitFor(() => expect(space.bot.thinking).toBe("high"));
    await waitFor(() => expect(modelTrigger(view.container).textContent).toContain("Atlas · High"));

    // The second Model accepts no "high", so the Bot keeps the nearest accepted
    // level and saves both together.
    await waitFor(() => expect(modelTrigger(view.container).disabled).toBe(false));
    pickModel(view.container, "Atlas mini");
    await waitFor(() => expect(space.updates).toHaveLength(3));
    expect(space.updates[2]).toMatchObject({ model: "m2", thinking: "medium" });
    await waitFor(() =>
      expect(modelTrigger(view.container).textContent).toContain("Atlas mini · Medium"),
    );
  });

  it("says why the Space refused a change", async () => {
    const { view, space } = await mountBotPanel({
      setup: (s) => {
        s.refuse.bot_update = new ProtocolError("forbidden", "The Space does not allow that.");
      },
    });

    const nameInput = openIdentityEditor(view.container);
    flush(() => fireEvent.input(nameInput, { target: { value: "Nova" } }));
    flush(() => fireEvent.blur(nameInput));

    await waitFor(() => expect(space.asked).toContain("bot_update"));
    await waitFor(() =>
      expect(view.getByRole("alert").textContent).toBe("This Space does not allow that change."),
    );
    expect(space.bot.name).toBe("Scout");
    await waitFor(() => expect(nameInput.value).toBe("Scout"));
  });

  it("keeps the Model the Space still holds when it refuses a choice", async () => {
    const { view, space } = await mountBotPanel({
      setup: (s) => {
        s.models = [thinker, quiet];
        s.refuse.bot_update = new ProtocolError("forbidden", "The Space does not allow that.");
      },
    });

    toggleFollow(view.container);
    await waitFor(() => expect(space.asked).toContain("bot_update"));
    await waitFor(() =>
      expect(modelTrigger(view.container).textContent).toBe("Space default · runs at Medium"),
    );
    await waitFor(() =>
      expect(view.getByRole("alert").textContent).toBe("This Space does not allow that change."),
    );
  });

  it("takes a Model back to the Space's default", async () => {
    const { view, space } = await mountBotPanel({
      setup: (s) => {
        s.models = [thinker, plain];
      },
    });

    toggleFollow(view.container);
    await waitFor(() => expect(space.updates).toHaveLength(1));
    await waitFor(() => expect(modelTrigger(view.container).disabled).toBe(false));
    pickThinking(view.container, "High");
    await waitFor(() => expect(space.updates).toHaveLength(2));
    expect(space.updates[1]).toMatchObject({ thinking: "high" });
    expect(space.updates[1]).not.toHaveProperty("model");

    // A Model that cannot think resets thinking instead of sending an empty level.
    await waitFor(() => expect(modelTrigger(view.container).disabled).toBe(false));
    pickModel(view.container, "Atlas plain");
    await waitFor(() => expect(space.updates).toHaveLength(3));
    expect(space.updates[2]).toMatchObject({ model: "m3", reset_thinking: true });
    expect(space.updates[2]).not.toHaveProperty("thinking");
    await waitFor(() => expect(modelTrigger(view.container).textContent).toContain("Atlas plain"));

    // Returning to Space default sends reset_model alone without touching thinking.
    await waitFor(() => expect(modelTrigger(view.container).disabled).toBe(false));
    toggleFollow(view.container);
    await waitFor(() => expect(space.updates).toHaveLength(4));
    expect(space.updates[3]).toMatchObject({ bot: "b1", reset_model: true });
    expect(space.updates[3]).not.toHaveProperty("model");
    expect(space.updates[3]).not.toHaveProperty("thinking");
    expect(space.updates[3]).not.toHaveProperty("reset_thinking");
    await waitFor(() =>
      expect(modelTrigger(view.container).textContent).toContain("Space default"),
    );
  });

  it("takes a level back to the Space's default", async () => {
    const { view, space } = await mountBotPanel({
      setup: (s) => {
        s.models = [thinker, plain];
        s.bot.model = "m1";
        s.bot.thinking = "high";
      },
    });

    expect(modelTrigger(view.container).textContent).toContain("Atlas · High");
    const picker = openModelPicker(view.container);
    expect(thinkingButton(picker, "High").getAttribute("aria-pressed")).toBe("true");
    expect(thinkingButton(picker, "Default").getAttribute("aria-pressed")).toBe("false");

    flush(() => fireEvent.click(thinkingButton(picker, "Default")));
    await waitFor(() => expect(space.updates).toHaveLength(1));
    expect(space.updates[0]).toMatchObject({ bot: "b1", reset_thinking: true });
    expect(space.updates[0]).not.toHaveProperty("thinking");
    expect(space.updates[0]).not.toHaveProperty("model");
    expect(space.updates[0]).not.toHaveProperty("reset_model");

    await waitFor(() => expect(modelTrigger(view.container).textContent).toContain("Atlas"));
    expect(modelTrigger(view.container).textContent).not.toContain("High");
    await waitFor(() => expect(modelTrigger(view.container).disabled).toBe(false));
    const reopened = ensureModelPicker(view.container);
    expect(thinkingButton(reopened, "Default").getAttribute("aria-pressed")).toBe("true");
    await drain();
  });

  it("keeps a level the Bot never chose when it goes back to the default Model", async () => {
    const { view, space } = await mountBotPanel({
      setup: (s) => {
        s.models = [thinker, plain];
        s.bot.model = "m1";
        s.bot.thinking = null;
      },
    });

    expect(modelTrigger(view.container).textContent).toContain("Atlas");
    const picker = openModelPicker(view.container);
    expect(followSwitch(picker).checked).toBe(false);
    expect(thinkingButton(picker, "Default").getAttribute("aria-pressed")).toBe("true");

    flush(() => fireEvent.click(followSwitch(picker)));
    await waitFor(() => expect(space.updates).toHaveLength(1));
    expect(space.updates[0]).toMatchObject({ bot: "b1", reset_model: true });
    expect(space.updates[0]).not.toHaveProperty("model");
    expect(space.updates[0]).not.toHaveProperty("thinking");
    expect(space.updates[0]).not.toHaveProperty("reset_thinking");
    await waitFor(() =>
      expect(modelTrigger(view.container).textContent).toContain("Space default"),
    );
    await drain();
  });

  it("names a Model the Space no longer offers and marks it unavailable", async () => {
    const { view } = await mountBotPanel({
      setup: (s) => {
        s.models = [];
        s.bot.model = "m-gone";
        s.bot.model_name = "Atlas";
      },
    });

    await waitFor(() =>
      expect(modelTrigger(view.container).textContent).toBe("Atlas · No longer available"),
    );
    expect(view.container.textContent).toContain(
      "This Model is no longer available. Choose another one.",
    );
  });

  it("drops a Bot page write that lands after another Bot was opened", async () => {
    const { view, space, openBot } = await mountBotPanel({
      setup: (s) => {
        s.chats = [s.chat, s.otherChat];
      },
    });

    const release = space.holdCommand("bot_update");
    const input = openIdentityEditor(view.container);
    flush(() => fireEvent.input(input, { target: { value: "Nova" } }));
    flush(() => fireEvent.blur(input));
    await waitFor(() => expect(space.holds.bot_update ?? []).toHaveLength(0));

    await openBot(space.otherBot);
    release();
    await waitFor(() => expect(space.asked).toContain("bot_update"));
    await drain();

    expect(displayedBotName(view.container)).toBe(space.otherBot.name);
    const otherInput = openIdentityEditor(view.container);
    expect(otherInput.value).toBe(space.otherBot.name);
    expect(space.bot.name).toBe("Nova");
  });

  it("drops a Model read that answers after the User opened another Bot", async () => {
    const { view, space, openBot } = await mountBotPanel({
      setup: (s) => {
        s.chats = [s.chat, s.otherChat];
        s.models = [thinker, quiet];
      },
    });

    space.holdRules("b1");
    toggleFollow(view.container);
    await waitFor(() => expect(space.updates).toHaveLength(1));
    expect(space.updates[0]).toMatchObject({ bot: "b1", model: "m1" });

    await openBot(space.otherBot);
    await waitFor(() => expect(displayedBotName(view.container)).toBe("Quill"));

    space.releaseRules();
    await drain();
    expect(displayedBotName(view.container)).toBe("Quill");
  });

  it("drops a rule read that answers after the User opened another Bot", async () => {
    const { view, space, openBot } = await mountBotPanel({
      setup: (s) => {
        s.chats = [s.chat, s.otherChat];
        s.rules = [
          askRule(),
          askRule({ rule: "rule2", bot: "b2", tool: "write_file", command_prefix: null }),
        ];
      },
    });

    await openSection(view.container, "rules");
    expect(view.container.textContent).toContain("Ask first · Run commands");

    space.holdRules("b1");
    flush(() =>
      fireEvent.click(
        view.getByRole("button", {
          name: "Remove permission for Scout: Ask first · Run commands git · Workstation",
        }),
      ),
    );
    flush(() => fireEvent.click(view.getByRole("button", { name: "Remove" })));
    await waitFor(() => expect(space.ruleRemoves).toEqual(["rule1"]));

    await openBot(space.otherBot);
    await waitFor(() => expect(displayedBotName(view.container)).toBe("Quill"));
    await openSection(view.container, "rules");
    expect(view.getByText("Ask first · Write files")).toBeTruthy();

    space.releaseRules();
    await drain();
    expect(view.getByRole("heading", { level: 1 }).textContent).toBe("Quill");
    expect(view.getByText("Ask first · Write files")).toBeTruthy();
    expect(view.queryByText("No rule is set.")).toBeNull();
  });

  it("drops a Bot page read that answers after Back closed it", async () => {
    const { view, space } = await mountBotPanel({
      setup: (s) => {
        s.bot.grants = ["/data"];
      },
    });

    await openSection(view.container, "computer");
    expect(view.getByRole("region", { name: "What it may do" }).textContent).toContain("/data");

    space.holdRules("b1");
    flush(() => fireEvent.click(view.getByRole("button", { name: "Remove /data" })));
    await waitFor(() => expect(space.updates).toHaveLength(1));
    expect(space.updates[0]).toMatchObject({ bot: "b1", grant_remove: "/data" });

    // Back returns to info, then Back closes the panel while the reread is held.
    flush(() => fireEvent.click(requireElement(view.container, "[data-bot-back]")));
    await waitFor(() =>
      expect(
        view.container.querySelector<HTMLElement>("[data-bot-section]")?.dataset.botSection,
      ).toBe("info"),
    );
    flush(() => fireEvent.click(requireElement(view.container, "[data-bot-back]")));
    await waitFor(() => expect(view.container.querySelector("[data-bot-section]")).toBeNull());

    space.releaseRules();
    await drain();
    expect(view.container.querySelector("[data-bot-section]")).toBeNull();
  });
});
