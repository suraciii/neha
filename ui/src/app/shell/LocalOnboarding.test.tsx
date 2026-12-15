import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { type Commands, type Computer, ProtocolError } from "@/shared/api";
import type {
  LocalComputerPairResult,
  LocalComputerState,
  LocalComputerStatus,
} from "@/shared/desktop";
import { setLocale } from "@/shared/i18n";
import LocalOnboarding from "./LocalOnboarding";

const localComputer = (overrides: Partial<Computer> = {}): Computer => ({
  id: "p1",
  owner: "u1",
  kind: "local",
  online: true,
  workspace: "/work",
  name: "Workstation",
  sharing: "shared",
  space: false,
  screen: false,
  app_control: false,
  permissions: [],
  asleep: false,
  starting: false,
  supports_grants: true,
  supports_full_access: true,
  supports_cwd: true,
  path_style: "posix",
  ...overrides,
});

function installBridge(
  order: string[],
  options: {
    folder?: string | null;
    complete?: boolean | (() => Promise<{ ok: boolean }>);
    picker?: boolean;
    computerId?: string | null;
    retry?: () => Promise<LocalComputerPairResult>;
    status?: LocalComputerStatus | (() => Promise<LocalComputerStatus>);
  } = {},
) {
  const complete = vi.fn(async () => {
    order.push("complete");
    return typeof options.complete === "function"
      ? options.complete()
      : { ok: options.complete ?? true };
  });
  const pickLocalFolder = vi.fn(async () => options.folder ?? null);
  const localComputerId = vi.fn(async () =>
    options.computerId === undefined ? "p1" : options.computerId,
  );
  let localStateListener: ((state: LocalComputerState) => void) | null = null;
  let unsubscribed = 0;
  const onLocalComputerState = vi.fn((callback: (state: LocalComputerState) => void) => {
    localStateListener = callback;
    return () => {
      unsubscribed += 1;
      if (localStateListener === callback) localStateListener = null;
    };
  });
  const retryLocalComputer = vi.fn(options.retry ?? (async () => ({ ok: true })));
  const localComputerStatus = vi.fn(async () => {
    const status = options.status;
    if (status === undefined) throw new Error("no status");
    return typeof status === "function" ? status() : status;
  });
  const bridge = {
    openSpaces: () => {},
    localComputerId,
    ...(options.picker === false ? {} : { pickLocalFolder }),
    localOnboardingComplete: complete,
    onLocalComputerState,
    retryLocalComputer,
    ...(options.status === undefined ? {} : { localComputerStatus }),
  };
  Object.defineProperty(window, "nehaDesktop", {
    configurable: true,
    value: bridge,
  });
  return {
    complete,
    pickLocalFolder,
    localComputerId,
    onLocalComputerState,
    retryLocalComputer,
    localComputerStatus,
    unsubscribed: () => unsubscribed,
    emitLocalState: (state: LocalComputerState) => localStateListener?.(state),
  };
}

function commandsFor(order: string[], failAt?: string) {
  const command = vi.fn(async (name: string, _args: unknown) => {
    order.push(name);
    if (name === failAt) throw new Error("refused");
    return {};
  });
  return { commands: { command } as unknown as Commands, command };
}

function dialogButton(label: string): HTMLButtonElement {
  const dialog = document.querySelector(".local-onboarding");
  if (!dialog) throw new Error("no onboarding dialog");
  const found = [...dialog.querySelectorAll<HTMLButtonElement>("button")].find(
    (button) => button.textContent?.trim() === label,
  );
  if (!found) throw new Error(`no ${label} button`);
  return found;
}

function footerButton(label: string): HTMLButtonElement {
  const footer = document.querySelector(".local-onboarding .dialog__foot");
  if (!footer) throw new Error("no onboarding footer");
  const found = [...footer.querySelectorAll<HTMLButtonElement>("button")].find(
    (button) => button.textContent?.trim() === label,
  );
  if (!found) throw new Error(`no ${label} button`);
  return found;
}

function renderOnboarding(options: {
  computers: () => Computer[];
  commands: Commands;
  onRefresh?: () => Promise<void>;
  onCompleted?: () => void;
  accountId?: string;
}) {
  const onRefresh = options.onRefresh ?? vi.fn(async () => {});
  const onCompleted = options.onCompleted ?? vi.fn();
  render(() => (
    <LocalOnboarding
      accountId={options.accountId ?? "u1"}
      computers={options.computers()}
      commands={options.commands}
      onRefresh={onRefresh}
      onCompleted={onCompleted}
    />
  ));
  return { onRefresh, onCompleted };
}

