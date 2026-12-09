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
  it("asks only for a Provider", () => {
    const view = page();

    expect(view.container.querySelector("h1")?.textContent).toBe("Connect a Provider");
    // The first Bot is the Space's own work; first run never names one.
    expect(view.container.querySelector(".setup__progress")).toBeNull();
    expect(view.container.querySelector('[name="bot_name"]')).toBeNull();
    expect(view.container.querySelector("form.provider-connect")).toBeTruthy();
    // Help is a real control, not always-visible explanatory copy.
    expect(view.container.querySelector('[aria-label="Help"]')).toBeTruthy();
  });

  it("keeps field help in an inline disclosure, never over the form", () => {
    const view = page();

    const help = view.container.querySelector<HTMLDetailsElement>(".setup__help-inline");
    if (!help) throw new Error("no inline help");
    // The same words as the wide popover, in the head's own flow.
    expect(help.querySelector("summary")?.getAttribute("aria-label")).toBe("Help");
    expect(help.textContent).toContain("Space Provider");
    expect(help.textContent).toContain("Stored encrypted in this Space. It can't be read back.");
    // No floating layer exists to cover the form or its Connect action.
    expect(document.querySelector('[role="dialog"]')).toBeNull();
    expect(view.container.querySelector("form.provider-connect")).toBeTruthy();
  });

  it("uses the floating help only when the wide layout has a free margin", async () => {
    const original = window.matchMedia;
    Object.defineProperty(window, "matchMedia", {
      configurable: true,
      writable: true,
      value: (query: string) => ({
        matches: query.includes("min-width: 1400px"),
        media: query,
        addEventListener: () => {},
        removeEventListener: () => {},
      }),
    });
    try {
      const view = page();
      expect(view.container.querySelector(".setup__help-inline")).toBeNull();
      flush(() => fireEvent.click(view.getByRole("button", { name: "Help" })));
      await waitFor(() => expect(document.querySelector('[role="dialog"]')).toBeTruthy());
    } finally {
      Object.defineProperty(window, "matchMedia", {
        configurable: true,
        writable: true,
        value: original,
      });
    }
  });

  it("centres the title and form in the reading column on the widest layout", () => {
    const wide = { path: "pages/setup/ui/SetupPage.css", media: "(min-width: 1400px)" };
    const title = findRules(".setup__head h1", wide)[0];
    if (!title) throw new Error("no wide title rule");
    expect(declValue(title, "width")).toBe("min(100%, 720px)");
    expect(declValue(title, "margin-inline")).toBe("auto");

    const column = findRules(".setup > :not(.setup__head)", wide)[0];
    if (!column) throw new Error("no wide form rule");
    expect(declValue(column, "width")).toBe("min(100%, 720px)");
    expect(declValue(column, "margin-inline")).toBe("auto");

    // The head row keeps the page's width so the help note lands in the right
    // margin rather than over the form.
    const head = findRules(".setup__head", wide)[0];
    if (!head) throw new Error("no wide head rule");
    expect(declValue(head, "width")).toBe("100%");
  });

  it("does not show the Provider form to a Member", () => {
    const view = page({ admin: false });

    expect(view.container.textContent).toContain(
      "Ask the Space Admin to connect a Provider before a Bot can work.",
    );
    expect(view.container.querySelector("form.provider-connect")).toBeNull();
  });

  it("keeps the language switch on the desktop head", () => {
    const view = page();
    expect(view.container.querySelector(".setup__top .locale-switch")).toBeTruthy();
    // Nothing hides the switch at the desktop breakpoint any more.
    const hidden = findDeclarations(".setup__locale", {
      path: "pages/setup/ui/SetupPage.css",
    }).filter((declaration) => declaration.prop === "display" && declaration.value === "none");
    expect(hidden).toEqual([]);
    // The page keeps horizontal room for the help control's 4px focus ring, so
    // the narrow layout cannot clip it.
    const setup = findRules(".setup", { path: "pages/setup/ui/SetupPage.css" })[0];
    if (!setup) throw new Error("no .setup rule");
    expect(declValue(setup, "padding")).toContain("6px");
  });

  it("picks a catalog vendor from its cards and previews one summary line", async () => {
    const view = page({
      vendors: [vendor()],
      onPreviewCatalog: async () => catalogPreview(),
    });

    click(view.getByRole("button", { name: /Acme/ }));
    expect(view.getByRole("button", { name: "Change Provider" })).toBeTruthy();
    await waitFor(() =>
      expect(view.container.textContent).toContain("Will connect 2 Models · Default: acme-chat"),
    );
    // The read-only list stays a disclosure, not the default reading.
    expect(view.container.querySelector(".provider-preview__list")).toBeNull();
    click(view.getByRole("button", { name: "View Models" }));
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

  it("connects the Models picked from a custom endpoint's discovery list", async () => {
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
      expect(view.container.querySelector('[name="discover_acme-chat"]')).toBeTruthy(),
    );
    click(view.getByRole("button", { name: "Select all" }));
    const submit = await waitFor(() =>
      view.getByRole("button", { name: "Connect the 2 selected Models" }),
    );
    click(submit);
    await waitFor(() => expect(submitted?.selectedModels).toEqual(["acme-chat", "acme-fast"]));
  });
});
