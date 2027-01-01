// Full-`<App />` shell coordination for installed package details: Roster ->
// Plugins -> Added navigation, cross-surface Bot/Plugin sync, and live record
// event invalidation.
import { fireEvent, waitFor, within } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { describe, expect, it, vi } from "vitest";

import { space } from "@/test/fakeSpace";
import {
  button,
  element,
  maybeButton,
  mobile,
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

function packageOpenButton(view: View, id: string): HTMLButtonElement {
  const row = element<HTMLElement>(view, `[data-package="${id}"]`);
  const found = [...row.querySelectorAll<HTMLButtonElement>("button")].find(
    (candidate) => candidate.textContent?.trim() === "",
  );
  if (!found) throw new Error(`no open button for package ${id}`);
  return found;
}

async function openDetails(view: View, name = "g1") {
  await openPlugins(view);
  click(element(view, '[data-plugins-tab-button="added"]'));
  await waitFor(() => expect(element(view, `[data-package="${name}"]`)).toBeTruthy());
  const manage = packageOpenButton(view, name);
  await waitFor(() => expect(manage.disabled).toBe(false));
  click(manage);
  await waitFor(() => expect(view.baseElement.querySelector("[data-package-detail]")).toBeTruthy());
}

function botSwitch(view: View, bot: string): HTMLInputElement {
  return element<HTMLInputElement>(view, `[data-plugin-bot="${bot}"] input[type="checkbox"]`);
}

function showTools(view: View) {
  const tools = view.baseElement.querySelector('[data-group="tools"]');
  if (!tools) return;
  for (const control of tools.querySelectorAll<HTMLButtonElement>(
    'button[aria-expanded="false"]',
  )) {
    click(control);
  }
}

describe("installed package details shell", () => {
  it("puts a pending connection ahead of package features on a phone", async () => {
    mobile();
    const view = renderApp();
    await openDetails(view);

    const connections = await waitFor(() => element(view, '[data-group="connections"]'));
    const features = element(view, '[data-group="features"]');
    expect(
      connections.compareDocumentPosition(features) & Node.DOCUMENT_POSITION_FOLLOWING,
    ).toBeTruthy();
    await waitFor(() =>
      expect(view.baseElement.querySelector('input[name="connection_token_s2"]')).toBeTruthy(),
    );
    expect(connections.querySelector('input[name="connection_token_s2"]')).toBeTruthy();
    expect(button(view, "Use access token")).toBeTruthy();
  });

  it("lets a Member read the package and connect a personal credential", async () => {
    space.account.is_admin = false;
    space.account.role = "member";
    space.users = space.users.map((user) =>
      user.id === space.account.id ? { ...user, role: "member" } : user,
    );
    const view = renderApp();
    await openDetails(view);

    expect(element(view, "[data-package-name]").textContent).toBe("reports");
    expect(maybeButton(view, "Update")).toBeNull();
    expect(maybeButton(view, "Disable")).toBeNull();
    expect(view.baseElement.textContent).toContain("Sign-in required");
    expect(view.baseElement.querySelector('[data-connection-server="s2"]')).toBeTruthy();

    if (!view.baseElement.querySelector('input[name="connection_token_s2"]')) {
      click(button(view, "Use access token"));
    }
    const token = element<HTMLInputElement>(view, 'input[name="connection_token_s2"]');
    const submit = element<HTMLButtonElement>(
      view,
      '[data-connection-server="s2"] form button[type="submit"]',
    );
    expect(submit.disabled).toBe(true);
    type(token, "member-token");
    expect(submit.disabled).toBe(false);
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

    // The package-level control is a switch role on the Bot row.
    const scoutRow = element<HTMLElement>(view, '[data-plugin-bot="b1"]');
    expect(within(scoutRow).getByRole("switch")).toBeTruthy();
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
    expect(scoutRow.textContent).not.toContain("Enabled");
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
});
