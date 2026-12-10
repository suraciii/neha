import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { CatalogVendor, ProviderTestResult } from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import ProviderConnectForm, { type CustomProviderInput } from "./ProviderConnectForm";

function vendor(id: string, name: string, api: string | null = null): CatalogVendor {
  return {
    id,
    name,
    npm: `@${id}/ai`,
    protocol: "chat_completions",
    selectable: true,
    api,
    env: [],
    doc: null,
    model_count: 1,
  };
}

const vendors = [
  vendor("acme", "Acme", "https://api.acme.test/v1"),
  vendor("beta", "Beta", "https://api.beta.test/v1"),
];

function form(
  options: {
    vendors?: CatalogVendor[];
    initialVendor?: string;
    initialMode?: "catalog" | "custom";
    failure?: string | null;
    providerResult?: boolean;
    onPreviewProvider?: () => Promise<null>;
    onTest?: (input: {
      provider?: string;
      base_url?: string;
      protocol?: string;
      api_key?: string;
      metadata_vendor?: string;
    }) => Promise<ProviderTestResult>;
  } = {},
) {
  const [initialVendor, setInitialVendor] = createSignal(options.initialVendor ?? "");
  const [initialMode, setInitialMode] = createSignal<"catalog" | "custom" | undefined>(
    options.initialMode,
  );
  const [failure, setFailure] = createSignal<string | null>(options.failure ?? null);
  let submitted: CustomProviderInput | null = null;
  const onProvider = vi.fn(async (input: CustomProviderInput) => {
    submitted = input;
    return options.providerResult ?? true;
  });
  const view = render(() => (
    <ProviderConnectForm
      vendors={options.vendors ?? vendors}
      busy={false}
      failure={failure()}
      initialVendor={initialVendor() === "" ? undefined : initialVendor()}
      initialMode={initialMode()}
      onConnect={async () => true}
      onProvider={onProvider}
      onCancel={() => undefined}
      onPreviewProvider={options.onPreviewProvider}
      onTest={options.onTest}
      submitLabel="Connect Provider"
      showCancel={false}
    />
  ));
  return {
    ...view,
    setInitialVendor,
    setInitialMode,
    setFailure,
    onProvider,
    submitted: () => submitted,
  };
}

function input(container: HTMLElement, name: string, value: string) {
  const field = container.querySelector<HTMLInputElement | HTMLTextAreaElement>(`[name="${name}"]`);
  if (!field) throw new Error(`no ${name} field`);
  flush(() => fireEvent.input(field, { target: { value } }));
  return field;
}

function submit(container: HTMLElement) {
  const form = container.querySelector<HTMLFormElement>("form.provider-connect");
  if (!form) throw new Error("no connect form");
  flush(() => fireEvent.submit(form));
}

beforeEach(() => setLocale("en-US"));
afterEach(cleanup);

