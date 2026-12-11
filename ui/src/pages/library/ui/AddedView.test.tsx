import { fireEvent, render } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";

import { setLocale } from "@/shared/i18n";
import { space } from "@/test/fakeSpace";
import { element, useView } from "@/test/view";
import AddedView, { type AddedViewProps } from "./AddedView";

useView();

function renderView(overrides: Partial<AddedViewProps> = {}) {
  const onPackageOpen = vi.fn(async () => {});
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
  return { view, onPackageOpen, onBotServer, onLoadSkill, onUpdateSkill };
}

afterEach(() => setLocale("en-US"));

describe("AddedView", () => {
  it("keeps the icon slot for a package the index offered without an icon", () => {
    const { view } = renderView();
    const row = element(view, '[data-package="g1"]');
    expect(row.querySelector(".plugin-row__glyph")).toBeTruthy();
    expect(row.querySelector(".plugin-row__icon")).toBeNull();
  });

  it("shows package state and Bot count and lets a Member open management", () => {
    const { view, onPackageOpen } = renderView();
    const row = element(view, '[data-package="g1"]');
    expect(row.textContent).toContain("Sign-in required");
    expect(row.textContent).toContain("1 Bot");
    const manage = [...row.querySelectorAll("button")].find(
      (known) => known.textContent?.trim() === "Manage",
    );
    if (!manage) throw new Error("no Manage button");
    flush(() => fireEvent.click(manage));
    expect(onPackageOpen).toHaveBeenCalledWith("g1");
  });

  it("opens a custom server's connection and Bot controls in place", () => {
    const { view, onBotServer } = renderView();
    const row = element(view, '[data-server="s1"]');
    const manage = [...row.querySelectorAll("button")].find(
      (known) => known.textContent?.trim() === "Manage",
    );
    if (!manage) throw new Error("no Manage button");
    flush(() => fireEvent.click(manage));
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

    const serverManage = [...element(view, '[data-server="s9"]').querySelectorAll("button")].find(
      (known) => known.textContent?.trim() === "Manage",
    );
    if (!serverManage) throw new Error("no server Manage button");
    flush(() => fireEvent.click(serverManage));
    expect(element(view, "[data-manage-server]").textContent).not.toContain("Remove");

    const skillManage = [...element(view, '[data-skill="k9"]').querySelectorAll("button")].find(
      (known) => known.textContent?.trim() === "Manage",
    );
    if (!skillManage) throw new Error("no skill Manage button");
    flush(() => fireEvent.click(skillManage));
    expect(element(view, "[data-manage-skill]").textContent).not.toContain("Remove");
    expect(element(view, "[data-manage-skill]").textContent).not.toContain("Edit Skill");
  });

  it("offers a Bot skill's switch only to the Bot that owns it", () => {
    const baseSkill = space.skills[0];
    if (!baseSkill) throw new Error("the fake Space has no skill");
    const botSkill = {
      ...baseSkill,
      id: "k8",
      name: "Scout notes",
      plugin: null,
      library: "bot" as const,
      bot: "b1",
    };
    const { view } = renderView({ skills: [botSkill] });
    const manage = [...element(view, '[data-skill="k8"]').querySelectorAll("button")].find(
      (known) => known.textContent?.trim() === "Manage",
    );
    if (!manage) throw new Error("no skill Manage button");
    flush(() => fireEvent.click(manage));
    expect(element(view, '[data-plugin-bot="b1"]')).toBeTruthy();
    expect(view.container.querySelector('[data-plugin-bot="b2"]')).toBeNull();
    expect(element(view, "[data-manage-skill]").textContent).toContain("Edit Skill");
  });
});
