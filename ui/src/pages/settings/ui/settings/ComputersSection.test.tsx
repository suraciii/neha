import { cleanup, fireEvent, render, waitFor, within } from "@solidjs/testing-library";
import { type ComponentProps, createSignal, flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { Computer } from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import type { AdminComputer, DesktopCapability } from "../../model/store";
import ComputersSection from "./ComputersSection";
import { createComputersSectionState } from "./sectionState";

type Props = ComponentProps<typeof ComputersSection>;
type Command = "onRevoke" | "onReset" | "onDelete" | "onStop" | "onStopAdminComputer";

const capability: DesktopCapability = {
  desktops: true,
  limit: 3,
  used: 1,
  space_limit: 5,
  space_used: 1,
  always_on: false,
};

function makeComputer(overrides: Partial<Computer> = {}): Computer {
  return {
    id: "c1",
    owner: "u1",
    kind: "hosted",
    online: true,
    workspace: "/workspace/work",
    name: "Work",
    sharing: "exclusive",
    space: false,
    screen: true,
    asleep: false,
    starting: false,
    supports_grants: true,
    supports_full_access: true,
    sandboxed: true,
    ...overrides,
  };
}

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
    shown: true,
    state: createComputersSectionState(),
    admin: true,
    computers: [],
    bots: [],
    computersCapability: { ...capability },
    adminComputers: [],
    busy: false,
    onCreate: async () => true,
    onRename: async () => true,
    onSetDesktopQuotas: async () => true,
    onStopAdminComputer: async () => true,
    onOpenDesktop: () => {},
    onWake: async () => true,
    onStop: async () => true,
    onDelete: async () => true,
    onShare: async () => true,
    onReset: async () => true,
    onAdd: async () => true,
    onRevoke: async () => true,
    onNote: () => {},
    ...overrides,
  };
}

function renderSection(overrides: Partial<Props> = {}) {
  const props = defaults(overrides);
  const view = render(() => <ComputersSection {...props} />);
  return { ...view, props };
}

function press(element: Element) {
  fireEvent.click(element);
  flush();
}

const destructiveCases: Array<{
  name: string;
  trigger: string;
  confirm: string;
  hint: string;
  command: Command;
  computers?: Computer[];
  adminComputers?: AdminComputer[];
  done?: string;
}> = [
  {
    name: "Local revoke",
    trigger: "Revoke access",
    confirm: "Revoke Work?",
    hint: "Revoking deletes this Computer's credential and disconnects it. The record stays offline with its Bots assigned and waiting; pairing again creates a new Computer.",
    command: "onRevoke",
    computers: [makeComputer({ kind: "local" })],
    done: "settings.computers.revoke.done",
  },
  {
    name: "Hosted reset",
    trigger: "Reset Workspace",
    confirm: "Reset Work?",
    hint: "This clears every Bot's directory in this Computer's Workspace. Each Bot keeps its memory and Chats.",
    command: "onReset",
    computers: [makeComputer()],
    done: "settings.computers.reset.done",
  },
  {
    name: "Desktop delete",
    trigger: "Delete",
    confirm: "Delete Work?",
    hint: "This removes the Desktop and its files.",
    command: "onDelete",
    computers: [makeComputer()],
    done: "settings.computers.desktop.delete.done",
  },
  {
    name: "owner Desktop Stop",
    trigger: "Stop",
    confirm: "Stop Work?",
    hint: "Stops this Desktop only when no run is active and no one is viewing its screen. Its files and Workspace stay saved.",
    command: "onStop",
    computers: [makeComputer()],
  },
  {
    name: "Managed Computer Stop",
    trigger: "Stop",
    confirm: "Stop this Desktop?",
    hint: "This stops the Desktop and its running work. Its files and Workspace stay saved.",
    command: "onStopAdminComputer",
    adminComputers: [makeAdminComputer()],
    done: "settings.computers.admin.stop.done",
  },
];

beforeEach(() => setLocale("en-US"));

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
});

describe("ComputersSection confirmations", () => {
  it.each(destructiveCases)(
    "$name asks for inline confirmation before writing",
    async (testCase) => {
      const command = vi.fn(async () => true);
      const onNote = vi.fn();
      const view = renderSection({
        computers: testCase.computers ?? [],
        adminComputers: testCase.adminComputers ?? [],
        onNote,
        [testCase.command]: command,
      });
      const trigger = view.getByRole("button", { name: testCase.trigger });

      press(trigger);
      expect(command).not.toHaveBeenCalled();
      const cancel = view.getByRole("button", { name: "Cancel" });
      await waitFor(() => expect(document.activeElement).toBe(cancel));
      expect(view.getByText(testCase.hint)).toBeTruthy();

      press(cancel);
      await waitFor(() =>
        expect(document.activeElement).toBe(view.getByRole("button", { name: testCase.trigger })),
      );
      expect(command).not.toHaveBeenCalled();

      press(view.getByRole("button", { name: testCase.trigger }));
      press(view.getByRole("button", { name: testCase.confirm }));
      await waitFor(() => expect(command).toHaveBeenCalledWith("c1"));
      if (testCase.done) {
        await waitFor(() => expect(onNote).toHaveBeenCalledWith(testCase.done));
      }
      await waitFor(() =>
        expect(document.activeElement).toBe(view.getByRole("button", { name: testCase.trigger })),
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
    const rows = view.container.querySelectorAll<HTMLElement>(".computer-rows .row");
    expect(rows).toHaveLength(4);

    for (const [index, expected] of [
      [0, "Stop"],
      [1, "Stop"],
      [2, "Wake"],
      [3, null],
    ] as const) {
      const row = rows[index];
      if (!row) throw new Error(`no Computer row ${index}`);
      const actions = within(row);
      expect(actions.queryByRole("button", { name: "Stop" }) !== null).toBe(expected === "Stop");
      expect(actions.queryByRole("button", { name: "Wake" }) !== null).toBe(expected === "Wake");
    }
  });

  it("keeps Stop unavailable for owner and managed Computers in an always-on Space", () => {
    const view = renderSection({
      computers: [makeComputer()],
      adminComputers: [makeAdminComputer()],
      computersCapability: { ...capability, always_on: true },
    });

    expect(view.queryByRole("button", { name: "Stop" })).toBeNull();
    expect(view.queryByRole("button", { name: "Stop Work?" })).toBeNull();
    expect(view.queryByRole("button", { name: "Stop this Desktop?" })).toBeNull();
    expect(view.getByText("This Space keeps Desktops awake; Stop is off.")).toBeTruthy();
  });

  it("keeps a failed reset armed and returns focus to Cancel", async () => {
    const onReset = vi.fn(async () => false);
    onReset.mockResolvedValueOnce(false).mockResolvedValueOnce(true);
    const onNote = vi.fn();
    const view = renderSection({ computers: [makeComputer()], onReset, onNote });
    const trigger = view.getByRole("button", { name: "Reset Workspace" });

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
      expect(document.activeElement).toBe(view.getByRole("button", { name: "Reset Workspace" })),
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
    const trigger = view.getByRole("button", { name: "Delete" });
    const focus = vi.spyOn(trigger, "focus");

    press(trigger);
    press(view.getByRole("button", { name: "Delete Work?" }));
    await waitFor(() => expect(view.container.querySelector(".computer-rows")).toBeNull());
    expect(onDelete).toHaveBeenCalledWith("c1");
    expect(trigger.isConnected).toBe(false);
    expect(focus).not.toHaveBeenCalled();
  });
});
