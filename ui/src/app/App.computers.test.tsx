// Cross-surface computer & terminal sign-in coordination: Bot Panel <-> Settings
// Computers/Approvals navigation, Desktop details -> Bot Chat & Screen, live
// quota record events, and the standalone `/device` terminal approval route.
import { fireEvent, waitFor, within } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { describe, expect, it, vi } from "vitest";
import { space } from "@/test/fakeSpace";
import { mobile, openChat, openSettingsSection, renderApp } from "@/test/view";
import {
  anyPanelText,
  button,
  field,
  openBotPanel,
  openBotTab,
  openComputer,
  openSettings,
  press,
  record,
  type,
  useView,
} from "./App.manage.testkit";

vi.mock("@/shared/api", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/shared/api")>()),
  Commands: (await import("@/test/fakeSpace")).FakeCommands,
}));

type View = Awaited<ReturnType<typeof openSettings>>;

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

function getDialog(view: View): HTMLElement {
  return within(view.baseElement).getByRole("dialog");
}

function queryDialog(view: View): HTMLElement | null {
  return within(view.baseElement).queryByRole("dialog");
}

function closeSettingsDialog(view: View) {
  flush(() =>
    fireEvent.click(within(getDialog(view)).getByRole("button", { name: "Close Settings" })),
  );
}

function sheetBack(): HTMLButtonElement {
  const head = document.getElementById("settings-title")?.closest("header");
  if (!head) throw new Error("no Settings header");
  const back = head.querySelector<HTMLButtonElement>('button[aria-label^="Back"]');
  if (!back) throw new Error("no Back button in Settings header");
  return back;
}

async function openLocalSettings(section = "Account"): Promise<View> {
  const view = localApp();
  await openSettingsSection(view, section);
  await waitFor(() => expect(getDialog(view).getAttribute("aria-busy")).toBe("false"));
  return view;
}

