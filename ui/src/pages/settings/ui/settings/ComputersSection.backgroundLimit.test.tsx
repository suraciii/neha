import { cleanup, fireEvent, render, waitFor, within } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { Commands, Computer } from "@/shared/api";
import { ProtocolError } from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import { closeShortcutLayer } from "@/shared/lib/interaction";
import ComputersSection from "./ComputersSection";
import {
  defaults,
  makeComputer,
  openAdvanced,
  openDetail,
  press,
  renderSection,
  sshComputer,
  useComputersSectionHooks,
} from "./ComputersSection.testkit";

useComputersSectionHooks();

afterEach(() => {
  cleanup();
  document.body.replaceChildren();
  flush(() => setLocale("en-US"));
});

function localComputer(overrides: Partial<Computer> = {}): Computer {
  return makeComputer({
    kind: "local",
    name: "Work",
    screen: false,
    sandboxed: false,
    max_background_processes: 20,
    max_background_processes_pinned: false,
    ...overrides,
  });
}

function limitGroup(detail: HTMLElement): HTMLElement {
  const group = within(detail).queryByRole("group", { name: "Background process limit" });
  if (!group) throw new Error("no background-limit group");
  return group;
}

async function processRegion(detail: HTMLElement): Promise<HTMLElement> {
  return waitFor(() => {
    const region = within(detail).queryByRole("region", { name: "Background processes" });
    if (!region) throw new Error("no background-process region yet");
    return region;
  });
}

function processItem(overrides: Record<string, unknown> = {}) {
  return {
    session_id: "session-1",
    computer: "c1",
    bot: "b1",
    bot_name: "Scout",
    conversation_name: "Release notes",
    status: "running",
    started_at: new Date(Date.now() - 5 * 60_000).toISOString(),
    can_inspect: true,
    can_stop: true,
    label: "Dev server",
    command: "bun dev",
    cwd: "/workspace/neha/ui",
    pty: true,
    ...overrides,
  };
}

function processCommands(sessions: unknown[] = [], limit: number | null = 20) {
  const command = vi.fn(async (name: string, args?: Record<string, unknown>) => {
    if (name === "background_process_list") {
      return {
        sessions,
        ...(limit === null ? {} : { computer_background_limit: limit }),
      };
    }
    if (name === "background_process_stop") {
      return { session_id: args?.session_id, stopped: true };
    }
    throw new Error(`unexpected command ${name}`);
  });
  return { command } as unknown as Commands;
}

