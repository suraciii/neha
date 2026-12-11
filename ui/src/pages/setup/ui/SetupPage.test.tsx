import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, describe, expect, it } from "vitest";

import type { Account, CatalogPreview, CatalogVendor, ProviderPreviewResult } from "@/shared/api";
import type { CustomProviderInput } from "@/shared/ui/ProviderConnectForm";
import { declValue, findDeclarations, findRules } from "@/test/cssAudit";
import SetupPage, { type SetupPageProps } from "./SetupPage";

afterEach(cleanup);

function click(element: Element): void {
  flush(() => {
    fireEvent.click(element);
  });
}

function input(element: Element, value: string): void {
  flush(() => {
    fireEvent.input(element, { target: { value } });
  });
}

function vendor(): CatalogVendor {
  return {
    id: "acme",
    name: "Acme",
    npm: "@acme/ai",
    protocol: "chat_completions",
    selectable: true,
    api: "https://api.acme.test/v1",
    env: ["ACME_API_KEY"],
    doc: null,
    model_count: 2,
  };
}

const PREVIEW_MODELS = [
  {
    name: "acme-chat",
    display_name: "Acme Chat",
    context_limit: 128_000,
    max_output: 8_192,
    reads_images: false,
    tools: true,
    thinking: null,
    source: { kind: "catalog", vendor: "acme", model: "acme-chat" },
  },
  {
    name: "acme-fast",
    context_limit: 32_000,
    max_output: 4_096,
    reads_images: false,
    tools: true,
    thinking: null,
    source: { kind: "catalog", vendor: "acme", model: "acme-fast" },
  },
];

function catalogPreview(): CatalogPreview {
  return {
    vendor: "acme",
    protocol: "chat_completions",
    base_url: "https://api.acme.test/v1",
    default_model: "acme-chat",
    models: PREVIEW_MODELS,
  } as unknown as CatalogPreview;
}

function endpointPreview(): ProviderPreviewResult {
  return {
    protocol: "chat_completions",
    base_url: "https://api.acme.test/v1",
    metadata_vendor: null,
    discovery_mode: "discover",
    default_model: "acme-chat",
    models: PREVIEW_MODELS,
  } as unknown as ProviderPreviewResult;
}

function page(
  options: {
    admin?: boolean;
    vendors?: CatalogVendor[];
    onPreviewCatalog?: SetupPageProps["onPreviewCatalog"];
    onPreviewProvider?: SetupPageProps["onPreviewProvider"];
    onConnectVendor?: SetupPageProps["onConnectVendor"];
    onProvider?: SetupPageProps["onProvider"];
  } = {},
) {
  return render(() => (
    <SetupPage
      account={{ id: "u1", name: "Ada", is_admin: options.admin ?? true } as unknown as Account}
      vendors={options.vendors ?? []}
      busy={false}
      error={null}
      readFailed={false}
      onRetryWorkspace={() => {}}
      onConnectVendor={options.onConnectVendor ?? (async () => true)}
      onProvider={options.onProvider ?? (async () => true)}
      onPreviewCatalog={options.onPreviewCatalog}
      onPreviewProvider={options.onPreviewProvider}
    />
  ));
}