describe("App computer management", () => {
  useView();

  it("opens a Bot's Computer detail from its Tools page and returns to the Bot panel", async () => {
    space.computer.mcp_servers = [{ name: "alpha", state: "running", tool_count: 2 }];
    const view = await openChat();
    await openBotPanel(view);
    await openBotTab(view, "tools");
    const group = await waitFor(() =>
      within(view.baseElement).getByRole("region", { name: "Computer MCP from Workstation" }),
    );
    expect(group.textContent).toContain("Computer MCP from Workstation");
    flush(() =>
      fireEvent.click(within(group).getByRole("button", { name: "Open Workstation settings" })),
    );
    const detail = await waitFor(() => {
      const found = getDialog(view).querySelector<HTMLElement>('div[data-computer="p1"]');
      if (!found) throw new Error("no p1 detail");
      return found;
    });
    expect(within(detail).getByRole("heading", { level: 2 }).textContent).toBe("Workstation");

    // Plain Back steps back to the Computers list inside Settings rather than closing Settings.
    const back = sheetBack();
    expect(back.getAttribute("aria-label")).toBe("Back to Computers");
    await waitFor(() => expect(back.disabled).toBe(false));
    flush(() => fireEvent.click(back));
    await waitFor(() =>
      expect(getDialog(view).querySelector('div[data-computer="p1"]')).toBeNull(),
    );
    expect(within(getDialog(view)).getByRole("region", { name: "Computers" })).toBeTruthy();

    // Closing Settings returns to the Bot's Tools page.
    closeSettingsDialog(view);
    await waitFor(() => expect(queryDialog(view)).toBeNull());
    expect(view.baseElement.querySelector('[data-bot-section="tools"]')).toBeTruthy();
  });

  it("saves a Computer MCP server from Settings and shows it on the Bot's Tools page", async () => {
    const view = await openSettings("Computers", "computers");
    await openComputer(view, "p1");
    const detailNow = () => {
      const found = getDialog(view).querySelector<HTMLElement>('div[data-computer="p1"]');
      if (!found) throw new Error("no p1 detail");
      return found;
    };
    const summary = within(detailNow()).getByText("Advanced").closest("summary");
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
    closeSettingsDialog(view);
    await waitFor(() => expect(queryDialog(view)).toBeNull());
    await openBotPanel(view);
    await openBotTab(view, "tools");
    await waitFor(() => {
      const group = within(view.baseElement).getByRole("region", {
        name: "Computer MCP from Workstation",
      });
      expect(group.textContent).toContain("alpha");
    });
  });

  it("shows a native Local Bot's folder read-only and opens Permissions", async () => {
    space.computer.sandboxed = false;
    space.computer.supports_grants = false;
    space.computer.supports_full_access = false;
    space.bot.working_dir = "Scout";
    const view = await openChat();
    await openBotPanel(view);
    await openBotTab(view, "computer");
    const panel = view.baseElement.querySelector<HTMLElement>('[data-bot-section="computer"]');
    if (!panel) throw new Error("no Bot computer panel");
    await waitFor(() => expect(anyPanelText(view, "Computer")).toContain("/w/Scout"));
    expect(anyPanelText(view, "What it may do")).toContain("Execution policy");
    expect(anyPanelText(view, "What it may do")).toContain("Ask once");
    expect(anyPanelText(view, "What it may do")).not.toContain("Read & write folders");
    expect(anyPanelText(view, "What it may do")).not.toContain("Allow writes everywhere");
    expect(panel.querySelector('input[name="bot_working_dir"]')).toBeNull();
    expect(within(panel).queryByRole("button", { name: "Save folder" })).toBeNull();

    flush(() =>
      fireEvent.click(
        within(panel).getByRole("button", { name: "Change in Settings → Approvals" }),
      ),
    );
    await waitFor(() =>
      expect(within(getDialog(view)).getByRole("region", { name: "Approvals" })).toBeTruthy(),
    );
  });

  it("reads Hosted Computer quotas again when another Admin changes them", async () => {
    space.computersCapability = {
      hosted_computers: true,
      limit: 3,
      used: 0,
      space_limit: 10,
      space_used: 0,
      always_on: false,
    };
    const view = await openSettings("Hosted Computers", "space-computers");
    await waitFor(() => expect(anyPanelText(view, "Hosted Computers")).toContain("3 computers"));
    expect(anyPanelText(view, "Hosted Computers")).toContain("10 computers");

    space.computersCapability.limit = 1;
    space.computersCapability.space_limit = 2;
    record("neha.space.quotas_updated", {
      hosted_computers_per_user: 1,
      hosted_computers_per_space: 2,
    });

    await waitFor(() => expect(anyPanelText(view, "Hosted Computers")).toContain("1 computer"));
    await waitFor(() => expect(anyPanelText(view, "Hosted Computers")).toContain("2 computers"));
  });

  it("opens a Bot's Chat and Screen from its Desktop details", async () => {
    space.hostedComputer.space = false;
    space.bot.computer = "p5";
    space.computersCapability = {
      hosted_computers: true,
      limit: 3,
      used: 0,
      space_limit: 10,
      space_used: 0,
      always_on: false,
    };
    const view = await openSettings("Computers", "computers");
    await openComputer(view, "p5");

    flush(() =>
      fireEvent.click(
        within(view.baseElement).getByRole("button", { name: "Show what Scout can access" }),
      ),
    );
    const open = within(view.baseElement).getByRole("button", { name: "Open Scout's screen" });
    fireEvent.click(open);

    await waitFor(() => expect(queryDialog(view)).toBeNull());
    await waitFor(() =>
      expect(within(view.container).getByRole("heading", { name: "Scout" })).toBeTruthy(),
    );
    await waitFor(() =>
      expect(
        within(view.container).getByRole("button", { name: /screen/i, pressed: true }),
      ).toBeTruthy(),
    );
  });
});

