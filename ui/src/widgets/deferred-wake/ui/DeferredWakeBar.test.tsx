import { fireEvent, render, waitFor } from "@solidjs/testing-library";
import { createSignal } from "solid-js";
import { describe, expect, it, vi } from "vitest";
import type { Commands, DeferredWakeItem } from "@/shared/api";
import DeferredWakeBar from "./DeferredWakeBar";

function wakeItem(overrides: Partial<DeferredWakeItem> = {}): DeferredWakeItem {
  return {
    bot: "01941234-0000-7000-8000-000000000002",
    chat: "01941234-0000-7000-8000-000000000010",
    acting: "01941234-0000-7000-8000-000000000003",
    reason: "Wait for CI auto-merge",
    due_at: new Date(Date.now() + 5 * 60_000).toISOString(),
    created_at: new Date().toISOString(),
    consecutive_wakes: 0,
    max_wakes: 8,
    can_cancel: true,
    ...overrides,
  };
}

function fakeCommands(
  impl: (name: string, args: unknown) => Promise<unknown>,
  options: { supported?: () => boolean; revision?: () => number } = {},
): {
  commands: Commands;
  command: ReturnType<typeof vi.fn>;
  emit: (chat: string, thread?: string) => void;
} {
  const listeners = new Set<(chat: string, thread?: string) => void>();
  const command = vi.fn(impl);
  const commands = {
    command,
    connectionRevision: options.revision ?? (() => 1),
    supportsDeferredWakes: options.supported ?? (() => true),
    onDeferredWakeChanged(listener: (chat: string, thread?: string) => void) {
      listeners.add(listener);
      return () => {
        listeners.delete(listener);
      };
    },
  } as unknown as Commands;
  return {
    commands,
    command,
    emit: (chat, thread) => {
      for (const listener of listeners) listener(chat, thread);
    },
  };
}

describe("DeferredWakeBar", () => {
  it("waits for Space capability negotiation before querying deferred_wake_list", async () => {
    const [revision, setRevision] = createSignal(0);
    let supported = false;
    const { commands, command } = fakeCommands(async () => ({ wakes: [wakeItem()] }), {
      revision,
      supported: () => supported,
    });
    const view = render(() => <DeferredWakeBar chatId="chat-1" commands={commands} />);
    expect(command).not.toHaveBeenCalled();
    expect(view.queryByRole("status")).toBeNull();

    supported = true;
    setRevision(1);
    expect(await view.findByText("Wait for CI auto-merge")).toBeTruthy();
    expect(command).toHaveBeenCalledWith("deferred_wake_list", { chat: "chat-1" });
  });

  it("renders nothing when no deferred wake is pending", async () => {
    const { commands, command } = fakeCommands(async () => ({ wakes: [] }));
    const view = render(() => <DeferredWakeBar chatId="chat-1" commands={commands} />);

    await waitFor(() =>
      expect(command).toHaveBeenCalledWith("deferred_wake_list", { chat: "chat-1" }),
    );
    expect(view.queryByRole("status")).toBeNull();
  });

  it("shows the scheduled follow-up, cancels on click, and ignores stale in-flight list responses", async () => {
    let wakes: DeferredWakeItem[] = [wakeItem({ chat: "chat-1", thread: "thread-1" })];
    const slowRefresh: { resolve: ((value: { wakes: DeferredWakeItem[] }) => void) | null } = {
      resolve: null,
    };
    let listCalls = 0;
    const { commands, command, emit } = fakeCommands(async (name) => {
      if (name === "deferred_wake_list") {
        listCalls += 1;
        if (listCalls === 2) {
          return new Promise<{ wakes: DeferredWakeItem[] }>((resolve) => {
            slowRefresh.resolve = resolve;
          });
        }
        return { wakes };
      }
      if (name === "deferred_wake_cancel") {
        wakes = [];
        return { cancelled: 1 };
      }
      throw new Error(`unexpected ${name}`);
    });

    const view = render(() => (
      <DeferredWakeBar chatId="chat-1" threadId="thread-1" commands={commands} />
    ));

    expect(await view.findByText("Wait for CI auto-merge")).toBeTruthy();

    // Start a slow refresh right before clicking Cancel; its stale response
    // resolving afterward must not resurrect the cancelled wake.
    emit("chat-1", "thread-1");
    await waitFor(() => expect(slowRefresh.resolve).not.toBeNull());

    fireEvent.click(view.getByRole("button", { name: /Cancel|取消/ }));
    await waitFor(() =>
      expect(command).toHaveBeenCalledWith("deferred_wake_cancel", {
        chat: "chat-1",
        thread: "thread-1",
        bot: "01941234-0000-7000-8000-000000000002",
      }),
    );
    await waitFor(() => expect(view.queryByRole("status")).toBeNull());

    slowRefresh.resolve?.({ wakes: [wakeItem({ reason: "Stale resurrected wake" })] });
    await Promise.resolve();
    expect(view.queryByText("Stale resurrected wake")).toBeNull();
    expect(view.queryByRole("status")).toBeNull();

    wakes = [wakeItem({ chat: "chat-1", thread: "thread-1", reason: "Check deploy health" })];
    emit("chat-1", "thread-1");
    expect(await view.findByText("Check deploy health")).toBeTruthy();
  });

  it("clears stale wakes immediately when switching threads", async () => {
    let resolveFirst!: (value: { wakes: DeferredWakeItem[] }) => void;
    let resolveSecond!: (value: { wakes: DeferredWakeItem[] }) => void;
    const first = new Promise<{ wakes: DeferredWakeItem[] }>((r) => {
      resolveFirst = r;
    });
    const second = new Promise<{ wakes: DeferredWakeItem[] }>((r) => {
      resolveSecond = r;
    });
    let calls = 0;
    const { commands } = fakeCommands(async () => {
      calls += 1;
      return calls === 1 ? first : second;
    });
    const [threadId, setThreadId] = createSignal("thread-a");

    const view = render(() => (
      <DeferredWakeBar chatId="chat-1" threadId={threadId()} commands={commands} />
    ));

    setThreadId("thread-b");
    resolveSecond({ wakes: [wakeItem({ reason: "Thread B wake" })] });
    expect(await view.findByText("Thread B wake")).toBeTruthy();

    resolveFirst({ wakes: [wakeItem({ reason: "Thread A stale" })] });
    await Promise.resolve();
    expect(view.queryByText("Thread A stale")).toBeNull();
    expect(view.getByText("Thread B wake")).toBeTruthy();
  });
});
