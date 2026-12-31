import { cleanup, fireEvent, render, waitFor, within } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { CatalogVendor, Model, ModelOverrides, Provider } from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import ConnectedProviderCards from "./ConnectedProviderCards";

afterEach(cleanup);

const vendors: CatalogVendor[] = [];

function model(
  id: string,
  name: string,
  provider: string,
  options: {
    enabled?: boolean;
    isDefault?: boolean;
    speech?: "transcribe" | "synthesize";
    display?: string;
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
    tools: true,
    thinking: null,
    thinking_levels: [],
    is_default: options.isDefault ?? false,
    overrides: options.enabled === false ? { enabled: false } : undefined,
    // The wire carries `speech` once the server classifies a Model; the row
    // reads it to place the Model under the use it serves.
    speech: options.speech ?? null,
  };
}

const provider = (id: string, overrides: Partial<Provider> = {}): Provider => ({
  id,
  protocol: "chat_completions",
  base_url: `https://${id}.example/v1`,
  vendor: null,
  ...overrides,
});

const catalog: Provider = {
  id: "p-openai",
  protocol: "openai_responses",
  base_url: "https://api.openai.com/v1",
  vendor: "openai",
  name: "OpenAI",
};

type Harness = {
  providers?: Provider[];
  models?: Model[];
  open?: string[];
  admin?: boolean;
  maintain?: boolean;
  defaultFor?: (provider: string) => boolean;
  onSet?: (model: string, overrides: ModelOverrides) => Promise<boolean>;
  onEdit?: (provider: string, changes: { enabled?: boolean; name?: string }) => Promise<boolean>;
};

function renderCards(initial: Harness = {}) {
  const [providers, setProviders] = createSignal<Provider[]>(initial.providers ?? [catalog]);
  const [models, setModels] = createSignal<Model[]>(
    initial.models ?? [model("m1", "GPT-5", "p-openai", { isDefault: true })],
  );
  const [open, setOpen] = createSignal<ReadonlySet<string>>(new Set(initial.open ?? []));
  const onSet = vi.fn(initial.onSet ?? (async () => true));
  const onEdit = vi.fn(initial.onEdit ?? (async () => true));
  const onConfigure = vi.fn();
  const view = render(() => (
    <ConnectedProviderCards
      providers={providers()}
      vendors={vendors}
      admin={initial.admin ?? true}
      busy={false}
      maintain={initial.maintain}
      openProviders={open()}
      onToggleProvider={(id, next) =>
        setOpen((current) => {
          const updated = new Set(current);
          if (next) updated.add(id);
          else updated.delete(id);
          return updated;
        })
      }
      armedRemove={null}
      onArmRemove={() => {}}
      onCancelRemove={() => {}}
      onRemove={async () => true}
      onRefresh={async () => "endpoint" as const}
      onTest={async () => ({ ok: true, status: "ok", latency_ms: 1 })}
      onEdit={onEdit}
      onSet={onSet}
      onReset={async () => true}
      onConfigure={onConfigure}
      modelsFor={(id) => models().filter((entry) => entry.provider === id)}
      defaultFor={initial.defaultFor}
    />
  ));
  return { view, onSet, onEdit, onConfigure, setProviders, setModels, setOpen };
}

function card(view: ReturnType<typeof renderCards>["view"]): HTMLElement {
  const found = view.container.querySelector<HTMLElement>(".provider-card");
  if (!found) throw new Error("no Provider card");
  return found;
}

function rowNamed(view: ReturnType<typeof renderCards>["view"], name: string): HTMLElement {
  const found = [...view.container.querySelectorAll<HTMLElement>(".model-row")].find((row) =>
    row.querySelector(".model-row__name")?.textContent?.includes(name),
  );
  if (!found) throw new Error(`no ${name} Model row`);
  return found;
}

