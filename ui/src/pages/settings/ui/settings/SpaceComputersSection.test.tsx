import { cleanup, fireEvent, render, waitFor, within } from "@solidjs/testing-library";
import { type ComponentProps, flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { setLocale, t } from "@/shared/i18n";
import type { AdminComputer, DesktopCapability } from "../../model/store";
import SpaceComputersSection from "./SpaceComputersSection";
import { createSpaceComputersSectionState } from "./sectionState";

type Props = ComponentProps<typeof SpaceComputersSection>;

const capability: DesktopCapability = {
  hosted_computers: true,
  limit: 3,
  used: 1,
  space_limit: 5,
  space_used: 1,
  always_on: false,
};

const rangeMessage = "Enter a whole number of computers from 1 to 4,294,967,295.";
const relationMessage = "Per member cannot exceed the entire Space.";

function makeAdminComputer(overrides: Partial<AdminComputer> = {}): AdminComputer {
  return {
    id: "c1",
    owner: "u1",
    owner_name: "Ada",
    name: "Work",
    space: false,
    online: true,
    screen: true,
    asleep: false,
    starting: false,
    bots: [],
    ...overrides,
  };
}

function defaults(overrides: Partial<Props> = {}): Props {
  return {
    state: createSpaceComputersSectionState(),
    capability: { ...capability },
    adminComputers: [],
    status: "ready",
    onRefresh: async () => {},
    busy: false,
    onSetDesktopQuotas: async () => true,
    onStopAdminComputer: async () => true,
    onNote: () => {},
    ...overrides,
  };
}

function renderSection(overrides: Partial<Props> = {}) {
  const props = defaults(overrides);
  const view = render(() => <SpaceComputersSection {...props} />);
  return { ...view, props };
}

function press(element: Element) {
  fireEvent.click(element);
  flush();
}

function deferred<T>() {
  let resolve: ((value: T) => void) | undefined;
  const promise = new Promise<T>((finish) => {
    resolve = finish;
  });
  return { promise, resolve: (value: T) => resolve?.(value) };
}

function quotaInputs(view: ReturnType<typeof renderSection>) {
  return {
    perUser: view.getByRole("spinbutton", { name: /^Per member/ }) as HTMLInputElement,
    perSpace: view.getByRole("spinbutton", { name: /^Entire Space/ }) as HTMLInputElement,
  };
}

beforeEach(() => setLocale("en-US"));

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

describe("SpaceComputersSection quotas", () => {
  it("names the Hosted Compute hourly rate as money, apart from the device limits", () => {
    const view = renderSection({
      capability: {
        ...capability,
        compute_supported: true,
        compute_rate_micro_usd_per_hour: 60_000,
      },
    });
    expect(view.getByText("Hosted compute")).toBeTruthy();
    expect(view.getByText("Hourly rate")).toBeTruthy();
    expect(view.getByText("$0.06/hr")).toBeTruthy();
    expect(view.getByText("3 computers")).toBeTruthy();
    expect(view.getByText("5 computers")).toBeTruthy();
  });

  it("says Free when Hosted Compute bills nothing", () => {
    const view = renderSection({
      capability: {
        ...capability,
        compute_supported: true,
        compute_rate_micro_usd_per_hour: 0,
      },
    });
    expect(view.getByText("Hourly rate")).toBeTruthy();
    expect(view.getByText("Free")).toBeTruthy();
  });

  it("says Paused when the Operator paused Hosted Compute", () => {
    const view = renderSection({
      capability: {
        ...capability,
        compute_supported: true,
        compute_rate_micro_usd_per_hour: 60_000,
        compute_paused: true,
      },
    });
    expect(view.getByText("Paused")).toBeTruthy();
  });

  it("shows configured ceilings even when the saved quotas are already higher", () => {
    const view = renderSection({
      capability: {
        ...capability,
        limit: 4,
        space_limit: 8,
        max_hosted_computers_per_user: 2,
        max_hosted_computers_per_space: 5,
      },
    });

    expect(view.getByText("4 computers")).toBeTruthy();
    expect(view.getByText("8 computers")).toBeTruthy();
    expect(view.getByText("At most 2")).toBeTruthy();
    expect(view.getByText("At most 5")).toBeTruthy();

    press(view.getByRole("button", { name: "Change limits" }));
    const { perUser, perSpace } = quotaInputs(view);
    expect(perUser.max).toBe("2");
    expect(perSpace.max).toBe("5");
    expect(perUser.value).toBe("4");
    expect(perSpace.value).toBe("8");
  });

  it("initializes drafts from the capability and saves valid quotas", async () => {
    const onSetDesktopQuotas = vi.fn(async () => true);
    const onNote = vi.fn();
    const view = renderSection({ onSetDesktopQuotas, onNote });

    expect(view.getByText("3 computers")).toBeTruthy();
    expect(view.getByText("5 computers")).toBeTruthy();
    press(view.getByRole("button", { name: "Change limits" }));
    const { perUser, perSpace } = quotaInputs(view);
    expect(perUser.value).toBe("3");
    expect(perSpace.value).toBe("5");
    expect(perUser.max).toBe("4294967295");
    expect(perSpace.max).toBe("4294967295");
    expect(view.queryByText(/At most/)).toBeNull();
    expect(perUser.getAttribute("aria-invalid")).toBeNull();
    expect(perUser.hasAttribute("aria-describedby")).toBe(false);

    flush(() => fireEvent.input(perUser, { target: { value: "2" } }));
    flush(() => fireEvent.input(perSpace, { target: { value: "4" } }));
    press(view.getByRole("button", { name: "Save" }));

    await waitFor(() => expect(onSetDesktopQuotas).toHaveBeenCalledWith(2, 4));
    expect(onNote).toHaveBeenNthCalledWith(1, null);
    expect(onNote).toHaveBeenNthCalledWith(2, "settings.computers.quotas.done");
    await waitFor(() => expect(view.queryByRole("spinbutton", { name: "Per member" })).toBeNull());
    await waitFor(() =>
      expect(document.activeElement).toBe(view.getByRole("button", { name: "Change limits" })),
    );
  });

  it("focuses the first quota field and returns focus on Cancel and Escape", async () => {
    const view = renderSection();
    const trigger = view.getByRole("button", { name: "Change limits" });

    press(trigger);
    await waitFor(() =>
      expect(document.activeElement).toBe(view.getByRole("spinbutton", { name: "Per member" })),
    );
    press(view.getByRole("button", { name: "Cancel" }));
    await waitFor(() =>
      expect(document.activeElement).toBe(view.getByRole("button", { name: "Change limits" })),
    );

    press(view.getByRole("button", { name: "Change limits" }));
    fireEvent.keyDown(view.getByRole("spinbutton", { name: "Entire Space" }), { key: "Escape" });
    await waitFor(() =>
      expect(document.activeElement).toBe(view.getByRole("button", { name: "Change limits" })),
    );
  });

  it.each(["Cancel", "Save"])(
    "keeps Escape inside the quota editor after Tab reaches %s",
    (name) => {
      const onSetDesktopQuotas = vi.fn(async () => true);
      const view = renderSection({ onSetDesktopQuotas });
      press(view.getByRole("button", { name: "Change limits" }));
      const control = view.getByRole("button", { name });
      control.focus();
      const parent = vi.fn();
      document.addEventListener("keydown", parent);

      expect(fireEvent.keyDown(control, { key: "Escape" })).toBe(false);
      document.removeEventListener("keydown", parent);
      flush();
      expect(parent).not.toHaveBeenCalled();
      expect(view.queryByRole("spinbutton", { name: "Per member" })).toBeNull();
      expect(view.getByRole("button", { name: "Change limits" })).toBeTruthy();
      expect(onSetDesktopQuotas).not.toHaveBeenCalled();
    },
  );

  it("blocks Escape without cancelling while a quota save is pending", async () => {
    const pending = deferred<boolean>();
    const onSetDesktopQuotas = vi.fn(() => pending.promise);
    const view = renderSection({ onSetDesktopQuotas });
    press(view.getByRole("button", { name: "Change limits" }));
    const { perUser } = quotaInputs(view);
    press(view.getByRole("button", { name: "Save" }));
    const parent = vi.fn();
    document.addEventListener("keydown", parent);
    const outside = document.createElement("button");
    document.body.appendChild(outside);
    outside.focus();

    expect(fireEvent.keyDown(outside, { key: "Escape" })).toBe(false);
    document.removeEventListener("keydown", parent);
    expect(parent).not.toHaveBeenCalled();
    expect(perUser.isConnected).toBe(true);
    pending.resolve(false);
    await waitFor(() =>
      expect(view.getByRole("button", { name: "Save" }).hasAttribute("disabled")).toBe(false),
    );
    outside.remove();
  });

  it.each([true, false])(
    "keeps newer quota drafts and outside focus after a slow save (%s)",
    async (saved) => {
      const pending = deferred<boolean>();
      const onSetDesktopQuotas = vi.fn(() => pending.promise);
      const view = renderSection({ onSetDesktopQuotas });
      press(view.getByRole("button", { name: "Change limits" }));
      const { perUser, perSpace } = quotaInputs(view);
      flush(() => fireEvent.input(perUser, { target: { value: "2" } }));
      press(view.getByRole("button", { name: "Save" }));
      flush(() => fireEvent.input(perUser, { target: { value: "3" } }));
      const outside = document.createElement("button");
      document.body.appendChild(outside);
      await waitFor(() => expect(document.activeElement).toBe(perUser));
      outside.focus();
      expect(document.activeElement).toBe(outside);

      pending.resolve(saved);
      await waitFor(() =>
        expect(view.getByRole("button", { name: "Save" }).hasAttribute("disabled")).toBe(false),
      );
      expect(onSetDesktopQuotas).toHaveBeenCalledWith(2, 5);
      expect(perUser.value).toBe("3");
      expect(perSpace.value).toBe("5");
      expect(perUser.isConnected).toBe(true);
      expect(document.activeElement).toBe(outside);
      outside.remove();
    },
  );

  it.each([
    { perUser: "", perSpace: "5", invalid: "perUser" },
    { perUser: "1.5", perSpace: "5", invalid: "perUser" },
    { perUser: "0", perSpace: "5", invalid: "perUser" },
    { perUser: "-1", perSpace: "5", invalid: "perUser" },
    { perUser: "4294967296", perSpace: "4294967295", invalid: "perUser" },
    { perUser: "2", perSpace: "", invalid: "perSpace" },
    { perUser: "2", perSpace: "1.5", invalid: "perSpace" },
    { perUser: "2", perSpace: "0", invalid: "perSpace" },
    { perUser: "2", perSpace: "-1", invalid: "perSpace" },
    { perUser: "1", perSpace: "4294967296", invalid: "perSpace" },
  ])("rejects out-of-range quotas $perUser / $perSpace", ({ perUser, perSpace, invalid }) => {
    const onSetDesktopQuotas = vi.fn(async () => true);
    const view = renderSection({ onSetDesktopQuotas });
    press(view.getByRole("button", { name: "Change limits" }));
    const inputs = quotaInputs(view);

    flush(() => fireEvent.input(inputs.perUser, { target: { value: perUser } }));
    flush(() => fireEvent.input(inputs.perSpace, { target: { value: perSpace } }));
    expect(view.getByRole("button", { name: "Save" }).hasAttribute("disabled")).toBe(true);
    const error = view.getByText(rangeMessage);
    const invalidInput = invalid === "perUser" ? inputs.perUser : inputs.perSpace;
    const validInput = invalid === "perUser" ? inputs.perSpace : inputs.perUser;
    expect(error.closest(".field")).toBe(invalidInput.closest(".field"));
    expect(error.closest(".field")).toBeTruthy();
    expect(invalidInput.getAttribute("aria-invalid")).toBe("true");
    expect(invalidInput.getAttribute("aria-describedby")).toBe(error.id);
    expect(validInput.getAttribute("aria-invalid")).toBeNull();
    expect(validInput.hasAttribute("aria-describedby")).toBe(false);
    expect(view.queryByText(relationMessage)).toBeNull();
    fireEvent.keyDown(inputs.perUser, { key: "Enter" });
    flush();
    expect(onSetDesktopQuotas).not.toHaveBeenCalled();
  });

  it("rejects a per-User quota above the per-Space quota with a relation error", () => {
    const onSetDesktopQuotas = vi.fn(async () => true);
    const view = renderSection({ onSetDesktopQuotas });
    press(view.getByRole("button", { name: "Change limits" }));
    const inputs = quotaInputs(view);

    flush(() => fireEvent.input(inputs.perUser, { target: { value: "6" } }));
    flush(() => fireEvent.input(inputs.perSpace, { target: { value: "5" } }));
    const error = view.getByText(relationMessage);
    expect(view.getByRole("button", { name: "Save" }).hasAttribute("disabled")).toBe(true);
    expect(view.queryByText(rangeMessage)).toBeNull();
    for (const input of [inputs.perUser, inputs.perSpace]) {
      expect(input.getAttribute("aria-invalid")).toBe("true");
      expect(input.getAttribute("aria-describedby")).toBe(error.id);
    }
    fireEvent.keyDown(inputs.perUser, { key: "Enter" });
    flush();
    expect(onSetDesktopQuotas).not.toHaveBeenCalled();
  });

  it.each([
    { perUser: "1", perSpace: "1" },
    { perUser: "4294967295", perSpace: "4294967295" },
  ])("accepts the quota boundaries $perUser / $perSpace", async ({ perUser, perSpace }) => {
    const onSetDesktopQuotas = vi.fn(async () => true);
    const view = renderSection({ onSetDesktopQuotas });
    press(view.getByRole("button", { name: "Change limits" }));
    const inputs = quotaInputs(view);

    flush(() => fireEvent.input(inputs.perUser, { target: { value: perUser } }));
    flush(() => fireEvent.input(inputs.perSpace, { target: { value: perSpace } }));
    expect(view.queryByText(rangeMessage)).toBeNull();
    expect(view.queryByText(relationMessage)).toBeNull();
    expect(view.getByRole("button", { name: "Save" }).hasAttribute("disabled")).toBe(false);
    press(view.getByRole("button", { name: "Save" }));
    await waitFor(() =>
      expect(onSetDesktopQuotas).toHaveBeenCalledWith(Number(perUser), Number(perSpace)),
    );
  });

  it("saves on Enter and cancels on Escape without writing", async () => {
    const onSetDesktopQuotas = vi.fn(async () => true);
    const view = renderSection({ onSetDesktopQuotas });
    press(view.getByRole("button", { name: "Change limits" }));
    const entered = quotaInputs(view);
    flush(() => fireEvent.input(entered.perUser, { target: { value: "2" } }));
    fireEvent.keyDown(entered.perUser, { key: "Enter" });
    await waitFor(() => expect(onSetDesktopQuotas).toHaveBeenCalledWith(2, 5));
    await waitFor(() => expect(view.queryByRole("spinbutton", { name: "Per member" })).toBeNull());

    press(view.getByRole("button", { name: "Change limits" }));
    const escaped = quotaInputs(view);
    flush(() => fireEvent.input(escaped.perSpace, { target: { value: "4" } }));
    const notCancelled = fireEvent.keyDown(escaped.perSpace, { key: "Escape" });
    flush();

    expect(notCancelled).toBe(false);
    expect(view.queryByRole("spinbutton", { name: "Entire Space" })).toBeNull();
    expect(onSetDesktopQuotas).toHaveBeenCalledTimes(1);
  });

  it("keeps the editor and draft after a refused save", async () => {
    const onSetDesktopQuotas = vi.fn(async () => false);
    const onNote = vi.fn();
    const view = renderSection({ onSetDesktopQuotas, onNote });
    press(view.getByRole("button", { name: "Change limits" }));
    const { perUser } = quotaInputs(view);
    flush(() => fireEvent.input(perUser, { target: { value: "2" } }));
    press(view.getByRole("button", { name: "Save" }));

    await waitFor(() => expect(onSetDesktopQuotas).toHaveBeenCalledWith(2, 5));
    expect(perUser.value).toBe("2");
    expect(onNote).toHaveBeenCalledWith(null);
    expect(onNote).not.toHaveBeenCalledWith("settings.computers.quotas.done");
    await waitFor(() =>
      expect(view.getByRole("button", { name: "Save" }).hasAttribute("disabled")).toBe(false),
    );
    await waitFor(() => expect(document.activeElement).toBe(perUser));
  });

  it("lets the Space refuse an over-ceiling save and keeps both drafts", async () => {
    const onSetDesktopQuotas = vi.fn(async () => false);
    const view = renderSection({
      capability: {
        ...capability,
        max_hosted_computers_per_user: 2,
        max_hosted_computers_per_space: 5,
      },
      onSetDesktopQuotas,
    });
    press(view.getByRole("button", { name: "Change limits" }));
    const { perUser, perSpace } = quotaInputs(view);

    flush(() => fireEvent.input(perUser, { target: { value: "3" } }));
    flush(() => fireEvent.input(perSpace, { target: { value: "6" } }));
    expect(view.getByRole("button", { name: "Save" }).hasAttribute("disabled")).toBe(false);
    press(view.getByRole("button", { name: "Save" }));

    await waitFor(() => expect(onSetDesktopQuotas).toHaveBeenCalledWith(3, 6));
    expect(perUser.value).toBe("3");
    expect(perSpace.value).toBe("6");
    expect(view.getByText("At most 2")).toBeTruthy();
    expect(view.getByText("At most 5")).toBeTruthy();
  });

  it("does not save while another write is busy", () => {
    const onSetDesktopQuotas = vi.fn(async () => true);
    const view = renderSection({ busy: true, onSetDesktopQuotas });
    press(view.getByRole("button", { name: "Change limits" }));

    expect(view.getByRole("button", { name: "Working…" }).hasAttribute("disabled")).toBe(true);
    fireEvent.keyDown(quotaInputs(view).perUser, { key: "Enter" });
    flush();
    expect(onSetDesktopQuotas).not.toHaveBeenCalled();
  });

  it("shows no Desktop management when the Space does not run Desktops", () => {
    const view = renderSection({
      capability: { ...capability, hosted_computers: false },
      adminComputers: [makeAdminComputer()],
    });

    expect(view.queryByText("Hosted Computer limits")).toBeNull();
    expect(view.queryByText("Managed Computers")).toBeNull();
    expect(view.queryByRole("button", { name: "Stop Work" })).toBeNull();
    expect(view.getByText(t("settings.computers.hosted.unavailable"))).toBeTruthy();
  });
});

describe("SpaceComputersSection managed inventory", () => {
  it("shows owner, kind, state, and Bots as read-only metadata", () => {
    const view = renderSection({
      adminComputers: [
        makeAdminComputer({ bots: [{ id: "b1", name: "AdaBot" }] }),
        makeAdminComputer({
          id: "space",
          name: "Built-in",
          owner_name: "Bob",
          space: true,
          asleep: true,
        }),
      ],
    });
    const rows = view.container.querySelectorAll<HTMLElement>(".admin-computers .row");
    expect(rows).toHaveLength(2);
    const hosted = rows[0];
    const space = rows[1];
    if (!hosted || !space) throw new Error("missing managed Computer row");

    expect(within(hosted).getByText("Work")).toBeTruthy();
    expect(within(hosted).getByText("Hosted Computer")).toBeTruthy();
    expect(within(hosted).getByText("Ada · Awake")).toBeTruthy();
    expect(within(hosted).getByText("AdaBot")).toBeTruthy();
    expect(within(space).getByText(t("settings.computers.admin.space"))).toBeTruthy();
    expect(within(space).getByText("Bob · Asleep")).toBeTruthy();
    expect(within(space).getByText("No Bots")).toBeTruthy();

    for (const row of rows) {
      expect(row.textContent).not.toMatch(/Workspace|Chat/);
      expect(within(row).queryByRole("button", { name: /Rename|Delete|Open/i })).toBeNull();
      expect(row.querySelector("input, select, textarea, a")).toBeNull();
    }
  });

  it("shows a restoring Workspace apart from Setting up and keeps Stop", () => {
    const view = renderSection({
      adminComputers: [
        makeAdminComputer({
          id: "restoring",
          name: "Restoring",
          owner_name: "Ada",
          online: false,
          starting: true,
          restoring: true,
        }),
        makeAdminComputer({
          id: "starting",
          name: "Starting",
          owner_name: "Bob",
          online: false,
          starting: true,
        }),
      ],
    });
    const rows = view.container.querySelectorAll<HTMLElement>(".admin-computers .row");
    expect(rows).toHaveLength(2);
    const restoring = rows[0];
    const starting = rows[1];
    if (!restoring || !starting) throw new Error("missing managed Computer row");

    expect(within(restoring).getByText("Ada · Restoring working directory")).toBeTruthy();
    expect(within(restoring).queryByText(/Setting up/)).toBeNull();
    expect(within(restoring).getByRole("button", { name: "Stop Restoring" })).toBeTruthy();
    expect(within(starting).getByText("Bob · Setting up")).toBeTruthy();
    expect(within(starting).queryByText(/Restoring working directory/)).toBeNull();
  });

  it("names a queued managed Computer apart from Setting up", () => {
    const view = renderSection({
      adminComputers: [
        makeAdminComputer({
          id: "queued",
          name: "Queued",
          owner_name: "Ada",
          online: false,
          starting: true,
          queued: true,
        }),
      ],
    });
    const row = view.container.querySelector<HTMLElement>(".admin-computers .row");
    if (!row) throw new Error("missing queued managed Computer row");
    expect(row.textContent).toContain("Ada · Queued");
    expect(row.textContent).not.toContain("Setting up");
  });

  it("offers Stop only for online or starting managed Computers", () => {
    const view = renderSection({
      adminComputers: [
        makeAdminComputer({ id: "online", name: "Online" }),
        makeAdminComputer({ id: "starting", name: "Starting", online: false, starting: true }),
        makeAdminComputer({ id: "asleep", name: "Asleep", online: false, asleep: true }),
        makeAdminComputer({ id: "offline", name: "Offline", online: false }),
      ],
    });
    const rows = view.container.querySelectorAll<HTMLElement>(".admin-computers .row");
    expect(rows).toHaveLength(4);

    for (const [index, expected] of [
      [0, true],
      [1, true],
      [2, false],
      [3, false],
    ] as const) {
      const row = rows[index];
      if (!row) throw new Error(`no managed Computer row ${index}`);
      const name = ["Online", "Starting", "Asleep", "Offline"][index];
      expect(within(row).queryByRole("button", { name: `Stop ${name ?? ""}` }) !== null).toBe(
        expected,
      );
    }
  });

  it("asks for inline confirmation before an Admin Stop", async () => {
    const onStopAdminComputer = vi.fn(async () => true);
    const onNote = vi.fn();
    const view = renderSection({
      adminComputers: [makeAdminComputer()],
      onStopAdminComputer,
      onNote,
    });
    const trigger = view.getByRole("button", { name: "Stop Work" });

    press(trigger);
    expect(onStopAdminComputer).not.toHaveBeenCalled();
    const cancel = view.getByRole("button", { name: "Cancel" });
    await waitFor(() => expect(document.activeElement).toBe(cancel));
    expect(
      view.getByText(
        "This stops the Hosted Computer and its running work. Its files and working directory stay saved.",
      ),
    ).toBeTruthy();

    press(cancel);
    const restoredTrigger = view.getByRole("button", { name: "Stop Work" });
    await waitFor(() => expect(document.activeElement).toBe(restoredTrigger));
    expect(onStopAdminComputer).not.toHaveBeenCalled();

    press(restoredTrigger);
    press(view.getByRole("button", { name: "Stop this Hosted Computer?" }));
    await waitFor(() => expect(onStopAdminComputer).toHaveBeenCalledWith("c1"));
    expect(onNote).toHaveBeenNthCalledWith(1, null);
    expect(onNote).toHaveBeenNthCalledWith(2, "settings.computers.admin.stop.done");
    await waitFor(() =>
      expect(document.activeElement).toBe(view.getByRole("button", { name: "Stop Work" })),
    );
  });

  it("explains why Stop is off in an always-on Space", () => {
    const view = renderSection({
      capability: { ...capability, always_on: true },
      adminComputers: [makeAdminComputer()],
    });

    expect(view.queryByRole("button", { name: "Stop Work" })).toBeNull();
    expect(view.queryByRole("button", { name: "Stop this Hosted Computer?" })).toBeNull();
    expect(view.getByText("This Space keeps Hosted Computers awake; Stop is off.")).toBeTruthy();
  });

  it("keeps managed Computers beside a read error and retries the inventory", async () => {
    const onRefresh = vi.fn(async () => {});
    const view = renderSection({
      adminComputers: [makeAdminComputer()],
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
  ] as const)(
    "shows the empty inventory only after a ready read ($status)",
    ({ status, empty }) => {
      const view = renderSection({ status });

      expect(view.queryByText("No managed Computers yet.") !== null).toBe(empty);
    },
  );
});
