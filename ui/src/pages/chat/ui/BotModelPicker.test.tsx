import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { CatalogVendor, Model, Provider, ThinkingLevel } from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import { closeShortcutLayer, forgetShortcutLayers } from "@/shared/lib/interaction";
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
  return {
    id,
    name,
    display_name: options.display,
    provider,
    scope: options.scope,
    context_limit: 200_000,
    max_output: 8_192,
    reads_images: options.images ?? false,
    thinks: (options.levels?.length ?? 0) > 0,
    tools: options.tools ?? true,
    thinking: options.levels
      ? { levels: options.levels.map((level) => ({ level, api: level === "off" ? null : level })) }
      : null,
    thinking_levels: [],
    is_default: options.isDefault ?? false,
    pricing: options.pricing,
    overrides: options.enabled === false ? { enabled: false } : undefined,
  };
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

function renderPicker(
  options: {
    model?: string;
    thinking?: string;
    levels?: ThinkingLevel[];
    privateBot?: boolean;
    allowPersonalProviders?: boolean;
    variant?: "row" | "pill";
    isAdmin?: boolean;
    onModel?: (model: string) => void;
    onThinking?: (thinking: string) => void;
    onOpenModelsSettings?: () => void;
    onOpenPersonalModelsSettings?: () => void;
    models?: Model[];
    providers?: Provider[];
    handle?: () => ModelPickerHandle | undefined;
  } = {},
) {
  const [modelId, setModelId] = createSignal(options.model ?? "");
  const [thinking, setThinking] = createSignal(options.thinking ?? "");
  const onModel = options.onModel ?? ((next: string) => setModelId(next));
  const onThinking =
    options.onThinking ??
    ((next: string) => {
      setThinking(next);
    });
  const view = render(() => (
    <BotModelPicker
      models={options.models ?? models}
      providers={options.providers ?? providers}
      vendors={vendors}
      privateBot={options.privateBot}
      allowPersonalProviders={options.allowPersonalProviders}
      model={modelId()}
      thinking={thinking()}
      levels={options.levels ?? (["off", "low", "medium", "high"] as ThinkingLevel[])}
      busy={false}
      variant={options.variant}
      onModel={onModel}
      onThinking={onThinking}
      handle={options.handle?.()}
      isAdmin={options.isAdmin}
      onOpenModelsSettings={options.onOpenModelsSettings}
      onOpenPersonalModelsSettings={options.onOpenPersonalModelsSettings}
    />
  ));
  return { ...view, setModelId, setThinking, onModel, onThinking };
}

function open(): HTMLElement {
  flush(() => fireEvent.click(trigger()));
  const surface = picker();
  if (!surface) throw new Error("the Model chooser did not open");
  return surface;
}

beforeEach(() => setLocale("en-US"));
afterEach(() => {
  cleanup();
  forgetShortcutLayers();
});

