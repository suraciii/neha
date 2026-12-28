import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, beforeAll, beforeEach, describe, expect, it, vi } from "vitest";
import type { Bot, Commands, Computer } from "@/shared/api";
import { setLocale, t, useCatalogs } from "@/shared/i18n";
import { botUsageOf } from "@/test/fakeSpace";
import ComputerTab from "./ComputerTab";

// The legacy fenced Local Computer declares its sandbox. A native Local
// Computer (and an offline one that has not shaken hands yet) does not.
const home: Computer = {
  id: "p1",
  owner: "u1",
  kind: "local",
  online: true,
  working_dir: "/work",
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
  sandboxed: true,
};

const laptop: Computer = {
  ...home,
  id: "p2",
  online: false,
  working_dir: "/Users/ada",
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
  working_dir: "/srv/app",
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

function renderTab(
  shown: Bot,
  computers: Computer[] = [home, laptop, hosted],
  options: { onOpenApprovals?: () => void; onOpenComputers?: () => void; bot?: () => Bot } = {},
) {
  const command = vi.fn(async () => ({}));
  const commands = { command } as unknown as Commands;
  const currentBot = () => options.bot?.() ?? shown;
  const view = render(() => (
    <ComputerTab
      computer={() => computers.find((known) => known.id === currentBot().computer) ?? null}
      bot={currentBot}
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
      onOpenApprovals={options.onOpenApprovals}
      onOpenComputers={options.onOpenComputers}
    />
  ));
  return { view, command };
}

beforeAll(async () => {
  setLocale("en-US");
  await useCatalogs("app");
});
beforeEach(() => setLocale("en-US"));
afterEach(() => {
  cleanup();
  Reflect.deleteProperty(window, "nehaDesktop");
});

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
        "This Bot runs natively on this computer. The execution policy in Settings → Approvals decides what asks.",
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
    expect(ssh.view.container.textContent).not.toContain("Reset working directory");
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
    expect(hostedView.view.container.textContent).toContain("Reset working directory");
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
    expect(section?.textContent).toContain(t("settings.computers.policy.askEvery"));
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
  it("shows Asleep, Restoring working directory, Queued, Setting up, and Could not start instead of Offline for Hosted Computers", () => {
    const asleep: Computer = { ...hosted, online: false, asleep: true, starting: false };
    const starting: Computer = { ...hosted, online: false, asleep: false, starting: true };
    const queued: Computer = { ...starting, queued: true };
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

    const queuedView = renderTab({ ...bot, computer: hosted.id }, [queued]);
    expect(queuedView.view.container.textContent).toContain(t("computer.state.queued"));
    expect(queuedView.view.container.textContent).not.toContain(t("computer.state.starting"));
    expect(queuedView.view.container.textContent).not.toContain(t("chat.offline"));
    cleanup();

    const failedView = renderTab({ ...bot, computer: hosted.id }, [failed]);
    expect(failedView.view.container.textContent).toContain(t("computer.state.startFailed"));
    expect(failedView.view.container.textContent).not.toContain(t("chat.offline"));
  });
});

