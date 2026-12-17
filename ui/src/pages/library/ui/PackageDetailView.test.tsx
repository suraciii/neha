// One package page: readable facts and contents, User-facing connection state,
// Admin controls, and collapsed machine details.
import { fireEvent, render } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";

import type { McpServer, McpToolsResult, PackageView, SkillDetail } from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import { declValue, findRules } from "@/test/cssAudit";
import { botUsageOf, space, stdioServer } from "@/test/fakeSpace";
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

const skillDetail: SkillDetail = {
  skill: "k1",
  library: "space",
  bot: null,
  name: "Weekly report",
  description: "Writes the week's report.",
  body: "Write the week's report.",
  scripts: [
    {
      name: "report.py",
      sha256: "sha256:report",
      content: 'print("Weekly report")',
    },
  ],
  references: [{ name: "schema.json", sha256: "sha256:schema" }],
  assets: [{ name: "template.md", sha256: "sha256:template" }],
  by: "u1",
  plugin: "g1",
  truncated: false,
};

const localTools: McpToolsResult = {
  server: "s3",
  connected: true,
  tools: [{ name: "write_report", description: "Write the weekly report." }],
};

function renderPage(overrides: Partial<PackageDetailViewProps> = {}) {
  const onEnabled = vi.fn(async () => true);
  const onRemove = vi.fn(async () => true);
  const onConnect = vi.fn(async () => {});
  const onSignIn = vi.fn(async () => {});
  const onRetry = vi.fn(async () => {});
  const onBot = vi.fn(async () => true);
  const onLoadTools = vi.fn(async () => {});
  const onLoadSkill = vi.fn(async () => {});
  const onLoadScript = vi.fn(async () => 'print("loaded")');
  const props: PackageDetailViewProps = {
    package: page,
    servers: [server, stdioServer],
    bots: [space.bot],
    accountId: "u1",
    isAdmin: true,
    members: 1,
    busy: false,
    error: null,
    updateAvailable: false,
    scope: "space",
    onScopeChange: vi.fn(),
    onEnabled,
    onRemove,
    onConnect,
    onSignIn,
    onRetry,
    onOAuthInfo: vi.fn(async () => null),
    onOAuthClientSet: vi.fn(async () => true),
    onOAuthClientClear: vi.fn(async () => true),
    onBot,
    serverTools: {
      s2: {
        status: "ready",
        result: { server: "s2", connected: false, tools: [], reason: "auth_required" },
        error: null,
      },
      s3: { status: "ready", result: localTools, error: null },
    },
    skillDetails: {
      k1: { status: "ready", detail: skillDetail, error: null },
    },
    capabilityRevision: 0,
    onLoadTools,
    onLoadSkill,
    onLoadScript,
    ...overrides,
  };
  const view = render(() => <PackageDetailView {...props} />);
  return {
    view,
    onEnabled,
    onRemove,
    onConnect,
    onSignIn,
    onRetry,
    onBot,
    onLoadTools,
    onLoadSkill,
    onLoadScript,
  };
}

afterEach(() => {
  setLocale("en-US");
});

