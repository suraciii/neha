import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type {
  CatalogVendor,
  PreviewModel,
  Provider,
  ProviderPreviewResult,
  ProviderProtocol,
  ProviderTestResult,
} from "@/shared/api";
import { ApiError } from "@/shared/http";
import { setLocale } from "@/shared/i18n";
import { popularVendorOrder } from "@/shared/lib/domain";
import ProviderConnectForm, {
  type CustomProviderInput,
  customProviderArguments,
  type ProviderConnectInput,
  vendorConnectArguments,
} from "./ProviderConnectForm";

function vendor(
  id: string,
  name: string,
  api: string | null = null,
  doc: string | null = null,
): CatalogVendor {
  return {
    id,
    name,
    npm: `@${id}/ai`,
    protocol: "chat_completions",
    selectable: true,
    api,
    env: [],
    doc,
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

function previewModel(name: string, overrides: Partial<PreviewModel> = {}): PreviewModel {
  return {
    name,
    context_limit: 128_000,
    max_output: 8_192,
    reads_images: false,
    thinks: false,
    tools: true,
    thinking: null,
    thinking_levels: [],
    speech: null,
    ...overrides,
  };
}

function providerPreview(
  vendorId: string,
  models: PreviewModel[],
  defaultModel: string | null,
): ProviderPreviewResult {
  return {
    vendor: vendorId,
    protocol: "chat_completions",
    base_url: `https://api.${vendorId}.test/v1`,
    metadata_vendor: vendorId,
    discovery_mode: "discover",
    default_model: defaultModel,
    models,
  };
}

// A directory large enough to show the popular grid, with the domestic direct
// entries the Chinese grid leads with alongside the international ones.
const zhDirectory = [
  vendor(
    "deepseek",
    "DeepSeek",
    "https://api.deepseek.com",
    "https://api-docs.deepseek.com/quick_start/pricing",
  ),
  vendor(
    "alibaba-cn",
    "Alibaba (China)",
    "https://dashscope.aliyuncs.com/compatible-mode/v1",
    "https://www.alibabacloud.com/help/en/model-studio/models",
  ),
  vendor(
    "moonshotai-cn",
    "Moonshot AI (China)",
    "https://api.moonshot.cn/v1",
    "https://platform.moonshot.cn/docs/api/chat",
  ),
  vendor(
    "volcengine",
    "Volcengine Ark",
    "https://ark.cn-beijing.volces.com/api/v3",
    "https://www.volcengine.com/docs/82379/1330310",
  ),
  vendor(
    "zhipuai",
    "Zhipu AI",
    "https://open.bigmodel.cn/api/paas/v4",
    "https://docs.bigmodel.cn/cn/guide/start/pricing",
  ),
  vendor(
    "siliconflow-cn",
    "SiliconFlow (China)",
    "https://api.siliconflow.cn/v1",
    "https://cloud.siliconflow.com/models",
  ),
  vendor(
    "minimax-cn",
    "MiniMax (minimax.cn)",
    "https://api.minimax.cn/anthropic/v1",
    "https://platform.minimaxi.com/docs/guides/quickstart",
  ),
  vendor(
    "stepfun",
    "StepFun (China)",
    "https://api.stepfun.com/v1",
    "https://platform.stepfun.com/docs/zh/overview/concept",
  ),
  vendor(
    "tencent-tokenhub",
    "Tencent TokenHub",
    "https://tokenhub.tencentmaas.com/v1",
    "https://cloud.tencent.com/document/product/1823/130050",
  ),
  vendor("openai", "OpenAI", "https://api.openai.com/v1"),
  vendor("anthropic", "Anthropic"),
  vendor("google", "Google"),
  vendor("openrouter", "OpenRouter", "https://openrouter.ai/api/v1"),
  vendor("xai", "xAI"),
  vendor("groq", "Groq"),
  vendor("mistral", "Mistral"),
  vendor("fireworks-ai", "Fireworks AI", "https://api.fireworks.ai/inference/v1/"),
  vendor("alibaba", "Alibaba", "https://dashscope-intl.aliyuncs.com/compatible-mode/v1"),
  vendor("moonshotai", "Moonshot AI", "https://api.moonshot.ai/v1"),
  vendor("siliconflow", "SiliconFlow", "https://api.siliconflow.com/v1"),
  vendor("minimax", "MiniMax (minimax.io)", "https://api.minimax.io/anthropic/v1"),
  vendor("acme", "Acme", "https://api.acme.test/v1"),
];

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
    // Present on a Settings surface; the directory presentation follows it.
    connectedProviders?: Provider[];
    onShowProvider?: (provider: string) => void;
    voiceOnly?: boolean;
    // The first connect embeds the directory and has nothing to cancel.
    omitCancel?: boolean;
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
  const onConnect = vi.fn(async (_input: ProviderConnectInput) => true);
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
      onConnect={onConnect}
      onProvider={onProvider}
      onCancel={options.omitCancel === true ? undefined : () => undefined}
      connectedProviders={options.connectedProviders}
      onShowProvider={options.onShowProvider}
      voiceOnly={options.voiceOnly}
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
    onConnect,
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
      expect(address.getAttribute("aria-invalid")).toBeNull();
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
      "Fireworks AI",
      "SiliconFlow",
      "Alibaba",
    ]);
  });

  it("leads the Chinese popular grid with domestic direct endpoints and Chinese names", () => {
    setLocale("zh-CN");
    const view = form({ vendors: zhDirectory });
    const ids = () =>
      [...view.container.querySelectorAll(".provider-catalog__card")].map((card) =>
        card.getAttribute("name"),
      );
    const names = () =>
      [...view.container.querySelectorAll(".provider-catalog__card-name")].map((name) =>
        name.textContent?.trim(),
      );
    expect(ids()).toEqual([
      "vendor:deepseek",
      "vendor:alibaba-cn",
      "vendor:moonshotai-cn",
      "vendor:volcengine",
      "vendor:zhipuai",
      "vendor:siliconflow-cn",
      "vendor:minimax-cn",
      "vendor:stepfun",
      "vendor:tencent-tokenhub",
      "vendor:openai",
      "vendor:anthropic",
      "vendor:google",
    ]);
    expect(names()).toEqual([
      "DeepSeek",
      "阿里云百炼",
      "Kimi",
      "火山方舟",
      "智谱",
      "硅基流动",
      "MiniMax",
      "阶跃星辰",
      "腾讯云大模型",
      "OpenAI",
      "Anthropic",
      "Google",
    ]);

    // The English grid keeps its familiar international order and names.
    flush(() => setLocale("en-US"));
    expect(ids().slice(0, 6)).toEqual([
      "vendor:openai",
      "vendor:anthropic",
      "vendor:google",
      "vendor:openrouter",
      "vendor:deepseek",
      "vendor:xai",
    ]);
    expect(names().slice(0, 6)).toEqual([
      "OpenAI",
      "Anthropic",
      "Google",
      "OpenRouter",
      "DeepSeek",
      "xAI",
    ]);
  });

  it("shows the Chinese direct provider choices in first-run onboarding", () => {
    setLocale("zh-CN");
    const view = form({ vendors: zhDirectory, onboarding: true });
    const names = [
      ...view.container.querySelectorAll(".provider-quick__choices .provider-catalog__card-name"),
    ].map((name) => name.textContent?.trim());
    expect(names).toHaveLength(12);
    expect(names).toEqual(
      expect.arrayContaining(["阿里云百炼", "Kimi", "火山方舟", "智谱", "硅基流动"]),
    );
    flush(() => fireEvent.click(view.getByRole("button", { name: "智谱" })));
    expect(view.container.textContent).toContain("智谱");
    expect(view.container.querySelector('input[name="api_key"]')).not.toBeNull();
  });

  it("finds Chinese brand aliases in provider search and keeps English ids searchable", () => {
    setLocale("zh-CN");
    const view = form({ vendors: zhDirectory });
    const ids = () =>
      [...view.container.querySelectorAll(".provider-catalog__card")].map((card) =>
        card.getAttribute("name"),
      );
    const cases: Array<[string, string[]]> = [
      ["智谱", ["vendor:zhipuai"]],
      ["豆包", ["vendor:volcengine"]],
      ["百炼", ["vendor:alibaba-cn"]],
      ["千问", ["vendor:alibaba-cn"]],
      ["通义", ["vendor:alibaba-cn"]],
      ["硅基流动", ["vendor:siliconflow-cn"]],
      ["阶跃", ["vendor:stepfun"]],
      ["月之暗面", ["vendor:moonshotai-cn"]],
      ["腾讯", ["vendor:tencent-tokenhub"]],
      ["kimi", ["vendor:moonshotai-cn"]],
      ["MiniMax", ["vendor:minimax-cn", "vendor:minimax"]],
    ];
    for (const [query, expected] of cases) {
      input(view.container, "vendor_search", query);
      expect(ids(), query).toEqual(expected);
    }

    flush(() => setLocale("en-US"));
    input(view.container, "vendor_search", "openai");
    expect(ids()).toEqual(["vendor:openai"]);
    input(view.container, "vendor_search", "moonshot");
    expect(ids()).toEqual(["vendor:moonshotai", "vendor:moonshotai-cn"]);
    input(view.container, "vendor_search", "alibaba");
    expect(ids()).toEqual(["vendor:alibaba", "vendor:alibaba-cn"]);
  });

  it("opens More providers on a calm common list and names only a matched alias", async () => {
    setLocale("zh-CN");
    const longTail = Array.from({ length: 10 }, (_, index) =>
      vendor(`zeta-${index}`, `Zeta ${index}`),
    );
    const view = form({ vendors: [...zhDirectory, ...longTail], onboarding: true });
    const ids = () =>
      [...view.container.querySelectorAll(".provider-catalog__grid .provider-catalog__card")].map(
        (card) => card.getAttribute("name"),
      );
    const names = () =>
      [
        ...view.container.querySelectorAll(".provider-catalog__grid .provider-catalog__card-name"),
      ].map((name) => name.textContent?.trim());
    const search = () =>
      view.container.querySelector<HTMLInputElement>('input[name="vendor_search"]');

    // The daily quick choices stay clean names with no fixed alias subtitles.
    expect(
      [
        ...view.container.querySelectorAll(".provider-quick__choices .provider-catalog__card-name"),
      ].map((name) => name.textContent?.trim()),
    ).toContain("火山方舟");
    expect(view.container.textContent).not.toContain("火山方舟（豆包）");

    flush(() => fireEvent.click(view.getByRole("button", { name: "更多提供商…" })));
    await Promise.resolve();
    expect(document.activeElement).toBe(search());
    expect(search()?.placeholder).toBe("搜索提供商或模型，如 豆包、千问、DeepSeek、OpenRouter…");
    // The expanded list keeps the familiar order, hides the overseas fallback
    // when its domestic endpoint is listed, and never dumps the long tail.
    const hiddenFallbacks = new Set(["alibaba", "moonshotai", "siliconflow", "minimax"]);
    expect(ids()).toEqual(
      popularVendorOrder("zh-CN")
        .filter((id) => !hiddenFallbacks.has(id))
        .map((id) => `vendor:${id}`),
    );
    for (const fallbackId of hiddenFallbacks) {
      expect(ids()).not.toContain(`vendor:${fallbackId}`);
    }
    expect(ids()).toContain("vendor:alibaba-cn");
    expect(names()).toContain("火山方舟");
    expect(names()).toContain("阿里云百炼");
    expect(view.container.textContent).not.toContain("Zeta 0");
    expect(view.container.textContent).toContain(
      "还有 15 家提供商，输入名称即可搜索，或直接连接自定义端点",
    );

    input(view.container, "vendor_search", "豆包");
    expect(ids()).toEqual(["vendor:volcengine"]);
    expect(names()).toEqual(["火山方舟（豆包）"]);
    input(view.container, "vendor_search", "千问");
    expect(ids()).toEqual(["vendor:alibaba-cn"]);
    expect(names()).toEqual(["阿里云百炼（千问）"]);
    // Any query still searches the full catalog, including the hidden tail.
    input(view.container, "vendor_search", "Zeta 3");
    expect(ids()).toEqual(["vendor:zeta-3"]);
    expect(names()).toEqual(["Zeta 3"]);

    // English keeps its own order and parenthesis style around the alias.
    flush(() => setLocale("en-US"));
    input(view.container, "vendor_search", "");
    expect(search()?.placeholder).toBe(
      "Search Providers or Models, like Doubao, Qwen, DeepSeek, OpenRouter…",
    );
    expect(view.container.textContent).toContain(
      "17 more Providers. Type a name to search, or connect a custom endpoint directly.",
    );
    input(view.container, "vendor_search", "豆包");
    expect(names()).toEqual(["Volcengine Ark (豆包)"]);
  });

  it("keeps an overseas fallback in the Chinese catalog when its domestic endpoint is absent", () => {
    setLocale("zh-CN");
    const withoutDomestic = zhDirectory.filter(
      (entry) => entry.id !== "alibaba-cn" && entry.id !== "minimax-cn",
    );
    const view = form({ vendors: withoutDomestic, onboarding: true });
    flush(() => fireEvent.click(view.getByRole("button", { name: "更多提供商…" })));
    const ids = [
      ...view.container.querySelectorAll(".provider-catalog__grid .provider-catalog__card"),
    ].map((card) => card.getAttribute("name"));
    expect(ids).toContain("vendor:alibaba");
    expect(ids).toContain("vendor:minimax");
    expect(ids).not.toContain("vendor:alibaba-cn");
    expect(ids).not.toContain("vendor:minimax-cn");
    // A pair whose domestic endpoint is still listed hides only that fallback.
    expect(ids).toContain("vendor:moonshotai-cn");
    expect(ids).not.toContain("vendor:moonshotai");
    expect(ids).toContain("vendor:siliconflow-cn");
    expect(ids).not.toContain("vendor:siliconflow");
  });

  it("opens domestic key consoles in Chinese and keeps catalog docs in English", () => {
    setLocale("zh-CN");
    const view = form({ vendors: zhDirectory, initialVendor: "alibaba-cn" });
    const docLink = () =>
      view.container.querySelector<HTMLAnchorElement>(".provider-key-field__doc");
    expect(docLink()?.href).toBe("https://bailian.console.aliyun.com/");
    flush(() => fireEvent.click(view.getByRole("button", { name: "更换模型提供商" })));
    flush(() => fireEvent.click(view.getByRole("button", { name: "硅基流动" })));
    expect(docLink()?.href).toBe("https://cloud.siliconflow.cn/");

    flush(() => setLocale("en-US"));
    expect(docLink()?.href).toBe("https://cloud.siliconflow.com/models");
  });

  it("lets a custom endpoint declare that its manually entered Models read images", async () => {
    const view = form({ initialMode: "custom" });
    const box = () => view.container.querySelector<HTMLInputElement>('input[name="reads_images"]');
    expect(box()?.checked).toBe(false);
    expect(view.getByLabelText("Reads images")).toBe(box());

    input(view.container, "base_url", "https://api.acme.test/v1");
    input(view.container, "api_key", "sk-test");
    input(view.container, "model", "acme-chat");
    submit(view.container);
    await waitFor(() => expect(view.onProvider).toHaveBeenCalledTimes(1));
    expect(view.submitted()?.overrides).toEqual({});

    input(view.container, "base_url", "https://api.acme.test/v1");
    input(view.container, "api_key", "sk-test");
    input(view.container, "model", "acme-chat");
    if (!box()) throw new Error("no reads_images checkbox");
    flush(() => fireEvent.click(box() as HTMLInputElement));
    expect(box()?.checked).toBe(true);
    submit(view.container);
    await waitFor(() => expect(view.onProvider).toHaveBeenCalledTimes(2));
    expect(view.submitted()?.overrides).toEqual({ reads_images: true });
    await waitFor(() => expect(box()?.checked).toBe(false));

    // The wire declaration states the same sparse override.
    const args = customProviderArguments({
      baseUrl: "https://api.acme.test/v1",
      apiKey: "sk-test",
      protocol: "chat_completions",
      metadataVendor: null,
      model: "acme-chat",
      overrides: view.submitted()?.overrides,
    });
    expect(args.declarations).toEqual([{ name: "acme-chat", overrides: { reads_images: true } }]);
    expect(args.discover).toBeUndefined();

    // A successful save clears the drafted override and the box.
    input(view.container, "base_url", "https://api.acme.test/v1");
    input(view.container, "api_key", "sk-test");
    input(view.container, "model", "acme-chat");
    submit(view.container);
    await waitFor(() => expect(view.onProvider).toHaveBeenCalledTimes(3));
    expect(view.submitted()?.overrides).toEqual({});

    // Unchecking removes the override so the Model inherits again instead of
    // being pinned to an explicit false.
    input(view.container, "base_url", "https://api.acme.test/v1");
    input(view.container, "api_key", "sk-test");
    input(view.container, "model", "acme-chat");
    if (!box()) throw new Error("no reads_images checkbox");
    flush(() => fireEvent.click(box() as HTMLInputElement));
    flush(() => fireEvent.click(box() as HTMLInputElement));
    expect(box()?.checked).toBe(false);
    submit(view.container);
    await waitFor(() => expect(view.onProvider).toHaveBeenCalledTimes(4));
    expect(view.submitted()?.overrides).toEqual({});
  });

  it("keeps other manual overrides when reads images is unchecked", async () => {
    const view = form({ initialMode: "custom" });
    input(view.container, "base_url", "https://api.acme.test/v1");
    input(view.container, "api_key", "sk-test");
    input(view.container, "model", "acme-chat");
    flush(() => fireEvent.click(view.getByRole("button", { name: /Advanced/ })));
    input(view.container, "max_output", "4096");
    const box = view.container.querySelector<HTMLInputElement>('input[name="reads_images"]');
    if (!box) throw new Error("no reads_images checkbox");
    flush(() => fireEvent.click(box));
    expect(box.checked).toBe(true);
    flush(() => fireEvent.click(box));
    expect(box.checked).toBe(false);
    submit(view.container);
    await waitFor(() => expect(view.onProvider).toHaveBeenCalledTimes(1));
    expect(view.submitted()?.overrides).toEqual({ max_output: 4096 });
  });

  it("connects a manual speech-only Model without setting a default chat Model", async () => {
    const view = form({ initialMode: "custom" });
    input(view.container, "base_url", "https://api.acme.test/v1");
    input(view.container, "api_key", "sk-test");
    input(view.container, "model", "acme-stt, acme-tts");
    const role = view.getByLabelText<HTMLSelectElement>("Model role");
    expect(role.value).toBe("");
    expect([...role.options].map((option) => option.textContent)).toEqual([
      "Chat",
      "Speech-to-text",
      "Text-to-speech",
    ]);
    flush(() => fireEvent.change(role, { target: { value: "synthesize" } }));
    expect(view.container.textContent).toContain(
      "Speech Models are not used as the default chat Model.",
    );
    submit(view.container);
    await waitFor(() => expect(view.onProvider).toHaveBeenCalledTimes(1));
    const sent = view.submitted();
    if (!sent) throw new Error("no custom provider input");
    expect(sent.overrides).toEqual({ speech: "synthesize" });
    expect(sent.discover).toBeUndefined();
    expect(sent.defaultModel).toBeUndefined();
    expect(sent.models).toEqual(["acme-stt", "acme-tts"]);
    const args = customProviderArguments(sent);
    expect(args.declarations).toEqual([
      { name: "acme-stt", overrides: { speech: "synthesize" } },
      { name: "acme-tts", overrides: { speech: "synthesize" } },
    ]);
    expect(args.default_model).toBeUndefined();

    // A successful save clears the draft role back to Chat.
    await waitFor(() =>
      expect(view.getByLabelText<HTMLSelectElement>("Model role").value).toBe(""),
    );
  });

  it("renders the manual Model role copy in Chinese", () => {
    setLocale("zh-CN");
    const view = form({ initialMode: "custom" });
    const role = view.getByLabelText<HTMLSelectElement>("模型角色");
    expect([...role.options].map((option) => option.textContent)).toEqual([
      "聊天",
      "语音识别",
      "语音合成",
    ]);
    expect(view.container.textContent).toContain("语音模型不会作为默认聊天模型。");
  });

  it("hides the manual Model role for Anthropic endpoints and clears a chosen speech role", async () => {
    const view = form({ initialMode: "custom" });
    input(view.container, "base_url", "https://api.acme.test/v1");
    input(view.container, "api_key", "sk-test");
    input(view.container, "model", "acme-chat");
    const role = view.getByLabelText<HTMLSelectElement>("Model role");
    flush(() => fireEvent.change(role, { target: { value: "synthesize" } }));
    const protocol = view.container.querySelector<HTMLSelectElement>('select[name="protocol"]');
    if (!protocol) throw new Error("no protocol select");
    flush(() => fireEvent.change(protocol, { target: { value: "anthropic_messages" } }));
    expect(view.queryByLabelText("Model role")).toBeNull();
    submit(view.container);
    await waitFor(() => expect(view.onProvider).toHaveBeenCalledTimes(1));
    const sent = view.submitted();
    if (!sent) throw new Error("no custom provider input");
    expect(sent.protocol).toBe("anthropic_messages");
    expect(sent.overrides).toEqual({});
    expect(customProviderArguments(sent).default_model).toBe("acme-chat");

    // Returning to a speech-capable protocol shows the role again, defaulted to
    // Chat because the invalid speech override was dropped on the switch.
    const remaining = view.container.querySelector<HTMLSelectElement>('select[name="protocol"]');
    if (!remaining) throw new Error("no protocol select after connect");
    flush(() => fireEvent.change(remaining, { target: { value: "chat_completions" } }));
    expect(view.getByLabelText<HTMLSelectElement>("Model role").value).toBe("");
  });

  it("keeps the manual default chat Model when the role is Chat", async () => {
    const view = form({ initialMode: "custom" });
    input(view.container, "base_url", "https://api.acme.test/v1");
    input(view.container, "api_key", "sk-test");
    input(view.container, "model", "acme-chat");
    const role = view.getByLabelText<HTMLSelectElement>("Model role");
    flush(() => fireEvent.change(role, { target: { value: "transcribe" } }));
    flush(() => fireEvent.change(role, { target: { value: "" } }));
    submit(view.container);
    await waitFor(() => expect(view.onProvider).toHaveBeenCalledTimes(1));
    const sent = view.submitted();
    if (!sent) throw new Error("no custom provider input");
    expect(sent.overrides).toEqual({});
    expect(customProviderArguments(sent).default_model).toBe("acme-chat");
  });

  it("allows a discovered speech-only selection to connect without a default or tools Model", async () => {
    const preview = providerPreview(
      "acme",
      [
        previewModel("acme-stt", { tools: false, speech: "transcribe" }),
        previewModel("acme-tts", { tools: false, speech: "synthesize" }),
      ],
      "acme-stt",
    );
    const view = form({
      initialMode: "custom",
      onPreviewProvider: async () => preview,
    });
    input(view.container, "base_url", "https://api.acme.test/v1");
    input(view.container, "api_key", "sk-live-key-123");
    flush(() => fireEvent.click(view.getByRole("button", { name: "Fetch available models" })));
    await waitFor(() =>
      expect(view.container.textContent).toContain(
        "These are speech Models. They connect without a default chat Model.",
      ),
    );
    expect(view.container.textContent).not.toContain(
      "Keep at least one tool-capable Model enabled.",
    );
    expect(view.container.textContent).not.toContain("Default: acme-stt");
    expect(view.container.querySelector<HTMLButtonElement>('button[type="submit"]')?.disabled).toBe(
      false,
    );

    submit(view.container);
    await waitFor(() => expect(view.onProvider).toHaveBeenCalledTimes(1));
    const sent = view.submitted();
    if (!sent) throw new Error("no custom provider input");
    expect(sent.discover).toBe(true);
    expect(sent.defaultModel).toBeUndefined();
    expect(sent.enabledModels).toBeUndefined();
    expect(sent.model).toBe("acme-stt");
    const args = customProviderArguments(sent);
    expect(args.discover).toBe(true);
    expect(args.default_model).toBeUndefined();
    expect(args.declarations).toBeUndefined();
  });

  it("connects a realtime-only discovery without a chat default or tools Model", async () => {
    const preview = providerPreview(
      "acme",
      [
        {
          ...previewModel("gpt-realtime", { tools: false }),
          realtime: "open_ai_realtime",
        },
      ],
      "gpt-realtime",
    );
    const view = form({
      initialMode: "custom",
      onPreviewProvider: async () => preview,
    });
    input(view.container, "base_url", "https://api.acme.test/v1");
    input(view.container, "api_key", "sk-live-key-123");
    flush(() => fireEvent.click(view.getByRole("button", { name: "Fetch available models" })));
    await waitFor(() =>
      expect(view.container.textContent).toContain(
        "These are speech Models. They connect without a default chat Model.",
      ),
    );
    expect(view.container.textContent).not.toContain(
      "Keep at least one tool-capable Model enabled.",
    );
    expect(view.container.textContent).not.toContain("Default: gpt-realtime");
    submit(view.container);
    await waitFor(() => expect(view.onProvider).toHaveBeenCalledTimes(1));
    const sent = view.submitted();
    if (!sent) throw new Error("no custom provider input");
    expect(sent.model).toBe("gpt-realtime");
    expect(sent.defaultModel).toBeUndefined();
    expect(customProviderArguments(sent).default_model).toBeUndefined();
  });

  it("connects a large all-speech discovery with its curated speech subset and no default", async () => {
    const preview = providerPreview(
      "acme",
      Array.from({ length: 12 }, (_, index) =>
        previewModel(`acme-speech-${index}`, { tools: false, speech: "transcribe" }),
      ),
      null,
    );
    const view = form({
      initialMode: "custom",
      onPreviewProvider: async () => preview,
    });
    input(view.container, "base_url", "https://api.acme.test/v1");
    input(view.container, "api_key", "sk-live-key-123");
    flush(() => fireEvent.click(view.getByRole("button", { name: "Fetch available models" })));
    await waitFor(() =>
      expect(view.container.textContent).toContain(
        "These are speech Models. They connect without a default chat Model.",
      ),
    );
    const submitButton = view.container.querySelector<HTMLButtonElement>('button[type="submit"]');
    expect(submitButton?.disabled).toBe(false);
    expect(submitButton?.textContent).toBe("Connect & enable 2 Models");
    submit(view.container);
    await waitFor(() => expect(view.onProvider).toHaveBeenCalledTimes(1));
    const sent = view.submitted();
    if (!sent) throw new Error("no custom provider input");
    expect(sent.discover).toBe(true);
    expect(sent.enabledModels).toEqual(["acme-speech-0", "acme-speech-1"]);
    expect(sent.defaultModel).toBeUndefined();
    const args = customProviderArguments(sent);
    expect(args.enabled_models).toEqual(["acme-speech-0", "acme-speech-1"]);
    expect(args.default_model).toBeUndefined();
  });

  it("still requires a tools default when a discovered selection mixes speech and chat Models", async () => {
    const preview = providerPreview(
      "acme",
      [
        previewModel("acme-stt", { tools: false, speech: "transcribe" }),
        previewModel("acme-text", { tools: false }),
      ],
      null,
    );
    const view = form({
      initialMode: "custom",
      onPreviewProvider: async () => preview,
    });
    input(view.container, "base_url", "https://api.acme.test/v1");
    input(view.container, "api_key", "sk-live-key-123");
    flush(() => fireEvent.click(view.getByRole("button", { name: "Fetch available models" })));
    await waitFor(() =>
      expect(view.container.textContent).toContain("Keep at least one tool-capable Model enabled."),
    );
    expect(view.container.querySelector<HTMLButtonElement>('button[type="submit"]')?.disabled).toBe(
      true,
    );
  });

  it("turns only the field that failed red", () => {
    const view = form({ initialMode: "custom" });
    input(view.container, "base_url", "https://api.acme.test/v1");
    input(view.container, "api_key", "sk-test");
    submit(view.container);
    const key = view.container.querySelector<HTMLInputElement>('input[name="api_key"]');
    const model = view.container.querySelector<HTMLTextAreaElement>('textarea[name="model"]');
    expect(key?.getAttribute("aria-invalid")).toBeNull();
    expect(model?.getAttribute("aria-invalid")).toBe("true");

    input(view.container, "base_url", "");
    submit(view.container);
    expect(
      view.container
        .querySelector<HTMLInputElement>('input[name="base_url"]')
        ?.getAttribute("aria-invalid"),
    ).toBe("true");
    expect(key?.getAttribute("aria-invalid")).toBeNull();
  });

  it("shows a structured probe answer and keeps the entered key", async () => {
    const view = form({
      initialMode: "custom",
      testResult: { ok: false, status: "auth_failed", http_status: 401, latency_ms: 20 },
    });
    input(view.container, "base_url", "https://api.acme.test/v1");
    input(view.container, "api_key", "sk-secret");
    flush(() => fireEvent.click(view.getByRole("button", { name: "Test connection" })));
    await waitFor(() => expect(view.container.textContent).toContain("The API key was rejected."));
    // A refusal is stated in words; the HTTP status stays out of the copy.
    expect(view.container.textContent).not.toContain("HTTP 401");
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

  it("shows a Model with no thinking support as not supporting thinking", async () => {
    const preview = providerPreview(
      "acme",
      [
        previewModel("acme-thinker", {
          thinking: {
            levels: [
              { level: "low", api: "low" },
              { level: "high", api: "high" },
            ],
          },
        }),
        previewModel("acme-plain"),
      ],
      "acme-thinker",
    );
    const view = form({
      initialMode: "custom",
      onPreviewProvider: async () => preview,
    });
    input(view.container, "base_url", "https://api.acme.test/v1");
    input(view.container, "api_key", "sk-live-key-123");
    flush(() => fireEvent.click(view.getByRole("button", { name: "Fetch available models" })));
    await waitFor(() =>
      expect(view.container.textContent).toContain("Found 2 Models · Default: acme-thinker"),
    );
    const text = () => view.container.textContent ?? "";
    expect(text()).toMatch(/acme-thinker.*?Thinking levels: Low · High/);
    expect(text()).toMatch(/acme-plain.*?no images · tools · No thinking/);
    expect(text()).not.toMatch(/acme-plain.*?Off/);

    flush(() => setLocale("zh-CN"));
    await waitFor(() => expect(text()).toMatch(/acme-thinker.*?思考等级：低 · 高/));
    expect(text()).toMatch(/acme-plain.*?不读图 · 工具 · 不支持思考/);
    expect(text()).not.toMatch(/acme-plain.*?关闭/);
    flush(() => setLocale("en-US"));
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
    // A large directory opens with a curated starter set and its default
    // already chosen; the rest stays behind the explicit expand control.
    expect(view.getByRole("button", { name: "Show all 12 models" })).toBeTruthy();
    expect(view.getByRole("button", { name: "Connect & enable 3 Models" })).toBeTruthy();

    // Expand the curated choice (>10 models reveals search + hidden-selected indicator).
    flush(() => fireEvent.click(view.getByRole("button", { name: "Show all 12 models" })));
    const search = view.container.querySelector<HTMLInputElement>('[name="discovery_search"]');
    expect(search).not.toBeNull();
    const boxes = [
      ...view.container.querySelectorAll<HTMLInputElement>('input[name^="discover_"]'),
    ];
    expect(boxes.filter((box) => box.checked)).toHaveLength(3);
    expect(
      view.container.querySelector<HTMLInputElement>('[name="discover_acme-pro"]')?.checked,
    ).toBe(true);
    expect(
      view.container.querySelector<HTMLInputElement>('[name="discover_acme-m11"]')?.checked,
    ).toBe(false);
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

  it("curates a large Volcengine catalog onto a Seed default instead of the newest Kimi model", async () => {
    const volcengine = vendor(
      "volcengine",
      "Volcengine Ark",
      "https://ark.cn-beijing.volces.com/api/v3",
      "https://www.volcengine.com/docs/82379/1330310",
    );
    const preview = providerPreview(
      "volcengine",
      [
        previewModel("kimi-k3-1-pro", { release_date: "2026-10-23", reads_images: true }),
        previewModel("kimi-k3-1-pro-261024", {
          release_date: "2026-10-23",
          reads_images: true,
        }),
        previewModel("deepseek-v4-1-flash-261017", {
          release_date: "2026-10-17",
          reads_images: true,
        }),
        previewModel("deepseek-v4-pro-ga-260813", { release_date: "2026-08-13" }),
        previewModel("doubao-seed-2-1-lite-260915", {
          release_date: "2026-09-15",
          reads_images: true,
        }),
        previewModel("doubao-seed-2-1-pro-260915", {
          release_date: "2026-06-23",
          reads_images: true,
        }),
        previewModel("doubao-seed-2-1-pro-260628", {
          release_date: "2026-06-23",
          reads_images: true,
        }),
        previewModel("glm-5-3-flash-260828", {
          release_date: "2026-08-26",
          reads_images: true,
        }),
      ],
      "kimi-k3-1-pro",
    );
    const view = form({
      vendors: [volcengine],
      initialVendor: "volcengine",
      onPreviewProvider: async () => preview,
    });
    input(view.container, "api_key", "sk-live-key-123");
    flush(() => fireEvent.click(view.getByRole("button", { name: "Fetch available models" })));
    await waitFor(() =>
      expect(view.container.textContent).toContain(
        "Found 8 Models · Default: doubao-seed-2-1-pro-260915",
      ),
    );
    // The expanded list leads with the curated default instead of the
    // endpoint's suggested Kimi Model.
    flush(() => fireEvent.click(view.getByRole("button", { name: "Show all 8 models" })));
    const rows = [...view.container.querySelectorAll<HTMLInputElement>('input[name^="discover_"]')];
    expect(rows[0]?.name).toBe("discover_doubao-seed-2-1-pro-260915");
    expect(rows.findIndex((box) => box.name === "discover_kimi-k3-1-pro")).toBeGreaterThan(0);
    expect(view.container.textContent).toContain("Connect & enable 3 Models");
    submit(view.container);
    await waitFor(() => expect(view.onConnect).toHaveBeenCalled());
    const sent = view.onConnect.mock.calls[0]?.[0];
    expect(sent?.vendor).toBe("volcengine");
    expect(sent?.defaultModel).toBe("doubao-seed-2-1-pro-260915");
    expect(sent?.enabledModels).toHaveLength(3);
    expect(sent?.enabledModels).toContain("doubao-seed-2-1-pro-260915");
    expect(sent?.enabledModels?.some((name) => name.startsWith("kimi"))).toBe(false);
  });

  it("curates a large Zhipu AI catalog onto the GLM mainline instead of the legal model", async () => {
    const zhipu = vendor(
      "zhipuai",
      "Zhipu AI",
      "https://open.bigmodel.cn/api/paas/v4",
      "https://docs.bigmodel.cn/cn/guide/start/pricing",
    );
    const preview = providerPreview(
      "zhipuai",
      [
        previewModel("glm-4.5-flash", { release_date: "2025-07-28" }),
        previewModel("glm-4.6v", { release_date: "2025-12-08", reads_images: true }),
        previewModel("glm-4.7", { release_date: "2025-12-22" }),
        previewModel("glm-5", { release_date: "2026-02-12" }),
        previewModel("glm-5.1", { release_date: "2026-04-07" }),
        previewModel("glm-5.2", { release_date: "2026-06-13" }),
        previewModel("glm-5.3", { release_date: "2026-08-14" }),
        previewModel("glm-5.3-flash", { release_date: "2026-08-26", reads_images: true }),
        previewModel("glm-5.3-flashx", { release_date: "2026-09-18", reads_images: true }),
        previewModel("glm-5.3-flashx-legal", {
          release_date: "2026-11-02",
          reads_images: true,
        }),
      ],
      "glm-5.3-flashx-legal",
    );
    const view = form({
      vendors: [zhipu],
      initialVendor: "zhipuai",
      onPreviewProvider: async () => preview,
    });
    input(view.container, "api_key", "sk-live-key-123");
    flush(() => fireEvent.click(view.getByRole("button", { name: "Fetch available models" })));
    await waitFor(() =>
      expect(view.container.textContent).toContain("Found 10 Models · Default: glm-5.3"),
    );
    expect(view.container.textContent).toContain("Connect & enable 3 Models");
    submit(view.container);
    await waitFor(() => expect(view.onConnect).toHaveBeenCalled());
    const sent = view.onConnect.mock.calls[0]?.[0];
    expect(sent?.vendor).toBe("zhipuai");
    expect(sent?.defaultModel).toBe("glm-5.3");
    expect([...(sent?.enabledModels ?? [])].sort()).toEqual(["glm-5.1", "glm-5.2", "glm-5.3"]);
  });

  it("keeps the curated default after Select all enables every discovered Model", async () => {
    const preview = providerPreview(
      "acme",
      [
        previewModel("acme-legal", { release_date: "2026-12-01" }),
        previewModel("acme-pro", { release_date: "2026-10-01" }),
        previewModel("acme-flash", { release_date: "2026-09-01" }),
        previewModel("acme-max", { release_date: "2026-08-01" }),
        previewModel("acme-mini", { release_date: "2026-07-01" }),
        previewModel("acme-lite", { release_date: "2026-06-01" }),
        previewModel("acme-old", { release_date: "2026-05-01" }),
        previewModel("acme-older", { release_date: "2026-04-01" }),
      ],
      "acme-legal",
    );
    const view = form({
      initialVendor: "acme",
      onPreviewProvider: async () => preview,
    });
    input(view.container, "api_key", "sk-live-key-123");
    flush(() => fireEvent.click(view.getByRole("button", { name: "Fetch available models" })));
    await waitFor(() =>
      expect(view.container.textContent).toContain("Found 8 Models · Default: acme-pro"),
    );
    expect(view.getByRole("button", { name: "Connect & enable 3 Models" })).toBeTruthy();

    flush(() => fireEvent.click(view.getByRole("button", { name: "Show all 8 models" })));
    const rows = () => [
      ...view.container.querySelectorAll<HTMLInputElement>('input[name^="discover_"]'),
    ];
    expect(rows()[0]?.name).toBe("discover_acme-pro");
    expect(rows().findIndex((box) => box.name === "discover_acme-legal")).toBeGreaterThan(0);

    flush(() => fireEvent.click(view.getByRole("button", { name: "Select all" })));
    expect(rows().every((box) => box.checked)).toBe(true);
    expect(view.container.textContent).toContain("8 selected");
    expect(view.getByRole("button", { name: "Connect Provider" })).toBeTruthy();
    submit(view.container);
    await waitFor(() => expect(view.onConnect).toHaveBeenCalled());
    const sent = view.onConnect.mock.calls[0]?.[0];
    if (!sent) throw new Error("no connect input");
    expect(sent.vendor).toBe("acme");
    expect(sent.defaultModel).toBe("acme-pro");
    expect(sent.enabledModels).toBeUndefined();
    const args = vendorConnectArguments(sent);
    expect(args.default_model).toBe("acme-pro");
    expect(args.enabled_models).toBeUndefined();
  });

  it("keeps the curated default for a custom endpoint after Select all", async () => {
    const preview = providerPreview(
      "acme",
      [
        previewModel("acme-legal", { release_date: "2026-12-01" }),
        previewModel("acme-pro", { release_date: "2026-10-01" }),
        previewModel("acme-flash", { release_date: "2026-09-01" }),
        previewModel("acme-max", { release_date: "2026-08-01" }),
        previewModel("acme-mini", { release_date: "2026-07-01" }),
        previewModel("acme-lite", { release_date: "2026-06-01" }),
        previewModel("acme-old", { release_date: "2026-05-01" }),
        previewModel("acme-older", { release_date: "2026-04-01" }),
      ],
      "acme-legal",
    );
    const view = form({
      initialMode: "custom",
      onPreviewProvider: async () => preview,
    });
    input(view.container, "base_url", "https://api.acme.test/v1");
    input(view.container, "api_key", "sk-live-key-123");
    flush(() => fireEvent.click(view.getByRole("button", { name: "Fetch available models" })));
    await waitFor(() =>
      expect(view.container.textContent).toContain("Found 8 Models · Default: acme-pro"),
    );
    // A manual fetch in the custom form opens the choices straight away.
    const rows = () => [
      ...view.container.querySelectorAll<HTMLInputElement>('input[name^="discover_"]'),
    ];
    expect(rows()[0]?.name).toBe("discover_acme-pro");
    flush(() => fireEvent.click(view.getByRole("button", { name: "Select all" })));
    expect(rows()).toHaveLength(8);
    expect(rows().every((box) => box.checked)).toBe(true);
    expect(view.container.textContent).toContain("8 selected");
    submit(view.container);
    await waitFor(() => expect(view.onProvider).toHaveBeenCalled());
    const sent = view.submitted();
    expect(sent?.discover).toBe(true);
    expect(sent?.defaultModel).toBe("acme-pro");
    expect(sent?.enabledModels).toBeUndefined();
    expect(sent?.model).toBe("acme-pro");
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
});

// The Settings surface passes the Providers the Space already holds, which turns
// the catalog into a searchable directory of one compact row per vendor and
// enables everything a connection discovers.
describe("ProviderConnectForm in Settings", () => {
  function connected(vendorId: string, id: string, name?: string): Provider {
    return {
      id,
      protocol: "chat_completions",
      base_url: `https://api.${vendorId}.test/v1`,
      vendor: vendorId,
      ...(name === undefined ? {} : { name }),
    };
  }

  // The vendors a Settings directory offers, including the real brand names a
  // reader types instead of the company that ships them.
  const brandDirectory: CatalogVendor[] = [
    vendor("openai", "OpenAI", "https://api.openai.com/v1"),
    vendor("anthropic", "Anthropic"),
    vendor("google", "Google"),
    vendor("alibaba-cn", "Alibaba (China)", "https://dashscope.aliyuncs.com/compatible-mode/v1"),
    vendor("moonshotai-cn", "Moonshot AI (China)", "https://api.moonshot.cn/v1"),
  ];

  function rowNames(container: HTMLElement): string[] {
    return [...container.querySelectorAll<HTMLButtonElement>(".provider-directory__choice")].map(
      (row) => row.getAttribute("name") ?? "",
    );
  }

  it("searches the directory by brand name, common alias, width, and case", () => {
    const view = form({ vendors: brandDirectory, connectedProviders: [] });
    expect(rowNames(view.container)).toEqual([
      "vendor:openai",
      "vendor:anthropic",
      "vendor:google",
      "vendor:alibaba-cn",
      "vendor:moonshotai-cn",
    ]);

    const cases: Array<[string, string[]]> = [
      ["Claude", ["vendor:anthropic"]],
      ["  ＣｌＡＵ-ｄｅ  ", ["vendor:anthropic"]],
      ["ChatGPT", ["vendor:openai"]],
      ["通义千问", ["vendor:alibaba-cn"]],
      ["通义 千问", ["vendor:alibaba-cn"]],
      ["谷歌", ["vendor:google"]],
      ["kimi", ["vendor:moonshotai-cn"]],
    ];
    for (const [query, expected] of cases) {
      input(view.container, "vendor_search", query);
      expect(rowNames(view.container), query).toEqual(expected);
    }

    input(view.container, "vendor_search", "没有这个提供商");
    expect(rowNames(view.container)).toEqual([]);
    expect(view.container.textContent).toContain("No Provider matches ‘没有这个提供商’.");
  });

  it("keeps the keyboard in the search field and moves through the rows", () => {
    const view = form({ vendors: brandDirectory, connectedProviders: [] });
    const field = view.getByRole("searchbox", { name: "Search Providers" });
    const rows = (): HTMLButtonElement[] => [
      ...view.container.querySelectorAll<HTMLButtonElement>(".provider-directory__choice"),
    ];
    const row = (index: number): HTMLButtonElement => {
      const target = rows()[index];
      if (!target) throw new Error(`no directory row ${index}`);
      return target;
    };

    flush(() => fireEvent.keyDown(field, { key: "ArrowDown" }));
    expect(document.activeElement).toBe(row(0));
    flush(() => fireEvent.keyDown(row(0), { key: "ArrowDown" }));
    expect(document.activeElement).toBe(row(1));
    flush(() => fireEvent.keyDown(row(1), { key: "ArrowUp" }));
    expect(document.activeElement).toBe(row(0));
    flush(() => fireEvent.keyDown(row(0), { key: "ArrowUp" }));
    expect(document.activeElement).toBe(field);
    flush(() => fireEvent.keyDown(row(0), { key: "End" }));
    expect(document.activeElement).toBe(row(rows().length - 1));
    flush(() => fireEvent.keyDown(row(rows().length - 1), { key: "Home" }));
    expect(document.activeElement).toBe(row(0));

    // Enter takes the only match and lands on its API key.
    input(view.container, "vendor_search", "Claude");
    flush(() => fireEvent.keyDown(field, { key: "Enter" }));
    expect(view.container.textContent).toContain("Anthropic");
    expect(view.container.querySelector('input[name="api_key"]')).not.toBeNull();
  });

  it("prevents implicit form submission unless the reader chooses a Provider", () => {
    const view = form({ vendors: brandDirectory, connectedProviders: [] });
    const field = view.getByRole("searchbox", { name: "Search Providers" });
    for (const term of ["", "a", "没有这个提供商"]) {
      input(view.container, "vendor_search", term);
      const enter = new KeyboardEvent("keydown", { key: "Enter", bubbles: true, cancelable: true });
      flush(() => fireEvent(field, enter));
      expect(enter.defaultPrevented).toBe(true);
    }
    expect(view.container.querySelector(".provider-directory")).not.toBeNull();
    expect(view.onConnect).not.toHaveBeenCalled();
  });

  it("locates an added Provider from search and keeps a second account reachable", () => {
    const onShowProvider = vi.fn();
    const view = form({
      vendors: brandDirectory,
      connectedProviders: [connected("openai", "p1")],
      onShowProvider,
    });
    // The everyday rows leave the connected vendor out: it is already in the
    // Space, and the directory adds connections.
    expect(rowNames(view.container)).not.toContain("vendor:openai");
    // A plain row owns exactly one add affordance: the row itself. Only an
    // already-added row carries the secondary "connect another" control.
    expect(view.container.querySelectorAll(".provider-directory__attach")).toHaveLength(0);

    input(view.container, "vendor_search", "ChatGPT");
    const located = view.getByRole("button", { name: "View OpenAI, already added" });
    expect(located.getAttribute("name")).toBe("show:p1");
    flush(() => fireEvent.click(located));
    expect(onShowProvider).toHaveBeenCalledWith("p1");

    // One Provider per vendor is a shortcut, not a limit: the same row offers a
    // second endpoint on that vendor without hiding the first.
    const another = view.getByRole("button", { name: "Connect another OpenAI" });
    expect(another.getAttribute("name")).toBe("attach:openai");
    flush(() => fireEvent.click(another));
    expect(view.container.querySelector('input[name="api_key"]')).not.toBeNull();
    expect(onShowProvider).toHaveBeenCalledTimes(1);
  });

  it("enables every discovered Model without asking for a subset", async () => {
    const preview = providerPreview(
      "acme",
      [
        previewModel("acme-legal", { release_date: "2026-12-01" }),
        previewModel("acme-pro", { release_date: "2026-10-01" }),
        previewModel("acme-flash", { release_date: "2026-09-01" }),
        previewModel("acme-max", { release_date: "2026-08-01" }),
        previewModel("acme-mini", { release_date: "2026-07-01" }),
        previewModel("acme-lite", { release_date: "2026-06-01" }),
        previewModel("acme-old", { release_date: "2026-05-01" }),
        previewModel("acme-older", { release_date: "2026-04-01" }),
      ],
      "acme-legal",
    );
    const view = form({
      vendors: [vendor("acme", "Acme", "https://api.acme.test/v1")],
      connectedProviders: [],
      onPreviewProvider: async () => preview,
    });
    flush(() => fireEvent.click(view.getByRole("button", { name: "Acme" })));
    input(view.container, "api_key", "sk-live-key-123");
    flush(() => fireEvent.click(view.getByRole("button", { name: "Fetch available models" })));
    await waitFor(() => expect(view.container.textContent).toContain("Found 8 Models"));

    // The list states what arrived; it is not a set of switches to curate.
    expect(view.container.textContent).toContain("Every discovered Model is enabled.");
    flush(() => fireEvent.click(view.getByRole("button", { name: "Show all 8 models" })));
    expect(view.container.querySelectorAll('input[name^="discover_"]')).toHaveLength(0);
    expect(view.getByRole("button", { name: "Connect Provider" })).toBeTruthy();
    submit(view.container);
    await waitFor(() => expect(view.onConnect).toHaveBeenCalled());
    const sent = view.onConnect.mock.calls[0]?.[0];
    expect(sent?.vendor).toBe("acme");
    // The backend treats an absent subset as every Model enabled.
    expect(sent?.enabledModels).toBeUndefined();
    if (!sent) throw new Error("no connect input");
    expect(vendorConnectArguments(sent).enabled_models).toBeUndefined();
  });

  it("keeps the whole directory when the catalog states no speech support", () => {
    const view = form({ vendors: brandDirectory, connectedProviders: [], voiceOnly: true });
    expect(rowNames(view.container)).toEqual([
      "vendor:openai",
      "vendor:anthropic",
      "vendor:google",
      "vendor:alibaba-cn",
      "vendor:moonshotai-cn",
    ]);
  });

  it("keeps only the vendors whose catalog entry states speech support", () => {
    const stated: CatalogVendor[] = brandDirectory.map((entry) => ({
      ...entry,
      supports_speech: entry.id === "openai" || entry.id === "google",
    }));
    const view = form({
      vendors: stated,
      connectedProviders: [connected("anthropic", "p1", "Work")],
      onShowProvider: vi.fn(),
      voiceOnly: true,
    });
    expect(rowNames(view.container)).toEqual(["vendor:openai", "vendor:google"]);
    input(view.container, "vendor_search", "Work");
    expect(rowNames(view.container)).toEqual([]);
  });

  it("offers catalog Cartesia in the voice directory and connects speech-only without a default", async () => {
    const cartesia: CatalogVendor = {
      ...vendor("cartesia", "Cartesia", "https://api.cartesia.ai"),
      selectable: false,
      supports_speech: true,
    };
    const view = form({ vendors: [cartesia], connectedProviders: [], voiceOnly: true });
    expect(rowNames(view.container)).toEqual(["vendor:cartesia"]);
    const row = view.container.querySelector<HTMLButtonElement>('button[name="vendor:cartesia"]');
    if (!row) throw new Error("no Cartesia row");
    flush(() => fireEvent.click(row));
    input(view.container, "api_key", "sk-cartesia");
    const submitButton = view.container.querySelector<HTMLButtonElement>('button[type="submit"]');
    expect(submitButton?.disabled).toBe(false);
    submit(view.container);
    await waitFor(() => expect(view.onConnect).toHaveBeenCalledTimes(1));
    const sent = view.onConnect.mock.calls[0]?.[0];
    if (!sent) throw new Error("no connect input");
    expect(sent.vendor).toBe("cartesia");
    expect(sent.defaultModel).toBeUndefined();
    expect(vendorConnectArguments(sent).default_model).toBeUndefined();
  });

  it("shows a speech-only Cartesia preview hint without requiring tools or a default", async () => {
    const cartesia: CatalogVendor = {
      ...vendor("cartesia", "Cartesia", "https://api.cartesia.ai"),
      selectable: false,
      supports_speech: true,
    };
    const preview = providerPreview(
      "cartesia",
      [
        previewModel("sonic-3.6-2026-08-27", {
          tools: false,
          speech: "synthesize",
          display_name: "Sonic 3.6",
        }),
      ],
      null,
    );
    const view = form({
      vendors: [cartesia],
      connectedProviders: [],
      voiceOnly: true,
      onPreviewProvider: async () => preview,
    });
    const row = view.container.querySelector<HTMLButtonElement>('button[name="vendor:cartesia"]');
    if (!row) throw new Error("no Cartesia row");
    flush(() => fireEvent.click(row));
    input(view.container, "api_key", "sk-cartesia");
    flush(() => fireEvent.click(view.getByRole("button", { name: "Fetch available models" })));
    await waitFor(() =>
      expect(view.container.textContent).toContain(
        "These are speech Models. They connect without a default chat Model.",
      ),
    );
    expect(view.container.textContent).not.toContain(
      "Keep at least one tool-capable Model enabled.",
    );
    expect(view.container.querySelector<HTMLButtonElement>('button[type="submit"]')?.disabled).toBe(
      false,
    );
    submit(view.container);
    await waitFor(() => expect(view.onConnect).toHaveBeenCalledTimes(1));
    const sent = view.onConnect.mock.calls[0]?.[0];
    if (!sent) throw new Error("no connect input");
    expect(sent.vendor).toBe("cartesia");
    expect(sent.defaultModel).toBeUndefined();
    expect(vendorConnectArguments(sent).default_model).toBeUndefined();
  });

  it("still connects catalog Cartesia when its preview fails", async () => {
    const cartesia: CatalogVendor = {
      ...vendor("cartesia", "Cartesia", "https://api.cartesia.ai"),
      selectable: false,
      supports_speech: true,
    };
    const view = form({
      vendors: [cartesia],
      connectedProviders: [],
      voiceOnly: true,
      previewError: new ApiError(400, "invalid_argument", "Cartesia preview is unavailable"),
    });
    const row = view.container.querySelector<HTMLButtonElement>('button[name="vendor:cartesia"]');
    if (!row) throw new Error("no Cartesia row");
    flush(() => fireEvent.click(row));
    input(view.container, "api_key", "sk-cartesia");
    flush(() => fireEvent.click(view.getByRole("button", { name: "Fetch available models" })));
    await waitFor(() =>
      expect(view.container.textContent).toContain("Cartesia preview is unavailable"),
    );
    expect(view.container.querySelector<HTMLButtonElement>('button[type="submit"]')?.disabled).toBe(
      false,
    );
    submit(view.container);
    await waitFor(() => expect(view.onConnect).toHaveBeenCalledTimes(1));
    const sent = view.onConnect.mock.calls[0]?.[0];
    expect(sent?.vendor).toBe("cartesia");
    expect(sent?.defaultModel).toBeUndefined();
  });

  it("connects a manual sonic Model with Cartesia metadata and a speech role", async () => {
    const cartesia: CatalogVendor = {
      ...vendor("cartesia", "Cartesia", "https://api.cartesia.ai"),
      selectable: false,
      supports_speech: true,
    };
    const view = form({ vendors: [cartesia], initialMode: "custom" });
    input(view.container, "base_url", "https://proxy.example/v1");
    input(view.container, "api_key", "sk-cartesia");
    input(view.container, "model", "sonic-3.6-2026-08-27");
    const role = view.getByLabelText<HTMLSelectElement>("Model role");
    flush(() => fireEvent.change(role, { target: { value: "synthesize" } }));
    expect(view.container.textContent).toContain(
      "Speech Models are not used as the default chat Model.",
    );
    flush(() => fireEvent.click(view.getByRole("button", { name: /Advanced/ })));
    flush(() =>
      fireEvent.click(
        view.container.querySelector<HTMLButtonElement>(
          'button[aria-label="Metadata vendor (optional)"]',
        ) as HTMLButtonElement,
      ),
    );
    const option = await waitFor(() => {
      const found = Array.from(
        document.querySelectorAll<HTMLButtonElement>('[role="option"]'),
      ).find((entry) => entry.textContent?.trim() === "Cartesia");
      if (!found) throw new Error("missing Cartesia metadata option");
      return found;
    });
    flush(() => fireEvent.click(option));
    submit(view.container);
    await waitFor(() => expect(view.onProvider).toHaveBeenCalledTimes(1));
    const sent = view.submitted();
    if (!sent) throw new Error("no custom provider input");
    expect(sent.metadataVendor).toBe("cartesia");
    expect(sent.overrides).toEqual({ speech: "synthesize" });
    const args = customProviderArguments(sent);
    expect(args.metadata_vendor).toBe("cartesia");
    expect(args.declarations).toEqual([
      { name: "sonic-3.6-2026-08-27", overrides: { speech: "synthesize" } },
    ]);
    expect(args.default_model).toBeUndefined();
  });

  it("names an empty voice directory and keeps the custom endpoint reachable", () => {
    const stated: CatalogVendor[] = brandDirectory.map((entry) => ({
      ...entry,
      supports_speech: false,
    }));
    const view = form({ vendors: stated, connectedProviders: [], voiceOnly: true });
    // The catalog itself was readable, so the directory states why it is empty
    // instead of silently turning into the custom form.
    expect(view.container.querySelector(".provider-directory")).not.toBeNull();
    expect(rowNames(view.container)).toEqual([]);
    expect(view.container.textContent).toContain("No Provider here can serve voice.");
    flush(() => fireEvent.click(view.getByRole("button", { name: "Custom endpoint" })));
    expect(view.container.querySelector('input[name="base_url"]')).not.toBeNull();
  });

  it("falls back to the custom endpoint when the catalog names nothing", () => {
    const view = form({ vendors: [], connectedProviders: [] });
    expect(view.container.querySelector(".provider-directory")).toBeNull();
    expect(view.container.querySelector('input[name="base_url"]')).not.toBeNull();
  });

  it("shows a calm loading state while vendorsLoading is true instead of flashing custom endpoint", () => {
    const [loading, setLoading] = createSignal(true);
    const view = render(() => (
      <ProviderConnectForm
        vendors={[]}
        vendorsLoading={loading()}
        busy={false}
        submitLabel="Connect"
        onConnect={async () => true}
        onProvider={async () => true}
      />
    ));
    expect(view.container.querySelector('input[name="base_url"]')).toBeNull();
    expect(view.getByText("Loading…")).toBeTruthy();

    flush(() => setLoading(false));
    expect(view.container.querySelector('input[name="base_url"]')).not.toBeNull();
  });

  it("returns from a picked vendor to the directory when nothing can cancel", () => {
    const view = form({
      vendors: brandDirectory,
      connectedProviders: [],
      omitCancel: true,
    });
    expect(view.container.querySelector(".provider-directory")).not.toBeNull();
    flush(() => fireEvent.click(view.getByRole("button", { name: "Anthropic" })));
    expect(view.container.querySelector(".provider-directory")).toBeNull();
    flush(() => fireEvent.click(view.getByRole("button", { name: "Back to Providers" })));
    expect(view.container.querySelector(".provider-directory")).not.toBeNull();
    expect(rowNames(view.container)).toContain("vendor:anthropic");
  });

  it("reaches the custom endpoint from the directory and back", () => {
    const view = form({ vendors: brandDirectory, connectedProviders: [] });
    flush(() => fireEvent.click(view.getByRole("button", { name: "Custom endpoint" })));
    expect(view.container.querySelector('input[name="base_url"]')).not.toBeNull();
    flush(() => fireEvent.click(view.getByRole("button", { name: "Back" })));
    expect(view.container.querySelector(".provider-directory")).not.toBeNull();
  });
});
