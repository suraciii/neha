// Discover: every member reads the directory, while an Admin adds packages and
// moves through the one-place install flow.
import { fireEvent, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { describe, expect, it, vi } from "vitest";

import { setLocale } from "@/shared/i18n";
import { indexEntry, indexPreview, space } from "@/test/fakeSpace";
import {
  button,
  drain,
  element,
  maybeButton,
  openPlugins,
  record,
  renderApp,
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

function type(input: HTMLInputElement, value: string) {
  flush(() => fireEvent.input(input, { target: { value } }));
}

async function boot(): Promise<View> {
  const view = renderApp();
  await waitFor(() => expect(view.container.querySelector(".roster")).toBeTruthy());
  await openPlugins(view);
  await waitFor(() => expect(view.container.querySelector("[data-browse-name]")).toBeTruthy());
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

describe("Plugins Discover", () => {
  it("searches the localized description a Chinese reader sees", async () => {
    const view = await boot();
    flush(() => setLocale("zh-CN"));
    type(element<HTMLInputElement>(view, 'input[name="browse_search"]'), "代码示例");
    expect(row(view, "context7")).toBeTruthy();
    expect(view.container.querySelector('[data-browse-name="github"]')).toBeNull();
  });

  it("focuses the search with / and clears it without losing the directory", async () => {
    const view = await boot();
    const search = element<HTMLInputElement>(view, 'input[name="browse_search"]');

    flush(() => fireEvent.keyDown(document.body, { key: "/" }));
    expect(document.activeElement).toBe(search);

    type(search, "context7");
    const clear = view.container.querySelector<HTMLButtonElement>(".search-input__clear");
    if (!clear) throw new Error("no clear-search button");
    click(clear);
    expect(search.value).toBe("");
    expect(document.activeElement).toBe(search);
    expect(row(view, "context7")).toBeTruthy();
  });

  it("offers Clear filters when no Discover or Added row matches", async () => {
    const view = await boot();
    const search = element<HTMLInputElement>(view, 'input[name="browse_search"]');

    type(search, "no-such-plugin");
    expect(element(view, ".browse__no-match").textContent).toContain(
      "No plugin matches “no-such-plugin”.",
    );
    click(button(view, "Clear filters"));
    expect(search.value).toBe("");
    expect(row(view, "context7")).toBeTruthy();
  });

  it("keeps the search, category, and trigger after a preview closes", async () => {
    const view = await boot();
    const search = element<HTMLInputElement>(view, 'input[name="browse_search"]');
    type(search, "context7");
    click(button(view, "Tools"));
    expect(row(view, "context7")).toBeTruthy();

    click(openRow(row(view, "context7")));
    await waitFor(() => expect(view.container.querySelector("[data-package-detail]")).toBeTruthy());
    click(element(view, "[data-plugins-back]"));

    await waitFor(() => expect(row(view, "context7")).toBeTruthy());
    expect(search.value).toBe("context7");
    expect(button(view, "Tools").getAttribute("aria-pressed")).toBe("true");
    await waitFor(() =>
      expect(document.activeElement?.getAttribute("data-browse-open")).toBe("context7"),
    );
  });

  it("lets a Member read the directory and preview a package without write controls", async () => {
    space.account.is_admin = false;
    space.account.role = "member";
    const view = await boot();

    expect(space.asked).toContain("plugin_browse");
    // One quiet note at the top of Discover, not the same sentence on every row.
    const note = view.container.querySelector(".library__member-note");
    expect(note?.textContent).toContain("An Admin adds packages to this Space");
    expect(view.container.querySelectorAll(".library__member-note")).toHaveLength(1);
    expect(row(view, "context7").textContent).not.toContain("Added by an Admin");
    expect(row(view, "context7").querySelector("button.btn--primary")).toBeNull();
    expect(row(view, "reports").textContent).toContain("Update available");
    expect(row(view, "reports").querySelector("button.btn--primary")).toBeNull();

    click(openRow(row(view, "github")));
    await waitFor(() => expect(view.container.querySelector("[data-package-detail]")).toBeTruthy());
    expect(view.container.querySelector("[data-package-detail]")?.textContent).toContain(
      "What it brings",
    );
    expect(maybeButton(view, "Install")).toBeNull();
  });

  it("keeps a 44px slot with a glyph when the index offers no icon", async () => {
    const entry = space.browse.packages.find((known) => known.name === "github");
    if (!entry) throw new Error("no github entry");
    entry.icon = null;
    const view = await boot();
    const card = row(view, "github");
    expect(card.querySelector(".browse__glyph")).toBeTruthy();
    expect(card.querySelector(".browse__icon")).toBeNull();
    // The action shares the row with the name; it is not a second line.
    expect(row(view, "context7").querySelector(".browse__actions")).toBeTruthy();
  });

  it("adds a built-in package in one press and enables it for the only Bot", async () => {
    space.chats = [space.chat];
    const view = await boot();

    click(rowButton(row(view, "context7"), "Add"));
    await waitFor(() => expect(view.container.textContent).toContain("Enabled for Scout"));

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
  });

  it("offers per-Bot switches and Enable all when the reader owns several Bots", async () => {
    space.chats = [space.chat, space.otherChat];
    const view = await boot();

    click(rowButton(row(view, "context7"), "Add"));
    await waitFor(() =>
      expect(view.container.querySelector("[data-add-flow]")?.getAttribute("data-add-flow")).toBe(
        "enable",
      ),
    );
    expect(view.container.textContent).not.toContain("Enabled for Scout");
    expect(view.container.querySelector('[data-plugin-bot="b1"]')).toBeTruthy();
    expect(view.container.querySelector('[data-plugin-bot="b2"]')).toBeTruthy();

    click(button(view, "Enable all"));
    const installed = space.packages.find((pkg) => pkg.name === "context7");
    const server = space.servers.find((known) => known.plugin === installed?.plugin);
    await waitFor(() => expect(space.bot.mcps).toContain(server?.server));
    await waitFor(() => expect(space.otherBot.mcps).toContain(server?.server));
  });

  it("filters by source and category and searches descriptions and keywords", async () => {
    const view = await boot();
    const search = element<HTMLInputElement>(view, 'input[name="browse_search"]');

    type(search, "documentation");
    expect(view.container.querySelector("[data-browse-name]")).toBeTruthy();
    expect(row(view, "context7")).toBeTruthy();
    expect(view.container.querySelector('[data-browse-name="github"]')).toBeNull();

    type(search, "");
    click(button(view, "Developer tools"));
    expect(row(view, "github")).toBeTruthy();
    expect(view.container.querySelector('[data-browse-name="context7"]')).toBeNull();

    click(button(view, "All categories"));
    click(button(view, "Remote indexes"));
    expect(view.container.querySelector('[data-browse-name="github"]')).toBeNull();
    expect(row(view, "reports")).toBeTruthy();
  });

  it("lists a built-in mail Plugin under Communication and shows its Inbox Manager Skill", async () => {
    const entry = indexEntry({
      name: "fastmail",
      version: "1.0.0",
      description: "Triage your Fastmail inbox.",
      category: "communication",
      keywords: ["fastmail", "email", "inbox"],
    });
    space.browse.packages.push(entry);
    space.indexPreviews["builtin://official fastmail"] = indexPreview(entry, {
      description: "Triage your Fastmail inbox, draft replies, and send only after your approval.",
      homepage: "https://www.fastmail.help/",
      servers: [
        {
          server: null,
          name: "Fastmail",
          transport: "streamable-http",
          url: "https://api.fastmail.com/mcp",
          command: null,
        },
      ],
      skills: [
        {
          skill: null,
          name: "Inbox Manager",
          description: "Triage a mailbox, summarize what matters, and draft replies.",
        },
      ],
    });
    const view = await boot();

    expect(row(view, "fastmail").getAttribute("data-browse-category")).toBe("communication");
    expect(row(view, "github").getAttribute("data-browse-category")).toBe("Developer tools");

    click(button(view, "Communication"));
    expect(row(view, "fastmail")).toBeTruthy();
    expect(view.container.querySelector('[data-browse-name="github"]')).toBeNull();

    click(openRow(row(view, "fastmail")));
    await waitFor(() => expect(view.container.querySelector("[data-package-detail]")).toBeTruthy());
    const detail = view.container.querySelector("[data-package-detail]");
    expect(detail?.textContent).toContain("Inbox Manager");
    expect(detail?.textContent).toContain("https://api.fastmail.com/mcp");
  });

  it("previews a remote package before installing it, then continues to connection", async () => {
    const view = await boot();

    click(rowButton(row(view, "search"), "Add"));
    await waitFor(() => expect(view.container.querySelector("[data-package-detail]")).toBeTruthy());
    expect(space.asked).not.toContain("plugin_install_index");
    expect(view.container.querySelector("[data-plugins-back]")).toBeTruthy();

    click(button(view, "Install"));
    click(button(view, "Confirm"));
    await waitFor(() =>
      expect(view.container.querySelector("[data-add-flow]")?.getAttribute("data-add-flow")).toBe(
        "connect",
      ),
    );
    expect(space.asked).toContain("plugin_install_index");
    expect(view.container.querySelector("[data-add-flow]")?.getAttribute("data-add-flow")).toBe(
      "connect",
    );
  });

  it("updates an installed package from Discover", async () => {
    const view = await boot();
    const installedDigest = space.packages.find((pkg) => pkg.plugin === "g1")?.digest;
    click(rowButton(row(view, "reports"), "Update"));

    await waitFor(() =>
      expect(view.container.querySelector('[data-browse-name="reports"]')).toBeNull(),
    );
    expect(maybeButton(view, "Update")).toBeNull();
    expect(space.packages.find((pkg) => pkg.plugin === "g1")?.version).toBe("1.3.0");
    expect(space.frames.find((frame) => frame.name === "plugin_preview_index")?.args).toEqual({
      index: "https://index.example.com",
      name: "reports",
    });
    expect(space.frames.find((frame) => frame.name === "plugin_install_index")?.args).toEqual({
      index: "https://index.example.com",
      name: "reports",
      expected_digest: indexPreview(indexEntry({ name: "reports" })).digest,
      expected_source: "https://index.example.com/reports",
      expected_installed_digest: installedDigest,
    });
  });

  it("does not show an expired update refusal over another preview", async () => {
    space.refuse.plugin_install_index = "update refused";
    const release = space.holdCommand("plugin_install_index");
    const view = await boot();
    try {
      click(rowButton(row(view, "reports"), "Update"));
      await waitFor(() => expect(space.holds.plugin_install_index?.length ?? 0).toBe(0));
      click(openRow(row(view, "github")));
      await waitFor(() =>
        expect(view.container.querySelector("[data-package-detail]")?.textContent).toContain(
          "Works with GitHub",
        ),
      );

      release();
      await waitFor(() => expect(space.asked).toContain("plugin_install_index"));
      await drain();
      expect(view.container.querySelector("[data-package-detail]")?.textContent).toContain(
        "Works with GitHub",
      );
      expect(view.container.textContent).not.toContain("update refused");
    } finally {
      release();
    }
  });

  it("does not offer Install when an installed index entry opens its preview", async () => {
    const view = await boot();
    click(openRow(row(view, "reports")));
    await waitFor(() => expect(view.container.querySelector("[data-package-detail]")).toBeTruthy());

    expect(view.container.querySelector("[data-package-detail]")?.textContent).toContain(
      "Update available",
    );
    expect(maybeButton(view, "Install")).toBeNull();
    expect(maybeButton(view, "Confirm")).toBeNull();
    expect(space.asked).not.toContain("plugin_install_index");
  });

  it("blocks installation when the installed-package list could not be read", async () => {
    space.refuse.plugin_list = new Error("the package list could not be read");
    const view = await boot();
    expect(view.container.textContent).toContain(
      "Installed packages could not be confirmed. Try again shortly.",
    );

    click(openRow(row(view, "reports")));
    await waitFor(() => expect(view.container.querySelector("[data-package-detail]")).toBeTruthy());
    expect(maybeButton(view, "Install")).toBeNull();
    expect(space.asked).not.toContain("plugin_install_index");
  });

  it("refreshes directory markers after a package removal event", async () => {
    const view = await boot();
    expect(row(view, "reports").textContent).toContain("Update");

    space.removePackage("g1");
    await waitFor(() => expect(row(view, "reports").textContent).toContain("Add"));
    expect(row(view, "reports").textContent).not.toContain("Update");
    expect(row(view, "reports").textContent).not.toContain("Installed 1.2.0");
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
      expect(view.container.querySelector('[data-browse-name="search"]')).toBeNull(),
    );
    expect(view.container.querySelector('[data-package="g9"]')).toBeTruthy();
  });

  it("queues a directory refresh when a package event arrives during the first read", async () => {
    space.holdBrowse();
    const view = renderApp();
    try {
      await openPlugins(view);
      await waitFor(() => expect(space.asked).toContain("plugin_browse"));
      const listReads = space.asked.filter((name) => name === "plugin_list").length;

      space.removePackage("g1");
      await waitFor(() =>
        expect(space.asked.filter((name) => name === "plugin_list").length).toBeGreaterThan(
          listReads,
        ),
      );
      space.releaseBrowse();

      await waitFor(() => expect(row(view, "reports").textContent).toContain("Add"));
      expect(space.asked.filter((name) => name === "plugin_browse")).toHaveLength(2);
    } finally {
      space.releaseBrowse();
    }
  });

  it("waits for the library to become writable before auto-enabling one Bot", async () => {
    space.users = [{ id: "u1", display_name: "Ada", role: "owner", authenticator: false }];
    const view = await boot();
    click(rowButton(row(view, "search"), "Add"));
    await waitFor(() => expect(button(view, "Install")).toBeTruthy());
    click(button(view, "Install"));
    click(button(view, "Confirm"));
    await waitFor(() =>
      expect(view.container.querySelector("[data-add-flow]")?.getAttribute("data-add-flow")).toBe(
        "connect",
      ),
    );

    space.holdBrowse();
    try {
      click(button(view, "Use access token"));
      const token = element<HTMLInputElement>(view, '[data-add-flow] input[type="password"]');
      type(token, "search-token");
      flush(() => fireEvent.submit(element(view, "[data-add-flow] form")));
      await waitFor(() =>
        expect(view.container.querySelector("[data-add-flow]")?.getAttribute("data-add-flow")).toBe(
          "enable",
        ),
      );
      expect(space.asked).not.toContain("bot_mcp_enable");

      space.releaseBrowse();
      await waitFor(() => expect(view.container.textContent).toContain("Enabled for Scout"));
      const installed = space.packages.find((pkg) => pkg.name === "search");
      const server = space.servers.find((known) => known.plugin === installed?.plugin);
      expect(space.bot.mcps).toContain(server?.server);
      expect(space.asked).toContain("bot_mcp_enable");

      click(button(view, "Undo"));
      await waitFor(() => expect(space.bot.mcps).not.toContain(server?.server));
    } finally {
      space.releaseBrowse();
    }
  });

  it("keeps one install submit while the first detail read is in flight", async () => {
    const view = await boot();
    click(rowButton(row(view, "search"), "Add"));
    await waitFor(() => expect(button(view, "Install")).toBeTruthy());
    const release = space.holdCommand("plugin_detail");
    try {
      click(button(view, "Install"));
      const confirm = button(view, "Confirm");
      fireEvent.click(confirm);
      fireEvent.click(confirm);
      await waitFor(() => expect(space.holds.plugin_detail?.length ?? 0).toBe(0));
      expect(space.frames.filter((frame) => frame.name === "plugin_install_index")).toHaveLength(1);
      expect(maybeButton(view, "Confirm")).toBeNull();
      expect(element(view, "[data-package-detail]").getAttribute("aria-busy")).toBe("true");

      release();
      await waitFor(() => expect(view.container.querySelector("[data-add-flow]")).toBeTruthy());
      expect(space.frames.filter((frame) => frame.name === "plugin_install_index")).toHaveLength(1);
    } finally {
      release();
    }
  });

  it("replays package and directory reads after an event during the first load", async () => {
    const view = renderApp();
    await waitFor(() => expect(view.container.querySelector(".roster__plugins")).toBeTruthy());
    space.holdLists();
    space.holdBrowse();
    try {
      await openPlugins(view);
      await waitFor(() => {
        for (const name of ["mcp_list", "plugin_list", "skill_list", "bot_list", "plugin_browse"]) {
          expect(space.asked).toContain(name);
        }
      });

      space.removePackage("g1");
      await drain();
      space.releaseLists();
      space.releaseBrowse();

      await waitFor(() => expect(row(view, "reports").textContent).toContain("Add"));
      expect(space.asked.filter((name) => name === "plugin_list").length).toBeGreaterThanOrEqual(2);
      expect(space.asked.filter((name) => name === "plugin_browse").length).toBeGreaterThanOrEqual(
        2,
      );
      click(element(view, '[data-plugins-tab-button="added"]'));
      await waitFor(() =>
        expect(view.container.querySelector('[data-plugins-tab="added"]')).toBeTruthy(),
      );
      expect(view.container.querySelector('[data-package="g1"]')).toBeNull();
    } finally {
      space.releaseLists();
      space.releaseBrowse();
    }
  });

  it("does not close a later preview when an earlier install callback arrives", async () => {
    const view = await boot();
    click(rowButton(row(view, "search"), "Add"));
    await waitFor(() => expect(button(view, "Install")).toBeTruthy());
    const release = space.holdCommand("plugin_detail");
    try {
      click(button(view, "Install"));
      click(button(view, "Confirm"));
      await waitFor(() => expect(space.holds.plugin_detail?.length ?? 0).toBe(0));

      click(element(view, "[data-plugins-back]"));
      click(openRow(row(view, "github")));
      await waitFor(() =>
        expect(view.container.querySelector("[data-package-detail]")?.textContent).toContain(
          "Works with GitHub",
        ),
      );

      release();
      await waitFor(() => expect(space.asked).toContain("plugin_detail"));
      await drain();
      expect(view.container.querySelector("[data-package-detail]")?.textContent).toContain(
        "Works with GitHub",
      );
      expect(view.container.querySelector("[data-add-flow]")).toBeNull();
    } finally {
      release();
    }
  });

  it("discards an install success that lands after the reader left its preview", async () => {
    const view = await boot();
    const release = space.holdCommand("plugin_install_index");
    try {
      click(rowButton(row(view, "search"), "Add"));
      await waitFor(() => expect(button(view, "Install")).toBeTruthy());
      click(button(view, "Install"));
      click(button(view, "Confirm"));
      await waitFor(() => expect(space.holds.plugin_install_index?.length ?? 0).toBe(0));

      click(element(view, "[data-plugins-back]"));
      release();
      await waitFor(() => expect(space.asked).toContain("plugin_install_index"));
      await waitFor(() => expect(space.packages.some((pkg) => pkg.name === "search")).toBe(true));
      expect(view.container.querySelector("[data-add-flow]")).toBeNull();
      expect(space.asked).not.toContain("bot_mcp_enable");
    } finally {
      release();
    }
  });

  it("reconciles an install whose answer was lost", async () => {
    const view = await boot();
    const { ProtocolError } = await import("@/shared/api");
    space.lostIndexInstalls.set(
      "search",
      new ProtocolError("timeout", "The Space did not answer in time.", false),
    );

    click(rowButton(row(view, "search"), "Add"));
    await waitFor(() => expect(button(view, "Install")).toBeTruthy());
    click(button(view, "Install"));
    click(button(view, "Confirm"));

    await waitFor(() => expect(view.container.querySelector("[data-add-flow]")).toBeTruthy());
    expect(view.container.querySelector(".banner--error")).toBeNull();
    await drain();
  });
});
