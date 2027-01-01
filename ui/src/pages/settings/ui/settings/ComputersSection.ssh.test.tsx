import { cleanup, fireEvent, render, waitFor, within } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { describe, expect, it, vi } from "vitest";
import type { Bot, Computer, ComputerSshProbe, SshProbeResult, SshUpgradeJob } from "@/shared/api";
import { closeShortcutLayer } from "@/shared/lib/interaction";
import type { DesktopCapability } from "../../model/store";
import ComputersSection from "./ComputersSection";
import {
  backToList,
  beginRename,
  bot,
  capability,
  defaults,
  desktopBridge,
  expandBot,
  makeComputer,
  menuItem,
  openAdd,
  openAdvanced,
  openDetail,
  openSshAdd,
  press,
  renderSection,
  rowMenu,
  sshComputer,
  useComputersSectionHooks,
} from "./ComputersSection.testkit";
import { createComputersSectionState } from "./sectionState";

vi.mock("@/shared/lib/browser", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@/shared/lib/browser")>();
  const { client: mockClient } = await import("./ComputersSection.testkit");
  return {
    ...actual,
    currentClientEnvironment: () =>
      actual.clientEnvironmentFrom({
        userAgent: mockClient.userAgent || navigator.userAgent,
        navigatorPlatform: /Macintosh/.test(mockClient.userAgent) ? "MacIntel" : navigator.platform,
        maxTouchPoints: navigator.maxTouchPoints ?? 0,
        standalone: actual.isStandalone(),
        desktopShell: actual.isDesktopShell(),
      }),
  };
});

useComputersSectionHooks();

