import { cleanup, fireEvent, render, waitFor, within } from "@solidjs/testing-library";
import { createSignal, createStore, flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import type {
  ApprovalMode,
  Bot,
  Commands,
  Computer,
  DeploymentConfig,
  InFlightMode,
  Model,
  Provider,
  User,
} from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import {
  closeShortcutLayer,
  forgetShortcutLayers,
  openShortcutLayer,
} from "@/shared/lib/interaction";
import { deploymentConfigOf, hostAccountOf } from "@/test/builders";
import { createFakeSpace, type FakeSpace } from "@/test/fakeSpace";
import { drain, stubApi } from "@/test/view";
import type { SettingsSection } from "../model/route";
import { emptySettingsState, type SettingsState } from "../model/store";
import SettingsPage from "./SettingsPage";

function deferred() {
  let resolve = () => {};
  const promise = new Promise<void>((done) => {
    resolve = done;
  });
  return { promise, resolve };
}

function adminComputer(id: string, name: string) {
  return {
    id,
    owner: "u3",
    owner_name: "Linus",
    name,
    space: false,
    online: true,
    screen: true,
    asleep: false,
    starting: false,
    bots: [],
  };
}

interface MountOptions {
  section?: SettingsSection | null;
  mobile?: boolean;
  waitForReady?: boolean;
  deployment?: Partial<DeploymentConfig>;
  setup?: (space: FakeSpace) => void;
}

const onEscapeKeydown = (event: KeyboardEvent) => {
  if (event.defaultPrevented || event.isComposing) return;
  if (event.key === "Escape" && closeShortcutLayer()) event.preventDefault();
};

async function mountComputers(options: MountOptions = {}) {
  const { space, createCommands } = createFakeSpace();
  space.reset();
  options.setup?.(space);
  stubApi({ space, deployment: options.deployment });
  const typedCommands = createCommands() as unknown as Commands;

  if (options.mobile) {
    history.replaceState({ settings: true }, "", "/");
  }

  const [state, setState] = createStore<SettingsState>({
    ...emptySettingsState(),
    deployment: deploymentConfigOf({
      account: hostAccountOf({
        id: space.account.id,
        display_name: space.account.display_name,
      }),
      ...options.deployment,
    }),
  });
  const [account, setAccount] = createSignal(space.account);
  const [shell, setShell] = createStore<{ providers: Provider[]; models: Model[] }>({
    providers: space.providers,
    models: space.models,
  });
  const [chat, setChat] = createStore<{ computers: Computer[]; bots: Bot[]; users: User[] }>({
    computers: space.computers,
    bots: [space.bot],
    users: space.users,
  });
  const [open, setOpen] = createSignal(true);
  const [section, setSection] = createSignal<SettingsSection | null>(
    options.section !== undefined ? options.section : "computers",
  );
  const [mobile] = createSignal(options.mobile ?? false);
  const [computerEvents, setComputerEvents] = createSignal(0);

  document.addEventListener("keydown", onEscapeKeydown);
  openShortcutLayer({ id: "settings", close: () => setOpen(false) });

  const readPreferences = async () => {
    const answer = await typedCommands.command("preference_list");
    setState((draft) => {
      draft.inFlightMode = answer.in_flight_mode;
      draft.approvalMode = answer.approval_mode ?? "standard";
      draft.autoReviewAvailable = answer.auto_review_available ?? null;
      draft.reviewModelConfigured = answer.review_model_configured ?? null;
      draft.reviewModelEffective = answer.review_model_effective ?? null;
      draft.approvalExceptions = answer.approval_exceptions ?? [];
    });
  };

  const view = render(() => (
    <SettingsPage
      commands={typedCommands}
      state={state}
      setState={setState}
      account={account}
      setAccount={setAccount}
      chat={chat}
      shell={shell}
      setComputers={(computers) =>
        setChat((draft) => {
          draft.computers = computers;
        })
      }
      readComputers={async () => {
        const list = await typedCommands.command("computer_list");
        setChat((draft) => {
          draft.computers = list;
        });
        return list;
      }}
      setProvidersModels={(providers, models) => {
        setShell((draft) => {
          draft.providers = providers;
          draft.models = models;
        });
      }}
      refreshVault={async () => "ready"}
      computerEvents={computerEvents}
      ruleEvents={() => 0}
      open={open}
      section={section}
      mobile={mobile}
      onSection={setSection}
      onClose={() => setOpen(false)}
      requestAccountFocus={() => {}}
      vaultPanel={() => null}
      onOpenDesktop={() => {}}
      onSessionExpired={() => {}}
      onLeaveSpace={() => {}}
      onEnterDeviceCode={() => {}}
      signOut={() => {}}
      signOutEverywhere={async () => true}
      spaceMuted={false}
      onSpaceMuted={async () => true}
      loadMutes={async () => {}}
      readInFlightMode={readPreferences}
      writeInFlightMode={async (mode: InFlightMode) => {
        const answer = await typedCommands.command("preference_set", { in_flight_mode: mode });
        setState((draft) => {
          draft.inFlightMode = answer.in_flight_mode;
        });
      }}
      readApprovalMode={readPreferences}
      writeApprovalMode={async (mode: ApprovalMode) => {
        const answer = await typedCommands.command("preference_approval_mode_set", {
          approval_mode: mode,
        });
        setState((draft) => {
          draft.approvalMode = answer.approval_mode ?? mode;
        });
      }}
      writeReviewModel={async (model: string | null) => {
        await typedCommands.command("space_review_model_set", { model });
        await readPreferences();
      }}
      soloLocal={false}
      memberCount={space.users.length}
      hostIdentity={null}
      onHostIdentityChange={() => {}}
      lockedOutIfSignedOut={false}
    />
  ));

  const dialog = await waitFor(() => getDialog());
  if (options.waitForReady !== false) {
    await waitFor(() => expect(dialog.getAttribute("aria-busy")).toBe("false"));
  }
  return { view, space, dialog, state, setAccount, setSection, setComputerEvents };
}

function getDialog(): HTMLElement {
  return within(document.body).getByRole("dialog");
}

function navItem(id: string): HTMLButtonElement {
  const nav = within(getDialog()).getByRole("navigation", { name: "Settings sections" });
  const item = nav.querySelector<HTMLButtonElement>(`button[data-section="${id}"]`);
  if (!item) throw new Error(`no Settings nav item for ${id}`);
  return item;
}

function allNavItems(): HTMLButtonElement[] {
  const nav = within(getDialog()).getByRole("navigation", { name: "Settings sections" });
  return Array.from(nav.querySelectorAll<HTMLButtonElement>("button[data-section]"));
}

function listRows(): HTMLButtonElement[] {
  return Array.from(getDialog().querySelectorAll<HTMLButtonElement>("button[data-computer]"));
}

function computerRow(id: string): HTMLButtonElement {
  const found = getDialog().querySelector<HTMLButtonElement>(`button[data-computer="${id}"]`);
  if (!found) throw new Error(`no Computer row ${id}`);
  return found;
}

function detailElement(): HTMLElement {
  const found = getDialog().querySelector<HTMLElement>("div[data-computer]");
  if (!found) throw new Error("no Computer detail view");
  return found;
}

function queryDetail(): HTMLElement | null {
  return getDialog().querySelector<HTMLElement>("div[data-computer]");
}

function detailText(): string {
  return detailElement().textContent ?? "";
}

async function openComputer(id: string) {
  await waitFor(() => expect(computerRow(id)).toBeTruthy());
  flush(() => fireEvent.click(computerRow(id)));
  await waitFor(() =>
    expect(getDialog().querySelector<HTMLElement>(`div[data-computer="${id}"]`)).toBeTruthy(),
  );
}

function sheetBack(): HTMLButtonElement {
  const head = document.getElementById("settings-title")?.closest("header");
  if (!head) throw new Error("no Settings header");
  const back = head.querySelector<HTMLButtonElement>('button[aria-label^="Back"]');
  if (!back) throw new Error("no Back button in Settings header");
  return back;
}

function menuTrigger(): HTMLButtonElement {
  const trigger = detailElement().querySelector<HTMLButtonElement>('button[aria-haspopup="menu"]');
  if (!trigger) throw new Error("no Computer menu trigger");
  return trigger;
}

async function openComputerMenu(): Promise<HTMLButtonElement> {
  const trigger = menuTrigger();
  await waitFor(() => expect(trigger.disabled).toBe(false));
  flush(() => fireEvent.click(trigger));
  await waitFor(() => expect(within(document.body).getByRole("menu")).toBeTruthy());
  return trigger;
}

async function pressSheetBack() {
  const back = await waitFor(() => {
    const btn = sheetBack();
    expect(btn.disabled).toBe(false);
    return btn;
  });
  flush(() => fireEvent.click(back));
}

function menuItem(label: string): HTMLButtonElement {
  const menu = within(document.body).getByRole("menu");
  const found = Array.from(menu.querySelectorAll<HTMLButtonElement>('[role="menuitem"]')).find(
    (item) => item.textContent?.trim() === label,
  );
  if (!found) throw new Error(`no ${label} menuitem`);
  return found;
}

function field<T extends HTMLElement>(name: string): T {
  const found = getDialog().querySelector<T>(`[name="${name}"]`);
  if (!found) throw new Error(`no [name="${name}"] in Settings dialog`);
  return found;
}

function typeField(name: string, value: string) {
  flush();
  fireEvent.input(field<HTMLInputElement>(name), { target: { value } });
  flush();
}

function button(name: string): HTMLButtonElement {
  const byText = Array.from(getDialog().querySelectorAll<HTMLButtonElement>("button")).find(
    (item) => item.textContent?.trim() === name || item.getAttribute("aria-label")?.trim() === name,
  );
  if (byText) return byText;
  return within(getDialog()).getByRole("button", { name }) as HTMLButtonElement;
}

function press(name: string) {
  flush(() => fireEvent.click(button(name)));
}

function openAdd() {
  flush(() =>
    fireEvent.click(within(getDialog()).getByRole("button", { name: "Add your own computer" })),
  );
}

function openAddChoice(name: string) {
  openAdd();
  flush(() => fireEvent.click(within(getDialog()).getByRole("button", { name })));
}

function openHostedCreate() {
  openAddChoice("Create a Hosted Computer");
}

function scopeSwitch(): HTMLElement | null {
  return getDialog().querySelector<HTMLElement>('fieldset[aria-label="Computers shown"]');
}

function chooseScope(name: string) {
  const group = scopeSwitch();
  if (!group) throw new Error("no Computers scope switch");
  flush(() => fireEvent.click(within(group).getByRole("button", { name })));
}

function dialogNote(): string {
  const statuses = within(getDialog()).getAllByRole("status");
  return statuses.map((node) => node.textContent ?? "").join("\n");
}

function hostedPaneText(): string {
  return within(getDialog()).getByRole("region", { name: "Computers" }).textContent ?? "";
}

describe("ComputersSettings slice", () => {
  afterEach(async () => {
    document.removeEventListener("keydown", onEscapeKeydown);
    cleanup();
    for (let turn = 0; turn < 3; turn += 1) {
      await new Promise<void>((resolve) => setImmediate(resolve));
    }
    vi.restoreAllMocks();
    forgetShortcutLayers();
    flush(() => setLocale("en-US"));
    history.replaceState(null, "", "/");
  });

  it("lists each current machine once, with its state and a way in", async () => {
    await mountComputers({
      setup: (space) => {
        space.computersCapability.hosted_computers = true;
      },
    });

    await waitFor(() => expect(listRows()).toHaveLength(3));
    const names = listRows().map((row) => row.getAttribute("aria-label"));
    expect(names).toEqual([
      "Open Default Computer, Awake",
      "Open Workstation, Online",
      "Open Laptop, Offline",
    ]);
    const workstation = computerRow("p1");
    expect(workstation.querySelector('use[href*="chevron-right"]')).toBeTruthy();
    expect(new Set(listRows().map((row) => row.dataset.computer)).size).toBe(3);
  });

  it("steps from a machine's details back to the list and the directory on a phone", async () => {
    await mountComputers({ mobile: true, section: "computers" });
    await waitFor(() => expect(listRows()).toHaveLength(2));
    const title = () => document.getElementById("settings-title")?.textContent;
    expect(title()).toBe("Computers");
    expect(sheetBack().getAttribute("aria-label")).toBe("Back to Settings");

    await openComputer("p1");
    expect(title()).toBe("Computer details");
    expect(sheetBack().getAttribute("aria-label")).toBe("Back to Computers");
    await waitFor(() =>
      expect(document.activeElement).toBe(
        within(detailElement()).getByRole("heading", { level: 2, name: "Workstation" }),
      ),
    );

    // Escape closes the machine's details, not the whole sheet.
    flush(() => fireEvent.keyDown(document, { key: "Escape" }));
    await waitFor(() => expect(queryDetail()).toBeNull());
    await waitFor(() => expect(document.activeElement).toBe(computerRow("p1")));
    expect(title()).toBe("Computers");

    // The head's Back does the same and leaves the keyboard on the row.
    await openComputer("p1");
    await pressSheetBack();
    await waitFor(() => expect(queryDetail()).toBeNull());
    await waitFor(() => expect(document.activeElement).toBe(computerRow("p1")));

    // The list's own Back ends the section; the directory row takes the keyboard back.
    await pressSheetBack();
    await waitFor(() =>
      expect(
        within(getDialog()).getByRole("navigation", { name: "Settings sections" }),
      ).toBeTruthy(),
    );
    await waitFor(() => expect(document.activeElement).toBe(navItem("computers")));
  });

  it("asks for a Computer's word before it says what the shell runs as", async () => {
    await mountComputers({
      setup: (space) => {
        space.computer.sandboxed = null;
      },
    });
    await openComputer("p1");

    expect(detailText()).toContain("Not yet confirmed");
    expect(detailText()).not.toContain("Shell runs as the machine user");
    expect(detailText()).not.toContain("Only its working directory");
    await drain();
  });

  it("says what a Windows Computer's shell really runs as", async () => {
    await mountComputers({
      setup: (space) => {
        space.computer.sandboxed = false;
        space.computer.supports_grants = false;
        space.computer.supports_full_access = false;
      },
    });
    await openComputer("p1");

    expect(detailText()).toContain("Runs as your user");
    expect(detailText()).toContain("Runs here");
    expect(detailText()).not.toContain("Shell runs as the machine user");
    await drain();
  });

  it("creates a shared Hosted Computer and opens its details", async () => {
    const { space } = await mountComputers({
      setup: (s) => {
        s.computersCapability.hosted_computers = true;
      },
    });

    await waitFor(() => expect(listRows().length).toBeGreaterThan(0));
    openHostedCreate();
    await waitFor(() => expect(button("Create Hosted Computer").disabled).toBe(true));

    typeField("computer_name", "Build Box");
    const sharing = getDialog().querySelector<HTMLElement>('fieldset[aria-label="Sharing"]');
    if (!sharing) throw new Error("missing Sharing fieldset");
    flush(() => fireEvent.click(within(sharing).getByRole("button", { name: "My Bots share it" })));
    await waitFor(() => expect(button("Create Hosted Computer").disabled).toBe(false));

    press("Create Hosted Computer");
    await waitFor(() =>
      expect(space.computerCreates).toEqual([{ name: "Build Box", sharing: "shared" }]),
    );
    const created = await waitFor(() => {
      const found = listRows().find((row) => row.textContent?.includes("Build Box"));
      if (!found) throw new Error("the created Computer is not listed yet");
      return found;
    });
    await waitFor(() => expect(dialogNote()).toContain("Hosted Computer created"));
    await openComputer(created.dataset.computer as string);
    expect(detailText()).toContain("Hosted Computer");
    expect(detailText()).toContain("My Bots share it");

    await pressSheetBack();
    await waitFor(() => expect(queryDetail()).toBeNull());
    openHostedCreate();
    expect(field<HTMLInputElement>("computer_name").value).toBe("");
  });

  it("hides Hosted Computer creation when this Space runs no managed Hosted Computers", async () => {
    await mountComputers({
      setup: (space) => {
        space.computers = [space.hostedComputer];
      },
    });

    await waitFor(() => expect(getDialog().textContent).toContain("No Computer added yet"));
    expect(getDialog().querySelector('[name="pairing_code"]')).toBeNull();
    openAdd();
    expect(within(getDialog()).getByRole("button", { name: "Pair via command line" })).toBeTruthy();
    expect(
      within(getDialog()).queryByRole("button", { name: "Create a Hosted Computer" }),
    ).toBeNull();
  });

  it("opens the new Computer and uses the default Primary Bot grant", async () => {
    const { space } = await mountComputers();
    await waitFor(() => expect(listRows().length).toBeGreaterThan(0));
    openAddChoice("Pair via command line");
    typeField("pairing_code", "ABCD-2345");
    press("Add computer");

    await waitFor(() => expect(space.computerAdds).toEqual([{ code: "ABCD-2345" }]));
    const detail = await waitFor(() => detailElement());
    expect(within(detail).getByRole("heading", { level: 2 }).textContent).toBe("Paired Computer");
    expect(detail.textContent).toContain("Reconnect Paired Computer");
    expect(detail.textContent).toContain("Scout");
    expect(dialogNote()).toContain("Computer added");
  });

  it("lets an Admin set the Space's Hosted Computer quotas", async () => {
    const { space } = await mountComputers({
      section: "space-computers",
      setup: (s) => {
        s.computersCapability = {
          hosted_computers: true,
          limit: 3,
          used: 0,
          space_limit: 10,
          space_used: 0,
          always_on: false,
        };
        s.adminComputers = [adminComputer("c1", "Linus Box")];
      },
    });

    await waitFor(() => expect(hostedPaneText()).toContain("Hosted Computer limits"));
    expect(hostedPaneText()).toContain("Per member");
    expect(hostedPaneText()).toContain("3 computers");
    expect(hostedPaneText()).toContain("Entire Space");
    expect(hostedPaneText()).toContain("10 computers");
    press("Change limits");
    await waitFor(() =>
      expect(getDialog().querySelector('[name="desktop_quotas_per_user"]')).toBeTruthy(),
    );
    await waitFor(() =>
      expect(document.activeElement).toBe(field<HTMLInputElement>("desktop_quotas_per_user")),
    );
    expect(field<HTMLInputElement>("desktop_quotas_per_user").value).toBe("3");
    expect(field<HTMLInputElement>("desktop_quotas_per_space").value).toBe("10");

    typeField("desktop_quotas_per_user", "0");
    await waitFor(() => expect(button("Save").disabled).toBe(true));
    typeField("desktop_quotas_per_user", "1");
    typeField("desktop_quotas_per_space", "2");
    await waitFor(() => expect(button("Save").disabled).toBe(false));

    fireEvent.keyDown(field<HTMLInputElement>("desktop_quotas_per_space"), { key: "Enter" });
    await waitFor(() =>
      expect(space.spaceQuotasUpdates).toEqual([
        { hosted_computers_per_user: 1, hosted_computers_per_space: 2 },
      ]),
    );
    await waitFor(() => expect(hostedPaneText()).toContain("1 computer"));
    await waitFor(() => expect(hostedPaneText()).toContain("2 computers"));
    await waitFor(() => expect(dialogNote()).toContain("Hosted Computer limits saved"));
    await waitFor(() => expect(document.activeElement).toBe(button("Change limits")));
  });

  it("does not show Hosted Computer quotas to a Member", async () => {
    const { space } = await mountComputers({
      setup: (s) => {
        s.account.is_admin = false;
        s.account.role = "member";
        s.users = s.users.map((user) =>
          user.id === s.account.id ? { ...user, role: "member" } : user,
        );
        s.computersCapability = {
          hosted_computers: true,
          limit: 3,
          used: 0,
          space_limit: 10,
          space_used: 0,
          always_on: false,
        };
      },
    });

    await waitFor(() => expect(listRows().length).toBeGreaterThan(0));
    openHostedCreate();
    await waitFor(() => expect(getDialog().textContent).toContain("0 of 3 Hosted Computers used"));
    expect(getDialog().textContent).not.toContain("Hosted Computer limits");
    expect(getDialog().textContent).not.toContain("Change limits");
    expect(scopeSwitch()).toBeNull();
    expect(allNavItems()).toHaveLength(10);
    expect(navItem("computers").getAttribute("aria-current")).toBe("page");
    expect(getDialog().querySelector('[data-section="space-computers"]')).toBeNull();
    expect(space.asked).not.toContain("computer_admin_inventory");
  });

  it("force-stops a managed Computer after a second press", async () => {
    const { space } = await mountComputers({
      section: "space-computers",
      setup: (s) => {
        s.computersCapability = {
          hosted_computers: true,
          limit: 3,
          used: 0,
          space_limit: 10,
          space_used: 0,
          always_on: false,
        };
        s.adminComputers = [
          {
            ...adminComputer("c1", "Linus Box"),
            bots: [{ id: "b9", name: "Quill" }],
          },
        ];
      },
    });

    await waitFor(() => expect(hostedPaneText()).toContain("Linus Box"));
    flush(() => fireEvent.click(button("Stop")));
    await waitFor(() => expect(button("Stop this Hosted Computer?")).toBeTruthy());
    flush(() => fireEvent.click(button("Stop this Hosted Computer?")));
    await waitFor(() => expect(space.adminStops).toEqual(["c1"]));
    await waitFor(() => expect(hostedPaneText()).toContain("Asleep"));
    await waitFor(() => expect(dialogNote()).toContain("Hosted Computer stopped"));
  });

  it("refreshes the Admin inventory alongside the personal list on the unified Computers page", async () => {
    const { space } = await mountComputers({
      setup: (s) => {
        s.computersCapability = {
          hosted_computers: true,
          limit: 3,
          used: 0,
          space_limit: 10,
          space_used: 0,
          always_on: false,
        };
        s.adminComputers = [];
      },
    });

    const inventoryReads = () =>
      space.asked.filter((name) => name === "computer_admin_inventory").length;
    await waitFor(() => expect(inventoryReads()).toBeGreaterThan(0));
    openHostedCreate();
    typeField("computer_name", "Work");
    press("Create Hosted Computer");
    await waitFor(() =>
      expect(space.computerCreates).toEqual([{ name: "Work", sharing: "exclusive" }]),
    );
    await waitFor(() => expect(dialogNote()).toContain("Hosted Computer created"));
    chooseScope("Hosted Computers");
    await waitFor(() => expect(hostedPaneText()).toContain("Work"));
    chooseScope("My computers");
    const work = await waitFor(() => {
      const found = listRows().find((row) =>
        row.getAttribute("aria-label")?.startsWith("Open Work,"),
      );
      if (!found) throw new Error("Work is not listed yet");
      return found;
    });
    await openComputer(work.dataset.computer as string);

    flush(() =>
      fireEvent.click(within(detailElement()).getByRole("button", { name: /^Delete Work$/ })),
    );
    await waitFor(() => expect(button("Delete Work?")).toBeTruthy());
    press("Delete Work?");
    await waitFor(() => expect(space.computerDeletes.length).toBe(1));
    await waitFor(() => expect(dialogNote()).toContain("Hosted Computer deleted"));
    chooseScope("Hosted Computers");
    await waitFor(() => expect(hostedPaneText()).toContain("No managed Computers yet."));
  });

  it("refreshes Managed Computers when another client changes one", async () => {
    const { space, setComputerEvents } = await mountComputers({
      section: "space-computers",
      setup: (s) => {
        s.computersCapability = {
          hosted_computers: true,
          limit: 3,
          used: 0,
          space_limit: 10,
          space_used: 0,
          always_on: false,
        };
        s.adminComputers = [];
      },
    });
    await waitFor(() => expect(hostedPaneText()).toContain("No managed Computers yet."));

    space.adminComputers = [adminComputer("remote", "Remote Box")];
    flush(() => setComputerEvents((count) => count + 1));

    await waitFor(() => expect(hostedPaneText()).toContain("Remote Box"));
  });

  it("reloads Managed Computers when the section opens again", async () => {
    const { space } = await mountComputers({
      section: "space-computers",
      setup: (s) => {
        s.computersCapability = {
          hosted_computers: true,
          limit: 3,
          used: 0,
          space_limit: 10,
          space_used: 0,
          always_on: false,
        };
        s.adminComputers = [];
      },
    });
    await waitFor(() => expect(hostedPaneText()).toContain("No managed Computers yet."));

    flush(() => fireEvent.click(navItem("models")));
    await waitFor(() =>
      expect(within(getDialog()).getByRole("region", { name: "Models" })).toBeTruthy(),
    );
    space.adminComputers = [adminComputer("switched", "Switched Box")];
    flush(() => fireEvent.click(navItem("computers")));
    await waitFor(() => expect(scopeSwitch()).toBeTruthy());
    chooseScope("Hosted Computers");
    await waitFor(() => expect(hostedPaneText()).toContain("Switched Box"));
  });

  it("refreshes the Personal list and the Space inventory together on the unified Computers page", async () => {
    const { space, setComputerEvents } = await mountComputers({
      setup: (s) => {
        s.computersCapability = {
          hosted_computers: true,
          limit: 3,
          used: 0,
          space_limit: 10,
          space_used: 0,
          always_on: false,
        };
      },
    });
    const reads = (command: string) => space.asked.filter((name) => name === command).length;
    await waitFor(() => expect(reads("computer_admin_inventory")).toBeGreaterThan(0));
    const personalReads = reads("computer_list");
    const inventoryReads = reads("computer_admin_inventory");

    const base = space.computers[0];
    if (!base) throw new Error("no Computer to update");
    space.computers = [{ ...base, id: "fresh", name: "Fresh Box" }];
    space.adminComputers = [adminComputer("fresh", "Fresh Box")];
    flush(() => setComputerEvents((count) => count + 1));

    await waitFor(() => expect(hostedPaneText()).toContain("Fresh Box"));
    await waitFor(() => expect(reads("computer_list")).toBeGreaterThan(personalReads));
    await waitFor(() => expect(reads("computer_admin_inventory")).toBeGreaterThan(inventoryReads));
    chooseScope("Hosted Computers");
    await waitFor(() => expect(hostedPaneText()).toContain("Fresh Box"));
  });

  it("drops a Space inventory response that lands after leaving Computers", async () => {
    const first = deferred();
    const second = deferred();
    const third = deferred();
    const { space } = await mountComputers({
      section: "preferences",
      waitForReady: false,
      setup: (s) => {
        s.computersCapability = {
          hosted_computers: true,
          limit: 3,
          used: 0,
          space_limit: 10,
          space_used: 0,
          always_on: false,
        };
        s.holds.computer_admin_inventory = [first.promise, second.promise, third.promise];
        s.adminComputers = [];
      },
    });
    flush(() => fireEvent.click(navItem("computers")));
    await drain();
    const inventoryReads = () =>
      space.asked.filter((command) => command === "computer_admin_inventory").length;

    // Leaving Computers retires the read still on its way.
    flush(() => fireEvent.click(navItem("models")));
    await waitFor(() =>
      expect(within(getDialog()).getByRole("region", { name: "Models" })).toBeTruthy(),
    );
    space.adminComputers = [adminComputer("late", "Late Box")];
    first.resolve();
    await drain();
    expect(inventoryReads()).toBe(1);

    // Returning reads fresh inventory, and a stale answer cannot surface.
    space.adminComputers = [adminComputer("fresh", "Fresh Box")];
    flush(() => fireEvent.click(navItem("computers")));
    await drain();
    chooseScope("Hosted Computers");
    await drain();
    expect(hostedPaneText()).not.toContain("Late Box");
    second.resolve();
    await drain();
    third.resolve();
    await waitFor(() => expect(inventoryReads()).toBe(3));
    await waitFor(() => expect(hostedPaneText()).toContain("Fresh Box"));
    expect(hostedPaneText()).not.toContain("Late Box");
  });

  it("keeps only the newest overlapping Space inventory response", async () => {
    const first = deferred();
    const second = deferred();
    const { space, setComputerEvents } = await mountComputers({
      section: "preferences",
      waitForReady: false,
      setup: (s) => {
        s.computersCapability = {
          hosted_computers: true,
          limit: 3,
          used: 0,
          space_limit: 10,
          space_used: 0,
          always_on: false,
        };
        s.holds.computer_admin_inventory = [first.promise, second.promise];
        s.adminComputers = [];
      },
    });
    flush(() => fireEvent.click(navItem("computers")));
    await drain();
    chooseScope("Hosted Computers");
    await drain();

    space.adminComputers = [adminComputer("new", "Newest Box")];
    flush(() => setComputerEvents((count) => count + 1));
    await drain();
    second.resolve();
    await waitFor(() => expect(hostedPaneText()).toContain("Newest Box"));

    space.adminComputers = [adminComputer("old", "Stale Box")];
    first.resolve();
    await waitFor(() =>
      expect(space.asked.filter((command) => command === "computer_admin_inventory")).toHaveLength(
        3,
      ),
    );
    await drain();
    expect(hostedPaneText()).toContain("Newest Box");
    expect(hostedPaneText()).not.toContain("Stale Box");
  });

  it("keeps Computers on the personal list and forgets the inventory after a role downgrade", async () => {
    const { space, setAccount } = await mountComputers({
      setup: (s) => {
        s.computersCapability = {
          hosted_computers: true,
          limit: 3,
          used: 1,
          space_limit: 10,
          space_used: 1,
          always_on: false,
        };
        s.adminComputers = [adminComputer("c1", "Linus Box")];
      },
    });
    await waitFor(() => expect(allNavItems()).toHaveLength(10));
    await waitFor(() => expect(scopeSwitch()).toBeTruthy());
    chooseScope("Hosted Computers");
    await waitFor(() => expect(hostedPaneText()).toContain("Linus Box"));

    // Arm a Space confirmation, which belongs to the Admin's page alone.
    flush(() => fireEvent.click(button("Stop")));
    await waitFor(() => expect(button("Stop this Hosted Computer?")).toBeTruthy());
    const inventoryReads = () =>
      space.asked.filter((command) => command === "computer_admin_inventory").length;
    expect(inventoryReads()).toBeGreaterThan(0);
    const before = inventoryReads();

    space.account.is_admin = false;
    space.account.role = "member";
    space.users = space.users.map((user) =>
      user.id === space.account.id ? { ...user, role: "member" } : user,
    );
    flush(() => setAccount({ ...space.account }));

    await waitFor(() => expect(scopeSwitch()).toBeNull());
    expect(navItem("computers").getAttribute("aria-current")).toBe("page");
    expect(hostedPaneText()).not.toContain("Linus Box");
    expect(
      within(getDialog()).queryByRole("button", { name: "Stop this Hosted Computer?" }),
    ).toBeNull();
    expect(allNavItems()).toHaveLength(10);
    expect(inventoryReads()).toBe(before);
  });

  it("wakes, stops, and deletes an empty Desktop", async () => {
    const { space } = await mountComputers({
      setup: (s) => {
        const desktop = {
          ...s.hostedComputer,
          id: "d1",
          name: "Build Box",
          space: false,
          screen: true,
          online: false,
          asleep: true,
          starting: false,
        };
        s.computers = [desktop];
        s.computersCapability = {
          hosted_computers: true,
          limit: 3,
          used: 0,
          space_limit: 10,
          space_used: 0,
          always_on: false,
        };
      },
    });
    await openComputer("d1");
    await waitFor(() => expect(detailText()).toContain("Asleep"));

    await openComputerMenu();
    fireEvent.click(menuItem("Wake"));
    await waitFor(() => expect(space.computerWakes).toEqual(["d1"]));
    await waitFor(() => expect(detailText()).toContain("Setting up"));

    await openComputerMenu();
    fireEvent.click(menuItem("Stop"));
    await waitFor(() => expect(button("Stop Build Box?")).toBeTruthy());
    expect(space.computerStops).toEqual([]);
    press("Stop Build Box?");
    await waitFor(() => expect(space.computerStops).toEqual(["d1"]));
    await waitFor(() => expect(detailText()).toContain("Asleep"));

    const removeBtn = within(detailElement()).getByRole("button", {
      name: /^Delete Build Box$/,
    }) as HTMLButtonElement;
    await waitFor(() => expect(removeBtn.disabled).toBe(false));
    flush(() => fireEvent.click(removeBtn));
    await waitFor(() => expect(button("Delete Build Box?")).toBeTruthy());
    expect(space.computerDeletes).toEqual([]);
    press("Delete Build Box?");
    await waitFor(() => expect(space.computerDeletes).toEqual(["d1"]));
    await waitFor(() => expect(queryDetail()).toBeNull());
    await waitFor(() => expect(getDialog().textContent).toContain("No Computer added yet"));
    expect(getDialog().textContent).not.toContain("Build Box");
  });

  it("keeps the Computer menu keyboard focus inside Settings", async () => {
    await mountComputers({
      setup: (space) => {
        space.hostedComputer.space = false;
        space.hostedComputer.name = "Build Box";
      },
    });
    await openComputer("p5");
    const trigger = await openComputerMenu();
    const items = within(within(document.body).getByRole("menu")).getAllByRole("menuitem");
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
    const { space } = await mountComputers({
      setup: (s) => {
        const desktop = {
          ...s.hostedComputer,
          id: "d4",
          name: "Work",
          space: false,
          screen: true,
          online: false,
          asleep: true,
          starting: false,
        };
        s.computers = [desktop];
        s.computersCapability = {
          hosted_computers: true,
          limit: 3,
          used: 0,
          space_limit: 10,
          space_used: 0,
          always_on: false,
        };
      },
    });
    await openComputer("d4");

    await openComputerMenu();
    flush(() => fireEvent.click(menuItem("Rename")));
    await waitFor(() => expect(getDialog().querySelector('[name="computer_rename"]')).toBeTruthy());
    await waitFor(() =>
      expect(document.activeElement).toBe(field<HTMLInputElement>("computer_rename")),
    );
    expect(field<HTMLInputElement>("computer_rename").value).toBe("Work");

    typeField("computer_rename", "   ");
    await waitFor(() => expect(button("Save").disabled).toBe(true));
    typeField("computer_rename", "Work 2");
    await waitFor(() => expect(button("Save").disabled).toBe(false));

    fireEvent.keyDown(field<HTMLInputElement>("computer_rename"), { key: "Enter" });
    await waitFor(() =>
      expect(space.computerRenames).toEqual([{ computer: "d4", name: "Work 2" }]),
    );
    await waitFor(() =>
      expect(within(detailElement()).getByRole("heading", { level: 2 }).textContent).toBe("Work 2"),
    );
    await waitFor(() => expect(getDialog().querySelector('[name="computer_rename"]')).toBeNull());
    await waitFor(() => expect(document.activeElement).toBe(menuTrigger()));

    await pressSheetBack();
    await waitFor(() => expect(computerRow("d4").textContent).toContain("Work 2"));
  });

  it("cancels a Desktop rename with Escape and keeps Settings open", async () => {
    const { space } = await mountComputers({
      setup: (s) => {
        const desktop = {
          ...s.hostedComputer,
          id: "d5",
          name: "Work",
          space: false,
          screen: true,
          online: false,
          asleep: true,
          starting: false,
        };
        s.computers = [desktop];
        s.computersCapability = {
          hosted_computers: true,
          limit: 3,
          used: 0,
          space_limit: 10,
          space_used: 0,
          always_on: false,
        };
      },
    });
    await openComputer("d5");

    const trigger = await openComputerMenu();
    flush(() => fireEvent.click(menuItem("Rename")));
    await waitFor(() => expect(getDialog().querySelector('[name="computer_rename"]')).toBeTruthy());
    fireEvent.keyDown(field<HTMLInputElement>("computer_rename"), { key: "Escape" });

    await waitFor(() => expect(getDialog().querySelector('[name="computer_rename"]')).toBeNull());
    expect(getDialog()).toBeTruthy();
    expect(space.computerRenames).toEqual([]);
    await waitFor(() => expect(document.activeElement).toBe(trigger));
  });

  it("makes an exclusive Hosted Computer shared", async () => {
    const { space } = await mountComputers({
      setup: (s) => {
        s.hostedComputer.space = false;
        s.hostedComputer.sharing = "exclusive";
      },
    });
    await openComputer("p5");

    expect(detailText()).toContain("Hosted Computer");
    expect(detailText()).toContain("One Bot only");
    await openComputerMenu();
    fireEvent.click(menuItem("Share with my Bots"));
    await waitFor(() =>
      expect(space.computerUpdates).toEqual([{ computer: "p5", sharing: "shared" }]),
    );
    await waitFor(() => expect(dialogNote()).toContain("This Computer now takes any of your Bots"));
    await waitFor(() => expect(detailText()).toContain("My Bots share it"));
    expect(detailText()).not.toContain("One Bot only");
    expect(within(getDialog()).queryByRole("button", { name: "Share with my Bots" })).toBeNull();
  });

  it("names every Computer it lists, even one with no workspace", async () => {
    await mountComputers({
      setup: (space) => {
        space.computer.working_dir = "";
        space.otherComputer.working_dir = "";
      },
    });

    await waitFor(() => expect(listRows()).toHaveLength(2));
    expect(listRows().map((row) => row.getAttribute("aria-label"))).toEqual([
      "Open Workstation, Online",
      "Open Laptop, Offline",
    ]);
    expect(computerRow("p1").textContent).toContain("Online");
    expect(computerRow("p9").textContent).toContain("Offline");

    await openComputer("p1");
    expect(detailText()).toContain("Local Computer");
    expect(detailText()).toContain("My Bots share it");
    expect(detailText()).toContain("Online");
    await pressSheetBack();
    await waitFor(() => expect(queryDetail()).toBeNull());

    await openComputer("p9");
    expect(detailText()).toContain("Offline");
  });

  it("resets a Hosted Computer from its details", async () => {
    const { space } = await mountComputers({
      setup: (s) => {
        s.bot.computer = "p1";
        s.hostedComputer.space = false;
      },
    });

    // Only a Hosted Computer offers a reset: a Local one belongs to its machine.
    await openComputer("p1");
    await openComputerMenu();
    expect(
      within(within(document.body).getByRole("menu")).queryByRole("menuitem", {
        name: "Reset working directory",
      }),
    ).toBeNull();
    fireEvent.keyDown(menuItem("Rename"), { key: "Escape" });
    await waitFor(() => expect(document.activeElement).toBe(menuTrigger()));
    await pressSheetBack();
    await waitFor(() => expect(queryDetail()).toBeNull());

    await openComputer("p5");
    await openComputerMenu();
    flush(() => fireEvent.click(menuItem("Reset working directory")));
    expect(space.resets).toHaveLength(0);
    await waitFor(() => expect(button("Reset Space Computer?")).toBeTruthy());

    press("Reset Space Computer?");
    await waitFor(() => expect(space.resets).toEqual(["p5"]));
    await waitFor(() => expect(dialogNote()).toContain("Working directory cleared"));
  });

  it("removes a Local Computer from the named Space and hides it from the list", async () => {
    const { space } = await mountComputers({
      deployment: { space_name: "Core Space" },
      setup: (s) => {
        s.hostedComputer.space = false;
      },
    });
    await openComputer("p1");

    await openComputerMenu();
    expect(
      within(within(document.body).getByRole("menu")).queryByRole("menuitem", {
        name: "Remove from Core Space",
      }),
    ).toBeNull();
    fireEvent.keyDown(menuItem("Rename"), { key: "Escape" });
    await waitFor(() => expect(document.activeElement).toBe(menuTrigger()));

    const removeBtn = within(detailElement()).getByRole("button", {
      name: /^Remove from Core Space/,
    });
    expect(removeBtn.textContent).toBe("Remove from Core Space");

    flush(() => fireEvent.click(removeBtn));
    expect(space.revoked).toHaveLength(0);
    await waitFor(() => expect(button("Remove from Core Space")).toBeTruthy());
    expect(getDialog().textContent).toContain(
      "After removal, this computer disconnects from the current Space. Move these Bots to another computer before their computer actions can work again: Scout.",
    );

    press("Remove from Core Space");
    await waitFor(() => expect(space.revoked).toEqual(["p1"]));
    await waitFor(() => expect(dialogNote()).toContain("Computer removed"));
    expect(space.computer.paired).toBe(false);
    await waitFor(() => expect(queryDetail()).toBeNull());
    expect(getDialog().querySelector('button[data-computer="p1"]')).toBeNull();
  });

  it("changes a Local Computer's execution policy from the Computer page linked by Permissions", async () => {
    const { space } = await mountComputers({ section: "approvals" });
    const pane = within(
      await waitFor(() => within(getDialog()).getByRole("region", { name: "Approvals" })),
    );
    await waitFor(() =>
      expect(pane.getByRole("button", { name: /Computer settings.*Workstation/ })).toBeTruthy(),
    );
    flush(() =>
      fireEvent.click(pane.getByRole("button", { name: /Computer settings.*Workstation/ })),
    );
    const detail = await waitFor(() => {
      const found = getDialog().querySelector<HTMLElement>('div[data-computer="p1"]');
      if (!found) throw new Error("no p1 detail");
      return found;
    });
    expect(within(detail).getByText("Execution policy")).toBeTruthy();
    const summary = within(detail).getByText("Execution policy").closest("summary");
    if (!summary) throw new Error("no Execution policy summary");
    flush(() => fireEvent.click(summary));
    const group = within(detail).getByRole("radiogroup", { name: "Execution policy" });
    const current = group.querySelector<HTMLInputElement>('input[type="radio"]:checked');
    expect(current?.value).toBe("ask_first");

    const askEvery = group.querySelector<HTMLInputElement>(
      'input[type="radio"][value="ask_every"]',
    );
    if (!askEvery) throw new Error("no ask-every policy control");
    flush();
    fireEvent.click(askEvery);
    flush();
    await waitFor(() =>
      expect(space.computerPolicies).toEqual([{ computer: "p1", policy: "ask_every" }]),
    );
    await waitFor(() =>
      expect(group.querySelector<HTMLInputElement>('input[type="radio"]:checked')?.value).toBe(
        "ask_every",
      ),
    );
  });
});
