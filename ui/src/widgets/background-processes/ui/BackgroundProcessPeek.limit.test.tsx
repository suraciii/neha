import { cleanup, fireEvent, render, waitFor, within } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { CommandResultMap, Commands } from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import { BackgroundProcessPeek } from "./BackgroundProcessPeek";

type Item = CommandResultMap["background_process_list"]["sessions"][number];

function item(overrides: Partial<Item> = {}): Item {
  return {
    session_id: "session-1",
    computer: "p1",
    bot: "b1",
    status: "running",
    started_at: new Date(Date.now() - 5 * 60_000).toISOString(),
    can_inspect: true,
    can_stop: true,
    label: "Dev server",
    command: "bun dev --port 4000",
    cwd: "/workspace/neha/ui",
    pty: true,
    ...overrides,
  };
}

function quietCommands() {
  return {
    command: vi.fn(async (name: string) => {
      throw new Error(`unexpected command ${name}`);
    }),
  } as unknown as Commands;
}

function peekProps(overrides: Partial<Parameters<typeof BackgroundProcessPeek>[0]> = {}) {
  return {
    items: [] as Item[],
    commands: quietCommands(),
    onChanged: vi.fn(),
    computer: "p1",
    computerName: "pluto",
    stateLabel: "Online",
    online: true,
    ...overrides,
  };
}

async function openPeek(container: HTMLElement): Promise<HTMLElement> {
  const trigger = within(container).getByRole("button", { name: /Background processes/ });
  fireEvent.click(trigger);
  return waitFor(() => within(document.body).getByRole("dialog", { name: "Background processes" }));
}

beforeEach(() => {
  vi.useFakeTimers({ toFake: ["Date"], now: new Date("2026-05-01T12:00:00.000Z") });
});

afterEach(() => {
  cleanup();
  document.body.replaceChildren();
  flush(() => setLocale("en-US"));
  vi.useRealTimers();
});