describe("Computer update state details", () => {
  it("replaces the CLI run guidance with an honest update explanation", async () => {
    const view = renderSection({
      spaceName: "Acme",
      computers: [
        makeComputer({
          id: "c1",
          kind: "local",
          name: "Studio",
          online: false,
          paired: true,
          update_status: "update_required",
          update_target_version: "2099.12.99",
          update_target_build_id: "build-secret-424242",
          update_capability: { kind: "manual_only", reason: "legacy_daemon" },
        }),
      ],
    });
    openDetail(view, "Studio");
    await waitFor(() => expect(view.container.querySelector(".computer-update")).not.toBeNull());
    const detail = view.container.querySelector<HTMLElement>(".computers-detail");
    if (!detail) throw new Error("no detail");
    expect(detail.textContent).not.toContain("neha computer run");
    expect(detail.textContent).not.toContain("neha computer service install");
    expect(detail.textContent).toContain("Computer update");
    expect(detail.textContent).toContain("Needs update");
    expect(detail.textContent).toContain(
      "Neha on this computer needs an update before it can connect.",
    );
    expect(detail.textContent).toContain("Update Neha on that computer, then reconnect it.");
    expect(detail.textContent).toContain(
      "The Neha on this computer is too old to receive updates from the Space. Replace it by hand with the current release, then reconnect it.",
    );
    expect(detail.querySelector(".computer-update-controls__manual")).toBeNull();
    // The target version is internal state, never shown to the reader.
    expect(detail.textContent).not.toContain("2099.12.99");
    expect(detail.textContent).not.toContain("build-secret-424242");
  });

  it("starts a one-click update from Settings and follows each reported stage", async () => {
    vi.useFakeTimers();
    const available = makeComputer({
      id: "c1",
      kind: "local",
      name: "Studio",
      screen: false,
      online: true,
      update_status: "update_available",
      update_target_version: "2099.12.99",
      update_capability: { kind: "one_click" },
      update_policy: "ask",
    });
    const onApplyComputerUpdate = vi.fn(async () => ({
      ...available,
      update_status: "updating" as const,
      update_progress: { stage: "queued" as const },
    }));
    const onReadComputer = vi
      .fn()
      .mockResolvedValueOnce({
        ...available,
        update_status: "updating",
        update_progress: { stage: "downloading", progress_pct: 42 },
      })
      .mockResolvedValueOnce({ ...available, update_status: "up_to_date" });
    const view = renderSection({
      computers: [available],
      onApplyComputerUpdate,
      onReadComputer,
    });
    const detail = openDetail(view, "Studio");
    press(within(detail).getByRole("button", { name: "Update" }));
    await Promise.resolve();
    await Promise.resolve();
    expect(onApplyComputerUpdate).toHaveBeenCalledWith("c1");
    expect(detail.querySelector(".computer-update-controls__progress")?.textContent).toBe(
      "Waiting to start the update.",
    );

    await vi.advanceTimersByTimeAsync(1_000);
    expect(onReadComputer).toHaveBeenCalledWith("c1");
    expect(detail.querySelector(".computer-update-controls__progress")?.textContent).toBe(
      "Downloading the update. 42%",
    );
    await vi.advanceTimersByTimeAsync(1_000);
    expect(detail.textContent).toContain("Neha on this computer is up to date.");
    expect(detail.textContent).not.toContain("2099.12.99");
    expect(onReadComputer).toHaveBeenCalledTimes(2);
  });

  it("reports a refused update-policy write and keeps the recorded choice", async () => {
    const available = makeComputer({
      kind: "local",
      name: "Studio",
      screen: false,
      online: true,
      update_status: "update_available",
      update_capability: { kind: "one_click" },
      update_policy: "ask",
    });
    const onSetComputerUpdatePolicy = vi.fn(async () => false);
    const view = renderSection({
      computers: [available],
      onSetComputerUpdatePolicy,
    });
    const detail = openDetail(view, "Studio");
    press(within(detail).getByRole("button", { name: "Update automatically" }));
    await waitFor(() =>
      expect(onSetComputerUpdatePolicy).toHaveBeenCalledWith(
        expect.objectContaining({ id: "c1" }),
        "auto",
      ),
    );
    await waitFor(() =>
      expect(detail.textContent).toContain("The update policy could not be changed."),
    );
    expect(
      [...detail.querySelectorAll<HTMLButtonElement>(".segmented__item")].find(
        (button) => button.getAttribute("aria-pressed") === "true",
      )?.textContent,
    ).toBe("Ask me first");
  });

  it("explains a Space older than the Local Computer without offering CLI commands", async () => {
    const view = renderSection({
      spaceName: "Acme",
      computers: [
        makeComputer({
          id: "c1",
          kind: "local",
          name: "Studio",
          online: false,
          paired: true,
          update_status: "space_outdated",
        }),
      ],
    });
    openDetail(view, "Studio");
    await waitFor(() => expect(view.container.querySelector(".computer-update")).not.toBeNull());
    const detail = view.container.querySelector<HTMLElement>(".computers-detail");
    if (!detail) throw new Error("no detail");
    expect(detail.textContent).not.toContain("neha computer run");
    expect(detail.textContent).not.toContain("neha computer service install");
    expect(detail.textContent).toContain("Space needs update");
    expect(detail.textContent).toContain("Neha on this computer is newer than this Space.");
    expect(detail.textContent).toContain("Update this Space, then reconnect that computer.");
  });

  it("lists missing capabilities for an available update and mirrors them in their feature blocks", async () => {
    const view = renderSection({
      spaceName: "Acme",
      computers: [
        makeComputer({
          id: "c1",
          kind: "local",
          name: "Studio",
          online: true,
          paired: true,
          update_status: "update_available",
          missing_capabilities: [
            "computer_mcp",
            "workspace_management",
            "append_file",
            "remote_update",
          ],
        }),
      ],
    });
    openDetail(view, "Studio");
    await waitFor(() => expect(view.container.querySelector(".computer-update")).not.toBeNull());
    const detail = view.container.querySelector<HTMLElement>(".computers-detail");
    if (!detail) throw new Error("no detail");
    expect(detail.textContent).toContain("Computer update");
    expect(detail.textContent).toContain("An update is available for this computer.");
    expect(detail.textContent).toContain(
      "After this computer updates, these features will be available:",
    );
    expect(
      detail.querySelectorAll(".computer-update__missing [data-missing-feature]"),
    ).toHaveLength(4);
    expect(detail.textContent).toContain(
      "This computer's Neha does not support Computer MCP yet. Update Neha on this computer to use it.",
    );
    expect(detail.textContent).toContain(
      "This computer's Neha cannot change its working directory yet. Update Neha on this computer to change it.",
    );
    expect(detail.textContent).toContain(
      "This computer's Neha cannot append to files yet. Update Neha on this computer to use it.",
    );
    expect(detail.textContent).toContain(
      "This computer's Neha cannot receive remote updates yet. Update Neha on this computer to use it.",
    );
    // The Computer MCP block stays on the first screen and says the same thing
    // as the update list; editing waits for the update.
    const mcp = detail.querySelector<HTMLElement>(".computer-mcp");
    expect(mcp?.textContent).toContain(
      "This computer's Neha does not support Computer MCP yet. Update Neha on this computer to use it.",
    );
    expect(mcp?.querySelector(".computer-mcp__actions")).toBeNull();
    // The working-directory block explains its own missing capability and
    // withholds editing.
    openAdvanced(detail);
    const workspace = detail.querySelector<HTMLElement>(".computer-working-dir");
    expect(workspace?.textContent).toContain(
      "This computer's Neha cannot change its working directory yet. Update Neha on this computer to change it.",
    );
    expect(workspace?.querySelector("button")?.textContent).not.toBe("Change");
  });

  it("points a Desktop-managed This computer to the Desktop update check instead of inventing a control", async () => {
    Object.defineProperty(window, "nehaDesktop", {
      configurable: true,
      value: desktopBridge({
        isLocalSpace: false,
        platform: "darwin",
        localComputerId: async () => "this-1",
      }),
    });
    const view = renderSection({
      spaceName: "Acme",
      computers: [
        makeComputer({
          id: "this-1",
          kind: "local",
          name: "Ada's MacBook",
          online: false,
          paired: true,
          update_status: "update_required",
          update_capability: { kind: "desktop_app" },
        }),
      ],
    });
    openDetail(view, "Ada's MacBook");
    await waitFor(() =>
      expect(view.container.querySelector(".computers-detail .badge")?.textContent).toBe(
        "This computer",
      ),
    );
    const detail = view.container.querySelector<HTMLElement>(".computers-detail");
    if (!detail) throw new Error("no detail");
    expect(detail.textContent).not.toContain("neha computer run");
    expect(detail.textContent).toContain("Needs update");
    expect(within(detail).getByRole("button", { name: "Update" })).toBeTruthy();
    expect(detail.textContent).toContain(
      "This computer is managed by the Neha Desktop app. On a recent Desktop build, an update started here downloads, verifies, and installs automatically, and the app reconnects. On an older build or when the install folder needs administrator permission, choose Restart to Update on this computer.",
    );
  });

  it("keeps offline recovery hidden while an update restarts the daemon", () => {
    const view = renderSection({
      computers: [
        makeComputer({
          kind: "local",
          name: "Pluto",
          screen: false,
          online: false,
          paired: true,
          update_status: "updating",
          update_capability: { kind: "one_click" },
          update_progress: { stage: "restarting" },
        }),
      ],
    });
    openDetail(view, "Pluto");
    const detail = view.container.querySelector<HTMLElement>(".computers-detail");
    if (!detail) throw new Error("no detail");
    expect(detail.textContent).not.toContain("neha computer run");
    expect(detail.textContent).toContain("Restarting Neha on this computer.");
  });

  it("keeps the Desktop handoff visible after the Computer returns to its normal status", () => {
    const view = renderSection({
      computers: [
        makeComputer({
          kind: "local",
          name: "Studio",
          screen: false,
          online: true,
          update_status: "up_to_date",
          update_capability: { kind: "desktop_app" },
          update_progress: {
            stage: "installing",
            message: "the update was handed to the Desktop shell; check the app for its outcome",
          },
        }),
      ],
    });
    const detail = openDetail(view, "Studio");
    expect(detail.textContent).toContain(
      "This computer runs an older Desktop app, so the update was only pre-downloaded. On that computer, choose Restart to Update from the menu bar or tray to finish this upgrade; future updates will then finish automatically.",
    );
    expect(detail.textContent).not.toContain("Neha on this computer is up to date.");
    expect(within(detail).queryByRole("button", { name: "Update" })).toBeNull();
  });

  it("shows the read-only automatic desktop update state on and off", async () => {
    for (const [desktop_auto_install, text] of [
      [true, "Automatic desktop updates: On (changed on this computer)"],
      [false, "Automatic desktop updates: Off (changed on this computer)"],
    ] as const) {
      const view = renderSection({
        spaceName: "Acme",
        computers: [
          makeComputer({
            id: "c1",
            kind: "local",
            name: "Studio",
            online: true,
            paired: true,
            update_capability: { kind: "desktop_app" },
            desktop_auto_install,
          }),
        ],
      });
      const detail = openDetail(view, "Studio");
      await waitFor(() => expect(detail.textContent).toContain(text));
      expect(within(detail).getByRole("region", { name: "Computer update" }).textContent).toContain(
        text,
      );
      expect(within(detail).queryByRole("switch")).toBeNull();
      cleanup();
    }
  });

  it("never shows automatic desktop update state when the channel did not report it", async () => {
    const view = renderSection({
      spaceName: "Acme",
      computers: [
        makeComputer({
          id: "c1",
          kind: "local",
          name: "Studio",
          online: true,
          paired: true,
          update_capability: { kind: "desktop_app" },
          desktop_auto_install: undefined,
        }),
      ],
    });
    const detail = openDetail(view, "Studio");
    expect(within(detail).queryByRole("region", { name: "Computer update" })).toBeNull();
    expect(detail.textContent).not.toContain("Automatic desktop updates:");
  });

  it("hides the update section when only desktop_auto_install is reported without a Desktop app capability", () => {
    const view = renderSection({
      spaceName: "Acme",
      computers: [
        makeComputer({
          id: "c1",
          kind: "local",
          name: "Studio",
          online: true,
          paired: true,
          update_status: "up_to_date",
          update_capability: { kind: "manual_only", reason: "legacy_daemon" },
          desktop_auto_install: true,
        }),
      ],
    });
    const detail = openDetail(view, "Studio");
    expect(within(detail).queryByRole("region", { name: "Computer update" })).toBeNull();
    expect(detail.textContent).not.toContain("Automatic desktop updates:");
  });
});

