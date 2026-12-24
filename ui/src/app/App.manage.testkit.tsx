import { fireEvent, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { expect } from "vitest";
import type {
  CatalogPreview,
  CatalogVendor,
  MemoryEntry,
  Model,
  PreviewModel,
  Rule,
  ThinkingLevel,
} from "@/shared/api";
import { space } from "@/test/fakeSpace";
import {
  anyPanelText,
  button,
  chooseSettingsScope,
  drain,
  element,
  maybeButton,
  openBotPanel,
  openBotTab,
  openChat,
  openSettingsSection,
  openSettingsSurface,
  record,
  renderApp,
  rosterRow,
  settingsSection,
  useView,
} from "@/test/view";

export type View = ReturnType<typeof renderApp>;

// The mapping a Space records for a Model that thinks: every accepted level
// sends its own name unless a test says otherwise.
export function sends(...levels: ThinkingLevel[]): Model["thinking"] {
  return {
    levels: levels.map((level) => ({ level, api: level === "off" ? null : level })),
  };
}

// A Model that thinks before it answers, and one that cannot call tools.
export const thinker: Model = {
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

// A Model that answers but never thinks.
export const plain: Model = {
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

export const quiet: Model = {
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

export const openaiVendor: CatalogVendor = {
  id: "openai",
  name: "OpenAI",
  protocol: "openai_responses",
  selectable: true,
  api: "https://api.openai.com/v1",
  npm: "@ai-sdk/openai",
  env: ["OPENAI_API_KEY"],
  doc: null,
  model_count: 12,
};

export function previewModel(overrides: Partial<PreviewModel> = {}): PreviewModel {
  return {
    name: "Atlas",
    display_name: "Atlas Pro",
    context_limit: 400_000,
    max_output: 128_000,
    reads_images: true,
    thinks: true,
    tools: true,
    thinking: sends("low", "high"),
    thinking_levels: ["low", "high"],
    source: { kind: "catalog", vendor: "openai", model: "Atlas" },
    release_date: "2026-01-01",
    ...overrides,
  };
}

export function openaiPreview(): CatalogPreview {
  return {
    vendor: "openai",
    protocol: "openai_responses",
    base_url: "https://api.openai.com/v1",
    default_model: "Atlas",
    models: [
      previewModel(),
      previewModel({
        name: "Atlas old",
        display_name: "Atlas Old",
        status: "deprecated",
        reads_images: false,
        tools: false,
        thinking: null,
        thinks: false,
        thinking_levels: [],
        source: { kind: "catalog", vendor: "openai", model: "Atlas old" },
      }),
    ],
  };
}

// Settings overlays Chat, and adding a Provider overlays Settings. Never enter
// credentials in the Chat behind the foreground form.
function settingsScope(view: View) {
  return (
    view.baseElement.querySelector(".model-connect-dialog") ??
    view.baseElement.querySelector(".settings") ??
    view.baseElement
  );
}

export function field<T extends HTMLElement>(view: View, name: string): T {
  const scope = settingsScope(view);
  // The identity fields live behind the name's pencil and the instructions
  // behind their row, so reading or typing in one opens its fold the way the
  // owner does.
  const open = (selector: string) => {
    const toggle = scope.querySelector<HTMLButtonElement>(selector);
    if (toggle?.getAttribute("aria-expanded") !== "true") {
      flush(() => fireEvent.click(toggle as HTMLButtonElement));
    }
  };
  if (name === "bot_name" || name === "bot_description") open("[data-bot-identity-edit]");
  if (name === "bot_instructions") open("[data-bot-instructions]");
  const found = scope.querySelector<T>(`[name="${name}"]`);
  if (!found) throw new Error(`no [name="${name}"] in the view`);
  return found;
}

// The value of one details row: the label says what the value is, so the test
// reads the answer rather than every word the section holds.
export function rowValue(view: View, heading: string, label: string): string {
  const section = Array.from(
    view.baseElement.querySelectorAll<HTMLElement>(".bot-section, .settings-section, .panel"),
  ).find((known) => known.querySelector("h2")?.textContent === heading);
  if (!section) throw new Error(`no ${heading} section in the view`);
  const row = Array.from(section.querySelectorAll<HTMLElement>(".detail-row")).find(
    (known) => known.querySelector(".detail-row__label")?.textContent === label,
  );
  if (!row) throw new Error(`no ${label} row in the ${heading} section`);
  return row.querySelector(".detail-row__value")?.textContent ?? "";
}

// Types into a field, and lets the page read it.
export function type(view: View, name: string, value: string) {
  flush();
  fireEvent.input(field<HTMLInputElement>(view, name), { target: { value } });
  flush();
}

// Chooses from a select, and lets the page read it. The drain before the change
// lets an answer that is still on its way land first, so the page reads the
// Space's word, not the one before it.
export function choose(view: View, name: string, value: string) {
  flush();
  fireEvent.change(field<HTMLSelectElement>(view, name), { target: { value } });
  flush();
}

// Presses a button. The page answers it, and the test waits for the answer
// with `waitFor` when it reads the screen back. The Settings dialog's own
// button wins over one with the same words behind it.
export function press(view: View, text: string) {
  const scope = settingsScope(view);
  const found = Array.from(scope.querySelectorAll<HTMLButtonElement>("button")).find(
    (known) =>
      known.textContent?.trim() === text || known.getAttribute("aria-label")?.trim() === text,
  );
  if (!found) throw new Error(`no ${text} button in the view`);
  fireEvent.click(found);
}

// The Bot page's one Model value and the chooser under it: a model radio list
// grouped by Provider with the thinking levels as one segmented row below. A
// choice saves at once and the chooser stays open, so these open it and pick
// the control the test names.
export function modelTrigger(view: View): HTMLButtonElement {
  const trigger = view.container.querySelector<HTMLButtonElement>(".bot-model__trigger");
  if (!trigger) throw new Error("no Model value in the Bot page");
  return trigger;
}

// The chooser is a portaled popover, so it lives beside the rendered view.
export function modelPicker(): HTMLElement | null {
  return document.querySelector<HTMLElement>(".bot-model__picker");
}

export function openModelPicker(view: View): HTMLElement {
  flush(() => fireEvent.click(modelTrigger(view)));
  const picker = modelPicker();
  if (!picker) throw new Error("the Model chooser did not open");
  return picker;
}

export function ensureModelPicker(view: View): HTMLElement {
  return modelPicker() ?? openModelPicker(view);
}

// The Model rows the chooser offers. The follow-default setting is a switch
// beside them, not a row.
export function pickerRows(picker: HTMLElement): HTMLLabelElement[] {
  return Array.from(
    picker.querySelectorAll<HTMLLabelElement>(".bot-model__list--models .bot-model__row"),
  );
}

export function pickerRow(picker: HTMLElement, name: string): HTMLLabelElement {
  const row = pickerRows(picker).find(
    (known) => known.querySelector(".bot-model__name")?.textContent?.trim() === name,
  );
  if (!row) throw new Error(`no ${name} row in the Model chooser`);
  return row;
}

// The follow-default switch in the Model chooser: an immediate setting that
// pins the effective default when turned off and returns to following when on.
export function modelFollowSwitch(picker: HTMLElement): HTMLInputElement {
  const input = picker.querySelector<HTMLInputElement>(".bot-model__setting .switch__input");
  if (!input) throw new Error("the Model chooser holds no follow switch");
  return input;
}

export function toggleModelFollow(view: View) {
  flush(() => fireEvent.click(modelFollowSwitch(ensureModelPicker(view))));
}

// The native radio the row's label wraps: a press on it is what chooses the
// row, and its checked state is what the chooser shows.
export function pickerRadio(row: HTMLElement): HTMLInputElement {
  const radio = row.querySelector<HTMLInputElement>('input[type="radio"]');
  if (!radio) throw new Error("the Model chooser row holds no radio");
  return radio;
}

// The thinking levels are one segmented row of buttons at the chooser's foot.
export function thinkingItems(picker: HTMLElement): HTMLButtonElement[] {
  return Array.from(
    picker.querySelectorAll<HTMLButtonElement>(".bot-model__segmented .segmented__item"),
  );
}

export function thinkingItem(picker: HTMLElement, name: string): HTMLButtonElement {
  const item = thinkingItems(picker).find((known) => known.textContent?.trim() === name);
  if (!item) throw new Error(`no ${name} level in the Model chooser`);
  return item;
}

// Opens the chooser and picks a Model or a thinking level by its visible name.
export function pickModel(view: View, name: string) {
  flush(() => fireEvent.click(pickerRadio(pickerRow(ensureModelPicker(view), name))));
}

export function pickThinking(view: View, name: string) {
  flush(() => fireEvent.click(thinkingItem(ensureModelPicker(view), name)));
}

// How many times one phrase appears in a text, so a test can see that a note
// is said once rather than repeated.
export function occurrences(text: string, phrase: string): number {
  return text.split(phrase).length - 1;
}

// Opens the roster row the test names, which opens that Bot's Chat.
export async function openBotChat(view: View, name: string) {
  flush(() => fireEvent.click(rosterRow(view, name)));
  await waitFor(() => expect(element(view, ".chat__name-text").textContent).toBe(name));
}

// The name the Bot settings page shows: the owner edits it in place, while a
// reader the Bot is shared with sees it as text.
export function settingsName(view: View): string {
  const input = view.container.querySelector<HTMLInputElement>('input[name="bot_name"]');
  if (input) return input.value;
  return view.container.querySelector(".bot-settings__name-text")?.textContent?.trim() ?? "";
}

// Saves the in-place name field the way a reader does: leaving it.
export function saveName(view: View) {
  const input = field<HTMLInputElement>(view, "bot_name");
  flush(() => fireEvent.blur(input));
}

// Saves in-place instructions by leaving the field.
export function saveInstructions(view: View) {
  const textarea = field<HTMLTextAreaElement>(view, "bot_instructions");
  flush(() => fireEvent.blur(textarea));
}

// Opens the Bot settings page's More actions menu and returns one item.
export function botMenuItem(label: string): HTMLButtonElement {
  const item = Array.from(document.querySelectorAll<HTMLButtonElement>('[role="menuitem"]')).find(
    (known) => known.textContent?.trim() === label,
  );
  if (!item) throw new Error(`no ${label} item in the Bot settings menu`);
  return item;
}

export function openBotMenu(view: View) {
  flush(() => fireEvent.click(element(view, "[data-bot-more] button")));
}

// Opens one Bot's settings home from its Chat. `which` names the Bot in the
// roster, so a test can start on a later one.
export async function openBots(which = 0): Promise<View> {
  const view = renderApp();
  await waitFor(() => expect(element(view, ".roster__row")).toBeTruthy());
  const rows = () => view.container.querySelectorAll(".roster__row");
  await waitFor(() => expect(rows().length).toBeGreaterThan(which));
  const name = rows()[which]?.querySelector(".roster__name")?.textContent ?? space.bot.name;
  if (which > 0) flush(() => fireEvent.click(rows()[which]!));
  await waitFor(() => expect(element(view, ".chat__name-text").textContent).toBe(name));
  await openBotPanel(view);
  await waitFor(() => expect(element(view, ".bot-settings[data-bot-home]")).toBeTruthy());
  await waitFor(() => expect(settingsName(view)).toBe(name));
  return view;
}

// Opens the first Bot's page without waiting for it to finish reading: a test
// holds one of the page's reads and acts while the page is still opening.
export async function openBotLoading(): Promise<View> {
  const view = renderApp();
  // The Chat's reads name the Bot, and then the page's own reads follow.
  await waitFor(() => expect(element(view, ".chat__name")).toBeTruthy());
  await waitFor(() => expect(space.handlers).not.toBeNull());
  flush(() => fireEvent.click(element(view, ".chat__name")));
  const gear = await waitFor(() => element(view, ".computer__settings"));
  flush(() => fireEvent.click(gear));
  return view;
}

// Opens the Settings surface on the section the test names: Models, Computers,
// or Account.
export async function openSettings(section = "Models", id?: string): Promise<View> {
  const view = renderApp();
  if (id === "computers") await openComputers(view);
  else if (id === "space-computers") await openSpaceComputers(view);
  else await openSettingsSection(view, section, id);
  await waitFor(() => expect(element(view, ".settings").getAttribute("aria-busy")).toBe("false"));
  return view;
}

// The Computers page opens on a list of machines: its Add control is the one
// mark every state of that page draws (loading, empty, or filled).
export async function openComputers(view: View): Promise<void> {
  await openSettingsSurface(view);
  flush(() => fireEvent.click(settingsSection(view, "Computers", "computers")));
  await waitFor(() => expect(element(view, ".computers-add-trigger")).toBeTruthy());
  await waitFor(() => expect(element(view, ".settings").getAttribute("aria-busy")).toBe("false"));
}

// The unified Computers page carries the Space's Hosted Computers behind its
// top scope switch, which only an Admin of a Space with Hosted Computers sees.
export async function openSpaceComputers(view: View): Promise<void> {
  await openComputers(view);
  chooseSettingsScope(view, "Space computers");
  await waitFor(() => expect(element(view, ".settings-space-computers")).toBeTruthy());
  await waitFor(() => expect(element(view, ".settings").getAttribute("aria-busy")).toBe("false"));
}

// One row of the Computers list, named by the identifier the Space gave the
// machine. A test opens the Computer it means rather than the first row.
export function computerRow(view: View, id: string): HTMLButtonElement {
  const row = view.baseElement.querySelector<HTMLButtonElement>(
    `.computers-row[data-computer="${id}"]`,
  );
  if (!row) throw new Error(`no Computers row for ${id}`);
  return row;
}

// Opens one Computer's detail page from the list.
export async function openComputer(view: View, id: string): Promise<void> {
  await waitFor(() => expect(computerRow(view, id)).toBeTruthy());
  flush(() => fireEvent.click(computerRow(view, id)));
  await waitFor(() =>
    expect(view.baseElement.querySelector(`.computers-detail[data-computer="${id}"]`)).toBeTruthy(),
  );
}

// Opens one Provider's card in the Model section: the card opens in place, and
// the card is found by the name the section gives it.
export function openProvider(view: View, name: string) {
  const card = Array.from(view.baseElement.querySelectorAll<HTMLElement>(".provider-card")).find(
    (known) => known.querySelector(".provider-card__name")?.textContent?.startsWith(name),
  );
  if (!card) throw new Error(`no ${name} Provider card in the view`);
  const action = card.querySelector<HTMLButtonElement>("[data-provider-toggle]");
  if (!action) throw new Error(`no Models control on the ${name} Provider card`);
  if (action.getAttribute("aria-expanded") === "true") return;
  flush(() => fireEvent.click(action));
}

// Opens the Bot the test names: its Chat from the roster, then its settings.
export async function openBotNamed(view: View, name: string) {
  await openBotChat(view, name);
  await openBotPanel(view);
  await waitFor(() => expect(element(view, ".bot-settings[data-bot-home]")).toBeTruthy());
  await waitFor(() => expect(settingsName(view)).toBe(name));
}

export async function openOtherBot(view: View) {
  await openBotNamed(view, "Quill");
}

// The rule the Bot holds, which a test reads back.
export function askRule(): Rule {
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
  };
}

// One memory entry as memory_list names it. A test may set the entry's text,
// which decides its size, or the size alone for an entry the User does not
// read: the Space answers an unreadable entry with no text.
export function memoryOf(overrides: Partial<MemoryEntry> = {}): MemoryEntry {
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

// The Memory section of the Bot details on screen.
export function memoryPanel(view: View): HTMLElement {
  const panel = Array.from(view.container.querySelectorAll<HTMLElement>(".bot-section")).find(
    (known) => known.querySelector("h2")?.textContent === "Memory",
  );
  if (!panel) throw new Error("no Memory panel in the view");
  return panel;
}

// One row of the Memory panel, found by a word it holds, so a test reads the
// entry it set rather than whichever row the list shows first.
export function memoryRow(view: View, text: string): HTMLElement {
  const row = Array.from(memoryPanel(view).querySelectorAll<HTMLElement>(".row")).find((known) =>
    known.textContent?.includes(text),
  );
  if (!row) throw new Error(`no memory row holds ${text}`);
  return row;
}

export {
  anyPanelText,
  button,
  chooseSettingsScope,
  drain,
  element,
  maybeButton,
  openBotPanel,
  openBotTab,
  openChat,
  openSettingsSection,
  openSettingsSurface,
  record,
  renderApp,
  rosterRow,
  settingsSection,
  useView,
};
