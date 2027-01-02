import { fireEvent, render } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";

import type { InstalledPlugin, McpServer } from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import { space } from "@/test/fakeSpace";
import { element, useView } from "@/test/view";
import AddedView, { type AddedViewProps } from "./AddedView";

useView();

function within<T extends Element>(root: Element, selector: string): T {
  const found = root.querySelector<T>(selector);
  if (!found) throw new Error(`no ${selector} inside ${root.tagName}`);
  return found;
}

function renderView(overrides: Partial<AddedViewProps> = {}) {
  const onPackageOpen = vi.fn(async () => {});
  const onDiscover = vi.fn();
  const onBotServer = vi.fn(async () => true);
  const onLoadSkill = vi.fn(async () => {});
  const onLoadScript = vi.fn(async () => 'print("loaded")');
  const onUpdateSkill = vi.fn(async () => true);
  const initialQuery = overrides.query ?? "";
  const initialBot = overrides.botFilter ?? "all";
  const { query: _query, botFilter: _bot, ...rest } = overrides;
  const [query, setQuery] = createSignal(initialQuery);
  const [botFilter, setBotFilter] = createSignal(initialBot);
  const onClearFilters = vi.fn(() => {
    setQuery("");
    setBotFilter("all");
  });
  const props: AddedViewProps = {
    accountId: "u1",
    isAdmin: false,
    bots: [space.bot, space.otherBot],
    packages: space.packages,
    servers: space.servers,
    skills: space.skills,
    browse: space.browse,
    busy: false,
    error: null,
    onPackageOpen,
    onServerConnect: vi.fn(async () => {}),
    onServerSignIn: vi.fn(async () => {}),
    onServerDisconnect: vi.fn(async () => {}),
    onServerRetry: vi.fn(async () => {}),
    onServerRemove: vi.fn(async () => true),
    onServerOAuthInfo: vi.fn(async () => null),
    onServerOAuthClientSet: vi.fn(async () => true),
    onServerOAuthClientClear: vi.fn(async () => true),
    onBotServer,
    onSkillRemove: vi.fn(async () => true),
    onBotSkill: vi.fn(async () => true),
    skillDetails: {},
    skillUpdates: {},
    capabilityRevision: 0,
    onLoadSkill,
    onLoadScript,
    onUpdateSkill,
    query: query(),
    botFilter: botFilter(),
    onClearFilters,
    onDiscover,
    ...rest,
  };
  const view = render(() => (
    <AddedView
      {...props}
      query={query()}
      botFilter={botFilter()}
      onClearFilters={onClearFilters}
      onDiscover={onDiscover}
    />
  ));
  flush();
  return {
    view,
    onPackageOpen,
    onBotServer,
    onLoadSkill,
    onUpdateSkill,
    onClearFilters,
    onDiscover,
    setQuery,
    setBotFilter,
  };
}

function customSkill() {
  const base = space.skills[0];
  if (!base) throw new Error("the fake Space has no skill");
  return {
    ...base,
    id: "k2",
    name: "Private notes",
    description: "Keeps notes for its own Bot.",
    plugin: null,
    library: "bot" as const,
    bot: "b1",
  };
}

afterEach(() => setLocale("en-US"));

