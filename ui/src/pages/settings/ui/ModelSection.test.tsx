import { cleanup, fireEvent, render, waitFor, within } from "@solidjs/testing-library";
import { createSignal, flush, onCleanup } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type {
  CatalogVendor,
  Model,
  ModelOverrides,
  Provider,
  SpaceCreditSummary,
} from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import { closeShortcutLayer, forgetShortcutLayers, shortcutFor } from "@/shared/lib/interaction";
import { clearModelConfigRequest, requestModelConfig } from "../model/route";
import ModelSection, { type ModelSectionProps } from "./ModelSection";
import type { SettingsSectionHead } from "./SettingsDialog";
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
    onAddModels: async () => true,
    onRemoveModel: async () => true,
    onSetModelsEnabled: async () => true,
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
        <ModelSection {...props} busy={busy()} />
        <button class="outside" type="button">
          Outside
        </button>
      </>
    );
  });
  return {
    ...view,
    setBusy,
    settingsEscape,
    escape: () => fireEvent.keyDown(document, { key: "Escape" }),
  };
}

type View = ReturnType<typeof renderSection>;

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
  forgetShortcutLayers();
});

describe("the default Model card", () => {
  it("states the Space default, its reasoning level, and opens its chooser", async () => {
    const view = renderSection({ defaultThinking: "low" });
    const card = view.container.querySelector(".model-default-card");
    expect(card?.textContent).toContain("Space default");
    expect(card?.textContent).toContain("GPT-4o");
    // The card names the vendor a reader recognizes, not only the Model id.
    expect(card?.textContent).toContain("OpenAI");
    expect(card?.textContent).toContain("Default reasoning: Low.");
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
    expect(card?.textContent).toContain("Atlas · OpenAI");

    openPicker(view);
    expect(optionTexts()).toEqual(["Atlas · OpenAI", "o3 · OpenAI", "Atlas · Anthropic"]);

    flush(() => fireEvent.click(option("Atlas · Anthropic")));
    await waitFor(() => expect(onDefault).toHaveBeenCalledWith("m5"));
  });

  it("warns when no default Model is set and disables a chooser with nothing usable", () => {
    const none = models.map((entry) => ({ ...entry, is_default: false }));
    const view = renderSection({ models: none });
    expect(view.container.querySelector(".model-default-card--empty")).not.toBeNull();
    expect(view.getByText("No default Model")).toBeTruthy();

    cleanup();
    const unavailable = models.map((entry) => ({
      ...entry,
      overrides: { enabled: false },
    }));
    const disabled = renderSection({ models: unavailable });
    const trigger = disabled.container.querySelector<HTMLButtonElement>(".model-default");
    expect(trigger?.disabled).toBe(true);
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
    typeSearch("  o3  ");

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

  it("keeps a pending Model configuration open on Escape and on the head's Back", async () => {
    const heads: Array<SettingsSectionHead | null> = [];
    const view = renderSection({
      onHead: (value) => {
        heads.push(value);
      },
    });
    const card = view.container.querySelector<HTMLElement>(".provider-card");
    if (!card) throw new Error("no Provider card");
    fireEvent.click(within(card).getByRole("button", { name: /Models/ }));
    flush();
    fireEvent.click(within(card).getByRole("button", { name: "Configure o3" }));
    flush();
    expect(document.querySelector(".model-config")).toBeTruthy();
    expect(heads.at(-1)?.title).toBe("o3");

    view.setBusy(true);
    flush();
    const pending = heads.at(-1);
    expect(pending?.backDisabled).toBe(true);
    view.escape();
    flush();
    expect(document.querySelector(".model-config")).toBeTruthy();
    expect(view.settingsEscape).not.toHaveBeenCalled();
    pending?.onBack?.();
    flush();
    expect(document.querySelector(".model-config")).toBeTruthy();
    expect(view.settingsEscape).not.toHaveBeenCalled();

    view.setBusy(false);
    flush();
    expect(heads.at(-1)?.backDisabled).toBe(false);
    view.escape();
    flush();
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
    const credit = (overrides: Partial<SpaceCreditSummary> = {}): SpaceCreditSummary => ({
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
    expect(meter.getAttribute("aria-label")).toBe("Deployment credit balance");
    expect(meter.getAttribute("aria-valuemin")).toBe("0");
    expect(meter.getAttribute("aria-valuemax")).toBe("100000000");
    expect(meter.getAttribute("aria-valuenow")).toBe("25000000");
    expect(meter.getAttribute("aria-valuetext")).toBe("$25.00 spent of $100.00 granted");
    expect(meter.className).not.toContain("meter--danger");
    expect(meter.querySelector<HTMLElement>(".meter__fill")?.style.width).toBe("25%");
    const line = view.container.querySelector(".model-credit__line");
    expect(line?.textContent).toContain("$75.00 remaining");
    expect(line?.textContent).toContain("$25.00 spent of $100.00 granted");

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

  it("keeps a zero grant as a full, spent credit bar", () => {
    const view = renderSection({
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
    const meter = view.container.querySelector<HTMLElement>(".model-credit__meter");
    if (!meter) throw new Error("no zero-grant credit meter");
    expect(meter.getAttribute("aria-valuemax")).toBe("100");
    expect(meter.getAttribute("aria-valuenow")).toBe("100");
    expect(meter.className).toContain("meter--danger");
  });

  it("offers the configured Operator credit link only while the balance needs attention", () => {
    const credit: SpaceCreditSummary = {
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
    expect(link?.textContent).toBe("Request more credit");
    expect(link?.getAttribute("href")).toBe("https://example.com/credits");
    expect(link?.getAttribute("target")).toBe("_blank");
    expect(link?.getAttribute("rel")).toBe("noopener noreferrer");
    cleanup();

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
    expect(member.container.querySelector(".model-credit a")).toBeNull();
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
    expect(view.container.innerHTML).not.toMatch(/secret@|key=hidden|\/gateway/);
    expect(view.getByText("east.example")).toBeTruthy();
    for (const card of cards) {
      expect(within(card).getByRole("button", { name: /^Provider actions for / })).toBeTruthy();
    }
  });

  it("lists a Provider compactly and expands to its Models", () => {
    const view = renderSection();
    const card = view.container.querySelector<HTMLElement>(".provider-card");
    if (!card) throw new Error("no Provider card");
    expect(card.textContent).toContain("OpenAI");
    expect(card.textContent).toContain("3 Models");
    expect(card.textContent).toContain("Configured");
    expect(card.querySelector(".model-row__name")).toBeNull();

    fireEvent.click(within(card).getByRole("button", { name: "Models for OpenAI" }));
    flush();
    expect(within(card).getByText("GPT-4o")).toBeTruthy();
    expect(within(card).getByText("o3")).toBeTruthy();
  });

  it("states how many of a Provider's Models are enabled", () => {
    const paused = models.map((entry) =>
      entry.id === "m3" ? { ...entry, overrides: { enabled: false } } : entry,
    );
    const view = renderSection({ models: paused });
    const card = view.container.querySelector<HTMLElement>(".provider-card");
    if (!card) throw new Error("no Provider card");
    expect(card.textContent).toContain("2/3 Models enabled");
    // A Provider with every Model enabled keeps the short form.
    const all = view.container.querySelectorAll<HTMLElement>(".provider-card")[1];
    expect(all?.querySelector(".provider-card__meta")?.textContent).toMatch(/1 Model$/);
  });

  it("says no Models are enabled rather than no Models exist", () => {
    const paused = models.map((entry) =>
      entry.id === "m4" ? { ...entry, overrides: { enabled: false } } : entry,
    );
    const view = renderSection({ models: paused });
    const cards = [...view.container.querySelectorAll<HTMLElement>(".provider-card")];
    const anthropic = cards[1];
    if (!anthropic) throw new Error("no Anthropic card");
    expect(anthropic.textContent).toContain("0/1 Models enabled");
    fireEvent.click(within(anthropic).getByRole("button", { name: /Models/ }));
    flush();
    fireEvent.click(within(anthropic).getByRole("button", { name: /Enabled/ }));
    flush();
    expect(within(anthropic).getByText("No enabled Models.")).toBeTruthy();
  });

  it("pauses a Provider from its actions", async () => {
    const onProviderEdit = vi.fn(async () => true);
    const view = renderSection({ onProviderEdit });
    const cards = [...view.container.querySelectorAll<HTMLElement>(".provider-card")];
    const holdingDefault = cards[0];
    const free = cards[1];
    if (!holdingDefault || !free) throw new Error("no Provider cards");
    // OpenAI holds the Space default m1, so its pause item is disabled and
    // says why before the reader presses it.
    fireEvent.click(
      within(holdingDefault).getByRole("button", { name: "Provider actions for OpenAI" }),
    );
    flush();
    const blocked = within(document.body).getByRole("menuitem", {
      name: "Pause (holds the default Model)",
    });
    expect((blocked as HTMLButtonElement).disabled).toBe(true);
    fireEvent.keyDown(document, { key: "Escape" });
    flush();

    fireEvent.click(within(free).getByRole("button", { name: "Provider actions for Anthropic" }));
    flush();
    fireEvent.click(within(document.body).getByRole("menuitem", { name: "Pause" }));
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

  it("adds and removes a custom Provider's Models in place", async () => {
    const custom: Provider = {
      id: "p3",
      protocol: "chat_completions",
      base_url: "https://api.custom.test/v1",
      vendor: null,
    };
    const onAddModels = vi.fn(async () => true);
    const onRemoveModel = vi.fn(async () => true);
    const view = renderSection({
      providers: [...providers, custom],
      models: [...models, model("m5", "custom-model", "p3")],
      onAddModels,
      onRemoveModel,
    });
    const cards = [...view.container.querySelectorAll<HTMLElement>(".provider-card")];
    const card = cards[2];
    if (!card) throw new Error("no custom Provider card");
    fireEvent.click(within(card).getByRole("button", { name: /Models/ }));
    flush();
    fireEvent.click(within(card).getByRole("button", { name: "Add model" }));
    flush();
    const names = card.querySelector<HTMLTextAreaElement>('textarea[name="new_models"]');
    if (!names) throw new Error("no Model names field");
    flush(() => fireEvent.input(names, { target: { value: "new-model" } }));
    const form = card.querySelector<HTMLFormElement>("form.provider-add-model");
    if (!form) throw new Error("no add Model form");
    flush(() => fireEvent.submit(form));
    await waitFor(() => expect(onAddModels).toHaveBeenCalledWith("p3", ["new-model"]));
    // The add's write settles before the next control leaves its busy state.
    await waitFor(() => expect(card.querySelector("form.provider-add-model")).toBeNull());

    fireEvent.click(within(card).getByRole("button", { name: "Remove model" }));
    flush();
    fireEvent.click(within(card).getByRole("button", { name: "Remove model" }));
    await waitFor(() => expect(onRemoveModel).toHaveBeenCalledWith("p3", "custom-model"));
  });

  it("fetches the custom Provider's Models and appends only the selected new ones", async () => {
    const custom: Provider = {
      id: "p3",
      protocol: "chat_completions",
      base_url: "https://api.custom.test/v1",
      vendor: null,
    };
    const onAddModels = vi.fn(async () => true);
    const onTest = vi.fn(async () => ({
      ok: true,
      status: "ok" as const,
      latency_ms: 4,
      models: ["custom-model", "fresh-model"],
    }));
    const view = renderSection({
      providers: [...providers, custom],
      models: [...models, model("m5", "custom-model", "p3")],
      onAddModels,
      onTest,
    });
    const card = [...view.container.querySelectorAll<HTMLElement>(".provider-card")][2];
    if (!card) throw new Error("no custom Provider card");
    fireEvent.click(within(card).getByRole("button", { name: /Models/ }));
    flush();
    fireEvent.click(within(card).getByRole("button", { name: "Add model" }));
    flush();
    fireEvent.click(within(card).getByRole("button", { name: "Fetch available models" }));
    await waitFor(() => expect(within(card).getByLabelText("fresh-model")).toBeTruthy());
    expect(within(card).queryByLabelText("custom-model")).toBeNull();
    flush(() => fireEvent.click(within(card).getByLabelText("fresh-model")));
    const form = card.querySelector<HTMLFormElement>("form.provider-add-model");
    if (!form) throw new Error("no add Model form");
    flush(() => fireEvent.submit(form));
    await waitFor(() => expect(onAddModels).toHaveBeenCalledWith("p3", ["fresh-model"]));
  });

  it("shows the probe's own reason when Add Model discovery fails", async () => {
    const custom: Provider = {
      id: "p3",
      protocol: "chat_completions",
      base_url: "https://api.custom.test/v1",
      vendor: null,
    };
    const onTest = vi.fn(async () => ({
      ok: false,
      status: "auth_failed" as const,
      http_status: 401,
      latency_ms: 4,
    }));
    const view = renderSection({ providers: [...providers, custom], models, onTest });
    const card = [...view.container.querySelectorAll<HTMLElement>(".provider-card")][2];
    if (!card) throw new Error("no custom Provider card");
    fireEvent.click(within(card).getByRole("button", { name: /Models/ }));
    flush();
    fireEvent.click(within(card).getByRole("button", { name: "Add model" }));
    flush();
    fireEvent.click(within(card).getByRole("button", { name: "Fetch available models" }));
    await waitFor(() => expect(card.textContent).toContain("The API key was rejected."));
    // A refusal is stated in words; the HTTP status stays out of the copy.
    expect(card.textContent).not.toContain("HTTP 401");
  });

  it("enables every Model of a Provider in one write", async () => {
    const onSetModelsEnabled = vi.fn(async () => true);
    const paused = models.map((entry) =>
      entry.id === "m3" ? { ...entry, overrides: { enabled: false } } : entry,
    );
    const view = renderSection({ models: paused, onSetModelsEnabled });
    const card = view.container.querySelector<HTMLElement>(".provider-card");
    if (!card) throw new Error("no Provider card");
    fireEvent.click(within(card).getByRole("button", { name: /Models/ }));
    flush();
    fireEvent.click(within(card).getByRole("button", { name: "Enable all" }));
    await waitFor(() => expect(onSetModelsEnabled).toHaveBeenCalledWith("p1", ["m3"], true));
  });

  it("states a paused Provider without dropping its Models", () => {
    const paused = providers.map((provider) =>
      provider.id === "p1" ? { ...provider, enabled: false } : provider,
    );
    const view = renderSection({ providers: paused });
    expect(view.container.textContent).toContain("Paused");
    const card = view.container.querySelector<HTMLElement>(".provider-card.is-paused");
    expect(card).not.toBeNull();
  });

  it("marks a paused Hosted Provider and hides its Set as default", () => {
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
    const row = [...view.container.querySelectorAll<HTMLElement>(".model-row")].find((entry) =>
      entry.textContent?.includes("Hosted One"),
    );
    if (!row) throw new Error("no Hosted Model row");
    expect(row.textContent).toContain("Paused");
    expect(within(row).queryByRole("button", { name: "Set as default" })).toBeNull();
  });

  it("pauses a Model from its row but not the default Model", async () => {
    const onSet = vi.fn(async () => true);
    const view = renderSection({ onSet });
    const card = view.container.querySelector<HTMLElement>(".provider-card");
    if (!card) throw new Error("no Provider card");
    fireEvent.click(within(card).getByRole("button", { name: /Models/ }));
    flush();
    const pause = within(card).getByRole("switch", { name: "Pause o3" });
    flush(() => fireEvent.click(pause));
    await waitFor(() => expect(onSet).toHaveBeenCalledWith("m3", { enabled: false }));
    const defaultToggle = within(card).getByRole("switch", { name: "Pause GPT-4o" });
    expect((defaultToggle as HTMLButtonElement).disabled).toBe(true);
  });

  it("puts a Model switch back when the Space refuses", async () => {
    const onSet = vi.fn(async () => false);
    const view = renderSection({ onSet });
    const card = view.container.querySelector<HTMLElement>(".provider-card");
    if (!card) throw new Error("no Provider card");
    fireEvent.click(within(card).getByRole("button", { name: /Models/ }));
    flush();
    const toggle = within(card).getByRole("switch", { name: "Pause o3" }) as HTMLButtonElement;
    expect(toggle.getAttribute("aria-checked")).toBe("true");
    flush(() => fireEvent.click(toggle));
    await waitFor(() => expect(onSet).toHaveBeenCalledWith("m3", { enabled: false }));
    await waitFor(() => expect(toggle.getAttribute("aria-checked")).toBe("true"));
  });

  it("defaults to enabled Models when some are disabled and switches to All on demand", () => {
    const withDisabled = models.map((entry) =>
      entry.id === "m3" ? { ...entry, overrides: { enabled: false } } : entry,
    );
    const view = renderSection({ models: withDisabled });
    const card = view.container.querySelector<HTMLElement>(".provider-card");
    if (!card) throw new Error("no Provider card");
    fireEvent.click(within(card).getByRole("button", { name: /Models/ }));
    flush();
    // Partially curated Providers open on Enabled so disabled Models stay out of the way.
    expect(within(card).queryByText("o3")).toBeNull();
    flush(() => fireEvent.click(within(card).getByRole("button", { name: /^All/ })));
    expect(within(card).getByText("o3")).toBeTruthy();
    flush(() => fireEvent.click(within(card).getByRole("button", { name: /Enabled/ })));
    expect(within(card).queryByText("o3")).toBeNull();
  });

  it("enables every disabled Model even while the card shows only enabled ones", async () => {
    const onSetModelsEnabled = vi.fn(async () => true);
    const paused = models.map((entry) =>
      entry.id === "m3" ? { ...entry, overrides: { enabled: false } } : entry,
    );
    const view = renderSection({ models: paused, onSetModelsEnabled });
    const card = view.container.querySelector<HTMLElement>(".provider-card");
    if (!card) throw new Error("no Provider card");
    fireEvent.click(within(card).getByRole("button", { name: /Models/ }));
    flush();
    fireEvent.click(within(card).getByRole("button", { name: /Enabled/ }));
    flush();
    expect(within(card).queryByText("o3")).toBeNull();
    fireEvent.click(within(card).getByRole("button", { name: "Enable all" }));
    await waitFor(() => expect(onSetModelsEnabled).toHaveBeenCalledWith("p1", ["m3"], true));
  });

  it("keeps the Provider open when a write replaces its record", () => {
    // A Provider write acknowledges by reading the list again, so the store
    // hands back fresh objects; the open card must not collapse under the
    // reader between the write and its answer.
    const [entries, setEntries] = createSignal(models);
    const props = defaults();
    const view = render(() => <ModelSection {...props} models={entries()} />);
    const card = () => {
      const found = view.container.querySelector<HTMLElement>(".provider-card");
      if (!found) throw new Error("no Provider card");
      return found;
    };
    fireEvent.click(within(card()).getByRole("button", { name: /Models/ }));
    flush();
    expect(card().querySelector(".model-row")).not.toBeNull();

    setEntries(models.map((entry) => ({ ...entry })));
    flush();
    expect(card().querySelector(".model-row")).not.toBeNull();
  });

  it("sets a Model as the Space default from its row", async () => {
    const onDefault = vi.fn(async () => true);
    const view = renderSection({ onDefault });
    const card = view.container.querySelector<HTMLElement>(".provider-card");
    if (!card) throw new Error("no Provider card");
    fireEvent.click(within(card).getByRole("button", { name: /Models/ }));
    flush();
    fireEvent.click(within(card).getByRole("button", { name: "Set as default" }));
    await waitFor(() => expect(onDefault).toHaveBeenCalledWith("m3"));
  });

  it("opens the one-screen configuration dialog and saves a sparse diff", async () => {
    const onSet = vi.fn(async () => true);
    const onReset = vi.fn(async () => true);
    const view = renderSection({ onSet, onReset });
    const card = view.container.querySelector<HTMLElement>(".provider-card");
    if (!card) throw new Error("no Provider card");
    fireEvent.click(within(card).getByRole("button", { name: /Models/ }));
    flush();
    fireEvent.click(within(card).getByRole("button", { name: "Configure GPT-4o" }));
    flush();

    const dialog = document.querySelector<HTMLElement>(".model-config");
    if (!dialog) throw new Error("no configuration dialog");
    expect(dialog.textContent).toContain("Specs");
    expect(dialog.textContent).toContain("Reasoning");
    // A value the Admin did not touch keeps inheriting.
    const context = dialog.querySelector<HTMLInputElement>('input[name="model_context_limit"]');
    if (!context) throw new Error("no context input");
    flush(() => fireEvent.input(context, { target: { value: "200000" } }));
    const save = within(dialog).getByRole("button", { name: "Save changes" }) as HTMLButtonElement;
    expect(save.disabled).toBe(false);
    flush(() => fireEvent.click(save));
    await waitFor(() => expect(onSet).toHaveBeenCalledWith("m1", { context_limit: 200_000 }));
    expect(onReset).not.toHaveBeenCalled();
  });

  it("resets an overridden field through the dialog", async () => {
    const onSet = vi.fn(async () => true);
    const onReset = vi.fn(async () => true);
    const customised = models.map((entry) =>
      entry.id === "m3" ? model("m3", "o3", "p1", { overrides: { context_limit: 64_000 } }) : entry,
    );
    const view = renderSection({ models: customised, onSet, onReset });
    const card = view.container.querySelector<HTMLElement>(".provider-card");
    if (!card) throw new Error("no Provider card");
    fireEvent.click(within(card).getByRole("button", { name: /Models/ }));
    flush();
    fireEvent.click(within(card).getByRole("button", { name: "Configure o3" }));
    flush();
    const dialog = document.querySelector<HTMLElement>(".model-config");
    if (!dialog) throw new Error("no configuration dialog");
    expect(within(dialog).getByText("Customized")).toBeTruthy();
    flush(() =>
      fireEvent.click(
        within(dialog).getAllByRole("button", { name: /^Reset / })[0] as HTMLButtonElement,
      ),
    );
    flush(() => fireEvent.click(within(dialog).getByRole("button", { name: "Save changes" })));
    await waitFor(() => expect(onReset).toHaveBeenCalledWith("m3", ["context_limit"]));
    expect(onSet).not.toHaveBeenCalled();
  });
});

describe("Model configuration return focus", () => {
  it("returns to the configured Model's gear in Chinese", async () => {
    setLocale("zh-CN");
    const heads: Array<SettingsSectionHead | null> = [];
    const view = renderSection({
      onHead: (value) => {
        heads.push(value);
      },
    });
    const card = view.container.querySelector<HTMLElement>(".provider-card");
    if (!card) throw new Error("no Provider card");
    flush(() => fireEvent.click(within(card).getByRole("button", { name: /展开 .* 的模型/ })));
    const configure = within(card).getByRole("button", { name: "配置 o3" });
    expect(configure.getAttribute("data-model-configure")).toBe("m3");
    flush(() => fireEvent.click(configure));
    expect(document.querySelector(".model-config")).toBeTruthy();
    expect(heads.at(-1)?.backLabel).toBe("返回模型");

    heads.at(-1)?.onBack?.();
    await waitFor(() => expect(document.querySelector(".model-config")).toBeNull());
    const restored = view.container.querySelector<HTMLButtonElement>('[data-model-configure="m3"]');
    expect(restored?.getAttribute("aria-label")).toBe("配置 o3");
    await waitFor(() => expect(document.activeElement).toBe(restored));
  });

  it("returns to a Model's gear when its id has selector characters", async () => {
    const specialId = 'm3 "o3" ]\n[1]\\';
    const heads: Array<SettingsSectionHead | null> = [];
    const view = renderSection({
      models: [model(specialId, "o3", "p1")],
      onHead: (value) => {
        heads.push(value);
      },
    });
    const card = view.container.querySelector<HTMLElement>(".provider-card");
    if (!card) throw new Error("no Provider card");
    flush(() => fireEvent.click(within(card).getByRole("button", { name: /Models for/ })));
    const configure = within(card).getByRole("button", { name: "Configure o3" });
    expect(configure.getAttribute("data-model-configure")).toBe(specialId);
    flush(() => fireEvent.click(configure));
    expect(document.querySelector(".model-config")).toBeTruthy();

    heads.at(-1)?.onBack?.();
    await waitFor(() => expect(document.querySelector(".model-config")).toBeNull());
    const restored = Array.from(
      view.container.querySelectorAll<HTMLButtonElement>("[data-model-configure]"),
    ).find((candidate) => candidate.dataset.modelConfigure === specialId);
    expect(restored).toBeTruthy();
    await waitFor(() => expect(document.activeElement).toBe(restored));
  });
});

describe("Model pricing", () => {
  it("does not state an override for a free Model the Admin left alone", async () => {
    const onSet = vi.fn(async () => true);
    const onReset = vi.fn(async () => true);
    const priced = models.map((entry) =>
      entry.id === "m3" ? model("m3", "o3", "p1", { pricing: { input: 0, output: 0 } }) : entry,
    );
    const view = renderSection({ models: priced, onSet, onReset });
    const card = view.container.querySelector<HTMLElement>(".provider-card");
    if (!card) throw new Error("no Provider card");
    fireEvent.click(within(card).getByRole("button", { name: /Models/ }));
    flush();
    fireEvent.click(within(card).getByRole("button", { name: "Configure o3" }));
    flush();
    const dialog = document.querySelector<HTMLElement>(".model-config");
    if (!dialog) throw new Error("no configuration dialog");
    flush(() => fireEvent.click(within(dialog).getByRole("button", { name: "Save changes" })));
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
    const card = view.container.querySelector<HTMLElement>(".provider-card");
    if (!card) throw new Error("no Provider card");
    fireEvent.click(within(card).getByRole("button", { name: /Models/ }));
    flush();
    fireEvent.click(within(card).getByRole("button", { name: "Configure o3" }));
    flush();
    const dialog = document.querySelector<HTMLElement>(".model-config");
    if (!dialog) throw new Error("no configuration dialog");
    flush(() => fireEvent.click(within(dialog).getByRole("button", { name: "Cache pricing" })));
    const cacheRead = dialog.querySelector<HTMLInputElement>(
      'input[name="model_pricing_cache_read"]',
    );
    if (!cacheRead) throw new Error("no cache rate");
    flush(() => fireEvent.input(cacheRead, { target: { value: "0" } }));
    flush(() => fireEvent.click(within(dialog).getByRole("button", { name: "Save changes" })));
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
    const card = view.container.querySelector<HTMLElement>(".provider-card");
    if (!card) throw new Error("no Provider card");
    fireEvent.click(within(card).getByRole("button", { name: /Models/ }));
    flush();
    fireEvent.click(within(card).getByRole("button", { name: "Configure o3" }));
    flush();
    const dialog = document.querySelector<HTMLElement>(".model-config");
    if (!dialog) throw new Error("no configuration dialog");
    const rate = dialog.querySelector<HTMLInputElement>('input[name="model_pricing_input"]');
    if (!rate) throw new Error("no input rate");
    flush(() => fireEvent.input(rate, { target: { value: "4" } }));
    flush(() => fireEvent.click(within(dialog).getByRole("button", { name: "Save changes" })));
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
    const form = view.container.querySelector<HTMLElement>(".provider-connect");
    if (!form) throw new Error("no add form");
    expect(form.querySelector(".provider-catalog__card")).not.toBeNull();
    expect(within(form).getByRole("button", { name: "Custom endpoint" })).toBeTruthy();
    // The form takes focus so a phone has scrolled it into view and the reader
    // is inside the controls they just asked for.
    await waitFor(() =>
      expect(document.activeElement).toBe(view.container.querySelector(".model-add")),
    );

    fireEvent.click(view.getByRole("button", { name: "Cancel" }));
    flush();
    expect(view.container.querySelector(".provider-connect")).toBeNull();
    // Cancel returns the reader to the action that opened the form.
    await waitFor(() =>
      expect(document.activeElement).toBe(view.getByRole("button", { name: "Add Provider" })),
    );
  });

  it("offers the first connect before anything is configured", () => {
    const view = renderSection({ providers: [], providersStatus: "ready" });
    expect(view.getByText("No Provider yet")).toBeTruthy();
    fireEvent.click(view.getByRole("button", { name: "Add Provider" }));
    flush();
    expect(view.container.querySelector(".provider-connect")).not.toBeNull();
  });

  it("never claims a default when the connect kept the existing one", async () => {
    const openai = vendors.find((entry) => entry.id === "openai");
    if (!openai) throw new Error("no OpenAI vendor");
    const onConnect = vi.fn(async () => true);
    const props = defaults({
      vendors,
      providers,
      onConnect,
      lastProviderDefault: null,
    });
    const view = renderSection(props);
    flush(() => fireEvent.click(view.getByRole("button", { name: "Add Provider" })));
    flush(() => fireEvent.click(view.getByRole("button", { name: "OpenAI" })));
    const key = view.container.querySelector<HTMLInputElement>('[name="api_key"]');
    if (!key) throw new Error("no API key field");
    flush(() => fireEvent.input(key, { target: { value: "sk-test" } }));
    flush(() => fireEvent.click(view.getByRole("button", { name: "Connect Provider" })));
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
      />
    ));
    flush(() => fireEvent.click(view.getByRole("button", { name: "Add Provider" })));
    flush(() => fireEvent.click(view.getByRole("button", { name: /Acme/ })));
    const key = view.container.querySelector<HTMLInputElement>('[name="api_key"]');
    if (!key) throw new Error("no API key field");
    flush(() => fireEvent.input(key, { target: { value: "sk-test" } }));
    flush(() => fireEvent.click(view.getByRole("button", { name: "Connect Provider" })));
    await waitFor(() =>
      expect(view.container.querySelector(".settings-models__note")?.textContent).toBe(
        "Provider added. Default Model: Acme · Acme Chat",
      ),
    );
  });
});

describe("ModelSection read states", () => {
  it("does not present an unread Provider list as ready-empty", () => {
    const loading = renderSection({ providers: [], providersStatus: "loading" });
    expect(loading.container.querySelector(".rows__empty")?.textContent).toContain("Loading");
    expect(loading.queryByText("No Provider yet")).toBeNull();
    cleanup();

    const ready = renderSection({ providers: [], providersStatus: "ready" });
    expect(ready.getByText("No Provider yet")).toBeTruthy();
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
    flush(() => fireEvent.click(within(card).getByRole("button", { name: /Models/ })));
    const infoBtn = view.container.querySelector<HTMLButtonElement>(".model-note--action");
    if (!infoBtn) throw new Error("expected clickable metadata fallback info button");
    flush(() => fireEvent.click(infoBtn));

    const maxOutInput = view.container.querySelector<HTMLInputElement>("#model-max-output");
    if (!maxOutInput) throw new Error("expected max output input");
    expect(maxOutInput.value).toBe("");

    // Toggling reads_images without touching max_output never writes a fabricated 8192 cap.
    const visionBox = view.container.querySelector<HTMLInputElement>('[name="model_reads_images"]');
    if (!visionBox) throw new Error("expected reads_images checkbox");
    flush(() => fireEvent.click(visionBox));
    flush(() => fireEvent.click(view.getByRole("button", { name: "Save changes" })));
    await waitFor(() => expect(onSet).toHaveBeenCalledOnce());
    expect(onSet).toHaveBeenCalledWith("m-alias", { reads_images: true });

    // Reopen via requestModelConfig deep-link and fill specs from catalog search.
    onSet.mockClear();
    flush(() => requestModelConfig("m-alias"));
    await waitFor(() => expect(view.container.querySelector(".model-config")).toBeTruthy());

    const catalogTrigger = view.getByRole("button", { name: "Fill specs from catalog" });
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
    expect(view.container.querySelector<HTMLInputElement>("#model-max-output")?.value).toBe(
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
    expect(view.container.querySelector<HTMLInputElement>("#model-max-output")?.value).toBe("");

    flush(() => fireEvent.click(catalogTrigger));
    const deepseekOption = await waitFor(() => {
      const found = view.baseElement.querySelectorAll<HTMLButtonElement>('[role="option"]');
      expect(found.length).toBeGreaterThanOrEqual(1);
      const first = found[0];
      if (!first) throw new Error("expected deepseek catalog option");
      return first;
    });
    flush(() => fireEvent.click(deepseekOption));

    flush(() => fireEvent.click(view.getByRole("button", { name: "Save changes" })));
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
    flush(() => fireEvent.click(within(card).getByRole("button", { name: /Models/ })));
    const configBtn = view.container.querySelector<HTMLButtonElement>("[data-model-configure]");
    if (!configBtn) throw new Error("expected configure button");
    flush(() => fireEvent.click(configBtn));

    const maxOutInput = view.container.querySelector<HTMLInputElement>("#model-max-output");
    if (!maxOutInput) throw new Error("expected max output input");
    expect(maxOutInput.placeholder).toBe("");
    expect(view.queryByRole("button", { name: "Auto" })).toBeNull();
  });
});
