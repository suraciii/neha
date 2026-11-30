// One installed package's own page: the facts a reader checks, the images the
// package declares, what the install brought, and the state the Admin may
// change.
import { fireEvent, render } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";

import type { PackageView } from "@/shared/api/wire";
import { setLocale } from "@/shared/i18n";
import { button, element, useView, type View } from "@/test/view";
import PackageDetailView, { type PackageDetailViewProps } from "./PackageDetailView";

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
