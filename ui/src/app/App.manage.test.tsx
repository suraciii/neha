import { cleanup, fireEvent, waitFor, within } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { describe, expect, it, vi } from "vitest";
import { space } from "@/test/fakeSpace";
import {
  anyPanelText,
  askRule,
  botMenuItem,
  button,
  drain,
  element,
  ensureModelPicker,
  field,
  maybeButton,
  modelPicker,
  modelTrigger,
  openBotMenu,
  openBotPanel,
  openBots,
  openBotTab,
  openChat,
  openModelPicker,
  openProvider,
  openSettings,
  openSettingsSurface,
  pickerRows,
  pickModel,
  plain,
  quiet,
  record,
  renderApp,
  saveName,
  sends,
  settingsName,
  settingsSection,
  thinker,
  thinkingItem,
  thinkingItems,
  type,
  useView,
  type View,
} from "./App.manage.testkit";

vi.mock("@/shared/api", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/shared/api")>()),
  Commands: (await import("@/test/fakeSpace")).FakeCommands,
}));

// The Model editor opens over the list. Scope edits to the dialog, as the
// Settings pane remains mounted behind it.
function configDialog(): HTMLElement {
  const dialogs = Array.from(document.querySelectorAll<HTMLElement>('[role="dialog"]'));
  const found = dialogs.find(
    (dialog) =>
      dialog.querySelector('[name="model_context_limit"]') !== null ||
      dialog.querySelector('[name="model_tools"]') !== null ||
      dialog.querySelector('[name^="thinking_"]') !== null ||
      within(dialog).queryByRole("button", { name: "Save" }) !== null,
  );
  if (!found) throw new Error("no Model configuration dialog");
  return found;
}

function openModelConfig(view: View, name: string) {
  const open = within(view.baseElement).getByRole<HTMLButtonElement>("button", {
    name: `Configure ${name}`,
  });
  flush(() => fireEvent.click(open));
}

function configField<T extends HTMLElement>(name: string): T {
  const found = configDialog().querySelector<T>(`[name="${name}"]`);
  if (!found) throw new Error(`no [name="${name}"] in the Model configuration dialog`);
  return found;
}

function configType(name: string, value: string) {
  flush();
  fireEvent.input(configField<HTMLInputElement>(name), { target: { value } });
  flush();
}

function configButton(label: string): HTMLButtonElement {
  const found = Array.from(configDialog().querySelectorAll<HTMLButtonElement>("button")).find(
    (known) =>
      known.textContent?.trim() === label ||
      known.getAttribute("aria-label")?.trim() === label ||
      Boolean(known.getAttribute("aria-label")?.startsWith(`${label} `)),
  );
  if (!found) throw new Error(`no ${label} button in the Model configuration dialog`);
  return found;
}

function configSave() {
  flush(() => fireEvent.click(configButton("Save")));
}

// Scout stays an ordinary Bot whose owner edits its access and deletes it;
// Quill holds the built-in Primary Bot seat.
function ordinaryBot(): void {
  space.extraBots = [space.otherBot];
  space.primaryBot = space.otherBot.id;
}

