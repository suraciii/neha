// The Deployment Web search section owns the Operator's hosted search
// backend, its SearXNG base URL, its price per 1,000 calls, and its sealed
// key. These tests pin the request bodies, the 0 = Free price, the key
// set/clear flow, and the diagnostic Test without a live Host.
import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { StoredWebSearchConfig, WebSearchConfigView, WebSearchTestResult } from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import type { AdminBillingController } from "../model/adminBillingActions";
import AdminWebSearchSection from "./AdminWebSearchSection";

function config(overrides: Partial<WebSearchConfigView> = {}): WebSearchConfigView {
  return { mode: "auto", provider: "auto", has_api_key: false, ...overrides };
}

function fakeController(
  initial: WebSearchConfigView,
  testResult: WebSearchTestResult = {
    ok: true,
    provider: "tavily",
    provider_name: "Tavily",
    result_count: 2,
  },
) {
  const [webSearch, setWebSearch] = createSignal<WebSearchConfigView | null>(initial);
  const [loadingWebSearch, setLoadingWebSearch] = createSignal(false);
  let saved = initial;
  const updateCalls: StoredWebSearchConfig[] = [];
  const keyCalls: string[] = [];
  let clearCalls = 0;
  const loadAdminWebSearch = vi.fn(async () => {
    setLoadingWebSearch(false);
    setWebSearch(saved);
  });
  const updateWebSearch = vi.fn(async (next: StoredWebSearchConfig) => {
    updateCalls.push(next);
    const providerChanged = saved.provider !== next.provider;
    const baseUrlChanged = (saved.base_url ?? "") !== (next.base_url ?? "");
    saved = {
      mode: next.mode,
      provider: next.provider,
      ...(next.base_url === undefined ? {} : { base_url: next.base_url }),
      ...(next.price_per_1k_micro_usd === undefined
        ? {}
        : { price_per_1k_micro_usd: next.price_per_1k_micro_usd }),
      has_api_key:
        next.provider === "searxng"
          ? false
          : providerChanged || baseUrlChanged
            ? false
            : saved.has_api_key,
    };
    setWebSearch(saved);
    return true;
  });
  const setWebSearchKey = vi.fn(async (apiKey: string) => {
    keyCalls.push(apiKey);
    saved = { ...saved, has_api_key: true };
    setWebSearch(saved);
    return true;
  });
  const clearWebSearchKey = vi.fn(async () => {
    clearCalls += 1;
    saved = { ...saved, has_api_key: false };
    setWebSearch(saved);
  });
  const testWebSearch = vi.fn(async () => testResult);
  const billing = {
    webSearch,
    loadingWebSearch,
    loadAdminWebSearch,
    updateWebSearch,
    setWebSearchKey,
    clearWebSearchKey,
    testWebSearch,
  } as unknown as AdminBillingController;
  return {
    billing,
    loadAdminWebSearch,
    updateWebSearch,
    setWebSearchKey,
    clearWebSearchKey,
    testWebSearch,
    updateCalls,
    keyCalls,
  };
}

function renderSection(billing: AdminBillingController) {
  return render(() => <AdminWebSearchSection billing={billing} busy={false} />);
}

function selectProvider(view: ReturnType<typeof render>, value: string) {
  const select = view.container.querySelector<HTMLSelectElement>(
    'select[name="deployment_web_search_provider"]',
  );
  if (!select) throw new Error("missing search backend select");
  flush(() => fireEvent.change(select, { target: { value } }));
}

function priceInput(view: ReturnType<typeof render>) {
  return view.container.querySelector<HTMLInputElement>(
    'input[name="deployment_web_search_price_usd"]',
  );
}

beforeEach(() => {
  setLocale("en-US");
});

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

