// One package page: the shared feature and homepage sections, connection and
// Bot summary for an installed package, and collapsed machine details.
import { fireEvent, render, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";

import type {
  Bot,
  McpServer,
  McpToolsResult,
  PluginSetup,
  PluginView,
  SkillDetail,
  VaultEntry,
} from "@/shared/api";
import { setLocale, t } from "@/shared/i18n";
import { space, stdioServer } from "@/test/fakeSpace";
import {
  button,
  desktop,
  element,
  maybeButton,
  mobile,
  setViewWidth,
  useView,
  type View,
} from "@/test/view";
import PackageDetailView, { type PackageDetailViewProps } from "./PackageDetailView";

useView();

const page: PluginView = {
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

const connectedServer: McpServer = {
  ...server,
  connected: true,
  credential: "space",
  reason: undefined,
};

function ownedBot(id: string, mcps: string[] = [], skills: string[] = []): Bot {
  return { id, name: id, owner: "u1", mcps, skills } as Bot;
}

const skillDetail: SkillDetail = {
  skill: "k1",
  library: "space",
  bot: null,
  name: "Weekly report",
  description: "Writes the week's report.",
  body: "Write the week's report.",
  scripts: [{ name: "report.py", sha256: "sha256:report", content: 'print("Weekly report")' }],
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
  const onUpdate = vi.fn(async () => true);
  const onBots = vi.fn();
  const onUndoAutomatic = vi.fn(async () => true);
  const onConnect = vi.fn(async () => {});
  const onSignIn = vi.fn(async () => {});
  const onDisconnect = vi.fn(async () => {});
  const onRetry = vi.fn(async () => {});
  const onLoadTools = vi.fn(async () => {});
  const onLoadSkill = vi.fn(async () => {});
  const onLoadScript = vi.fn(async () => 'print("loaded")');
  const onOpenVaultSettings = vi.fn();
  const onStartBotPrompt = vi.fn();
  const props: PackageDetailViewProps = {
    package: page,
    servers: [server, stdioServer],
    bots: [space.bot],
    accountId: "u1",
    isAdmin: true,
    busy: false,
    error: null,
    updateAvailable: false,
    onUpdate,
    onBots,
    onUndoAutomatic,
    onConnect,
    onSignIn,
    onDisconnect,
    onRetry,
    onOAuthInfo: vi.fn(async () => null),
    onOAuthClientSet: vi.fn(async () => true),
    onOAuthClientClear: vi.fn(async () => true),
    serverTools: {
      s2: {
        status: "ready",
        result: { server: "s2", connected: false, tools: [], reason: "auth_required" },
        error: null,
      },
      s3: { status: "ready", result: localTools, error: null },
    },
    skillDetails: { k1: { status: "ready", detail: skillDetail, error: null } },
    capabilityRevision: 0,
    onLoadTools,
    onLoadSkill,
    onLoadScript,
    onOpenVaultSettings,
    onStartBotPrompt,
    ...overrides,
  };
  const view = render(() => <PackageDetailView {...props} />);
  return {
    view,
    onUpdate,
    onBots,
    onUndoAutomatic,
    onConnect,
    onSignIn,
    onRetry,
    onLoadTools,
    onLoadSkill,
    onLoadScript,
    onOpenVaultSettings,
    onStartBotPrompt,
  };
}

const emailSetup: PluginSetup = {
  credential: "himalaya-password",
  prompt: "Connect my mailbox for the email plugin.",
};

const setupPackage: PluginView = {
  ...page,
  plugin: "g-email",
  name: "email",
  version: "1.0.0",
  author: "Neha",
  homepage: "https://github.com/pimalaya/himalaya",
  source: "builtin://official",
  servers: [],
  skills: [{ skill: "k1", name: "email", description: "Mail skill." }],
  setup: emailSetup,
};

function vaultEntry(overrides: Partial<VaultEntry> = {}): VaultEntry {
  return {
    entry: "e1",
    kind: "secret",
    name: "himalaya-password",
    label: "Mailbox password",
    hint: "For the email plugin.",
    bots: "all",
    readable: true,
    last_used: null,
    owner: "u1",
    values: {},
    variables: [],
    ...overrides,
  };
}

function setupPage(overrides: Partial<PackageDetailViewProps> = {}) {
  return renderPage({
    package: setupPackage,
    servers: [],
    bots: [ownedBot("b1", [], ["k1"])],
    vaultEntries: [],
    vaultLoading: false,
    ...overrides,
  });
}

function setupState(overrides: Partial<PackageDetailViewProps> = {}): string | null {
  const { view } = setupPage(overrides);
  return (
    view.container.querySelector<HTMLElement>("[data-setup-state]")?.dataset.setupState ?? null
  );
}

function openTechnical(view: View) {
  flush(() => fireEvent.click(element(view, "[data-technical-details] summary")));
}

afterEach(() => {
  setLocale("en-US");
});

describe("PackageDetailView", () => {
  it("states the identity, features, homepage, and folded machine details", () => {
    const { view } = renderPage();
    const text = view.container.textContent ?? "";

    expect(element(view, "[data-package-name]").textContent).toBe("reports");
    expect(element(view, ".package-detail__subtitle").textContent).toBe("Acme · 1.2.0");
    expect(text).toContain("Writes the weekly report from the record.");
    expect(text).toContain("Writes the weekly report from the record.");
    expect(maybeButton(view, "Remove")).toBeNull();
    expect(element(view, "[data-package-installed]").textContent).toBe("Installed");

    // The static features are real package content here, and the homepage is
    // one line with its short domain label.
    const features = element(view, '[data-group="features"]');
    expect(features.textContent).toContain("Weekly report");
    expect(features.textContent).toContain("Reports");
    expect(features.textContent).toContain("https://mcp.example.com/reports");
    const homepage = element<HTMLAnchorElement>(view, ".package-detail__homepage");
    expect(homepage.getAttribute("href")).toBe("https://example.com/reports");
    expect(homepage.textContent).toContain("Plugin homepage");
    expect(homepage.textContent).toContain("example.com");
    expect(homepage.querySelector(".icon")).toBeTruthy();

    // Machine facts are folded by default and no preview safety block leaks
    // onto an installed page.
    expect(view.container.querySelector("[data-preview-safety]")).toBeNull();
    expect(view.container.querySelector('[data-group="contents"]')).toBeNull();
    const details = element<HTMLDetailsElement>(view, "[data-technical-details]");
    expect(details.open).toBe(false);
    expect(details.textContent).toContain("Content digest");
    expect(details.textContent).toContain("Version");
    expect(details.textContent).toContain("1.2.0");
    expect(details.textContent).toContain("https://github.com/example/reports");
    expect(details.textContent).toContain("Identifier");
    expect(details.textContent).toContain("mcp.json: the server");
    openTechnical(view);
    expect(details.open).toBe(true);
    const skills = details.querySelector('[data-group="skills"]');
    if (!skills) throw new Error("no skills group in technical details");
    expect(skills.textContent).toContain("Write the week's report.");
    expect(skills.textContent).toContain("schema.json");
    expect(skills.textContent).toContain("template.md");
    expect(skills.textContent).toContain("report.py");
    expect(skills.textContent).toContain('print("Weekly report")');
    expect(maybeButton(view, "Edit Skill")).toBeNull();
  });

  it("does not turn a homepage the browser may not open into a link", () => {
    const { view } = renderPage({ package: { ...page, homepage: "javascript:alert(1)" } });
    expect(view.container.querySelector(".package-detail a")).toBeNull();
  });

  it("shows the real source and digest before installation and keeps contents verbose only in technical details", () => {
    const preview = renderPage({
      package: { ...page, enabled: null, plugin: null },
      onInstall: vi.fn(),
    });
    const safety = element(preview.view, "[data-preview-safety]");
    expect(safety.classList.contains("facts")).toBe(true);
    expect(safety.parentElement?.classList.contains("package-detail")).toBe(true);
    expect(safety.textContent).toContain("https://github.com/example/reports");
    expect(safety.textContent).toContain("a".repeat(64));
    expect(preview.view.container.querySelector('[data-group="contents"]')).toBeNull();
    const details = element<HTMLDetailsElement>(preview.view, "[data-technical-details]");
    expect(details.open).toBe(false);
    expect(maybeButton(preview.view, "Install")).toBeTruthy();
  });

  it("shows a directory preview's publisher badge and documentation link", () => {
    const { view } = renderPage({
      package: { ...page, enabled: null },
      onInstall: vi.fn(),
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
      onInstall: vi.fn(),
      directoryMeta: { first_party: false, official: true },
    });
    expect(element(official.view, '[data-directory-badge="official"]').textContent).toContain(
      "Official publisher",
    );
    const community = renderPage({
      package: { ...page, enabled: null },
      onInstall: vi.fn(),
      directoryMeta: { first_party: false, official: false },
    });
    expect(element(community.view, '[data-directory-badge="community"]').textContent).toContain(
      "Community registry",
    );
    const manual = renderPage({
      package: { ...page, enabled: null },
      onInstall: vi.fn(),
      signInRequired: false,
      resourceDocumentation: "javascript:alert(1)",
    });
    expect(manual.view.container.querySelector("[data-directory-badge]")).toBeNull();
    expect(manual.view.container.querySelector("[data-url-preview-documentation]")).toBeNull();
  });

  it("shows built-in Email's features before and after installation identically", () => {
    const email: PluginView = {
      ...page,
      plugin: null,
      enabled: null,
      name: "email",
      version: "1.0.0",
      description: "Read, search, and send mail from your mailbox.",
      author: "Neha",
      homepage: "https://github.com/pimalaya/himalaya",
      source: "builtin://official",
      servers: [],
      skills: [{ skill: null, name: "email", description: "Mail skill." }],
    };
    flush(() => setLocale("zh-CN"));
    const preview = renderPage({ package: email, servers: [], onInstall: vi.fn() });
    const installed = renderPage({
      package: {
        ...email,
        plugin: "g-email",
        enabled: true,
        skills: [{ skill: "k1", name: "email", description: "Mail skill." }],
      },
      servers: [],
    });
    const previewFeatures = [
      ...element(preview.view, '[data-group="features"]').querySelectorAll(
        ".package-detail__feature",
      ),
    ].map((row) => row.textContent);
    const installedFeatures = [
      ...element(installed.view, '[data-group="features"]').querySelectorAll(
        ".package-detail__feature",
      ),
    ].map((row) => row.textContent);
    expect(previewFeatures).toEqual(installedFeatures);
    expect(previewFeatures.join("\n")).toContain("查找邮件");
    expect(previewFeatures.join("\n")).toContain("只有你确认草稿后，Bot 才会发送。");
    expect(element(installed.view, ".package-detail__homepage").textContent).toContain("插件主页");
    expect(element(installed.view, ".package-detail__homepage").textContent).toContain("GitHub");
    expect(element(preview.view, ".package-detail__subtitle").textContent).toBe("Neha");
    expect(element(installed.view, ".package-detail__subtitle").textContent).toBe("Neha");
  });

  it("offers Update to an Admin when the source has a newer version", () => {
    const { view, onUpdate } = renderPage({ updateAvailable: true });
    expect(view.container.textContent).toContain("Update available");
    flush(() => fireEvent.click(button(view, "Update")));
    expect(onUpdate).toHaveBeenCalledWith("g1");
  });

  it("reads tools on demand and lists only connected servers in the tools section", async () => {
    const { view, onLoadTools, onSignIn } = renderPage({
      serverTools: {
        s2: {
          status: "ready",
          result: { server: "s2", connected: false, tools: [], reason: "auth_required" },
          error: null,
        },
        s3: { status: "ready", result: { server: "s3", connected: true, tools: [] }, error: null },
      },
    });

    expect(onLoadTools).toHaveBeenCalledWith("s2", false);
    expect(onLoadTools).toHaveBeenCalledWith("s3", false);
    const tools = element(view, '[data-group="tools"]');
    expect(tools.querySelector('[data-tool-server="s2"]')).toBeNull();
    expect(tools.textContent).not.toContain("Sign in to view this server's tools.");
    expect(tools.textContent).toContain("This server offers no tools.");
    const connections = element(view, '[data-group="connections"]');
    await waitFor(() =>
      expect(
        [...connections.querySelectorAll("button")].some(
          (known) => known.textContent?.trim() === "Sign in",
        ),
      ).toBe(true),
    );
    const signIn = [...connections.querySelectorAll("button")].find(
      (known) => known.textContent?.trim() === "Sign in",
    );
    if (!signIn) throw new Error("no Sign in button in Connections");
    flush(() => fireEvent.click(signIn));
    expect(onSignIn).toHaveBeenCalledWith("s2");
  });

  it("keeps discovery-required OAuth clients out of the tools section and opens the token form", async () => {
    const onOAuthInfo = vi.fn(async () => ({
      server: "s2",
      url: "https://mcp.example.com/reports",
      issuer: "https://github.com/login/oauth",
      redirect_uri: "https://space.example/api/mcp/signin/be900b6daa968c60/callback",
      registration_supported: false,
      scopes_supported: [],
      sign_in_ready: false,
      reason: "client_required" as const,
    }));
    const { view, onSignIn } = renderPage({ onOAuthInfo });

    await waitFor(() => expect(onOAuthInfo).toHaveBeenCalledTimes(1));
    await waitFor(() => expect(view.queryByLabelText(t("integrations.token"))).toBeTruthy());
    expect(view.container.querySelector('[data-tool-server="s2"]')).toBeNull();
    expect(view.queryByRole("button", { name: "Sign in to Reports" })).toBeNull();
    // The connection section hides its Sign in button and opens the token form.
    expect(view.getByLabelText(t("integrations.token"))).toBeTruthy();
    const connections = element(view, '[data-group="connections"]');
    expect(
      [...connections.querySelectorAll("button")].some(
        (known) => known.textContent?.trim() === "Sign in",
      ),
    ).toBe(false);
    expect(onSignIn).not.toHaveBeenCalled();
  });

  it("keeps Sign in in the connections section when OAuth sign-in is ready", async () => {
    const onOAuthInfo = vi.fn(async () => ({
      server: "s2",
      url: "https://mcp.example.com/reports",
      issuer: "https://github.com/login/oauth",
      redirect_uri: "https://space.example/api/mcp/signin/be900b6daa968c60/callback",
      registration_supported: false,
      scopes_supported: [],
      sign_in_ready: true,
    }));
    const { view, onSignIn } = renderPage({ onOAuthInfo });

    await waitFor(() => expect(onOAuthInfo).toHaveBeenCalledTimes(1));
    await waitFor(() => expect(maybeButton(view, "Sign in")).toBeTruthy());
    const signIn = button(view, "Sign in");
    expect(element(view, '[data-group="connections"]').contains(signIn)).toBe(true);
    expect(view.container.querySelector('[data-tool-server="s2"]')).toBeNull();
    flush(() => fireEvent.click(signIn));
    expect(onSignIn).toHaveBeenCalledWith("s2");
    expect(view.queryByLabelText(t("integrations.token"))).toBeNull();
  });

  it("shows failed connections and lets the reader retry without duplicate tool banners", () => {
    const { view, onRetry } = renderPage({
      servers: [
        { ...server, connected: false, credential: "none", reason: "unreachable" },
        { ...stdioServer, connected: false, credential: "none", reason: "failed" },
      ],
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

    expect(view.container.querySelector('[data-group="tools"]')).toBeNull();
    const unreachable = element(view, '[data-connection-server="s2"]');
    const failed = element(view, '[data-connection-server="s3"]');
    expect(unreachable.textContent).toContain("Connection failed");
    expect(failed.textContent).toContain("Connection failed");
    expect(unreachable.textContent).toContain(
      "The server could not be reached. Check the address and try again.",
    );
    expect(failed.textContent).toContain(
      "The server could not be reached. Check the address and try again.",
    );
    const retryUnreachable = [...unreachable.querySelectorAll("button")].find(
      (known) => known.textContent?.trim() === "Try again",
    );
    const retryFailed = [...failed.querySelectorAll("button")].find(
      (known) => known.textContent?.trim() === "Try again",
    );
    if (!retryUnreachable || !retryFailed) throw new Error("no retry button in Connections");
    flush(() => fireEvent.click(retryUnreachable));
    flush(() => fireEvent.click(retryFailed));
    expect(onRetry).toHaveBeenCalledWith("s2");
    expect(onRetry).toHaveBeenCalledWith("s3");
  });

  it("hides the tool count when the tools read reports the server unconnected", () => {
    const { view } = renderPage({
      servers: [connectedServer],
      serverTools: {
        s2: {
          status: "ready",
          result: { server: "s2", connected: false, tools: [], reason: "unreachable" },
          error: null,
        },
      },
    });
    const tools = element(view, '[data-group="tools"]');
    expect(tools.textContent).toContain("Connect this server to view its tools.");
    expect(tools.textContent).not.toContain("0 tools");
  });

  it("keeps recovery actions for a failed server that still has a personal credential", async () => {
    const personalFailed: McpServer = {
      ...server,
      connected: false,
      credential: "user",
      reason: "failed",
    };
    const onOAuthInfo = vi.fn(async () => null);
    const { view, onSignIn, onRetry } = renderPage({
      servers: [personalFailed],
      serverTools: {},
      onOAuthInfo,
    });
    const connections = element(view, '[data-group="connections"]');
    expect(connections.textContent).toContain("Connection failed");
    expect(button(view, "Try again")).toBeTruthy();
    expect(button(view, "Sign in again")).toBeTruthy();
    expect(button(view, "Replace token")).toBeTruthy();
    expect(button(view, "Disconnect Reports")).toBeTruthy();

    flush(() => fireEvent.click(button(view, "Sign in again")));
    await waitFor(() => expect(onSignIn).toHaveBeenCalledWith("s2"));
    flush(() => fireEvent.click(button(view, "Replace token")));
    expect(element(view, 'input[name="connection_token_s2"]')).toBeTruthy();

    const secondary = element(view, "[data-connection-secondary]");
    const oauthToggle = [...secondary.querySelectorAll("button")].find(
      (known) => known.textContent?.trim() === "OAuth client settings",
    );
    if (!oauthToggle) throw new Error("no OAuth client settings entry");
    flush(() => fireEvent.click(oauthToggle));
    await waitFor(() => expect(element(view, '[data-oauth-settings="s2"]')).toBeTruthy());
    expect(element(view, '[data-oauth-personal="s2"]')).toBeTruthy();

    flush(() => fireEvent.click(button(view, "Try again")));
    await waitFor(() => expect(onRetry).toHaveBeenCalledWith("s2"));
  });

  it("shows a connected server's tool names and descriptions", () => {
    const { view } = renderPage();
    const tools = element(view, '[data-group="tools"]');
    flush(() => fireEvent.click(button(view, "Show tools")));
    expect(tools.textContent).toContain("write_report");
    expect(tools.textContent).toContain("Write the weekly report.");
  });

  it("clamps a long tool description and expands it on demand", () => {
    const description = "A long tool description. ".repeat(20);
    const { view } = renderPage({
      serverTools: {
        s3: {
          status: "ready",
          result: { server: "s3", connected: true, tools: [{ name: "long_tool", description }] },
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

  it("keeps the same loading and failed read states inside folded Skill details", () => {
    const { view } = renderPage({
      servers: [
        { ...server, connected: true, credential: "user", reason: undefined },
        { ...stdioServer, connected: true, credential: "user" },
      ],
      serverTools: {
        s2: { status: "loading", result: null, error: null },
        s3: { status: "error", result: null, error: "The server could not be read." },
      },
      skillDetails: {
        k1: { status: "error", detail: null, error: "The Skill could not be read." },
      },
    });
    openTechnical(view);
    expect(element(view, '[data-tool-server="s2"]').textContent).toContain("Loading tools…");
    expect(element(view, '[data-tool-server="s3"]').textContent).toContain(
      "The server could not be read.",
    );
    expect(element(view, '[data-package-skill-detail="k1"]').textContent).toContain(
      "The Skill could not be read.",
    );
    expect(view.container.textContent).not.toContain("This server offers no tools.");
  });

  it("shows a one-line Bot summary for ready packages without listing the Bots", () => {
    const readyServers = [connectedServer, stdioServer];
    const one = renderPage({
      servers: readyServers,
      bots: [ownedBot("b1", ["s2", "s3"], ["k1"])],
      updateAvailable: false,
    });
    const summary = element(one.view, "[data-bots-summary]");
    expect(summary.textContent).toContain("Available Bots");
    expect(summary.textContent).toContain("b1");
    expect(one.view.container.querySelector("[data-plugin-bot]")).toBeNull();
    flush(() => fireEvent.click(summary));
    expect(one.onBots).toHaveBeenCalledOnce();

    const none = renderPage({ servers: readyServers, bots: [] });
    expect(element(none.view, "[data-bots-summary]").textContent).toContain("No Bots yet");
    const unassigned = renderPage({ servers: readyServers, bots: [ownedBot("b1")] });
    expect(element(unassigned.view, "[data-bots-summary]").textContent).toContain("Choose Bots");

    const pair = renderPage({
      servers: readyServers,
      bots: [
        ownedBot("b1", ["s2", "s3"], ["k1"]),
        ownedBot("b2", ["s2", "s3"], ["k1"]),
        ownedBot("b3", ["s2", "s3"], ["k1"]),
        ownedBot("b4", ["s2", "s3"], ["k1"]),
      ],
    });
    const pairLabel = element(pair.view, ".package-detail__access-label").textContent;
    expect(pairLabel).toBe("All 4");
    expect(pair.view.container.querySelectorAll(".package-detail__bot-stack .bav")).toHaveLength(3);

    const partial = renderPage({
      servers: readyServers,
      bots: [
        ownedBot("b1", ["s2", "s3"], ["k1"]),
        ownedBot("b2", ["s2", "s3"], ["k1"]),
        ownedBot("b3", ["s2", "s3"], ["k1"]),
        ownedBot("b4"),
      ],
    });
    expect(element(partial.view, ".package-detail__access-label").textContent).toBe("3 Bots");
  });

  it("hides the Bot summary until the package is ready and shows the automatic enable with Undo", () => {
    const notReady = renderPage({ bots: [ownedBot("b1", ["s2", "s3"], ["k1"])] });
    expect(notReady.view.container.querySelector("[data-bots-summary]")).toBeNull();

    const ready = renderPage({
      servers: [connectedServer, stdioServer],
      bots: [ownedBot("b1", ["s2", "s3"], ["k1"])],
      autoBotName: "Scout",
    });
    expect(element(ready.view, ".package-detail__auto").textContent).toContain("Enabled for Scout");
    flush(() => fireEvent.click(button(ready.view, "Undo")));
    expect(ready.onUndoAutomatic).toHaveBeenCalledOnce();
  });

  it("keeps connection controls but no Admin write controls for a Member", async () => {
    const { view } = renderPage({ isAdmin: false });
    await waitFor(() => expect(maybeButton(view, "Sign in")).toBeTruthy());
    expect(button(view, "Sign in")).toBeTruthy();
    expect(button(view, "Use access token")).toBeTruthy();
    expect(maybeButton(view, "Update")).toBeNull();
    expect(maybeButton(view, "Remove")).toBeNull();
  });

  it("leads with Connections at every width while a token-preferred GitHub entry is unconnected", async () => {
    const githubPackage: PluginView = {
      ...page,
      plugin: "g-github",
      name: "github",
      source: "builtin://official",
      servers: [
        {
          server: "github-mcp",
          name: "github-mcp",
          transport: "streamable-http",
          url: "https://api.githubcopilot.com/mcp/",
          command: null,
        },
      ],
      skills: [{ skill: "k-github", name: "github", description: "Work with GitHub." }],
      skipped: [],
    };
    const githubServer: McpServer = {
      ...server,
      server: "github-mcp",
      name: "github-mcp",
      url: "https://api.githubcopilot.com/mcp/",
      plugin: "g-github",
      reason: "auth_required",
    };
    const onOAuthInfo = vi.fn(async () => ({
      server: "github-mcp",
      url: "https://api.githubcopilot.com/mcp/",
      issuer: "https://github.com/login/oauth",
      redirect_uri: "http://localhost:7337/api/mcp/oauth/callback",
      registration_supported: false,
      scopes_supported: [],
      sign_in_ready: false,
      reason: "client_required" as const,
    }));

    mobile();
    const phone = renderPage({
      package: githubPackage,
      servers: [githubServer],
      onOAuthInfo,
    });
    await waitFor(() => expect(phone.view.queryByLabelText(t("integrations.token"))).toBeTruthy());
    const phoneConnections = element(phone.view, '[data-group="connections"]');
    const phoneFeatures = element(phone.view, '[data-group="features"]');
    expect(
      phoneConnections.compareDocumentPosition(phoneFeatures) & Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();
    expect(
      phoneConnections.contains(element(phone.view, 'input[name="connection_token_github-mcp"]')),
    ).toBe(true);
    expect(
      phoneConnections.contains(
        phone.view.getByRole("link", { name: t("plugins.connection.tokenGuide.githubLink") }),
      ),
    ).toBe(true);
    expect(
      phone.view.container.querySelectorAll('input[name="connection_token_github-mcp"]'),
    ).toHaveLength(1);
    expect(onOAuthInfo).toHaveBeenCalledTimes(1);
    phone.view.unmount();

    desktop();
    const wide = renderPage({
      package: githubPackage,
      servers: [githubServer],
      onOAuthInfo,
    });
    const wideFeatures = element(wide.view, '[data-group="features"]');
    const wideConnections = element(wide.view, '[data-group="connections"]');
    expect(
      wideConnections.compareDocumentPosition(wideFeatures) & Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();
    expect(wide.view.container.querySelector("[data-connection-head] h3")).toBeNull();
  });

  it("keeps the connection form mounted and ordered across the narrow breakpoint", async () => {
    const githubPackage: PluginView = {
      ...page,
      plugin: "g-github",
      name: "github",
      source: "builtin://official",
      servers: [
        {
          server: "github-mcp",
          name: "github-mcp",
          transport: "streamable-http",
          url: "https://api.githubcopilot.com/mcp/",
          command: null,
        },
      ],
      skills: [{ skill: "k-github", name: "github", description: "Work with GitHub." }],
      skipped: [],
    };
    const githubServer: McpServer = {
      ...server,
      server: "github-mcp",
      name: "github-mcp",
      url: "https://api.githubcopilot.com/mcp/",
      plugin: "g-github",
      reason: "auth_required",
    };
    const onOAuthInfo = vi.fn(async () => ({
      server: "github-mcp",
      url: "https://api.githubcopilot.com/mcp/",
      issuer: "https://github.com/login/oauth",
      redirect_uri: "http://localhost:7337/api/mcp/oauth/callback",
      registration_supported: false,
      scopes_supported: [],
      sign_in_ready: false,
      reason: "client_required" as const,
    }));
    desktop();
    const { view } = renderPage({
      package: githubPackage,
      servers: [githubServer],
      onOAuthInfo,
    });
    await waitFor(() => expect(view.queryByLabelText(t("integrations.token"))).toBeTruthy());
    const connections = element(view, '[data-group="connections"]');
    const features = element(view, '[data-group="features"]');
    expect(
      connections.compareDocumentPosition(features) & Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();
    const input = element<HTMLInputElement>(view, 'input[name="connection_token_github-mcp"]');
    flush(() => fireEvent.input(input, { target: { value: "ghp_kept" } }));
    expect(input.value).toBe("ghp_kept");
    expect(onOAuthInfo).toHaveBeenCalledTimes(1);

    flush(() => setViewWidth(899));
    expect(element(view, '[data-group="connections"]')).toBe(connections);
    expect(element(view, '[data-group="features"]')).toBe(features);
    expect(
      connections.compareDocumentPosition(features) & Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();
    expect(element<HTMLInputElement>(view, 'input[name="connection_token_github-mcp"]')).toBe(
      input,
    );
    expect(input.value).toBe("ghp_kept");
    expect(onOAuthInfo).toHaveBeenCalledTimes(1);

    flush(() => setViewWidth(1440));
    expect(element(view, '[data-group="connections"]')).toBe(connections);
    expect(element(view, '[data-group="features"]')).toBe(features);
    expect(
      connections.compareDocumentPosition(features) & Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();
    expect(input.value).toBe("ghp_kept");
    expect(onOAuthInfo).toHaveBeenCalledTimes(1);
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

  it("shows a pending setup for an installed pure Skill package and starts it or opens the Vault", () => {
    const { view, onStartBotPrompt, onOpenVaultSettings } = setupPage();
    const section = element(view, '[data-group="connections"]');
    expect(section.querySelector("h2")?.textContent).toBe("Connections");
    expect(element(view, '[data-setup-state="pending"]').textContent).toContain("Setup needed");
    expect(view.container.querySelector("[data-setup-checking]")).toBeNull();
    expect(button(view, "Open Vault")).toBeTruthy();

    flush(() => fireEvent.click(button(view, "Connect email")));
    expect(onStartBotPrompt).toHaveBeenCalledWith(emailSetup.prompt);
    flush(() => fireEvent.click(button(view, "Open Vault")));
    expect(onOpenVaultSettings).toHaveBeenCalledOnce();

    const other = renderPage({
      package: {
        ...setupPackage,
        name: "notes",
        setup: { credential: "notes-key", prompt: "Set up notes." },
      },
      servers: [],
      bots: [ownedBot("b1", [], ["k1"])],
      vaultEntries: [],
      vaultLoading: false,
    });
    expect(button(other.view, "Set up connection")).toBeTruthy();
    expect(other.view.container.textContent).not.toContain("Connect email");
  });

  it("marks the setup ready only when a readable credential owned by the User reaches an enabled Bot", () => {
    expect(setupState({ vaultEntries: [vaultEntry()] })).toBe("ready");
    expect(setupState({ vaultEntries: [vaultEntry({ bots: { chosen: ["b1"] } })] })).toBe("ready");
    expect(setupState({ vaultEntries: [vaultEntry({ owner: "u2" })] })).toBe("pending");
    expect(setupState({ vaultEntries: [vaultEntry({ name: "other-password" })] })).toBe("pending");
    expect(setupState({ vaultEntries: [vaultEntry({ readable: false })] })).toBe("pending");
    expect(setupState({ vaultEntries: [vaultEntry({ bots: { chosen: ["b2"] } })] })).toBe(
      "pending",
    );
    expect(setupState({ bots: [ownedBot("b1", [], [])] })).toBe("pending");
    expect(setupState({ bots: [] })).toBe("pending");
  });

  it("shows a configured credential quietly once ready and keeps the Vault link", () => {
    const { view, onOpenVaultSettings, onStartBotPrompt } = setupPage({
      vaultEntries: [vaultEntry()],
    });
    expect(element(view, '[data-setup-state="ready"]').textContent).toContain(
      "Credential configured",
    );
    expect(maybeButton(view, "Connect email")).toBeNull();
    flush(() => fireEvent.click(button(view, "Open Vault")));
    expect(onOpenVaultSettings).toHaveBeenCalledOnce();
    expect(onStartBotPrompt).not.toHaveBeenCalled();
  });

  it("does not report a pending setup while the Vault read is loading", () => {
    const { view } = setupPage({ vaultLoading: true });
    expect(element(view, "[data-setup-checking]").textContent).toContain("Checking credentials…");
    expect(view.container.querySelector("[data-setup-state]")).toBeNull();
    expect(maybeButton(view, "Connect email")).toBeNull();
  });

  it("does not show setup on a preview or while the package declares servers", () => {
    const preview = renderPage({
      package: {
        ...setupPackage,
        plugin: null,
        enabled: null,
        skills: [{ skill: null, name: "email", description: "Mail skill." }],
      },
      servers: [],
      bots: [ownedBot("b1", [], ["k1"])],
      vaultEntries: [],
      vaultLoading: false,
      onInstall: vi.fn(),
    });
    expect(preview.view.container.querySelector('[data-group="connections"]')).toBeNull();
    expect(preview.view.container.querySelector("[data-setup-state]")).toBeNull();
    expect(preview.view.container.textContent).not.toContain("Setup needed");

    const withServers = renderPage({
      package: { ...setupPackage, servers: page.servers },
      servers: [server, stdioServer],
      bots: [ownedBot("b1", [], ["k1"])],
      vaultEntries: [],
      vaultLoading: false,
    });
    expect(withServers.view.container.querySelector("[data-setup-state]")).toBeNull();
    expect(withServers.view.container.querySelector('[data-group="connections"]')).toBeTruthy();
  });

  it("localizes the setup states and actions", () => {
    flush(() => setLocale("zh-CN"));
    const pending = setupPage();
    expect(element(pending.view, '[data-setup-state="pending"]').textContent).toContain("待配置");
    expect(button(pending.view, "连接邮箱")).toBeTruthy();
    expect(button(pending.view, "前往凭证库")).toBeTruthy();
    const ready = setupPage({ vaultEntries: [vaultEntry()] });
    expect(element(ready.view, '[data-setup-state="ready"]').textContent).toContain("已配置凭证");
    const loading = setupPage({ vaultLoading: true });
    expect(element(loading.view, "[data-setup-checking]").textContent).toContain("正在检查凭证");
  });

  it("offers Try with {Bot} once a package is connected and enabled for an owned Bot", () => {
    const onTryWithBot = vi.fn();
    const enabledBot = ownedBot("b1", ["s2", "s3"], ["k1"]);
    const { view } = renderPage({
      servers: [connectedServer, { ...stdioServer, connected: true }],
      bots: [enabledBot],
      onTryWithBot,
    });
    const bots = element(view, '[data-group="bots"]');
    const connections = element(view, '[data-group="connections"]');
    expect(
      bots.compareDocumentPosition(connections) & Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();
    const tryBtn = element<HTMLButtonElement>(view, "[data-try-with-bot]");
    expect(tryBtn.textContent?.trim()).toBe("Try with b1");
    flush(() => fireEvent.click(tryBtn));
    expect(onTryWithBot).toHaveBeenCalledWith(enabledBot, expect.stringContaining("Try using"));
    view.unmount();

    // Disabled packages and setup-pending packages hide Try with {Bot}.
    const disabled = renderPage({
      package: { ...page, enabled: false },
      servers: [connectedServer, { ...stdioServer, connected: true }],
      bots: [enabledBot],
      onTryWithBot,
    });
    expect(disabled.view.container.querySelector("[data-try-with-bot]")).toBeNull();
    disabled.view.unmount();

    const pendingSetup = setupPage({ onTryWithBot });
    expect(pendingSetup.view.container.querySelector("[data-try-with-bot]")).toBeNull();
  });

  it("offers Return to chat with {Bot} when opened from Chat and uses a tailored GitHub starter otherwise", () => {
    const onTryWithBot = vi.fn();
    const onReturnToChat = vi.fn();
    const enabledBot = ownedBot("b1", ["s2", "s3"], ["k1"]);
    const githubPackage: PluginView = {
      ...page,
      name: "github",
      source: "builtin://official",
    };

    const fromChat = renderPage({
      package: githubPackage,
      servers: [connectedServer, { ...stdioServer, connected: true }],
      bots: [enabledBot],
      returnToChatBotId: "b1",
      onReturnToChat,
      onTryWithBot,
    });
    const returnBtn = fromChat.view.getByRole("button", { name: "Return to chat with b1" });
    expect(fromChat.view.queryByRole("button", { name: "Try with b1" })).toBeNull();
    flush(() => fireEvent.click(returnBtn));
    expect(onReturnToChat).toHaveBeenCalledWith(enabledBot);
    expect(onTryWithBot).not.toHaveBeenCalled();
    fromChat.view.unmount();

    const direct = renderPage({
      package: githubPackage,
      servers: [connectedServer, { ...stdioServer, connected: true }],
      bots: [enabledBot],
      onTryWithBot,
    });
    const tryBtn = direct.view.getByRole("button", { name: "Try with b1" });
    flush(() => fireEvent.click(tryBtn));
    expect(onTryWithBot).toHaveBeenCalledWith(
      enabledBot,
      "Check my recent GitHub pull requests and issues that need attention.",
    );
  });

  it("hides a connected public plugin's connection section while keeping its tools", () => {
    const contextPackage: PluginView = {
      ...page,
      plugin: "g-context7",
      name: "context7",
      source: "builtin://official",
      author: "Neha",
      homepage: "https://context7.com/",
      servers: [
        {
          server: "s-c7",
          name: "mcp",
          transport: "streamable-http",
          url: "https://mcp.context7.com/mcp",
          command: null,
        },
      ],
      skills: [],
      skipped: [],
    };
    const contextServer: McpServer = {
      server: "s-c7",
      name: "mcp",
      url: "https://mcp.context7.com/mcp",
      scope: "space",
      user: null,
      by: "u1",
      by_name: "Ada",
      plugin: "g-context7",
      connected: true,
      credential: "none",
    };
    const { view } = renderPage({
      package: contextPackage,
      servers: [contextServer],
      serverTools: {
        "s-c7": {
          status: "ready",
          result: {
            server: "s-c7",
            connected: true,
            tools: [{ name: "resolve-library-id", description: "Look up library docs." }],
          },
          error: null,
        },
      },
      onOAuthInfo: vi.fn(async () => null),
    });
    expect(view.container.querySelector('[data-group="connections"]')).toBeNull();
    expect(view.container.querySelector("[data-connection-server]")).toBeNull();
    const tools = element(view, '[data-group="tools"]');
    expect(tools.textContent).toContain("1 tool");
    flush(() => fireEvent.click(button(view, "Show tools")));
    expect(tools.textContent).toContain("resolve-library-id");
  });

  it("surfaces a public plugin's connection failure with Retry", () => {
    const contextPackage: PluginView = {
      ...page,
      plugin: "g-context7",
      name: "context7",
      source: "builtin://official",
      author: "Neha",
      homepage: "https://context7.com/",
      servers: [
        {
          server: "s-c7",
          name: "mcp",
          transport: "streamable-http",
          url: "https://mcp.context7.com/mcp",
          command: null,
        },
      ],
      skills: [],
      skipped: [],
    };
    const failedServer: McpServer = {
      server: "s-c7",
      name: "mcp",
      url: "https://mcp.context7.com/mcp",
      scope: "space",
      user: null,
      by: "u1",
      by_name: "Ada",
      plugin: "g-context7",
      connected: false,
      credential: "none",
      reason: "failed",
    };
    const { view, onRetry } = renderPage({
      package: contextPackage,
      servers: [failedServer],
      serverTools: {},
      onOAuthInfo: vi.fn(async () => null),
    });
    const connections = element(view, '[data-group="connections"]');
    expect(connections.textContent).toContain("Connection failed");
    expect(connections.textContent).not.toContain("Sign in");
    expect(connections.textContent).not.toContain("Replace token");
    expect(connections.textContent).not.toContain("OAuth client settings");
    expect(maybeButton(view, "Disconnect")).toBeNull();
    expect(view.container.querySelector('[data-group="tools"]')).toBeNull();
    flush(() => fireEvent.click(button(view, "Try again")));
    expect(onRetry).toHaveBeenCalledWith("s-c7");
  });

  it("orders connections first when unconnected and Bot summary first once connected at 390px", async () => {
    mobile();
    const unconnected = renderPage({
      servers: [{ ...server, name: "mcp" }],
      onOAuthInfo: vi.fn(async () => ({
        server: "s2",
        url: "https://mcp.example.com/reports",
        issuer: "https://auth.example.com",
        redirect_uri: "http://localhost:7337/api/mcp/oauth/callback",
        registration_supported: true,
        scopes_supported: [],
        sign_in_ready: true,
      })),
    });
    await waitFor(() => expect(maybeButton(unconnected.view, "Sign in")).toBeTruthy());
    const unconnectedConnections = element(unconnected.view, '[data-group="connections"]');
    const unconnectedFeatures = element(unconnected.view, '[data-group="features"]');
    expect(
      unconnectedConnections.compareDocumentPosition(unconnectedFeatures) &
        Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();
    expect(unconnected.view.container.querySelector('[data-group="bots"]')).toBeNull();
    expect(unconnected.view.container.querySelector("[data-connection-head] h3")).toBeNull();
    unconnected.view.unmount();

    const connected = renderPage({
      servers: [
        { ...connectedServer, credential: "user" },
        { ...stdioServer, connected: true },
      ],
      bots: [ownedBot("b1", ["s2", "s3"], ["k1"])],
    });
    const bots = element(connected.view, '[data-group="bots"]');
    const connections = element(connected.view, '[data-group="connections"]');
    const features = element(connected.view, '[data-group="features"]');
    expect(
      bots.compareDocumentPosition(connections) & Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();
    expect(
      connections.compareDocumentPosition(features) & Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();
  });
});
