import { cleanup, fireEvent, render, waitFor, within } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type {
  AccountCreditSummary,
  CatalogVendor,
  Model,
  Provider,
  ThinkingLevel,
} from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import { closeShortcutLayer, forgetShortcutLayers } from "@/shared/lib/interaction";
import { resetTooltipModality } from "@/shared/ui/Tooltip";
import { modelOf } from "@/test/builders";
import BotModelPicker, { type ModelPickerHandle } from "./BotModelPicker";

const vendors: CatalogVendor[] = [
  {
    id: "anthropic",
    name: "Anthropic",
    npm: "@ai-sdk/anthropic",
    protocol: "anthropic_messages",
    selectable: true,
    api: "https://api.anthropic.com",
    env: [],
    doc: null,
    model_count: 2,
  },
];

const providers: Provider[] = [
  {
    id: "p1",
    protocol: "anthropic_messages",
    base_url: "https://api.anthropic.com",
    vendor: "anthropic",
  },
  {
    id: "p2",
    protocol: "chat_completions",
    base_url: "https://gateway.internal.example/v1",
    vendor: null,
  },
];

function model(
  id: string,
  name: string,
  provider: string,
  options: {
    display?: string;
    tools?: boolean;
    isDefault?: boolean;
    levels?: ThinkingLevel[];
    images?: boolean;
    pricing?: Model["pricing"];
    scope?: Model["scope"];
    enabled?: boolean;
  } = {},
): Model {
  return modelOf({
    id,
    name,
    display_name: options.display,
    provider,
    scope: options.scope,
    context_limit: 200_000,
    reads_images: options.images ?? false,
    thinks: (options.levels?.length ?? 0) > 0,
    tools: options.tools ?? true,
    thinking: options.levels
      ? { levels: options.levels.map((level) => ({ level, api: level === "off" ? null : level })) }
      : null,
    is_default: options.isDefault ?? false,
    pricing: options.pricing,
    overrides: options.enabled === false ? { enabled: false } : undefined,
  });
}

const models: Model[] = [
  model("claude", "claude-sonnet-4", "p1", {
    display: "Claude Sonnet 4",
    isDefault: true,
    levels: ["off", "low", "medium", "high"],
    images: true,
    pricing: { input: 3_000_000, output: 15_000_000 },
  }),
  model("local", "local-model", "p2", { display: "Local Model", tools: false }),
  model("gateway", "gateway-fast", "p2", { display: "Gateway Fast" }),
];

function picker(): HTMLElement | null {
  return document.querySelector<HTMLElement>(".bot-model__picker");
}

function trigger(): HTMLButtonElement {
  const found = document.querySelector<HTMLButtonElement>(".bot-model__trigger");
  if (!found) throw new Error("no Model trigger");
  return found;
}

function searchField(surface: HTMLElement): HTMLInputElement | null {
  return surface.querySelector<HTMLInputElement>('input[type="search"]');
}

function modelRows(surface: HTMLElement): HTMLLabelElement[] {
  return [
    ...surface.querySelectorAll<HTMLLabelElement>(".bot-model__list--models .bot-model__row"),
  ];
}

function modelRow(surface: HTMLElement, name: string): HTMLLabelElement {
  const row = modelRows(surface).find(
    (entry) => entry.querySelector(".bot-model__name")?.textContent === name,
  );
  if (!row) throw new Error(`no ${name} row`);
  return row;
}

function rowInput(row: HTMLElement): HTMLInputElement {
  const input = row.querySelector<HTMLInputElement>('input[type="radio"]');
  if (!input) throw new Error("the row holds no radio");
  return input;
}

function levelRows(surface: HTMLElement): HTMLLabelElement[] {
  return [
    ...surface.querySelectorAll<HTMLLabelElement>(".bot-model__list--levels .bot-model__row"),
  ];
}

function levelRow(surface: HTMLElement, name: string): HTMLLabelElement {
  const row = levelRows(surface).find(
    (entry) => entry.querySelector(".bot-model__name")?.textContent === name,
  );
  if (!row) throw new Error(`no ${name} level row`);
  return row;
}

function settingsSwitch(surface: HTMLElement, label: string): HTMLInputElement | null {
  return (
    [...surface.querySelectorAll<HTMLInputElement>(".bot-model__setting .switch__input")].find(
      (input) => input.getAttribute("aria-label") === label,
    ) ?? null
  );
}

function renderPicker(
  options: {
    model?: string;
    modelName?: string;
    thinking?: string;
    defaultThinking?: ThinkingLevel | null;
    levels?: ThinkingLevel[];
    privateBot?: boolean;
    allowPersonalProviders?: boolean;
    variant?: "row" | "pill";
    isAdmin?: boolean;
    onModel?: (model: string) => void;
    onThinking?: (thinking: string) => void;
    onOpenModelsSettings?: () => void;
    onOpenPersonalModelsSettings?: () => void;
    models?: Model[] | (() => Model[]);
    providers?: Provider[];
    deploymentCredit?: AccountCreditSummary | null;
    billingUrl?: string | null;
    handle?: () => ModelPickerHandle | undefined;
  } = {},
) {
  const [modelId, setModelId] = createSignal(options.model ?? "");
  const [thinking, setThinking] = createSignal(options.thinking ?? "");
  const currentModels = () =>
    typeof options.models === "function" ? options.models() : (options.models ?? models);
  const view = render(() => (
    <BotModelPicker
      models={currentModels()}
      providers={options.providers ?? providers}
      vendors={vendors}
      deploymentCredit={options.deploymentCredit}
      billingUrl={options.billingUrl}
      privateBot={options.privateBot}
      allowPersonalProviders={options.allowPersonalProviders}
      model={modelId()}
      modelName={options.modelName}
      thinking={thinking()}
      defaultThinking={options.defaultThinking}
      levels={options.levels ?? (["off", "low", "medium", "high"] as ThinkingLevel[])}
      busy={false}
      variant={options.variant}
      onModel={(next) => {
        setModelId(next);
        options.onModel?.(next);
      }}
      onThinking={(next) => {
        setThinking(next);
        options.onThinking?.(next);
      }}
      handle={options.handle?.()}
      isAdmin={options.isAdmin}
      onOpenModelsSettings={options.onOpenModelsSettings}
      onOpenPersonalModelsSettings={options.onOpenPersonalModelsSettings}
    />
  ));
  return { ...view, setModelId, setThinking };
}

async function open(): Promise<HTMLElement> {
  flush(() => fireEvent.click(trigger()));
  // The chooser focuses its panel or current row in a microtask after the
  // portal renders; let that settle before a test moves the keyboard.
  await Promise.resolve();
  const surface = picker();
  if (!surface) throw new Error("the Model chooser did not open");
  return surface;
}

function installEscapeLayer() {
  const onKeyDown = (event: KeyboardEvent) => {
    if (event.key !== "Escape" || event.defaultPrevented) return;
    if (closeShortcutLayer()) event.preventDefault();
  };
  document.addEventListener("keydown", onKeyDown);
  return () => document.removeEventListener("keydown", onKeyDown);
}

