import { cleanup, fireEvent, waitFor, within } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { describe, expect, it, vi } from "vitest";
import type { Model } from "@/shared/api";
import { formatBytes, ProtocolError } from "@/shared/api";
import { setLocale, t } from "@/shared/i18n";
import { declValue, findRules, mediaQueries } from "@/test/cssAudit";
import { space } from "@/test/fakeSpace";
import {
  anyPanelText,
  askRule,
  button,
  choose,
  drain,
  element,
  ensureModelPicker,
  field,
  maybeButton,
  memoryOf,
  memoryPanel,
  memoryRow,
  modelPicker,
  modelTrigger,
  occurrences,
  openaiPreview,
  openaiVendor,
  openBotLoading,
  openBotPanel,
  openBots,
  openBotTab,
  openChat,
  openModelPicker,
  openOtherBot,
  openProvider,
  openSettings,
  openSettingsSection,
  openSettingsSurface,
  pickerRadio,
  pickerRow,
  pickerRows,
  pickModel,
  pickThinking,
  plain,
  press,
  quiet,
  record,
  renderApp,
  rowValue,
  sends,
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

// One Model's configuration is a portaled dialog: its fields live beside the
// rendered view. These open it from the row's own gear and read or write it.
function configDialog(): HTMLElement {
  const dialog = document.querySelector<HTMLElement>(".dialog.model-config");
  if (!dialog) throw new Error("no Model configuration dialog");
  return dialog;
}

function openModelConfig(view: View, name: string) {
  const row = Array.from(view.container.querySelectorAll<HTMLElement>(".model-row")).find(
    (known) => known.querySelector(".model-row__name")?.textContent === name,
  );
  if (!row) throw new Error(`no ${name} Model row in the view`);
  const open = row.querySelector<HTMLButtonElement>('[aria-label^="Configure "]');
  if (!open) throw new Error(`no Configure control on the ${name} Model row`);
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
    (known) => known.textContent?.trim() === label,
  );
  if (!found) throw new Error(`no ${label} button in the Model configuration dialog`);
  return found;
}

function configSave() {
  flush(() => fireEvent.click(configButton("Save changes")));
}

// A Provider's maintenance actions live in its card's menu. The menu is a
// portaled popover, so its items live beside the rendered view.
function providerAction(view: View, name: string, label: string) {
  const card = Array.from(view.container.querySelectorAll<HTMLElement>(".provider-card")).find(
    (known) => known.querySelector(".provider-card__name")?.textContent === name,
  );
  if (!card) throw new Error(`no ${name} Provider card in the view`);
  const trigger = card.querySelector<HTMLButtonElement>('[aria-label="Provider actions"]');
  if (!trigger) throw new Error(`no Provider actions menu on the ${name} card`);
  flush(() => fireEvent.click(trigger));
  const item = Array.from(document.querySelectorAll<HTMLButtonElement>('[role="menuitem"]')).find(
    (known) => known.textContent?.trim() === label,
  );
  if (!item) throw new Error(`no ${label} item in the Provider menu`);
  flush(() => fireEvent.click(item));
}

// One catalog vendor card in the Add Provider form.
function vendorCard(view: View, name: string): HTMLButtonElement {
  const card = Array.from(
    view.container.querySelectorAll<HTMLButtonElement>(".provider-catalog__card"),
  ).find((known) => known.querySelector(".provider-catalog__card-name")?.textContent === name);
  if (!card) throw new Error(`no ${name} vendor card in the view`);
  return card;
}

// The default Model's chooser is a portaled popover too.
function defaultPicker(): HTMLElement | null {
  return document.querySelector<HTMLElement>(".model-picker");
}

function shellPadding(): string {
  const app = findRules(".app", { path: "app/shell/shell.css" }).find(
    (rule) => mediaQueries(rule).length === 0,
  );
  if (!app) throw new Error("no base .app rule");
  const padding = declValue(app, "padding");
  if (padding === undefined) throw new Error("no .app padding");
  return padding;
}