// A Hosted Computer its owner created bills like the Default Computer, and its
// Wake/Stop controls belong to the worker, not to whether it offers a Screen.
describe("ComputersSection Hosted Compute rows", () => {
  const computeCapability: DesktopCapability = {
    ...capability,
    hosted_computers: false,
    compute_supported: true,
    compute_rate_micro_usd_per_hour: 60_000,
    compute_paused: false,
  };

  it("shows the rate, awake time, and Stop for a self-built Hosted Computer without a screen", () => {
    const awakeSince = new Date(Date.now() - 14 * 60_000).toISOString();
    const view = renderSection({
      computers: [
        makeComputer({
          id: "c1",
          name: "Work",
          screen: false,
          awake_since: awakeSince,
          draining_reason: "Space credit exhausted",
        }),
      ],
      computersCapability: computeCapability,
    });
    const row = openDetail(view, "Work");
    expect(row?.textContent).toContain("Hosted Computer");
    expect(row?.textContent).toContain("Awake · 14m");
    expect(row?.textContent).toContain("Hosted Compute: $0.06/hr");
    expect(row?.textContent).toContain("Draining: Space credit exhausted");

    rowMenu(view, "Work");
    const menu = document.querySelector<HTMLElement>(".action-menu");
    if (!menu) throw new Error("no actions menu for Work");
    expect(within(menu).getByRole("menuitem", { name: "Stop Work" })).toBeTruthy();
  });

  it("hides the compute price in a Local Deployment but keeps the runtime", () => {
    const awakeSince = new Date(Date.now() - 3 * 60_000).toISOString();
    const view = renderSection({
      computers: [makeComputer({ id: "c1", name: "Work", screen: false, awake_since: awakeSince })],
      computersCapability: computeCapability,
      isLocalDeployment: true,
    });
    const row = openDetail(view, "Work");
    expect(row?.textContent).toContain("Awake · 3m");
    expect(row?.textContent).not.toContain("Hosted Compute:");
  });

  it("keeps Awake time current with one interval", () => {
    vi.useFakeTimers();
    try {
      vi.setSystemTime(new Date("2026-12-10T10:14:00Z"));
      const view = renderSection({
        computers: [
          makeComputer({
            id: "c1",
            name: "Work",
            screen: false,
            awake_since: "2026-12-10T10:00:00Z",
          }),
        ],
        computersCapability: computeCapability,
      });
      openDetail(view, "Work");
      const row = () => view.container.querySelector<HTMLElement>(".computers-detail");
      expect(row()?.textContent).toContain("Awake · 14m");
      vi.advanceTimersByTime(60_000);
      flush();
      expect(row()?.textContent).toContain("Awake · 15m");
    } finally {
      vi.useRealTimers();
    }
  });
});

// A Computer Grant lets another of the owner's Bots use a Local Computer. The
// card keeps the two rosters apart so the owner can tell who lives there from
// who they let in.
describe("ComputersSection Computer Grants", () => {
  const scout: Bot = { ...bot, id: "b1", name: "Scout", computer: "c1" };
  const nova: Bot = { ...bot, id: "b2", name: "Nova", computer: "c9" };
  const otherOwners: Bot = { ...bot, id: "b3", name: "Maple", owner: "u2", computer: "c9" };
  const studio = (overrides: Partial<Computer> = {}) =>
    makeComputer({ kind: "local", name: "Studio", screen: false, ...overrides });

  it("splits the Bots running here from the Bots allowed in, and revokes one", async () => {
    const [computers, setComputers] = createSignal<Computer[]>([
      studio({ home_bots: ["b1"], granted_bots: ["b2"] }),
    ]);
    const onRevokeBotGrant = vi.fn(async () => {
      setComputers([studio({ home_bots: ["b1"], granted_bots: [] })]);
      return true;
    });
    const onNote = vi.fn();
    const props = defaults({ bots: [scout, nova], onRevokeBotGrant, onNote });
    const view = render(() => <ComputersSection {...props} computers={computers()} />);
    const row = openDetail(view, "Studio");

    // Each row states its own relation; no second header column repeats it.
    expect(row.textContent).toContain("Scout");
    expect(row.textContent).toContain("Nova");
    expect(row.textContent).toContain("Runs here");
    expect(row.textContent).toContain("Also allowed here");
    expect(row.textContent).not.toContain("Bots running here");
    expect(row.textContent).not.toContain("File access");

    expandBot(view, "Nova");
    press(within(row).getByRole("button", { name: "Revoke Nova's access to Studio" }));
    expect(onRevokeBotGrant).not.toHaveBeenCalled();
    expect(row.textContent).toContain(
      "Nova will no longer be able to use Studio. Any background processes it started there also stop.",
    );
    press(within(row).getByRole("button", { name: "Revoke access" }));
    await waitFor(() => expect(onRevokeBotGrant).toHaveBeenCalledWith("c1", "b2"));
    await waitFor(() => expect(onNote).toHaveBeenCalledWith("settingsGrants.revoke.done"));
    await waitFor(() => {
      const fresh = view.container.querySelector<HTMLElement>(".computers-detail");
      expect(fresh?.textContent).not.toContain("Nova");
      expect(fresh?.textContent).toContain("Scout");
      expect(fresh?.textContent).toContain("Only its working directory");
    });
    // Removing the granted row returns focus to a stable control on the page.
    await waitFor(() =>
      expect(document.activeElement).toBe(
        within(view.container).getByRole("button", { name: "Actions for Studio" }),
      ),
    );
  });

  it("grants a chosen non-home Bot from the owner's Bots", async () => {
    const onGrantBot = vi.fn(async () => true);
    const onNote = vi.fn();
    const view = renderSection({
      computers: [studio({ sharing: "shared", home_bots: ["b1"] })],
      bots: [scout, nova, otherOwners],
      onGrantBot,
      onNote,
    });
    openDetail(view, "Studio");

    // No grant exists yet, so the card keeps one roster line, not an empty one.
    expect(view.queryByText("Also allowed here")).toBeNull();
    press(view.getByRole("button", { name: /Choose a Bot/ }));

    // Only the owner's Bot that neither runs there nor holds a grant is offered.
    const candidate = view.getByRole("button", { name: "Allow Nova to use Studio" });
    expect(view.queryByRole("button", { name: "Allow Scout to use Studio" })).toBeNull();
    expect(view.queryByRole("button", { name: "Allow Maple to use Studio" })).toBeNull();
    await waitFor(() => expect(document.activeElement).toBe(candidate));
    press(candidate);

    await waitFor(() => expect(onGrantBot).toHaveBeenCalledWith("c1", "b2"));
    await waitFor(() => expect(onNote).toHaveBeenCalledWith("settingsGrants.grant.done"));
    expect(view.queryByRole("button", { name: "Allow Nova to use Studio" })).toBeNull();
    expect(view.getByRole("button", { name: /Choose a Bot/ })).toBeTruthy();
  });

  it("keeps a granted Bot and its confirmation when the Space refuses the revoke", async () => {
    const onRevokeBotGrant = vi.fn(async () => false);
    const view = renderSection({
      computers: [studio({ sharing: "shared", home_bots: [], granted_bots: ["b2"] })],
      bots: [nova],
      onRevokeBotGrant,
    });
    const row = openDetail(view, "Studio");
    expandBot(view, "Nova");
    press(within(row).getByRole("button", { name: "Revoke Nova's access to Studio" }));
    press(within(row).getByRole("button", { name: "Revoke access" }));
    await waitFor(() =>
      expect(within(row).getByRole("alert").textContent).toBe(
        "Access could not be revoked. Try again.",
      ),
    );
    // The access is still there and the confirmation stays open, so the same
    // press can be retried; cancelling returns the row to its resting state.
    expect(row.textContent).toContain("Also allowed here");
    expect(within(row).getByRole("button", { name: "Revoke access" })).toBeTruthy();
    press(within(row).getByRole("button", { name: "Cancel" }));
    await waitFor(() => expect(within(row).queryByRole("alert")).toBeNull());
    expect(
      within(row).getByRole("button", { name: "Revoke Nova's access to Studio" }),
    ).toBeTruthy();
    expect(onRevokeBotGrant).toHaveBeenCalledWith("c1", "b2");
  });

  it("shows no grant action when no Bot can be added", () => {
    const shared = renderSection({
      computers: [studio({ sharing: "shared", home_bots: ["b1"] })],
      bots: [scout],
    });
    const sharedDetail = openDetail(shared, "Studio");
    expect(within(sharedDetail).queryByRole("button", { name: /Choose a Bot/ })).toBeNull();
    expect(shared.queryByText(/already runs on this Computer/)).toBeNull();
    cleanup();

    const exclusive = renderSection({
      computers: [studio({ home_bots: ["b1"] })],
      bots: [scout, nova],
    });
    // An exclusive Computer cannot take a second Bot; the menu's "Share with my
    // Bots" is the one path that opens it, so no disabled Grant button stands
    // here with a reason instead.
    const exclusiveDetail = openDetail(exclusive, "Studio");
    expect(within(exclusiveDetail).queryByRole("button", { name: /Choose a Bot/ })).toBeNull();
    // An exclusive Computer with a Bot says why no third Bot can be added.
    expect(exclusiveDetail.textContent).toContain("This computer takes one Bot only.");
  });

  it("puts the relation at the row's end on a machine with one execution identity", () => {
    // A daemon with no fence runs every Bot as the machine user, so the row's
    // end states the relation and Device permissions states the identity once.
    const view = renderSection({
      computers: [studio({ sharing: "shared", sandboxed: false, home_bots: ["b1"] })],
      bots: [scout, nova],
    });
    const row = openDetail(view, "Studio");
    expect(row.querySelector(".computer-bot__relation")).toBeNull();
    expect(row.querySelector(".computer-bot__access")?.textContent).toBe("Runs here");
    press(within(row).getByRole("button", { name: /Device permissions/ }));
    expect(row.textContent).toContain("Runs as your user");
    expect(row.querySelector(".computer-bot__access")?.textContent).not.toContain("Shell runs");
  });

  it("reads a granted Bot's access for this Computer, never its home grants", () => {
    const granted: Bot = {
      ...nova,
      grants: ["/home/secret"],
      computer_access: {
        c1: { full_access: false, grants: ["/data/shared"], read_grants: ["/data/read"] },
      },
    };
    const view = renderSection({
      computers: [studio({ sharing: "shared", home_bots: [], granted_bots: ["b2"] })],
      bots: [granted],
    });
    const row = openDetail(view, "Studio");
    expect(row.textContent).toContain("1 granted folder · 1 read-only folder");
    expect(row.textContent).not.toContain("/home/secret");

    expandBot(view, "Nova");
    expect(row.textContent).toContain("Read & write: /data/shared");
    expect(row.textContent).toContain("Read-only: /data/read");
    expect(row.textContent).not.toContain("/home/secret");
  });

  it("moves focus into the picker and back to its opener on Cancel", async () => {
    const view = renderSection({
      computers: [studio({ sharing: "shared", home_bots: ["b1"] })],
      bots: [scout, nova],
    });
    openDetail(view, "Studio");
    const opener = view.getByRole("button", { name: /Choose a Bot/ });
    press(opener);

    const candidate = view.getByRole("button", { name: "Allow Nova to use Studio" });
    await waitFor(() => expect(document.activeElement).toBe(candidate));
    press(view.getByRole("button", { name: "Cancel" }));
    // The opener is a fresh element once the picker closes, so the keyboard
    // lands on the button the card renders now.
    await waitFor(() =>
      expect(document.activeElement).toBe(view.getByRole("button", { name: /Choose a Bot/ })),
    );
  });

  it("arms Revoke in place, focuses Cancel, and returns on Escape", async () => {
    const onRevokeBotGrant = vi.fn(async () => true);
    const view = renderSection({
      computers: [studio({ sharing: "shared", home_bots: [], granted_bots: ["b2"] })],
      bots: [nova],
      onRevokeBotGrant,
    });
    const row = openDetail(view, "Studio");
    expandBot(view, "Nova");
    press(within(row).getByRole("button", { name: "Revoke Nova's access to Studio" }));
    expect(onRevokeBotGrant).not.toHaveBeenCalled();

    const cancel = within(row).getByRole("button", { name: "Cancel" });
    await waitFor(() => expect(document.activeElement).toBe(cancel));
    expect(closeShortcutLayer()).toBe(true);

    // Escape cancels the confirmation in place; it never reaches Settings and
    // the keyboard lands back on the Revoke trigger.
    await waitFor(() =>
      expect(document.activeElement).toBe(
        within(row).getByRole("button", { name: "Revoke Nova's access to Studio" }),
      ),
    );
    expect(onRevokeBotGrant).not.toHaveBeenCalled();
    expect(view.container.querySelector(".computers")).toBeTruthy();
  });
});

