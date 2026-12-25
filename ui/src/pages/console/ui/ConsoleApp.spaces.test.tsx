import { fireEvent, render, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { describe, expect, it, vi } from "vitest";
import { setLocale } from "@/shared/i18n";
import ConsoleApp from "./ConsoleApp";
import {
  buttonByText,
  consoleAccountOf,
  consoleSpaceOf,
  formWithInput,
  inputBySelector,
  mockHostApi,
  required,
  rowAction,
  setupConsoleTestEnv,
  type TestAccount,
  type TestAdminSpace,
} from "./ConsoleApp.testkit";

setupConsoleTestEnv();

function spaceRowByText(container: HTMLElement, text: string): HTMLLIElement {
  const row = [...container.querySelectorAll<HTMLLIElement>("li.host__space")].find((entry) =>
    entry.textContent?.includes(text),
  );
  return required(row, `the Space row for ${text} is missing`);
}

describe("ConsoleApp Space invitation management", () => {
  const account: TestAccount = consoleAccountOf();
  const space: TestAdminSpace = consoleSpaceOf({
    owner_account_id: account.id,
    owner_email: account.email,
  });

  it("shows a member Space without owner actions", async () => {
    const fetchSpy = mockHostApi({
      account: { ...account, id: "member-1", email: "member@example.test" },
      spaces: { items: [space] },
    });
    const view = render(() => <ConsoleApp />);

    await waitFor(() => expect(view.getByRole("heading", { name: "Your Spaces" })).toBeTruthy());
    const row = spaceRowByText(view.baseElement, space.name);
    expect(row.textContent).toContain("Member");
    expect(
      required(buttonByText(row, "Leave Space"), "the Leave Space action is missing").getAttribute(
        "aria-label",
      ),
    ).toBe(`Leave Space ${space.name}`);
    expect(buttonByText(row, "Invite")).toBeUndefined();
    expect(buttonByText(row, "Members")).toBeUndefined();
    expect(buttonByText(row, "Delete Space")).toBeUndefined();
    // A Member has no administration actions, so there is no ellipsis to open.
    expect(row.querySelector('[aria-haspopup="menu"]')).toBeNull();
    expect(required(buttonByText(row, "Open"), "the Open action is missing").disabled).toBe(false);
    expect(fetchSpy.mock.calls.some(([url]) => String(url).endsWith("/invitations"))).toBe(false);
  });

  it("counts only owned Spaces toward a member's zero quota", async () => {
    mockHostApi({
      account: { ...account, id: "member-1", space_quota: 0 },
      spaces: { items: [space] },
    });
    const view = render(() => <ConsoleApp />);

    await waitFor(() => expect(view.getByRole("heading", { name: "Your Spaces" })).toBeTruthy());
    expect(view.baseElement.textContent).toContain("0 of 0 Spaces");
    expect(spaceRowByText(view.baseElement, space.name).textContent).toContain("Member");
  });
});

describe("ConsoleApp Space deletion", () => {
  const account: TestAccount = consoleAccountOf();
  const space: TestAdminSpace = consoleSpaceOf({
    owner_account_id: account.id,
    owner_email: account.email,
  });

  function openDeleteDialog(container: HTMLElement) {
    const row = spaceRowByText(container, space.name);
    const action = required(rowAction(row, "Delete Space"), "the Delete Space action is missing");
    const trigger = required(
      row.querySelector<HTMLButtonElement>('[aria-haspopup="menu"]'),
      "the Space actions trigger is missing",
    );
    flush(() => fireEvent.click(action));
    const dialog = required(
      container.querySelector<HTMLElement>('[role="dialog"]'),
      "the Space deletion dialog is missing",
    );
    return { trigger, dialog };
  }

  it("shows the Owner a named Delete Space action", async () => {
    mockHostApi({ account, spaces: { items: [space] } });
    const view = render(() => <ConsoleApp />);

    await waitFor(() => expect(view.getByRole("heading", { name: "Your Spaces" })).toBeTruthy());
    const remove = required(
      rowAction(spaceRowByText(view.baseElement, space.name), "Delete Space"),
      "the Delete Space action is missing",
    );
    expect(remove.getAttribute("aria-label")).toBe("Delete Space Work");
    expect(
      buttonByText(spaceRowByText(view.baseElement, space.name), "Leave Space"),
    ).toBeUndefined();
    expect(view.baseElement.querySelector('[role="dialog"]')).toBeNull();
  });

  it("closes the Space actions menu with Escape through the Host's dispatcher", async () => {
    mockHostApi({ account, spaces: { items: [space] } });
    const view = render(() => <ConsoleApp />);
    await waitFor(() => expect(view.getByRole("heading", { name: "Your Spaces" })).toBeTruthy());
    const row = spaceRowByText(view.baseElement, space.name);
    const trigger = required(
      row.querySelector<HTMLButtonElement>('[aria-haspopup="menu"]'),
      "the actions trigger is missing",
    );
    flush(() => fireEvent.click(trigger));
    expect(document.querySelector(".action-menu")).toBeTruthy();

    // The Host entry has no signed-in route; its own dispatcher must deliver
    // Escape to the shared shortcut layer the menu registered.
    fireEvent.keyDown(document, { key: "Escape" });
    await waitFor(() => expect(document.querySelector(".action-menu")).toBeNull());
  });

  it("opens on the name field and returns focus after Cancel and Escape", async () => {
    mockHostApi({ account, spaces: { items: [space] } });
    const view = render(() => <ConsoleApp />);

    await waitFor(() => expect(view.getByRole("heading", { name: "Your Spaces" })).toBeTruthy());
    const first = openDeleteDialog(view.baseElement);
    expect(first.dialog.getAttribute("aria-modal")).toBe("true");
    expect(first.dialog.textContent).toContain("Delete Work?");
    expect(first.dialog.textContent).toContain("stops the Space immediately");
    expect(first.dialog.textContent).toContain("frees one Space from your quota");
    expect(first.dialog.textContent).toContain("address stays reserved");
    expect(first.dialog.textContent).toContain("an Operator may restore it within 7 days");
    const name = inputBySelector(first.dialog, "#host-space-delete-name");
    await waitFor(() => expect(document.activeElement).toBe(name));

    flush(() =>
      fireEvent.click(
        required(buttonByText(first.dialog, "Cancel"), "the Cancel action is missing"),
      ),
    );
    expect(view.baseElement.querySelector('[role="dialog"]')).toBeNull();
    await waitFor(() => expect(document.activeElement).toBe(first.trigger));

    const second = openDeleteDialog(view.baseElement);
    flush(() =>
      fireEvent.keyDown(inputBySelector(second.dialog, "#host-space-delete-name"), {
        key: "Escape",
      }),
    );
    expect(view.baseElement.querySelector('[role="dialog"]')).toBeNull();
    await waitFor(() => expect(document.activeElement).toBe(second.trigger));
  });

  it("refuses a mismatched name without sending a request", async () => {
    const fetchSpy = mockHostApi({ account, spaces: { items: [space] } });
    const view = render(() => <ConsoleApp />);

    await waitFor(() => expect(view.getByRole("heading", { name: "Your Spaces" })).toBeTruthy());
    const { dialog } = openDeleteDialog(view.baseElement);
    const name = inputBySelector(dialog, "#host-space-delete-name");
    flush(() => fireEvent.input(name, { target: { value: "work" } }));
    flush(() => fireEvent.submit(formWithInput(dialog, "#host-space-delete-name")));

    await waitFor(() =>
      expect(dialog.textContent).toContain(
        "The name does not match. Type Work exactly to confirm.",
      ),
    );
    expect(name.getAttribute("aria-invalid")).toBe("true");
    expect(document.activeElement).toBe(name);
    expect(fetchSpy.mock.calls.filter(([url]) => String(url).endsWith("/delete"))).toHaveLength(0);
    expect(view.baseElement.textContent).toContain("1 of 2 Spaces");
  });

  it("keeps the dialog and confirmation after a server name mismatch", async () => {
    mockHostApi({
      account,
      spaces: {
        items: [space],
        deleteStatus: 400,
        deleteCode: "confirmation_mismatch",
      },
    });
    const view = render(() => <ConsoleApp />);

    await waitFor(() => expect(view.getByRole("heading", { name: "Your Spaces" })).toBeTruthy());
    const { dialog } = openDeleteDialog(view.baseElement);
    const name = inputBySelector(dialog, "#host-space-delete-name");
    flush(() => fireEvent.input(name, { target: { value: space.name } }));
    flush(() => fireEvent.submit(formWithInput(dialog, "#host-space-delete-name")));

    await waitFor(() =>
      expect(dialog.textContent).toContain(
        "The name does not match. Type Work exactly to confirm.",
      ),
    );
    expect(view.baseElement.querySelector('[role="dialog"]')).toBe(dialog);
    expect(name.value).toBe(space.name);
    expect(document.activeElement).toBe(name);
    expect(view.baseElement.textContent).toContain("1 of 2 Spaces");
    await waitFor(() =>
      expect(
        required(buttonByText(dialog, "Delete Space"), "the Delete Space action is missing")
          .disabled,
      ).toBe(false),
    );
  });

  it("offers a refresh when the Space no longer exists", async () => {
    mockHostApi({
      account,
      spaces: {
        items: [space],
        deleteStatus: 404,
        deleteCode: "not_found",
      },
    });
    const view = render(() => <ConsoleApp />);

    await waitFor(() => expect(view.getByRole("heading", { name: "Your Spaces" })).toBeTruthy());
    const { dialog } = openDeleteDialog(view.baseElement);
    const name = inputBySelector(dialog, "#host-space-delete-name");
    flush(() => fireEvent.input(name, { target: { value: space.name } }));
    flush(() => fireEvent.submit(formWithInput(dialog, "#host-space-delete-name")));

    await waitFor(() =>
      expect(dialog.textContent).toContain(
        "This Space no longer exists. Refresh the page to see your current Spaces.",
      ),
    );
    expect(view.baseElement.querySelector('[role="dialog"]')).toBe(dialog);
    expect(buttonByText(dialog, "Refresh")).toBeTruthy();
    expect(buttonByText(dialog, "Delete Space")).toBeUndefined();
    expect(view.baseElement.textContent).toContain("1 of 2 Spaces");
  });

  it("keeps the dialog and confirmation after a network failure", async () => {
    mockHostApi({
      account,
      spaces: {
        items: [space],
        deleteFailure: new TypeError("Failed to fetch"),
      },
    });
    const view = render(() => <ConsoleApp />);

    await waitFor(() => expect(view.getByRole("heading", { name: "Your Spaces" })).toBeTruthy());
    const { dialog } = openDeleteDialog(view.baseElement);
    const name = inputBySelector(dialog, "#host-space-delete-name");
    flush(() => fireEvent.input(name, { target: { value: space.name } }));
    flush(() => fireEvent.submit(formWithInput(dialog, "#host-space-delete-name")));

    await waitFor(() =>
      expect(dialog.textContent).toContain("The Space could not be deleted. Try again."),
    );
    expect(view.baseElement.querySelector('[role="dialog"]')).toBe(dialog);
    expect(name.value).toBe(space.name);
    expect(view.baseElement.textContent).toContain("1 of 2 Spaces");
    await waitFor(() =>
      expect(
        required(buttonByText(dialog, "Delete Space"), "the Delete Space action is missing")
          .disabled,
      ).toBe(false),
    );
  });
});

describe("ConsoleApp Space leaving", () => {
  const account: TestAccount = consoleAccountOf({
    id: "member-1",
    email: "member@example.test",
    display_name: "Member",
    is_operator: false,
    space_quota: 2,
  });
  const space: TestAdminSpace = consoleSpaceOf({
    owner_account_id: "owner-1",
    owner_email: "owner@example.test",
  });

  function openLeaveDialog(container: HTMLElement) {
    const trigger = required(
      buttonByText(spaceRowByText(container, space.name), "Leave Space"),
      "the Leave Space action is missing",
    );
    flush(() => fireEvent.click(trigger));
    const dialog = required(
      container.querySelector<HTMLElement>('[role="dialog"]'),
      "the Space leaving dialog is missing",
    );
    return { trigger, dialog };
  }

  it("opens on Cancel, traps focus, and returns focus after Cancel and Escape", async () => {
    mockHostApi({ account, spaces: { items: [space] } });
    const view = render(() => <ConsoleApp />);

    await waitFor(() => expect(view.getByRole("heading", { name: "Your Spaces" })).toBeTruthy());
    const first = openLeaveDialog(view.baseElement);
    expect(first.dialog.getAttribute("aria-modal")).toBe("true");
    expect(first.dialog.textContent).toContain("Leave Work?");
    expect(first.dialog.textContent).toContain("access to this Space immediately");
    expect(first.dialog.textContent).toContain("personal Bots, work, credentials, and Computers");
    expect(first.dialog.textContent).toContain("Shared Pages move to the Space Owner");
    expect(first.dialog.textContent).toContain("new invitation to return");
    const cancel = required(buttonByText(first.dialog, "Cancel"), "the Cancel action is missing");
    const confirm = required(
      buttonByText(first.dialog, "Leave Space"),
      "the confirmation action is missing",
    );
    expect(confirm.classList.contains("btn--danger")).toBe(true);
    await waitFor(() => expect(document.activeElement).toBe(cancel));

    confirm.focus();
    flush(() => fireEvent.keyDown(confirm, { key: "Tab" }));
    expect(document.activeElement).toBe(
      required(first.dialog.querySelector(".dialog__close"), "the Close action is missing"),
    );

    flush(() => fireEvent.click(cancel));
    expect(view.baseElement.querySelector('[role="dialog"]')).toBeNull();
    await waitFor(() => expect(document.activeElement).toBe(first.trigger));

    const second = openLeaveDialog(view.baseElement);
    flush(() =>
      fireEvent.keyDown(required(buttonByText(second.dialog, "Cancel"), "Cancel is missing"), {
        key: "Escape",
      }),
    );
    expect(view.baseElement.querySelector('[role="dialog"]')).toBeNull();
    await waitFor(() => expect(document.activeElement).toBe(second.trigger));
  });

  it("keeps Leave available when impact loading fails and retries the preview", async () => {
    // The transport retries a handoff status on its own, so a sustained outage
    // answers every attempt; the jitter is pinned low to keep the test quick.
    vi.spyOn(Math, "random").mockReturnValue(0);
    const fetchSpy = mockHostApi({
      account,
      spaces: {
        items: [space],
        leaveImpactStatuses: [503, 503, 503],
      },
    });
    const view = render(() => <ConsoleApp />);

    await waitFor(() => expect(view.baseElement.textContent).toContain("0 of 2 Spaces"));
    const { dialog } = openLeaveDialog(view.baseElement);
    await waitFor(() => expect(dialog.textContent).toContain("The impact is unknown."));
    expect(required(buttonByText(dialog, "Leave Space"), "Leave Space is missing").disabled).toBe(
      false,
    );

    flush(() => fireEvent.click(required(buttonByText(dialog, "Try again"), "Retry is missing")));
    await waitFor(() =>
      expect(dialog.textContent).toContain("No Bots, Pages, Groups, or Tasks will be affected."),
    );
    expect(
      fetchSpy.mock.calls.filter(([url]) => String(url).endsWith("/leave-impact")),
    ).toHaveLength(4);

    flush(() =>
      fireEvent.click(required(buttonByText(dialog, "Leave Space"), "Leave Space is missing")),
    );
    await waitFor(() => expect(view.baseElement.querySelector('[role="dialog"]')).toBeNull());
    expect(view.baseElement.textContent).toContain("Work was removed from Your Spaces.");
  });

  it("treats cleanup_pending as a successful leave and removes the row", async () => {
    mockHostApi({ account, spaces: { items: [space], leaveStatus: 503 } });
    const view = render(() => <ConsoleApp />);
    await waitFor(() => expect(view.baseElement.textContent).toContain("0 of 2 Spaces"));
    const { dialog } = openLeaveDialog(view.baseElement);
    const form = required(dialog.querySelector("form"), "the leaving form is missing");
    flush(() => fireEvent.submit(form));
    await waitFor(() => expect(view.baseElement.querySelector('[role="dialog"]')).toBeNull());
    expect(
      [...view.baseElement.querySelectorAll<HTMLLIElement>("li.host__space")].some((row) =>
        row.textContent?.includes(space.name),
      ),
    ).toBe(false);
    expect(view.baseElement.textContent).toContain(
      "You left; cleanup will finish in the background.",
    );
  });

  const failures: Array<{
    name: string;
    options: { leaveStatus?: number; leaveFailure?: Error };
    message: string;
    clearsConfirmation?: boolean;
  }> = [
    {
      name: "403",
      options: { leaveStatus: 403 },
      message: "This Account cannot leave this Space.",
    },
    {
      name: "404",
      options: { leaveStatus: 404 },
      message: "This Space is no longer available. Refresh the page and try again.",
    },
    {
      name: "network failure",
      options: { leaveFailure: new TypeError("Failed to fetch") },
      message: "The Space could not be left. Try again.",
    },
  ];

  it.each(failures)("keeps the dialog and Space after a $name", async ({ options, message }) => {
    const fetchSpy = mockHostApi({ account, spaces: { items: [space], ...options } });
    const view = render(() => <ConsoleApp />);

    await waitFor(() => expect(view.getByRole("heading", { name: "Your Spaces" })).toBeTruthy());
    const { dialog } = openLeaveDialog(view.baseElement);
    const form = required(dialog.querySelector("form"), "the leaving form is missing");
    flush(() => fireEvent.submit(form));

    await waitFor(() => expect(dialog.textContent).toContain(message));
    expect(view.baseElement.querySelector('[role="dialog"]')).toBe(dialog);
    expect(spaceRowByText(view.baseElement, space.name).textContent).toContain("Work");
    expect(view.baseElement.textContent).toContain("0 of 2 Spaces");
    const confirm = required(
      buttonByText(dialog, "Leave Space"),
      "the Leave Space action is missing",
    );
    await waitFor(() => expect(confirm.disabled).toBe(false));
    expect(document.activeElement).toBe(confirm);
    expect(fetchSpy.mock.calls.filter(([url]) => String(url).endsWith("/leave"))).toHaveLength(1);
  });

  it("localizes the member action and confirmation in Chinese", async () => {
    setLocale("zh-CN");
    mockHostApi({ account, spaces: { items: [space] } });
    const view = render(() => <ConsoleApp />);

    await waitFor(() => expect(view.getByRole("heading", { name: "你的 Space" })).toBeTruthy());
    const leave = required(
      buttonByText(spaceRowByText(view.baseElement, space.name), "离开 Space"),
      "the localized Leave Space action is missing",
    );
    expect(leave.getAttribute("aria-label")).toBe("离开 Space Work");
    flush(() => fireEvent.click(leave));
    const dialog = required(
      view.baseElement.querySelector<HTMLElement>('[role="dialog"]'),
      "the localized leaving dialog is missing",
    );
    expect(dialog.textContent).toContain("离开 Work？");
    expect(dialog.textContent).toContain("个人 Bot、工作、凭证和电脑");
    expect(dialog.textContent).toContain("共享页面将移交给 Space 所有者");
    expect(dialog.textContent).toContain("新的邀请才能回来");
    await waitFor(() => expect(dialog.textContent).toContain("离开将影响："));
    expect(dialog.textContent).toContain("不会影响任何 Bot、页面、群组或任务");
  });
});

describe("ConsoleApp Space creation", () => {
  const account: TestAccount = consoleAccountOf({ id: "owner-join" });
  const space: TestAdminSpace = consoleSpaceOf({
    id: "space-join",
    owner_account_id: account.id,
    owner_email: account.email,
  });

  it("leaves joining to Invitations for an Account without a Space quota", async () => {
    mockHostApi({ account: { ...account, space_quota: 0 } });
    const view = render(() => <ConsoleApp />);

    await waitFor(() => expect(view.getByRole("heading", { name: "Your Spaces" })).toBeTruthy());
    expect(buttonByText(view.baseElement, "Join a Space")).toBeUndefined();
    expect(view.baseElement.querySelector(".host__join-space")).toBeNull();
    expect(buttonByText(view.baseElement, "Create Space")).toBeUndefined();
    expect(view.baseElement.textContent).toContain(
      "No Space yet. Open Invitations to join with an invitation link.",
    );
  });

  it("creates the first Space, falls back after enter fails, and recreates directly after deletion", async () => {
    mockHostApi({ account, spaces: { items: [], enterStatus: 503 } });
    const view = render(() => <ConsoleApp />);

    await waitFor(() =>
      expect(view.getByRole("heading", { name: "Create your Space" })).toBeTruthy(),
    );
    const nameInput = await waitFor(() =>
      inputBySelector(view.baseElement, '.host__create input[placeholder="Work"]'),
    );
    expect(nameInput.value).toBe("Owner's Space");
    flush(() => fireEvent.input(nameInput, { target: { value: "Work" } }));
    const createForm = required(nameInput.closest("form"), "the Create Space form is missing");
    flush(() => fireEvent.submit(createForm));

    await waitFor(() => {
      const menu = view.baseElement.querySelector<HTMLButtonElement>(
        '.host__space [aria-haspopup="menu"]',
      );
      expect(menu).not.toBeNull();
      expect(menu?.disabled).toBe(false);
    });
    await waitFor(() => expect(view.baseElement.querySelector(".host__create form")).toBeNull());
    expect(view.baseElement.textContent).toContain(
      "Your Space was created, but it could not open. Open it from Your Spaces to try again.",
    );

    const deleteAction = required(
      rowAction(spaceRowByText(view.baseElement, "Work"), "Delete Space"),
      "the Delete Space action is missing",
    );
    flush(() => fireEvent.click(deleteAction));
    const dialog = required(
      view.baseElement.querySelector<HTMLElement>('[role="dialog"]'),
      "the Space deletion dialog is missing",
    );
    const confirmInput = inputBySelector(dialog, "#host-space-delete-name");
    flush(() => fireEvent.input(confirmInput, { target: { value: "Work" } }));
    flush(() => fireEvent.submit(formWithInput(dialog, "#host-space-delete-name")));

    // Back to zero Spaces: the next creation starts on the same direct card.
    await waitFor(() =>
      expect(view.baseElement.querySelector(".host__create form")).not.toBeNull(),
    );
    expect(buttonByText(view.baseElement, "Create and start")).toBeDefined();
    expect(buttonByText(view.baseElement, "Cancel")).toBeUndefined();
  });

  it("keeps Create collapsed until toggled and restores focus on Cancel and Escape", async () => {
    mockHostApi({ account, spaces: { items: [space] } });
    const view = render(() => <ConsoleApp />);

    await waitFor(() => expect(view.getByRole("heading", { name: "Your Spaces" })).toBeTruthy());
    expect(view.baseElement.querySelector(".host__create form")).toBeNull();
    expect(view.baseElement.querySelector(".host__join-space")).toBeNull();

    const makeTrigger = required(
      buttonByText(view.baseElement, "Create Space"),
      "the Create Space trigger is missing",
    );
    expect(makeTrigger.getAttribute("aria-controls")).toBeNull();
    flush(() => fireEvent.click(makeTrigger));
    expect(makeTrigger.getAttribute("aria-controls")).toBe("host-create-space-panel");
    expect(view.baseElement.querySelector(".host__create form")).not.toBeNull();

    const cancelCreate = required(
      buttonByText(
        required(view.baseElement.querySelector(".host__create"), "create card"),
        "Cancel",
      ),
      "the Cancel button is missing",
    );
    flush(() => fireEvent.click(cancelCreate));
    expect(view.baseElement.querySelector(".host__create form")).toBeNull();
    await waitFor(() => expect(document.activeElement).toBe(makeTrigger));

    flush(() => fireEvent.click(makeTrigger));
    expect(view.baseElement.querySelector(".host__create form")).not.toBeNull();
    flush(() => fireEvent.keyDown(document, { key: "Escape" }));
    expect(view.baseElement.querySelector(".host__create form")).toBeNull();
    await waitFor(() => expect(document.activeElement).toBe(makeTrigger));
  });
});

describe("ConsoleApp Your Spaces first creation", () => {
  const account: TestAccount = consoleAccountOf({ id: "owner-empty" });

  it("leads an empty Your Spaces with the prefilled creation card once the list is ready", async () => {
    mockHostApi({ account, spaces: { items: [] } });
    const view = render(() => <ConsoleApp />);

    await waitFor(() =>
      expect(view.getByRole("heading", { name: "Create your Space" })).toBeTruthy(),
    );
    const name = await waitFor(() => view.getByLabelText<HTMLInputElement>("Name"));
    expect(name.value).toBe("Owner's Space");
    expect(view.baseElement.querySelector(".empty-state")).toBeNull();
    expect(view.baseElement.querySelector(".host__spaces-actions button")).toBeNull();
    flush(() => fireEvent.click(view.getByRole("button", { name: "Edit" })));
    expect(view.baseElement.querySelector(".host__address-domain")?.textContent).toBe(
      ".example.test",
    );
    expect(view.getByRole("button", { name: "Create and start" })).toBeTruthy();
    expect(buttonByText(view.baseElement, "Cancel")).toBeUndefined();
  });
});
