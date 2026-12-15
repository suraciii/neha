import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";
import type { Bot, Commands, Computer } from "@/shared/api";
import { setLocale, t, useCatalogs } from "@/shared/i18n";
import { botUsageOf } from "@/test/fakeSpace";
import ComputerTab from "./ComputerTab";

const home: Computer = {
  id: "p1",
  owner: "u1",
  kind: "local",
  online: true,
  workspace: "/work",
  name: "Studio Laptop",
  sharing: "exclusive",
  space: false,
  screen: false,
  app_control: false,
  permissions: [],
  asleep: false,
  starting: false,
  supports_grants: true,
  supports_full_access: true,
  supports_cwd: false,
  path_style: "posix",
};

const laptop: Computer = {
  ...home,
  id: "p2",
  online: false,
  workspace: "/Users/ada",
  name: "My MacBook",
};

const travel: Computer = { ...home, id: "p3", name: "Travel Laptop" };

const hosted: Computer = {
  ...home,
  id: "h1",
  kind: "hosted",
  name: "Hosted One",
  space: true,
};

// The SSH Computers the Space signs in to itself: one Ready to take work and
// one whose last attempt failed.
const sshHome: Computer = {
  ...home,
  id: "s1",
  kind: "ssh",
  workspace: "/srv/app",
  name: "Build Box",
  supports_grants: false,
  supports_full_access: false,
  ssh: {
    host: "build.example.com",
    port: 2222,
    username: "ada",
    host_key_fingerprint: "SHA256:abc",
    auth_kind: "private_key",
    read_only: false,
  },
  ssh_status: "ready",
};

const sshGranted: Computer = {
  ...sshHome,
  id: "s2",
  online: false,
  name: "Deploy Box",
  ssh_status: { unreachable: "connection refused" },
};

// A Hosted Computer the User owns, which keeps its Workspace Reset.
const hostedOwn: Computer = { ...hosted, id: "h2", space: false };

const bot: Bot = {
  id: "b1",
  owner: "u1",
  name: "Scout",
  computer: "p1",
  chat: "h1",
  created: "2026-01-01T00:00:00.000Z",
  access: { kind: "owner_only" },
  manage_bots: false,
  full_access: false,
  grants: [],
  read_grants: [],
  computer_access: {},
  thinking: null,
  model: null,
  response_mode: "mentions",
  usage: botUsageOf(),
  skills: [],
  mcps: [],
};

// A Bot that may use a second Local Computer: the Space lists it as granted
// while the per-Computer access answers its folders and full access.
const grantedBot: Bot = {
  ...bot,
  granted_computers: ["p2"],
  computer_access: {
    p1: { full_access: false, grants: [], read_grants: [] },
    p2: {
      full_access: true,
      grants: ["/Volumes/Work"],
      read_grants: ["/Volumes/Notes"],
    },
  },
};

function renderTab(shown: Bot, computers: Computer[] = [home, laptop, hosted]) {
  const command = vi.fn(async () => ({}));
  const commands = { command } as unknown as Commands;
  const view = render(() => (
    <ComputerTab
      computer={() => computers.find((known) => known.id === shown.computer) ?? null}
      bot={() => shown}
      commands={commands}
      computers={() => computers}
      isOwner={() => true}
      busy={() => false}
      target={() => ""}
      armedMove={() => false}
      armedReset={() => false}
      armedFull={() => false}
      fullWanted={() => null}
      grant={() => ""}
      readGrant={() => ""}
      patch={() => {}}
      move={() => {}}
      reset={() => {}}
      fullAccess={() => {}}
      addGrant={() => {}}
      addReadGrant={() => {}}
      onGrantRemove={() => {}}
      onReadGrantRemove={() => {}}
    />
  ));
  return { view, command };
}

beforeAll(async () => {
  setLocale("en-US");
  await useCatalogs("botGrants");
});
beforeEach(() => setLocale("en-US"));
afterEach(cleanup);

