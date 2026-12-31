// Full-`<App />` shell routing and cross-surface coordination for Plugins
// Discover: cold mount, Roster <-> Plugins lifecycle, solo-local propagation,
// live record events, and mobile history-back transitions during in-flight installs.
import { fireEvent, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { describe, expect, it, vi } from "vitest";

import { setLocale, t } from "@/shared/i18n";
import { messageOf, space } from "@/test/fakeSpace";
import {
  button,
  drain,
  element,
  openChat,
  openPlugins,
  record,
  renderApp,
  rosterRow,
  setViewWidth,
  useView,
  type View,
} from "@/test/view";

vi.mock("@/shared/api", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/shared/api")>()),
  Commands: (await import("@/test/fakeSpace")).FakeCommands,
}));

useView();

function click(target: HTMLElement) {
  flush(() => fireEvent.click(target));
}

async function boot(options?: Parameters<typeof renderApp>[0]): Promise<View> {
  const view = renderApp(options);
  await openPlugins(view);
  await waitFor(() => expect(view.baseElement.querySelector("[data-browse-name]")).toBeTruthy());
  return view;
}

function row(view: View, name: string): HTMLElement {
  return element<HTMLElement>(view, `[data-browse-name="${name}"]`);
}

function rowButton(within: HTMLElement, label: string): HTMLButtonElement {
  const found = [...within.querySelectorAll("button")].find(
    (candidate) => candidate.textContent?.trim() === label,
  );
  if (!found) throw new Error(`no ${label} button in the row`);
  return found;
}

function openRow(within: HTMLElement): HTMLButtonElement {
  const found = within.querySelector<HTMLButtonElement>("[data-browse-open]");
  if (!found) throw new Error("no row detail button");
  return found;
}

async function confirmDialog(view: View): Promise<HTMLElement> {
  return waitFor(() => {
    const dialog = view.baseElement.querySelector<HTMLElement>('[role="alertdialog"]');
    expect(dialog).toBeTruthy();
    return dialog as HTMLElement;
  });
}

