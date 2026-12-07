import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, describe, expect, it } from "vitest";

import type { Account, CatalogVendor } from "@/shared/api";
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

  it("keeps field help behind the help control", async () => {
    const view = page();

    flush(() => fireEvent.click(view.getByRole("button", { name: "Help" })));
    await waitFor(() => expect(document.querySelector('[role="dialog"]')).toBeTruthy());
    const help = document.querySelector('[role="dialog"]');
    expect(help?.textContent).toContain("Space Provider");
    expect(help?.textContent).toContain("Stored encrypted in this Space. It can't be read back.");
  });

  it("does not show the Provider form to a Member", () => {
    const view = page({ admin: false });

    expect(view.container.textContent).toContain(
      "Ask the Space Admin to connect a Provider before a Bot can work.",
    );
    expect(view.container.querySelector("form.provider-connect")).toBeNull();
  });
});
