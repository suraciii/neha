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
    onPreviewProvider?: () => Promise<ProviderPreviewResult>;
    previewError?: unknown;
    testResult?: ProviderTestResult;
  } = {},
) {
  const [initialVendor, setInitialVendor] = createSignal(options.initialVendor ?? "");
  const [initialMode, setInitialMode] = createSignal<"catalog" | "custom" | undefined>(
    options.initialMode,
  );
  const [failure, setFailure] = createSignal<string | null>(options.failure ?? null);
  let submitted: CustomProviderInput | null = null;
  let tested: { baseUrl: string; apiKey: string; protocol: ProviderProtocol } | null = null;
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
      onPreviewProvider={
        options.previewError === undefined
          ? options.onPreviewProvider
          : async () => {
              throw options.previewError;
            }
      }
      onTestProvider={
        options.testResult === undefined
          ? undefined
          : async (input) => {
              tested = input;
              return options.testResult as ProviderTestResult;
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
});