describe("Plugins Discover shell", () => {
  it("installs a built-in plugin in one click with no confirmation dialog and enables the only Bot", async () => {
    space.chats = [space.chat];
    const view = await boot();

    const trigger = rowButton(row(view, "context7"), "Install");
    click(trigger);
    // Built-in official plugins install immediately without a ConfirmDialog.
    expect(view.baseElement.querySelector('[role="alertdialog"]')).toBeNull();
    await waitFor(() => expect(space.asked).toContain("plugin_install_index"));
    await waitFor(() => expect(view.baseElement.textContent).toContain("Enabled for Scout"));
    expect(view.baseElement.querySelector("[data-package-installed]")).toBeTruthy();
    expect(
      space.asked.filter(
        (name) => name === "plugin_preview_index" || name === "plugin_install_index",
      ),
    ).toEqual(["plugin_preview_index", "plugin_install_index"]);

    const install = space.frames.find((frame) => frame.name === "plugin_install_index");
    expect(install?.args).toMatchObject({
      index: "builtin://official",
      name: "context7",
    });
    expect(install?.args).not.toHaveProperty("expected_installed_digest");
    const installed = space.packages.find((pkg) => pkg.name === "context7");
    const server = space.servers.find((known) => known.plugin === installed?.plugin);
    expect(space.servers.some((known) => known.server === "s1" && known.plugin == null)).toBe(true);
    expect(space.bot.mcps).toContain(server?.server);
    expect(space.asked).toContain("bot_mcp_enable");

    click(button(view, "Undo"));
    await waitFor(() => expect(space.bot.mcps).not.toContain(server?.server));
    expect(space.asked).toContain("bot_mcp_disable");
    await waitFor(() => expect(view.baseElement.textContent).not.toContain("Enabled for Scout"));
    await drain();
    expect(space.bot.mcps).not.toContain(server?.server);
  });

  it("uses personal ConfirmDialog copy for external plugins in a solo Local Space", async () => {
    space.users = space.users.filter((user) => user.id === space.account.id);
    const index = space.browse.indexes[1];
    if (index === undefined) throw new Error("the fake Space has no configured index");
    index.trusted = true;
    const view = await boot({
      deployment: { deployment_mode: "local", address_mode: "single_origin" },
    });

    click(rowButton(row(view, "search"), "Install"));
    const dialog = await confirmDialog(view);
    expect(dialog.textContent).toContain("Install “search”?");
    expect(dialog.textContent).not.toContain("in this Space");
    expect(dialog.textContent).toContain(
      "Once installed, you can enable it for your Bots and remove it anytime.",
    );

    flush(() => setLocale("zh-CN"));
    expect(dialog.textContent).toContain("安装「search」？");
    expect(dialog.textContent).toContain("安装后可在你的 Bot 中启用，随时可以移除。");
  });

  it("refreshes directory markers after another client installs a package", async () => {
    const view = await boot();
    space.packages = [
      ...space.packages,
      {
        plugin: "g9",
        name: "search",
        version: "0.4.1",
        commit: null,
        digest: `sha256:${"9".repeat(64)}`,
        source: "https://index.example.com/search",
        enabled: true,
        servers: [],
        skills: [],
      },
    ];
    record("neha.plugin.installed", { plugin: "g9", name: "search" });

    await waitFor(() =>
      expect(view.baseElement.querySelector('[data-browse-name="search"]')).toBeNull(),
    );
    click(element(view, '[data-plugins-tab-button="added"]'));
    await waitFor(() => expect(view.baseElement.querySelector('[data-package="g9"]')).toBeTruthy());
  });

  it("does not close a later preview when an earlier install callback arrives", async () => {
    setViewWidth(390);
    history.replaceState(null, "");
    // The installed package is ready for its single Bot, so a late continuation
    // would enable it for Scout if the navigation guard were missing.
    space.indexServerStates["1 search Reports"] = { connected: true };
    const view = await boot();
    const release = space.holdCommand("plugin_detail");
    try {
      click(rowButton(row(view, "search"), "Install"));
      await waitFor(() =>
        expect(view.baseElement.querySelector("[data-package-detail]")).toBeTruthy(),
      );
      click(button(view, "Install"));
      await confirmDialog(view);
      click(button(view, "Confirm install"));
      await waitFor(() => expect(space.holds.plugin_detail?.length ?? 0).toBe(0));

      // The phone's system Back leaves Plugins while the install waits. The
      // reader reopens Plugins and opens another preview before it lands.
      history.back();
      await waitFor(() =>
        expect(view.baseElement.querySelector("[data-plugins-close]")).toBeNull(),
      );
      await openPlugins(view);
      await waitFor(() =>
        expect(view.baseElement.querySelector("[data-browse-name]")).toBeTruthy(),
      );
      click(openRow(row(view, "github")));
      await waitFor(() =>
        expect(view.baseElement.querySelector("[data-package-detail]")?.textContent).toContain(
          "Works with GitHub",
        ),
      );

      release();
      await waitFor(() => expect(space.asked).toContain("plugin_detail"));
      await waitFor(() => expect(space.packages.some((pkg) => pkg.name === "search")).toBe(true));
      await drain();
      // The earlier install keeps its result in the library but does not close
      // the newer preview, show its own detail, or enable anything for a Bot.
      expect(view.baseElement.querySelector("[data-package-detail]")?.textContent).toContain(
        "Works with GitHub",
      );
      expect(view.baseElement.querySelector('[role="alertdialog"]')).toBeNull();
      expect(space.asked).not.toContain("bot_mcp_enable");
      expect(space.asked).not.toContain("bot_skill_enable");
    } finally {
      release();
      history.replaceState(null, "");
      setViewWidth(1024);
    }
  });

  it("discards an install success that lands after the reader left its preview", async () => {
    setViewWidth(390);
    history.replaceState(null, "");
    space.indexServerStates["1 search Reports"] = { connected: true };
    const view = await boot();
    const release = space.holdCommand("plugin_install_index");
    try {
      click(rowButton(row(view, "search"), "Install"));
      await waitFor(() =>
        expect(view.baseElement.querySelector("[data-package-detail]")).toBeTruthy(),
      );
      click(button(view, "Install"));
      await confirmDialog(view);
      click(button(view, "Confirm install"));
      await waitFor(() => expect(space.holds.plugin_install_index?.length ?? 0).toBe(0));

      history.back();
      await waitFor(() =>
        expect(view.baseElement.querySelector("[data-plugins-close]")).toBeNull(),
      );
      release();
      await waitFor(() => expect(space.asked).toContain("plugin_install_index"));
      await waitFor(() => expect(space.packages.some((pkg) => pkg.name === "search")).toBe(true));
      await drain();
      // The result is in the Space, but the page the reader left got no writes
      // or continuation from it.
      expect(space.asked).not.toContain("bot_mcp_enable");
      expect(space.asked).not.toContain("bot_skill_enable");

      await openPlugins(view);
      await waitFor(() =>
        expect(view.baseElement.querySelector("[data-browse-name]")).toBeTruthy(),
      );
      expect(view.baseElement.querySelector("[data-package-detail]")).toBeNull();
      expect(view.baseElement.querySelector('[role="alertdialog"]')).toBeNull();
    } finally {
      release();
      history.replaceState(null, "");
      setViewWidth(1024);
    }
  });
});