// A shared Hosted or SSH Computer returns to one Bot only while at most one
// Bot uses it; revoking a Local Computer names the Bots it still holds.
describe("ComputersSection sharing and unpaired Bots", () => {
  const scout: Bot = { ...bot, id: "b1", name: "Scout", computer: "c1" };
  const nova: Bot = { ...bot, id: "b2", name: "Nova", computer: "c1" };

  it.each([
    { kind: "hosted" as const, name: "Work" },
    { kind: "ssh" as const, name: "Build" },
  ])("turns a shared $kind Computer with one Bot back to one Bot only", async ({ kind, name }) => {
    const onShare = vi.fn(async () => true);
    const onUpdateSsh = vi.fn(async () => true);
    const onNote = vi.fn();
    const computer =
      kind === "ssh"
        ? sshComputer({ id: "c1", name, sharing: "shared", home_bots: ["b1"] })
        : makeComputer({ id: "c1", name, sharing: "shared", home_bots: ["b1"] });
    const view = renderSection({
      computers: [computer],
      bots: [scout],
      onShare,
      onUpdateSsh,
      onNote,
    });

    rowMenu(view, name);
    press(menuItem(view, `Make exclusive (one Bot only) ${name}`));
    if (kind === "ssh") {
      await waitFor(() =>
        expect(onUpdateSsh).toHaveBeenCalledWith({ computer: "c1", sharing: "exclusive" }),
      );
      expect(onShare).not.toHaveBeenCalled();
    } else {
      await waitFor(() => expect(onShare).toHaveBeenCalledWith("c1", "exclusive"));
      expect(onUpdateSsh).not.toHaveBeenCalled();
    }
    await waitFor(() =>
      expect(onNote).toHaveBeenCalledWith("settings.computers.makeExclusive.done"),
    );
  });

  it("offers the switch on a shared Hosted Computer no Bot uses yet", () => {
    const view = renderSection({
      computers: [makeComputer({ id: "c1", name: "Work", sharing: "shared", home_bots: [] })],
    });
    rowMenu(view, "Work");
    expect(menuItem(view, "Make exclusive (one Bot only) Work")).toBeTruthy();
  });

  it("hides the switch when more than one Bot uses the Computer", () => {
    const view = renderSection({
      computers: [
        makeComputer({ id: "c1", name: "Work", sharing: "shared", home_bots: ["b1", "b2"] }),
      ],
      bots: [scout, nova],
    });
    rowMenu(view, "Work");
    expect(view.queryByRole("menuitem", { name: /Make exclusive/ })).toBeNull();
    cleanup();

    // A granted Bot counts as a user too, and the Default Computer stays shared.
    const ssh = renderSection({
      computers: [
        sshComputer({
          id: "s1",
          name: "Build",
          sharing: "shared",
          home_bots: ["b1"],
          granted_bots: ["b2"],
        }),
        makeComputer({ id: "space", name: "Default", sharing: "shared", space: true }),
      ],
      bots: [scout, nova],
    });
    rowMenu(ssh, "Build");
    expect(ssh.queryByRole("menuitem", { name: /Make exclusive/ })).toBeNull();
    openDetail(ssh, "Default");
    expect(ssh.container.querySelector(".computers-detail")?.textContent).not.toContain(
      "Make exclusive",
    );
  });

  it("names the Bots a revoked Local Computer still holds and how to repair them", () => {
    const onRevoke = vi.fn(async () => true);
    const view = renderSection({
      computers: [
        makeComputer({
          id: "c1",
          kind: "local",
          name: "Studio",
          sharing: "shared",
          home_bots: ["b1"],
          granted_bots: ["b2"],
        }),
      ],
      bots: [scout, nova],
      onRevoke,
    });
    const detail = openDetail(view, "Studio");
    press(view.getByRole("button", { name: "Remove from this Space Studio" }));
    const warning = view.getByText(/Move these Bots to another computer/);
    expect(warning.textContent).toContain("Scout, Nova");
    expect(warning.textContent).toContain("computer actions can work again");
    expect(onRevoke).not.toHaveBeenCalled();
    press(within(detail).getByRole("button", { name: "Cancel" }));
    expect(view.queryByText(/Move these Bots/)).toBeNull();
    expect(onRevoke).not.toHaveBeenCalled();
  });
});

