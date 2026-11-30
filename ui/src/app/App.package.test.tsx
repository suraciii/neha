// The package page in the client: opening it from the installed list and
// keeping it current from the record's events.
import { fireEvent, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { describe, expect, it, vi } from "vitest";

import { space } from "@/test/fakeSpace";
import { button, drain, element, record, renderApp, useView, type View } from "@/test/view";

vi.mock("@/shared/api/ws", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/shared/api/ws")>()),
  Commands: (await import("@/test/fakeSpace")).FakeCommands,
}));

useView();

// Opens the Integrations library from the Plugins row.
async function openInstalledList(view: View) {
  await waitFor(() => expect(element(view, ".roster__plugins")).toBeTruthy());
  flush(() => fireEvent.click(element(view, ".roster__plugins")));
  await waitFor(() => expect(view.container.querySelector('[data-package="g1"]')).toBeTruthy());
}

// Returns the library to the roster, the way a reader leaving it does.
async function backToRoster(view: View) {
  flush(() => fireEvent.click(element(view, ".library__back button")));
  await waitFor(() => expect(element(view, ".roster")).toBeTruthy());
}

async function openInstalledPackage(view: View) {
  await openInstalledList(view);
  flush(() => fireEvent.click(button(view, "Details")));
  await waitFor(() => expect(view.container.querySelector("[data-package-detail]")).toBeTruthy());
}

describe("the package page in the client", () => {
  it("opens from the installed list and returns to it", async () => {
    const view = renderApp();
    await openInstalledPackage(view);

    expect(view.container.querySelector("[data-package-detail]")?.textContent).toContain(
      "What it brings",
    );
    expect(view.container.querySelector('[data-package="g1"]')).toBeNull();

    flush(() => fireEvent.click(button(view, "Back to Integrations")));
    expect(view.container.querySelector("[data-package-detail]")).toBeNull();
    expect(view.container.querySelector('[data-package="g1"]')).toBeTruthy();
  });

  it("changes the package's state from its own page", async () => {
    const view = renderApp();
    await openInstalledPackage(view);

    // The page's own read answers while the list behind it is still being read
    // again, so the page shows the state its command set rather than the list's
    // older one.
    space.holdLists();
    try {
      flush(() => fireEvent.click(button(view, "Disable")));
      await waitFor(() => expect(button(view, "Enable")).toBeTruthy());
    } finally {
      space.releaseLists();
    }
    await waitFor(() => expect(button(view, "Enable")).toBeTruthy());
    expect(space.packages.find((plugin) => plugin.plugin === "g1")?.enabled).toBe(false);
  });

  it("keeps the package's page open across an unrelated record event", async () => {
    const view = renderApp();
    await openInstalledPackage(view);

    record("neha.plugin.enabled", { plugin: "g1" });
    await drain();
    expect(view.container.querySelector("[data-package-detail]")).toBeTruthy();
    // The event reads the list alone; the page's own read is not asked for
    // again.
    expect(space.asked.filter((asked) => asked === "plugin_detail")).toHaveLength(1);
  });

  it("shows the state another client gave the package", async () => {
    const view = renderApp();
    await openInstalledPackage(view);

    // Another client disabled the package: the list this view holds reads
    // itself again, and the open page follows the list rather than its own
    // older answer.
    space.packages = space.packages.map((known) =>
      known.plugin === "g1" ? { ...known, enabled: false } : known,
    );
    record("neha.plugin.disabled", { plugin: "g1" });

    await waitFor(() => expect(button(view, "Enable")).toBeTruthy());
    expect(view.container.querySelector("[data-package-detail]")).toBeTruthy();
    expect(view.container.textContent).toContain("Disabled");
  });

  it("closes the page when another client removes the package", async () => {
    const view = renderApp();
    await openInstalledPackage(view);

    // The package and the servers it brought leave the Space; the record names
    // only the package, and the lists this view holds read themselves again.
    space.packages = [];
    space.servers = space.servers.filter((server) => server.plugin !== "g1");
    record("neha.plugin.removed", { plugin: "g1" });

    await waitFor(() => expect(view.container.querySelector("[data-package-detail]")).toBeNull());
    await waitFor(() => expect(view.container.textContent).toContain("No packages installed."));
  });

  it("does not reopen the page when its answer lands after the reader left", async () => {
    const view = renderApp();
    await openInstalledList(view);

    // The page's read is still on its way when the reader leaves the view and
    // comes back to the list.
    space.holdDetails();
    try {
      flush(() => fireEvent.click(button(view, "Details")));
      await waitFor(() => expect(space.asked).toContain("plugin_detail"));
      await backToRoster(view);
      await drain();
      flush(() => fireEvent.click(element(view, ".roster__plugins")));
    } finally {
      space.releaseDetails();
    }

    // The answer belongs to the opening the reader left: the page stays closed,
    // and the read is over once its buttons are usable again.
    await waitFor(() => expect(button(view, "Details").disabled).toBe(false));
    expect(view.container.querySelector("[data-package-detail]")).toBeNull();
  });

  it("closes the page when the reader loses the Admin role", async () => {
    const view = renderApp();
    await openInstalledPackage(view);

    // The Space's Owner demoted the reader; the record names the new role and
    // the directory answer takes the reader's own from it.
    space.users = space.users.map((known) =>
      known.id === "u1" ? { ...known, role: "member" } : known,
    );
    record("neha.user.updated", { user: "u1", role: "member" });
    await waitFor(() => expect(view.container.querySelector("[data-package-detail]")).toBeNull());

    // The role comes back, but the page the reader lost stays closed.
    space.users = space.users.map((known) =>
      known.id === "u1" ? { ...known, role: "owner" } : known,
    );
    record("neha.user.updated", { user: "u1", role: "owner" });
    await waitFor(() => expect(button(view, "Details")).toBeTruthy());
    expect(view.container.querySelector("[data-package-detail]")).toBeNull();
  });
});