describe("terminal sign-in", () => {
  useView();

  it("opens terminal sign-in from Account in place and holds no code field", async () => {
    const view = await openLocalSettings("Account");

    expect(
      within(getDialog(view)).getAllByRole("heading", { level: 2, name: "Account & security" })
        .length,
    ).toBeGreaterThan(0);
    expect(view.baseElement.querySelector('input[name="device_code"]')).toBeNull();
    expect(() => button(view, "Approve sign-in")).toThrow();
    flush(() => fireEvent.click(button(view, "Show sign-in command")));
    expect(view.baseElement.textContent).toContain(
      "Run this command in a terminal that is not signed in.",
    );
    expect(view.baseElement.querySelector('a[href="/device"]')).toBeNull();
    flush(() => fireEvent.click(button(view, "Enter a code")));
    await waitFor(() =>
      expect(within(view.baseElement).getByRole("heading", { level: 1 })).toBeTruthy(),
    );
    expect(queryDialog(view)).toBeNull();
    expect(location.pathname).toBe("/device");
    expect(location.search).toBe("");
    expect(space.deviceApprovals).toEqual([]);
  });

  it("enters the workspace when Back leaves the device page", async () => {
    const view = await openLocalSettings("Account");
    flush(() => fireEvent.click(button(view, "Enter a code")));
    await waitFor(() =>
      expect(within(view.baseElement).getByRole("heading", { level: 1 })).toBeTruthy(),
    );

    const release = space.holdCommand("bot_list");
    try {
      history.back();
      await waitFor(() => expect(space.holds.bot_list).toHaveLength(0));
      // Back is a real entry: the workspace reads again before its shell shows.
      expect(within(view.baseElement).getByRole("status")).toBeTruthy();
      expect(
        within(view.baseElement).queryByRole("heading", { level: 1, name: "Terminal signed in" }),
      ).toBeNull();
      expect(queryDialog(view)).toBeNull();
    } finally {
      release();
    }
    await waitFor(() => expect(view.baseElement.querySelector("form")).toBeTruthy());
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
    await waitFor(() =>
      expect(within(view.baseElement).getByRole("heading", { level: 1 })).toBeTruthy(),
    );
    expect(history.length).toBe(before + 1);

    const release = space.holdCommand("bot_list");
    try {
      history.back();
      await waitFor(() => expect(space.holds.bot_list).toHaveLength(0));
      expect(within(view.baseElement).getByRole("status")).toBeTruthy();
    } finally {
      release();
    }
    await waitFor(() =>
      expect(within(view.container).getByRole("button", { name: /Ada/ })).toBeTruthy(),
    );
    expect(location.pathname).toBe("/");
    expect(queryDialog(view)).toBeNull();
    expect(
      within(view.baseElement).queryByRole("heading", { level: 1, name: "Terminal signed in" }),
    ).toBeNull();
  });

  it("accepts the CLI's user_code alias for the terminal link", async () => {
    history.replaceState(null, "", "/device?user_code=WXYZ-9876");
    const view = renderApp();

    await waitFor(() => expect(within(view.baseElement).getByText("WXYZ-9876")).toBeTruthy());
    expect(view.baseElement.querySelectorAll("main")).toHaveLength(1);
    expect(location.pathname).toBe("/device");
    expect(view.baseElement.querySelector("form")).toBeNull();
  });

  it("opens terminal approval before the workspace and loads it before Sessions", async () => {
    history.replaceState(null, "", "/device?code=ABCD-2345");
    const view = localApp();

    await waitFor(() => expect(within(view.baseElement).getByText("ABCD-2345")).toBeTruthy());
    await waitFor(() => {
      expect(space.asked).toContain("device_preview");
    });
    expect(view.baseElement.querySelector("form")).toBeNull();
    expect(queryDialog(view)).toBeNull();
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
      expect(
        within(view.baseElement).getByRole("heading", { level: 1, name: "Terminal signed in" }),
      ).toBeTruthy(),
    );
    expect(location.pathname).toBe("/device");
    expect(location.search).toBe("");

    const release = space.holdCommand("bot_list");
    try {
      flush(() => fireEvent.click(button(view, "Manage in Sessions")));
      await waitFor(() => expect(space.holds.bot_list).toHaveLength(0));
      expect(within(view.baseElement).getByRole("status")).toBeTruthy();
      expect(queryDialog(view)).toBeNull();
    } finally {
      release();
    }
    await waitFor(() => expect(getDialog(view)).toBeTruthy());
    await waitFor(() => expect(space.asked).toContain("session_list"));
    expect(
      within(getDialog(view)).getAllByRole("heading", { level: 2, name: "Account & security" })
        .length,
    ).toBeGreaterThan(0);
    expect(
      within(view.baseElement).queryByRole("heading", { level: 1, name: "Terminal signed in" }),
    ).toBeNull();
    expect(space.asked).toContain("bot_list");
    expect(space.asked).toContain("chat_list");
    expect(space.asked).toContain("computer_list");
    expect(space.asked).toContain("preference_list");
    expect(location.pathname).toBe("/");
    expect(location.search).toBe("");
  });

  it("leaves Settings closed when the workspace read after approval fails", async () => {
    history.replaceState(null, "", "/device?code=ABCD-2345");
    const view = renderApp({
      deployment: { deployment_mode: "local", address_mode: "single_origin" },
    });
    await waitFor(() => expect(within(view.baseElement).getByText("ABCD-2345")).toBeTruthy());
    await waitFor(() => expect(button(view, "Allow").disabled).toBe(false));
    flush(() => fireEvent.click(button(view, "Allow")));
    await waitFor(() =>
      expect(
        within(view.baseElement).getByRole("heading", { level: 1, name: "Terminal signed in" }),
      ).toBeTruthy(),
    );

    space.refuse.provider_list = new Error("the workspace read failed");
    flush(() => fireEvent.click(button(view, "Manage in Sessions")));
    await waitFor(() =>
      expect(
        within(view.baseElement).getByRole("heading", {
          level: 2,
          name: "Could not read the Space",
        }),
      ).toBeTruthy(),
    );
    expect(queryDialog(view)).toBeNull();
    expect(
      within(view.baseElement).queryByRole("heading", { level: 1, name: "Terminal signed in" }),
    ).toBeNull();
    expect(location.pathname).toBe("/");
  });
});