function manyModels(count: number): Model[] {
  return Array.from({ length: count }, (_, index) =>
    model(`m${index}`, `model-${index}`, "p2", {
      display: `Model ${index}`,
      isDefault: index === 0,
    }),
  );
}

beforeEach(() => setLocale("en-US"));
afterEach(() => {
  resetTooltipModality();
  cleanup();
  forgetShortcutLayers();
  vi.restoreAllMocks();
});

function expectTooltip(target: HTMLElement | undefined, expected: string) {
  if (!target) throw new Error("missing tooltip target");
  expect(target.getAttribute("title")).toBeNull();
  vi.useFakeTimers();
  try {
    fireEvent.mouseEnter(target);
    vi.advanceTimersByTime(400);
    flush();
    expect(document.querySelector('[role="tooltip"]')?.textContent).toBe(expected);
    fireEvent.mouseLeave(target);
    flush();
  } finally {
    vi.useRealTimers();
  }
}

describe("BotModelPicker", () => {
  it("opens without focusing search and groups usable Models by Provider accessibly", async () => {
    renderPicker();
    const surface = await open();
    const search = searchField(surface);
    // Three usable Models stay below the search threshold, and opening never
    // puts the keyboard into a field.
    expect(search).toBeNull();
    expect(document.activeElement).not.toBe(trigger());
    expect(document.activeElement?.getAttribute("type")).not.toBe("search");
    await waitFor(() => expect(document.activeElement?.closest(".bot-model__picker")).toBeTruthy());

    const groups = [...surface.querySelectorAll<HTMLFieldSetElement>(".bot-model__group")];
    expect(groups.map((group) => group.getAttribute("aria-label"))).toEqual([
      "Anthropic",
      "gateway.internal.example",
    ]);
    const rows = modelRows(surface);
    expect(rows.map((row) => row.querySelector(".bot-model__name")?.textContent)).toEqual([
      "Claude Sonnet 4",
      "Gateway Fast",
    ]);
    // Every row carries the Provider's own mark.
    expect(rows[0]?.querySelector(".provider-mark")).toBeTruthy();
    expect(rows[1]?.querySelector(".provider-mark")).toBeTruthy();
    // The capability marks survive for assistive tech without adding a second
    // line of metadata to the row.
    const marks = [...surface.querySelectorAll<HTMLElement>(".bot-model__row .model-caps__mark")];
    expect(marks.some((mark) => mark.getAttribute("aria-label") === "Reads images")).toBe(true);
    expect(
      marks.some((mark) => mark.getAttribute("aria-label") === "Supports thinking levels"),
    ).toBe(true);
    expect(surface.textContent).not.toContain("200K");
    expect(surface.textContent).not.toContain("$3.00 / $15.00");
    expectTooltip(rows[0], "Claude Sonnet 4 · Anthropic");
    expect(
      surface.querySelector(".bot-model__row .model-caps__mark[aria-label='Calls tools']"),
    ).toBeTruthy();
  });

  it("names the real Provider on the value and the rows when Model names collide", async () => {
    const colliding = [
      model("atlas-east", "atlas", "p1", { display: "Atlas", isDefault: true }),
      model("atlas-west", "atlas", "p2", { display: "Atlas" }),
      model("solo", "solo-model", "p1", { display: "Solo Model" }),
    ];
    const onModel = vi.fn();
    renderPicker({ models: colliding, model: "atlas-east", onModel });
    expect(trigger().textContent).toBe("Atlas · Anthropic");
    const surface = await open();
    const rows = modelRows(surface);
    expect(rows.map((row) => row.querySelector(".bot-model__name")?.textContent)).toEqual([
      "Atlas",
      "Solo Model",
      "Atlas",
    ]);
    // Both same-named Models name their Provider; a unique name needs no source.
    expect(rows.map((row) => row.querySelector(".bot-model__source")?.textContent ?? null)).toEqual(
      ["Anthropic", null, "gateway.internal.example"],
    );
    expectTooltip(rows[0], "Atlas · Anthropic");
    expectTooltip(rows[1], "Solo Model · Anthropic");
    expectTooltip(rows[2], "Atlas · gateway.internal.example");

    const west = rows[2];
    if (!west) throw new Error("no west Atlas row");
    flush(() => fireEvent.click(rowInput(west)));
    expect(onModel).toHaveBeenCalledWith("atlas-west");
  });

  it("lists the search field from six usable Models and keeps prefs outside the scrolling results", async () => {
    const five = manyModels(5);
    const view = renderPicker({ models: five });
    const fiveSurface = await open();
    expect(searchField(fiveSurface)).toBeNull();
    view.unmount();
    cleanup();

    renderPicker({ models: manyModels(6) });
    const surface = await open();
    const search = searchField(surface);
    expect(search).not.toBeNull();
    expect(search?.getAttribute("placeholder")).toBe("Search models or providers");
    expect(search?.getAttribute("name")).toBe("bot_model_search");
    const results = surface.querySelector(".bot-model__results");
    const prefs = surface.querySelector(".bot-model__prefs");
    if (!results || !prefs) throw new Error("missing results or prefs");
    // The search stays fixed above the results; the follow switch and the
    // thinking row stay outside the scrolling results.
    expect(surface.querySelector(".bot-model__search-row")?.nextElementSibling).toBe(results);
    expect(results.contains(prefs)).toBe(false);
    expect(results.parentElement).toBe(surface.firstElementChild);
    expect(prefs.contains(settingsSwitch(surface, "Follow Space default"))).toBe(true);
  });

  it("matches display name, identifier, name, Provider and every typed word without case", async () => {
    const searchable = [
      model("atlas-east", "atlas", "p1", { display: "Atlas Pro", isDefault: true }),
      model("sonnet", "claude-sonnet-4", "p1", { display: "Claude Sonnet 4" }),
      model("gpt", "gpt-5", "p2", { display: "GPT-5" }),
      model("f1", "filler-1", "p2", { display: "Filler 1" }),
      model("f2", "filler-2", "p2", { display: "Filler 2" }),
      model("f3", "filler-3", "p2", { display: "Filler 3" }),
    ];
    renderPicker({ models: searchable });
    const surface = await open();
    const search = searchField(surface);
    if (!search) throw new Error("no search field");
    const names = () =>
      modelRows(surface).map((row) => row.querySelector(".bot-model__name")?.textContent);

    fireEvent.input(search, { target: { value: "  ATLAS   pro " } });
    flush();
    expect(names()).toEqual(["Atlas Pro"]);

    fireEvent.input(search, { target: { value: "claude-sonnet" } });
    flush();
    expect(names()).toEqual(["Claude Sonnet 4"]);

    fireEvent.input(search, { target: { value: "gpt-5" } });
    flush();
    expect(names()).toEqual(["GPT-5"]);

    fireEvent.input(search, { target: { value: "anthropic" } });
    flush();
    expect(names()).toEqual(["Atlas Pro", "Claude Sonnet 4"]);

    fireEvent.input(search, { target: { value: "gateway" } });
    flush();
    expect(names()).toEqual(["GPT-5", "Filler 1", "Filler 2", "Filler 3"]);
  });

  it("shows a no-match state with Clear search and returns focus to the field", async () => {
    renderPicker({ models: manyModels(6) });
    const surface = await open();
    const search = searchField(surface);
    if (!search) throw new Error("no search field");
    fireEvent.input(search, { target: { value: "nothing-like-this" } });
    flush();
    const noMatch = surface.querySelector<HTMLElement>(".bot-model__no-match");
    expect(noMatch?.textContent).toContain("No matching models");
    // A search with no match is not the empty-Space state.
    expect(surface.querySelector(".bot-model__empty")).toBeNull();
    expect(surface.querySelector(".bot-model__prefs")).toBeTruthy();
    const clear = noMatch?.querySelector<HTMLButtonElement>("button");
    if (!clear) throw new Error("no Clear search action");
    expect(clear.textContent).toBe("Clear search");
    flush(() => fireEvent.click(clear));
    expect(search.value).toBe("");
    expect(modelRows(surface)).toHaveLength(6);
    expect(document.activeElement).toBe(search);
  });

  it("clears a search word on Escape first and then closes the chooser", async () => {
    const restore = installEscapeLayer();
    try {
      renderPicker({ models: manyModels(6) });
      const surface = await open();
      const search = searchField(surface);
      if (!search) throw new Error("no search field");
      fireEvent.input(search, { target: { value: "gateway" } });
      flush();
      const row = modelRow(surface, "Model 0");
      rowInput(row).focus();
      // Esc on a row clears the word and stays in the chooser.
      fireEvent.keyDown(rowInput(row), { key: "Escape" });
      await waitFor(() => expect(search.value).toBe(""));
      expect(picker()).not.toBeNull();
      expect(document.activeElement).toBe(search);
      // Esc on the empty field closes the chooser and returns the keyboard.
      fireEvent.keyDown(search, { key: "Escape" });
      await waitFor(() => expect(picker()).toBeNull());
      await waitFor(() => expect(document.activeElement).toBe(trigger()));
    } finally {
      restore();
    }
  });

  it("does not choose on Enter while an input method is composing", async () => {
    const onModel = vi.fn();
    renderPicker({ models: manyModels(6), onModel });
    const surface = await open();
    const search = searchField(surface);
    if (!search) throw new Error("no search field");
    fireEvent.input(search, { target: { value: "Model 1" } });
    flush();
    fireEvent.keyDown(search, { key: "Enter", isComposing: true });
    fireEvent.keyDown(search, { key: "Enter", keyCode: 229 });
    expect(onModel).not.toHaveBeenCalled();
    fireEvent.keyDown(search, { key: "Enter" });
    expect(onModel).toHaveBeenCalledWith("m1");
  });

  it("steps from search into the list, cycles with arrows, and selects with Enter", async () => {
    const onModel = vi.fn();
    renderPicker({ models: manyModels(6), onModel });
    const surface = await open();
    const search = searchField(surface);
    if (!search) throw new Error("no search field");
    search.focus();

    fireEvent.keyDown(search, { key: "ArrowDown" });
    const radios = modelRows(surface).map(rowInput);
    expect(document.activeElement).toBe(radios[0]);

    fireEvent.keyDown(radios[0] as HTMLInputElement, { key: "End" });
    expect(document.activeElement).toBe(radios.at(-1));
    fireEvent.keyDown(radios.at(-1) as HTMLInputElement, { key: "Home" });
    expect(document.activeElement).toBe(radios[0]);

    fireEvent.keyDown(radios[0] as HTMLInputElement, { key: "ArrowDown" });
    expect(document.activeElement).toBe(radios[1]);
    fireEvent.keyDown(radios[1] as HTMLInputElement, { key: "ArrowUp" });
    expect(document.activeElement).toBe(radios[0]);
    fireEvent.keyDown(radios[0] as HTMLInputElement, { key: "ArrowDown" });
    fireEvent.keyDown(radios[1] as HTMLInputElement, { key: "Enter" });
    expect(onModel).toHaveBeenCalledWith("m1");

    search.focus();
    fireEvent.keyDown(search, { key: "ArrowUp" });
    expect(document.activeElement).toBe(radios.at(-1));
    // The follow switch and thinking controls live outside the Model list;
    // search never lands in them.
    expect(radios.at(-1)?.closest(".bot-model__prefs")).toBeNull();
  });

  it("lists no Model that cannot call tools and cannot pick a Personal Model the Bot may not use", async () => {
    const personal = model("personal", "personal-model", "p1", {
      display: "Personal Model",
      scope: "personal",
    });
    const noTools = model("local", "local-model", "p2", { display: "Local Model", tools: false });
    const usable = manyModels(6).map((entry, index) => ({
      ...entry,
      is_default: index === 0,
    }));
    const onModel = vi.fn();
    renderPicker({
      models: [usable[0] as Model, personal, noTools, ...usable.slice(1)],
      privateBot: false,
      allowPersonalProviders: true,
      onModel,
    });
    const surface = await open();
    expect(surface.textContent).not.toContain("Personal Model");
    expect(surface.textContent).not.toContain("Local Model");
    const search = searchField(surface);
    if (!search) throw new Error("no search field");
    fireEvent.input(search, { target: { value: "personal-model" } });
    flush();
    expect(surface.querySelector(".bot-model__no-match")).toBeTruthy();
    fireEvent.keyDown(search, { key: "Enter" });
    expect(onModel).not.toHaveBeenCalled();
    fireEvent.input(search, { target: { value: "local-model" } });
    flush();
    expect(surface.querySelector(".bot-model__no-match")).toBeTruthy();
    fireEvent.keyDown(search, { key: "Enter" });
    expect(onModel).not.toHaveBeenCalled();
  });

  it("leaves paused Models and paused Providers out of the list", async () => {
    const paused = [...models, model("paused", "paused-model", "p1", { enabled: false })];
    const off = providers.map((provider) =>
      provider.id === "p2" ? { ...provider, enabled: false } : provider,
    );
    renderPicker({ models: paused, providers: off });
    const surface = await open();
    expect(surface.textContent).toContain("Claude Sonnet 4");
    expect(surface.textContent).not.toContain("paused-model");
    expect(surface.textContent).not.toContain("Gateway Fast");
    expect(modelRows(surface)).toHaveLength(1);
  });

  it("keeps the check on the current Model alone and flags the Space default only while fixed", async () => {
    renderPicker({ model: "gateway" });
    const surface = await open();
    const checkedRows = () =>
      modelRows(surface).filter((row) => row.querySelector(".bot-model__check"));
    // Only one check, and it sits on the Model the Bot really uses.
    expect(checkedRows()).toEqual([modelRow(surface, "Gateway Fast")]);
    const claude = modelRow(surface, "Claude Sonnet 4");
    expect(claude.querySelector(".bot-model__default")?.textContent).toBe("Space default");
  });

  it("moves one check to the followed default and drops the default flag while following", async () => {
    const view = renderPicker({ model: "gateway" });
    const surface = await open();
    expect(modelRow(surface, "Claude Sonnet 4").querySelector(".bot-model__default")).toBeTruthy();
    flush(() => view.setModelId(""));
    await waitFor(() => expect(modelRows(surface).length).toBe(2));
    const claude = modelRow(surface, "Claude Sonnet 4");
    expect(claude.querySelector(".bot-model__check")).toBeTruthy();
    expect(claude.querySelector(".bot-model__default")).toBeNull();
    expect(modelRow(surface, "Gateway Fast").querySelector(".bot-model__check")).toBeNull();
    expect(settingsSwitch(surface, "Follow Space default")?.checked).toBe(true);
  });

  it("writes following off as the effective default and on as follow", async () => {
    const onModel = vi.fn();
    renderPicker({ model: "", onModel });
    const surface = await open();
    const follow = settingsSwitch(surface, "Follow Space default");
    if (!follow) throw new Error("no follow switch");
    expect(follow.checked).toBe(true);
    flush(() => fireEvent.click(follow));
    expect(onModel).toHaveBeenCalledWith("claude");
    expect(follow.checked).toBe(false);
    expect(modelRow(surface, "Claude Sonnet 4").querySelector(".bot-model__default")).toBeTruthy();
    flush(() => fireEvent.click(follow));
    expect(onModel).toHaveBeenLastCalledWith("");
    expect(follow.checked).toBe(true);
    expect(modelRow(surface, "Claude Sonnet 4").querySelector(".bot-model__default")).toBeNull();
  });

  it("hides the follow switch when the followed default cannot run and keeps the followed state", async () => {
    const [current, setCurrent] = createSignal<Model[]>([
      { ...(models[0] as Model), overrides: { enabled: false } },
      ...models.slice(1),
    ]);
    const onModel = vi.fn();
    renderPicker({ variant: "pill", model: "", models: current, onModel });
    expect(trigger().getAttribute("aria-label")).toBe("Choose model");
    const surface = await open();
    expect(settingsSwitch(surface, "Follow Space default")).toBeNull();
    expect(surface.querySelector(".bot-model__default")).toBeNull();
    expect(
      modelRows(surface).map((row) => row.querySelector(".bot-model__name")?.textContent),
    ).toEqual(["Gateway Fast"]);
    expect(onModel).not.toHaveBeenCalled();

    // The default recovers while the Bot still follows it: the switch and the
    // check return without any write having happened.
    flush(() => setCurrent([models[0] as Model, ...models.slice(1)]));
    await waitFor(() => expect(trigger().getAttribute("aria-label")).not.toBe("Choose model"));
    const restored = picker();
    if (!restored) throw new Error("picker closed");
    expect(settingsSwitch(restored, "Follow Space default")?.checked).toBe(true);
    expect(modelRow(restored, "Claude Sonnet 4").querySelector(".bot-model__check")).toBeTruthy();
    expect(modelRow(restored, "Claude Sonnet 4").querySelector(".bot-model__default")).toBeNull();
    expect(onModel).not.toHaveBeenCalled();
  });

  it("offers no follow switch when the Space has no usable default", async () => {
    const noDefault = models.slice(1);
    renderPicker({ model: "", models: noDefault });
    expect(trigger().textContent).toBe("No default Model");
    const surface = await open();
    expect(settingsSwitch(surface, "Follow Space default")).toBeNull();
    expect(modelRows(surface).some((row) => row.querySelector(".bot-model__check"))).toBe(false);
    expect(surface.querySelector(".bot-model__default")).toBeNull();
  });

  it("offers the supported levels as one segmented bar with Default and resolved value", async () => {
    const onThinking = vi.fn();
    renderPicker({
      model: "claude",
      thinking: "",
      defaultThinking: "medium",
      levels: ["low", "medium"],
      onThinking,
    });
    const surface = await open();
    const items = [
      ...surface.querySelectorAll<HTMLButtonElement>(".bot-model__segmented .segmented__item"),
    ];
    expect(items.map((item) => item.textContent)).toEqual(["Default", "Low", "Medium"]);
    expect(items[0]?.getAttribute("aria-pressed")).toBe("true");
    const head = surface.querySelector(".bot-model__thinking-head");
    expect(head?.textContent).toContain("Thinking");
    expect(head?.textContent).toContain("Medium");
    expect(surface.querySelector(".bot-model__think")).toBeNull();
    flush(() => fireEvent.click(items[1] as HTMLButtonElement));
    expect(onThinking).toHaveBeenCalledWith("low");
    expect(items[1]?.getAttribute("aria-pressed")).toBe("true");
    expect(items[0]?.getAttribute("aria-pressed")).toBe("false");
  });

  it("names the resolved default only while the Bot follows thinking", async () => {
    const view = renderPicker({
      model: "claude",
      thinking: "low",
      defaultThinking: "medium",
      levels: ["low", "medium"],
    });
    const surface = await open();
    expect(surface.querySelector(".bot-model__thinking-head .bot-model__muted")).toBeNull();
    expect(
      [...surface.querySelectorAll<HTMLButtonElement>(".bot-model__segmented .segmented__item")]
        .find((item) => item.textContent === "Low")
        ?.getAttribute("aria-pressed"),
    ).toBe("true");
    flush(() => view.setThinking(""));
    await waitFor(() =>
      expect(
        surface.querySelector(".bot-model__thinking-head .bot-model__muted")?.textContent,
      ).toBe("Medium"),
    );
  });

  it("moves into one thinking layer, checks the resolved level, and returns after a choice", async () => {
    const onThinking = vi.fn();
    renderPicker({
      model: "claude",
      thinking: "",
      defaultThinking: "medium",
      levels: ["off", "low", "medium", "high"],
      onThinking,
    });
    const surface = await open();
    const think = surface.querySelector<HTMLButtonElement>(".bot-model__think");
    if (!think) throw new Error("no thinking row");
    expect(think.textContent).toContain("Thinking");
    expect(think.textContent).toContain("Default · Medium");
    expect(surface.querySelector(".bot-model__segmented")).toBeNull();
    flush(() => fireEvent.click(think));

    await waitFor(() => expect(surface.querySelector(".bot-model__list--levels")).toBeTruthy());
    const back = surface.querySelector<HTMLButtonElement>(".bot-model__back");
    expect(back?.getAttribute("aria-label")).toBe("Back to model list");
    expect(back?.textContent).toContain("Thinking");
    expect(back?.textContent).toContain("Claude Sonnet 4");
    const labels = levelRows(surface).map(
      (row) => row.querySelector(".bot-model__name")?.textContent,
    );
    expect(labels).toEqual(["Off", "Low", "Medium", "High"]);
    const checks = levelRows(surface).filter((row) => row.querySelector(".bot-model__check"));
    expect(checks).toHaveLength(1);
    expect(checks[0]?.querySelector(".bot-model__name")?.textContent).toBe("Medium");
    expect(settingsSwitch(surface, "Follow default thinking level")?.checked).toBe(true);

    const high = levelRow(surface, "High");
    flush(() => fireEvent.click(rowInput(high)));
    expect(onThinking).toHaveBeenCalledWith("high");
    // Choosing a level returns to the Model list and puts the keyboard on the
    // thinking row it came from.
    await waitFor(() => expect(surface.querySelector(".bot-model__list--levels")).toBeNull());
    expect(surface.querySelector(".bot-model__list--models")).toBeTruthy();
    const currentThink = surface.querySelector<HTMLButtonElement>(".bot-model__think");
    await waitFor(() => expect(document.activeElement).toBe(currentThink));
    expect(currentThink?.textContent).toContain("High");
  });

  it("pins a level pressed while following, and switches thinking follow both ways", async () => {
    const onThinking = vi.fn();
    renderPicker({
      model: "claude",
      thinking: "",
      defaultThinking: "medium",
      levels: ["off", "low", "medium", "high"],
      onThinking,
    });
    const surface = await open();
    flush(() => fireEvent.click(surface.querySelector<HTMLButtonElement>(".bot-model__think")!));
    // Pressing the level the default resolves to still makes it explicit.
    const medium = levelRow(surface, "Medium");
    flush(() => fireEvent.click(rowInput(medium)));
    expect(onThinking).toHaveBeenCalledTimes(1);
    expect(onThinking).toHaveBeenCalledWith("medium");

    // Turning following back on leaves the layer open; turning it off pins
    // the level the default resolves to.
    flush(() => fireEvent.click(surface.querySelector<HTMLButtonElement>(".bot-model__think")!));
    const follow = () =>
      settingsSwitch(surface, "Follow default thinking level") as HTMLInputElement;
    flush(() => fireEvent.click(follow()));
    expect(onThinking).toHaveBeenLastCalledWith("");
    expect(follow().checked).toBe(true);
    expect(surface.querySelector(".bot-model__list--levels")).toBeTruthy();
    flush(() => fireEvent.click(follow()));
    expect(onThinking).toHaveBeenLastCalledWith("medium");
    expect(follow().checked).toBe(false);
  });

  it("steps the level list with arrows and Enter, and Escape returns to the Model list", async () => {
    const onThinking = vi.fn();
    renderPicker({
      model: "claude",
      thinking: "medium",
      defaultThinking: "medium",
      levels: ["off", "low", "medium", "high"],
      onThinking,
    });
    const surface = await open();
    flush(() => fireEvent.click(surface.querySelector<HTMLButtonElement>(".bot-model__think")!));
    const current = rowInput(levelRow(surface, "Medium"));
    await waitFor(() => expect(document.activeElement).toBe(current));
    fireEvent.keyDown(current, { key: "ArrowDown" });
    expect(document.activeElement).toBe(rowInput(levelRow(surface, "High")));
    fireEvent.keyDown(document.activeElement as HTMLInputElement, { key: "Enter" });
    expect(onThinking).toHaveBeenCalledWith("high");
    await waitFor(() => expect(surface.querySelector(".bot-model__list--models")).toBeTruthy());

    // Escape from the effort layer returns to the list before it closes.
    flush(() => fireEvent.click(surface.querySelector<HTMLButtonElement>(".bot-model__think")!));
    await waitFor(() => expect(surface.querySelector(".bot-model__list--levels")).toBeTruthy());
    fireEvent.keyDown(surface.querySelector(".bot-model__list--levels")!, { key: "Escape" });
    await waitFor(() => expect(surface.querySelector(".bot-model__list--levels")).toBeNull());
    expect(picker()).not.toBeNull();
    await waitFor(() =>
      expect(document.activeElement).toBe(surface.querySelector(".bot-model__think")),
    );
  });

  it("hides every native radio with the shared .sr-only class", async () => {
    const warn = vi.spyOn(console, "warn").mockImplementation(() => {});
    try {
      renderPicker({
        model: "claude",
        levels: ["off", "minimal", "low", "medium", "high", "max"],
      });
      const surface = await open();
      flush(() => fireEvent.click(surface.querySelector<HTMLButtonElement>(".bot-model__think")!));
      const radios = [...surface.querySelectorAll<HTMLInputElement>('input[type="radio"]')];
      expect(radios.length).toBeGreaterThan(0);
      for (const radio of radios) {
        expect(radio.classList.contains("bot-model__radio")).toBe(true);
        expect(radio.classList.contains("sr-only")).toBe(true);
      }
      expect(warn).not.toHaveBeenCalled();
    } finally {
      warn.mockRestore();
    }
  });

  it("omits every thinking control when the Model has no levels or cannot think", async () => {
    const view = renderPicker({ model: "claude", levels: [] });
    const surface = await open();
    expect(surface.querySelector(".bot-model__segmented")).toBeNull();
    expect(surface.querySelector(".bot-model__think")).toBeNull();
    expect(surface.querySelector(".bot-model__thinking")).toBeNull();
    view.unmount();
    cleanup();

    renderPicker({ model: "gateway", levels: ["off", "low", "medium", "high"] });
    const second = await open();
    expect(second.querySelector(".bot-model__segmented")).toBeNull();
    expect(second.querySelector(".bot-model__think")).toBeNull();
  });

  it("shows Choose model with a disabled fixed Model that has an alternative, and no warning row", async () => {
    const paused = { ...(models[0] as Model), overrides: { enabled: false } };
    renderPicker({ variant: "pill", model: "claude", models: [paused, ...models.slice(1)] });
    const button = trigger();
    expect(button.textContent).toBe("Choose model");
    expect(button.classList.contains("bot-model__trigger--choose")).toBe(true);
    const surface = await open();
    expect(surface.querySelector(".bot-model__warn")).toBeNull();
    expect(
      modelRows(surface).map((row) => row.querySelector(".bot-model__name")?.textContent),
    ).toEqual(["Gateway Fast"]);
  });

  it("shows Choose model when the fixed Model's Provider is paused and an alternative exists", async () => {
    const off = providers.map((provider) =>
      provider.id === "p1" ? { ...provider, enabled: false } : provider,
    );
    renderPicker({ variant: "pill", model: "claude", providers: off });
    const button = trigger();
    expect(button.textContent).toBe("Choose model");
    const surface = await open();
    expect(surface.querySelector(".bot-model__warn")).toBeNull();
    expect(
      modelRows(surface).map((row) => row.querySelector(".bot-model__name")?.textContent),
    ).toEqual(["Gateway Fast"]);
  });

  it("names the disabled reason only when no usable choice remains", async () => {
    const paused = { ...(models[0] as Model), overrides: { enabled: false } };
    renderPicker({ variant: "pill", model: "claude", models: [paused, models[1] as Model] });
    const button = trigger();
    expect(button.textContent).toContain("disabled");
    const surface = await open();
    const warn = surface.querySelector(".bot-model__warn");
    expect(warn?.textContent).toBe("This Model is disabled.");
    expect(warn?.textContent).not.toContain("Choose another");
    expect(surface.querySelector(".bot-model__empty-text")?.textContent).toContain(
      "No Space Model is available yet.",
    );
    expect(surface.querySelector(".bot-model__empty")).toBeTruthy();
  });

  it("names a paused Provider or a missing Model plainly when no usable choice remains", async () => {
    const off = providers.map((provider) =>
      provider.id === "p1" ? { ...provider, enabled: false } : provider,
    );
    renderPicker({
      model: "claude",
      models: [models[0] as Model, models[1] as Model],
      providers: off,
    });
    const paused = await open();
    const pausedWarn = paused.querySelector(".bot-model__warn");
    expect(pausedWarn?.textContent).toBe("This Model's Provider is paused.");
    expect(pausedWarn?.textContent).not.toContain("Choose another");
    cleanup();

    renderPicker({ model: "gone", modelName: "Atlas", models: [models[1] as Model] });
    const missing = await open();
    const missingWarn = missing.querySelector(".bot-model__warn");
    expect(missingWarn?.textContent).toBe("This Model is no longer available.");
    expect(missingWarn?.textContent).not.toContain("Choose another");
    expect(missing.querySelector(".bot-model__empty")).toBeTruthy();
  });

  it("replaces the old policy warning with Choose model when another Model is available", async () => {
    const personal = model("personal", "personal-model", "p1", {
      display: "Personal Model",
      scope: "personal",
    });
    renderPicker({
      variant: "pill",
      model: "personal",
      models: [...models, personal],
      privateBot: true,
      allowPersonalProviders: false,
    });
    const button = trigger();
    expect(button.textContent).toBe("Choose model");
    const surface = await open();
    expect(surface.querySelector(".bot-model__warn")).toBeNull();
    const names = modelRows(surface).map(
      (row) => row.querySelector(".bot-model__name")?.textContent,
    );
    expect(names).not.toContain("Personal Model");
    expect(names).toContain("Claude Sonnet 4");
  });

  it("replaces a chooser with no usable Models by an empty state with the Admin exit", async () => {
    const personal = model("personal", "personal-model", "p1", {
      display: "Personal Model",
      scope: "personal",
    });
    const onOpenModelsSettings = vi.fn();
    renderPicker({
      model: "personal",
      models: [personal],
      privateBot: true,
      allowPersonalProviders: false,
      isAdmin: true,
      onOpenModelsSettings,
    });
    const surface = await open();
    expect(searchField(surface)).toBeNull();
    expect(surface.querySelector(".bot-model__list")).toBeNull();
    expect(surface.querySelector(".bot-model__think")).toBeNull();
    expect(surface.querySelector(".bot-model__segmented")).toBeNull();
    expect(surface.querySelector(".bot-model__warn")?.textContent).toContain(
      "This Space turned off Personal Models.",
    );
    expect(surface.textContent).toContain("No Space Model is available yet.");
    const action = surface.querySelector<HTMLButtonElement>(".bot-model__empty-actions button");
    if (!action) throw new Error("no empty-state action");
    await waitFor(() => expect(document.activeElement).toBe(action));
    expect(action.textContent).toBe("Open Models settings");
    flush(() => fireEvent.click(action));
    expect(onOpenModelsSettings).toHaveBeenCalledTimes(1);
    await waitFor(() => expect(picker()).toBeNull());
  });

  it("tells a Member with no usable Space Model to ask a Space Admin, with no dead control", async () => {
    const personal = model("personal", "personal-model", "p1", {
      display: "Personal Model",
      scope: "personal",
    });
    const onOpenPersonalModelsSettings = vi.fn();
    renderPicker({
      model: "personal",
      models: [personal],
      privateBot: true,
      allowPersonalProviders: false,
      onOpenModelsSettings: vi.fn(),
      onOpenPersonalModelsSettings,
    });
    const surface = await open();
    expect(surface.querySelector(".bot-model__empty button")).toBeNull();
    expect(surface.textContent).toContain(
      "No Space Model is available yet. Ask a Space Admin to configure one.",
    );
    expect(onOpenPersonalModelsSettings).not.toHaveBeenCalled();
  });

  it("tells a Member with a shared Bot to ask a Space Admin even when Personal Models are allowed", async () => {
    const personal = model("personal", "personal-model", "p1", {
      display: "Personal Model",
      scope: "personal",
    });
    const onOpenPersonalModelsSettings = vi.fn();
    renderPicker({
      model: "personal",
      models: [personal],
      privateBot: false,
      allowPersonalProviders: true,
      onOpenPersonalModelsSettings,
    });
    const surface = await open();
    expect(surface.querySelector(".bot-model__empty button")).toBeNull();
    expect(surface.textContent).toContain(
      "No Space Model is available yet. Ask a Space Admin to configure one.",
    );
    expect(onOpenPersonalModelsSettings).not.toHaveBeenCalled();
  });

  it("lets a Member with a private Bot open Personal Models settings from the empty state", async () => {
    const personal = model("personal", "personal-model", "p1", {
      display: "Personal Model",
      scope: "personal",
      enabled: false,
    });
    const onOpenPersonalModelsSettings = vi.fn();
    renderPicker({
      model: "personal",
      models: [personal],
      privateBot: true,
      allowPersonalProviders: true,
      onOpenPersonalModelsSettings,
    });
    const surface = await open();
    expect(surface.textContent).toContain(
      "No Model is available yet. Connect or restore a Personal Model, or ask a Space Admin.",
    );
    const action = surface.querySelector<HTMLButtonElement>(".bot-model__empty-actions button");
    if (!action) throw new Error("no empty-state action");
    expect(action.textContent).toBe("Open personal model settings");
    flush(() => fireEvent.click(action));
    expect(onOpenPersonalModelsSettings).toHaveBeenCalledTimes(1);
  });

  it("returns focus to the value on Escape and closes on an outside press", async () => {
    const restore = installEscapeLayer();
    try {
      renderPicker();
      await open();
      fireEvent.keyDown(document, { key: "Escape" });
      await waitFor(() => expect(picker()).toBeNull());
      await waitFor(() => expect(document.activeElement).toBe(trigger()));

      await open();
      fireEvent.pointerDown(document.body);
      await waitFor(() => expect(picker()).toBeNull());
    } finally {
      restore();
    }
  });

  it("focuses the search field on `/` with a fine pointer and leaves it alone on touch", async () => {
    renderPicker({ models: manyModels(6) });
    const first = await open();
    const body = first.querySelector<HTMLElement>(".bot-model__body");
    if (!body) throw new Error("no chooser body");
    fireEvent.keyDown(body, { key: "/" });
    expect(document.activeElement).toBe(searchField(first));

    // Close and reopen without a focused field, then give the pointer a coarse
    // capability: `/` is a typed character there, not a shortcut.
    flush(() => fireEvent.click(trigger()));
    const original = window.matchMedia;
    Object.defineProperty(window, "matchMedia", {
      configurable: true,
      writable: true,
      value: (query: string) => ({
        matches: query === "(pointer: coarse)",
        media: query,
        onchange: null,
        addListener: () => undefined,
        removeListener: () => undefined,
        addEventListener: () => undefined,
        removeEventListener: () => undefined,
        dispatchEvent: () => false,
      }),
    });
    try {
      const coarse = await open();
      expect(document.activeElement).not.toBe(searchField(coarse));
      fireEvent.keyDown(coarse.querySelector<HTMLElement>(".bot-model__body")!, { key: "/" });
      expect(document.activeElement).not.toBe(searchField(coarse));
      // A press on the field itself still types.
      searchField(coarse)!.focus();
      expect(document.activeElement).toBe(searchField(coarse));
    } finally {
      if (original === undefined) {
        Reflect.deleteProperty(window, "matchMedia");
      } else {
        Object.defineProperty(window, "matchMedia", {
          configurable: true,
          writable: true,
          value: original,
        });
      }
    }
  });

  it("keeps the chooser, its search word, and focus across the keyboard heights", async () => {
    const originalWidth = window.innerWidth;
    const originalHeight = window.innerHeight;
    try {
      Object.defineProperty(window, "innerWidth", { configurable: true, value: 390 });
      Object.defineProperty(window, "innerHeight", { configurable: true, value: 715 });
      renderPicker({ models: manyModels(6) });
      const surface = await open();
      const search = searchField(surface);
      if (!search) throw new Error("no search field");
      fireEvent.input(search, { target: { value: "Model 1" } });
      flush();
      search.focus();
      for (const height of [715, 450, 715, 360, 715]) {
        Object.defineProperty(window, "innerHeight", { configurable: true, value: height });
        window.dispatchEvent(new Event("resize"));
        await Promise.resolve();
        expect(picker()).toBe(surface);
        expect(search.value).toBe("Model 1");
        expect(
          modelRows(surface).map((row) => row.querySelector(".bot-model__name")?.textContent),
        ).toEqual(["Model 1"]);
        expect(document.activeElement).toBe(search);
      }
    } finally {
      Object.defineProperty(window, "innerWidth", { configurable: true, value: originalWidth });
      Object.defineProperty(window, "innerHeight", { configurable: true, value: originalHeight });
    }
  });

  it("summons and focuses search with `/` on a short list, and leaves it absent otherwise", async () => {
    renderPicker();
    const surface = await open();
    expect(searchField(surface)).toBeNull();
    const body = surface.querySelector<HTMLElement>(".bot-model__body");
    if (!body) throw new Error("no chooser body");
    fireEvent.keyDown(body, { key: "/" });
    await waitFor(() => expect(searchField(surface)).not.toBeNull());
    expect(document.activeElement).toBe(searchField(surface));
    expect(modelRows(surface)).toHaveLength(2);
  });

  it("collapses an inherited default to its glyph but keeps the full pair accessible", async () => {
    renderPicker({ variant: "pill", model: "" });
    const button = trigger();
    expect(button.classList.contains("bot-model__trigger--compact")).toBe(true);
    expect(button.getAttribute("aria-label")).toBe(
      "Model Follow default · Claude Sonnet 4. Change the Model",
    );
    expectTooltip(button, "Follow default · Claude Sonnet 4");
  });

  it("keeps an explicit thinking level visible on an inherited Model", async () => {
    renderPicker({ variant: "pill", model: "", thinking: "high" });
    expect(trigger().classList.contains("bot-model__trigger--compact")).toBe(false);
    expect(trigger().textContent).toContain("Claude Sonnet 4 · High");
  });

  it("registers its opener on the current handle object and releases the old one", async () => {
    const first: ModelPickerHandle = {};
    const second: ModelPickerHandle = {};
    const [current, setCurrent] = createSignal<ModelPickerHandle | undefined>(first);
    renderPicker({ handle: () => current() });

    expect(typeof first.open).toBe("function");
    expect(second.open).toBeUndefined();

    flush(() => setCurrent(second));
    expect(first.open).toBeUndefined();
    expect(typeof second.open).toBe("function");

    flush(() => setCurrent(undefined));
    expect(second.open).toBeUndefined();
  });

  it("uses one Chinese thinking-level vocabulary in the segmented control and the long list", async () => {
    setLocale("zh-CN");
    flush();
    renderPicker({
      model: "claude",
      thinking: "",
      defaultThinking: "medium",
      levels: ["off", "low", "medium"],
    });
    const surface = await open();
    const items = [
      ...surface.querySelectorAll<HTMLButtonElement>(".bot-model__segmented .segmented__item"),
    ];
    expect(items.map((item) => item.textContent)).toEqual(["默认", "关闭", "低", "中"]);
    expect(surface.querySelector(".bot-model__default")?.textContent).toBe("Space 默认");
    expect(
      surface.querySelector(".bot-model__setting .switch__input")?.getAttribute("aria-label"),
    ).toBe("跟随 Space 默认模型");
    expect(surface.querySelector(".bot-model__thinking-head")?.textContent).toContain("中");
    expect(surface.querySelector(".bot-model__thinking-head")?.textContent).toContain("思考等级");
    expect(surface.querySelector('[aria-label="思考等级"]')).toBeTruthy();
    cleanup();

    renderPicker({
      model: "claude",
      thinking: "",
      defaultThinking: "medium",
      levels: ["off", "minimal", "low", "medium", "high", "max"],
    });
    const long = await open();
    flush(() => fireEvent.click(long.querySelector<HTMLButtonElement>(".bot-model__think")!));
    const rows = levelRows(long);
    expect(rows.map((row) => row.querySelector(".bot-model__name")?.textContent)).toEqual([
      "关闭",
      "最低",
      "低",
      "中",
      "高",
      "最高",
    ]);
  });

  it("uses plain Chinese wording when no Model can be chosen", async () => {
    setLocale("zh-CN");
    flush();
    const paused = { ...(models[0] as Model), overrides: { enabled: false } };
    renderPicker({ variant: "pill", model: "claude", models: [paused, models[1] as Model] });
    const surface = await open();
    const warn = surface.querySelector(".bot-model__warn");
    expect(warn?.textContent).toBe("这个模型已停用。");
    expect(warn?.textContent).not.toContain("请选择其他模型继续工作");
    expect(surface.querySelector(".bot-model__empty-text")?.textContent).toContain(
      "当前没有可用的 Space 模型",
    );
  });

  it("shows the Chinese thinking level on the capsule", async () => {
    setLocale("zh-CN");
    flush();
    renderPicker({ variant: "pill", model: "claude", thinking: "high" });
    expect(trigger().textContent).toContain("Claude Sonnet 4 · 高");
  });

  describe("single-Model compact capsule", () => {
    const solo = [
      model("solo", "solo-model", "p1", {
        display: "Solo Model",
        isDefault: true,
        levels: ["off", "low", "high"],
      }),
    ];

    it("compacts the capsule when one usable Model exists and opens its chooser", async () => {
      renderPicker({ variant: "pill", model: "solo", models: solo });
      const button = trigger();
      expect(button.classList.contains("bot-model__trigger--compact")).toBe(true);
      expect(button.getAttribute("aria-label")).toBe("Model Solo Model. Change the Model");
      expectTooltip(button, "Solo Model");
      const surface = await open();
      expect(surface.textContent).toContain("Solo Model");
      // With one usable Model the Space default flag would only repeat it.
      expect(surface.querySelector(".bot-model__default")).toBeNull();
    });

    it("counts only usable Models, so a disabled sibling still leaves one choice", async () => {
      const sibling = model("other", "other-model", "p1", {
        display: "Other Model",
        enabled: false,
      });
      renderPicker({ variant: "pill", model: "solo", models: [...solo, sibling] });
      expect(trigger().classList.contains("bot-model__trigger--compact")).toBe(true);
    });

    it("keeps the Model text when a second usable Model exists", async () => {
      const sibling = model("other", "other-model", "p1", { display: "Other Model" });
      renderPicker({ variant: "pill", model: "solo", models: [...solo, sibling] });
      expect(trigger().classList.contains("bot-model__trigger--compact")).toBe(false);
      expect(trigger().textContent).toContain("Solo Model");
    });

    it("keeps the warning words when the only Model is disabled", async () => {
      const first = solo[0];
      if (!first) throw new Error("no solo Model fixture");
      const disabled = { ...first, overrides: { enabled: false } };
      renderPicker({ variant: "pill", model: "solo", models: [disabled] });
      const button = trigger();
      expect(button.classList.contains("bot-model__trigger--compact")).toBe(false);
      expect(button.textContent).toContain("disabled");
    });

    it("keeps an explicit thinking level visible on a single-Model Space", async () => {
      renderPicker({ variant: "pill", model: "solo", thinking: "high", models: solo });
      expect(trigger().classList.contains("bot-model__trigger--compact")).toBe(false);
      expect(trigger().textContent).toContain("Solo Model · High");
    });
  });

  describe("Deployment credit gating", () => {
    const depProvider: Provider = {
      id: "dep",
      name: "Hosted",
      protocol: "openai_responses",
      base_url: "https://dep.example/v1",
      vendor: null,
      scope: "deployment",
    };
    const freeDep: Model = {
      ...model("dm-free", "gpt-4o-mini", "dep", { display: "GPT-4o mini", isDefault: true }),
      scope: "deployment",
      pricing: { input: 0, output: 0 },
    };
    const paidDep: Model = {
      ...model("dm-paid", "gpt-4o", "dep", { display: "GPT-4o" }),
      scope: "deployment",
      pricing: { input: 2_500_000, output: 10_000_000 },
    };
    const zeroCredit: AccountCreditSummary = {
      granted_micro_usd: 0,
      spent_micro_usd: 0,
      compute_spent_micro_usd: 0,
      model_spent_micro_usd: 0,
      remaining_micro_usd: 0,
      low_credit: false,
      exhausted: true,
      suspended: false,
      global_paused: false,
    };

    it("keeps Free Deployment Models selectable and disables paid ones with Open Credits link", async () => {
      const onModel = vi.fn();
      renderPicker({
        variant: "pill",
        model: "dm-paid",
        models: [freeDep, paidDep],
        providers: [depProvider],
        deploymentCredit: zeroCredit,
        billingUrl: "https://neha.example/console/billing",
        onModel,
      });
      // Pinned paid model with a free alternative enters Choose model state.
      expect(trigger().textContent).toBe("Choose model");
      const surface = await open();
      const popover = within(surface);
      expect(popover.getByText("Free")).toBeTruthy();
      expect(popover.getByText("Needs credits")).toBeTruthy();
      const creditsLink = popover.getByRole<HTMLAnchorElement>("link", { name: "Open Credits" });
      expect(creditsLink.getAttribute("href")).toBe("https://neha.example/console/billing");

      const freeRadio = popover.getByRole<HTMLInputElement>("radio", { name: /GPT-4o mini/ });
      const paidRadio = popover.getByRole<HTMLInputElement>("radio", { name: /GPT-4o(?! mini)/ });
      expect(freeRadio.disabled).toBe(false);
      expect(paidRadio.disabled).toBe(true);

      flush(() => fireEvent.click(freeRadio));
      expect(onModel).toHaveBeenCalledWith("dm-free");
    });

    it("shows the settings exit beneath disabled Deployment Models when none are selectable", async () => {
      const onOpenModelsSettings = vi.fn();
      const paidDefault: Model = { ...paidDep, is_default: true };
      renderPicker({
        variant: "pill",
        model: "",
        models: [paidDefault],
        providers: [depProvider],
        deploymentCredit: zeroCredit,
        isAdmin: true,
        onOpenModelsSettings,
      });
      const surface = await open();
      const popover = within(surface);
      expect(popover.getByText("Needs credits")).toBeTruthy();
      // Follow Space default must not appear when the Space default itself is credit-blocked.
      expect(popover.queryByRole("switch", { name: "Follow Space default" })).toBeNull();
      const settingsBtn = popover.getByRole("button", { name: "Open Models settings" });
      flush(() => fireEvent.click(settingsBtn));
      expect(onOpenModelsSettings).toHaveBeenCalledTimes(1);
    });

    it("distinguishes Suspended from Paused badges and hides Open Credits when hardBlocked", async () => {
      renderPicker({
        variant: "pill",
        model: "dm-free",
        models: [freeDep, paidDep],
        providers: [depProvider],
        deploymentCredit: { ...zeroCredit, suspended: true },
        billingUrl: "https://neha.example/console/billing",
      });
      const suspendedSurface = await open();
      const suspendedPopover = within(suspendedSurface);
      expect(suspendedPopover.getAllByText("Suspended").length).toBeGreaterThan(0);
      expect(suspendedPopover.queryByText("Paused")).toBeNull();
      expect(suspendedPopover.queryByRole("link", { name: "Open Credits" })).toBeNull();
      cleanup();

      renderPicker({
        variant: "pill",
        model: "dm-free",
        models: [freeDep, paidDep],
        providers: [depProvider],
        deploymentCredit: { ...zeroCredit, global_paused: true },
        billingUrl: "https://neha.example/console/billing",
      });
      const pausedSurface = await open();
      const pausedPopover = within(pausedSurface);
      expect(pausedPopover.getAllByText("Paused").length).toBeGreaterThan(0);
      expect(pausedPopover.queryByText("Suspended")).toBeNull();
      expect(pausedPopover.queryByRole("link", { name: "Open Credits" })).toBeNull();
    });
  });
});
