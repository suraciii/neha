import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { Commands, Computer } from "@/shared/api";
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
    complete?: boolean;
    picker?: boolean;
    computerId?: string | null;
  } = {},
) {
  const complete = vi.fn(async () => {
    order.push("complete");
    return { ok: options.complete ?? true };
  });
  const pickLocalFolder = vi.fn(async () => options.folder ?? null);
  const localComputerId = vi.fn(async () =>
    options.computerId === undefined ? "p1" : options.computerId,
  );
  const bridge = {
    openSpaces: () => {},
    localComputerId,
    ...(options.picker === false ? {} : { pickLocalFolder }),
    localOnboardingComplete: complete,
  };
  Object.defineProperty(window, "nehaDesktop", {
    configurable: true,
    value: bridge,
  });
  return { complete, pickLocalFolder, localComputerId };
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
      "computer_execution_policy_set",
      "computer_update",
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
