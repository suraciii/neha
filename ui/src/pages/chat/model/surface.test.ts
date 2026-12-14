import { createSignal, createStore, flush } from "solid-js";
import { describe, expect, it, vi } from "vitest";
import type { ChatStatus } from "@/shared/api";
import type { ChatRuntime } from "./runtime";
import { emptyChatState } from "./store";
import { type ChatPageDeps, createChatPageSurface } from "./surface";

// The factory holds references only. These tests fail if a value is copied at
// creation, if the store proxy or its setter is wrapped, or if a port stops
// forwarding the page's own argument.
function fakeRuntime(overrides: Partial<ChatRuntime> = {}): ChatRuntime {
  const runtime = {
    vendors: () => [],
    pageEvents: () => 0,
    fileEvents: () => 0,
    chatStatus: () => "idle" as ChatStatus,
    canStop: () => false,
    busyChat: () => false,
    activity: () => null,
    stoppedActivity: () => null,
    shownActivity: () => null,
    shownActivities: () => [],
    groupWaitingOn: vi.fn(),
    waitingOf: () => null,
    waitingRunOf: () => null,
    focus: () => null,
    focusMessage: () => null,
    setFocus: vi.fn(),
    setFocusMessage: vi.fn(),
    screenOpen: () => false,
    takeoverClaim: () => false,
    setScreenOpen: vi.fn(),
    setTakeoverClaim: vi.fn(),
    takeoverIntent: () => null,
    clearTakeoverIntent: vi.fn(),
    panes: () => [],
    leavingChat: () => null,
    finishChatRetire: vi.fn(),
    sendMessage: vi.fn(),
    stopRun: vi.fn(),
    closeChat: vi.fn(),
    changeGroupMember: vi.fn(),
    changeGroupGrant: vi.fn(),
    changeGroupSubscription: vi.fn(),
    leaveGroup: vi.fn(),
    deleteGroup: vi.fn(),
    decideApproval: vi.fn(),
    decideQuestion: vi.fn(),
    saveCredential: vi.fn(),
    grantCredential: vi.fn(),
    declineCredential: vi.fn(),
    allowAllApprovals: vi.fn(),
    decideTakeover: vi.fn(),
    cancelTakeover: vi.fn(),
    notificationBusy: () => false,
    notificationMuted: () => false,
    setNotificationMuted: vi.fn(),
    previewStandingWork: vi.fn(),
    loadStandingWork: vi.fn(),
    setStandingPaused: vi.fn(),
    connectVendor: vi.fn(),
    connectProvider: vi.fn(),
    ...overrides,
  };
  return runtime as unknown as ChatRuntime;
}

function deps(overrides: Partial<ChatPageDeps> = {}): ChatPageDeps {
  const [chat, setChat] = createStore(emptyChatState());
  return {
    runtime: fakeRuntime(),
    chat,
    setChat,
    commands: {} as ChatPageDeps["commands"],
    inFlightMode: () => "queue",
    vaultEntries: () => [],
    boards: () => [],
    taskEvents: () => 0,
    threadRequest: () => null,
    providerBusy: () => false,
    saveChatBotModel: vi.fn(),
    previewCatalog: vi.fn(),
    previewProvider: vi.fn(),
    testProvider: vi.fn(),
    ...overrides,
  };
}

describe("createChatPageSurface", () => {
  it("keeps the store proxy and setter by reference", () => {
    const input = deps();
    const page = createChatPageSurface(input);
    expect(page.record.chat).toBe(input.chat);
    expect(page.record.setChat).toBe(input.setChat);
  });

  it("reads runtime accessors through instead of copying them", () => {
    const [status, setStatus] = createSignal<ChatStatus>("working");
    const input = deps({ runtime: fakeRuntime({ chatStatus: status }) });
    const page = createChatPageSurface(input);
    expect(page.run.status()).toBe("working");
    setStatus("idle");
    flush();
    expect(page.run.status()).toBe("idle");
  });

  it("forces the standing read the page asks for", () => {
    const load = vi.fn();
    const input = deps({ runtime: fakeRuntime({ loadStandingWork: load }) });
    const page = createChatPageSurface(input);
    page.standing.load("b1");
    expect(load).toHaveBeenCalledWith("b1", true);
  });

  it("forwards the pane id to the retire handler", () => {
    const finish = vi.fn();
    const input = deps({ runtime: fakeRuntime({ finishChatRetire: finish }) });
    const page = createChatPageSurface(input);
    page.panes.finishRetire("chat-1");
    expect(finish).toHaveBeenCalledWith("chat-1");
  });
});