describe("ConnectedProviderCards", () => {
  it("renders each Provider by its id and reports the fold it was asked for", () => {
    const { view } = renderCards({ providers: [catalog, provider("p2")] });
    const toggle = card(view).querySelector<HTMLButtonElement>("[data-provider-toggle]");
    if (!toggle) throw new Error("no Provider toggle");
    expect(toggle.getAttribute("data-provider-toggle")).toBe("p-openai");
    expect(toggle.getAttribute("aria-expanded")).toBe("false");
    // A collapsed Provider spends no room on a count: the Models are the page.
    expect(card(view).textContent).not.toMatch(/\d+ Models?/u);

    flush(() => fireEvent.click(toggle));
    expect(toggle.getAttribute("aria-expanded")).toBe("true");
    expect(view.container.querySelectorAll(".provider-card")).toHaveLength(2);
  });

  it("keeps a card's search when the caller hands back a new snapshot", async () => {
    const models = Array.from({ length: 7 }, (_, index) =>
      model(`m${index}`, `Model ${index}`, "p-openai"),
    );
    const { view, setModels } = renderCards({ models, open: ["p-openai"] });
    const search = view.container.querySelector<HTMLInputElement>("input");
    if (!search) throw new Error("no Model search");
    flush(() => fireEvent.input(search, { target: { value: "Model 3" } }));
    await waitFor(() => expect(view.container.querySelectorAll(".model-row")).toHaveLength(1));

    // A refresh replaces every record object; the reader's query must survive.
    flush(() => setModels(models.map((entry) => ({ ...entry }))));
    await waitFor(() => expect(view.container.querySelectorAll(".model-row")).toHaveLength(1));
    expect(rowNamed(view, "Model 3")).toBeTruthy();
  });

  it("groups Models by the use they serve and hides the headings for one use", () => {
    const models = [
      model("m1", "GPT-5", "p-openai", { isDefault: true }),
      model("m2", "whisper", "p-openai", { speech: "transcribe" }),
      model("m3", "tts-1", "p-openai", { speech: "synthesize" }),
    ];
    const { view } = renderCards({ models, open: ["p-openai"] });
    const titles = [...view.container.querySelectorAll(".model-group__title")].map(
      (title) => title.textContent,
    );
    expect(titles).toEqual(["Chat", "Dictation", "Read aloud"]);
    // A speech Model has nothing to configure in the chat editor.
    expect(rowNamed(view, "whisper").querySelector("[data-model-configure]")).toBeNull();
    expect(rowNamed(view, "GPT-5").querySelector("[data-model-configure]")).toBeTruthy();
  });

  it("keeps a just-disabled Model in the Enabled filter with its undo", async () => {
    const models = [
      model("m1", "GPT-5", "p-openai", { isDefault: true }),
      ...Array.from({ length: 6 }, (_, index) =>
        model(`m-fill${index}`, `Fill ${index}`, "p-openai"),
      ),
      model("m2", "Spare", "p-openai"),
      model("m3", "Off", "p-openai", { enabled: false }),
    ];
    // The caller answers a write by reading the list again, so the row keeps
    // the Model the Space now holds rather than the one it showed before.
    let finishUndo = () => {};
    const restoring = new Promise<void>((resolve) => {
      finishUndo = resolve;
    });
    const { view, onSet, setModels } = renderCards({
      models,
      open: ["p-openai"],
      onSet: async (id, overrides) => {
        if (overrides.enabled) await restoring;
        setModels((current) =>
          current.map((entry) => (entry.id === id ? { ...entry, overrides } : entry)),
        );
        return true;
      },
    });
    const filter = view.getByRole("button", { name: /^Enabled/u });
    flush(() => fireEvent.click(filter));
    // The filter hides the Model that was already off, not the ones still on.
    expect(view.container.textContent).not.toContain("Off");

    const spare = rowNamed(view, "Spare");
    flush(() => fireEvent.click(within(spare).getByRole("switch")));
    await waitFor(() => expect(onSet).toHaveBeenCalledWith("m2", { enabled: false }));
    // The row stays where it was, states what happened, and offers one undo.
    expect(view.container.textContent).toContain("Spare");
    expect(spare.textContent).toContain("Disabled");
    const undo = within(spare).getByRole<HTMLButtonElement>("button", { name: /Undo/u });
    await waitFor(() => expect(undo.disabled).toBe(false));
    undo.focus();
    flush(() => fireEvent.click(undo));
    expect(onSet).toHaveBeenLastCalledWith("m2", { enabled: true });
    expect(rowNamed(view, "Spare")).toBe(spare);
    finishUndo();
    await waitFor(() => expect(document.activeElement).toBe(within(spare).getByRole("switch")));
    expect(spare.textContent).not.toContain("Disabled");
  });

  it("leaves the default Model its mark instead of a switch", () => {
    const models = [
      model("m1", "GPT-5", "p-openai", { isDefault: true }),
      model("m2", "Spare", "p-openai"),
    ];
    const { view } = renderCards({ models, open: ["p-openai"] });
    expect(within(rowNamed(view, "GPT-5")).queryByRole("switch")).toBeNull();
    expect(within(rowNamed(view, "Spare")).getByRole("switch")).toBeTruthy();
  });

  it("refuses to disable or remove the Provider that holds the default Model", () => {
    const { view } = renderCards({
      providers: [catalog, provider("p2")],
      open: ["p-openai"],
      defaultFor: (id) => id === "p-openai",
    });
    const trigger = card(view).querySelector<HTMLButtonElement>('[aria-haspopup="menu"]');
    if (!trigger) throw new Error("no Provider menu");
    flush(() => fireEvent.click(trigger));
    const items = [...document.querySelectorAll<HTMLButtonElement>('[role="menuitem"]')];
    const disable = items.find((item) => item.textContent?.includes("Disable (holds the default"));
    if (!disable) throw new Error("no disable item");
    expect(disable.disabled).toBe(true);
    const remove = items.find((item) => item.textContent?.trim() === "Remove");
    if (!remove) throw new Error("no remove item");
    expect(remove.disabled).toBe(true);
    expect(document.body.textContent).toContain("Choose another default Model first");
  });

  it("names a custom Provider by its host and never by its full address", () => {
    const custom = provider("p-custom", { base_url: "https://gateway.example/v1" });
    const { view } = renderCards({ providers: [custom] });
    expect(view.container.textContent).toContain("gateway.example");
    expect(view.container.textContent).not.toContain("https://gateway.example/v1");
  });

  it("states a disabled Provider without dropping its Models", () => {
    const disabled = { ...catalog, enabled: false };
    const models = [
      model("m1", "GPT-5", "p-openai", { isDefault: true }),
      model("m2", "Spare", "p-openai"),
    ];
    const { view } = renderCards({ providers: [disabled], models, open: ["p-openai"] });
    expect(view.container.querySelector(".provider-card.is-disabled")).toBeTruthy();
    expect(view.container.textContent).toContain("Disabled");
    // Its Models stay listed but cannot be switched: the Provider owns that.
    const spare = within(rowNamed(view, "Spare")).getByRole("switch");
    expect((spare as HTMLInputElement).disabled).toBe(true);
    expect(spare.getAttribute("aria-describedby")).toBe("provider-status-p-openai");
    expect(view.container.querySelector("#provider-status-p-openai")).toBeTruthy();
  });

  it("offers the state filter only when some Models are switched off", () => {
    const allOn = Array.from({ length: 8 }, (_, index) =>
      model(`m${index}`, `Model ${index}`, "p-openai"),
    );
    const { view } = renderCards({ models: allOn, open: ["p-openai"] });
    // A long list earns the search, but a filter that changes nothing does not.
    expect(view.container.querySelector(".search-input")).toBeTruthy();
    expect(view.queryByRole("button", { name: /^Enabled/u })).toBeNull();
  });

  it("names the uses in the reader's language", () => {
    flush(() => setLocale("zh-CN"));
    const models = [
      model("m1", "GPT-5", "p-openai", { isDefault: true }),
      model("m2", "whisper", "p-openai", { speech: "transcribe" }),
    ];
    const { view } = renderCards({ models, open: ["p-openai"] });
    const titles = [...view.container.querySelectorAll(".model-group__title")].map(
      (title) => title.textContent,
    );
    expect(titles).toEqual(["聊天", "语音输入"]);
    flush(() => setLocale("en-US"));
  });
});