describe("ComputerTab Computer Grants", () => {
  it("keeps an old grant removable without offering the unpaired machine again", async () => {
    const old = { ...laptop, name: home.name, paired: false };
    const { view, command } = renderTab(grantedBot, [home, old, travel]);
    const moves = view.container.querySelector<HTMLSelectElement>('select[name="move_target"]');
    expect([...(moves?.options ?? [])].map((item) => item.value)).toEqual(["", "p3"]);
    expect(view.container.textContent).toContain("Local · Not paired");
    fireEvent.click(view.getByLabelText("Remove access to Studio Laptop · p2"));
    await waitFor(() =>
      expect(command).toHaveBeenCalledWith("computer_grant_remove", { computer: "p2", bot: "b1" }),
    );
    const grants = view.container.querySelector<HTMLSelectElement>('select[name="grant_computer"]');
    expect([...(grants?.options ?? [])].map((item) => item.value)).toEqual(["", "p3"]);
  });

  it("describes a granted native Local Computer by its execution policy", async () => {
    const nativeLaptop: Computer = {
      ...laptop,
      sandboxed: false,
      supports_grants: false,
      supports_full_access: true,
    };
    const { view } = renderTab(grantedBot, [home, nativeLaptop, travel]);
    await waitFor(() =>
      expect(view.container.textContent).toContain(
        "This Bot runs natively on this computer. The execution policy in Settings → Personal Computers decides what asks.",
      ),
    );
    expect(view.container.textContent).not.toContain("Full access is on.");
    expect(view.container.textContent).not.toContain("/Volumes/Work");
  });

  it("lists a granted Local Computer and removes it through the grant command", async () => {
    const { view, command } = renderTab(grantedBot);
    const section = view.container.querySelector<HTMLElement>(
      'section[aria-label="Granted computers"]',
    );
    expect(section).not.toBeNull();
    expect(section?.textContent).toContain("My MacBook");
    expect(section?.textContent).toContain("Local · Offline");
    expect(section?.textContent).toContain("/Volumes/Work");
    expect(section?.textContent).toContain("/Volumes/Notes");
    expect(section?.textContent).toContain("Full access is on.");

    fireEvent.click(view.getByLabelText("Remove access to My MacBook"));
    await waitFor(() =>
      expect(command).toHaveBeenCalledWith("computer_grant_remove", {
        computer: "p2",
        bot: "b1",
      }),
    );
    // The panel shows the grant as gone before the Space's read lands: the
    // Computer leaves the granted list and becomes an add candidate again.
    await waitFor(() => {
      expect(view.queryByLabelText("Remove access to My MacBook")).toBeNull();
      expect(view.container.textContent).not.toContain("/Volumes/Work");
    });
  });

  it("adds a candidate Local Computer through the grant command", async () => {
    const { view, command } = renderTab(grantedBot, [home, laptop, travel, hosted]);
    const select = view.container.querySelector<HTMLSelectElement>('select[name="grant_computer"]');
    expect(select).not.toBeNull();
    const values = [...(select?.options ?? [])].map((option) => option.value);
    // The Home Computer belongs to the panel above, a Hosted Computer takes no
    // grant, and a granted Computer is already listed.
    expect(values).toEqual(["", "p3"]);

    flush(() => fireEvent.change(select as HTMLSelectElement, { target: { value: "p3" } }));
    fireEvent.submit((select as HTMLSelectElement).closest("form") as HTMLFormElement);
    await waitFor(() =>
      expect(command).toHaveBeenCalledWith("computer_grant_add", {
        computer: "p3",
        bot: "b1",
      }),
    );
    await waitFor(() => expect(view.container.textContent).toContain("Travel Laptop"));
    expect(view.container.textContent).toContain("No extra folders");
  });

  it("keeps a single-Computer Bot's panel unchanged", () => {
    const { view, command } = renderTab(bot, [home]);
    expect(view.container.textContent).not.toContain("Granted computers");
    expect(view.container.querySelector('section[aria-label="Granted computers"]')).toBeNull();
    expect(command).not.toHaveBeenCalled();
  });
});

