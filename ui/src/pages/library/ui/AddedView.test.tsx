import { fireEvent, render } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";

import { setLocale } from "@/shared/i18n";
import { space } from "@/test/fakeSpace";
import { element, useView } from "@/test/view";
import { browseFilterStart } from "../model/browseFilter";
import AddedView, { type AddedViewProps } from "./AddedView";

useView();

function within<T extends Element>(root: Element, selector: string): T {
  const found = root.querySelector<T>(selector);
  if (!found) throw new Error(`no ${selector} inside ${root.tagName}`);
  return found;
}

function renderView(overrides: Partial<AddedViewProps> = {}) {
  const onPackageOpen = vi.fn(async () => {});
  const onManage = vi.fn();
  const onBotServer = vi.fn(async () => true);
  const onLoadSkill = vi.fn(async () => {});
  const onLoadScript = vi.fn(async () => 'print("loaded")');
  const onUpdateSkill = vi.fn(async () => true);
  const props: AddedViewProps = {
    accountId: "u1",
    isAdmin: false,
    members: 3,
    bots: [space.bot, space.otherBot],
    packages: space.packages,
    servers: space.servers,
    skills: space.skills,
    browse: space.browse,
    onManage,
    busy: false,
    error: null,
    scope: "user",
    onScopeChange: vi.fn(),
    onPackageOpen,
    onServerConnect: vi.fn(async () => {}),
    onServerSignIn: vi.fn(async () => {}),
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
    ...overrides,
  };
  const view = render(() => <AddedView {...props} />);
  return { view, onPackageOpen, onManage, onBotServer, onLoadSkill, onUpdateSkill };
}

function textInput(view: ReturnType<typeof renderView>["view"], value: string) {
  const input = element<HTMLInputElement>(view, 'input[name="added_search"]');
  flush(() => fireEvent.input(input, { target: { value } }));
  return input;
}

function botChoice(view: ReturnType<typeof renderView>["view"], value: string) {
  const select = element<HTMLSelectElement>(view, 'select[name="added_bot"]');
  flush(() => fireEvent.change(select, { target: { value } }));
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
    const { view } = renderView({ packages: [official], browse: null });
    textInput(view, "代码助手");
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
    const { view } = renderView({ skills: [customSkill()] });
    expect(element(view, '[data-package="g1"]')).toBeTruthy();
    expect(element(view, '[data-server="s1"]')).toBeTruthy();

    textInput(view, "search");
    expect(view.container.querySelector('[data-package="g1"]')).toBeNull();
    expect(element(view, '[data-server="s1"]')).toBeTruthy();
    expect(view.container.querySelector('[data-skill="k2"]')).toBeNull();

    botChoice(view, "b2");
    expect(view.container.querySelector('[data-server="s1"]')).toBeNull();
    expect(element(view, '[role="status"]').textContent).toContain("No added plugins match");

    textInput(view, "");
    botChoice(view, "all");
    flush(() => fireEvent.click(element(view, '[data-server="s1"] .plugin-row__action')));
    textInput(view, "zzz");
    expect(element(view, '[data-manage-server="s1"]')).toBeTruthy();
  });

  it("shows the compact overview with matching custom items and a Manage entry", () => {
    const { view, onManage, onPackageOpen } = renderView({
      skills: [customSkill()],
      overview: browseFilterStart,
    });
    const overview = element(view, "[data-added-overview]");
    expect(overview.textContent).toContain("Added");
    expect(within(overview, ".added__count").textContent).toBe("3");
    expect(within(overview, '[data-package="g1"]').textContent).toContain("1 Bot");
    expect(within(overview, '[data-server="s1"]')).toBeTruthy();
    expect(within(overview, '[data-skill="k2"]')).toBeTruthy();

    // Sign-in is a visible action on the line and opens the details; the row
    // action for a custom server leaves the compact list for management.
    const signIn = within<HTMLButtonElement>(overview, '[data-package="g1"] .added__signin');
    expect(signIn.textContent).toBe("Sign in");
    flush(() => fireEvent.click(signIn));
    expect(onPackageOpen).toHaveBeenCalledWith("g1");
    flush(() =>
      fireEvent.click(
        within<HTMLButtonElement>(overview, '[data-server="s1"] .plugin-row__action'),
      ),
    );
    expect(onManage).toHaveBeenCalledTimes(1);
    flush(() =>
      fireEvent.click(within<HTMLButtonElement>(overview, '[data-plugins-tab-button="added"]')),
    );
    expect(onManage).toHaveBeenCalledTimes(2);
    expect(view.container.querySelector("[data-manage-server]")).toBeNull();
  });

  it("hides an overview with no match but keeps Manage when nothing is added", () => {
    const { view } = renderView({
      overview: { ...browseFilterStart, query: "nothing-matches" },
      onManage: vi.fn(),
    });
    expect(view.container.querySelector("[data-added-overview]")).toBeNull();

    const empty = renderView({
      packages: [],
      servers: [],
      skills: [],
      overview: browseFilterStart,
      onManage: vi.fn(),
    });
    const overview = element(empty.view, "[data-added-overview]");
    expect(within(overview, ".added__count").textContent).toBe("0");
    expect(within<HTMLButtonElement>(overview, '[data-plugins-tab-button="added"]').disabled).toBe(
      false,
    );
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
    };
    const { view } = renderView({
      packages: [external],
      browse,
      overview: browseFilterStart,
    });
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
    const { view } = renderView({ packages: [coding, other], browse: null });

    expect(element(view, '[data-package="g-coding"]').textContent).toContain("编程");
    expect(element(view, '[data-package="g-other"]').textContent).toContain("reports");
    textInput(view, "编程");
    expect(element(view, '[data-package="g-coding"]').textContent).toContain("编程");
    expect(view.container.querySelector('[data-package="g-other"]')).toBeNull();
  });
});