describe("App management", () => {
  useView();

  it("confirms before the owner deletes a Bot", async () => {
    ordinaryBot();
    const view = await openChat();
    await openBotPanel(view);
    openBotMenu(view);
    flush(() => fireEvent.click(botMenuItem("Delete Bot")));
    const dialog = await waitFor(() => within(view.baseElement).getByRole("alertdialog"));
    expect(dialog.textContent).toContain("Delete Scout?");
    expect(space.botDeletes).toEqual([]);
    flush(() => fireEvent.click(within(dialog).getByRole("button", { name: "Delete Bot" })));
    await waitFor(() => expect(space.botDeletes).toEqual(["b1"]));
    await waitFor(() => expect(view.baseElement.querySelector("[data-bot-section]")).toBeNull());
    // The Bot sidebar the test opened stays over the Chat at this width, so
    // the heading is present but hidden from the accessibility tree.
    await waitFor(() =>
      expect(
        within(view.baseElement).getByRole("heading", { level: 1, hidden: true }).textContent,
      ).toContain("Quill"),
    );
    expect(view.baseElement.querySelector('[data-bot-row="b1"]')).toBeNull();
    await waitFor(() =>
      expect(element(view, '[data-bot-row="b2"] [data-primary-bot]').textContent).toBe("Primary"),
    );
  });

  it("names a Bot again", async () => {
    const view = await openBots();
    expect(settingsName(view)).toBe("Scout");

    type(view, "bot_name", "Nova");
    saveName(view);

    await waitFor(() => expect(space.updates).toHaveLength(1));
    expect(space.updates[0]).toMatchObject({ bot: "b1", name: "Nova" });
    // The setting and the sidebar both show the new name.
    await waitFor(() => expect(settingsName(view)).toBe("Nova"));
    await waitFor(() => expect(element(view, '[data-bot-row="b1"]').textContent).toContain("Nova"));
    // An empty name saves nothing, and the field says it is required.
    await waitFor(() => expect(field<HTMLInputElement>(view, "bot_name").disabled).toBe(false));
    type(view, "bot_name", "");
    saveName(view);
    await drain();
    expect(space.updates).toHaveLength(1);
    expect(field<HTMLInputElement>(view, "bot_name").getAttribute("aria-invalid")).toBe("true");
  });

  it("closes the Model chooser with Escape before the Bot page", async () => {
    space.models = [thinker];
    const view = await openBots();

    openModelPicker(view);
    const trigger = modelTrigger(view);
    expect(trigger.getAttribute("aria-haspopup")).toBe("dialog");
    expect(trigger.getAttribute("aria-expanded")).toBe("true");
    expect(modelPicker()?.getAttribute("role")).toBe("dialog");

    // Escape closes the chooser and returns focus to the trigger; the Bot page stays open.
    flush(() => fireEvent.keyDown(document, { key: "Escape" }));
    await waitFor(() => expect(modelPicker()).toBeNull());
    expect(trigger.getAttribute("aria-expanded")).toBe("false");
    await waitFor(() => expect(document.activeElement).toBe(trigger));
    expect(view.baseElement.querySelector("[data-bot-section]")).toBeTruthy();

    // The next Escape closes the Bot page itself.
    flush(() => fireEvent.keyDown(document, { key: "Escape" }));
    await waitFor(() => expect(view.baseElement.querySelector("[data-bot-section]")).toBeNull());
    await drain();
  });

  it("lists a Bot's rule read-only, removes it, and links rule editing to Permissions", async () => {
    space.rules = [{ ...askRule(), command_prefix: null, effect: "allow" }];
    const view = await openBots();
    await openBotTab(view, "rules");

    const rulesSection = within(view.baseElement).getByRole("region", { name: "Approval rules" });
    expect(rulesSection.textContent).toContain("Allow");
    expect(rulesSection.textContent).toContain("Run commands");
    expect(view.baseElement.querySelector('fieldset[aria-label="Effect"]')).toBeNull();
    expect(view.baseElement.querySelector('[name="rule_tool"]')).toBeNull();

    flush(() =>
      fireEvent.click(
        within(rulesSection).getByRole("button", {
          name: "Remove permission for Scout: Allow · Run commands · Workstation",
        }),
      ),
    );
    flush(() => fireEvent.click(within(rulesSection).getByRole("button", { name: "Remove" })));
    await waitFor(() => expect(space.ruleRemoves).toEqual(["rule1"]));
    await waitFor(() => expect(rulesSection.textContent).toContain("No rule is set."));

    flush(() => fireEvent.click(button(view, "Manage in Approvals")));
    await waitFor(() =>
      expect(within(view.baseElement).getByRole("region", { name: "Approvals" })).toBeTruthy(),
    );
  });

  it("says when nothing is connected yet", async () => {
    space.providers = [];
    space.models = [];
    space.chats = [];
    const view = renderApp();
    await waitFor(() => expect(within(view.baseElement).getByText("No Bots yet")).toBeTruthy());
    expect(view.baseElement.querySelector("[data-bot-section]")).toBeNull();

    // With no Provider, the directory is already embedded in Settings -> Models.
    await openSettingsSurface(view);
    flush(() => fireEvent.click(button(view, "Models")));
    await waitFor(() =>
      expect(within(view.baseElement).getByRole("region", { name: "Models" })).toBeTruthy(),
    );
    expect(maybeButton(view, "Add Provider")).toBeNull();
  });

  it("keeps the Chat when the Space has no Provider left", async () => {
    space.providers = [];
    space.models = [];
    const view = await openChat();
    expect(within(view.baseElement).getByRole("heading", { level: 1 }).textContent).toContain(
      space.bot.name,
    );
  });

  it("shows a rename another client made", async () => {
    const view = await openChat();
    space.bot.name = "Renamed";
    record("neha.bot.renamed", { bot: "b1", name: "Renamed" });
    await waitFor(() =>
      expect(within(view.baseElement).getByRole("heading", { level: 1 }).textContent).toContain(
        "Renamed",
      ),
    );
    await waitFor(() =>
      expect(element(view, '[data-bot-row="b1"]').textContent).toContain("Renamed"),
    );

    await openBotPanel(view);
    await waitFor(() => expect(settingsName(view)).toBe("Renamed"));
    flush(() => fireEvent.click(element(view, "[data-bot-back]")));
    await waitFor(() => expect(view.baseElement.querySelector("[data-bot-section]")).toBeNull());
    await drain();
  });

  it("edits a manual Model's thinking values and the Bot page accepts the level", async () => {
    space.providers = [
      { id: "v1", protocol: "chat_completions", base_url: "http://manual", vendor: null },
      {
        id: "v2",
        protocol: "openai_responses",
        base_url: "https://api.openai.com/v1",
        vendor: "openai",
      },
    ];
    space.models = [
      {
        ...thinker,
        thinking: sends("minimal", "high"),
        thinking_levels: ["minimal", "high"],
      },
      { ...plain, id: "m3", provider: "v2", thinking: null, thinking_levels: [] },
    ];
    const view = await openSettings();

    openProvider(view, "api.openai.com");
    await waitFor(() => expect(within(view.baseElement).getByText("Atlas plain")).toBeTruthy());
    openModelConfig(view, "Atlas plain");
    flush(() => fireEvent.click(configButton("Thinking level")));
    expect(within(configDialog()).getByRole("button", { name: "Custom" })).toBeTruthy();
    flush(() => fireEvent.click(configButton("Cancel")));
    await waitFor(() => expect(document.querySelectorAll('[role="dialog"]')).toHaveLength(1));

    openProvider(view, "manual");
    await waitFor(() =>
      expect(
        within(view.baseElement).getByRole("button", { name: "Configure Atlas" }),
      ).toBeTruthy(),
    );
    openModelConfig(view, "Atlas");
    flush(() => fireEvent.click(configButton("Thinking level")));
    flush(() => fireEvent.click(configButton("Custom")));
    await waitFor(() => expect(configField<HTMLInputElement>("thinking_api_high")).toBeTruthy());
    expect(configField<HTMLInputElement>("thinking_api_high").value).toBe("high");
    expect(configField<HTMLInputElement>("thinking_offered_high").checked).toBe(true);
    expect(configField<HTMLInputElement>("thinking_offered_off").checked).toBe(false);
    expect(configDialog().querySelector('[name="thinking_api_off"]')).toBeNull();
    configType("thinking_api_high", "xhigh");
    configSave();

    await waitFor(() =>
      expect(space.frames.some((frame) => frame.name === "model_set")).toBe(true),
    );
    const call = space.frames.find((frame) => frame.name === "model_set");
    expect(call?.args).toEqual({
      model: "m1",
      overrides: {
        thinking: {
          mode: "mapping",
          levels: [
            { level: "minimal", api: "minimal" },
            { level: "high", api: "xhigh" },
          ],
        },
      },
    });
    await waitFor(() =>
      expect(space.models[0]?.thinking?.levels).toContainEqual({
        level: "high",
        api: "xhigh",
      }),
    );

    // The Bot page reads the updated mapping and lets the Bot choose the level.
    cleanup();
    const bots = await openBots();
    pickModel(bots, "Atlas");
    await waitFor(() => expect(modelTrigger(bots).disabled).toBe(false));
    const picker = ensureModelPicker(bots);
    await waitFor(() =>
      expect(thinkingItems(picker).map((item) => item.textContent)).toContain("High"),
    );
    flush(() => fireEvent.click(thinkingItem(picker, "High")));
    await waitFor(() =>
      expect(space.updates).toContainEqual(
        expect.objectContaining({ bot: "b1", thinking: "high" }),
      ),
    );
  });

  it("updates an open Bot's Model list when a Provider changes with Settings closed", async () => {
    space.providers = [
      { id: "v1", protocol: "chat_completions", base_url: "http://manual", vendor: null },
    ];
    space.models = [thinker];
    const view = await openBots();
    const picker = openModelPicker(view);
    expect(pickerRows(picker).map((row) => row.textContent)).toEqual([
      expect.stringContaining("Atlas"),
    ]);

    // Another client adds a Model; shell Provider sync updates the open chooser.
    space.models = [
      thinker,
      { ...quiet, tools: true, thinking: sends("low"), thinking_levels: ["low"] },
    ];
    record("neha.provider.models_updated", { provider: "v1" });

    await waitFor(() =>
      expect(pickerRows(picker).some((row) => row.textContent?.includes("Atlas mini"))).toBe(true),
    );
  });

  it("shows the default Model another client chose", async () => {
    space.models = [
      thinker,
      {
        ...quiet,
        tools: true,
        is_default: false,
        thinking: sends("low"),
        thinking_levels: ["low"],
      },
    ];
    const view = await openSettings();
    const defaultSection = () => element(view, '[aria-label="Default Model"]');
    expect(defaultSection().textContent).toContain("Space default");
    expect(defaultSection().textContent).toContain("Atlas");
    expect(defaultSection().textContent).not.toContain("mini");

    space.models = space.models.map((known) => ({ ...known, is_default: known.id === "m2" }));
    record("neha.provider.models_updated", { provider: "v1" });
    await waitFor(() => expect(defaultSection().textContent).toContain("Atlas mini"));
  });

  it("marks a reply that arrived while a management page was open", async () => {
    const view = await openChat();
    expect(element(view, '[data-bot-row="b1"]').getAttribute("data-unread")).toBeNull();

    await openSettingsSurface(view);
    await waitFor(() => expect(within(view.baseElement).getByRole("dialog")).toBeTruthy());

    record("neha.message.added", { chat: "h1", text: "on its way", run: "r1" });
    flush(() =>
      fireEvent.click(within(view.baseElement).getByRole("button", { name: "Close Settings" })),
    );
    await waitFor(() => expect(within(view.baseElement).queryByRole("dialog")).toBeNull());
    expect(element(view, '[data-bot-row="b1"]').getAttribute("data-unread")).toBe("true");
    expect(view.getAllByText("on its way").length).toBeGreaterThan(0);

    flush(() => fireEvent.click(element(view, '[data-bot-row="b1"]')));
    await waitFor(() =>
      expect(element(view, '[data-bot-row="b1"]').getAttribute("data-unread")).toBeNull(),
    );
  });

  it("returns from Settings to the Bot panel that was behind it", async () => {
    const view = await openBots();
    expect(settingsName(view)).toBe("Scout");
    await openSettingsSurface(view);
    flush(() =>
      fireEvent.click(within(view.baseElement).getByRole("button", { name: "Close Settings" })),
    );
    await waitFor(() => expect(within(view.baseElement).queryByRole("dialog")).toBeNull());
    expect(settingsName(view)).toBe("Scout");
    expect(view.baseElement.querySelector("textarea")).toBeNull();
    expect(view.baseElement.querySelector('[data-bot-row="b1"]')).toBeTruthy();
    await waitFor(() =>
      expect(document.activeElement).toBe(
        within(view.baseElement).getByRole("button", {
          name: new RegExp(space.account.display_name),
        }),
      ),
    );
  });

  it("reaches Settings from the account menu on a narrow viewport", async () => {
    const wide = window.matchMedia;
    try {
      Object.defineProperty(window, "matchMedia", {
        writable: true,
        value: (query: string) => ({
          matches: true,
          media: query,
          addEventListener: () => undefined,
          removeEventListener: () => undefined,
        }),
      });
      const view = renderApp();
      await waitFor(() =>
        expect(view.baseElement.querySelector('[data-bot-row="b1"]')).toBeTruthy(),
      );
      await openSettingsSurface(view);
      const dialog = within(view.baseElement).getByRole("dialog");
      expect(within(dialog).getByRole("navigation", { name: "Settings sections" })).toBeTruthy();
      expect(within(dialog).queryByRole("region", { name: "Computers" })).toBeNull();

      flush(() => fireEvent.click(settingsSection(view, "Computers", "computers")));
      await waitFor(() => expect(anyPanelText(view, "Computers")).toBeTruthy());
      expect(dialog.querySelector("#settings-title")?.textContent).toBe("Computers");
      expect(within(dialog).queryByRole("navigation", { name: "Settings sections" })).toBeNull();

      flush(() =>
        fireEvent.click(within(dialog).getByRole("button", { name: "Back to Settings" })),
      );
      await waitFor(() =>
        expect(within(dialog).getByRole("navigation", { name: "Settings sections" })).toBeTruthy(),
      );
      expect(within(dialog).queryByRole("region", { name: "Computers" })).toBeNull();

      flush(() => fireEvent.click(within(dialog).getByRole("button", { name: "Close Settings" })));
      await waitFor(() => expect(within(view.baseElement).queryByRole("dialog")).toBeNull());
      expect(view.baseElement.querySelector('[data-bot-row="b1"]')).toBeTruthy();
    } finally {
      window.matchMedia = wide;
    }
  });
});
