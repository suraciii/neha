import { afterEach, describe, expect, it, vi } from "vitest";
import type { ChatState } from "@/pages/chat";
import type { Commands, DeploymentConfig } from "@/shared/api";
import {
  clearQuotaDismissals,
  clearStoredDrafts,
  dismissQuotaBanner,
  isQuotaBannerDismissed,
  loadStoredDrafts,
  persistDraft,
} from "@/shared/lib/browser";
import { browserLocation } from "@/shared/lib/navigation";
import { createAccountActions } from "./account";
import type { Screen } from "./route";
import type { ShellState } from "./store";

afterEach(() => {
  clearStoredDrafts();
  clearQuotaDismissals();
  sessionStorage.clear();
  vi.restoreAllMocks();
});

function actionsFor(deployment: DeploymentConfig | null, leaveSession = vi.fn()) {
  return createAccountActions({
    commands: {} as Commands,
    chatState: {} as ChatState,
    shellState: { account: null, workspace: "ready" } as unknown as ShellState,
    updateChat: vi.fn(),
    updateSettings: vi.fn(),
    refreshBots: vi.fn(async () => true),
    botsGeneration: () => 0,
    runDetails: { close: vi.fn() },
    route: {
      screen: () => ({}) as Screen,
      leaveSettingsTo: vi.fn(),
    },
    openSettings: vi.fn(),
    chooseSettingsSection: vi.fn(),
    enter: vi.fn(async () => {}),
    leaveSession,
    deployment: () => deployment,
    setPendingDeviceCode: vi.fn(),
    settingsOpen: () => false,
    setSignOutError: vi.fn(),
  });
}

describe("completeSpaceLeave", () => {
  it("clears stored drafts and quota dismissals before redirecting on a subdomain deployment", async () => {
    const assign = vi.spyOn(browserLocation, "assign").mockImplementation(() => {});
    persistDraft("u1", "draft", "c1", "unsent draft");
    dismissQuotaBanner("u1", "c1", "credit_low");
    expect(loadStoredDrafts("u1").drafts).toEqual({ c1: "unsent draft" });
    expect(isQuotaBannerDismissed("u1", "c1", "credit_low")).toBe(true);

    const actions = actionsFor({
      address_mode: "subdomain",
      root_origin: "https://neha.test",
    } as DeploymentConfig);
    actions.completeSpaceLeave("left");

    expect(loadStoredDrafts("u1").drafts).toEqual({});
    expect(isQuotaBannerDismissed("u1", "c1", "credit_low")).toBe(false);
    await vi.waitFor(() => expect(assign).toHaveBeenCalledWith("https://neha.test/console/spaces"));
  });

  it("clears stored drafts and quota dismissals before leaving a local Space session", () => {
    const leaveSession = vi.fn();
    persistDraft("u1", "draft", "c1", "unsent draft");
    dismissQuotaBanner("u1", "c1", "credit_low");

    const actions = actionsFor(
      { address_mode: "single_origin", root_origin: "http://localhost:3000" } as DeploymentConfig,
      leaveSession,
    );
    actions.completeSpaceLeave("left");

    expect(loadStoredDrafts("u1").drafts).toEqual({});
    expect(isQuotaBannerDismissed("u1", "c1", "credit_low")).toBe(false);
    expect(leaveSession).toHaveBeenCalledTimes(1);
  });
});