describe("BotModelPicker", () => {
  it("opens on search and groups Models under the Provider Readers know", async () => {
    renderPicker();
    const surface = open();
    const search = surface.querySelector<HTMLInputElement>('input[type="search"]');
    if (!search) throw new Error("no search field");
    await waitFor(() => expect(document.activeElement).toBe(search));
    expect(surface.textContent).toContain("Anthropic");
    expect(surface.textContent).toContain("gateway.internal.example");
    expect(surface.textContent).toContain("Claude Sonnet 4");
    // The chooser row keeps the core capability marks without the context
    // window or per-token rate metadata wall from Model settings.
    expect(surface.textContent).not.toContain("200K");
    expect(surface.textContent).not.toContain("$3.00 / $15.00");
    const marks = [...surface.querySelectorAll<HTMLElement>(".bot-model__row .model-caps__mark")];
    expect(marks.some((mark) => mark.getAttribute("aria-label") === "Reads images")).toBe(true);
    expect(
      marks.some((mark) => mark.getAttribute("aria-label") === "Supports thinking levels"),
    ).toBe(true);
  });

  it("narrows the list by Model name, identifier, or Provider name", () => {
    renderPicker();
    const surface = open();
    const search = surface.querySelector<HTMLInputElement>('input[type="search"]');
    if (!search) throw new Error("no search field");

    const names = () =>
      [...surface.querySelectorAll(".bot-model__name")].map((entry) => entry.textContent);

    fireEvent.input(search, { target: { value: "local-model" } });
    flush();
    expect(names()).toContain("Local Model");
    expect(names()).not.toContain("Claude Sonnet 4");

    fireEvent.input(search, { target: { value: "anthropic" } });
    flush();
    expect(names()).toContain("Claude Sonnet 4");
    expect(names()).not.toContain("Local Model");
  });

  it("names the real Provider on the value and the rows when Model names collide", () => {
    const colliding = [
      model("atlas-east", "atlas", "p1", { display: "Atlas", isDefault: true }),
      model("atlas-west", "atlas", "p2", { display: "Atlas" }),
    ];
    const namedProviders: Provider[] = [
      {
        id: "p1",
        protocol: "chat_completions",
        base_url: "https://east.example/v1",
        vendor: null,
      },
      {
        id: "p2",
        protocol: "chat_completions",
        base_url: "https://west.example/v1",
        vendor: null,
      },
    ];
    const onModel = vi.fn();
    renderPicker({
      models: colliding,
      providers: namedProviders,
      model: "atlas-east",
      onModel,
    });
    expect(trigger().textContent).toContain("Atlas · east.example");

    const surface = open();
    const sources = [...surface.querySelectorAll(".bot-model__row .caption")].map(
      (source) => source.textContent,
    );
    expect(sources).toEqual(["east.example", "west.example"]);
    expect(surface.querySelector(".bot-model__group")).toBeNull();

    const west = [...surface.querySelectorAll<HTMLLabelElement>(".bot-model__row")].find((row) =>
      row.textContent?.includes("west.example"),
    );
    if (!west) throw new Error("no west Model row");
    flush(() => fireEvent.click(west.querySelector('input[type="radio"]') as HTMLInputElement));
    expect(onModel).toHaveBeenCalledWith("atlas-west");
  });

  it("leaves paused Models and Providers out of the list", () => {
    const paused = [...models, model("paused", "paused-model", "p1", { enabled: false })];
    const off = providers.map((provider) =>
      provider.id === "p2" ? { ...provider, enabled: false } : provider,
    );
    renderPicker({ models: paused, providers: off });
    const surface = open();
    expect(surface.textContent).toContain("Claude Sonnet 4");
    expect(surface.textContent).not.toContain("paused-model");
    expect(surface.textContent).not.toContain("Gateway Fast");
  });

  it("saves a Model at once and keeps the chooser open for its level", () => {
    const onModel = vi.fn();
    const onThinking = vi.fn();
    renderPicker({ model: "claude", onModel, onThinking });
    const surface = open();

    const gateway = [...surface.querySelectorAll<HTMLLabelElement>(".bot-model__row")].find((row) =>
      row.textContent?.includes("Gateway Fast"),
    );
    if (!gateway) throw new Error("no Gateway Fast row");
    flush(() => fireEvent.click(gateway.querySelector('input[type="radio"]') as HTMLInputElement));
    expect(onModel).toHaveBeenCalledWith("gateway");
    expect(picker()).not.toBeNull();
  });

  it("cannot choose a Model that cannot call tools, even from search Enter", () => {
    const onModel = vi.fn();
    renderPicker({ model: "claude", onModel });
    const surface = open();
    const search = surface.querySelector<HTMLInputElement>('input[type="search"]');
    if (!search) throw new Error("no search field");

    fireEvent.input(search, { target: { value: "local-model" } });
    flush();
    fireEvent.keyDown(search, { key: "Enter" });
    expect(onModel).not.toHaveBeenCalled();

    const local = [...surface.querySelectorAll<HTMLLabelElement>(".bot-model__row")].find((row) =>
      row.textContent?.includes("Local Model"),
    );
    if (!local) throw new Error("no Local Model row");
    expect(local.querySelector("input")?.disabled).toBe(true);
    flush(() => fireEvent.click(local.querySelector('input[type="radio"]') as HTMLInputElement));
    expect(onModel).not.toHaveBeenCalled();
  });

  it("offers the levels the chosen Model accepts as one segmented row", () => {
    const onThinking = vi.fn();
    renderPicker({ model: "claude", onThinking, levels: ["off", "low", "medium"] });
    const surface = open();
    const follow = [...surface.querySelectorAll<HTMLButtonElement>(".segmented__item")];
    expect(follow.map((item) => item.textContent)).toEqual([
      "Follow default",
      "Off",
      "Low",
      "Medium",
    ]);
    flush(() => fireEvent.click(follow[2] as HTMLButtonElement));
    expect(onThinking).toHaveBeenCalledWith("low");
  });

  it("degrades more than four effort choices to one compact radio column", () => {
    const warn = vi.spyOn(console, "warn").mockImplementation(() => {});
    const onThinking = vi.fn();
    const allLevels: ThinkingLevel[] = ["off", "minimal", "low", "medium", "high", "max"];
    try {
      renderPicker({ model: "claude", onThinking, levels: allLevels });
      const surface = open();
      expect(surface.querySelector(".bot-model__segmented")).toBeNull();
      expect(surface.querySelector(".bot-model__levels")).toBeTruthy();
      const rows = [...surface.querySelectorAll<HTMLLabelElement>(".bot-model__level-row")];
      expect(rows.map((row) => row.textContent)).toEqual([
        "Follow default",
        "Off",
        "Minimal",
        "Low",
        "Medium",
        "High",
        "Max",
      ]);
      expect(warn).not.toHaveBeenCalled();

      const high = rows.find((row) => row.textContent === "High");
      if (!high) throw new Error("no High row");
      flush(() => fireEvent.click(high.querySelector('input[type="radio"]') as HTMLInputElement));
      expect(onThinking).toHaveBeenCalledWith("high");

      // Arrow keys stay within the effort column and never cross into Models.
      const radios = [...surface.querySelectorAll<HTMLInputElement>(".bot-model__level-row input")];
      radios[0]?.focus();
      fireEvent.keyDown(radios[0] as HTMLInputElement, { key: "ArrowDown" });
      expect(document.activeElement).toBe(radios[1]);
    } finally {
      warn.mockRestore();
    }
  });

  it("hides every native radio with the shared .sr-only class", () => {
    const warn = vi.spyOn(console, "warn").mockImplementation(() => {});
    try {
      renderPicker({
        model: "claude",
        levels: ["off", "minimal", "low", "medium", "high", "max"],
      });
      const surface = open();
      const radios = [...surface.querySelectorAll<HTMLInputElement>('input[type="radio"]')];
      // Model rows and the compact effort column both keep the radio hook for
      // their state selectors while .sr-only owns the hidden shape.
      expect(radios.length).toBeGreaterThan(0);
      for (const radio of radios) {
        expect(radio.classList.contains("bot-model__radio")).toBe(true);
        expect(radio.classList.contains("sr-only")).toBe(true);
      }
    } finally {
      warn.mockRestore();
    }
  });

  it("omits the effort row when the Model has no thinking levels", () => {
    renderPicker({ model: "local", levels: [] });
    const surface = open();
    expect(surface.querySelector(".bot-model__effort")).toBeNull();
    expect(surface.querySelector(".bot-model__segmented")).toBeNull();
    // The old Done footer is gone: a choice saves itself.
    expect(surface.querySelector(".bot-model__foot")).toBeNull();
  });

  it("returns focus to the value on Escape", async () => {
    // The client installs one shortcut listener; this harness keeps the same
    // dispatch path the popover's layer is closed through.
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key !== "Escape" || event.defaultPrevented) return;
      if (closeShortcutLayer()) event.preventDefault();
    };
    document.addEventListener("keydown", onKeyDown);
    try {
      renderPicker();
      const surface = open();
      const search = surface.querySelector<HTMLInputElement>('input[type="search"]');
      if (!search) throw new Error("no search field");
      await waitFor(() => expect(document.activeElement).toBe(search));
      fireEvent.keyDown(document, { key: "Escape" });
      await waitFor(() => expect(picker()).toBeNull());
      await waitFor(() => expect(document.activeElement).toBe(trigger()));
    } finally {
      document.removeEventListener("keydown", onKeyDown);
    }
  });

  it("cannot choose a Personal Model for a Bot that is not private", () => {
    const onModel = vi.fn();
    const personal = model("personal", "personal-model", "p1", {
      display: "Personal Model",
      scope: "personal",
    });
    const [modelId] = createSignal("");
    render(() => (
      <BotModelPicker
        models={[...models, personal]}
        providers={providers}
        vendors={vendors}
        privateBot={false}
        model={modelId()}
        thinking=""
        levels={[]}
        busy={false}
        onModel={onModel}
        onThinking={() => {}}
      />
    ));
    const surface = open();
    const search = surface.querySelector<HTMLInputElement>('input[type="search"]');
    if (!search) throw new Error("no search field");
    fireEvent.input(search, { target: { value: "personal-model" } });
    flush();
    fireEvent.keyDown(search, { key: "Enter" });
    expect(onModel).not.toHaveBeenCalled();
  });

  it("blocks a Personal Model for a Bot that is not private", () => {
    const personal = model("personal", "personal-model", "p1", {
      display: "Personal Model",
      scope: "personal",
    });
    const [modelId] = createSignal("");
    render(() => (
      <BotModelPicker
        models={[...models, personal]}
        providers={providers}
        vendors={vendors}
        privateBot={false}
        model={modelId()}
        thinking=""
        levels={[]}
        busy={false}
        onModel={() => {}}
        onThinking={() => {}}
      />
    ));
    const surface = open();
    const row = [...surface.querySelectorAll<HTMLLabelElement>(".bot-model__row")].find((entry) =>
      entry.textContent?.includes("Personal Model"),
    );
    if (!row) throw new Error("no Personal Model row");
    expect(row.querySelector("input")?.disabled).toBe(true);
    expect(row.textContent).toContain("Private Bots only");
  });

  it("hides Personal Models when the Space policy turns them off", () => {
    const personal = model("personal", "personal-model", "p2", {
      display: "Personal Model",
      scope: "personal",
    });
    const [first] = models;
    if (!first) throw new Error("no Model fixture");

    const hidden = renderPicker({
      models: [first, personal],
      privateBot: true,
      allowPersonalProviders: false,
    });
    const surface = open();
    expect(surface.textContent).not.toContain("Personal Model");
    expect(surface.querySelector(".bot-model__scope")).toBeNull();
    const spaceRow = [...surface.querySelectorAll<HTMLLabelElement>(".bot-model__row")].find(
      (entry) => entry.textContent?.includes("Claude Sonnet 4"),
    );
    expect(spaceRow?.querySelector("input")?.disabled).toBe(false);
    hidden.unmount();

    const allowed = renderPicker({
      models: [first, personal],
      privateBot: true,
      allowPersonalProviders: true,
    });
    expect(open().textContent).toContain("Personal Model");
    allowed.unmount();
  });

  it("marks a Personal Model the Space policy turned off in the capsule and the chooser", () => {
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
    expect(button.textContent).toContain("Personal Model · disabled");
    expect(button.querySelector("use")?.getAttribute("href")).toBe("/sprite.svg#i-alert");
    // A marked capsule must show the alert icon at full width too; the compact
    // glyph is hidden outside compact/mobile layouts.
    expect(button.querySelector(".bot-model__alert-icon")).not.toBeNull();
    expect(button.querySelector(".bot-model__compact-icon")).toBeNull();
    const surface = open();
    expect(surface.querySelector(".bot-model__warn")?.textContent).toContain(
      "This Space turned off Personal Models. Choose another Model to keep working.",
    );
    const names = [...surface.querySelectorAll(".bot-model__name")].map(
      (entry) => entry.textContent,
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
    const surface = open();
    expect(surface.querySelector('input[type="search"]')).toBeNull();
    expect(surface.querySelector(".bot-model__row--follow")).toBeNull();
    expect(surface.querySelector(".bot-model__effort")).toBeNull();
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

    // Reopening focuses the empty state's action, and Escape puts the keyboard
    // back on the trigger that opened it.
    flush(() => fireEvent.click(trigger()));
    const reopened = picker();
    if (!reopened) throw new Error("the empty chooser did not reopen");
    const reopenedAction = reopened.querySelector<HTMLButtonElement>(
      ".bot-model__empty-actions button",
    );
    if (!reopenedAction) throw new Error("no empty-state action");
    await waitFor(() => expect(document.activeElement).toBe(reopenedAction));
    const onKeyDown = (event: KeyboardEvent) => {
      if (event.key !== "Escape" || event.defaultPrevented) return;
      if (closeShortcutLayer()) event.preventDefault();
    };
    document.addEventListener("keydown", onKeyDown);
    try {
      fireEvent.keyDown(document, { key: "Escape" });
      await waitFor(() => expect(picker()).toBeNull());
      await waitFor(() => expect(document.activeElement).toBe(trigger()));
    } finally {
      document.removeEventListener("keydown", onKeyDown);
    }
  });

  it("tells a Member with no usable Space Model to ask a Space Admin, with no dead control", () => {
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
      // The callback is present, but the Space turned Personal Models off, so
      // the Member still gets the Admin contact path instead of a dead exit.
      onOpenPersonalModelsSettings,
    });
    const surface = open();
    expect(surface.querySelector(".bot-model__empty button")).toBeNull();
    expect(surface.textContent).toContain(
      "No Space Model is available yet. Ask a Space Admin to configure one.",
    );
    expect(onOpenPersonalModelsSettings).not.toHaveBeenCalled();
  });

  it("tells a Member with a shared Bot to ask a Space Admin even when Personal Models are allowed", () => {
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
    const surface = open();
    expect(surface.querySelector(".bot-model__empty button")).toBeNull();
    expect(surface.textContent).toContain(
      "No Space Model is available yet. Ask a Space Admin to configure one.",
    );
    expect(onOpenPersonalModelsSettings).not.toHaveBeenCalled();
  });

  it("lets a Member with a private Bot open Personal Models settings from the empty state", () => {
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
    const surface = open();
    expect(surface.textContent).toContain(
      "No Model is available yet. Connect or restore a Personal Model, or ask a Space Admin.",
    );
    const action = surface.querySelector<HTMLButtonElement>(".bot-model__empty-actions button");
    if (!action) throw new Error("no empty-state action");
    expect(action.textContent).toBe("Open personal model settings");
    flush(() => fireEvent.click(action));
    expect(onOpenPersonalModelsSettings).toHaveBeenCalledTimes(1);
  });

  it("steps from search into the first and last available radio", async () => {
    renderPicker({ model: "claude" });
    const surface = open();
    const search = surface.querySelector<HTMLInputElement>('input[type="search"]');
    if (!search) throw new Error("no search field");
    await waitFor(() => expect(document.activeElement).toBe(search));

    fireEvent.keyDown(search, { key: "ArrowDown" });
    const radios = [
      ...surface.querySelectorAll<HTMLInputElement>('.bot-model__list--models input[type="radio"]'),
    ];
    const available = radios.filter((radio) => !radio.disabled);
    expect(document.activeElement).toBe(available[0]);

    search.focus();
    fireEvent.keyDown(search, { key: "ArrowUp" });
    expect(document.activeElement).toBe(available.at(-1));
    // The effort radios live outside the Model list; search never lands there.
    expect(available.at(-1)?.closest(".bot-model__levels")).toBeNull();
  });

  it("says the Bot's Model is disabled in the capsule and the chooser", () => {
    const [first] = models;
    if (!first) throw new Error("no Model fixture");
    const paused = { ...first, overrides: { enabled: false } };
    renderPicker({ variant: "pill", model: "claude", models: [paused, ...models.slice(1)] });
    expect(trigger().textContent).toContain("disabled");
    const surface = open();
    expect(surface.querySelector(".bot-model__warn")?.textContent).toContain(
      "This Model is disabled",
    );
  });

  it("says the Bot's Provider is paused in the capsule and the chooser", () => {
    const off = providers.map((provider) =>
      provider.id === "p1" ? { ...provider, enabled: false } : provider,
    );
    renderPicker({ variant: "pill", model: "claude", providers: off });
    expect(trigger().textContent).toContain("Paused");
    const surface = open();
    expect(surface.querySelector(".bot-model__warn")?.textContent).toContain("Provider is paused");
  });

  it("collapses an inherited default to its glyph but keeps the full pair accessible", () => {
    renderPicker({ variant: "pill", model: "" });
    const button = trigger();
    expect(button.classList.contains("bot-model__trigger--compact")).toBe(true);
    // The visible capsule is one icon; the inherited Model and the way to
    // change it survive in the control's name and tooltip.
    expect(button.getAttribute("aria-label")).toBe(
      "Model Follow default · Claude Sonnet 4. Change the Model",
    );
    expect(button.getAttribute("title")).toBe("Follow default · Claude Sonnet 4");
  });

  it("keeps an explicit thinking level visible on an inherited Model", () => {
    renderPicker({ variant: "pill", model: "", thinking: "high" });
    expect(trigger().classList.contains("bot-model__trigger--compact")).toBe(false);
    expect(trigger().textContent).toContain("Claude Sonnet 4 · High");
  });

  it("keeps the warning words when the followed default is disabled", () => {
    const [first] = models;
    if (!first) throw new Error("no Model fixture");
    const disabled = { ...first, overrides: { enabled: false } };
    renderPicker({ variant: "pill", model: "", models: [disabled, ...models.slice(1)] });
    const button = trigger();
    expect(button.classList.contains("bot-model__trigger--compact")).toBe(false);
    expect(button.textContent).toContain("disabled");
  });

  it("counts no scope header for a scope whose only Model is paused", () => {
    const personal = model("personal-off", "personal-off", "p2", {
      scope: "personal",
      enabled: false,
    });
    const [first] = models;
    if (!first) throw new Error("no Model fixture");
    renderPicker({ models: [first, personal] });
    const surface = open();
    expect(surface.querySelector(".bot-model__scope")).toBeNull();
  });

  it("registers its opener on the current handle object and releases the old one", () => {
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

  it("uses short Chinese effort words and names the chooser in plain language", () => {
    setLocale("zh-CN");
    flush();
    renderPicker({
      model: "claude",
      levels: ["off", "minimal", "low", "medium", "high", "max"],
    });
    const surface = open();
    const rows = [...surface.querySelectorAll<HTMLLabelElement>(".bot-model__level-row")];
    expect(rows.map((row) => row.textContent)).toEqual([
      "跟随默认",
      "关闭",
      "极轻",
      "轻度",
      "标准",
      "深度",
      "极深",
    ]);
    expect(surface.querySelector('[aria-label="思考强度"]')).toBeTruthy();
  });

  it("shows the short Chinese effort word on the capsule", () => {
    setLocale("zh-CN");
    flush();
    renderPicker({ variant: "pill", model: "claude", thinking: "high" });
    expect(trigger().textContent).toContain("Claude Sonnet 4 · 深度");
  });

  it("omits the effort row when the chosen Model lists no selectable levels", () => {
    renderPicker({ model: "claude", levels: [] });
    const surface = open();
    expect(surface.querySelector(".bot-model__effort")).toBeNull();
  });

  it("omits the effort row when the chosen Model does not support thinking", () => {
    renderPicker({ model: "gateway", levels: ["off", "low", "medium", "high"] });
    const surface = open();
    expect(surface.querySelector(".bot-model__effort")).toBeNull();
  });

  describe("single-Model compact capsule", () => {
    const solo = [
      model("solo", "solo-model", "p1", {
        display: "Solo Model",
        isDefault: true,
        levels: ["off", "low", "high"],
      }),
    ];

    it("compacts the capsule when one usable Model exists and opens its chooser", () => {
      renderPicker({ variant: "pill", model: "solo", models: solo });
      const button = trigger();
      expect(button.classList.contains("bot-model__trigger--compact")).toBe(true);
      expect(button.getAttribute("aria-label")).toBe("Model Solo Model. Change the Model");
      expect(button.getAttribute("title")).toBe("Solo Model");
      const surface = open();
      expect(surface.textContent).toContain("Solo Model");
    });

    it("counts only usable Models, so a disabled sibling still leaves one choice", () => {
      const sibling = model("other", "other-model", "p1", {
        display: "Other Model",
        enabled: false,
      });
      renderPicker({ variant: "pill", model: "solo", models: [...solo, sibling] });
      expect(trigger().classList.contains("bot-model__trigger--compact")).toBe(true);
    });

    it("keeps the Model text when a second usable Model exists", () => {
      const sibling = model("other", "other-model", "p1", { display: "Other Model" });
      renderPicker({ variant: "pill", model: "solo", models: [...solo, sibling] });
      expect(trigger().classList.contains("bot-model__trigger--compact")).toBe(false);
      expect(trigger().textContent).toContain("Solo Model");
    });

    it("keeps the warning words when the only Model is disabled", () => {
      const first = solo[0];
      if (!first) throw new Error("no solo Model fixture");
      const disabled = { ...first, overrides: { enabled: false } };
      renderPicker({ variant: "pill", model: "solo", models: [disabled] });
      const button = trigger();
      expect(button.classList.contains("bot-model__trigger--compact")).toBe(false);
      expect(button.textContent).toContain("disabled");
    });

    it("keeps an explicit thinking level visible on a single-Model Space", () => {
      renderPicker({ variant: "pill", model: "solo", thinking: "high", models: solo });
      expect(trigger().classList.contains("bot-model__trigger--compact")).toBe(false);
      expect(trigger().textContent).toContain("Solo Model · High");
    });
  });
});
