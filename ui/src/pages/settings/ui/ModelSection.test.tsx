import { cleanup, fireEvent, render, waitFor, within } from "@solidjs/testing-library";
import { createSignal, flush, onCleanup } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type {
  AccountCreditSummary,
  CatalogVendor,
  Model,
  ModelOverrides,
  Provider,
} from "@/shared/api";
import { api } from "@/shared/http";
import { setLocale } from "@/shared/i18n";
import { closeShortcutLayer, forgetShortcutLayers, shortcutFor } from "@/shared/lib/interaction";
import { clearModelConfigRequest, requestModelConfig } from "../model/route";
import ModelSection, { type ModelSectionProps } from "./ModelSection";
import { createModelSectionState } from "./settings/sectionState";

const vendors: CatalogVendor[] = [
  {
    id: "openai",
    name: "OpenAI",
    npm: "@ai-sdk/openai",
    protocol: "openai_responses",
    selectable: true,
    api: "https://api.openai.com/v1",
    env: [],
    doc: null,
    model_count: 2,
  },
  {
    id: "anthropic",
    name: "Anthropic",
    npm: "@ai-sdk/anthropic",
    protocol: "anthropic_messages",
    selectable: true,
    api: "https://api.anthropic.com",
    env: [],
    doc: null,
    model_count: 1,
  },
];

const providers: Provider[] = [
  {
    id: "p1",
    protocol: "openai_responses",
    base_url: "https://api.openai.com/v1",
    vendor: "openai",
  },
  {
    id: "p2",
    protocol: "anthropic_messages",
    base_url: "https://api.anthropic.com",
    vendor: "anthropic",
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
    overrides?: ModelOverrides;
    pricing?: Model["pricing"];
  } = {},
): Model {
  return {
    id,
    name,
    display_name: options.display,
    provider,
    context_limit: 128_000,
    max_output: 8_192,
    reads_images: false,
    thinks: false,
    tools: options.tools ?? true,
    thinking: null,
    thinking_levels: [],
    is_default: options.isDefault ?? false,
    overrides: options.overrides,
    pricing: options.pricing,
  };
}

const models = [
  model("m1", "GPT-4o", "p1", { isDefault: true }),
  model("m2", "No tools", "p1", { tools: false }),
  model("m3", "o3", "p1"),
  model("m-extra", "Haiku", "p2"),
  model("m4", "Claude Sonnet", "p2"),
];

function defaults(overrides: Partial<ModelSectionProps> = {}): ModelSectionProps {
  return {
    state: createModelSectionState(),
    providers,
    models,
    vendors,
    catalog: null,
    catalogLoadStatus: "ready",
    providersStatus: "ready",
    admin: true,
    busy: false,
    onCatalog: async () => true,
    onRefreshCatalog: async () => {},
    onRefreshProviders: async () => {},
    onNote: () => {},
    onConnect: async () => true,
    onProvider: async () => true,
    onProviderEdit: async () => true,
    onRefresh: async () => "endpoint" as const,
    onTest: async () => ({ ok: true, status: "ok", latency_ms: 1 }),
    onRemove: async () => true,
    onDefault: async () => true,
    onSet: async () => true,
    onReset: async () => true,
    onPreviewProvider: async () => {
      throw new Error("no preview");
    },
    ...overrides,
  };
}

function renderSection(overrides: Partial<ModelSectionProps> = {}) {
  const [busy, setBusy] = createSignal(overrides.busy ?? false);
  const props = defaults(overrides);
  const [entries, setModels] = createSignal(props.models);
  const settingsEscape = vi.fn();
  // The client installs one shortcut listener. This harness keeps that same
  // dispatch path so the picker's layer is tested against the Settings fallback.
  const onKeyDown = (event: KeyboardEvent) => {
    const press = shortcutFor(event);
    if (press?.id !== "escape" || event.defaultPrevented) return;
    if (!closeShortcutLayer()) settingsEscape();
    event.preventDefault();
  };
  document.addEventListener("keydown", onKeyDown);
  const view = render(() => {
    onCleanup(() => document.removeEventListener("keydown", onKeyDown));
    return (
      <>
        <ModelSection {...props} models={entries()} busy={busy()} />
        <button class="outside" type="button">
          Outside
        </button>
      </>
    );
  });
  return {
    ...view,
    setBusy,
    setModels,
    settingsEscape,
    escape: () => fireEvent.keyDown(document, { key: "Escape" }),
  };
}

type View = ReturnType<typeof renderSection>;

function expandFirstProvider(view: View) {
  const toggle = view.container.querySelector<HTMLButtonElement>("[data-provider-toggle]");
  if (!toggle) throw new Error("no Provider to expand");
  flush(() => fireEvent.click(toggle));
}

function configure(view: View, name: string, pricing = false): HTMLElement {
  expandFirstProvider(view);
  flush(() => fireEvent.click(view.getByRole("button", { name: `Configure ${name}` })));
  const dialog = document.querySelector<HTMLElement>(".model-config");
  if (!dialog) throw new Error("no configuration dialog");
  if (pricing)
    flush(() => fireEvent.click(within(dialog).getByRole("button", { name: "Pricing" })));
  return dialog;
}

function openPicker(view: View): HTMLButtonElement {
  const trigger = view.container.querySelector<HTMLButtonElement>(".model-default");
  if (!trigger) throw new Error("no default Model trigger");
  fireEvent.click(trigger);
  flush();
  return trigger;
}

function pickerOf(): HTMLElement {
  // The chooser is a portaled Combobox popover, so it lives beside the rendered
  // view rather than inside its container.
  const picker = document.querySelector<HTMLElement>(".combobox__popover");
  if (!picker) throw new Error("no Model picker");
  return picker;
}

function pickerSearch(): HTMLInputElement {
  const input = pickerOf().querySelector<HTMLInputElement>('input[role="combobox"]');
  if (!input) throw new Error("no picker search");
  return input;
}

function options(): HTMLButtonElement[] {
  return Array.from(pickerOf().querySelectorAll<HTMLButtonElement>('[role="option"]'));
}

function optionTexts(): string[] {
  return options().map((option) => option.textContent ?? "");
}

function option(label: string): HTMLButtonElement {
  const found = options().find((entry) => entry.textContent?.includes(label));
  if (!found) throw new Error(`no option ${label}`);
  return found;
}

function typeSearch(value: string) {
  fireEvent.input(pickerSearch(), { target: { value } });
  flush();
}

beforeEach(() => setLocale("en-US"));

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
  forgetShortcutLayers();
});

