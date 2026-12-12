import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import {
  ApiError,
  type CatalogVendor,
  type ProviderPreviewResult,
  type ProviderProtocol,
  type ProviderTestResult,
} from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import { declValue, findRules } from "@/test/cssAudit";
import ProviderConnectForm, {
  type CustomProviderInput,
  vendorConnectArguments,
} from "./ProviderConnectForm";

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
const directory = Array.from({ length: 13 }, (_, index) =>
  vendor(`vendor-${index}`, `Vendor ${index}`),
);

function form(
  options: {
    vendors?: CatalogVendor[];
    initialVendor?: string;
    initialMode?: "catalog" | "custom";
    onboarding?: boolean;
    failure?: string | null;
    providerResult?: boolean;
    onPreviewProvider?: () => Promise<ProviderPreviewResult>;
    previewError?: unknown;
    testResult?: ProviderTestResult | Promise<ProviderTestResult>;
  } = {},
) {
  const [initialVendor, setInitialVendor] = createSignal(options.initialVendor ?? "");
  const [initialMode, setInitialMode] = createSignal<"catalog" | "custom" | undefined>(
    options.initialMode,
  );
  const [failure, setFailure] = createSignal<string | null>(options.failure ?? null);
  let submitted: CustomProviderInput | null = null;
  let tested: { baseUrl: string; apiKey: string; protocol: ProviderProtocol } | null = null;
  const testResult = options.testResult;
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
      onboarding={options.onboarding}
      onConnect={async () => true}
      onProvider={onProvider}
      onCancel={() => undefined}
      onPreviewProvider={
        options.previewError === undefined
          ? options.onPreviewProvider
          : async () => {
              throw options.previewError;
            }
      }
      onTestProvider={
        testResult === undefined
          ? undefined
          : (input) => {
              tested = input;
              return Promise.resolve(testResult);
            }
      }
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
    tested: () => tested,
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

  it("never carries a revealed key or its visibility to another Provider", () => {
    const view = form({ initialVendor: "acme", onboarding: true });
    const click = (name: string) =>
      flush(() => fireEvent.click(view.getByRole("button", { name })));
    const key = () => view.getByLabelText<HTMLInputElement>("API key");
    input(view.container, "api_key", "sk-test");
    click("Show API key");
    click("Change Provider");
    click("Beta");
    expect(key().value).toBe("");
    expect(key().type).toBe("password");
    click("Show API key");
    click("Change Provider");
    click("Custom endpoint");
    expect(key().type).toBe("password");
    click("Show API key");
    click("Back");
    click("Acme");
    expect(key().type).toBe("password");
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

  it("keeps focus in the first-run flow when switching and returning to Provider choices", async () => {
    const view = form({ vendors: directory, onboarding: true });
    const button = (name: string) => view.getByRole("button", { name });
    async function click(name: string) {
      flush(() => fireEvent.click(button(name)));
      await Promise.resolve();
    }

    await click("More providers…");
    expect(document.activeElement).toBe(
      view.getByRole("searchbox", { name: "Search all Providers" }),
    );
    await click("Back");
    expect(document.activeElement).toBe(button("More providers…"));
    await click("Vendor 3");
    await click("Change Provider");
    expect(document.activeElement).toBe(button("Vendor 3"));
    await click("More providers…");
    await click("Vendor 12");
    await click("Change Provider");
    expect(document.activeElement).toBe(button("More providers…"));
    await click("Custom endpoint");
    expect(document.activeElement).toBe(view.getByRole("textbox", { name: /Base URL/ }));
    await click("Back");
    expect(document.activeElement).toBe(button("Custom endpoint"));
  });

  it("fills the popular grid and reaches the rest of the directory", () => {
    const view = form({ vendors: directory });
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

  it.each(["custom", "catalog"] as const)(
    "points an empty %s connection test to its address until corrected",
    async (mode) => {
      const view = form({
        vendors: [vendor("acme", "Acme")],
        initialMode: mode,
        initialVendor: mode === "catalog" ? "acme" : undefined,
        testResult: { ok: true, status: "ok", latency_ms: 5 },
      });
      flush(() => fireEvent.click(view.getByRole("button", { name: "Test connection" })));
      const address = view.getByRole("textbox", { name: /Base URL/ });
      await waitFor(() => expect(document.activeElement).toBe(address));
      expect(view.tested()).toBeNull();
      expect(view.getByRole("alert").textContent).toBe("Enter a base URL to test the connection.");
      flush(() => fireEvent.input(address, { target: { value: "https://api.acme.test/v1" } }));
      expect(view.queryByRole("alert")).toBeNull();
      expect(address.getAttribute("aria-invalid")).toBe("false");
    },
  );

  it("discards a pending connection test when the reader switches Providers", async () => {
    let finish!: (result: ProviderTestResult) => void;
    const testResult = new Promise<ProviderTestResult>((resolve) => {
      finish = resolve;
    });
    const view = form({
      initialVendor: "acme",
      onboarding: true,
      testResult,
    });
    const click = (name: string) =>
      flush(() => fireEvent.click(view.getByRole("button", { name })));
    click("Test connection");
    click("Change Provider");
    click("Beta");
    finish({ ok: true, status: "ok", latency_ms: 5 });
    await testResult;
    flush();
    expect(view.container.textContent).not.toContain("Connection OK");
    expect(view.getByRole<HTMLButtonElement>("button", { name: "Test connection" }).disabled).toBe(
      false,
    );
  });

  it("tests a catalog connection with the preset address", async () => {
    const view = form({
      initialVendor: "acme",
      testResult: { ok: true, status: "ok", latency_ms: 5, model_count: 2 },
    });
    input(view.container, "api_key", "sk-test");
    flush(() => fireEvent.click(view.getByRole("button", { name: "Test connection" })));
    await waitFor(() =>
      expect(view.container.textContent).toContain("Connection OK · 5ms · 2 models"),
    );
    expect(view.tested()?.baseUrl).toBe("https://api.acme.test/v1");
    expect(view.tested()?.protocol).toBe("chat_completions");
    input(view.container, "api_key", "sk-new");
    expect(view.container.textContent).not.toContain("Connection OK");
  });

  it("keeps the optional Provider name under Advanced and passes it when filled", async () => {
    const view = form({ initialMode: "custom" });
    expect(view.container.querySelector('[name="provider_name"]')).toBeNull();
    flush(() => fireEvent.click(view.getByRole("button", { name: /Advanced/ })));
    input(view.container, "provider_name", "Atlas");
    input(view.container, "base_url", "https://api.acme.test/v1");
    input(view.container, "api_key", "sk-test");
    input(view.container, "model", "acme-chat");
    submit(view.container);
    await waitFor(() => expect(view.onProvider).toHaveBeenCalled());
    expect(view.submitted()?.name).toBe("Atlas");
  });

  it("hides Submit before a vendor is picked, focuses API key, and links docs when picked", async () => {
    const withDoc: CatalogVendor = {
      ...vendor("openai", "OpenAI", "https://api.openai.com/v1"),
      doc: "https://platform.openai.com/api-keys",
    };
    const view = form({ vendors: [withDoc] });
    expect(view.container.querySelector('button[type="submit"]')).toBeNull();

    flush(() => fireEvent.click(view.getByRole("button", { name: /OpenAI/ })));
    const key = view.container.querySelector<HTMLInputElement>('input[name="api_key"]');
    if (!key) throw new Error("no API key input");
    await waitFor(() => expect(document.activeElement).toBe(key));
    const docLink = view.container.querySelector<HTMLAnchorElement>(".provider-key-field__doc");
    expect(docLink?.href).toBe("https://platform.openai.com/api-keys");
    const submitBtn = view.container.querySelector<HTMLButtonElement>('button[type="submit"]');
    expect(submitBtn?.disabled).toBe(true);

    input(view.container, "api_key", "sk-live");
    expect(submitBtn?.disabled).toBe(false);
  });

  it("omits the API key docs link for non-https vendor doc URLs", () => {
    const unsafeDoc: CatalogVendor = {
      ...vendor("acme", "Acme", "https://api.acme.test/v1"),
      doc: "javascript:alert(1)",
    };
    const httpDoc: CatalogVendor = {
      ...vendor("beta", "Beta", "https://api.beta.test/v1"),
      doc: "http://beta.test/keys",
    };
    const view = form({ vendors: [unsafeDoc, httpDoc] });
    flush(() => fireEvent.click(view.getByRole("button", { name: /Acme/ })));
    expect(view.container.querySelector(".provider-key-field__doc")).toBeNull();
    flush(() => fireEvent.click(view.getByRole("button", { name: "Change Provider" })));
    flush(() => fireEvent.click(view.getByRole("button", { name: /Beta/ })));
    expect(view.container.querySelector(".provider-key-field__doc")).toBeNull();
  });

  it("prioritizes real mainstream selectable vendors over alphabetical entries", () => {
    const directory = [
      vendor("302ai", "302.AI"),
      vendor("abacus", "Abacus"),
      vendor("abliterated", "AbliteratedLLM"),
      vendor("openai", "OpenAI"),
      vendor("anthropic", "Anthropic"),
      vendor("deepseek", "DeepSeek"),
      vendor("siliconflow", "SiliconFlow"),
      vendor("alibaba", "Alibaba"),
      vendor("moonshotai", "Moonshot AI"),
      vendor("zhipuai", "Zhipu AI"),
      vendor("volcengine", "Volcengine"),
      vendor("fireworks-ai", "Fireworks AI"),
      vendor("minimax", "MiniMax"),
    ];
    const view = form({ vendors: directory });
    const names = [...view.container.querySelectorAll(".provider-catalog__card-name")].map((n) =>
      n.textContent?.trim(),
    );
    expect(names).toEqual([
      "OpenAI",
      "Anthropic",
      "DeepSeek",
      "SiliconFlow",
      "Alibaba",
      "Moonshot AI",
    ]);
  });

  it("turns only the field that failed red", () => {
    const view = form({ initialMode: "custom" });
    input(view.container, "base_url", "https://api.acme.test/v1");
    input(view.container, "api_key", "sk-test");
    submit(view.container);
    const key = view.container.querySelector<HTMLInputElement>('input[name="api_key"]');
    const model = view.container.querySelector<HTMLTextAreaElement>('textarea[name="model"]');
    expect(key?.getAttribute("aria-invalid")).toBe("false");
    expect(model?.getAttribute("aria-invalid")).toBe("true");

    input(view.container, "base_url", "");
    submit(view.container);
    expect(
      view.container
        .querySelector<HTMLInputElement>('input[name="base_url"]')
        ?.getAttribute("aria-invalid"),
    ).toBe("true");
    expect(key?.getAttribute("aria-invalid")).toBe("false");
  });

  it("shows a structured probe answer and keeps the entered key", async () => {
    const view = form({
      initialMode: "custom",
      testResult: { ok: false, status: "auth_failed", http_status: 401, latency_ms: 20 },
    });
    input(view.container, "base_url", "https://api.acme.test/v1");
    input(view.container, "api_key", "sk-secret");
    flush(() => fireEvent.click(view.getByRole("button", { name: "Test connection" })));
    await waitFor(() =>
      expect(view.container.textContent).toContain("The API key was rejected (HTTP 401)"),
    );
    expect(view.container.querySelector<HTMLInputElement>('input[name="api_key"]')?.value).toBe(
      "sk-secret",
    );
  });

  it("passes a preview failure's own words to the reader", async () => {
    const view = form({
      initialMode: "custom",
      previewError: new ApiError(400, "invalid_argument", "the endpoint's Model list is not JSON"),
    });
    input(view.container, "base_url", "https://api.acme.test/v1");
    input(view.container, "api_key", "sk-test");
    flush(() => fireEvent.click(view.getByRole("button", { name: "Fetch available models" })));
    await waitFor(() =>
      expect(view.container.textContent).toContain("the endpoint's Model list is not JSON"),
    );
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

  it("curates live vendor Models in a collapsed allowlist and sends enabledModels", async () => {
    const onConnect = vi.fn(async () => true);
    const preview: ProviderPreviewResult = {
      vendor: "acme",
      protocol: "chat_completions",
      base_url: "https://api.acme.test/v1",
      metadata_vendor: "acme",
      discovery_mode: "discover",
      default_model: "acme-pro",
      models: Array.from({ length: 12 }, (_, index) => ({
        name: index === 0 ? "acme-pro" : `acme-m${index}`,
        context_limit: 128_000,
        max_output: 8_192,
        reads_images: true,
        thinks: false,
        tools: index !== 11,
        thinking: null,
        thinking_levels: [],
        source: { kind: "discovered" as const },
        overrides: {},
        display_name: null,
        status: null,
        release_date: null,
        metadata_unavailable: false,
      })),
    };
    const onPreviewProvider = vi.fn(async () => preview);
    const view = render(() => (
      <ProviderConnectForm
        vendors={vendors}
        busy={false}
        initialVendor="acme"
        onConnect={onConnect}
        onProvider={async () => true}
        onCancel={() => undefined}
        onPreviewProvider={onPreviewProvider}
        submitLabel="Connect Provider"
        showCancel={false}
      />
    ));

    // Vendor card & picked header never claim misleading static catalog counts.
    expect(view.container.textContent).not.toContain("1 Models");
    input(view.container, "api_key", "sk-live-key-123");
    flush(() => fireEvent.click(view.getByRole("button", { name: "Fetch available models" })));
    await waitFor(() =>
      expect(view.container.textContent).toContain("Found 12 Models · Default: acme-pro"),
    );
    expect(view.container.querySelector(".provider-preview__list")).toBeNull();

    // Expand Choose Models (>10 models reveals search + hidden-selected indicator).
    flush(() => fireEvent.click(view.getByRole("button", { name: "Choose Models" })));
    const search = view.container.querySelector<HTMLInputElement>('[name="discovery_search"]');
    expect(search).not.toBeNull();
    flush(() => fireEvent.click(view.getByRole("button", { name: "Only default" })));
    expect(view.getByRole("button", { name: "Connect & enable 1 Models" })).toBeTruthy();

    // Searching away from the selected default surfaces the hidden-selected count.
    input(view.container, "discovery_search", "acme-m5");
    expect(view.container.textContent).toContain("1 selected hidden by search.");

    submit(view.container);
    await waitFor(() => expect(onConnect).toHaveBeenCalled());
    expect(onConnect).toHaveBeenCalledWith(
      expect.objectContaining({
        vendor: "acme",
        apiKey: "sk-live-key-123",
        discover: true,
        enabledModels: ["acme-pro"],
        defaultModel: "acme-pro",
      }),
    );
  });

  it("blocks submit when only non-tool Models remain enabled and discloses catalog fallback", async () => {
    const preview: ProviderPreviewResult = {
      vendor: "acme",
      protocol: "chat_completions",
      base_url: "https://api.acme.test/v1",
      metadata_vendor: null,
      discovery_mode: "catalog",
      default_model: "acme-chat",
      models: [
        {
          name: "acme-chat",
          context_limit: 128_000,
          max_output: 8_192,
          reads_images: false,
          thinks: false,
          tools: true,
          thinking: null,
          thinking_levels: [],
          source: { kind: "catalog", vendor: "acme", model: "acme-chat" },
          overrides: {},
          display_name: null,
          status: null,
          release_date: null,
          metadata_unavailable: false,
        },
        {
          name: "acme-text-only",
          context_limit: 32_000,
          max_output: 4_096,
          reads_images: false,
          thinks: false,
          tools: false,
          thinking: null,
          thinking_levels: [],
          source: { kind: "catalog", vendor: "acme", model: "acme-text-only" },
          overrides: {},
          display_name: null,
          status: null,
          release_date: null,
          metadata_unavailable: false,
        },
      ],
    };
    const view = form({
      initialVendor: "acme",
      onPreviewProvider: async () => preview,
    });
    input(view.container, "api_key", "sk-test");
    flush(() => fireEvent.click(view.getByRole("button", { name: "Fetch available models" })));
    await waitFor(() =>
      expect(view.container.textContent).toContain("Endpoint has no Model listing"),
    );

    flush(() => fireEvent.click(view.getByRole("button", { name: "Choose Models" })));
    const chatBox = view.container.querySelector<HTMLInputElement>('[name="discover_acme-chat"]');
    if (!chatBox) throw new Error("no acme-chat checkbox");
    flush(() => fireEvent.click(chatBox));
    expect(view.container.textContent).toContain("Keep at least one tool-capable Model enabled.");
    expect(view.container.querySelector<HTMLButtonElement>('button[type="submit"]')?.disabled).toBe(
      true,
    );
    // Only default stays enabled when a non-default model is selected so the user can recover in one click.
    const onlyDefault = view.getByRole("button", { name: "Only default" }) as HTMLButtonElement;
    expect(onlyDefault.disabled).toBe(false);
    flush(() => fireEvent.click(onlyDefault));
    expect(view.container.querySelector<HTMLButtonElement>('button[type="submit"]')?.disabled).toBe(
      false,
    );
  });

  it("auto-previews only preset vendors, cancels pending timers on manual fetch, and keeps selections after failed submit", async () => {
    vi.useFakeTimers();
    try {
      const preview: ProviderPreviewResult = {
        vendor: "acme",
        protocol: "chat_completions",
        base_url: "https://api.acme.test/v1",
        metadata_vendor: "acme",
        discovery_mode: "discover",
        default_model: "acme-pro",
        models: [
          {
            name: "acme-pro",
            context_limit: 128_000,
            max_output: 8_192,
            reads_images: true,
            thinks: false,
            tools: true,
            thinking: null,
            thinking_levels: [],
            source: { kind: "discovered" },
            overrides: {},
            display_name: null,
            status: null,
            release_date: null,
            metadata_unavailable: false,
          },
          {
            name: "acme-mini",
            context_limit: 64_000,
            max_output: 4_096,
            reads_images: false,
            thinks: false,
            tools: true,
            thinking: null,
            thinking_levels: [],
            source: { kind: "discovered" },
            overrides: {},
            display_name: null,
            status: null,
            release_date: null,
            metadata_unavailable: false,
          },
        ],
      };
      const [busy, setBusy] = createSignal(false);
      const onPreviewProvider = vi.fn(async () => preview);
      const onConnect = vi.fn(async () => {
        setBusy(true);
        setBusy(false);
        return false;
      });
      const view = render(() => (
        <ProviderConnectForm
          vendors={vendors}
          busy={busy()}
          initialVendor="acme"
          onConnect={onConnect}
          onProvider={async () => true}
          onCancel={() => undefined}
          onPreviewProvider={onPreviewProvider}
          submitLabel="Connect Provider"
          showCancel={false}
        />
      ));

      // Entering a preset vendor key schedules a debounced preview; clicking Fetch
      // immediately cancels the pending timer so only one probe runs.
      input(view.container, "api_key", "sk-live-123456");
      flush(() => fireEvent.click(view.getByRole("button", { name: "Fetch available models" })));
      await Promise.resolve();
      await vi.advanceTimersByTimeAsync(600);
      expect(onPreviewProvider).toHaveBeenCalledTimes(1);

      // Curate down to 1 model, submit and fail (busy true -> false): must NOT
      // re-probe or wipe the curated allowlist.
      flush(() => fireEvent.click(view.getByRole("button", { name: "Choose Models" })));
      const mini = view.container.querySelector<HTMLInputElement>('[name="discover_acme-mini"]');
      if (!mini) throw new Error("no acme-mini checkbox");
      flush(() => fireEvent.click(mini));
      expect(view.getByRole("button", { name: "Connect & enable 1 Models" })).toBeTruthy();

      submit(view.container);
      await Promise.resolve();
      await vi.advanceTimersByTimeAsync(600);
      expect(onPreviewProvider).toHaveBeenCalledTimes(1);
      expect(view.getByRole("button", { name: "Connect & enable 1 Models" })).toBeTruthy();

      // Typing a Base URL override in Advanced never auto-transmits the API key.
      flush(() => fireEvent.click(view.getByRole("button", { name: /Advanced/ })));
      input(view.container, "connect_base_url", "https://my-proxy.co");
      await vi.advanceTimersByTimeAsync(600);
      expect(onPreviewProvider).toHaveBeenCalledTimes(1);
    } finally {
      vi.useRealTimers();
    }
  });

  it("omits thinking level for Personal Providers and hides the Space thinking control", () => {
    const args = vendorConnectArguments({
      vendor: "acme",
      apiKey: "sk-personal",
      baseUrl: null,
      protocol: null,
      thinking: "high",
      personal: true,
      defaultModel: "acme-pro",
    });
    expect(args.personal).toBe(true);
    expect(args.thinking).toBeUndefined();
    expect(args.default_model).toBeUndefined();

    const view = render(() => (
      <ProviderConnectForm
        vendors={vendors}
        busy={false}
        initialVendor="acme"
        personal
        onConnect={async () => true}
        onProvider={async () => true}
        onCancel={() => undefined}
        submitLabel="Connect Provider"
      />
    ));
    flush(() => fireEvent.click(view.getByRole("button", { name: /Advanced/ })));
    expect(view.container.querySelector('select[name="connect_thinking"]')).toBeNull();
  });

  it("keeps scrolling model preview rows non-shrinking and aligns monospace inputs optically", () => {
    const listRule = findRules(".provider-preview__list", {
      path: "shared/ui/ProviderConnectForm/ProviderConnectForm.css",
    })[0];
    const rowRule = findRules(".check.provider-preview__row--pick", {
      path: "shared/ui/ProviderConnectForm/ProviderConnectForm.css",
    })[0];
    expect(listRule && declValue(listRule, "display")).toBe("flex");
    expect(listRule && declValue(listRule, "flex-direction")).toBe("column");
    expect(rowRule && declValue(rowRule, "flex")).toBe("none");

    const monoRule = findRules(".input.mono", { path: "shared/styles/primitives.css" })[0];
    expect(monoRule && declValue(monoRule, "font-size")).toBe("var(--text-sm)");
  });
});
