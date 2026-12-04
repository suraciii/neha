// One package page: readable facts and contents, User-facing connection state,
// Admin controls, and collapsed machine details.
import { fireEvent, render } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";

import type { McpServer, PackageView } from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import { botUsageOf, space } from "@/test/fakeSpace";
import { button, element, maybeButton, useView, type View } from "@/test/view";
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

const server: McpServer = {
  server: "s2",
  name: "Reports",
  url: "https://mcp.example.com/reports",
  scope: "space",
  user: null,
  by: "u1",
  by_name: "Ada",
  plugin: "g1",
  connected: false,
  credential: "none",
  reason: "auth_required",
};

function renderPage(overrides: Partial<PackageDetailViewProps> = {}) {
  const onBack = vi.fn();
  const onEnabled = vi.fn(async () => true);
  const onRemove = vi.fn(async () => true);
  const onUpdate = vi.fn(async () => true);
  const onConnect = vi.fn(async () => {});
  const onSignIn = vi.fn(async () => {});
  const onRetry = vi.fn(async () => {});
  const onBot = vi.fn(async () => true);
  const props: PackageDetailViewProps = {
    package: page,
    servers: [server],
    bots: [space.bot],
    accountId: "u1",
    isAdmin: true,
    members: 1,
    busy: false,
    error: null,
    updateAvailable: false,
    scope: "space",
    onScopeChange: vi.fn(),
    onBack,
    onEnabled,
    onRemove,
    onUpdate,
    onConnect,
    onSignIn,
    onRetry,
    onBot,
    ...overrides,
  };
  const view = render(() => <PackageDetailView {...props} />);
  return { view, onBack, onEnabled, onRemove, onUpdate, onConnect, onSignIn, onRetry, onBot };
}

afterEach(() => {
  setLocale("en-US");
});

describe("PackageDetailView", () => {
  it("states the package's facts and contents while machine details stay collapsed", () => {
    const { view } = renderPage();
    const text = view.container.textContent ?? "";

    expect(text).toContain("reports");
    expect(text).toContain("1.2.0");
    expect(text).toContain("Writes the weekly report from the record.");
    expect(text).toContain("Acme");
    expect(text).toContain("https://example.com/reports");
    expect(text).toContain("What it brings");
    expect(text).toContain("Reports");
    expect(text).toContain("Weekly report");
    expect(text).toContain("Sign-in required");
    expect(text).not.toContain("Connected by");

    const details = element<HTMLDetailsElement>(
      view as unknown as View,
      "[data-technical-details]",
    );
    expect(details.open).toBe(false);
    flush(() => fireEvent.click(element(view, "[data-technical-details] summary")));
    expect(details.open).toBe(true);
    expect(details.textContent).toContain("Content digest");
    expect(details.textContent).toContain("https://github.com/example/reports");
    expect(details.textContent).toContain("mcp.json: the server");
  });

  it("does not turn a homepage the browser may not open into a link", () => {
    const { view } = renderPage({ package: { ...page, homepage: "javascript:alert(1)" } });
    expect(view.container.querySelector(".package-detail a")).toBeNull();
  });

  it("offers the state and update actions an Admin may change", () => {
    const { view, onEnabled, onUpdate } = renderPage({ updateAvailable: true });
    flush(() => fireEvent.click(button(view, "Disable")));
    expect(onEnabled).toHaveBeenCalledWith(false);
    flush(() => fireEvent.click(button(view, "Update")));
    expect(onUpdate).toHaveBeenCalledWith("g1");
  });

  it("names the affected Bot and credentials before removal", () => {
    const bot = { ...space.bot, mcps: ["s2"], skills: [], usage: botUsageOf() };
    const { view, onRemove } = renderPage({ bots: [bot] });
    flush(() => fireEvent.click(button(view, "Remove")));
    expect(view.container.textContent).toContain("1 Bot");
    expect(view.container.textContent).toContain("credentials are cleared");
    expect(onRemove).not.toHaveBeenCalled();
    flush(() => fireEvent.click(button(view, "Remove reports")));
    expect(onRemove).toHaveBeenCalledWith("g1");
  });

  it("keeps connection controls but no Admin write controls for a Member", () => {
    const { view } = renderPage({ isAdmin: false, members: 3 });
    expect(button(view, "Sign in")).toBeTruthy();
    expect(button(view, "Use access token")).toBeTruthy();
    expect(maybeButton(view, "Disable")).toBeNull();
    expect(maybeButton(view, "Update")).toBeNull();
    expect(maybeButton(view, "Remove")).toBeNull();
  });
});
