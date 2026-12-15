import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { Commands, Computer } from "@/shared/api";
import { createComputerInventory } from "./computerInventory";
import { emptyChatState } from "./store";

const machine = (id: string, name: string): Computer => ({
  id,
  owner: "u1",
  kind: "local",
  online: true,
  workspace: "/work",
  name,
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
});

const laptop = machine("p1", "Workstation");
const other = machine("p2", "Other machine");

function setup(options: { computers?: Computer[]; onboardingOpen?: boolean } = {}) {
  const chat = { ...emptyChatState(), computers: options.computers ?? [] };
  const readComputers = vi.fn(async () => [laptop]);
  const inventory = createComputerInventory({
    commands: {} as Commands,
    chat,
    updateChat: (patch) => {
      Object.assign(chat, patch);
    },
    accountId: () => "u1",
    readComputers,
    pageBotId: () => null,
    invalidateBotReads: vi.fn(),
    reloadPageBot: vi.fn(async () => {}),
    computerChangeGeneration: () => 0,
    localOnboardingOpen: () => options.onboardingOpen ?? false,
  });
  return { inventory, chat, readComputers };
}

beforeEach(() => {
  vi.useFakeTimers();
});

afterEach(() => {
  vi.useRealTimers();
});

describe("Computer inventory notices", () => {
  it("reads the list again when a Computer notice arrives before the list is known", async () => {
    const { inventory, readComputers } = setup({ computers: [] });
    await inventory.refreshComputer("p1");
    // The notice waits for the burst to settle instead of reading immediately.
    expect(readComputers).not.toHaveBeenCalled();
    // A second notice in the same burst queues no second read.
    await inventory.refreshComputer("p2");
    await vi.advanceTimersByTimeAsync(50);
    expect(readComputers).toHaveBeenCalledTimes(1);
    inventory.dispose();
  });

  it("keeps a Computer notice while the Local Space onboarding waits on it", async () => {
    const { inventory, readComputers } = setup({
      computers: [other],
      onboardingOpen: true,
    });
    await inventory.refreshComputer("p1");
    expect(readComputers).not.toHaveBeenCalled();
    await vi.advanceTimersByTimeAsync(50);
    expect(readComputers).toHaveBeenCalledTimes(1);
    inventory.dispose();
  });

  it("still ignores an unrelated Computer notice when nothing waits on it", async () => {
    const { inventory, readComputers } = setup({ computers: [other] });
    await inventory.refreshComputer("p1");
    await vi.advanceTimersByTimeAsync(100);
    expect(readComputers).not.toHaveBeenCalled();
    inventory.dispose();
  });
});
