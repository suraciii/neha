import { createRoot, flush } from "solid-js";
import { describe, expect, it, vi } from "vitest";
import type { Bot, McpServer, PackageView } from "@/shared/api";
import { indexEntry, indexPreview } from "@/test/fakeSpace";
import { createInstallFlow, type InstallFlowDeps } from "./installFlow";

function packageView(): PackageView {
  return { ...indexPreview(indexEntry({ name: "reports" })), plugin: "reports" };
}

function deps(overrides: Partial<InstallFlowDeps> = {}): InstallFlowDeps {
  return {
    isAdmin: () => true,
    accountId: () => "u1",
    bots: () => [] as Bot[],
    servers: () => [] as McpServer[],
    members: () => 1,
    libraryBusy: () => false,
    error: () => null,
    previewEntry: vi.fn(async (entry) => indexPreview(entry)),
    installEntry: vi.fn(async () => packageView()),
    readDetail: vi.fn(async () => packageView()),
    connect: vi.fn(async () => true),
    signIn: vi.fn(async () => {}),
    retry: vi.fn(async () => true),
    setBot: vi.fn(async () => true),
    setBots: vi.fn(async () => true),
    ...overrides,
  };
}

function flowFor(overrides: Partial<InstallFlowDeps> = {}) {
  let flow!: ReturnType<typeof createInstallFlow>;
  const dispose = createRoot((end) => {
    flow = createInstallFlow(deps(overrides));
    return end;
  });
  return { flow, dispose };
}

describe("createInstallFlow credential scope", () => {
  it("keeps the personal scope and offers no choice in a personal Local Deployment", async () => {
    const signIn = vi.fn(async () => {});
    const { flow, dispose } = flowFor({ soloLocal: () => true, signIn });
    expect(flow.canChooseScope()).toBe(false);
    flow.actions.setScope("space");
    expect(flow.connectionScope()).toBe("user");

    await flow.actions.startEntry(indexEntry({ name: "reports" }));
    expect(flow.connectionScope()).toBe("user");
    flow.actions.signIn("s1");
    expect(signIn).toHaveBeenCalledWith("s1", "user");
    dispose();
  });

  it("lets an Admin outside a personal Local Deployment choose the Space scope", async () => {
    const { flow, dispose } = flowFor();
    expect(flow.canChooseScope()).toBe(true);

    await flow.actions.startEntry(indexEntry({ name: "reports" }));
    expect(flow.connectionScope()).toBe("space");
    flow.actions.setScope("user");
    flush();
    expect(flow.connectionScope()).toBe("user");
    dispose();
  });
});