describe("App management", () => {
  it("lets the Bot owner set the Group response mode", async () => {
    const view = await openChat();
    await openBotPanel(view);
    await openBotTab(view, "info");
    const select = field<HTMLSelectElement>(view, "bot_response_mode");
    expect(select.value).toBe("mentions");
    flush(() => fireEvent.change(select, { target: { value: "all" } }));
    flush(() => fireEvent.click(button(view, "Save response mode")));
    await waitFor(() => expect(space.updates).toContainEqual({ bot: "b1", response_mode: "all" }));
    await waitFor(() => expect(select.value).toBe("all"));
  });

  it("confirms before the owner deletes a Bot and promotes the next owned Bot", async () => {
    space.chats = [space.chat, space.otherChat];
    space.primaryBot = space.bot.id;
    const view = await openChat();
    await openBotPanel(view);
    await openBotTab(view, "info");
    const danger = view.container.querySelector<HTMLElement>(".bot-section--danger");
    if (!danger) throw new Error("no Danger section");
    const deleteButton = [...danger.querySelectorAll<HTMLButtonElement>("button")].find(
      (known) => known.textContent === "Delete Bot",
    );
    if (!deleteButton) throw new Error("no Delete Bot control");
    flush(() => fireEvent.click(deleteButton));
    const dialog = element<HTMLElement>(view, ".confirm-dialog");
    expect(dialog.textContent).toContain("Delete Scout?");
    expect(space.botDeletes).toEqual([]);
    flush(() => fireEvent.click(dialog.querySelector<HTMLButtonElement>(".btn--danger")!));
    await waitFor(() => expect(space.botDeletes).toEqual(["b1"]));
    await waitFor(() => expect(view.container.querySelector(".bot-panel")).toBeNull());
    await waitFor(() => expect(element(view, ".chat__name-text").textContent).toBe("Quill"));
    expect(
      [...view.container.querySelectorAll<HTMLElement>(".roster__row")].some(
        (row) => row.querySelector(".roster__name")?.textContent === "Scout",
      ),
    ).toBe(false);
    await waitFor(() =>
      expect(element(view, '[data-bot-row="b2"] [data-primary-bot]').textContent).toBe("Primary"),
    );
  });

  useView();

  it("names a Bot again", async () => {
    const view = await openBots();
    expect(element(view, ".bot-panel .page__titles h1").textContent).toBe("Scout");

    type(view, "bot_name", "Nova");
    await waitFor(() => expect(button(view, "Save name").disabled).toBe(false));
    press(view, "Save name");

    await waitFor(() => expect(space.updates).toHaveLength(1));
    expect(space.updates[0]).toMatchObject({ bot: "b1", name: "Nova" });
    // The page and the sidebar both show the new name.
    await waitFor(() =>
      expect(element(view, ".bot-panel .page__titles h1").textContent).toBe("Nova"),
    );
    await waitFor(() => expect(element(view, ".roster__name").textContent).toBe("Nova"));
    // An empty name saves nothing.
    type(view, "bot_name", "");
    await waitFor(() => expect(button(view, "Save name").disabled).toBe(true));
  });

  it("saves and clears a Bot's instructions from Info", async () => {
    space.bot.instructions = "Keep answers brief.";
    const view = await openBots();
    await openBotTab(view, "info");
    const instructions = field<HTMLTextAreaElement>(view, "bot_instructions");
    expect(instructions.value).toBe("Keep answers brief.");
    expect(button(view, "Save instructions").disabled).toBe(true);
    // Padding spaces alone do not count as a change.
    type(view, "bot_instructions", "  Keep answers brief.  ");
    await waitFor(() => expect(button(view, "Save instructions").disabled).toBe(true));

    type(view, "bot_instructions", "Keep answers brief.\nUse one example.");
    await waitFor(() => expect(button(view, "Save instructions").disabled).toBe(false));
    press(view, "Save instructions");
    await waitFor(() =>
      expect(space.frames.filter((frame) => frame.name === "bot_update").at(-1)).toEqual({
        name: "bot_update",
        args: { bot: "b1", instructions: "Keep answers brief.\nUse one example." },
      }),
    );
    await waitFor(() => expect(button(view, "Save instructions").disabled).toBe(true));

    type(view, "bot_instructions", "");
    await waitFor(() => expect(button(view, "Save instructions").disabled).toBe(false));
    press(view, "Save instructions");
    await waitFor(() =>
      expect(space.frames.filter((frame) => frame.name === "bot_update").at(-1)).toEqual({
        name: "bot_update",
        args: { bot: "b1", clear_instructions: true },
      }),
    );
    await waitFor(() => expect(instructions.value).toBe(""));
    await waitFor(() => expect(button(view, "Save instructions").disabled).toBe(true));
    // Whitespace-only input on an already empty instructions field saves nothing.
    type(view, "bot_instructions", "   ");
    await waitFor(() => expect(button(view, "Save instructions").disabled).toBe(true));
  });

  it("saves the Model a Bot uses and how much it thinks", async () => {
    space.providers = [
      { id: "v1", protocol: "chat_completions", base_url: "http://manual", vendor: null },
    ];
    space.models = [thinker, quiet];
    const view = await openBots();

    // The chooser lists the Models by Provider, each with what it can do; one
    // that cannot call tools cannot be chosen.
    const picker = openModelPicker(view);
    expect(picker.querySelector(".bot-model__group")?.textContent).toBe("manual");
    const models = pickerRows(picker);
    expect(models).toHaveLength(3);
    expect(models[0]?.textContent).toContain("Follow Space default");
    expect(models[1]?.textContent).toContain("Atlas");
    expect(models[1]?.querySelector(".model-caps")?.textContent).toContain("400K");
    expect(models[1]?.querySelector('[aria-label="Reads images"]')).toBeTruthy();
    expect(models[1]?.querySelector('[aria-label="Calls tools"]')).toBeTruthy();
    expect(pickerRadio(models[2]!).disabled).toBe(true);
    expect(models[2]?.getAttribute("title")).toBe("Cannot call tools");

    // A choice saves at once and keeps the chooser open, so the thinking level
    // can change in the same step. A Model that thinks names the levels it
    // accepts, beside the Space's own default, which is where a Bot that names
    // no level stays.
    flush(() => fireEvent.click(pickerRadio(models[1]!)));
    await waitFor(() => expect(space.updates).toHaveLength(1));
    expect(space.updates[0]).toMatchObject({ bot: "b1", model: "m1" });
    expect(modelPicker()).toBeTruthy();
    await waitFor(() => expect(modelTrigger(view).textContent).toContain("Atlas"));
    await waitFor(() => expect(modelTrigger(view).disabled).toBe(false));

    const thinking = ensureModelPicker(view);
    const levels = thinkingItems(thinking);
    expect(levels).toHaveLength(4);
    expect(levels[0]?.textContent).toContain("Follow default");
    flush(() => fireEvent.click(thinkingItem(thinking, "Medium")));
    await waitFor(() => expect(space.updates).toHaveLength(2));
    expect(space.updates[1]).toMatchObject({ bot: "b1", thinking: "medium" });
    await waitFor(() => expect(modelTrigger(view).textContent).toContain("Atlas · Medium"));

    // Choosing what the Bot already holds sends nothing.
    await waitFor(() => expect(modelTrigger(view).disabled).toBe(false));
    pickThinking(view, "Medium");
    await drain();
    expect(space.updates).toHaveLength(2);
  });

  it("shows the Space's effective default thinking and Model warnings", async () => {
    space.defaultThinking = "low";
    space.models = [
      thinker,
      {
        ...plain,
        status: "deprecated",
        source: { kind: "fallback" },
      },
    ];
    const view = await openBots();
    await openBotTab(view, "info");

    await waitFor(() => expect(modelTrigger(view).textContent).toBe("Space default · runs at Low"));
    const picker = openModelPicker(view);
    const rows = pickerRows(picker);
    expect(rows).toHaveLength(3);
    expect(rows[1]?.textContent).toContain("Atlas");
    expect(rows[2]?.querySelector('[aria-label="Reads images"]')).toBeNull();
    expect(rows[2]?.textContent).toContain("deprecated");
    expect(thinkingItem(picker, "Follow default").getAttribute("aria-pressed")).toBe("true");
    expect(picker.querySelector(".bot-model__effort-note")?.textContent).toContain("runs at Low");
    expect(space.updates).toEqual([]);
  });

  it("closes the Model chooser with Escape before the Bot page", async () => {
    space.models = [thinker];
    const view = await openBots();
    await openBotTab(view, "info");

    // The value says the chooser is open, and the chooser is the dialog it
    // promised.
    openModelPicker(view);
    const trigger = modelTrigger(view);
    expect(trigger.getAttribute("aria-haspopup")).toBe("dialog");
    expect(trigger.getAttribute("aria-expanded")).toBe("true");
    expect(modelPicker()?.getAttribute("role")).toBe("dialog");

    // Escape closes the chooser and gives the value the keyboard back. The Bot
    // page is the next surface, so it stays open.
    flush(() => fireEvent.keyDown(document, { key: "Escape" }));
    await waitFor(() => expect(modelPicker()).toBeNull());
    expect(trigger.getAttribute("aria-expanded")).toBe("false");
    await waitFor(() => expect(document.activeElement).toBe(trigger));
    expect(view.container.querySelector(".bot-panel")).toBeTruthy();

    // The same key now closes the page, which was the only surface left.
    flush(() => fireEvent.keyDown(document, { key: "Escape" }));
    await waitFor(() => expect(view.container.querySelector(".bot-panel")).toBeNull());
    await drain();
  });

  it("narrows the Model list by Model name and identifier", async () => {
    space.models = [thinker, quiet];
    const view = await openBots();
    const picker = openModelPicker(view);
    const search = picker.querySelector<HTMLInputElement>(".bot-model__search");
    if (!search) throw new Error("no Model search field");
    const modelNames = () =>
      pickerRows(picker)
        .slice(1)
        .map((row) => row.querySelector(".bot-model__name")?.textContent ?? "");

    expect(modelNames()).toEqual(["Atlas", "Atlas mini"]);
    flush(() => fireEvent.input(search, { target: { value: "  ATLAS M  " } }));
    expect(modelNames()).toEqual(["Atlas mini"]);

    // An identifier matches as well as the name.
    flush(() => fireEvent.input(search, { target: { value: "m1" } }));
    expect(modelNames()).toEqual(["Atlas"]);

    // A search with no match keeps the follow-default row and says why the
    // list below it is empty.
    flush(() => fireEvent.input(search, { target: { value: "missing" } }));
    expect(modelNames()).toEqual([]);
    expect(picker.querySelector('[role="status"]')?.textContent).toBe("No matches for “missing”.");
  });

  it("closes the Model chooser on an outside press", async () => {
    space.models = [thinker];
    const view = await openBots();
    await openBotTab(view, "info");

    openModelPicker(view);
    flush(() => fireEvent.pointerDown(document.body));
    await waitFor(() => expect(modelPicker()).toBeNull());
    await waitFor(() => expect(document.activeElement).toBe(modelTrigger(view)));
  });

  it("keeps only a level the newly chosen Model accepts", async () => {
    space.models = [
      thinker,
      {
        ...quiet,
        thinks: true,
        tools: true,
        thinking: sends("minimal", "low", "medium"),
        thinking_levels: ["minimal", "low", "medium"],
      },
    ];
    const view = await openBots();
    pickModel(view, "Atlas");
    await waitFor(() => expect(space.updates).toHaveLength(1));
    await waitFor(() => expect(modelTrigger(view).disabled).toBe(false));
    pickThinking(view, "High");
    await waitFor(() => expect(space.bot.thinking).toBe("high"));
    await waitFor(() => expect(modelTrigger(view).textContent).toContain("Atlas · High"));

    // The second Model thinks less: it accepts no "high", so the Bot keeps the
    // nearest level it does accept, and saves both together.
    await waitFor(() => expect(modelTrigger(view).disabled).toBe(false));
    pickModel(view, "Atlas mini");
    await waitFor(() => expect(space.updates).toHaveLength(3));
    expect(space.updates[2]).toMatchObject({ model: "m2", thinking: "medium" });
    await waitFor(() => expect(modelTrigger(view).textContent).toContain("Atlas mini · Medium"));
  });

  it("grants a folder and takes the grant away", async () => {
    space.bot.grants = ["/data"];
    const view = await openBots();

    expect(anyPanelText(view, "What it may do")).toContain("/data");

    // A granted folder goes away on its row's own button.
    flush(() => fireEvent.click(element<HTMLButtonElement>(view, ".row__remove")));
    await waitFor(() => expect(space.updates).toHaveLength(1));
    expect(space.updates[0]).toMatchObject({ bot: "b1", grant_remove: "/data" });
    await waitFor(() =>
      expect(anyPanelText(view, "What it may do")).toContain("No folder is granted."),
    );

    // A folder comes back through the form.
    type(view, "grant_path", "/data/project");
    await waitFor(() => expect(button(view, "Add").disabled).toBe(false));
    press(view, "Add");
    await waitFor(() => expect(space.updates).toHaveLength(2));
    expect(space.updates[1]).toMatchObject({ grant_add: "/data/project" });
    await waitFor(() => expect(anyPanelText(view, "What it may do")).toContain("/data/project"));
  });

  it("asks twice before it lets a Bot write everywhere", async () => {
    const view = await openBots();
    const fullAccess = field<HTMLInputElement>(view, "full_access");
    const fullAccessStatus = () => fullAccess.closest(".check")?.textContent ?? "";

    // The switch arms the risk first; it writes nothing yet. The risk says what
    // the Bot can read before the confirm button is pressed, not after.
    flush(() => fireEvent.click(fullAccess));
    expect(space.updates).toHaveLength(0);
    await waitFor(() =>
      expect(element(view, ".risk__text").textContent).toContain("read and change any file"),
    );
    expect(fullAccessStatus()).toContain("Full access is off.");
    expect(fullAccessStatus()).not.toContain("Full access is on.");
    const risk = () => element(view, ".risk__text").textContent ?? "";
    // With the sandbox off the Bot can also read Neha's configuration
    // directory: the saved pairing, the machine's token, and CLI sessions.
    expect(risk()).toContain("~/.config/neha");
    expect(risk()).toContain("machine's token");
    expect(risk()).toContain("CLI sessions");
    // The confirm button is on screen while the risk is, so the answer comes
    // after the risk has been read.
    expect(button(view, "Turn on full access")).toBeTruthy();

    // Taking the risk back leaves the Bot as it was.
    press(view, "Cancel");
    await waitFor(() => expect(view.container.querySelector(".risk")).toBeNull());
    expect(space.updates).toHaveLength(0);

    // The answer carries the owner's consent at the current version.
    flush(() => fireEvent.click(fullAccess));
    expect(fullAccessStatus()).toContain("Full access is off.");
    press(view, "Turn on full access");
    await waitFor(() => expect(space.updates).toHaveLength(1));
    expect(space.updates[0]).toMatchObject({
      bot: "b1",
      full_access: true,
      full_access_consent: 1,
    });
    await waitFor(() =>
      expect(anyPanelText(view, "What it may do")).toContain("Full access is on."),
    );
    await waitFor(() => expect(fullAccess.disabled).toBe(false));

    // Turning it off needs no answer, and sends no consent.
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
    space.computer.kind = "hosted";
    const view = await openBots();
    await waitFor(() => expect(button(view, "Reset Workspace")).toBeTruthy());

    // A Hosted Computer takes no granted folder and no full access: its
    // Workspace is the only place it works.
    expect(anyPanelText(view, "What it may do")).toContain(
      "A Hosted Computer works only in its Workspace",
    );
    expect(view.container.querySelector('[name="full_access"]')).toBeNull();
    expect(view.container.querySelector('[name="grant_path"]')).toBeNull();

    press(view, "Reset Workspace");
    expect(space.resets).toHaveLength(0);
    await waitFor(() =>
      expect(button(view, "Reset Workspace").className).toContain("btn--primary"),
    );
    expect(element(view, ".inline-confirm--neutral")).toBeTruthy();

    press(view, "Reset Workspace");
    await waitFor(() => expect(space.resets).toEqual(["p1"]));
  });

  it("distinguishes two move targets with the same name", async () => {
    space.otherComputer.name = "Twin";
    space.hostedComputer.name = "Twin";
    const view = await openBots();
    const target = field<HTMLSelectElement>(view, "move_target");
    const labels = Array.from(target.options).map((option) => option.textContent ?? "");
    expect(labels[1]).toBe(`Twin · ${space.otherComputer.id}`);
    expect(labels[2]).toBe(`Twin · ${space.hostedComputer.id}`);
  });

  it("moves a Bot to another Computer", async () => {
    const view = await openBots();
    // The page names the Computer by its name, and says who may use it.
    expect(rowValue(view, "Computer", "Name")).toBe("Workstation");
    expect(rowValue(view, "Computer", "Sharing")).toBe("Shared");

    // Both the other Local Computer and the Hosted Space Computer are targets:
    // a Bot may move between Hosted and Local Computers in either direction.
    const target = field<HTMLSelectElement>(view, "move_target");
    expect(target.options).toHaveLength(3);
    expect(Array.from(target.options).map((option) => option.textContent)).toEqual([
      "Choose a Computer",
      "Laptop",
      "Space Computer",
    ]);

    choose(view, "move_target", "p9");
    press(view, "Move to another Computer");
    // The first press only arms it.
    expect(space.moves).toHaveLength(0);
    await waitFor(() => expect(button(view, "Move")).toBeTruthy());

    press(view, "Move");
    await waitFor(() => expect(space.moves).toEqual([{ bot: "b1", computer: "p9" }]));
    // The page reads the Bot again, so it names the Computer it moved to.
    await waitFor(() => expect(rowValue(view, "Computer", "Name")).toBe("Laptop"));
    expect(rowValue(view, "Computer", "Workspace")).toBe("/other");
    // The new Computer is offline, as the Space knows it.
    expect(rowValue(view, "Computer", "Status")).toBe("Offline");
  });

  it("moves a Bot from a Hosted Computer", async () => {
    space.computer.kind = "hosted";
    const view = await openBots();
    // A Hosted Bot moves like any other: the control is here, and the copy says
    // a move carries no files.
    await waitFor(() => expect(field<HTMLSelectElement>(view, "move_target")).toBeTruthy());
    expect(anyPanelText(view, "Computer")).toContain("Moving does not carry files");

    choose(view, "move_target", "p9");
    press(view, "Move to another Computer");
    await waitFor(() => expect(button(view, "Move")).toBeTruthy());
    press(view, "Move");
    await waitFor(() => expect(space.moves).toEqual([{ bot: "b1", computer: "p9" }]));
  });

  it("adds a rule and takes it away", async () => {
    space.rules = [{ ...askRule(), command_prefix: null, effect: "allow" }];
    const view = await openBots();

    expect(anyPanelText(view, "Approval rules")).toContain("Allow");
    expect(anyPanelText(view, "Approval rules")).toContain("shell");
    // A rule that names no prefix covers every action of its tool.
    expect(element(view, ".rows .row__meta").textContent).toBe("Every shell action");

    flush(() => fireEvent.click(element<HTMLButtonElement>(view, ".row__remove")));
    await waitFor(() => expect(space.ruleRemoves).toEqual(["rule1"]));
    await waitFor(() => expect(anyPanelText(view, "Approval rules")).toContain("No rule is set."));

    // A new rule names its effect, its tool, and what it covers. The tool comes
    // from the set every Bot has, so the page cannot name one the Space would
    // refuse.
    choose(view, "rule_effect", "ask");
    choose(view, "rule_tool", "write_file");
    type(view, "rule_path", "/data");
    await waitFor(() => expect(button(view, "Add rule").disabled).toBe(false));
    press(view, "Add rule");
    await waitFor(() => expect(space.ruleAdds).toHaveLength(1));
    expect(space.ruleAdds[0]).toMatchObject({
      bot: "b1",
      effect: "ask",
      tool: "write_file",
      path_prefix: "/data",
      command_prefix: null,
    });
    await waitFor(() => expect(element(view, ".rows .row__name").textContent).toBe("write_file"));
    expect(anyPanelText(view, "Approval rules")).toContain("Ask");
    expect(element(view, ".rows .row__meta").textContent).toContain("/data");
  });

  it("shows the skill and the script a rule runs", async () => {
    // A rule for one skill's script covers that script, not every
    // run_skill_script action. The record holds the skill's identifier, and
    // the Space's read adds its name, which the row shows.
    space.rules = [
      {
        ...askRule(),
        tool: "run_skill_script",
        command_prefix: null,
        skill: "k1",
        script: "report.sh",
      },
    ];
    const view = await openBots();

    await waitFor(() =>
      expect(element(view, ".rows .row__meta").textContent).toBe(
        'skill "Weekly report" · script "report.sh"',
      ),
    );
    expect(element(view, ".rows .row__name").textContent).toBe("run_skill_script");
    expect(anyPanelText(view, "Approval rules")).not.toContain("Every run_skill_script action");
  });

  it("keeps two servers' rules for the same tool apart", async () => {
    // Two MCP servers may offer a tool of the same name. Each rule names one
    // server, so each row says which one it belongs to and its Remove control
    // says so too.
    space.rules = [
      { ...askRule(), rule: "rule1", tool: "search", command_prefix: null, server: "s1" },
      { ...askRule(), rule: "rule2", tool: "search", command_prefix: null, server: "s2" },
    ];
    const view = await openBots();

    const rows = () => Array.from(view.container.querySelectorAll<HTMLElement>(".rows .row"));
    await waitFor(() => expect(rows()).toHaveLength(2));
    expect(rows().map((row) => row.querySelector(".row__name")?.textContent)).toEqual([
      "search",
      "search",
    ]);
    expect(rows().map((row) => row.querySelector(".row__meta")?.textContent)).toEqual([
      'tool "search" on server "Search"',
      'tool "search" on server "Reports"',
    ]);
    expect(
      rows().map((row) => row.querySelector(".row__remove")?.getAttribute("aria-label")),
    ).toEqual([
      'Remove the rule for tool "search" on server "Search"',
      'Remove the rule for tool "search" on server "Reports"',
    ]);

    // Removing the second takes away that server's rule, not the first one's.
    flush(() =>
      fireEvent.click(element<HTMLButtonElement>(view, ".rows .row:nth-child(2) .row__remove")),
    );
    await waitFor(() => expect(space.ruleRemoves).toEqual(["rule2"]));
  });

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
      size: 4096,
    });
    space.memories = { b1: [rule, note] };
    const view = await openBots();

    const memory = () => memoryPanel(view).textContent ?? "";
    // The two kinds sit in one list, rules first, each with the room it has
    // left: what its entries use, against the kind's limit.
    expect(memory().indexOf("Memory rules")).toBeLessThan(memory().indexOf("Notes"));
    expect(memory()).toContain("Always answer briefly.");
    expect(memory()).toContain("The project runs on Node 22.");
    expect(memory()).toContain(
      `${formatBytes(rule.size)} / ${formatBytes(space.memoryLimits.rule)}`,
    );
    expect(memory()).toContain(
      `${formatBytes(note.size)} / ${formatBytes(space.memoryLimits.note)}`,
    );

    // A rule names the owner whose words gave it; a note names the Bot. Both
    // name the Message or run that wrote them.
    expect(memoryRow(view, "Always answer briefly.").textContent).toContain("Owner");
    expect(memoryRow(view, "Always answer briefly.").textContent).toContain("From a message m1");
    expect(memoryRow(view, "The project runs on Node 22.").textContent).toContain("Bot");
    expect(memoryRow(view, "The project runs on Node 22.").textContent).toContain("From a run r7");

    // The owner clears one entry; the list and the room its kind uses follow.
    flush(() =>
      fireEvent.click(memoryRow(view, "Always answer briefly.").querySelector(".row__remove")!),
    );
    // The removal names the Bot the entry belongs to, so the Space can refuse
    // an entry that belongs to another Bot.
    await waitFor(() => expect(space.memoryRemoves).toEqual([{ bot: "b1", memory: "mem1" }]));
    await waitFor(() => expect(memory()).not.toContain("Always answer briefly."));
    await waitFor(() =>
      expect(memory()).toContain(`${formatBytes(0)} / ${formatBytes(space.memoryLimits.rule)}`),
    );

    // The last entry goes too: the page keeps the room each kind has left, and
    // the advice that returns once nothing is remembered.
    flush(() =>
      fireEvent.click(
        memoryRow(view, "The project runs on Node 22.").querySelector(".row__remove")!,
      ),
    );
    await waitFor(() =>
      expect(space.memoryRemoves).toEqual([
        { bot: "b1", memory: "mem1" },
        { bot: "b1", memory: "mem2" },
      ]),
    );
    await waitFor(() => expect(memory()).toContain("Ask the Bot in a Chat to remember something."));
    expect(memory()).toContain(`${formatBytes(0)} / ${formatBytes(space.memoryLimits.rule)}`);
    expect(memory()).toContain(`${formatBytes(0)} / ${formatBytes(space.memoryLimits.note)}`);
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
    space.memories = {
      // The Space lists a Chat's entry before the owner's here, so the page is
      // what puts the scopes in their fixed order.
      b1: [userRule, secondUserRule, ownerRule, secondOwnerRule, ownerNote],
    };
    const view = await openBots();

    const memory = () => memoryPanel(view).textContent ?? "";
    const scopeCapacity = (title: string) =>
      [...memoryPanel(view).querySelectorAll<HTMLElement>(".memory__scope")]
        .find((scope) =>
          scope.querySelector(".memory__scope-title")?.textContent?.startsWith(title),
        )
        ?.querySelector(".memory__capacity")?.textContent ?? "";
    // Inside a kind, the owner's entries come before the ones that apply in one
    // Chat.
    expect(memory().indexOf("Memory rules · Owner")).toBeGreaterThanOrEqual(0);
    expect(memory().indexOf("Memory rules · User")).toBeGreaterThanOrEqual(0);
    expect(memory().indexOf("Memory rules · Owner")).toBeLessThan(
      memory().indexOf("Memory rules · User"),
    );
    // The Notes kind follows the Memory rules kind, and names its own scope.
    expect(memory().indexOf("Memory rules · User")).toBeLessThan(memory().indexOf("Notes · Owner"));
    // Two Chats are two independent budgets, not one sum against the limit.
    expect(memory()).toContain("Memory rules · User (h9)");
    expect(memory()).toContain("Memory rules · User (h10)");
    // A scope the kind holds no entry in shows no group.
    expect(memory()).not.toContain("Memory rules · Group");
    expect(memory()).not.toContain("Notes · User");
    // Each scope counts the entries it groups against its kind's limit.
    expect(scopeCapacity("Memory rules · Owner")).toBe(
      `${formatBytes(ownerRule.size + secondOwnerRule.size)} / ${formatBytes(space.memoryLimits.rule)}`,
    );
    expect(scopeCapacity("Memory rules · User")).toBe(
      `${formatBytes(userRule.size)} / ${formatBytes(space.memoryLimits.rule)}`,
    );
    expect(scopeCapacity("Memory rules · User (h10)")).toBe(
      `${formatBytes(secondUserRule.size)} / ${formatBytes(space.memoryLimits.rule)}`,
    );
    expect(scopeCapacity("Notes · Owner")).toBe(
      `${formatBytes(ownerNote.size)} / ${formatBytes(space.memoryLimits.note)}`,
    );
    // Each row still names its own scope too.
    expect(memoryRow(view, "Always answer briefly.").textContent).toContain("Owner");
    expect(memoryRow(view, "Keep replies short.").textContent).toContain("User");
  });

  it("shows removal only for a memory entry the User may clear", async () => {
    space.memories = {
      b1: [
        memoryOf({ memory: "mem9", text: "The owner may clear this." }),
        memoryOf({
          memory: "mem10",
          text: "The owner may not clear this.",
          removable: false,
        }),
      ],
    };
    const view = await openBots();

    const removable = memoryRow(view, "The owner may clear this.");
    const retained = memoryRow(view, "The owner may not clear this.");
    expect(removable.querySelector(".row__remove")).toBeTruthy();
    expect(retained.querySelector(".row__remove")).toBeNull();
    // Editing follows the same rule: an entry the User may not clear keeps no
    // editor either.
    expect(removable.querySelector(".row__edit")).toBeTruthy();
    expect(retained.querySelector(".row__edit")).toBeNull();
    // The entry stays readable even when the User may not clear it.
    expect(retained.querySelector(".memory__text")?.textContent).toBe(
      "The owner may not clear this.",
    );
  });

  it("shows a memory entry it does not read with its metadata only", async () => {
    space.memories = {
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
    const view = await openBots();

    // The owner audits the entry without reading it: its scope, author, source,
    // and size, and no text.
    const row = memoryRow(view, "777 B");
    expect(row.querySelector(".row__name")).toBeNull();
    expect(row.textContent).toContain("User");
    expect(row.textContent).toContain("From a message m1");
    // Without the text there is no draft to edit, so the owner only audits and
    // clears it.
    expect(row.querySelector(".row__edit")).toBeNull();
    // The owner still clears it.
    flush(() => fireEvent.click(row.querySelector(".row__remove")!));
    await waitFor(() => expect(space.memoryRemoves).toEqual([{ bot: "b1", memory: "mem3" }]));
  });

  it("offers the add form with no entry and names what each kind may hold", async () => {
    const view = await openBots();
    await openBotTab(view, "rules");

    // With no entry, the page still offers the form that adds one, and says
    // what each kind may hold.
    const memory = memoryPanel(view).textContent ?? "";
    expect(memory).toContain("Ask the Bot in a Chat to remember something.");
    expect(memory).toContain("Memory rules");
    expect(memory).toContain("Notes");
    // An empty memory still names the room each kind has left.
    expect(memory).toContain(`${formatBytes(0)} / ${formatBytes(space.memoryLimits.rule)}`);
    expect(memory).toContain(`${formatBytes(0)} / ${formatBytes(space.memoryLimits.note)}`);
    // The form takes a kind and the text, and names the two kinds the Space
    // keeps; its Save waits for text.
    expect(field<HTMLSelectElement>(view, "memory_kind").value).toBe("rule");
    expect(field<HTMLTextAreaElement>(view, "memory_text").value).toBe("");
    expect(button(view, "Add memory").disabled).toBe(true);
  });

  it("adds an owner memory entry and reads the list again", async () => {
    const view = await openBots();
    await openBotTab(view, "rules");

    type(view, "memory_text", "Always answer briefly.");
    flush(() => fireEvent.click(button(view, "Add memory")));

    // The owner writes an owner entry: the scope follows the reader, and the
    // form names no Chat because the Space derives the owner's.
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
    // The list reads again, so the new entry shows, and the form is empty for
    // the next one.
    await waitFor(() => expect(memoryPanel(view).textContent).toContain("Always answer briefly."));
    await waitFor(() => expect(field<HTMLTextAreaElement>(view, "memory_text").value).toBe(""));
  });

  it("sends no memory write for text that is only space", async () => {
    const view = await openBots();
    await openBotTab(view, "rules");

    type(view, "memory_text", "   \n  ");
    const add = button(view, "Add memory");
    expect(add.disabled).toBe(true);
    flush(() => fireEvent.click(add));
    await drain();

    expect(space.memorySaves).toEqual([]);
  });

  it("adds a user entry for a User who does not own the Bot", async () => {
    // The other User shares the Bot with this account by name.
    space.bot.owner = "u2";
    space.bot.access = { kind: "named", users: ["u1"] };
    try {
      const view = await openBots();
      await openBotTab(view, "rules");

      type(view, "memory_text", "Keep replies short.");
      flush(() => fireEvent.click(button(view, "Add memory")));

      // A User who does not own the Bot writes that User's entry, and the Space
      // derives the Chat from the caller.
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
    } finally {
      space.bot.owner = "u1";
      space.bot.access = { kind: "owner_only" };
    }
  });

  it("edits a memory entry with its own kind, scope, and replacement", async () => {
    space.memories = {
      b1: [
        memoryOf({
          memory: "mem5",
          scope: "owner",
          scope_id: null,
          text: "Keep replies short.",
        }),
      ],
    };
    const view = await openBots();
    await openBotTab(view, "rules");

    const row = memoryRow(view, "Keep replies short.");
    flush(() => fireEvent.click(row.querySelector(".row__edit")!));
    const editor = field<HTMLTextAreaElement>(view, "memory_edit_text");
    // The editor starts from the entry's own text.
    expect(editor.value).toBe("Keep replies short.");
    type(view, "memory_edit_text", "Keep replies brief.");
    flush(() => fireEvent.click(memoryPanel(view).querySelector(".row__editor .btn--primary")!));

    // The save keeps the entry's kind and scope, and replaces the entry itself.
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
    // The replaced entry leaves, the new text shows, and the editor closes.
    await waitFor(() => expect(memoryPanel(view).textContent).toContain("Keep replies brief."));
    expect(memoryPanel(view).textContent).not.toContain("Keep replies short.");
    expect(memoryPanel(view).querySelector('[name="memory_edit_text"]')).toBeNull();
  });

  it("keeps the edit draft when the Space refuses the save", async () => {
    space.memories = {
      b1: [memoryOf({ memory: "mem5", text: "Keep replies short." })],
    };
    const view = await openBots();
    await openBotTab(view, "rules");
    flush(() =>
      fireEvent.click(memoryRow(view, "Keep replies short.").querySelector(".row__edit")!),
    );
    type(view, "memory_edit_text", "Keep replies brief.");
    space.refuse.memory_save = new ProtocolError("forbidden", "The Space does not allow that.");
    flush(() => fireEvent.click(memoryPanel(view).querySelector(".row__editor .btn--primary")!));

    // The banner says why, in the User's words, and the draft keeps what the
    // User typed.
    await waitFor(() =>
      expect(element(view, ".banner--error").textContent).toContain(
        "This Space does not allow that change.",
      ),
    );
    expect(field<HTMLTextAreaElement>(view, "memory_edit_text").value).toBe("Keep replies brief.");
  });

  it("clears an accepted add draft when the follow-up read fails", async () => {
    const view = await openBots();
    await openBotTab(view, "rules");
    type(view, "memory_text", "Always answer briefly.");
    space.refuse.memory_list = new ProtocolError("internal", "The list is unavailable.");
    flush(() => fireEvent.click(button(view, "Add memory")));

    await waitFor(() => expect(space.memorySaves).toHaveLength(1));
    // The write committed, so the editor clears even though the list could
    // not read it back.
    await waitFor(() => expect(field<HTMLTextAreaElement>(view, "memory_text").value).toBe(""));
  });

  it("shows a memory entry another client wrote", async () => {
    const view = await openBots();
    const memory = () => memoryPanel(view).textContent ?? "";
    expect(memory()).toContain("Ask the Bot in a Chat to remember something.");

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
    record("neha.memory.added", { memory: "mem4", bot: "b1" });
    await waitFor(() => expect(memory()).toContain("Deploys run from main."));

    space.memories = { b1: [] };
    record("neha.memory.removed", { memory: "mem4" });
    await waitFor(() => expect(memory()).toContain("Ask the Bot in a Chat to remember something."));
  });

  it("keeps the newest memory answer when two reads land out of order", async () => {
    space.memories = { b1: [memoryOf({ memory: "mem1", text: "Old rule." })] };
    // Every memory read waits until the test lets it answer.
    space.holdMemories();
    const view = await openBotLoading();
    await waitFor(() => expect(space.memoryHolds).toHaveLength(1));

    // The memory changes while the page is opening: a new entry replaces the old
    // one, and the event's read answers about the newer record.
    space.memories = { b1: [memoryOf({ memory: "mem2", text: "New rule." })] };
    record("neha.memory.added", { memory: "mem2", bot: "b1" });
    await waitFor(() => expect(space.memoryHolds).toHaveLength(2));

    // The newer read answers first, the page-opening read after it. The older
    // answer speaks about a record the page has already replaced, so it is
    // dropped rather than taking the new entry away.
    space.releaseMemoryRead(1);
    await drain();
    space.releaseMemoryRead(0);
    await waitFor(() => expect(element(view, ".bot-panel")).toBeTruthy());
    await waitFor(() => expect(anyPanelText(view, "Memory")).toContain("New rule."));
    expect(anyPanelText(view, "Memory")).not.toContain("Old rule.");
  });

  it("does not lose a memory entry that lands while the page is opening", async () => {
    space.memories = { b1: [memoryOf({ memory: "mem1", text: "Old rule." })] };
    // The page's memory answer lands, and the page still waits on its rules.
    space.holdRules("b1");
    const view = await openBotLoading();
    await waitFor(() => expect(space.asked).toContain("memory_list"));
    await drain();
    expect(element(view, ".bot-panel .page__empty").textContent).toBe("Loading the Bot…");

    // The memory changes after that answer, while the page has no Bot yet.
    space.memories = { b1: [memoryOf({ memory: "mem2", text: "New rule." })] };
    record("neha.memory.added", { memory: "mem2", bot: "b1" });
    await waitFor(() =>
      expect(space.asked.filter((name) => name === "memory_list")).toHaveLength(2),
    );

    // The rules answer lets the page finish. The event's read fills memory in,
    // so the entry is not lost with the page's first answer.
    space.releaseRules();
    await waitFor(() => expect(element(view, ".bot-panel")).toBeTruthy());
    await waitFor(() => expect(anyPanelText(view, "Memory")).toContain("New rule."));
    expect(anyPanelText(view, "Memory")).not.toContain("Old rule.");
  });

  it("says why the Space refused a change", async () => {
    space.refuse.bot_update = new ProtocolError("forbidden", "The Space does not allow that.");
    const view = await openBots();

    type(view, "bot_name", "Nova");
    press(view, "Save name");

    // The page names the refusal where the change was asked for, and keeps the
    // Bot's own name.
    await waitFor(() => expect(space.asked).toContain("bot_update"));
    await waitFor(() =>
      expect(element(view, '[role="alert"]').textContent).toBe(
        "This Space does not allow that change.",
      ),
    );
    await waitFor(() =>
      expect(element(view, ".bot-panel .page__titles h1").textContent).toBe("Scout"),
    );
  });

  it("keeps the Model the Space still holds when it refuses a choice", async () => {
    space.models = [thinker, quiet];
    space.refuse.bot_update = new ProtocolError("forbidden", "The Space does not allow that.");
    const view = await openBots();

    pickModel(view, "Atlas");
    await waitFor(() => expect(space.asked).toContain("bot_update"));
    // The row says what the Space holds, not what it refused.
    await waitFor(() =>
      expect(element(view, ".bot-model__trigger").textContent).toBe(
        "Space default · runs at Medium",
      ),
    );
    await waitFor(() =>
      expect(element(view, '[role="alert"]').textContent).toBe(
        "This Space does not allow that change.",
      ),
    );
  });

  it("connects a Provider from the catalog", async () => {
    space.providers = [];
    space.vendors = [
      {
        id: "openai",
        name: "OpenAI",
        protocol: "openai_responses",
        selectable: true,
        api: "https://api.openai.com/v1",
        npm: "@ai-sdk/openai",
        env: ["OPENAI_API_KEY"],
        doc: null,
        model_count: 12,
      },
    ];
    const view = await openSettings();

    expect(element(view, ".side-empty__title").textContent).toBe("No Provider yet");
    // The form is one action under the list, never a form that sits open.
    expect(view.container.querySelector(".provider-connect")).toBeNull();
    press(view, "Add Provider");
    // Choosing a Provider is a card, never a protocol question asked first.
    await waitFor(() =>
      expect(view.container.querySelector(".provider-catalog__card")).toBeTruthy(),
    );
    expect(vendorCard(view, "OpenAI").textContent).toContain("12 Models");

    // The primary never reads as broken: pressing it empty says what it needs.
    press(view, "Connect Provider");
    await waitFor(() =>
      expect(element(view, ".field__error").textContent).toContain("Choose a Provider"),
    );
    expect(space.connects).toHaveLength(0);
    flush(() => fireEvent.click(vendorCard(view, "OpenAI")));
    type(view, "api_key", "sk-test");
    expect(button(view, "Connect Provider").disabled).toBe(false);

    // The advanced fields stay out of the way until they are asked for.
    expect(view.container.querySelector('[name="connect_base_url"]')).toBeNull();
    press(view, "Advanced");
    await waitFor(() => expect(field<HTMLInputElement>(view, "connect_base_url")).toBeTruthy());

    press(view, "Connect Provider");
    await waitFor(() => expect(space.connects).toHaveLength(1));
    expect(space.connects[0]).toMatchObject({ vendor: "openai", api_key: "sk-test" });
    // The new Provider is listed under the name a reader knows, and the key is
    // never shown again: the form it was typed into is gone.
    await waitFor(() =>
      expect(element(view, ".provider-card__name").textContent).toContain("OpenAI"),
    );
    await waitFor(() => expect(view.container.querySelector('[name="api_key"]')).toBeNull());
    const connectedDefault = space.models.find((model) => model.is_default)?.name;
    await waitFor(() =>
      expect(element(view, ".settings-models__note").textContent).toBe(
        `Provider added. Default Model: OpenAI · ${connectedDefault}`,
      ),
    );
  });

  it("names a Provider value Settings refused", async () => {
    space.providers = [];
    space.vendors = [openaiVendor];
    space.refuse.provider_connect = new ProtocolError(
      "invalid_argument",
      "the API key was rejected",
    );
    const view = await openSettings();

    press(view, "Add Provider");
    await waitFor(() =>
      expect(view.container.querySelector(".provider-catalog__card")).toBeTruthy(),
    );
    flush(() => fireEvent.click(vendorCard(view, "OpenAI")));
    type(view, "api_key", "sk-bad");
    press(view, "Connect Provider");

    await waitFor(() =>
      expect(element(view, ".dialog__error").textContent).toContain("the API key was rejected"),
    );
    expect(space.asked).toContain("provider_connect");
    expect(field<HTMLInputElement>(view, "api_key")).toBeTruthy();
  });

  it("previews inherited catalog metadata without writing a Provider", async () => {
    space.vendors = [openaiVendor];
    space.catalogPreviews.openai = openaiPreview();
    const seq = space.seq;
    const view = await openSettings();

    press(view, "Add Provider");
    await waitFor(() =>
      expect(view.container.querySelector(".provider-catalog__card")).toBeTruthy(),
    );
    flush(() => fireEvent.click(vendorCard(view, "OpenAI")));
    await waitFor(() =>
      expect(element(view, ".provider-preview__summary").textContent).toContain(
        "Will connect 2 Models · Default: Atlas",
      ),
    );
    const preview = element(view, ".provider-preview");
    // The Models stay a disclosure, not the default reading.
    expect(preview.querySelector(".provider-preview__list")).toBeNull();
    flush(() => fireEvent.click(button(view, "View Models")));
    await waitFor(() => expect(preview.querySelector(".provider-preview__list")).not.toBeNull());
    expect(preview.textContent).toContain("Atlas Pro");
    expect(preview.textContent).toContain("Context 400,000 · Max output 128,000");
    expect(preview.textContent).toContain("images · tools · Thinking Low · High");
    expect(preview.textContent).toContain("deprecated");
    expect(space.catalogShows).toEqual([{ vendor: "openai", protocol: undefined }]);
    expect(space.connects).toEqual([]);
    expect(space.providerAdds).toEqual([]);
    expect(space.seq).toBe(seq);
  });

  it("fetches custom endpoint Models with explicit metadata and connects only the selection", async () => {
    space.vendors = [openaiVendor];
    space.catalogPreviews.openai = openaiPreview();
    space.discoveredModels = [
      {
        name: "endpoint-atlas",
        display_name: "Endpoint Atlas",
        context_limit: 64_000,
        max_output: 4_000,
        reads_images: false,
        thinks: false,
        tools: true,
        thinking: null,
        thinking_levels: [],
        source: { kind: "discovered" },
      },
      {
        name: "endpoint-mini",
        display_name: "Endpoint Mini",
        context_limit: 32_000,
        max_output: 2_000,
        reads_images: false,
        thinks: false,
        tools: true,
        thinking: null,
        thinking_levels: [],
        source: { kind: "discovered" },
      },
    ];
    const view = await openSettings();

    press(view, "Add Provider");
    await waitFor(() => expect(button(view, "Custom endpoint")).toBeTruthy());
    press(view, "Custom endpoint");
    type(view, "base_url", "https://proxy.example/v1");
    type(view, "api_key", "sk-preview");
    press(view, "Advanced");
    choose(view, "metadata_vendor", "openai");
    expect(view.container.textContent).toContain(
      "Only this field inherits catalog metadata. The client never sniffs the URL.",
    );
    press(view, "Fetch available models");
    await waitFor(() => expect(space.providerPreviews).toHaveLength(1));
    expect(space.providerPreviews[0]).toEqual({
      base_url: "https://proxy.example/v1",
      api_key: "sk-preview",
      protocol: "chat_completions",
      metadata_vendor: "openai",
      discover: true,
    });
    await waitFor(() => expect(element(view, ".provider-preview")).toBeTruthy());
    const preview = element(view, ".provider-preview");
    expect(preview.textContent).toContain("Endpoint Atlas");
    expect(preview.textContent).toContain("Context 64,000 · Max output 4,000");
    expect(preview.textContent).toContain("Endpoint Mini");
    expect(space.providerAdds).toEqual([]);

    flush(() => fireEvent.click(field<HTMLInputElement>(view, "discover_endpoint-atlas")));
    expect(button(view, "Connect the 1 selected Models")).toBeTruthy();
    press(view, "Connect the 1 selected Models");
    await waitFor(() => expect(space.providerAdds).toHaveLength(1));
    expect(space.providerAdds[0]).toEqual({
      protocol: "chat_completions",
      base_url: "https://proxy.example/v1",
      api_key: "sk-preview",
      models: [],
      metadata_vendor: "openai",
      discover: true,
      selected_models: ["endpoint-atlas"],
    });
    await waitFor(() =>
      expect(space.models.some((entry) => entry.name === "endpoint-atlas")).toBe(true),
    );
    expect(space.models.find((entry) => entry.name === "endpoint-atlas")).toMatchObject({
      context_limit: 64_000,
      max_output: 4_000,
      display_name: "Endpoint Atlas",
      source: { kind: "discovered" },
    });
    expect(space.models.some((entry) => entry.name === "endpoint-mini")).toBe(false);
  });

  it("overrides and resets one Model field without changing the others", async () => {
    space.vendors = [openaiVendor];
    space.providers = [
      {
        id: "v1",
        protocol: "openai_responses",
        base_url: "https://api.openai.com/v1",
        vendor: "openai",
      },
    ];
    space.catalogPreviews.openai = openaiPreview();
    space.models = [
      {
        ...thinker,
        source: { kind: "catalog", vendor: "openai", model: "Atlas" },
        display_name: "Atlas Pro",
      },
    ];
    const view = await openSettings();
    openProvider(view, "OpenAI");

    // The row is one line: the Model's name, what it can do, and the controls
    // that open its configuration.
    const row = () =>
      Array.from(view.container.querySelectorAll<HTMLElement>(".model-row")).find(
        (known) => known.querySelector(".model-row__name")?.textContent === "Atlas Pro",
      );
    expect(row()?.querySelector(".model-caps")?.textContent).toContain("400K");
    expect(row()?.querySelector(".badge--default")?.textContent).toBe("default");

    openModelConfig(view, "Atlas Pro");
    expect(configField<HTMLInputElement>("model_context_limit").value).toBe("400000");
    expect(configDialog().querySelector(".model-config__reset")).toBeNull();
    configType("model_context_limit", "256000");
    configSave();
    await waitFor(() => expect(space.modelSets).toHaveLength(1));
    expect(space.modelSets[0]).toEqual({
      model: "m1",
      overrides: { context_limit: 256_000 },
    });
    expect(space.models[0]?.max_output).toBe(128_000);

    // One field's Reset marks it for clearing; Save sends the reset alone.
    await waitFor(() => expect(document.querySelector(".model-config")).toBeNull());
    await waitFor(() => expect(element(view, ".settings").getAttribute("aria-busy")).toBe("false"));
    // Choosing a Model re-reads the Provider list, so the card that held the
    // row opens again before the next edit.
    openProvider(view, "OpenAI");
    await waitFor(() => expect(row()?.querySelector(".model-caps")?.textContent).toContain("256K"));
    openModelConfig(view, "Atlas Pro");
    flush(() => fireEvent.click(configButton("Reset")));
    expect(configButton("Reset").getAttribute("aria-pressed")).toBe("true");
    expect(configField<HTMLInputElement>("model_context_limit").disabled).toBe(true);
    configSave();
    await waitFor(() => expect(space.modelResets).toHaveLength(1));
    expect(space.modelResets[0]).toEqual({ model: "m1", fields: ["context_limit"] });
    await waitFor(() => expect(space.models[0]?.context_limit).toBe(400_000));
  });

  it("keeps the default Model's tools switch on", async () => {
    space.providers = [
      { id: "v1", protocol: "chat_completions", base_url: "http://manual", vendor: null },
    ];
    space.models = [thinker];
    const view = await openSettings();
    openProvider(view, "manual");
    openModelConfig(view, "Atlas");

    const tools = configField<HTMLInputElement>("model_tools");
    expect(tools.disabled).toBe(true);
    expect(tools.checked).toBe(true);
    expect(configDialog().textContent).toContain(
      "The default Model must call tools, so this switch stays on.",
    );
    // With nothing changed there is nothing to send: the switch it shows is
    // the Space's own value, not an override the Admin stated.
    configSave();
    await drain();
    expect(space.modelSets).toEqual([]);
    expect(space.modelResets).toEqual([]);
  });

  it("sends a disabled thinking override and resets it to inheritance", async () => {
    space.providers = [
      { id: "v1", protocol: "chat_completions", base_url: "http://manual", vendor: null },
    ];
    space.models = [thinker];
    const view = await openSettings();
    openProvider(view, "manual");
    openModelConfig(view, "Atlas");
    flush(() => fireEvent.click(configButton("Off")));
    configSave();

    await waitFor(() => expect(space.modelSets).toHaveLength(1));
    expect(space.modelSets[0]).toEqual({
      model: "m1",
      overrides: { thinking: { mode: "disabled" } },
    });
    await waitFor(() => expect(space.models[0]?.thinking).toBeNull());
    // The save closes the dialog; the next edit waits for the section to take
    // the answer so its row is a control again.
    await waitFor(() => expect(document.querySelector(".model-config")).toBeNull());
    await waitFor(() => expect(element(view, ".settings").getAttribute("aria-busy")).toBe("false"));
    openProvider(view, "manual");
    await waitFor(() => expect(element(view, ".model-row__name").textContent).toBe("Atlas"));
    openModelConfig(view, "Atlas");
    await waitFor(() => expect(configDialog().querySelector(".model-config__reset")).toBeTruthy());
    flush(() => fireEvent.click(configButton("Reset")));
    configSave();
    await waitFor(() => expect(space.modelResets).toEqual([{ model: "m1", fields: ["thinking"] }]));
  });

  it("adds a custom Provider from Settings and makes its Model the default", async () => {
    space.vendors = [openaiVendor];
    const view = await openSettings();

    press(view, "Add Provider");
    await waitFor(() => expect(button(view, "Custom endpoint")).toBeTruthy());
    expect(button(view, "Built-in catalog").getAttribute("aria-pressed")).toBe("true");
    press(view, "Custom endpoint");
    await waitFor(() => expect(field<HTMLInputElement>(view, "base_url")).toBeTruthy());

    type(view, "base_url", "https://models.example/v1");
    choose(view, "protocol", "openai_responses");
    type(view, "api_key", "sk-settings");
    press(view, "Enter Model IDs manually");
    await waitFor(() => expect(field<HTMLInputElement>(view, "model")).toBeTruthy());
    type(view, "model", "manual-model");
    press(view, "Advanced");
    type(view, "context_limit", "200000");
    type(view, "max_output", "16000");

    press(view, "Connect Provider");
    await waitFor(() => expect(space.providerAdds).toHaveLength(1));
    expect(space.providerAdds[0]).toEqual({
      protocol: "openai_responses",
      base_url: "https://models.example/v1",
      api_key: "sk-settings",
      models: [],
      declarations: [
        {
          name: "manual-model",
          overrides: { context_limit: 200_000, max_output: 16_000 },
        },
      ],
      default_model: "manual-model",
    });
    const addedAt = space.asked.indexOf("provider_add");
    expect(space.asked.slice(addedAt + 1)).toEqual(
      expect.arrayContaining(["provider_list", "model_list"]),
    );

    // The new endpoint and its Model are listed, and the named Model becomes
    // the one default instead of leaving the previous default in place.
    await waitFor(() =>
      expect(
        Array.from(view.container.querySelectorAll(".provider-card__name")).some((known) =>
          known.textContent?.includes("models.example"),
        ),
      ).toBe(true),
    );
    await waitFor(() =>
      expect(element(view, ".model-default").textContent).toContain("manual-model"),
    );
    expect(space.models.find((model) => model.name === "Atlas")?.is_default).toBe(false);
    expect(space.models.find((model) => model.name === "manual-model")?.is_default).toBe(true);
    await waitFor(() =>
      expect(element(view, ".settings-models__note").textContent).toBe(
        "Provider added. Default Model: models.example · manual-model",
      ),
    );
    openProvider(view, "models.example");
    await waitFor(() => expect(element(view, ".model-row__name").textContent).toBe("manual-model"));

    // The form that held the key is gone, and the key is not part of the row.
    await waitFor(() => expect(view.container.querySelector(".provider-connect")).toBeNull());
    expect(view.container.querySelector('[name="api_key"]')).toBeNull();
    expect(element(view, ".provider-card").textContent).not.toContain("sk-settings");
  });

  it("closes the custom Provider form on Cancel in Settings", async () => {
    space.vendors = [openaiVendor];
    const view = await openSettings();

    press(view, "Add Provider");
    await waitFor(() => expect(button(view, "Custom endpoint")).toBeTruthy());
    press(view, "Custom endpoint");
    await waitFor(() => expect(field<HTMLInputElement>(view, "base_url")).toBeTruthy());
    type(view, "base_url", "https://cancelled.example/v1");
    type(view, "api_key", "sk-cancelled");

    press(view, "Cancel");
    await waitFor(() => expect(button(view, "Add Provider")).toBeTruthy());
    expect(view.container.querySelector(".provider-connect")).toBeNull();
    expect(space.providerAdds).toHaveLength(0);
    expect(space.connects).toHaveLength(0);
    expect(view.container.textContent).not.toContain("sk-cancelled");

    press(view, "Add Provider");
    await waitFor(() => expect(button(view, "Custom endpoint")).toBeTruthy());
    expect(button(view, "Built-in catalog").getAttribute("aria-pressed")).toBe("true");
    press(view, "Custom endpoint");
    await waitFor(() => expect(field<HTMLInputElement>(view, "base_url")).toBeTruthy());
    expect(field<HTMLInputElement>(view, "api_key").value).toBe("");
  });

  it("uses the refreshed catalog in an open Add Provider form", async () => {
    space.vendors = [{ ...openaiVendor, id: "old-vendor", name: "Old Vendor" }];
    const view = await openSettings();
    await waitFor(() => expect(space.asked).toContain("catalog_list"));
    press(view, "Add Provider");
    await waitFor(() => expect(vendorCard(view, "Old Vendor")).toBeTruthy());

    // The refresh answers with a new directory. The form already on screen
    // must read that directory rather than keeping the old one it opened on.
    space.vendors = [openaiVendor];
    press(view, "Refresh catalog");
    await waitFor(() => expect(space.catalogRefreshes).toBe(1));
    await waitFor(() => expect(vendorCard(view, "OpenAI")).toBeTruthy());
    expect(
      Array.from(view.container.querySelectorAll(".provider-catalog__card-name")).some(
        (known) => known.textContent === "Old Vendor",
      ),
    ).toBe(false);
    const refreshedAt = space.asked.indexOf("catalog_refresh");
    expect(space.asked.slice(refreshedAt + 1)).toContain("catalog_list");
    await waitFor(() => expect(element(view, ".dialog__note").textContent).toBe("Catalog updated"));
  });

  it("recovers the catalog directory when an unchanged refresh follows a failed list", async () => {
    space.vendors = [{ ...openaiVendor, id: "old-vendor", name: "Old Vendor" }];
    const view = await openSettings();
    await waitFor(() => expect(space.asked).toContain("catalog_list"));
    press(view, "Add Provider");
    await waitFor(() => expect(vendorCard(view, "Old Vendor")).toBeTruthy());

    flush(() => fireEvent.click(element(view, ".model-catalog__toggle")));
    await waitFor(() => expect(element(view, "#model-catalog")).toBeTruthy());
    space.refuse.catalog_list = new TypeError("The catalog list is unavailable.");
    press(view, "Refresh catalog");
    await waitFor(() => expect(space.catalogRefreshes).toBe(1));
    await waitFor(() =>
      expect(element(view, "#model-catalog").textContent).toContain(t("settings.read.error")),
    );
    expect(vendorCard(view, "Old Vendor")).toBeTruthy();
    const failedRefreshAt = space.asked.indexOf("catalog_refresh");
    expect(space.asked.slice(failedRefreshAt + 1)).toContain("catalog_list");

    // The next refresh says the cache is unchanged. It must still read the
    // directory so a failed earlier list cannot leave the form stale forever.
    space.refuse.catalog_list = undefined;
    space.catalogRefreshChanged = false;
    space.vendors = [openaiVendor];
    press(view, "Refresh catalog");
    await waitFor(() => expect(space.catalogRefreshes).toBe(2));
    await waitFor(() => expect(vendorCard(view, "OpenAI")).toBeTruthy());
    const unchangedRefreshAt = space.asked.lastIndexOf("catalog_refresh");
    expect(space.asked.slice(unchangedRefreshAt + 1)).toContain("catalog_list");
    await waitFor(() =>
      expect(element(view, "#model-catalog").textContent).not.toContain(t("settings.read.error")),
    );
    await waitFor(() => expect(element(view, ".dialog__note").textContent).toBe("Catalog updated"));
  });

  it("drops a catalog key when a refresh removes its vendor or the catalog", async () => {
    const anthropic = { ...openaiVendor, id: "anthropic", name: "Anthropic" };
    space.vendors = [openaiVendor, anthropic];
    const view = await openSettings();

    press(view, "Add Provider");
    await waitFor(() => expect(vendorCard(view, "OpenAI")).toBeTruthy());
    flush(() => fireEvent.click(vendorCard(view, "OpenAI")));
    press(view, "Connect Provider");
    await waitFor(() => expect(element(view, ".field__error")).toBeTruthy());
    type(view, "api_key", "sk-openai");

    // Another vendor remains, so the mode stays catalog. The removed vendor's
    // key and selection must not survive the refreshed directory.
    space.vendors = [anthropic];
    press(view, "Refresh catalog");
    await waitFor(() => expect(space.catalogRefreshes).toBe(1));
    await waitFor(() => expect(vendorCard(view, "Anthropic")).toBeTruthy());
    // The removed vendor's selection is gone, so the form is back at the grid
    // and the key it held is not on screen at all.
    expect(view.container.querySelector(".provider-catalog__picked")).toBeNull();
    expect(view.container.querySelector('[name="api_key"]')).toBeNull();
    expect(view.container.querySelector(".field__error")).toBeNull();

    // Restoring the old vendor must not resurrect its forgotten selection.
    space.vendors = [openaiVendor, anthropic];
    press(view, "Refresh catalog");
    await waitFor(() => expect(space.catalogRefreshes).toBe(2));
    await waitFor(() => expect(vendorCard(view, "OpenAI")).toBeTruthy());
    expect(view.container.querySelector(".provider-catalog__picked")).toBeNull();

    // With no connectable vendor left, the effective mode becomes custom. The
    // catalog key cannot cross that boundary into the custom endpoint.
    flush(() => fireEvent.click(vendorCard(view, "OpenAI")));
    type(view, "api_key", "sk-openai-again");
    space.vendors = [];
    press(view, "Refresh catalog");
    await waitFor(() => expect(space.catalogRefreshes).toBe(3));
    await waitFor(() => expect(field<HTMLInputElement>(view, "base_url")).toBeTruthy());
    expect(field<HTMLInputElement>(view, "api_key").value).toBe("");
    expect(space.providerAdds).toHaveLength(0);
    expect(space.connects).toHaveLength(0);
  });

  it("falls back to a submittable custom form when an explicit catalog becomes empty", async () => {
    space.vendors = [openaiVendor];
    const view = await openSettings();

    press(view, "Add Provider");
    await waitFor(() => expect(vendorCard(view, "OpenAI")).toBeTruthy());
    press(view, "Custom endpoint");
    await waitFor(() => expect(field<HTMLInputElement>(view, "base_url")).toBeTruthy());
    press(view, "Built-in catalog");
    await waitFor(() => expect(vendorCard(view, "OpenAI")).toBeTruthy());
    expect(button(view, "Built-in catalog").getAttribute("aria-pressed")).toBe("true");
    flush(() => fireEvent.click(vendorCard(view, "OpenAI")));
    type(view, "api_key", "sk-old-catalog");

    space.vendors = [];
    press(view, "Refresh catalog");
    await waitFor(() => expect(space.catalogRefreshes).toBe(1));
    await waitFor(() => expect(field<HTMLInputElement>(view, "base_url")).toBeTruthy());
    expect(view.container.querySelector(".provider-modes")).toBeNull();
    expect(field<HTMLInputElement>(view, "api_key").value).toBe("");

    type(view, "base_url", "https://fallback.example/v1");
    type(view, "api_key", "sk-custom-fallback");
    press(view, "Enter Model IDs manually");
    await waitFor(() => expect(field<HTMLInputElement>(view, "model")).toBeTruthy());
    type(view, "model", "fallback-model");

    // The custom draft is now an explicit choice. A later catalog answer must
    // not take the form back or clear the key typed for this endpoint.
    space.vendors = [openaiVendor];
    press(view, "Refresh catalog");
    await waitFor(() => expect(space.catalogRefreshes).toBe(2));
    await waitFor(() => expect(button(view, "Custom endpoint")).toBeTruthy());
    expect(button(view, "Custom endpoint").getAttribute("aria-pressed")).toBe("true");
    expect(field<HTMLInputElement>(view, "base_url").value).toBe("https://fallback.example/v1");
    expect(field<HTMLInputElement>(view, "api_key").value).toBe("sk-custom-fallback");
    expect(field<HTMLInputElement>(view, "model").value).toBe("fallback-model");

    press(view, "Connect Provider");
    await waitFor(() => expect(space.providerAdds).toHaveLength(1));
    expect(space.providerAdds[0]).toMatchObject({
      protocol: "chat_completions",
      base_url: "https://fallback.example/v1",
      api_key: "sk-custom-fallback",
      models: [],
      declarations: [{ name: "fallback-model" }],
    });
    expect(space.connects).toHaveLength(0);
  });

  it("keeps custom endpoints available when the catalog cannot be read", async () => {
    space.vendors = [];
    space.refuse.catalog_list = new TypeError("The catalog is unavailable.");
    const view = await openSettings();
    flush(() => fireEvent.click(element(view, ".model-catalog__toggle")));
    await waitFor(() =>
      expect(element(view, "#model-catalog").textContent).toContain(t("settings.read.error")),
    );

    press(view, "Add Provider");
    await waitFor(() => expect(field<HTMLInputElement>(view, "base_url")).toBeTruthy());
    expect(view.container.querySelector('[name="vendor"]')).toBeNull();
    type(view, "base_url", "http://127.0.0.1:8000/v1");
    choose(view, "protocol", "anthropic_messages");
    type(view, "api_key", "sk-offline");
    press(view, "Enter Model IDs manually");
    await waitFor(() => expect(field<HTMLInputElement>(view, "model")).toBeTruthy());
    type(view, "model", "offline-model");
    press(view, "Connect Provider");

    await waitFor(() => expect(space.providerAdds).toHaveLength(1));
    expect(space.providerAdds[0]).toEqual({
      protocol: "anthropic_messages",
      base_url: "http://127.0.0.1:8000/v1",
      api_key: "sk-offline",
      models: [],
      declarations: [{ name: "offline-model" }],
      default_model: "offline-model",
    });
    await waitFor(() =>
      expect(element(view, ".model-default").textContent).toContain("offline-model"),
    );
    await waitFor(() =>
      expect(
        Array.from(view.container.querySelectorAll(".provider-card__name")).some((known) =>
          known.textContent?.includes("127.0.0.1"),
        ),
      ).toBe(true),
    );
    await waitFor(() => expect(view.container.querySelector(".provider-connect")).toBeNull());
    openProvider(view, "127.0.0.1");
    await waitFor(() =>
      expect(element(view, ".model-row__name").textContent).toBe("offline-model"),
    );
    expect(view.container.querySelector(".provider-connect")).toBeNull();
    await waitFor(() => expect(view.container.querySelector(".dialog__error")).toBeNull());
  });

  it("makes one Model the default every Bot starts from", async () => {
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

    // The section states the default Model, and the chooser offers the change.
    expect(element(view, ".model-default-card").textContent).toContain("Space default");
    expect(element(view, ".model-default").textContent).toContain("Atlas");
    flush(() => fireEvent.click(element(view, ".model-default")));
    await waitFor(() => expect(defaultPicker()).toBeTruthy());
    // The Settings dialog's focus trap lets the portaled popover own the
    // keyboard, so opening the chooser lands on its search field.
    await waitFor(() =>
      expect(document.activeElement).toBe(
        document.querySelector('input[name="default_model_search"]'),
      ),
    );
    const radios = () => document.querySelectorAll<HTMLInputElement>('input[name="default_model"]');
    expect(radios()).toHaveLength(2);
    expect(radios()[0]?.checked).toBe(true);
    expect(radios()[1]?.checked).toBe(false);

    flush(() => fireEvent.click(radios()[1] as HTMLInputElement));
    await waitFor(() => expect(space.defaults).toEqual(["m2"]));
    await waitFor(() =>
      expect(element(view, ".settings-models__note").textContent).toBe("Default Model saved"),
    );
    // The default moved to the Model that was chosen, and the chooser closed.
    await waitFor(() =>
      expect(element(view, ".model-default").textContent).toContain("Atlas mini"),
    );
    expect(defaultPicker()).toBeNull();
  });

  it("shows what the catalog's cache holds and refreshes it", async () => {
    space.catalog = {
      source: "https://models.dev/api.json",
      builtin: false,
      etag: null,
      fetched_at: 1_764_000_000,
      checked_at: 1_764_000_000,
      age_seconds: 60,
      stale: true,
      provider_count: 42,
      cache_path: "/home/catalog.json",
      model_count: 900,
    };
    const view = await openSettings();
    expect(view.container.querySelector('.settings__item[data-section="catalog"]')).toBeNull();
    // The catalog is one folded line; its details are not in the dialog until
    // the line is opened.
    expect(element(view, ".model-catalog__toggle").getAttribute("aria-expanded")).toBe("false");
    expect(view.container.querySelector("#model-catalog")).toBeNull();
    flush(() => fireEvent.click(element(view, ".model-catalog__toggle")));
    await waitFor(() => expect(element(view, "#model-catalog")).toBeTruthy());
    expect(element(view, ".model-catalog__toggle").getAttribute("aria-expanded")).toBe("true");

    expect(rowValue(view, "Models", "Source")).toContain("https://models.dev/api.json");
    expect(rowValue(view, "Models", "Fetched")).toContain("Nov");
    expect(rowValue(view, "Models", "Providers")).toBe("42");
    expect(rowValue(view, "Models", "Models")).toBe("900");
    // A cache that is due says so.
    expect(rowValue(view, "Models", "Freshness")).toContain("A newer catalog is due.");

    press(view, "Refresh catalog");
    await waitFor(() => expect(space.catalogRefreshes).toBe(1));
    await waitFor(() => expect(element(view, ".dialog__note").textContent).toBe("Catalog updated"));
    await waitFor(() => expect(rowValue(view, "Models", "Freshness")).toContain("Up to date"));
  });

  it("refreshes the Models a Provider offers", async () => {
    space.models = [thinker];
    const view = await openSettings();
    expect(element(view, ".provider-card__name").textContent).toContain("provider");

    // Refreshing is the Provider's own action in its menu.
    providerAction(view, "provider", "Refresh Models");
    await waitFor(() => expect(space.refreshes).toEqual(["v1"]));
    await waitFor(() =>
      expect(element(view, ".settings-models__note").textContent).toBe("Models refreshed"),
    );
  });

  it("replaces a Provider's key and never shows it again", async () => {
    space.models = [thinker];
    const view = await openSettings();
    providerAction(view, "provider", "Edit Provider");
    await waitFor(() => expect(document.querySelector(".dialog--md")).toBeTruthy());
    const dialog = document.querySelector<HTMLElement>(".dialog--md");
    if (!dialog) throw new Error("no Provider edit dialog");
    const key = dialog.querySelector<HTMLInputElement>('[name="provider_edit_api_key"]');
    if (!key) throw new Error("no replacement key field");
    // A blank key keeps the saved one; the form still saves a name change.
    expect(key.value).toBe("");
    flush(() => fireEvent.input(key, { target: { value: "sk-new" } }));
    flush(() => fireEvent.click(within(dialog).getByRole("button", { name: "Save" })));
    await waitFor(() =>
      expect(space.providerEdits).toEqual([{ provider: "v1", api_key: "sk-new" }]),
    );
    // The field that held the key closes, and the secret is not part of the
    // page it came from.
    await waitFor(() => expect(document.querySelector(".dialog--md")).toBeNull());
    expect(element(view, ".provider-card").textContent).not.toContain("sk-new");
  });

  it("renames a Provider through its edit dialog", async () => {
    space.models = [thinker];
    const view = await openSettings();
    providerAction(view, "provider", "Edit Provider");
    await waitFor(() => expect(document.querySelector(".dialog--md")).toBeTruthy());
    const dialog = document.querySelector<HTMLElement>(".dialog--md");
    if (!dialog) throw new Error("no Provider edit dialog");
    const name = dialog.querySelector<HTMLInputElement>('[name="provider_edit_name"]');
    if (!name) throw new Error("no Provider name field");
    flush(() => fireEvent.input(name, { target: { value: "Production provider" } }));
    flush(() => fireEvent.click(within(dialog).getByRole("button", { name: "Save" })));

    await waitFor(() =>
      expect(space.providerEdits).toEqual([{ provider: "v1", name: "Production provider" }]),
    );
    await waitFor(() =>
      expect(element(view, ".provider-card__name").textContent).toBe("Production provider"),
    );
  });

  it("tests a saved Provider from its menu", async () => {
    space.models = [thinker];
    const view = await openSettings();
    providerAction(view, "provider", "Test connection");

    await waitFor(() => expect(space.providerTests).toEqual([{ provider: "v1" }]));
    await waitFor(() =>
      expect(element(view, ".provider-card").textContent).toContain(
        "Connection works · 12 ms (2 Models)",
      ),
    );
  });

  it("adds a Model the endpoint lists and removes it from the card", async () => {
    space.providers = [
      { id: "v1", protocol: "chat_completions", base_url: "http://manual", vendor: null },
    ];
    space.models = [thinker, { ...plain, provider: "v1", is_default: false }];
    const view = await openSettings();
    openProvider(view, "manual");
    await waitFor(() => expect(element(view, ".model-row__name").textContent).toBe("Atlas"));

    press(view, "Add Model");
    await waitFor(() => expect(maybeButton(view, "Fetch available models")).toBeTruthy());
    press(view, "Fetch available models");
    await waitFor(() => expect(view.getByText("endpoint-atlas")).toBeTruthy());
    press(view, "Add Models");

    await waitFor(() =>
      expect(space.providerEdits).toEqual([
        { provider: "v1", add_models: [{ name: "endpoint-atlas" }] },
      ]),
    );
    await waitFor(() =>
      expect(
        Array.from(view.container.querySelectorAll(".model-row__name")).some(
          (known) => known.textContent === "endpoint-atlas",
        ),
      ).toBe(true),
    );

    const row = Array.from(view.container.querySelectorAll<HTMLElement>(".model-row")).find(
      (known) => known.textContent?.includes("endpoint-atlas"),
    );
    if (!row) throw new Error("no added Model row");
    const remove = Array.from(row.querySelectorAll("button")).find(
      (known) => known.textContent?.trim() === "Remove Model",
    );
    if (!remove) throw new Error("no Remove Model action");
    flush(() => fireEvent.click(remove));
    const confirm = element(view, ".model-remove");
    const confirmRemove = Array.from(confirm.querySelectorAll("button")).find(
      (known) => known.textContent?.trim() === "Remove Model",
    );
    if (!confirmRemove) throw new Error("no Remove Model confirmation");
    flush(() => fireEvent.click(confirmRemove));

    await waitFor(() =>
      expect(space.providerEdits[1]).toEqual({
        provider: "v1",
        remove_models: ["endpoint-atlas"],
      }),
    );
    await waitFor(() =>
      expect(
        Array.from(view.container.querySelectorAll(".model-row__name")).some(
          (known) => known.textContent === "endpoint-atlas",
        ),
      ).toBe(false),
    );
  });

  it("pauses every Model but the default in one command", async () => {
    space.providers = [
      { id: "v1", protocol: "chat_completions", base_url: "http://manual", vendor: null },
    ];
    space.models = [thinker, { ...plain, provider: "v1", is_default: false }];
    const view = await openSettings();
    openProvider(view, "manual");
    await waitFor(() => expect(maybeButton(view, "Only default")).toBeTruthy());
    press(view, "Only default");

    await waitFor(() =>
      expect(space.modelSetEnableds).toEqual([
        { provider: "v1", models: ["m1", "m3"], enabled: false },
      ]),
    );
    await waitFor(() =>
      expect(element(view, ".settings-models__note").textContent).toBe(
        "The default Model stays enabled.",
      ),
    );
    expect(space.models.find((known) => known.is_default)?.overrides?.enabled).not.toBe(false);
  });

  it("removes a Provider after a second press", async () => {
    space.models = [{ ...thinker, is_default: false }];
    const view = await openSettings();
    const card = element(view, ".provider-card");
    expect(card.querySelector(".provider-card__name")?.textContent).toBe("provider");
    expect(card.textContent).toContain("Configured");
    expect(card.textContent).toContain("1 Models");
    // The card shows its two frequent controls; maintenance waits in its menu.
    expect(card.querySelector('[aria-label="Provider actions"]')).toBeTruthy();

    // Removing drops every Model the Provider offers, so the first press only
    // arms it.
    providerAction(view, "provider", "Remove");
    await waitFor(() => expect(button(view, "Remove Provider")).toBeTruthy());
    expect(space.removals).toEqual([]);
    press(view, "Remove Provider");
    await waitFor(() => expect(space.removals).toEqual(["v1"]));
    await waitFor(() =>
      expect(element(view, ".side-empty__title").textContent).toBe("No Provider yet"),
    );
  });

  it("removes the Provider that holds the Space's default", async () => {
    space.models = [thinker];
    const view = await openSettings();
    providerAction(view, "provider", "Remove");
    await waitFor(() => expect(button(view, "Remove Provider")).toBeTruthy());
    expect(element(view, ".inline-confirm__hint").textContent).toBe(
      "This removes its Models and saved API key. Bots using it fail on their next request.",
    );
    press(view, "Remove Provider");
    await waitFor(() => expect(space.removals).toEqual(["v1"]));
    await waitFor(() =>
      expect(element(view, ".side-empty__title").textContent).toBe("No Provider yet"),
    );
    expect(element(view, ".model-default").textContent).toContain("No default Model");
  });

  it("keeps the last good catalog when the Space has none of its own", async () => {
    space.catalog = {
      source: "builtin",
      builtin: true,
      etag: null,
      fetched_at: null,
      checked_at: null,
      age_seconds: null,
      stale: false,
      provider_count: 3,
      cache_path: "/home/catalog.json",
      model_count: 40,
    };
    const view = await openSettings();
    flush(() => fireEvent.click(element(view, ".model-catalog__toggle")));
    await waitFor(() => expect(element(view, "#model-catalog")).toBeTruthy());

    expect(rowValue(view, "Models", "Source")).toContain("Built-in snapshot");
    // A cache the Space never wrote names no day.
    expect(rowValue(view, "Models", "Fetched")).toContain("never");
    expect(anyPanelText(view, "Models")).toContain("The last known good catalog is kept.");
  });

  it("says when nothing is connected yet", async () => {
    space.providers = [];
    space.models = [];
    space.chats = [];
    const view = renderApp();
    await waitFor(() => expect(element(view, ".roster")).toBeTruthy());

    // A Space with no Bot shows the roster's empty state and the setup steps.
    expect(element(view, ".side-empty__title").textContent).toBe("No Bots yet");
    expect(view.container.querySelector(".bot-panel")).toBeNull();

    // One section holds Providers and their Models: with no Provider, it says
    // what is missing and offers the one action that fixes it.
    await openSettingsSurface(view);
    flush(() => fireEvent.click(button(view, "Models")));
    await waitFor(() =>
      expect(element(view, ".settings__pane .side-empty__title").textContent).toBe(
        "No Provider yet",
      ),
    );
    expect(button(view, "Add Provider")).toBeTruthy();
  });

  it("keeps the Chat when the Space has no Provider left", async () => {
    // Deleting the last Provider leaves the Space without a default Model, but
    // it does not erase the Chats that already hold work and answers.
    space.providers = [];
    space.models = [];
    const view = await openChat();

    expect(view.container.querySelector(".setup")).toBeNull();
    expect(element(view, ".chat__name-text").textContent).toBe(space.bot.name);
  });

  it("asks for a Provider before a Bot when the Space has no default Model", async () => {
    // A Bot made on the setup page would follow the default; with no default,
    // the page keeps asking for the Provider that brings one.
    space.models = [];
    space.chats = [];
    const view = renderApp();

    await waitFor(() =>
      expect(view.container.querySelector(".setup h1")?.textContent).toBe("Connect a Provider"),
    );
    expect(view.container.textContent).not.toContain("Create your first Bot");
  });

  it("shows a rename another client made", async () => {
    const view = await openChat();
    // Another client renamed the Bot: the record says so.
    space.bot.name = "Renamed";
    record("neha.bot.renamed", { bot: "b1", name: "Renamed" });
    // The Chat on screen names the Bot, so it shows the new name at once.
    await waitFor(() => expect(element(view, ".chat__name-text").textContent).toBe("Renamed"));

    // The roster reads the record too, so its row names the new Bot, and the
    // page the header opens does the same.
    await waitFor(() => expect(element(view, ".roster__name").textContent).toBe("Renamed"));
    flush(() => fireEvent.click(element(view, ".chat__name")));
    await waitFor(() =>
      expect(element(view, ".bot-panel .page__titles h1").textContent).toBe("Renamed"),
    );
    flush(() => fireEvent.click(element(view, ".page__back")));
    await waitFor(() => expect(view.container.querySelector(".bot-panel")).toBeNull());
    await drain();
  });

  it("takes a Model back to the Space's default", async () => {
    space.models = [thinker, plain];
    const view = await openBots();

    // The Bot's own choice travels as the choice it made.
    pickModel(view, "Atlas");
    await waitFor(() => expect(space.updates).toHaveLength(1));
    await waitFor(() => expect(modelTrigger(view).disabled).toBe(false));
    pickThinking(view, "High");
    await waitFor(() => expect(space.updates).toHaveLength(2));
    expect(space.updates[1]).toMatchObject({ thinking: "high" });
    expect(space.updates[1]).not.toHaveProperty("model");

    // A Model that cannot think sends no level at all: an empty one would leave
    // the Bot on a level the Model does not have.
    await waitFor(() => expect(modelTrigger(view).disabled).toBe(false));
    pickModel(view, "Atlas plain");
    await waitFor(() => expect(space.updates).toHaveLength(3));
    expect(space.updates[2]).toMatchObject({ model: "m3", reset_thinking: true });
    expect(space.updates[2]).not.toHaveProperty("thinking");
    await waitFor(() => expect(modelTrigger(view).textContent).toContain("Atlas plain"));

    // Back to the default is a field of its own: the Space holds the default,
    // and an absent Model leaves the Bot's own choice alone. The Bot names no
    // level by then, so going back to the default Model names none either: it
    // follows the Space's level instead of the default Model's cheapest.
    await waitFor(() => expect(modelTrigger(view).disabled).toBe(false));
    pickModel(view, "Follow Space default");
    await waitFor(() => expect(space.updates).toHaveLength(4));
    expect(space.updates[3]).toMatchObject({ bot: "b1", reset_model: true });
    expect(space.updates[3]).not.toHaveProperty("model");
    expect(space.updates[3]).not.toHaveProperty("thinking");
    expect(space.updates[3]).not.toHaveProperty("reset_thinking");
    // The page shows the Bot following the Space's default again.
    await waitFor(() => expect(modelTrigger(view).textContent).toContain("Space default"));
  });

  it("takes a level back to the Space's default", async () => {
    space.models = [thinker, plain];
    space.bot.model = "m1";
    space.bot.thinking = "high";
    const view = await openBots();

    // The page shows the level the Bot names, not the Space's default.
    expect(modelTrigger(view).textContent).toContain("Atlas · High");
    const picker = openModelPicker(view);
    expect(thinkingItem(picker, "High").getAttribute("aria-pressed")).toBe("true");
    expect(thinkingItem(picker, "Follow default").getAttribute("aria-pressed")).toBe("false");

    // Clearing only the level is a field of its own, and it leaves the Model
    // the Bot chose alone.
    flush(() => fireEvent.click(thinkingItem(picker, "Follow default")));
    await waitFor(() => expect(space.updates).toHaveLength(1));
    expect(space.updates[0]).toMatchObject({ bot: "b1", reset_thinking: true });
    expect(space.updates[0]).not.toHaveProperty("thinking");
    expect(space.updates[0]).not.toHaveProperty("model");
    expect(space.updates[0]).not.toHaveProperty("reset_model");

    // The Bot follows the Space's level again, and the value says only the Model.
    await waitFor(() => expect(modelTrigger(view).textContent).toContain("Atlas"));
    expect(modelTrigger(view).textContent).not.toContain("High");
    await waitFor(() => expect(modelTrigger(view).disabled).toBe(false));
    const reopened = ensureModelPicker(view);
    expect(thinkingItem(reopened, "Follow default").getAttribute("aria-pressed")).toBe("true");
    await drain();
  });

  it("keeps a level the Bot never chose when it goes back to the default Model", async () => {
    space.models = [thinker, plain];
    // The Bot names a Model but no level: it follows the Space's.
    space.bot.model = "m1";
    space.bot.thinking = null;
    const view = await openBots();

    // The value names the Model the Bot chose, and the chooser says the level
    // follows the Space's default.
    expect(modelTrigger(view).textContent).toContain("Atlas");
    const picker = openModelPicker(view);
    expect(pickerRadio(pickerRow(picker, "Follow Space default")).checked).toBe(false);
    expect(thinkingItem(picker, "Follow default").getAttribute("aria-pressed")).toBe("true");

    // Going back to the default Model names no level: the Bot keeps following
    // the Space's, which is what it was doing before it named a Model.
    flush(() => fireEvent.click(pickerRadio(pickerRow(picker, "Follow Space default"))));
    await waitFor(() => expect(space.updates).toHaveLength(1));
    expect(space.updates[0]).toMatchObject({ bot: "b1", reset_model: true });
    expect(space.updates[0]).not.toHaveProperty("model");
    expect(space.updates[0]).not.toHaveProperty("thinking");
    expect(space.updates[0]).not.toHaveProperty("reset_thinking");
    await waitFor(() => expect(modelTrigger(view).textContent).toContain("Space default"));
    await drain();
  });

  it("drops a Bot page write that lands after another Bot was opened", async () => {
    // A second Chat gives the Space a second Bot, which is where the User goes
    // while the first page's write is still on its way.
    space.chats = [space.chat, space.otherChat];
    const view = renderApp();
    await waitFor(() => expect(element(view, ".roster__row")).toBeTruthy());
    await waitFor(() => expect(view.container.querySelectorAll(".roster__row")).toHaveLength(2));
    flush(() => fireEvent.click(element(view, ".roster__row")));
    await waitFor(() => expect(element(view, ".chat__name")).toBeTruthy());
    flush(() => fireEvent.click(element(view, ".chat__name")));
    await waitFor(() =>
      expect(element(view, ".bot-panel .page__titles h1").textContent).toBe(space.bot.name),
    );
    type(view, "bot_name", "Nova");
    press(view, "Save name");
    await waitFor(() => expect(space.asked).toContain("bot_update"));

    // The answer lands after the User opened another Bot's page.
    await openOtherBot(view);
    await drain();

    // The write the first page asked for never reaches the page now open: its
    // name is the one the second Bot's page holds.
    expect(element(view, ".bot-panel .page__titles h1").textContent).toBe(space.otherBot.name);
    expect(view.container.querySelector('[name="bot_name"]')).toHaveProperty(
      "value",
      space.otherBot.name,
    );
    // The Bot the User closed keeps the name its own page asked for.
    expect(space.bot.name).toBe("Nova");
  });

  it("clears the Workspace of a Hosted Computer the User created", async () => {
    // A created Hosted Computer, unlike the built-in Space Computer, offers
    // the reset that clears the Workspace the Bot on screen works in.
    space.hostedComputer.space = false;
    space.bot.computer = "p5";
    const view = await openBots();
    await waitFor(() => expect(anyPanelText(view, "Computer")).toContain("/hosted"));

    press(view, "Reset Workspace");
    await waitFor(() => expect(button(view, "Reset Workspace")).toBeTruthy());
    press(view, "Reset Workspace");
    await waitFor(() => expect(space.resets).toEqual(["p5"]));
  });

  it("offers no Reset for the built-in Space Computer, but does for a created Hosted one", async () => {
    space.bot.computer = "p5";
    const view = await openBots();
    await waitFor(() => expect(rowValue(view, "Computer", "Kind")).toBe("Hosted Computer"));
    // The Space Computer names itself apart from a created Hosted Computer.
    expect(rowValue(view, "Computer", "Default Computer")).toBe("Yes");
    expect(view.container.textContent).not.toContain("Reset Workspace");
    cleanup();

    // The same record marked as a created Hosted Computer does offer the Reset.
    space.hostedComputer.space = false;
    const created = await openBots();
    await waitFor(() => expect(button(created, "Reset Workspace")).toBeTruthy());
  });

  it("lists every Computer the browser client shows in Settings", async () => {
    space.bot.computer = "p1";
    space.computersCapability.desktops = true;
    space.otherBot.computer = "p9";
    const view = await openSettings("Personal Computers", "computers");

    const rows = view.container.querySelectorAll(".rows .row");
    // The Computers the User added or created are listed, including one no Bot
    // works on. The built-in Space Computer is not one of them.
    expect(rows).toHaveLength(2);
    expect(Array.from(rows).map((row) => row.querySelector(".row__name")?.textContent)).toEqual([
      "Workstation",
      "Laptop",
    ]);
    expect(rows[0]?.querySelector(".row__name")?.textContent).toBe("Workstation");
    expect(rows[0]?.textContent).toContain("Local Computer");
    expect(rows[0]?.textContent).toContain("Shared");
    expect(rows[0]?.textContent).toContain("Online");
    expect(rows[0]?.textContent).toContain("/w");
    // A Computer's Bots and what each may write are on its row.
    expect(rows[0]?.textContent).toContain("Scout");
    expect(rows[0]?.textContent).toContain("Only its Workspace");
    expect(rows[1]?.textContent).toContain("No Bot works here");
    // The Space Computer is explained, and the create form still stands.
    expect(view.container.textContent).toContain(
      "Bots run on your Default Computer unless you choose another.",
    );
    expect(field<HTMLInputElement>(view, "computer_name")).toBeTruthy();

    // A Computer names its Bots and what each may write. The dialog is not a
    // way into a Bot's details: that panel opens from a Chat's header alone.
    expect(anyPanelText(view, "Personal Computers")).toContain("Scout · Only its Workspace");
    expect(view.container.querySelector(".bot-panel")).toBeNull();
    // The personal list never reads or shows the Space's Admin inventory,
    // even when the signed-in User is an Admin.
    expect(space.asked).not.toContain("computer_admin_inventory");
    expect(view.container.querySelector(".admin-computers")).toBeNull();
    expect(view.container.textContent).not.toContain("Desktop quotas");
  });

  it("says when one Provider offers no Models", async () => {
    space.providers = [
      { id: "v1", protocol: "chat_completions", base_url: "http://one", vendor: null },
      { id: "v2", protocol: "chat_completions", base_url: "http://two", vendor: null },
    ];
    space.models = [thinker];
    const view = await openSettings();

    const cards = view.container.querySelectorAll(".provider-card");
    // Each card names its Provider, and the one without Models says so once it
    // opens.
    expect(cards).toHaveLength(2);
    expect(cards[0]?.querySelector(".provider-card__name")?.textContent).toContain("one");
    openProvider(view, "two");
    await waitFor(() =>
      expect(element(view, ".provider-card.is-open").textContent).toContain(
        "This Provider offers no Models yet.",
      ),
    );
    // The Provider that has Models lists them when its card is opened.
    openProvider(view, "one");
    await waitFor(() => expect(element(view, ".model-row__name").textContent).toBe("Atlas"));
    // A Space with no Provider at all keeps its own empty state, which the
    // "says when nothing is connected yet" test reads.
  });

  it("keeps a Model that cannot call tools from being the default", async () => {
    space.models = [thinker, quiet];
    const view = await openSettings();

    expect(element(view, ".model-default-card").textContent).toContain("Space default");
    flush(() => fireEvent.click(element(view, ".model-default")));
    await waitFor(() => expect(defaultPicker()).toBeTruthy());
    const radios = document.querySelectorAll<HTMLInputElement>('input[name="default_model"]');
    expect(radios[0]?.checked).toBe(true);
    // The quiet Model cannot answer a Chat, so the Space would refuse it: its
    // choice stays out of reach and says why.
    const offer = radios[1] as HTMLInputElement;
    expect(offer.disabled).toBe(true);
    expect(offer.closest("label")?.title).toBe(
      "This Model cannot call tools, so it cannot be the default.",
    );
    // A press on it is a browser's press on a disabled control: it selects
    // nothing, so the Space is never asked.
    flush(() => offer.click());
    await drain();
    expect(space.defaults).toEqual([]);
    expect(radios[0]?.checked).toBe(true);
  });

  it("names a Model the Space no longer offers and marks it unavailable", async () => {
    space.models = [];
    space.bot.model = "m-gone";
    space.bot.model_name = "Atlas";
    const view = await openChat();
    await openBotPanel(view);
    await openBotTab(view, "info");
    await waitFor(() =>
      expect(element(view, ".bot-model__trigger").textContent).toBe("Atlas · No longer available"),
    );
    expect(view.container.textContent).toContain(
      "This Model is no longer available. Choose another one.",
    );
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

    // Catalog Models expose the same resolved metadata and sparse editor as
    // manual Models.
    openProvider(view, "api.openai.com");
    await waitFor(() => expect(element(view, ".model-row__name").textContent).toBe("Atlas plain"));
    openModelConfig(view, "Atlas plain");
    // A Model that states no mapping still offers the one editor.
    expect(configDialog().querySelector(".model-config__mode")).toBeTruthy();
    flush(() => fireEvent.click(configButton("Cancel")));
    await waitFor(() => expect(document.querySelector(".model-config")).toBeNull());

    openProvider(view, "manual");
    await waitFor(() =>
      expect(
        Array.from(view.container.querySelectorAll(".model-row__name")).some(
          (known) => known.textContent === "Atlas",
        ),
      ).toBe(true),
    );
    openModelConfig(view, "Atlas");
    flush(() => fireEvent.click(configButton("Custom levels")));
    await waitFor(() => expect(configField<HTMLInputElement>("thinking_api_high")).toBeTruthy());
    expect(configField<HTMLInputElement>("thinking_api_high").value).toBe("high");
    // A row is offered only when the Model's mapping names it, so Off stays
    // absent here even though the protocol has a value for it.
    expect(configField<HTMLInputElement>("thinking_offered_high").checked).toBe(true);
    expect(configField<HTMLInputElement>("thinking_offered_off").checked).toBe(false);
    // Off sends no reasoning control, so its value is not editable.
    expect(configField<HTMLInputElement>("thinking_api_off").disabled).toBe(true);
    configType("thinking_api_high", "xhigh");
    configSave();

    await waitFor(() =>
      expect(space.frames.some((frame) => frame.name === "model_set")).toBe(true),
    );
    const call = space.frames.find((frame) => frame.name === "model_set");
    expect(call).toBeTruthy();
    if (!call) throw new Error("no model_set frame");
    // Only the offered levels travel, and the mapping was not widened.
    expect(call.args).toEqual({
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

    // The Bot page reads the same mapping, so the level the Model gained is
    // offered and the Bot may choose it.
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

  it("saves exactly the levels a mapping offers", async () => {
    space.providers = [
      { id: "v1", protocol: "chat_completions", base_url: "http://manual", vendor: null },
    ];
    space.models = [
      {
        ...thinker,
        thinking: sends("low", "high"),
        thinking_levels: ["low", "high"],
      },
    ];
    const view = await openSettings();
    openProvider(view, "manual");
    await waitFor(() => expect(element(view, ".model-row__name")).toBeTruthy());
    openModelConfig(view, "Atlas");
    flush(() => fireEvent.click(configButton("Custom levels")));
    await waitFor(() =>
      expect(configField<HTMLInputElement>("thinking_offered_low").checked).toBe(true),
    );
    expect(configField<HTMLInputElement>("thinking_offered_high").checked).toBe(true);
    for (const level of ["off", "minimal", "medium", "max"]) {
      expect(configField<HTMLInputElement>(`thinking_offered_${level}`).checked).toBe(false);
    }

    configType("thinking_api_high", "xhigh");
    configSave();
    await waitFor(() =>
      expect(space.frames.some((frame) => frame.name === "model_set")).toBe(true),
    );
    const call = space.frames.find((frame) => frame.name === "model_set");
    if (!call) throw new Error("no model_set frame");
    expect(call.args).toEqual({
      model: "m1",
      overrides: {
        thinking: {
          mode: "mapping",
          levels: [
            { level: "low", api: "low" },
            { level: "high", api: "xhigh" },
          ],
        },
      },
    });
    // The edit changes values, not the offered set: the resulting level set is
    // the fixture's.
    await waitFor(() =>
      expect(space.models[0]?.thinking?.levels.map((option) => option.level)).toEqual([
        "low",
        "high",
      ]),
    );
  });

  it("keeps an offered level with no value as null", async () => {
    space.providers = [
      { id: "v1", protocol: "chat_completions", base_url: "http://manual", vendor: null },
    ];
    space.models = [
      {
        ...thinker,
        thinking: sends("low", "high"),
        thinking_levels: ["low", "high"],
      },
    ];
    const view = await openSettings();
    openProvider(view, "manual");
    await waitFor(() => expect(element(view, ".model-row__name")).toBeTruthy());
    openModelConfig(view, "Atlas");
    flush(() => fireEvent.click(configButton("Custom levels")));
    await waitFor(() =>
      expect(configField<HTMLInputElement>("thinking_offered_low").checked).toBe(true),
    );

    configType("thinking_api_low", "");
    configSave();
    await waitFor(() =>
      expect(space.frames.some((frame) => frame.name === "model_set")).toBe(true),
    );
    const call = space.frames.find((frame) => frame.name === "model_set");
    if (!call) throw new Error("no model_set frame");
    // An empty value on an offered level is null, not a removed level.
    expect(call.args).toEqual({
      model: "m1",
      overrides: {
        thinking: {
          mode: "mapping",
          levels: [
            { level: "low", api: null },
            { level: "high", api: "high" },
          ],
        },
      },
    });
    await waitFor(() =>
      expect(space.models[0]?.thinking?.levels).toEqual([
        { level: "low", api: null },
        { level: "high", api: "high" },
      ]),
    );
  });

  it("onboards a manual Provider and sets its thinking values in the browser", async () => {
    space.providers = [];
    space.models = [];
    space.chats = [];
    space.vendors = [openaiVendor];
    const view = renderApp();

    // The catalog is the default, and the Admin can choose the manual endpoint
    // from the same card.
    await waitFor(() => expect(button(view, "Custom endpoint")).toBeTruthy());
    expect(button(view, "Built-in catalog").getAttribute("aria-pressed")).toBe("true");
    press(view, "Custom endpoint");
    await waitFor(() => expect(view.container.querySelector(".provider-catalog")).toBeNull());
    expect(maybeButton(view, "Cancel")).toBeNull();

    // The custom form says what it needs before it sends a Provider.
    const emptyForm = view.container.querySelector("form.provider-connect");
    if (!emptyForm) throw new Error("no custom Provider form");
    fireEvent.submit(emptyForm);
    await waitFor(() =>
      expect(element(view, ".field__error").textContent).toBe(
        "Enter an address, an API key, and a Model name.",
      ),
    );
    expect(space.frames.some((frame) => frame.name === "provider_add")).toBe(false);
    press(view, "Built-in catalog");
    await waitFor(() => expect(vendorCard(view, "OpenAI")).toBeTruthy());
    expect(view.container.querySelector('[role="alert"]')).toBeNull();
    press(view, "Custom endpoint");
    await waitFor(() => expect(field<HTMLInputElement>(view, "base_url")).toBeTruthy());

    // The manual Provider keeps its address, key, and Model name; its Model
    // arrives with no thinking mapping.
    expect(field<HTMLSelectElement>(view, "protocol").value).toBe("chat_completions");
    type(view, "base_url", "http://127.0.0.1:8000/v1");
    type(view, "api_key", "sk-test");
    choose(view, "protocol", "openai_responses");
    press(view, "Enter Model IDs manually");
    await waitFor(() => expect(field<HTMLInputElement>(view, "model")).toBeTruthy());
    type(view, "model", "manual-model");

    // Advanced starts with the same limits the custom form has always sent.
    expect(view.container.querySelector('[name="context_limit"]')).toBeNull();
    press(view, "Advanced");
    await waitFor(() => expect(field<HTMLInputElement>(view, "context_limit")).toBeTruthy());
    expect(field<HTMLInputElement>(view, "context_limit").value).toBe("128000");
    expect(field<HTMLInputElement>(view, "max_output").value).toBe("8192");
    await waitFor(() => expect(button(view, "Connect Provider").disabled).toBe(false));
    press(view, "Connect Provider");
    await waitFor(() => expect(space.models).toHaveLength(1));
    expect(space.models[0]?.thinking).toBeNull();
    const added = space.frames.find((frame) => frame.name === "provider_add");
    if (!added) throw new Error("no provider_add frame");
    expect(added.args).toMatchObject({
      protocol: "openai_responses",
      base_url: "http://127.0.0.1:8000/v1",
      models: [],
      declarations: [{ name: "manual-model" }],
    });

    // The same page opens Settings > Models and the Model offers its editor.
    await openSettingsSection(view, "Models");
    await waitFor(() => expect(element(view, ".settings").getAttribute("aria-busy")).toBe("false"));
    openProvider(view, "127.0.0.1");
    await waitFor(() => expect(element(view, ".model-row__name")).toBeTruthy());
    openModelConfig(view, "manual-model");
    flush(() => fireEvent.click(configButton("Custom levels")));
    await waitFor(() =>
      expect(configField<HTMLInputElement>("thinking_offered_high")).toBeTruthy(),
    );

    // The empty draft offers nothing, and Save waits for a level that thinks.
    expect(configField<HTMLInputElement>("thinking_offered_high").checked).toBe(false);
    expect(configButton("Save changes").disabled).toBe(true);
    flush(() => fireEvent.click(configField<HTMLInputElement>("thinking_offered_high")));
    configType("thinking_api_high", "xhigh");
    await waitFor(() => expect(configButton("Save changes").disabled).toBe(false));
    configSave();

    await waitFor(() =>
      expect(space.frames.some((frame) => frame.name === "model_set")).toBe(true),
    );
    const call = space.frames.find((frame) => frame.name === "model_set");
    if (!call) throw new Error("no model_set frame");
    expect(call.args).toEqual({
      model: "m1",
      overrides: {
        thinking: { mode: "mapping", levels: [{ level: "high", api: "xhigh" }] },
      },
    });
    await waitFor(() =>
      expect(space.models[0]?.thinking?.levels).toEqual([{ level: "high", api: "xhigh" }]),
    );
  });

  it("keeps the form the Admin is typing into when the catalog answers late", async () => {
    space.providers = [];
    space.models = [];
    space.chats = [];
    space.vendors = [openaiVendor];
    // The catalog read is in flight while the Admin already types the manual
    // Provider: its answer must not replace the form or drop the key.
    const releaseCatalog = space.holdCommand("catalog_list");
    const view = renderApp();

    await waitFor(() => expect(field<HTMLInputElement>(view, "base_url")).toBeTruthy());
    type(view, "base_url", "http://127.0.0.1:8000/v1");
    choose(view, "protocol", "openai_responses");
    type(view, "api_key", "sk-typed");
    releaseCatalog();

    await waitFor(() => expect(space.asked).toContain("catalog_list"));
    await waitFor(() => expect(button(view, "Built-in catalog")).toBeTruthy());
    expect(button(view, "Custom endpoint").getAttribute("aria-pressed")).toBe("true");
    expect(field<HTMLInputElement>(view, "base_url").value).toBe("http://127.0.0.1:8000/v1");
    expect(field<HTMLSelectElement>(view, "protocol").value).toBe("openai_responses");
    expect(field<HTMLInputElement>(view, "api_key").value).toBe("sk-typed");
  });

  it("keeps a retryable Space-side Provider failure", async () => {
    space.providers = [];
    space.vendors = [openaiVendor];
    space.refuse.provider_connect = new ProtocolError(
      "unavailable",
      "the Deployment's hosted Models could not be read; try again",
    );
    const view = await openSettings();
    press(view, "Add Provider");
    await waitFor(() =>
      expect(view.container.querySelector(".provider-catalog__card")).toBeTruthy(),
    );
    flush(() => fireEvent.click(vendorCard(view, "OpenAI")));
    type(view, "api_key", "sk-keep");
    press(view, "Connect Provider");
    await waitFor(() =>
      expect(element(view, ".dialog__error").textContent).toContain(
        "the Deployment's hosted Models could not be read; try again",
      ),
    );
    expect(field<HTMLInputElement>(view, "api_key").value).toBe("sk-keep");
  });

  it("names a Provider value the Space refused", async () => {
    space.providers = [];
    space.models = [];
    space.chats = [];
    space.vendors = [openaiVendor];
    space.refuse.provider_connect = new ProtocolError(
      "invalid_argument",
      "the Space refused this Provider",
    );
    const view = renderApp();

    await waitFor(() => expect(vendorCard(view, "OpenAI")).toBeTruthy());
    flush(() => fireEvent.click(vendorCard(view, "OpenAI")));
    type(view, "api_key", "sk-bad");
    press(view, "Connect Provider");

    await waitFor(() =>
      expect(element(view, '.banner[role="alert"]').textContent).toContain(
        "the Space refused this Provider",
      ),
    );
    expect(view.container.querySelector(".setup")).toBeTruthy();
  });

  it("onboards a Provider from the built-in catalog", async () => {
    space.providers = [];
    space.models = [];
    space.chats = [];
    space.welcomeBot = false;
    space.vendors = [openaiVendor];
    const view = renderApp();

    // A connectable catalog wins by default, so no endpoint fields compete
    // with the vendor chooser.
    await waitFor(() => expect(vendorCard(view, "OpenAI")).toBeTruthy());
    expect(button(view, "Built-in catalog").getAttribute("aria-pressed")).toBe("true");
    expect(view.container.querySelector('[name="base_url"]')).toBeNull();

    // A key typed for the catalog never crosses to the other way of connecting.
    flush(() => fireEvent.click(vendorCard(view, "OpenAI")));
    type(view, "api_key", "sk-catalog");
    press(view, "Custom endpoint");
    await waitFor(() => expect(field<HTMLInputElement>(view, "base_url")).toBeTruthy());
    expect(button(view, "Custom endpoint").getAttribute("aria-pressed")).toBe("true");
    expect(field<HTMLInputElement>(view, "api_key").value).toBe("");
    press(view, "Built-in catalog");
    await waitFor(() => expect(vendorCard(view, "OpenAI")).toBeTruthy());
    expect(view.container.querySelector(".provider-catalog__picked")).toBeNull();
    expect(view.container.querySelector('[name="api_key"]')).toBeNull();

    flush(() => fireEvent.click(vendorCard(view, "OpenAI")));
    expect(field<HTMLInputElement>(view, "api_key").value).toBe("");
    type(view, "api_key", "sk-catalog");
    press(view, "Connect Provider");
    await waitFor(() => expect(space.connects).toHaveLength(1));
    expect(space.connects[0]).toEqual({ vendor: "openai", api_key: "sk-catalog" });

    // The shell reads the whole workspace back, and first run moves on without
    // keeping the spent key in the form. First Bot is off in this fixture, so
    // the Space shows its empty state instead of asking for a Bot name.
    await waitFor(() => expect(view.container.querySelector(".setup")).toBeNull());
    expect(view.container.querySelector(".select-chat")).toBeTruthy();
    const asked = space.frames.map((frame) => frame.name);
    const connectedAt = asked.indexOf("provider_connect");
    expect(connectedAt).toBeGreaterThanOrEqual(0);
    expect(asked.slice(connectedAt + 1)).toEqual(
      expect.arrayContaining(["provider_list", "model_list", "bot_list", "chat_list"]),
    );
    expect(view.container.querySelector('[name="api_key"]')).toBeNull();
  });

  it("loads the catalog in setup when a Provider exists but no default Model", async () => {
    space.models = [];
    space.chats = [];
    space.vendors = [openaiVendor];
    const view = renderApp();

    await waitFor(() => expect(vendorCard(view, "OpenAI")).toBeTruthy());
    expect(button(view, "Built-in catalog").getAttribute("aria-pressed")).toBe("true");
    expect(view.container.querySelector(".setup")).toBeTruthy();
  });

  it("keeps the Provider form busy until the coalesced read answers", async () => {
    space.providers = [];
    space.models = [];
    space.chats = [];
    space.welcomeBot = false;
    space.vendors = [openaiVendor];
    const view = renderApp();

    await waitFor(() => expect(vendorCard(view, "OpenAI")).toBeTruthy());
    flush(() => fireEvent.click(vendorCard(view, "OpenAI")));
    type(view, "api_key", "sk-test");

    const release = space.holdCommand("provider_list");
    press(view, "Connect Provider");
    await waitFor(() => expect(space.asked).toContain("provider_connect"));
    const submit = view.container.querySelector<HTMLButtonElement>(
      'form.provider-connect button[type="submit"]',
    );
    expect(submit?.disabled).toBe(true);

    release();
    await waitFor(() => expect(view.container.querySelector(".setup")).toBeNull());
    expect(view.container.querySelector(".select-chat")).toBeTruthy();
  });

  it("offers a read-only try again after a Provider write whose reread fails", async () => {
    space.providers = [];
    space.models = [];
    space.chats = [];
    space.welcomeBot = false;
    space.vendors = [openaiVendor];
    const view = renderApp();

    await waitFor(() => expect(vendorCard(view, "OpenAI")).toBeTruthy());
    flush(() => fireEvent.click(vendorCard(view, "OpenAI")));
    type(view, "api_key", "sk-test");
    space.refuse.provider_list = new ProtocolError("internal", "unavailable");

    press(view, "Connect Provider");
    await waitFor(() =>
      expect(view.container.querySelector('.setup .banner[role="alert"]')).toBeTruthy(),
    );
    const form = view.container.querySelector<HTMLFormElement>("form.provider-connect");
    expect(form).toBeTruthy();
    expect(form?.closest(".panel")?.hasAttribute("hidden")).toBe(true);
    expect(form?.querySelector<HTMLButtonElement>('button[type="submit"]')?.disabled).toBe(true);
    expect(button(view, "Try again")).toBeTruthy();

    space.refuse.provider_list = undefined;
    press(view, "Try again");
    await waitFor(() => expect(view.container.querySelector(".setup")).toBeNull());
    expect(view.container.querySelector(".select-chat")).toBeTruthy();
  });

  it("keeps an unsent Provider draft across an unrelated read failure", async () => {
    space.providers = [];
    space.models = [];
    space.chats = [];
    space.vendors = [];
    const view = renderApp();

    await waitFor(() => expect(field<HTMLInputElement>(view, "base_url")).toBeTruthy());
    type(view, "base_url", "http://127.0.0.1:8000/v1");
    type(view, "api_key", "sk-draft");
    press(view, "Enter Model IDs manually");
    await waitFor(() => expect(field<HTMLInputElement>(view, "model")).toBeTruthy());
    type(view, "model", "draft-model");
    space.refuse.provider_list = new ProtocolError("internal", "unavailable");
    record("neha.computer.created", {
      computer: "remote",
      owner: "u3",
      kind: "hosted",
      name: "Remote Box",
    });

    await waitFor(() =>
      expect(view.container.querySelector('.setup .banner[role="alert"]')).toBeTruthy(),
    );
    const form = view.container.querySelector<HTMLFormElement>("form.provider-connect");
    expect(form?.closest(".panel")?.hasAttribute("hidden")).toBe(true);
    expect(form?.querySelector<HTMLButtonElement>('button[type="submit"]')?.disabled).toBe(true);

    space.refuse.provider_list = undefined;
    press(view, "Try again");
    await waitFor(() => expect(view.container.querySelector(".panel:not([hidden])")).toBeTruthy());
    expect(field<HTMLInputElement>(view, "base_url").value).toBe("http://127.0.0.1:8000/v1");
    expect(field<HTMLInputElement>(view, "api_key").value).toBe("sk-draft");
    expect(field<HTMLInputElement>(view, "model").value).toBe("draft-model");
    await waitFor(() => expect(button(view, "Connect Provider")).toBeTruthy());
    expect(button(view, "Connect Provider").disabled).toBe(false);
  });

  it("keeps custom setup available when the catalog cannot be read", async () => {
    space.providers = [];
    space.models = [];
    space.chats = [];
    space.refuse.catalog_list = new Error("catalog unavailable");
    const view = renderApp();

    await waitFor(() => expect(field<HTMLInputElement>(view, "base_url")).toBeTruthy());
    await waitFor(() =>
      expect(space.frames.some((frame) => frame.name === "catalog_list")).toBe(true),
    );
    expect(view.container.textContent).not.toContain("Built-in catalog");
    expect(field<HTMLSelectElement>(view, "protocol").value).toBe("chat_completions");
  });

  it("opens an empty editor for a Model with an explicit null mapping", async () => {
    space.providers = [
      { id: "v1", protocol: "chat_completions", base_url: "http://manual", vendor: null },
    ];
    space.models = [{ ...plain, id: "m1", provider: "v1", thinking: null }];
    const view = await openSettings();
    openProvider(view, "manual");
    await waitFor(() => expect(element(view, ".model-row__name").textContent).toBe("Atlas plain"));
    openModelConfig(view, "Atlas plain");
    flush(() => fireEvent.click(configButton("Custom levels")));
    await waitFor(() =>
      expect(configField<HTMLInputElement>("thinking_offered_high")).toBeTruthy(),
    );
    for (const level of ["off", "minimal", "low", "medium", "high", "max"]) {
      expect(configField<HTMLInputElement>(`thinking_offered_${level}`).checked).toBe(false);
    }
    // A Model with no mapping has nothing to reset, and only a non-Off level
    // enables Save.
    expect(configDialog().querySelector(".model-config__reset")).toBeNull();
    expect(configButton("Save changes").disabled).toBe(true);
    flush(() => fireEvent.click(configField<HTMLInputElement>("thinking_offered_off")));
    expect(configButton("Save changes").disabled).toBe(true);
    flush(() => fireEvent.click(configField<HTMLInputElement>("thinking_offered_high")));

    configType("thinking_api_high", "xhigh");
    await waitFor(() => expect(configButton("Save changes").disabled).toBe(false));
    configSave();
    await waitFor(() =>
      expect(space.frames.some((frame) => frame.name === "model_set")).toBe(true),
    );
    const call = space.frames.find((frame) => frame.name === "model_set");
    if (!call) throw new Error("no model_set frame");
    expect(call.args).toEqual({
      model: "m1",
      overrides: {
        thinking: {
          mode: "mapping",
          levels: [
            { level: "off", api: null },
            { level: "high", api: "xhigh" },
          ],
        },
      },
    });
    await waitFor(() =>
      expect(space.models[0]?.thinking?.levels).toEqual([
        { level: "off", api: null },
        { level: "high", api: "xhigh" },
      ]),
    );
  });

  it("offers no thinking editor when an older Space omits the field", async () => {
    space.providers = [
      { id: "v1", protocol: "chat_completions", base_url: "http://manual", vendor: null },
    ];
    // A Space written before a Model carried a mapping omits the property; its
    // level list is all the older reader has.
    const legacy: Record<string, unknown> = {
      ...thinker,
      thinking_levels: ["low", "high"],
    };
    delete legacy.thinking;
    space.models = [legacy as unknown as Model];
    const view = await openSettings();
    openProvider(view, "manual");
    await waitFor(() => expect(element(view, ".model-row__name").textContent).toBe("Atlas"));
    openModelConfig(view, "Atlas");
    // Without the field there is no Reasoning section to edit.
    expect(configDialog().textContent).not.toContain("Reasoning");
    expect(configDialog().querySelector(".model-config__mode")).toBeNull();
    expect(configDialog().querySelector('[name^="thinking_"]')).toBeNull();
    flush(() => fireEvent.click(configButton("Cancel")));
    expect(space.frames.some((frame) => frame.name === "model_set")).toBe(false);
  });

  it("sends no override when Advanced stays closed", async () => {
    space.providers = [];
    space.vendors = [
      {
        id: "openai",
        name: "OpenAI",
        protocol: "openai_responses",
        selectable: true,
        api: "https://api.openai.com/v1",
        npm: "@ai-sdk/openai",
        env: ["OPENAI_API_KEY"],
        doc: null,
        model_count: 12,
      },
    ];
    const view = await openSettings();
    press(view, "Add Provider");
    await waitFor(() => expect(vendorCard(view, "OpenAI")).toBeTruthy());
    flush(() => fireEvent.click(vendorCard(view, "OpenAI")));
    type(view, "api_key", "sk-test");

    // The catalog's own protocol and base URL stand, so nothing is overridden.
    press(view, "Connect Provider");
    await waitFor(() => expect(space.connects).toHaveLength(1));
    expect(space.connects[0]).toEqual({ vendor: "openai", api_key: "sk-test" });
    expect(space.connects[0]).not.toHaveProperty("base_url");
    expect(space.connects[0]).not.toHaveProperty("protocol");
    expect(space.connects[0]).not.toHaveProperty("thinking");
    // The new Provider carries the catalog's preset, not one the page made up.
    await waitFor(() =>
      expect(element(view, ".provider-card__name").textContent).toContain("OpenAI"),
    );
  });

  it("keeps catalog overrides after a refused connection so the retry can use them", async () => {
    space.providers = [];
    space.vendors = [openaiVendor];
    space.refuse.provider_connect = new Error("connection refused");
    const view = await openSettings();

    press(view, "Add Provider");
    await waitFor(() => expect(vendorCard(view, "OpenAI")).toBeTruthy());
    flush(() => fireEvent.click(vendorCard(view, "OpenAI")));
    type(view, "api_key", "sk-test");
    press(view, "Advanced");
    type(view, "connect_base_url", "https://proxy.example/v1");
    choose(view, "connect_protocol", "anthropic_messages");
    choose(view, "connect_thinking", "high");
    press(view, "Connect Provider");

    await waitFor(() => expect(space.asked).toContain("provider_connect"));
    await waitFor(() => expect(element(view, ".dialog__error")).toBeTruthy());
    // A refused attempt keeps every field, the key included, so the next
    // attempt can correct what was wrong instead of retyping it.
    await waitFor(() => expect(field<HTMLInputElement>(view, "api_key").value).toBe("sk-test"));
    expect(field<HTMLInputElement>(view, "connect_base_url").value).toBe(
      "https://proxy.example/v1",
    );
    expect(field<HTMLSelectElement>(view, "connect_protocol").value).toBe("anthropic_messages");
    expect(field<HTMLSelectElement>(view, "connect_thinking").value).toBe("high");
  });

  it("never sends one vendor's base URL with another vendor's key", async () => {
    space.providers = [];
    space.vendors = [
      {
        id: "openai",
        name: "OpenAI",
        protocol: "openai_responses",
        selectable: true,
        api: "https://api.openai.com/v1",
        npm: "@ai-sdk/openai",
        env: ["OPENAI_API_KEY"],
        doc: null,
        model_count: 12,
      },
      {
        id: "anthropic",
        name: "Anthropic",
        protocol: "anthropic_messages",
        selectable: true,
        api: "https://api.anthropic.com/v1",
        npm: "@ai-sdk/openai",
        env: ["OPENAI_API_KEY"],
        doc: null,
        model_count: 4,
      },
    ];
    const view = await openSettings();

    // The Admin connected one vendor through an override they filled in.
    press(view, "Add Provider");
    await waitFor(() => expect(vendorCard(view, "OpenAI")).toBeTruthy());
    flush(() => fireEvent.click(vendorCard(view, "OpenAI")));
    type(view, "api_key", "sk-openai");
    press(view, "Advanced");
    type(view, "connect_base_url", "https://proxy.example/v1");
    press(view, "Connect Provider");
    await waitFor(() => expect(space.connects).toHaveLength(1));
    expect(space.connects[0]).toMatchObject({
      vendor: "openai",
      base_url: "https://proxy.example/v1",
    });
    // The key and the override are never shown again once they are spent: the
    // form that held them closes.
    await waitFor(() => expect(view.container.querySelector('[name="api_key"]')).toBeNull());

    // The next vendor starts from an empty form, so the first vendor's key and
    // override cannot travel with it.
    press(view, "Add Provider");
    await waitFor(() => expect(vendorCard(view, "OpenAI")).toBeTruthy());
    flush(() => fireEvent.click(vendorCard(view, "OpenAI")));
    expect(field<HTMLInputElement>(view, "api_key").value).toBe("");
    // An override belongs to the vendor it was typed for: changing vendors
    // drops it, the same way it drops the key.
    press(view, "Advanced");
    type(view, "connect_base_url", "https://proxy.example/v1");
    press(view, "Change Provider");
    await waitFor(() => expect(vendorCard(view, "Anthropic")).toBeTruthy());
    flush(() => fireEvent.click(vendorCard(view, "Anthropic")));
    press(view, "Advanced");
    expect(field<HTMLInputElement>(view, "connect_base_url").value).toBe("");
    expect(field<HTMLInputElement>(view, "api_key").value).toBe("");
    type(view, "api_key", "sk-anthropic");
    press(view, "Connect Provider");
    await waitFor(() => expect(space.connects).toHaveLength(2));
    expect(space.connects[1]).toEqual({ vendor: "anthropic", api_key: "sk-anthropic" });
    // The second Provider carries the catalog's preset for its own vendor.
    await waitFor(() => expect(space.providers[1]?.base_url).toBe("https://api.anthropic.com/v1"));
  });

  it("adds no rule for a Computer's action to a Hosted Bot", async () => {
    space.computer.kind = "hosted";
    space.rules = [askRule()];
    const view = await openBots();

    // The rules the Bot still holds are listed, and can be taken away.
    expect(anyPanelText(view, "Approval rules")).toContain("shell");

    // The page says which rules a Hosted Computer takes, and offers no form
    // for the Computer-action rules it would refuse.
    const rules = anyPanelText(view, "Approval rules");
    expect(rules).toContain("takes only rules for actions the Space answers");
    expect(rules).toContain("skills and MCP tools");
    expect(rules).not.toContain("applies no Ask or Allow rule");
    expect(view.container.querySelector('[name="rule_effect"]')).toBeNull();
    expect(view.container.querySelector('[name="rule_tool"]')).toBeNull();
    expect(
      Array.from(view.container.querySelectorAll("button")).some(
        (known) => known.textContent?.trim() === "Add rule",
      ),
    ).toBe(false);
  });

  it("says which rules a Hosted Bot keeps, in both languages", async () => {
    // A Hosted Bot holds no rule for its Computer's own actions, but it does
    // hold rules for the calls the Space answers: those fire on either
    // Computer. The note has to say both, and say each once.
    space.computer.kind = "hosted";
    space.rules = [
      {
        ...askRule(),
        rule: "rule2",
        tool: "run_skill_script",
        command_prefix: null,
        skill: "k1",
        script: "report.sh",
      },
    ];
    const view = await openBots();
    const rules = () => anyPanelText(view, t("bot.section.rules"));

    await waitFor(() =>
      expect(rules()).toContain("takes only rules for actions the Space answers"),
    );
    expect(rules()).toContain("skills and MCP tools");
    expect(occurrences(rules(), "takes only rules for actions the Space answers")).toBe(1);

    flush(() => setLocale("zh-CN"));
    await waitFor(() =>
      expect(rules()).toContain("托管计算机只接受技能和 MCP 工具等由 Space 执行的规则"),
    );
    expect(occurrences(rules(), "只接受技能和 MCP 工具")).toBe(1);
    expect(rules()).not.toContain("暂不支持 Ask/Allow 规则");
  });

  it("offers no grant or full access a Computer's daemon refuses", async () => {
    // The daemon on this Computer names no capability it does not have: what it
    // allows is decided by the machine.
    space.computer.supports_grants = false;
    space.computer.supports_full_access = false;
    const view = await openBots();

    expect(anyPanelText(view, "What it may do")).toContain(
      "What this Computer allows is decided by its machine.",
    );
    expect(view.container.querySelector('[name="grant_path"]')).toBeNull();
    expect(anyPanelText(view, "What it may do")).toContain(
      "What this Computer allows is decided by its machine.",
    );
    expect(view.container.querySelector('[name="full_access"]')).toBeNull();
    // Pressing nothing writes nothing.
    expect(space.updates).toHaveLength(0);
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

    expect(element(view, ".model-default-card").textContent).toContain("Space default");
    expect(element(view, ".model-default").textContent).toContain("Atlas");
    expect(element(view, ".model-default").textContent).not.toContain("mini");

    // Another client made the second Model the one every Bot starts from.
    space.models = space.models.map((known) => ({ ...known, is_default: known.id === "m2" }));
    record("neha.provider.models_updated", { provider: "v1" });
    await waitFor(() =>
      expect(element(view, ".model-default").textContent).toContain("Atlas mini"),
    );
  });

  it("marks a reply that arrived while a management page was open", async () => {
    const view = await openChat();
    // The Chat is being read: no mark yet.
    expect(view.container.querySelector(".roster__state")).toBeNull();

    // The User opens the Settings dialog, which leaves the Chat open behind it.
    await openSettingsSurface(view);
    await waitFor(() => expect(element(view, ".settings")).toBeTruthy());

    // A reply to the Chat the User is not reading is new activity: the roster is
    // behind the dialog, and it says so when it comes back.
    record("neha.message.added", { chat: "h1", text: "on its way", run: "r1" });
    flush(() => fireEvent.click(element(view, ".dialog__close")));
    await waitFor(() => expect(view.container.querySelector(".settings")).toBeNull());
    expect(element(view, ".roster__state").textContent).toBe("Unread activity");
    // Opening the Chat answers it.
    flush(() => fireEvent.click(element(view, ".roster__row")));
    await waitFor(() => expect(view.container.querySelector(".roster__state")).toBeNull());
  });

  it("returns from Settings to the Bot panel that was behind it", async () => {
    // Settings opens from the account menu while a Bot panel is on screen. Its
    // Close leaves the dialog, and the panel is still the surface: the roster
    // stays beside it, and the account menu takes the keyboard back.
    const view = await openBots();
    expect(element(view, ".bot-panel .page__titles h1").textContent).toBe("Scout");
    await openSettingsSurface(view);
    flush(() => fireEvent.click(element(view, ".dialog__close")));
    await waitFor(() => expect(view.container.querySelector(".settings")).toBeNull());
    expect(element(view, ".bot-panel .page__titles h1").textContent).toBe("Scout");
    expect(view.container.querySelector(".chat")).toBeNull();
    expect(view.container.querySelector(".roster")).toBeTruthy();
    await waitFor(() => expect(document.activeElement).toBe(element(view, ".roster__account")));
  });

  it("reaches Settings from the account menu on a narrow viewport", async () => {
    // A narrow viewport shows the dialog as a full-screen sheet: its list of
    // sections first, then the chosen section with Back returning to the list,
    // and Close returning to the client it covered.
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
      await waitFor(() => expect(view.container.querySelector(".roster")).toBeTruthy());
      await openSettingsSurface(view);
      expect(element(view, ".settings")).toBeTruthy();
      expect(element(view, ".settings__nav")).toBeTruthy();
      // The list is the whole sheet: no section is open beside it.
      expect(view.container.querySelector(".settings__pane")).toBeNull();

      flush(() => fireEvent.click(settingsSection(view, "Personal Computers", "computers")));
      await waitFor(() => expect(anyPanelText(view, "Personal Computers")).toBeTruthy());
      expect(element(view, ".dialog__title").textContent).toBe("Personal Computers");
      expect(view.container.querySelector(".settings__nav")).toBeNull();

      // Back returns to the list, and the section stays remembered.
      flush(() => fireEvent.click(element(view, ".settings__back")));
      await waitFor(() => expect(element(view, ".settings__nav")).toBeTruthy());
      expect(view.container.querySelector(".settings__pane")).toBeNull();

      // Close leaves the client it covered, with the roster reachable again.
      flush(() => fireEvent.click(element(view, ".dialog__close")));
      await waitFor(() => expect(view.container.querySelector(".settings")).toBeNull());
      expect(view.container.querySelector(".roster")).toBeTruthy();
    } finally {
      window.matchMedia = wide;
    }
  });

  it("opens the Settings dialog on its list of sections", async () => {
    // Settings is a dialog over the client: one list of sections, and the
    // chosen section beside it. The dialog is modal, opens on Close, and Escape
    // leaves it the way Close does.
    const view = renderApp();
    await openSettingsSurface(view);
    const dialog = element<HTMLElement>(view, ".settings");
    expect(dialog.getAttribute("role")).toBe("dialog");
    expect(dialog.getAttribute("aria-modal")).toBe("true");
    expect(dialog.getAttribute("aria-labelledby")).toBe("settings-title");
    // One Models section holds the Providers, their Models, and the catalog;
    // Account holds terminal sign-in. Neither has a row of its own.
    expect(view.container.querySelectorAll(".settings__item")).toHaveLength(12);
    expect(element(view, ".settings__item").textContent).toBe("Preferences");
    // Members and Invitations are two sections now, in the product's order.
    expect(settingsSection(view, "Members")).toBeTruthy();
    expect(settingsSection(view, "Invitations")).toBeTruthy();
    expect(settingsSection(view, "Notifications")).toBeTruthy();
    expect(settingsSection(view, "Personal Computers", "computers")).toBeTruthy();
    expect(settingsSection(view, "Space Computers", "space-computers")).toBeTruthy();
    // The dialog opens on Close, so the keyboard is inside it at once.
    expect(document.activeElement?.getAttribute("aria-label")).toBe("Close Settings");

    flush(() => fireEvent.click(settingsSection(view, "Personal Computers", "computers")));
    await waitFor(() => expect(anyPanelText(view, "Personal Computers")).toBeTruthy());
    // One section shows at a time.
    expect(view.container.querySelectorAll(".settings__pane .settings-section")).toHaveLength(1);

    // The last section is remembered while the page lives.
    flush(() => fireEvent.click(element(view, ".dialog__close")));
    await waitFor(() => expect(view.container.querySelector(".settings")).toBeNull());
    await openSettingsSurface(view);
    await waitFor(() => expect(anyPanelText(view, "Personal Computers")).toBeTruthy());
    expect(
      settingsSection(view, "Personal Computers", "computers").getAttribute("aria-current"),
    ).toBe("page");
  });

  it("reaches the Settings sections from a Chat that is already open", async () => {
    // A narrow viewport shows one surface at a time, and the Chat left open
    // behind the Settings surface must not be the one that decides: the shell
    // surface does. Otherwise the list of sections is the hidden surface.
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
      // A Chat is open, which is what put the shell in its detail layout.
      await waitFor(() => expect(element(view, ".roster__row")).toBeTruthy());
      flush(() => fireEvent.click(element(view, ".roster__row")));
      await waitFor(() => expect(element(view, ".chat")).toBeTruthy());
      expect(element(view, ".app").className).toContain("app--detail");

      // The account menu opens the Settings surface, and its list of sections
      // is the surface on screen.
      await openSettingsSurface(view);
      expect(element(view, ".app").className).toContain("app--detail");
      expect(element(view, ".settings__nav")).toBeTruthy();
    } finally {
      window.matchMedia = wide;
    }
  });

  it("keeps the roster reachable on a narrow viewport", () => {
    // The roster is the only navigation the client has, so the narrow layout
    // keeps it in place except beside a surface the User opened.
    const hidden = findRules(".app--detail .roster", {
      path: "app/shell/Roster.css",
      media: "(max-width: 900px)",
    });
    expect(hidden.some((rule) => declValue(rule, "display") === "none")).toBe(true);
    // No phone breakpoint may hide the roster itself, not only the 900px band
    // the surface list lives in.
    const roster = findRules(".roster", { path: "app/shell/Roster.css" });
    expect(roster.length).toBeGreaterThan(0);
    const hiddenRoster = roster.filter(
      (rule) =>
        declValue(rule, "display") === "none" &&
        mediaQueries(rule).some((query) => /\(max-width: (?:900|560|360)px\)/.test(query)),
    );
    expect(hiddenRoster).toEqual([]);
  });

  it("keeps the roster's ends out of the notch and the home indicator", () => {
    // The roster fills a phone's screen, so its first and last rows must clear
    // an installed window's notch and home indicator.
    expect(shellPadding()).toBe(
      "var(--safe-top) var(--safe-right) var(--safe-bottom) var(--safe-left)",
    );
  });

  it("keeps a management page's Back out of the notch", () => {
    // A narrow viewport shows one surface at a time, so a management page's head
    // carries the Back action; the notch must not cover it.
    expect(shellPadding()).toBe(
      "var(--safe-top) var(--safe-right) var(--safe-bottom) var(--safe-left)",
    );
  });

  it("takes a grant away from a Computer that takes no new one", async () => {
    // The daemon on this Computer names no grant it does not have, but the Bot
    // already holds folders from a Computer that did: what is held can always be
    // taken away, because the Space reads a removal as a narrowing.
    space.computer.supports_grants = false;
    space.bot.grants = ["/data/one", "/data/two"];
    const view = await openBots();

    // The folders are listed, each with the way back.
    expect(anyPanelText(view, "What it may do")).toContain("/data/one");
    expect(view.container.querySelectorAll(".row__remove")).toHaveLength(2);
    // Only the offer of a new one is gone.
    expect(view.container.querySelector('[name="grant_path"]')).toBeNull();

    // Taking one away still writes, and the page reads the Bot again.
    flush(() => fireEvent.click(element(view, ".row__remove")));
    await waitFor(() => expect(view.container.querySelectorAll(".row__remove")).toHaveLength(1));
    expect(space.updates.at(-1)).toMatchObject({ bot: "b1", grant_remove: "/data/one" });
    await drain();
  });

  it("turns full access off on a Computer that cannot run without its sandbox", async () => {
    // The daemon names no full access it does not have, but the Bot has it from
    // a Computer that did: what is on can always be turned off.
    space.computer.supports_full_access = false;
    space.bot.full_access = true;
    const view = await openBots();

    // The switch is there, it is not asking, and it says full access is on.
    const box = field<HTMLInputElement>(view, "full_access");
    expect(box.checked).toBe(true);
    expect(box.disabled).toBe(false);
    expect(anyPanelText(view, "What it may do")).toContain("Full access is on.");
    // Turning it on again is not offered: no risk is asked, because the switch
    // only goes off from here.
    expect(view.container.querySelector(".risk")).toBeNull();

    flush(() => fireEvent.click(box));
    // The page reads the Bot again, so the note that said it was on goes.
    await waitFor(() =>
      expect(anyPanelText(view, "What it may do")).not.toContain("Full access is on."),
    );
    expect(space.updates.at(-1)).toMatchObject({ bot: "b1", full_access: false });
    expect(space.updates.at(-1)).not.toHaveProperty("full_access_consent");
    await drain();
  });

  it("drops a Model read that answers after the User opened another Bot", async () => {
    space.chats = [space.chat, space.otherChat];
    space.models = [thinker, quiet];
    const view = await openBots();

    // The write goes out, and the read that would bring the Bot back is held.
    space.holdRules("b1");
    pickModel(view, "Atlas");
    await waitFor(() => expect(space.updates).toHaveLength(1));
    expect(space.updates[0]).toMatchObject({ bot: "b1", model: "m1" });

    // The User opens another Bot while the answer is still in flight.
    await openOtherBot(view);
    await waitFor(() =>
      expect(element(view, ".bot-panel .page__titles h1").textContent).toBe("Quill"),
    );

    // The held read answers now. It belongs to the Bot the User left, so the
    // page it would write is gone: the page still names the Bot that is open.
    space.releaseRules();
    await drain();
    expect(element(view, ".bot-panel .page__titles h1").textContent).toBe("Quill");
    await drain();
  });

  it("drops a rule read that answers after the User opened another Bot", async () => {
    // Two Bots, one rule each, so a read that lands on the wrong page shows the
    // wrong Bot's rule.
    space.chats = [space.chat, space.otherChat];
    space.rules = [
      askRule(),
      { ...askRule(), rule: "rule2", bot: "b2", tool: "write_file", command_prefix: null },
    ];
    const view = await openBots();
    expect(element(view, ".rows .row__name").textContent).toBe("shell");

    // The write goes out, and the read that would bring the rules back is held.
    space.holdRules("b1");
    flush(() => fireEvent.click(element<HTMLButtonElement>(view, ".row__remove")));
    await waitFor(() => expect(space.ruleRemoves).toEqual(["rule1"]));

    // The User opens another Bot while the answer is still in flight.
    await openOtherBot(view);
    await waitFor(() =>
      expect(element(view, ".bot-panel .page__titles h1").textContent).toBe("Quill"),
    );
    expect(element(view, ".rows .row__name").textContent).toBe("write_file");

    // The held read answers now. It belongs to the Bot the User left, so the
    // page it would write is gone.
    space.releaseRules();
    await drain();
    expect(element(view, ".bot-panel .page__titles h1").textContent).toBe("Quill");
    expect(element(view, ".rows .row__name").textContent).toBe("write_file");
    expect(anyPanelText(view, "Approval rules")).not.toContain("No rule is set.");
    await drain();
  });

  it("drops a Bot page read that answers after Back closed it", async () => {
    space.bot.grants = ["/data"];
    const view = await openBots();
    expect(anyPanelText(view, "What it may do")).toContain("/data");

    // The write goes out, and the read that would fill the page back in is held.
    space.holdRules("b1");
    flush(() => fireEvent.click(element(view, ".row__remove")));
    await waitFor(() => expect(space.updates).toHaveLength(1));
    expect(space.updates[0]).toMatchObject({ bot: "b1", grant_remove: "/data" });

    // Back closes the page while the answer is still in flight.
    flush(() => fireEvent.click(element(view, ".page__back")));
    await waitFor(() => expect(view.container.querySelector(".bot-panel")).toBeNull());

    // The held read answers now. It belongs to the page Back closed, so the
    // detail does not come back to fill the list.
    space.releaseRules();
    await drain();
    expect(view.container.querySelector(".bot-panel")).toBeNull();
    await drain();
  });

  it("names a rule's tool from the set every Bot has", async () => {
    const view = await openBots();
    const tools = field<HTMLSelectElement>(view, "rule_tool");

    // The tools are the ones the execution side runs, and nothing else.
    expect(Array.from(tools.options).map((option) => option.value)).toEqual([
      "",
      "shell",
      "read_file",
      "write_file",
      "list_files",
    ]);
    // The form stays closed until a tool is chosen.
    expect(button(view, "Add rule").disabled).toBe(true);
    choose(view, "rule_tool", "read_file");
    await waitFor(() => expect(button(view, "Add rule").disabled).toBe(false));

    // A file rule covers a path prefix.
    type(view, "rule_path", "/data");
    press(view, "Add rule");
    await waitFor(() => expect(space.ruleAdds).toHaveLength(1));
    expect(space.ruleAdds[0]).toMatchObject({ tool: "read_file", path_prefix: "/data" });
  });
});