describe("AddedView", () => {
  it("keeps the icon slot for a package the index offered without an icon", () => {
    const { view } = renderView();
    const row = element(view, '[data-package="g1"]');
    expect(row.querySelector(".plugin-row__glyph")).toBeTruthy();
    expect(row.querySelector(".plugin-row__icon")).toBeNull();
  });

  it("shows the stored icon of a package from any source", () => {
    const installed = space.packages[0];
    if (!installed) throw new Error("the fake Space has no installed package");
    const icon = "data:image/png;base64,iVBORw0KGgo=";
    const external = {
      ...installed,
      plugin: "g-ext",
      name: "gmail",
      source: "https://example.com/gmail.zip",
      source_identity: "index:https://index.example.com",
      icon,
    };
    const { view } = renderView({ packages: [external], browse: null });
    const row = element(view, '[data-package="g-ext"]');
    expect(row.querySelector<HTMLImageElement>(".plugin-row__icon")?.getAttribute("src")).toBe(
      icon,
    );
    expect(row.querySelector(".plugin-row__glyph")).toBeNull();
  });

  it("keeps a package-owned server out of the direct rows", () => {
    const owned = space.servers.find((server) => server.plugin != null);
    if (!owned) throw new Error("the fake Space has no package server");
    const { view } = renderView({ servers: [owned], isAdmin: true, accountId: owned.by });
    expect(view.container.querySelector(`[data-server="${owned.server}"]`)).toBeNull();
    expect(view.container.querySelector('[data-group="direct"]')).toBeNull();
  });

  it("searches an offline official package by its localized keywords", () => {
    const installed = space.packages[0];
    if (!installed) throw new Error("the fake Space has no installed package");
    const official = {
      ...installed,
      plugin: "g-official",
      name: "coding",
      source: "builtin://official",
      source_identity: "builtin://official",
    };
    flush(() => setLocale("zh-CN"));
    const { view, setQuery } = renderView({ packages: [official], browse: null });
    flush(() => setQuery("代码助手"));
    expect(element(view, '[data-package="g-official"]')).toBeTruthy();
  });

  it("shows package state and Bot count and lets a Member open management", () => {
    const { view, onPackageOpen } = renderView();
    const row = element(view, '[data-package="g1"]');
    expect(row.textContent).toContain("Sign-in required");
    expect(row.textContent).toContain("1 Bot");
    expect(row.textContent).toContain("Update available");
    flush(() => fireEvent.click(within<HTMLButtonElement>(row, ".plugin-row__action")));
    expect(onPackageOpen).toHaveBeenCalledWith("g1");
  });

  it("offers Connect on an unconnected installed plugin row instead of Sign in", () => {
    const { view, onPackageOpen } = renderView();
    const row = element(view, '[data-package="g1"]');
    const connect = [...row.querySelectorAll("button")].find(
      (known) => known.textContent?.trim() === "Connect",
    );
    if (!connect) throw new Error("no Connect button on the unconnected row");
    expect(connect.getAttribute("aria-label")).toBe("Connect reports");
    expect(row.textContent).not.toContain("Sign in");
    flush(() => fireEvent.click(connect));
    expect(onPackageOpen).toHaveBeenCalledWith("g1");
    view.unmount();

    flush(() => setLocale("zh-CN"));
    const localized = renderView();
    const localizedRow = element(localized.view, '[data-package="g1"]');
    expect(
      [...localizedRow.querySelectorAll("button")].some(
        (known) => known.textContent?.trim() === "去连接",
      ),
    ).toBe(true);
  });

  it("offers no Connect action on a failed or idle plugin row", () => {
    const installed = space.packages[0];
    if (!installed) throw new Error("the fake Space has no installed package");
    const failedPackage: InstalledPlugin = {
      ...installed,
      plugin: "g-fail",
      name: "context7",
      servers: [
        {
          server: "s-fail",
          name: "mcp",
          transport: "streamable-http",
          url: "https://mcp.example.com/fail",
        },
      ],
      skills: [],
    };
    const failedServer: McpServer = {
      server: "s-fail",
      name: "mcp",
      url: "https://mcp.example.com/fail",
      scope: "space",
      user: null,
      by: "u1",
      by_name: "Ada",
      plugin: "g-fail",
      connected: false,
      credential: "none",
      reason: "failed",
    };
    const idlePackage: InstalledPlugin = {
      ...installed,
      plugin: "g-idle",
      name: "local",
      servers: [
        {
          server: "s-idle",
          name: "Local",
          transport: "stdio",
          command: "./bin/tool",
        },
      ],
      skills: [],
    };
    const idleServer: McpServer = {
      server: "s-idle",
      name: "Local",
      transport: "stdio",
      url: null,
      command: "./bin/tool",
      scope: "space",
      user: null,
      by: "u1",
      by_name: "Ada",
      plugin: "g-idle",
      connected: false,
      credential: "none",
      reason: "this Space no longer supports stdio MCP servers" as McpServer["reason"],
    };
    const { view } = renderView({
      packages: [failedPackage, idlePackage],
      servers: [failedServer, idleServer],
      browse: null,
    });
    const failedRow = element(view, '[data-package="g-fail"]');
    expect(failedRow.textContent).toContain("Connection failed");
    expect(
      [...failedRow.querySelectorAll("button")].some(
        (known) => known.textContent?.trim() === "Connect",
      ),
    ).toBe(false);
    const idleRow = element(view, '[data-package="g-idle"]');
    expect(
      [...idleRow.querySelectorAll("button")].some(
        (known) => known.textContent?.trim() === "Connect",
      ),
    ).toBe(false);
  });

  it("opens a custom server's connection and Bot controls in place", () => {
    const { view, onBotServer } = renderView();
    const row = element(view, '[data-server="s1"]');
    expect(row.textContent).toContain("Connected");
    flush(() => fireEvent.click(within<HTMLButtonElement>(row, ".plugin-row__action")));
    expect(element(view, "[data-manage-server]").textContent).toContain("Connected");
    const scout = element<HTMLInputElement>(view, '[data-plugin-bot="b1"] input');
    expect(scout.checked).toBe(true);
    flush(() => fireEvent.click(scout));
    expect(onBotServer).toHaveBeenCalledWith("b1", "s1", false);
  });

  it("hides removal for a Space server or Space skill a Member does not own", () => {
    const baseServer = space.servers[0];
    const baseSkill = space.skills[0];
    if (!baseServer || !baseSkill) throw new Error("the fake Space has no custom rows");
    const otherServer = {
      ...baseServer,
      server: "s9",
      name: "Shared search",
      by: "u2",
      by_name: "Bo",
    };
    const spaceSkill = {
      ...baseSkill,
      id: "k9",
      name: "Space notes",
      plugin: null,
      library: "space" as const,
      bot: null,
    };
    const { view } = renderView({ servers: [otherServer], skills: [spaceSkill] });

    flush(() => fireEvent.click(element(view, '[data-server="s9"] .plugin-row__action')));
    expect(element(view, "[data-manage-server]").textContent).not.toContain("Remove");

    flush(() => fireEvent.click(element(view, '[data-skill="k9"] .plugin-row__action')));
    expect(element(view, "[data-manage-skill]").textContent).not.toContain("Remove");
    expect(element(view, "[data-manage-skill]").textContent).not.toContain("Edit Skill");
  });

  it("offers a Bot skill's switch only to the Bot that owns it", () => {
    const { view } = renderView({ skills: [customSkill()] });
    flush(() => fireEvent.click(element(view, '[data-skill="k2"] .plugin-row__action')));
    expect(element(view, '[data-plugin-bot="b1"]')).toBeTruthy();
    expect(view.container.querySelector('[data-plugin-bot="b2"]')).toBeNull();
    expect(element(view, "[data-manage-skill]").textContent).toContain("Edit Skill");
  });

  it("narrows the Added screen by search and by Bot, and keeps a manager open", () => {
    const { view, setQuery, setBotFilter } = renderView({ skills: [customSkill()] });
    expect(element(view, '[data-package="g1"]')).toBeTruthy();
    expect(element(view, '[data-server="s1"]')).toBeTruthy();

    flush(() => setQuery("search"));
    expect(view.container.querySelector('[data-package="g1"]')).toBeNull();
    expect(element(view, '[data-server="s1"]')).toBeTruthy();
    expect(view.container.querySelector('[data-skill="k2"]')).toBeNull();

    flush(() => setBotFilter("b2"));
    expect(view.container.querySelector('[data-server="s1"]')).toBeNull();
    expect(element(view, '[role="status"]').textContent).toContain("No installed plugins match");

    flush(() => setQuery(""));
    flush(() => setBotFilter("all"));
    flush(() => fireEvent.click(element(view, '[data-server="s1"] .plugin-row__action')));
    flush(() => setQuery("zzz"));
    expect(element(view, '[data-manage-server="s1"]')).toBeTruthy();
  });

  it("offers Discover from the empty installed list", () => {
    const { view, onDiscover } = renderView({ packages: [], servers: [], skills: [] });
    expect(view.container.textContent).toContain("No plugins installed yet.");
    flush(() =>
      fireEvent.click(
        [...view.container.querySelectorAll("button")].find(
          (known) => known.textContent?.trim() === "Discover plugins",
        ) as HTMLButtonElement,
      ),
    );
    expect(onDiscover).toHaveBeenCalledOnce();
  });

  it("keeps a same-name package from another source in its own words", () => {
    const installed = space.packages[0];
    if (!installed) throw new Error("the fake Space has no installed package");
    const external = {
      ...installed,
      plugin: "g9",
      name: "gmail",
      source: "https://example.com/gmail.zip",
      source_identity: "index:https://index.example.com",
    };
    const browse = {
      indexes: [
        {
          url: "builtin://official",
          state: "ready" as const,
          error: null,
          fetched_at: null,
          trusted: false,
        },
        {
          url: "https://index.example.com",
          state: "ready" as const,
          error: null,
          fetched_at: null,
          trusted: false,
        },
      ],
      packages: [
        {
          index: 1,
          name: "gmail",
          version: "1.0.0",
          description: "Private mail bridge.",
          category: "communication",
          keywords: [],
          installed: true,
          icon: null,
          installed_version: "1.0.0",
          update_available: false,
        },
      ],
      truncated: false,
      public_directory_kind: null,
      allow_custom_mcp_urls: true,
    };
    const { view } = renderView({ packages: [external], browse });
    const row = within(view.container, '[data-package="g9"]');
    expect(row.textContent).toContain("gmail");
    expect(row.textContent).not.toContain("Gmail");
    expect(row.textContent).toContain("Private mail bridge.");
  });

  it("finds an installed official package by its localized name without a directory", () => {
    const installed = space.packages[0];
    if (!installed) throw new Error("the fake Space has no installed package");
    const coding = {
      ...installed,
      plugin: "g-coding",
      name: "coding",
      source: "builtin://official",
      source_identity: "builtin://official",
      servers: [],
      skills: [{ skill: "k-coding", name: "coding" }],
    };
    const other = {
      ...installed,
      plugin: "g-other",
      name: "reports",
      source: "builtin://official",
      source_identity: "builtin://official",
      servers: [],
      skills: [],
    };
    flush(() => setLocale("zh-CN"));
    const { view, setQuery } = renderView({ packages: [coding, other], browse: null });

    expect(element(view, '[data-package="g-coding"]').textContent).toContain("编程");
    expect(element(view, '[data-package="g-other"]').textContent).toContain("reports");
    flush(() => setQuery("编程"));
    expect(element(view, '[data-package="g-coding"]').textContent).toContain("编程");
    expect(view.container.querySelector('[data-package="g-other"]')).toBeNull();
  });

  it("offers Try with {Bot} inside an expanded connected direct MCP server row", () => {
    const onTryWithBot = vi.fn();
    const bot = { ...space.bot, id: "b1", name: "Scout", owner: "u1", mcps: ["s-direct"] };
    const directServer = {
      server: "s-direct",
      name: "My Docs",
      url: "https://docs.example.com/mcp",
      scope: "user" as const,
      user: "u1",
      by: "u1",
      by_name: "Ada",
      connected: true,
      credential: "user" as const,
    };
    const { view } = renderView({
      bots: [bot],
      servers: [directServer],
      focusServer: "s-direct",
      onTryWithBot,
    });
    const tryBtn = element<HTMLButtonElement>(view, "[data-try-with-bot]");
    expect(tryBtn.textContent?.trim()).toBe("Try with Scout");
    flush(() => fireEvent.click(tryBtn));
    expect(onTryWithBot).toHaveBeenCalledWith(bot, expect.stringContaining("My Docs"));
  });
});
