import { cleanup, fireEvent, waitFor, within } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { describe, expect, it, vi } from "vitest";
import { space } from "@/test/fakeSpace";
import { mobile, openChat, openSettingsSection, renderApp } from "@/test/view";
import {
  anyPanelText,
  button,
  computerRow,
  drain,
  element,
  field,
  openBotPanel,
  openBotTab,
  openComputer,
  openComputers,
  openSettings,
  press,
  record,
  settingsSection,
  type,
  useView,
} from "./App.manage.testkit";

vi.mock("@/shared/api", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/shared/api")>()),
  Commands: (await import("@/test/fakeSpace")).FakeCommands,
}));

type View = Awaited<ReturnType<typeof openSettings>>;

// The Account section and its terminal sign-in live in Settings only on a Local
// Deployment; a Hosted one manages them in the Console. Remote Access is on,
// because a loopback-only Space hides the credential forms.
function localApp(): View {
  return renderApp({
    deployment: {
      deployment_mode: "local",
      address_mode: "single_origin",
      require_email: false,
      connect_enabled: true,
    },
  });
}

async function openLocalSettings(section = "Account"): Promise<View> {
  const view = localApp();
  await openSettingsSection(view, section);
  await waitFor(() => expect(element(view, ".settings").getAttribute("aria-busy")).toBe("false"));
  return view;
}

// The list the Computers page opens on: one row for each machine this account
// can still use.
function computerList(view: View): HTMLElement {
  const list = view.baseElement.querySelector<HTMLElement>(".computers-list");
  if (!list) throw new Error("no Computers list");
  return list;
}

function listRows(view: View): HTMLButtonElement[] {
  return Array.from(computerList(view).querySelectorAll<HTMLButtonElement>(".computers-row"));
}

function detail(view: View): HTMLElement {
  return element<HTMLElement>(view, ".computers-detail");
}

function detailText(view: View): string {
  return detail(view).textContent ?? "";
}

// The phone's fixed head: the list's Back leaves the section, and a machine's
// Back returns to the list.
function sheetBack(view: View): HTMLButtonElement {
  return element<HTMLButtonElement>(view, ".settings .dialog__head .settings__back");
}

function menuTrigger(view: View): HTMLButtonElement {
  return element<HTMLButtonElement>(view, ".computers-detail [aria-haspopup='menu']");
}

async function openComputerMenu(view: View): Promise<HTMLButtonElement> {
  const trigger = menuTrigger(view);
  await waitFor(() => expect(trigger.disabled).toBe(false));
  flush(() => fireEvent.click(trigger));
  if (!document.querySelector(".action-menu")) throw new Error("no action menu in the document");
  return trigger;
}

function menuButton(text: string): HTMLButtonElement {
  const found = Array.from(
    document.querySelectorAll<HTMLButtonElement>(".action-menu [role='menuitem']"),
  ).find((known) => known.textContent?.trim() === text);
  if (!found) throw new Error(`no ${text} menu item`);
  return found;
}

// Removing a machine sits on the detail page's own bottom line, not in the
// row's menu. The trigger names the machine; the confirmation repeats it.
function removal(view: View): HTMLElement {
  return element<HTMLElement>(view, ".computers-detail__remove");
}

function removalButton(view: View, name: RegExp): HTMLButtonElement {
  return within(removal(view)).getByRole("button", { name });
}

// Adding a Computer starts at the header's one action, then the choice of how
// to connect. A test opens the exact form it needs instead of assuming a form
// is already on the page.
function openAdd(view: View) {
  flush(() =>
    fireEvent.click(within(view.baseElement).getByRole("button", { name: "Add a computer" })),
  );
}

function openAddChoice(view: View, name: string) {
  openAdd(view);
  flush(() => fireEvent.click(within(view.baseElement).getByRole("button", { name })));
}

function openHostedCreate(view: View) {
  openAddChoice(view, "Create a Hosted Computer");
}