describe("AdminWebSearchSection", () => {
  it("loads the saved backend and saves a SearXNG URL with a price", async () => {
    const fake = fakeController(config());
    const view = renderSection(fake.billing);

    await waitFor(() => expect(fake.loadAdminWebSearch).toHaveBeenCalled());
    const select = view.container.querySelector<HTMLSelectElement>(
      'select[name="deployment_web_search_provider"]',
    );
    if (!select) throw new Error("missing search backend select");
    expect(Array.from(select.options).map((option) => option.value)).toEqual([
      "auto",
      "deepseek",
      "tavily",
      "brave",
      "searxng",
    ]);
    // Automatic sets no price and needs no key.
    expect(priceInput(view)).toBeNull();
    expect(view.container.querySelector('input[name="deployment_web_search_key"]')).toBeNull();
    expect(
      view.getByText(
        "Automatic uses an enabled official DeepSeek Deployment Provider and ignores a dedicated key.",
      ),
    ).toBeTruthy();

    selectProvider(view, "searxng");
    const baseUrl = view.container.querySelector<HTMLInputElement>(
      'input[name="deployment_web_search_base_url"]',
    );
    if (!baseUrl) throw new Error("missing SearXNG base URL field");
    flush(() => fireEvent.input(baseUrl, { target: { value: "http://127.0.0.1:8888" } }));
    const price = priceInput(view);
    if (!price) throw new Error("missing price field");
    flush(() => fireEvent.input(price, { target: { value: "0.50" } }));
    flush(() => fireEvent.click(view.getByRole("button", { name: "Save" })));

    await waitFor(() => expect(fake.updateWebSearch).toHaveBeenCalledTimes(1));
    expect(fake.updateCalls[0]).toEqual({
      mode: "auto",
      provider: "searxng",
      base_url: "http://127.0.0.1:8888",
      price_per_1k_micro_usd: 500_000,
    });
    await waitFor(() =>
      expect(view.getByText("Current price: $0.50 per 1,000 searches")).toBeTruthy(),
    );
    expect(view.container.querySelector('input[name="deployment_web_search_key"]')).toBeNull();
  });

  it("lets a dedicated backend be Free and validates its price and SearXNG URL", async () => {
    const fake = fakeController(config({ provider: "deepseek", has_api_key: true }));
    const view = renderSection(fake.billing);
    await waitFor(() =>
      expect(
        view.container.querySelector('select[name="deployment_web_search_provider"]'),
      ).not.toBeNull(),
    );

    const price = priceInput(view);
    if (!price) throw new Error("missing price field");
    flush(() => fireEvent.input(price, { target: { value: "" } }));
    flush(() => fireEvent.click(view.getByRole("button", { name: "Save" })));
    expect(
      view.getByText("Enter a price from 0 to 1,000,000 USD per 1,000 searches."),
    ).toBeTruthy();
    expect(fake.updateWebSearch).not.toHaveBeenCalled();

    selectProvider(view, "searxng");
    flush(() => fireEvent.click(view.getByRole("button", { name: "Save" })));
    expect(view.getByText("Enter the SearXNG base URL.")).toBeTruthy();
    const baseUrl = view.container.querySelector<HTMLInputElement>(
      'input[name="deployment_web_search_base_url"]',
    );
    if (!baseUrl) throw new Error("missing SearXNG base URL field");
    flush(() => fireEvent.input(baseUrl, { target: { value: "ftp://search.example.com" } }));
    flush(() => fireEvent.click(view.getByRole("button", { name: "Save" })));
    expect(
      view.getByText(
        "Enter an http:// or https:// URL without credentials, a query, or a fragment.",
      ),
    ).toBeTruthy();
    expect(fake.updateWebSearch).not.toHaveBeenCalled();

    flush(() => fireEvent.input(baseUrl, { target: { value: "https://search.example.com" } }));
    flush(() => fireEvent.input(price, { target: { value: "0" } }));
    flush(() => fireEvent.click(view.getByRole("button", { name: "Save" })));
    await waitFor(() => expect(fake.updateWebSearch).toHaveBeenCalledTimes(1));
    expect(fake.updateCalls[0]).toEqual({
      mode: "auto",
      provider: "searxng",
      base_url: "https://search.example.com",
      price_per_1k_micro_usd: 0,
    });
    await waitFor(() => expect(view.getByText("Free ($0 per 1,000 searches)")).toBeTruthy());
  });

  it("saves and clears the sealed key without echoing it", async () => {
    const fake = fakeController(config({ provider: "tavily", has_api_key: false }));
    const view = renderSection(fake.billing);
    await waitFor(() =>
      expect(
        view.container.querySelector('input[name="deployment_web_search_key"]'),
      ).not.toBeNull(),
    );
    expect(view.getByText("No key saved")).toBeTruthy();

    const key = view.container.querySelector<HTMLInputElement>(
      'input[name="deployment_web_search_key"]',
    );
    if (!key) throw new Error("missing key field");
    flush(() => fireEvent.input(key, { target: { value: "tvly-secret-key" } }));
    flush(() => fireEvent.click(view.getByRole("button", { name: "Save key" })));
    await waitFor(() => expect(fake.setWebSearchKey).toHaveBeenCalledWith("tvly-secret-key"));
    await waitFor(() => expect(view.getByText("Key saved")).toBeTruthy());
    expect(view.container.textContent).not.toContain("tvly-secret-key");

    flush(() => fireEvent.click(view.getByRole("button", { name: "Clear key" })));
    flush(() => fireEvent.click(view.getByRole("button", { name: "Confirm clear" })));
    await waitFor(() => expect(fake.clearWebSearchKey).toHaveBeenCalledTimes(1));
    await waitFor(() => expect(view.getByText("No key saved")).toBeTruthy());
  });

  it("waits for the backend to be saved before a key can be set", async () => {
    const fake = fakeController(config());
    const view = renderSection(fake.billing);
    await waitFor(() =>
      expect(
        view.container.querySelector('select[name="deployment_web_search_provider"]'),
      ).not.toBeNull(),
    );
    selectProvider(view, "brave");
    const key = view.container.querySelector<HTMLInputElement>(
      'input[name="deployment_web_search_key"]',
    );
    if (!key) throw new Error("missing key field");
    expect(key.disabled).toBe(true);
    expect(view.getByText("Save the backend before you set its key.")).toBeTruthy();
    expect((view.getByRole("button", { name: "Save key" }) as HTMLButtonElement).disabled).toBe(
      true,
    );
  });

  it("tests the saved backend and shows the result count or its safe error", async () => {
    const fake = fakeController(config({ provider: "brave", has_api_key: true }), {
      ok: true,
      provider: "brave",
      provider_name: "Brave Search",
      result_count: 1,
    });
    const view = renderSection(fake.billing);
    await waitFor(() => expect(fake.loadAdminWebSearch).toHaveBeenCalled());

    flush(() => fireEvent.click(view.getByRole("button", { name: "Test" })));
    await waitFor(() => expect(fake.testWebSearch).toHaveBeenCalledTimes(1));
    await waitFor(() =>
      expect(view.container.querySelector('[data-web-search-test="ok"]')?.textContent).toContain(
        "Brave Search returned 1 result.",
      ),
    );

    cleanup();
    const failing = fakeController(config({ provider: "brave", has_api_key: true }), {
      ok: false,
      provider: "brave",
      provider_name: "Brave Search",
      result_count: 0,
      error: "the Brave backend rejected the request",
    });
    const failingView = renderSection(failing.billing);
    await waitFor(() => expect(failing.loadAdminWebSearch).toHaveBeenCalled());
    flush(() => fireEvent.click(failingView.getByRole("button", { name: "Test" })));
    await waitFor(() =>
      expect(
        failingView.container.querySelector('[data-web-search-test="error"]')?.textContent,
      ).toContain("the Brave backend rejected the request"),
    );
  });
});