describe("PackageDetailView", () => {
  it("states the package's facts and contents while machine details stay collapsed", () => {
    const { view } = renderPage();
    const text = view.container.textContent ?? "";

    // The page head names the package; the body starts with its version.
    expect(text).toContain("1.2.0");
    expect(text).toContain("Writes the weekly report from the record.");
    expect(text).toContain("Acme");
    expect(text).toContain("https://example.com/reports");
    expect(text).toContain("Reports");
    expect(text).toContain("Weekly report");
    expect(text).toContain("Sign-in required");
    expect(text).not.toContain("Connected by");
    // An installed package already lists its tools and skills above, so the
    // preview-only recap stays out of the page.
    expect(view.container.querySelector('[data-group="contents"]')).toBeNull();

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

  it("hides the browser's disclosure marker so only the chevron remains", () => {
    const LAYOUT_CSS = "pages/library/ui/LibraryPage.css";
    const summary = findRules(".package-detail__technical summary", { path: LAYOUT_CSS })[0];
    expect(summary && declValue(summary, "list-style")).toBe("none");
    const marker = findRules(".package-detail__technical summary::-webkit-details-marker", {
      path: LAYOUT_CSS,
    })[0];
    expect(marker && declValue(marker, "display")).toBe("none");
    // The client's own chevron still turns when the details open.
    const open = findRules(".package-detail__technical[open] summary .icon", {
      path: LAYOUT_CSS,
    })[0];
    expect(open && declValue(open, "transform")).toBe("rotate(180deg)");
  });

  it("does not turn a homepage the browser may not open into a link", () => {
    const { view } = renderPage({ package: { ...page, homepage: "javascript:alert(1)" } });
    expect(view.container.querySelector(".package-detail a")).toBeNull();
  });

  it("shows a directory preview's publisher badge and documentation link", () => {
    const { view } = renderPage({
      package: { ...page, enabled: null },
      directoryMeta: { first_party: true, official: true },
      resourceDocumentation: "https://mcp.example.com/docs",
    });
    const badge = element(view, '[data-directory-badge="first-party"]');
    expect(badge.textContent).toContain("Official domain verified");
    const docs = element<HTMLAnchorElement>(view, "[data-url-preview-documentation] a");
    expect(docs.getAttribute("href")).toBe("https://mcp.example.com/docs");
    expect(docs.getAttribute("target")).toBe("_blank");
    expect(docs.getAttribute("rel")).toBe("noopener noreferrer");
  });

  it("distinguishes official and community publishers and leaves a manual preview unbadged", () => {
    const official = renderPage({
      package: { ...page, enabled: null },
      directoryMeta: { first_party: false, official: true },
    });
    expect(element(official.view, '[data-directory-badge="official"]').textContent).toContain(
      "Official publisher",
    );
    const community = renderPage({
      package: { ...page, enabled: null },
      directoryMeta: { first_party: false, official: false },
    });
    expect(element(community.view, '[data-directory-badge="community"]').textContent).toContain(
      "Community registry",
    );
    const manual = renderPage({
      package: { ...page, enabled: null },
      signInRequired: false,
      resourceDocumentation: "javascript:alert(1)",
    });
    expect(manual.view.container.querySelector("[data-directory-badge]")).toBeNull();
    expect(manual.view.container.querySelector("[data-url-preview-documentation]")).toBeNull();
  });

  it("shows what a package brings in the pre-install preview", () => {
    const { view } = renderPage({ package: { ...page, enabled: null } });
    const contents = element(view, '[data-group="contents"]');
    expect(contents.textContent).toContain("What it brings");
    expect(contents.textContent).toContain("Reports");
    expect(contents.textContent).toContain("Weekly report");
  });

  it("offers the state action and quiet update availability to an Admin", () => {
    const { view, onEnabled } = renderPage({ updateAvailable: true });
    flush(() => fireEvent.click(button(view, "Disable")));
    expect(onEnabled).toHaveBeenCalledWith(false);
    expect(view.container.textContent).toContain("Update available");
    expect(maybeButton(view, "Update")).toBeNull();
  });

  it("reads tools on demand and separates connected, disconnected, and empty servers", () => {
    const { view, onLoadTools, onSignIn } = renderPage({
      serverTools: {
        s2: {
          status: "ready",
          result: { server: "s2", connected: false, tools: [], reason: "auth_required" },
          error: null,
        },
        s3: {
          status: "ready",
          result: { server: "s3", connected: true, tools: [] },
          error: null,
        },
      },
    });

    expect(onLoadTools).toHaveBeenCalledWith("s2", false);
    expect(onLoadTools).toHaveBeenCalledWith("s3", false);
    const tools = element(view, '[data-group="tools"]');
    expect(tools.textContent).toContain("Sign in to view this server's tools.");
    expect(tools.textContent).toContain("This server offers no tools.");
    const signIn = [...tools.querySelectorAll("button")].find(
      (known) => known.textContent?.trim() === "Sign in",
    );
    if (!signIn) throw new Error("no tool Sign in button");
    flush(() => fireEvent.click(signIn));
    expect(onSignIn).toHaveBeenCalledWith("s2", "space");
  });

  it("distinguishes unreachable and failed servers and lets the reader retry", () => {
    const { view, onRetry } = renderPage({
      serverTools: {
        s2: {
          status: "error",
          result: { server: "s2", connected: false, tools: [], reason: "unreachable" },
          error: null,
        },
        s3: {
          status: "error",
          result: { server: "s3", connected: false, tools: [], reason: "failed" },
          error: null,
        },
      },
    });

    const unreachable = element(view, '[data-tool-server="s2"]');
    const failed = element(view, '[data-tool-server="s3"]');
    expect(unreachable.textContent).toContain(
      "This server cannot be reached. Check the address and try again.",
    );
    expect(failed.textContent).toContain("The server connection failed. Try again.");
    const retryUnreachable = [...unreachable.querySelectorAll("button")].find(
      (known) => known.textContent?.trim() === "Try again",
    );
    const retryFailed = [...failed.querySelectorAll("button")].find(
      (known) => known.textContent?.trim() === "Try again",
    );
    if (!retryUnreachable || !retryFailed) throw new Error("no tool retry button");
    flush(() => fireEvent.click(retryUnreachable));
    flush(() => fireEvent.click(retryFailed));
    expect(onRetry).toHaveBeenCalledWith("s2");
    expect(onRetry).toHaveBeenCalledWith("s3");
  });

  it("shows a connected server's tool names and descriptions", () => {
    const { view } = renderPage();
    const tools = element(view, '[data-group="tools"]');
    flush(() => fireEvent.click(button(view, "Show tools")));
    // The server's list is collapsed until the reader asks for it.
    expect(tools.textContent).toContain("write_report");
    expect(tools.textContent).toContain("Write the weekly report.");
  });

  it("clamps a long tool description and expands it on demand", () => {
    const description = "A long tool description. ".repeat(20);
    const { view } = renderPage({
      serverTools: {
        s3: {
          status: "ready",
          result: {
            server: "s3",
            connected: true,
            tools: [{ name: "long_tool", description }],
          },
          error: null,
        },
      },
    });
    flush(() => fireEvent.click(button(view, "Show tools")));
    const text = element(view, '[data-tool-server="s3"] .package-detail__tool-text');
    expect(text.classList.contains("is-open")).toBe(false);
    flush(() => fireEvent.click(button(view, "Show more")));
    expect(text.classList.contains("is-open")).toBe(true);
    expect(button(view, "Show less")).toBeTruthy();
  });

  it("hides the Bot section when the owner has no Bots", () => {
    const { view } = renderPage({ bots: [] });
    expect(view.container.querySelector('[data-group="bots"]')).toBeNull();
  });

  it("shows Skill instructions, file names, and read-only scripts without Edit", () => {
    const { view, onLoadSkill } = renderPage();
    const skills = element(view, '[data-group="skills"]');
    expect(onLoadSkill).toHaveBeenCalledWith("k1", false);
    expect(skills.textContent).toContain("Write the week's report.");
    expect(skills.textContent).toContain("schema.json");
    expect(skills.textContent).toContain("template.md");
    expect(skills.textContent).toContain("report.py");
    expect(skills.textContent).toContain('print("Weekly report")');
    expect(maybeButton(view, "Edit Skill")).toBeNull();
    // The Skill's details stay folded until the reader opens them.
    const folded = element<HTMLDetailsElement>(view, ".package-detail__skill");
    expect(folded.open).toBe(false);
    flush(() => fireEvent.click(element(view, ".package-detail__skill summary")));
    expect(folded.open).toBe(true);
  });

  it("keeps loading and failed reads distinct from empty contents", () => {
    const { view } = renderPage({
      serverTools: {
        s2: { status: "loading", result: null, error: null },
        s3: { status: "error", result: null, error: "The server could not be read." },
      },
      skillDetails: {
        k1: { status: "error", detail: null, error: "The Skill could not be read." },
      },
    });

    expect(element(view, '[data-tool-server="s2"]').textContent).toContain("Loading tools…");
    expect(element(view, '[data-tool-server="s3"]').textContent).toContain(
      "The server could not be read.",
    );
    expect(element(view, '[data-package-skill-detail="k1"]').textContent).toContain(
      "The Skill could not be read.",
    );
    expect(view.container.textContent).not.toContain("This server offers no tools.");
  });

  it("names the affected Bots and credentials before removal without a precise count", () => {
    const bot = { ...space.bot, mcps: ["s2"], skills: [], usage: botUsageOf() };
    const { view, onRemove } = renderPage({ bots: [bot] });
    flush(() => fireEvent.click(button(view, "Remove")));
    expect(view.container.textContent).toContain("Bots that use it");
    expect(view.container.textContent).toContain("credentials are cleared");
    expect(onRemove).not.toHaveBeenCalled();
    flush(() => fireEvent.click(button(view, "Remove reports")));
    expect(onRemove).toHaveBeenCalledWith("g1");
  });

  it("removes a pure Skill package without claiming saved credentials", () => {
    const pureSkill: PackageView = {
      ...page,
      plugin: "g-coding",
      name: "coding",
      source: "builtin://official",
      servers: [],
      skills: [{ skill: "k1", name: "coding", description: "Build and debug software." }],
      skipped: ["skill coding: skipped because the Space already has a Skill named coding"],
    };
    const { view, onRemove } = renderPage({ package: pureSkill, servers: [] });
    const remove = button(view, "Remove");
    expect(remove.getAttribute("aria-label")).toBe("Remove Coding");
    flush(() => fireEvent.click(remove));
    expect(view.container.textContent).toContain(
      "Remove Coding? It will be removed from Bots that use it.",
    );
    expect(view.container.textContent).not.toContain("credentials are cleared");
    flush(() => fireEvent.click(button(view, "Remove Coding")));
    expect(onRemove).toHaveBeenCalledWith("g-coding");
  });

  it("keeps another source's package name and the server removal hint", () => {
    const external: PackageView = {
      ...page,
      plugin: "g-external",
      name: "coding",
      source: "https://example.com/coding.zip",
    };
    const { view } = renderPage({ package: external });
    flush(() => fireEvent.click(button(view, "Remove")));
    expect(view.container.textContent).toContain(
      "Remove coding? It will be removed from Bots that use it, and its saved credentials are cleared.",
    );
    expect(view.container.textContent).not.toContain("Remove Coding?");
  });

  it("keeps connection controls but no Admin write controls for a Member", () => {
    const { view } = renderPage({ isAdmin: false, members: 3 });
    expect(button(view, "Sign in")).toBeTruthy();
    expect(button(view, "Use access token")).toBeTruthy();
    expect(maybeButton(view, "Disable")).toBeNull();
    expect(maybeButton(view, "Update")).toBeNull();
    expect(maybeButton(view, "Remove")).toBeNull();
  });

  it("localizes official copy but keeps another source's copy", () => {
    flush(() => setLocale("zh-CN"));
    const official = renderPage({
      package: { ...page, name: "gmail", source: "builtin://official" },
    });
    expect(official.view.container.textContent).toContain("整理收件箱");

    const external = renderPage({
      package: { ...page, name: "gmail", source: "https://example.com/gmail.zip" },
    });
    expect(external.view.container.textContent).toContain(
      "Writes the weekly report from the record.",
    );
    expect(external.view.container.textContent).not.toContain("整理收件箱");
  });
});