describe("App computer management", () => {
  useView();

  it("lists each current machine once, with its state and a way in", async () => {
    space.computersCapability.desktops = true;
    const view = await openSettings("Personal Computers", "computers");

    await waitFor(() => expect(listRows(view)).toHaveLength(3));
    expect(
      listRows(view).map((row) => row.querySelector(".computers-row__name")?.textContent),
    ).toEqual(["Default Computer", "Workstation", "Laptop"]);
    // Each row says what the Space says about that machine, and its chevron is
    // the only control it needs.
    const workstation = listRows(view).find((row) => row.dataset.computer === "p1");
    const laptop = listRows(view).find((row) => row.dataset.computer === "p9");
    expect(workstation?.getAttribute("aria-label")).toBe("Open Workstation, Online");
    expect(laptop?.getAttribute("aria-label")).toBe("Open Laptop, Offline");
    expect(workstation?.querySelector(".computers-row__chevron")).toBeTruthy();
    // The same machine never stands on two rows.
    expect(new Set(listRows(view).map((row) => row.dataset.computer)).size).toBe(3);
  });

  it("keeps a paired machine that is offline and leaves an unpaired one out", async () => {
    // An offline machine with a pairing credential is still one the owner can
    // reach; a record whose pairing was withdrawn is not offered at all.
    space.otherComputer.paired = true;
    const view = await openSettings("Personal Computers", "computers");
    await waitFor(() => expect(listRows(view)).toHaveLength(2));
    expect(listRows(view).map((row) => row.dataset.computer)).toEqual(["p1", "p9"]);
    expect(computerRow(view, "p9").getAttribute("aria-label")).toBe("Open Laptop, Offline");

    cleanup();
    space.otherComputer.paired = false;
    const hidden = await openSettings("Personal Computers", "computers");
    await waitFor(() => expect(listRows(hidden)).toHaveLength(1));
    expect(listRows(hidden)[0]?.dataset.computer).toBe("p1");
  });

  it("opens a machine's details and returns the keyboard to its row", async () => {
    const view = await openSettings("Personal Computers", "computers");
    await openComputer(view, "p1");

    // The page is one machine: its name first, then the facts and controls the
    // old row carried.
    expect(element(view, ".computers-detail__name").textContent).toBe("Workstation");
    expect(element(view, ".computers-detail__name").getAttribute("tabindex")).toBe("-1");
    expect(detailText(view)).toContain("Online");
    expect(detailText(view)).toContain("Local Computer · My Bots share it");
    expect(element(view, ".computer-bots__title").textContent).toBe(
      "Bots that can use this computer",
    );
    expect(element(view, ".computer-bot__row").textContent).toContain("Scout");
    expect(element(view, ".computer-device__permission")).toBeTruthy();
    expect(menuTrigger(view)).toBeTruthy();
    // The dialog's top bar names the page, and the page's own Back names the
    // list it returns to instead of implying the Settings directory.
    expect(element(view, ".settings__heading").textContent).toBe("Computer details");
    const back = sheetBack(view);
    expect(back.getAttribute("aria-label")).toBe("Back to Computers");
    await waitFor(() =>
      expect(document.activeElement).toBe(element(view, ".computers-detail__name")),
    );

    flush(() => fireEvent.click(back));
    await waitFor(() => expect(view.baseElement.querySelector(".computers-detail")).toBeNull());
    await waitFor(() => expect(document.activeElement).toBe(computerRow(view, "p1")));
    expect(element(view, ".settings__heading").textContent).toBe("Personal Computers");
    expect(view.baseElement.querySelectorAll(".computers-list .computers-row")).toHaveLength(2);
  });

  it("opens a Bot's Computer detail from its Tools page and returns to the Bot panel", async () => {
    space.computer.mcp_servers = [{ name: "alpha", state: "running", tool_count: 2 }];
    const view = await openChat();
    await openBotPanel(view);
    await openBotTab(view, "tools");
    const group = await waitFor(() => {
      const found = view.baseElement.querySelector<HTMLElement>(".bot-tools-computer");
      if (!found) throw new Error("no local tools group");
      return found;
    });
    expect(group.textContent).toContain("Local tools from Workstation");
    flush(() =>
      fireEvent.click(within(group).getByRole("button", { name: "Open Workstation settings" })),
    );
    await waitFor(() =>
      expect(view.baseElement.querySelector('.computers-detail[data-computer="p1"]')).toBeTruthy(),
    );
    expect(element(view, ".computers-detail__name").textContent).toBe("Workstation");
    expect(element(view, ".settings")).toBeTruthy();
    flush(() => fireEvent.click(element(view, ".dialog__close")));
    await waitFor(() => expect(view.baseElement.querySelector(".settings")).toBeNull());
    expect(element(view, ".bot-panel").getAttribute("data-bot-section")).toBe("tools");
  });

  it("saves a Computer MCP server from Settings and shows it on the Bot's Tools page", async () => {
    const view = await openSettings("Personal Computers", "computers");
    await openComputer(view, "p1");
    const detailNow = () => element<HTMLElement>(view, ".computers-detail");
    expect(detailNow().querySelector(".computer-mcp")).toBeNull();
    const summary = detailNow().querySelector<HTMLElement>(".computer-advanced > summary");
    if (!summary) throw new Error("no Advanced fold");
    flush(() => fireEvent.click(summary));
    flush(() => fireEvent.click(within(detailNow()).getByRole("button", { name: "Add server" })));
    await waitFor(() => expect(field<HTMLInputElement>(view, "mcp_server_name")).toBeTruthy());
    type(view, "mcp_server_name", "alpha");
    type(view, "mcp_server_command", "node");
    type(view, "mcp_server_args", "server.js");
    press(view, "Save");
    await waitFor(() => {
      const frame = space.frames.find((entry) => entry.name === "computer_mcp_config_set");
      expect(frame?.args).toEqual({
        computer: "p1",
        servers: [{ name: "alpha", command: "node", args: ["server.js"] }],
      });
    });
    await waitFor(() => expect(detailNow().textContent).toContain("alpha"));
    flush(() => fireEvent.click(element(view, ".dialog__close")));
    await waitFor(() => expect(view.baseElement.querySelector(".settings")).toBeNull());
    await openBotPanel(view);
    await openBotTab(view, "tools");
    await waitFor(() => {
      const group = view.baseElement.querySelector<HTMLElement>(".bot-tools-computer");
      expect(group?.textContent).toContain("Local tools from Workstation");
      expect(group?.textContent).toContain("alpha");
    });
  });

  it("steps from a machine's details back to the list and the directory on a phone", async () => {
    mobile();
    const view = renderApp();
    await openComputers(view);
    await waitFor(() => expect(listRows(view)).toHaveLength(2));
    expect(element(view, ".dialog__title").textContent).toBe("Personal Computers");
    expect(sheetBack(view).getAttribute("aria-label")).toBe("Back to Settings");

    await openComputer(view, "p1");
    expect(element(view, ".dialog__title").textContent).toBe("Computer details");
    expect(sheetBack(view).getAttribute("aria-label")).toBe("Back to Computers");
    await waitFor(() =>
      expect(document.activeElement).toBe(element(view, ".computers-detail__name")),
    );

    // Escape is the one page Back: it closes the machine's details, not the
    // whole sheet.
    flush(() => fireEvent.keyDown(document, { key: "Escape" }));
    await waitFor(() => expect(view.baseElement.querySelector(".computers-detail")).toBeNull());
    await waitFor(() => expect(document.activeElement).toBe(computerRow(view, "p1")));
    expect(element(view, ".dialog__title").textContent).toBe("Personal Computers");

    // The head's Back does the same and leaves the keyboard on the row.
    await openComputer(view, "p1");
    flush(() => fireEvent.click(sheetBack(view)));
    await waitFor(() => expect(view.baseElement.querySelector(".computers-detail")).toBeNull());
    await waitFor(() => expect(document.activeElement).toBe(computerRow(view, "p1")));

    // The list's own Back ends the section; the directory row takes the
    // keyboard back.
    flush(() => fireEvent.click(sheetBack(view)));
    await waitFor(() => expect(element(view, ".settings__nav")).toBeTruthy());
    await waitFor(() =>
      expect(document.activeElement).toBe(settingsSection(view, "Personal Computers", "computers")),
    );
  });

  it("asks for a Computer's word before it says what the shell runs as", async () => {
    // A Space that restarted has not heard from this Computer yet: nothing is
    // known about its machine, so the summary asks rather than claiming either
    // a fence or the machine user's own rights.
    space.computer.sandboxed = null;
    const view = await openSettings("Personal Computers", "computers");
    await openComputer(view, "p1");

    expect(detailText(view)).toContain("Not yet confirmed");
    expect(detailText(view)).not.toContain("Shell runs as the machine user");
    expect(detailText(view)).not.toContain("Only its working directory");
    await drain();
  });

  it("says what a Windows Computer's shell really runs as", async () => {
    // An online Windows Local daemon serves no fence: it runs the Bot's shell
    // with the machine user's own rights, so a summary that named the Bot's
    // folders would describe a fence that is not there.
    space.computer.sandboxed = false;
    space.computer.supports_grants = false;
    space.computer.supports_full_access = false;
    const view = await openSettings("Personal Computers", "computers");
    await openComputer(view, "p1");

    expect(detailText(view)).toContain("Shell runs as the machine user");
    // The Bot's own details panel names the folder it works in and the policy
    // that decides what asks, not the retired grant and full-access panels.
    flush(() => fireEvent.click(element(view, ".dialog__close")));
    await waitFor(() => expect(view.baseElement.querySelector(".settings")).toBeNull());
    flush(() => fireEvent.click(element(view, ".roster__row")));
    await openBotPanel(view);
    await openBotTab(view, "computer");
    await waitFor(() => expect(anyPanelText(view, "What it may do")).toContain("Execution policy"));
    const panel = anyPanelText(view, "What it may do");
    expect(panel).toContain("Ask once");
    expect(panel).not.toContain("Read & write folders");
    expect(panel).not.toContain("Allow writes everywhere");
    expect(panel).not.toContain("Full access is on.");
    // The Computer section names the Bot's own folder, read-only.
    expect(anyPanelText(view, "Computer")).toContain("/w/b1");
    await drain();
  });

  it("shows a native Local Bot's folder read-only and opens Approvals", async () => {
    space.computer.sandboxed = false;
    space.computer.supports_grants = false;
    space.computer.supports_full_access = false;
    space.bot.workspace_dir = "Scout";
    const view = await openChat();
    await openBotPanel(view);
    await openBotTab(view, "computer");
    const panel = element<HTMLElement>(view, ".bot-panel");
    // The Bot's folder is its Computer's Workspace joined with its locked name,
    // shown read-only: no per-Bot folder form exists.
    await waitFor(() => expect(anyPanelText(view, "Computer")).toContain("/w/Scout"));
    expect(panel.querySelector('input[name="bot_working_dir"]')).toBeNull();
    expect(within(panel).queryByRole("button", { name: "Save folder" })).toBeNull();

    // The policy row's link lands on Settings → Approvals over the open Chat.
    flush(() =>
      fireEvent.click(
        within(panel).getByRole("button", { name: "Change in Settings → Approvals" }),
      ),
    );
    await waitFor(() => expect(element(view, ".settings")).toBeTruthy());
    expect(element(view, ".settings__pane").getAttribute("aria-label")).toBe("Approvals");
  });

  it("changes a Local Computer's working directory and says where new files go", async () => {
    const view = await openSettings("Personal Computers", "computers");
    await openComputer(view, "p1");
    // The detail page shows the Computer's path with one change control.
    expect(detailText(view)).toContain("/w");
    press(view, "Change");
    type(view, "computer_workspace", "/projects/tickets");
    press(view, "Save");
    await waitFor(() =>
      expect(space.computerUpdates).toEqual([{ computer: "p1", workspace: "/projects/tickets" }]),
    );
    // The calm note above the pane names both directories.
    await waitFor(() =>
      expect(view.baseElement.querySelector(".dialog__note")?.textContent).toBe(
        "New files will now be saved in /projects/tickets. Existing files stay in /w.",
      ),
    );
    expect(detailText(view)).toContain("/projects/tickets");
    expect(view.baseElement.querySelector('input[name="computer_workspace"]')).toBeNull();
    await drain();
  });

  it("creates a shared Hosted Computer and opens its details", async () => {
    space.computersCapability.desktops = true;
    const view = await openSettings("Personal Computers", "computers");

    // The form asks for a name and who may use it, and waits for the name.
    openHostedCreate(view);
    await waitFor(() => expect(button(view, "Create Hosted Computer").disabled).toBe(true));

    type(view, "computer_name", "Build Box");
    const sharing = element(view, 'fieldset[aria-label="Sharing"]');
    const sharedBtn = Array.from(sharing.querySelectorAll<HTMLButtonElement>("button")).find(
      (item) => item.textContent?.trim() === "My Bots share it",
    );
    if (!sharedBtn) throw new Error("missing shared button");
    flush(() => fireEvent.click(sharedBtn));
    await waitFor(() => expect(button(view, "Create Hosted Computer").disabled).toBe(false));

    press(view, "Create Hosted Computer");
    await waitFor(() =>
      expect(space.computerCreates).toEqual([{ name: "Build Box", sharing: "shared" }]),
    );
    // The new Computer joins the list, and its own page says what it is.
    const created = await waitFor(() => {
      const found = listRows(view).find((row) => row.textContent?.includes("Build Box"));
      if (!found) throw new Error("the created Computer is not listed yet");
      return found;
    });
    await waitFor(() =>
      expect(element(view, ".dialog__note").textContent).toBe("Hosted Computer created"),
    );
    await openComputer(view, created.dataset.computer as string);
    expect(detailText(view)).toContain("Hosted Computer");
    expect(detailText(view)).toContain("My Bots share it");

    // Adding closed the form; a second Computer starts from the header again
    // with a name of its own.
    flush(() => fireEvent.click(sheetBack(view)));
    await waitFor(() => expect(view.baseElement.querySelector(".computers-detail")).toBeNull());
    openHostedCreate(view);
    expect(field<HTMLInputElement>(view, "computer_name").value).toBe("");
  });

  it("hides Hosted Computer creation when this Space runs no managed Hosted Computers", async () => {
    space.computers = [space.hostedComputer];
    const view = await openSettings("Personal Computers", "computers");

    await waitFor(() => expect(view.baseElement.textContent).toContain("No Computer added yet"));
    expect(view.baseElement.querySelector('[name="pairing_code"]')).toBeNull();
    // The choice of how to connect simply has no Hosted option at all.
    openAdd(view);
    expect(
      within(view.baseElement).getByRole("button", {
        name: "Add another computer or server (command line)",
      }),
    ).toBeTruthy();
    expect(
      within(view.baseElement).queryByRole("button", { name: "Create a Hosted Computer" }),
    ).toBeNull();
  });

  it("leads a browser's Add page with the desktop app, then the command line", async () => {
    const view = await openSettings("Personal Computers", "computers");
    openAdd(view);

    const options = [...view.baseElement.querySelectorAll(".computers-add__options > *")];
    expect(options[0]?.classList.contains("computers-add__option--recommended")).toBe(true);
    expect(view.baseElement.textContent).toContain("Add this computer (recommended)");
    expect(view.baseElement.textContent).toContain("no command line needed");
    const download = within(view.baseElement).getByRole("link", {
      name: /Download Neha for desktop/,
    });
    expect(download.getAttribute("href")).toBe("https://github.com/suraciii/neha/releases");

    flush(() =>
      fireEvent.click(
        within(view.baseElement).getByRole("button", {
          name: "Add another computer or server (command line)",
        }),
      ),
    );
    expect(view.baseElement.querySelector(".command-snippet__code")?.textContent).toBe(
      `neha computer pair --space ${location.origin}`,
    );
    expect(view.baseElement.textContent).toContain("neha computer service install");
    expect(view.baseElement.textContent).toContain("neha computer run");
  });

  it("opens a newly paired Computer's details with its granted Bot and offline next step", async () => {
    const view = await openSettings("Personal Computers", "computers");
    openAdd(view);
    flush(() =>
      fireEvent.click(
        within(view.baseElement).getByRole("button", {
          name: "Add another computer or server (command line)",
        }),
      ),
    );
    flush(() =>
      fireEvent.input(field<HTMLInputElement>(view, "pairing_code"), {
        target: { value: "ABCD-2345" },
      }),
    );
    press(view, "Add computer");

    await waitFor(() => expect(space.computerAdds).toEqual([{ code: "ABCD-2345" }]));
    const detail = await waitFor(() => element<HTMLElement>(view, ".computers-detail"));
    expect(detail.querySelector(".computers-detail__name")?.textContent).toBe("Paired Computer");
    expect(detail.textContent).toContain("This computer is offline. On that machine, run");
    expect(detail.textContent).toContain("neha computer service install");
    expect(detail.textContent).toContain("Scout");
    expect(element(view, ".dialog__note").textContent).toBe("Computer added");
  });

  it("lets an Admin set the Space's Hosted Computer quotas", async () => {
    space.computersCapability = {
      desktops: true,
      limit: 3,
      used: 0,
      space_limit: 10,
      space_used: 0,
      always_on: false,
    };
    space.adminComputers = [
      {
        id: "c1",
        owner: "u3",
        owner_name: "Linus",
        name: "Linus Box",
        space: false,
        online: true,
        screen: true,
        asleep: false,
        starting: false,
        bots: [],
      },
    ];
    const view = await openSettings("Space Computers", "space-computers");

    await waitFor(() =>
      expect(anyPanelText(view, "Space Computers")).toContain("Hosted Computer limits"),
    );
    expect(anyPanelText(view, "Space Computers")).toContain("Per member");
    expect(anyPanelText(view, "Space Computers")).toContain("3 computers");
    expect(anyPanelText(view, "Space Computers")).toContain("Entire Space");
    expect(anyPanelText(view, "Space Computers")).toContain("10 computers");
    press(view, "Change limits");
    await waitFor(() =>
      expect(view.baseElement.querySelector('[name="desktop_quotas_per_user"]')).toBeTruthy(),
    );
    await waitFor(() =>
      expect(document.activeElement).toBe(field<HTMLInputElement>(view, "desktop_quotas_per_user")),
    );
    expect(field<HTMLInputElement>(view, "desktop_quotas_per_user").value).toBe("3");
    expect(field<HTMLInputElement>(view, "desktop_quotas_per_space").value).toBe("10");

    type(view, "desktop_quotas_per_user", "0");
    await waitFor(() => expect(button(view, "Save").disabled).toBe(true));
    type(view, "desktop_quotas_per_user", "1");
    type(view, "desktop_quotas_per_space", "2");
    await waitFor(() => expect(button(view, "Save").disabled).toBe(false));

    fireEvent.keyDown(field<HTMLInputElement>(view, "desktop_quotas_per_space"), {
      key: "Enter",
    });
    await waitFor(() =>
      expect(space.spaceQuotasUpdates).toEqual([{ desktops_per_user: 1, desktops_per_space: 2 }]),
    );
    await waitFor(() => expect(anyPanelText(view, "Space Computers")).toContain("1 computer"));
    await waitFor(() => expect(anyPanelText(view, "Space Computers")).toContain("2 computers"));
    await waitFor(() =>
      expect(element(view, ".dialog__note").textContent).toBe("Hosted Computer limits saved"),
    );
    await waitFor(() => expect(document.activeElement).toBe(button(view, "Change limits")));
  });

  it("does not show Hosted Computer quotas to a Member", async () => {
    space.account.is_admin = false;
    space.account.role = "member";
    space.users = space.users.map((user) =>
      user.id === space.account.id ? { ...user, role: "member" } : user,
    );
    space.computersCapability = {
      desktops: true,
      limit: 3,
      used: 0,
      space_limit: 10,
      space_used: 0,
      always_on: false,
    };
    const view = await openSettings("Personal Computers", "computers");

    openHostedCreate(view);
    await waitFor(() =>
      expect(anyPanelText(view, "Personal Computers")).toContain("0 of 3 Hosted Computers used"),
    );
    expect(view.baseElement.textContent).not.toContain("Hosted Computer limits");
    expect(view.baseElement.textContent).not.toContain("Change limits");
    expect(view.baseElement.querySelector(".admin-computers")).toBeNull();
    // A Member reads Personal Computers, not Space Computers or its inventory.
    expect(view.baseElement.querySelectorAll(".settings__item")).toHaveLength(9);
    expect(
      settingsSection(view, "Personal Computers", "computers").getAttribute("aria-current"),
    ).toBe("page");
    expect(
      view.baseElement.querySelector('.settings__item[data-section="space-computers"]'),
    ).toBeNull();
    expect(space.asked).not.toContain("computer_admin_inventory");
  });

  it("reads Hosted Computer quotas again when another Admin changes them", async () => {
    space.computersCapability = {
      desktops: true,
      limit: 3,
      used: 0,
      space_limit: 10,
      space_used: 0,
      always_on: false,
    };
    const view = await openSettings("Space Computers", "space-computers");
    await waitFor(() => expect(anyPanelText(view, "Space Computers")).toContain("3 computers"));
    expect(anyPanelText(view, "Space Computers")).toContain("10 computers");

    space.computersCapability.limit = 1;
    space.computersCapability.space_limit = 2;
    record("neha.space.quotas_updated", { desktops_per_user: 1, desktops_per_space: 2 });

    await waitFor(() => expect(anyPanelText(view, "Space Computers")).toContain("1 computer"));
    await waitFor(() => expect(anyPanelText(view, "Space Computers")).toContain("2 computers"));
  });

  it("force-stops a managed Computer after a second press", async () => {
    space.computersCapability = {
      desktops: true,
      limit: 3,
      used: 0,
      space_limit: 10,
      space_used: 0,
      always_on: false,
    };
    space.adminComputers = [
      {
        id: "c1",
        owner: "u3",
        owner_name: "Linus",
        name: "Linus Box",
        space: false,
        online: true,
        screen: true,
        asleep: false,
        starting: false,
        bots: [{ id: "b9", name: "Quill" }],
      },
    ];
    const view = await openSettings("Space Computers", "space-computers");

    await waitFor(() => expect(view.baseElement.querySelector(".admin-computers")).toBeTruthy());
    const block = () => {
      const found = view.baseElement.querySelector<HTMLElement>(".admin-computers");
      if (found === null) throw new Error("no Managed Computers block");
      return found;
    };
    const adminButton = (text: string) => {
      const found = Array.from(block().querySelectorAll<HTMLButtonElement>("button")).find(
        (known) => known.textContent?.trim() === text,
      );
      if (!found) throw new Error(`no ${text} button in Managed Computers`);
      return found;
    };

    fireEvent.click(adminButton("Stop"));
    await waitFor(() => expect(adminButton("Stop this Hosted Computer?")).toBeTruthy());
    fireEvent.click(adminButton("Stop this Hosted Computer?"));
    await waitFor(() => expect(space.adminStops).toEqual(["c1"]));
    await waitFor(() => expect(block().textContent).toContain("Asleep"));
    await waitFor(() =>
      expect(element(view, ".dialog__note").textContent).toBe("Hosted Computer stopped"),
    );
  });

  it("refreshes the Admin inventory when Space Computers reopens after personal writes", async () => {
    space.computersCapability = {
      desktops: true,
      limit: 3,
      used: 0,
      space_limit: 10,
      space_used: 0,
      always_on: false,
    };
    space.adminComputers = [];
    const view = await openSettings("Personal Computers", "computers");

    expect(space.asked).not.toContain("computer_admin_inventory");
    openHostedCreate(view);
    type(view, "computer_name", "Work");
    const inventoryReads = () =>
      space.asked.filter((name) => name === "computer_admin_inventory").length;
    const beforeCreate = inventoryReads();
    press(view, "Create Hosted Computer");
    await waitFor(() =>
      expect(space.computerCreates).toEqual([{ name: "Work", sharing: "exclusive" }]),
    );
    await waitFor(() =>
      expect(element(view, ".dialog__note").textContent).toBe("Hosted Computer created"),
    );
    expect(inventoryReads()).toBe(beforeCreate);
    flush(() => fireEvent.click(settingsSection(view, "Space Computers", "space-computers")));
    await waitFor(() =>
      expect(view.baseElement.querySelector(".admin-computers")?.textContent).toContain("Work"),
    );
    flush(() => fireEvent.click(settingsSection(view, "Personal Computers", "computers")));
    const work = await waitFor(() => {
      const found = listRows(view).find(
        (row) => row.querySelector(".computers-row__name")?.textContent === "Work",
      );
      if (!found) throw new Error("Work is not listed yet");
      return found;
    });
    await openComputer(view, work.dataset.computer as string);

    const beforeDelete = inventoryReads();
    flush(() => fireEvent.click(removalButton(view, /^Delete Work$/)));
    await waitFor(() => expect(button(view, "Delete Work?")).toBeTruthy());
    press(view, "Delete Work?");
    await waitFor(() => expect(space.computerDeletes.length).toBe(1));
    await waitFor(() =>
      expect(element(view, ".dialog__note").textContent).toBe("Hosted Computer deleted"),
    );
    expect(inventoryReads()).toBe(beforeDelete);
    flush(() => fireEvent.click(settingsSection(view, "Space Computers", "space-computers")));
    await waitFor(() =>
      expect(view.baseElement.querySelector(".admin-computers")?.textContent).toContain(
        "No managed Computers yet.",
      ),
    );
  });

  it("refreshes Managed Computers when another client changes one", async () => {
    space.computersCapability = {
      desktops: true,
      limit: 3,
      used: 0,
      space_limit: 10,
      space_used: 0,
      always_on: false,
    };
    space.adminComputers = [];
    const view = await openSettings("Space Computers", "space-computers");
    await waitFor(() => expect(view.baseElement.querySelector(".admin-computers")).toBeTruthy());

    space.adminComputers = [
      {
        id: "remote",
        owner: "u3",
        owner_name: "Linus",
        name: "Remote Box",
        space: false,
        online: true,
        screen: true,
        asleep: false,
        starting: false,
        bots: [],
      },
    ];
    record("neha.computer.created", {
      computer: "remote",
      owner: "u3",
      kind: "hosted",
      name: "Remote Box",
    });

    await waitFor(() =>
      expect(view.baseElement.querySelector(".admin-computers")?.textContent).toContain(
        "Remote Box",
      ),
    );
  });

  it("reloads Managed Computers when the section opens again", async () => {
    space.computersCapability = {
      desktops: true,
      limit: 3,
      used: 0,
      space_limit: 10,
      space_used: 0,
      always_on: false,
    };
    space.adminComputers = [];
    const view = await openSettings("Space Computers", "space-computers");
    await waitFor(() => expect(view.baseElement.querySelector(".admin-computers")).toBeTruthy());

    flush(() => fireEvent.click(settingsSection(view, "Models")));
    await waitFor(() =>
      expect(view.baseElement.querySelector('[name="computer_name"]')).toBeNull(),
    );
    space.adminComputers = [
      {
        id: "switched",
        owner: "u3",
        owner_name: "Linus",
        name: "Switched Box",
        space: false,
        online: true,
        screen: true,
        asleep: false,
        starting: false,
        bots: [],
      },
    ];
    flush(() => fireEvent.click(settingsSection(view, "Space Computers", "space-computers")));
    await waitFor(() =>
      expect(view.baseElement.querySelector(".admin-computers")?.textContent).toContain(
        "Switched Box",
      ),
    );
  });

  it("wakes, stops, and deletes an empty Desktop", async () => {
    const desktop = {
      ...space.hostedComputer,
      id: "d1",
      name: "Build Box",
      space: false,
      screen: true,
      online: false,
      asleep: true,
      starting: false,
    };
    space.computers = [desktop];
    space.computersCapability = {
      desktops: true,
      limit: 3,
      used: 0,
      space_limit: 10,
      space_used: 0,
      always_on: false,
    };
    const view = await openSettings("Personal Computers", "computers");
    await openComputer(view, "d1");

    await waitFor(() => expect(detailText(view)).toContain("Asleep"));

    await openComputerMenu(view);
    fireEvent.click(menuButton("Wake"));
    await waitFor(() => expect(space.computerWakes).toEqual(["d1"]));
    await waitFor(() => expect(detailText(view)).toContain("Setting up"));

    await openComputerMenu(view);
    fireEvent.click(menuButton("Stop"));
    await waitFor(() => expect(button(view, "Stop Build Box?")).toBeTruthy());
    expect(space.computerStops).toEqual([]);
    press(view, "Stop Build Box?");
    await waitFor(() => expect(space.computerStops).toEqual(["d1"]));
    await waitFor(() => expect(detailText(view)).toContain("Asleep"));

    // Deleting a Desktop is not reversible, so it arms on the first press.
    await waitFor(() => expect(removalButton(view, /^Delete Build Box$/).disabled).toBe(false));
    flush(() => fireEvent.click(removalButton(view, /^Delete Build Box$/)));
    await waitFor(() => expect(button(view, "Delete Build Box?")).toBeTruthy());
    expect(space.computerDeletes).toEqual([]);
    press(view, "Delete Build Box?");
    await waitFor(() => expect(space.computerDeletes).toEqual(["d1"]));
    await waitFor(() => expect(view.baseElement.querySelector(".computers-detail")).toBeNull());
    // It was the only machine: the list says how to add one instead of drawing
    // an empty row.
    await waitFor(() => expect(view.baseElement.textContent).toContain("No Computer added yet"));
    expect(view.baseElement.textContent).not.toContain("Build Box");
  });

  it("keeps the Computer menu keyboard focus inside Settings", async () => {
    space.hostedComputer.space = false;
    space.hostedComputer.name = "Build Box";
    const view = await openSettings("Personal Computers", "computers");
    await openComputer(view, "p5");
    const trigger = await openComputerMenu(view);
    const items = Array.from(
      document.querySelectorAll<HTMLButtonElement>(".action-menu [role='menuitem']"),
    );
    expect(items.length).toBeGreaterThan(1);
    const first = items[0];
    const second = items[1];
    if (!first || !second) throw new Error("no keyboard menu items");
    await waitFor(() => expect(document.activeElement).toBe(first));
    fireEvent.keyDown(first, { key: "ArrowDown" });
    expect(document.activeElement).toBe(second);
    fireEvent.keyDown(second, { key: "Escape" });
    await waitFor(() => expect(document.activeElement).toBe(trigger));
  });

  it("renames a Desktop in its details", async () => {
    const desktop = {
      ...space.hostedComputer,
      id: "d4",
      name: "Work",
      space: false,
      screen: true,
      online: false,
      asleep: true,
      starting: false,
    };
    space.computers = [desktop];
    space.computersCapability = {
      desktops: true,
      limit: 3,
      used: 0,
      space_limit: 10,
      space_used: 0,
      always_on: false,
    };
    const view = await openSettings("Personal Computers", "computers");
    await openComputer(view, "d4");

    await openComputerMenu(view);
    flush(() => fireEvent.click(menuButton("Rename")));
    await waitFor(() =>
      expect(view.baseElement.querySelector('[name="computer_rename"]')).toBeTruthy(),
    );
    await waitFor(() =>
      expect(document.activeElement).toBe(field<HTMLInputElement>(view, "computer_rename")),
    );
    expect(field<HTMLInputElement>(view, "computer_rename").value).toBe("Work");

    type(view, "computer_rename", "   ");
    await waitFor(() => expect(button(view, "Save").disabled).toBe(true));
    type(view, "computer_rename", "Work 2");
    await waitFor(() => expect(button(view, "Save").disabled).toBe(false));

    fireEvent.keyDown(field<HTMLInputElement>(view, "computer_rename"), {
      key: "Enter",
    });
    await waitFor(() =>
      expect(space.computerRenames).toEqual([{ computer: "d4", name: "Work 2" }]),
    );
    await waitFor(() =>
      expect(element(view, ".computers-detail__name").textContent).toBe("Work 2"),
    );
    await waitFor(() =>
      expect(view.baseElement.querySelector('[name="computer_rename"]')).toBeNull(),
    );
    await waitFor(() => expect(document.activeElement).toBe(menuTrigger(view)));

    // The list carries the name the detail page saved.
    flush(() => fireEvent.click(sheetBack(view)));
    await waitFor(() => expect(computerRow(view, "d4").textContent).toContain("Work 2"));
  });

  it("cancels a Desktop rename with Escape and keeps Settings open", async () => {
    const desktop = {
      ...space.hostedComputer,
      id: "d5",
      name: "Work",
      space: false,
      screen: true,
      online: false,
      asleep: true,
      starting: false,
    };
    space.computers = [desktop];
    space.computersCapability = {
      desktops: true,
      limit: 3,
      used: 0,
      space_limit: 10,
      space_used: 0,
      always_on: false,
    };
    const view = await openSettings("Personal Computers", "computers");
    await openComputer(view, "d5");

    const trigger = await openComputerMenu(view);
    flush(() => fireEvent.click(menuButton("Rename")));
    await waitFor(() =>
      expect(view.baseElement.querySelector('[name="computer_rename"]')).toBeTruthy(),
    );
    fireEvent.keyDown(field<HTMLInputElement>(view, "computer_rename"), {
      key: "Escape",
    });

    await waitFor(() =>
      expect(view.baseElement.querySelector('[name="computer_rename"]')).toBeNull(),
    );
    expect(element(view, ".settings")).toBeTruthy();
    expect(space.computerRenames).toEqual([]);
    await waitFor(() => expect(document.activeElement).toBe(trigger));
  });

  it("opens a Bot's Chat and Screen from its Desktop details", async () => {
    space.hostedComputer.space = false;
    space.bot.computer = "p5";
    space.computersCapability = {
      desktops: true,
      limit: 3,
      used: 0,
      space_limit: 10,
      space_used: 0,
      always_on: false,
    };
    const view = await openSettings("Personal Computers", "computers");
    await openComputer(view, "p5");

    flush(() =>
      fireEvent.click(
        within(view.baseElement).getByRole("button", { name: "Show what Scout can access" }),
      ),
    );
    const open = within(view.baseElement).getByRole("button", { name: "Open Scout's screen" });
    fireEvent.click(open);

    await waitFor(() => expect(view.baseElement.querySelector(".settings")).toBeNull());
    await waitFor(() => expect(element(view, ".chat__name-text").textContent).toBe("Scout"));
    await waitFor(() => expect(view.baseElement.querySelector(".chat__screen--open")).toBeTruthy());
  });

  it("makes an exclusive Hosted Computer shared", async () => {
    space.hostedComputer.space = false;
    space.hostedComputer.sharing = "exclusive";
    const view = await openSettings("Personal Computers", "computers");
    await openComputer(view, "p5");

    expect(detailText(view)).toContain("Hosted Computer");
    expect(detailText(view)).toContain("One Bot only");
    // Only an exclusive Hosted Computer offers the change.
    await openComputerMenu(view);
    fireEvent.click(menuButton("Share with my Bots"));
    await waitFor(() =>
      expect(space.computerUpdates).toEqual([{ computer: "p5", sharing: "shared" }]),
    );
    await waitFor(() =>
      expect(element(view, ".dialog__note").textContent).toBe(
        "This Computer now takes any of your Bots",
      ),
    );
    // The page and the action follow the sharing the Space now holds.
    await waitFor(() => expect(detailText(view)).toContain("My Bots share it"));
    expect(detailText(view)).not.toContain("One Bot only");
    expect(
      Array.from(view.baseElement.querySelectorAll("button")).some(
        (button) => button.textContent?.trim() === "Share with my Bots",
      ),
    ).toBe(false);
  });

  it("names every Computer it lists, even one with no workspace", async () => {
    // A Computer the User paired does not always name a workspace. The list
    // names it by the name the Space gave it rather than by that path, so no
    // row is a blank, and its details still say what it is.
    space.computer.workspace = "";
    space.otherComputer.workspace = "";
    const view = await openSettings("Personal Computers", "computers");

    await waitFor(() => expect(listRows(view)).toHaveLength(2));
    expect(
      listRows(view).map((row) => row.querySelector(".computers-row__name")?.textContent),
    ).toEqual(["Workstation", "Laptop"]);
    expect(computerRow(view, "p1").textContent).toContain("Online");
    expect(computerRow(view, "p9").textContent).toContain("Offline");

    await openComputer(view, "p1");
    expect(detailText(view)).toContain("Local Computer");
    expect(detailText(view)).toContain("My Bots share it");
    expect(detailText(view)).toContain("Online");
    flush(() => fireEvent.click(sheetBack(view)));
    await waitFor(() => expect(view.baseElement.querySelector(".computers-detail")).toBeNull());

    await openComputer(view, "p9");
    expect(detailText(view)).toContain("Offline");
  });

  it("resets a Hosted Computer from its details", async () => {
    space.bot.computer = "p1";
    space.hostedComputer.space = false;
    const view = await openSettings("Personal Computers", "computers");

    // Only a Hosted Computer offers a reset: a Local one belongs to its machine.
    await openComputer(view, "p1");
    await openComputerMenu(view);
    expect(() => menuButton("Reset working directory")).toThrow();
    fireEvent.keyDown(menuButton("Rename"), { key: "Escape" });
    await waitFor(() => expect(document.activeElement).toBe(menuTrigger(view)));
    flush(() => fireEvent.click(sheetBack(view)));
    await waitFor(() => expect(view.baseElement.querySelector(".computers-detail")).toBeNull());

    await openComputer(view, "p5");
    await openComputerMenu(view);
    flush(() => fireEvent.click(menuButton("Reset working directory")));
    // The first press only arms it, and says what it clears.
    expect(space.resets).toHaveLength(0);
    await waitFor(() => expect(button(view, "Reset Space Computer?")).toBeTruthy());

    press(view, "Reset Space Computer?");
    await waitFor(() => expect(space.resets).toEqual(["p5"]));
    await waitFor(() =>
      expect(element(view, ".dialog__note").textContent).toBe("Working directory cleared"),
    );
  });

  it("removes a Local Computer from the named Space and hides it from the list", async () => {
    space.hostedComputer.space = false;
    const view = renderApp({ deployment: { space_name: "Core Space" } });
    await openComputers(view);
    await openComputer(view, "p1");

    // Only a Local Computer has a credential to withdraw, and the action is
    // its own bottom line rather than a menu item beside harmless edits.
    await openComputerMenu(view);
    expect(() => menuButton("Remove from Core Space")).toThrow();
    fireEvent.keyDown(menuButton("Rename"), { key: "Escape" });
    await waitFor(() => expect(document.activeElement).toBe(menuTrigger(view)));
    expect(removalButton(view, /^Remove from Core Space/).textContent).toBe(
      "Remove from Core Space",
    );

    flush(() => fireEvent.click(removalButton(view, /^Remove from Core Space/)));
    expect(space.revoked).toHaveLength(0);
    await waitFor(() => expect(button(view, "Remove from Core Space")).toBeTruthy());
    expect(view.baseElement.textContent).toContain(
      "After removal, this computer disconnects from the current Space. Move these Bots to another computer before their computer actions can work again: Scout.",
    );

    press(view, "Remove from Core Space");
    await waitFor(() => expect(space.revoked).toEqual(["p1"]));
    await waitFor(() =>
      expect(element(view, ".dialog__note").textContent).toBe("Computer removed"),
    );
    // The record keeps its Bots and Workspace but leaves the current list.
    expect(space.computer.paired).toBe(false);
    await waitFor(() => expect(view.baseElement.querySelector(".computers-detail")).toBeNull());
    expect(() => computerRow(view, "p1")).toThrow();
  });

  it("renames a Local Computer across the Space, never as a browser-only note", async () => {
    const view = await openSettings("Personal Computers", "computers");
    await openComputer(view, "p1");
    await openComputerMenu(view);
    flush(() => fireEvent.click(menuButton("Rename")));
    await waitFor(() =>
      expect(view.baseElement.querySelector('[name="computer_rename"]')).toBeTruthy(),
    );
    type(view, "computer_rename", "Ada's PC");
    fireEvent.keyDown(field<HTMLInputElement>(view, "computer_rename"), { key: "Enter" });
    await waitFor(() =>
      expect(space.computerRenames).toEqual([{ computer: "p1", name: "Ada's PC" }]),
    );
    await waitFor(() => expect(document.activeElement).toBe(menuTrigger(view)));

    await waitFor(() =>
      expect(element(view, ".computers-detail__name").textContent).toBe("Ada's PC"),
    );
    expect((space.computer as { name: string }).name).toBe("Ada's PC");
    expect(localStorage.getItem("neha.computerAlias.u1.p1")).toBeNull();
    flush(() => fireEvent.click(sheetBack(view)));
    await waitFor(() => expect(computerRow(view, "p1").textContent).toContain("Ada's PC"));
  });
});