describe("the default Model card", () => {
  it("states the Space default, its thinking level, and opens its chooser", async () => {
    const view = renderSection({ defaultThinking: "low" });
    const card = view.container.querySelector(".model-default-card");
    expect(card?.textContent).toContain("Space default");
    expect(card?.textContent).toContain("GPT-4o");
    // The card names the vendor a reader recognizes, not only the Model id.
    expect(card?.textContent).toContain("OpenAI");
    expect(card?.textContent).toContain("Default thinking level: Low.");
    const trigger = openPicker(view);
    await waitFor(() => expect(document.activeElement).toBe(pickerSearch()));
    expect(trigger.getAttribute("aria-expanded")).toBe("true");
  });

  it("names the Provider beside a default Model that shares its label", async () => {
    const onDefault = vi.fn(async () => true);
    const view = renderSection({
      onDefault,
      models: [
        model("m1", "atlas", "p1", { display: "Atlas", isDefault: true }),
        model("m5", "atlas", "p2", { display: "Atlas" }),
        model("m3", "o3", "p1"),
      ],
    });
    const card = view.container.querySelector(".model-default-card");
    expect(card?.textContent).toContain("Atlas");
    expect(card?.textContent).toContain("OpenAI");
    openPicker(view);
    expect(view.queryByRole("combobox")).toBeNull();
    expect(
      within(document.body)
        .getByRole("menuitemradio", { name: /Atlas.*OpenAI/ })
        .getAttribute("aria-checked"),
    ).toBe("true");
    flush(() =>
      fireEvent.click(
        within(document.body).getByRole("menuitemradio", { name: /Atlas.*Anthropic/ }),
      ),
    );
    await waitFor(() => expect(onDefault).toHaveBeenCalledWith("m5"));
  });

  it("offers a first default only when a tool-capable chat Model is available", () => {
    const none = models.map((entry) => ({ ...entry, is_default: false }));
    const view = renderSection({ models: none });
    expect(view.getByText("Choose a default model")).toBeTruthy();
    cleanup();
    const unavailable = renderSection({
      models: [
        model("unusable", "No tools", "p1", { tools: false }),
        model("disabled", "Off", "p1", { overrides: { enabled: false } }),
        model("orphan", "Stale Provider", "missing"),
      ],
    });
    expect(unavailable.container.querySelector("button.model-default")).toBeNull();
    expect(unavailable.getByText("Enable a model that can call tools first.")).toBeTruthy();
  });

  it("leaves the only default static when all alternatives are disabled, voice, or personal", () => {
    vi.spyOn(api, "voiceConfig").mockResolvedValue({ available: false, auto: null, models: [] });
    const view = renderSection({
      providers: providers.map((p) => ({ ...p, enabled: p.id === "p1" })),
      models: [
        ...models.filter((entry) => entry.id !== "m3"),
        { ...model("m-voice", "Dictation", "p1"), speech: "transcribe" },
        {
          ...model("m-realtime", "Live voice", "p1"),
          realtime: "open_ai_realtime",
        },
        { ...model("m-private", "Personal", "p1"), scope: "personal" },
      ],
    });
    expect(view.container.querySelector(".model-default")?.textContent).toContain("GPT-4o");
    expect(view.container.querySelector("button.model-default")).toBeNull();
  });

  it("does not offer a chat configuration page for a realtime voice Model", () => {
    vi.spyOn(api, "voiceConfig").mockResolvedValue({ available: false, auto: null, models: [] });
    const view = renderSection({
      models: [
        ...models,
        {
          ...model("m-realtime", "Live voice", "p1"),
          realtime: "open_ai_realtime",
        },
      ],
    });
    expandFirstProvider(view);
    expect(view.queryByRole("button", { name: "Configure Live voice" })).toBeNull();
    expect(view.getByRole("button", { name: "Configure GPT-4o" })).toBeTruthy();
  });

  it("opens on search and filters Model and Provider names without case or outer space", async () => {
    const view = renderSection();
    openPicker(view);
    const searchBox = pickerSearch();
    await waitFor(() => expect(document.activeElement).toBe(searchBox));

    typeSearch("  gPt-4  ");
    expect(optionTexts().some((text) => text.includes("GPT-4o"))).toBe(true);
    expect(optionTexts().some((text) => text.includes("OpenAI"))).toBe(true);
    expect(optionTexts().some((text) => text.includes("o3"))).toBe(false);
    expect(optionTexts().some((text) => text.includes("Claude Sonnet"))).toBe(false);
    expect(optionTexts().some((text) => text.includes("api.anthropic.com"))).toBe(false);

    typeSearch("  cLaUdE ");
    expect(optionTexts().some((text) => text.includes("Claude Sonnet"))).toBe(true);
    expect(optionTexts().some((text) => text.includes("Anthropic"))).toBe(true);
    expect(optionTexts().some((text) => text.includes("GPT-4o"))).toBe(false);

    typeSearch("  oPeNaI ");
    expect(options()).toHaveLength(3);
    expect(optionTexts().some((text) => text.includes("Claude Sonnet"))).toBe(false);
    // A Model that cannot call tools stays visible but cannot be chosen.
    const noTools = options().find((entry) => entry.textContent?.includes("No tools"));
    expect(noTools?.disabled).toBe(true);
  });

  it("shows an empty state when no Model or Provider matches", () => {
    const onDefault = vi.fn(async () => true);
    const view = renderSection({ onDefault });
    openPicker(view);
    typeSearch("  missing  ");

    const picker = pickerOf();
    expect(picker.querySelector('[role="listbox"]')).toBeNull();
    expect(picker.querySelector(".empty-state__title")?.textContent).toContain("missing");
    expect(onDefault).not.toHaveBeenCalled();
  });

  it("moves only between enabled options and commits on Enter", async () => {
    const onDefault = vi.fn(async () => true);
    const view = renderSection({ onDefault });
    const trigger = openPicker(view);
    await waitFor(() => expect(document.activeElement).toBe(pickerSearch()));

    fireEvent.keyDown(pickerSearch(), { key: "ArrowDown" });
    flush();
    expect(pickerSearch().getAttribute("aria-activedescendant")).toBe(option("o3").id);
    expect(onDefault).not.toHaveBeenCalled();

    fireEvent.keyDown(pickerSearch(), { key: "Enter" });
    await waitFor(() => expect(onDefault).toHaveBeenCalledWith("m3"));
    expect(document.querySelector(".combobox__popover")).toBeNull();
    await waitFor(() =>
      expect(view.container.querySelector(".settings-models__note")?.textContent).toBe(
        "Default Model saved",
      ),
    );
    await waitFor(() => expect(document.activeElement).toBe(trigger));

    openPicker(view);
    await waitFor(() => expect(document.activeElement).toBe(pickerSearch()));
    // The chosen default starts highlighted; one step up lands on the last option.
    fireEvent.keyDown(pickerSearch(), { key: "End" });
    flush();
    expect(pickerSearch().getAttribute("aria-activedescendant")).toBe(option("Claude Sonnet").id);
    expect(onDefault).toHaveBeenCalledTimes(1);
    fireEvent.keyDown(pickerSearch(), { key: "Enter" });
    await waitFor(() => expect(onDefault).toHaveBeenCalledTimes(2));
    expect(onDefault).toHaveBeenLastCalledWith("m4");
  });

  it("commits the only search match on Enter from the search field", async () => {
    const onDefault = vi.fn(async () => true);
    const view = renderSection({ onDefault });
    openPicker(view);
    await waitFor(() => expect(document.activeElement).toBe(pickerSearch()));
    typeSearch("  OPENAI  o3  ");

    fireEvent.keyDown(pickerSearch(), { key: "Enter" });
    await waitFor(() => expect(onDefault).toHaveBeenCalledWith("m3"));
    expect(document.querySelector(".combobox__popover")).toBeNull();
  });

  it("closes on the first Escape, returns focus, and leaves the next Escape to Settings", async () => {
    const view = renderSection();
    const trigger = openPicker(view);
    await waitFor(() => expect(document.activeElement).toBe(pickerSearch()));

    view.escape();
    await waitFor(() => expect(document.querySelector(".combobox__popover")).toBeNull());
    await waitFor(() => expect(document.activeElement).toBe(trigger));
    expect(view.settingsEscape).not.toHaveBeenCalled();

    view.escape();
    expect(view.settingsEscape).toHaveBeenCalledOnce();
  });

  it("keeps the Model editor and its list open while a write is pending", async () => {
    const view = renderSection();
    flush(() => requestModelConfig("m3"));
    expect(document.querySelector(".model-config")).toBeTruthy();
    expect(view.container.querySelector(".provider-card")).toBeTruthy();
    flush(() => view.setBusy(true));
    flush(view.escape);
    expect(document.querySelector(".model-config")).toBeTruthy();
    expect(view.settingsEscape).not.toHaveBeenCalled();
    flush(() => view.setBusy(false));
    flush(view.escape);
    await waitFor(() => expect(document.querySelector(".model-config")).toBeNull());
    expect(view.settingsEscape).not.toHaveBeenCalled();
  });

  it("dismisses on an outside press and gives the keyboard back to the trigger", async () => {
    const view = renderSection();
    const trigger = openPicker(view);
    await waitFor(() => expect(document.activeElement).toBe(pickerSearch()));
    const outside = view.getByRole("button", { name: "Outside" });

    fireEvent.pointerDown(outside);
    await waitFor(() => expect(document.querySelector(".combobox__popover")).toBeNull());
    await waitFor(() => expect(document.activeElement).toBe(trigger));
  });

  it("waits for a busy trigger before restoring focus after a choice", async () => {
    const view = renderSection();
    const trigger = openPicker(view);
    await waitFor(() => expect(document.activeElement).toBe(pickerSearch()));
    fireEvent.keyDown(pickerSearch(), { key: "ArrowDown" });
    flush();
    fireEvent.keyDown(pickerSearch(), { key: "Enter" });
    flush();
    view.setBusy(true);

    await waitFor(() => expect(document.querySelector(".combobox__popover")).toBeNull());
    expect(trigger.disabled).toBe(true);
    expect(document.activeElement).not.toBe(trigger);

    view.setBusy(false);
    await waitFor(() => expect(document.activeElement).toBe(trigger));
  });

  it("fills the credit meter by the spent share and marks an exhausted grant", () => {
    const credit = (overrides: Partial<AccountCreditSummary> = {}): AccountCreditSummary => ({
      granted_micro_usd: 100_000_000,
      spent_micro_usd: 25_000_000,
      compute_spent_micro_usd: 0,
      model_spent_micro_usd: 25_000_000,
      remaining_micro_usd: 75_000_000,
      low_credit: false,
      exhausted: false,
      suspended: false,
      global_paused: false,
      ...overrides,
    });
    const view = renderSection({ deploymentCredit: credit() });
    const meter = view.container.querySelector<HTMLElement>(".model-credit__meter");
    if (!meter) throw new Error("no deployment credit meter");
    // The bar grows with spend: a quarter spent is a quarter filled.
    expect(meter.getAttribute("role")).toBe("progressbar");
    expect(meter.getAttribute("aria-label")).toBe("Account Credits");
    expect(meter.getAttribute("aria-valuemin")).toBe("0");
    expect(meter.getAttribute("aria-valuemax")).toBe("100000000");
    expect(meter.getAttribute("aria-valuenow")).toBe("25000000");
    expect(meter.getAttribute("aria-valuetext")).toBe(
      "25,000 credits spent of 100,000 credits granted",
    );
    expect(meter.className).not.toContain("meter--danger");
    expect(meter.querySelector<HTMLElement>(".meter__fill")?.style.width).toBe("25%");
    const line = view.container.querySelector(".model-credit__line");
    expect(line?.textContent).toContain("75,000 credits remaining");
    expect(line?.textContent).toContain("25,000 credits spent of 100,000 credits granted");

    cleanup();
    const exhausted = renderSection({
      deploymentCredit: credit({
        spent_micro_usd: 100_000_000,
        model_spent_micro_usd: 100_000_000,
        remaining_micro_usd: 0,
        exhausted: true,
      }),
    });
    const spent = exhausted.container.querySelector<HTMLElement>(".model-credit__meter");
    if (!spent) throw new Error("no exhausted credit meter");
    expect(spent.className).toContain("meter--danger");
    expect(spent.getAttribute("aria-valuenow")).toBe("100000000");
    expect(spent.querySelector<HTMLElement>(".meter__fill")?.style.width).toBe("100%");
  });

  it("shows a calm zero-grant state without a danger meter and notes Free Models when available", () => {
    const depProvider: Provider = {
      id: "dep-1",
      name: "Hosted",
      protocol: "openai_responses",
      base_url: "https://dep.example/v1",
      vendor: null,
      scope: "deployment",
    };
    const freeDepModel: Model = {
      id: "dm-free",
      name: "gpt-4o-mini",
      display_name: "GPT-4o mini",
      provider: "dep-1",
      context_limit: 128_000,
      max_output: 16_384,
      reads_images: false,
      thinks: false,
      tools: true,
      thinking: null,
      thinking_levels: [],
      is_default: true,
      scope: "deployment",
      pricing: { input: 0, output: 0 },
    };
    const view = renderSection({
      providers: [depProvider],
      models: [freeDepModel],
      deploymentCredit: {
        granted_micro_usd: 0,
        spent_micro_usd: 0,
        compute_spent_micro_usd: 0,
        model_spent_micro_usd: 0,
        remaining_micro_usd: 0,
        low_credit: false,
        exhausted: true,
        suspended: false,
        global_paused: false,
      },
    });
    expect(view.queryByRole("progressbar")).toBeNull();
    expect(view.getByText(/No Credits granted yet/)).toBeTruthy();
    expect(view.getByText("Free Models available")).toBeTruthy();

    cleanup();
    const exhaustedWithFree = renderSection({
      providers: [depProvider],
      models: [freeDepModel],
      deploymentCredit: {
        granted_micro_usd: 10_000_000,
        spent_micro_usd: 10_000_000,
        compute_spent_micro_usd: 0,
        model_spent_micro_usd: 10_000_000,
        remaining_micro_usd: 0,
        low_credit: false,
        exhausted: true,
        suspended: false,
        global_paused: false,
      },
    });
    expect(exhaustedWithFree.getByRole("progressbar")).toBeTruthy();
    expect(exhaustedWithFree.getByText("Exhausted")).toBeTruthy();
    expect(exhaustedWithFree.getByText("Free Deployment Models remain available.")).toBeTruthy();
  });

  it("offers the configured Operator credit link only while the balance needs attention", () => {
    const credit: AccountCreditSummary = {
      granted_micro_usd: 100_000_000,
      spent_micro_usd: 25_000_000,
      compute_spent_micro_usd: 0,
      model_spent_micro_usd: 25_000_000,
      remaining_micro_usd: 75_000_000,
      low_credit: false,
      exhausted: false,
      suspended: false,
      global_paused: false,
      billing_support_url: "https://example.com/credits",
    };
    const healthy = renderSection({ deploymentCredit: credit });
    expect(healthy.container.querySelector(".model-credit a")).toBeNull();
    cleanup();

    const low = renderSection({
      deploymentCredit: {
        ...credit,
        spent_micro_usd: 90_000_000,
        model_spent_micro_usd: 90_000_000,
        remaining_micro_usd: 10_000_000,
        low_credit: true,
      },
    });
    const link = low.container.querySelector<HTMLAnchorElement>(".model-credit a");
    expect(link?.textContent).toBe("Request more credits");
    expect(link?.getAttribute("href")).toBe("https://example.com/credits");
    expect(link?.getAttribute("target")).toBe("_blank");
    expect(link?.getAttribute("rel")).toBe("noopener noreferrer");
    cleanup();

    // Account credit belongs to the signed-in Member, so non-admin Members see
    // the support link when their own credit is low.
    const member = renderSection({
      admin: false,
      deploymentCredit: {
        ...credit,
        spent_micro_usd: 90_000_000,
        model_spent_micro_usd: 90_000_000,
        remaining_micro_usd: 10_000_000,
        low_credit: true,
      },
    });
    expect(member.container.querySelector(".model-credit a")?.textContent).toBe(
      "Request more credits",
    );
    cleanup();

    const unconfigured = renderSection({
      deploymentCredit: {
        ...credit,
        spent_micro_usd: 100_000_000,
        model_spent_micro_usd: 100_000_000,
        remaining_micro_usd: 0,
        exhausted: true,
        billing_support_url: undefined,
      },
    });
    expect(unconfigured.container.querySelector(".model-credit a")).toBeNull();
    cleanup();

    const paused = renderSection({
      deploymentCredit: {
        ...credit,
        exhausted: true,
        global_paused: true,
      },
    });
    expect(paused.container.querySelector(".model-credit a")?.textContent).toBe("Contact Operator");
  });
});

