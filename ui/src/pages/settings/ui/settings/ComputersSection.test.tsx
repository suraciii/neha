import { cleanup, fireEvent, render, waitFor, within } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { describe, expect, it, vi } from "vitest";
import type { Computer, ComputerMcpServerConfig } from "@/shared/api";
import { api } from "@/shared/http";
import { requestComputerAdd, requestComputerDetail } from "../../model/route";
import ComputersSection from "./ComputersSection";
import {
  beginRename,
  bot,
  capability,
  client,
  defaults,
  deferred,
  deploymentWith,
  desktopBridge,
  destructiveCases,
  expandBot,
  MAC_SAFARI,
  makeComputer,
  menuItem,
  openAdd,
  openAdvanced,
  openDetail,
  openHostedAdd,
  openPairAdd,
  type Props,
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

describe("ComputersSection confirmations", () => {
  it.each(destructiveCases)(
    "$name asks for inline confirmation before writing",
    async (testCase) => {
      const command = vi.fn(async () => true);
      const onNote = vi.fn();
      const view = renderSection({
        computers: testCase.computers ?? [],
        onNote,
        [testCase.command]: command,
      });
      const triggerName = `${testCase.trigger} Work`;
      openDetail(view, "Work");
      if (testCase.via === "menu") rowMenu(view, "Work");
      const trigger =
        testCase.via === "menu"
          ? menuItem(view, triggerName)
          : view.getByRole<HTMLButtonElement>("button", { name: triggerName });
      expect(trigger.textContent?.trim()).toBe(testCase.trigger);

      press(trigger);
      expect(command).not.toHaveBeenCalled();
      const cancel = view.getByRole("button", { name: "Cancel" });
      await waitFor(() => expect(document.activeElement).toBe(cancel));
      expect(view.getByText(testCase.hint)).toBeTruthy();

      press(cancel);
      await waitFor(() =>
        expect(document.activeElement).toBe(
          testCase.via === "menu"
            ? view.container.querySelector('[aria-haspopup="menu"]')
            : view.getByRole("button", { name: triggerName }),
        ),
      );
      expect(command).not.toHaveBeenCalled();

      if (testCase.via === "menu") rowMenu(view, "Work");
      press(
        testCase.via === "menu"
          ? menuItem(view, triggerName)
          : view.getByRole("button", { name: triggerName }),
      );
      press(view.getByRole("button", { name: testCase.confirm }));
      await waitFor(() => expect(command).toHaveBeenCalledWith("c1"));
      if (testCase.done) {
        await waitFor(() => expect(onNote).toHaveBeenCalledWith(testCase.done));
      }
      await waitFor(() =>
        expect(document.activeElement).toBe(
          testCase.via === "menu"
            ? view.container.querySelector('[aria-haspopup="menu"]')
            : view.getByRole("button", { name: triggerName }),
        ),
      );
    },
  );

  it("offers Wake alone for an asleep Desktop and Stop only for awake or starting Desktops", () => {
    const view = renderSection({
      computers: [
        makeComputer({ id: "awake", name: "Awake", online: true }),
        makeComputer({ id: "starting", name: "Starting", online: false, starting: true }),
        makeComputer({ id: "asleep", name: "Asleep", online: true, asleep: true }),
        makeComputer({ id: "offline", name: "Offline", online: false }),
      ],
    });
    const rows = view.container.querySelectorAll<HTMLElement>(".computers-row");
    expect(rows).toHaveLength(4);

    for (const [index, name, expected] of [
      [0, "Awake", "Stop Awake"],
      [1, "Starting", "Stop Starting"],
      [2, "Asleep", "Wake Asleep"],
      [3, "Offline", null],
    ] as const) {
      expect(rows[index]).toBeTruthy();
      rowMenu(view, name);
      const menu = document.querySelector<HTMLElement>(".action-menu");
      if (!menu) throw new Error(`no actions menu for ${name}`);
      if (expected) expect(within(menu).getByRole("menuitem", { name: expected })).toBeTruthy();
      else expect(within(menu).queryByRole("menuitem", { name: /Wake|Stop/ })).toBeNull();
    }
  });

  it("shows a restoring Workspace as a wait, neither asleep nor offline", () => {
    const view = renderSection({
      computers: [
        makeComputer({
          id: "restoring",
          name: "Restoring",
          online: false,
          asleep: true,
          starting: false,
          restoring: true,
        }),
      ],
      computersCapability: { ...capability, compute_supported: true },
    });
    const row = view.container.querySelector<HTMLElement>(".computers-row");
    if (!row) throw new Error("no restoring Computer row");
    expect(row.textContent).toContain("Restoring working directory");
    expect(row.querySelector(".computer-state")?.className).toContain("is-wait");
    expect(row.textContent).not.toContain("Asleep");

    rowMenu(view, "Restoring");
    const menu = document.querySelector<HTMLElement>(".action-menu");
    if (!menu) throw new Error("no actions menu for Restoring");
    expect(within(menu).queryByRole("menuitem", { name: "Wake Restoring" })).toBeNull();
    expect(within(menu).getByRole("menuitem", { name: "Stop Restoring" })).toBeTruthy();
  });

  it("shows a queued Hosted Computer as waiting in line", () => {
    const view = renderSection({
      computers: [
        makeComputer({
          id: "queued",
          name: "Queued",
          online: false,
          asleep: false,
          starting: true,
          queued: true,
        }),
      ],
      computersCapability: { ...capability, compute_supported: true },
    });
    const row = view.container.querySelector<HTMLElement>(".computers-row");
    if (!row) throw new Error("no queued Computer row");
    expect(row.textContent).toContain("Queued");
    expect(row.querySelector(".computer-state")?.className).toContain("is-wait");
    expect(row.textContent).not.toContain("Asleep");
    expect(row.textContent).not.toContain("Setting up");
  });

  it("shows the Default Computer first and offers only Wake and Stop in a worker-backed Space", () => {
    const awakeSince = new Date(Date.now() - 14 * 60_000).toISOString();
    const view = renderSection({
      computers: [
        makeComputer({ id: "c1", name: "Work" }),
        makeComputer({
          id: "space",
          name: "Space Computer",
          space: true,
          working_dir: "/workspace/default",
          awake_since: awakeSince,
        }),
      ],
      computersCapability: {
        ...capability,
        hosted_computers: false,
        compute_supported: true,
        compute_rate_micro_usd_per_hour: 60_000,
      },
    });
    const rows = [...view.container.querySelectorAll<HTMLElement>(".computers-row")];
    expect(rows).toHaveLength(2);
    expect(rows[0]?.textContent).toContain("Default Computer");
    expect(rows[0]?.textContent).toContain("Default");
    expect(rows[0]?.textContent).toContain("Awake · 14m");
    const detail = openDetail(view, "Default Computer");
    expect(detail.textContent).toContain("Hosted Compute: $0.06/hr");

    rowMenu(view, "Default Computer");
    const menu = document.querySelector<HTMLElement>(".action-menu");
    if (!menu) throw new Error("no Default Computer actions menu");
    expect(
      within(menu)
        .getAllByRole("menuitem")
        .map((item) => item.textContent?.trim()),
    ).toEqual(["Stop"]);
  });

  it("keeps the Default Computer hidden in a Space without a worker", () => {
    const view = renderSection({
      computers: [
        makeComputer({ id: "space", name: "Space Computer", space: true }),
        makeComputer({ id: "c1", name: "Work" }),
      ],
      computersCapability: { ...capability, hosted_computers: false, compute_supported: false },
    });
    const rows = [...view.container.querySelectorAll<HTMLElement>(".computers-row")];
    expect(rows).toHaveLength(1);
    expect(rows[0]?.textContent).toContain("Work");
    expect(rows[0]?.querySelector(".computers-row__name")?.textContent).toBe("Work");
  });

  it("shows each Computer's kind and sharing state on its list row", () => {
    const view = renderSection({
      computers: [
        makeComputer({
          id: "hosted",
          kind: "hosted",
          name: "Space Computer",
          space: true,
          sharing: "shared",
        }),
        makeComputer({ id: "local", kind: "local", name: "Laptop", sharing: "exclusive" }),
        sshComputer({ id: "ssh", name: "Build", sharing: "shared" }),
      ],
    });
    const meta = (id: string) =>
      view.container.querySelector<HTMLElement>(
        `.computers-row[data-computer="${id}"] .computers-row__meta`,
      )?.textContent;
    expect(meta("hosted")).toBe("Hosted Computer · My Bots share it");
    expect(meta("local")).toBe("Local Computer · One Bot only");
    expect(meta("ssh")).toBe("SSH Computer · My Bots share it");
  });

  it("keeps a Local default Computer listed but not removable", () => {
    Object.defineProperty(window, "nehaDesktop", {
      configurable: true,
      value: desktopBridge({ isLocalSpace: true }),
    });
    const view = renderSection({
      computers: [
        makeComputer({ id: "space-hosted", name: "Space Computer", space: true }),
        makeComputer({
          id: "space-local",
          kind: "local",
          space: true,
          name: "This computer",
          online: false,
        }),
        makeComputer({ id: "c1", name: "Work" }),
      ],
      computersCapability: { ...capability, hosted_computers: false, compute_supported: false },
    });
    const rows = [...view.container.querySelectorAll<HTMLElement>(".computers-row")];
    expect(rows).toHaveLength(2);
    expect(rows[0]?.querySelector(".computers-row__name")?.textContent).toBe("Default Computer");
    expect(rows[0]?.textContent).toContain("Offline");
    expect(rows[1]?.querySelector(".computers-row__name")?.textContent).toBe("Work");

    // This machine is the Local Space's execution environment: it has no
    // Remove action, unlike a Local Computer the owner added.
    openDetail(view, "Default Computer");
    expect(view.queryByRole("button", { name: /Remove from/ })).toBeNull();
  });

  it("lists this computer before its daemon pairs", () => {
    Object.defineProperty(window, "nehaDesktop", {
      configurable: true,
      value: desktopBridge({ isLocalSpace: true }),
    });
    const machine = {
      ...makeComputer({
        id: "space-local",
        kind: "local",
        space: true,
        name: "This computer",
        online: false,
      }),
      paired: false,
    } as Computer;
    const view = renderSection({ computers: [machine] });
    const row = view.container.querySelector<HTMLElement>(".computers-row");
    expect(row?.textContent).toContain("This computer");
    expect(row?.textContent).toContain("Offline");
    openDetail(view, "Default Computer");
    expect(view.queryByRole("button", { name: /Remove from/ })).toBeNull();
  });

  it("lists an unpaired Local Space machine in a standalone browser tab", () => {
    const machine = {
      ...makeComputer({
        id: "space-local",
        kind: "local",
        space: true,
        name: "This computer",
        online: false,
      }),
      paired: false,
    } as Computer;
    const view = renderSection({ computers: [machine], isLocalDeployment: true });
    const row = view.container.querySelector<HTMLElement>(".computers-row");
    expect(row?.textContent).toContain("Default Computer");
    expect(row?.textContent).toContain("Offline");
  });

  it("keeps a Local screen capability out of Desktop state and open controls", () => {
    const onOpenDesktop = vi.fn();
    const view = renderSection({
      localAppControlEnabled: true,
      computers: [
        makeComputer({
          id: "local",
          name: "Local",
          kind: "local",
          screen: true,
          app_control: true,
          asleep: true,
          online: true,
          permissions: [
            { kind: "accessibility", state: "unknown" },
            { kind: "screen_recording", state: "denied" },
          ],
        }),
      ],
      bots: [{ ...bot, computer: "local" }],
      onOpenDesktop,
    });
    const row = openDetail(view, "Local");
    expect(row?.textContent).toContain("Online");
    expect(row?.textContent).not.toContain("Asleep");
    expect(row?.textContent).toContain("Some permissions denied");
    // The platform permissions stay behind the disclosure; the summary names
    // the state without pretending it decided file access.
    press(within(row as HTMLElement).getByRole("button", { name: /Device permissions/ }));
    expect(row?.textContent).toContain("Accessibility · Unknown");
    expect(row?.textContent).toContain("Screen Recording · Denied");
    expect(row?.textContent).toContain("App control · Available · Owner only");
    expect(
      within(row as HTMLElement).queryByRole("button", { name: "Open Hosted Computer Scout" }),
    ).toBeNull();
    expect(within(row as HTMLElement).queryByRole("button", { name: "Wake Local" })).toBeNull();
    expect(within(row as HTMLElement).queryByRole("button", { name: "Stop Local" })).toBeNull();
    expect(onOpenDesktop).not.toHaveBeenCalled();
  });

  it("requests permission guidance for a denied Local Computer permission", async () => {
    vi.spyOn(window.navigator, "platform", "get").mockReturnValue("Win32");
    const onRequestPermission = vi.fn(async () => "opened the permission guide");
    const view = renderSection({
      computers: [
        makeComputer({
          id: "local",
          name: "Local",
          kind: "local",
          screen: false,
          online: true,
          path_style: "windows",
          permissions: [
            { kind: "accessibility", state: "denied" },
            { kind: "screen_recording", state: "denied" },
            { kind: "atspi", state: "denied" },
          ],
        }),
      ],
      onRequestPermission,
    });
    const row = openDetail(view, "Local");
    press(within(row as HTMLElement).getByRole("button", { name: /Device permissions/ }));
    expect(row.textContent).toContain(
      "If permissions stay denied, sign in and keep the desktop active",
    );
    const requestButtons = within(row as HTMLElement).getAllByRole("button", {
      name: "Request permission",
    });
    expect(requestButtons).toHaveLength(2);
    fireEvent.click(requestButtons[0] as HTMLButtonElement);
    await waitFor(() =>
      expect(onRequestPermission).toHaveBeenCalledWith(
        expect.objectContaining({ id: "local" }),
        "accessibility",
        false,
      ),
    );
    await waitFor(() => expect(row.textContent).toContain("opened the permission guide"));
    const settingsButtons = within(row as HTMLElement).getAllByRole("button", {
      name: "Open settings",
    });
    expect(settingsButtons).toHaveLength(2);
    fireEvent.click(settingsButtons[1] as HTMLButtonElement);
    await waitFor(() =>
      expect(onRequestPermission).toHaveBeenCalledWith(
        expect.objectContaining({ id: "local" }),
        "screen_recording",
        true,
      ),
    );
  });

  it("shows the Windows permission hint from the target Computer's OS, not the viewer's", () => {
    const base = {
      id: "local",
      name: "Local",
      kind: "local" as const,
      screen: false,
      online: true,
      sandboxed: false,
      permissions: [{ kind: "accessibility", state: "denied" }],
    };
    const onRequestPermission = vi.fn(async () => "");
    const platform = vi.spyOn(window.navigator, "platform", "get").mockReturnValue("Win32");
    const agent = vi
      .spyOn(window.navigator, "userAgent", "get")
      .mockReturnValue("Mozilla/5.0 (Windows NT 10.0)");
    const openPermissions = (computer: Computer) => {
      const view = renderSection({ computers: [computer], onRequestPermission });
      const row = openDetail(view, "Local");
      press(within(row).getByRole("button", { name: /Device permissions/ }));
      return { view, row };
    };

    // A Windows browser inspecting a macOS/Linux Computer must not see the Windows hint.
    let rendered = openPermissions(makeComputer({ ...base, path_style: "posix" }));
    expect(rendered.row.textContent).not.toContain("If permissions stay denied");
    cleanup();

    // A macOS browser inspecting a Windows Computer still sees the Windows hint.
    platform.mockReturnValue("MacIntel");
    agent.mockReturnValue("Mozilla/5.0 (Macintosh)");
    rendered = openPermissions(makeComputer({ ...base, path_style: "windows" }));
    expect(rendered.row.textContent).toContain("If permissions stay denied");
    cleanup();

    // Older servers omitting path_style fall back to the viewer's platform.
    rendered = openPermissions(makeComputer({ ...base, path_style: undefined }));
    expect(rendered.row.textContent).not.toContain("If permissions stay denied");
    cleanup();

    Object.defineProperty(window, "nehaDesktop", {
      configurable: true,
      value: { platform: "win32" },
    });
    rendered = openPermissions(makeComputer({ ...base, path_style: undefined }));
    expect(rendered.row.textContent).toContain("If permissions stay denied");
  });

  it("names a restart, not a reconnect, after opening permission settings or the guide", async () => {
    Object.defineProperty(window, "nehaDesktop", {
      configurable: true,
      value: { platform: "win32" },
    });
    const onRequestPermission = vi.fn(async () => "");
    const view = renderSection({
      computers: [
        makeComputer({
          id: "local",
          name: "Local",
          kind: "local",
          screen: false,
          online: true,
          permissions: [
            { kind: "accessibility", state: "denied" },
            { kind: "screen_recording", state: "denied" },
          ],
        }),
      ],
      onRequestPermission,
    });
    const row = openDetail(view, "Local");
    press(within(row).getByRole("button", { name: /Device permissions/ }));
    fireEvent.click(
      within(row).getAllByRole("button", { name: "Request permission" })[0] as HTMLButtonElement,
    );
    await waitFor(() =>
      expect(row.textContent).toContain(
        "Permission guide opened. Grant access in System Settings; if it does not take effect right away, restart Neha.",
      ),
    );
    fireEvent.click(
      within(row).getAllByRole("button", { name: "Open settings" })[0] as HTMLButtonElement,
    );
    await waitFor(() =>
      expect(row.textContent).toContain(
        "Permission settings opened. If access does not take effect right away, restart Neha.",
      ),
    );
    expect(row.textContent).not.toContain("reconnect");
  });

  it("does not show app control for a Hosted Computer", () => {
    const view = renderSection({
      localAppControlEnabled: true,
      computers: [makeComputer({ app_control: true })],
    });
    expect(openDetail(view, "Work").textContent).not.toContain("App control");
  });

  it("hides Local app control status until the local_app_control experimental feature is enabled", () => {
    const view = renderSection({
      localAppControlEnabled: false,
      computers: [
        makeComputer({
          id: "local",
          name: "Local",
          kind: "local",
          app_control: true,
          online: true,
          permissions: [{ kind: "accessibility", state: "granted" }],
        }),
      ],
    });
    const row = openDetail(view, "Local");
    press(within(row as HTMLElement).getByRole("button", { name: /Device permissions/ }));
    expect(row?.textContent).toContain("Accessibility · Granted");
    expect(row?.textContent).not.toContain("App control");
  });

  it("shows a Computer's local MCP servers with state, tool count, and owner controls", () => {
    const view = renderSection({
      computers: [
        makeComputer({
          name: "Studio",
          mcp_servers: [
            { name: "chrome-devtools", state: "running", tool_count: 3 },
            { name: "notes", state: "idle" },
            { name: "broken", state: "failed", tool_count: 0 },
          ],
        }),
      ],
    });
    const detail = openDetail(view, "Studio");
    const section = detail.querySelector<HTMLElement>(".computer-mcp");
    expect(section?.textContent).toContain("Computer MCP servers");
    expect(section?.textContent).not.toContain("Read-only");
    expect(section?.textContent).toContain("never receive a Space Vault credential");
    expect(section?.textContent).toContain("Changes apply right away");
    const rows = [...detail.querySelectorAll<HTMLElement>(".computer-mcp__row")];
    expect(rows.map((row) => row.textContent)).toEqual([
      expect.stringContaining("chrome-devtools"),
      expect.stringContaining("notes"),
      expect.stringContaining("broken"),
    ]);
    expect(rows[0]?.textContent).toContain("Running");
    expect(rows[0]?.textContent).toContain("3 tools");
    expect(rows[1]?.textContent).toContain("Idle");
    expect(rows[1]?.textContent).toContain("Tool count unavailable");
    expect(rows[2]?.textContent).toContain("Failed");
    expect(rows[2]?.textContent).toContain("0 tools");
    // The owner edits and removes servers here, and adds another one.
    expect(section).toBeTruthy();
    if (!section) throw new Error("no MCP section");
    expect(within(section).getByRole("button", { name: "Edit chrome-devtools" })).toBeTruthy();
    expect(within(section).getByRole("button", { name: "Remove notes" })).toBeTruthy();
    expect(within(section).getByRole("button", { name: "Add server" })).toBeTruthy();
    // The Advanced fold stays for the working directory, but the promoted
    // MCP table is never rendered a second time inside it.
    openAdvanced(detail);
    expect(detail.querySelector(".computer-advanced .computer-mcp")).toBeNull();
    expect(detail.querySelector('input[name="computer_workspace"]')).toBeNull();
    expect(detail.textContent).toContain("/workspace/work");
  });

  it("distinguishes an unknown MCP list from one known to be empty", () => {
    const unknown = renderSection({ computers: [makeComputer()] });
    const unknownDetail = openDetail(unknown, "Work");
    expect(unknownDetail.querySelector(".computer-mcp")).toBeNull();
    openAdvanced(unknownDetail);
    expect(unknownDetail.querySelector(".computer-mcp__unknown")?.textContent).toContain(
      "Not reported",
    );
    expect(unknownDetail.querySelector(".computer-mcp__empty")).toBeNull();
    cleanup();
    const view = renderSection({ computers: [makeComputer({ mcp_servers: [] })] });
    const detail = openDetail(view, "Work");
    expect(detail.querySelector(".computer-mcp")).toBeNull();
    openAdvanced(detail);
    expect(detail.querySelector(".computer-mcp__empty")?.textContent).toContain(
      "No Computer MCP servers are configured on this Computer.",
    );
    expect(detail.querySelector(".computer-mcp__unknown")).toBeNull();
    expect(detail.querySelector(".computer-mcp__row")).toBeNull();
    // An SSH Computer runs no local daemon, so it shows no MCP section.
    cleanup();
    const ssh = renderSection({ computers: [sshComputer()] });
    const sshDetail = openDetail(ssh, "Build");
    expect(sshDetail.querySelector(".computer-mcp")).toBeNull();
    // An SSH Computer keeps its remote directory and access behind Advanced.
    openAdvanced(sshDetail);
    expect(sshDetail.textContent).toContain("/srv/app");
    expect(sshDetail.textContent).toContain("Read-write");
  });

  it("shows why an unusable MCP configuration was refused without internal paths", () => {
    const view = renderSection({
      computers: [
        makeComputer({
          mcp_servers: [],
          mcp_error:
            "mcp.json must be private to its owner (run `chmod 600 /home/ada/.neha/mcp.json`)",
        }),
      ],
    });
    const detail = openDetail(view, "Work");
    const error = detail.querySelector(".computer-mcp__error");
    expect(error?.getAttribute("role")).toBe("alert");
    expect(error?.textContent).toBe(
      "The Computer's MCP configuration was refused: the MCP configuration must be private to its owner",
    );
    expect(detail.textContent).not.toContain("mcp.json");
    expect(detail.textContent).not.toContain("/home/ada");
    expect(detail.textContent).not.toContain("chmod");
    expect(
      detail.querySelector(".computer-mcp__empty"),
      "an error hides the misleading 'no servers configured' message",
    ).toBeNull();
    openAdvanced(detail);
    expect(detail.querySelector(".computer-advanced .computer-mcp")).toBeNull();
    expect(within(detail).getByRole("button", { name: "Edit configuration" })).toBeTruthy();
  });

  it("adds a local MCP server from the detail page and shows the new list at once", async () => {
    const [computers, setComputers] = createSignal([
      makeComputer({ kind: "local", name: "Studio", mcp_servers: [] }),
    ]);
    const onGetMcpConfig = vi.fn(async () => ({ servers: [] }));
    const onSetMcpConfig = vi.fn(async (computer: Computer, servers: ComputerMcpServerConfig[]) => {
      setComputers((current) =>
        current.map((known) =>
          known.id === computer.id
            ? {
                ...known,
                mcp_servers: servers.map((server) => ({
                  name: server.name,
                  state: "idle" as const,
                })),
              }
            : known,
        ),
      );
      return { servers };
    });
    const props = defaults({ onGetMcpConfig, onSetMcpConfig });
    const view = render(() => <ComputersSection {...props} computers={computers()} />);
    const detail = openDetail(view, "Studio");
    expect(detail.querySelector(".computer-mcp")).toBeNull();
    openAdvanced(detail);
    fireEvent.click(within(detail).getByRole("button", { name: "Add server" }));
    await waitFor(() => expect(detail.querySelector('input[name="mcp_server_name"]')).toBeTruthy());
    const name = detail.querySelector<HTMLInputElement>('input[name="mcp_server_name"]');
    const command = detail.querySelector<HTMLInputElement>('input[name="mcp_server_command"]');
    const args = detail.querySelector<HTMLTextAreaElement>('textarea[name="mcp_server_args"]');
    if (!name || !command || !args) throw new Error("no MCP server form fields");
    flush(() => fireEvent.input(name, { target: { value: "tools" } }));
    flush(() => fireEvent.input(command, { target: { value: "node" } }));
    flush(() => fireEvent.input(args, { target: { value: "server.js" } }));
    fireEvent.click(within(detail).getByRole("button", { name: "Save" }));
    await waitFor(() =>
      expect(onSetMcpConfig).toHaveBeenCalledWith(expect.objectContaining({ id: "c1" }), [
        { name: "tools", command: "node", args: ["server.js"] },
      ]),
    );
    await waitFor(() => expect(detail.querySelector(".computer-mcp")).toBeTruthy());
    expect(detail.querySelector(".computer-mcp__row")?.textContent).toContain("tools");
    expect(detail.querySelector(".computer-mcp__empty")).toBeNull();
    // Promoting the newly configured table to the first screen keeps the saved
    // confirmation and returns focus to Add server.
    expect(detail.querySelector(".computer-mcp__status")?.textContent).toContain("Saved");
    await waitFor(() =>
      expect(document.activeElement).toBe(
        within(detail).getByRole("button", { name: "Add server" }),
      ),
    );
  });

  it("keeps the working directory editable across empty -> configured -> refused MCP states", async () => {
    const studio = () => makeComputer({ id: "c1", kind: "local", name: "Studio", mcp_servers: [] });
    const [computers, setComputers] = createSignal<Computer[]>([studio()]);
    const props = defaults();
    const view = render(() => <ComputersSection {...props} computers={computers()} />);
    const detail = openDetail(view, "Studio");
    openAdvanced(detail);
    press(within(detail).getByRole("button", { name: "Change" }));
    const input = detail.querySelector<HTMLInputElement>('input[name="computer_workspace"]');
    if (!input) throw new Error("no working directory field");
    expect(detail.querySelector(".computer-working-dir__edit label")?.textContent).toBe(
      "Working directory",
    );
    flush(() => fireEvent.input(input, { target: { value: "/projects/new" } }));

    // The daemon reports its first server while the folder is being edited.
    // The MCP table earns the first screen, yet the same editor keeps the
    // reader's draft instead of being unmounted by the move.
    flush(() =>
      setComputers([
        makeComputer({
          id: "c1",
          kind: "local",
          name: "Studio",
          mcp_servers: [{ name: "alpha", state: "running", tool_count: 1 }],
        }),
      ]),
    );
    expect(detail.querySelector(".computer-mcp")?.textContent).toContain("alpha");
    expect(detail.querySelector('input[name="computer_workspace"]')).toBe(input);
    expect(input.value).toBe("/projects/new");
    // The promoted table is never rendered a second time inside the fold.
    expect(detail.querySelectorAll(".computer-mcp")).toHaveLength(1);

    // Next, the daemon rejects its MCP config while the workspace draft is
    // still open: the error replaces the list on the first screen without
    // unmounting the working directory input.
    flush(() =>
      setComputers([
        makeComputer({
          id: "c1",
          kind: "local",
          name: "Studio",
          mcp_servers: [],
          mcp_error: "duplicate server name",
        }),
      ]),
    );
    expect(detail.querySelector(".computer-mcp__error")?.textContent).toContain(
      "duplicate server name",
    );
    expect(detail.querySelector('input[name="computer_workspace"]')).toBe(input);
    expect(input.value).toBe("/projects/new");
    expect(detail.querySelectorAll(".computer-mcp")).toHaveLength(1);
  });

  it("ignores a late execution-policy response after switching to another Computer", async () => {
    let finishPolicy!: (saved: boolean) => void;
    const onSetExecutionPolicy = vi.fn(
      () =>
        new Promise<boolean>((resolve) => {
          finishPolicy = resolve;
        }),
    );
    const onNote = vi.fn();
    const view = renderSection({
      computers: [
        makeComputer({ id: "c1", kind: "local", name: "Studio", execution_policy: "ask_first" }),
        makeComputer({ id: "c2", kind: "local", name: "Laptop", execution_policy: "ask_first" }),
      ],
      onSetExecutionPolicy,
      onNote,
    });
    const studio = openDetail(view, "Studio");
    const policySummary = studio.querySelector<HTMLElement>(".computer-policy > summary");
    if (!policySummary) throw new Error("no policy summary");
    flush(() => fireEvent.click(policySummary));
    const allow = studio.querySelector<HTMLInputElement>('input[value="allow"]');
    if (!allow) throw new Error("no allow radio");
    flush(() => fireEvent.click(allow));
    expect(onSetExecutionPolicy).toHaveBeenCalledTimes(1);

    // Leave Studio and open Laptop before Studio's write settles.
    press(within(studio).getByRole("button", { name: "Back to Computers" }));
    openDetail(view, "Laptop");
    onNote.mockClear();

    finishPolicy(true);
    await Promise.resolve();
    await Promise.resolve();
    expect(onNote).not.toHaveBeenCalled();
  });

  it("opens the Computer a navigation request names", async () => {
    requestComputerDetail("p9");
    const view = renderSection({
      computers: [
        makeComputer({ id: "c1", name: "Work" }),
        makeComputer({ id: "p9", kind: "local", name: "Laptop" }),
      ],
    });
    await waitFor(() =>
      expect(view.container.querySelector('.computers-detail[data-computer="p9"]')).toBeTruthy(),
    );
    expect(view.container.querySelector(".computers-detail__name")?.textContent).toBe("Laptop");
  });

  it("lists a Bot's read & write and read-only paths on a Local Computer", () => {
    const view = renderSection({
      computers: [makeComputer({ id: "local", name: "Local", kind: "local", screen: false })],
      bots: [
        {
          ...bot,
          computer: "local",
          grants: ["/data/project"],
          read_grants: ["/data/reference"],
        },
      ],
    });
    const row = openDetail(view, "Local");
    expandBot(view, "Scout");
    expect(row?.textContent).toContain("Read & write: /data/project");
    expect(row?.textContent).toContain("Read-only: /data/reference");
  });

  it("keeps Stop unavailable for owner Computers in an always-on Space", () => {
    const view = renderSection({
      computers: [makeComputer()],
      computersCapability: { ...capability, always_on: true },
    });

    expect(view.queryByRole("button", { name: "Stop Work" })).toBeNull();
    expect(view.queryByRole("button", { name: "Stop Work?" })).toBeNull();
    expect(view.getByText("This Space keeps Hosted Computers awake; Stop is off.")).toBeTruthy();
  });

  it("keeps Space quotas and managed inventory out of Personal Computers", () => {
    const view = renderSection({ computers: [makeComputer()] });

    expect(view.queryByText("Hosted Computer quotas")).toBeNull();
    expect(view.queryByRole("button", { name: "Change quotas" })).toBeNull();
    expect(view.queryByText("Managed Computers")).toBeNull();
    expect(view.queryByRole("spinbutton", { name: "Per User" })).toBeNull();
    expect(view.queryByRole("spinbutton", { name: "Per Space" })).toBeNull();
  });

  it("shows only the per-User usage in the personal create form", () => {
    const state = createComputersSectionState();
    state.setComputerName("New");
    const view = renderSection({
      state,
      computersCapability: { ...capability, used: 1, limit: 3, space_used: 4, space_limit: 5 },
    });
    openHostedAdd(view);

    expect(view.getByText("1 of 3 Hosted Computers used")).toBeTruthy();
    expect(view.queryByText(/4 of 5/)).toBeNull();
    expect(view.queryByText("This Space has reached its Hosted Computer limit.")).toBeNull();
    expect(
      view.getByRole("button", { name: "Create Hosted Computer" }).hasAttribute("disabled"),
    ).toBe(false);
  });

  it("attributes a full personal quota to the User", () => {
    const state = createComputersSectionState();
    state.setComputerName("New");
    const view = renderSection({
      state,
      computersCapability: { ...capability, used: 3, limit: 3, space_used: 4, space_limit: 5 },
    });
    openHostedAdd(view);

    expect(view.getByText("3 of 3 Hosted Computers used")).toBeTruthy();
    expect(view.getByText("You have reached your Hosted Computer limit.")).toBeTruthy();
    expect(view.queryByText("This Space has reached its Hosted Computer limit.")).toBeNull();
    expect(
      view.getByRole("button", { name: "Create Hosted Computer" }).hasAttribute("disabled"),
    ).toBe(true);
  });

  it("attributes a full Space quota without showing Space usage", async () => {
    const state = createComputersSectionState();
    state.setComputerName("New");
    const onCreate = vi.fn(async () => true);
    const view = renderSection({
      state,
      onCreate,
      computersCapability: { ...capability, used: 1, limit: 3, space_used: 5, space_limit: 5 },
    });
    openHostedAdd(view);

    expect(view.getByText("1 of 3 Hosted Computers used")).toBeTruthy();
    expect(view.getByText("This Space has reached its Hosted Computer limit.")).toBeTruthy();
    expect(view.queryByText("You have reached your Hosted Computer limit.")).toBeNull();
    expect(view.queryByText(/5 of 5/)).toBeNull();
    expect(
      view.getByRole("button", { name: "Create Hosted Computer" }).hasAttribute("disabled"),
    ).toBe(true);
    const form = view.container.querySelector("form");
    if (!form) throw new Error("missing create Desktop form");
    fireEvent.submit(form);
    flush();
    expect(onCreate).not.toHaveBeenCalled();
  });

  it("keeps a failed reset armed and returns focus to Cancel", async () => {
    const onReset = vi.fn(async () => false);
    onReset.mockResolvedValueOnce(false).mockResolvedValueOnce(true);
    const onNote = vi.fn();
    const view = renderSection({ computers: [makeComputer()], onReset, onNote });
    rowMenu(view, "Work");
    const trigger = menuItem(view, "Reset working directory Work");

    press(trigger);
    press(view.getByRole("button", { name: "Reset Work?" }));
    await waitFor(() =>
      expect(document.activeElement).toBe(view.getByRole("button", { name: "Cancel" })),
    );
    expect(onReset).toHaveBeenCalledTimes(1);
    expect(onNote).not.toHaveBeenCalledWith("settings.computers.reset.done");
    expect(view.getByRole("button", { name: "Reset Work?" })).toBeTruthy();

    press(view.getByRole("button", { name: "Reset Work?" }));
    await waitFor(() => expect(onReset).toHaveBeenCalledTimes(2));
    await waitFor(() => expect(onNote).toHaveBeenCalledWith("settings.computers.reset.done"));
    await waitFor(() =>
      expect(document.activeElement).toBe(view.container.querySelector('[aria-haspopup="menu"]')),
    );
  });

  it("does not focus a Delete trigger whose row was removed", async () => {
    const [computers, setComputers] = createSignal([makeComputer()]);
    const onDelete = vi.fn(async () => {
      setComputers([]);
      return true;
    });
    const props = defaults({ onDelete });
    const view = render(() => <ComputersSection {...props} computers={computers()} />);
    openDetail(view, "Work");
    const trigger = view.getByRole<HTMLButtonElement>("button", { name: "Delete Work" });

    press(trigger);
    press(view.getByRole("button", { name: "Delete Work?" }));
    await waitFor(() => expect(view.container.querySelector(".computers-detail")).toBeNull());
    expect(onDelete).toHaveBeenCalledWith("c1");
    expect(trigger.isConnected).toBe(false);
    // Closing the menu returns focus to its trigger while it is still mounted;
    // the removed row never receives focus again once it is gone.
    expect(document.activeElement).not.toBe(trigger);
  });

  it("focuses the Rename field and returns focus on Cancel, Escape, and success", async () => {
    const onRename = vi.fn(async () => true);
    const view = renderSection({ computers: [makeComputer()], onRename });
    const menuTrigger = () =>
      view.container.querySelector<HTMLButtonElement>('[aria-haspopup="menu"]');

    beginRename(view, "Work");
    await waitFor(() =>
      expect(document.activeElement).toBe(view.container.querySelector('[name="computer_rename"]')),
    );
    press(view.getByRole("button", { name: "Cancel" }));
    await waitFor(() => expect(document.activeElement).toBe(menuTrigger()));

    beginRename(view, "Work");
    const escaped = view.container.querySelector('[name="computer_rename"]');
    if (!escaped) throw new Error("no Rename field");
    fireEvent.keyDown(escaped, { key: "Escape" });
    await waitFor(() => expect(document.activeElement).toBe(menuTrigger()));

    beginRename(view, "Work");
    const input = view.container.querySelector<HTMLInputElement>('[name="computer_rename"]');
    if (!input) throw new Error("no Rename field");
    flush(() => fireEvent.input(input, { target: { value: "Renamed" } }));
    press(view.getByRole("button", { name: "Save" }));
    await waitFor(() => expect(onRename).toHaveBeenCalledWith("c1", "Renamed"));
    await waitFor(() => expect(document.activeElement).toBe(menuTrigger()));
  });

  it.each(["Cancel", "Save"])(
    "keeps Escape inside the Rename editor after Tab reaches %s",
    (name) => {
      const view = renderSection({ computers: [makeComputer()] });
      beginRename(view, "Work");
      const control = view.getByRole("button", { name });
      control.focus();
      const parent = vi.fn();
      document.addEventListener("keydown", parent);

      expect(fireEvent.keyDown(control, { key: "Escape" })).toBe(false);
      document.removeEventListener("keydown", parent);
      flush();
      expect(parent).not.toHaveBeenCalled();
      expect(view.container.querySelector('[name="computer_rename"]')).toBeNull();
      rowMenu(view, "Work");
      expect(menuItem(view, "Rename Work")).toBeTruthy();
    },
  );

  it("blocks Escape without cancelling while a Rename save is pending", async () => {
    const pending = deferred<boolean>();
    const onRename = vi.fn(() => pending.promise);
    const view = renderSection({ computers: [makeComputer()], onRename });
    beginRename(view, "Work");
    const input = view.container.querySelector<HTMLInputElement>('[name="computer_rename"]');
    if (!input) throw new Error("no Rename field");
    flush(() => fireEvent.input(input, { target: { value: "Submitted" } }));
    press(view.getByRole("button", { name: "Save" }));
    const parent = vi.fn();
    document.addEventListener("keydown", parent);
    const outside = document.createElement("button");
    document.body.appendChild(outside);
    outside.focus();

    expect(fireEvent.keyDown(outside, { key: "Escape" })).toBe(false);
    document.removeEventListener("keydown", parent);
    expect(parent).not.toHaveBeenCalled();
    expect(input.isConnected).toBe(true);
    pending.resolve(false);
    await waitFor(() =>
      expect(view.getByRole("button", { name: "Save" }).hasAttribute("disabled")).toBe(false),
    );
    outside.remove();
  });

  it.each([true, false])(
    "keeps a newer Rename draft and outside focus after a slow save (%s)",
    async (saved) => {
      const pending = deferred<boolean>();
      const onRename = vi.fn(() => pending.promise);
      const view = renderSection({ computers: [makeComputer()], onRename });
      beginRename(view, "Work");
      const input = view.container.querySelector<HTMLInputElement>('[name="computer_rename"]');
      if (!input) throw new Error("no Rename field");
      flush(() => fireEvent.input(input, { target: { value: "Submitted" } }));
      press(view.getByRole("button", { name: "Save" }));
      flush(() => fireEvent.input(input, { target: { value: "Newer draft" } }));
      const outside = document.createElement("button");
      document.body.appendChild(outside);
      await waitFor(() => expect(document.activeElement).toBe(input));
      outside.focus();
      expect(document.activeElement).toBe(outside);

      pending.resolve(saved);
      await waitFor(() =>
        expect(view.getByRole("button", { name: "Save" }).hasAttribute("disabled")).toBe(false),
      );
      expect(onRename).toHaveBeenCalledWith("c1", "Submitted");
      expect(input.value).toBe("Newer draft");
      expect(input.isConnected).toBe(true);
      expect(document.activeElement).toBe(outside);
      outside.remove();
    },
  );

  it("keeps a refused Rename draft and returns focus to its field", async () => {
    const onRename = vi.fn(async () => false);
    const view = renderSection({ computers: [makeComputer()], onRename });
    beginRename(view, "Work");
    const input = view.container.querySelector<HTMLInputElement>('[name="computer_rename"]');
    if (!input) throw new Error("no Rename field");
    flush(() => fireEvent.input(input, { target: { value: "Draft" } }));
    press(view.getByRole("button", { name: "Save" }));

    await waitFor(() => expect(onRename).toHaveBeenCalledWith("c1", "Draft"));
    await waitFor(() => expect(document.activeElement).toBe(input));
    expect((input as HTMLInputElement).value).toBe("Draft");
  });

  it("keeps the last rows beside a read error and retries the read", async () => {
    const onRefresh = vi.fn(async () => {});
    const view = renderSection({
      computers: [makeComputer()],
      status: "error",
      onRefresh,
    });

    expect(view.getByText("This could not be read.")).toBeTruthy();
    expect(view.getByText("Work")).toBeTruthy();
    press(view.getByRole("button", { name: "Try again" }));
    await waitFor(() => expect(onRefresh).toHaveBeenCalledTimes(1));
  });

  it.each([
    { status: "ready", empty: true },
    { status: "loading", empty: false },
    { status: "error", empty: false },
  ] as const)("shows the empty list only after a ready read ($status)", ({ status, empty }) => {
    const view = renderSection({ status });

    expect(view.queryByText("No Computer added yet") !== null).toBe(empty);
  });

  it("uses the common working label while a Computer write is busy", () => {
    const view = renderSection({ busy: true });
    openHostedAdd(view);

    expect(view.getAllByRole("button", { name: "Working…" })).toHaveLength(1);
  });

  it("guides a phone to the named Space on the desktop and copies the external address", async () => {
    const writeText = vi.fn().mockResolvedValue(undefined);
    Object.defineProperty(navigator, "clipboard", { configurable: true, value: { writeText } });
    const view = renderSection({
      mobile: true,
      spaceName: "Home",
      soloLocal: true,
      externalOrigin: "https://home.example.test",
    });
    openAdd(view);
    expect(view.getByRole("heading", { name: "Add your computer to “Home”" })).toBeTruthy();
    expect(view.queryByRole("button", { name: /Add this computer/ })).toBeNull();
    const download = view.getByText("Download Neha for desktop");
    expect(download.closest("details")?.open).toBe(false);
    press(view.getByText("Install and sign in"));
    expect(view.getByRole("link", { name: /Download Neha for desktop/ }).getAttribute("href")).toBe(
      "https://github.com/suraciii/neha/releases",
    );
    press(view.getByRole("button", { name: "Copy Space address" }));
    await waitFor(() => expect(writeText).toHaveBeenCalledWith("https://home.example.test"));
    expect(view.getByRole("button", { name: "Connect over SSH" })).toBeTruthy();
    expect(view.getByRole("button", { name: "Pair via command line" })).toBeTruthy();
  });

  it("offers another device's new pairing without opening old or unrelated records", () => {
    const existing = makeComputer({ id: "old", name: "Old", kind: "local", paired: true });
    const [computers, setComputers] = createSignal<Computer[]>([existing]);
    const props = defaults({ mobile: true });
    const view = render(() => <ComputersSection {...props} computers={computers()} />);
    openAdd(view);
    flush(() =>
      setComputers([
        { ...existing, online: false },
        { ...existing, id: "other", name: "Other", owner: "u2" },
        { ...existing, id: "mine", name: "Studio", online: false },
      ]),
    );
    const added = view.getByRole("button", { name: /Open newly added computer/ });
    expect(added.textContent).toContain("Studio");
    press(added);
    expect(view.getByText("Reconnect Studio")).toBeTruthy();
  });

  it("uses the native pairing action instead of a desktop download on the Add page", () => {
    const bridge = desktopBridge();
    const pair = vi.fn(async () => ({ ok: false, cancelled: true }));
    Object.defineProperty(window, "nehaDesktop", {
      configurable: true,
      value: { ...bridge, pairLocalComputer: pair },
    });
    const view = renderSection({ spaceName: "Core Space" });
    openAdd(view);
    expect(view.queryByText("Download Neha for desktop")).toBeNull();
    press(view.getByRole("button", { name: "Add this computer to Core Space" }));
    expect(pair).toHaveBeenCalledTimes(1);
  });

  it("never sends a shell that can pair this machine to download it", async () => {
    Object.defineProperty(window, "nehaDesktop", {
      configurable: true,
      value: desktopBridge({ localComputerId: async () => "mine" }),
    });
    const view = renderSection({
      computers: [makeComputer({ id: "mine", kind: "local", name: "Workstation", paired: true })],
      spaceName: "Core Space",
    });
    await waitFor(async () => {
      await Promise.resolve();
      flush();
    });
    openAdd(view);

    // The reader is inside the desktop shell, so the browser's install path
    // would tell them to download and sign in to the app already running.
    expect(view.queryByText("Download Neha for desktop")).toBeNull();
    expect(view.queryByText("Install and sign in")).toBeNull();
    expect(view.queryByRole("button", { name: /Add this computer/ })).toBeNull();
    // The other ways to add a Computer stay available.
    expect(view.getByRole("button", { name: "Pair via command line" })).toBeTruthy();
    expect(view.getByRole("button", { name: "Connect over SSH" })).toBeTruthy();
  });

  it("opens this machine instead of asking to add it again", async () => {
    Object.defineProperty(window, "nehaDesktop", {
      configurable: true,
      value: desktopBridge({ localComputerId: async () => "mine" }),
    });
    // The entry point's real order: an Action Card asks for the add flow, then
    // Settings mounts the section with the request already pending. The shell's
    // id answer arrives after that mount.
    requestComputerAdd();
    const view = renderSection({
      computers: [makeComputer({ id: "mine", kind: "local", name: "Workstation", paired: true })],
      spaceName: "Core Space",
    });

    await waitFor(async () => {
      await Promise.resolve();
      flush();
    });
    await waitFor(() =>
      expect(view.container.querySelector(".computers-detail")?.textContent).toContain(
        "Workstation",
      ),
    );
    // The page it used to reopen is gone: the Space already lists this machine.
    expect(view.container.querySelector(".computers-add")).toBeNull();
    expect(view.queryByText("Add your computer to \u201cCore Space\u201d")).toBeNull();
  });

  it("holds the add request until the Computer list lands", async () => {
    const id = deferred<string | null>();
    Object.defineProperty(window, "nehaDesktop", {
      configurable: true,
      value: desktopBridge({ localComputerId: () => id.promise }),
    });
    const mine = makeComputer({ id: "mine", kind: "local", name: "Workstation", paired: true });
    const [status, setStatus] = createSignal<Props["status"]>("loading");
    const [computers, setComputers] = createSignal<Computer[]>([]);
    const props = defaults({ spaceName: "Core Space" });
    requestComputerAdd();
    const view = render(() => (
      <ComputersSection {...props} status={status()} computers={computers()} />
    ));

    // The shell answers which Computer is this machine before the list lands,
    // and the list is still loading: neither can say it is already added, so
    // the one-shot request waits instead of reopening the add flow.
    id.resolve("mine");
    await waitFor(async () => {
      await Promise.resolve();
      flush();
    });
    expect(view.container.querySelector(".computers-add")).toBeNull();

    flush(() => {
      setComputers([mine]);
      setStatus("ready");
    });
    await waitFor(() =>
      expect(view.container.querySelector(".computers-detail")?.textContent).toContain(
        "Workstation",
      ),
    );
    expect(view.container.querySelector(".computers-add")).toBeNull();
  });

  it("does not hold a browser on the Computer list", async () => {
    // A browser has no shell that could name this machine, so waiting for the
    // list would delay the Add page for an answer it can never use.
    requestComputerAdd();
    const view = renderSection({ status: "loading", spaceName: "Core Space" });
    await waitFor(async () => {
      await Promise.resolve();
      flush();
    });
    expect(view.container.querySelector(".computers-add")).toBeTruthy();
  });

  it("opens the add flow at once for a shell too old to name this machine", async () => {
    // A Space bridge without `localComputerId` can never say which Computer is
    // this machine, so the list cannot change the answer and must not delay it.
    const bridge = desktopBridge();
    delete (bridge as { localComputerId?: unknown }).localComputerId;
    Object.defineProperty(window, "nehaDesktop", { configurable: true, value: bridge });
    requestComputerAdd();
    const view = renderSection({ status: "loading", spaceName: "Core Space" });
    await waitFor(async () => {
      await Promise.resolve();
      flush();
    });
    expect(view.container.querySelector(".computers-add")).toBeTruthy();
  });

  it("drops a held add request when the section leaves", async () => {
    const id = deferred<string | null>();
    Object.defineProperty(window, "nehaDesktop", {
      configurable: true,
      value: desktopBridge({ localComputerId: () => id.promise }),
    });
    const mine = makeComputer({ id: "mine", kind: "local", name: "Workstation", paired: true });
    requestComputerAdd();
    const first = renderSection({ computers: [], status: "loading", spaceName: "Core Space" });
    await waitFor(async () => {
      await Promise.resolve();
      flush();
    });
    expect(first.container.querySelector(".computers-add")).toBeNull();

    // Leaving Settings inside the hold window drops the request, so returning
    // later does not reopen a flow the reader never reached.
    first.unmount();
    id.resolve("mine");
    const second = renderSection({
      computers: [mine],
      status: "ready",
      spaceName: "Core Space",
    });
    await waitFor(async () => {
      await Promise.resolve();
      flush();
    });
    expect(second.container.querySelector(".computers-add")).toBeNull();
    expect(second.container.querySelector(".computers-detail")).toBeNull();
  });

  it("links the install fold and the command line to the Deployment's own releases page", () => {
    const releases = "https://neha.test/downloads/releases";
    const view = renderSection({
      externalOrigin: "https://home.example.test",
      deployment: deploymentWith({
        client_downloads: { source: "hosted", releases_url: releases },
      }),
    });
    openAdd(view);
    press(view.getByText("Install and sign in"));
    const download = view.getByRole("link", { name: /Download Neha for desktop/ });
    expect(download.getAttribute("href")).toBe(releases);
    // The releases page is HTML, so it opens beside Settings.
    expect(download.getAttribute("target")).toBe("_blank");
    expect(view.baseElement.querySelector('a[href*="github.com"]')).toBeNull();

    press(view.getByRole("button", { name: "Pair via command line" }));
    const cli = view.getByRole("link", { name: "Download Neha CLI" });
    expect(cli.getAttribute("href")).toBe(releases);
  });

  it("leaves no download link at all once the Operator turned downloads off", () => {
    const view = renderSection({
      externalOrigin: "https://home.example.test",
      deployment: deploymentWith({ client_downloads_disabled: true }),
    });
    openAdd(view);
    press(view.getByText("Install and sign in"));
    expect(view.queryByRole("link", { name: /Download Neha for desktop/ })).toBeNull();
    expect(view.baseElement.querySelector('a[href*="github.com"]')).toBeNull();
    // The Space address is still the way in for an app that is already installed.
    expect(view.getByRole("button", { name: "Copy Space address" })).toBeTruthy();

    press(view.getByRole("button", { name: "Pair via command line" }));
    expect(view.getByText("neha computer pair --space https://home.example.test")).toBeTruthy();
    expect(view.queryByRole("link", { name: "Download Neha CLI" })).toBeNull();
    expect(view.baseElement.querySelector('a[href*="github.com"]')).toBeNull();
  });

  it("offers a Mac the Deployment's installer and the way back into this Space", () => {
    client.userAgent = MAC_SAFARI;
    try {
      const view = renderSection({
        externalOrigin: "https://home.example.test",
        deployment: deploymentWith({
          client_downloads: {
            source: "hosted",
            releases_url: "https://neha.test/downloads/releases",
            macos_arm64: "https://neha.test/downloads/Neha-2026.12.1-mac-arm64.dmg",
          },
        }),
      });
      openAdd(view);
      press(view.getByText("Install and sign in"));
      const silicon = view.getByRole("link", { name: "Apple Silicon version" });
      expect(silicon.getAttribute("href")).toBe(
        "https://neha.test/downloads/Neha-2026.12.1-mac-arm64.dmg",
      );
      // An installer is a plain link: no second, empty tab is left behind.
      expect(silicon.getAttribute("target")).toBeNull();
      const open = view.getByRole("link", { name: "Open in the desktop app" });
      expect(open.getAttribute("href")).toBe(
        "neha://open?origin=https%3A%2F%2Fhome.example.test&action=add-computer",
      );
      expect(view.queryByText("Download Neha for desktop")).toBeNull();
    } finally {
      client.userAgent = "";
    }
  });

  it("sends a reader the Deployment cannot hand over to the other devices instead", async () => {
    client.userAgent = MAC_SAFARI;
    try {
      const view = renderSection({
        deployment: deploymentWith({
          client_downloads: {
            source: "hosted",
            macos_arm64: "https://neha.test/downloads/Neha-2026.12.1-mac-arm64.dmg",
          },
        }),
      });
      openAdd(view);
      press(view.getByText("Install and sign in"));
      expect(view.getByRole("link", { name: "Apple Silicon version" })).toBeTruthy();
      // A loopback page is no address for the desktop app, so the fold offers
      // the other devices the Deployment serves instead.
      expect(view.queryByRole("link", { name: "Open in the desktop app" })).toBeNull();
      press(view.getByRole("button", { name: "See other platforms" }));
      await waitFor(() => expect(view.baseElement.querySelector('[role="dialog"]')).toBeTruthy());
      const dialog = view.baseElement.querySelector('[role="dialog"]');
      expect(
        dialog?.querySelector('a[href="https://neha.test/downloads/Neha-2026.12.1-mac-arm64.dmg"]'),
      ).toBeTruthy();
      expect(dialog?.textContent).toContain("Preview");
    } finally {
      client.userAgent = "";
    }
  });

  it("starts with a short code and makes the Linux service opt-in", async () => {
    const onCreatePairToken = vi.fn(async () => null),
      onAdd = vi.fn(async () => null);
    const view = renderSection({
      externalOrigin: "https://home.example.test",
      onAdd,
      onCreatePairToken,
    });
    openPairAdd(view);
    const cmd = "neha computer pair --space https://home.example.test";
    expect(view.getByText(cmd)).toBeTruthy();
    press(view.getByRole("checkbox", { name: /Linux background service/ }));
    expect(view.getByText(`${cmd} --install-service`)).toBeTruthy();
    expect(onCreatePairToken).not.toHaveBeenCalled();
    const code = view.getByRole("textbox", { name: /Code from the terminal/ });
    const add = view.getByRole<HTMLButtonElement>("button", { name: "Add computer" });
    flush(() => fireEvent.input(code, { target: { value: "ABCD-23456" } }));
    expect(add.disabled).toBe(true);
    expect(view.getByRole<HTMLInputElement>("textbox").value).toBe("");
    flush(() => fireEvent.input(code, { target: { value: "abcd 2345" } }));
    expect(onAdd).not.toHaveBeenCalled();
    press(add);
    await waitFor(() => expect(view.getByRole("alert").textContent).toContain("Check the code"));
    expect(onAdd).toHaveBeenCalledWith("ABCD-2345");
  });

  it("keeps the secret out of the command, copies it on demand and retires it at expiry", async () => {
    const writeText = vi.fn().mockResolvedValue(undefined);
    Object.defineProperty(navigator, "clipboard", { configurable: true, value: { writeText } });
    const token = "a".repeat(43);
    const onCreatePairToken = vi.fn(async () => ({ token, expires_in: 30 }));
    const view = renderSection({ externalOrigin: "https://home.example.test", onCreatePairToken });
    openPairAdd(view);
    press(view.getByRole("button", { name: "Use a one-time token" }));
    expect(onCreatePairToken).not.toHaveBeenCalled();
    press(view.getByRole("button", { name: "Generate pairing token" }));
    const copy = await view.findByRole("button", { name: "Copy pairing token" });
    expect(view.container.textContent).not.toContain(token);
    press(copy);
    await waitFor(() => expect(writeText).toHaveBeenCalledWith(token));
    press(view.getByRole("button", { name: "Show pairing token" }));
    expect(view.getByText(token)).toBeTruthy();
    expect(
      view.getByText("neha computer pair --connect --space https://home.example.test"),
    ).toBeTruthy();
    vi.spyOn(Date, "now").mockReturnValue(Date.now() + 31000);
    flush(() => fireEvent(document, new Event("visibilitychange")));
    expect(view.queryByText(token)).toBeNull();
    expect(view.getByText("Expired")).toBeTruthy();
    expect(view.getByRole("button", { name: "Generate pairing token" })).toBeTruthy();
  });

  it("ignores a secret that arrives after leaving the method, preserving only the short code draft", async () => {
    type Token = { token: string; expires_in: number };
    let resolve!: (value: Token) => void;
    const promise = new Promise<Token>((done) => {
      resolve = done;
    });
    const view = renderSection({
      externalOrigin: "https://home.example.test",
      onCreatePairToken: () => promise,
    });
    openPairAdd(view);
    const code = view.getByRole("textbox");
    flush(() => fireEvent.input(code, { target: { value: "ABC" } }));
    press(view.getByRole("button", { name: "Use a one-time token" }));
    press(view.getByRole("button", { name: "Generate pairing token" }));
    press(view.getByRole("button", { name: "Enter a pairing code" }));
    expect(view.getByRole<HTMLInputElement>("textbox").value).toBe("ABC");
    press(view.getByRole("button", { name: "Use a one-time token" }));
    resolve({ token: "a".repeat(43), expires_in: 600 });
    await promise;
    flush();
    expect(view.queryByRole("button", { name: "Copy pairing token" })).toBeNull();
    expect(
      view.getByRole<HTMLButtonElement>("button", { name: "Generate pairing token" }).disabled,
    ).toBe(false);
  });

  it("uses a Computer direct code, not a login code or another machine's loopback address", async () => {
    const pair = vi.spyOn(api, "directPair").mockRejectedValue(new Error("not enabled"));
    const view = renderSection({
      isLocalDeployment: true,
      externalOrigin: "https://neha-abc.localhost:8888",
    });
    openPairAdd(view);
    expect(view.getByText("neha computer pair --connect")).toBeTruthy();
    expect(view.container.textContent).not.toContain("localhost");
    expect(view.queryByRole("button", { name: "Use a one-time token" })).toBeNull();
    expect(pair).not.toHaveBeenCalled();
    press(view.getByRole("button", { name: "Generate direct code" }));
    await view.findByText("Direct access is not available for this Space.");
    expect(pair).toHaveBeenCalledWith(true);
    press(view.getByRole("button", { name: "Enter a pairing code" }));
    expect(view.getByRole("textbox")).toBeTruthy();
    expect(view.container.querySelector(".command-snippet")).toBeNull();
    expect(view.queryByRole("button", { name: "Use a one-time token" })).toBeNull();
  });

  it("opens the add flow once for a navigation request", async () => {
    requestComputerAdd();
    const view = renderSection();
    await waitFor(() => expect(view.container.querySelector(".computers-add")).toBeTruthy());
    // The choice stays open; a later render without a request starts at the list.
    view.unmount();
    const next = renderSection();
    expect(next.container.querySelector(".computers-add")).toBeNull();
  });

  it("reports Connected only after the shell finishes the transaction", async () => {
    const onAdd = vi.fn(async () => "c1");
    const onNote = vi.fn();
    const bridge = desktopBridge();
    Object.defineProperty(window, "nehaDesktop", {
      configurable: true,
      value: bridge,
    });
    const view = renderSection({ onAdd, onNote });

    press(view.getByRole("button", { name: /Add this computer/ }));
    await waitFor(() => expect(onAdd).toHaveBeenCalledWith("ABCD2345"));
    expect(view.getByRole("button", { name: /Connecting/ })).toBeTruthy();
    expect(view.queryByText("This computer is connected")).toBeNull();

    const notifyConnected = bridge.states[0];
    if (!notifyConnected) throw new Error("the section did not subscribe to shell state");
    notifyConnected({ phase: "connected" });
    await waitFor(() => expect(onNote).toHaveBeenCalledWith("settings.computers.connect.done"));
    await waitFor(() =>
      expect(view.getByRole("status").textContent).toContain("This computer is connected."),
    );
    expect(view.queryByRole("button", { name: /Add this computer/ })).toBeNull();
  });

  it("keeps the same offline Computer after a failed daemon start until it connects", async () => {
    let pairedId: string | null = null;
    const bridge = desktopBridge({ localComputerId: async () => pairedId });
    Object.defineProperty(window, "nehaDesktop", {
      configurable: true,
      value: bridge,
    });
    const [computers, setComputers] = createSignal<Computer[]>([]);
    const onAdd = vi.fn(async () => {
      pairedId = "paired";
      setComputers([
        makeComputer({
          id: "paired",
          kind: "local",
          name: "Desktop",
          online: false,
          paired: true,
        }),
      ]);
      return "paired";
    });
    const onNote = vi.fn();
    const props = defaults({ onAdd, onNote, spaceName: "Core Space" });
    const view = render(() => <ComputersSection {...props} computers={computers()} />);

    expect(view.getByText("This computer")).toBeTruthy();
    expect(view.getByText("Space: Core Space")).toBeTruthy();
    expect(view.container.querySelector(".computer-setup__action-short")?.textContent).toBe(
      "Add this computer",
    );
    press(view.getByRole("button", { name: "Add this computer to Core Space" }));
    await waitFor(() => expect(onAdd).toHaveBeenCalledWith("ABCD2345"));
    expect(view.getByRole("button", { name: "Connecting…" })).toBeTruthy();

    const notify = bridge.states[0];
    if (!notify) throw new Error("the section did not subscribe to shell state");
    notify({ phase: "paired" });
    notify({ phase: "failed" });
    await waitFor(() => expect(view.container.querySelector(".computer-setup")).toBeNull());
    const row = view.container.querySelector<HTMLElement>(".computers-row");
    expect(row?.textContent).toContain("Desktop");
    expect(row?.textContent).toContain("This computer");
    expect(row?.textContent).toContain("Offline");
    expect(view.queryByRole("button", { name: /Add this computer/ })).toBeNull();
    expect(onNote).toHaveBeenCalledWith("settings.computers.add.done");
    expect(onNote).not.toHaveBeenCalledWith("settings.computers.connect.done");
    flush(() => setComputers((list) => list.map((c) => ({ ...c, online: true }))));
    notify({ phase: "connected" });
    await waitFor(() =>
      expect(view.container.querySelector('[data-computer="paired"]')?.textContent).toContain(
        "Online",
      ),
    );
    expect(onAdd).toHaveBeenCalledOnce();
    expect(onNote).toHaveBeenCalledWith("settings.computers.connect.done");
  });

  it("offers a fresh attempt if pairing failed before the Space approved it", async () => {
    const onAdd = vi.fn(async () => null);
    const bridge = desktopBridge({ localComputerId: async () => "not-in-this-account" });
    Object.defineProperty(window, "nehaDesktop", {
      configurable: true,
      value: bridge,
    });
    const view = renderSection({ onAdd });

    press(view.getByRole("button", { name: /Add this computer/ }));
    await waitFor(() => expect(onAdd).toHaveBeenCalledWith("ABCD2345"));
    const notifyFailed = bridge.states[0];
    if (!notifyFailed) throw new Error("the section did not subscribe to shell state");
    notifyFailed({ phase: "failed" });
    await waitFor(() => expect(view.queryByRole("alert")).not.toBeNull());
    expect(view.queryByText("This computer is connected")).toBeNull();
    expect(
      view.getByRole<HTMLButtonElement>("button", { name: /Add this computer/ }).disabled,
    ).toBe(false);
  });

  it("keeps the command fallback when no desktop shell is present", () => {
    const view = renderSection({ externalOrigin: "https://desk.example.test" });
    expect(view.queryByRole("button", { name: /Add this computer/ })).toBeNull();
    openPairAdd(view);
    expect(view.getByText("neha computer pair --space https://desk.example.test")).toBeTruthy();
  });

  it("keeps the command fallback in the Local Space when the shell cannot retry", () => {
    Object.defineProperty(window, "nehaDesktop", {
      configurable: true,
      value: desktopBridge({ isLocalSpace: true, retryLocalComputer: undefined }),
    });
    const view = renderSection({ isLocalDeployment: true });

    expect(
      view.queryByRole("button", { name: /Add this computer|Connect this computer/ }),
    ).toBeNull();
    openPairAdd(view);
    expect(view.getByText("neha computer pair --connect")).toBeTruthy();
  });

  it("shows a failed automatic connection without offering a manual reconnect", async () => {
    const localComputerStatus = vi.fn(async () => ({
      paired: true,
      online: false,
      phase: "starting",
      message: "The Local Computer could not start.",
    }));
    const retryLocalComputer = vi.fn(async () => ({ ok: true }));
    const localComputerId = vi.fn(async () => "p1");
    const bridge = desktopBridge({
      isLocalSpace: true,
      localComputerStatus,
      retryLocalComputer,
      // A saved pairing record is not connectivity, so it must not show as
      // Connected or keep the retry away.
      localComputerId,
    });
    Object.defineProperty(window, "nehaDesktop", {
      configurable: true,
      value: bridge,
    });
    const view = renderSection();

    await waitFor(() =>
      expect(view.getByRole("alert").textContent).toBe("This computer cannot be reached."),
    );
    expect(view.queryByText("This computer is connected")).toBeNull();
    // A paired machine that is not online has no manual Reconnect: the shell
    // keeps trying and the page only names a real failure.
    expect(view.queryByText("Offline · Paired")).toBeNull();
    expect(view.queryByRole("button", { name: /Reconnect/ })).toBeNull();
    expect(retryLocalComputer).not.toHaveBeenCalled();
  });

  it("takes Connected from the shell's status, not from a saved pairing", async () => {
    const localComputerId = vi.fn(async () => "p1");
    const bridge = desktopBridge({
      isLocalSpace: true,
      localComputerId,
      localComputerStatus: async () => ({
        paired: true,
        online: true,
        phase: "online",
        message: null,
      }),
    });
    Object.defineProperty(window, "nehaDesktop", {
      configurable: true,
      value: bridge,
    });
    const view = renderSection();

    await waitFor(() =>
      expect(view.getByRole("status").textContent).toContain("This computer is connected."),
    );
    expect(view.queryByRole("button", { name: /Connect this computer/ })).toBeNull();
  });

  it("retries the Local Computer from the Local Space without a pairing code", async () => {
    const retryLocalComputer = vi.fn(async () => ({ ok: true }));
    const pairLocalComputer = vi.fn(async () => ({ ok: true, code: "ABCD2345" }));
    const bridge = desktopBridge({ isLocalSpace: true, retryLocalComputer, pairLocalComputer });
    Object.defineProperty(window, "nehaDesktop", {
      configurable: true,
      value: bridge,
    });
    const onAdd = vi.fn(async () => "c1");
    const onNote = vi.fn();
    const view = renderSection({ onAdd, onNote });

    press(view.getByRole("button", { name: /Connect this computer/ }));
    await waitFor(() => expect(retryLocalComputer).toHaveBeenCalledTimes(1));
    expect(pairLocalComputer).not.toHaveBeenCalled();
    expect(onAdd).not.toHaveBeenCalled();
    expect(view.getByRole("button", { name: /Connecting/ })).toBeTruthy();

    // The shell reports the Local Computer after it starts it; only that event
    // may show Connected, because no pairing code is left for the page to send.
    const notifyConnected = bridge.states[0];
    if (!notifyConnected) throw new Error("the section did not subscribe to shell state");
    notifyConnected({ phase: "connected" });
    await waitFor(() => expect(onNote).toHaveBeenCalledWith("settings.computers.connect.done"));
    await waitFor(() =>
      expect(view.getByRole("status").textContent).toContain("This computer is connected."),
    );
  });

  it("shows why the Local Computer retry failed and keeps the retry available", async () => {
    const retryLocalComputer = vi
      .fn()
      .mockResolvedValueOnce({ ok: false, message: "Sign in to the Local Space first." })
      .mockResolvedValueOnce({ ok: true });
    const bridge = desktopBridge({ isLocalSpace: true, retryLocalComputer });
    Object.defineProperty(window, "nehaDesktop", {
      configurable: true,
      value: bridge,
    });
    const view = renderSection();

    press(view.getByRole("button", { name: /Connect this computer/ }));
    await waitFor(() => expect(retryLocalComputer).toHaveBeenCalledTimes(1));
    await waitFor(() =>
      expect(view.getByRole("alert").textContent).toBe("This computer cannot be reached."),
    );
    expect(
      view.getByRole<HTMLButtonElement>("button", { name: /Connect this computer/ }).disabled,
    ).toBe(false);

    // A failure the shell reports after the attempt started carries its reason
    // the same way, and the button stays retryable.
    press(view.getByRole("button", { name: /Connect this computer/ }));
    await waitFor(() => expect(retryLocalComputer).toHaveBeenCalledTimes(2));
    const notifyFailed = bridge.states[0];
    if (!notifyFailed) throw new Error("the section did not subscribe to shell state");
    notifyFailed({ phase: "failed", message: "The Local Computer could not start." });
    await waitFor(() =>
      expect(view.getByRole("alert").textContent).toBe("This computer cannot be reached."),
    );
    expect(
      view.getByRole<HTMLButtonElement>("button", { name: /Connect this computer/ }).disabled,
    ).toBe(false);
  });

  it("never claims Connected from a saved pairing alone", async () => {
    Object.defineProperty(window, "nehaDesktop", {
      configurable: true,
      value: desktopBridge({ localComputerId: async () => "p1" }),
    });
    const view = renderSection();
    await waitFor(() =>
      expect(view.getByRole("button", { name: "Add this computer" })).toBeTruthy(),
    );
    expect(view.queryByText("This computer is connected")).toBeNull();
    expect(view.queryByText("Offline · Paired")).toBeNull();
    expect(view.queryByRole("button", { name: /Reconnect/ })).toBeNull();
  });

  it("shows Offline without a manual reconnect after this computer goes offline", async () => {
    const retryLocalComputer = vi.fn(async () => ({ ok: true }));
    Object.defineProperty(window, "nehaDesktop", {
      configurable: true,
      value: desktopBridge({
        isLocalSpace: true,
        localComputerId: async () => "p1",
        localComputerStatus: async () => ({
          paired: true,
          online: true,
          phase: "online",
          message: null,
        }),
        retryLocalComputer,
      }),
    });
    const online = makeComputer({ id: "p1", kind: "local", name: "This machine", online: true });
    const [computers, setComputers] = createSignal<Computer[]>([online]);
    const props = defaults();
    const view = render(() => <ComputersSection {...props} computers={computers()} />);
    openDetail(view, "This machine");
    const row = () => view.container.querySelector(".computers-detail");
    await waitFor(() => expect(row()?.textContent).toContain("Online"));

    setComputers([{ ...online, online: false }]);
    flush();
    await waitFor(() => expect(row()?.textContent).toContain("Offline"));
    expect(within(row() as HTMLElement).queryByRole("button", { name: /Reconnect/ })).toBeNull();
    expect(retryLocalComputer).not.toHaveBeenCalled();
  });

  it("forgets the shell's connected state when another device unpairs this computer", async () => {
    const retryLocalComputer = vi.fn(async () => ({ ok: true }));
    Object.defineProperty(window, "nehaDesktop", {
      configurable: true,
      value: desktopBridge({
        isLocalSpace: true,
        localComputerId: async () => "p1",
        localComputerStatus: async () => ({
          paired: true,
          online: true,
          phase: "online",
          message: null,
        }),
        retryLocalComputer,
      }),
    });
    const machine = makeComputer({
      id: "p1",
      kind: "local",
      name: "This machine",
      online: true,
      space: true,
    });
    const [computers, setComputers] = createSignal<Computer[]>([machine]);
    const props = defaults();
    const view = render(() => <ComputersSection {...props} computers={computers()} />);
    openDetail(view, "This machine");
    await waitFor(() =>
      expect(view.container.querySelector(".computers-detail")?.textContent).toContain("Online"),
    );

    // Another device unpairs this computer. Its record stays, the shell's old
    // success is forgotten, and the shell reconnects on its own; there is no
    // setup card, no manual Reconnect, and no Remove for this machine.
    setComputers([{ ...machine, paired: false, online: false } as Computer]);
    flush();
    expect(view.container.querySelector(".computer-setup")).toBeNull();
    expect(view.container.querySelector(".computers-detail")).toBeTruthy();
    expect(view.queryByText("This computer is connected")).toBeNull();
    expect(view.queryByRole("button", { name: /Reconnect/ })).toBeNull();
    expect(view.queryByRole("button", { name: /Remove from/ })).toBeNull();
    expect(retryLocalComputer).not.toHaveBeenCalled();
  });

  it("keeps this machine's identity when another Computer is revoked", async () => {
    Object.defineProperty(window, "nehaDesktop", {
      configurable: true,
      value: desktopBridge({
        isLocalSpace: true,
        localComputerId: async () => "p1",
        localComputerStatus: async () => ({
          paired: true,
          online: true,
          phase: "online",
          message: null,
        }),
      }),
    });
    const mine = makeComputer({ id: "p1", kind: "local", name: "Mine", online: true });
    const other = makeComputer({ id: "p9", kind: "local", name: "Other", online: true });
    const [computers, setComputers] = createSignal<Computer[]>([mine, other]);
    const onRevoke = vi.fn(async (id: string) => {
      setComputers((current) => current.filter((known) => known.id !== id));
      return true;
    });
    const props = defaults({ onRevoke });
    const view = render(() => <ComputersSection {...props} computers={computers()} />);
    await waitFor(() =>
      expect(view.container.querySelector(".computers-list")?.textContent).toContain("Mine"),
    );

    openDetail(view, "Other");
    press(view.getByRole("button", { name: "Remove from this Space Other" }));
    press(view.getByRole("button", { name: "Remove from this Space" }));
    await waitFor(() => expect(onRevoke).toHaveBeenCalledWith("p9"));

    // The revoked Computer was not this machine: Mine keeps its id, its badge,
    // and its online state, and no first-time setup row appears.
    const mineRow = () =>
      [...view.container.querySelectorAll<HTMLElement>(".computers-row")].find((row) =>
        row.textContent?.includes("Mine"),
      );
    await waitFor(() => expect(mineRow()).toBeTruthy());
    expect(mineRow()?.textContent).toContain("This computer");
    expect(mineRow()?.textContent).toContain("Online");
    expect(view.container.querySelector(".computer-setup")).toBeNull();
    expect(
      view.queryByRole("button", { name: /Connect this computer|Add this computer/ }),
    ).toBeNull();
    // Even without `space: true`, a legacy Local Space machine identified by
    // the shell id cannot be removed.
    openDetail(view, "Mine");
    expect(view.queryByRole("button", { name: /Remove from/ })).toBeNull();
  });

  it("shows the remote account's read-only flag as an SSH Bot's access", () => {
    const view = renderSection({
      computers: [
        sshComputer({
          home_bots: ["b1"],
          ssh: {
            host: "build.example.com",
            port: 2222,
            username: "deploy",
            host_key_fingerprint: "SHA256:recorded",
            auth_kind: "private_key",
            read_only: true,
          },
        }),
      ],
      bots: [{ ...bot, computer: "c1" }],
    });
    const row = openDetail(view, "Build");
    expect(row.textContent).toContain("Read-only");
    expect(row.textContent).not.toContain("machine user");
  });

  it("states an unknown isolation boundary without promising one", () => {
    const view = renderSection({
      computers: [makeComputer({ kind: "local", sandboxed: null })],
    });
    const row = openDetail(view, "Work");
    press(within(row).getByRole("button", { name: /Device permissions/ }));
    expect(row.textContent).toContain("This Computer has not reported how it isolates Bots yet.");
    expect(row.textContent).not.toContain("A granted Local Computer lets each Bot");
  });

  it("shows a Local Workspace once inside Advanced and keeps Hosted facts there", () => {
    // A Local Computer's path lives in the one Advanced fold, so the page
    // shows it once and the fold never repeats it as a fact row.
    const local = renderSection({
      computers: [makeComputer({ kind: "local", working_dir: "/w" })],
    });
    const localDetail = openDetail(local, "Work");
    expect(within(localDetail).queryByText("/w")).toBeNull();
    openAdvanced(localDetail);
    expect(within(localDetail).getAllByText("/w")).toHaveLength(1);
    cleanup();

    const named = renderSection({ computers: [makeComputer({ working_dir: "/w" })] });
    const namedDetail = openDetail(named, "Work");
    openAdvanced(namedDetail);
    expect(within(namedDetail).getByText("/w")).toBeTruthy();
    cleanup();

    const quiet = renderSection({ computers: [makeComputer({ working_dir: "" })] });
    expect(within(openDetail(quiet, "Work")).queryByText("/w")).toBeNull();
  });

  it("reports a declined or failed Local Computer pairing and stays retryable", async () => {
    const pairLocalComputer = vi
      .fn()
      .mockResolvedValueOnce({ ok: false, cancelled: true })
      .mockResolvedValueOnce({ ok: false, message: "no" });
    Object.defineProperty(window, "nehaDesktop", {
      configurable: true,
      value: desktopBridge({ pairLocalComputer }),
    });
    const onAdd = vi.fn(async () => "c1");
    const view = renderSection({ onAdd });

    press(view.getByRole("button", { name: /Add this computer/ }));
    await waitFor(() => expect(pairLocalComputer).toHaveBeenCalledTimes(1));
    expect(onAdd).not.toHaveBeenCalled();
    expect(view.queryByRole("alert")).toBeNull();
    await waitFor(() =>
      expect(view.queryByRole("button", { name: /Add this computer/ })).not.toBeNull(),
    );

    press(view.getByRole("button", { name: /Add this computer/ }));
    await waitFor(() => expect(pairLocalComputer).toHaveBeenCalledTimes(2));
    await waitFor(() => expect(view.queryByRole("alert")).not.toBeNull());
    expect(view.getByRole("alert").textContent).toBe("This computer cannot be reached.");
    expect(onAdd).not.toHaveBeenCalled();
    expect(
      view.getByRole<HTMLButtonElement>("button", { name: /Add this computer/ }).disabled,
    ).toBe(false);
  });
});
