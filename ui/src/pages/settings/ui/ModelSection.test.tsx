import { cleanup, fireEvent, render, waitFor, within } from "@solidjs/testing-library";
import { createSignal, flush, onCleanup } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { CatalogVendor, Model, Provider } from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import { closeShortcutLayer, forgetShortcutLayers, shortcutFor } from "@/shared/lib/shortcuts";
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
    vendor: null,
  },
];

function model(
  id: string,
  name: string,
  provider: string,
  options: { tools?: boolean; isDefault?: boolean } = {},
): Model {
  return {
    id,
    name,
    provider,
    context_limit: 128_000,
    max_output: 8_192,
    reads_images: false,
    thinks: false,
    tools: options.tools ?? true,
    thinking: null,
    thinking_levels: [],
    is_default: options.isDefault ?? false,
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
    onRefresh: async () => true,
    onReplaceKey: async () => true,
    onRemove: async () => true,
    onDefault: async () => true,
    onSet: async () => true,
    onReset: async () => true,
    onPreviewCatalog: async () => null,
    onPreviewProvider: async () => null,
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
  // The chooser is a portaled popover, so it lives beside the rendered view
  // rather than inside its container.
  const picker = document.querySelector<HTMLElement>(".model-picker");
  if (!picker) throw new Error("no Model picker");
  return picker;
}

function radio(value: string): HTMLInputElement {
  const input = document.querySelector<HTMLInputElement>(
    `.model-picker input[type="radio"][value="${value}"]`,
  );
  if (!input) throw new Error(`no Model radio ${value}`);
  return input;
}

function typeSearch(view: View, value: string) {
  fireEvent.input(within(document.body).getByRole("searchbox"), { target: { value } });
  flush();
}

beforeEach(() => setLocale("en-US"));

afterEach(() => {
  cleanup();
  forgetShortcutLayers();
});

describe("the default Model picker", () => {
  it("opens on search and filters Model and Provider names without case or outer space", async () => {
    const view = renderSection();
    openPicker(view);
    const searchBox = within(document.body).getByRole("searchbox");
    await waitFor(() => expect(document.activeElement).toBe(searchBox));

    typeSearch(view, "  gPt-4  ");
    let picker = within(pickerOf());
    expect(picker.getByText("GPT-4o")).toBeTruthy();
    expect(picker.getByText("OpenAI")).toBeTruthy();
    expect(picker.queryByText("o3")).toBeNull();
    expect(picker.queryByText("Claude Sonnet")).toBeNull();
    expect(picker.queryByText("api.anthropic.com")).toBeNull();

    typeSearch(view, "  cLaUdE ");
    picker = within(pickerOf());
    expect(picker.getByText("Claude Sonnet")).toBeTruthy();
    expect(picker.getByText("api.anthropic.com")).toBeTruthy();
    expect(picker.queryByText("GPT-4o")).toBeNull();

    typeSearch(view, "  oPeNaI ");
    picker = within(pickerOf());
    expect(picker.getAllByRole("radio")).toHaveLength(3);
    expect(picker.queryByText("Claude Sonnet")).toBeNull();
  });

  it("shows an empty state when no Model or Provider matches", () => {
    const onDefault = vi.fn(async () => true);
    const view = renderSection({ onDefault });
    openPicker(view);
    typeSearch(view, "  missing  ");

    const picker = pickerOf();
    expect(picker.querySelector('[role="radiogroup"]')).toBeNull();
    expect(picker.querySelector(".model-picker__empty")?.getAttribute("role")).toBe("status");
    expect(picker.querySelector(".model-picker__empty")?.textContent).toContain("missing");
    expect(onDefault).not.toHaveBeenCalled();
  });

  it("moves only between enabled radios and commits on Space or Enter", async () => {
    const onDefault = vi.fn(async () => true);
    const view = renderSection({ onDefault });
    const trigger = openPicker(view);
    await waitFor(() =>
      expect(document.activeElement).toBe(within(document.body).getByRole("searchbox")),
    );

    fireEvent.keyDown(within(document.body).getByRole("searchbox"), { key: "Enter" });
    expect(onDefault).not.toHaveBeenCalled();

    fireEvent.keyDown(within(document.body).getByRole("searchbox"), { key: "ArrowDown" });
    expect(document.activeElement).toBe(radio("m1"));
    expect(onDefault).not.toHaveBeenCalled();

    const first = radio("m1");
    fireEvent.keyDown(first, { key: "ArrowDown" });
    expect(document.activeElement).toBe(radio("m3"));
    expect(onDefault).not.toHaveBeenCalled();

    fireEvent.keyDown(radio("m3"), { key: " " });
    await waitFor(() => expect(onDefault).toHaveBeenCalledWith("m3"));
    expect(document.querySelector(".model-picker")).toBeNull();
    await waitFor(() =>
      expect(view.container.querySelector(".settings-models__note")?.textContent).toBe(
        "Default Model saved",
      ),
    );
    await waitFor(() => expect(document.activeElement).toBe(trigger));

    openPicker(view);
    await waitFor(() =>
      expect(document.activeElement).toBe(within(document.body).getByRole("searchbox")),
    );
    fireEvent.keyDown(within(document.body).getByRole("searchbox"), { key: "ArrowUp" });
    expect(document.activeElement).toBe(radio("m4"));
    expect(onDefault).toHaveBeenCalledTimes(1);
    fireEvent.keyDown(radio("m4"), { key: "Enter" });
    await waitFor(() => expect(onDefault).toHaveBeenCalledTimes(2));
    expect(onDefault).toHaveBeenLastCalledWith("m4");
  });

  it("commits the only search match on Enter from the search field", async () => {
    const onDefault = vi.fn(async () => true);
    const view = renderSection({ onDefault });
    openPicker(view);
    await waitFor(() =>
      expect(document.activeElement).toBe(within(document.body).getByRole("searchbox")),
    );
    typeSearch(view, "  o3  ");

    fireEvent.keyDown(within(document.body).getByRole("searchbox"), { key: "Enter" });
    await waitFor(() => expect(onDefault).toHaveBeenCalledWith("m3"));
    expect(document.querySelector(".model-picker")).toBeNull();
  });

  it("closes on the first Escape, returns focus, and leaves the next Escape to Settings", async () => {
    const view = renderSection();
    const trigger = openPicker(view);
    await waitFor(() =>
      expect(document.activeElement).toBe(within(document.body).getByRole("searchbox")),
    );

    view.escape();
    await waitFor(() => expect(document.querySelector(".model-picker")).toBeNull());
    await waitFor(() => expect(document.activeElement).toBe(trigger));
    expect(view.settingsEscape).not.toHaveBeenCalled();

    view.escape();
    expect(view.settingsEscape).toHaveBeenCalledOnce();
  });

  it("dismisses on an outside press and gives the keyboard back to the trigger", async () => {
    const view = renderSection();
    const trigger = openPicker(view);
    await waitFor(() =>
      expect(document.activeElement).toBe(within(document.body).getByRole("searchbox")),
    );
    const outside = view.getByRole("button", { name: "Outside" });

    // The popover owns the outside press now: it closes and returns the
    // keyboard to the value that opened it.
    fireEvent.pointerDown(outside);
    await waitFor(() => expect(document.querySelector(".model-picker")).toBeNull());
    await waitFor(() => expect(document.activeElement).toBe(trigger));
  });

  it("waits for a busy trigger before restoring focus after a choice", async () => {
    const view = renderSection();
    const trigger = openPicker(view);
    fireEvent.keyDown(radio("m3"), { key: "Enter" });
    view.setBusy(true);

    await waitFor(() => expect(document.querySelector(".model-picker")).toBeNull());
    expect(trigger.disabled).toBe(true);
    expect(document.activeElement).not.toBe(trigger);

    view.setBusy(false);
    await waitFor(() => expect(document.activeElement).toBe(trigger));
  });
});

describe("ModelSection read states", () => {
  it("does not present an unread Provider list as ready-empty", () => {
    const loading = renderSection({ providers: [], providersStatus: "loading" });
    expect(loading.getByText("Loading…")).toBeTruthy();
    expect(loading.queryByText("No Provider yet")).toBeNull();
    cleanup();

    const ready = renderSection({ providers: [], providersStatus: "ready" });
    expect(ready.getByText("No Provider yet")).toBeTruthy();
    expect(ready.queryByText("Loading…")).toBeNull();
  });

  it("keeps known Providers on a failed read and retries that read", async () => {
    const onRefreshProviders = vi.fn(async () => {});
    const view = renderSection({ providersStatus: "error", onRefreshProviders });

    expect(view.getByText("OpenAI")).toBeTruthy();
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
    fireEvent.click(view.getByRole("button", { name: "Model catalog" }));
    flush();

    expect(view.queryByText("Loading…")).toBeNull();
    fireEvent.click(view.getByRole("button", { name: "Try again" }));
    await waitFor(() => expect(onRefreshCatalog).toHaveBeenCalledOnce());
    expect(onCatalog).not.toHaveBeenCalled();
  });

  it("uses the neutral working label for a Provider refresh", () => {
    const view = renderSection({ busy: true });
    fireEvent.click(view.getAllByRole("button", { name: "Edit" })[0] as HTMLButtonElement);
    flush();

    expect(view.getByRole("button", { name: "Working…" })).toBeTruthy();
    expect(view.queryByRole("button", { name: "Refreshing…" })).toBeNull();
  });
});
