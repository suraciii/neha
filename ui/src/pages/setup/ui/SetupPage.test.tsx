import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, describe, expect, it } from "vitest";

import type { Account, CatalogVendor } from "@/shared/api";
import { declValue, findDeclarations, findRules } from "@/test/cssAudit";
import SetupPage from "./SetupPage";

afterEach(cleanup);

function page(options: { admin?: boolean } = {}) {
  return render(() => (
    <SetupPage
      account={{ id: "u1", name: "Ada", is_admin: options.admin ?? true } as unknown as Account}
      vendors={[] as CatalogVendor[]}
      busy={false}
      error={null}
      readFailed={false}
      onRetryWorkspace={() => {}}
      onConnectVendor={async () => true}
      onProvider={async () => true}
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
});
