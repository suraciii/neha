// One installed package's own page: the facts a reader checks, the images the
// package declares, what the install brought, and the state the Admin may
// change.
import { fireEvent, render, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";

import PackageDetailView, { type PackageDetailViewProps } from "@/components/PackageDetailView";
import type { PackageView } from "@/shared/api/wire";
import { setLocale } from "@/shared/i18n";
import { space } from "@/test/fakeSpace";
import { button, drain, element, record, renderApp, useView, type View } from "@/test/view";

vi.mock("@/shared/api/ws", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/shared/api/ws")>()),
  Commands: (await import("@/test/fakeSpace")).FakeCommands,
}));

useView();

const page: PackageView = {
  plugin: "g1",
  enabled: true,
  name: "reports",
  version: "1.2.0",
  description: "Writes the weekly report from the record.",
  author: "Acme",
  homepage: "https://example.com/reports",
  digest: "a".repeat(64),
  commit: "0123456789abcdef",
  source: "https://github.com/example/reports",
  engines: "^0.1.0",
  compatible: true,
  icon: "data:image/png;base64,iVBORw0KGgo=",
  preview: "data:image/png;base64,iVBORw0KGgo=",
  servers: [
    {
      server: "s2",
      name: "Reports",
      transport: "streamable-http",
      url: "https://mcp.example.com/reports",
      command: null,
    },
    { server: "s3", name: "Local", transport: "stdio", url: null, command: "./bin/reporter" },
  ],
  skills: [{ skill: "k1", name: "Weekly report", description: "Writes the week's report." }],
  skipped: ["mcp.json: the server `old` is skipped because it configures a `token` header"],
};

function renderPage(overrides: Partial<PackageDetailViewProps> = {}) {
  const onBack = vi.fn();
  const onEnabled = vi.fn(() => Promise.resolve());
  const view = render(() => (
    <PackageDetailView
      package={page}
      busy={false}
      error={null}
      onBack={onBack}
      onEnabled={onEnabled}
      {...overrides}
    />
  ));
  return { view, onBack, onEnabled };
}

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

afterEach(() => {
  setLocale("en-US");
});

describe("PackageDetailView", () => {
  it("states the package's facts and everything it brought", () => {
    const { view } = renderPage();
    const text = view.container.textContent ?? "";

    expect(text).toContain("reports");
    expect(text).toContain("1.2.0");
    expect(text).toContain("Writes the weekly report from the record.");
    expect(text).toContain("Acme");
    expect(text).toContain("https://example.com/reports");
    expect(text).toContain("https://github.com/example/reports");
    expect(text).toContain("Content digest");
    expect(text).toContain("Requires Neha");
    expect(text).toContain("^0.1.0");
    expect(text).toContain("Compatible");
    expect(text).toContain("What it brings");
    expect(text).toContain("Reports");
    expect(text).toContain("https://mcp.example.com/reports");
    expect(text).toContain("./bin/reporter");
    expect(text).toContain("Weekly report");
    expect(text).toContain("Skipped");
    expect(text).toContain("mcp.json: the server");
    const icon = element<HTMLImageElement>(view as unknown as View, ".package-detail__icon");
    expect(icon.getAttribute("src")).toBe(page.icon);
    const preview = element<HTMLImageElement>(view as unknown as View, ".package-detail__preview");
    expect(preview.getAttribute("src")).toBe(page.preview);
  });

  it("does not turn a homepage the browser may not open into a link", () => {
    const { view } = renderPage({ package: { ...page, homepage: "javascript:alert(1)" } });

    expect(view.container.querySelector(".package-detail a")).toBeNull();
  });

  it("states an incompatible package's range without hiding the rest", () => {
    const { view } = renderPage({ package: { ...page, compatible: false } });

    expect(view.container.textContent).toContain("Incompatible");
    expect(view.container.textContent).toContain("What it brings");
  });

  it("offers the state the Admin may change", () => {
    const { view, onEnabled } = renderPage();
    flush(() => fireEvent.click(button(view, "Disable")));

    expect(onEnabled).toHaveBeenCalledWith(false);
  });

  it("shows the Space's refusal above the package", () => {
    const { view } = renderPage({ error: "only the Admin reads an installed package" });

    expect(view.container.querySelector(".banner--error")?.textContent).toContain(
      "only the Admin reads an installed package",
    );
  });
});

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