describe("ComputerTab Computer kinds", () => {
  it("keeps Workspace Reset to a Hosted Computer and names an SSH Computer's state", () => {
    const ssh = renderTab({ ...bot, computer: "s1" }, [sshHome]);
    // The Space would refuse a Workspace Reset on an SSH Computer, so the tab
    // offers none.
    expect(ssh.view.container.textContent).not.toContain("Reset Workspace");
    expect(ssh.view.container.textContent).toContain("SSH Computer");
    expect(ssh.view.container.textContent).toContain("Ready");
    // The tab names what the SSH Computer asks and the account whose rights
    // answer there, and keeps the Hosted sandbox note for a Hosted Computer.
    const notes = [...ssh.view.container.querySelectorAll(".bot-section__note")].map(
      (note) => note.textContent,
    );
    expect(notes).toContain(t("bot.computer.sshNote"));
    expect(notes).not.toContain(t("bot.computer.hostedNote"));

    // A Hosted Computer the User owns keeps its Workspace Reset.
    const hostedView = renderTab({ ...bot, computer: "h2" }, [hostedOwn]);
    expect(hostedView.view.container.textContent).toContain("Reset Workspace");
  });

  it("offers an SSH Computer as a grant target and labels a granted one by kind", async () => {
    const granted = {
      ...bot,
      computer: "p1",
      granted_computers: ["s2"],
      computer_access: {
        p1: { full_access: false, grants: [], read_grants: [] },
        s2: { full_access: false, grants: [], read_grants: [] },
      },
    };
    const { view, command } = renderTab(granted, [home, sshGranted, sshHome, hosted]);
    const section = view.container.querySelector<HTMLElement>(
      'section[aria-label="Granted computers"]',
    );
    // The granted SSH Computer names its kind and its own state, and takes no
    // folder or full-access rows the Space would refuse.
    expect(section?.textContent).toContain("SSH · Unreachable");
    expect(section?.textContent).not.toContain("Read & write folders");
    // An SSH Computer the Bot does not hold yet is a candidate; a Hosted
    // Computer never is.
    const select = view.container.querySelector<HTMLSelectElement>('select[name="grant_computer"]');
    expect([...(select?.options ?? [])].map((option) => option.value)).toEqual(["", "s1"]);
    flush(() => fireEvent.change(select as HTMLSelectElement, { target: { value: "s1" } }));
    fireEvent.submit((select as HTMLSelectElement).closest("form") as HTMLFormElement);
    await waitFor(() =>
      expect(command).toHaveBeenCalledWith("computer_grant_add", { computer: "s1", bot: "b1" }),
    );
  });
});

describe("ComputerTab Hosted worker phases", () => {
  it("shows Asleep, Restoring workspace, Setting up, and Could not start instead of Offline for Hosted Computers", () => {
    const asleep: Computer = { ...hosted, online: false, asleep: true, starting: false };
    const starting: Computer = { ...hosted, online: false, asleep: false, starting: true };
    const restoring: Computer = { ...starting, restoring: true };
    const failed: Computer = {
      ...hosted,
      online: false,
      asleep: true,
      starting: false,
      start_failed: true,
    };

    const asleepView = renderTab({ ...bot, computer: hosted.id }, [asleep]);
    expect(asleepView.view.container.textContent).toContain(t("computer.state.asleep"));
    expect(asleepView.view.container.textContent).not.toContain(t("chat.offline"));
    cleanup();

    const startingView = renderTab({ ...bot, computer: hosted.id }, [starting]);
    expect(startingView.view.container.textContent).toContain(t("computer.state.starting"));
    expect(startingView.view.container.textContent).not.toContain(t("chat.offline"));
    cleanup();

    const restoringView = renderTab({ ...bot, computer: hosted.id }, [restoring]);
    expect(restoringView.view.container.textContent).toContain(t("computer.state.restoring"));
    expect(restoringView.view.container.textContent).not.toContain(t("computer.state.starting"));
    expect(restoringView.view.container.textContent).not.toContain(t("chat.offline"));
    cleanup();

    const failedView = renderTab({ ...bot, computer: hosted.id }, [failed]);
    expect(failedView.view.container.textContent).toContain(t("computer.state.startFailed"));
    expect(failedView.view.container.textContent).not.toContain(t("chat.offline"));
  });
});