beforeEach(() => setLocale("en-US"));
afterEach(() => {
  cleanup();
  document.body.replaceChildren();
  Reflect.deleteProperty(window, "nehaDesktop");
});

describe("LocalOnboarding", () => {
  it("writes the policy and optional folder before completing, in order", async () => {
    const order: string[] = [];
    const bridge = installBridge(order, { picker: true, folder: "/picked/folder" });
    const { command } = commandsFor(order);
    const onRefresh = vi.fn(async () => {
      order.push("refresh");
    });
    const onCompleted = vi.fn();
    renderOnboarding({
      computers: () => [localComputer()],
      commands: { command } as unknown as Commands,
      onRefresh,
      onCompleted,
    });

    await waitFor(() =>
      expect(document.querySelector(".local-onboarding")?.textContent).toContain(
        "Run Bots on this computer",
      ),
    );
    const choose = await waitFor(() => dialogButton("Choose folder…"));
    flush(() => fireEvent.click(choose));
    await waitFor(() =>
      expect(
        document.querySelector<HTMLInputElement>('input[name="local_onboarding_folder"]')?.value,
      ).toBe("/picked/folder"),
    );
    await waitFor(() => expect(footerButton("Allow and start").disabled).toBe(false));
    flush(() => fireEvent.click(footerButton("Allow and start")));

    await waitFor(() => expect(onCompleted).toHaveBeenCalledTimes(1));
    expect(order).toEqual([
      "computer_update",
      "computer_execution_policy_set",
      "complete",
      "refresh",
    ]);
    expect(command).toHaveBeenCalledWith("computer_execution_policy_set", {
      computer: "p1",
      policy: "allow",
    });
    expect(command).toHaveBeenCalledWith("computer_update", {
      computer: "p1",
      default_working_dir: "/picked/folder",
    });
    expect(bridge.complete).toHaveBeenCalledTimes(1);
    expect(onRefresh).toHaveBeenCalledTimes(1);
  });

  it("targets this machine's paired Local Computer, not another owned one", async () => {
    const order: string[] = [];
    installBridge(order, { computerId: "p2" });
    const { command } = commandsFor(order);
    renderOnboarding({
      computers: () => [
        localComputer({ id: "p1", name: "Other machine" }),
        localComputer({ id: "p2", name: "This machine" }),
      ],
      commands: { command } as unknown as Commands,
    });

    await waitFor(() => expect(footerButton("Allow and start").disabled).toBe(false));
    flush(() => fireEvent.click(footerButton("Allow and start")));
    await waitFor(() => expect(order).toContain("computer_execution_policy_set"));
    expect(command).toHaveBeenCalledWith("computer_execution_policy_set", {
      computer: "p2",
      policy: "allow",
    });
    expect(command).not.toHaveBeenCalledWith("computer_execution_policy_set", {
      computer: "p1",
      policy: "allow",
    });
  });

  it("waits when the shell cannot name this machine's Local Computer", async () => {
    const order: string[] = [];
    installBridge(order, { computerId: "another" });
    const { command } = commandsFor(order);
    renderOnboarding({
      computers: () => [localComputer({ id: "p1" })],
      commands: { command } as unknown as Commands,
    });

    await waitFor(() =>
      expect(document.querySelector("[data-local-onboarding-waiting]")).not.toBeNull(),
    );
    expect(footerButton("Allow and start").disabled).toBe(true);
    expect(command).not.toHaveBeenCalled();
  });

  it("writes only the policy when no default folder was chosen", async () => {
    const order: string[] = [];
    installBridge(order);
    const { command } = commandsFor(order);
    const { onCompleted } = renderOnboarding({
      computers: () => [localComputer()],
      commands: { command } as unknown as Commands,
    });

    await waitFor(() => expect(footerButton("Allow and start").disabled).toBe(false));
    flush(() => fireEvent.click(footerButton("Allow and start")));
    await waitFor(() => expect(onCompleted).toHaveBeenCalledTimes(1));
    expect(order).toEqual(["computer_execution_policy_set", "complete"]);
    expect(command).not.toHaveBeenCalledWith("computer_update", expect.anything());
  });

  it("keeps the step open through an external policy push and shows the folder refusal", async () => {
    const order: string[] = [];
    const bridge = installBridge(order, { picker: true, folder: "/missing/folder" });
    const [computers, setComputers] = createSignal<Computer[]>([localComputer()]);
    let rejectFolder!: (reason: unknown) => void;
    const folderGate = new Promise<never>((_, reject) => {
      rejectFolder = reject;
    });
    const command = vi.fn(async (name: string, _args: unknown) => {
      order.push(name);
      if (name === "computer_update") return folderGate;
      return {};
    });
    renderOnboarding({ computers, commands: { command } as unknown as Commands });

    await waitFor(() => expect(document.querySelector(".local-onboarding")).not.toBeNull());
    const choose = await waitFor(() => dialogButton("Choose folder…"));
    flush(() => fireEvent.click(choose));
    await waitFor(() =>
      expect(
        document.querySelector<HTMLInputElement>('input[name="local_onboarding_folder"]')?.value,
      ).toBe("/missing/folder"),
    );
    await waitFor(() => expect(footerButton("Allow and start").disabled).toBe(false));
    flush(() => fireEvent.click(footerButton("Allow and start")));
    await waitFor(() =>
      expect(command).toHaveBeenCalledWith("computer_update", {
        computer: "p1",
        default_working_dir: "/missing/folder",
      }),
    );

    // Another client's policy change reaches the page while the folder write
    // is still in flight; the dialog must stay until the write settles.
    flush(() => setComputers([localComputer({ execution_policy: "allow" })]));
    expect(document.querySelector(".local-onboarding")).not.toBeNull();
    expect(bridge.complete).not.toHaveBeenCalled();

    flush(() =>
      rejectFolder(
        new ProtocolError("invalid_argument", "a working directory must be an absolute path"),
      ),
    );
    await waitFor(() =>
      expect(document.querySelector(".local-onboarding [role='alert']")?.textContent).toBe(
        "a working directory must be an absolute path",
      ),
    );
    expect(document.querySelector(".local-onboarding")).not.toBeNull();
    expect(command).toHaveBeenCalledTimes(1);
    expect(command).not.toHaveBeenCalledWith("computer_execution_policy_set", expect.anything());
    expect(bridge.complete).not.toHaveBeenCalled();
    expect(
      document.querySelector<HTMLInputElement>('input[name="local_onboarding_folder"]')?.value,
    ).toBe("/missing/folder");
    expect(footerButton("Allow and start").disabled).toBe(false);
  });

  it("does not close on an external policy push before the folder, policy, and completion succeed", async () => {
    const order: string[] = [];
    let releaseComplete!: () => void;
    const completeGate = new Promise<{ ok: boolean }>((resolve) => {
      releaseComplete = () => resolve({ ok: true });
    });
    const bridge = installBridge(order, {
      picker: true,
      folder: "/projects/tickets",
      complete: () => completeGate,
    });
    const [computers, setComputers] = createSignal<Computer[]>([localComputer()]);
    const command = vi.fn(async (name: string, _args: unknown) => {
      order.push(name);
      if (name === "computer_update") {
        // Another client's policy change lands while the folder is saving.
        setComputers([localComputer({ execution_policy: "allow" })]);
      }
      return {};
    });
    const onCompleted = vi.fn();
    renderOnboarding({
      computers,
      commands: { command } as unknown as Commands,
      onCompleted,
    });

    await waitFor(() => expect(document.querySelector(".local-onboarding")).not.toBeNull());
    const choose = await waitFor(() => dialogButton("Choose folder…"));
    flush(() => fireEvent.click(choose));
    await waitFor(() =>
      expect(
        document.querySelector<HTMLInputElement>('input[name="local_onboarding_folder"]')?.value,
      ).toBe("/projects/tickets"),
    );
    await waitFor(() => expect(footerButton("Allow and start").disabled).toBe(false));
    flush(() => fireEvent.click(footerButton("Allow and start")));

    await waitFor(() => expect(bridge.complete).toHaveBeenCalledTimes(1));
    expect(order).toEqual(["computer_update", "computer_execution_policy_set", "complete"]);
    // The policy push is already on screen, but completion has not answered:
    // the dialog stays open until finish().
    expect(document.querySelector(".local-onboarding")).not.toBeNull();
    expect(onCompleted).not.toHaveBeenCalled();
    releaseComplete();
    await waitFor(() => expect(onCompleted).toHaveBeenCalledTimes(1));
  });

  it("completes on Not now without writing the policy", async () => {
    const order: string[] = [];
    const bridge = installBridge(order);
    const { command } = commandsFor(order);
    const { onCompleted } = renderOnboarding({
      computers: () => [localComputer()],
      commands: { command } as unknown as Commands,
    });

    await waitFor(() => expect(document.querySelector(".local-onboarding")).not.toBeNull());
    flush(() => fireEvent.click(footerButton("Not now")));
    await waitFor(() => expect(onCompleted).toHaveBeenCalledTimes(1));
    expect(order).toEqual(["complete"]);
    expect(command).not.toHaveBeenCalled();
    expect(bridge.complete).toHaveBeenCalledTimes(1);
  });

  it("keeps the step open with an error when a write fails and never completes", async () => {
    const order: string[] = [];
    const bridge = installBridge(order);
    const { command } = commandsFor(order, "computer_execution_policy_set");
    const { onCompleted } = renderOnboarding({
      computers: () => [localComputer()],
      commands: { command } as unknown as Commands,
    });

    await waitFor(() => expect(footerButton("Allow and start").disabled).toBe(false));
    flush(() => fireEvent.click(footerButton("Allow and start")));
    await waitFor(() =>
      expect(document.querySelector(".local-onboarding [role='alert']")?.textContent).toBe(
        "Couldn't finish this step. Try again.",
      ),
    );
    expect(bridge.complete).not.toHaveBeenCalled();
    expect(onCompleted).not.toHaveBeenCalled();
    expect(document.querySelector(".local-onboarding")).not.toBeNull();
    expect(footerButton("Allow and start").disabled).toBe(false);
  });

  it("keeps the step open when the shell does not record completion", async () => {
    const order: string[] = [];
    const bridge = installBridge(order, { complete: false });
    const { command } = commandsFor(order);
    const { onCompleted } = renderOnboarding({
      computers: () => [localComputer()],
      commands: { command } as unknown as Commands,
    });

    await waitFor(() => expect(footerButton("Allow and start").disabled).toBe(false));
    flush(() => fireEvent.click(footerButton("Allow and start")));
    await waitFor(() =>
      expect(document.querySelector(".local-onboarding [role='alert']")?.textContent).toBe(
        "Couldn't finish this step. Try again.",
      ),
    );
    expect(bridge.complete).toHaveBeenCalledTimes(1);
    expect(onCompleted).not.toHaveBeenCalled();
    expect(footerButton("Allow and start").disabled).toBe(false);

    // Not now also reports a failed completion instead of closing.
    flush(() => fireEvent.click(footerButton("Not now")));
    await waitFor(() => expect(bridge.complete).toHaveBeenCalledTimes(2));
    expect(onCompleted).not.toHaveBeenCalled();
  });

  it("waits with the primary disabled until the Local Computer is online", async () => {
    const order: string[] = [];
    installBridge(order);
    const { command } = commandsFor(order);
    const [computers, setComputers] = createSignal<Computer[]>([localComputer({ online: false })]);
    renderOnboarding({
      computers,
      commands: { command } as unknown as Commands,
    });

    await waitFor(() =>
      expect(document.querySelector("[data-local-onboarding-waiting]")?.textContent).toBe(
        "Waiting for this computer to finish pairing…",
      ),
    );
    expect(footerButton("Allow and start").disabled).toBe(true);
    expect(footerButton("Not now").disabled).toBe(false);

    flush(() => setComputers([localComputer({ online: true })]));
    await waitFor(() =>
      expect(document.querySelector("[data-local-onboarding-waiting]")).toBeNull(),
    );
    expect(footerButton("Allow and start").disabled).toBe(false);
  });

  it("refreshes the Computers when the shell reports this machine connected", async () => {
    const order: string[] = [];
    const bridge = installBridge(order);
    const [computers, setComputers] = createSignal<Computer[]>([localComputer({ online: false })]);
    const onRefresh = vi.fn(async () => {
      setComputers([localComputer({ online: true })]);
    });
    renderOnboarding({
      computers,
      commands: commandsFor(order).commands,
      onRefresh,
    });

    await waitFor(() =>
      expect(document.querySelector("[data-local-onboarding-waiting]")).not.toBeNull(),
    );
    expect(footerButton("Allow and start").disabled).toBe(true);
    flush(() => bridge.emitLocalState({ phase: "connected" }));
    await waitFor(() => expect(onRefresh).toHaveBeenCalledTimes(1));
    await waitFor(() =>
      expect(document.querySelector("[data-local-onboarding-waiting]")).toBeNull(),
    );
    expect(footerButton("Allow and start").disabled).toBe(false);
  });

  it("shows a pairing failure with a retry that asks the shell to connect again", async () => {
    const order: string[] = [];
    const bridge = installBridge(order, {
      retry: async () => ({ ok: false, message: "the Space refused the ticket" }),
    });
    const [computers, setComputers] = createSignal<Computer[]>([localComputer({ online: false })]);
    const onRefresh = vi.fn(async () => {
      setComputers([localComputer({ online: true })]);
    });
    renderOnboarding({
      computers,
      commands: commandsFor(order).commands,
      onRefresh,
    });

    await waitFor(() =>
      expect(document.querySelector("[data-local-onboarding-waiting]")).not.toBeNull(),
    );
    flush(() =>
      bridge.emitLocalState({ phase: "failed", message: "this computer is already connecting" }),
    );
    await waitFor(() =>
      expect(document.querySelector("[data-local-onboarding-failed]")).not.toBeNull(),
    );
    const failed = document.querySelector("[data-local-onboarding-failed]");
    expect(failed?.querySelector("[role='alert']")?.textContent).toBe(
      "This computer could not finish pairing. Check that the Local Computer is running, then try again.",
    );
    expect(failed?.textContent).toContain("this computer is already connecting");
    expect(document.querySelector("[data-local-onboarding-waiting]")).toBeNull();

    // The retry asks the shell to connect again; a refused retry keeps the
    // failure on screen with what the shell said.
    flush(() => fireEvent.click(dialogButton("Try again")));
    await waitFor(() => expect(bridge.retryLocalComputer).toHaveBeenCalledTimes(1));
    await waitFor(() =>
      expect(document.querySelector("[data-local-onboarding-failed]")?.textContent).toContain(
        "the Space refused the ticket",
      ),
    );
    // The shell's connected state clears the failure and refreshes the list.
    flush(() => bridge.emitLocalState({ phase: "connected" }));
    await waitFor(() => expect(onRefresh).toHaveBeenCalledTimes(1));
    await waitFor(() =>
      expect(document.querySelector("[data-local-onboarding-failed]")).toBeNull(),
    );
  });

  it("shows a failure the shell retained before mount without waiting for an event", async () => {
    const order: string[] = [];
    const bridge = installBridge(order, {
      status: {
        paired: true,
        online: false,
        phase: "offline",
        message: "the Local Computer did not start",
      },
    });
    renderOnboarding({
      computers: () => [localComputer({ online: false })],
      commands: commandsFor(order).commands,
    });

    await waitFor(() => expect(bridge.localComputerStatus).toHaveBeenCalledTimes(1));
    await waitFor(() =>
      expect(document.querySelector("[data-local-onboarding-failed]")).not.toBeNull(),
    );
    const failed = document.querySelector("[data-local-onboarding-failed]");
    expect(failed?.querySelector("[role='alert']")?.textContent).toBe(
      "This computer could not finish pairing. Check that the Local Computer is running, then try again.",
    );
    expect(failed?.textContent).toContain("the Local Computer did not start");
    expect(document.querySelector("[data-local-onboarding-waiting]")).toBeNull();

    // The retained failure stays retryable even though no event follows it.
    flush(() => fireEvent.click(dialogButton("Try again")));
    await waitFor(() => expect(bridge.retryLocalComputer).toHaveBeenCalledTimes(1));
  });

  it("keeps a newer pairing failure when an older retry answer arrives later", async () => {
    const order: string[] = [];
    let finishRetry!: (answer: LocalComputerPairResult) => void;
    const bridge = installBridge(order, {
      retry: () =>
        new Promise<LocalComputerPairResult>((resolve) => {
          finishRetry = resolve;
        }),
      status: {
        paired: true,
        online: false,
        phase: "failed",
        message: "the first attempt failed",
      },
    });
    renderOnboarding({
      computers: () => [localComputer({ online: false })],
      commands: commandsFor(order).commands,
    });

    await waitFor(() =>
      expect(document.querySelector("[data-local-onboarding-failed]")).not.toBeNull(),
    );
    flush(() => fireEvent.click(dialogButton("Try again")));
    await waitFor(() => expect(bridge.retryLocalComputer).toHaveBeenCalledTimes(1));

    flush(() => bridge.emitLocalState({ phase: "failed", message: "the newer failure" }));
    await waitFor(() =>
      expect(document.querySelector("[data-local-onboarding-failed]")?.textContent).toContain(
        "the newer failure",
      ),
    );

    finishRetry({ ok: false, message: "the older retry failure" });
    await waitFor(() => expect(dialogButton("Try again").disabled).toBe(false));
    expect(document.querySelector("[data-local-onboarding-failed]")?.textContent).toContain(
      "the newer failure",
    );
    expect(document.querySelector("[data-local-onboarding-failed]")?.textContent).not.toContain(
      "the older retry failure",
    );
  });

  it("does not show an older rejected retry after a newer shell state", async () => {
    const order: string[] = [];
    let rejectRetry!: (reason: unknown) => void;
    const bridge = installBridge(order, {
      retry: () =>
        new Promise<LocalComputerPairResult>((_, reject) => {
          rejectRetry = reject;
        }),
      status: {
        paired: true,
        online: false,
        phase: "failed",
        message: "the first attempt failed",
      },
    });
    renderOnboarding({
      computers: () => [localComputer({ online: false })],
      commands: commandsFor(order).commands,
    });

    await waitFor(() =>
      expect(document.querySelector("[data-local-onboarding-failed]")).not.toBeNull(),
    );
    flush(() => fireEvent.click(dialogButton("Try again")));
    await waitFor(() => expect(bridge.retryLocalComputer).toHaveBeenCalledTimes(1));

    flush(() => bridge.emitLocalState({ phase: "connected" }));
    await waitFor(() =>
      expect(document.querySelector("[data-local-onboarding-waiting]")).not.toBeNull(),
    );
    rejectRetry(new ProtocolError("invalid_argument", "the older retry failed"));
    await Promise.resolve();
    await Promise.resolve();
    flush();
    expect(document.querySelector("[data-local-onboarding-failed]")).toBeNull();
  });

  it("hides a pairing failure once this computer is online", async () => {
    const order: string[] = [];
    installBridge(order, {
      status: {
        paired: true,
        online: false,
        phase: "offline",
        message: "the Local Computer did not start",
      },
    });
    const [computers, setComputers] = createSignal<Computer[]>([localComputer({ online: false })]);
    renderOnboarding({
      computers,
      commands: commandsFor(order).commands,
    });

    await waitFor(() =>
      expect(document.querySelector("[data-local-onboarding-failed]")).not.toBeNull(),
    );
    flush(() => setComputers([localComputer({ online: true })]));
    await waitFor(() =>
      expect(document.querySelector("[data-local-onboarding-failed]")).toBeNull(),
    );
    expect(document.querySelector("[data-local-onboarding-waiting]")).toBeNull();
    expect(footerButton("Allow and start").disabled).toBe(false);
  });

  it("refreshes the Computers when the initial status read says this computer is online", async () => {
    const order: string[] = [];
    installBridge(order, {
      status: { paired: true, online: true, phase: "online", message: null },
    });
    const [computers, setComputers] = createSignal<Computer[]>([localComputer({ online: false })]);
    const onRefresh = vi.fn(async () => {
      setComputers([localComputer({ online: true })]);
    });
    renderOnboarding({
      computers,
      commands: commandsFor(order).commands,
      onRefresh,
    });

    await waitFor(() => expect(onRefresh).toHaveBeenCalledTimes(1));
    await waitFor(() =>
      expect(document.querySelector("[data-local-onboarding-waiting]")).toBeNull(),
    );
    expect(footerButton("Allow and start").disabled).toBe(false);
  });

  it("keeps a newer pairing event when an older status answer arrives later", async () => {
    const order: string[] = [];
    let resolveStatus!: (status: LocalComputerStatus) => void;
    const statusGate = new Promise<LocalComputerStatus>((resolve) => {
      resolveStatus = resolve;
    });
    const bridge = installBridge(order, { status: () => statusGate });
    const [computers, setComputers] = createSignal<Computer[]>([localComputer({ online: false })]);
    const onRefresh = vi.fn(async () => {
      setComputers([localComputer({ online: true })]);
    });
    renderOnboarding({
      computers,
      commands: commandsFor(order).commands,
      onRefresh,
    });

    await waitFor(() => expect(bridge.localComputerStatus).toHaveBeenCalledTimes(1));
    flush(() => bridge.emitLocalState({ phase: "connected" }));
    await waitFor(() => expect(onRefresh).toHaveBeenCalledTimes(1));
    await waitFor(() =>
      expect(document.querySelector("[data-local-onboarding-waiting]")).toBeNull(),
    );

    // The snapshot predates the shell event and names a failure; it must not
    // replace the settled connection.
    resolveStatus({
      paired: true,
      online: false,
      phase: "offline",
      message: "a stale failure",
    });
    await new Promise((resolve) => setTimeout(resolve, 0));
    expect(document.querySelector("[data-local-onboarding-failed]")).toBeNull();
    expect(document.querySelector("[data-local-onboarding-waiting]")).toBeNull();
  });

  it("releases the shell's pairing subscription on unmount", async () => {
    const order: string[] = [];
    const bridge = installBridge(order);
    renderOnboarding({
      computers: () => [localComputer()],
      commands: commandsFor(order).commands,
    });
    await waitFor(() => expect(bridge.onLocalComputerState).toHaveBeenCalledTimes(1));
    expect(bridge.unsubscribed()).toBe(0);
    cleanup();
    expect(bridge.unsubscribed()).toBe(1);
  });

  it("keeps the folder field without a picker on an older shell", async () => {
    const order: string[] = [];
    installBridge(order, { picker: false });
    const { command } = commandsFor(order);
    renderOnboarding({
      computers: () => [localComputer()],
      commands: { command } as unknown as Commands,
    });
    await waitFor(() =>
      expect(document.querySelector('input[name="local_onboarding_folder"]')).toBeTruthy(),
    );
    expect(() => footerButton("Choose folder…")).toThrow();
  });

  it("hides the picker while this machine's identity is not known", async () => {
    const order: string[] = [];
    installBridge(order, { computerId: null, folder: "/picked/folder" });
    const { command } = commandsFor(order);
    renderOnboarding({
      computers: () => [localComputer()],
      commands: { command } as unknown as Commands,
    });
    await waitFor(() =>
      expect(document.querySelector("[data-local-onboarding-waiting]")).not.toBeNull(),
    );
    expect(document.querySelector('input[name="local_onboarding_folder"]')).toBeTruthy();
    expect(dialogButton("Not now")).toBeTruthy();
    expect(
      [...document.querySelectorAll<HTMLButtonElement>(".local-onboarding button")].some(
        (button) => button.textContent?.trim() === "Choose folder…",
      ),
    ).toBe(false);
  });

  it("shows the step when the existing policy is Ask once", async () => {
    const order: string[] = [];
    const bridge = installBridge(order);
    const { command } = commandsFor(order);
    renderOnboarding({
      computers: () => [localComputer({ execution_policy: "ask_first" })],
      commands: { command } as unknown as Commands,
    });
    await waitFor(() => expect(document.querySelector(".local-onboarding")).not.toBeNull());
    expect(bridge.complete).not.toHaveBeenCalled();
    expect(command).not.toHaveBeenCalled();
  });

  it.each(["allow", "ask_every", "disabled"] as const)(
    "silently completes an older profile whose %s policy already exists",
    async (policy) => {
      const order: string[] = [];
      const bridge = installBridge(order);
      const { command } = commandsFor(order);
      const onCompleted = vi.fn();
      renderOnboarding({
        computers: () => [localComputer({ execution_policy: policy })],
        commands: { command } as unknown as Commands,
        onCompleted,
      });
      await waitFor(() => expect(onCompleted).toHaveBeenCalledTimes(1));
      expect(bridge.complete).toHaveBeenCalledTimes(1);
      expect(order).toEqual(["complete"]);
      expect(command).not.toHaveBeenCalled();
      expect(document.querySelector(".local-onboarding")).toBeNull();
    },
  );

  it("keeps the step hidden without finishing when silent completion is refused", async () => {
    const order: string[] = [];
    const bridge = installBridge(order, { complete: false });
    const { command } = commandsFor(order);
    const onCompleted = vi.fn();
    renderOnboarding({
      computers: () => [localComputer({ execution_policy: "allow" })],
      commands: { command } as unknown as Commands,
      onCompleted,
    });
    await waitFor(() => expect(bridge.complete).toHaveBeenCalledTimes(1));
    expect(onCompleted).not.toHaveBeenCalled();
    expect(document.querySelector(".local-onboarding")).toBeNull();
    expect(order).toEqual(["complete"]);
    expect(command).not.toHaveBeenCalled();
    expect(bridge.complete).toHaveBeenCalledTimes(1);
  });
});