describe("ComputersSection background process limit", () => {
  it("edits and saves a new limit live, then resets to the default", async () => {
    const [computers, setComputers] = createSignal<Computer[]>([localComputer()]);
    const onSetBackgroundLimit = vi.fn(async (computer: Computer, limit: number) => {
      setComputers((current) =>
        current.map((known) =>
          known.id === computer.id ? { ...known, max_background_processes: limit } : known,
        ),
      );
      return { ok: true as const };
    });
    const props = defaults({ onSetBackgroundLimit });
    const view = render(() => <ComputersSection {...props} computers={computers()} />);
    const detail = openDetail(view, "Work");
    openAdvanced(detail);
    const group = limitGroup(detail);
    expect(within(group).getByText("Background process limit")).toBeTruthy();
    expect(within(group).getByText("20")).toBeTruthy();
    expect(within(group).getByText("Default")).toBeTruthy();

    press(within(group).getByRole("button", { name: "Change" }));
    const input = () =>
      within(group).getByRole<HTMLInputElement>("textbox", { name: "Background process limit" });
    expect(input().value).toBe("20");
    const save = () => within(group).getByRole<HTMLButtonElement>("button", { name: "Save" });
    expect(save().disabled).toBe(true);

    fireEvent.input(input(), { target: { value: "25" } });
    flush();
    expect(within(group).queryByText(/higher limit can use/)).toBeNull();
    expect(save().disabled).toBe(false);
    press(save());
    await waitFor(() =>
      expect(onSetBackgroundLimit).toHaveBeenCalledWith(expect.objectContaining({ id: "c1" }), 25),
    );
    await waitFor(() =>
      expect(within(group).getByText("Background process limit updated.")).toBeTruthy(),
    );
    expect(within(group).getByText("25")).toBeTruthy();
    expect(within(group).getByText("Custom")).toBeTruthy();

    // Reset to defaults changes the draft to 20 and still requires Save.
    press(within(group).getByRole("button", { name: "Change" }));
    expect(input().value).toBe("25");
    press(within(group).getByRole("button", { name: "Reset to defaults" }));
    expect(input().value).toBe("20");
    expect(onSetBackgroundLimit).toHaveBeenCalledTimes(1);
    fireEvent.keyDown(input(), { key: "Enter" });
    await waitFor(() =>
      expect(onSetBackgroundLimit).toHaveBeenLastCalledWith(
        expect.objectContaining({ id: "c1" }),
        20,
      ),
    );
    await waitFor(() => expect(within(group).getByText("20")).toBeTruthy());
  });

  it("warns above 40, validates 1 to 100, and keeps a server refusal in the form", async () => {
    const onSetBackgroundLimit = vi
      .fn()
      .mockResolvedValueOnce({
        ok: false,
        error: new ProtocolError("invalid_argument", "refused by the daemon"),
      })
      .mockResolvedValue({ ok: true });
    const view = renderSection({
      computers: [localComputer()],
      onSetBackgroundLimit,
    });
    const detail = openDetail(view, "Work");
    openAdvanced(detail);
    const group = limitGroup(detail);
    press(within(group).getByRole("button", { name: "Change" }));
    const input = () =>
      within(group).getByRole<HTMLInputElement>("textbox", { name: "Background process limit" });
    const save = () => within(group).getByRole<HTMLButtonElement>("button", { name: "Save" });

    fireEvent.input(input(), { target: { value: "50" } });
    flush();
    const warning = within(group).getByRole("status");
    expect(warning.textContent).toContain("A higher limit can use more memory and CPU at once.");
    expect(save().disabled).toBe(false);

    for (const invalid of ["0", "101", "abc", ""]) {
      fireEvent.input(input(), { target: { value: invalid } });
      flush();
      expect(within(group).getByRole("alert").textContent).toBe(
        "Enter a whole number from 1 to 100.",
      );
      expect(save().disabled).toBe(true);
    }

    fireEvent.input(input(), { target: { value: "25" } });
    flush();
    press(save());
    await waitFor(() => expect(onSetBackgroundLimit).toHaveBeenCalledTimes(1));
    await waitFor(() =>
      expect(within(group).getByRole("alert").textContent).toBe("refused by the daemon"),
    );
    expect(
      within(group).getByRole<HTMLInputElement>("textbox", { name: "Background process limit" }),
    ).toBeTruthy();

    // Escape leaves the editor without closing the detail or writing.
    fireEvent.keyDown(input(), { key: "Escape" });
    flush();
    expect(within(group).queryByRole("textbox", { name: "Background process limit" })).toBeNull();
    expect(within(group).getByRole("button", { name: "Change" })).toBeTruthy();
    expect(onSetBackgroundLimit).toHaveBeenCalledTimes(1);

    // The global shortcut layer also cancels the editor first and returns
    // focus to the Change control.
    press(within(group).getByRole("button", { name: "Change" }));
    expect(closeShortcutLayer()).toBe(true);
    flush();
    expect(within(group).queryByRole("textbox", { name: "Background process limit" })).toBeNull();
    await waitFor(() =>
      expect(document.activeElement).toBe(within(group).getByRole("button", { name: "Change" })),
    );
  });

  it("shows offline, pinned, old-daemon, Hosted, and non-owner read-only states", () => {
    const offline = renderSection({
      computers: [localComputer({ online: false })],
    });
    let detail = openDetail(offline, "Work");
    openAdvanced(detail);
    let group = limitGroup(detail);
    expect(within(group).getByText("20")).toBeTruthy();
    expect(within(group).getByText("Default")).toBeTruthy();
    expect(within(group).getByText("Available while this computer is online.")).toBeTruthy();
    expect(within(group).getByRole<HTMLButtonElement>("button", { name: "Change" }).disabled).toBe(
      true,
    );
    cleanup();
    document.body.replaceChildren();

    const offlineUnknown = renderSection({
      computers: [localComputer({ online: false, max_background_processes: undefined })],
    });
    detail = openDetail(offlineUnknown, "Work");
    openAdvanced(detail);
    group = limitGroup(detail);
    expect(within(group).queryByText("20")).toBeNull();
    expect(within(group).getByText("Available while this computer is online.")).toBeTruthy();
    expect(within(group).getByRole<HTMLButtonElement>("button", { name: "Change" }).disabled).toBe(
      true,
    );
    cleanup();
    document.body.replaceChildren();

    const pinned = renderSection({
      computers: [localComputer({ max_background_processes_pinned: true })],
    });
    detail = openDetail(pinned, "Work");
    openAdvanced(detail);
    group = limitGroup(detail);
    expect(within(group).getByText("20")).toBeTruthy();
    expect(within(group).getByText("Set by launch option")).toBeTruthy();
    expect(within(group).queryByRole("button", { name: "Change" })).toBeNull();
    cleanup();
    document.body.replaceChildren();

    const oldDaemon = renderSection({
      computers: [localComputer({ max_background_processes: undefined })],
    });
    detail = openDetail(oldDaemon, "Work");
    openAdvanced(detail);
    group = limitGroup(detail);
    expect(within(group).queryByText("20")).toBeNull();
    expect(within(group).getByText("Update this computer to change the limit here.")).toBeTruthy();
    expect(within(group).queryByRole("button", { name: "Change" })).toBeNull();
    cleanup();
    document.body.replaceChildren();

    const hosted = renderSection({
      computers: [
        makeComputer({ max_background_processes: 20, max_background_processes_pinned: false }),
      ],
    });
    detail = openDetail(hosted, "Work");
    openAdvanced(detail);
    expect(within(detail).queryByRole("group", { name: "Background process limit" })).toBeNull();
    cleanup();
    document.body.replaceChildren();

    const otherOwner = renderSection({
      computers: [localComputer({ owner: "u2" })],
    });
    detail = openDetail(otherOwner, "Work");
    expect(within(detail).queryByRole("group", { name: "Background process limit" })).toBeNull();
  });

  it("shows a whole-machine process section for Local and Hosted but not SSH", async () => {
    const commands = processCommands(
      [
        processItem(),
        processItem({
          session_id: "session-2",
          bot_name: "Karl",
          can_inspect: false,
          conversation_name: "Should not leak",
          label: "Secret",
        }),
      ],
      2,
    );
    const view = renderSection({
      computers: [localComputer({ max_background_processes: 2 })],
      commands,
    });
    const detail = openDetail(view, "Work");
    const region = await processRegion(detail);
    expect(within(region).getByRole("heading", { name: "Background processes" })).toBeTruthy();
    await waitFor(() => expect(within(region).getByText("2 / 2 running")).toBeTruthy());
    await waitFor(() => expect(within(region).getByText("Scout")).toBeTruthy());
    expect(within(region).getByText("Karl")).toBeTruthy();
    expect(within(region).getByText("Release notes")).toBeTruthy();
    expect(within(region).getByText("Dev server")).toBeTruthy();
    expect(within(region).getByText("Another user's process")).toBeTruthy();
    expect(within(region).queryByText("Should not leak")).toBeNull();
    expect(
      within(region).getByRole("button", { name: "Stop Another user's process" }),
    ).toBeTruthy();
    expect(within(region).queryByText(/reached its background process limit/)).toBeNull();
    openAdvanced(detail);
    expect(limitGroup(detail)).toBeTruthy();
    cleanup();
    document.body.replaceChildren();

    const hostedView = renderSection({
      computers: [
        makeComputer({
          kind: "hosted",
          name: "Studio",
          max_background_processes: 20,
          max_background_processes_pinned: false,
        }),
      ],
      commands: processCommands([], 20),
    });
    const hostedDetail = openDetail(hostedView, "Studio");
    const hostedRegion = await processRegion(hostedDetail);
    await waitFor(() => expect(within(hostedRegion).getByText("0 / 20 running")).toBeTruthy());
    expect(within(hostedRegion).queryByRole("button", { name: /^Stop / })).toBeNull();
    openAdvanced(hostedDetail);
    expect(
      within(hostedDetail).queryByRole("group", { name: "Background process limit" }),
    ).toBeNull();
    cleanup();
    document.body.replaceChildren();

    const sshCommands = processCommands([], 20);
    const sshView = renderSection({
      computers: [sshComputer({ name: "Build" })],
      commands: sshCommands,
    });
    const sshDetail = openDetail(sshView, "Build");
    expect(within(sshDetail).queryByRole("region", { name: "Background processes" })).toBeNull();
    expect(sshCommands.command).not.toHaveBeenCalled();
  });

  it("folds only ended rows under Recently ended and omits an empty old-daemon section", async () => {
    const endedCommands = processCommands(
      [
        processItem({
          status: "exited",
          exit_code: 0,
          can_stop: false,
          label: "Build",
        }),
      ],
      20,
    );
    const view = renderSection({
      computers: [localComputer()],
      commands: endedCommands,
    });
    const detail = openDetail(view, "Work");
    const region = await processRegion(detail);
    await waitFor(() => expect(within(region).getByText("0 / 20 running")).toBeTruthy());
    const fold = await waitFor(() =>
      within(region).getByRole("button", { name: "Recently ended" }),
    );
    await waitFor(() => expect(fold.getAttribute("aria-expanded")).toBe("true"));
    expect(within(region).getByText("Build")).toBeTruthy();
    expect(within(region).queryByRole("button", { name: /^Stop / })).toBeNull();
    expect(within(region).queryByText(/reached its background process limit/)).toBeNull();
    cleanup();
    document.body.replaceChildren();

    const oldCommands = processCommands([], null);
    const oldView = renderSection({
      computers: [localComputer({ max_background_processes: undefined })],
      commands: oldCommands,
    });
    const oldDetail = openDetail(oldView, "Work");
    await waitFor(() =>
      expect(oldCommands.command).toHaveBeenCalledWith("background_process_list", {
        computer: "c1",
      }),
    );
    flush();
    expect(within(oldDetail).queryByRole("region", { name: "Background processes" })).toBeNull();
  });
});
