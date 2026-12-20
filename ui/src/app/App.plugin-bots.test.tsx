// The install confirmation, the unified package detail, and the same-level
// Bot assignment page: the complete path from Discover to a Bot's access.
import { fireEvent, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { describe, expect, it, vi } from "vitest";

import { indexEntry, indexPreview, space } from "@/test/fakeSpace";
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

function rowButton(within: HTMLElement, label: string): HTMLButtonElement {
  const found = [...within.querySelectorAll("button")].find(
    (candidate) => candidate.textContent?.trim() === label,
  );
  if (!found) throw new Error(`no ${label} button in the row`);
  return found;
}

function featureRows(view: View): string[] {
  return [
    ...element(view, '[data-group="features"]').querySelectorAll(".package-detail__feature"),
  ].map((row) => row.textContent ?? "");
}

async function boot(): Promise<View> {
  const view = renderApp();
  await waitFor(() => expect(view.baseElement.querySelector(".roster")).toBeTruthy());
  await openPlugins(view);
  await waitFor(() => expect(view.baseElement.querySelector("[data-browse-name]")).toBeTruthy());
  return view;
}

async function openAddedTab(view: View): Promise<void> {
  click(element(view, '[data-plugins-tab-button="added"]'));
  await waitFor(() =>
    expect(view.baseElement.querySelector('[data-plugins-tab="added"]')).toBeTruthy(),
  );
}

async function openInstalledFromAdded(view: View, plugin = "g1"): Promise<void> {
  click(element(view, `[data-package="${plugin}"] .plugin-row__action`));
  await waitFor(() => expect(view.baseElement.querySelector("[data-package-detail]")).toBeTruthy());
}

async function waitForDialog(view: View): Promise<HTMLElement> {
  return waitFor(() => {
    const found = view.baseElement.querySelector<HTMLElement>('[role="alertdialog"]');
    expect(found).toBeTruthy();
    return found as HTMLElement;
  });
}

function readyReports(): void {
  space.servers = space.servers.map((server) =>
    server.server === "s2"
      ? { ...server, connected: true, credential: "space", reason: undefined }
      : server,
  );
}

describe("Plugin install and Bot access", () => {
  it("confirms Email from list and detail, cancels with zero writes, and keeps features identical", async () => {
    const entry = indexEntry({
      index: 0,
      name: "email",
      version: "1.0.0",
      description: "Read, search, and send mail from your mailbox.",
      category: "communication",
      keywords: ["email", "mail"],
    });
    space.browse.packages.push(entry);
    space.indexPreviews["builtin://official email"] = indexPreview(entry, {
      source: "builtin://official",
      name: "email",
      description: "Read, search, and send mail from your mailbox.",
      author: "Neha",
      homepage: "https://github.com/pimalaya/himalaya",
      servers: [],
      skills: [{ skill: null, name: "email", description: "Read, search, and send mail." }],
      skipped: [],
    });
    const view = await boot();
    const emailRow = element<HTMLElement>(view, '[data-browse-name="email"]');

    // From the list: the confirmation appears first, and Cancel writes nothing.
    click(rowButton(emailRow, "Install"));
    let dialog = await waitForDialog(view);
    expect(dialog.textContent).toContain("Install “Email” in this Space?");
    expect(dialog.textContent).toContain(
      "Installing does not run the plugin's code. If it needs an account, connect it, then choose which Bots can use it. When you own one Bot, it is enabled once automatically and you can undo that.",
    );
    click(button(view, "Cancel"));
    await waitFor(() => expect(view.baseElement.querySelector('[role="alertdialog"]')).toBeNull());
    expect(space.asked).not.toContain("plugin_preview_index");
    expect(space.asked).not.toContain("plugin_install_index");

    // From the preview detail: the static features are already there, and no
    // Bot summary is shown before the plugin is installed.
    const emailOpen = emailRow.querySelector<HTMLButtonElement>("[data-browse-open]");
    if (!emailOpen) throw new Error("no email detail button");
    click(emailOpen);
    await waitFor(() =>
      expect(view.baseElement.querySelector("[data-package-detail]")).toBeTruthy(),
    );
    const before = featureRows(view);
    expect(before).toHaveLength(3);
    expect(before.join("\n")).toContain("Send email");
    expect(before.join("\n")).toContain("Your Bot sends only after you confirm the draft.");
    expect(view.baseElement.querySelector("[data-bots-summary]")).toBeNull();
    expect(element(view, "[data-preview-safety]").textContent).toContain("builtin://official");

    click(button(view, "Install"));
    dialog = await waitForDialog(view);
    click(button(view, "Cancel"));
    await waitFor(() => expect(view.baseElement.querySelector('[role="alertdialog"]')).toBeNull());
    expect(space.asked).not.toContain("plugin_install_index");

    click(button(view, "Install"));
    await waitForDialog(view);
    click(button(view, "Confirm install"));
    await waitFor(() =>
      expect(view.baseElement.querySelector("[data-package-installed]")).toBeTruthy(),
    );
    await waitFor(() => expect(featureRows(view)).toEqual(before));
    expect(space.frames.filter((frame) => frame.name === "plugin_install_index")).toHaveLength(1);
    expect(space.frames.filter((frame) => frame.name === "plugin_preview_index")).toHaveLength(1);
    expect(element(view, "[data-package-name]").textContent).toBe("Email");

    // Once installed, the ready package shows one Bot summary row and the
    // single Bot's automatic enable, never a full list in the detail.
    await waitFor(() =>
      expect(element(view, "[data-bots-summary]").textContent).toContain("Scout"),
    );
    await waitFor(() => expect(view.baseElement.textContent).toContain("Enabled for Scout"));
    expect(view.baseElement.querySelector("[data-plugin-bot]")).toBeNull();
  });

  it("shows the Bot summary only once every package server is connected", async () => {
    space.servers = space.servers.map((server) =>
      server.server === "s2"
        ? { ...server, connected: false, credential: "none", reason: "auth_required" }
        : server,
    );
    const view = await boot();
    await openAddedTab(view);
    await openInstalledFromAdded(view);

    expect(element(view, '[data-group="connections"]').textContent).toContain("Sign-in required");
    expect(view.baseElement.querySelector("[data-bots-summary]")).toBeNull();

    space.servers = space.servers.map((server) =>
      server.server === "s2"
        ? { ...server, connected: true, credential: "space", reason: undefined }
        : server,
    );
    record("neha.mcp.server.updated", { server: "s2" });
    await waitFor(() => expect(view.baseElement.querySelector("[data-bots-summary]")).toBeTruthy());
    expect(element(view, "[data-bots-summary]").textContent).toContain("Choose Bots");
  });

  it("restores focus, scroll, search, and filter across detail and Bot subpage, and syncs the summary", async () => {
    readyReports();
    space.chats = [space.chat, space.otherChat];
    const view = await boot();
    await openAddedTab(view);
    const search = element<HTMLInputElement>(view, 'input[name="added_search"]');
    type(search, "reports");
    click(element(view, "[data-plugins-filter]"));
    const menu = await waitFor(() => {
      const found = view.baseElement.querySelector<HTMLElement>('[role="menu"]');
      expect(found).toBeTruthy();
      return found as HTMLElement;
    });
    const scout = [...menu.querySelectorAll<HTMLButtonElement>('[role="menuitem"]')].find(
      (candidate) => candidate.textContent?.trim() === "Scout",
    );
    if (!scout) throw new Error("no Scout filter option");
    click(scout);
    await waitFor(() => expect(view.baseElement.querySelector('[role="menu"]')).toBeNull());
    expect(element(view, "[data-plugins-filter]").textContent).toContain("Scout");
    const scroll = element<HTMLElement>(view, ".library-scroll");
    scroll.scrollTop = 120;

    click(element(view, '[data-package="g1"] .plugin-row__action'));
    await waitFor(() =>
      expect(view.baseElement.querySelector("[data-package-detail]")).toBeTruthy(),
    );
    expect(element(view, "[data-plugins-back]").textContent).toBe("Installed");
    await waitFor(() =>
      expect(document.activeElement?.hasAttribute("data-plugins-back")).toBe(true),
    );
    scroll.scrollTop = 90;

    click(element(view, "[data-bots-summary]"));
    await waitFor(() => expect(view.baseElement.querySelector("[data-bot-access]")).toBeTruthy());
    expect(element(view, "[data-plugins-back]").textContent).toBe("reports");
    const b1 = element<HTMLInputElement>(view, '[data-plugin-bot="b1"] input[type="checkbox"]');
    expect(b1.checked).toBe(false);
    click(b1);
    await waitFor(() => expect(space.bot.mcps).toEqual(expect.arrayContaining(["s2", "s3"])));
    await waitFor(() =>
      expect(
        view.baseElement.querySelector<HTMLInputElement>(
          '[data-plugin-bot="b1"] input[type="checkbox"]',
        )?.checked,
      ).toBe(true),
    );

    // Back to the detail: the summary reflects the switch and focus and scroll
    // return to the control and position that opened the subpage.
    click(element(view, "[data-plugins-back]"));
    await waitFor(() => expect(view.baseElement.querySelector("[data-bots-summary]")).toBeTruthy());
    await waitFor(() =>
      expect(element(view, "[data-bots-summary]").textContent).toContain("Scout"),
    );
    await waitFor(() => expect(scroll.scrollTop).toBe(90));
    await waitFor(() =>
      expect(document.activeElement?.hasAttribute("data-bots-summary")).toBe(true),
    );

    // Back to the list: search, Bot filter, scroll, and the row trigger return.
    click(element(view, "[data-plugins-back]"));
    await waitFor(() =>
      expect(view.baseElement.querySelector('[data-plugins-tab="added"]')).toBeTruthy(),
    );
    expect(element<HTMLInputElement>(view, 'input[name="added_search"]').value).toBe("reports");
    expect(element(view, "[data-plugins-filter]").textContent).toContain("Scout");
    await waitFor(() => expect(element<HTMLElement>(view, ".library-scroll").scrollTop).toBe(120));
    await waitFor(() =>
      expect(document.activeElement).toBe(element(view, '[data-package="g1"] .plugin-row__action')),
    );
  });

  it("rereads authoritative state after a partial Bot write and retries the remaining work", async () => {
    readyReports();
    space.chats = [space.chat, space.otherChat];
    const view = await boot();
    await openAddedTab(view);
    await openInstalledFromAdded(view);
    click(element(view, "[data-bots-summary]"));
    await waitFor(() => expect(view.baseElement.querySelector("[data-bot-access]")).toBeTruthy());

    space.refuse.bot_skill_enable = new Error("The Space refused the Skill.");
    const b2 = element<HTMLInputElement>(view, '[data-plugin-bot="b2"] input[type="checkbox"]');
    click(b2);
    const banner = await waitFor(() => {
      const found = view.baseElement.querySelector<HTMLElement>('[data-bot-access] [role="alert"]');
      expect(found).toBeTruthy();
      return found as HTMLElement;
    });
    expect(banner.textContent).toContain("The Space cannot complete this request.");
    // The server enables that did succeed stay in the authoritative answer;
    // the failed Skill leaves the package switch off and offers Try again.
    expect(space.otherBot.mcps).toEqual(expect.arrayContaining(["s2", "s3"]));
    await waitFor(() => expect(space.otherBot.mcps).toEqual(expect.arrayContaining(["s2", "s3"])));
    await waitFor(() =>
      expect(
        view.baseElement.querySelector<HTMLInputElement>(
          '[data-plugin-bot="b2"] input[type="checkbox"]',
        )?.checked,
      ).toBe(false),
    );
    expect(view.baseElement.querySelector('[data-plugin-bot="b1"]')).toBeTruthy();

    delete space.refuse.bot_skill_enable;
    const retry = button(view, "Try again");
    await waitFor(() => expect(retry.disabled).toBe(false));
    click(retry);
    await waitFor(() => expect(space.otherBot.skills).toContain("k1"));
    await waitFor(() =>
      expect(
        view.baseElement.querySelector<HTMLInputElement>(
          '[data-plugin-bot="b2"] input[type="checkbox"]',
        )?.checked,
      ).toBe(true),
    );
    await waitFor(() =>
      expect(view.baseElement.querySelector('[data-bot-access] [role="alert"]')).toBeNull(),
    );
  });

  it("lets a Member browse and enable a ready package for their own Bot without install or removal", async () => {
    space.account.is_admin = false;
    space.account.role = "member";
    readyReports();
    space.chats = [space.chat, space.otherChat];
    space.extraBots = [space.sharedBot];
    const view = await boot();

    expect(view.baseElement.querySelector('[data-browse-action="install"]')).toBeNull();
    const context7 = element<HTMLElement>(view, '[data-browse-name="context7"]');
    expect(context7.querySelector('[data-browse-action="install"]')).toBeNull();

    await openAddedTab(view);
    await openInstalledFromAdded(view);
    expect(view.baseElement.querySelector("[data-plugins-more]")).toBeNull();
    expect(maybeButton(view, "Remove plugin")).toBeNull();

    click(element(view, "[data-bots-summary]"));
    await waitFor(() => expect(view.baseElement.querySelector("[data-bot-access]")).toBeTruthy());
    // Only the Member's own Bots appear; the shared Bot owned by someone else does not.
    expect(view.baseElement.querySelector('[data-plugin-bot="b1"]')).toBeTruthy();
    expect(view.baseElement.querySelector('[data-plugin-bot="b2"]')).toBeTruthy();
    expect(view.baseElement.querySelector('[data-plugin-bot="b4"]')).toBeNull();
    const b2 = element<HTMLInputElement>(view, '[data-plugin-bot="b2"] input[type="checkbox"]');
    click(b2);
    await waitFor(() => expect(space.otherBot.skills).toContain("k1"));
    await waitFor(() =>
      expect(
        view.baseElement.querySelector<HTMLInputElement>(
          '[data-plugin-bot="b2"] input[type="checkbox"]',
        )?.checked,
      ).toBe(true),
    );
  });
});