// An SSH Computer is reached over the network by the Space itself. Its row names
// the kind and the last connection state, and the form confirms the host key
// before any credential leaves the browser.
describe("ComputersSection SSH Computers", () => {
  it("says a hosted Space reaches only public SSH hosts", () => {
    const view = renderSection({ publicHostsOnly: true });
    openSshAdd(view);
    expect(
      view.getByText(
        "This hosted Space reaches public SSH hosts only. For an internal server, use a Local Computer that dials out.",
      ),
    ).toBeTruthy();
  });

  it("names the SSH kind and the last connection state on its row", () => {
    const view = renderSection({
      computers: [
        sshComputer({ id: "s1", name: "Build", ssh_status: "ready" }),
        sshComputer({ id: "s2", name: "Live", ssh_status: "connected" }),
        sshComputer({
          id: "s3",
          name: "Down",
          ssh_status: { unreachable: "connection refused" },
        }),
        sshComputer({ id: "s4", name: "Quiet", ssh_status: null, working_dir: "" }),
      ],
    });
    const downRow = [...view.container.querySelectorAll<HTMLElement>(".computers-row")].find(
      (row) => row.textContent?.includes("Down"),
    );
    expect(downRow?.querySelector(".computer-state")?.textContent?.trim()).toBe("Unreachable");
    expect(downRow?.textContent).not.toContain("connection refused");
    const open = (name: string) => openDetail(view, name);
    const meta = (computer: HTMLElement) =>
      computer.querySelector(".computer-device__meta")?.textContent;
    const state = (computer: HTMLElement) =>
      computer.querySelector(".computer-state")?.textContent?.trim();
    const build = open("Build");
    expect(meta(build)).toBe("SSH Computer · One Bot only · Ready");
    expect(state(build)).toBe("Ready");
    expect(build.textContent).toContain("deploy@build.example.com:2222");
    // The default directory and the remote account's read-write state are
    // facts behind Advanced, not first-screen lines.
    openAdvanced(build);
    expect(build.textContent).toContain("/srv/app");
    expect(build.textContent).toContain("Read-write");
    backToList(view);
    const live = open("Live");
    expect(meta(live)).toBe("SSH Computer · One Bot only · Connected");
    expect(state(live)).toBe("Connected");
    backToList(view);
    const down = open("Down");
    expect(meta(down)).toBe("SSH Computer · One Bot only · Unreachable · connection refused");
    expect(state(down)).toBe("Unreachable · connection refused");
    backToList(view);
    const quiet = open("Quiet");
    expect(meta(quiet)).toBe("SSH Computer · One Bot only · State unknown");
    expect(state(quiet)).toBe("State unknown");
    // A Computer without a default directory shows no blank row.
    openAdvanced(quiet);
    expect(quiet.textContent).not.toContain("Working directory");
    expect(view.queryByRole("button", { name: "Reset working directory Quiet" })).toBeNull();
  });

  it("offers Delete with the sealed-key confirmation and notes the SSH removal", async () => {
    const onDelete = vi.fn(async () => true);
    const onNote = vi.fn();
    const view = renderSection({ computers: [sshComputer()], onDelete, onNote });
    openDetail(view, "Build");
    rowMenu(view, "Build");
    const menu = document.querySelector<HTMLElement>(".action-menu");
    if (!menu) throw new Error("no SSH actions menu");
    expect(within(menu).getByRole("menuitem", { name: "Edit connection Build" })).toBeTruthy();
    expect(
      within(menu).queryByRole("menuitem", { name: "Reset working directory Build" }),
    ).toBeNull();

    closeShortcutLayer();
    press(view.getByRole("button", { name: "Delete Build" }));
    expect(
      view.getByText("This removes the SSH Computer and the credential it stored."),
    ).toBeTruthy();
    expect(onDelete).not.toHaveBeenCalled();

    press(view.getByRole("button", { name: "Delete Build?" }));
    await waitFor(() => expect(onDelete).toHaveBeenCalledWith("c1"));
    await waitFor(() => expect(onNote).toHaveBeenCalledWith("settings.computers.ssh.delete.done"));
  });

  it("edits an SSH Computer's folder without asking for the host key again", async () => {
    const onProbeSsh = vi.fn(async () => null);
    const onUpdateSsh = vi.fn(async () => true);
    const onNote = vi.fn();
    const view = renderSection({
      computers: [sshComputer()],
      onProbeSsh,
      onUpdateSsh,
      onNote,
    });
    rowMenu(view, "Build");
    press(menuItem(view, "Edit connection Build"));

    const workspace = view.container.querySelector<HTMLInputElement>('[name="ssh_workspace"]');
    if (!workspace) throw new Error("no workspace field");
    expect(workspace.value).toBe("/srv/app");
    flush(() => fireEvent.input(workspace, { target: { value: "/srv/next" } }));
    const save = view.getByRole<HTMLButtonElement>("button", { name: "Save" });
    expect(save.disabled).toBe(false);
    flush(() => fireEvent.submit(save.closest("form") as HTMLFormElement));

    // A folder change needs no host-key confirmation and sends no credential.
    await waitFor(() =>
      expect(onUpdateSsh).toHaveBeenCalledWith({ computer: "c1", working_dir: "/srv/next" }),
    );
    expect(onProbeSsh).not.toHaveBeenCalled();
    await waitFor(() => expect(onNote).toHaveBeenCalledWith("settings.computers.ssh.updated"));
  });

  it("keeps the detail page open when its write is pending and Back is pressed", () => {
    const heads: Array<{ title?: string; backDisabled?: boolean; onBack?: () => void } | null> = [];
    const view = renderSection({
      computers: [sshComputer()],
      busy: true,
      onHead: (value) => {
        heads.push(value);
      },
    });
    openDetail(view, "Build");
    flush();
    const head = heads.at(-1);
    expect(head?.backDisabled).toBe(true);
    head?.onBack?.();
    flush();
    expect(view.container.querySelector(".computers-detail")?.textContent).toContain("Build");
    // Escape keeps its own layer while the write is pending, so a second
    // press cannot fall through to the Settings dialog.
    expect(closeShortcutLayer()).toBe(true);
    flush();
    expect(view.container.querySelector(".computers-detail")?.textContent).toContain("Build");
  });

  it("keeps a pending add step on screen when Escape is pressed", () => {
    const view = renderSection({ computers: [], busy: true });
    openAdd(view);
    expect(view.container.querySelector(".computers-add")).toBeTruthy();
    // The chooser's layer stays registered instead of falling through to
    // Settings while the add is pending.
    expect(closeShortcutLayer()).toBe(true);
    flush();
    expect(view.container.querySelector(".computers-add")).toBeTruthy();
  });

  it("gives the SSH edit page its own Escape layer above the detail page", () => {
    const view = renderSection({ computers: [sshComputer()] });
    openDetail(view, "Build");
    rowMenu(view, "Build");
    press(menuItem(view, "Edit connection Build"));
    flush();
    expect(view.container.querySelector(".computers-add")).toBeTruthy();
    expect(closeShortcutLayer()).toBe(true);
    flush();
    // One Escape closes only the edit page and leaves the detail page open.
    expect(view.container.querySelector(".computers-add")).toBeNull();
    expect(view.container.querySelector(".computers-detail")?.textContent).toContain("Build");
  });

  it("gives the SSH edit page a head whose Back returns to its detail page", () => {
    const heads: Array<{ title?: string; backLabel?: string; onBack?: () => void } | null> = [];
    const view = renderSection({
      computers: [sshComputer()],
      onHead: (value) => {
        heads.push(value);
      },
    });
    openDetail(view, "Build");
    rowMenu(view, "Build");
    press(menuItem(view, "Edit connection Build"));
    flush();
    const head = heads.at(-1);
    expect(head?.title).toBe("Edit SSH connection");
    expect(head?.backLabel).toBe("Back");
    head?.onBack?.();
    flush();
    // Closing the editor lands on the SSH Computer's own page, not the list.
    expect(view.container.querySelector(".computers-add")).toBeNull();
    expect(view.container.querySelector(".computers-detail")?.textContent).toContain("Build");
  });

  it("tests an edited SSH Computer with its stored credential", async () => {
    const onProbeSsh = vi.fn(async () => ({
      reachable: true,
      auth_ok: true,
      sftp_ok: true,
      host_key_fingerprint: "SHA256:recorded",
      key_type: "ssh-ed25519",
      methods: ["publickey"],
    }));
    const onNote = vi.fn();
    const view = renderSection({
      computers: [sshComputer()],
      onProbeSsh,
      onNote,
    });
    rowMenu(view, "Build");
    press(menuItem(view, "Edit connection Build"));
    press(view.getByRole("button", { name: "Test sign-in" }));
    await waitFor(() =>
      expect(onProbeSsh).toHaveBeenCalledWith({
        computer: "c1",
        host: "build.example.com",
        port: 2222,
        username: "deploy",
        host_key_fingerprint: "SHA256:recorded",
      }),
    );
    await waitFor(() => expect(view.getByText("Signed in to the host.")).toBeTruthy());
  });

  it("tests a saved SSH connection from its row menu", async () => {
    const onProbeSsh = vi.fn(async () => ({
      reachable: true,
      auth_ok: true,
      sftp_ok: true,
      host_key_fingerprint: "SHA256:recorded",
      key_type: "ssh-ed25519",
      methods: ["publickey"],
    }));
    const onNote = vi.fn();
    const view = renderSection({
      computers: [sshComputer()],
      onProbeSsh,
      onNote,
    });
    rowMenu(view, "Build");
    press(menuItem(view, "Test connection Build"));
    await waitFor(() =>
      expect(onProbeSsh).toHaveBeenCalledWith({
        computer: "c1",
        host: "build.example.com",
        port: 2222,
        username: "deploy",
      }),
    );
    await waitFor(() => expect(onNote).toHaveBeenCalledWith("settings.computers.ssh.test.ok"));
  });

  it("requires a new credential after an SSH endpoint or account change", async () => {
    const view = renderSection({ computers: [sshComputer()], onProbeSsh: vi.fn(async () => null) });
    rowMenu(view, "Build");
    press(menuItem(view, "Edit connection Build"));
    const username = view.container.querySelector<HTMLInputElement>('[name="ssh_username"]');
    if (!username) throw new Error("no username field");
    flush(() => fireEvent.input(username, { target: { value: "root" } }));
    expect(view.getByRole<HTMLButtonElement>("button", { name: "Test sign-in" }).disabled).toBe(
      true,
    );
    const port = view.container.querySelector<HTMLInputElement>('[name="ssh_port"]');
    if (!port) throw new Error("no port field");
    flush(() => fireEvent.input(port, { target: { value: "2223" } }));
    expect(view.queryByRole("button", { name: "Test sign-in" })).toBeNull();
    expect(view.getByRole("button", { name: "Check host" })).toBeTruthy();
    // A changed host needs the host key checked again; the stored credential
    // cannot be sent to the new endpoint before that confirmation.
    const host = view.container.querySelector<HTMLInputElement>('[name="ssh_host"]');
    if (!host) throw new Error("no host field");
    flush(() => fireEvent.input(host, { target: { value: "other.example.com" } }));
    expect(view.queryByRole("button", { name: "Test sign-in" })).toBeNull();
    expect(view.getByRole("button", { name: "Check host" })).toBeTruthy();
  });

  it("reveals the host key then the sign-in step before Add SSH Computer is usable", async () => {
    const onProbeSsh = vi.fn(async (input: ComputerSshProbe) => {
      const hostKey = {
        reachable: true,
        host_key_fingerprint: "SHA256:fresh",
        key_type: "ssh-ed25519",
        methods: ["publickey", "password"],
      };
      if (input.auth === null || input.auth === undefined) {
        return { ...hostKey, auth_ok: false, sftp_ok: false };
      }
      return { ...hostKey, auth_ok: true, sftp_ok: true, default_cwd: "/srv/app" };
    });
    const onCreateSsh = vi.fn(async () => true);
    const onNote = vi.fn();
    const view = renderSection({ onProbeSsh, onCreateSsh, onNote });

    openSshAdd(view);
    const field = (name: string) => {
      const input = view.container.querySelector<HTMLInputElement>(`[name="${name}"]`);
      if (!input) throw new Error(`no ${name} field`);
      return input;
    };
    flush(() => fireEvent.input(field("ssh_name"), { target: { value: "Build" } }));
    flush(() => fireEvent.input(field("ssh_host"), { target: { value: "build.example.com" } }));
    flush(() => fireEvent.input(field("ssh_port"), { target: { value: "2222" } }));
    flush(() => fireEvent.input(field("ssh_username"), { target: { value: "deploy" } }));

    press(view.getByRole("button", { name: "Check host" }));
    await waitFor(() => expect(onProbeSsh).toHaveBeenCalledTimes(1));
    expect(onProbeSsh).toHaveBeenNthCalledWith(1, {
      host: "build.example.com",
      port: 2222,
      username: "deploy",
    });
    await waitFor(() => expect(view.getByText("SHA256:fresh")).toBeTruthy());
    expect(view.getByText("The host offers publickey, password.")).toBeTruthy();
    // Nothing trusts the host yet, so no credential can be sent and the
    // Computer cannot be added.
    expect(view.queryByRole("button", { name: "Add SSH Computer" })).toBeNull();
    expect(view.container.querySelector('[name="ssh_private_key"]')).toBeNull();

    flush(() =>
      fireEvent.click(view.getByRole("checkbox", { name: "I compared this fingerprint" })),
    );
    const key = view.container.querySelector<HTMLTextAreaElement>('[name="ssh_private_key"]');
    if (!key) throw new Error("no private key field");
    flush(() => fireEvent.input(key, { target: { value: "PRIVATE KEY" } }));
    expect(view.getByRole<HTMLButtonElement>("button", { name: "Test sign-in" }).disabled).toBe(
      false,
    );

    press(view.getByRole("button", { name: "Test sign-in" }));
    await waitFor(() => expect(onProbeSsh).toHaveBeenCalledTimes(2));
    expect(onProbeSsh).toHaveBeenNthCalledWith(2, {
      host: "build.example.com",
      port: 2222,
      username: "deploy",
      auth: { private_key: { private_key: "PRIVATE KEY" } },
      host_key_fingerprint: "SHA256:fresh",
    });
    await waitFor(() => expect(view.getByText("Signed in to the host.")).toBeTruthy());
    expect(view.getByText("/srv/app")).toBeTruthy();

    const create = view.getByRole<HTMLButtonElement>("button", { name: "Add SSH Computer" });
    expect(create.disabled).toBe(false);
    flush(() => fireEvent.submit(create.closest("form") as HTMLFormElement));
    await waitFor(() =>
      expect(onCreateSsh).toHaveBeenCalledWith({
        name: "Build",
        host: "build.example.com",
        port: 2222,
        username: "deploy",
        auth: { private_key: { private_key: "PRIVATE KEY" } },
        host_key_fingerprint: "SHA256:fresh",
        working_dir: "",
        sharing: "exclusive",
        read_only: false,
      }),
    );
    await waitFor(() => expect(onNote).toHaveBeenCalledWith("settings.computers.ssh.created"));
  });

  it("associates the SSH credential labels with their inputs instead of nesting a toggle", async () => {
    const onProbeSsh = vi.fn(async () => ({
      reachable: true,
      host_key_fingerprint: "SHA256:fresh",
      key_type: "ssh-ed25519",
      methods: ["publickey", "password"],
      auth_ok: false,
      sftp_ok: false,
    }));
    const view = renderSection({ onProbeSsh, onNote: vi.fn() });
    openSshAdd(view);
    const field = (name: string) => {
      const input = view.container.querySelector<HTMLInputElement>(`[name="${name}"]`);
      if (!input) throw new Error(`no ${name} field`);
      return input;
    };
    flush(() => fireEvent.input(field("ssh_name"), { target: { value: "Build" } }));
    flush(() => fireEvent.input(field("ssh_host"), { target: { value: "build.example.com" } }));
    flush(() => fireEvent.input(field("ssh_username"), { target: { value: "deploy" } }));
    press(view.getByRole("button", { name: "Check host" }));
    await waitFor(() => expect(view.getByText("SHA256:fresh")).toBeTruthy());
    flush(() =>
      fireEvent.click(view.getByRole("checkbox", { name: "I compared this fingerprint" })),
    );

    // The passphrase shares the private-key branch and points at its own input.
    const passphrase = view.getByLabelText<HTMLInputElement>("Key passphrase (optional)");
    expect(passphrase.id).toBe("ssh-passphrase");
    const passphraseLabel = view.container.querySelector<HTMLLabelElement>(
      'label[for="ssh-passphrase"]',
    );
    expect(passphrase.labels?.[0]).toBe(passphraseLabel);

    flush(() => fireEvent.click(view.getByRole("button", { name: "Password" })));

    // A Field label points at the password input; the show/hide toggle stays a
    // sibling of the input instead of being nested inside the label.
    const password = view.getByLabelText<HTMLInputElement>("Password");
    expect(password.id).toBe("ssh-password");
    expect(password.getAttribute("name")).toBe("ssh_password");
    const passwordLabel = view.container.querySelector<HTMLLabelElement>(
      'label[for="ssh-password"]',
    );
    expect(passwordLabel?.textContent).toBe("Password");
    expect(password.labels?.[0]).toBe(passwordLabel);
    const toggle = view.getByRole("button", { name: "Show value" });
    expect(toggle.closest("label")).toBeNull();

    // A missing password still announces its error through the same field.
    flush(() => fireEvent.submit(field("ssh_password").closest("form") as HTMLFormElement));
    const error = view.container.querySelector<HTMLElement>("#ssh-password-error");
    expect(error?.getAttribute("role")).toBe("alert");
    expect(error?.textContent).toBe("Enter the password, or use a private key.");
    expect(password.getAttribute("aria-invalid")).toBe("true");
    expect(password.getAttribute("aria-describedby")).toBe("ssh-password-error");
  });

  it("renames and shares an SSH Computer through the command the Space accepts", async () => {
    // `computer_rename` and `computer_update` refuse an SSH Computer, so the row
    // must route both actions through `computer_ssh_update`.
    const onRename = vi.fn(async () => true);
    const onUpdateSsh = vi.fn(async () => true);
    const view = renderSection({
      computers: [sshComputer({ id: "s1", name: "Build" })],
      onRename,
      onUpdateSsh,
    });
    beginRename(view, "Build");
    const input = view.container.querySelector<HTMLInputElement>('[name="computer_rename"]');
    if (!input) throw new Error("no Rename field");
    // A rename carries no hint or error of its own, so it names neither.
    expect(input.getAttribute("aria-describedby")).toBeNull();
    expect(input.getAttribute("aria-invalid")).toBeNull();
    flush(() => fireEvent.input(input, { target: { value: "Builder" } }));
    press(view.getByRole("button", { name: "Save" }));
    await waitFor(() =>
      expect(onUpdateSsh).toHaveBeenCalledWith({ computer: "s1", name: "Builder" }),
    );
    expect(onRename).not.toHaveBeenCalled();

    const shared = renderSection({
      computers: [sshComputer({ id: "s1", name: "Build", sharing: "exclusive" })],
      onUpdateSsh,
    });
    rowMenu(shared, "Build");
    press(menuItem(shared, "Share with my Bots Build"));
    await waitFor(() =>
      expect(onUpdateSsh).toHaveBeenCalledWith({ computer: "s1", sharing: "shared" }),
    );
  });

  it("drops a probe answer whose form a Settings section switch unmounted", async () => {
    // The draft outlives the form: Settings keeps the signals while the section
    // swaps, so an answer that arrives after the switch must not describe the
    // form the User is now looking at.
    const state = createComputersSectionState();
    let settle: ((result: SshProbeResult | null) => void) | null = null;
    const onProbeSsh = vi.fn(
      () =>
        new Promise<SshProbeResult | null>((resolve) => {
          settle = resolve;
        }),
    );
    const computers = [sshComputer({ id: "s1", name: "Build" })];
    const first = renderSection({ state, computers, onProbeSsh });
    openSshAdd(first);
    const field = (view: ReturnType<typeof renderSection>, name: string) => {
      const input = view.container.querySelector<HTMLInputElement>(`[name="${name}"]`);
      if (!input) throw new Error(`no ${name} field`);
      return input;
    };
    flush(() => fireEvent.input(field(first, "ssh_name"), { target: { value: "Build" } }));
    flush(() =>
      fireEvent.input(field(first, "ssh_host"), { target: { value: "old.example.com" } }),
    );
    flush(() => fireEvent.input(field(first, "ssh_username"), { target: { value: "deploy" } }));
    press(first.getByRole("button", { name: "Check host" }));
    await waitFor(() => expect(onProbeSsh).toHaveBeenCalledTimes(1));
    // The endpoint is frozen while the check runs.
    expect(field(first, "ssh_host").disabled).toBe(true);

    first.unmount();
    const onHead = vi.fn();
    const again = renderSection({ state, computers, onProbeSsh, onHead });
    expect(state.sshOpen()).toBe(true);
    expect(onHead).toHaveBeenCalledWith(
      expect.objectContaining({ title: "Connect a machine over SSH" }),
    );
    const answer = settle as unknown as ((result: SshProbeResult) => void) | null;
    answer?.({
      reachable: true,
      host_key_fingerprint: "SHA256:old",
      key_type: "ssh-ed25519",
      methods: ["publickey"],
      auth_ok: false,
      sftp_ok: false,
    });
    // Let the disposed form's continuation run to completion before asserting:
    // a dropped answer changes nothing, so no DOM signal would wait for it.
    await new Promise((done) => setTimeout(done, 0));
    flush(() => {});
    // The disposed form wrote nothing into the draft the User now sees.
    expect(state.sshProbe()).toBeNull();
    expect(again.queryByText("SHA256:old")).toBeNull();
    expect(again.queryByRole("checkbox", { name: "I compared this fingerprint" })).toBeNull();
  });
});

