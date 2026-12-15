// The Local Space's first-run "this computer" step: only the desktop shell's
// Local Space shows it when its profile says the step is pending, and the two
// choices record the exact writes the user was promised.
import { fireEvent, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import { emitComputerChanged, space } from "@/test/fakeSpace";
import { drain, element, openSettingsSection, renderApp, useView } from "@/test/view";

vi.mock("@/shared/api", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/shared/api")>()),
  Commands: (await import("@/test/fakeSpace")).FakeCommands,
}));

const desktop = vi.hoisted(() => ({
  local: true,
  bridge: null as null | Record<string, unknown>,
}));

vi.mock("@/shared/desktop", async (importOriginal) => {
  const actual = await importOriginal<typeof import("@/shared/desktop")>();
  return {
    ...actual,
    localSpacePage: () => desktop.local,
    spacePageBridge: () => desktop.bridge as never,
    localComputerId: async () => {
      const bridge = desktop.bridge as null | { localComputerId?: () => Promise<string | null> };
      return bridge?.localComputerId ? await bridge.localComputerId() : null;
    },
  };
});

function installBridge(
  options: { pending?: boolean; complete?: boolean; folder?: string | null } = {},
) {
  const pending = vi.fn(async () => options.pending ?? true);
  const complete = vi.fn(async () => ({ ok: options.complete ?? true }));
  const pickLocalFolder = vi.fn(async () => options.folder ?? null);
  const bridge = {
    openSpaces: vi.fn(),
    getSpaceLabel: vi.fn(async () => "This computer"),
    hostedRoot: vi.fn(async () => null),
    openYourSpaces: vi.fn(async () => ({ ok: true })),
    onSpaceAttention: vi.fn(() => () => {}),
    localComputerId: vi.fn(async () => "p1"),
    localOnboardingPending: pending,
    localOnboardingComplete: complete,
    pickLocalFolder,
  };
  desktop.bridge = bridge;
  return { bridge, pending, complete, pickLocalFolder };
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

async function appReady(view: ReturnType<typeof renderApp>) {
  await waitFor(() => expect(view.container.querySelector(".roster")).toBeTruthy());
  await waitFor(() => expect(space.handlers).not.toBeNull());
  await drain();
}

useView();

afterEach(() => {
  desktop.local = true;
  desktop.bridge = null;
});

describe("Local Space first-run onboarding", () => {
  it("stays hidden without a desktop bridge or outside the Local Space", async () => {
    desktop.bridge = null;
    const noBridge = renderApp();
    await appReady(noBridge);
    expect(document.querySelector(".local-onboarding")).toBeNull();
    noBridge.unmount();

    desktop.local = false;
    const { pending } = installBridge({ pending: true });
    const remote = renderApp();
    await appReady(remote);
    await drain();
    expect(pending).not.toHaveBeenCalled();
    expect(document.querySelector(".local-onboarding")).toBeNull();
  });

  it("stays hidden when the shell says the profile already completed it", async () => {
    const { pending } = installBridge({ pending: false });
    const view = renderApp();
    await appReady(view);
    await waitFor(() => expect(pending).toHaveBeenCalledTimes(1));
    await drain();
    expect(document.querySelector(".local-onboarding")).toBeNull();
  });

  it("stays hidden on an older shell without the onboarding bridge", async () => {
    desktop.bridge = {
      openSpaces: vi.fn(),
      getSpaceLabel: vi.fn(async () => "This computer"),
      hostedRoot: vi.fn(async () => null),
      openYourSpaces: vi.fn(async () => ({ ok: true })),
      onSpaceAttention: vi.fn(() => () => {}),
    };
    const view = renderApp();
    await appReady(view);
    expect(document.querySelector(".local-onboarding")).toBeNull();
  });

  it("shows the step when the profile is pending", async () => {
    const { pending } = installBridge({ pending: true });
    const view = renderApp();
    await waitFor(() => expect(pending).toHaveBeenCalledTimes(1));
    await waitFor(() => expect(document.querySelector(".local-onboarding")).not.toBeNull());
    const text = document.querySelector(".local-onboarding")?.textContent ?? "";
    expect(text).toContain("Run Bots on this computer");
    expect(text).toContain("Allow your Bots to run commands and read and write files");
    expect(text).toContain("Allow and start");
    expect(text).toContain("Not now");
    expect(view.baseElement.querySelector(".local-onboarding")).not.toBeNull();
  });

  it("Allow writes the policy and optional folder, completes, and closes", async () => {
    const { complete, pickLocalFolder } = installBridge({
      pending: true,
      folder: "/projects/tickets",
    });
    const view = renderApp();
    await waitFor(() => expect(document.querySelector(".local-onboarding")).not.toBeNull());

    const choose = await waitFor(() => dialogButton("Choose folder…"));
    flush(() => fireEvent.click(choose));
    await waitFor(() => expect(pickLocalFolder).toHaveBeenCalledTimes(1));
    await waitFor(() =>
      expect(
        document.querySelector<HTMLInputElement>('input[name="local_onboarding_folder"]')?.value,
      ).toBe("/projects/tickets"),
    );
    await waitFor(() => expect(footerButton("Allow and start").disabled).toBe(false));
    flush(() => fireEvent.click(footerButton("Allow and start")));

    await waitFor(() => expect(document.querySelector(".local-onboarding")).toBeNull());
    expect(space.computerPolicies).toEqual([{ computer: "p1", policy: "allow" }]);
    expect(space.computerUpdates).toEqual([
      { computer: "p1", default_working_dir: "/projects/tickets" },
    ]);
    expect(complete).toHaveBeenCalledTimes(1);
    expect(space.computer.execution_policy).toBe("allow");
    expect(space.computer.default_working_dir).toBe("/projects/tickets");

    // The refreshed state shows Allow everywhere, including Settings.
    await openSettingsSection(view, "Approvals", "approvals");
    const select = view.baseElement.querySelector<HTMLSelectElement>(
      'select[name="approval_execution_policy_p1"]',
    );
    if (!select) throw new Error("no execution policy control in Approvals");
    expect(select.value).toBe("allow");
  });

  it("Not now completes without changing the policy", async () => {
    const { complete } = installBridge({ pending: true });
    const view = renderApp();
    await waitFor(() => expect(document.querySelector(".local-onboarding")).not.toBeNull());

    flush(() => fireEvent.click(footerButton("Not now")));
    await waitFor(() => expect(document.querySelector(".local-onboarding")).toBeNull());
    expect(complete).toHaveBeenCalledTimes(1);
    expect(space.computerPolicies).toEqual([]);
    expect(space.computerUpdates).toEqual([]);
    expect(space.computer.execution_policy).toBeUndefined();
    await element(view, ".roster");
  });

  it.each(["allow", "ask_every", "disabled"] as const)(
    "records completion silently when an older profile already chose %s",
    async (policy) => {
      space.computer.execution_policy = policy;
      const { pending, complete } = installBridge({ pending: true });
      const view = renderApp();
      await waitFor(() => expect(pending).toHaveBeenCalledTimes(1));
      await waitFor(() => expect(complete).toHaveBeenCalledTimes(1));
      await drain();
      expect(document.querySelector(".local-onboarding")).toBeNull();
      expect(space.computerPolicies).toEqual([]);
      expect(space.computerUpdates).toEqual([]);
      expect(space.computer.execution_policy).toBe(policy);
      await element(view, ".roster");
    },
  );

  it("shows the step when the existing policy is Ask once", async () => {
    space.computer.execution_policy = "ask_first";
    const { pending, complete } = installBridge({ pending: true });
    const view = renderApp();
    await waitFor(() => expect(pending).toHaveBeenCalledTimes(1));
    await waitFor(() => expect(document.querySelector(".local-onboarding")).not.toBeNull());
    expect(complete).not.toHaveBeenCalled();
    await element(view, ".roster");
  });

  it("waits with Allow disabled while this computer is not online yet", async () => {
    space.computer.online = false;
    const { complete } = installBridge({ pending: true });
    const view = renderApp();
    await waitFor(() => expect(document.querySelector(".local-onboarding")).not.toBeNull());
    expect(document.querySelector("[data-local-onboarding-waiting]")?.textContent).toBe(
      "Waiting for this computer to finish pairing…",
    );
    expect(footerButton("Allow and start").disabled).toBe(true);
    expect(footerButton("Not now").disabled).toBe(false);
    expect(complete).not.toHaveBeenCalled();
    await element(view, ".roster");
  });

  it("reads the Computers again when a Computer notice arrives during onboarding", async () => {
    // The Space still lists only its own Computer when the step opens. The
    // Local Computer's creation notice must not be dropped: the list is read
    // again and the waiting step offers Allow.
    space.computers = [space.hostedComputer];
    const { pending } = installBridge({ pending: true });
    const view = renderApp();
    await waitFor(() => expect(pending).toHaveBeenCalledTimes(1));
    await waitFor(() => expect(document.querySelector(".local-onboarding")).not.toBeNull());
    await waitFor(() =>
      expect(document.querySelector("[data-local-onboarding-waiting]")).not.toBeNull(),
    );
    expect(footerButton("Allow and start").disabled).toBe(true);

    space.computers = [space.hostedComputer, space.computer];
    emitComputerChanged(space.computer.id);
    await waitFor(() => expect(footerButton("Allow and start").disabled).toBe(false));
    expect(document.querySelector("[data-local-onboarding-waiting]")).toBeNull();
    await element(view, ".roster");
  });

  it("keeps the step open with an error when the policy write is refused", async () => {
    const { complete } = installBridge({ pending: true });
    space.refuse.computer_execution_policy_set = new Error("refused");
    const view = renderApp();
    await waitFor(() => expect(document.querySelector(".local-onboarding")).not.toBeNull());

    await waitFor(() => expect(footerButton("Allow and start").disabled).toBe(false));
    flush(() => fireEvent.click(footerButton("Allow and start")));
    await waitFor(() =>
      expect(document.querySelector(".local-onboarding [role='alert']")?.textContent).toBe(
        "Couldn't finish this step. Try again.",
      ),
    );
    expect(complete).not.toHaveBeenCalled();
    expect(document.querySelector(".local-onboarding")).not.toBeNull();
    expect(space.computerPolicies).toEqual([]);
    await element(view, ".roster");
  });
});
