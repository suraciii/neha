import { fireEvent, render, screen, waitFor } from "@solidjs/testing-library";
import { createSignal } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { Commands } from "@/shared/api";
import ThisComputerBanner from "./ThisComputerBanner";

const ORIGINAL_BRIDGE = (window as { nehaDesktop?: unknown }).nehaDesktop;

function setDesktopBridge(bridge: Record<string, unknown> | undefined) {
  if (bridge === undefined) {
    delete (window as { nehaDesktop?: unknown }).nehaDesktop;
  } else {
    Object.defineProperty(window, "nehaDesktop", {
      configurable: true,
      writable: true,
      value: bridge,
    });
  }
}

afterEach(() => {
  window.localStorage.clear();
  setDesktopBridge(ORIGINAL_BRIDGE as Record<string, unknown> | undefined);
  vi.restoreAllMocks();
});

describe("ThisComputerBanner", () => {
  it("stays hidden when no desktop bridge exists or when already paired", async () => {
    const command = vi.fn();
    const commands = { command } as unknown as Commands;

    setDesktopBridge(undefined);
    const browserView = render(() => (
      <ThisComputerBanner
        workspaceReady
        accountId="u-1"
        commands={commands}
        spaceName="Acme"
        onConnected={vi.fn()}
      />
    ));
    await Promise.resolve();
    expect(screen.queryByRole("button", { name: "Add this computer" })).toBeNull();
    expect(command).not.toHaveBeenCalled();
    browserView.unmount();

    const localComputerId = vi.fn(async () => "c-already-paired");
    setDesktopBridge({
      isLocalSpace: false,
      getSpaceLabel: async () => "Acme",
      openSpaces: () => {},
      onSpaceAttention: () => () => {},
      localComputerId,
      pairLocalComputer: vi.fn(),
    });
    const pairedView = render(() => (
      <ThisComputerBanner
        workspaceReady
        accountId="u-1"
        commands={commands}
        spaceName="Acme"
        onConnected={vi.fn()}
      />
    ));
    await waitFor(() => expect(localComputerId).toHaveBeenCalledTimes(1));
    expect(screen.queryByRole("button", { name: "Add this computer" })).toBeNull();
    expect(command).not.toHaveBeenCalled();
    pairedView.unmount();
  });

  it("pairs this computer with default Primary Bot grant and remembers dismissal", async () => {
    let stateListener: ((state: { phase: string }) => void) | undefined;
    let pairedId: string | null = null;
    const pairLocalComputer = vi.fn(async () => ({ ok: true, code: "PAIR-1234" }));
    const localComputerId = vi.fn(async () => pairedId);
    setDesktopBridge({
      isLocalSpace: false,
      getSpaceLabel: async () => "Acme",
      openSpaces: () => {},
      onSpaceAttention: () => () => {},
      localComputerId,
      pairLocalComputer,
      onLocalComputerState: (listener: (state: { phase: string }) => void) => {
        stateListener = listener;
        return () => {
          stateListener = undefined;
        };
      },
    });
    const command = vi.fn(async () => {
      pairedId = "c-new";
      return { id: "c-new" };
    });
    const onConnected = vi.fn(() => {
      window.dispatchEvent(new Event("neha-computers-changed"));
    });

    const view = render(() => (
      <ThisComputerBanner
        workspaceReady
        accountId="u-1"
        commands={{ command } as unknown as Commands}
        spaceName="Acme"
        onConnected={onConnected}
      />
    ));

    const addButton = await screen.findByRole("button", { name: "Add this computer" });
    expect(screen.getByText("Add this computer to Acme")).toBeTruthy();
    expect(command).not.toHaveBeenCalled();

    fireEvent.click(addButton);
    await waitFor(() => expect(pairLocalComputer).toHaveBeenCalledTimes(1));
    await waitFor(() =>
      expect(command).toHaveBeenCalledWith("computer_add", { code: "PAIR-1234" }),
    );

    // `paired` dispatches `neha-computers-changed` while daemon startup is still
    // in flight; the banner must stay mounted until `connected` or `failed`.
    stateListener?.({ phase: "paired" });
    await Promise.resolve();
    expect(onConnected).toHaveBeenCalledTimes(1);
    expect(screen.getByRole("button", { name: "Connecting…" })).toBeTruthy();
    expect(screen.queryByText(/Your Primary Bot can use it right away/)).toBeNull();

    stateListener?.({ phase: "connected" });
    await screen.findByText(/Your Primary Bot can use it right away/);
    expect(onConnected).toHaveBeenCalledTimes(2);

    fireEvent.click(screen.getByRole("button", { name: "Dismiss" }));
    await waitFor(() => expect(screen.queryByRole("status")).toBeNull());
    expect(window.localStorage.getItem("neha.thisComputerHint.dismissed")).toBe("1");
    view.unmount();
  });

  it("surfaces a daemon-start failure that arrives after paired", async () => {
    let stateListener: ((state: { phase: string }) => void) | undefined;
    let pairedId: string | null = null;
    setDesktopBridge({
      isLocalSpace: false,
      getSpaceLabel: async () => "Acme",
      openSpaces: () => {},
      onSpaceAttention: () => () => {},
      localComputerId: vi.fn(async () => pairedId),
      pairLocalComputer: vi.fn(async () => ({ ok: true, code: "PAIR-5678" })),
      onLocalComputerState: (listener: (state: { phase: string }) => void) => {
        stateListener = listener;
        return () => {
          stateListener = undefined;
        };
      },
    });
    const command = vi.fn(async () => {
      pairedId = "c-fail";
      return { id: "c-fail" };
    });
    const view = render(() => (
      <ThisComputerBanner
        workspaceReady
        accountId="u-1"
        commands={{ command } as unknown as Commands}
        spaceName="Acme"
        onConnected={() => window.dispatchEvent(new Event("neha-computers-changed"))}
      />
    ));

    fireEvent.click(await screen.findByRole("button", { name: "Add this computer" }));
    await waitFor(() =>
      expect(command).toHaveBeenCalledWith("computer_add", { code: "PAIR-5678" }),
    );
    stateListener?.({ phase: "paired" });
    await Promise.resolve();
    stateListener?.({ phase: "failed" });
    await screen.findByRole("alert");
    expect(screen.getByRole("alert").textContent).toBe("This computer cannot be reached.");

    // A background daemon restart that later connects must recover the banner
    // out of the failed state cleanly.
    stateListener?.({ phase: "connected" });
    await screen.findByText(/Your Primary Bot can use it right away/);
    expect(screen.queryByRole("alert")).toBeNull();
    view.unmount();
  });

  it("resets connecting and failed state when leaving the signed-in workspace", async () => {
    let stateListener: ((state: { phase: string }) => void) | undefined;
    const [accountId, setAccountId] = createSignal<string | null>("u-1");
    setDesktopBridge({
      isLocalSpace: false,
      getSpaceLabel: async () => "Acme",
      openSpaces: () => {},
      onSpaceAttention: () => () => {},
      localComputerId: vi.fn(async () => null),
      pairLocalComputer: vi.fn(async () => ({ ok: true, code: "PAIR-9999" })),
      onLocalComputerState: (listener: (state: { phase: string }) => void) => {
        stateListener = listener;
        return () => {
          stateListener = undefined;
        };
      },
    });
    const command = vi.fn(async () => ({ id: "c-reset" }));
    const view = render(() => (
      <ThisComputerBanner
        workspaceReady
        accountId={accountId()}
        commands={{ command } as unknown as Commands}
        spaceName="Acme"
        onConnected={vi.fn()}
      />
    ));

    fireEvent.click(await screen.findByRole("button", { name: "Add this computer" }));
    await waitFor(() =>
      expect(command).toHaveBeenCalledWith("computer_add", { code: "PAIR-9999" }),
    );
    stateListener?.({ phase: "failed" });
    await screen.findByRole("alert");

    setAccountId(null);
    await waitFor(() => expect(screen.queryByRole("status")).toBeNull());
    setAccountId("u-2");
    await screen.findByRole("button", { name: "Add this computer" });
    expect(screen.queryByRole("alert")).toBeNull();
    view.unmount();
  });
});