describe("ComputersSection SSH upgrade", () => {
  it("offers the upgrade only for writable SSH Computers and explains a read-only refusal", () => {
    const ssh = sshComputer({ id: "s1", name: "Build" }).ssh;
    if (!ssh) throw new Error("no SSH settings");
    const view = renderSection({
      computers: [
        makeComputer({ id: "work", kind: "hosted", name: "Work" }),
        makeComputer({ id: "laptop", kind: "local", name: "Laptop" }),
        sshComputer({ id: "s1", name: "Build" }),
        sshComputer({ id: "s2", name: "Locked", ssh: { ...ssh, read_only: true } }),
      ],
    });

    openDetail(view, "Work");
    expect(view.queryByRole("button", { name: "Upgrade to Local Computer" })).toBeNull();
    backToList(view);
    openDetail(view, "Laptop");
    expect(view.queryByRole("button", { name: "Upgrade to Local Computer" })).toBeNull();
    backToList(view);
    const build = openDetail(view, "Build");
    expect(within(build).getByRole("button", { name: "Upgrade to Local Computer" })).toBeTruthy();
    backToList(view);
    const locked = openDetail(view, "Locked");
    expect(within(locked).queryByRole("button", { name: "Upgrade to Local Computer" })).toBeNull();
    expect(locked.textContent).toContain(
      "This SSH Computer is read-only, so it cannot be upgraded. Edit the connection and turn off Read-only first.",
    );
  });

  it("confirms before starting, shows the job's real steps, and opens the new Local Computer", async () => {
    vi.useFakeTimers();
    try {
      const [computers, setComputers] = createSignal<Computer[]>([
        sshComputer({ id: "s1", name: "Build" }),
      ]);
      const onNote = vi.fn();
      const onStartSshUpgrade = vi.fn(async () => "job-1");
      const running: SshUpgradeJob = {
        state: "running",
        step: "download",
        completed: ["probe"],
      };
      const done: SshUpgradeJob = {
        state: "succeeded",
        step: "done",
        completed: ["probe", "download", "install", "pair", "wait"],
        computer: "local-1",
      };
      const onSshUpgradeStatus = vi
        .fn()
        .mockResolvedValueOnce(running)
        .mockImplementationOnce(async () => {
          setComputers((current) => [
            ...current,
            makeComputer({ id: "local-1", kind: "local", name: "Build", paired: true }),
          ]);
          return done;
        });
      const props = defaults({ onNote, onStartSshUpgrade, onSshUpgradeStatus });
      const view = render(() => <ComputersSection {...props} computers={computers()} />);
      const detail = openDetail(view, "Build");
      const entry = () =>
        within(detail).queryByRole<HTMLButtonElement>("button", {
          name: "Upgrade to Local Computer",
        });

      // Nothing is requested until the User confirms.
      press(entry() as HTMLButtonElement);
      expect(onStartSshUpgrade).not.toHaveBeenCalled();
      expect(detail.textContent).toContain("Upgrade this SSH Computer to a Local Computer?");
      expect(detail.textContent).toContain(
        "Neha checks the system, downloads and verifies Neha, installs it, pairs this machine, and waits for it to come online.",
      );
      const cancel = within(detail).getByRole("button", { name: "Cancel" });
      const confirm = within(detail).getByRole("button", { name: "Start upgrade" });
      expect(
        cancel.compareDocumentPosition(confirm) & Node.DOCUMENT_POSITION_FOLLOWING,
      ).toBeTruthy();
      press(cancel);
      expect(onStartSshUpgrade).not.toHaveBeenCalled();
      expect(entry()).toBeTruthy();

      // A download mirror can be named inside the card.
      press(entry() as HTMLButtonElement);
      const source = detail.querySelector<HTMLElement>(".computer-ssh-upgrade__source summary");
      if (!source) throw new Error("no download source fold");
      press(source);
      const mirror = detail.querySelector<HTMLInputElement>('[name="ssh_upgrade_release_base"]');
      if (!mirror) throw new Error("no download source field");
      flush(() =>
        fireEvent.input(mirror, { target: { value: " https://mirror.example.com/neha " } }),
      );
      press(within(detail).getByRole("button", { name: "Start upgrade" }));
      await vi.advanceTimersByTimeAsync(0);
      flush();
      expect(onStartSshUpgrade).toHaveBeenCalledWith("s1", "https://mirror.example.com/neha");
      expect(onSshUpgradeStatus).toHaveBeenCalledWith("s1", "job-1");
      const step = (name: string) =>
        detail.querySelector<HTMLElement>(`.computer-ssh-upgrade__step[data-step="${name}"]`);
      expect(step("probe")?.className).toContain("is-done");
      expect(step("download")?.className).toContain("is-current");
      expect(step("install")?.className).toContain("is-pending");
      expect(step("download")?.getAttribute("aria-current")).toBe("step");
      expect(detail.querySelector(".computer-ssh-upgrade .spinner")).toBeTruthy();
      expect(entry()).toBeNull();

      // The next poll finds the job finished: the new Local Computer opens and
      // the old SSH Computer stays in the list.
      await vi.advanceTimersByTimeAsync(900);
      flush();
      await vi.advanceTimersByTimeAsync(0);
      flush();
      expect(
        view.container.querySelector('.computers-detail[data-computer="local-1"]'),
      ).toBeTruthy();
      // The new Local Computer carries the same name as the SSH record that
      // stays listed, so its row name is disambiguated by the id suffix.
      expect(view.container.querySelector(".computers-detail__name")?.textContent).toContain(
        "Build",
      );
      expect(onNote).toHaveBeenCalledWith("settings.computers.ssh.upgrade.done");
      expect(computers().some((known) => known.id === "s1")).toBe(true);
    } finally {
      vi.useRealTimers();
    }
  });

  it("shows a failed upgrade's error and manual command and keeps the SSH Computer", async () => {
    vi.useFakeTimers();
    try {
      const writeText = vi.fn().mockResolvedValue(undefined);
      Object.defineProperty(navigator, "clipboard", {
        configurable: true,
        value: { writeText },
      });
      const onStartSshUpgrade = vi.fn(async () => "job-1");
      const failed: SshUpgradeJob = {
        state: "failed",
        step: "download",
        completed: ["probe"],
        error: "The download checksum did not match.",
        manual_command: "curl -fsSL https://mirror.example.com/neha | sh",
      };
      const onSshUpgradeStatus = vi.fn(async () => failed);
      const onNote = vi.fn();
      const view = renderSection({
        computers: [sshComputer({ id: "s1", name: "Build" })],
        onNote,
        onStartSshUpgrade,
        onSshUpgradeStatus,
      });
      const detail = openDetail(view, "Build");
      press(within(detail).getByRole("button", { name: "Upgrade to Local Computer" }));
      press(within(detail).getByRole("button", { name: "Start upgrade" }));
      await vi.advanceTimersByTimeAsync(0);
      flush();

      expect(onStartSshUpgrade).toHaveBeenCalledWith("s1");
      expect(detail.textContent).toContain("The download checksum did not match.");
      expect(
        detail.querySelector(".computer-ssh-upgrade__step[data-step='download']")?.className,
      ).toContain("is-failed");
      const manual = detail.querySelector(".command-snippet__code");
      expect(manual?.textContent).toBe("curl -fsSL https://mirror.example.com/neha | sh");
      press(within(detail).getByRole("button", { name: "Copy command" }));
      await vi.advanceTimersByTimeAsync(0);
      expect(writeText).toHaveBeenCalledWith("curl -fsSL https://mirror.example.com/neha | sh");
      // The SSH Computer stays open and unchanged, and the upgrade can be
      // tried again.
      expect(view.container.querySelector('.computers-detail[data-computer="s1"]')).toBeTruthy();
      expect(view.container.querySelector(".computers-detail__name")?.textContent).toBe("Build");
      expect(within(detail).getByRole("button", { name: "Try again" })).toBeTruthy();
      expect(onNote).not.toHaveBeenCalledWith("settings.computers.ssh.upgrade.done");
    } finally {
      vi.useRealTimers();
    }
  });
});