describe("Plugins cold mount", () => {
  it("keeps the page mounted after leaving so a return reuses its lists", async () => {
    const view = renderApp();
    await waitFor(() =>
      expect(view.getByRole("button", { name: t("roster.workspaceNav") })).toBeTruthy(),
    );
    const count = (name: string) => space.asked.filter((asked) => asked === name).length;
    // The Plugins page is a cold path: nothing from its lists loads with the Space.
    expect(view.baseElement.querySelector("[data-plugins-close]")).toBeNull();
    expect(count("plugin_browse")).toBe(0);

    await openPlugins(view);
    await waitFor(() => expect(view.baseElement.querySelector("[data-browse-name]")).toBeTruthy());
    await waitFor(() => expect(count("plugin_browse")).toBeGreaterThan(0));
    await waitFor(() => expect(count("plugin_list")).toBeGreaterThan(0));
    await drain();
    const before = {
      mcp: count("mcp_list"),
      plugins: count("plugin_list"),
      skills: count("skill_list"),
      bots: count("bot_list"),
      browse: count("plugin_browse"),
    };

    // Leaving Plugins returns to the Chat the roster opens and hides its frame.
    flush(() => fireEvent.click(element(view, "[data-plugins-close]")));
    await waitFor(() => expect(view.baseElement.querySelector("[data-plugins-close]")).toBeNull());

    // Reopening reuses the mounted page: no list read or directory fetch repeats.
    await openPlugins(view);
    await waitFor(() => expect(view.baseElement.querySelector("[data-browse-name]")).toBeTruthy());
    await drain();
    expect(count("mcp_list")).toBe(before.mcp);
    expect(count("plugin_list")).toBe(before.plugins);
    expect(count("skill_list")).toBe(before.skills);
    expect(count("bot_list")).toBe(before.bots);
    expect(count("plugin_browse")).toBe(before.browse);
  });
});

describe("Chat cache across Plugins", () => {
  it("returns to the open Chat without reloading or flashing loading after Plugins", async () => {
    space.messages = [messageOf({ id: "m1", chat: "h1", seq: "1", text: "Back home" })];
    const view = await openChat();
    await waitFor(() => expect(element(view, 'article[data-message="m1"]')).toBeTruthy());
    const reads = () => space.asked.filter((name) => name === "chat_read").length;
    const before = reads();
    await openPlugins(view);
    flush(() => fireEvent.click(rosterRow(view, "Scout")));
    await waitFor(() =>
      expect(view.getByRole("heading", { level: 1 }).textContent).toContain("Scout"),
    );
    expect(view.queryByText("Loading…")).toBeNull();
    expect(element(view, 'article[data-message="m1"]')).toBeTruthy();
    expect(reads()).toBe(before);
  });
});