describe("ComputerTab native Local Computer", () => {
  const nativeHome = (overrides: Partial<Computer> = {}): Computer => ({
    ...home,
    sandboxed: false,
    supports_grants: true,
    supports_full_access: true,
    ...overrides,
  });

  it("shows the Bot's own folder read-only and the policy instead of grants and full access", () => {
    const onOpenApprovals = vi.fn();
    const { view } = renderTab({ ...bot, working_dir: "tickets" }, [nativeHome()], {
      onOpenApprovals,
    });
    const text = view.container.textContent ?? "";
    // The Bot's folder is the Computer's Workspace joined with its locked name.
    expect(text).toContain("/work/tickets");
    expect(text).toContain("Folder");
    expect(text).toContain("Execution policy");
    // No per-Bot folder form remains.
    expect(view.container.querySelector('input[name="bot_working_dir"]')).toBeNull();
    expect(view.queryByRole("button", { name: "Choose folder…" })).toBeNull();
    // No recorded policy means Ask once, the server's default.
    expect(text).toContain("Ask once");
    expect(text).not.toContain("Read & write folders");
    expect(text).not.toContain("Read-only folders");
    expect(text).not.toContain("Allow writes everywhere");
    expect(text).not.toContain("Full access is on.");
    expect(text).not.toContain(
      "This Bot runs natively on this computer. The execution policy in Settings → Approvals decides what asks.",
    );

    fireEvent.click(view.getByRole("button", { name: "Change in Settings → Approvals" }));
    expect(onOpenApprovals).toHaveBeenCalledTimes(1);
  });

  it("falls back to the Bot's id for a Bot recorded before folder names were locked", () => {
    const { view } = renderTab(bot, [nativeHome()]);
    expect(view.container.textContent).toContain("/work/b1");
  });

  it("opens this machine's Bot folder from the desktop shell", async () => {
    const openLocalWorkspace = vi.fn(async () => ({ ok: true }));
    const localComputerId = vi.fn(async (candidate?: string) => (candidate === "p1" ? "p1" : null));
    Object.defineProperty(window, "nehaDesktop", {
      configurable: true,
      value: { openSpaces: () => {}, localComputerId, openLocalWorkspace },
    });
    const { view } = renderTab({ ...bot, working_dir: "tickets" }, [nativeHome()]);
    const open = await waitFor(() =>
      view.getByRole<HTMLButtonElement>("button", { name: "Open folder" }),
    );
    fireEvent.click(open);
    await waitFor(() => expect(openLocalWorkspace).toHaveBeenCalledWith("tickets"));
    expect(localComputerId).toHaveBeenCalledWith("p1");

    // A Bot recorded before folder names were locked opens its id folder.
    cleanup();
    const fallback = renderTab(bot, [nativeHome()]);
    const openFallback = await waitFor(() =>
      fallback.view.getByRole<HTMLButtonElement>("button", { name: "Open folder" }),
    );
    fireEvent.click(openFallback);
    await waitFor(() => expect(openLocalWorkspace).toHaveBeenLastCalledWith("b1"));
  });

  it("keeps the folder action to this machine's Local Computer with a calm refusal", async () => {
    // A browser tab has no shell action.
    const browser = renderTab({ ...bot, working_dir: "tickets" }, [nativeHome()]);
    await waitFor(() => expect(browser.view.container.textContent).toContain("/work/tickets"));
    expect(browser.view.queryByRole("button", { name: "Open folder" })).toBeNull();
    cleanup();

    // Another machine's paired shell answers a different id.
    const otherId = vi.fn(async () => "p2");
    Object.defineProperty(window, "nehaDesktop", {
      configurable: true,
      value: {
        openSpaces: () => {},
        localComputerId: otherId,
        openLocalWorkspace: async () => ({ ok: true }),
      },
    });
    const other = renderTab({ ...bot, working_dir: "tickets" }, [nativeHome()]);
    await waitFor(() => expect(otherId).toHaveBeenCalledWith("p1"));
    expect(other.view.queryByRole("button", { name: "Open folder" })).toBeNull();
    cleanup();

    // An older shell knows this computer but has no action to open it.
    const oldId = vi.fn(async () => "p1");
    Object.defineProperty(window, "nehaDesktop", {
      configurable: true,
      value: { openSpaces: () => {}, localComputerId: oldId },
    });
    const old = renderTab({ ...bot, working_dir: "tickets" }, [nativeHome()]);
    await waitFor(() => expect(oldId).toHaveBeenCalledWith("p1"));
    expect(old.view.queryByRole("button", { name: "Open folder" })).toBeNull();
    cleanup();

    // A Hosted Computer's Workspace is not a folder on this machine.
    const hostedView = renderTab({ ...bot, computer: hosted.id }, [hosted]);
    expect(hostedView.view.queryByRole("button", { name: "Open folder" })).toBeNull();
    cleanup();

    // A failure stays on the row as a calm sentence.
    const openLocalWorkspace = vi.fn(
      async (): Promise<{ ok: boolean; error?: string }> => ({
        ok: false,
        error: "drive E: is not connected",
      }),
    );
    Object.defineProperty(window, "nehaDesktop", {
      configurable: true,
      value: {
        openSpaces: () => {},
        localComputerId: async (candidate?: string) => (candidate === "p1" ? "p1" : null),
        openLocalWorkspace,
      },
    });
    const failed = renderTab({ ...bot, working_dir: "tickets" }, [nativeHome()]);
    const open = await waitFor(() =>
      failed.view.getByRole<HTMLButtonElement>("button", { name: "Open folder" }),
    );
    fireEvent.click(open);
    await waitFor(() => expect(failed.view.getByText("drive E: is not connected")).toBeTruthy());
    await waitFor(() => expect(open.disabled).toBe(false));

    // A refusal without a sentence falls back to the calm generic hint.
    openLocalWorkspace.mockResolvedValueOnce({ ok: false });
    fireEvent.click(open);
    await waitFor(() =>
      expect(
        failed.view.getByText(
          "The folder could not be opened. Open it from your file manager instead.",
        ),
      ).toBeTruthy(),
    );
  });

  it("does not put an old Bot's folder refusal on the next Bot", async () => {
    let answer: (value: { ok: boolean; error?: string }) => void = () => {};
    const openLocalWorkspace = vi.fn(
      () =>
        new Promise<{ ok: boolean; error?: string }>((resolve) => {
          answer = resolve;
        }),
    );
    Object.defineProperty(window, "nehaDesktop", {
      configurable: true,
      value: {
        openSpaces: () => {},
        localComputerId: async (candidate?: string) => (candidate === "p1" ? "p1" : null),
        openLocalWorkspace,
      },
    });
    const [shown, setShown] = createSignal<Bot>({ ...bot, working_dir: "tickets" });
    const { view } = renderTab(shown(), [nativeHome()], { bot: shown });
    const open = await waitFor(() =>
      view.getByRole<HTMLButtonElement>("button", { name: "Open folder" }),
    );
    fireEvent.click(open);
    await waitFor(() => expect(openLocalWorkspace).toHaveBeenCalledWith("tickets"));

    // The reader switches Bots while the shell still works on the old folder.
    flush(() => setShown({ ...bot, id: "b2", name: "Other", working_dir: "other" }));
    answer({ ok: false, error: "drive E: is not connected" });
    await Promise.resolve();
    await Promise.resolve();
    expect(view.queryByText("drive E: is not connected")).toBeNull();
    expect(view.container.textContent).toContain("/work/other");
  });

  it("joins a Windows Computer's Workspace with its own separator", () => {
    const windows = nativeHome({
      working_dir: "C:\\Users\\ada\\Neha",
      path_style: "windows",
    });
    const { view } = renderTab({ ...bot, working_dir: "Scout" }, [windows]);
    expect(view.container.textContent).toContain("C:\\Users\\ada\\Neha\\Scout");
  });

  it("shows the recorded execution policy when the Computer has one", () => {
    const { view } = renderTab(bot, [nativeHome({ execution_policy: "ask_every" })]);
    expect(view.container.textContent).toContain("Ask every time");
  });

  it("keeps the folder and policy for an offline Local Computer that has not shaken hands", () => {
    const offline = nativeHome({ online: false, sandboxed: undefined });
    const { view } = renderTab({ ...bot, working_dir: "tickets" }, [offline], {
      onOpenApprovals: vi.fn(),
    });
    const text = view.container.textContent ?? "";
    expect(text).toContain("/work/tickets");
    expect(text).toContain("Folder");
    expect(text).toContain("Execution policy");
    expect(text).not.toContain("Read & write folders");
    expect(text).not.toContain("Read-only folders");
    expect(text).not.toContain("Allow writes everywhere");
    expect(text).not.toContain("Full access is on.");
  });

  it("describes a granted offline Local Computer by its execution policy", () => {
    const offline: Computer = { ...laptop, sandboxed: undefined };
    const { view } = renderTab(grantedBot, [home, offline, travel]);
    expect(view.container.textContent).not.toContain("/Volumes/Work");
    expect(view.container.textContent).not.toContain("Full access is on.");
  });

  it("keeps the legacy Local, Hosted, and SSH panels as PR-1 left them", () => {
    const legacy = renderTab(bot, [home]);
    // A legacy Local Computer still shows the Bot's folder and its grants.
    expect(legacy.view.container.textContent).toContain("/work/b1");
    expect(legacy.view.container.querySelector('input[name="bot_working_dir"]')).toBeNull();
    expect(legacy.view.container.textContent).toContain("Read & write folders");
    expect(legacy.view.container.textContent).toContain("Allow writes everywhere");
    expect(
      legacy.view.queryByRole("button", { name: "Change in Settings → Approvals" }),
    ).toBeNull();
    cleanup();

    const hostedView = renderTab({ ...bot, computer: hosted.id }, [hosted]);
    expect(hostedView.view.container.querySelector('input[name="bot_working_dir"]')).toBeNull();
    // A Hosted Computer keeps its Workspace row and its own note.
    expect(hostedView.view.container.textContent).toContain("/work");
    expect(hostedView.view.container.textContent).toContain(t("bot.fullAccess.hosted"));
    expect(hostedView.view.container.textContent).not.toContain("Read & write folders");
    cleanup();

    const sshView = renderTab({ ...bot, computer: sshHome.id }, [sshHome]);
    expect(sshView.view.container.querySelector('input[name="bot_working_dir"]')).toBeNull();
    // An SSH Computer keeps its remote directory row.
    expect(sshView.view.container.textContent).toContain("/srv/app");
    expect(sshView.view.container.textContent).toContain(t("bot.computer.sshNote"));
  });

  it("offers an Add your own computer link when no other Computer is available", () => {
    const onOpenComputers = vi.fn();
    const { view } = renderTab({ ...bot, computer: hosted.id }, [hosted], { onOpenComputers });
    const addLink = view.getByRole("button", { name: "Add your own computer" });
    fireEvent.click(addLink);
    expect(onOpenComputers).toHaveBeenCalledTimes(1);
  });
});
