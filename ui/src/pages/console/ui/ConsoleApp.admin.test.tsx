import { fireEvent, render, waitFor, within } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { describe, expect, it, vi } from "vitest";
import ConsoleApp from "./ConsoleApp";
import {
  buttonByText,
  consoleAccountOf,
  consoleCapabilitiesOf,
  consoleSpaceOf,
  inputBySelector,
  mockHostApi,
  required,
  rowByText,
  setupConsoleTestEnv,
  type TestAccount,
  type TestAdminAccount,
  type TestAdminSpace,
} from "./ConsoleApp.testkit";

setupConsoleTestEnv();

describe("ConsoleApp administration", () => {
  const operator: TestAccount = consoleAccountOf({
    id: "operator-1",
    email: "operator@example.test",
    display_name: "Operator",
    is_operator: true,
    space_quota: 3,
  });
  const member: TestAdminAccount = consoleAccountOf({
    id: "account-2",
    email: "member@example.test",
    display_name: "Member",
    is_operator: false,
    space_quota: 2,
    status: "active",
  });

  it("shows Operators six keyboard-navigable Admin tabs in multi-Space mode", async () => {
    window.history.replaceState(null, "", "/admin");
    const fetchSpy = mockHostApi({ account: operator, admin: {} });
    const view = render(() => <ConsoleApp />);

    await waitFor(() =>
      expect(view.getByRole("tab", { name: "Account invitations" })).toBeTruthy(),
    );
    const tabs = [...view.baseElement.querySelectorAll<HTMLButtonElement>('[role="tab"]')];
    expect(tabs.map((tab) => tab.textContent?.trim())).toEqual([
      "Account invitations",
      "Accounts",
      "Spaces",
      "Models",
      "Credits",
      "System",
    ]);
    expect(tabs[0]?.getAttribute("aria-selected")).toBe("true");
    expect(
      fetchSpy.mock.calls.some(
        ([url, init]) => String(url) === "/api/host/invitations" && init?.method === "GET",
      ),
    ).toBe(true);
    expect(fetchSpy.mock.calls.some(([url]) => String(url) === "/api/host/admin/accounts")).toBe(
      false,
    );
    expect(fetchSpy.mock.calls.some(([url]) => String(url) === "/api/host/admin/spaces")).toBe(
      false,
    );
    expect(view.queryByRole("tab", { name: "Plugins" })).toBeNull();

    flush(() =>
      fireEvent.keyDown(required(tabs[0], "the Account invitations tab is missing"), {
        key: "ArrowRight",
      }),
    );
    await waitFor(() => expect(tabs[1]?.getAttribute("aria-selected")).toBe("true"));
    expect(document.activeElement).toBe(tabs[1]);
    await waitFor(() =>
      expect(
        fetchSpy.mock.calls.some(
          ([url, init]) => String(url) === "/api/host/admin/accounts" && init?.method === "GET",
        ),
      ).toBe(true),
    );
    flush(() =>
      fireEvent.keyDown(required(tabs[1], "the Accounts tab is missing"), { key: "End" }),
    );
    await waitFor(() => expect(tabs[5]?.getAttribute("aria-selected")).toBe("true"));
    expect(document.activeElement).toBe(tabs[5]);
    await waitFor(() =>
      expect(
        fetchSpy.mock.calls.some(
          ([url, init]) => String(url) === "/api/host/admin/system" && init?.method === "GET",
        ),
      ).toBe(true),
    );
  });

  it("shows the Plugins tab when the Control Plane offers it", async () => {
    window.history.replaceState(null, "", "/console/admin");
    mockHostApi({
      account: operator,
      auth: {
        consoleCapabilities: consoleCapabilitiesOf({
          administration: {
            accounts: true,
            admission: true,
            account_invitations: true,
            spaces: true,
            models: true,
            plugins: true,
            credits: true,
            hosted_compute: false,
            system: true,
          },
        }),
      },
      admin: {},
    });
    const view = render(() => <ConsoleApp />);

    await waitFor(() => expect(view.getByRole("tab", { name: "Plugins" })).toBeTruthy());
    const tabs = [...view.baseElement.querySelectorAll<HTMLButtonElement>('[role="tab"]')];
    expect(tabs.map((tab) => tab.textContent?.trim())).toEqual([
      "Account invitations",
      "Accounts",
      "Spaces",
      "Models",
      "Plugins",
      "Credits",
      "System",
    ]);

    flush(() => fireEvent.click(view.getByRole("tab", { name: "Plugins" })));
    await waitFor(() => expect(window.location.pathname).toBe("/console/admin/plugins"));
    await waitFor(() => expect(view.baseElement.textContent).toContain("Catalog & defaults"));
    expect(view.getByRole("tab", { name: "Plugins" }).getAttribute("aria-selected")).toBe("true");
  });

  it("refuses a non-Operator without requesting Admin data", async () => {
    window.history.replaceState(null, "", "/admin");
    const fetchSpy = mockHostApi({
      account: { ...member, id: "member-1", email: "viewer@example.test" },
      admin: {},
    });
    const view = render(() => <ConsoleApp />);

    await waitFor(() => expect(view.baseElement.textContent).toContain("Operator access required"));
    expect(view.baseElement.textContent).toContain("Your Spaces");
    expect(view.baseElement.querySelector('[role="tab"]')).toBeNull();
    for (const [url] of fetchSpy.mock.calls) {
      expect(String(url)).not.toContain("/api/host/admin/");
    }
  });

  it("loads each Administration tab's data when entered from Your Spaces", async () => {
    window.history.replaceState(null, "", "/console/spaces");
    const fetchSpy = mockHostApi({ account: operator, admin: {} });
    const view = render(() => <ConsoleApp />);

    await waitFor(() => expect(view.getByRole("heading", { name: "Your Spaces" })).toBeTruthy());
    flush(() => fireEvent.click(view.getByRole("link", { name: "Administration" })));
    await waitFor(() => expect(window.location.pathname).toBe("/console/admin/invitations"));
    await waitFor(() =>
      expect(
        fetchSpy.mock.calls.some(
          ([url, init]) => String(url) === "/api/host/invitations" && init?.method === "GET",
        ),
      ).toBe(true),
    );
    expect(fetchSpy.mock.calls.some(([url]) => String(url) === "/api/host/admin/accounts")).toBe(
      false,
    );
    expect(fetchSpy.mock.calls.some(([url]) => String(url) === "/api/host/admin/spaces")).toBe(
      false,
    );

    const tabs: [string, string, string][] = [
      ["Accounts", "accounts", "/api/host/admin/accounts"],
      ["Spaces", "spaces", "/api/host/admin/spaces"],
      ["Models", "models", "/api/host/admin/models"],
      ["Credits", "credits", "/api/host/admin/credits"],
      ["System", "system", "/api/host/admin/system"],
    ];
    for (const [label, tab, endpoint] of tabs) {
      flush(() => fireEvent.click(view.getByRole("tab", { name: label })));
      await waitFor(() => expect(window.location.pathname).toBe(`/console/admin/${tab}`));
      await waitFor(() =>
        expect(
          fetchSpy.mock.calls.some(
            ([url, init]) => String(url) === endpoint && init?.method === "GET",
          ),
        ).toBe(true),
      );
      expect(view.getByRole("tab", { name: label }).getAttribute("aria-selected")).toBe("true");
    }
  });

  it("loads the Administration tab named by a history entry", async () => {
    window.history.replaceState(null, "", "/console/spaces");
    const fetchSpy = mockHostApi({ account: operator, admin: {} });
    const view = render(() => <ConsoleApp />);
    await waitFor(() => expect(view.getByRole("heading", { name: "Your Spaces" })).toBeTruthy());

    window.history.pushState(null, "", "/console/admin/accounts");
    window.dispatchEvent(new PopStateEvent("popstate"));
    await waitFor(() =>
      expect(view.getByRole("tab", { name: "Accounts" }).getAttribute("aria-selected")).toBe(
        "true",
      ),
    );
    await waitFor(() =>
      expect(
        fetchSpy.mock.calls.some(
          ([url, init]) => String(url) === "/api/host/admin/accounts" && init?.method === "GET",
        ),
      ).toBe(true),
    );

    window.history.pushState(null, "", "/console/admin/spaces");
    window.dispatchEvent(new PopStateEvent("popstate"));
    await waitFor(() =>
      expect(view.getByRole("tab", { name: "Spaces" }).getAttribute("aria-selected")).toBe("true"),
    );
    await waitFor(() =>
      expect(
        fetchSpy.mock.calls.some(
          ([url, init]) => String(url) === "/api/host/admin/spaces" && init?.method === "GET",
        ),
      ).toBe(true),
    );
  });

  it("keeps the full Account identifier available while showing the compact table ID", async () => {
    window.history.replaceState(null, "", "/admin");
    mockHostApi({ account: operator, admin: { accounts: [member] } });
    const view = render(() => <ConsoleApp />);

    await waitFor(() => expect(view.getByRole("tab", { name: "Accounts" })).toBeTruthy());
    flush(() => fireEvent.click(view.getByRole("tab", { name: "Accounts" })));
    await waitFor(() => expect(view.baseElement.textContent).toContain(member.email));

    const row = rowByText(view.baseElement, member.email);
    const id = row.querySelector<HTMLElement>(".host__account-id");
    expect(id?.textContent).toBe(member.id);
    expect(id?.getAttribute("title")).toBeNull();
    vi.useFakeTimers();
    try {
      const anchor = id?.parentElement ?? (id as HTMLElement);
      fireEvent.mouseEnter(anchor);
      vi.advanceTimersByTime(400);
      flush();
      expect(document.querySelector('[role="tooltip"]')?.textContent).toBe(member.id);
      fireEvent.mouseLeave(anchor);
      flush();
    } finally {
      vi.useRealTimers();
    }
    expect(row.querySelector(".host__email")?.textContent).toBe(member.email);
  });

  it("confirms Account disable and resume PATCHes and updates the row", async () => {
    window.history.replaceState(null, "", "/admin");
    const fetchSpy = mockHostApi({
      account: operator,
      admin: {
        accounts: [
          { ...operator, status: "active" },
          consoleAccountOf({
            id: "operator-2",
            email: "other-operator@example.test",
            display_name: "Other Operator",
            is_operator: true,
            space_quota: 1,
            status: "active",
          }),
          member,
        ],
      },
    });
    const view = render(() => <ConsoleApp />);

    await waitFor(() => expect(view.getByRole("tab", { name: "Accounts" })).toBeTruthy());
    flush(() => fireEvent.click(view.getByRole("tab", { name: "Accounts" })));
    await waitFor(() => expect(view.baseElement.textContent).toContain(member.email));

    const protectedRow = rowByText(view.baseElement, operator.email);
    expect(protectedRow.querySelector(".host__account-actions button")).toBeNull();
    expect(protectedRow.textContent).toContain("This is your Account");
    const otherOperatorRow = rowByText(view.baseElement, "other-operator@example.test");
    expect(otherOperatorRow.querySelector(".host__account-actions button")).toBeNull();
    expect(otherOperatorRow.textContent).toContain("Operator Accounts cannot be disabled");

    const row = rowByText(view.baseElement, member.email);
    const disable = required(
      row.querySelector(".host__account-actions button"),
      "the Disable action is missing",
    );
    flush(() => fireEvent.click(disable));
    const confirmDisable = required(
      buttonByText(row, "Confirm disable"),
      "the disable confirmation is missing",
    );
    expect(
      fetchSpy.mock.calls.some(([url]) => String(url).includes("/api/host/admin/accounts/")),
    ).toBe(false);

    flush(() => fireEvent.click(confirmDisable));
    await waitFor(() =>
      expect(rowByText(view.baseElement, member.email).textContent).toContain("Disabled"),
    );
    expect(view.baseElement.textContent).toContain("member@example.test was disabled.");
    expect(fetchSpy).toHaveBeenCalledWith(
      `/api/host/admin/accounts/${member.id}`,
      expect.objectContaining({ method: "PATCH", body: JSON.stringify({ disabled: true }) }),
    );

    const resume = required(
      rowByText(view.baseElement, member.email).querySelector(".host__account-actions button"),
      "the Resume action is missing",
    );
    flush(() => fireEvent.click(resume));
    const confirmResume = required(
      buttonByText(rowByText(view.baseElement, member.email), "Confirm resume"),
      "the resume confirmation is missing",
    );
    flush(() => fireEvent.click(confirmResume));
    await waitFor(() =>
      expect(rowByText(view.baseElement, member.email).textContent).toContain("Active"),
    );
    expect(fetchSpy).toHaveBeenCalledWith(
      `/api/host/admin/accounts/${member.id}`,
      expect.objectContaining({ method: "PATCH", body: JSON.stringify({ disabled: false }) }),
    );
  });

  it("edits an Account's Space quota inline with Cancel on the left", async () => {
    window.history.replaceState(null, "", "/admin");
    const fetchSpy = mockHostApi({ account: operator, admin: { accounts: [member] } });
    const view = render(() => <ConsoleApp />);

    await waitFor(() => expect(view.getByRole("tab", { name: "Accounts" })).toBeTruthy());
    flush(() => fireEvent.click(view.getByRole("tab", { name: "Accounts" })));
    await waitFor(() => expect(view.baseElement.textContent).toContain(member.email));

    let row = rowByText(view.baseElement, member.email);
    flush(() =>
      fireEvent.click(
        within(row).getByRole("button", { name: `Edit Space quota for ${member.email}` }),
      ),
    );
    row = rowByText(view.baseElement, member.email);
    const input = inputBySelector(row, 'input[type="number"]');
    expect(input.getAttribute("aria-label")).toBe(`Space quota for ${member.email}`);
    flush(() => fireEvent.input(input, { target: { value: "101" } }));
    expect(input.getAttribute("aria-invalid")).toBe("true");
    expect(row.querySelector('[role="alert"]')?.textContent).toContain("0 to 100");
    const actions = [...row.querySelectorAll<HTMLButtonElement>(".host__quota-actions button")];
    expect(actions.map((button) => button.textContent?.trim())).toEqual(["Cancel", "Save"]);
    expect(required(actions[1], "the quota Save action is missing").disabled).toBe(true);
    flush(() => fireEvent.click(required(actions[0], "the quota Cancel action is missing")));
    expect(
      rowByText(view.baseElement, member.email).querySelector('input[type="number"]'),
    ).toBeNull();
    expect(fetchSpy.mock.calls.some(([, init]) => init?.method === "PATCH")).toBe(false);

    row = rowByText(view.baseElement, member.email);
    flush(() =>
      fireEvent.click(
        within(row).getByRole("button", { name: `Edit Space quota for ${member.email}` }),
      ),
    );
    row = rowByText(view.baseElement, member.email);
    const again = inputBySelector(row, 'input[type="number"]');
    flush(() => fireEvent.input(again, { target: { value: "5" } }));
    const save = required(buttonByText(row, "Save"), "the quota Save action is missing");
    expect(save.disabled).toBe(false);
    flush(() => fireEvent.click(save));
    await waitFor(() => expect(view.baseElement.textContent).toContain("is now 5"));
    expect(fetchSpy).toHaveBeenCalledWith(
      `/api/host/admin/accounts/${member.id}`,
      expect.objectContaining({ method: "PATCH", body: JSON.stringify({ space_quota: 5 }) }),
    );
    await waitFor(() => {
      const current = rowByText(view.baseElement, member.email);
      expect(current.querySelector('input[type="number"]')).toBeNull();
      expect(current.textContent).toContain("5");
    });
  });

  it("clears an armed Account action after visiting another Admin tab", async () => {
    window.history.replaceState(null, "", "/admin");
    mockHostApi({ account: operator, admin: { accounts: [member] } });
    const view = render(() => <ConsoleApp />);

    await waitFor(() => expect(view.getByRole("tab", { name: "Accounts" })).toBeTruthy());
    flush(() => fireEvent.click(view.getByRole("tab", { name: "Accounts" })));
    await waitFor(() => expect(view.baseElement.textContent).toContain(member.email));
    const disable = required(
      rowByText(view.baseElement, member.email).querySelector(".host__account-actions button"),
      "the Disable action is missing",
    );
    flush(() => fireEvent.click(disable));
    expect(
      rowByText(view.baseElement, member.email).querySelector(".inline-confirm"),
    ).not.toBeNull();

    flush(() => fireEvent.click(view.getByRole("tab", { name: "Spaces" })));
    flush(() => fireEvent.click(view.getByRole("tab", { name: "Accounts" })));
    await waitFor(() => expect(view.baseElement.textContent).toContain(member.email));
    const again = required(
      rowByText(view.baseElement, member.email).querySelector(".host__account-actions button"),
      "the Disable action is missing",
    );
    expect(again.textContent?.trim()).toBe("Disable");
  });

  it("confirms Authenticator resets for other Accounts and updates the row", async () => {
    window.history.replaceState(null, "", "/admin");
    const otherOperator = consoleAccountOf({
      id: "operator-2",
      email: "other-operator@example.test",
      display_name: "Other Operator",
      is_operator: true,
      space_quota: 1,
      status: "active",
      has_authenticator: true,
    });
    const fetchSpy = mockHostApi({
      account: operator,
      admin: {
        accounts: [
          { ...operator, status: "active", has_authenticator: true },
          otherOperator,
          { ...member, has_authenticator: true },
        ],
      },
    });
    const view = render(() => <ConsoleApp />);

    await waitFor(() => expect(view.getByRole("tab", { name: "Accounts" })).toBeTruthy());
    flush(() => fireEvent.click(view.getByRole("tab", { name: "Accounts" })));
    await waitFor(() => expect(view.baseElement.textContent).toContain(member.email));

    const selfRow = rowByText(view.baseElement, operator.email);
    expect(selfRow.textContent).toContain("Authenticator on");
    expect(selfRow.querySelector(".host__account-actions button")).toBeNull();

    const otherOperatorRow = rowByText(view.baseElement, otherOperator.email);
    expect(otherOperatorRow.textContent).toContain("Operator Accounts cannot be disabled");
    expect(buttonByText(otherOperatorRow, "Reset Authenticator")).toBeDefined();

    const memberRow = rowByText(view.baseElement, member.email);
    expect(memberRow.textContent).toContain("Authenticator on");
    const resetButton = required(
      buttonByText(memberRow, "Reset Authenticator"),
      "the Reset Authenticator action is missing",
    );
    flush(() => fireEvent.click(resetButton));
    const confirmReset = required(
      buttonByText(memberRow, "Confirm reset"),
      "the reset confirmation is missing",
    );
    expect(fetchSpy.mock.calls.some(([url]) => String(url).includes("/reset-authenticator"))).toBe(
      false,
    );

    flush(() => fireEvent.click(confirmReset));
    await waitFor(() =>
      expect(rowByText(view.baseElement, member.email).textContent).not.toContain(
        "Authenticator on",
      ),
    );
    expect(view.baseElement.textContent).toContain(`Authenticator reset for ${member.email}.`);
    expect(
      buttonByText(rowByText(view.baseElement, member.email), "Reset Authenticator"),
    ).toBeUndefined();
    expect(fetchSpy).toHaveBeenCalledWith(
      `/api/host/admin/accounts/${member.id}/reset-authenticator`,
      expect.objectContaining({ method: "POST" }),
    );
  });

  it("confirms Space disable and resume PATCHes and updates the row", async () => {
    window.history.replaceState(null, "", "/admin");
    const space: TestAdminSpace = consoleSpaceOf({
      owner_account_id: member.id,
      owner_email: member.email,
    });
    const fetchSpy = mockHostApi({
      account: operator,
      admin: {
        accounts: [member],
        spaces: [space],
      },
    });
    const view = render(() => <ConsoleApp />);

    await waitFor(() => expect(view.getByRole("tab", { name: "Spaces" })).toBeTruthy());
    flush(() => fireEvent.click(view.getByRole("tab", { name: "Spaces" })));
    await waitFor(() => expect(view.baseElement.textContent).toContain("work.example.test"));

    const row = rowByText(view.baseElement, space.name);
    const disable = required(row.querySelector("button"), "the Disable action is missing");
    flush(() => fireEvent.click(disable));
    const confirmDisable = required(
      buttonByText(row, "Confirm disable"),
      "the disable confirmation is missing",
    );
    expect(
      fetchSpy.mock.calls.some(([url]) => String(url).includes("/api/host/admin/spaces/")),
    ).toBe(false);

    flush(() => fireEvent.click(confirmDisable));
    await waitFor(() =>
      expect(rowByText(view.baseElement, space.name).textContent).toContain("Disabled"),
    );
    expect(view.baseElement.textContent).toContain("Work was disabled.");
    expect(fetchSpy).toHaveBeenCalledWith(
      `/api/host/admin/spaces/${space.id}`,
      expect.objectContaining({ method: "PATCH", body: JSON.stringify({ disabled: true }) }),
    );

    const resume = required(
      rowByText(view.baseElement, space.name).querySelector("button"),
      "the Resume action is missing",
    );
    flush(() => fireEvent.click(resume));
    const confirmResume = required(
      buttonByText(rowByText(view.baseElement, space.name), "Confirm resume"),
      "the resume confirmation is missing",
    );
    flush(() => fireEvent.click(confirmResume));
    await waitFor(() =>
      expect(rowByText(view.baseElement, space.name).textContent).toContain("Active"),
    );
    expect(fetchSpy).toHaveBeenCalledWith(
      `/api/host/admin/spaces/${space.id}`,
      expect.objectContaining({ method: "PATCH", body: JSON.stringify({ disabled: false }) }),
    );
  });

  it("shows deleted Spaces with their deletion time and only a Restore action", async () => {
    window.history.replaceState(null, "", "/admin");
    const deletedAt = new Date(2026, 11, 4, 1, 2, 3).getTime() * 1_000;
    const deleted: TestAdminSpace = consoleSpaceOf({
      id: "space-deleted",
      owner_account_id: member.id,
      address: "deleted",
      name: "Deleted Space",
      owner_email: member.email,
      status: "deleted",
      deleted_at: deletedAt,
    });
    const active: TestAdminSpace = {
      ...deleted,
      id: "space-active",
      address: "active",
      name: "Active Space",
      status: "active",
      deleted_at: undefined,
    };
    const disabled: TestAdminSpace = {
      ...deleted,
      id: "space-disabled",
      address: "disabled",
      name: "Disabled Space",
      status: "disabled",
      deleted_at: undefined,
    };
    mockHostApi({ account: operator, admin: { spaces: [deleted, active, disabled] } });
    const view = render(() => <ConsoleApp />);

    await waitFor(() => expect(view.getByRole("tab", { name: "Spaces" })).toBeTruthy());
    flush(() => fireEvent.click(view.getByRole("tab", { name: "Spaces" })));
    await waitFor(() => expect(view.baseElement.textContent).toContain(deleted.name));

    const deletedRow = rowByText(view.baseElement, deleted.name);
    expect(deletedRow.querySelector(".host__status")?.textContent?.trim()).toBe("Deleted");
    const deletedTime = new Intl.DateTimeFormat("en-US", {
      dateStyle: "medium",
      timeStyle: "short",
      hourCycle: "h23",
    }).format(new Date(deletedAt / 1_000));
    expect(deletedRow.textContent).toContain(`Deleted ${deletedTime}`);
    expect(
      required(buttonByText(deletedRow, "Restore"), "the Restore action is missing").getAttribute(
        "aria-label",
      ),
    ).toBe(`Restore Space ${deleted.name}`);
    expect(
      required(
        buttonByText(deletedRow, "Release address"),
        "the Release address action is missing",
      ).getAttribute("aria-label"),
    ).toBe(`Release sealed address ${deleted.address}`);
    for (const action of ["Disable", "Resume", "Pause"]) {
      expect(buttonByText(deletedRow, action)).toBeUndefined();
    }

    const activeRow = rowByText(view.baseElement, active.name);
    expect(buttonByText(activeRow, "Disable")).toBeTruthy();
    expect(buttonByText(activeRow, "Restore")).toBeUndefined();
    const disabledRow = rowByText(view.baseElement, disabled.name);
    expect(buttonByText(disabledRow, "Resume")).toBeTruthy();
    expect(buttonByText(disabledRow, "Restore")).toBeUndefined();
  });

  it("reports expired retention after a restore 404 and refreshes Admin Spaces", async () => {
    window.history.replaceState(null, "", "/admin");
    const deleted: TestAdminSpace = consoleSpaceOf({
      id: "space-deleted",
      owner_account_id: member.id,
      address: "deleted",
      name: "Deleted Space",
      owner_email: member.email,
      status: "deleted",
      deleted_at: new Date(2026, 11, 4, 1, 2, 3).getTime() * 1_000,
    });
    const fetchSpy = mockHostApi({
      account: operator,
      admin: {
        spaces: [deleted],
        spaceRestoreStatus: 404,
      },
    });
    const view = render(() => <ConsoleApp />);

    await waitFor(() => expect(view.getByRole("tab", { name: "Spaces" })).toBeTruthy());
    flush(() => fireEvent.click(view.getByRole("tab", { name: "Spaces" })));
    await waitFor(() => expect(view.baseElement.textContent).toContain(deleted.name));
    const restore = required(
      buttonByText(rowByText(view.baseElement, deleted.name), "Restore"),
      "the Restore action is missing",
    );
    flush(() => fireEvent.click(restore));
    flush(() =>
      fireEvent.click(
        required(
          buttonByText(rowByText(view.baseElement, deleted.name), "Confirm restore"),
          "the restore confirmation is missing",
        ),
      ),
    );

    await waitFor(() =>
      expect(view.baseElement.textContent).toContain(
        "The retention period has passed or this Space has been cleared.",
      ),
    );
    expect(fetchSpy).toHaveBeenCalledWith(
      `/api/host/admin/spaces/${deleted.id}/restore`,
      expect.objectContaining({ method: "POST" }),
    );
    expect(
      fetchSpy.mock.calls.filter(
        ([url, init]) =>
          String(url) === "/api/host/admin/spaces" && (init?.method ?? "GET") === "GET",
      ),
    ).toHaveLength(2);
    await waitFor(() => expect(view.baseElement.textContent).not.toContain(deleted.name));
    expect(buttonByText(view.baseElement, "Restore")).toBeUndefined();
  });

  it("links Operators to Administration from the Console navigation", async () => {
    const fetchSpy = mockHostApi({ account: operator, admin: {} });
    const view = render(() => <ConsoleApp />);

    await waitFor(() => expect(view.getByRole("heading", { name: "Your Spaces" })).toBeTruthy());
    const admin = required(
      view.baseElement.querySelector('nav a[href^="/console/admin"]'),
      "the Administration link is missing",
    );
    expect(admin.textContent?.trim()).toBe("Administration");
    expect(view.baseElement.textContent).not.toContain("Generate invitation");
    expect(fetchSpy.mock.calls.some(([url]) => String(url) === "/api/host/invitations")).toBe(
      false,
    );
  });

  it("manages Deployment Models pricing, publishing, and global pause in Admin", async () => {
    window.history.replaceState(null, "", "/admin");
    const fetchSpy = mockHostApi({ account: operator, admin: {} });
    const view = render(() => <ConsoleApp />);

    await waitFor(() => expect(view.getByRole("tab", { name: "Models" })).toBeTruthy());
    flush(() => fireEvent.click(view.getByRole("tab", { name: "Models" })));
    await waitFor(() => expect(view.baseElement.textContent).toContain("GPT-4o mini"));
    expect(
      rowByText(view.baseElement, "GPT-4o mini").querySelector(".host__badge.badge"),
    ).toBeTruthy();

    // Unpriced Model cannot be published until pricing is configured.
    const modelRow = rowByText(view.baseElement, "GPT-4o mini");
    const publishBefore = required(
      buttonByText(modelRow, "Publish"),
      "the Publish button is missing",
    );
    expect(publishBefore.disabled).toBe(true);

    // The Model config dialog's pricing unlocks publishing.
    flush(() =>
      fireEvent.click(within(modelRow).getByRole("button", { name: "Edit GPT-4o mini" })),
    );
    const dialog = required(
      document.querySelector<HTMLElement>(".dialog"),
      "the Model configuration dialog is missing",
    );
    flush(() =>
      fireEvent.input(inputBySelector(dialog, 'input[name="admin_model_pricing_input"]'), {
        target: { value: "0.15" },
      }),
    );
    flush(() =>
      fireEvent.input(inputBySelector(dialog, 'input[name="admin_model_pricing_output"]'), {
        target: { value: "0.60" },
      }),
    );
    flush(() =>
      fireEvent.click(required(buttonByText(dialog, "Save"), "the Save button is missing")),
    );
    await waitFor(() =>
      expect(fetchSpy).toHaveBeenCalledWith(
        "/api/host/admin/models/hm-1",
        expect.objectContaining({ method: "PATCH" }),
      ),
    );
    await waitFor(() =>
      expect(buttonByText(rowByText(view.baseElement, "GPT-4o mini"), "Publish")?.disabled).toBe(
        false,
      ),
    );

    // The same dialog edits specs and capabilities. A spec-only save omits the
    // price schedule, so hidden rates survive.
    flush(() =>
      fireEvent.click(
        within(rowByText(view.baseElement, "GPT-4o mini")).getByRole("button", {
          name: "Edit GPT-4o mini",
        }),
      ),
    );
    const specDialog = required(document.querySelector<HTMLElement>(".dialog"), "dialog");
    flush(() =>
      fireEvent.input(inputBySelector(specDialog, 'input[name="admin_model_context_limit"]'), {
        target: { value: "64000" },
      }),
    );
    flush(() =>
      fireEvent.input(inputBySelector(specDialog, 'input[name="admin_model_max_output"]'), {
        target: { value: "8192" },
      }),
    );
    flush(() =>
      fireEvent.click(inputBySelector(specDialog, 'input[name="admin_model_reads_images"]')),
    );
    flush(() => fireEvent.click(required(buttonByText(specDialog, "Save"), "Save")));
    await waitFor(() =>
      expect(fetchSpy).toHaveBeenCalledWith(
        "/api/host/admin/models/hm-1",
        expect.objectContaining({ method: "PATCH" }),
      ),
    );
    const specPatch = fetchSpy.mock.calls
      .filter(
        ([url, init]) => String(url) === "/api/host/admin/models/hm-1" && init?.method === "PATCH",
      )
      .at(-1);
    const specBody = JSON.parse(String(specPatch?.[1]?.body)) as Record<string, unknown>;
    expect(specBody.context_limit).toBe(64_000);
    expect(specBody.max_output).toBe(8_192);
    expect("pricing" in specBody).toBe(false);
    await waitFor(() => expect(document.querySelector(".dialog")).toBeNull());

    // Global emergency pause requires inline confirmation.
    flush(() =>
      fireEvent.click(
        required(buttonByText(view.baseElement, "Pause globally"), "Pause globally missing"),
      ),
    );
    flush(() =>
      fireEvent.click(
        required(buttonByText(view.baseElement, "Confirm pause"), "Confirm pause missing"),
      ),
    );
    await waitFor(() =>
      expect(view.baseElement.textContent).toContain("Deployment Models are paused globally"),
    );
  });

  it("fetches hosted Provider Models via ProviderConnectForm and connects only the selected ones", async () => {
    window.history.replaceState(null, "", "/admin");
    const fetchSpy = mockHostApi({ account: operator, admin: {} });
    const view = render(() => <ConsoleApp />);

    await waitFor(() => expect(view.getByRole("tab", { name: "Models" })).toBeTruthy());
    flush(() => fireEvent.click(view.getByRole("tab", { name: "Models" })));
    await waitFor(() =>
      expect(buttonByText(view.baseElement, "Add Deployment Provider")).toBeTruthy(),
    );
    flush(() =>
      fireEvent.click(
        required(buttonByText(view.baseElement, "Add Deployment Provider"), "Add Provider button"),
      ),
    );
    await waitFor(() => expect(buttonByText(view.baseElement, "Custom endpoint")).toBeTruthy());
    flush(() =>
      fireEvent.click(
        required(buttonByText(view.baseElement, "Custom endpoint"), "Custom endpoint button"),
      ),
    );
    flush(() =>
      fireEvent.input(inputBySelector(view.baseElement, 'input[name="base_url"]'), {
        target: { value: "https://gateway.example.test/v1" },
      }),
    );
    flush(() =>
      fireEvent.input(inputBySelector(view.baseElement, 'input[name="api_key"]'), {
        target: { value: "sk-custom-secret" },
      }),
    );
    flush(() =>
      fireEvent.click(
        required(buttonByText(view.baseElement, "Fetch available models"), "fetch button"),
      ),
    );
    await waitFor(() => expect(view.getByText("Atlas")).toBeTruthy());
    // Uncheck Borealis so only Atlas is sent in selected_models.
    const checkboxes = Array.from(
      view.baseElement.querySelectorAll<HTMLInputElement>('input[type="checkbox"]'),
    );
    const borealisBox = checkboxes.find((box) =>
      box.closest("label")?.textContent?.includes("Borealis"),
    );
    if (borealisBox?.checked) {
      flush(() => fireEvent.click(borealisBox));
    }
    const submitBtn = required(
      view.baseElement.querySelector<HTMLButtonElement>('form button[type="submit"]'),
      "connect submit button",
    );
    flush(() => fireEvent.click(submitBtn));
    await waitFor(() =>
      expect(fetchSpy).toHaveBeenCalledWith(
        "/api/host/admin/providers",
        expect.objectContaining({ method: "POST" }),
      ),
    );
    const addCall = fetchSpy.mock.calls.find(
      ([url, init]) => String(url) === "/api/host/admin/providers" && init?.method === "POST",
    );
    const body = JSON.parse(String(addCall?.[1]?.body)) as {
      discover?: boolean;
      selected_models?: string[];
      publish_all_priced?: boolean;
      models?: unknown;
    };
    expect(body.discover).toBe(true);
    expect(body.selected_models).toEqual(["atlas"]);
    expect(body.publish_all_priced).toBe(true);
    expect(body.models).toBeUndefined();
  });

  it("reconciles a cross-tab switch to a non-Operator Account after an admin 403", async () => {
    window.history.replaceState(null, "", "/console/admin/models");
    let currentAccount: TestAccount = operator;
    vi.spyOn(globalThis, "fetch").mockImplementation(async (input) => {
      const path = String(input);
      if (path === "/api/host/config") {
        return new Response(
          JSON.stringify({
            initialized: true,
            ux_mode: "multi",
            address_mode: "subdomain",
            require_email: true,
            email_delivery: false,
            email_otp_enabled: false,
            passkey_enabled: false,
            root_origin: "https://neha.bot",
            domain: "neha.bot",
            external_providers: [],
            account: currentAccount,
            console: {
              default_section: "spaces",
              spaces: { visible: true, can_create: true },
              invitations: { received: false, can_join_by_link: true, pending_count: 0 },
              account: {
                credentials: true,
                email: true,
                external_identities: false,
                sessions: true,
                devices: true,
              },
              ...(currentAccount.is_operator
                ? {
                    administration: {
                      accounts: true,
                      admission: true,
                      account_invitations: true,
                      spaces: true,
                      models: true,
                      plugins: true,
                      credits: true,
                      hosted_compute: false,
                      system: true,
                    },
                  }
                : {}),
            },
          }),
          { status: 200, headers: { "content-type": "application/json" } },
        );
      }
      if (path === "/api/host/spaces") {
        return new Response(JSON.stringify({ spaces: [] }), {
          status: 200,
          headers: { "content-type": "application/json" },
        });
      }
      if (path === "/api/host/admin/providers" || path === "/api/host/admin/models") {
        // Simulate another tab having signed into a non-Operator Account.
        currentAccount = member;
        return new Response(
          JSON.stringify({
            code: "forbidden",
            message: "only an Operator manages Deployment Providers",
          }),
          { status: 403, headers: { "content-type": "application/json" } },
        );
      }
      if (path === "/api/host/admin/catalog") {
        return new Response(JSON.stringify({ vendors: [] }), {
          status: 403,
          headers: { "content-type": "application/json" },
        });
      }
      return new Response(JSON.stringify({}), {
        status: 200,
        headers: { "content-type": "application/json" },
      });
    });

    const view = render(() => <ConsoleApp />);
    // After the 403 triggers config reconciliation, the stale Operator UI must
    // clear and display the real non-Operator session instead of sticking on
    // "only an Operator manages Deployment Providers".
    await waitFor(() => expect(view.baseElement.textContent).toContain("Operator access required"));
    expect(view.baseElement.textContent).not.toContain(
      "only an Operator manages Deployment Providers",
    );
  });

  it("keeps the catalog scale editor hidden when the Models read fails", async () => {
    window.history.replaceState(null, "", "/console/admin/models");
    mockHostApi({
      account: operator,
      admin: {},
      routes: [
        ({ path }) => {
          if (path === "/api/host/admin/providers" || path === "/api/host/admin/models") {
            return new Response(
              JSON.stringify({ code: "internal", message: "Models are unavailable" }),
              { status: 500, headers: { "content-type": "application/json" } },
            );
          }
          return undefined;
        },
      ],
    });

    const view = render(() => <ConsoleApp />);
    await waitFor(() => expect(view.baseElement.textContent).toContain("Models are unavailable"));
    expect(view.baseElement.textContent).not.toContain("Catalog pricing scale");
    expect(view.baseElement.querySelector('input[name="catalog_credits_per_usd"]')).toBeNull();
    expect(view.getByRole("button", { name: "Try again" })).toBeTruthy();
  });

  it("lets an Operator edit, refresh, and add models on a connected Deployment Provider card", async () => {
    window.history.replaceState(null, "", "/console/admin/models");
    const fetchSpy = mockHostApi({
      account: operator,
      admin: {},
    });

    const view = render(() => <ConsoleApp />);
    await waitFor(() => expect(view.baseElement.textContent).toContain("OpenAI Hosted"));
    expect(view.baseElement.textContent).toContain("GPT-4o mini");
    expect(inputBySelector(view.baseElement, 'input[name="catalog_credits_per_usd"]').value).toBe(
      "1000",
    );

    // Edit the provider protocol and name inline.
    flush(() => fireEvent.click(required(buttonByText(view.baseElement, "Edit"), "Edit button")));
    flush(() =>
      fireEvent.input(inputBySelector(view.baseElement, 'input[name="edit_provider_name"]'), {
        target: { value: "Primary Gateway" },
      }),
    );
    flush(() =>
      fireEvent.change(
        required(
          view.baseElement.querySelector<HTMLSelectElement>(
            'select[name="edit_provider_protocol"]',
          ),
          "protocol select",
        ),
        { target: { value: "openai_responses" } },
      ),
    );
    flush(() => fireEvent.click(required(buttonByText(view.baseElement, "Save"), "Save button")));
    await waitFor(() =>
      expect(fetchSpy).toHaveBeenCalledWith(
        "/api/host/admin/providers/hp-1",
        expect.objectContaining({ method: "PATCH" }),
      ),
    );
    await waitFor(() => {
      const btn = buttonByText(view.baseElement, "Refresh models") as HTMLButtonElement | undefined;
      expect(btn).toBeTruthy();
      expect(btn?.disabled).toBe(false);
    });

    // Refresh models on the provider card.
    flush(() =>
      fireEvent.click(required(buttonByText(view.baseElement, "Refresh models"), "Refresh button")),
    );
    await waitFor(() =>
      expect(fetchSpy).toHaveBeenCalledWith(
        "/api/host/admin/providers/hp-1/refresh",
        expect.objectContaining({ method: "POST" }),
      ),
    );
    await waitFor(() => {
      const btn = buttonByText(view.baseElement, "Add model") as HTMLButtonElement | undefined;
      expect(btn).toBeTruthy();
      expect(btn?.disabled).toBe(false);
    });

    // Add a free published model manually to the connected provider card.
    flush(() =>
      fireEvent.click(required(buttonByText(view.baseElement, "Add model"), "Add model button")),
    );
    flush(() =>
      fireEvent.input(
        inputBySelector(view.baseElement, 'input[name="add_deployment_model_name"]'),
        { target: { value: "deepseek-chat" } },
      ),
    );
    const freeBox = required(
      view.baseElement.querySelector<HTMLInputElement>('input[name="add_deployment_model_free"]'),
      "Free checkbox",
    );
    flush(() => fireEvent.click(freeBox));
    const addForm = required(freeBox.closest("form"), "Add model form");
    flush(() => fireEvent.submit(addForm));
    await waitFor(() =>
      expect(fetchSpy).toHaveBeenCalledWith(
        "/api/host/admin/providers/hp-1/models",
        expect.objectContaining({ method: "POST" }),
      ),
    );
  });

  it("grants 100,000 Account credits with an audit note and displays the ledger in Credits", async () => {
    window.history.replaceState(null, "", "/admin");
    const fetchSpy = mockHostApi({ account: operator, admin: {} });
    const view = render(() => <ConsoleApp />);

    await waitFor(() => expect(view.getByRole("tab", { name: "Credits" })).toBeTruthy());
    flush(() => fireEvent.click(view.getByRole("tab", { name: "Credits" })));
    await waitFor(() => expect(view.baseElement.textContent).toContain("Alpha User"));
    expect(view.baseElement.textContent).toContain("15,000 credits");

    const row = rowByText(view.baseElement, "Alpha User");
    flush(() => fireEvent.click(required(buttonByText(row, "Adjust"), "Adjust button missing")));
    const amount = view.getByPlaceholderText("Credits") as HTMLInputElement;
    const note = view.getByPlaceholderText("Audit note") as HTMLInputElement;
    const panel = required(amount.closest("form"), "Adjust form missing");
    flush(() => fireEvent.input(amount, { target: { value: "100000" } }));
    flush(() => fireEvent.input(note, { target: { value: "Enterprise starter credit" } }));
    flush(() => fireEvent.submit(panel));

    await waitFor(() =>
      expect(fetchSpy).toHaveBeenCalledWith(
        "/api/host/admin/credits/account-alpha/grant",
        expect.objectContaining({ method: "POST" }),
      ),
    );
    await waitFor(() =>
      expect(rowByText(view.baseElement, "Alpha User").textContent).toContain("115,000 credits"),
    );

    flush(() =>
      fireEvent.click(
        required(
          buttonByText(rowByText(view.baseElement, "Alpha User"), "Ledger"),
          "Ledger missing",
        ),
      ),
    );
    await waitFor(() =>
      expect(view.baseElement.textContent).toContain("Enterprise starter credit"),
    );
    expect(view.baseElement.textContent).toContain("+100,000 credits");
    expect(
      view.baseElement.querySelector(".host__ledger-item .host__badge.badge")?.textContent?.trim(),
    ).toBe("Grant");
  });

  it("releases a deleted Space's sealed address and sends a test email from System", async () => {
    window.history.replaceState(null, "", "/admin");
    const deleted: TestAdminSpace = consoleSpaceOf({
      id: "space-del",
      owner_account_id: member.id,
      address: "retired",
      name: "Retired Space",
      owner_email: member.email,
      status: "deleted",
      deleted_at: 1_700_000_000_000_000,
    });
    const fetchSpy = mockHostApi({
      account: operator,
      admin: {
        spaces: [deleted],
        mailConfigured: true,
      },
    });
    const view = render(() => <ConsoleApp />);

    await waitFor(() => expect(view.getByRole("tab", { name: "Spaces" })).toBeTruthy());
    flush(() => fireEvent.click(view.getByRole("tab", { name: "Spaces" })));
    await waitFor(() => expect(view.baseElement.textContent).toContain("Retired Space"));

    const row = rowByText(view.baseElement, "Retired Space");
    flush(() =>
      fireEvent.click(required(buttonByText(row, "Release address"), "Release address missing")),
    );
    flush(() =>
      fireEvent.click(required(buttonByText(row, "Confirm release"), "Confirm release missing")),
    );
    await waitFor(() =>
      expect(fetchSpy).toHaveBeenCalledWith(
        "/api/host/admin/spaces/release-address",
        expect.objectContaining({ method: "POST" }),
      ),
    );
    await waitFor(() =>
      expect(view.baseElement.textContent).toContain("Released address retired."),
    );

    flush(() => fireEvent.click(view.getByRole("tab", { name: "System" })));
    await waitFor(() => expect(view.baseElement.textContent).toContain("PostgreSQL"));
    expect(view.baseElement.textContent).toContain("SMTP · noreply@example.test");

    const mailInput = required(
      view.baseElement.querySelector<HTMLInputElement>('input[name="test_mail_to"]'),
      "test email input missing",
    );
    flush(() => fireEvent.input(mailInput, { target: { value: "ops@example.test" } }));
    flush(() => fireEvent.submit(required(mailInput.closest("form"), "mail form missing")));
    await waitFor(() =>
      expect(fetchSpy).toHaveBeenCalledWith(
        "/api/host/admin/mail/test",
        expect.objectContaining({ method: "POST" }),
      ),
    );
    await waitFor(() =>
      expect(view.baseElement.textContent).toContain("Test email sent to ops@example.test."),
    );
  });

  it("names the client distribution on System without revealing where it is kept", async () => {
    window.history.replaceState(null, "", "/admin");
    mockHostApi({
      account: operator,
      admin: {
        clientDownloads: {
          source: "hosted",
          disabled: false,
          version: "2026.12.1",
          // Only two slots are ready, so the row names them rather than the
          // whole platform set.
          platforms: ["macos_arm64", "android"],
        },
      },
    });
    const view = render(() => <ConsoleApp />);

    await waitFor(() => expect(view.getByRole("tab", { name: "System" })).toBeTruthy());
    flush(() => fireEvent.click(view.getByRole("tab", { name: "System" })));
    await waitFor(() => expect(view.baseElement.textContent).toContain("Client downloads"));

    const text = view.baseElement.textContent ?? "";
    expect(text).toContain("Hosted on this deployment");
    expect(text).toContain("v2026.12.1");
    expect(text).toContain("macOS (Apple Silicon)");
    expect(text).toContain("Android");
    // The row says what is distributed, never where the host keeps it.
    expect(text).not.toContain("/downloads");
    expect(text).not.toContain("/data");
  });

  it("names the whole platform set when every slot is ready", async () => {
    window.history.replaceState(null, "", "/admin");
    mockHostApi({
      account: operator,
      admin: {
        // The shape an official release build reports: every slot is available.
        clientDownloads: {
          source: "official",
          disabled: false,
          version: "2026.12.1",
          platforms: ["macos_arm64", "windows_x64", "android"],
        },
      },
    });
    const view = render(() => <ConsoleApp />);

    await waitFor(() => expect(view.getByRole("tab", { name: "System" })).toBeTruthy());
    flush(() => fireEvent.click(view.getByRole("tab", { name: "System" })));
    await waitFor(() => expect(view.baseElement.textContent).toContain("Client downloads"));

    // The most common state must still tell an Operator which platforms are
    // ready, rather than naming only the source and the version.
    const text = view.baseElement.textContent ?? "";
    expect(text).toContain("Official releases");
    expect(text).toContain("v2026.12.1");
    expect(text).toContain("macOS (Apple Silicon)");
    expect(text).toContain("Android");
  });

  it("separates an older Control Plane that does not report the field from one turned off", async () => {
    window.history.replaceState(null, "", "/admin");
    // An older Control Plane omits the field entirely. That is not the same as
    // an Operator who turned distribution off, and the row must not claim it is.
    mockHostApi({ account: operator, admin: { clientDownloads: null } });
    const view = render(() => <ConsoleApp />);

    await waitFor(() => expect(view.getByRole("tab", { name: "System" })).toBeTruthy());
    flush(() => fireEvent.click(view.getByRole("tab", { name: "System" })));
    await waitFor(() => expect(view.baseElement.textContent).toContain("Client downloads"));

    const text = view.baseElement.textContent ?? "";
    expect(text).toContain("Not reported");
    expect(text).not.toContain("Off");
  });

  it("reports an unknown source as not reported rather than off", async () => {
    window.history.replaceState(null, "", "/admin");
    mockHostApi({
      account: operator,
      admin: {
        // A Control Plane that does not know its own source is not an Operator
        // who turned distribution off.
        clientDownloads: { source: "unknown", disabled: false, platforms: [] },
      },
    });
    const view = render(() => <ConsoleApp />);

    await waitFor(() => expect(view.getByRole("tab", { name: "System" })).toBeTruthy());
    flush(() => fireEvent.click(view.getByRole("tab", { name: "System" })));
    await waitFor(() => expect(view.baseElement.textContent).toContain("Client downloads"));

    const text = view.baseElement.textContent ?? "";
    expect(text).toContain("Not reported");
    expect(text).not.toContain("Off");
  });

  it("shows the client distribution as off when the Operator turned it off", async () => {
    window.history.replaceState(null, "", "/admin");
    mockHostApi({
      account: operator,
      admin: {
        clientDownloads: { source: "unknown", disabled: true, platforms: [] },
      },
    });
    const view = render(() => <ConsoleApp />);

    await waitFor(() => expect(view.getByRole("tab", { name: "System" })).toBeTruthy());
    flush(() => fireEvent.click(view.getByRole("tab", { name: "System" })));
    await waitFor(() => expect(view.baseElement.textContent).toContain("Client downloads"));
    expect(view.baseElement.textContent).toContain("Off");
  });

  it("renders a tailored 3-tab Administration for Standalone single-Space Operators", async () => {
    window.history.replaceState(null, "", "/admin");
    const fetchSpy = mockHostApi({
      account: operator,
      auth: {
        uxMode: "single",
        addressMode: "single_origin",
        deploymentMode: "standalone",
      },
      admin: {
        accounts: [
          { ...operator, status: "active" },
          { ...member, status: "active" },
        ],
        workersEnabled: true,
        hostedComputeRate: 500_000,
      },
    });
    const view = render(() => <ConsoleApp />);

    await waitFor(() => expect(view.getByRole("tab", { name: "Accounts" })).toBeTruthy());
    expect(window.location.pathname).toBe("/console/admin");
    const tabs = [...view.baseElement.querySelectorAll<HTMLButtonElement>('[role="tab"]')];
    expect(tabs.map((tab) => tab.textContent?.trim())).toEqual(["Accounts", "Access", "System"]);
    expect(tabs[0]?.getAttribute("aria-selected")).toBe("true");
    expect(view.baseElement.textContent).toContain("Back to Space");
    expect(view.baseElement.querySelector('a[href="/account"]')).toBeNull();
    expect(view.baseElement.textContent).not.toContain("Space quota");

    // Multi-Space administration endpoints must never be called in Standalone
    // single-Space mode. The Spaces directory is read for the one Space card
    // Your Spaces shows.
    for (const [url] of fetchSpy.mock.calls) {
      expect(String(url)).not.toBe("/api/host/invitations");
      expect(String(url)).not.toBe("/api/host/admin/spaces");
    }

    // Access tab edits Registration mode without Space quota and points
    // Invite-only single-Space Operators to the Space's Members & invitations.
    flush(() => fireEvent.click(view.getByRole("tab", { name: "Access" })));
    await waitFor(() => expect(view.baseElement.textContent).toContain("Registration"));
    expect(view.baseElement.textContent).not.toContain("Default Space quota");
    expect(view.baseElement.textContent).toContain("Members & invitations");

    // System tab includes Hosted Compute controls when workers are enabled.
    flush(() => fireEvent.click(view.getByRole("tab", { name: "System" })));
    await waitFor(() => expect(view.baseElement.textContent).toContain("Hosted Compute"));
    expect(view.baseElement.textContent).toContain("$0.50/hr");
  });

  it("lets a single-Space Operator open Account & security from the verification banner", async () => {
    window.history.replaceState(null, "", "/admin");
    mockHostApi({
      account: { ...operator, email_verified: false },
      auth: {
        uxMode: "single",
        addressMode: "single_origin",
        deploymentMode: "standalone",
        emailVerification: true,
      },
      admin: {},
    });
    const view = render(() => <ConsoleApp />);

    await waitFor(() => expect(view.getByRole("tab", { name: "Accounts" })).toBeTruthy());
    const banner = required(
      view.baseElement.querySelector<HTMLElement>(".banner[role='status']"),
      "the verification banner is missing",
    );
    const action = required(banner.querySelector("a"), "the Verify email link is missing");
    expect(action.getAttribute("href")).toBe("/console/account");
    expect(action.textContent?.trim()).toBe("Verify email");

    flush(() => fireEvent.click(action));
    await waitFor(() => expect(window.location.pathname).toBe("/console/account"));
    await waitFor(() =>
      expect(view.getByRole("heading", { name: "Account & security" })).toBeTruthy(),
    );
  });

  it("clears hidden pricing surcharges when setting a Deployment Model to 0 / 0 free", async () => {
    window.history.replaceState(null, "", "/console/admin/models");
    const customModel = {
      id: "hm-tiered",
      provider_id: "hp-1",
      provider_name: "OpenAI Hosted",
      name: "gpt-tiered",
      display_name: "Tiered Model",
      context_limit: 256_000,
      max_output: 16_384,
      reads_images: true,
      tools: true,
      pricing: {
        input: 3_000_000,
        output: 15_000_000,
        reasoning: 5_000_000,
        context_over_200k: { input: 6_000_000, output: 30_000_000 },
        audio_input_per_minute: 6_000,
        tts_per_million_chars: 15_000_000,
        web_search_per_1k: 750_000,
      },
      published: true,
      is_default: true,
      created_at: 1_700_000_000_000_000,
      updated_at: 1_700_000_000_000_000,
    };
    const savedPatches: Record<string, unknown>[] = [];
    mockHostApi({
      account: operator,
      admin: {},
      routes: [
        ({ path, method, init }) => {
          if (path === "/api/host/admin/models" && method === "GET") {
            return new Response(
              JSON.stringify({
                config: {
                  managed_models_paused: false,
                  hosted_compute_rate_micro_usd_per_hour: 0,
                  hosted_compute_paused: false,
                  default_initial_credit_micro_usd: 0,
                  catalog_credits_per_usd: 1_000,
                  catalog_credits_per_usd_configured: false,
                  default_model_id: "hm-tiered",
                  updated_at: 1_700_000_000_000_000,
                },
                models: [customModel],
              }),
              { status: 200, headers: { "content-type": "application/json" } },
            );
          }
          if (path === "/api/host/admin/models/hm-tiered" && method === "PATCH") {
            const patch = JSON.parse(String(init?.body)) as Record<string, unknown>;
            savedPatches.push(patch);
            return new Response(JSON.stringify({ model: { ...customModel, ...patch } }), {
              status: 200,
              headers: { "content-type": "application/json" },
            });
          }
          return undefined;
        },
      ],
    });
    const view = render(() => <ConsoleApp />);
    await waitFor(() => expect(view.baseElement.textContent).toContain("Tiered Model"));

    const row = rowByText(view.baseElement, "Tiered Model");
    flush(() => fireEvent.click(within(row).getByRole("button", { name: "Edit Tiered Model" })));
    const dialog = within(document.body).getByRole("dialog");
    flush(() =>
      fireEvent.input(inputBySelector(dialog, 'input[name="admin_model_pricing_input"]'), {
        target: { value: "0" },
      }),
    );
    flush(() =>
      fireEvent.input(inputBySelector(dialog, 'input[name="admin_model_pricing_output"]'), {
        target: { value: "0" },
      }),
    );
    flush(() => fireEvent.click(required(buttonByText(dialog, "Save"), "Save")));
    await waitFor(() => expect(savedPatches).toHaveLength(1));
    expect(savedPatches[0]?.pricing).toEqual({ input: 0, output: 0 });
  });

  it("accounts for disabled Providers and global pause in Operator readiness hints", async () => {
    window.history.replaceState(null, "", "/console/admin/invitations");
    let providerEnabled = false;
    let paused = false;
    const baseConfig = () => ({
      managed_models_paused: paused,
      hosted_compute_rate_micro_usd_per_hour: 0,
      hosted_compute_paused: false,
      default_initial_credit_micro_usd: 0,
      catalog_credits_per_usd: 1_000,
      catalog_credits_per_usd_configured: false,
      default_model_id: "hm-free",
      updated_at: 1_700_000_000_000_000,
    });
    const fetchSpy = mockHostApi({
      account: operator,
      admin: {},
      routes: [
        ({ path, method }) => {
          if (path === "/api/host/admin/providers" && method === "GET") {
            return new Response(
              JSON.stringify({
                config: baseConfig(),
                providers: [
                  {
                    id: "hp-disabled",
                    name: "Disabled Provider",
                    protocol: "chat_completions",
                    base_url: "https://disabled.example.test/v1",
                    vendor: null,
                    enabled: providerEnabled,
                    created_at: 1_700_000_000_000_000,
                    updated_at: 1_700_000_000_000_000,
                    model_count: 1,
                    published_count: 1,
                  },
                ],
              }),
              { status: 200, headers: { "content-type": "application/json" } },
            );
          }
          if (path === "/api/host/admin/models" && method === "GET") {
            return new Response(
              JSON.stringify({
                config: baseConfig(),
                models: [
                  {
                    id: "hm-free",
                    provider_id: "hp-disabled",
                    provider_name: "Disabled Provider",
                    name: "free-chat",
                    display_name: "Free Chat",
                    context_limit: 128_000,
                    max_output: 8_192,
                    reads_images: false,
                    tools: true,
                    pricing: { input: 0, output: 0 },
                    published: true,
                    is_default: true,
                    created_at: 1_700_000_000_000_000,
                    updated_at: 1_700_000_000_000_000,
                  },
                ],
              }),
              { status: 200, headers: { "content-type": "application/json" } },
            );
          }
          return undefined;
        },
      ],
    });

    // Disabled Provider's published model must not count as ready on Invitations.
    const view1 = render(() => <ConsoleApp />);
    await waitFor(() =>
      expect(view1.baseElement.textContent).toContain("No Deployment Models are published yet"),
    );
    expect(fetchSpy.mock.calls.some(([url]) => String(url) === "/api/host/admin/providers")).toBe(
      true,
    );
    view1.unmount();

    // Globally paused Deployment Models must show the paused readiness hint on Invitations.
    providerEnabled = true;
    paused = true;
    window.history.replaceState(null, "", "/console/admin/invitations");
    const view2 = render(() => <ConsoleApp />);
    await waitFor(() =>
      expect(view2.baseElement.textContent).toContain("Deployment Models are paused globally"),
    );
    view2.unmount();

    // Models tab must ignore a disabled Provider's free default when an enabled
    // Provider publishes a paid Model with 0 default initial credits.
    window.history.replaceState(null, "", "/console/admin/models");
    mockHostApi({
      account: operator,
      admin: {},
      routes: [
        ({ path, method }) => {
          const cfg = {
            managed_models_paused: false,
            hosted_compute_rate_micro_usd_per_hour: 0,
            hosted_compute_paused: false,
            default_initial_credit_micro_usd: 0,
            catalog_credits_per_usd: 1_000,
            catalog_credits_per_usd_configured: false,
            default_model_id: "hm-free-disabled",
            updated_at: 1_700_000_000_000_000,
          };
          if (path === "/api/host/admin/providers" && method === "GET") {
            return new Response(
              JSON.stringify({
                config: cfg,
                providers: [
                  {
                    id: "hp-disabled",
                    name: "Disabled Free Provider",
                    protocol: "chat_completions",
                    base_url: "https://disabled.example.test/v1",
                    vendor: null,
                    enabled: false,
                    created_at: 1_700_000_000_000_000,
                    updated_at: 1_700_000_000_000_000,
                    model_count: 1,
                    published_count: 1,
                  },
                  {
                    id: "hp-enabled",
                    name: "Enabled Paid Provider",
                    protocol: "chat_completions",
                    base_url: "https://enabled.example.test/v1",
                    vendor: null,
                    enabled: true,
                    created_at: 1_700_000_000_000_000,
                    updated_at: 1_700_000_000_000_000,
                    model_count: 1,
                    published_count: 1,
                  },
                ],
              }),
              { status: 200, headers: { "content-type": "application/json" } },
            );
          }
          if (path === "/api/host/admin/models" && method === "GET") {
            return new Response(
              JSON.stringify({
                config: cfg,
                models: [
                  {
                    id: "hm-free-disabled",
                    provider_id: "hp-disabled",
                    provider_name: "Disabled Free Provider",
                    name: "free-chat",
                    display_name: "Free Chat",
                    context_limit: 128_000,
                    max_output: 8_192,
                    reads_images: false,
                    tools: true,
                    pricing: { input: 0, output: 0 },
                    published: true,
                    is_default: true,
                    created_at: 1_700_000_000_000_000,
                    updated_at: 1_700_000_000_000_000,
                  },
                  {
                    id: "hm-paid-enabled",
                    provider_id: "hp-enabled",
                    provider_name: "Enabled Paid Provider",
                    name: "paid-chat",
                    display_name: "Paid Chat",
                    context_limit: 128_000,
                    max_output: 8_192,
                    reads_images: false,
                    tools: true,
                    pricing: { input: 1_000_000, output: 2_000_000 },
                    published: true,
                    is_default: false,
                    created_at: 1_700_000_000_000_000,
                    updated_at: 1_700_000_000_000_000,
                  },
                ],
              }),
              { status: 200, headers: { "content-type": "application/json" } },
            );
          }
          return undefined;
        },
      ],
    });
    const view3 = render(() => <ConsoleApp />);
    await waitFor(() =>
      expect(view3.baseElement.textContent).toContain(
        "Deployment Models are live, but new Accounts start with 0 credits",
      ),
    );
  });

  it("surfaces the server error message inside ProviderConnectForm when adding a Provider fails", async () => {
    window.history.replaceState(null, "", "/console/admin/models");
    mockHostApi({
      account: operator,
      admin: {},
      routes: [
        ({ path, method }) => {
          if (path === "/api/host/admin/providers" && method === "POST") {
            return new Response(
              JSON.stringify({
                code: "invalid_argument",
                message: "the endpoint discovered no Models",
              }),
              { status: 400, headers: { "content-type": "application/json" } },
            );
          }
          return undefined;
        },
      ],
    });

    const view = render(() => <ConsoleApp />);
    await waitFor(() =>
      expect(buttonByText(view.baseElement, "Add Deployment Provider")).toBeTruthy(),
    );
    flush(() =>
      fireEvent.click(
        required(buttonByText(view.baseElement, "Add Deployment Provider"), "Add Provider button"),
      ),
    );
    await waitFor(() => expect(buttonByText(view.baseElement, "Custom endpoint")).toBeTruthy());
    flush(() =>
      fireEvent.click(
        required(buttonByText(view.baseElement, "Custom endpoint"), "Custom endpoint button"),
      ),
    );
    flush(() =>
      fireEvent.input(inputBySelector(view.baseElement, 'input[name="base_url"]'), {
        target: { value: "https://empty.example.test/v1" },
      }),
    );
    flush(() =>
      fireEvent.input(inputBySelector(view.baseElement, 'input[name="api_key"]'), {
        target: { value: "sk-empty-secret" },
      }),
    );
    flush(() =>
      fireEvent.click(
        required(buttonByText(view.baseElement, "Fetch available models"), "fetch button"),
      ),
    );
    await waitFor(() => expect(view.getByText("Atlas")).toBeTruthy());
    const submitBtn = required(
      view.baseElement.querySelector<HTMLButtonElement>('form button[type="submit"]'),
      "connect submit button",
    );
    const form = required(submitBtn.closest("form"), "connect form");
    flush(() => fireEvent.click(submitBtn));
    await waitFor(() => {
      const formError = within(form).getByRole("alert");
      expect(formError.textContent).toContain("the endpoint discovered no Models");
      expect(formError.textContent).not.toContain("That did not connect");
    });
  });
});