describe("connected Providers", () => {
  it("keeps two same-named Providers tellable apart and keeps their actions", () => {
    const production = (id: string, baseUrl: string): Provider => ({
      id,
      protocol: "chat_completions",
      base_url: baseUrl,
      vendor: null,
      name: "Production",
    });
    const view = renderSection({
      providers: [
        production("provider-1a2b", "https://user:secret@east.example/gateway?key=hidden"),
        production("provider-9c8d", "https://west.example/v1"),
      ],
      models: [],
    });
    const cards = [...view.container.querySelectorAll<HTMLElement>(".provider-card")];
    expect(cards.map((card) => card.querySelector(".provider-card__name")?.textContent)).toEqual([
      "Production · 1a2b",
      "Production · 9c8d",
    ]);
    expandFirstProvider(view);
    expect(view.container.innerHTML).not.toMatch(/secret@|key=hidden|\/gateway/);
    expect(view.getByText("east.example")).toBeTruthy();
    for (const card of cards) {
      expect(within(card).getByRole("button", { name: /^Provider actions for / })).toBeTruthy();
    }
  });

  it("keeps independent expansions across fresh Provider and Model snapshots", () => {
    const [snapshot, replace] = createSignal({ providers, models });
    const props = defaults();
    const view = render(() => (
      <ModelSection {...props} providers={snapshot().providers} models={snapshot().models} />
    ));
    const toggle = (id: string) => {
      const button = view.container.querySelector<HTMLButtonElement>(
        `[data-provider-toggle="${id}"]`,
      );
      if (!button) throw Error(`missing Provider ${id}`);
      flush(() => fireEvent.click(button));
    };
    expect(view.queryByText("o3")).toBeNull();
    expect(view.queryByText("Claude Sonnet")).toBeNull();
    expect(view.container.textContent).not.toMatch(/Configured|3 Models/);
    toggle("p1");
    toggle("p2");
    flush(() =>
      replace({
        providers: providers.map((p) => ({ ...p })),
        models: models.map((m) => ({ ...m })),
      }),
    );
    expect(view.getByText("o3")).toBeTruthy();
    expect(view.getByText("Claude Sonnet")).toBeTruthy();
    expect(view.queryByRole("button", { name: "Set as default" })).toBeNull();
    toggle("p1");
    expect(view.queryByText("o3")).toBeNull();
    expect(view.getByText("Claude Sonnet")).toBeTruthy();
  });

  it("disables a Provider from its actions but protects the Space default", async () => {
    const onProviderEdit = vi.fn(async () => true);
    const view = renderSection({ onProviderEdit });
    const cards = [...view.container.querySelectorAll<HTMLElement>(".provider-card")];
    const holdingDefault = cards[0];
    const free = cards[1];
    if (!holdingDefault || !free) throw new Error("no Provider cards");
    // OpenAI holds the Space default m1, so its disable item is unavailable and
    // says why before the reader presses it.
    fireEvent.click(
      within(holdingDefault).getByRole("button", { name: "Provider actions for OpenAI" }),
    );
    flush();
    const blocked = within(document.body).getByRole("menuitem", {
      name: "Disable (holds the default Model)",
    });
    expect((blocked as HTMLButtonElement).disabled).toBe(true);
    fireEvent.keyDown(document, { key: "Escape" });
    flush();

    fireEvent.click(within(free).getByRole("button", { name: "Provider actions for Anthropic" }));
    flush();
    fireEvent.click(within(document.body).getByRole("menuitem", { name: "Disable provider" }));
    await waitFor(() => expect(onProviderEdit).toHaveBeenCalledWith("p2", { enabled: false }));
  });

  it("renames a Provider without revealing or replacing its saved address", async () => {
    const onProviderEdit = vi.fn(async () => true);
    const view = renderSection({
      onProviderEdit,
      providers: providers.map((provider) =>
        provider.id === "p1"
          ? {
              ...provider,
              vendor: null,
              base_url: "https://user:private@east.example/v1?token=hidden",
            }
          : provider,
      ),
    });
    const card = view.container.querySelector<HTMLElement>(".provider-card");
    if (!card) throw new Error("no Provider card");
    fireEvent.click(within(card).getByRole("button", { name: /^Provider actions for / }));
    flush();
    fireEvent.click(within(document.body).getByRole("menuitem", { name: "Edit provider" }));
    flush();
    const url = card.querySelector<HTMLInputElement>('input[name="provider_base_url"]');
    expect(url?.value).toBe("");
    expect(url?.placeholder).toBe("Blank keeps saved address");
    expect(card.innerHTML).not.toMatch(/private@|token=hidden/);
    const input = card.querySelector<HTMLInputElement>('input[name="provider_name"]');
    if (!input) throw new Error("no name field");
    flush(() => fireEvent.input(input, { target: { value: "Production OpenAI" } }));
    flush(() => fireEvent.click(within(card).getByRole("button", { name: "Save" })));
    await waitFor(() =>
      expect(onProviderEdit).toHaveBeenCalledWith("p1", { name: "Production OpenAI" }),
    );
  });

  it("clears a custom Provider name with an empty save", async () => {
    const onProviderEdit = vi.fn(async () => true);
    const named = providers.map((provider) =>
      provider.id === "p2" ? { ...provider, name: "Production Claude" } : provider,
    );
    const view = renderSection({ providers: named, onProviderEdit });
    const cards = [...view.container.querySelectorAll<HTMLElement>(".provider-card")];
    const card = cards[1];
    if (!card) throw new Error("no Provider card");
    fireEvent.click(within(card).getByRole("button", { name: /^Provider actions for / }));
    flush();
    fireEvent.click(within(document.body).getByRole("menuitem", { name: "Edit provider" }));
    flush();
    const input = card.querySelector<HTMLInputElement>('input[name="provider_name"]');
    if (!input) throw new Error("no name field");
    flush(() => fireEvent.input(input, { target: { value: "" } }));
    flush(() => fireEvent.click(within(card).getByRole("button", { name: "Save" })));
    await waitFor(() => expect(onProviderEdit).toHaveBeenCalledWith("p2", { name: "" }));
  });

  it("shows catalog vendor names in the reader's language in the edit form picker", async () => {
    const zhVendors: CatalogVendor[] = [
      {
        id: "alibaba-cn",
        name: "Alibaba (China)",
        npm: "@alibaba-cn/ai",
        protocol: "chat_completions",
        selectable: true,
        api: null,
        env: [],
        doc: null,
        model_count: 1,
      },
      {
        id: "volcengine",
        name: "Volcengine Ark",
        npm: "@volcengine/ai",
        protocol: "chat_completions",
        selectable: true,
        api: null,
        env: [],
        doc: null,
        model_count: 1,
      },
      {
        id: "zhipuai",
        name: "Zhipu AI",
        npm: "@zhipuai/ai",
        protocol: "chat_completions",
        selectable: true,
        api: null,
        env: [],
        doc: null,
        model_count: 1,
      },
      {
        id: "acme",
        name: "Acme",
        npm: "@acme/ai",
        protocol: "chat_completions",
        selectable: true,
        api: null,
        env: [],
        doc: null,
        model_count: 1,
      },
    ];
    const custom: Provider = {
      id: "p3",
      protocol: "chat_completions",
      base_url: "https://gateway.example/v1",
      vendor: null,
    };
    const view = renderSection({ providers: [custom], vendors: zhVendors });
    const card = view.container.querySelector<HTMLElement>(".provider-card");
    if (!card) throw new Error("no custom Provider card");
    fireEvent.click(within(card).getByRole("button", { name: /^Provider actions for / }));
    flush();
    fireEvent.click(within(document.body).getByRole("menuitem", { name: "Edit provider" }));
    flush();
    flush(() => setLocale("zh-CN"));
    flush(() =>
      fireEvent.click(within(card).getByRole("button", { name: "模型信息提供方（可选）" })),
    );
    const labels = await waitFor(() => {
      const options = Array.from(
        document.querySelectorAll<HTMLButtonElement>('[role="option"]'),
      ).map((option) => option.querySelector(".combobox__option-label")?.textContent?.trim() ?? "");
      if (!options.includes("阿里云百炼")) throw new Error("missing Chinese vendor option");
      return options;
    });
    expect(labels).toEqual(expect.arrayContaining(["阿里云百炼", "火山方舟", "智谱", "Acme"]));
    expect(labels).not.toContain("Alibaba (China)");
    expect(labels).not.toContain("Volcengine Ark");
    expect(labels).not.toContain("Zhipu AI");
    fireEvent.keyDown(document, { key: "Escape" });
    flush();
    flush(() => setLocale("en-US"));
  });

  it("distinguishes a catalog gateway before testing or replacing its key", () => {
    const url = "https://gateway.example/v1";
    const view = renderSection({
      providers: [
        ...providers,
        { id: "p3", vendor: "openai", protocol: "openai_responses", base_url: url },
      ],
    });
    const gateway = view.container.querySelector<HTMLButtonElement>('[data-provider-toggle="p3"]');
    if (!gateway) throw new Error("missing gateway");
    flush(() => fireEvent.click(gateway));
    expect(view.getByText("gateway.example")).toBeTruthy();
    expect(view.queryByText("https://api.openai.com/v1")).toBeNull();
  });

  it("keeps the key inside the one edit form and saves only changed fields", async () => {
    const onProviderEdit = vi.fn(async () => true);
    const onTestProvider = vi.fn(async () => ({
      ok: true,
      status: "ok" as const,
      latency_ms: 8,
      models: ["fresh"],
    }));
    const view = renderSection({ onProviderEdit, onTestProvider });
    const cards = [...view.container.querySelectorAll<HTMLElement>(".provider-card")];
    const card = cards[1];
    if (!card) throw new Error("no Provider card");
    fireEvent.click(within(card).getByRole("button", { name: /^Provider actions for / }));
    flush();
    fireEvent.click(within(document.body).getByRole("menuitem", { name: "Edit provider" }));
    flush();
    // One form owns the name and the optional replacement key. A catalog
    // Provider has no address or protocol fields to edit.
    expect(card.querySelector('input[name="provider_name"]')).not.toBeNull();
    expect(card.querySelector('input[name="replace_api_key"]')).not.toBeNull();
    expect(card.querySelector('input[name="provider_base_url"]')).toBeNull();
    expect(card.textContent).toContain("api.anthropic.com");
    const input = card.querySelector<HTMLInputElement>('input[name="provider_name"]');
    if (!input) throw new Error("no name field");
    flush(() => fireEvent.input(input, { target: { value: "Renamed" } }));
    const key = card.querySelector<HTMLInputElement>('input[name="replace_api_key"]');
    if (!key) throw new Error("no replacement key field");
    flush(() => fireEvent.input(key, { target: { value: "sk-new" } }));
    flush(() => fireEvent.click(within(card).getByRole("button", { name: "Test connection" })));
    await waitFor(() =>
      expect(onTestProvider).toHaveBeenCalledWith({
        provider: "p2",
        apiKey: "sk-new",
      }),
    );
    flush(() => fireEvent.click(within(card).getByRole("button", { name: "Save" })));
    await waitFor(() =>
      expect(onProviderEdit).toHaveBeenCalledWith("p2", {
        name: "Renamed",
        api_key: "sk-new",
      }),
    );
    expect(onTestProvider).toHaveBeenCalledOnce();
  });

  it("adopting a suggested address starts from the saved Provider instead of a blank form", async () => {
    const custom: Provider = {
      id: "p3",
      protocol: "chat_completions",
      base_url: "https://api.example.com/chat",
      vendor: null,
      name: "Custom",
    };
    const onProviderEdit = vi.fn(async () => true);
    const onTest = vi.fn(async () => ({
      ok: false,
      status: "missing_v1" as const,
      latency_ms: 12,
      suggested_base_url: "https://api.example.com/v1",
      message: "the endpoint lists its Models under /v1",
    }));
    const view = renderSection({
      providers: [...providers, custom],
      onProviderEdit,
      onTest,
    });
    const cards = [...view.container.querySelectorAll<HTMLElement>(".provider-card")];
    const card = cards[2];
    if (!card) throw new Error("no custom Provider card");
    fireEvent.click(within(card).getByRole("button", { name: /^Provider actions for / }));
    flush();
    fireEvent.click(within(document.body).getByRole("menuitem", { name: "Test connection" }));
    await waitFor(() =>
      expect(
        within(card).getByRole("button", { name: "Use https://api.example.com/v1" }),
      ).toBeTruthy(),
    );
    fireEvent.click(within(card).getByRole("button", { name: "Use https://api.example.com/v1" }));
    flush();

    // Adopting the suggestion opens a fully initialized form: the saved name
    // stays, the protocol stays, and only the address is the new value.
    const name = card.querySelector<HTMLInputElement>('input[name="provider_name"]');
    const address = card.querySelector<HTMLInputElement>('input[name="provider_base_url"]');
    expect(name?.value).toBe("Custom");
    expect(address?.value).toBe("https://api.example.com/v1");
    flush(() => fireEvent.click(within(card).getByRole("button", { name: "Save" })));
    await waitFor(() =>
      expect(onProviderEdit).toHaveBeenCalledWith("p3", {
        base_url: "https://api.example.com/v1",
      }),
    );
  });

  it("adopting a suggested address while already editing keeps other unsaved fields", async () => {
    const custom: Provider = {
      id: "p3",
      protocol: "chat_completions",
      base_url: "https://api.example.com/chat",
      vendor: null,
      name: "Custom",
    };
    const onProviderEdit = vi.fn(async () => true);
    const onTestProvider = vi.fn(async () => ({
      ok: false,
      status: "missing_v1" as const,
      latency_ms: 12,
      suggested_base_url: "https://api.example.com/v1",
      message: "the endpoint lists its Models under /v1",
    }));
    const view = renderSection({
      providers: [...providers, custom],
      onProviderEdit,
      onTestProvider,
    });
    const cards = [...view.container.querySelectorAll<HTMLElement>(".provider-card")];
    const card = cards[2];
    if (!card) throw new Error("no custom Provider card");
    fireEvent.click(within(card).getByRole("button", { name: /^Provider actions for / }));
    flush();
    fireEvent.click(within(document.body).getByRole("menuitem", { name: "Edit provider" }));
    flush();
    const name = card.querySelector<HTMLInputElement>('input[name="provider_name"]');
    const key = card.querySelector<HTMLInputElement>('input[name="replace_api_key"]');
    if (!name || !key) throw new Error("missing edit inputs");
    flush(() => {
      fireEvent.input(name, { target: { value: "Renamed" } });
      fireEvent.input(key, { target: { value: "sk-new-secret" } });
    });
    flush(() => fireEvent.click(within(card).getByRole("button", { name: "Test connection" })));
    await waitFor(() =>
      expect(
        within(card).getByRole("button", { name: "Use https://api.example.com/v1" }),
      ).toBeTruthy(),
    );
    flush(() =>
      fireEvent.click(within(card).getByRole("button", { name: "Use https://api.example.com/v1" })),
    );

    expect(name.value).toBe("Renamed");
    expect(key.value).toBe("sk-new-secret");
    const address = card.querySelector<HTMLInputElement>('input[name="provider_base_url"]');
    expect(address?.value).toBe("https://api.example.com/v1");
    flush(() => fireEvent.click(within(card).getByRole("button", { name: "Save" })));
    await waitFor(() =>
      expect(onProviderEdit).toHaveBeenCalledWith("p3", {
        name: "Renamed",
        base_url: "https://api.example.com/v1",
        api_key: "sk-new-secret",
      }),
    );
  });

  it("hides the suggested address button on a catalog Provider whose URL is not editable", async () => {
    const onTest = vi.fn(async () => ({
      ok: false,
      status: "missing_v1" as const,
      latency_ms: 12,
      suggested_base_url: "https://api.openai.com/v1",
      message: "the endpoint lists its Models under /v1",
    }));
    const view = renderSection({ onTest });
    const card = view.container.querySelector<HTMLElement>(".provider-card");
    if (!card) throw new Error("no catalog Provider card");
    fireEvent.click(within(card).getByRole("button", { name: /^Provider actions for / }));
    flush();
    fireEvent.click(within(document.body).getByRole("menuitem", { name: "Test connection" }));
    await waitFor(() => expect(within(card).getByRole("status")).toBeTruthy());
    expect(within(card).queryByRole("button", { name: /Use https:\/\// })).toBeNull();
  });

  it("tests a changed saved Provider without sending an empty key", async () => {
    const custom: Provider = {
      id: "p3",
      protocol: "chat_completions",
      base_url: "https://api.example.com/v1",
      vendor: null,
    };
    const onTestProvider = vi.fn(async () => ({
      ok: true,
      status: "ok" as const,
      latency_ms: 8,
    }));
    const view = renderSection({
      providers: [...providers, custom],
      onTestProvider,
    });
    const cards = [...view.container.querySelectorAll<HTMLElement>(".provider-card")];
    const card = cards[2];
    if (!card) throw new Error("no custom Provider card");
    fireEvent.click(within(card).getByRole("button", { name: /^Provider actions for / }));
    flush();
    fireEvent.click(within(document.body).getByRole("menuitem", { name: "Edit provider" }));
    flush();
    const address = card.querySelector<HTMLInputElement>('input[name="provider_base_url"]');
    if (!address) throw new Error("no base URL field");
    flush(() => fireEvent.input(address, { target: { value: "https://new.example.com/v1" } }));
    flush(() => fireEvent.click(within(card).getByRole("button", { name: "Test connection" })));
    await waitFor(() =>
      expect(onTestProvider).toHaveBeenCalledWith({
        provider: "p3",
        baseUrl: "https://new.example.com/v1",
      }),
    );
  });

  it("tests a Provider from its actions and reports the probe", async () => {
    const onTest = vi.fn(async () => ({
      ok: true,
      status: "ok" as const,
      latency_ms: 210,
      model_count: 14,
    }));
    const view = renderSection({ onTest });
    const card = view.container.querySelector<HTMLElement>(".provider-card");
    if (!card) throw new Error("no Provider card");
    fireEvent.click(within(card).getByRole("button", { name: /^Provider actions for / }));
    flush();
    fireEvent.click(within(document.body).getByRole("menuitem", { name: "Test connection" }));
    await waitFor(() => expect(onTest).toHaveBeenCalledWith("p1"));
    await waitFor(() => expect(card.textContent).toContain("Connection OK · 210ms · 14 models"));
  });

  it("excludes a disabled Hosted Provider from defaults and keeps it read only", () => {
    const hosted: Provider = {
      id: "d1",
      protocol: "openai_responses",
      base_url: "https://host.test/v1",
      vendor: null,
      scope: "deployment",
      enabled: false,
    };
    const hostedModel: Model = model("dm", "Hosted One", "d1");
    const view = renderSection({
      providers: [...providers, hosted],
      models: [...models, hostedModel],
    });
    const button = view.container.querySelector<HTMLButtonElement>('[data-provider-toggle="d1"]');
    if (!button) throw new Error("no hosted Provider");
    flush(() => fireEvent.click(button));
    const hostedCard = button.closest<HTMLElement>(".provider-card");
    if (!hostedCard) throw Error("missing hosted Provider");
    expect(within(hostedCard).getByText("Hosted One")).toBeTruthy();
    expect(within(hostedCard).queryByRole("switch")).toBeNull();
    expect(hostedCard.querySelector("[data-model-configure]")).toBeNull();
    openPicker(view);
    expect(optionTexts().some((text) => text.includes("Hosted One"))).toBe(false);
  });

  it("opens the Model editor and saves only the changed field", async () => {
    const onSet = vi.fn(async () => true).mockResolvedValueOnce(false);
    const onReset = vi.fn(async () => true);
    const view = renderSection({ onSet, onReset });
    const dialog = configure(view, "GPT-4o");
    expect(dialog.textContent).toContain("Specs");
    expect(dialog.textContent).toContain("Thinking level");
    // A value the Admin did not touch keeps inheriting.
    const context = dialog.querySelector<HTMLInputElement>('input[name="model_context_limit"]');
    if (!context) throw new Error("no context input");
    context.focus();
    flush(() => fireEvent.input(context, { target: { value: "200000" } }));
    expect(document.activeElement).toBe(context);
    const save = within(dialog).getByRole("button", { name: "Save" }) as HTMLButtonElement;
    expect(save.disabled).toBe(false);
    flush(() => fireEvent.click(save));
    await waitFor(() =>
      expect(within(dialog).getByRole("alert").textContent).toContain("Could not save"),
    );
    expect(context.value).toBe("200000");
    flush(() => fireEvent.click(save));
    await waitFor(() => expect(dialog.isConnected).toBe(false));
    expect(onSet).toHaveBeenCalledTimes(2);
    await waitFor(() => expect(onSet).toHaveBeenCalledWith("m1", { context_limit: 200_000 }));
    expect(onReset).not.toHaveBeenCalled();
  });

  it("undoes one field of a full restore without undoing the other fields", async () => {
    const onSet = vi.fn(async () => true);
    const onReset = vi.fn(async () => true);
    const customised = models.map((entry) =>
      entry.id === "m3"
        ? model("m3", "o3", "p1", { overrides: { context_limit: 64_000, max_output: 16_000 } })
        : entry,
    );
    const view = renderSection({ models: customised, onSet, onReset });
    const dialog = configure(view, "o3");
    const click = (name: string) =>
      flush(() => fireEvent.click(within(dialog).getByRole("button", { name })));
    click("Restore all");
    click("Reset Max output for o3");
    expect(dialog.querySelector<HTMLInputElement>("#model-max-output")?.disabled).toBe(false);
    expect(dialog.querySelector<HTMLInputElement>("#model-context-limit")?.disabled).toBe(true);
    flush(() => fireEvent.click(within(dialog).getByRole("button", { name: "Save" })));
    await waitFor(() => expect(onReset).toHaveBeenCalledWith("m3", ["context_limit"]));
    expect(onSet).not.toHaveBeenCalled();
  });
});

describe("Model configuration return focus", () => {
  it("returns to the same gear across locale and selector-sensitive ids", async () => {
    setLocale("zh-CN");
    const specialId = 'm3 "o3" ]\n[1]\\';
    const view = renderSection({ models: [model(specialId, "o3", "p1")] });
    flush(() => requestModelConfig(specialId));
    await waitFor(() => expect(document.querySelector(".model-config")).toBeTruthy());
    flush(view.escape);
    await waitFor(() => expect(document.querySelector(".model-config")).toBeNull());
    const restored = view.container.querySelector<HTMLButtonElement>("[data-model-configure]");
    expect(restored?.dataset.modelConfigure).toBe(specialId);
    await waitFor(() => expect(document.activeElement).toBe(restored));
  });
});

describe("Model pricing", () => {
  it("closes a draft if its Model is replaced by a same-named entry", () => {
    const onSet = vi.fn(async () => true);
    const view = renderSection({ onSet });
    const dialog = configure(view, "o3", true);
    const rate = dialog.querySelector<HTMLInputElement>("#model-pricing-input");
    if (!rate) throw new Error("missing input rate");
    flush(() => fireEvent.input(rate, { target: { value: "1.5" } }));
    flush(() =>
      view.setModels(
        models.map((entry) => (entry.id === "m3" ? { ...entry, id: "replacement" } : entry)),
      ),
    );
    expect(dialog.isConnected).toBe(false);
    expect(onSet).not.toHaveBeenCalled();
  });

  it("keeps an invalid price across tabs and never writes or drops it without asking", async () => {
    const onSet = vi.fn(async () => true);
    const onReset = vi.fn(async () => true);
    const view = renderSection({ onSet, onReset });
    const dialog = configure(view, "o3", true);
    const input = () => dialog.querySelector<HTMLInputElement>('[name="model_pricing_input"]');
    const click = (name: string) =>
      flush(() => fireEvent.click(within(dialog).getByRole("button", { name })));
    const field = input();
    if (!field) throw new Error("missing input rate");
    field.focus();
    flush(() => fireEvent.input(field, { target: { value: "-" } }));
    expect(document.activeElement).toBe(field);
    flush(() => fireEvent.input(field, { target: { value: "-3" } }));
    expect(input()?.getAttribute("aria-invalid")).toBe("true");
    click("Specs & capabilities");
    expect(input()).toBeNull();
    click("Save");
    await waitFor(() => expect(document.activeElement).toBe(input()));
    expect(input()?.value).toBe("-3");
    flush(view.escape);
    const page = within(document.body);
    flush(() => fireEvent.click(page.getByRole("button", { name: "Keep editing" })));
    expect(input()?.value).toBe("-3");
    click("Cancel");
    flush(() => fireEvent.click(page.getByRole("button", { name: "Discard changes" })));
    await waitFor(() => expect(document.querySelector(".model-config")).toBeNull());
    expect(onSet).not.toHaveBeenCalled();
    expect(onReset).not.toHaveBeenCalled();
  });

  it("stages a full restore, lets the reader undo it, and locks the draft during writes", async () => {
    const onReset = vi.fn(async () => true);
    const view = renderSection({
      models: [model("m3", "o3", "p1", { overrides: { context_limit: 128000 } })],
      onReset,
    });
    const dialog = configure(view, "o3");
    const click = (name: string) =>
      flush(() => fireEvent.click(within(dialog).getByRole("button", { name })));
    click("Restore all");
    const context = () => dialog.querySelector<HTMLInputElement>("#model-context-limit");
    expect(context()?.disabled).toBe(true);
    expect(onReset).not.toHaveBeenCalled();
    click("Undo restore");
    expect(context()?.disabled).toBe(false);
    click("Restore all");
    flush(() => view.setBusy(true));
    flush(view.escape);
    expect(document.querySelector(".model-config__confirm")).toBeNull();
    expect(dialog.isConnected).toBe(true);
    flush(() => view.setBusy(false));
    click("Save");
    await waitFor(() => expect(onReset).toHaveBeenCalledWith("m3", []));
  });

  it("keeps the inherited price when both rates are cleared and no override existed", () => {
    const view = renderSection({
      models: [model("m3", "o3", "p1", { pricing: { input: 1_000_000, output: 2_000_000 } })],
    });
    const dialog = configure(view, "o3", true);
    for (const id of ["model-pricing-input", "model-pricing-output"]) {
      const input = dialog.querySelector<HTMLInputElement>(`#${id}`);
      if (!input) throw new Error(`missing ${id}`);
      flush(() => fireEvent.input(input, { target: { value: "" } }));
    }
    expect(dialog.textContent).toContain("Leave blank to keep the Model's own price.");
    expect(within(dialog).getByRole<HTMLButtonElement>("button", { name: "Save" }).disabled).toBe(
      true,
    );
  });

  it("does not state an override for a free Model the Admin left alone", async () => {
    const onSet = vi.fn(async () => true);
    const onReset = vi.fn(async () => true);
    const priced = models.map((entry) =>
      entry.id === "m3" ? model("m3", "o3", "p1", { pricing: { input: 0, output: 0 } }) : entry,
    );
    const view = renderSection({ models: priced, onSet, onReset });
    const dialog = configure(view, "o3", true);
    const save = within(dialog).getByRole("button", { name: "Save" }) as HTMLButtonElement;
    expect(save.disabled).toBe(true);
    flush(() => fireEvent.click(within(dialog).getByRole("button", { name: "Cancel" })));
    await waitFor(() => expect(document.querySelector(".model-config")).toBeNull());
    expect(onSet).not.toHaveBeenCalled();
    expect(onReset).not.toHaveBeenCalled();
  });

  it("states an explicit zero cache rate the Admin typed", async () => {
    const onSet = vi.fn(async () => true);
    const priced = models.map((entry) =>
      entry.id === "m3"
        ? model("m3", "o3", "p1", { pricing: { input: 3_000_000, output: 15_000_000 } })
        : entry,
    );
    const view = renderSection({ models: priced, onSet });
    const dialog = configure(view, "o3", true);
    flush(() => fireEvent.click(within(dialog).getByRole("button", { name: "Cache pricing" })));
    const cacheRead = dialog.querySelector<HTMLInputElement>(
      'input[name="model_pricing_cache_read"]',
    );
    if (!cacheRead) throw new Error("no cache rate");
    flush(() => fireEvent.input(cacheRead, { target: { value: "0" } }));
    flush(() => fireEvent.click(within(dialog).getByRole("button", { name: "Save" })));
    await waitFor(() => expect(onSet).toHaveBeenCalled());
    const overrides = (onSet.mock.calls[0] as unknown as [string, ModelOverrides])[1];
    expect(overrides.pricing).toMatchObject({ input: 3_000_000, cache_read: 0 });
  });

  it("keeps a price schedule's reasoning and long-context tiers", async () => {
    const onSet = vi.fn(async () => true);
    const priced = models.map((entry) =>
      entry.id === "m3"
        ? model("m3", "o3", "p1", {
            pricing: {
              input: 3_000_000,
              output: 15_000_000,
              reasoning: 5_000_000,
              context_over_200k: { input: 6_000_000, output: 30_000_000 },
            },
          })
        : entry,
    );
    const view = renderSection({ models: priced, onSet });
    const dialog = configure(view, "o3", true);
    const rate = dialog.querySelector<HTMLInputElement>('input[name="model_pricing_input"]');
    if (!rate) throw new Error("no input rate");
    flush(() => fireEvent.input(rate, { target: { value: "4" } }));
    flush(() => fireEvent.click(within(dialog).getByRole("button", { name: "Save" })));
    await waitFor(() => expect(onSet).toHaveBeenCalled());
    const overrides = (onSet.mock.calls[0] as unknown as [string, ModelOverrides])[1];
    expect(overrides.pricing).toMatchObject({
      input: 4_000_000,
      output: 15_000_000,
      reasoning: 5_000_000,
      context_over_200k: { input: 6_000_000, output: 30_000_000 },
    });
  });
});

describe("adding a Provider", () => {
  it("opens the add form only when asked and returns to the action on Cancel", async () => {
    const view = renderSection();
    // The everyday list states what is connected; the form is not sitting open
    // under it, and no directory competes with the cards.
    expect(view.container.querySelector(".provider-connect")).toBeNull();
    expect(view.container.querySelector(".provider-catalog")).toBeNull();

    fireEvent.click(view.getByRole("button", { name: "Add Provider" }));
    flush();
    const dialog = within(document.body).getByRole("dialog", { name: "Add Provider" });
    expect(dialog.querySelector('input[name="vendor_search"]')).toBeTruthy();
    expect(within(dialog).getByRole("button", { name: "Custom endpoint" })).toBeTruthy();
    await waitFor(() => expect(dialog.contains(document.activeElement)).toBe(true));
    flush(view.escape);
    expect(within(document.body).queryByRole("dialog", { name: "Add Provider" })).toBeNull();
    // Cancel returns the reader to the action that opened the form.
    await waitFor(() =>
      expect(document.activeElement).toBe(view.getByRole("button", { name: "Add Provider" })),
    );
  });

  it("offers the first connect before anything is configured", () => {
    const view = renderSection({ providers: [], providersStatus: "ready" });
    expect(view.queryByRole("button", { name: "Add Provider" })).toBeNull();
    expect(view.container.querySelector(".model-default")).toBeNull();
    expect(view.container.querySelector(".provider-connect")).not.toBeNull();
  });

  it("never claims a default when the connect kept the existing one", async () => {
    const openai = vendors.find((entry) => entry.id === "openai");
    if (!openai) throw new Error("no OpenAI vendor");
    const onConnect = vi.fn(async () => true);
    const props = defaults({
      vendors,
      providers: providers.slice(1),
      onConnect,
      lastProviderDefault: null,
    });
    const view = renderSection(props);
    flush(() => fireEvent.click(view.getByRole("button", { name: "Add Provider" })));
    const dialog = within(document.body).getByRole("dialog", { name: "Add Provider" });
    flush(() => fireEvent.click(within(dialog).getByRole("button", { name: "OpenAI" })));
    const key = dialog.querySelector<HTMLInputElement>('[name="api_key"]');
    if (!key) throw new Error("no API key field");
    flush(() => fireEvent.input(key, { target: { value: "sk-test" } }));
    flush(() => fireEvent.click(within(dialog).getByRole("button", { name: "Connect Provider" })));
    await waitFor(() =>
      expect(view.container.querySelector(".settings-models__note")?.textContent).toBe(
        "Provider added.",
      ),
    );
  });

  it("names the vendor and Model a connect made the default", async () => {
    const acme: CatalogVendor = {
      id: "acme",
      name: "Acme",
      npm: "@acme/ai",
      protocol: "chat_completions",
      selectable: true,
      api: "https://api.acme.test/v1",
      env: [],
      doc: null,
      model_count: 1,
    };
    const [currentProviders, setCurrentProviders] = createSignal(providers);
    const [currentModels, setCurrentModels] = createSignal(models);
    const [currentDefault, setCurrentDefault] = createSignal<string | null>(null);
    const onConnect = vi.fn(async () => {
      setCurrentProviders((known) => [
        ...known,
        {
          id: "p3",
          protocol: "chat_completions",
          base_url: "https://api.acme.test/v1",
          vendor: "acme",
        },
      ]);
      setCurrentModels((known) => [
        ...known.map((entry) => ({ ...entry, is_default: false })),
        model("m5", "Acme Chat", "p3", { isDefault: true }),
      ]);
      setCurrentDefault("Acme Chat");
      return true;
    });
    const props = defaults({ vendors: [...vendors, acme], onConnect });
    const view = render(() => (
      <ModelSection
        {...props}
        providers={currentProviders()}
        models={currentModels()}
        lastProviderDefault={currentDefault()}
        lastProviderId="p3"
      />
    ));
    flush(() => fireEvent.click(view.getByRole("button", { name: "Add Provider" })));
    const dialog = within(document.body).getByRole("dialog", { name: "Add Provider" });
    flush(() => fireEvent.click(within(dialog).getByRole("button", { name: /Acme/ })));
    const key = dialog.querySelector<HTMLInputElement>('[name="api_key"]');
    if (!key) throw new Error("no API key field");
    flush(() => fireEvent.input(key, { target: { value: "sk-test" } }));
    flush(() => fireEvent.click(within(dialog).getByRole("button", { name: "Connect Provider" })));
    await waitFor(() =>
      expect(view.container.querySelector(".settings-models__note")?.textContent).toBe(
        "Provider added. Default Model: Acme · Acme Chat",
      ),
    );
    await waitFor(() =>
      expect(document.activeElement?.getAttribute("data-provider-toggle")).toBe("p3"),
    );
    expect(document.activeElement?.getAttribute("aria-expanded")).toBe("true");
  });
});

describe("ModelSection read states", () => {
  it("does not present an unread Provider list as ready-empty", () => {
    const loading = renderSection({ providers: [], providersStatus: "loading" });
    expect(loading.container.querySelector(".rows__empty")?.textContent).toContain("Loading");
    expect(loading.container.querySelector(".provider-connect")).toBeNull();
    cleanup();
    const ready = renderSection({ providers: [], providersStatus: "ready", admin: false });
    expect(ready.getByText("No Provider yet")).toBeTruthy();
    expect(ready.container.querySelector(".provider-connect")).toBeNull();
  });

  it("keeps known Providers on a failed read and retries that read", async () => {
    const onRefreshProviders = vi.fn(async () => {});
    const view = renderSection({ providersStatus: "error", onRefreshProviders });

    const cards = view.container.querySelector(".provider-cards");
    expect(cards?.textContent).toContain("OpenAI");
    expect(view.getByText("This could not be read.")).toBeTruthy();
    fireEvent.click(view.getByRole("button", { name: "Try again" }));
    await waitFor(() => expect(onRefreshProviders).toHaveBeenCalledOnce());
  });

  it("offers a catalog read retry without refreshing the remote catalog", async () => {
    const onRefreshCatalog = vi.fn(async () => {});
    const onCatalog = vi.fn(async () => true);
    const view = renderSection({
      catalog: null,
      catalogLoadStatus: "error",
      onRefreshCatalog,
      onCatalog,
    });
    // The catalog stays readable in the everyday view; only its refresh is a
    // deliberate action inside the disclosure.
    const toggle = view.container.querySelector<HTMLElement>(".model-catalog__toggle");
    if (!toggle) throw new Error("no Model catalog toggle");
    fireEvent.click(toggle);
    flush();

    fireEvent.click(view.getByRole("button", { name: "Try again" }));
    await waitFor(() => expect(onRefreshCatalog).toHaveBeenCalledOnce());
    expect(onCatalog).not.toHaveBeenCalled();
  });

  it("keeps catalog information readable to a reader who cannot add Providers", () => {
    const view = renderSection({
      admin: false,
      catalog: {
        source: "https://catalog.example/v1.json",
        builtin: false,
        etag: null,
        fetched_at: 1_700_000_000,
        checked_at: 1_700_000_100,
        age_seconds: 60,
        stale: false,
        provider_count: 2,
        model_count: 4,
        cache_path: "/tmp/catalog.json",
      },
    });
    expect(view.queryByRole("button", { name: "Add Provider" })).toBeNull();
    const toggle = view.container.querySelector<HTMLElement>(".model-catalog__toggle");
    if (!toggle) throw new Error("no Model catalog toggle");
    fireEvent.click(toggle);
    flush();
    expect(view.baseElement.textContent).toContain("https://catalog.example/v1.json");
    expect(view.queryByRole("button", { name: "Refresh catalog" })).toBeNull();
  });

  it("opens fallback model config from the info note, keeps auto max output unset, and fills from catalog search", async () => {
    const customProvider: Provider = {
      id: "p-custom",
      protocol: "openai_responses",
      base_url: "http://127.0.0.1:17840/v1",
      vendor: null,
    };
    const aliasModel: Model = {
      ...model("m-alias", "my-deepseek", "p-custom", { isDefault: true }),
      source: { kind: "fallback" },
      metadata_unavailable: true,
      field_sources: {
        context_limit: "fallback",
        max_output: "fallback",
        reads_images: "fallback",
        tools: "fallback",
        thinking: "fallback",
        pricing: "unpriced",
      },
    };
    const onSet = vi.fn(async () => true);
    const onSearchCatalog = vi.fn(async () => [
      {
        id: "deepseek-v4.1-flash",
        display_name: "DeepSeek V4.1 Flash",
        vendor: "deepseek",
        context_limit: 1_000_000,
        max_output: 384_000,
        reads_images: true,
        tools: true,
        thinking: {
          levels: [
            { level: "off" as const, api: null },
            { level: "low" as const, api: "low" },
            { level: "high" as const, api: "high" },
          ],
        },
      },
      {
        id: "sparse-model",
        display_name: "Sparse Model",
        vendor: "sparse",
        context_limit: 200_000,
        max_output: null,
        reads_images: false,
        tools: true,
        thinking: null,
      },
    ]);
    const view = renderSection({
      providers: [customProvider],
      models: [aliasModel],
      onSet,
      onSearchCatalog,
    });
    const card = view.container.querySelector<HTMLElement>(".provider-card");
    if (!card) throw new Error("expected Provider card");
    expandFirstProvider(view);
    const infoBtn = view.container.querySelector<HTMLButtonElement>(".model-note--action");
    if (!infoBtn) throw new Error("expected clickable metadata fallback info button");
    flush(() => fireEvent.click(infoBtn));

    const maxOutInput = view.baseElement.querySelector<HTMLInputElement>("#model-max-output");
    if (!maxOutInput) throw new Error("expected max output input");
    expect(maxOutInput.value).toBe("");

    // Toggling reads_images without touching max_output never writes a fabricated 8192 cap.
    const visionBox = view.baseElement.querySelector<HTMLInputElement>(
      '[name="model_reads_images"]',
    );
    if (!visionBox) throw new Error("expected reads_images checkbox");
    flush(() => fireEvent.click(visionBox));
    const editor = () => within(document.body).getByRole("dialog");
    flush(() => fireEvent.click(within(editor()).getByRole("button", { name: "Save" })));
    await waitFor(() => expect(onSet).toHaveBeenCalledOnce());
    expect(onSet).toHaveBeenCalledWith("m-alias", { reads_images: true });

    // Reopen via requestModelConfig deep-link and fill specs from catalog search.
    onSet.mockClear();
    flush(() => requestModelConfig("m-alias"));
    await waitFor(() => expect(view.baseElement.querySelector(".model-config")).toBeTruthy());

    const catalogTrigger = within(editor()).getByRole("button", {
      name: "Fill specs from catalog",
    });
    flush(() => fireEvent.click(catalogTrigger));
    await waitFor(() => expect(onSearchCatalog).toHaveBeenCalled());
    const firstOption = await waitFor(() => {
      const found = view.baseElement.querySelectorAll<HTMLButtonElement>('[role="option"]');
      expect(found.length).toBeGreaterThanOrEqual(2);
      const first = found[0];
      if (!first) throw new Error("expected first catalog option");
      return first;
    });
    // Pick the first hit, then switch to a hit with null max_output to confirm
    // stale limits reset rather than leaking across selections, then pick hit 1.
    flush(() => fireEvent.click(firstOption));
    expect(view.baseElement.querySelector<HTMLInputElement>("#model-max-output")?.value).toBe(
      "384000",
    );
    flush(() => fireEvent.click(catalogTrigger));
    const sparseOption = await waitFor(() => {
      const found = view.baseElement.querySelectorAll<HTMLButtonElement>('[role="option"]');
      expect(found.length).toBeGreaterThanOrEqual(2);
      const second = found[1];
      if (!second) throw new Error("expected second catalog option");
      return second;
    });
    flush(() => fireEvent.click(sparseOption));
    expect(view.baseElement.querySelector<HTMLInputElement>("#model-max-output")?.value).toBe("");

    flush(() => fireEvent.click(catalogTrigger));
    const deepseekOption = await waitFor(() => {
      const found = view.baseElement.querySelectorAll<HTMLButtonElement>('[role="option"]');
      expect(found.length).toBeGreaterThanOrEqual(1);
      const first = found[0];
      if (!first) throw new Error("expected deepseek catalog option");
      return first;
    });
    flush(() => fireEvent.click(deepseekOption));

    flush(() => fireEvent.click(within(editor()).getByRole("button", { name: "Save" })));
    await waitFor(() => expect(onSet).toHaveBeenCalledOnce());
    expect(onSet).toHaveBeenCalledWith("m-alias", {
      context_limit: 1_000_000,
      max_output: 384_000,
      reads_images: true,
      tools: true,
      thinking: {
        mode: "mapping",
        levels: [
          { level: "off", api: null },
          { level: "low", api: "low" },
          { level: "high", api: "high" },
        ],
      },
    });
    clearModelConfigRequest();
  });

  it("does not offer Auto max output for catalog-backed models with a custom override", () => {
    const openaiProvider: Provider = {
      id: "p-openai",
      protocol: "openai_responses",
      base_url: "https://api.openai.com/v1",
      vendor: "openai",
    };
    const catalogModel: Model = {
      ...model("m-gpt", "gpt-4o", "p-openai", { isDefault: true }),
      source: { kind: "catalog", vendor: "openai", model: "gpt-4o" },
      metadata_unavailable: false,
      max_output: 32_768,
      overrides: { max_output: 32_768 },
      field_sources: {
        context_limit: "catalog",
        max_output: "custom",
        reads_images: "catalog",
        tools: "catalog",
        thinking: "catalog",
        pricing: "catalog",
      },
    };
    const view = renderSection({
      providers: [openaiProvider],
      models: [catalogModel],
    });
    const card = view.container.querySelector<HTMLElement>(".provider-card");
    if (!card) throw new Error("expected Provider card");
    expandFirstProvider(view);
    const configBtn = view.container.querySelector<HTMLButtonElement>("[data-model-configure]");
    if (!configBtn) throw new Error("expected configure button");
    flush(() => fireEvent.click(configBtn));

    const maxOutInput = view.baseElement.querySelector<HTMLInputElement>("#model-max-output");
    if (!maxOutInput) throw new Error("expected max output input");
    expect(maxOutInput.placeholder).toBe("");
    expect(view.queryByRole("button", { name: "Auto" })).toBeNull();
  });

  it("omits the credit meter for 0-grant Accounts when globally paused or suspended and shows the status badge", () => {
    const depProvider: Provider = {
      id: "dep",
      protocol: "openai_responses",
      base_url: "https://dep.example/v1",
      vendor: null,
      scope: "deployment",
    };
    const freeDep: Model = {
      ...model("dm-free", "Mini Free", "dep", { pricing: { input: 0, output: 0 } }),
      scope: "deployment",
    };
    const baseCredit: AccountCreditSummary = {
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

    const paused = renderSection({
      providers: [depProvider],
      models: [freeDep],
      deploymentCredit: { ...baseCredit, global_paused: true },
    });
    expect(paused.queryByRole("meter")).toBeNull();
    expect(paused.getByText(/paused/i)).toBeTruthy();
    expect(paused.queryByText(/Free models available/i)).toBeNull();
    cleanup();

    const suspended = renderSection({
      providers: [depProvider],
      models: [freeDep],
      deploymentCredit: { ...baseCredit, suspended: true },
    });
    expect(suspended.queryByRole("meter")).toBeNull();
    expect(suspended.getByText(/suspended/i)).toBeTruthy();
    expect(suspended.queryByText(/Free models available/i)).toBeNull();
  });
});

describe("ModelSection Deployment credit classification", () => {
  const baseCredit: AccountCreditSummary = {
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

  it("shows the pause copy instead of not-granted credit when globally paused", () => {
    const view = renderSection({
      admin: true,
      deploymentCredit: { ...baseCredit, global_paused: true },
    });
    expect(view.getByText("Deployment Models are paused by the deployment Operator.")).toBeTruthy();
    expect(view.queryByText(/No Credits granted yet/)).toBeNull();
    expect(view.queryByRole("progressbar")).toBeNull();
  });

  it("shows suspended copy instead of not-granted credit when access is suspended", () => {
    const view = renderSection({
      admin: true,
      deploymentCredit: { ...baseCredit, suspended: true },
    });
    expect(view.getByText(/suspended by the deployment Operator/i)).toBeTruthy();
    expect(view.queryByText(/No Credits granted yet/)).toBeNull();
  });
});