describe("first run", () => {
  it("welcomes the User with Neha and asks only for a Provider", () => {
    const view = page();

    expect(view.container.querySelector("h1")?.textContent).toBe(
      "Hi, I'm Neha. I don't have a model yet. Pick a provider to get started.",
    );
    expect(view.container.querySelector(".setup__bot-identity")?.textContent).toContain("Neha");
    expect(view.container.querySelector(".setup__composer-bar")?.textContent).toContain(
      "Connect a model and Neha can get to work.",
    );
    // The first Bot is the Space's own work; first run never names one.
    expect(view.container.querySelector(".setup__progress")).toBeNull();
    expect(view.container.querySelector('[name="bot_name"]')).toBeNull();
    expect(view.container.querySelector("form.provider-connect")).toBeTruthy();
    // Help is a real control, not always-visible explanatory copy.
    expect(view.container.querySelector('[aria-label="Help"]')).toBeTruthy();
  });

  it("opens concise help in a dismissible popover without shifting the header", async () => {
    const view = page();

    expect(document.querySelector('[role="dialog"]')).toBeNull();
    flush(() => fireEvent.click(view.getByRole("button", { name: "Help" })));
    const dialog = await waitFor(() => {
      const found = document.querySelector<HTMLElement>('[role="dialog"]');
      if (!found) throw new Error("no help dialog");
      return found;
    });
    expect(dialog.textContent).toContain("Space Provider");
    expect(dialog.textContent).toContain("Stored encrypted in this Space. It can't be read back.");
    // Pressing outside dismisses the popover cleanly.
    flush(() => fireEvent.pointerDown(document.body));
    await waitFor(() => expect(document.querySelector('[role="dialog"]')).toBeNull());
  });

  it("centres the conversational stage and composer bar in the 720px reading column", () => {
    const stage = findRules(".setup__stage", { path: "pages/setup/ui/SetupPage.css" })[0];
    if (!stage) throw new Error("no .setup__stage rule");
    expect(declValue(stage, "width")).toBe("min(100%, 720px)");
    expect(declValue(stage, "margin")).toBe("0 auto");

    const composer = findRules(".setup__composer-wrap", {
      path: "pages/setup/ui/SetupPage.css",
    })[0];
    if (!composer) throw new Error("no .setup__composer-wrap rule");
    expect(declValue(composer, "width")).toBe("min(100%, 720px)");
    expect(declValue(composer, "margin")).toBe("0 auto");
  });

  it("does not show the Provider form to a Member", () => {
    const view = page({ admin: false });

    expect(view.container.textContent).toContain(
      "Ask the Space Admin to connect a Provider before a Bot can work.",
    );
    expect(view.container.querySelector("form.provider-connect")).toBeNull();
  });

  it("keeps the language switch aligned on the desktop head", () => {
    const view = page();
    expect(view.container.querySelector(".setup__top .locale-switch")).toBeTruthy();
    // Nothing hides the switch at the desktop breakpoint any more.
    const hidden = findDeclarations(".setup__locale", {
      path: "pages/setup/ui/SetupPage.css",
    }).filter((declaration) => declaration.prop === "display" && declaration.value === "none");
    expect(hidden).toEqual([]);
    // The head keeps horizontal room for the help control's focus ring.
    const head = findRules(".setup__head", { path: "pages/setup/ui/SetupPage.css" })[0];
    if (!head) throw new Error("no .setup__head rule");
    expect(declValue(head, "padding")).toContain("6px");
  });

  it("picks a catalog vendor from its cards and previews live Models after entering a key", async () => {
    const view = page({
      vendors: [vendor()],
      onPreviewProvider: async () => endpointPreview(),
    });

    click(view.getByRole("button", { name: /Acme/ }));
    expect(view.getByRole("button", { name: "Change Provider" })).toBeTruthy();
    // No static catalog preview appears before an API key is provided.
    expect(view.container.querySelector(".provider-preview")).toBeNull();
    const key = view.container.querySelector<HTMLInputElement>('[name="api_key"]');
    if (!key) throw new Error("no API key field");
    input(key, "sk-test");
    click(view.getByRole("button", { name: "Fetch available models" }));
    await waitFor(() =>
      expect(view.container.textContent).toContain("Found 2 Models · Default: acme-chat"),
    );
    // The Model allowlist stays collapsed behind Choose Models by default.
    expect(view.container.querySelector(".provider-preview__list")).toBeNull();
    click(view.getByRole("button", { name: "Choose Models" }));
    await waitFor(() =>
      expect(view.container.querySelector(".provider-preview__list")).not.toBeNull(),
    );
    expect(view.container.textContent).toContain("Acme Chat");
  });

  it("carries a failed connection's key into the retry", async () => {
    let attempts = 0;
    const view = page({
      vendors: [vendor()],
      onConnectVendor: async () => {
        attempts += 1;
        return false;
      },
    });

    click(view.getByRole("button", { name: /Acme/ }));
    const key = view.container.querySelector<HTMLInputElement>('[name="api_key"]');
    if (!key) throw new Error("no API key field");
    input(key, "sk-test");
    click(view.getByRole("button", { name: "Connect Provider" }));

    await waitFor(() => expect(attempts).toBe(1));
    await waitFor(() => expect(key.value).toBe("sk-test"));
    expect(view.container.textContent).toContain(
      "Check the address, protocol, and API key and try again.",
    );
  });

  it("accepts several manually named Models on separate lines", async () => {
    let submitted: CustomProviderInput | null = null;
    const view = page({
      vendors: [],
      onProvider: async (value) => {
        submitted = value;
        return true;
      },
    });

    input(
      view.container.querySelector('[name="base_url"]') as HTMLInputElement,
      "https://api.acme.test/v1",
    );
    input(view.container.querySelector('[name="api_key"]') as HTMLInputElement, "sk-test");
    input(
      view.container.querySelector('textarea[name="model"]') as HTMLTextAreaElement,
      "alpha\nbeta",
    );
    click(view.getByRole("button", { name: "Connect Provider" }));
    await waitFor(() => expect(submitted?.models).toEqual(["alpha", "beta"]));
    expect((submitted as CustomProviderInput | null)?.model).toBe("alpha");
  });

  it("connects the Models enabled from a custom endpoint's discovery list", async () => {
    let submitted: CustomProviderInput | null = null;
    const view = page({
      vendors: [vendor()],
      onPreviewProvider: async () => endpointPreview(),
      onProvider: async (input) => {
        submitted = input;
        return true;
      },
    });

    click(view.getByRole("button", { name: "Custom endpoint" }));
    input(
      view.container.querySelector('[name="base_url"]') as HTMLInputElement,
      "https://api.acme.test/v1",
    );
    input(view.container.querySelector('[name="api_key"]') as HTMLInputElement, "sk-test");
    click(view.getByRole("button", { name: "Fetch available models" }));

    await waitFor(() =>
      expect(view.container.querySelector('[name="discover_acme-fast"]')).toBeTruthy(),
    );
    const fastBox = view.container.querySelector<HTMLInputElement>('[name="discover_acme-fast"]');
    if (!fastBox) throw new Error("no acme-fast checkbox");
    expect(fastBox.checked).toBe(true);
    click(fastBox);
    const submit = await waitFor(() =>
      view.getByRole("button", { name: "Connect & enable 1 Models" }),
    );
    click(submit);
    await waitFor(() => expect(submitted?.enabledModels).toEqual(["acme-chat"]));
    expect((submitted as CustomProviderInput | null)?.discover).toBe(true);
  });
});
