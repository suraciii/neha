// Discover and Installed: every member reads the directory, while an Admin
// confirms an install once, lands on the unified package detail, and manages
// the package and its Bot assignments in place.
import { fireEvent, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { describe, expect, it, vi } from "vitest";

import type { IndexEntryView, InstalledPlugin, PluginView, Skill } from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import {
  browseView,
  directoryEntry,
  indexEntry,
  indexPreview,
  indexState,
  readyIndex,
  space,
  urlPluginPreview,
} from "@/test/fakeSpace";
import {
  button,
  drain,
  element,
  maybeButton,
  openPlugins,
  record,
  renderApp,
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

function type(input: HTMLInputElement, value: string) {
  flush(() => fireEvent.input(input, { target: { value } }));
}

async function boot(options?: Parameters<typeof renderApp>[0]): Promise<View> {
  const view = renderApp(options);
  await waitFor(() => expect(view.baseElement.querySelector(".roster")).toBeTruthy());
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

async function chooseFilter(view: View, label: string): Promise<void> {
  click(element(view, "[data-plugins-filter]"));
  await waitFor(() => expect(view.baseElement.querySelector('[role="menu"]')).toBeTruthy());
  click(button(view, label));
  await waitFor(() => expect(view.baseElement.querySelector('[role="menu"]')).toBeNull());
}

async function confirmDialog(view: View): Promise<HTMLElement> {
  return waitFor(() => {
    const dialog = view.baseElement.querySelector<HTMLElement>('[role="alertdialog"]');
    expect(dialog).toBeTruthy();
    return dialog as HTMLElement;
  });
}

async function confirmInstall(view: View): Promise<void> {
  await confirmDialog(view);
  click(button(view, "Confirm install"));
  await waitFor(() => expect(view.baseElement.querySelector('[role="alertdialog"]')).toBeNull());
}

async function openInstalledFromAdded(view: View, name: string): Promise<void> {
  click(element(view, '[data-plugins-tab-button="added"]'));
  await waitFor(() =>
    expect(view.baseElement.querySelector('[data-plugins-tab="added"]')).toBeTruthy(),
  );
  const row = element<HTMLElement>(view, `[data-package="${name}"]`);
  click(row.querySelector<HTMLButtonElement>(".plugin-row__action") as HTMLButtonElement);
  await waitFor(() => expect(view.baseElement.querySelector("[data-package-detail]")).toBeTruthy());
}

// The official Coding package: a pure Skill plugin with no MCP server.
const CODING_MANIFEST_DESCRIPTION =
  "Install, configure, and drive local coding agents like dsh and pi on your Computer.";
const CODING_SKILL_DESCRIPTION =
  "Build, debug, or modify software with a local coding agent (dsh, pi, Codex, Claude Code), or install and configure one on the Computer.";
const CODING_KEYWORDS = ["coding", "dsh", "pi", "codex", "claude", "development", "programming"];

function codingEntry(): IndexEntryView {
  return indexEntry({
    index: 0,
    name: "coding",
    version: "1.0.0",
    description: CODING_MANIFEST_DESCRIPTION,
    category: "development",
    keywords: [...CODING_KEYWORDS],
  });
}

// Puts Coding in the fake Space's official directory.
function offerCoding(): void {
  space.browse.packages.push(codingEntry());
}

// The page the official index states for Coding: one Skill and no server.
function codingPreview(overrides: Partial<PluginView> = {}): PluginView {
  return indexPreview(codingEntry(), {
    source: "builtin://official",
    description: CODING_MANIFEST_DESCRIPTION,
    author: "Neha",
    servers: [],
    skills: [{ skill: null, name: "coding", description: CODING_SKILL_DESCRIPTION }],
    skipped: [],
    ...overrides,
  });
}

// Offers Coding and answers its preview with the pure Skill page.
function previewCoding(overrides: Partial<PluginView> = {}): PluginView {
  offerCoding();
  const preview = codingPreview(overrides);
  space.indexPreviews["builtin://official coding"] = preview;
  return preview;
}

// The installed package and the Skill row it brought.
function installedCoding(): { installed: InstalledPlugin; skill: Skill } {
  const installed = space.packages.find((known) => known.name === "coding");
  const skill = space.skills.find((known) => known.plugin === installed?.plugin);
  if (installed === undefined || skill === undefined) {
    throw new Error("Coding is not installed with its Skill");
  }
  return { installed, skill };
}

describe("Plugins Discover", () => {
  it("searches the localized description a Chinese reader sees", async () => {
    const view = await boot();
    flush(() => setLocale("zh-CN"));
    type(element<HTMLInputElement>(view, 'input[name="browse_search"]'), "代码示例");
    expect(row(view, "context7")).toBeTruthy();
    expect(view.baseElement.querySelector('[data-browse-name="github"]')).toBeNull();
  });

  it("focuses the search with / and clears it without losing the directory", async () => {
    const view = await boot();
    const search = element<HTMLInputElement>(view, 'input[name="browse_search"]');

    flush(() => fireEvent.keyDown(document.body, { key: "/" }));
    expect(document.activeElement).toBe(search);

    type(search, "context7");
    const clear = view.baseElement.querySelector<HTMLButtonElement>(".search-input__clear");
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
    await chooseFilter(view, "Tools");
    expect(element(view, "[data-plugins-filter]").textContent).toContain("Tools");
    expect(row(view, "context7")).toBeTruthy();

    click(openRow(row(view, "context7")));
    await waitFor(() =>
      expect(view.baseElement.querySelector("[data-package-detail]")).toBeTruthy(),
    );
    expect(document.activeElement).toBe(element(view, "[data-plugins-back]"));
    click(element(view, "[data-plugins-back]"));

    await waitFor(() => expect(row(view, "context7")).toBeTruthy());
    expect(search.value).toBe("context7");
    expect(element(view, "[data-plugins-filter]").textContent).toContain("Tools");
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
    const note = view.baseElement.querySelector(".library__member-note");
    expect(note?.textContent).toContain("An Admin adds plugins to this Space");
    expect(view.baseElement.querySelectorAll(".library__member-note")).toHaveLength(1);
    expect(row(view, "context7").textContent).not.toContain("Added by an Admin");
    expect(row(view, "context7").querySelector('[data-browse-action="install"]')).toBeNull();
    expect(row(view, "reports").textContent).toContain("Update available");
    expect(row(view, "reports").querySelector('[data-browse-action="update"]')).toBeNull();

    click(openRow(row(view, "github")));
    await waitFor(() =>
      expect(view.baseElement.querySelector("[data-package-detail]")).toBeTruthy(),
    );
    const detail = element(view, "[data-package-detail]");
    expect(detail.querySelector('[data-group="features"]')).toBeTruthy();
    expect(detail.textContent).toContain("Added by an Admin");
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

  it("shows a single inline error banner with retry when a built-in 1-click install fails", async () => {
    const { ProtocolError } = await import("@/shared/api");
    space.refuse.plugin_install_index = new ProtocolError("unavailable", "try again");
    const view = await boot();
    const discover = element(view, '[data-plugins-tab="discover"]');
    const baselineAlerts = discover.querySelectorAll('[role="alert"]').length;

    click(rowButton(row(view, "context7"), "Install"));
    await waitFor(() => {
      const alerts = [...discover.querySelectorAll('[role="alert"]')];
      expect(alerts).toHaveLength(baselineAlerts + 1);
      const installErrors = alerts.filter((node) =>
        node.textContent?.includes("The Space is temporarily unavailable. Please try again."),
      );
      expect(installErrors).toHaveLength(1);
    });
    expect(view.baseElement.querySelector('[role="alertdialog"]')).toBeNull();

    // Retry re-attempts the failed built-in install and clears the banner.
    delete space.refuse.plugin_install_index;
    const retryBtn = await waitFor(() => button(view, "Try again"));
    click(retryBtn);
    await waitFor(() =>
      expect(view.baseElement.querySelector("[data-package-installed]")).toBeTruthy(),
    );
    expect(element(view, "[data-package-detail]").querySelector('[role="alert"]')).toBeNull();
  });

  it("opens the installed package on retry after a 1-click install hits a transient detail-read failure", async () => {
    const { ProtocolError } = await import("@/shared/api");
    space.refuse.plugin_detail = new ProtocolError("unavailable", "try again");
    const view = await boot();

    click(rowButton(row(view, "context7"), "Install"));
    await waitFor(() => expect(space.packages.some((pkg) => pkg.name === "context7")).toBe(true));
    const retryBtn = await waitFor(() => button(view, "Try again"));
    const installCallsBeforeRetry = space.asked.filter(
      (name) => name === "plugin_install_index",
    ).length;

    delete space.refuse.plugin_detail;
    click(retryBtn);
    await waitFor(() =>
      expect(view.baseElement.querySelector("[data-package-installed]")).toBeTruthy(),
    );
    expect(element(view, "[data-package-detail]").querySelector('[role="alert"]')).toBeNull();
    expect(space.asked.filter((name) => name === "plugin_install_index")).toHaveLength(
      installCallsBeforeRetry,
    );
  });

  it("clears a stale built-in install retry handler when a subsequent unrelated Discover error occurs", async () => {
    const { ProtocolError } = await import("@/shared/api");
    space.refuse.plugin_install_index = new ProtocolError("unavailable", "try again");
    const view = await boot();

    click(rowButton(row(view, "context7"), "Install"));
    await waitFor(() => expect(button(view, "Try again")).toBeTruthy());

    // A subsequent unrelated preview error must not carry over the stale retry
    // action from the earlier context7 install failure.
    space.refuse.plugin_preview_index = new ProtocolError("conflict", "changed");
    click(openRow(row(view, "github")));
    const discover = element(view, '[data-plugins-tab="discover"]');
    await waitFor(() =>
      expect(discover.textContent).toContain(
        "This item changed before your request finished. Refresh and try again.",
      ),
    );
    expect(maybeButton(view, "Try again")).toBeNull();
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

  it("keeps external plugin install errors inside ConfirmDialog only and leaves zero stale error on Cancel", async () => {
    const { ProtocolError } = await import("@/shared/api");
    const index = space.browse.indexes[1];
    if (index === undefined) throw new Error("the fake Space has no configured index");
    index.trusted = true;
    space.refuse.plugin_install_index = new ProtocolError("internal", "boom");
    const view = await boot();
    const discover = element(view, '[data-plugins-tab="discover"]');
    const baselineAlerts = discover.querySelectorAll('[role="alert"]').length;

    click(rowButton(row(view, "search"), "Install"));
    const dialog = await confirmDialog(view);
    expect(dialog.textContent).toContain("Install “search” in this Space?");
    expect(dialog.textContent).toContain(
      "Space members can enable this plugin for their Bots and connect their own accounts when needed.",
    );

    click(button(view, "Confirm install"));
    await waitFor(() =>
      expect(dialog.textContent).toContain("Could not install “search”. Please try again."),
    );
    // Only the dialog owns the error — never duplicated on Discover behind it.
    expect(dialog.querySelectorAll('[role="alert"]')).toHaveLength(1);
    expect(discover.querySelectorAll('[role="alert"]')).toHaveLength(baselineAlerts);
    expect(discover.textContent).not.toContain("Could not install");

    click(button(view, "Cancel"));
    await waitFor(() => expect(view.baseElement.querySelector('[role="alertdialog"]')).toBeNull());
    expect(discover.querySelectorAll('[role="alert"]')).toHaveLength(baselineAlerts);
    expect(discover.textContent).not.toContain("Could not install");
  });

  it("offers per-Bot switches and Enable all only for the missing Bots", async () => {
    space.chats = [space.chat, space.otherChat];
    const view = await boot();

    click(rowButton(row(view, "context7"), "Install"));
    await waitFor(() => expect(view.baseElement.querySelector("[data-bots-summary]")).toBeTruthy());
    expect(view.baseElement.textContent).not.toContain("Enabled for Scout");
    expect(element(view, "[data-bots-summary]").textContent).toContain("Choose Bots");
    expect(view.baseElement.querySelector('[data-plugin-bot="b1"]')).toBeNull();

    click(element(view, "[data-bots-summary]"));
    await waitFor(() => expect(view.baseElement.querySelector("[data-bot-access]")).toBeTruthy());
    expect(element(view, "[data-bot-access]").textContent).toContain("Available Bots");
    expect(view.baseElement.querySelector('[data-plugin-bot="b1"]')).toBeTruthy();
    expect(view.baseElement.querySelector('[data-plugin-bot="b2"]')).toBeTruthy();
    expect(view.baseElement.textContent).not.toContain("Enabled for Scout");

    click(button(view, "Enable all"));
    const installed = space.packages.find((pkg) => pkg.name === "context7");
    const server = space.servers.find((known) => known.plugin === installed?.plugin);
    await waitFor(() => expect(space.bot.mcps).toContain(server?.server));
    await waitFor(() => expect(space.otherBot.mcps).toContain(server?.server));
    // Enable all wrote only the missing components of both Bots, never a Bot
    // that already held the package, and hides once every Bot is on.
    await waitFor(() => expect(maybeButton(view, "Enable all")).toBeNull());
    expect(
      space.frames.filter(
        (frame) => frame.name === "bot_mcp_enable" && space.bot.mcps.includes(server?.server ?? ""),
      ).length,
    ).toBeGreaterThan(0);

    click(element(view, "[data-plugins-back]"));
    await waitFor(() =>
      expect(element(view, "[data-bots-summary]").textContent).toContain("All 2"),
    );
  });

  it("filters by source and category and searches descriptions and keywords", async () => {
    const view = await boot();
    const search = element<HTMLInputElement>(view, 'input[name="browse_search"]');

    type(search, "documentation");
    expect(view.baseElement.querySelector("[data-browse-name]")).toBeTruthy();
    expect(row(view, "context7")).toBeTruthy();
    expect(view.baseElement.querySelector('[data-browse-name="github"]')).toBeNull();

    type(search, "");
    await chooseFilter(view, "Developer tools");
    expect(row(view, "github")).toBeTruthy();
    expect(view.baseElement.querySelector('[data-browse-name="context7"]')).toBeNull();
    expect(element(view, "[data-plugins-filter]").textContent).toContain("Developer tools");

    await chooseFilter(view, "All categories");
    click(button(view, "Remote indexes"));
    expect(view.baseElement.querySelector('[data-browse-name="github"]')).toBeNull();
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

    await chooseFilter(view, "Communication");
    expect(row(view, "fastmail")).toBeTruthy();
    expect(view.baseElement.querySelector('[data-browse-name="github"]')).toBeNull();

    click(openRow(row(view, "fastmail")));
    await waitFor(() =>
      expect(view.baseElement.querySelector("[data-package-detail]")).toBeTruthy(),
    );
    const detail = view.baseElement.querySelector("[data-package-detail]");
    expect(detail?.textContent).toContain("Inbox Manager");
    expect(detail?.textContent).toContain("https://api.fastmail.com/mcp");
  });

  it("shows the built-in Email package in Chinese and finds it by 收件箱 and IMAP", async () => {
    space.browse.packages.push(
      indexEntry({
        index: 0,
        name: "email",
        version: "1.0.0",
        description: "Read, search, and send mail from your mailbox.",
        category: "communication",
        keywords: ["email", "mail", "imap", "smtp"],
      }),
    );
    const view = await boot();
    flush(() => setLocale("zh-CN"));

    expect(row(view, "email").textContent).toContain("邮箱");
    const search = element<HTMLInputElement>(view, 'input[name="browse_search"]');
    for (const query of ["收件箱", "IMAP", "发信"]) {
      type(search, query);
      expect(row(view, "email")).toBeTruthy();
    }
    type(search, "");
    const first = view.baseElement.querySelector<HTMLElement>("[data-browse-name]");
    expect(first?.getAttribute("data-browse-name")).toBe("email");
  });

  it("previews a remote package before installing it, then continues to connection", async () => {
    const view = await boot();

    click(rowButton(row(view, "search"), "Install"));
    await waitFor(() =>
      expect(view.baseElement.querySelector("[data-package-detail]")).toBeTruthy(),
    );
    expect(space.asked).not.toContain("plugin_install_index");
    expect(view.baseElement.querySelector("[data-plugins-back]")).toBeTruthy();
    expect(view.baseElement.querySelector("[data-preview-safety]")?.textContent).toContain(
      "https://index.example.com/search",
    );

    click(button(view, "Install"));
    await confirmDialog(view);
    click(button(view, "Cancel"));
    await waitFor(() => expect(view.baseElement.querySelector('[role="alertdialog"]')).toBeNull());
    expect(space.asked).not.toContain("plugin_install_index");

    click(button(view, "Install"));
    await confirmInstall(view);
    await waitFor(() => expect(space.asked).toContain("plugin_install_index"));
    expect(view.baseElement.querySelector("[data-package-installed]")).toBeTruthy();
    await waitFor(() =>
      expect(view.baseElement.querySelector('[data-group="connections"]')).toBeTruthy(),
    );
    // Not connected yet: only the connection entry appears, never the Bot summary.
    expect(view.baseElement.querySelector("[data-bots-summary]")).toBeNull();
    expect(element(view, '[data-group="connections"]').textContent).toContain("Sign-in required");
  });

  it("confirms a trusted index's package once without a preview and installs it pinned", async () => {
    const index = space.browse.indexes[1];
    if (index === undefined) throw new Error("the fake Space has no configured index");
    index.trusted = true;
    const view = await boot();

    click(rowButton(row(view, "search"), "Install"));
    const dialog = await confirmDialog(view);
    expect(dialog.textContent).toContain("Install “search” in this Space?");
    expect(view.baseElement.querySelector("[data-package-detail]")).toBeNull();
    expect(
      space.asked.filter(
        (name) => name === "plugin_preview_index" || name === "plugin_install_index",
      ),
    ).toEqual([]);

    click(button(view, "Confirm install"));
    await waitFor(() => expect(space.asked).toContain("plugin_install_index"));
    await waitFor(() =>
      expect(view.baseElement.querySelector("[data-package-installed]")).toBeTruthy(),
    );
    expect(
      space.asked.filter(
        (name) => name === "plugin_preview_index" || name === "plugin_install_index",
      ),
    ).toEqual(["plugin_preview_index", "plugin_install_index"]);
    const install = space.frames.find((frame) => frame.name === "plugin_install_index");
    expect(install?.args).toMatchObject({
      index: "https://index.example.com",
      name: "search",
    });
  });

  it("updates an installed package from Discover", async () => {
    const view = await boot();
    const installedDigest = space.packages.find((pkg) => pkg.plugin === "g1")?.digest;
    click(rowButton(row(view, "reports"), "Update"));

    await waitFor(() =>
      expect(view.baseElement.querySelector('[data-browse-name="reports"]')).toBeNull(),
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
        expect(view.baseElement.querySelector("[data-package-detail]")?.textContent).toContain(
          "Works with GitHub",
        ),
      );

      release();
      await waitFor(() => expect(space.asked).toContain("plugin_install_index"));
      await drain();
      expect(view.baseElement.querySelector("[data-package-detail]")?.textContent).toContain(
        "Works with GitHub",
      );
      expect(view.baseElement.textContent).not.toContain("update refused");
    } finally {
      release();
    }
  });

  it("opens an installed package's own detail from its Discover row", async () => {
    const view = await boot();
    click(openRow(row(view, "reports")));
    await waitFor(() =>
      expect(view.baseElement.querySelector("[data-package-detail]")).toBeTruthy(),
    );

    expect(view.baseElement.querySelector("[data-package-installed]")).toBeTruthy();
    expect(view.baseElement.querySelector("[data-package-detail]")?.textContent).toContain(
      "Update available",
    );
    expect(element(view, "[data-package-detail]").getAttribute("data-package-detail")).toBe("g1");
    expect(maybeButton(view, "Install")).toBeNull();
    expect(maybeButton(view, "Update")).toBeTruthy();
    expect(space.asked).not.toContain("plugin_install_index");
  });

  it("blocks installation when the installed-package list could not be read", async () => {
    space.refuse.plugin_list = new Error("the package list could not be read");
    const view = await boot();
    expect(view.baseElement.textContent).toContain(
      "Installed plugins could not be confirmed. Try again shortly.",
    );

    click(openRow(row(view, "reports")));
    await waitFor(() =>
      expect(view.baseElement.querySelector("[data-package-detail]")).toBeTruthy(),
    );
    expect(element(view, "[data-package-detail]").textContent).toContain(
      "Installed plugins could not be confirmed. Try again shortly.",
    );
    expect(maybeButton(view, "Install")).toBeNull();
    expect(space.asked).not.toContain("plugin_install_index");
  });

  it("refreshes directory markers after a package removal event", async () => {
    const view = await boot();
    expect(row(view, "reports").textContent).toContain("Update");

    space.removePackage("g1");
    await waitFor(() => expect(row(view, "reports").textContent).toContain("Install"));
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
      expect(view.baseElement.querySelector('[data-browse-name="search"]')).toBeNull(),
    );
    click(element(view, '[data-plugins-tab-button="added"]'));
    await waitFor(() => expect(view.baseElement.querySelector('[data-package="g9"]')).toBeTruthy());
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

      await waitFor(() => expect(row(view, "reports").textContent).toContain("Install"));
      expect(space.asked.filter((name) => name === "plugin_browse")).toHaveLength(2);
    } finally {
      space.releaseBrowse();
    }
  });

  it("waits for the library to become writable before auto-enabling one Bot", async () => {
    space.users = [{ id: "u1", display_name: "Ada", role: "owner", authenticator: false }];
    // A Space-scoped token attaches to the server the package installed, so
    // the preview names it apart from the fixture's existing server.
    const search = space.browse.packages.find((known) => known.name === "search");
    if (!search) throw new Error("no search entry");
    space.indexPreviews[`${readyIndex} search`] = indexPreview(search, {
      servers: [
        {
          server: null,
          name: "Query",
          transport: "streamable-http",
          url: "https://mcp.example.com/query",
          command: null,
        },
      ],
    });
    const view = await boot();
    click(rowButton(row(view, "search"), "Install"));
    await waitFor(() =>
      expect(view.baseElement.querySelector("[data-package-detail]")).toBeTruthy(),
    );
    click(button(view, "Install"));
    await confirmInstall(view);
    await waitFor(() =>
      expect(view.baseElement.querySelector("[data-package-installed]")).toBeTruthy(),
    );

    if (view.baseElement.querySelector('input[type="password"]') === null) {
      click(button(view, "Use access token"));
    }
    const token = element<HTMLInputElement>(view, 'input[type="password"]');
    type(token, "search-token");
    space.holdBrowse();
    try {
      flush(() => fireEvent.submit(element(view, '[data-group="connections"] form')));
      await waitFor(() => expect(space.asked).toContain("mcp_add"));
      await waitFor(() =>
        expect(
          view.baseElement
            .querySelector('[data-group="connections"] [data-connection-state]')
            ?.getAttribute("data-connection-state"),
        ).toBe("connected"),
      );
      expect(space.asked).not.toContain("bot_mcp_enable");
      space.releaseBrowse();
      await waitFor(() => expect(view.baseElement.textContent).toContain("Enabled for Scout"));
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

  it("keeps one install submit while its first detail read is in flight", async () => {
    const view = await boot();
    click(rowButton(row(view, "search"), "Install"));
    await waitFor(() =>
      expect(view.baseElement.querySelector("[data-package-detail]")).toBeTruthy(),
    );
    click(button(view, "Install"));
    const dialog = await confirmDialog(view);
    const release = space.holdCommand("plugin_detail");
    try {
      const confirm = button(view, "Confirm install");
      fireEvent.click(confirm);
      fireEvent.click(confirm);
      await waitFor(() => expect(space.holds.plugin_detail?.length ?? 0).toBe(0));
      expect(space.frames.filter((frame) => frame.name === "plugin_install_index")).toHaveLength(1);
      expect(dialog.getAttribute("aria-busy")).toBe("true");
      // A busy confirm refuses Cancel and Escape.
      fireEvent.click(button(view, "Cancel"));
      flush(() => fireEvent.keyDown(document, { key: "Escape" }));
      expect(view.baseElement.querySelector('[role="alertdialog"]')).toBeTruthy();

      release();
      await waitFor(() =>
        expect(view.baseElement.querySelector("[data-package-installed]")).toBeTruthy(),
      );
      expect(space.frames.filter((frame) => frame.name === "plugin_install_index")).toHaveLength(1);
    } finally {
      release();
    }
  });

  it("replays package and directory reads after an event during the first load", async () => {
    const view = renderApp();
    await waitFor(() => expect(view.baseElement.querySelector(".roster__apps")).toBeTruthy());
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

      await waitFor(() => expect(row(view, "reports").textContent).toContain("Install"));
      expect(space.asked.filter((name) => name === "plugin_list").length).toBeGreaterThanOrEqual(2);
      expect(space.asked.filter((name) => name === "plugin_browse").length).toBeGreaterThanOrEqual(
        2,
      );
      click(element(view, '[data-plugins-tab-button="added"]'));
      await waitFor(() =>
        expect(view.baseElement.querySelector('[data-plugins-tab="added"]')).toBeTruthy(),
      );
      expect(view.baseElement.querySelector('[data-package="g1"]')).toBeNull();
    } finally {
      space.releaseLists();
      space.releaseBrowse();
    }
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
      await waitFor(() => expect(view.baseElement.querySelector(".library")).toBeNull());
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
      await waitFor(() => expect(view.baseElement.querySelector(".library")).toBeNull());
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

  it("reconciles an install whose answer was lost", async () => {
    const view = await boot();
    const { ProtocolError } = await import("@/shared/api");
    space.lostIndexInstalls.set(
      "search",
      new ProtocolError("timeout", "The Space did not answer in time.", false),
    );

    click(rowButton(row(view, "search"), "Install"));
    await waitFor(() =>
      expect(view.baseElement.querySelector("[data-package-detail]")).toBeTruthy(),
    );
    click(button(view, "Install"));
    await confirmInstall(view);

    await waitFor(() =>
      expect(view.baseElement.querySelector("[data-package-installed]")).toBeTruthy(),
    );
    expect(view.baseElement.querySelector(".banner--error")).toBeNull();
    await drain();
  });

  it("offers no public directory search when the Deployment enables none", async () => {
    const view = await boot();
    expect(space.browse.public_directory_kind ?? null).toBeNull();
    expect(view.baseElement.querySelector("[data-public-directory]")).toBeNull();
    expect(maybeButton(view, "Search public MCP directory")).toBeNull();
    expect(space.asked).not.toContain("public_directory_search");
  });

  it("searches the public MCP directory only on request with at least three characters", async () => {
    space.browse = { ...space.browse, public_directory_kind: "integrations_sh" };
    const view = await boot();
    await waitFor(() =>
      expect(view.baseElement.querySelector("[data-directory-search-toggle]")).toBeTruthy(),
    );
    expect(space.asked).not.toContain("public_directory_search");

    click(button(view, "Search public MCP directory"));
    const input = element<HTMLInputElement>(view, 'input[name="directory_search"]');
    const submit = () => element<HTMLButtonElement>(view, "[data-directory-submit]");
    expect(submit().disabled).toBe(true);
    type(input, "dr");
    expect(submit().disabled).toBe(true);
    expect(element(view, "[data-directory-hint]").textContent).toContain(
      "Enter at least 3 characters",
    );
    flush(() => fireEvent.submit(element(view, 'form[data-form="directory-search"]')));
    expect(space.asked).not.toContain("public_directory_search");

    space.directoryResults = [directoryEntry()];
    type(input, "  draw  ");
    expect(submit().disabled).toBe(false);
    click(submit());
    await waitFor(() => expect(space.asked).toContain("public_directory_search"));
    expect(space.frames.find((frame) => frame.name === "public_directory_search")?.args).toEqual({
      query: "draw",
    });
    await waitFor(() =>
      expect(view.baseElement.querySelector('[data-directory-name="drawio"]')).toBeTruthy(),
    );
    expect(element(view, "[data-directory-entry]").textContent).toContain(
      "Official domain verified",
    );
  });

  it("previews a directory entry with its published hints and installs it with provenance", async () => {
    space.browse = {
      ...space.browse,
      public_directory_kind: "integrations_sh",
      allow_custom_mcp_urls: false,
    };
    const entry = directoryEntry({
      headers: { "X-Tenant": "public-tenant" },
      version: "1.3.0",
      description: "Create and edit diagrams.",
      homepage: "https://www.drawio.example/",
      auth_required: false,
    });
    space.directoryResults = [entry];
    const preview = urlPluginPreview({
      resource_documentation: "https://mcp.drawio.example/docs",
      plugin: {
        url: entry.mcp_url,
        name: "drawio",
        version: "1.3.0",
        description: "Create and edit diagrams.",
        homepage: "https://www.drawio.example/",
        headers: { "X-Tenant": "public-tenant" },
        auth_required: false,
        from_public_directory: true,
        directory_query: "draw",
      },
    });
    space.urlPreviews[entry.mcp_url] = preview;
    const view = await boot();

    click(button(view, "Search public MCP directory"));
    type(element<HTMLInputElement>(view, 'input[name="directory_search"]'), "draw");
    click(element<HTMLButtonElement>(view, "[data-directory-submit]"));
    await waitFor(() =>
      expect(view.baseElement.querySelector('[data-directory-name="drawio"]')).toBeTruthy(),
    );
    const open = element<HTMLButtonElement>(view, `[data-directory-open="${entry.mcp_url}"]`);
    click(open);

    await waitFor(() => expect(space.asked).toContain("plugin_preview_url"));
    expect(space.frames.find((frame) => frame.name === "plugin_preview_url")?.args).toEqual({
      url: entry.mcp_url,
      version: entry.version,
      description: entry.description,
      homepage: entry.homepage,
      headers: entry.headers,
      auth_required: false,
      from_public_directory: true,
      directory_query: "draw",
    });
    await waitFor(() =>
      expect(view.baseElement.querySelector("[data-package-detail]")).toBeTruthy(),
    );
    expect(element(view, "[data-package-name]").textContent).toBe("drawio");
    expect(view.baseElement.querySelector("[data-package-detail]")?.textContent).toContain(
      "No sign-in needed",
    );
    expect(
      element(view, '[data-package-detail] [data-directory-badge="first-party"]').textContent,
    ).toContain("Official domain verified");
    expect(
      element<HTMLAnchorElement>(view, "[data-url-preview-documentation] a").getAttribute("href"),
    ).toBe("https://mcp.drawio.example/docs");

    click(button(view, "Install"));
    await confirmInstall(view);
    await waitFor(() => expect(space.asked).toContain("plugin_install_url"));
    expect(space.frames.find((frame) => frame.name === "plugin_install_url")?.args).toEqual({
      plugin: preview.plugin,
      expected_digest: preview.package.digest,
    });
    await waitFor(() =>
      expect(view.baseElement.querySelector("[data-package-installed]")).toBeTruthy(),
    );
    expect(view.baseElement.querySelector('[data-group="connections"]')).toBeTruthy();
  });

  it("marks a community directory preview and keeps its published verification", async () => {
    space.browse = { ...space.browse, public_directory_kind: "integrations_sh" };
    const entry = directoryEntry({
      name: "notes",
      mcp_url: "https://mcp.notes.example/mcp",
      first_party: false,
      official: false,
    });
    space.urlPreviews[entry.mcp_url] = urlPluginPreview({
      plugin: { url: entry.mcp_url, name: entry.name },
    });
    const view = await boot();
    space.directoryResults = [entry];

    click(button(view, "Search public MCP directory"));
    type(element<HTMLInputElement>(view, 'input[name="directory_search"]'), "notes");
    click(element<HTMLButtonElement>(view, "[data-directory-submit]"));
    await waitFor(() =>
      expect(view.baseElement.querySelector('[data-directory-name="notes"]')).toBeTruthy(),
    );
    click(element<HTMLButtonElement>(view, `[data-directory-open="${entry.mcp_url}"]`));

    await waitFor(() =>
      expect(view.baseElement.querySelector("[data-package-detail]")).toBeTruthy(),
    );
    expect(
      element(view, '[data-package-detail] [data-directory-badge="community"]').textContent,
    ).toContain("Community registry");
    expect(view.baseElement.querySelector('[data-directory-badge="first-party"]')).toBeNull();
    expect(view.baseElement.querySelector("[data-url-preview-documentation]")).toBeNull();
  });

  describe("Coding, the built-in pure Skill package", () => {
    it("reads as 编程 under 开发 and matches every Chinese and tool-name search", async () => {
      offerCoding();
      const view = await boot();
      flush(() => setLocale("zh-CN"));

      const card = row(view, "coding");
      expect(card.getAttribute("data-browse-category")).toBe("development");
      expect(card.querySelector(".browse__name")?.textContent).toBe("编程");
      expect(card.textContent).toContain("通过本机编程工具阅读、修改并验证代码");
      expect(rowButton(card, "安装").getAttribute("aria-label")).toBe("安装 编程");

      await chooseFilter(view, "开发");
      expect(row(view, "coding")).toBeTruthy();
      expect(view.baseElement.querySelector('[data-browse-name="context7"]')).toBeNull();
      await chooseFilter(view, "全部分类");

      const search = element<HTMLInputElement>(view, 'input[name="browse_search"]');
      for (const query of [
        "coding",
        "编程",
        "dsh",
        "pi",
        "codex",
        "claude",
        "agy",
        "antigravity",
        "opencode",
      ]) {
        type(search, query);
        expect(row(view, "coding")).toBeTruthy();
        expect(view.baseElement.querySelector('[data-browse-name="context7"]')).toBeNull();
      }
      type(search, "开发文档");
      expect(view.baseElement.querySelector('[data-browse-name="context7"]')).toBeTruthy();
    });

    it("finds an installed Coding by 编程 in Added when the directory is unavailable", async () => {
      // The operator turned the built-in index off, so no entry names Coding.
      space.browse = browseView(
        [indexState()],
        [
          indexEntry({
            index: 0,
            name: "reports",
            version: "1.3.0",
            description: "Writes the weekly report.",
            category: "Writing",
            keywords: ["report"],
            installed: true,
            installed_version: "1.2.0",
            update_available: true,
          }),
        ],
      );
      space.packages = [
        ...space.packages,
        {
          plugin: "g2",
          name: "coding",
          version: "1.0.0",
          commit: null,
          digest: `sha256:${"2".repeat(64)}`,
          source: "builtin://official",
          enabled: true,
          servers: [],
          skills: [{ skill: "k2", name: "coding" }],
        },
      ];
      space.skills = [
        ...space.skills,
        {
          id: "k2",
          name: "coding",
          description: CODING_SKILL_DESCRIPTION,
          body: "",
          scripts: [],
          references: [],
          assets: [],
          library: "space",
          bot: null,
          plugin: "g2",
        },
      ];
      const view = await boot();
      flush(() => setLocale("zh-CN"));
      click(element(view, '[data-plugins-tab-button="added"]'));
      await waitFor(() =>
        expect(view.baseElement.querySelector('[data-plugins-tab="added"]')).toBeTruthy(),
      );

      const search = element<HTMLInputElement>(view, 'input[name="added_search"]');
      type(search, "编程");
      expect(view.baseElement.querySelector('[data-package="g2"]')?.textContent).toContain("编程");
      expect(view.baseElement.querySelector('[data-package="g1"]')).toBeNull();
    });

    it("installs Coding in one click and installs only the Skill", async () => {
      space.chats = [space.chat, space.otherChat];
      const preview = previewCoding();
      const view = await boot();

      click(rowButton(row(view, "coding"), "Install"));
      expect(view.baseElement.querySelector('[role="alertdialog"]')).toBeNull();
      await waitFor(() =>
        expect(view.baseElement.querySelector("[data-package-installed]")).toBeTruthy(),
      );

      expect(element(view, "[data-package-name]").textContent).toBe("Coding");
      expect(view.baseElement.textContent).not.toContain("Connect");
      expect(view.baseElement.textContent).not.toContain("Enabled for Scout");
      expect(view.baseElement.querySelector("[data-bots-summary]")).toBeTruthy();
      expect(element(view, "[data-bots-summary]").textContent).toContain("Choose Bots");

      const install = space.frames.find((frame) => frame.name === "plugin_install_index");
      expect(install?.args).toEqual({
        index: "builtin://official",
        name: "coding",
        expected_digest: preview.digest,
        expected_source: "builtin://official",
      });
      const installed = space.packages.find((pkg) => pkg.name === "coding");
      expect(installed).toMatchObject({
        source: "builtin://official",
        enabled: true,
        servers: [],
        skills: [{ skill: expect.any(String), name: "coding" }],
      });
      expect(space.servers.some((server) => server.plugin === installed?.plugin)).toBe(false);
      expect(space.asked).not.toContain("mcp_sign_in_start");
      expect(space.asked).not.toContain("bot_mcp_enable");
      expect(space.asked).not.toContain("bot_skill_enable");
      expect(space.bot.skills).toEqual(["k1"]);
      expect(space.otherBot.skills).toEqual([]);
    });

    it("enables Coding for the only Bot and Undo takes the Skill off it", async () => {
      previewCoding();
      const view = await boot();
      click(rowButton(row(view, "coding"), "Install"));
      await waitFor(() => expect(view.baseElement.textContent).toContain("Enabled for Scout"));

      const { installed, skill } = installedCoding();
      expect(installed.enabled).toBe(true);
      expect(skill.name).toBe("coding");
      expect(space.bot.skills).toContain(skill.id);
      expect(space.asked).toContain("bot_skill_enable");
      expect(space.asked).not.toContain("bot_mcp_enable");
      expect(space.frames.find((frame) => frame.name === "bot_skill_enable")?.args).toEqual({
        bot: "b1",
        skill: skill.id,
      });

      click(button(view, "Undo"));
      await waitFor(() => expect(space.bot.skills).not.toContain(skill.id));
      expect(space.asked).toContain("bot_skill_disable");
      expect(space.frames.find((frame) => frame.name === "bot_skill_disable")?.args).toEqual({
        bot: "b1",
        skill: skill.id,
      });
      await waitFor(() => expect(view.baseElement.textContent).not.toContain("Enabled for Scout"));
      expect(space.packages.find((pkg) => pkg.name === "coding")?.enabled).toBe(true);
      await drain();
      expect(space.bot.skills).not.toContain(skill.id);
    });

    it("never reports Coding as enabled when a same-name Space Skill leaves nothing to enable", async () => {
      const skipped = ["skills/coding: a Space Skill named coding already exists"];
      space.skills = [
        ...space.skills,
        {
          id: "k-space-coding",
          name: "coding",
          description: "A Space Skill named coding.",
          body: "",
          scripts: [],
          references: [],
          assets: [],
          library: "space",
          bot: null,
          plugin: null,
        },
      ];
      previewCoding({ servers: [], skills: [], skipped });
      space.packageSkips.coding = skipped;
      const view = await boot();

      click(rowButton(row(view, "coding"), "Install"));
      await waitFor(() =>
        expect(view.baseElement.querySelector("[data-package-installed]")).toBeTruthy(),
      );
      await waitFor(() =>
        expect(view.baseElement.textContent).toContain(
          "Installed with no active Skills or MCP servers. View details to check skipped items.",
        ),
      );
      expect(view.baseElement.textContent).not.toContain("Enabled for Scout");
      expect(view.baseElement.querySelector("[data-bots-summary]")).toBeNull();
      expect(maybeButton(view, "Undo")).toBeNull();
      expect(space.asked).not.toContain("bot_skill_enable");
      expect(space.asked).not.toContain("bot_mcp_enable");
      expect(space.bot.skills).toEqual(["k1"]);
      const installed = space.packages.find((pkg) => pkg.name === "coding");
      expect(installed).toMatchObject({ enabled: true, servers: [], skills: [] });
      expect(space.skills.filter((known) => known.plugin === installed?.plugin)).toEqual([]);

      const details = element<HTMLDetailsElement>(view, "[data-technical-details]");
      expect(details.textContent).toContain("Skipped");
      expect(details.textContent).toContain("a Space Skill named coding already exists");
      flush(() => fireEvent.click(element(view, "[data-technical-details] summary")));
      expect(details.open).toBe(true);
    });

    it("offers per-Bot switches for Coding and enables it for every Bot at once", async () => {
      space.chats = [space.chat, space.otherChat];
      previewCoding();
      const view = await boot();
      click(rowButton(row(view, "coding"), "Install"));
      await waitFor(() =>
        expect(view.baseElement.querySelector("[data-bots-summary]")).toBeTruthy(),
      );
      expect(view.baseElement.textContent).not.toContain("Enabled for Scout");
      click(element(view, "[data-bots-summary]"));
      await waitFor(() => expect(view.baseElement.querySelector("[data-bot-access]")).toBeTruthy());
      expect(view.baseElement.querySelector('[data-plugin-bot="b1"]')).toBeTruthy();
      expect(view.baseElement.querySelector('[data-plugin-bot="b2"]')).toBeTruthy();
      click(button(view, "Enable all"));

      const { skill } = installedCoding();
      await waitFor(() => expect(space.bot.skills).toContain(skill.id));
      await waitFor(() => expect(space.otherBot.skills).toContain(skill.id));
      expect(space.asked).toContain("bot_skill_enable");
      const enables = space.frames.filter((frame) => frame.name === "bot_skill_enable");
      expect(enables.map((frame) => frame.args)).toEqual(
        expect.arrayContaining([
          { bot: "b1", skill: skill.id },
          { bot: "b2", skill: skill.id },
        ]),
      );
      expect(space.asked).not.toContain("bot_mcp_enable");
      await waitFor(() =>
        expect(
          view.baseElement.querySelector<HTMLInputElement>('[data-plugin-bot="b1"] input')?.checked,
        ).toBe(true),
      );
      await waitFor(() =>
        expect(
          view.baseElement.querySelector<HTMLInputElement>('[data-plugin-bot="b2"] input')?.checked,
        ).toBe(true),
      );
    });

    it("shows Coding's Skill and references in its detail and removes it without credentials", async () => {
      space.chats = [space.chat, space.otherChat];
      previewCoding();
      const view = await boot();

      // The pre-install page states what the package brings and has no
      // connection or Bot summary to offer.
      click(openRow(row(view, "coding")));
      await waitFor(() =>
        expect(view.baseElement.querySelector("[data-package-detail]")).toBeTruthy(),
      );
      expect(element(view, "[data-package-detail]").getAttribute("data-package-detail")).toBe(
        "preview",
      );
      const preview = element(view, "[data-package-detail]");
      expect(preview.querySelector('[data-group="features"]')?.textContent).toContain(
        "Set up coding agents",
      );
      expect(preview.querySelector("[data-technical-details]")?.textContent).toContain("coding");
      expect(preview.querySelector('[data-group="connections"]')).toBeNull();
      expect(preview.querySelector('[data-group="tools"]')).toBeNull();

      click(element(view, "[data-plugins-back]"));
      await waitFor(() => expect(row(view, "coding")).toBeTruthy());
      click(rowButton(row(view, "coding"), "Install"));
      await waitFor(() =>
        expect(view.baseElement.querySelector("[data-package-installed]")).toBeTruthy(),
      );

      const { installed, skill } = installedCoding();
      space.skillDetails[skill.id] = {
        skill: skill.id,
        library: "space",
        bot: null,
        name: "coding",
        description: CODING_SKILL_DESCRIPTION,
        body: "Load the matching reference before installing or running a coding CLI.",
        scripts: [],
        references: [
          { name: "dsh.md", sha256: `sha256:${"d".repeat(64)}` },
          { name: "pi.md", sha256: `sha256:${"p".repeat(64)}` },
          { name: "claude.md", sha256: `sha256:${"c".repeat(64)}` },
          { name: "codex.md", sha256: `sha256:${"x".repeat(64)}` },
          { name: "agy.md", sha256: `sha256:${"a".repeat(64)}` },
          { name: "opencode.md", sha256: `sha256:${"o".repeat(64)}` },
        ],
        assets: [],
        by: space.account.id,
        plugin: installed.plugin,
        truncated: false,
      };
      record("neha.skill.updated", { skill: skill.id });
      click(element(view, "[data-plugins-back]"));
      await waitFor(() =>
        expect(view.baseElement.querySelector("[data-package-detail]")).toBeNull(),
      );
      await openInstalledFromAdded(view, installed.plugin);
      expect(element(view, "[data-package-name]").textContent).toBe("Coding");
      expect(view.baseElement.querySelector('[data-group="connections"]')).toBeNull();
      expect(view.baseElement.querySelector('[data-group="tools"]')).toBeNull();
      flush(() => fireEvent.click(element(view, "[data-technical-details] summary")));
      const skills = element(view, '[data-group="skills"]');
      expect(skills.textContent).toContain("coding");
      await waitFor(() =>
        expect(view.baseElement.querySelector(".package-detail__skill")).toBeTruthy(),
      );
      const folded = element<HTMLDetailsElement>(view, ".package-detail__skill");
      flush(() => fireEvent.click(element(view, ".package-detail__skill summary")));
      expect(folded.open).toBe(true);
      expect(folded.textContent).toContain("References");
      expect(folded.textContent).toContain("dsh.md");
      expect(folded.textContent).toContain("pi.md");
      expect(folded.textContent).toContain("claude.md");
      expect(folded.textContent).toContain("codex.md");
      expect(folded.textContent).toContain("agy.md");
      expect(folded.textContent).toContain("opencode.md");

      // Removing a package with no servers says nothing about credentials and
      // names the package as the reader sees it.
      click(element(view, "[data-plugins-more]"));
      await waitFor(() => expect(view.baseElement.querySelector('[role="menu"]')).toBeTruthy());
      click(button(view, "Remove from Space"));
      const removeDialog = await confirmDialog(view);
      expect(removeDialog.textContent).toContain("Remove “Coding” from this Space?");
      expect(removeDialog.textContent).toContain("Every Bot using it loses this plugin.");
      expect(removeDialog.textContent).not.toContain("credential");
      flush(() => setLocale("zh-CN"));
      expect(removeDialog.textContent).toContain("所有使用它的 Bot 都会失去这个插件。");
      expect(removeDialog.textContent).not.toContain("凭证");
      expect(view.baseElement.querySelector(".library__head h1")).toBeNull();
      click(button(view, "移除插件"));
      await waitFor(() => expect(space.packages.some((pkg) => pkg.name === "coding")).toBe(false));
      expect(space.asked).toContain("plugin_remove");
      expect(space.frames.find((frame) => frame.name === "plugin_remove")?.args).toEqual({
        plugin: installed.plugin,
      });
      expect(space.skills.some((known) => known.plugin === installed.plugin)).toBe(false);
      await waitFor(() =>
        expect(view.baseElement.querySelector("[data-package-detail]")).toBeNull(),
      );
      await waitFor(() =>
        expect(view.baseElement.querySelector('[data-plugins-tab="added"]')).toBeTruthy(),
      );
      await waitFor(() =>
        expect(view.baseElement.querySelector(`[data-package="${installed.plugin}"]`)).toBeNull(),
      );
      click(element(view, '[data-plugins-tab-button="discover"]'));
      await waitFor(() => expect(row(view, "coding")).toBeTruthy());
      await waitFor(() => expect(rowButton(row(view, "coding"), "安装")).toBeTruthy());
    });
  });

  it("lets a Member preview a public directory entry and return cleanly to Discover on Back", async () => {
    space.account = { id: "u2", display_name: "Bea", is_admin: false, role: "member" };
    space.browse = {
      ...space.browse,
      public_directory_kind: "integrations_sh",
      allow_custom_mcp_urls: false,
    };
    const entry = directoryEntry();
    space.directoryResults = [entry];
    const view = await boot();

    click(button(view, "Search public MCP directory"));
    type(element<HTMLInputElement>(view, 'input[name="directory_search"]'), "draw");
    click(element<HTMLButtonElement>(view, "[data-directory-submit]"));
    await waitFor(() =>
      expect(view.baseElement.querySelector('[data-directory-name="drawio"]')).toBeTruthy(),
    );

    click(element<HTMLButtonElement>(view, `[data-directory-open="${entry.mcp_url}"]`));
    await waitFor(() => expect(space.asked).toContain("mcp_preview_url"));
    expect(space.frames.find((frame) => frame.name === "mcp_preview_url")?.args).toEqual({
      url: entry.mcp_url,
      from_public_directory: true,
      directory_query: "draw",
    });
    await waitFor(() =>
      expect(view.baseElement.querySelector("[data-personal-mcp-preview]")).toBeTruthy(),
    );
    expect(view.baseElement.querySelector("[data-personal-mcp-admin-only]")?.textContent).toContain(
      "Ask a Space Admin to install this plugin for the Space.",
    );

    // Inline Back returns all the way to Discover instead of stranding inside ManualAdd.
    click(button(view, "Back"));
    await waitFor(() =>
      expect(view.baseElement.querySelector('[data-plugins-tab="discover"]')).toBeTruthy(),
    );
    expect(view.baseElement.querySelector("[data-manual-add]")).toBeNull();
  });
});

describe("Plugins cold mount", () => {
  useView();

  it("keeps the page mounted after leaving so a return reuses its lists", async () => {
    const view = renderApp();
    await waitFor(() => expect(view.baseElement.querySelector(".roster__apps")).toBeTruthy());
    const count = (name: string) => space.asked.filter((asked) => asked === name).length;
    // The Plugins page is a cold path: nothing from its lists loads with the Space.
    expect(view.baseElement.querySelector(".library")).toBeNull();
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
    await waitFor(() => expect(view.baseElement.querySelector(".library")).toBeNull());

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
