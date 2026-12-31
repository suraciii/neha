import { cleanup, fireEvent, render, waitFor, within } from "@solidjs/testing-library";
import qrcode from "qrcode-generator";
import { createSignal, createStore, flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import type {
  Bot,
  Commands,
  Computer,
  DeploymentConfig,
  Model,
  Provider,
  SpaceInvitation,
  User,
} from "@/shared/api";
import { ProtocolError } from "@/shared/api";
import { ApiError, api } from "@/shared/http";
import { setLocale } from "@/shared/i18n";
import {
  closeShortcutLayer,
  forgetShortcutLayers,
  openShortcutLayer,
} from "@/shared/lib/interaction";
import { deploymentConfigOf, hostAccountOf } from "@/test/builders";
import { createFakeSpace, type FakeSpace } from "@/test/fakeSpace";
import { stubApi } from "@/test/view";
import type { SettingsSection } from "../model/route";
import { emptySettingsState, type SettingsState } from "../model/store";
import SettingsPage from "./SettingsPage";

function pendingInvitation(id = "inv7", label = ""): SpaceInvitation {
  return {
    id,
    label,
    created_at: new Date(2026, 0, 1, 12).getTime() * 1_000,
    expires_at: new Date(2026, 0, 8, 12).getTime() * 1_000,
    status: "pending",
    max_uses: 0,
    use_count: 0,
  };
}

interface MountOptions {
  section?: SettingsSection;
  openInviteForm?: boolean;
  waitForReady?: boolean;
  deployment?: Partial<DeploymentConfig>;
  setup?: (space: FakeSpace) => void;
}

const onEscapeKeydown = (event: KeyboardEvent) => {
  if (event.defaultPrevented || event.isComposing) return;
  if (event.key === "Escape" && closeShortcutLayer()) event.preventDefault();
};

async function mountPeople(options: MountOptions = {}) {
  const { space, createCommands } = createFakeSpace();
  space.reset();
  options.setup?.(space);
  stubApi({ space, deployment: options.deployment });
  const typedCommands = createCommands() as unknown as Commands;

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
  const [section, setSection] = createSignal<SettingsSection | null>(options.section ?? "members");

  document.addEventListener("keydown", onEscapeKeydown);
  openShortcutLayer({ id: "settings", close: () => setOpen(false) });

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
      computerEvents={() => 0}
      ruleEvents={() => 0}
      open={open}
      section={section}
      mobile={() => false}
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
      readInFlightMode={async () => {}}
      writeInFlightMode={async () => {}}
      readApprovalMode={async () => {}}
      writeApprovalMode={async () => {}}
      writeReviewModel={async () => {}}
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
  if (options.openInviteForm) {
    flush(() => press("Invite member"));
  }
  return { view, space, dialog, state, setSection };
}

function getDialog(): HTMLElement {
  return within(document.body).getByRole("dialog");
}

function pane(name: string): HTMLElement {
  return within(getDialog()).getByRole("region", {
    name: name === "Members" ? /^Members/ : name,
  });
}

function paneText(name: string): string {
  return pane(name).textContent ?? "";
}

function navItem(id: string): HTMLButtonElement {
  const nav = within(getDialog()).getByRole("navigation", { name: "Settings sections" });
  const item = nav.querySelector<HTMLButtonElement>(`button[data-section="${id}"]`);
  if (!item) throw new Error(`no Settings nav item for ${id}`);
  return item;
}

function button(name: string): HTMLButtonElement {
  const byText = Array.from(getDialog().querySelectorAll<HTMLButtonElement>("button")).find(
    (item) => item.textContent?.trim() === name || item.getAttribute("aria-label")?.trim() === name,
  );
  if (byText) return byText;
  return within(getDialog()).getByRole("button", { name }) as HTMLButtonElement;
}

function queryButton(name: string): HTMLButtonElement | null {
  const byText = Array.from(getDialog().querySelectorAll<HTMLButtonElement>("button")).find(
    (item) => item.textContent?.trim() === name || item.getAttribute("aria-label")?.trim() === name,
  );
  if (byText) return byText;
  return within(getDialog()).queryByRole("button", { name }) as HTMLButtonElement | null;
}

function press(name: string) {
  flush(() => fireEvent.click(button(name)));
}

function inviteLabel(): HTMLInputElement {
  return within(getDialog()).getByRole("textbox", { name: /Note/ }) as HTMLInputElement;
}

function allRows(): HTMLElement[] {
  const rows: HTMLElement[] = [];
  const dialog = getDialog();
  const membersHeading = within(dialog).queryByRole("heading", { level: 3, name: "Members" });
  const membersList = membersHeading?.parentElement?.nextElementSibling;
  if (membersList) {
    rows.push(...(Array.from(membersList.children) as HTMLElement[]));
  }
  const invitesRegion = within(dialog).queryByRole("region", { name: "Invitations" });
  if (invitesRegion) {
    for (const child of Array.from(invitesRegion.children)) {
      if (child.tagName === "DIV") {
        rows.push(...(Array.from(child.children) as HTMLElement[]));
      }
    }
  }
  return rows;
}

function listRow(name: string): HTMLElement {
  const found = allRows().find((item) => (item.textContent ?? "").includes(name));
  if (!found) throw new Error(`no ${name} row in Settings dialog`);
  return found;
}

function queryListRow(name: string): HTMLElement | null {
  return allRows().find((item) => (item.textContent ?? "").includes(name)) ?? null;
}

function chooseRole(name: string, action: string) {
  const page = within(document.body);
  flush(() => fireEvent.click(page.getByRole("button", { name: `Manage ${name}` })));
  flush(() => fireEvent.click(page.getByRole("menuitem", { name: `${action} ${name}` })));
}

function startTransfer() {
  const summary = within(getDialog()).getByText("Transfer ownership").closest("summary");
  if (!summary) throw new Error("no Transfer ownership summary");
  flush(() => fireEvent.click(summary));
  press("Transfer Space");
}

function statusText(): string {
  return within(getDialog())
    .queryAllByRole("status")
    .map((node) => node.textContent ?? "")
    .join("\n");
}

function alertText(): string {
  return within(getDialog())
    .queryAllByRole("alert")
    .map((node) => node.textContent ?? "")
    .join("\n");
}

function queryInviteCreatedRegion(): HTMLElement | null {
  return within(getDialog()).queryByRole("region", { name: "Invitation created" });
}

describe("PeopleSettings slice", () => {
  afterEach(() => {
    document.removeEventListener("keydown", onEscapeKeydown);
    cleanup();
    vi.restoreAllMocks();
    forgetShortcutLayers();
    flush(() => setLocale("en-US"));
    history.replaceState(null, "", "/");
  });

  it("lists every User with the role each holds and marks the reader", async () => {
    const { space } = await mountPeople();

    expect(listRow("Ada").textContent).toContain("(you)");
    expect(listRow("Ada").textContent).toContain("Owner");
    expect(listRow("Grace").textContent).toContain("Admin");
    expect(listRow("Linus").textContent).toContain("Member");
    expect(space.asked).toContain("user_list");
    expect(queryButton("Leave Space")).toBeNull();
    expect(within(listRow("Ada")).queryByRole("button", { name: "Manage Ada" })).toBeNull();
  });

  it("offers no switch that turns off a new Member's Primary Bot", async () => {
    const { space } = await mountPeople({ section: "models" });

    expect(space.asked).toContain("space_settings");
    expect(getDialog().querySelector('input[name="welcome_bot"]')).toBeNull();
    expect(paneText("Models")).not.toContain("Create a Bot for new Members");
    expect(getDialog().querySelector('input[name="allow_personal_providers"]')).toBeTruthy();
  });

  it("shows a loading state until the Space policies arrive", async () => {
    let release = () => {};
    await mountPeople({
      section: "models",
      waitForReady: false,
      setup: (space) => {
        release = space.holdCommand("space_settings");
      },
    });

    await waitFor(() => expect(paneText("Models")).toContain("Loading"));
    expect(getDialog().querySelector('input[name="allow_personal_providers"]')).toBeNull();
    release();
    await waitFor(() =>
      expect(
        getDialog().querySelector<HTMLInputElement>('input[name="allow_personal_providers"]')
          ?.checked,
      ).toBe(true),
    );
  });

  it("shows a local read error instead of unconfirmed defaults when policies fail", async () => {
    await mountPeople({
      section: "models",
      setup: (space) => {
        space.account.is_admin = false;
        space.account.role = "member";
        space.refuse.space_settings = new Error("the Space could not read its policies");
      },
    });

    await waitFor(() => expect(paneText("Models")).toContain("This could not be read."));
    expect(getDialog().querySelector('input[name="allow_personal_providers"]')).toBeNull();
  });

  it("lists only pending links under readable names and creates a labelled link", async () => {
    const { space } = await mountPeople({
      setup: (s) => {
        s.invitations = [
          pendingInvitation("inv7", "Alice"),
          { ...pendingInvitation("inv8"), max_uses: 1 },
        ];
      },
    });

    expect(listRow("Alice").textContent).toMatch(/0 used · Unlimited · Expires .+ · 12:00/);
    expect(listRow("Invitation link 02").textContent).toMatch(/Single use · Expires .+ · 12:00/);

    press("Invite member");
    expect(paneText("Members")).toContain("Note (optional)");

    flush(() => fireEvent.input(inviteLabel(), { target: { value: " Alice " } }));
    press("Create invitation");

    await waitFor(() =>
      expect(space.invitationCreates).toContainEqual({ label: "Alice", secret: "secret1" }),
    );
    await waitFor(() => expect(space.invitations).toHaveLength(3));
    expect(space.invitations.map((known) => known.id)).toEqual(["inv1", "inv7", "inv8"]);
    await waitFor(() => expect(button("Done")).toBeTruthy());
    press("Done");
    expect(paneText("Members")).toContain("Alice");
    press("Invite member");
    expect(inviteLabel().value).toBe("");

    const widest = "😀".repeat(64);
    flush(() => fireEvent.input(inviteLabel(), { target: { value: widest } }));
    press("Create invitation");
    await waitFor(() =>
      expect(space.invitationCreates).toContainEqual({ label: widest, secret: "secret2" }),
    );
    await waitFor(() => expect(button("Done")).toBeTruthy());
    press("Done");
    press("Invite member");

    expect(inviteLabel().value).toBe("");
    press("Create invitation");
    await waitFor(() =>
      expect(space.invitationCreates).toContainEqual({ label: "", secret: "secret3" }),
    );
  });

  it("makes an invitation and shows its link and QR code once", async () => {
    const { space } = await mountPeople({ openInviteForm: true });
    press("Create invitation");

    await waitFor(() => expect(space.invitationSeq).toBe(1));
    const created = await waitFor(() => {
      const region = queryInviteCreatedRegion();
      if (!region) throw new Error("no invitation created region");
      return region;
    });
    expect(created.textContent).toContain(`${location.origin}/space-invite#secret1`);

    const qr = created.querySelector('svg[role="img"]');
    expect(qr?.getAttribute("aria-label")).toBe("Invitation QR code");
    expect(qr?.querySelector("path")?.getAttribute("d")).not.toBe("");

    const text = paneText("Members");
    expect(text).toContain("copy the link again from the list");
    expect(text).toContain("Invitation link 01");
    expect(text).toContain("0 used · Unlimited");
    expect(text).toMatch(/Expires .+ · 12:00/);
    expect(button("Revoke link")).toBeTruthy();

    press("Done");
    expect(queryInviteCreatedRegion()).toBeNull();
    expect(listRow("Invitation link 01").textContent).toMatch(/Expires .+ · 12:00/);
    expect(getDialog().textContent).not.toContain("secret1");
  });

  it("keeps Escape on the invitation page during and after creation", async () => {
    const { space } = await mountPeople({ openInviteForm: true });
    const release = space.holdCommand("invitation_create");
    press("Create invitation");

    await waitFor(() => expect(button("Working…").disabled).toBe(true));
    flush(() => closeShortcutLayer());
    expect(inviteLabel()).toBeTruthy();
    release();
    await waitFor(() => expect(button("Done")).toBeTruthy());
    expect(queryInviteCreatedRegion()).toBeTruthy();
    flush(() => closeShortcutLayer());
    await waitFor(() => expect(button("Invite member")).toBeTruthy());
    expect(queryInviteCreatedRegion()).toBeNull();
  });

  it("offers no direct username mode when the Deployment does not enable direct invitations", async () => {
    const { space } = await mountPeople({ openInviteForm: true });
    expect(queryButton("By username")).toBeNull();
    expect(paneText("Members")).not.toContain("Invitation kind");
    press("Create invitation");
    await waitFor(() =>
      expect(space.invitationCreates).toContainEqual({ label: "", secret: "secret1" }),
    );
  });

  it("keeps the one-time link until Done instead of replacing it from the header", async () => {
    const { space } = await mountPeople({ openInviteForm: true });
    press("Create invitation");
    await waitFor(() =>
      expect(queryInviteCreatedRegion()?.textContent).toContain(
        `${location.origin}/space-invite#secret1`,
      ),
    );

    expect(button("Done")).toBeTruthy();
    expect(queryButton("Invite member")).toBeNull();
    expect(queryButton("Create invitation")).toBeNull();

    press("Done");
    await waitFor(() => expect(queryInviteCreatedRegion()).toBeNull());
    expect(space.invitations).toHaveLength(1);

    press("Invite member");
    press("Create invitation");
    await waitFor(() =>
      expect(queryInviteCreatedRegion()?.textContent).toContain(
        `${location.origin}/space-invite#secret2`,
      ),
    );
    expect(space.invitations).toHaveLength(2);
    expect(space.invitations.every((known) => known.status === "pending")).toBe(true);
  });

  it("copies the one-time link", async () => {
    const writeText = vi.fn().mockResolvedValue(undefined);
    Object.defineProperty(navigator, "clipboard", {
      configurable: true,
      value: { writeText },
    });
    try {
      await mountPeople({ openInviteForm: true });
      press("Create invitation");
      await waitFor(() => expect(queryInviteCreatedRegion()).toBeTruthy());

      press("Copy link");
      await waitFor(() =>
        expect(writeText).toHaveBeenCalledWith(`${location.origin}/space-invite#secret1`),
      );
      await waitFor(() => expect(button("Link copied")).toBeTruthy());
    } finally {
      Reflect.deleteProperty(navigator, "clipboard");
    }
  });

  it("shows how to get a link when the answer carries no secret", async () => {
    await mountPeople({
      openInviteForm: true,
      setup: (space) => {
        space.redactInvitation = true;
      },
    });
    press("Create invitation");

    await waitFor(() =>
      expect(getDialog().textContent).toContain(
        "That link was already shown and cannot be shown again.",
      ),
    );
    expect(getDialog().querySelector('svg[role="img"]')).toBeNull();
    expect(getDialog().textContent).not.toContain("/space-invite#");
  });

  it("draws the QR code the link makes, with a quiet zone", async () => {
    await mountPeople({ openInviteForm: true });
    press("Create invitation");
    const created = await waitFor(() => {
      const region = queryInviteCreatedRegion();
      if (!region) throw new Error("no invitation created region");
      return region;
    });

    const link = `${location.origin}/space-invite#secret1`;
    const expected = qrcode(0, "M");
    expected.addData(link);
    expected.make();
    const count = expected.getModuleCount();
    const quiet = 4;
    const modules: string[] = [];
    for (let row = 0; row < count; row += 1) {
      for (let col = 0; col < count; col += 1) {
        if (expected.isDark(row, col)) modules.push(`M${col + quiet} ${row + quiet}h1v1h-1z`);
      }
    }
    const svg = created.querySelector('svg[role="img"]');
    expect(svg?.getAttribute("viewBox")).toBe(`0 0 ${count + quiet * 2} ${count + quiet * 2}`);
    expect(svg?.querySelector("path")?.getAttribute("d")).toBe(modules.join(""));
  });

  it("warns that a Local Space's link reaches only nearby devices", async () => {
    await mountPeople({ openInviteForm: true });

    expect(paneText("Members")).toContain(
      "A Local Space's link works only from a device that can reach this machine.",
    );
  });

  it("clears the one-time panel when its invitation is revoked from the answer", async () => {
    const { space } = await mountPeople({ openInviteForm: true });
    press("Create invitation");
    await waitFor(() => expect(queryInviteCreatedRegion()).toBeTruthy());

    press("Revoke link");
    await waitFor(() => expect(button("Confirm revoke")).toBeTruthy());
    press("Confirm revoke");
    await waitFor(() => expect(space.invitationRevokes).toHaveLength(1));
    await waitFor(() => expect(queryInviteCreatedRegion()).toBeNull());
    expect(space.invitations[0]?.status).toBe("revoked");
    expect(button("Invite member")).toBeTruthy();
    expect(queryButton("Done")).toBeNull();
    await waitFor(() => expect(document.activeElement).toBe(button("Invite member")));
  });

  it("shows each pending invitation's expiry and revokes only the named one", async () => {
    const { space } = await mountPeople({
      setup: (s) => {
        s.invitations = [pendingInvitation("inv7", "Alice"), pendingInvitation("inv8")];
      },
    });

    await waitFor(() => expect(paneText("Members")).toContain("Invitation link 02"));
    expect(paneText("Members")).toMatch(/Expires .+ · 12:00/);

    flush(() => fireEvent.click(within(listRow("Alice")).getByRole("button", { name: /^Revoke/ })));
    await waitFor(() => expect(button("Confirm revoke")).toBeTruthy());
    expect(listRow("Alice").textContent).toContain("Revoke “Alice”?");
    expect(space.invitationRevokes).toHaveLength(0);

    flush(() =>
      fireEvent.click(within(listRow("Alice")).getByRole("button", { name: "Confirm revoke" })),
    );
    await waitFor(() => expect(space.invitationRevokes).toEqual(["inv7"]));
    await waitFor(() => expect(statusText()).toContain("Invitation revoked"));
    expect(queryListRow("Alice")).toBeNull();
    await waitFor(() => expect(listRow("Invitation link 02")).toBeTruthy());
    expect(space.invitations.find((known) => known.id === "inv7")?.status).toBe("revoked");
    await waitFor(() =>
      expect(document.activeElement).toBe(
        within(listRow("Invitation link 02")).getByRole("button", { name: /^Revoke/ }),
      ),
    );
  });

  it("keeps Escape on an armed confirmation when focus is outside it", async () => {
    const { space } = await mountPeople();
    chooseRole("Linus", "Make Admin");
    await waitFor(() => expect(button("Confirm change")).toBeTruthy());
    const outside = navItem("models");
    outside.focus();

    fireEvent.keyDown(outside, { key: "Escape" });

    await waitFor(() => expect(queryButton("Confirm change")).toBeNull());
    expect(getDialog()).toBeTruthy();
    expect(space.roleChanges).toHaveLength(0);
  });

  it("changes a Member's role and lists the answer", async () => {
    const { space } = await mountPeople();

    chooseRole("Linus", "Make Admin");
    expect(space.roleChanges).toHaveLength(0);
    press("Confirm change");
    await waitFor(() => expect(space.roleChanges).toEqual([{ user: "u3", role: "admin" }]));
    await waitFor(() => expect(listRow("Linus").textContent).toContain("Admin"));
    await waitFor(() => expect(statusText()).toContain("Role saved"));
    chooseRole("Linus", "Make Member");
    press("Cancel");
    expect(space.roleChanges).toHaveLength(1);
  });

  it("transfers the Space after a confirmation that names the User", async () => {
    const { space } = await mountPeople();

    startTransfer();
    await waitFor(() => expect(button("Transfer to Grace?")).toBeTruthy());
    expect(paneText("Members")).toContain(
      "This makes Grace the Space Owner. You become an Admin and keep access.",
    );
    expect(space.transfers).toHaveLength(0);

    press("Transfer to Grace?");
    await waitFor(() => expect(space.transfers).toEqual(["u2"]));
    await waitFor(() => expect(listRow("Grace").textContent).toContain("Owner"));
    expect(listRow("Ada").textContent).toContain("(you)");
    expect(listRow("Ada").textContent).toContain("Admin");
    await waitFor(() => expect(queryButton("Transfer Space")).toBeNull());
    expect(queryButton("Make Admin")).toBeNull();
    await waitFor(() => expect(statusText()).toContain("Space transferred"));
    await waitFor(() =>
      expect(document.activeElement).toBe(
        within(pane("Members")).getByRole("heading", { level: 3, name: "Members" }),
      ),
    );
    await waitFor(() => expect(button("Invite member")).toBeTruthy());
    flush(() => fireEvent.click(navItem("models")));
    await waitFor(() => expect(statusText()).not.toContain("Space transferred"));
  });

  it("keeps the last note while a transfer is armed and cancelled", async () => {
    const { space } = await mountPeople();

    chooseRole("Linus", "Make Admin");
    press("Confirm change");
    await waitFor(() => expect(statusText()).toContain("Role saved"));
    startTransfer();
    await waitFor(() => expect(button("Transfer to Grace?")).toBeTruthy());
    expect(statusText()).toContain("Role saved");

    press("Cancel");
    await waitFor(() => expect(button("Transfer Space")).toBeTruthy());
    expect(statusText()).toContain("Role saved");
    expect(space.transfers).toHaveLength(0);
  });

  it("lets an Admin invite without offering role changes", async () => {
    await mountPeople({
      setup: (space) => {
        space.account.role = "admin";
        space.users = [
          { id: "u1", display_name: "Ada", role: "admin", authenticator: false },
          { id: "u2", display_name: "Grace", role: "owner", authenticator: false },
          { id: "u3", display_name: "Linus", role: "member", authenticator: false },
        ];
        space.invitations = [pendingInvitation()];
      },
    });

    expect(listRow("Ada").textContent).toContain("Admin");
    flush(() => fireEvent.click(within(getDialog()).getByRole("button", { name: "Manage Linus" })));
    expect(within(document.body).queryByRole("menuitem", { name: /^Make / })).toBeNull();
    expect(
      within(document.body).getByRole("menuitem", { name: "Remove from Space Linus" }),
    ).toBeTruthy();
    expect(within(getDialog()).queryByRole("button", { name: "Manage Ada" })).toBeNull();
    expect(within(getDialog()).queryByRole("button", { name: "Manage Grace" })).toBeNull();
    expect(queryButton("Transfer Space")).toBeNull();
    await waitFor(() =>
      expect(within(getDialog()).getByRole("button", { name: /^Revoke/ })).toBeTruthy(),
    );
    expect(button("Invite member")).toBeTruthy();
  });

  it("shows a Member the list alone", async () => {
    const { space } = await mountPeople({
      setup: (s) => {
        s.account.role = "member";
        s.account.is_admin = false;
        s.users = [
          { id: "u1", display_name: "Ada", role: "member", authenticator: false },
          { id: "u2", display_name: "Grace", role: "owner", authenticator: false },
          { id: "u3", display_name: "Linus", role: "member", authenticator: false },
        ];
      },
    });

    expect(listRow("Ada").textContent).toContain("(you)");
    expect(listRow("Grace").textContent).toContain("Owner");
    expect(within(getDialog()).queryByRole("alert")).toBeNull();
    expect(getDialog().querySelector('[data-section="invitations"]')).toBeNull();
    expect(queryButton("Invite member")).toBeNull();
    expect(queryButton("Create invitation")).toBeNull();
    expect(queryButton("Revoke")).toBeNull();
    expect(queryButton("Transfer Space")).toBeNull();
    expect(queryButton("Edit")).toBeNull();
    expect(within(getDialog()).queryByRole("button", { name: "Manage Ada" })).toBeNull();
    expect(within(getDialog()).queryByRole("button", { name: "Manage Grace" })).toBeNull();
    expect(space.asked).toContain("user_list");
    expect(space.asked).toContain("space_settings");

    flush(() => fireEvent.click(navItem("models")));
    await waitFor(() => expect(paneText("Models")).toContain("For every Member"));
    expect(getDialog().querySelector('input[name="welcome_bot"]')).toBeNull();
    expect(getDialog().querySelector('input[name="allow_personal_providers"]')).toBeNull();
    expect(space.invitationReads).toBe(0);
    expect(space.invitationCreates).toHaveLength(0);
  });

  it("says which role a refused role change needs", async () => {
    const { space } = await mountPeople();
    space.refuse.user_set_role = new ProtocolError(
      "forbidden",
      "only the Space Owner changes a role",
    );
    chooseRole("Linus", "Make Admin");
    press("Confirm change");

    await waitFor(() => expect(alertText()).toContain("Only the Space Owner can change roles."));
  });

  it("says which role a refused invitation needs", async () => {
    const { space } = await mountPeople({ openInviteForm: true });
    space.refuse.invitation_create = new ProtocolError(
      "forbidden",
      "only the Space Owner or an Admin invites a User",
    );
    press("Create invitation");

    await waitFor(() =>
      expect(alertText()).toContain("Only the Space Owner or an Admin can manage invitations."),
    );
  });

  it("keeps the page's inline error for an invitation that is gone", async () => {
    const { space } = await mountPeople({
      setup: (s) => {
        s.invitations = [pendingInvitation()];
      },
    });
    space.refuse.invitation_revoke = new ProtocolError("not_found", "no such invitation");

    const revokeBtn = await waitFor(() =>
      within(getDialog()).getByRole("button", { name: /^Revoke/ }),
    );
    flush(() => fireEvent.click(revokeBtn));
    await waitFor(() => expect(button("Confirm revoke")).toBeTruthy());
    press("Confirm revoke");

    await waitFor(() => expect(alertText()).toContain("That record is no longer available."));
  });

  it("previews what removing a Member cleans up, then removes them", async () => {
    const impact = {
      owned_bots: 2,
      shared_bots: 1,
      affected_other_automations: 1,
      shared_pages_to_archive: 3,
      private_pages_deleted: 2,
      groups_needing_successor: 1,
      open_tasks_to_cancel: 2,
    };
    const preview = vi.spyOn(api, "memberRemoveImpact").mockResolvedValue(impact);
    const { space } = await mountPeople();
    const remove = vi.spyOn(api, "removeMember").mockImplementation(async (id) => {
      space.users = space.users.filter((known) => known.id !== id);
    });

    flush(() =>
      fireEvent.click(within(listRow("Linus")).getByRole("button", { name: "Manage Linus" })),
    );
    flush(() =>
      fireEvent.click(
        within(document.body).getByRole("menuitem", { name: "Remove from Space Linus" }),
      ),
    );
    await waitFor(() => expect(button("Confirm remove")).toBeTruthy());
    expect(preview).toHaveBeenCalledWith("u3");
    expect(remove).not.toHaveBeenCalled();

    const text = paneText("Members");
    expect(text).toContain("Remove Linus from");
    expect(text).toContain("Owned Bots: 2 Bots, 1 shared");
    expect(text).toContain("Other Members' Automations: 1 affected");
    expect(text).toContain("Shared Pages: 3 moved to read-only");
    expect(text).toContain("Private Pages: 2 will be deleted");
    expect(text).toContain("Groups needing a new owner: 1 Group");
    expect(text).toContain("Unfinished Tasks: 2 will be canceled");
    expect(text).toContain("Their account and other Spaces are unaffected.");

    press("Confirm remove");
    await waitFor(() => expect(remove).toHaveBeenCalledWith("u3"));
    await waitFor(() => expect(queryListRow("Linus")).toBeNull());
    await waitFor(() => expect(statusText()).toContain("Member removed"));
  });

  it("offers only retry and cancel when the removal preview cannot be read", async () => {
    const impact = {
      owned_bots: 1,
      shared_bots: 0,
      affected_other_automations: 0,
      shared_pages_to_archive: 0,
      private_pages_deleted: 0,
      groups_needing_successor: 0,
      open_tasks_to_cancel: 0,
    };
    const preview = vi
      .spyOn(api, "memberRemoveImpact")
      .mockRejectedValueOnce(new Error("no impact"))
      .mockResolvedValueOnce(impact);
    const remove = vi.spyOn(api, "removeMember").mockResolvedValue(undefined);
    await mountPeople();

    flush(() =>
      fireEvent.click(within(listRow("Linus")).getByRole("button", { name: "Manage Linus" })),
    );
    flush(() =>
      fireEvent.click(
        within(document.body).getByRole("menuitem", { name: "Remove from Space Linus" }),
      ),
    );
    await waitFor(() =>
      expect(getDialog().textContent).toContain(
        "Could not load what removing Linus will clean up. Linus is still in this Space.",
      ),
    );
    expect(queryButton("Confirm remove")).toBeNull();
    expect(remove).not.toHaveBeenCalled();
    expect(preview).toHaveBeenCalledTimes(1);
    expect(within(getDialog()).getAllByRole("alert")).toHaveLength(1);

    press("Try again");
    await waitFor(() => expect(button("Confirm remove")).toBeTruthy());
    expect(preview).toHaveBeenCalledTimes(2);
    press("Cancel");
    await waitFor(() => expect(queryButton("Confirm remove")).toBeNull());
    expect(remove).not.toHaveBeenCalled();
    expect(within(getDialog()).queryByRole("alert")).toBeNull();
  });

  it("treats a cleanup-pending removal as done and does not offer it again", async () => {
    vi.spyOn(api, "memberRemoveImpact").mockResolvedValue({
      owned_bots: 0,
      shared_bots: 0,
      affected_other_automations: 0,
      shared_pages_to_archive: 0,
      private_pages_deleted: 0,
      groups_needing_successor: 0,
      open_tasks_to_cancel: 0,
    });
    const remove = vi
      .spyOn(api, "removeMember")
      .mockRejectedValue(new ApiError(503, "cleanup_pending", "cleanup continues"));
    await mountPeople();

    flush(() =>
      fireEvent.click(within(listRow("Linus")).getByRole("button", { name: "Manage Linus" })),
    );
    flush(() =>
      fireEvent.click(
        within(document.body).getByRole("menuitem", { name: "Remove from Space Linus" }),
      ),
    );
    await waitFor(() => expect(button("Confirm remove")).toBeTruthy());
    press("Confirm remove");
    await waitFor(() => expect(remove).toHaveBeenCalledWith("u3"));
    await waitFor(() =>
      expect(statusText()).toContain("Member removed; cleanup will finish in the background."),
    );

    const row = listRow("Linus");
    expect(row.textContent).toContain("Left · Cleaning up");
    flush(() => fireEvent.click(within(row).getByRole("button", { name: "Manage Linus" })));
    expect(
      within(document.body).queryByRole("menuitem", { name: "Remove from Space Linus" }),
    ).toBeNull();
  });

  it("does not re-show a one-time invitation link after leaving the Members section", async () => {
    const { space } = await mountPeople({ openInviteForm: true });
    press("Create invitation");
    await waitFor(() => expect(queryInviteCreatedRegion()).toBeTruthy());
    expect(getDialog().querySelector('svg[role="img"]')).toBeTruthy();

    flush(() => fireEvent.click(navItem("models")));
    await waitFor(() => expect(paneText("Models")).toBeTruthy());
    flush(() => fireEvent.click(navItem("members")));
    await waitFor(() => expect(paneText("Members")).toBeTruthy());

    expect(queryInviteCreatedRegion()).toBeNull();
    expect(getDialog().querySelector('svg[role="img"]')).toBeNull();
    expect(button("Invite member")).toBeTruthy();
    expect(getDialog().textContent).not.toContain("secret1");
    expect(space.invitations).toHaveLength(1);
  });

  it("sends a direct invitation by email without showing a link", async () => {
    const { space } = await mountPeople({
      openInviteForm: true,
      deployment: { require_email: true, direct_invitations: true },
    });
    press("By email");
    const recipient = getDialog().querySelector<HTMLInputElement>('input[name="invite_recipient"]');
    if (!recipient) throw new Error("no direct invitation recipient field");
    flush(() => fireEvent.input(recipient, { target: { value: "grace@example.com" } }));
    press("Create invitation");

    await waitFor(() =>
      expect(getDialog().textContent).toContain("Invitation created for grace@example.com"),
    );
    expect(getDialog().textContent).toContain("No email was sent");
    expect(space.invitationCreates).toContainEqual({
      label: "",
      secret: "secret1",
      recipient: "grace@example.com",
    });
    expect(getDialog().textContent).not.toContain("/space-invite#");
    expect(getDialog().querySelector('svg[role="img"]')).toBeNull();
    press("Done");
    await waitFor(() => expect(queryButton("Done")).toBeNull());
    expect(listRow("grace@example.com").textContent).toContain("Pending");
    expect(listRow("grace@example.com").textContent).not.toContain("secret1");
  });
});
