import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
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
  supports_cli_bridges: true,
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
  supports_cli_bridges: false,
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
  supports_cli_bridges: false,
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
    p1: { full_access: false, grants: [], read_grants: [], cli_bridges: [] },
    p2: {
      full_access: true,
      grants: ["/Volumes/Work"],
      read_grants: ["/Volumes/Notes"],
      cli_bridges: [],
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
        p1: { full_access: false, grants: [], read_grants: [], cli_bridges: [] },
        s2: { full_access: false, grants: [], read_grants: [], cli_bridges: [] },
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

describe("ComputerTab CLI login bridges", () => {
  it("turns one CLI login on through a complete bot update", async () => {
    const { view, command } = renderTab(bot, [home]);
    expect(view.container.textContent).toContain(t("bot.bridges.section"));
    // The owner reads the risk and the temporary-copy rule next to the switch.
    expect(view.container.textContent).toContain(t("bot.bridges.note"));

    fireEvent.click(view.getByLabelText("Codex"));
    await waitFor(() =>
      expect(command).toHaveBeenCalledWith("bot_update", {
        bot: "b1",
        cli_bridges: ["codex"],
      }),
    );
    // The switch stays where the owner put it while the write is on its way.
    expect((view.getByLabelText("Codex") as HTMLInputElement).checked).toBe(true);
  });

  it("says so instead of offering a switch an older daemon would drop", () => {
    const old: Computer = { ...home, supports_cli_bridges: false };
    const { view } = renderTab(bot, [old]);
    expect(view.container.textContent).toContain(t("bot.bridges.unsupported"));
    expect(view.queryByLabelText("Codex")).toBeNull();
  });

  it("keeps a stored login removable when the daemon cannot add one", async () => {
    // The owner's authorization must stay revocable while the daemon is older
    // or has not greeted this Space process: only adding needs the update.
    const stored: Bot = {
      ...bot,
      computer_access: {
        p1: {
          full_access: false,
          grants: [],
          read_grants: [],
          cli_bridges: ["codex", "pi"],
        },
      },
    };
    const old: Computer = { ...home, supports_cli_bridges: false };
    const { view, command } = renderTab(stored, [old]);
    expect(view.container.textContent).toContain(t("bot.bridges.revokeHint"));
    fireEvent.click(
      view.getByLabelText(t("bot.bridges.remove", { bridge: t("bot.bridges.codex") })),
    );
    await waitFor(() =>
      expect(command).toHaveBeenCalledWith("bot_update", {
        bot: "b1",
        cli_bridges: ["pi"],
      }),
    );
  });

  it("resets optimistic bridge state and errors when switching Bots", async () => {
    const secondBot: Bot = {
      ...bot,
      id: "b2",
      name: "Quill",
      computer_access: {
        p1: { full_access: false, grants: [], read_grants: [], cli_bridges: [] },
      },
    };
    const [activeBot, setActiveBot] = createSignal<Bot>(bot);
    const command = vi.fn(async () => {
      throw new Error("boom");
    });
    const commands = { command } as unknown as Commands;
    const view = render(() => (
      <ComputerTab
        computer={() => home}
        bot={activeBot}
        commands={commands}
        computers={() => [home]}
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
    fireEvent.click(view.getByLabelText("Codex"));
    await waitFor(() => expect(view.container.querySelector('[role="alert"]')).not.toBeNull());

    flush(() => setActiveBot(secondBot));
    await waitFor(() => expect(view.container.querySelector('[role="alert"]')).toBeNull());
    expect((view.getByLabelText("Codex") as HTMLInputElement).checked).toBe(false);
  });

  it("toggles and revokes CLI login bridges on granted Local Computers", async () => {
    const onlineGranted: Computer = { ...laptop, online: true, supports_cli_bridges: true };
    const { view, command } = renderTab(grantedBot, [home, onlineGranted, hosted]);
    const section = view.container.querySelector<HTMLElement>(
      'section[aria-label="Granted computers"]',
    )!;
    const codex = section.querySelector<HTMLInputElement>('input[name="cli_bridge_p2_codex"]')!;
    expect(codex).not.toBeNull();
    fireEvent.click(codex);
    await waitFor(() =>
      expect(command).toHaveBeenCalledWith("bot_update", {
        bot: "b1",
        computer: "p2",
        cli_bridges: ["codex"],
      }),
    );

    cleanup();
    // An offline/older granted Local Computer keeps stored bridges revocable.
    const storedGranted: Bot = {
      ...grantedBot,
      computer_access: {
        ...grantedBot.computer_access,
        p2: {
          full_access: true,
          grants: ["/Volumes/Work"],
          read_grants: ["/Volumes/Notes"],
          cli_bridges: ["codex", "pi"],
        },
      },
    };
    const offlineGranted: Computer = { ...laptop, online: false, supports_cli_bridges: false };
    const revokeView = renderTab(storedGranted, [home, offlineGranted, hosted]);
    const grantedSection = revokeView.view.container.querySelector<HTMLElement>(
      'section[aria-label="Granted computers"]',
    )!;
    const removeCodex = grantedSection.querySelector<HTMLButtonElement>(
      `[aria-label="${t("bot.bridges.remove", { bridge: t("bot.bridges.codex") })}"]`,
    )!;
    expect(removeCodex).not.toBeNull();
    fireEvent.click(removeCodex);
    await waitFor(() =>
      expect(revokeView.command).toHaveBeenCalledWith("bot_update", {
        bot: "b1",
        computer: "p2",
        cli_bridges: ["pi"],
      }),
    );
  });
});

describe("ComputerTab Hosted worker phases", () => {
  it("shows Asleep, Setting up, and Could not start instead of Offline for Hosted Computers", () => {
    const asleep: Computer = { ...hosted, online: false, asleep: true, starting: false };
    const starting: Computer = { ...hosted, online: false, asleep: false, starting: true };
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

    const failedView = renderTab({ ...bot, computer: hosted.id }, [failed]);
    expect(failedView.view.container.textContent).toContain(t("computer.state.startFailed"));
    expect(failedView.view.container.textContent).not.toContain(t("chat.offline"));
  });
});
