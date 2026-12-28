// Installed package details: every member reads them, members connect their own
// credential, and Admins manage the package and its Bot bindings.
import { fireEvent, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";

import {
  browseView,
  indexEntry,
  indexPreview,
  indexState,
  oauthRedirectUri,
  space,
} from "@/test/fakeSpace";
import {
  button,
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

async function openDetails(view: View, name = "g1") {
  await openPlugins(view);
  click(element(view, '[data-plugins-tab-button="added"]'));
  await waitFor(() => expect(element(view, `[data-package="${name}"]`)).toBeTruthy());
  const manage = element<HTMLButtonElement>(view, `[data-package="${name}"] .plugin-row__action`);
  await waitFor(() => expect(manage.disabled).toBe(false));
  click(manage);
  await waitFor(() => expect(view.baseElement.querySelector("[data-package-detail]")).toBeTruthy());
}

function botSwitch(view: View, bot: string): HTMLInputElement {
  return element<HTMLInputElement>(view, `[data-plugin-bot="${bot}"] input[type="checkbox"]`);
}

// Tools are collapsed per server until the reader opens them.
function showTools(view: View) {
  for (const control of view.baseElement.querySelectorAll<HTMLButtonElement>(
    ".package-detail__server-toggle",
  )) {
    if (control.getAttribute("aria-expanded") === "false") click(control);
  }
}

describe("installed package details", () => {
  it("lets a Member read the package and connect a personal credential", async () => {
    space.account.is_admin = false;
    space.account.role = "member";
    const view = renderApp();
    await openDetails(view);

    expect(element(view, "[data-package-name]").textContent).toBe("reports");
    expect(maybeButton(view, "Update")).toBeNull();
    expect(maybeButton(view, "Disable")).toBeNull();
    expect(view.baseElement.textContent).toContain("Sign-in required");
    expect(view.baseElement.querySelector('[data-connection-server="s2"]')).toBeTruthy();

    click(button(view, "Use access token"));
    const token = element<HTMLInputElement>(view, 'input[name="connection_token_s2"]');
    await waitFor(() => expect(document.activeElement).toBe(token));
    expect(
      element<HTMLButtonElement>(view, 'form.plugin-connections__token button[type="submit"]')
        .disabled,
    ).toBe(true);
    type(token, "member-token");
    expect(
      element<HTMLButtonElement>(view, 'form.plugin-connections__token button[type="submit"]')
        .disabled,
    ).toBe(false);
    flush(() => fireEvent.submit(element(view, '[data-connection-server="s2"] form')));
    await waitFor(() => expect(space.asked).toContain("mcp_connect"));
    expect(space.sent.at(-1)).toEqual({ server: "s2", credential: "member-token" });
    await waitFor(() =>
      expect(
        view.baseElement
          .querySelector('[data-connection-server="s2"] [data-connection-state]')
          ?.getAttribute("data-connection-state"),
      ).toBe("connected"),
    );
  });

  it("attaches an Admin's Space token with mcp_add", async () => {
    const view = renderApp();
    await openDetails(view);
    const scopeGroup = element(view, 'fieldset[aria-label="Connection access"]');
    const scopeButtons = Array.from(scopeGroup.querySelectorAll<HTMLButtonElement>("button"));
    expect(scopeButtons[0]?.getAttribute("aria-pressed")).toBe("true");
    expect(scopeButtons[1]?.getAttribute("aria-pressed")).toBe("false");

    click(button(view, "Use access token"));
    const token = element<HTMLInputElement>(view, 'input[name="connection_token_s2"]');
    type(token, "space-token");
    flush(() => fireEvent.submit(element(view, '[data-connection-server="s2"] form')));

    await waitFor(() => expect(space.asked).toContain("mcp_add"));
    expect(space.frames.find((frame) => frame.name === "mcp_add")?.args).toEqual({
      name: "Reports",
      url: "https://mcp.example.com/reports",
      scope: "space",
      credential: "space-token",
    });
    expect(space.asked).not.toContain("mcp_connect");
    expect(token.value).toBe("");
    expect(view.baseElement.innerHTML).not.toContain("space-token");
  });

  it("uses mcp_connect when an Admin chooses a personal token", async () => {
    const view = renderApp();
    await openDetails(view);
    const scopeGroup = element(view, ".plugin-connections__scope fieldset.segmented");
    const personalBtn = Array.from(scopeGroup.querySelectorAll<HTMLButtonElement>("button"))[1];
    flush(() => fireEvent.click(personalBtn as HTMLButtonElement));

    if (view.baseElement.querySelector('input[name="connection_token_s2"]') === null) {
      click(button(view, "Use access token"));
    }
    type(element<HTMLInputElement>(view, 'input[name="connection_token_s2"]'), "admin-token");
    flush(() => fireEvent.submit(element(view, '[data-connection-server="s2"] form')));

    await waitFor(() => expect(space.asked).toContain("mcp_connect"));
    expect(space.frames.find((frame) => frame.name === "mcp_connect")?.args).toEqual({
      server: "s2",
      credential: "admin-token",
    });
  });

  it("defaults a single-member Space Admin to Space access", async () => {
    space.users = [{ id: "u1", display_name: "Ada", role: "owner", authenticator: false }];
    const view = renderApp();
    await openDetails(view);
    const scopeGroup = element(view, 'fieldset[aria-label="Connection access"]');
    const scopeButtons = Array.from(scopeGroup.querySelectorAll<HTMLButtonElement>("button"));
    expect(scopeButtons[0]?.getAttribute("aria-pressed")).toBe("true");

    click(button(view, "Use access token"));
    type(element<HTMLInputElement>(view, 'input[name="connection_token_s2"]'), "solo-token");
    flush(() => fireEvent.submit(element(view, '[data-connection-server="s2"] form')));

    await waitFor(() => expect(space.asked).toContain("mcp_add"));
    expect(space.frames.find((frame) => frame.name === "mcp_add")?.args).toEqual({
      name: "Reports",
      url: "https://mcp.example.com/reports",
      scope: "space",
      credential: "solo-token",
    });
    expect(space.asked).not.toContain("mcp_connect");
  });

  it("keeps an Admin's user-scope server on the personal credential path", async () => {
    space.servers = space.servers.map((server) =>
      server.server === "s2" || server.server === "s3"
        ? { ...server, scope: "user", user: "u1", by: "u1", by_name: "Ada" }
        : server,
    );
    const view = renderApp();
    await openDetails(view);
    expect(view.baseElement.querySelector('fieldset[aria-label="Connection access"]')).toBeNull();

    click(button(view, "Use access token"));
    type(element<HTMLInputElement>(view, 'input[name="connection_token_s2"]'), "user-server-token");
    flush(() => fireEvent.submit(element(view, '[data-connection-server="s2"] form')));

    await waitFor(() => expect(space.asked).toContain("mcp_connect"));
    expect(space.frames.find((frame) => frame.name === "mcp_connect")?.args).toEqual({
      server: "s2",
      credential: "user-server-token",
    });
    expect(space.asked).not.toContain("mcp_add");
  });

  it("lets a Member use their own account on an already connected shared server", async () => {
    space.account.is_admin = false;
    space.account.role = "member";
    space.servers = space.servers.map((server) =>
      server.server === "s2"
        ? { ...server, connected: true, credential: "space", reason: undefined }
        : server,
    );
    vi.spyOn(window, "open").mockReturnValue(null);
    const view = renderApp();
    await openDetails(view);

    expect(view.baseElement.querySelector('[data-connection-server="s2"]')?.textContent).toContain(
      "Connected",
    );
    click(button(view, "Use my account"));
    await waitFor(() => expect(space.asked).toContain("mcp_sign_in_start"));

    await waitFor(() => expect(button(view, "Use access token").disabled).toBe(false));
    click(button(view, "Use access token"));
    type(
      element<HTMLInputElement>(view, 'input[name="connection_token_s2"]'),
      "member-shared-token",
    );
    flush(() => fireEvent.submit(element(view, '[data-connection-server="s2"] form')));
    await waitFor(() => expect(space.asked).toContain("mcp_connect"));
    expect(space.frames.find((frame) => frame.name === "mcp_connect")?.args).toEqual({
      server: "s2",
      credential: "member-shared-token",
    });
  });

  it("refreshes mcp_list on Retry without sending a credential write", async () => {
    space.servers = space.servers.map((server) =>
      server.server === "s2" ? { ...server, connected: false, reason: "unreachable" } : server,
    );
    const view = renderApp();
    await openDetails(view);
    const reads = space.asked.filter((name) => name === "mcp_list").length;

    space.servers = space.servers.map((server) =>
      server.server === "s2" ? { ...server, connected: true, reason: undefined } : server,
    );
    click(button(view, "Try again"));
    await waitFor(() =>
      expect(
        view.baseElement
          .querySelector('[data-connection-server="s2"] [data-connection-state]')
          ?.getAttribute("data-connection-state"),
      ).toBe("connected"),
    );
    expect(space.asked.filter((name) => name === "mcp_list")).toHaveLength(reads + 1);
    expect(space.asked).not.toContain("mcp_connect");
  });

  it("names the affected Bots and credentials before an Admin removes a package", async () => {
    space.chats = [space.chat, space.otherChat];
    space.otherBot.mcps = ["s2"];
    space.removeCleanup = "incomplete: locked file";
    const view = renderApp();
    await openDetails(view);

    click(element(view, "[data-plugins-more]"));
    await waitFor(() => expect(view.baseElement.querySelector('[role="menu"]')).toBeTruthy());
    click(button(view, "Remove from Space"));
    const dialog = await waitFor(() => {
      const found = view.baseElement.querySelector<HTMLElement>('[role="alertdialog"]');
      expect(found).toBeTruthy();
      return found as HTMLElement;
    });
    expect(dialog.textContent).toContain("Remove “reports” from this Space?");
    expect(dialog.textContent).toContain(
      "Every Bot using it loses this plugin, and its saved credentials are cleared.",
    );
    expect(space.asked).not.toContain("plugin_remove");

    click(button(view, "Remove plugin"));
    await waitFor(() => expect(space.asked).toContain("plugin_remove"));
    await waitFor(() => expect(view.baseElement.querySelector("[data-package-detail]")).toBeNull());
    expect(space.packages.some((pkg) => pkg.plugin === "g1")).toBe(false);
    expect(view.baseElement.textContent).toContain("Some files could not be cleaned up");
  });

  it("enables and disables the package from its own more menu", async () => {
    const view = renderApp();
    await openDetails(view);

    click(element(view, "[data-plugins-more]"));
    await waitFor(() => expect(view.baseElement.querySelector('[role="menu"]')).toBeTruthy());
    click(button(view, "Disable"));
    await waitFor(() =>
      expect(space.packages.find((pkg) => pkg.plugin === "g1")?.enabled).toBe(false),
    );
    await waitFor(() =>
      expect(view.baseElement.querySelector("[data-package-detail]")?.textContent).toContain(
        "Disabled",
      ),
    );

    click(element(view, "[data-plugins-more]"));
    await waitFor(() => expect(view.baseElement.querySelector('[role="menu"]')).toBeTruthy());
    click(button(view, "Enable"));
    await waitFor(() =>
      expect(space.packages.find((pkg) => pkg.plugin === "g1")?.enabled).toBe(true),
    );
    await waitFor(() =>
      expect(view.baseElement.querySelector("[data-package-detail]")?.textContent).not.toContain(
        "Disabled",
      ),
    );
  });

  it("turns every server and Skill on for a Bot with one package-level switch", async () => {
    space.chats = [space.chat, space.otherChat];
    space.servers = space.servers.map((server) =>
      server.server === "s2"
        ? { ...server, connected: true, credential: "space", reason: undefined }
        : server,
    );
    const view = renderApp();
    await openDetails(view);
    await waitFor(() => expect(view.baseElement.querySelector("[data-bots-summary]")).toBeTruthy());
    click(element(view, "[data-bots-summary]"));
    await waitFor(() => expect(view.baseElement.querySelector("[data-bot-access]")).toBeTruthy());
    await waitFor(() => expect(botSwitch(view, "b1").disabled).toBe(false));

    // The package-level control is the client's shared monochrome switch.
    expect(element(view, '[data-plugin-bot="b1"] .switch')).toBeTruthy();
    expect(botSwitch(view, "b1").getAttribute("role")).toBe("switch");
    expect(botSwitch(view, "b1").checked).toBe(false);
    click(botSwitch(view, "b1"));
    await waitFor(() => expect(space.asked).toContain("bot_mcp_enable"));
    expect(space.bot.mcps).toEqual(expect.arrayContaining(["s2", "s3"]));
    expect(space.bot.skills).toContain("k1");
    await waitFor(() => expect(botSwitch(view, "b1").checked).toBe(true));

    await waitFor(() => expect(botSwitch(view, "b2").disabled).toBe(false));
    click(botSwitch(view, "b2"));
    await waitFor(() => expect(space.otherBot.mcps).toEqual(expect.arrayContaining(["s2", "s3"])));
    expect(space.otherBot.skills).toContain("k1");
    expect(element(view, '[data-plugin-bot="b1"]').textContent).not.toContain("Enabled");
  });

  it("keeps machine facts in collapsed technical details", async () => {
    const view = renderApp();
    await openDetails(view);

    const details = element<HTMLDetailsElement>(view, "[data-technical-details]");
    expect(details.open).toBe(false);
    expect(details.textContent).toContain("Content digest");
    expect(view.baseElement.querySelector("[data-preview-safety]")).toBeNull();
    click(element(view, "[data-technical-details] summary"));
    expect(details.open).toBe(true);
    expect(details.textContent).toContain("Content digest");
    expect(details.textContent).toContain("https://github.com/example/reports");
  });

  it("loads tools and Skill contents only for the open package", async () => {
    space.servers = space.servers.map((server) =>
      server.server === "s2" ? { ...server, connected: true, reason: undefined } : server,
    );
    space.mcpTools.s2 = [{ name: "build_report", description: "Build a report." }];
    const view = renderApp();
    await openDetails(view);
    showTools(view);

    await waitFor(() =>
      expect(view.baseElement.querySelector('[data-group="tools"]')?.textContent).toContain(
        "build_report",
      ),
    );
    expect(view.baseElement.querySelector('[data-group="tools"]')?.textContent).toContain(
      "Build a report.",
    );
    await waitFor(() =>
      expect(view.baseElement.querySelector('[data-group="skills"]')?.textContent).toContain(
        "schema.json",
      ),
    );
    expect(view.baseElement.querySelector('[data-group="skills"]')?.textContent).toContain(
      "template.md",
    );
    expect(view.baseElement.querySelector('[data-group="skills"]')?.textContent).toContain(
      "report.py",
    );
    expect(maybeButton(view, "Edit Skill")).toBeNull();
    expect(space.frames.filter((frame) => frame.name === "mcp_tools")).toEqual([
      { name: "mcp_tools", args: { server: "s2" } },
      { name: "mcp_tools", args: { server: "s3" } },
    ]);
    expect(space.timeouts.mcp_tools).toBe(15_000);
    expect(space.frames).toContainEqual({ name: "skill_detail", args: { skill: "k1" } });
  });

  it("keeps an unreachable server's tools behind the connection prompt", async () => {
    space.servers = space.servers.map((server) =>
      server.server === "s2" ? { ...server, connected: false, reason: "unreachable" } : server,
    );
    const view = renderApp();
    await openDetails(view);

    await waitFor(() =>
      expect(view.baseElement.querySelector('[data-tool-server="s2"]')?.textContent).toContain(
        "This server cannot be reached. Check the address and try again.",
      ),
    );
    expect(view.baseElement.textContent).toContain("Connection failed");
  });

  it("rereads tools when details reopen after the server recovers", async () => {
    space.mcpTools.s2 = [{ name: "recovered_report", description: "Build a recovered report." }];
    const view = renderApp();
    await openDetails(view);
    await waitFor(() =>
      expect(view.baseElement.querySelector('[data-tool-server="s2"]')?.textContent).toContain(
        "Sign in to view this server's tools.",
      ),
    );
    const reads = space.frames.filter(
      (frame) => frame.name === "mcp_tools" && (frame.args as { server?: string })?.server === "s2",
    ).length;

    space.servers = space.servers.map((server) =>
      server.server === "s2" ? { ...server, connected: true, reason: undefined } : server,
    );
    click(element(view, "[data-plugins-back]"));
    await waitFor(() => expect(view.baseElement.querySelector("[data-package-detail]")).toBeNull());
    expect(element(view, ".library__head h1").textContent).toBe("Plugins");
    expect(view.baseElement.querySelector('[data-plugins-tab="added"]')).toBeTruthy();
    const manage = element<HTMLButtonElement>(view, '[data-package="g1"] .plugin-row__action');
    await waitFor(() => expect(document.activeElement).toBe(manage));
    click(manage);
    await waitFor(() =>
      expect(
        view.baseElement.querySelector('[data-tool-server="s2"] .package-detail__server-toggle'),
      ).toBeTruthy(),
    );
    showTools(view);

    await waitFor(() =>
      expect(view.baseElement.querySelector('[data-tool-server="s2"]')?.textContent).toContain(
        "recovered_report",
      ),
    );
    expect(
      space.frames.filter(
        (frame) =>
          frame.name === "mcp_tools" && (frame.args as { server?: string })?.server === "s2",
      ).length,
    ).toBeGreaterThan(reads);
  });

  it("loads one omitted script from a truncated Skill detail", async () => {
    const base = space.skills[0];
    if (!base) throw new Error("the fake Space has no package Skill");
    space.skills = [
      {
        ...base,
        scripts: Array.from({ length: 20 }, (_, index) => ({
          name: `script-${index + 1}.py`,
          sha256: `sha256:script-${index + 1}`,
        })),
      },
    ];
    const view = renderApp();
    await openDetails(view);

    await waitFor(() =>
      expect(view.baseElement.querySelector('[data-group="skills"]')?.textContent).toContain(
        "Some script contents are not loaded.",
      ),
    );
    const row = element(view, '[data-package-skill-detail="k1"] [data-script-name="script-20.py"]');
    const load = [...row.querySelectorAll("button")].find(
      (known) => known.textContent?.trim() === "Load",
    );
    if (!load) throw new Error("no Load button for the omitted script");
    click(load);

    await waitFor(() => expect(row.querySelector("pre")?.textContent).toContain("print("));
    expect(space.frames).toContainEqual({
      name: "skill_detail",
      args: { skill: "k1", script: "script-20.py" },
    });
    expect(document.activeElement).toBe(row.querySelector("pre"));
  });

  it("shows tool and Skill read failures and lets the reader retry", async () => {
    space.refuse.mcp_tools = "The tool list is too large.";
    space.refuse.skill_detail = "The Skill is too large.";
    const view = renderApp();
    await openDetails(view);

    await waitFor(() =>
      expect(view.baseElement.querySelector('[data-tool-server="s3"]')?.textContent).toContain(
        "The tool list is too large.",
      ),
    );
    await waitFor(() =>
      expect(
        view.baseElement.querySelector('[data-package-skill-detail="k1"]')?.textContent,
      ).toContain("The Skill is too large."),
    );

    delete space.refuse.mcp_tools;
    delete space.refuse.skill_detail;
    const toolRetry = [
      ...view.baseElement.querySelectorAll<HTMLButtonElement>('[data-tool-server="s3"] button'),
    ].find((known) => known.textContent?.trim() === "Try again");
    if (!toolRetry) throw new Error("no tool retry button");
    click(toolRetry);
    await waitFor(() =>
      expect(
        view.baseElement.querySelector('[data-tool-server="s3"] .package-detail__server-toggle'),
      ).toBeTruthy(),
    );
    showTools(view);
    await waitFor(() =>
      expect(view.baseElement.querySelector('[data-tool-server="s3"]')?.textContent).toContain(
        "write_report",
      ),
    );

    const skillRetry = [
      ...view.baseElement.querySelectorAll<HTMLButtonElement>(
        '[data-package-skill-detail="k1"] button',
      ),
    ].find((known) => known.textContent?.trim() === "Try again");
    if (!skillRetry) throw new Error("no Skill retry button");
    click(skillRetry);
    await waitFor(() =>
      expect(
        view.baseElement.querySelector('[data-package-skill-detail="k1"]')?.textContent,
      ).toContain("report.py"),
    );
  });

  it("rereads open tools and Skill contents after record events", async () => {
    const view = renderApp();
    await openDetails(view);
    showTools(view);
    await waitFor(() =>
      expect(view.baseElement.querySelector('[data-tool-server="s3"]')?.textContent).toContain(
        "write_report",
      ),
    );
    const toolReads = space.frames.filter((frame) => frame.name === "mcp_tools").length;
    const skillReads = space.frames.filter((frame) => frame.name === "skill_detail").length;

    space.mcpTools.s3 = [{ name: "archive_report", description: "Archive a report." }];
    space.skills = space.skills.map((skill) =>
      skill.id === "k1" ? { ...skill, body: "Updated report instructions." } : skill,
    );
    record("neha.mcp.server.updated", { server: "s3" });
    record("neha.skill.updated", { skill: "k1" });

    await waitFor(() =>
      expect(view.baseElement.querySelector('[data-tool-server="s3"]')?.textContent).toContain(
        "archive_report",
      ),
    );
    await waitFor(() =>
      expect(view.baseElement.querySelector('[data-group="skills"]')?.textContent).toContain(
        "Updated report instructions.",
      ),
    );
    expect(space.frames.filter((frame) => frame.name === "mcp_tools").length).toBeGreaterThan(
      toolReads,
    );
    expect(space.frames.filter((frame) => frame.name === "skill_detail").length).toBeGreaterThan(
      skillReads,
    );
  });

  it("updates the open package and rereads its detail", async () => {
    space.servers = space.servers.map((server) =>
      server.server === "s2"
        ? { ...server, connected: true, credential: "space", reason: undefined }
        : server,
    );
    space.bot.mcps = ["s2"];
    space.bot.skills = ["k1"];
    const view = renderApp();
    await openDetails(view);
    const start = space.frames.length;

    click(button(view, "Update"));
    await waitFor(() =>
      expect(view.baseElement.querySelector("[data-package-detail]")?.textContent).toContain(
        "1.3.0",
      ),
    );
    const names = space.frames.slice(start).map((frame) => frame.name);
    expect(names.indexOf("plugin_preview_index")).toBeLessThan(
      names.indexOf("plugin_install_index"),
    );
    expect(names.indexOf("plugin_install_index")).toBeLessThan(names.lastIndexOf("plugin_detail"));
    expect(space.packages.find((pkg) => pkg.plugin === "g1")?.version).toBe("1.3.0");
    expect(space.servers.find((server) => server.server === "s2")).toMatchObject({
      connected: true,
      credential: "space",
    });
    expect(space.bot.mcps).toContain("s2");
    expect(space.bot.skills).toContain("k1");
  });

  it("rejects an index update whose manifest is not newer than the installed version", async () => {
    space.indexPreviews["https://index.example.com reports"] = indexPreview(
      indexEntry({ name: "reports", version: "1.3.0" }),
      { version: "1.1.0" },
    );
    const view = renderApp();
    await openDetails(view);

    click(button(view, "Update"));
    await waitFor(() =>
      expect(view.baseElement.textContent).toContain(
        "The index does not declare a newer plugin version.",
      ),
    );
    expect(space.asked).not.toContain("plugin_install_index");
    expect(view.baseElement.querySelector("[data-package-detail]")?.textContent).toContain("1.2.0");
  });

  it("updates an installed built-in package when only its content digest changed", async () => {
    const oldDigest = `sha256:${"1".repeat(64)}`;
    const preview = indexPreview(indexEntry({ index: 0, name: "coding", version: "1.0.0" }), {
      source: "builtin://official",
      version: "1.0.0",
      author: "Neha",
      servers: [],
      skills: [{ skill: null, name: "coding", description: "Coding skill." }],
      skipped: [],
    });
    space.browse = browseView(
      [indexState({ url: "builtin://official" })],
      [
        indexEntry({
          index: 0,
          name: "coding",
          version: "1.0.0",
          installed: true,
          installed_version: "1.0.0",
          update_available: true,
        }),
      ],
    );
    space.indexPreviews["builtin://official coding"] = preview;
    space.packages = [
      ...space.packages,
      {
        plugin: "g2",
        name: "coding",
        version: "1.0.0",
        commit: null,
        digest: oldDigest,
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
        description: "Coding skill.",
        body: "",
        scripts: [],
        references: [],
        assets: [],
        library: "space",
        bot: null,
        plugin: "g2",
      },
    ];
    space.packageOrigins.g2 = "builtin://official";
    const view = renderApp();
    await openDetails(view, "g2");

    click(button(view, "Update"));
    await waitFor(() =>
      expect(space.packages.find((pkg) => pkg.plugin === "g2")?.digest).toBe(preview.digest),
    );
    expect(space.frames.find((frame) => frame.name === "plugin_install_index")?.args).toEqual({
      index: "builtin://official",
      name: "coding",
      expected_digest: preview.digest,
      expected_source: "builtin://official",
      expected_installed_digest: oldDigest,
    });
    await waitFor(() => expect(maybeButton(view, "Update")).toBeNull());
    expect(view.baseElement.querySelector("[data-package-installed]")).toBeTruthy();
  });

  it("still rejects an external index update that offers the installed version", async () => {
    space.indexPreviews["https://index.example.com reports"] = indexPreview(
      indexEntry({ name: "reports", version: "1.3.0" }),
      { version: "1.2.0" },
    );
    const view = renderApp();
    await openDetails(view);

    click(button(view, "Update"));
    await waitFor(() =>
      expect(view.baseElement.textContent).toContain(
        "The index does not declare a newer plugin version.",
      ),
    );
    expect(space.asked).not.toContain("plugin_install_index");
  });

  it("gives a changed server URL a new id and clears its credential and Bot binding", async () => {
    const preview = indexPreview(indexEntry({ name: "reports", version: "1.3.0" }));
    space.indexPreviews["https://index.example.com reports"] = {
      ...preview,
      servers: preview.servers.map((server) =>
        server.name === "Reports"
          ? { ...server, url: "https://mcp.example.com/new-reports" }
          : server,
      ),
    };
    space.servers = space.servers.map((server) =>
      server.server === "s2"
        ? { ...server, connected: true, credential: "space", reason: undefined }
        : server,
    );
    space.bot.mcps = ["s2"];
    const view = renderApp();
    await openDetails(view);

    click(button(view, "Update"));
    await waitFor(() =>
      expect(view.baseElement.querySelector("[data-package-detail]")?.textContent).toContain(
        "1.3.0",
      ),
    );
    const installed = space.packages.find((pkg) => pkg.plugin === "g1");
    const reports = installed?.servers.find((server) => server.name === "Reports");
    expect(reports?.server).not.toBe("s2");
    expect(space.servers.find((server) => server.server === reports?.server)?.credential).toBe(
      "none",
    );
    expect(space.bot.mcps).not.toContain("s2");
  });

  it("keeps the server id and credential when only its headers change", async () => {
    const preview = indexPreview(indexEntry({ name: "reports", version: "1.3.0" }));
    space.indexPreviews["https://index.example.com reports"] = {
      ...preview,
      servers: preview.servers.map(
        (server) =>
          ({
            ...server,
            headers: { "X-Test": "changed" },
          }) as (typeof preview.servers)[number],
      ),
    };
    space.servers = space.servers.map((server) =>
      server.server === "s2"
        ? { ...server, connected: true, credential: "space", reason: undefined }
        : server,
    );
    space.bot.mcps = ["s2"];
    const view = renderApp();
    await openDetails(view);

    click(button(view, "Update"));
    await waitFor(() =>
      expect(view.baseElement.querySelector("[data-package-detail]")?.textContent).toContain(
        "1.3.0",
      ),
    );
    expect(space.packages.find((pkg) => pkg.plugin === "g1")?.servers[0]?.server).toBe("s2");
    expect(space.servers.find((server) => server.server === "s2")?.credential).toBe("space");
    expect(space.bot.mcps).toContain("s2");
  });

  it("rejects a cross-source update and keeps the version, credential, and Bot binding", async () => {
    space.packageOrigins.g1 = "https://other.example.com";
    space.packages = space.packages.map((pkg) =>
      pkg.plugin === "g1" ? { ...pkg, enabled: false } : pkg,
    );
    space.servers = space.servers.map((server) =>
      server.server === "s2"
        ? { ...server, connected: true, credential: "space", reason: undefined }
        : server,
    );
    space.bot.mcps = ["s2"];
    const view = renderApp();
    await openDetails(view);
    const release = space.holdCommand("plugin_install_index");

    try {
      click(button(view, "Update"));
      await waitFor(() => expect(space.holds.plugin_install_index?.length ?? 0).toBe(0));
      release();
      await waitFor(() =>
        expect(view.baseElement.textContent).toContain(
          "The installed plugin changed before the update could finish.",
        ),
      );
      const installed = space.packages.find((pkg) => pkg.plugin === "g1");
      expect(installed?.version).toBe("1.2.0");
      expect(installed?.enabled).toBe(false);
      expect(installed?.servers[0]?.server).toBe("s2");
      expect(space.servers.find((server) => server.server === "s2")).toMatchObject({
        connected: true,
        credential: "space",
      });
      expect(space.bot.mcps).toContain("s2");
      expect(button(view, "Update")).toBeTruthy();
    } finally {
      release();
    }
  });

  it("keeps the current package page and shows an update refusal", async () => {
    space.refuse.plugin_install_index = "update refused";
    const view = renderApp();
    await openDetails(view);

    click(button(view, "Update"));
    await waitFor(() => expect(view.baseElement.textContent).toContain("update refused"));
    expect(view.baseElement.querySelector("[data-package-detail]")?.textContent).toContain("1.2.0");
    expect(button(view, "Update")).toBeTruthy();
  });

  it("runs only one update while its first detail read is in flight", async () => {
    const view = renderApp();
    await openDetails(view);
    const release = space.holdCommand("plugin_detail");
    try {
      const update = button(view, "Update");
      fireEvent.click(update);
      fireEvent.click(update);
      await waitFor(() => expect(space.holds.plugin_detail?.length ?? 0).toBe(0));
      expect(space.frames.filter((frame) => frame.name === "plugin_install_index")).toHaveLength(1);
      expect(element(view, "[data-package-detail]").getAttribute("aria-busy")).toBe("true");

      release();
      await waitFor(() =>
        expect(view.baseElement.querySelector("[data-package-detail]")?.textContent).toContain(
          "1.3.0",
        ),
      );
      expect(space.frames.filter((frame) => frame.name === "plugin_install_index")).toHaveLength(1);
    } finally {
      release();
    }
  });
});

// The OAuth client an HTTP server signs in with is an Admin's business: the
// one-button sign-in stays unchanged, and the settings only unfold on request.
describe("OAuth client settings", () => {
  afterEach(() => {
    Reflect.deleteProperty(navigator, "clipboard");
  });

  function clipboard(writeText: ReturnType<typeof vi.fn>) {
    Object.defineProperty(navigator, "clipboard", {
      configurable: true,
      value: { writeText },
    });
  }

  async function openOAuth(view: View, server = "s2"): Promise<HTMLElement> {
    const toggle = element<HTMLElement>(view, `[data-oauth-toggle="${server}"]`);
    expect(toggle.getAttribute("aria-expanded")).toBe("false");
    click(toggle);
    await waitFor(() => expect(space.asked).toContain("mcp_oauth_info"));
    const panel = element<HTMLElement>(view, `[data-oauth-settings="${server}"]`);
    await waitFor(() => expect(panel.textContent).not.toContain("Reading the OAuth settings"));
    return panel;
  }

  it("lets an Admin save and clear a client without keeping the secret", async () => {
    const view = renderApp();
    await openDetails(view);

    // The row still offers the one-button sign-in; only the settings fold away.
    expect(button(view, "Sign in")).toBeTruthy();
    expect(view.baseElement.querySelector('[data-oauth-toggle="s3"]')).toBeNull();

    const panel = await openOAuth(view);
    expect(panel.textContent).toContain(
      "Browser sign-in needs an OAuth client configured here, or connect directly with Use access token and a personal access token.",
    );
    expect(panel.textContent).toContain("No OAuth client is configured yet.");
    expect(panel.textContent).toContain(oauthRedirectUri());

    const secret = element<HTMLInputElement>(view, 'input[name="oauth_client_secret_s2"]');
    type(element<HTMLInputElement>(view, 'input[name="oauth_client_id_s2"]'), "client-123");
    type(secret, "client-secret-xyz");
    type(element<HTMLInputElement>(view, 'input[name="oauth_client_scopes_s2"]'), "read write");
    expect(secret.type).toBe("password");
    expect(secret.getAttribute("autocomplete")).toBe("off");

    flush(() => fireEvent.submit(element(view, '[data-form="oauth-client-s2"]')));
    await waitFor(() => expect(space.asked).toContain("mcp_oauth_client_set"));
    expect(space.frames.find((frame) => frame.name === "mcp_oauth_client_set")?.args).toEqual({
      server: "s2",
      client_id: "client-123",
      client_secret: "client-secret-xyz",
      scopes: "read write",
      auth_method: "client_secret_basic",
      send_resource: true,
    });
    // The secret leaves the field before the answer arrives and no later read
    // can show it again.
    await waitFor(() => expect(secret.value).toBe(""));
    expect(view.baseElement.innerHTML).not.toContain("client-secret-xyz");

    // The write refreshes mcp_list, and the refreshed page closes the panel;
    // reopening reads the saved public metadata and drops the hint.
    await waitFor(() =>
      expect(space.servers.find((server) => server.server === "s2")?.oauth_client).toMatchObject({
        client_id: "client-123",
        has_secret: true,
        scopes: "read write",
        source: "space",
      }),
    );
    await waitFor(() =>
      expect(
        view.baseElement.querySelector(".plugin-connections__oauth-facts")?.textContent,
      ).toContain("client-123"),
    );
    const saved = element(view, '[data-oauth-settings="s2"]');
    expect(saved.textContent).toContain("This Space");
    expect(saved.textContent).toContain("Saved");
    expect(saved.textContent).not.toContain("Browser sign-in needs an OAuth client");
    // Once OAuth client configuration makes browser sign-in ready, Sign in reappears.
    await waitFor(() => expect(maybeButton(view, "Sign in")).toBeTruthy());

    // Clearing takes two presses, then the server is unconfigured again and
    // the hint returns.
    await waitFor(() => expect(button(view, "Clear client").disabled).toBe(false));
    click(button(view, "Clear client"));
    expect(space.asked).not.toContain("mcp_oauth_client_clear");
    await waitFor(() => expect(button(view, "Clear client").disabled).toBe(false));
    click(button(view, "Clear client"));
    await waitFor(() => expect(space.asked).toContain("mcp_oauth_client_clear"));
    expect(space.frames.find((frame) => frame.name === "mcp_oauth_client_clear")?.args).toEqual({
      server: "s2",
    });
    await waitFor(() =>
      expect(space.servers.find((server) => server.server === "s2")?.oauth_client).toBeUndefined(),
    );
    await waitFor(() =>
      expect(element(view, '[data-oauth-settings="s2"]').textContent).toContain(
        "No OAuth client is configured yet.",
      ),
    );
    const cleared = element(view, '[data-oauth-settings="s2"]');
    expect(cleared.textContent).toContain("Browser sign-in needs an OAuth client");
    // Once the OAuth client is cleared and sign-in requires a client again,
    // Sign in stays hidden and the Access Token form is ready.
    expect(maybeButton(view, "Sign in")).toBeNull();
    expect(view.baseElement.querySelector('input[name="connection_token_s2"]')).toBeTruthy();
  });

  it("hides the settings from a Member and keeps the sign-in button", async () => {
    space.account.is_admin = false;
    space.account.role = "member";
    const view = renderApp();
    await openDetails(view);

    expect(view.baseElement.querySelector("[data-oauth-toggle]")).toBeNull();
    expect(view.baseElement.querySelector("[data-oauth-settings]")).toBeNull();
    expect(button(view, "Sign in")).toBeTruthy();
    await waitFor(() =>
      expect(view.baseElement.querySelector("[data-token-preferred]")).toBeTruthy(),
    );
    expect(view.baseElement.textContent).toContain("ask a Space Admin to configure OAuth");
  });

  it("copies the redirect URI and announces it", async () => {
    const writeText = vi.fn().mockResolvedValue(undefined);
    clipboard(writeText);
    const view = renderApp();
    await openDetails(view);
    await openOAuth(view);
    await waitFor(() =>
      expect(element(view, '[data-oauth-settings="s2"]').textContent).toContain(oauthRedirectUri()),
    );

    const copy = element<HTMLButtonElement>(view, 'button[aria-label="Copy redirect URI"]');
    click(copy);
    await waitFor(() => expect(writeText).toHaveBeenCalledWith(oauthRedirectUri()));
    await waitFor(() =>
      expect(element(view, '[data-oauth-settings="s2"]').textContent).toContain(
        "Redirect URI copied",
      ),
    );
  });

  it("shows a fixed fallback while the client form keeps working", async () => {
    space.refuse.mcp_oauth_info = "OAuth discovery is unavailable";
    const view = renderApp();
    await openDetails(view);
    click(element<HTMLElement>(view, '[data-oauth-toggle="s2"]'));
    await waitFor(() =>
      expect(element(view, '[data-oauth-settings="s2"]').textContent).toContain(
        "The OAuth settings for this server could not be read.",
      ),
    );
    // The page banner carries the Space's reason; the form does not wait on
    // the failed read.
    expect(view.baseElement.textContent).toContain("OAuth discovery is unavailable");

    type(element<HTMLInputElement>(view, 'input[name="oauth_client_id_s2"]'), "manual-client");
    click(button(view, "No secret"));
    flush(() => fireEvent.submit(element(view, '[data-form="oauth-client-s2"]')));
    await waitFor(() => expect(space.asked).toContain("mcp_oauth_client_set"));
    expect(space.frames.find((frame) => frame.name === "mcp_oauth_client_set")?.args).toEqual({
      server: "s2",
      client_id: "manual-client",
      client_secret: null,
      scopes: null,
      auth_method: "none",
      send_resource: true,
    });
  });

  it("shows a deployment client as context for the Space", async () => {
    const client: NonNullable<(typeof space.servers)[number]["oauth_client"]> = {
      client_id: "deployed-client",
      has_secret: true,
      auth_method: "client_secret_basic",
      send_resource: true,
      source: "deployment",
    };
    space.servers = space.servers.map((server) =>
      server.server === "s2" ? { ...server, oauth_client: client } : server,
    );
    const view = renderApp();
    await openDetails(view);
    const panel = await openOAuth(view);

    expect(panel.textContent).toContain("deployed-client");
    expect(panel.textContent).toContain("The deployment");
    expect(panel.textContent).toContain("The deployment provides this client.");
    expect(maybeButton(view, "Clear client")).toBeNull();
    expect(button(view, "Sign in")).toBeTruthy();
  });
});