describe("BackgroundProcessPeek limit", () => {
  it("shows one quiet reading line for an idle Computer with a known limit", () => {
    const view = render(() => <BackgroundProcessPeek {...peekProps({ limit: 20, items: [] })} />);
    expect(within(view.container).getByText("Background processes")).toBeTruthy();
    expect(within(view.container).getByText("0 / 20 running")).toBeTruthy();
    expect(
      within(view.container).queryByRole("button", { name: /Background processes/ }),
    ).toBeNull();
    flush(() => setLocale("zh-CN"));
    expect(within(view.container).getByText("运行中 0 / 20")).toBeTruthy();
    cleanup();
    document.body.replaceChildren();

    // An old daemon with no limit, or an offline Computer, stays silent.
    const old = render(() => <BackgroundProcessPeek {...peekProps({ items: [] })} />);
    expect(within(old.container).queryByText("Background processes")).toBeNull();
    cleanup();
    document.body.replaceChildren();
    const offline = render(() => (
      <BackgroundProcessPeek {...peekProps({ limit: 20, items: [], online: false })} />
    ));
    expect(within(offline.container).queryByText("Background processes")).toBeNull();
  });

  it("shows the running reading and a full notice with an adjust link", async () => {
    const onAdjustLimit = vi.fn();
    const view = render(() => (
      <BackgroundProcessPeek
        {...peekProps({
          limit: 2,
          onAdjustLimit,
          items: [item(), item({ session_id: "session-2", label: "Build" })],
        })}
      />
    ));
    const trigger = within(view.container).getByRole("button", { name: /Background processes/ });
    expect(within(trigger).getByText("2 / 2 running")).toBeTruthy();
    fireEvent.click(trigger);
    const dialog = await waitFor(() =>
      within(document.body).getByRole("dialog", { name: "Background processes" }),
    );
    expect(within(dialog).getByText("Online")).toBeTruthy();
    expect(within(dialog).queryByText("2 / 2 running")).toBeNull();
    const notice = within(dialog).getByRole("status");
    expect(notice.textContent).toContain(
      "This computer has reached its background process limit (2 / 2). Wait for a process to finish or stop one to continue.",
    );
    const adjust = within(notice).getByRole("button", { name: /Adjust limit/ });
    flush(() => setLocale("zh-CN"));
    expect(within(trigger).getByText("运行中 2 / 2")).toBeTruthy();
    expect(notice.textContent).toContain(
      "这台电脑已达后台进程上限（2 / 2）。等待现有进程结束，或停止一个不需要的进程即可继续。",
    );
    expect(adjust.textContent).toBe("调整上限");
    flush(() => setLocale("en-US"));
    fireEvent.click(adjust);
    expect(onAdjustLimit).toHaveBeenCalledTimes(1);
    await waitFor(() => expect(within(document.body).queryByRole("dialog")).toBeNull());
  });

  it("shows the reading below the limit and omits the adjust link without a callback", async () => {
    const view = render(() => (
      <BackgroundProcessPeek {...peekProps({ limit: 5, items: [item()] })} />
    ));
    const trigger = within(view.container).getByRole("button", { name: /Background processes/ });
    expect(within(trigger).getByText("1 / 5 running")).toBeTruthy();
    fireEvent.click(trigger);
    const dialog = await waitFor(() =>
      within(document.body).getByRole("dialog", { name: "Background processes" }),
    );
    expect(within(dialog).getByText("Online")).toBeTruthy();
    expect(within(dialog).getByText("1 / 5 running")).toBeTruthy();
    expect(within(dialog).queryByText(/reached its background process limit/)).toBeNull();

    // At the limit without an adjust callback the notice stays, without a link.
    cleanup();
    document.body.replaceChildren();
    const full = render(() => (
      <BackgroundProcessPeek {...peekProps({ limit: 1, items: [item()] })} />
    ));
    fireEvent.click(within(full.container).getByRole("button", { name: /Background processes/ }));
    const fullDialog = await waitFor(() =>
      within(document.body).getByRole("dialog", { name: "Background processes" }),
    );
    expect(within(fullDialog).getByRole("status").textContent).toContain("(1 / 1)");
    expect(within(fullDialog).queryByRole("button", { name: /Adjust limit/ })).toBeNull();
  });

  it("falls back to the count without a limit and localizes the reading", async () => {
    const view = render(() => <BackgroundProcessPeek {...peekProps({ items: [item()] })} />);
    const trigger = within(view.container).getByRole("button", { name: /Background processes/ });
    expect(within(trigger).getByText("1 running")).toBeTruthy();
    fireEvent.click(trigger);
    const dialog = await waitFor(() =>
      within(document.body).getByRole("dialog", { name: "Background processes" }),
    );
    expect(within(dialog).getByText("1 running")).toBeTruthy();
    expect(within(dialog).queryByText(/reached its background process limit/)).toBeNull();
    flush(() => setLocale("zh-CN"));
    expect(within(dialog).getByText("1 个运行中")).toBeTruthy();
    expect(within(trigger).getByText("1 个运行中")).toBeTruthy();
  });

  it("shows Bot and Conversation attribution only for inspectable rows", async () => {
    const view = render(() => (
      <BackgroundProcessPeek
        {...peekProps({
          limit: 5,
          items: [
            item({
              session_id: "mine",
              bot_name: "Scout",
              conversation_name: "Release notes",
            }),
            item({
              session_id: "theirs",
              bot_name: "Karl",
              conversation_name: "Should never render",
              can_inspect: false,
              can_stop: true,
            }),
          ],
        })}
      />
    ));
    const dialog = await openPeek(view.container);
    expect(within(dialog).getByText("Scout")).toBeTruthy();
    expect(within(dialog).getByText("Release notes")).toBeTruthy();
    expect(within(dialog).getByText("Karl")).toBeTruthy();
    expect(within(dialog).queryByText("Should never render")).toBeNull();
  });
});
