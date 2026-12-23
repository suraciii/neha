import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type {
  Commands,
  StoredWebSearchConfig,
  WebSearchConfigView,
  WebSearchSettingsView,
  WebSearchTestResult,
} from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import WebSearchSection from "./WebSearchSection";

function config(overrides: Partial<WebSearchConfigView> = {}): WebSearchConfigView {
  const hasApiKey = overrides.has_api_key ?? true;
  return {
    mode: "auto",
    provider: "deepseek",
    has_api_key: hasApiKey,
    has_dedicated_key: overrides.has_dedicated_key ?? hasApiKey,
    ...overrides,
  };
}

function settings(overrides: Partial<WebSearchSettingsView> = {}): WebSearchSettingsView {
  return {
    space: config(),
    personal: config({ mode: "prefer_native", provider: "auto", has_api_key: false }),
    effective: config(),
    can_edit_space: true,
    can_edit_personal: true,
    can_configure: true,
    ...overrides,
  };
}

const defaultTestResult: WebSearchTestResult = {
  ok: true,
  provider: "deepseek",
  provider_name: "DeepSeek Search",
  result_count: 3,
};

// A command surface that answers the read and records each write, applying
// the write to the next read so the summary reflects what was saved. The
// server drops a saved key when the provider or base URL changes, so the fake
// does the same.
function fakeCommands(
  initial: WebSearchSettingsView,
  options: { failRead?: boolean; testResult?: WebSearchTestResult } = {},
) {
  let current = initial;
  let failRead = options.failRead ?? false;
  const calls: { name: string; args: unknown }[] = [];
  const command = vi.fn(async (name: string, args?: unknown) => {
    calls.push({ name, args });
    if (name === "web_search_get") {
      if (failRead) {
        failRead = false;
        throw new Error("read failed");
      }
      return current;
    }
    if (name === "web_search_test") {
      return options.testResult ?? defaultTestResult;
    }
    if (name !== "space_web_search_set" && name !== "personal_web_search_set") {
      throw new Error(`unexpected command ${name}`);
    }
    const request = args as {
      config: StoredWebSearchConfig;
      api_key?: string;
      clear_api_key: boolean;
    };
    const previous = name === "space_web_search_set" ? current.space : current.personal;
    const slotChanged =
      previous === undefined ||
      previous.provider !== request.config.provider ||
      (previous.base_url ?? "") !== (request.config.base_url ?? "");
    const hasApiKey =
      request.config.provider === "searxng"
        ? false
        : request.api_key !== undefined
          ? true
          : request.clear_api_key || slotChanged
            ? false
            : previous.has_api_key;
    const stored: WebSearchConfigView = {
      mode: request.config.mode,
      provider: request.config.provider,
      ...(request.config.base_url === undefined ? {} : { base_url: request.config.base_url }),
      has_api_key: hasApiKey,
      has_dedicated_key: hasApiKey,
    };
    current =
      name === "space_web_search_set"
        ? { ...current, space: stored, effective: stored }
        : { ...current, personal: stored };
    return current;
  });
  return { commands: { command } as unknown as Commands, command, calls };
}

function renderSection(
  commands: Commands,
  scope: "space" | "personal" = "space",
  onNote = vi.fn(),
) {
  return render(() => <WebSearchSection scope={scope} shown commands={commands} onNote={onNote} />);
}

function expand(view: ReturnType<typeof render>) {
  const trigger = view.container.querySelector<HTMLElement>(
    ".web-search__fold .disclosure__trigger",
  );
  if (!trigger) throw new Error("missing Web search summary");
  flush(() => fireEvent.click(trigger));
}

function summaryOf(view: ReturnType<typeof render>, scope: "space" | "personal" = "space") {
  return (
    view.container.querySelector<HTMLElement>(`[data-web-search-summary="${scope}"]`)
      ?.textContent ?? ""
  );
}

beforeEach(() => {
  setLocale("en-US");
});

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