describe("terminal sign-in", () => {
  useView();

  it("opens terminal sign-in from Account in place and holds no code field", async () => {
    const view = await openLocalSettings("Account");

    expect(element(view, ".settings-section__title").textContent).toBe("Account & security");
    expect(view.baseElement.querySelector('input[name="device_code"]')).toBeNull();
    expect(() => button(view, "Approve sign-in")).toThrow();
    flush(() => fireEvent.click(button(view, "Show sign-in command")));
    expect(view.baseElement.textContent).toContain(
      "Run this command in a terminal that is not signed in.",
    );
    expect(view.baseElement.querySelector('a[href="/device"]')).toBeNull();
    flush(() => fireEvent.click(button(view, "Enter a code")));
    await waitFor(() => expect(view.baseElement.querySelector(".terminal-approval")).toBeTruthy());
    expect(view.baseElement.querySelector(".settings")).toBeNull();
    expect(location.pathname).toBe("/device");
    expect(location.search).toBe("");
    expect(space.deviceApprovals).toEqual([]);
  });

  it("enters the workspace when Back leaves the device page", async () => {
    const view = await openLocalSettings("Account");
    flush(() => fireEvent.click(button(view, "Enter a code")));
    await waitFor(() => expect(view.baseElement.querySelector(".terminal-approval")).toBeTruthy());

    const release = space.holdCommand("bot_list");
    try {
      history.back();
      await waitFor(() => expect(space.holds.bot_list).toHaveLength(0));
      // Back is a real entry: the workspace reads again before its shell shows.
      expect(view.baseElement.querySelector(".boot")).toBeTruthy();
      expect(view.baseElement.querySelector(".terminal-approval")).toBeNull();
      expect(view.baseElement.querySelector(".settings")).toBeNull();
    } finally {
      release();
    }
    await waitFor(() => expect(view.baseElement.querySelector("form.composer")).toBeTruthy());
    expect(location.pathname).toBe("/");
    expect(space.asked).toContain("bot_list");
    expect(space.asked).toContain("chat_list");
    expect(space.asked).toContain("computer_list");
  });

  it("keeps the workspace before the device page in phone history", async () => {
    mobile();
    const view = await openLocalSettings("Account");
    const before = history.length;
    flush(() => fireEvent.click(button(view, "Enter a code")));
    await waitFor(() => expect(view.baseElement.querySelector(".terminal-approval")).toBeTruthy());
    expect(history.length).toBe(before + 1);

    const release = space.holdCommand("bot_list");
    try {
      history.back();
      await waitFor(() => expect(space.holds.bot_list).toHaveLength(0));
      expect(view.baseElement.querySelector(".boot")).toBeTruthy();
    } finally {
      release();
    }
    await waitFor(() => expect(view.baseElement.querySelector(".app")).toBeTruthy());
    expect(location.pathname).toBe("/");
    expect(view.baseElement.querySelector(".settings")).toBeNull();
    expect(view.baseElement.querySelector(".terminal-approval")).toBeNull();
  });

  it("accepts the CLI's user_code alias for the terminal link", async () => {
    history.replaceState(null, "", "/device?user_code=WXYZ-9876");
    const view = renderApp();

    await waitFor(() =>
      expect(element(view, ".terminal-approval__code").textContent).toBe("WXYZ-9876"),
    );
    // The whole route owns its entry head and ground; the page body centres
    // the one column inside it.
    expect(view.baseElement.querySelector(".terminal-approval--standalone")).toBeTruthy();
    expect(view.baseElement.querySelector(".terminal-approval__head .brand")).toBeTruthy();
    expect(view.baseElement.querySelector(".terminal-approval__body")).toBeTruthy();
    expect(view.baseElement.querySelectorAll("main.terminal-approval")).toHaveLength(1);
    expect(location.pathname).toBe("/device");
    expect(view.baseElement.querySelector("form.composer")).toBeNull();
  });

  it("opens terminal approval before the workspace and loads it before Sessions", async () => {
    history.replaceState(null, "", "/device?code=ABCD-2345");
    const view = localApp();

    await waitFor(() =>
      expect(element(view, ".terminal-approval__code").textContent).toBe("ABCD-2345"),
    );
    await waitFor(() => {
      expect(space.asked).toContain("device_preview");
    });
    // The link lands on the approval page, not on the workspace or a dialog.
    expect(view.baseElement.querySelector("form.composer")).toBeNull();
    expect(view.baseElement.querySelector(".settings")).toBeNull();
    expect(space.asked).not.toContain("bot_list");
    expect(space.asked).not.toContain("chat_list");
    expect(space.asked).not.toContain("computer_list");
    expect(space.asked).not.toContain("preference_list");
    expect(location.pathname).toBe("/device");
    expect(location.search).toBe("?code=ABCD-2345");

    await waitFor(() => expect(button(view, "Allow").disabled).toBe(false));
    flush(() => fireEvent.click(button(view, "Allow")));
    await waitFor(() => expect(space.deviceApprovals).toEqual(["ABCD-2345"]));
    await waitFor(() =>
      expect(element(view, ".terminal-approval__title").textContent).toBe("Terminal signed in"),
    );
    expect(location.pathname).toBe("/device");
    expect(location.search).toBe("");

    const release = space.holdCommand("bot_list");
    try {
      flush(() => fireEvent.click(button(view, "Manage in Sessions")));
      await waitFor(() => expect(space.holds.bot_list).toHaveLength(0));
      // Leaving loads the workspace first; Settings must not render against
      // lists that have never been read.
      expect(view.baseElement.querySelector(".boot")).toBeTruthy();
      expect(view.baseElement.querySelector(".settings")).toBeNull();
    } finally {
      release();
    }
    await waitFor(() => expect(element(view, ".settings")).toBeTruthy());
    await waitFor(() => expect(space.asked).toContain("session_list"));
    expect(element(view, ".settings-section__title").textContent).toBe("Account & security");
    expect(view.baseElement.querySelector(".terminal-approval")).toBeNull();
    expect(space.asked).toContain("bot_list");
    expect(space.asked).toContain("chat_list");
    expect(space.asked).toContain("computer_list");
    expect(space.asked).toContain("preference_list");
    expect(location.pathname).toBe("/");
    expect(location.search).toBe("");
  });

  it("changes a Local Computer's execution policy from the Computer page linked by Approvals", async () => {
    const view = await openSettings("Approvals", "approvals");
    flush(() => fireEvent.click(button(view, "Open computer settings")));
    await waitFor(() =>
      expect(view.baseElement.querySelector('.computers-detail[data-computer="p1"]')).toBeTruthy(),
    );
    const group = within(element(view, '.computers-detail[data-computer="p1"]')).getByRole(
      "radiogroup",
      { name: "Execution policy" },
    );
    const current = group.querySelector<HTMLInputElement>('input[type="radio"]:checked');
    expect(current?.value).toBe("ask_first");

    const askEvery = group.querySelector<HTMLInputElement>(
      'input[type="radio"][value="ask_every"]',
    );
    if (!askEvery) throw new Error("no ask-every policy control");
    flush(() => fireEvent.click(askEvery));
    await waitFor(() =>
      expect(space.computerPolicies).toEqual([{ computer: "p1", policy: "ask_every" }]),
    );
    await waitFor(() =>
      expect(group.querySelector<HTMLInputElement>('input[type="radio"]:checked')?.value).toBe(
        "ask_every",
      ),
    );
  });

  it("leaves Settings closed when the workspace read after approval fails", async () => {
    history.replaceState(null, "", "/device?code=ABCD-2345");
    // A Local Space keeps account management inline in Settings; a Hosted
    // Account's Manage in Sessions opens the Console instead.
    const view = renderApp({
      deployment: { deployment_mode: "local", address_mode: "single_origin" },
    });
    await waitFor(() =>
      expect(element(view, ".terminal-approval__code").textContent).toBe("ABCD-2345"),
    );
    await waitFor(() => expect(button(view, "Allow").disabled).toBe(false));
    flush(() => fireEvent.click(button(view, "Allow")));
    await waitFor(() =>
      expect(element(view, ".terminal-approval__title").textContent).toBe("Terminal signed in"),
    );

    space.refuse.provider_list = new Error("the workspace read failed");
    flush(() => fireEvent.click(button(view, "Manage in Sessions")));
    await waitFor(() =>
      expect(element(view, ".select-chat h2").textContent).toBe("Could not read the Space"),
    );
    expect(view.baseElement.querySelector(".settings")).toBeNull();
    expect(view.baseElement.querySelector(".terminal-approval")).toBeNull();
    expect(location.pathname).toBe("/");
  });
});