describe("ProviderConnectForm", () => {
  it("offers the official metadata under the base URL and lets it be changed", () => {
    const view = form({ initialMode: "custom" });
    input(view.container, "base_url", "https://api.acme.test/v1");
    input(view.container, "api_key", "sk-kept");
    // The offer is in the custom form itself, not behind Advanced.
    expect(view.container.querySelector('[name="metadata_vendor"]')).toBeNull();
    const use = view.getByRole("button", { name: "Use Acme metadata" });
    flush(() => fireEvent.click(use));
    expect(view.container.textContent).toContain("Using Acme metadata.");
    // Adopting metadata changes only that source; the typed secret stays.
    expect(view.container.querySelector<HTMLInputElement>('[name="api_key"]')?.value).toBe(
      "sk-kept",
    );
    flush(() => fireEvent.click(view.getByRole("button", { name: "Change" })));
    expect(view.getByRole("button", { name: "Use Acme metadata" })).toBeTruthy();
  });

  it("shows and hides the typed API key", () => {
    const view = form({ initialMode: "custom" });
    const key = view.container.querySelector<HTMLInputElement>('[name="api_key"]');
    if (!key) throw new Error("no API key field");
    expect(key.type).toBe("password");
    flush(() => fireEvent.click(view.getByRole("button", { name: "Show API key" })));
    expect(key.type).toBe("text");
    flush(() => fireEvent.click(view.getByRole("button", { name: "Hide API key" })));
    expect(key.type).toBe("password");
  });

  it("tests a custom connection in place and keeps the typed key", async () => {
    const onTest = vi.fn(async () => ({
      ok: true,
      latency_ms: 38,
      model_count: 2,
      models: ["acme-chat", "acme-small"],
    }));
    const view = form({ initialMode: "custom", onTest });
    input(view.container, "base_url", "https://api.acme.test/v1");
    input(view.container, "api_key", "sk-kept");
    flush(() => fireEvent.click(view.getByRole("button", { name: "Test connection" })));
    await waitFor(() => expect(view.getByText("Connection works · 38 ms (2 Models)")).toBeTruthy());
    expect(onTest).toHaveBeenCalledWith({
      base_url: "https://api.acme.test/v1",
      protocol: "chat_completions",
      api_key: "sk-kept",
    });
    expect(view.container.querySelector<HTMLInputElement>('[name="api_key"]')?.value).toBe(
      "sk-kept",
    );
  });

  it("names why a connection test was rejected without clearing the key", async () => {
    const onTest = vi.fn(async () => ({
      ok: false,
      latency_ms: 2,
      error_kind: "auth" as const,
    }));
    const view = form({ initialMode: "custom", onTest });
    input(view.container, "base_url", "https://api.acme.test/v1");
    input(view.container, "api_key", "sk-rejected");
    flush(() => fireEvent.click(view.getByRole("button", { name: "Test connection" })));
    await waitFor(() => expect(view.getByText("API key was rejected.")).toBeTruthy());
    expect(view.container.querySelector<HTMLInputElement>('[name="api_key"]')?.value).toBe(
      "sk-rejected",
    );
  });

  it("tests a catalog vendor with its own address and the typed key", async () => {
    const onTest = vi.fn(async () => ({ ok: true, latency_ms: 7 }));
    const view = form({ initialVendor: "acme", onTest });
    input(view.container, "api_key", "sk-catalog");
    flush(() => fireEvent.click(view.getByRole("button", { name: "Test connection" })));
    await waitFor(() => expect(view.getByText("Connection works · 7 ms")).toBeTruthy());
    expect(onTest).toHaveBeenCalledWith({
      base_url: "https://api.acme.test/v1",
      protocol: "chat_completions",
      api_key: "sk-catalog",
    });
  });

  it("clears a limit key instead of sending a zero", async () => {
    const view = form({ initialMode: "custom" });
    input(view.container, "base_url", "https://api.acme.test/v1");
    input(view.container, "api_key", "sk-test");
    input(view.container, "model", "acme-chat");
    flush(() => fireEvent.click(view.getByRole("button", { name: /Advanced/ })));
    input(view.container, "context_limit", "");
    input(view.container, "max_output", "");
    submit(view.container);
    await waitFor(() => expect(view.onProvider).toHaveBeenCalled());
    expect(view.submitted()?.overrides).toEqual({});
  });

  it("keeps the limit it did not clear", async () => {
    const view = form({ initialMode: "custom" });
    input(view.container, "base_url", "https://api.acme.test/v1");
    input(view.container, "api_key", "sk-test");
    input(view.container, "model", "acme-chat");
    flush(() => fireEvent.click(view.getByRole("button", { name: /Advanced/ })));
    input(view.container, "context_limit", "");
    input(view.container, "max_output", "4096");
    submit(view.container);
    await waitFor(() => expect(view.onProvider).toHaveBeenCalled());
    expect(view.submitted()?.overrides).toEqual({ max_output: 4096 });
  });

  it("fills the popular grid and reaches the rest of the directory", () => {
    const many = Array.from({ length: 13 }, (_, index) =>
      vendor(`vendor-${index}`, `Vendor ${String(index + 1).padStart(2, "0")}`),
    );
    const view = form({ vendors: many });
    const cards = () => view.container.querySelectorAll(".provider-catalog__card").length;
    expect(cards()).toBe(6);
    flush(() => fireEvent.click(view.getByRole("button", { name: "Show all Providers" })));
    expect(cards()).toBe(13);
    flush(() => fireEvent.click(view.getByRole("button", { name: "Show popular Providers" })));
    expect(cards()).toBe(6);
  });

  it("follows a surface that changes its starting choice", () => {
    const view = form({ initialVendor: "acme" });
    expect(view.container.textContent).toContain("Acme");
    flush(() => view.setInitialVendor("beta"));
    expect(view.container.textContent).toContain("Beta");
    expect(view.getByRole("button", { name: "Change Provider" })).toBeTruthy();
  });

  it("clears its starting choice when the surface asks for none", () => {
    const view = form({ initialVendor: "acme" });
    expect(view.container.textContent).toContain("Acme");
    flush(() => view.setInitialVendor(""));
    expect(view.queryByRole("button", { name: "Change Provider" })).toBeNull();
    expect(view.container.textContent).toContain("Pick a Provider from the catalog");
  });

  it("keeps a new vendor when the starting mode changes with it", () => {
    const view = form({ initialMode: "custom" });
    flush(() => {
      view.setInitialMode("catalog");
      view.setInitialVendor("beta");
    });
    expect(view.container.textContent).toContain("Beta");
    expect(view.getByRole("button", { name: "Change Provider" })).toBeTruthy();
    expect(view.container.querySelector('input[name="api_key"]')).not.toBeNull();
  });

  it("shows the Space's own refusal instead of a generic sentence", async () => {
    const view = form({
      initialMode: "custom",
      failure: "The API key was rejected.",
      providerResult: false,
    });
    input(view.container, "base_url", "https://api.acme.test/v1");
    input(view.container, "api_key", "sk-test");
    input(view.container, "model", "acme-chat");
    submit(view.container);
    await waitFor(() =>
      expect(view.container.querySelector(".provider-connect__error")?.textContent).toContain(
        "The API key was rejected.",
      ),
    );
  });
});