describe("WebSearchSection", () => {
  it("shows the current choice folded and saves a new mode", async () => {
    const { commands, command, calls } = fakeCommands(settings());
    const onNote = vi.fn();
    const view = renderSection(commands, "space", onNote);

    await waitFor(() => expect(summaryOf(view)).toBe("Automatic · DeepSeek Search · key saved"));
    await waitFor(() => expect(command).toHaveBeenCalledWith("web_search_get"));
    // The key itself is never in the view: only whether one is saved.
    expect(view.container.textContent).not.toContain("sk-");

    expand(view);
    const off = view.container.querySelector<HTMLInputElement>(
      'input[name="web_search_mode_space"][value="off"]',
    );
    if (!off) throw new Error("missing Off mode");
    flush(() => fireEvent.click(off));
    flush(() => fireEvent.click(view.getByRole("button", { name: "Save" })));

    await waitFor(() => expect(summaryOf(view)).toBe("Off"));
    expect(calls.at(-1)).toEqual({
      name: "space_web_search_set",
      args: {
        config: { mode: "off", provider: "deepseek" },
        clear_api_key: false,
      },
    });
    expect(onNote).toHaveBeenCalledWith("settings.webSearch.saved");
  });

  it("sends a new key as a write and clears a saved key when asked", async () => {
    const { commands, calls } = fakeCommands(settings());
    const view = renderSection(commands);
    await waitFor(() => expect(summaryOf(view)).toBe("Automatic · DeepSeek Search · key saved"));

    expand(view);
    const input = view.container.querySelector<HTMLInputElement>(
      'input[name="web_search_api_key"]',
    );
    if (!input) throw new Error("missing key field");
    expect(input.type).toBe("password");
    flush(() => fireEvent.input(input, { target: { value: "sk-new-key" } }));
    flush(() => fireEvent.click(view.getByRole("button", { name: "Save" })));
    await waitFor(() =>
      expect(calls.some((call) => call.name === "space_web_search_set")).toBe(true),
    );
    expect(calls.at(-1)).toEqual({
      name: "space_web_search_set",
      args: {
        config: { mode: "auto", provider: "deepseek" },
        api_key: "sk-new-key",
        clear_api_key: false,
      },
    });

    // Saving closes the fold; reopen it and clear the saved key: the key field
    // disables and the write carries clear_api_key without an api_key.
    await waitFor(() =>
      expect(
        view.container
          .querySelector(".web-search__fold .disclosure__trigger")
          ?.getAttribute("aria-expanded"),
      ).toBe("false"),
    );
    expand(view);
    flush(() => fireEvent.click(view.getByLabelText("Remove the saved key")));
    const cleared = view.container.querySelector<HTMLInputElement>(
      'input[name="web_search_api_key"]',
    );
    expect(cleared?.disabled).toBe(true);
    flush(() => fireEvent.click(view.getByRole("button", { name: "Save" })));
    await waitFor(() =>
      expect(calls.at(-1)?.args).toEqual({
        config: { mode: "auto", provider: "deepseek" },
        clear_api_key: true,
      }),
    );
    await waitFor(() => expect(summaryOf(view)).toBe("Automatic · DeepSeek Search · no key"));
  });

  it("offers all five providers and saves a SearXNG base URL without a key field", async () => {
    const { commands, calls } = fakeCommands(
      settings({ space: config({ provider: "auto", has_api_key: false }) }),
    );
    const view = renderSection(commands);
    await waitFor(() => expect(summaryOf(view)).toBe("Automatic"));

    expand(view);
    const select = view.container.querySelector<HTMLSelectElement>(
      'select[name="web_search_provider"]',
    );
    if (!select) throw new Error("missing provider select");
    expect(Array.from(select.options).map((option) => option.value)).toEqual([
      "auto",
      "deepseek",
      "tavily",
      "brave",
      "searxng",
    ]);

    flush(() => fireEvent.change(select, { target: { value: "searxng" } }));
    expect(view.container.querySelector('input[name="web_search_api_key"]')).toBeNull();
    const baseUrl = view.container.querySelector<HTMLInputElement>(
      'input[name="web_search_base_url"]',
    );
    if (!baseUrl) throw new Error("missing SearXNG base URL field");
    flush(() => fireEvent.input(baseUrl, { target: { value: "https://search.example.com/" } }));
    flush(() => fireEvent.click(view.getByRole("button", { name: "Save" })));

    await waitFor(() =>
      expect(summaryOf(view)).toBe("Automatic · SearXNG · https://search.example.com/"),
    );
    expect(calls.at(-1)).toEqual({
      name: "space_web_search_set",
      args: {
        config: { mode: "auto", provider: "searxng", base_url: "https://search.example.com/" },
        clear_api_key: false,
      },
    });
  });

  it("refuses a missing or non-http SearXNG base URL before writing", async () => {
    const { commands, command } = fakeCommands(
      settings({ space: config({ provider: "auto", has_api_key: false }) }),
    );
    const view = renderSection(commands);
    await waitFor(() => expect(summaryOf(view)).toBe("Automatic"));

    expand(view);
    const select = view.container.querySelector<HTMLSelectElement>(
      'select[name="web_search_provider"]',
    );
    if (!select) throw new Error("missing provider select");
    flush(() => fireEvent.change(select, { target: { value: "searxng" } }));
    flush(() => fireEvent.click(view.getByRole("button", { name: "Save" })));
    expect(view.getByText("Enter the SearXNG base URL.")).toBeTruthy();

    const baseUrl = view.container.querySelector<HTMLInputElement>(
      'input[name="web_search_base_url"]',
    );
    if (!baseUrl) throw new Error("missing SearXNG base URL field");
    flush(() => fireEvent.input(baseUrl, { target: { value: "ftp://search.example.com/" } }));
    flush(() => fireEvent.click(view.getByRole("button", { name: "Save" })));
    expect(
      view.getByText(
        "Enter an http:// or https:// URL without credentials, a query, or a fragment.",
      ),
    ).toBeTruthy();
    expect(command.mock.calls.filter(([name]) => name === "space_web_search_set")).toHaveLength(0);
  });

  it("says a saved key is dropped when the provider changes, and saves the new provider", async () => {
    const { commands, calls } = fakeCommands(settings());
    const view = renderSection(commands);
    await waitFor(() => expect(summaryOf(view)).toBe("Automatic · DeepSeek Search · key saved"));

    expand(view);
    const select = view.container.querySelector<HTMLSelectElement>(
      'select[name="web_search_provider"]',
    );
    if (!select) throw new Error("missing provider select");
    flush(() => fireEvent.change(select, { target: { value: "tavily" } }));
    expect(view.getByText("Tavily API key")).toBeTruthy();
    expect(
      view.getByText(
        "The saved key will be removed when you save because the provider changes. Enter a new key for the new provider.",
      ),
    ).toBeTruthy();
    expect(view.queryByLabelText("Remove the saved key")).toBeNull();

    flush(() => fireEvent.click(view.getByRole("button", { name: "Save" })));
    await waitFor(() => expect(summaryOf(view)).toBe("Automatic · Tavily · no key"));
    expect(calls.at(-1)).toEqual({
      name: "space_web_search_set",
      args: {
        config: { mode: "auto", provider: "tavily" },
        clear_api_key: false,
      },
    });
  });

  it("tests the saved Space configuration and shows the result count", async () => {
    const { commands, command } = fakeCommands(settings(), {
      testResult: {
        ok: true,
        provider: "brave",
        provider_name: "Brave Search",
        result_count: 4,
      },
    });
    const view = renderSection(commands);
    await waitFor(() => expect(summaryOf(view)).toBe("Automatic · DeepSeek Search · key saved"));

    expand(view);
    flush(() => fireEvent.click(view.getByRole("button", { name: "Test" })));
    await waitFor(() =>
      expect(command).toHaveBeenCalledWith("web_search_test", { personal: false }),
    );
    await waitFor(() =>
      expect(view.container.querySelector('[data-web-search-test="ok"]')?.textContent).toContain(
        "Brave Search returned 4 results.",
      ),
    );
    // The test never turns a key back into the page.
    expect(view.container.textContent).not.toContain("sk-");
  });

  it("tests the Personal configuration for the Personal scope and shows a safe failure", async () => {
    const { commands, command } = fakeCommands(
      settings({
        personal: config({ provider: "tavily", has_api_key: true }),
      }),
      {
        testResult: {
          ok: false,
          provider: "tavily",
          provider_name: "Tavily",
          result_count: 0,
          error: "the Tavily backend has no usable API key",
        },
      },
    );
    const view = renderSection(commands, "personal");
    await waitFor(() => expect(summaryOf(view, "personal")).toBe("Automatic · Tavily · key saved"));

    expand(view);
    expect(view.container.querySelector('select[name="web_search_provider"]')).not.toBeNull();
    flush(() => fireEvent.click(view.getByRole("button", { name: "Test" })));
    await waitFor(() =>
      expect(command).toHaveBeenCalledWith("web_search_test", { personal: true }),
    );
    await waitFor(() =>
      expect(view.container.querySelector('[data-web-search-test="error"]')?.textContent).toContain(
        "the Tavily backend has no usable API key",
      ),
    );
  });

  it("stays read-only without edit permission", async () => {
    const { commands } = fakeCommands(
      settings({ can_edit_space: false, effective: config({ mode: "prefer_native" }) }),
    );
    const view = renderSection(commands);
    await waitFor(() => expect(summaryOf(view)).toBe("Automatic · DeepSeek Search · key saved"));
    expand(view);
    expect(view.getByText("Only a Space Admin can change web search settings.")).toBeTruthy();
    expect(view.queryByRole("button", { name: "Save" })).toBeNull();
    expect(view.queryByRole("button", { name: "Test" })).toBeNull();
    expect(view.container.querySelector('input[name="web_search_api_key"]')).toBeNull();
  });

  it("offers a retry when the read fails", async () => {
    const { commands, command } = fakeCommands(settings(), { failRead: true });
    const view = renderSection(commands);
    await waitFor(() => expect(summaryOf(view)).toBe("Unavailable"));
    expand(view);
    expect(view.getByText("Web search settings could not be read.")).toBeTruthy();
    flush(() => fireEvent.click(view.getByRole("button", { name: "Try again" })));
    await waitFor(() => expect(summaryOf(view)).toBe("Automatic · DeepSeek Search · key saved"));
    expect(command.mock.calls.filter(([name]) => name === "web_search_get")).toHaveLength(2);
  });

  it("shows and clears a DeepSeek Search key saved under Automatic", async () => {
    const autoKey = config({ provider: "auto", has_api_key: true, has_dedicated_key: true });
    const { commands, calls } = fakeCommands(settings({ space: autoKey, effective: autoKey }));
    const view = renderSection(commands);
    await waitFor(() => expect(summaryOf(view)).toBe("Automatic · key saved"));
    expand(view);
    expect(view.getByText("DeepSeek Search API key")).toBeTruthy();
    expect(view.getByText("A key is saved. Leave this empty to keep it.")).toBeTruthy();

    const select = view.container.querySelector<HTMLSelectElement>(
      'select[name="web_search_provider"]',
    );
    if (!select) throw new Error("missing provider select");
    // Automatic and DeepSeek Search share one slot, so the key stays put and
    // no removal warning appears when switching between them.
    flush(() => fireEvent.change(select, { target: { value: "deepseek" } }));
    expect(view.queryByText(/The saved key will be removed when you save/)).toBeNull();
    expect(view.getByLabelText("Remove the saved key")).toBeTruthy();
    flush(() => fireEvent.change(select, { target: { value: "auto" } }));
    expect(view.queryByText(/The saved key will be removed when you save/)).toBeNull();
    expect(view.getByLabelText("Remove the saved key")).toBeTruthy();

    flush(() => fireEvent.click(view.getByLabelText("Remove the saved key")));
    flush(() => fireEvent.click(view.getByRole("button", { name: "Save" })));
    await waitFor(() =>
      expect(calls.at(-1)).toEqual({
        name: "space_web_search_set",
        args: { config: { mode: "auto", provider: "auto" }, clear_api_key: true },
      }),
    );
    await waitFor(() => expect(summaryOf(view)).toBe("Automatic"));
  });

  it("warns only when a provider change actually moves the key slot", async () => {
    const { commands } = fakeCommands(settings());
    const view = renderSection(commands);
    await waitFor(() => expect(summaryOf(view)).toBe("Automatic · DeepSeek Search · key saved"));
    expand(view);
    const select = view.container.querySelector<HTMLSelectElement>(
      'select[name="web_search_provider"]',
    );
    if (!select) throw new Error("missing provider select");

    // DeepSeek Search to Automatic: same slot, keep the key.
    flush(() => fireEvent.change(select, { target: { value: "auto" } }));
    expect(view.queryByText(/The saved key will be removed when you save/)).toBeNull();
    expect(view.getByLabelText("Remove the saved key")).toBeTruthy();

    // Automatic to Tavily: different slot, so the key will be dropped.
    flush(() => fireEvent.change(select, { target: { value: "tavily" } }));
    expect(
      view.getByText(
        "The saved key will be removed when you save because the provider changes. Enter a new key for the new provider.",
      ),
    ).toBeTruthy();
    expect(view.queryByLabelText("Remove the saved key")).toBeNull();
  });

  it("shows no effective line when the displayed choice is unchanged", async () => {
    const { commands } = fakeCommands(
      settings({
        space: config({ provider: "auto", has_api_key: false, has_dedicated_key: false }),
        personal: undefined,
        effective: config({ provider: "auto", has_api_key: true, has_dedicated_key: false }),
      }),
    );
    const view = renderSection(commands);
    await waitFor(() => expect(summaryOf(view)).toBe("Automatic"));
    expand(view);
    // A reused Provider key changes has_api_key, not the displayed line; the
    // fold must not repeat "Runs you start here use: Automatic".
    expect(view.queryByText(/Runs you start here use:/)).toBeNull();
  });

  it("names an effective choice that differs from the stored one", async () => {
    const { commands } = fakeCommands(
      settings({
        space: config({ provider: "auto", has_api_key: false, has_dedicated_key: false }),
        personal: undefined,
        effective: config({
          mode: "prefer_native",
          provider: "auto",
          has_api_key: false,
          has_dedicated_key: false,
        }),
      }),
    );
    const view = renderSection(commands);
    await waitFor(() => expect(summaryOf(view)).toBe("Automatic"));
    expand(view);
    expect(
      view.getByText("Runs you start here use: Prefer the Model's built-in search"),
    ).toBeTruthy();
  });

  it("mentions the SearXNG keyless backend once in the field hints", async () => {
    const { commands } = fakeCommands(
      settings({
        space: config({
          provider: "searxng",
          base_url: "https://search.example.com",
          has_api_key: false,
          has_dedicated_key: false,
        }),
        personal: undefined,
        effective: config({
          provider: "searxng",
          base_url: "https://search.example.com",
          has_api_key: false,
          has_dedicated_key: false,
        }),
      }),
    );
    const view = renderSection(commands);
    await waitFor(() =>
      expect(summaryOf(view)).toBe("Automatic · SearXNG · https://search.example.com"),
    );
    expand(view);
    expect(
      view.getByText("Uses your SearXNG instance. Enter its Base URL; SearXNG needs no API key."),
    ).toBeTruthy();
    expect(view.queryByText(/No API key is needed\./)).toBeNull();
    const text = view.container.textContent ?? "";
    expect(text.match(/needs no API key|No API key is needed/g)).toHaveLength(1);
  });

  it("uses the preferred-search wording in Chinese", async () => {
    flush(() => setLocale("zh-CN"));
    const { commands } = fakeCommands(settings());
    const view = renderSection(commands);
    await waitFor(() => expect(summaryOf(view)).toBe("自动 · DeepSeek 搜索 · 密钥已保存"));
    expand(view);
    expect(view.getByText("优先使用模型自带搜索")).toBeTruthy();
    expect(view.queryByText("先使用模型自带搜索")).toBeNull();
  });
});
