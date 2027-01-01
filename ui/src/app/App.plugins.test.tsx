// The unified Added tab and Manual add panel: custom MCP servers and Skills
// keep their own creation and management paths beside installed packages.
import { fireEvent, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { describe, expect, it, vi } from "vitest";

import { bindUrl, indexPreview, space, urlPluginPreview } from "@/test/fakeSpace";
import {
  button,
  element,
  maybeButton,
  openBotPanel,
  openBotTab,
  openChat,
  openPlugins,
  renderApp,
  rosterRow,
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

function type(input: HTMLInputElement | HTMLTextAreaElement, value: string) {
  flush(() => fireEvent.input(input, { target: { value } }));
}

function typeCharacters(input: HTMLInputElement | HTMLTextAreaElement, value: string) {
  input.focus();
  let current = "";
  for (const character of value) {
    current += character;
    flush(() => fireEvent.input(input, { target: { value: current } }));
    expect(document.activeElement).toBe(input);
    expect(input.value).toBe(current);
  }
}

async function openAdded(view: View) {
  await openPlugins(view);
  click(element(view, '[data-plugins-tab-button="added"]'));
  await waitFor(() =>
    expect(view.baseElement.querySelector('[data-plugins-tab="added"]')).toBeTruthy(),
  );
}

async function openManual(view: View) {
  await openPlugins(view);
  click(element(view, "[data-plugins-more]"));
  await waitFor(() => expect(view.baseElement.querySelector('[role="menu"]')).toBeTruthy());
  click(button(view, "Manual add"));
  await waitFor(() => expect(view.baseElement.querySelector("[data-manual-add]")).toBeTruthy());
  // Manual add is one scrollable page body, and the head names the surface.
  expect(element(view, "[data-manual-add]").closest(".library-scroll")).toBeTruthy();
  expect(element(view, ".settings__heading").textContent).toBe("Manual add");
  // A nested surface owns the page: the list's tabs and More menu step away.
  expect(view.baseElement.querySelector("[data-plugins-tab-button]")).toBeNull();
  expect(view.baseElement.querySelector("[data-plugins-more]")).toBeNull();
}

describe("Plugins Added and Manual add", () => {
  it("lists packages and custom capabilities only when they exist", async () => {
    space.skills = [
      ...space.skills,
      {
        id: "k2",
        name: "Private notes",
        description: "Keeps notes for its own Bot.",
        body: "Write the notes.",
        scripts: [],
        library: "bot",
        bot: "b1",
        plugin: null,
      },
    ];
    const view = renderApp();
    await openAdded(view);

    await waitFor(() => expect(element(view, '[data-package="g1"]')).toBeTruthy());
    expect(element(view, '[data-package="g1"]').textContent).toContain("Sign-in required");
    expect(element(view, '[data-package="g1"]').textContent).toContain("1 Bot");
    expect(element(view, '[data-server="s1"]').textContent).toContain("Connected");
    expect(element(view, '[data-skill="k2"]').textContent).toContain("Private notes");
    expect(space.asked).not.toContain("mcp_tools");
    expect(space.asked).not.toContain("skill_detail");

    click(element(view, '[data-server="s1"] .plugin-row__action'));
    await waitFor(() =>
      expect(view.baseElement.querySelector("[data-manage-server]")).toBeTruthy(),
    );
    expect(view.baseElement.querySelector("[data-manage-server]")?.textContent).toContain(
      "Connected by",
    );
  });

  it("previews and adds a Member's own MCP server, expands it, and auto-enables for a sole Bot", async () => {
    space.account.is_admin = false;
    space.account.role = "member";
    space.users = [{ id: "u1", display_name: "Ada", role: "member", authenticator: false }];
    const view = renderApp();
    await openPlugins(view);
    // The explicit header add button opens Manual add directly without entering More.
    click(element(view, "[data-plugins-add]"));
    await waitFor(() => expect(view.baseElement.querySelector("[data-manual-add]")).toBeTruthy());

    expect(view.baseElement.textContent).not.toContain("From a repository or URL");
    expect(view.baseElement.querySelector('fieldset[aria-label="Connection access"]')).toBeNull();
    type(
      element<HTMLInputElement>(
        view,
        'form[data-form="mcp-personal-preview"] input[name="server_url"]',
      ),
      "https://mcp.example.com/docs",
    );
    type(
      element<HTMLInputElement>(
        view,
        'form[data-form="mcp-personal-preview"] input[name="server_name"]',
      ),
      "Docs",
    );
    flush(() => fireEvent.submit(element(view, 'form[data-form="mcp-personal-preview"]')));

    await waitFor(() =>
      expect(view.baseElement.querySelector("[data-personal-mcp-preview]")).toBeTruthy(),
    );
    expect(space.asked).toContain("mcp_preview_url");

    const token = element<HTMLInputElement>(view, 'input[name="server_token"]');
    type(token, "member-secret");
    flush(() => fireEvent.submit(element(view, 'form[data-form="mcp-add"]')));

    await waitFor(() => expect(space.asked).toContain("mcp_add"));
    expect(space.sent.at(-1)).toEqual({
      name: "Docs",
      url: "https://mcp.example.com/docs",
      scope: "user",
      credential: "member-secret",
    });
    expect(token.value).toBe("");
    expect(view.baseElement.innerHTML).not.toContain("member-secret");
    // Lands on Added with the new personal server expanded and auto-enabled for the sole Bot.
    await waitFor(() =>
      expect(view.baseElement.querySelector("[data-manage-server]")).toBeTruthy(),
    );
    await waitFor(() => expect(space.asked).toContain("bot_mcp_enable"));
  });

  it("creates a custom Skill in the Member's Bot library", async () => {
    space.account.is_admin = false;
    space.account.role = "member";
    space.users = space.users.map((user) =>
      user.id === space.account.id ? { ...user, role: "member" } : user,
    );
    const view = renderApp();
    await openManual(view);
    click(button(view, "Custom Skills"));

    typeCharacters(element<HTMLInputElement>(view, 'input[name="skill_name"]'), "daily-notes");
    type(element<HTMLInputElement>(view, 'input[name="skill_description"]'), "Keeps a daily note.");
    type(element<HTMLTextAreaElement>(view, 'textarea[name="skill_body"]'), "Write one note.");
    click(button(view, "Add a script"));
    typeCharacters(element<HTMLInputElement>(view, 'input[name="script_name_0"]'), "daily.py");
    typeCharacters(
      element<HTMLTextAreaElement>(view, 'textarea[name="script_content_0"]'),
      'print("daily")',
    );
    flush(() => fireEvent.submit(element(view, 'form[data-form="skill-add"]')));

    await waitFor(() => expect(space.asked).toContain("skill_add"));
    const added = space.sent.at(-1) as {
      library: string;
      bot: string;
      document: string;
      scripts: { name: string; content: string }[];
    };
    expect(added.library).toBe("bot");
    expect(added.bot).toBe("b1");
    expect(added.document).toContain("daily-notes");
    expect(added.document).toContain("Write one note.");
    expect(added.scripts).toEqual([{ name: "daily.py", content: 'print("daily")' }]);
    await waitFor(() => expect(view.baseElement.querySelector("[data-manual-add]")).toBeNull());
    expect(element(view, ".settings__heading").textContent).toBe("Plugins");
    expect(view.baseElement.querySelector('[data-plugins-tab="added"]')).toBeTruthy();
  });

  it("edits a custom Skill while keeping its Bot switches and script modes", async () => {
    space.skills = [
      ...space.skills,
      {
        id: "k2",
        name: "Private notes",
        description: "Keeps notes for its own Bot.",
        body: "Write the notes.",
        scripts: [{ name: "notes.py", sha256: "sha256:notes" }],
        references: [{ name: "notes.md", sha256: "sha256:notes-reference" }],
        assets: [],
        library: "bot",
        bot: "b1",
        plugin: null,
      },
    ];
    space.bot.skills = ["k1", "k2"];
    const view = renderApp();
    await openAdded(view);
    click(element(view, '[data-skill="k2"] .plugin-row__action'));
    const edit = button(view, "Edit Skill");
    click(edit);
    await waitFor(() =>
      expect(view.baseElement.querySelector('input[name="skill_edit_description"]')).toBeTruthy(),
    );
    expect(document.activeElement).toBe(element(view, 'input[name="skill_edit_description"]'));
    expect(space.frames).toContainEqual({ name: "skill_detail", args: { skill: "k2" } });

    type(
      element<HTMLInputElement>(view, 'input[name="skill_edit_description"]'),
      "Keeps daily notes.",
    );
    type(
      element<HTMLTextAreaElement>(view, 'textarea[name="skill_edit_body"]'),
      "Write one daily note.",
    );
    flush(() => fireEvent.submit(element(view, '[data-form="skill-edit"]')));
    await waitFor(() => expect(space.asked).toContain("skill_update"));
    expect(space.frames.find((frame) => frame.name === "skill_update")?.args).toEqual({
      skill: "k2",
      description: "Keeps daily notes.",
      body: "Write one daily note.",
    });
    await waitFor(() =>
      expect(view.baseElement.querySelector('[data-form="skill-edit"]')).toBeNull(),
    );
    await waitFor(() => expect(document.activeElement).toBe(edit));
    expect(element<HTMLInputElement>(view, '[data-plugin-bot="b1"] input').checked).toBe(true);

    const detailReads = space.frames.filter((frame) => frame.name === "skill_detail").length;
    click(button(view, "Edit Skill"));
    await waitFor(() =>
      expect(view.baseElement.querySelector('input[name="skill_edit_description"]')).toBeTruthy(),
    );
    click(button(view, "Edit scripts"));
    expect(button(view, "Edit scripts").getAttribute("aria-pressed")).toBe("true");
    type(element<HTMLInputElement>(view, 'input[name="skill_edit_script_name_0"]'), "daily.py");
    const content = element<HTMLTextAreaElement>(
      view,
      'textarea[name="skill_edit_script_content_0"]',
    );
    content.focus();
    let value = "";
    for (const character of 'print("daily")') {
      value += character;
      flush(() => fireEvent.input(content, { target: { value } }));
      expect(document.activeElement).toBe(content);
      expect(content.value).toBe(value);
    }
    flush(() => fireEvent.submit(element(view, '[data-form="skill-edit"]')));
    await waitFor(() =>
      expect(space.frames.filter((frame) => frame.name === "skill_update").at(-1)?.args).toEqual({
        skill: "k2",
        description: "Keeps daily notes.",
        body: "Write one daily note.",
        scripts: [{ name: "daily.py", content: 'print("daily")' }],
      }),
    );
    await waitFor(() =>
      expect(view.baseElement.querySelector('[data-form="skill-edit"]')).toBeNull(),
    );
    expect(element(view, '[data-manage-skill="k2"]').textContent).toContain("daily.py");
    expect(space.frames.filter((frame) => frame.name === "skill_detail").length).toBeGreaterThan(
      detailReads,
    );

    click(button(view, "Edit Skill"));
    await waitFor(() =>
      expect(view.baseElement.querySelector('input[name="skill_edit_description"]')).toBeTruthy(),
    );
    click(button(view, "Edit scripts"));
    click(button(view, "Add a script"));
    type(element<HTMLInputElement>(view, 'input[name="skill_edit_script_name_1"]'), "extra.py");
    type(
      element<HTMLTextAreaElement>(view, 'textarea[name="skill_edit_script_content_1"]'),
      'print("extra")',
    );
    const removeFirst = [
      ...view.baseElement.querySelectorAll<HTMLButtonElement>('button[aria-label="Remove script"]'),
    ][0];
    if (!removeFirst) throw new Error("no script remove button");
    click(removeFirst);
    expect(element<HTMLInputElement>(view, 'input[name="skill_edit_script_name_0"]').value).toBe(
      "extra.py",
    );
    expect(view.baseElement.querySelectorAll('button[aria-label="Remove script"]')).toHaveLength(1);
    click(button(view, "Clear all scripts"));
    flush(() => fireEvent.submit(element(view, '[data-form="skill-edit"]')));
    await waitFor(() =>
      expect(space.frames.filter((frame) => frame.name === "skill_update").at(-1)?.args).toEqual({
        skill: "k2",
        description: "Keeps daily notes.",
        body: "Write one daily note.",
        scripts: [],
      }),
    );
    await waitFor(() =>
      expect(view.baseElement.querySelector('[data-form="skill-edit"]')).toBeNull(),
    );
    expect(element(view, '[data-manage-skill="k2"]').textContent).not.toContain("Script files");
  });

  it("loads the last omitted script in a truncated Skill editor", async () => {
    space.skills = [
      {
        id: "k2",
        name: "Large skill",
        description: "Carries twenty scripts.",
        body: "Use the scripts.",
        scripts: Array.from({ length: 20 }, (_, index) => ({
          name: `script-${index + 1}.py`,
          sha256: `sha256:script-${index + 1}`,
        })),
        library: "bot",
        bot: "b1",
        plugin: null,
      },
    ];
    const view = renderApp();
    await openAdded(view);
    click(element(view, '[data-skill="k2"] .plugin-row__action'));
    click(button(view, "Edit Skill"));
    await waitFor(() =>
      expect(view.baseElement.querySelector('input[name="skill_edit_description"]')).toBeTruthy(),
    );
    click(button(view, "Edit scripts"));

    expect(view.baseElement.textContent).toContain("Some script contents are not loaded.");
    const row = element(view, '[data-form="skill-edit"] [data-script-name="script-20.py"]');
    const load = [...row.querySelectorAll("button")].find(
      (known) => known.textContent?.trim() === "Load",
    );
    if (!load) throw new Error("no Load button for the omitted script");
    space.refuse.skill_detail = new Error("script read failed");
    click(load);
    await waitFor(() => expect(row.querySelector('[role="alert"]')).toBeTruthy());
    delete space.refuse.skill_detail;
    const retry = [...row.querySelectorAll("button")].find(
      (known) => known.textContent?.trim() === "Load",
    );
    if (!retry) throw new Error("no script retry button");
    click(retry);

    await waitFor(() => expect(row.querySelector("textarea")).toBeTruthy());
    expect(space.frames).toContainEqual({
      name: "skill_detail",
      args: { skill: "k2", script: "script-20.py" },
    });
    expect(row.querySelector("textarea")?.value).toContain("print(");
    expect(document.activeElement).toBe(row.querySelector("textarea"));
  });

  it("initializes an empty script body without asking to Load it", async () => {
    space.skills = [
      {
        id: "k2",
        name: "Empty script",
        description: "Carries an empty script.",
        body: "Use the script.",
        scripts: [{ name: "empty.sh", sha256: "sha256:empty" }],
        library: "bot",
        bot: "b1",
        plugin: null,
      },
    ];
    space.skillDetails.k2 = {
      skill: "k2",
      library: "bot",
      bot: "b1",
      name: "Empty script",
      description: "Carries an empty script.",
      body: "Use the script.",
      scripts: [{ name: "empty.sh", sha256: "sha256:empty", content: "" }],
      references: [],
      assets: [],
      by: "u1",
      plugin: null,
      truncated: false,
    };
    const view = renderApp();
    await openAdded(view);
    click(element(view, '[data-skill="k2"] .plugin-row__action'));
    click(button(view, "Edit Skill"));
    await waitFor(() =>
      expect(view.baseElement.querySelector('input[name="skill_edit_description"]')).toBeTruthy(),
    );
    click(button(view, "Edit scripts"));

    const row = element(view, '[data-form="skill-edit"] [data-script-name="empty.sh"]');
    expect(row.querySelector("textarea")?.value).toBe("");
    expect(row.textContent).not.toContain("Load");
  });

  it("keeps a refused Skill edit open with its Bot switch unchanged", async () => {
    space.skills = [
      {
        id: "k2",
        name: "Private notes",
        description: "Keeps notes for its own Bot.",
        body: "Write the notes.",
        scripts: [],
        library: "bot",
        bot: "b1",
        plugin: null,
      },
    ];
    space.bot.skills = ["k2"];
    space.refuse.skill_update = new Error("the Space said no");
    const view = renderApp();
    await openAdded(view);
    click(element(view, '[data-skill="k2"] .plugin-row__action'));
    click(button(view, "Edit Skill"));
    await waitFor(() =>
      expect(view.baseElement.querySelector('input[name="skill_edit_description"]')).toBeTruthy(),
    );
    flush(() => fireEvent.submit(element(view, '[data-form="skill-edit"]')));

    await waitFor(() =>
      expect(element(view, '[data-form="skill-edit"] [role="alert"]')).toBeTruthy(),
    );
    const alert = element(view, '[data-form="skill-edit"] [role="alert"]');
    const description = element(view, 'input[name="skill_edit_description"]');
    expect(description.getAttribute("aria-invalid")).toBe("true");
    expect(description.getAttribute("aria-describedby")).toBe(alert.id);
    await waitFor(() => expect(document.activeElement).toBe(alert));
    expect(view.baseElement.querySelector('[data-form="skill-edit"]')).toBeTruthy();
    expect(element<HTMLInputElement>(view, '[data-plugin-bot="b1"] input').checked).toBe(true);
    expect(space.skills.find((skill) => skill.id === "k2")?.description).toBe(
      "Keeps notes for its own Bot.",
    );
  });

  it("previews and installs a repository package only for an Admin", async () => {
    const source = "https://github.com/example/custom@0123456789abcdef";
    space.sourcePreviews[source] = indexPreview(
      {
        index: 0,
        name: "custom",
        version: "2.0.0",
        description: null,
        category: null,
        keywords: [],
        installed: false,
        icon: null,
        installed_version: null,
        update_available: false,
      },
      { source },
    );
    const view = renderApp();
    await openManual(view);
    click(button(view, "From a repository or URL"));
    type(element<HTMLInputElement>(view, 'input[name="plugin_source"]'), source);
    flush(() => fireEvent.submit(element(view, 'form[data-form="source-install"]')));

    await waitFor(() =>
      expect(view.baseElement.querySelector("[data-package-detail]")).toBeTruthy(),
    );
    expect(element(view, "[data-package-name]").textContent).toBe("custom");
    expect(space.asked).toContain("plugin_preview");
    click(button(view, "Install"));
    await waitFor(() =>
      expect(view.baseElement.querySelector('[role="alertdialog"]')).toBeTruthy(),
    );
    click(button(view, "Confirm install"));
    await waitFor(() => expect(space.asked).toContain("plugin_install_pinned"));
    expect(space.frames.find((frame) => frame.name === "plugin_install_pinned")?.args).toEqual({
      source,
      digest: space.sourcePreviews[source]?.digest,
    });
    await waitFor(() =>
      expect(view.baseElement.querySelector("[data-package-installed]")).toBeTruthy(),
    );
    expect(element(view, "[data-package-detail]").closest(".library-scroll")).toBeTruthy();
    expect(element(view, "[data-package-name]").textContent).toBe("custom");
  });

  it("keeps the source choice and address after returning from its preview", async () => {
    const source = "https://github.com/example/kept@0123456789abcdef";
    space.sourcePreviews[source] = indexPreview(
      {
        index: 0,
        name: "kept",
        version: "1.0.0",
        description: null,
        category: null,
        keywords: [],
        installed: false,
        icon: null,
        installed_version: null,
        update_available: false,
      },
      { source },
    );
    const view = renderApp();
    await openManual(view);
    click(button(view, "From a repository or URL"));
    type(element<HTMLInputElement>(view, 'input[name="plugin_source"]'), source);
    flush(() => fireEvent.submit(element(view, 'form[data-form="source-install"]')));
    await waitFor(() =>
      expect(view.baseElement.querySelector("[data-package-detail]")).toBeTruthy(),
    );

    click(element(view, "[data-plugins-back]"));
    await waitFor(() => expect(view.baseElement.querySelector("[data-manual-add]")).toBeTruthy());
    expect(button(view, "From a repository or URL").getAttribute("aria-pressed")).toBe("true");
    expect(element<HTMLInputElement>(view, 'input[name="plugin_source"]').value).toBe(source);
  });

  it("does not offer Install when a source preview names an added package", async () => {
    const source = "https://github.com/example/reports@0123456789abcdef";
    space.sourcePreviews[source] = indexPreview(
      {
        index: 0,
        name: "reports",
        version: "1.3.0",
        description: null,
        category: null,
        keywords: [],
        installed: false,
        icon: null,
        installed_version: null,
        update_available: false,
      },
      { source },
    );
    const view = renderApp();
    await openManual(view);
    click(button(view, "From a repository or URL"));
    type(element<HTMLInputElement>(view, 'input[name="plugin_source"]'), source);
    flush(() => fireEvent.submit(element(view, 'form[data-form="source-install"]')));

    await waitFor(() =>
      expect(view.baseElement.querySelector("[data-package-detail]")).toBeTruthy(),
    );
    expect(view.baseElement.querySelector("[data-package-detail]")?.textContent).toContain(
      "A plugin with this name is already added.",
    );
    expect(view.baseElement.querySelector("[data-package-detail]")?.textContent).toContain(
      "Use its directory entry to update it.",
    );
    expect(maybeButton(view, "Install")).toBeNull();
    expect(maybeButton(view, "Confirm")).toBeNull();
    expect(space.asked).not.toContain("plugin_install_pinned");
  });

  it("only points a same-name source preview to the directory when an update exists", async () => {
    space.browse = {
      ...space.browse,
      packages: space.browse.packages.map((entry) =>
        entry.name === "reports" ? { ...entry, update_available: false } : entry,
      ),
    };
    const source = "https://github.com/example/reports@0123456789abcdef";
    space.sourcePreviews[source] = indexPreview(
      {
        index: 0,
        name: "reports",
        version: "1.3.0",
        description: null,
        category: null,
        keywords: [],
        installed: false,
        icon: null,
        installed_version: null,
        update_available: false,
      },
      { source },
    );
    const view = renderApp();
    await openManual(view);
    click(button(view, "From a repository or URL"));
    type(element<HTMLInputElement>(view, 'input[name="plugin_source"]'), source);
    flush(() => fireEvent.submit(element(view, 'form[data-form="source-install"]')));

    await waitFor(() =>
      expect(view.baseElement.querySelector("[data-package-detail]")).toBeTruthy(),
    );
    const text = view.baseElement.querySelector("[data-package-detail]")?.textContent ?? "";
    expect(text).toContain("A plugin with this name is already added.");
    expect(text).not.toContain("Use its directory entry to update it.");
  });

  it("blocks a source install when the installed-package list could not be read", async () => {
    space.refuse.plugin_list = new Error("the package list could not be read");
    const source = "https://github.com/example/custom@0123456789abcdef";
    space.sourcePreviews[source] = indexPreview(
      {
        index: 0,
        name: "custom",
        version: "2.0.0",
        description: null,
        category: null,
        keywords: [],
        installed: false,
        icon: null,
        installed_version: null,
        update_available: false,
      },
      { source },
    );
    const view = renderApp();
    await openManual(view);
    click(button(view, "From a repository or URL"));
    type(element<HTMLInputElement>(view, 'input[name="plugin_source"]'), source);
    flush(() => fireEvent.submit(element(view, 'form[data-form="source-install"]')));

    await waitFor(() =>
      expect(view.baseElement.querySelector("[data-package-detail]")).toBeTruthy(),
    );
    expect(view.baseElement.querySelector("[data-package-detail]")?.textContent).toContain(
      "Installed plugins could not be confirmed.",
    );
    expect(maybeButton(view, "Install")).toBeNull();
    expect(space.asked).not.toContain("plugin_install_pinned");
  });

  it("keeps a blocked browser sign-in reachable while it polls", async () => {
    // A Member previews a personal server URL first, then starts browser sign-in.
    space.account.is_admin = false;
    space.account.role = "member";
    space.users = space.users.map((user) =>
      user.id === space.account.id ? { ...user, role: "member" } : user,
    );
    vi.spyOn(window, "open").mockReturnValue(null);
    const view = renderApp();
    await openManual(view);
    type(
      element<HTMLInputElement>(
        view,
        'form[data-form="mcp-personal-preview"] input[name="server_url"]',
      ),
      "https://mcp.example.com/docs",
    );
    type(
      element<HTMLInputElement>(
        view,
        'form[data-form="mcp-personal-preview"] input[name="server_name"]',
      ),
      "Docs",
    );
    flush(() => fireEvent.submit(element(view, 'form[data-form="mcp-personal-preview"]')));
    await waitFor(() =>
      expect(view.baseElement.querySelector("[data-personal-mcp-preview]")).toBeTruthy(),
    );
    vi.useFakeTimers();
    try {
      click(button(view, "Sign in with the server"));
      await vi.advanceTimersByTimeAsync(0);
      expect(element(view, "[data-sign-in-fallback] a").getAttribute("href")).toBe(bindUrl("i1"));
      expect(element(view, "[data-sign-in-fallback] a").getAttribute("href")).toContain("ticket=");

      space.signInState = "finished";
      await vi.advanceTimersByTimeAsync(1_500);
      expect(space.asked).toContain("mcp_sign_in_status");
      expect(space.servers.some((server) => server.name === "Docs")).toBe(true);
      expect(view.baseElement.querySelector("[data-sign-in-fallback]")).toBeNull();
      // Completing personal OAuth sign-in closes Manual add, expands the new server in Added,
      // and auto-enables it for a sole owned Bot.
      await vi.advanceTimersByTimeAsync(0);
      expect(view.baseElement.querySelector("[data-manual-add]")).toBeNull();
      expect(view.baseElement.querySelector("[data-manage-server]")).toBeTruthy();
      expect(space.asked).toContain("bot_mcp_enable");
    } finally {
      vi.useRealTimers();
    }
  });

  it("keeps the Added summary and offers a retry when a detail read fails", async () => {
    const view = renderApp();
    await openPlugins(view);
    await waitFor(() => expect(view.baseElement.querySelector("[data-browse-name]")).toBeTruthy());
    click(element(view, '[data-plugins-tab-button="added"]'));
    await waitFor(() => expect(view.baseElement.querySelector('[data-package="g1"]')).toBeTruthy());

    space.refuse.plugin_detail = new Error("detail unavailable");
    click(element(view, '[data-package="g1"] .plugin-row__action'));
    await waitFor(() => expect(view.baseElement.querySelector(".banner--error")).toBeTruthy());
    // The known rows and the path to management stay put.
    expect(view.baseElement.querySelector('[data-package="g1"]')).toBeTruthy();
    expect(view.baseElement.querySelector('[data-plugins-tab-button="added"]')).toBeTruthy();

    space.refuse.plugin_detail = undefined;
    click(element(view, ".banner--error button"));
    await waitFor(() => expect(view.baseElement.querySelector(".banner--error")).toBeNull());
    // Try again repeats the failed detail read rather than only refreshing
    // the list around it.
    await waitFor(() =>
      expect(view.baseElement.querySelector("[data-package-detail]")).toBeTruthy(),
    );
  });

  it("previews an Admin's Space URL first and installs the pinned package", async () => {
    const url = "https://mcp.example.com/mcp";
    const preview = urlPluginPreview({
      plugin: { url, name: "drawio", auth_required: true },
      tools: [{ name: "create_diagram", description: "Create a diagram" }],
      tool_count: 3,
    });
    space.urlPreviews[url] = preview;
    const view = renderApp();
    await openManual(view);

    // The Admin's Space form is URL-first: a name is optional and no token is
    // asked for before the server's own sign-in.
    expect(view.baseElement.querySelector('form[data-form="mcp-url-preview"]')).toBeTruthy();
    expect(view.baseElement.querySelector('form[data-form="mcp-add"]')).toBeNull();
    expect(view.baseElement.querySelector('input[name="server_token"]')).toBeNull();
    expect(button(view, "Preview & Add").disabled).toBe(true);
    type(element<HTMLInputElement>(view, 'input[name="server_url"]'), url);
    flush(() => fireEvent.submit(element(view, 'form[data-form="mcp-url-preview"]')));

    await waitFor(() => expect(space.asked).toContain("plugin_preview_url"));
    expect(space.frames.find((frame) => frame.name === "plugin_preview_url")?.args).toEqual({
      url,
      from_public_directory: false,
    });
    await waitFor(() =>
      expect(view.baseElement.querySelector("[data-package-detail]")).toBeTruthy(),
    );
    const detail = view.baseElement.querySelector("[data-package-detail]");
    expect(element(view, "[data-package-name]").textContent).toBe("drawio");
    expect(detail?.textContent).toContain("Create and edit diagrams.");
    expect(detail?.textContent).toContain("Sign-in required");
    expect(detail?.textContent).toContain("create_diagram");
    expect(detail?.textContent).toContain("Showing 1 of 3 tools.");
    expect(detail?.querySelector("[data-preview-safety]")?.textContent).toContain(url);
    // A manual URL preview carries no directory verification.
    expect(detail?.querySelector("[data-directory-badge]")).toBeNull();
    expect(detail?.querySelector("[data-url-preview-documentation]")).toBeNull();
    expect(space.asked).not.toContain("plugin_install_url");

    // Confirming installs the exact inputs and digest the preview stated.
    click(button(view, "Install"));
    await waitFor(() =>
      expect(view.baseElement.querySelector('[role="alertdialog"]')).toBeTruthy(),
    );
    click(button(view, "Confirm install"));
    await waitFor(() => expect(space.asked).toContain("plugin_install_url"));
    expect(space.frames.find((frame) => frame.name === "plugin_install_url")?.args).toEqual({
      plugin: preview.plugin,
      expected_digest: preview.package.digest,
    });
    await waitFor(() =>
      expect(view.baseElement.querySelector("[data-package-installed]")).toBeTruthy(),
    );
    expect(view.baseElement.querySelector('[data-group="connections"]')).toBeTruthy();
    expect(view.baseElement.textContent).toContain("drawio-mcp");
  });

  it("sends the optional name with a URL preview and keeps the URL response on failure", async () => {
    const url = "https://mcp.example.com/docs";
    space.urlPreviews[url] = urlPluginPreview({ plugin: { url, name: "docs" } });
    const view = renderApp();
    await openManual(view);
    type(element<HTMLInputElement>(view, 'input[name="server_url"]'), url);
    type(element<HTMLInputElement>(view, 'input[name="server_name"]'), "  Docs  ");
    flush(() => fireEvent.submit(element(view, 'form[data-form="mcp-url-preview"]')));
    await waitFor(() => expect(space.asked).toContain("plugin_preview_url"));
    expect(space.frames.find((frame) => frame.name === "plugin_preview_url")?.args).toEqual({
      url,
      name: "Docs",
      from_public_directory: false,
    });
    await waitFor(() =>
      expect(view.baseElement.querySelector("[data-package-detail]")).toBeTruthy(),
    );
  });

  it("hides the custom MCP URL form when the Deployment disables custom URLs", async () => {
    space.browse = { ...space.browse, allow_custom_mcp_urls: false };
    const view = renderApp();
    await openManual(view);
    expect(element(view, "[data-mcp-url-disabled]").textContent).toContain(
      "Custom MCP URLs are turned off by this deployment.",
    );
    expect(view.baseElement.querySelector('form[data-form="mcp-url-preview"]')).toBeNull();
    expect(view.baseElement.querySelector('form[data-form="mcp-add"]')).toBeNull();
    expect(view.baseElement.querySelector('input[name="server_url"]')).toBeNull();
    // Skills and source packages keep their own manual paths.
    expect(button(view, "Custom Skills")).toBeTruthy();
    expect(button(view, "From a repository or URL")).toBeTruthy();
  });

  it("hides a Member's personal URL form when the Deployment disables custom URLs", async () => {
    space.account.is_admin = false;
    space.account.role = "member";
    space.browse = { ...space.browse, allow_custom_mcp_urls: false };
    const view = renderApp();
    await openManual(view);
    expect(element(view, "[data-mcp-url-disabled]")).toBeTruthy();
    expect(view.baseElement.querySelector('input[name="server_url"]')).toBeNull();
    expect(view.baseElement.querySelector('input[name="server_token"]')).toBeNull();
  });

  it("defaults an Admin in a one-member Space to Space scope", async () => {
    space.users = [{ id: "u1", display_name: "Ada", role: "owner", authenticator: false }];
    const view = renderApp();
    await openManual(view);
    const scopeGroup = element(view, 'fieldset[aria-label="Connection access"]');
    const scopeButtons = Array.from(scopeGroup.querySelectorAll<HTMLButtonElement>("button"));
    expect(scopeButtons[0]?.getAttribute("aria-pressed")).toBe("true");
    // The Space choice opens the URL-first package form rather than the
    // personal token form.
    expect(view.baseElement.querySelector('form[data-form="mcp-url-preview"]')).toBeTruthy();
    expect(view.baseElement.querySelector('form[data-form="mcp-add"]')).toBeNull();
  });

  it("previews an Admin's personal MCP URL before connecting with a token", async () => {
    const url = "https://mcp.example.com/personal";
    const view = renderApp();
    await openManual(view);
    const scopeGroup = element(view, 'fieldset[aria-label="Connection access"]');
    const personal = Array.from(scopeGroup.querySelectorAll<HTMLButtonElement>("button"))[1];
    flush(() => fireEvent.click(personal as HTMLButtonElement));
    expect(view.baseElement.querySelector('form[data-form="mcp-url-preview"]')).toBeNull();
    const previewForm = element(view, 'form[data-form="mcp-personal-preview"]');
    type(
      element<HTMLInputElement>(
        view,
        'form[data-form="mcp-personal-preview"] input[name="server_url"]',
      ),
      url,
    );
    type(
      element<HTMLInputElement>(
        view,
        'form[data-form="mcp-personal-preview"] input[name="server_name"]',
      ),
      "Personal",
    );
    flush(() => fireEvent.submit(previewForm));
    await waitFor(() =>
      expect(view.baseElement.querySelector("[data-personal-mcp-preview]")).toBeTruthy(),
    );
    const form = element(view, 'form[data-form="mcp-add"]');
    type(
      element<HTMLInputElement>(view, 'form[data-form="mcp-add"] input[name="server_token"]'),
      "personal-token",
    );
    flush(() => fireEvent.submit(form));
    await waitFor(() => expect(space.asked).toContain("mcp_add"));
    expect(space.frames.find((frame) => frame.name === "mcp_add")?.args).toEqual({
      name: "Personal",
      url,
      scope: "user",
      credential: "personal-token",
    });
  });

  it("auto-enables a newly added personal MCP for the Bot that opened Plugins when owning multiple Bots", async () => {
    space.chats = [space.chat, space.otherChat];
    space.extraBots = [space.otherBot];
    space.account.is_admin = false;
    space.account.role = "member";
    space.users = space.users.map((user) =>
      user.id === space.account.id ? { ...user, role: "member" } : user,
    );
    space.personalUrlPreviews["https://public.example.com/mcp"] = {
      url: "https://public.example.com/mcp",
      name: "public-tool",
      title: "Public Tool",
      description: "Read-only public tool.",
      version: "1.0.0",
      homepage: null,
      auth_required: false,
      tools: [{ name: "lookup", description: "Look up data" }],
      tool_count: 1,
      resource_name: null,
      resource_documentation: null,
    };
    const view = await openChat();
    click(rosterRow(view, space.otherBot.name));
    await waitFor(() =>
      expect(element(view, ".chat__name-text").textContent).toBe(space.otherBot.name),
    );
    await openBotPanel(view);
    await openBotTab(view, "tools");
    click(button(view, "Manage plugins"));
    await waitFor(() =>
      expect(view.baseElement.querySelector('[data-plugins-tab="added"]')).toBeTruthy(),
    );
    await waitFor(() => expect(view.baseElement.querySelector("[data-plugins-add]")).toBeTruthy());
    click(element(view, "[data-plugins-add]"));
    await waitFor(() =>
      expect(view.baseElement.querySelector('form[data-form="mcp-personal-preview"]')).toBeTruthy(),
    );
    type(
      element<HTMLInputElement>(
        view,
        'form[data-form="mcp-personal-preview"] input[name="server_url"]',
      ),
      "https://public.example.com/mcp",
    );
    await waitFor(() =>
      expect(
        element<HTMLButtonElement>(
          view,
          'form[data-form="mcp-personal-preview"] button[type="submit"]',
        ).disabled,
      ).toBe(false),
    );
    flush(() => fireEvent.submit(element(view, 'form[data-form="mcp-personal-preview"]')));
    await waitFor(() =>
      expect(view.baseElement.querySelector("[data-personal-mcp-preview]")).toBeTruthy(),
    );
    click(element(view, "[data-personal-mcp-preview] summary"));
    type(
      element<HTMLInputElement>(view, 'form[data-form="mcp-add"] input[name="server_token"]'),
      "ok-token",
    );
    flush(() => fireEvent.submit(element(view, 'form[data-form="mcp-add"]')));
    await waitFor(() =>
      expect(
        space.frames.some(
          (frame) =>
            frame.name === "bot_mcp_enable" &&
            (frame.args as { bot?: string }).bot === space.otherBot.id,
        ),
      ).toBe(true),
    );
  });

  it("keeps URL preview and synthesized plugin install in a personal Local Deployment", async () => {
    const url = "https://mcp.draw.io/mcp";
    space.users = [{ id: "u1", display_name: "Ada", role: "owner", authenticator: false }];
    space.urlPreviews[url] = urlPluginPreview({
      plugin: { url, name: "drawio", auth_required: false },
    });
    const view = renderApp({
      deployment: { deployment_mode: "local", address_mode: "single_origin" },
    });
    await openPlugins(view);
    click(element(view, "[data-plugins-add]"));
    await waitFor(() => expect(view.baseElement.querySelector("[data-manual-add]")).toBeTruthy());
    // Single-owner Local hides the Space/Only me toggle while keeping the full URL preview flow.
    expect(view.baseElement.querySelector('fieldset[aria-label="Connection access"]')).toBeNull();
    const form = element(view, 'form[data-form="mcp-url-preview"]');
    type(
      element<HTMLInputElement>(view, 'form[data-form="mcp-url-preview"] input[name="server_url"]'),
      url,
    );
    flush(() => fireEvent.submit(form));
    await waitFor(() => expect(space.asked).toContain("plugin_preview_url"));
    await waitFor(() => expect(button(view, "Install")).toBeTruthy());
    click(button(view, "Install"));
    await waitFor(() =>
      expect(view.baseElement.querySelector('[role="alertdialog"]')).toBeTruthy(),
    );
    click(button(view, "Confirm install"));
    await waitFor(() => expect(space.asked).toContain("plugin_install_url"));
    await waitFor(() =>
      expect(view.baseElement.querySelector("[data-package-installed]")).toBeTruthy(),
    );
  });
});
