import { fireEvent, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { describe, expect, it, vi } from "vitest";
import { space } from "@/test/fakeSpace";
import { mobile, renderApp } from "@/test/view";
import {
  anyPanelText,
  button,
  choose,
  drain,
  element,
  field,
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

async function openComputerMenu(view: Awaited<ReturnType<typeof openSettings>>, name: string) {
  const row = Array.from(view.container.querySelectorAll<HTMLElement>(".rows .row")).find(
    (known) => known.querySelector(".row__name")?.textContent === name,
  );
  const trigger = row?.querySelector<HTMLButtonElement>('[aria-haspopup="menu"]');
  if (!trigger) throw new Error(`no actions menu for ${name}`);
  await waitFor(() => expect(trigger.disabled).toBe(false));
  fireEvent.click(trigger);
  flush();
  if (!document.querySelector(".action-menu")) throw new Error("no action menu in the document");
  return trigger;
}

function menuButton(text: string) {
  const found = Array.from(
    document.querySelectorAll<HTMLButtonElement>(".action-menu [role='menuitem']"),
  ).find((known) => known.textContent?.trim() === text);
  if (!found) throw new Error(`no ${text} menu item`);
  return found;
}

describe("App computer management", () => {
  useView();

  it("shows the Space Computer when the list holds none of the User's own", async () => {
    space.computers = [space.hostedComputer];
    space.bot.computer = "p5";
    space.otherBot.computer = "p5";
    space.computersCapability.desktops = true;
    const view = await openSettings("Personal Computers", "computers");

    const rows = view.container.querySelectorAll(".computer-rows .row");
    expect(rows).toHaveLength(1);
    expect(rows[0]?.querySelector(".row__name")?.textContent).toBe("Default Computer");
    expect(rows[0]?.textContent).toContain("Default");
    expect(rows[0]?.textContent).toContain("Awake");
    expect(view.container.textContent).toContain(
      "Bots run on your Default Computer unless you choose another.",
    );
    expect(field<HTMLInputElement>(view, "computer_name")).toBeTruthy();
  });

  it("asks for a Computer's word before it says what the shell runs as", async () => {
    // A Space that restarted has not heard from this Computer yet: nothing is
    // known about its machine, so the summary asks rather than claiming either
    // a fence or the machine user's own rights.
    space.computer.sandboxed = null;
    const view = await openSettings("Personal Computers", "computers");

    expect(anyPanelText(view, "Personal Computers")).toContain(
      "Waiting for this Computer to say what it allows",
    );
    expect(anyPanelText(view, "Personal Computers")).not.toContain(
      "Shell runs as the machine user",
    );
    expect(anyPanelText(view, "Personal Computers")).not.toContain("Only its Workspace");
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

    expect(anyPanelText(view, "Personal Computers")).toContain("Shell runs as the machine user");
    // The Bot's own details panel says the same thing about the same Computer.
    flush(() => fireEvent.click(element(view, ".dialog__close")));
    await waitFor(() => expect(view.container.querySelector(".settings")).toBeNull());
    flush(() => fireEvent.click(element(view, ".roster__row")));
    await waitFor(() => expect(element(view, ".chat__name")).toBeTruthy());
    flush(() => fireEvent.click(element(view, ".chat__name")));
    await waitFor(() => expect(element(view, '[data-bot-tab="computer"]')).toBeTruthy());
    flush(() => fireEvent.click(element(view, '[data-bot-tab="computer"]')));
    await waitFor(() =>
      expect(anyPanelText(view, "What it may do")).toContain(
        "What this Computer allows is decided by its machine.",
      ),
    );
    await drain();
  });

  it("creates a shared Hosted Computer from the Computers list", async () => {
    space.computersCapability.desktops = true;
    const view = await openSettings("Personal Computers", "computers");

    // The form asks for a name and who may use it, and waits for the name.
    await waitFor(() => expect(button(view, "Create Hosted Computer").disabled).toBe(true));

    type(view, "computer_name", "Build Box");
    const sharing = element(view, 'fieldset[aria-label="Sharing"]');
    const sharedBtn = Array.from(sharing.querySelectorAll<HTMLButtonElement>("button")).find(
      (item) => item.textContent?.trim() === "Shared",
    );
    if (!sharedBtn) throw new Error("missing Shared button");
    flush(() => fireEvent.click(sharedBtn));
    await waitFor(() => expect(button(view, "Create Hosted Computer").disabled).toBe(false));

    press(view, "Create Hosted Computer");
    await waitFor(() =>
      expect(space.computerCreates).toEqual([{ name: "Build Box", sharing: "shared" }]),
    );
    // The new Computer is listed with the name and sharing it was given.
    await waitFor(() => {
      const rows = view.container.querySelectorAll(".computer-rows .row");
      const created = rows[rows.length - 1];
      expect(created?.querySelector(".row__name")?.textContent).toBe("Build Box");
      expect(created?.textContent).toContain("Hosted Computer");
      expect(created?.textContent).toContain("Shared");
    });
    await waitFor(() =>
      expect(element(view, ".dialog__note").textContent).toBe("Hosted Computer created"),
    );
    // The form starts over, so a second Computer needs a name of its own.
    expect(field<HTMLInputElement>(view, "computer_name").value).toBe("");
  });

  it("hides Hosted Computer creation when this Space runs no managed Hosted Computers", async () => {
    space.computers = [space.hostedComputer];
    const view = await openSettings("Personal Computers", "computers");

    await waitFor(() =>
      expect(view.container.textContent).toContain(
        "This Space does not run managed Hosted Computers",
      ),
    );
    expect(view.container.textContent).toContain(
      "Pair a Computer when a Bot needs its own machine.",
    );
    expect(view.container.textContent).not.toContain(
      "Create a Hosted Computer when a Bot needs its own.",
    );
    expect(view.container.textContent).not.toContain("Create Hosted Computer");
    expect(view.container.textContent).not.toContain("Hosted Computers used");
    expect(view.container.textContent).not.toContain("Hosted Computer quotas");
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
      expect(anyPanelText(view, "Space Computers")).toContain("Hosted Computer quotas"),
    );
    expect(anyPanelText(view, "Space Computers")).toContain("3 per User · 10 per Space");
    press(view, "Change quotas");
    await waitFor(() =>
      expect(view.container.querySelector('[name="desktop_quotas_per_user"]')).toBeTruthy(),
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
    await waitFor(() =>
      expect(anyPanelText(view, "Space Computers")).toContain("1 per User · 2 per Space"),
    );
    await waitFor(() =>
      expect(element(view, ".dialog__note").textContent).toBe("Hosted Computer quotas saved"),
    );
    await waitFor(() => expect(document.activeElement).toBe(button(view, "Change quotas")));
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

    await waitFor(() =>
      expect(anyPanelText(view, "Personal Computers")).toContain("0 of 3 Hosted Computers used"),
    );
    expect(view.container.textContent).not.toContain("Hosted Computer quotas");
    expect(view.container.textContent).not.toContain("Change quotas");
    expect(view.container.querySelector(".admin-computers")).toBeNull();
    // A Member reads Personal Computers, not Space Computers or its inventory.
    expect(view.container.querySelectorAll(".settings__item")).toHaveLength(10);
    expect(
      settingsSection(view, "Personal Computers", "computers").getAttribute("aria-current"),
    ).toBe("page");
    expect(
      view.container.querySelector('.settings__item[data-section="space-computers"]'),
    ).toBeNull();
    expect(space.asked).not.toContain("computer_admin_inventory");
  });

  it("stops at the per-User Hosted Computer quota and names that limit", async () => {
    space.computers = [
      {
        ...space.hostedComputer,
        id: "mine",
        name: "My Desktop",
        space: false,
      },
    ];
    space.computersCapability = {
      desktops: true,
      limit: 1,
      used: 1,
      space_limit: 3,
      space_used: 1,
      always_on: false,
    };
    const view = await openSettings("Personal Computers", "computers");

    await waitFor(() =>
      expect(anyPanelText(view, "Personal Computers")).toContain("1 of 1 Hosted Computer used"),
    );
    expect(anyPanelText(view, "Personal Computers")).toContain(
      "You have reached your Hosted Computer limit.",
    );
    expect(anyPanelText(view, "Personal Computers")).not.toContain(
      "This Space has reached its Hosted Computer limit.",
    );
    expect(button(view, "Create Hosted Computer").disabled).toBe(true);
  });

  it("stops at the per-Space Hosted Computer quota before the User's own limit", async () => {
    space.computers = [
      {
        ...space.hostedComputer,
        id: "mine",
        owner: space.account.id,
        name: "My Desktop",
        space: false,
      },
    ];
    space.computersCapability = {
      desktops: true,
      limit: 3,
      used: 1,
      space_limit: 1,
      space_used: 2,
      always_on: false,
    };
    const view = await openSettings("Personal Computers", "computers");

    await waitFor(() =>
      expect(anyPanelText(view, "Personal Computers")).toContain("1 of 3 Hosted Computers used"),
    );
    expect(anyPanelText(view, "Personal Computers")).toContain(
      "This Space has reached its Hosted Computer limit.",
    );
    expect(anyPanelText(view, "Personal Computers")).not.toContain(
      "You have reached your Hosted Computer limit.",
    );
    expect(button(view, "Create Hosted Computer").disabled).toBe(true);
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
    await waitFor(() =>
      expect(anyPanelText(view, "Space Computers")).toContain("3 per User · 10 per Space"),
    );

    space.computersCapability.limit = 1;
    space.computersCapability.space_limit = 2;
    record("neha.space.quotas_updated", { desktops_per_user: 1, desktops_per_space: 2 });

    await waitFor(() =>
      expect(anyPanelText(view, "Space Computers")).toContain("1 per User · 2 per Space"),
    );
  });

  it("lists every managed Computer for an Admin", async () => {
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
      {
        id: "c2",
        owner: "u3",
        owner_name: "Linus",
        name: "Linus Space",
        space: true,
        online: false,
        screen: true,
        asleep: true,
        starting: false,
        bots: [],
      },
    ];
    const view = await openSettings("Space Computers", "space-computers");

    await waitFor(() =>
      expect(anyPanelText(view, "Space Computers")).toContain("Hosted Computers"),
    );
    expect(space.asked).toContain("computer_admin_inventory");
    const block = view.container.querySelector<HTMLElement>(".admin-computers");
    if (block === null) throw new Error("no Hosted Computers block");
    expect(block.textContent).toContain("Linus Box");
    expect(block.textContent).toContain("Linus");
    expect(block.textContent).toContain("Quill");
    expect(block.textContent).toContain("Linus Space");
    expect(block.textContent).toContain("Default Computer");
    expect(block.textContent).toContain("No Bots");
    // Inventory rows are read-only: only the confirmed Stop acts on a row.
    expect(block.querySelector('[name="computer_rename"]')).toBeNull();
    expect(block.querySelector('[name="computer_name"]')).toBeNull();
    expect(
      Array.from(block.querySelectorAll("button")).some((known) =>
        ["Rename", "Delete", "Wake", "Make shared"].includes(known.textContent?.trim() ?? ""),
      ),
    ).toBe(false);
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

    await waitFor(() => expect(view.container.querySelector(".admin-computers")).toBeTruthy());
    const block = () => {
      const found = view.container.querySelector<HTMLElement>(".admin-computers");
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

  it("offers no Stop on managed Computers when the Space keeps them awake", async () => {
    space.computersCapability = {
      desktops: true,
      limit: 3,
      used: 0,
      space_limit: 10,
      space_used: 0,
      always_on: true,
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

    await waitFor(() => expect(view.container.querySelector(".admin-computers")).toBeTruthy());
    const block = view.container.querySelector<HTMLElement>(".admin-computers");
    if (block === null) throw new Error("no Hosted Computers block");
    expect(block.textContent).toContain("Stop is off.");
    expect(
      Array.from(block.querySelectorAll("button")).some(
        (known) =>
          known.textContent?.trim() === "Stop" ||
          known.textContent?.trim() === "Stop this Hosted Computer?",
      ),
    ).toBe(false);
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
      expect(view.container.querySelector(".admin-computers")?.textContent).toContain("Work"),
    );
    flush(() => fireEvent.click(settingsSection(view, "Personal Computers", "computers")));
    await waitFor(() => expect(button(view, "Delete").disabled).toBe(false));

    press(view, "Delete");
    await waitFor(() => expect(button(view, "Delete Work?")).toBeTruthy());
    const beforeDelete = inventoryReads();
    press(view, "Delete Work?");
    await waitFor(() => expect(space.computerDeletes.length).toBe(1));
    await waitFor(() =>
      expect(element(view, ".dialog__note").textContent).toBe("Hosted Computer deleted"),
    );
    expect(inventoryReads()).toBe(beforeDelete);
    flush(() => fireEvent.click(settingsSection(view, "Space Computers", "space-computers")));
    await waitFor(() =>
      expect(view.container.querySelector(".admin-computers")?.textContent).toContain(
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
    await waitFor(() => expect(view.container.querySelector(".admin-computers")).toBeTruthy());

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
      expect(view.container.querySelector(".admin-computers")?.textContent).toContain("Remote Box"),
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
    await waitFor(() => expect(view.container.querySelector(".admin-computers")).toBeTruthy());

    flush(() => fireEvent.click(settingsSection(view, "Models")));
    await waitFor(() => expect(view.container.querySelector('[name="computer_name"]')).toBeNull());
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
      expect(view.container.querySelector(".admin-computers")?.textContent).toContain(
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

    await waitFor(() => expect(anyPanelText(view, "Personal Computers")).toContain("Asleep"));
    expect(anyPanelText(view, "Personal Computers")).toContain("1 of 3 Hosted Computers used");

    await openComputerMenu(view, "Build Box");
    fireEvent.click(menuButton("Wake"));
    await waitFor(() => expect(space.computerWakes).toEqual(["d1"]));
    await waitFor(() => expect(anyPanelText(view, "Personal Computers")).toContain("Setting up"));

    await openComputerMenu(view, "Build Box");
    fireEvent.click(menuButton("Stop"));
    await waitFor(() => expect(button(view, "Stop Build Box?")).toBeTruthy());
    expect(space.computerStops).toEqual([]);
    press(view, "Stop Build Box?");
    await waitFor(() => expect(space.computerStops).toEqual(["d1"]));
    await waitFor(() => expect(anyPanelText(view, "Personal Computers")).toContain("Asleep"));

    // Deleting a Desktop is not reversible, so it arms on the first press.
    await openComputerMenu(view, "Build Box");
    fireEvent.click(menuButton("Delete"));
    await waitFor(() => expect(button(view, "Delete Build Box?")).toBeTruthy());
    expect(space.computerDeletes).toEqual([]);
    press(view, "Delete Build Box?");
    await waitFor(() => expect(space.computerDeletes).toEqual(["d1"]));
    await waitFor(() =>
      expect(anyPanelText(view, "Personal Computers")).not.toContain("Build Box"),
    );
  });

  it("shows an awake Desktop with Stop", async () => {
    const desktop = {
      ...space.hostedComputer,
      id: "d2",
      name: "Build Box",
      space: false,
      screen: true,
      online: true,
      asleep: false,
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

    await waitFor(() => expect(anyPanelText(view, "Personal Computers")).toContain("Awake"));
    await openComputerMenu(view, "Build Box");
    expect(menuButton("Stop")).toBeTruthy();
    expect(view.container.textContent).not.toContain("Wake");
    expect(document.querySelector(".action-menu")?.textContent).not.toContain("Wake");
  });

  it("keeps the Computer menu keyboard focus inside Settings", async () => {
    space.hostedComputer.space = false;
    space.hostedComputer.name = "Build Box";
    const view = await openSettings("Personal Computers", "computers");
    const trigger = await openComputerMenu(view, "Build Box");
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

  it("hides Stop when the Space keeps Hosted Computers awake", async () => {
    const desktop = {
      ...space.hostedComputer,
      id: "d3",
      name: "Build Box",
      space: false,
      screen: true,
      online: true,
      asleep: false,
      starting: false,
    };
    space.computers = [desktop];
    space.computersCapability = {
      desktops: true,
      limit: 3,
      used: 0,
      space_limit: 10,
      space_used: 0,
      always_on: true,
    };
    const view = await openSettings("Personal Computers", "computers");

    await waitFor(() => expect(anyPanelText(view, "Personal Computers")).toContain("Awake"));
    await openComputerMenu(view, "Build Box");
    expect(document.querySelector(".action-menu")?.textContent).not.toContain("Stop");
  });

  it("renames a Desktop in its row", async () => {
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

    await waitFor(() => expect(button(view, "Rename")).toBeTruthy());
    press(view, "Rename");
    await waitFor(() =>
      expect(view.container.querySelector('[name="computer_rename"]')).toBeTruthy(),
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
    await waitFor(() => expect(anyPanelText(view, "Personal Computers")).toContain("Work 2"));
    expect(view.container.querySelector('[name="computer_rename"]')).toBeNull();
    await waitFor(() => expect(document.activeElement).toBe(button(view, "Rename")));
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

    await waitFor(() => expect(button(view, "Rename")).toBeTruthy());
    press(view, "Rename");
    await waitFor(() =>
      expect(view.container.querySelector('[name="computer_rename"]')).toBeTruthy(),
    );
    fireEvent.keyDown(field<HTMLInputElement>(view, "computer_rename"), {
      key: "Escape",
    });

    await waitFor(() =>
      expect(view.container.querySelector('[name="computer_rename"]')).toBeNull(),
    );
    expect(element(view, ".settings")).toBeTruthy();
    expect(space.computerRenames).toEqual([]);
    await waitFor(() => expect(document.activeElement).toBe(button(view, "Rename")));
  });

  it("opens a Bot's Chat and Screen from its Desktop row", async () => {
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

    await waitFor(() =>
      expect(
        view.container.querySelector('button[aria-label="Open Hosted Computer Scout"]'),
      ).toBeTruthy(),
    );
    const chip = view.container.querySelector<HTMLButtonElement>(
      'button[aria-label="Open Hosted Computer Scout"]',
    );
    if (chip === null) throw new Error("no Open Hosted Computer Scout button");
    fireEvent.click(chip);

    await waitFor(() => expect(view.container.querySelector(".settings")).toBeNull());
    await waitFor(() => expect(element(view, ".chat__name-text").textContent).toBe("Scout"));
    await waitFor(() => expect(view.container.querySelector(".chat__screen--open")).toBeTruthy());
  });

  it("makes an exclusive Hosted Computer shared", async () => {
    space.hostedComputer.space = false;
    space.hostedComputer.sharing = "exclusive";
    const view = await openSettings("Personal Computers", "computers");

    const row = () => view.container.querySelectorAll(".rows .row")[2];
    expect(row()?.querySelector(".row__name")?.textContent).toBe("Space Computer");
    expect(row()?.textContent).toContain("Hosted Computer");
    expect(row()?.textContent).toContain("Exclusive");
    // Only an exclusive Hosted Computer offers the change.
    await openComputerMenu(view, "Space Computer");
    fireEvent.click(menuButton("Make shared"));
    await waitFor(() =>
      expect(space.computerUpdates).toEqual([{ computer: "p5", sharing: "shared" }]),
    );
    await waitFor(() =>
      expect(element(view, ".dialog__note").textContent).toBe("Computer is shared"),
    );
    // The row and the action follow the sharing the Space now holds.
    await waitFor(() => {
      expect(row()?.textContent).toContain("Shared");
      expect(row()?.textContent).not.toContain("Exclusive");
    });
    expect(
      Array.from(view.container.querySelectorAll("button")).some(
        (button) => button.textContent?.trim() === "Make shared",
      ),
    ).toBe(false);
  });

  it("names every Computer it lists, even one with no workspace", async () => {
    // A Computer the User paired does not always name a workspace. The row is
    // named by the name the Space gave it rather than by that path, so no row
    // is a blank, and its kind and sharing still say what it is.
    space.computer.workspace = "";
    space.otherComputer.workspace = "";
    const view = await openSettings("Personal Computers", "computers");

    const rows = Array.from(view.container.querySelectorAll(".rows .row"));
    expect(rows.map((row) => row.querySelector(".row__name")?.textContent)).toEqual([
      "Workstation",
      "Laptop",
    ]);
    // With no Workspace to say it either, the row still says what the Computer
    // is and whether it is here.
    expect(rows[0]?.textContent).toContain("Local Computer");
    expect(rows[0]?.textContent).toContain("Shared");
    expect(rows[0]?.textContent).toContain("Online");
    expect(rows[1]?.textContent).toContain("Offline");
  });

  it("resets a Hosted Computer from the Computers list", async () => {
    space.bot.computer = "p1";
    space.hostedComputer.space = false;
    const view = await openSettings("Personal Computers", "computers");

    const rows = view.container.querySelectorAll(".rows .row");
    // Only a Hosted Computer offers a reset: a Local one belongs to its machine.
    expect(rows[0]?.textContent).not.toContain("Reset Workspace");
    expect(rows[2]?.querySelector(".row__name")?.textContent).toBe("Space Computer");
    expect(rows[2]?.textContent).toContain("Hosted Computer");
    expect(rows[2]?.querySelector("button:not([hidden])")?.textContent).not.toContain(
      "Reset Workspace",
    );
    await openComputerMenu(view, "Space Computer");
    flush(() => fireEvent.click(menuButton("Reset Workspace")));
    // The first press only arms it, and says what it clears.
    expect(space.resets).toHaveLength(0);
    await waitFor(() => expect(button(view, "Reset Space Computer?")).toBeTruthy());

    press(view, "Reset Space Computer?");
    await waitFor(() => expect(space.resets).toEqual(["p5"]));
    await waitFor(() =>
      expect(element(view, ".dialog__note").textContent).toBe("Workspace cleared"),
    );
  });

  it("revokes a Local Computer from the Computers list, asking twice", async () => {
    space.hostedComputer.space = false;
    const view = await openSettings("Personal Computers", "computers");

    const rows = view.container.querySelectorAll(".rows .row");
    // Only a Local Computer has a credential to revoke.
    expect(
      Array.from(rows[0]?.querySelectorAll<HTMLButtonElement>("button:not([hidden])") ?? []).some(
        (known) => known.textContent?.trim() === "Revoke access",
      ),
    ).toBe(false);
    expect(
      Array.from(rows[1]?.querySelectorAll<HTMLButtonElement>("button:not([hidden])") ?? []).some(
        (known) => known.textContent?.trim() === "Revoke access",
      ),
    ).toBe(false);
    expect(rows[2]?.querySelector(".row__name")?.textContent).toBe("Space Computer");
    expect(rows[2]?.textContent).toContain("Hosted Computer");
    expect(rows[2]?.textContent).not.toContain("Revoke access");

    const trigger = await openComputerMenu(view, "Workstation");
    fireEvent.keyDown(menuButton("Revoke access"), { key: "Escape" });
    await waitFor(() => expect(document.activeElement).toBe(trigger));
    await openComputerMenu(view, "Workstation");
    flush(() => fireEvent.click(menuButton("Revoke access")));
    expect(space.revoked).toHaveLength(0);
    await waitFor(() => expect(button(view, "Revoke Workstation?")).toBeTruthy());

    press(view, "Revoke Workstation?");
    await waitFor(() => expect(space.revoked).toEqual(["p1"]));
    await waitFor(() => expect(element(view, ".dialog__note").textContent).toBe("Access revoked"));
  });

  it("opens terminal sign-in from Account in place and holds no code field", async () => {
    const view = await openSettings("Account");

    expect(element(view, ".settings-section__title").textContent).toBe("Account");
    expect(view.container.querySelector('input[name="device_code"]')).toBeNull();
    expect(() => button(view, "Approve sign-in")).toThrow();
    expect(view.container.textContent).toContain(
      "Run this command in a terminal that is not signed in.",
    );
    expect(view.container.querySelector('a[href="/device"]')).toBeNull();
    flush(() => fireEvent.click(button(view, "Enter a code")));
    await waitFor(() => expect(view.container.querySelector(".terminal-approval")).toBeTruthy());
    expect(view.container.querySelector(".settings")).toBeNull();
    expect(location.pathname).toBe("/device");
    expect(location.search).toBe("");
    expect(space.deviceApprovals).toEqual([]);
  });

  it("enters the workspace when Back leaves the device page", async () => {
    const view = await openSettings("Account");
    flush(() => fireEvent.click(button(view, "Enter a code")));
    await waitFor(() => expect(view.container.querySelector(".terminal-approval")).toBeTruthy());

    const release = space.holdCommand("bot_list");
    try {
      history.back();
      await waitFor(() => expect(space.holds.bot_list).toHaveLength(0));
      // Back is a real entry: the workspace reads again before its shell shows.
      expect(view.container.querySelector(".boot")).toBeTruthy();
      expect(view.container.querySelector(".terminal-approval")).toBeNull();
      expect(view.container.querySelector(".settings")).toBeNull();
    } finally {
      release();
    }
    await waitFor(() => expect(view.container.querySelector("form.composer")).toBeTruthy());
    expect(location.pathname).toBe("/");
    expect(space.asked).toContain("bot_list");
    expect(space.asked).toContain("chat_list");
    expect(space.asked).toContain("computer_list");
  });

  it("keeps the workspace before the device page in phone history", async () => {
    mobile();
    const view = await openSettings("Account");
    const before = history.length;
    flush(() => fireEvent.click(button(view, "Enter a code")));
    await waitFor(() => expect(view.container.querySelector(".terminal-approval")).toBeTruthy());
    expect(history.length).toBe(before + 1);

    const release = space.holdCommand("bot_list");
    try {
      history.back();
      await waitFor(() => expect(space.holds.bot_list).toHaveLength(0));
      expect(view.container.querySelector(".boot")).toBeTruthy();
    } finally {
      release();
    }
    await waitFor(() => expect(view.container.querySelector(".app")).toBeTruthy());
    expect(location.pathname).toBe("/");
    expect(view.container.querySelector(".settings")).toBeNull();
    expect(view.container.querySelector(".terminal-approval")).toBeNull();
  });

  it("accepts the CLI's user_code alias for the terminal link", async () => {
    history.replaceState(null, "", "/device?user_code=WXYZ-9876");
    const view = renderApp();

    await waitFor(() =>
      expect(element(view, ".terminal-approval__code").textContent).toBe("WXYZ-9876"),
    );
    // The whole route owns its entry head and ground; the page body centres
    // the one column inside it.
    expect(view.container.querySelector(".terminal-approval--standalone")).toBeTruthy();
    expect(view.container.querySelector(".terminal-approval__head .brand")).toBeTruthy();
    expect(view.container.querySelector(".terminal-approval__body")).toBeTruthy();
    expect(view.container.querySelectorAll("main.terminal-approval")).toHaveLength(1);
    expect(location.pathname).toBe("/device");
    expect(view.container.querySelector("form.composer")).toBeNull();
  });

  it("opens terminal approval before the workspace and loads it before Sessions", async () => {
    history.replaceState(null, "", "/device?code=ABCD-2345");
    const view = renderApp();

    await waitFor(() =>
      expect(element(view, ".terminal-approval__code").textContent).toBe("ABCD-2345"),
    );
    await waitFor(() => {
      expect(space.asked).toContain("device_preview");
    });
    // The link lands on the approval page, not on the workspace or a dialog.
    expect(view.container.querySelector("form.composer")).toBeNull();
    expect(view.container.querySelector(".settings")).toBeNull();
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
      expect(view.container.querySelector(".boot")).toBeTruthy();
      expect(view.container.querySelector(".settings")).toBeNull();
    } finally {
      release();
    }
    await waitFor(() => expect(element(view, ".settings")).toBeTruthy());
    await waitFor(() => expect(space.asked).toContain("session_list"));
    expect(element(view, ".settings-section__title").textContent).toBe("Account");
    expect(view.container.querySelector(".terminal-approval")).toBeNull();
    expect(space.asked).toContain("bot_list");
    expect(space.asked).toContain("chat_list");
    expect(space.asked).toContain("computer_list");
    expect(space.asked).toContain("preference_list");
    expect(location.pathname).toBe("/");
    expect(location.search).toBe("");
  });

  it("leaves Settings closed when the workspace read after approval fails", async () => {
    history.replaceState(null, "", "/device?code=ABCD-2345");
    const view = renderApp();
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
    expect(view.container.querySelector(".settings")).toBeNull();
    expect(view.container.querySelector(".terminal-approval")).toBeNull();
    expect(location.pathname).toBe("/");
  });
});
