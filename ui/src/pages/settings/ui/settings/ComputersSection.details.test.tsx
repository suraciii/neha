import { cleanup, fireEvent, render, waitFor, within } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { describe, expect, it, vi } from "vitest";
import type { Computer, LocalExecutionPolicy, ScreenGeometry } from "@/shared/api";
import { ProtocolError } from "@/shared/api";
import { closeShortcutLayer } from "@/shared/lib/interaction";
import ComputersSection from "./ComputersSection";
import {
  backToList,
  bot,
  defaults,
  desktopBridge,
  makeComputer,
  menuItem,
  openAdvanced,
  openDetail,
  openPairAdd,
  openPolicy,
  press,
  renderSection,
  rowMenu,
  sshComputer,
  useComputersSectionHooks,
} from "./ComputersSection.testkit";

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

describe("ComputersSection pages", () => {
  it("opens one Computer from its row and returns the keyboard to that row", async () => {
    const view = renderSection({
      computers: [
        makeComputer({ id: "c1", name: "Work" }),
        makeComputer({ id: "c2", name: "Lab" }),
      ],
    });

    press(view.getByRole("button", { name: /Open Work,/ }));
    const detail = view.container.querySelector('.computers-detail[data-computer="c1"]');
    expect(detail).toBeTruthy();
    expect(detail?.querySelector(".computers-detail__name")?.textContent).toBe("Work");
    await waitFor(() =>
      expect(document.activeElement).toBe(detail?.querySelector(".computers-detail__name")),
    );

    press(view.container.querySelector(".settings__back") as HTMLButtonElement);
    await waitFor(() =>
      expect(document.activeElement).toBe(
        view.container.querySelector('.computers-row[data-computer="c1"]'),
      ),
    );

    press(view.getByRole("button", { name: /Open Work,/ }));
    closeShortcutLayer();
    flush();
    expect(view.container.querySelector(".computers-detail")).toBeNull();
    await waitFor(() =>
      expect(document.activeElement).toBe(
        view.container.querySelector('.computers-row[data-computer="c1"]'),
      ),
    );
  });

  it("hides an unpaired Local Computer but keeps one from an older server", () => {
    const hidden = {
      ...makeComputer({ id: "old", kind: "local", name: "Old" }),
      paired: false,
    } as Computer;
    const view = renderSection({
      computers: [
        hidden,
        makeComputer({ id: "mine", kind: "local", name: "Mine", online: true }),
        makeComputer({ id: "legacy", kind: "local", name: "Legacy" }),
      ],
    });
    const names = [...view.container.querySelectorAll(".computers-row__name")].map(
      (name) => name.textContent,
    );
    expect(names).toEqual(["Mine", "Legacy"]);
  });

  it("names the Space in the Remove trigger, confirmation, and hint", async () => {
    const onRevoke = vi.fn(async () => true);
    const view = renderSection({
      spaceName: "Core Space",
      computers: [makeComputer({ kind: "local", name: "Work" })],
      onRevoke,
    });
    openDetail(view, "Work");
    const trigger = view.getByRole("button", { name: "Remove from Core Space Work" });
    expect(trigger.textContent?.trim()).toBe("Remove from Core Space");
    press(trigger);
    expect(view.getByRole("button", { name: "Remove from Core Space" })).toBeTruthy();
    expect(
      view.getByText(
        "After removal, this computer disconnects from the current Space; any Bot that ran on it needs another computer.",
      ),
    ).toBeTruthy();
    expect(view.queryByRole("button", { name: /Unpair/ })).toBeNull();
    press(view.getByRole("button", { name: "Remove from Core Space" }));
    await waitFor(() => expect(onRevoke).toHaveBeenCalledWith("c1"));
  });

  it("opens a newly paired Computer with its granted Bot and offline next step", async () => {
    const [computers, setComputers] = createSignal<Computer[]>([]);
    const onAdd = vi.fn(async (code: string) => {
      expect(code).toBe("ABCD-2345");
      setComputers([
        makeComputer({
          id: "new-1",
          kind: "local",
          name: "Studio",
          online: false,
          paired: true,
          granted_bots: ["b1"],
        }),
      ]);
      return "new-1";
    });
    const onNote = vi.fn();
    const props = defaults({ onAdd, onNote, bots: [bot] });
    const view = render(() => <ComputersSection {...props} computers={computers()} />);
    openPairAdd(view);
    const code = view.container.querySelector<HTMLInputElement>('[name="pairing_code"]');
    if (!code) throw new Error("no pairing code field");
    flush(() => fireEvent.input(code, { target: { value: "ABCD-2345" } }));
    press(view.getByRole("button", { name: "Add computer" }));

    await waitFor(() =>
      expect(view.container.querySelector('.computers-detail[data-computer="new-1"]')).toBeTruthy(),
    );
    const detail = view.container.querySelector<HTMLElement>(".computers-detail");
    expect(detail?.querySelector(".computers-detail__name")?.textContent).toBe("Studio");
    expect(detail?.textContent).toContain("Reconnect Studio");
    expect(detail?.textContent).toContain("neha computer service install");
    expect(detail?.textContent).toContain("neha computer run");
    expect(detail?.textContent).toContain("Scout");
    expect(detail?.textContent).not.toContain("Offline · Paired");
    expect(onNote).toHaveBeenCalledWith("settings.computers.add.done");
  });

  it("hides CLI online commands and keeps Remove on an offline desktop-managed remote This computer", async () => {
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
    expect(detail?.textContent).not.toContain("neha computer service install");
    expect(detail?.textContent).not.toContain("neha computer run");
    expect(view.getByRole("button", { name: "Remove from Acme Ada's MacBook" })).toBeTruthy();
  });

  it("renames a Local Computer on the Server and never writes a browser alias", async () => {
    const [computers, setComputers] = createSignal<Computer[]>([
      makeComputer({ kind: "local", name: "Workstation" }),
    ]);
    const onRename = vi.fn(async (computer: string, name: string) => {
      setComputers((current) =>
        current.map((known) => (known.id === computer ? { ...known, name } : known)),
      );
      return true;
    });
    const onNote = vi.fn();
    const setItem = vi.spyOn(Storage.prototype, "setItem");
    const props = defaults({ onRename, onNote });
    const view = render(() => <ComputersSection {...props} computers={computers()} />);
    openDetail(view, "Workstation");
    rowMenu(view, "Workstation");
    expect(() => menuItem(view, "Name on this device Workstation")).toThrow();
    press(menuItem(view, "Rename Workstation"));
    const input = view.container.querySelector<HTMLInputElement>('[name="computer_rename"]');
    if (!input) throw new Error("no Rename field");
    expect(input.value).toBe("Workstation");
    flush(() => fireEvent.input(input, { target: { value: "Ada's PC" } }));
    press(view.getByRole("button", { name: "Save" }));

    await waitFor(() => expect(onRename).toHaveBeenCalledWith("c1", "Ada's PC"));
    await waitFor(() =>
      expect(view.container.querySelector(".computers-detail__name")?.textContent).toBe("Ada's PC"),
    );
    expect(onNote).toHaveBeenCalledWith("settings.computers.rename.done");
    expect(setItem).not.toHaveBeenCalled();
    expect(Object.keys(localStorage).some((key) => key.startsWith("neha.computerAlias."))).toBe(
      false,
    );
  });

  it("offers Rename for a Local Space's own machine through the Server", async () => {
    Object.defineProperty(window, "nehaDesktop", {
      configurable: true,
      value: desktopBridge({ isLocalSpace: true }),
    });
    const [computers, setComputers] = createSignal<Computer[]>([
      {
        ...makeComputer({ kind: "local", name: "This computer", space: true }),
        paired: true,
      } as Computer,
    ]);
    const onRename = vi.fn(async (computer: string, name: string) => {
      setComputers((current) =>
        current.map((known) => (known.id === computer ? { ...known, name } : known)),
      );
      return true;
    });
    const props = defaults({ onRename });
    const view = render(() => <ComputersSection {...props} computers={computers()} />);
    openDetail(view, "Default Computer");
    rowMenu(view, "Default Computer");
    expect(menuItem(view, "Rename Default Computer")).toBeTruthy();
    press(menuItem(view, "Rename Default Computer"));
    const input = view.container.querySelector<HTMLInputElement>('[name="computer_rename"]');
    if (!input) throw new Error("no Rename field");
    expect(input.value).toBe("This computer");
    flush(() => fireEvent.input(input, { target: { value: "Studio" } }));
    press(view.getByRole("button", { name: "Save" }));
    await waitFor(() => expect(onRename).toHaveBeenCalledWith("c1", "Studio"));
    await waitFor(() =>
      expect(view.container.querySelector(".computers-detail__name")?.textContent).toBe("Studio"),
    );
  });

  it("returns to the list when the open Computer leaves the read", async () => {
    const [computers, setComputers] = createSignal<Computer[]>([makeComputer()]);
    const props = defaults();
    const view = render(() => <ComputersSection {...props} computers={computers()} />);
    openDetail(view, "Work");
    setComputers([]);
    flush();

    expect(view.container.querySelector(".computers-detail")).toBeNull();
    expect(view.getByText("No Computer added yet")).toBeTruthy();
    await waitFor(() =>
      expect(document.activeElement).toBe(view.container.querySelector(".computers-add-trigger")),
    );
  });

  it("offers a real pairing after another device unpairs this computer", async () => {
    const bridge = desktopBridge({
      localComputerId: async () => "p1",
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
    const onAdd = vi.fn(async () => "p1");
    const machine = {
      ...makeComputer({ id: "p1", kind: "local", name: "This machine", online: true }),
      paired: true,
    } as Computer;
    const [computers, setComputers] = createSignal<Computer[]>([machine]);
    const props = defaults({ onAdd });
    const view = render(() => <ComputersSection {...props} computers={computers()} />);
    await waitFor(() => expect(view.container.querySelector(".computers-row")).toBeTruthy());

    // Another device unpairs this computer. The shell still names its old id,
    // but the record is history: no row, no stale Connected, and a fresh way in.
    setComputers([{ ...machine, paired: false, online: false } as Computer]);
    flush();
    expect(view.container.querySelector(".computers-row")).toBeNull();
    expect(view.getByText("This computer")).toBeTruthy();
    const connect = view.getByRole<HTMLButtonElement>("button", {
      name: /Add this computer/,
    });
    expect(connect.disabled).toBe(false);

    press(connect);
    await waitFor(() => expect(onAdd).toHaveBeenCalledWith("ABCD2345"));
    const notifyConnected = bridge.states[0];
    if (!notifyConnected) throw new Error("no shell state subscription");
    notifyConnected({ phase: "connected" });
    flush();
    expect(view.getByText("This computer")).toBeTruthy();
    expect(view.queryByText("This computer is connected")).toBeNull();

    // A genuine re-pair lists a current record again, and the setup row stands
    // down; the old unpaired record never becomes a grant target.
    setComputers([machine]);
    flush();
    await waitFor(() => expect(view.container.querySelector(".computers-row")).toBeTruthy());
    expect(view.container.querySelector(".computer-setup")).toBeNull();
  });

  it("does not offer Remove for this computer", () => {
    Object.defineProperty(window, "nehaDesktop", {
      configurable: true,
      value: desktopBridge({ isLocalSpace: true }),
    });
    const view = renderSection({
      computers: [
        {
          ...makeComputer({ kind: "local", name: "This computer", space: true }),
          paired: true,
        } as Computer,
      ],
    });
    openDetail(view, "Default Computer");
    expect(view.queryByRole("button", { name: /Remove from/ })).toBeNull();
  });

  it("keeps Remove for a remote Local Space's own computer", () => {
    const view = renderSection({
      computers: [
        {
          ...makeComputer({ kind: "local", name: "This computer", space: true }),
          paired: true,
        } as Computer,
      ],
    });
    openDetail(view, "Default Computer");
    expect(view.getByRole("button", { name: /Remove from/ })).toBeTruthy();
  });

  it("disarms an action when its page closes", () => {
    const view = renderSection({ computers: [makeComputer()] });
    openDetail(view, "Work");
    rowMenu(view, "Work");
    press(menuItem(view, "Reset working directory Work"));
    expect(view.container.querySelector(".inline-confirm")).toBeTruthy();

    backToList(view);
    expect(view.container.querySelector(".inline-confirm")).toBeNull();
    openDetail(view, "Work");
    expect(view.container.querySelector(".inline-confirm")).toBeNull();
  });

  it("closes the grant picker when a different settings section opens", () => {
    const [shown, setShown] = createSignal(true);
    const props = defaults({
      computers: [
        makeComputer({
          kind: "local",
          name: "Studio",
          sharing: "shared",
          home_bots: ["b1"],
        }),
      ],
      bots: [bot, { ...bot, id: "b2", name: "Nova", computer: "c9" }],
    });
    const view = render(() => <ComputersSection {...props} shown={shown()} />);
    openDetail(view, "Studio");
    press(view.getByRole("button", { name: /Choose a Bot/ }));
    expect(view.container.querySelector(".computer-grant")).toBeTruthy();

    setShown(false);
    flush();
    setShown(true);
    flush();
    expect(view.container.querySelector(".computers-detail")).toBeNull();
    expect(view.container.querySelector(".computer-grant")).toBeNull();
  });

  it("puts each group's rows on one surface under the group title", () => {
    const view = renderSection({
      computers: [
        makeComputer({
          kind: "local",
          name: "Studio",
          sharing: "shared",
          home_bots: ["b1"],
        }),
      ],
      bots: [bot],
    });
    const detail = openDetail(view, "Studio");

    // The Bots group: its title and grant entry sit above one card of rows.
    const bots = detail.querySelector<HTMLElement>(".computer-bots");
    if (!bots) throw new Error("no Bots group");
    const titlebar = bots.querySelector<HTMLElement>(".computer-bots__titlebar");
    const surface = bots.querySelector<HTMLElement>(".computer-bots__surface");
    if (!titlebar || !surface) throw new Error("no Bots surface");
    expect(titlebar.contains(surface)).toBe(false);
    expect(surface.contains(bots.querySelector(".computer-bot"))).toBe(true);
    expect(surface.querySelector(".computer-bot__row")).toBeTruthy();

    // Permissions: one card of rows, its title outside the card.
    const permissions = detail.querySelector<HTMLElement>(
      'section.computer-group[aria-labelledby="computer-permissions-title"]',
    );
    if (!permissions) throw new Error("no Permissions group");
    const body = permissions.querySelector<HTMLElement>(".computer-group__body");
    if (!body) throw new Error("no Permissions surface");
    expect(body.contains(permissions.querySelector("h3"))).toBe(false);
    expect(body.querySelector(".computer-policy")).toBeTruthy();
    expect(body.querySelector(".computer-device__permission")).toBeTruthy();

    // The Advanced fold is its own card, and its MCP row adds no second one.
    const advanced = detail.querySelector<HTMLElement>(".computer-fold.computer-advanced");
    if (!advanced) throw new Error("no Advanced fold");
    openAdvanced(detail);
    const mcp = advanced.querySelector<HTMLElement>(".computer-mcp");
    if (!mcp) throw new Error("no MCP row inside Advanced");
    const head = mcp.querySelector<HTMLElement>(".computer-mcp__head");
    const mcpBody = mcp.querySelector<HTMLElement>(".computer-mcp__body");
    if (!head || !mcpBody) throw new Error("no MCP section body");
    expect(head.contains(mcpBody)).toBe(false);
  });
});

describe("ComputersSection background processes", () => {
  it("names the processes a Computer stop or reset ends", async () => {
    const onRunningProcesses = vi.fn(async () => 2);
    const view = renderSection({ computers: [makeComputer()], onRunningProcesses });

    rowMenu(view, "Work");
    press(menuItem(view, "Stop Work"));
    await waitFor(() => expect(onRunningProcesses).toHaveBeenCalledWith("c1"));
    await waitFor(() =>
      expect(
        view.getByRole("button", { name: "Stop Work and 2 background processes?" }),
      ).toBeTruthy(),
    );
    expect(view.getByText(/2 background processes running there end too\./)).toBeTruthy();
    press(view.getByRole("button", { name: "Cancel" }));

    onRunningProcesses.mockResolvedValueOnce(1);
    rowMenu(view, "Work");
    press(menuItem(view, "Reset working directory Work"));
    await waitFor(() =>
      expect(
        view.getByRole("button", { name: "Reset Work and 1 background process?" }),
      ).toBeTruthy(),
    );
    expect(view.getByText(/ends 1 background process running there\./)).toBeTruthy();
  });

  it("keeps the confirmation's count live while it is open", async () => {
    let count = 2;
    const listeners = new Set<(computer: string) => void>();
    const view = renderSection({
      computers: [makeComputer()],
      onRunningProcesses: async () => count,
      onWatchProcessChanges: (listener) => {
        listeners.add(listener);
        return () => listeners.delete(listener);
      },
    });

    rowMenu(view, "Work");
    press(menuItem(view, "Stop Work"));
    await waitFor(() =>
      expect(
        view.getByRole("button", { name: "Stop Work and 2 background processes?" }),
      ).toBeTruthy(),
    );

    // The wake names this Computer: the count follows the live process list so
    // a confirmation that waits does not name a stale total.
    count = 1;
    for (const listener of listeners) listener("c1");
    await waitFor(() =>
      expect(
        view.getByRole("button", { name: "Stop Work and 1 background process?" }),
      ).toBeTruthy(),
    );

    // Another Computer's wake is not this confirmation's business.
    count = 3;
    for (const listener of listeners) listener("c9");
    flush();
    await waitFor(() =>
      expect(
        view.getByRole("button", { name: "Stop Work and 1 background process?" }),
      ).toBeTruthy(),
    );
  });

  it("keeps the newest count when an older read answers late", async () => {
    const answers: ((count: number | null) => void)[] = [];
    const listeners = new Set<(computer: string) => void>();
    const view = renderSection({
      computers: [makeComputer()],
      onRunningProcesses: () =>
        new Promise<number | null>((resolve) => {
          answers.push(resolve);
        }),
      onWatchProcessChanges: (listener) => {
        listeners.add(listener);
        return () => listeners.delete(listener);
      },
    });

    rowMenu(view, "Work");
    press(menuItem(view, "Stop Work"));
    await waitFor(() => expect(answers).toHaveLength(1));
    // The confirmation opens while the first read is still in flight; a wake
    // starts a newer read.
    for (const listener of listeners) listener("c1");
    await waitFor(() => expect(answers).toHaveLength(2));

    answers[1]?.(1);
    await waitFor(() =>
      expect(
        view.getByRole("button", { name: "Stop Work and 1 background process?" }),
      ).toBeTruthy(),
    );
    // The stale first answer must not overwrite the newer count.
    answers[0]?.(5);
    flush();
    await waitFor(() =>
      expect(
        view.getByRole("button", { name: "Stop Work and 1 background process?" }),
      ).toBeTruthy(),
    );
  });
});

// A Local Computer's execution policy belongs to its detail page: the list row
// is one button, so a control nested there would be two targets in one.
describe("ComputersSection execution policy", () => {
  const localComputer = (overrides: Partial<Computer> = {}) =>
    makeComputer({ kind: "local", name: "Work", screen: false, sandboxed: false, ...overrides });

  function policyGroup(detail: HTMLElement): HTMLElement {
    const group = within(detail).queryByRole("radiogroup", { name: "Execution policy" });
    if (group) return group;
    openPolicy(detail);
    return within(detail).getByRole("radiogroup", { name: "Execution policy" });
  }

  function checkedPolicy(detail: HTMLElement): string | undefined {
    return [...policyGroup(detail).querySelectorAll<HTMLInputElement>('input[type="radio"]')].find(
      (input) => input.checked,
    )?.value;
  }

  it("shows the recorded policy, and Ask once while none was chosen", () => {
    const recorded = renderSection({
      computers: [localComputer({ execution_policy: "ask_every" })],
    });
    expect(checkedPolicy(openDetail(recorded, "Work"))).toBe("ask_every");
    cleanup();

    const unchosen = renderSection({ computers: [localComputer()] });
    const detail = openDetail(unchosen, "Work");
    expect(checkedPolicy(detail)).toBe("ask_first");
    const choices = [
      ...policyGroup(detail).querySelectorAll<HTMLInputElement>('input[type="radio"]'),
    ];
    expect(choices.map((choice) => choice.value)).toEqual(["allow", "ask_first", "ask_every"]);
    expect(
      within(detail).getByText(
        "Runs your actions directly in your Chats, solo Groups or Boards, and your own scheduled Automations; Auto review still checks changes after reading external content.",
      ),
    ).toBeTruthy();
  });

  it("writes the chosen policy and keeps the confirmed value", async () => {
    const [computers, setComputers] = createSignal<Computer[]>([
      localComputer({ execution_policy: "ask_first" }),
    ]);
    const onSetExecutionPolicy = vi.fn(async (computer: Computer, policy: LocalExecutionPolicy) => {
      setComputers((current) =>
        current.map((known) =>
          known.id === computer.id ? { ...known, execution_policy: policy } : known,
        ),
      );
      return true;
    });
    const onNote = vi.fn();
    const props = defaults({ onSetExecutionPolicy, onNote });
    const view = render(() => <ComputersSection {...props} computers={computers()} />);
    const detail = openDetail(view, "Work");

    press(within(policyGroup(detail)).getByRole("radio", { name: /Ask every time/ }));
    await waitFor(() =>
      expect(onSetExecutionPolicy).toHaveBeenCalledWith(
        expect.objectContaining({ id: "c1" }),
        "ask_every",
      ),
    );
    await waitFor(() => expect(checkedPolicy(detail)).toBe("ask_every"));
    expect(onNote).toHaveBeenCalledWith("settings.computers.policy.saved");
  });

  it("keeps the policy editable while the Computer is offline", async () => {
    // The policy is a stored preference, not an action on the running machine:
    // an offline Computer must not read as if its policy were disabled.
    const onSetExecutionPolicy = vi.fn(async () => true);
    const view = renderSection({
      computers: [localComputer({ online: false, execution_policy: "ask_first" })],
      onSetExecutionPolicy,
    });
    const detail = openDetail(view, "Work");
    const group = policyGroup(detail);
    const choices = [...group.querySelectorAll<HTMLInputElement>('input[type="radio"]')];
    expect(choices.length).toBe(3);
    expect(choices.some((choice) => choice.disabled)).toBe(false);
    press(within(group).getByRole("radio", { name: /Ask every time/ }));
    await waitFor(() =>
      expect(onSetExecutionPolicy).toHaveBeenCalledWith(
        expect.objectContaining({ id: "c1" }),
        "ask_every",
      ),
    );
  });

  it("puts the control back when the Space refuses the write", async () => {
    const onSetExecutionPolicy = vi.fn(async () => false);
    const onNote = vi.fn();
    const view = renderSection({
      computers: [localComputer({ execution_policy: "ask_first" })],
      onSetExecutionPolicy,
      onNote,
    });
    const detail = openDetail(view, "Work");

    press(within(policyGroup(detail)).getByRole("radio", { name: /Run directly/ }));
    await waitFor(() => expect(onSetExecutionPolicy).toHaveBeenCalledTimes(1));
    await waitFor(() => expect(checkedPolicy(detail)).toBe("ask_first"));
    expect(onNote).not.toHaveBeenCalledWith("settings.computers.policy.saved");
  });

  it("shows the Space's reason in place and keeps the confirmed choice", async () => {
    const onSetExecutionPolicy = vi.fn(async () => false);
    const view = renderSection({
      computers: [localComputer({ execution_policy: "ask_first" })],
      onSetExecutionPolicy,
    });
    const detail = openDetail(view, "Work");
    press(within(policyGroup(detail)).getByRole("radio", { name: /Run directly/ }));
    const policyFold = () => {
      const fold = detail.querySelector<HTMLElement>("details.computer-policy");
      if (!fold) throw new Error("no execution-policy fold");
      return fold;
    };
    await waitFor(() =>
      expect(within(policyFold()).getByRole("alert").textContent).toBe(
        "The execution policy was not saved. Try again.",
      ),
    );
    // A refusal never leaves the row claiming a choice the Space did not take.
    expect(checkedPolicy(detail)).toBe("ask_first");
    expect(within(policyGroup(detail)).getByRole("radio", { name: /Run directly/ })).toBeTruthy();
  });

  it("keeps the control out of Hosted Computers", () => {
    const hosted = renderSection({ computers: [makeComputer()] });
    expect(within(openDetail(hosted, "Work")).queryByRole("radiogroup")).toBeNull();
  });

  it("offers an SSH Computer Ask every time and Run directly, never Ask once", () => {
    const recorded = renderSection({
      computers: [sshComputer({ id: "s1", execution_policy: "allow" })],
    });
    const detail = openDetail(recorded, "Build");
    expect(checkedPolicy(detail)).toBe("allow");
    const choices = [
      ...policyGroup(detail).querySelectorAll<HTMLInputElement>('input[type="radio"]'),
    ];
    expect(choices.map((choice) => choice.value)).toEqual(["allow", "ask_every"]);
    expect(detail.textContent).toContain("Run directly");
    expect(detail.textContent).toContain("Ask every time");
    expect(detail.textContent).not.toContain("Ask once");
    cleanup();

    const unchosen = renderSection({ computers: [sshComputer({ id: "s2" })] });
    expect(checkedPolicy(openDetail(unchosen, "Build"))).toBe("ask_every");
  });

  it("writes an SSH Computer's chosen policy", async () => {
    const [computers, setComputers] = createSignal<Computer[]>([sshComputer({ id: "s1" })]);
    const onSetExecutionPolicy = vi.fn(async (computer: Computer, policy: LocalExecutionPolicy) => {
      setComputers((current) =>
        current.map((known) =>
          known.id === computer.id ? { ...known, execution_policy: policy } : known,
        ),
      );
      return true;
    });
    const onNote = vi.fn();
    const props = defaults({ onSetExecutionPolicy, onNote });
    const view = render(() => <ComputersSection {...props} computers={computers()} />);
    const detail = openDetail(view, "Build");
    expect(checkedPolicy(detail)).toBe("ask_every");

    press(within(policyGroup(detail)).getByRole("radio", { name: /Run directly/ }));
    await waitFor(() =>
      expect(onSetExecutionPolicy).toHaveBeenCalledWith(
        expect.objectContaining({ id: "s1" }),
        "allow",
      ),
    );
    await waitFor(() => expect(checkedPolicy(detail)).toBe("allow"));
    expect(onNote).toHaveBeenCalledWith("settings.computers.policy.saved");
  });
});

describe("ComputersSection working directory", () => {
  const localComputer = (overrides: Partial<Computer> = {}) =>
    makeComputer({ kind: "local", name: "Work", screen: false, sandboxed: false, ...overrides });

  it("shows the path, saves a changed one, and notes where new files go", async () => {
    const [computers, setComputers] = createSignal<Computer[]>([localComputer()]);
    const onSetWorkspace = vi.fn(async (computer: Computer, workspace: string) => {
      setComputers((current) =>
        current.map((known) =>
          known.id === computer.id ? { ...known, working_dir: workspace } : known,
        ),
      );
      return { ok: true as const };
    });
    const onNote = vi.fn();
    const props = defaults({ onSetWorkspace, onNote });
    const view = render(() => <ComputersSection {...props} computers={computers()} />);
    openDetail(view, "Work");
    const detailNow = () => {
      const found = view.container.querySelector<HTMLElement>(".computers-detail");
      if (!found) throw new Error("no Computer detail");
      return found;
    };
    // The path waits inside the Advanced fold: a reader who never changes the
    // folder never meets a filesystem path on the first screen.
    expect(detailNow().textContent).not.toContain("/workspace/work");
    openAdvanced(detailNow());
    expect(within(detailNow()).getByText("Working directory")).toBeTruthy();
    expect(detailNow().textContent).toContain("/workspace/work");
    expect(within(detailNow()).getByRole("button", { name: "Change" })).toBeTruthy();
    // The read row names the folder and offers its actions; the sentence that
    // changing the location moves no files belongs to the edit form only.
    expect(detailNow().querySelector(".computer-working-dir__hint")).toBeNull();
    const readRow = detailNow().querySelector<HTMLElement>(".computer-working-dir__read");
    if (!readRow) throw new Error("no working directory row");
    expect(readRow.querySelector(".computer-working-dir__path")?.textContent).toBe(
      "/workspace/work",
    );
    expect(within(readRow).getByRole("button", { name: "Change" })).toBeTruthy();
    expect(detailNow().querySelector('input[name="computer_workspace"]')).toBeNull();
    expect(detailNow().textContent).not.toContain("Use each Bot's own folder");

    press(within(detailNow()).getByRole("button", { name: "Change" }));
    const field = () =>
      detailNow().querySelector<HTMLInputElement>('input[name="computer_workspace"]');
    const input = field();
    if (!input) throw new Error("no working directory field");
    expect(input.value).toBe("/workspace/work");
    // The edit form says what a save does and where the keyboard starts.
    expect(
      within(detailNow()).getByText("Changing the location does not move existing files."),
    ).toBeTruthy();
    await waitFor(() => expect(document.activeElement).toBe(input));
    // No desktop bridge in this test: the text field stands alone.
    expect(within(detailNow()).queryByRole("button", { name: "Choose folder…" })).toBeNull();

    flush(() => fireEvent.input(input, { target: { value: "/projects/tickets" } }));
    press(within(detailNow()).getByRole("button", { name: "Save" }));
    await waitFor(() =>
      expect(onSetWorkspace).toHaveBeenCalledWith(
        expect.objectContaining({ id: "c1" }),
        "/projects/tickets",
      ),
    );
    await waitFor(() => expect(field()).toBeNull());
    expect(detailNow().textContent).toContain("/projects/tickets");
    expect(onNote).toHaveBeenLastCalledWith({
      key: "settings.computers.workspace.saved",
      params: { next: "/projects/tickets", previous: "/workspace/work" },
    });
  });

  it("uses the concise note when the Computer had no previous path", async () => {
    const computer = localComputer({ working_dir: "" });
    const onSetWorkspace = vi.fn(async (_computer: Computer, workspace: string) => {
      // The shared list may update the Computer object in place.
      computer.working_dir = workspace;
      return { ok: true as const };
    });
    const onNote = vi.fn();
    const view = renderSection({ computers: [computer], onSetWorkspace, onNote });
    const detail = openDetail(view, "Work");
    openAdvanced(detail);
    press(within(detail).getByRole("button", { name: "Change" }));
    const input = detail.querySelector<HTMLInputElement>('input[name="computer_workspace"]');
    if (!input) throw new Error("no working directory field");
    expect(input.value).toBe("");
    flush(() => fireEvent.input(input, { target: { value: "/projects/tickets" } }));
    press(within(detail).getByRole("button", { name: "Save" }));
    await waitFor(() => expect(onNote).toHaveBeenCalled());
    expect(onNote).toHaveBeenLastCalledWith({
      key: "settings.computers.workspace.savedFresh",
      params: { next: "/projects/tickets" },
    });
  });

  it("cancels an edit without writing", () => {
    const onSetWorkspace = vi.fn(async () => ({ ok: true as const }));
    const view = renderSection({ computers: [localComputer()], onSetWorkspace });
    const detail = openDetail(view, "Work");
    openAdvanced(detail);
    press(within(detail).getByRole("button", { name: "Change" }));
    const input = detail.querySelector<HTMLInputElement>('input[name="computer_workspace"]');
    if (!input) throw new Error("no working directory field");
    flush(() => fireEvent.input(input, { target: { value: "/typed/folder" } }));
    press(within(detail).getByRole("button", { name: "Cancel" }));
    expect(detail.querySelector('input[name="computer_workspace"]')).toBeNull();
    expect(detail.textContent).toContain("/workspace/work");
    expect(onSetWorkspace).not.toHaveBeenCalled();
  });

  it("shows the desktop picker only with the bridge", async () => {
    const localComputerId = vi.fn(async (candidate?: string) => (candidate === "c1" ? "c1" : null));
    Object.defineProperty(window, "nehaDesktop", {
      configurable: true,
      value: {
        openSpaces: () => {},
        localComputerId,
        pickLocalFolder: async () => "/picked/folder",
      },
    });
    const view = renderSection({ computers: [localComputer()] });
    const detail = openDetail(view, "Work");
    openAdvanced(detail);
    press(within(detail).getByRole("button", { name: "Change" }));
    const choose = await waitFor(() =>
      within(detail).getByRole<HTMLButtonElement>("button", { name: "Choose folder…" }),
    );
    flush(() => fireEvent.click(choose));
    await waitFor(() =>
      expect(
        detail.querySelector<HTMLInputElement>('input[name="computer_workspace"]')?.value,
      ).toBe("/picked/folder"),
    );
    expect(localComputerId).toHaveBeenCalledWith("c1");
  });

  it("disables editing and says so while the Computer is offline", () => {
    const view = renderSection({ computers: [localComputer({ online: false })] });
    const detail = openDetail(view, "Work");
    openAdvanced(detail);
    const change = within(detail).getAllByRole<HTMLButtonElement>("button", { name: "Change" })[0];
    if (!change) throw new Error("no working directory Change control");
    expect(change.disabled).toBe(true);
    expect(
      within(detail).getByText("You can change this when the computer is online."),
    ).toBeTruthy();
    expect(detail.querySelector('input[name="computer_workspace"]')).toBeNull();
    press(change);
    expect(detail.querySelector('input[name="computer_workspace"]')).toBeNull();
  });

  it("keeps the typed path and shows the Space's reason when the write is refused", async () => {
    const onSetWorkspace = vi.fn(async () => ({
      ok: false as const,
      error: new ProtocolError("invalid_argument", "a working directory cannot contain `..`"),
    }));
    const onNote = vi.fn();
    const view = renderSection({ computers: [localComputer()], onSetWorkspace, onNote });
    const detail = openDetail(view, "Work");
    openAdvanced(detail);
    mountChange(detail);
    const input = detail.querySelector<HTMLInputElement>('input[name="computer_workspace"]');
    if (!input) throw new Error("no working directory field");
    flush(() => fireEvent.input(input, { target: { value: "/work/../etc" } }));
    press(within(detail).getByRole("button", { name: "Save" }));
    await waitFor(() => expect(onSetWorkspace).toHaveBeenCalledTimes(1));
    await waitFor(() =>
      expect(within(detail).getByRole("alert").textContent).toBe(
        "a working directory cannot contain `..`",
      ),
    );
    // The draft stays in the field so the path can be corrected.
    expect(input.value).toBe("/work/../etc");
    expect(onNote).not.toHaveBeenCalledWith(
      expect.objectContaining({ key: "settings.computers.workspace.saved" }),
    );
  });

  it("keeps the draft and shows a plain sentence when the refusal has none", async () => {
    const onSetWorkspace = vi.fn(async () => ({
      ok: false as const,
      error: new Error("refused"),
    }));
    const view = renderSection({ computers: [localComputer()], onSetWorkspace });
    const detail = openDetail(view, "Work");
    openAdvanced(detail);
    mountChange(detail);
    const input = detail.querySelector<HTMLInputElement>('input[name="computer_workspace"]');
    if (!input) throw new Error("no working directory field");
    flush(() => fireEvent.input(input, { target: { value: "/missing/folder" } }));
    press(within(detail).getByRole("button", { name: "Save" }));
    await waitFor(() =>
      expect(within(detail).getByRole("alert").textContent).toBe(
        "The working directory was not saved. Check the path and try again.",
      ),
    );
    expect(input.value).toBe("/missing/folder");
  });

  it("opens the working directory on this machine and keeps a refusal on the row", async () => {
    const openLocalWorkspace = vi.fn(
      async (): Promise<{ ok: boolean; error?: string }> => ({ ok: true }),
    );
    Object.defineProperty(window, "nehaDesktop", {
      configurable: true,
      value: desktopBridge({
        localComputerId: async () => "c1",
        openLocalWorkspace,
      }),
    });
    const view = renderSection({ computers: [localComputer()] });
    const detail = openDetail(view, "Work");
    openAdvanced(detail);
    const open = await waitFor(() =>
      within(detail).getByRole<HTMLButtonElement>("button", { name: "Open" }),
    );
    expect(within(detail).getByRole("button", { name: "Change" })).toBeTruthy();

    flush(() => fireEvent.click(open));
    await waitFor(() => expect(openLocalWorkspace).toHaveBeenCalledTimes(1));
    expect(openLocalWorkspace).toHaveBeenCalledWith();
    await waitFor(() => expect(open.disabled).toBe(false));
    expect(within(detail).queryByText(/could not be opened/)).toBeNull();

    openLocalWorkspace.mockResolvedValueOnce({ ok: false, error: "drive E: is not connected" });
    flush(() => fireEvent.click(open));
    await waitFor(() => expect(within(detail).getByText("drive E: is not connected")).toBeTruthy());
    // The quiet sentence leaves Change beside Open.
    expect(within(detail).getByRole("button", { name: "Change" })).toBeTruthy();
    await waitFor(() => expect(open.disabled).toBe(false));

    // A refusal without a sentence falls back to the calm generic hint.
    openLocalWorkspace.mockResolvedValueOnce({ ok: false });
    flush(() => fireEvent.click(open));
    await waitFor(() =>
      expect(
        within(detail).getByText(
          "The folder could not be opened. Open it from your file manager instead.",
        ),
      ).toBeTruthy(),
    );
  });

  it("shows Open only when the desktop shell can open this machine's folder", async () => {
    // No desktop shell: a browser tab shows Change only.
    const browser = renderSection({ computers: [localComputer()] });
    const browserDetail = openDetail(browser, "Work");
    openAdvanced(browserDetail);
    expect(within(browserDetail).queryByRole("button", { name: "Open" })).toBeNull();
    cleanup();

    // Another paired Computer is not this machine.
    const otherId = vi.fn(async () => "p9");
    Object.defineProperty(window, "nehaDesktop", {
      configurable: true,
      value: desktopBridge({
        localComputerId: otherId,
        openLocalWorkspace: async () => ({ ok: true }),
      }),
    });
    const other = renderSection({ computers: [localComputer()] });
    const otherDetail = openDetail(other, "Work");
    openAdvanced(otherDetail);
    await waitFor(() => expect(otherId).toHaveBeenCalled());
    expect(within(otherDetail).queryByRole("button", { name: "Open" })).toBeNull();
    cleanup();

    // An older shell knows the id but has no action to open the folder.
    const oldId = vi.fn(async () => "c1");
    Object.defineProperty(window, "nehaDesktop", {
      configurable: true,
      value: desktopBridge({ localComputerId: oldId }),
    });
    const old = renderSection({ computers: [localComputer()] });
    const oldDetail = openDetail(old, "Work");
    openAdvanced(oldDetail);
    await waitFor(() => expect(oldId).toHaveBeenCalled());
    expect(within(oldDetail).queryByRole("button", { name: "Open" })).toBeNull();
  });

  it("keeps the working directory to a Local Computer's owner", () => {
    const otherOwner = renderSection({
      computers: [localComputer({ owner: "u2" })],
    });
    expect(
      within(openDetail(otherOwner, "Work")).queryByRole("heading", { name: "Working directory" }),
    ).toBeNull();
    cleanup();

    const hosted = renderSection({ computers: [makeComputer()] });
    const hostedDetail = openDetail(hosted, "Work");
    openAdvanced(hostedDetail);
    expect(hostedDetail.querySelector('input[name="computer_workspace"]')).toBeNull();
    expect(within(hostedDetail).queryByRole("heading", { name: "Working directory" })).toBeNull();
    cleanup();

    const ssh = renderSection({ computers: [sshComputer()] });
    const sshDetail = openDetail(ssh, "Build");
    openAdvanced(sshDetail);
    expect(sshDetail.querySelector('input[name="computer_workspace"]')).toBeNull();
    expect(within(sshDetail).queryByRole("heading", { name: "Working directory" })).toBeNull();
  });

  function mountChange(detail: HTMLElement) {
    if (!detail.querySelector(".computer-advanced")) return;
    const open = detail.querySelector<HTMLDetailsElement>(".computer-advanced");
    if (open && !open.open) openAdvanced(detail);
    press(within(detail).getByRole("button", { name: "Change" }));
  }
});

// A Hosted Computer's screen size belongs to its detail page: Standard is
// 1280×800 and HD is 1920×1080, and every Bot on the Computer shares it.
describe("ComputersSection screen size", () => {
  function screenSizeGroup(detail: HTMLElement): HTMLElement {
    return within(detail).getByRole("group", { name: "Screen size" });
  }

  function pressedSize(detail: HTMLElement): string | undefined {
    return [...screenSizeGroup(detail).querySelectorAll<HTMLButtonElement>("button")].find(
      (button) => button.getAttribute("aria-pressed") === "true",
    )?.textContent;
  }

  it("shows the recorded size, and Standard while none was chosen", () => {
    const recorded = renderSection({
      computers: [makeComputer({ screen_geometry: "hd" })],
    });
    expect(pressedSize(openDetail(recorded, "Work"))).toContain("1920×1080");
    cleanup();

    const unchosen = renderSection({ computers: [makeComputer()] });
    expect(pressedSize(openDetail(unchosen, "Work"))).toContain("1280×800");
  });

  it("writes the chosen size and keeps the confirmed value", async () => {
    const [computers, setComputers] = createSignal<Computer[]>([
      makeComputer({ screen_geometry: "standard" }),
    ]);
    let finish = () => {};
    const onSetScreenGeometry = vi.fn(
      (computer: Computer, geometry: ScreenGeometry) =>
        new Promise<boolean>((resolve) => {
          finish = () => {
            setComputers((current) =>
              current.map((known) =>
                known.id === computer.id ? { ...known, screen_geometry: geometry } : known,
              ),
            );
            resolve(true);
          };
        }),
    );
    const onNote = vi.fn();
    const props = defaults({ onSetScreenGeometry, onNote });
    const view = render(() => <ComputersSection {...props} computers={computers()} />);
    const detail = openDetail(view, "Work");

    press(within(screenSizeGroup(detail)).getByRole("button", { name: "HD · 1920×1080" }));
    expect(onSetScreenGeometry).toHaveBeenCalledWith(expect.objectContaining({ id: "c1" }), "hd");
    // While the write waits, the control shows the chosen tier.
    await waitFor(() => expect(pressedSize(detail)).toContain("1920×1080"));
    finish();
    await waitFor(() => expect(onNote).toHaveBeenCalledWith("settings.computers.screen.saved"));
    expect(pressedSize(detail)).toContain("1920×1080");
  });

  it("puts the control back when the Space refuses the write", async () => {
    const onSetScreenGeometry = vi.fn(async () => false);
    const onNote = vi.fn();
    const view = renderSection({
      computers: [makeComputer({ screen_geometry: "standard" })],
      onSetScreenGeometry,
      onNote,
    });
    const detail = openDetail(view, "Work");

    press(within(screenSizeGroup(detail)).getByRole("button", { name: "HD · 1920×1080" }));
    await waitFor(() => expect(onSetScreenGeometry).toHaveBeenCalledTimes(1));
    await waitFor(() => expect(pressedSize(detail)).toContain("1280×800"));
    expect(onNote).not.toHaveBeenCalledWith("settings.computers.screen.saved");
  });

  it("disables the size control while the Computer is offline and says why", () => {
    const view = renderSection({
      computers: [makeComputer({ online: false, screen_geometry: "standard" })],
    });
    const detail = openDetail(view, "Work");
    const group = screenSizeGroup(detail);
    const buttons = [...group.querySelectorAll<HTMLButtonElement>("button")];
    expect(buttons.length).toBe(2);
    expect(buttons.every((button) => button.disabled)).toBe(true);
    expect(detail.textContent).toContain(
      "This Computer is offline. Wake it before changing its screen size.",
    );
  });

  it("shows the control only where the Computer actually offers a Screen", () => {
    const local = renderSection({
      computers: [makeComputer({ kind: "local", name: "Laptop", screen: false })],
    });
    expect(
      within(openDetail(local, "Laptop")).queryByRole("group", { name: "Screen size" }),
    ).toBeNull();
    cleanup();

    const ssh = renderSection({ computers: [sshComputer()] });
    expect(
      within(openDetail(ssh, "Build")).queryByRole("group", { name: "Screen size" }),
    ).toBeNull();
    cleanup();

    // A process-local Hosted Computer has no Screen, so it has no size to set.
    const processLocal = renderSection({
      computers: [makeComputer({ name: "Local Hosted", screen: false })],
    });
    expect(
      within(openDetail(processLocal, "Local Hosted")).queryByRole("group", {
        name: "Screen size",
      }),
    ).toBeNull();
    cleanup();

    // The worker-backed Default Computer has a Screen and can be resized.
    const space = renderSection({
      computers: [
        makeComputer({ name: "Default Computer", space: true, sharing: "shared", screen: true }),
      ],
    });
    expect(
      within(openDetail(space, "Default Computer")).getByRole("group", { name: "Screen size" }),
    ).toBeTruthy();
    cleanup();

    const hosted = renderSection({ computers: [makeComputer({ name: "Work", screen: true })] });
    expect(
      within(openDetail(hosted, "Work")).getByRole("group", { name: "Screen size" }),
    ).toBeTruthy();
  });

  it("writes the Default Computer's size while keeping it shared", async () => {
    const onSetScreenGeometry = vi.fn(async () => true);
    const view = renderSection({
      computers: [
        makeComputer({ name: "Default Computer", space: true, sharing: "shared", screen: true }),
      ],
      onSetScreenGeometry,
    });
    const detail = openDetail(view, "Default Computer");
    press(within(screenSizeGroup(detail)).getByRole("button", { name: "HD · 1920×1080" }));
    await waitFor(() =>
      expect(onSetScreenGeometry).toHaveBeenCalledWith(
        expect.objectContaining({ name: "Default Computer", sharing: "shared" }),
        "hd",
      ),
    );
  });
});

describe("ComputersSection transient detail state", () => {
  const localComputer = (overrides: Partial<Computer> = {}) =>
    makeComputer({
      kind: "local",
      name: "Work",
      screen: false,
      sandboxed: false,
      ...overrides,
    });

  it("keeps the workspace draft, refusal error, and permission feedback across a list refresh", async () => {
    const machine = localComputer({
      working_dir: "/workspace/work",
      permissions: [{ kind: "accessibility", state: "denied" }],
    });
    const [computers, setComputers] = createSignal<Computer[]>([machine]);
    const onSetWorkspace = vi.fn(async () => ({
      ok: false as const,
      error: new ProtocolError("invalid_argument", "a working directory cannot contain `..`"),
    }));
    const onRequestPermission = vi.fn(async () => "opened the permission guide");
    const props = defaults({ onSetWorkspace, onRequestPermission });
    const view = render(() => <ComputersSection {...props} computers={computers()} />);
    const detailNow = () => {
      const found = view.container.querySelector<HTMLElement>(".computers-detail");
      if (!found) throw new Error("no Computer detail");
      return found;
    };

    openDetail(view, "Work");
    press(within(detailNow()).getByRole("button", { name: /Device permissions/ }));
    press(
      within(detailNow()).getAllByRole("button", {
        name: "Request permission",
      })[0] as HTMLButtonElement,
    );
    await waitFor(() => expect(detailNow().textContent).toContain("opened the permission guide"));

    openAdvanced(detailNow());
    press(within(detailNow()).getByRole("button", { name: "Change" }));
    const input = detailNow().querySelector<HTMLInputElement>('input[name="computer_workspace"]');
    if (!input) throw new Error("no working directory field");
    flush(() => fireEvent.input(input, { target: { value: "/work/../etc" } }));
    press(within(detailNow()).getByRole("button", { name: "Save" }));
    await waitFor(() =>
      expect(within(detailNow()).getByRole("alert").textContent).toBe(
        "a working directory cannot contain `..`",
      ),
    );

    // A list refresh creates fresh Computer objects with the same id; the
    // section-level draft, refusal, and permission feedback must survive it.
    flush(() => setComputers([{ ...machine }]));
    expect(
      detailNow().querySelector<HTMLInputElement>('input[name="computer_workspace"]')?.value,
    ).toBe("/work/../etc");
    expect(within(detailNow()).getByRole("alert").textContent).toBe(
      "a working directory cannot contain `..`",
    );
    expect(detailNow().textContent).toContain("opened the permission guide");
  });

  it("keeps an in-flight execution policy write across a list refresh", async () => {
    const machine = localComputer({ execution_policy: "ask_first" });
    const [computers, setComputers] = createSignal<Computer[]>([machine]);
    let finish = () => {};
    const onSetExecutionPolicy = vi.fn(
      () =>
        new Promise<boolean>((resolve) => {
          finish = () => resolve(true);
        }),
    );
    const onNote = vi.fn();
    const props = defaults({ onSetExecutionPolicy, onNote });
    const view = render(() => <ComputersSection {...props} computers={computers()} />);
    const detailNow = () => {
      const found = view.container.querySelector<HTMLElement>(".computers-detail");
      if (!found) throw new Error("no Computer detail");
      return found;
    };
    const checkedPolicy = () =>
      [
        ...detailNow().querySelectorAll<HTMLInputElement>(
          'input[name^="computer_execution_policy_"]',
        ),
      ].find((input) => input.checked)?.value;

    openDetail(view, "Work");
    openPolicy(detailNow());
    press(within(detailNow()).getByRole("radio", { name: /Run directly/ }));
    expect(onSetExecutionPolicy).toHaveBeenCalledTimes(1);
    expect(checkedPolicy()).toBe("allow");

    flush(() => setComputers([{ ...machine }]));
    expect(checkedPolicy()).toBe("allow");

    finish();
    await waitFor(() => expect(onNote).toHaveBeenCalledWith("settings.computers.policy.saved"));
  });

  it("keeps an in-flight screen size write across a list refresh", async () => {
    const machine = makeComputer({ screen_geometry: "standard" });
    const [computers, setComputers] = createSignal<Computer[]>([machine]);
    let finish = () => {};
    const onSetScreenGeometry = vi.fn(
      () =>
        new Promise<boolean>((resolve) => {
          finish = () => resolve(true);
        }),
    );
    const onNote = vi.fn();
    const props = defaults({ onSetScreenGeometry, onNote });
    const view = render(() => <ComputersSection {...props} computers={computers()} />);
    const detailNow = () => {
      const found = view.container.querySelector<HTMLElement>(".computers-detail");
      if (!found) throw new Error("no Computer detail");
      return found;
    };
    const pressedSize = () =>
      [...detailNow().querySelectorAll<HTMLButtonElement>("button")].find(
        (button) => button.getAttribute("aria-pressed") === "true",
      )?.textContent;

    openDetail(view, "Work");
    press(within(detailNow()).getByRole("button", { name: "HD · 1920×1080" }));
    expect(onSetScreenGeometry).toHaveBeenCalledTimes(1);
    expect(pressedSize()).toContain("1920×1080");

    flush(() => setComputers([{ ...machine }]));
    expect(pressedSize()).toContain("1920×1080");

    finish();
    await waitFor(() => expect(onNote).toHaveBeenCalledWith("settings.computers.screen.saved"));
  });

  it("clears workspace draft, error, and permission feedback when selecting another Computer", async () => {
    const work = localComputer({
      id: "c1",
      name: "Work",
      working_dir: "/workspace/work",
      permissions: [{ kind: "accessibility", state: "denied" }],
    });
    const studio = localComputer({ id: "c2", name: "Studio", working_dir: "/workspace/studio" });
    const onSetWorkspace = vi.fn(async () => ({
      ok: false as const,
      error: new ProtocolError("invalid_argument", "a working directory cannot contain `..`"),
    }));
    const onRequestPermission = vi.fn(async () => "opened the permission guide");
    const view = renderSection({
      computers: [work, studio],
      onSetWorkspace,
      onRequestPermission,
    });
    const detailNow = () => {
      const found = view.container.querySelector<HTMLElement>(".computers-detail");
      if (!found) throw new Error("no Computer detail");
      return found;
    };

    openDetail(view, "Work");
    press(within(detailNow()).getByRole("button", { name: /Device permissions/ }));
    press(
      within(detailNow()).getAllByRole("button", {
        name: "Request permission",
      })[0] as HTMLButtonElement,
    );
    await waitFor(() => expect(detailNow().textContent).toContain("opened the permission guide"));
    openAdvanced(detailNow());
    press(within(detailNow()).getByRole("button", { name: "Change" }));
    const input = detailNow().querySelector<HTMLInputElement>('input[name="computer_workspace"]');
    if (!input) throw new Error("no working directory field");
    flush(() => fireEvent.input(input, { target: { value: "/work/../etc" } }));
    press(within(detailNow()).getByRole("button", { name: "Save" }));
    await waitFor(() =>
      expect(within(detailNow()).getByRole("alert").textContent).toBe(
        "a working directory cannot contain `..`",
      ),
    );

    openDetail(view, "Studio");
    openDetail(view, "Work");
    expect(detailNow().querySelector('input[name="computer_workspace"]')).toBeNull();
    expect(within(detailNow()).queryByRole("alert")).toBeNull();
    expect(detailNow().textContent).not.toContain("opened the permission guide");
  });
});

// A list refresh replaces the Computer objects in the model. The open detail
// page owns its DOM, focus, and folded regions, so it must follow the
// refreshed record in place instead of remounting the whole page.
describe("ComputersSection detail identity", () => {
  it("keeps the detail and an open Details fold mounted when the Computer is replaced", () => {
    const [computers, setComputers] = createSignal<Computer[]>([
      makeComputer({ kind: "hosted", name: "Work", working_dir: "/srv/one" }),
    ]);
    const props = defaults({});
    const view = render(() => <ComputersSection {...props} computers={computers()} />);
    const detail = openDetail(view, "Work");
    const summary = detail.querySelector<HTMLElement>(".computer-advanced > summary");
    if (!summary) throw new Error("no Advanced fold");
    press(summary);
    const disclosure = detail.querySelector<HTMLDetailsElement>(".computer-advanced");
    if (!disclosure) throw new Error("no Details disclosure");
    expect(disclosure.open).toBe(true);
    expect(detail.textContent).toContain("/srv/one");

    setComputers([
      makeComputer({
        kind: "hosted",
        name: "Renamed Work",
        online: false,
        working_dir: "/srv/two",
      }),
    ]);
    flush();

    expect(view.container.querySelector(".computers-detail")).toBe(detail);
    expect(disclosure.isConnected).toBe(true);
    expect(disclosure.open).toBe(true);
    expect(summary.getAttribute("aria-expanded")).toBe("true");
    expect(detail.querySelector(".computers-detail__name")?.textContent).toBe("Renamed Work");
    expect(detail.textContent).toContain("/srv/two");
    expect(detail.textContent).not.toContain("/srv/one");
  });

  it("keeps the focused workspace editor mounted when the Computer is replaced", () => {
    const local = (overrides: Partial<Computer> = {}) =>
      makeComputer({
        kind: "local",
        name: "Work",
        screen: false,
        sandboxed: false,
        working_dir: "/workspace/first",
        ...overrides,
      });
    const [computers, setComputers] = createSignal<Computer[]>([local()]);
    const props = defaults({});
    const view = render(() => <ComputersSection {...props} computers={computers()} />);
    const detail = openDetail(view, "Work");
    openAdvanced(detail);
    press(within(detail).getByRole("button", { name: "Change" }));
    const input = detail.querySelector<HTMLInputElement>('input[name="computer_workspace"]');
    if (!input) throw new Error("no working directory field");
    input.focus();
    expect(document.activeElement).toBe(input);

    setComputers([local({ online: false, working_dir: "/workspace/second" })]);
    flush();

    expect(view.container.querySelector(".computers-detail")).toBe(detail);
    expect(detail.querySelector('input[name="computer_workspace"]')).toBe(input);
    expect(input.isConnected).toBe(true);
    expect(document.activeElement).toBe(input);
    expect(detail.textContent).toContain("You can change this when the computer is online.");

    press(within(detail).getByRole("button", { name: "Cancel" }));
    expect(detail.querySelector(".computer-working-dir__path")?.textContent).toBe(
      "/workspace/second",
    );
  });

  it("reconnects an offline Hosted thisComputer via retryLocalComputer without re-pairing", async () => {
    const retryLocalComputer = vi.fn(async () => ({ ok: true }));
    const pairLocalComputer = vi.fn(async () => ({ ok: true, code: "UNUSED" }));
    const bridge = desktopBridge({
      isLocalSpace: false,
      localComputerId: async () => "p-hosted",
      retryLocalComputer,
      pairLocalComputer,
    });
    Object.defineProperty(window, "nehaDesktop", {
      configurable: true,
      value: bridge,
    });
    const offlineHosted = makeComputer({
      id: "p-hosted",
      kind: "local",
      name: "Work Mac",
      online: false,
      paired: true,
      owner: "u1",
    });
    const view = renderSection({ computers: [offlineHosted] });
    const detail = openDetail(view, "Work Mac");
    const reconnect = await within(detail).findByRole("button", {
      name: "Reconnect this computer",
    });
    press(reconnect);
    await waitFor(() => expect(retryLocalComputer).toHaveBeenCalledTimes(1));
    expect(pairLocalComputer).not.toHaveBeenCalled();
  });
});
