import { cleanup, fireEvent, render, waitFor, within } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { CommandResultMap, Commands } from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import { createProcessList } from "@/shared/lib/computers";
import { closeShortcutLayer } from "@/shared/lib/interaction";
import { mobile, useView } from "@/test/view";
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

function commandOf(answer: (name: string, args?: Record<string, unknown>) => unknown) {
  return {
    command: vi.fn(async (name: string, args?: Record<string, unknown>) => answer(name, args)),
  } as unknown as Commands;
}

function quietCommands() {
  return commandOf((name) => {
    throw new Error(`unexpected command ${name}`);
  });
}

function element<T extends Element>(root: ParentNode, selector: string): T {
  const found = root.querySelector<T>(selector);
  if (!found) throw new Error(`no ${selector} in the view`);
  return found;
}

// The page hands the peek its Computer's name and state beside the sessions.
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

async function openPeek(
  view: ReturnType<typeof render>,
): Promise<{ trigger: HTMLButtonElement; dialog: HTMLElement }> {
  const trigger = element<HTMLButtonElement>(view.container, ".process-peek");
  fireEvent.click(trigger);
  const dialog = await waitFor(() => element<HTMLElement>(document, ".process-peek__dialog"));
  return { trigger, dialog };
}

async function armStop(dialog: HTMLElement, session: string): Promise<HTMLButtonElement> {
  fireEvent.click(
    element<HTMLButtonElement>(dialog, `[data-session='${session}'] .process-peek__cell`),
  );
  fireEvent.click(
    await waitFor(() =>
      element<HTMLButtonElement>(dialog, `[data-session='${session}'] .process-stop`),
    ),
  );
  const cancel = await waitFor(() =>
    element<HTMLButtonElement>(dialog, `[data-session='${session}'] .process-cancel`),
  );
  await waitFor(() => expect(document.activeElement).toBe(cancel));
  return cancel;
}

function conversationSnapshot(session: string) {
  return {
    session_id: session,
    computer: "p1",
    bot: "b1",
    status: "exited" as const,
    pty: true,
    can_stop: false,
    label: "Fix the image preview",
    conversation: {
      tool: "dsh" as const,
      status: "completed" as const,
      turns: [
        {
          process_session_id: session,
          status: "completed" as const,
          prompt: "Fix the preview.",
          replies: ["Fixed."],
        },
      ],
    },
  };
}

function conversationCommands() {
  return commandOf((name, args) => {
    if (name === "background_process_inspect") {
      return conversationSnapshot(String(args?.session_id ?? ""));
    }
    throw new Error(`unexpected command ${name}`);
  });
}

async function openRow(dialog: HTMLElement, session: string): Promise<HTMLElement> {
  const cell = await waitFor(() =>
    element<HTMLButtonElement>(dialog, `[data-session='${session}'] .process-peek__cell`),
  );
  fireEvent.click(cell);
  return waitFor(() =>
    element<HTMLElement>(dialog, `[data-session='${session}'] .process-peek__child`),
  );
}

async function openConversationFrom(
  dialog: HTMLElement,
  session: string,
): Promise<{ entry: HTMLButtonElement; conversation: HTMLElement }> {
  const child = await openRow(dialog, session);
  const entry = element<HTMLButtonElement>(child, ".coding-conv-entry");
  fireEvent.click(entry);
  const conversation = await waitFor(() => element<HTMLElement>(document.body, ".coding-conv"));
  return { entry, conversation };
}

const FIXED_NOW = "2026-05-01T12:00:00.000Z";

beforeEach(() => {
  vi.useFakeTimers({ toFake: ["Date"], now: new Date(FIXED_NOW) });
});

afterEach(() => {
  cleanup();
  document.body.replaceChildren();
  flush(() => setLocale("en-US"));
  vi.useRealTimers();
});

describe("BackgroundProcessPeek", () => {
  it("summarizes this Computer's processes and opens them as a card without inspecting", async () => {
    const commands = quietCommands();
    const ended = Array.from({ length: 9 }, (_, index) =>
      item({
        session_id: `ended-${index}`,
        label: `Build ${index}`,
        status: "exited",
        exit_code: index === 3 ? 1 : 0,
      }),
    );
    const view = render(() => (
      <BackgroundProcessPeek
        {...peekProps({
          commands,
          items: [item(), item({ computer: "p2", label: "Unrelated" }), ...ended],
        })}
      />
    ));

    const trigger = element<HTMLButtonElement>(view.container, ".process-peek");
    expect(trigger.getAttribute("aria-haspopup")).toBe("dialog");
    expect(trigger.getAttribute("aria-expanded")).toBe("false");
    expect(element(view.container, ".process-peek__label").textContent).toBe(
      "Background processes",
    );
    expect(element(view.container, ".process-peek__edge").textContent).toBe("1 running");
    // The rows stay behind the card: no inline list or terminal preview.
    expect(view.container.querySelector(".process-row")).toBeNull();
    expect(view.container.querySelector(".process-expand")).toBeNull();

    const { dialog } = await openPeek(view);
    expect(dialog.querySelector(".dialog__title")?.textContent).toBe("Background processes");
    expect(trigger.getAttribute("aria-expanded")).toBe("true");
    // The keyboard lands on the card's Close, and Close returns it to the row.
    const close = element<HTMLButtonElement>(dialog, ".dialog__close");
    await waitFor(() => expect(document.activeElement).toBe(close));

    expect(element(dialog, ".process-peek__machine-name").textContent).toContain("pluto");
    expect(element(dialog, ".process-peek__machine-fact").textContent).toBe("Online");
    expect(dialog.querySelector(".process-peek__dot--online")).not.toBeNull();
    const rows = dialog.querySelectorAll(".process-peek-row");
    expect(rows).toHaveLength(1);
    expect(rows[0]?.querySelector(".process-peek__title")?.textContent).toBe("Dev server");
    expect(rows[0]?.querySelector(".process-peek__time")?.textContent).toContain("5m 0s");
    expect(rows[0]?.querySelector(".spinner")).not.toBeNull();
    expect(rows[0]?.querySelector(".process-peek__child")).toBeNull();

    // The ended history folds under the count of the rows it will show.
    const fold = element<HTMLButtonElement>(dialog, ".process-peek__fold");
    expect(fold.getAttribute("aria-expanded")).toBe("false");
    expect(fold.textContent).toBe("Recently ended");
    fireEvent.click(fold);
    await waitFor(() => expect(dialog.querySelectorAll(".process-peek-row")).toHaveLength(9));
    const failed = element(dialog, "[data-session='ended-3']");
    expect(failed.querySelector(".process-peek__time")?.textContent).toBe("Exit code 1");
    expect(failed.querySelector(".process-peek__mark--danger")).not.toBeNull();
    expect(failed.querySelector(".process-actions")).toBeNull();
    expect(dialog.querySelector("[data-session='ended-8']")).toBeNull();

    // Both languages name the same summary and fold.
    flush(() => setLocale("zh-CN"));
    expect(element(view.container, ".process-peek__edge").textContent).toBe("1 个运行中");
    expect(element(dialog, ".process-peek__fold").textContent).toBe("最近结束");

    fireEvent.click(close);
    await waitFor(() => expect(document.querySelector(".process-peek__dialog")).toBeNull());
    await waitFor(() => expect(document.activeElement).toBe(trigger));
    expect(trigger.getAttribute("aria-expanded")).toBe("false");
    const { dialog: reopened } = await openPeek(view);
    expect(element(reopened, ".process-peek__fold").getAttribute("aria-expanded")).toBe("false");
    expect(commands.command).not.toHaveBeenCalled();
  });

  it("opens onto the ended rows when nothing runs", async () => {
    const view = render(() => (
      <BackgroundProcessPeek
        {...peekProps({
          items: [item({ status: "exited" })],
          stateLabel: "Offline",
          online: false,
        })}
      />
    ));
    expect(element(view.container, ".process-peek__edge").textContent).toBe("Recently ended");
    const { dialog } = await openPeek(view);
    expect(dialog.querySelector(".process-peek__dot--online")).toBeNull();
    expect(element(dialog, ".process-peek__machine-fact").textContent).toBe("Offline");
    expect(
      element<HTMLButtonElement>(dialog, ".process-peek__fold").getAttribute("aria-expanded"),
    ).toBe("true");
    const row = element(dialog, "[data-session='session-1']");
    expect(row.querySelector(".process-peek__time")?.textContent).toBe("Exited");
    expect(row.querySelector(".spinner")).toBeNull();
  });

  it("opens a row on demand and stops it through the shared two-step confirmation", async () => {
    const onChanged = vi.fn();
    const commands = commandOf((name, args) => {
      if (name === "background_process_stop") {
        return { session_id: args?.session_id, stopped: true };
      }
      throw new Error(`unexpected command ${name}`);
    });
    const view = render(() => (
      <BackgroundProcessPeek
        {...peekProps({
          commands,
          onChanged,
          items: [
            item(),
            item({ session_id: "session-2", label: "Build", command: "dsh --session-id sess-2" }),
          ],
        })}
      />
    ));
    const { dialog } = await openPeek(view);
    const first = element<HTMLButtonElement>(
      dialog,
      "[data-session='session-1'] .process-peek__cell",
    );
    expect(first.getAttribute("aria-expanded")).toBe("false");
    fireEvent.click(first);
    const child = await waitFor(() =>
      element<HTMLElement>(dialog, "[data-session='session-1'] .process-peek__child"),
    );
    expect(first.getAttribute("aria-expanded")).toBe("true");
    expect(first.getAttribute("aria-controls")).toBe(child.id);
    expect(child.querySelector(".process-cwd")?.textContent).toBe("…/neha/ui");
    expect(child.querySelector(".process-cwd-row .process-copy")).not.toBeNull();
    expect(child.querySelector(".process-ref-row")).toBeNull();

    // One row is open at a time: opening another closes this one.
    fireEvent.click(
      element<HTMLButtonElement>(dialog, "[data-session='session-2'] .process-peek__cell"),
    );
    await waitFor(() =>
      expect(dialog.querySelector("[data-session='session-1'] .process-peek__child")).toBeNull(),
    );
    const second = element(dialog, "[data-session='session-2'] .process-peek__child");
    expect(second.querySelector(".process-peek__fact-label")?.textContent).toBe("Tool");
    expect(second.querySelector(".badge")?.textContent).toBe("dsh");
    expect(second.querySelector(".process-ref")?.textContent).toBe("Session sess-2");

    // Stop stays behind the disclosure and arms before it acts.
    expect(commands.command).not.toHaveBeenCalled();
    fireEvent.click(element<HTMLButtonElement>(second, ".process-stop"));
    const confirm = await waitFor(() =>
      element<HTMLButtonElement>(second, ".process-confirm-stop"),
    );
    fireEvent.click(confirm);
    await waitFor(() =>
      expect(commands.command).toHaveBeenCalledWith("background_process_stop", {
        computer: "p1",
        session_id: "session-2",
      }),
    );
    expect(onChanged).toHaveBeenCalled();
    expect(commands.command).not.toHaveBeenCalledWith(
      "background_process_inspect",
      expect.anything(),
    );
  });

  it("shows another User's process as its resource line only", async () => {
    const view = render(() => (
      <BackgroundProcessPeek
        {...peekProps({
          items: [
            item({
              label: "Secret",
              command: "dsh --session-id s",
              cwd: "/secret",
              can_inspect: false,
            }),
            item({ session_id: "no-stop", can_stop: false }),
            item({ session_id: "bare", can_inspect: false, can_stop: false }),
          ],
        })}
      />
    ));
    const { dialog } = await openPeek(view);
    const other = element<HTMLElement>(dialog, "[data-session='session-1']");
    expect(within(other).getByText("Another user's process")).toBeTruthy();
    expect(within(other).getByRole("button", { name: "Stop Another user's process" })).toBeTruthy();
    expect(within(other).queryByText(/5m/)).toBeNull();
    expect(within(other).queryByText("Coding chat")).toBeNull();
    expect(within(other).queryByText("Tool")).toBeNull();
    expect(within(other).queryByRole("button", { name: "Another user's process" })).toBeNull();
    fireEvent.click(within(other).getByText("Another user's process"));
    expect(within(other).queryByText("Coding chat")).toBeNull();

    fireEvent.click(
      element<HTMLButtonElement>(dialog, "[data-session='no-stop'] .process-peek__cell"),
    );
    const denied = await waitFor(() =>
      element<HTMLElement>(dialog, "[data-session='no-stop'] .process-peek__child"),
    );
    expect(denied.querySelector(".process-actions")).toBeNull();

    // Nothing to show or do: a plain line with no disclosure to open.
    const bare = element(dialog, "[data-session='bare']");
    expect(bare.querySelector(".process-peek__cell--static")).not.toBeNull();
    expect(bare.querySelector("button")).toBeNull();
    expect(bare.querySelector(".process-peek__chev")).toBeNull();
    expect(bare.querySelector(".process-peek__title")?.textContent).toBe("Another user's process");
  });

  it("undoes an armed Stop on the first Escape and closes on the next", async () => {
    const commands = quietCommands();
    const view = render(() => (
      <BackgroundProcessPeek {...peekProps({ commands, items: [item()] })} />
    ));
    const { trigger, dialog } = await openPeek(view);
    await armStop(dialog, "session-1");

    // The first Escape belongs to the confirmation: the card stays open and
    // the keyboard returns to the Stop control it replaced.
    expect(closeShortcutLayer()).toBe(true);
    await waitFor(() => expect(dialog.querySelector(".process-cancel")).toBeNull());
    expect(dialog.querySelector(".process-stop")).not.toBeNull();
    await waitFor(() => expect(document.activeElement).toBe(element(dialog, ".process-stop")));
    expect(document.querySelector(".process-peek__dialog")).toBe(dialog);
    expect(commands.command).not.toHaveBeenCalled();

    // The second Escape closes the card and gives focus back to its row.
    expect(closeShortcutLayer()).toBe(true);
    await waitFor(() => expect(document.querySelector(".process-peek__dialog")).toBeNull());
    await waitFor(() => expect(document.activeElement).toBe(trigger));
  });

  it("keeps the card under a stop in flight", async () => {
    let release: (() => void) | undefined;
    const commands = commandOf((name) => {
      if (name === "background_process_stop") {
        return new Promise((resolve) => {
          release = () => resolve({ session_id: "session-1", stopped: true });
        });
      }
      throw new Error(`unexpected command ${name}`);
    });
    const view = render(() => (
      <BackgroundProcessPeek {...peekProps({ commands, items: [item()] })} />
    ));
    const { dialog } = await openPeek(view);
    await armStop(dialog, "session-1");
    fireEvent.click(element<HTMLButtonElement>(dialog, ".process-confirm-stop"));
    await waitFor(() =>
      expect(commands.command).toHaveBeenCalledWith("background_process_stop", expect.anything()),
    );

    // Escape moves nothing under the stop: not the card and not the confirmation.
    expect(closeShortcutLayer()).toBe(true);
    expect(document.querySelector(".process-peek__dialog")).toBe(dialog);
    await waitFor(() =>
      expect(element<HTMLButtonElement>(dialog, ".process-confirm-stop").disabled).toBe(true),
    );

    release?.();
    await waitFor(() => expect(dialog.querySelector(".process-stop")).not.toBeNull());
  });

  it("closes over the old machine and its confirmation when the Computer changes", async () => {
    const commands = quietCommands();
    const [computer, setComputer] = createSignal("p1");
    const [items, setItems] = createSignal<Item[]>([item()]);
    const view = render(() => (
      <BackgroundProcessPeek
        items={items()}
        commands={commands}
        onChanged={vi.fn()}
        computer={computer()}
        computerName={computer() === "p1" ? "pluto" : "mars"}
        stateLabel="Online"
        online
      />
    ));
    const { dialog } = await openPeek(view);
    await armStop(dialog, "session-1");

    // The Bot moves to another machine: the card closes rather than showing
    // the new machine's processes under the old machine's confirmation, and
    // the next opening starts from the overview.
    setItems([item({ computer: "p2", session_id: "other", label: "Other machine" })]);
    setComputer("p2");
    await waitFor(() => expect(document.querySelector(".process-peek__dialog")).toBeNull());
    const { dialog: reopened } = await openPeek(view);
    expect(element(reopened, ".process-peek__machine-name").textContent).toContain("mars");
    expect(reopened.querySelector(".process-cancel")).toBeNull();
    expect(reopened.querySelector(".process-peek__child")).toBeNull();
    expect(reopened.querySelector("[data-session='session-1']")).toBeNull();

    // A machine with nothing left to list takes the summary with it.
    setItems([]);
    await waitFor(() => expect(view.container.querySelector(".process-peek")).toBeNull());
    await waitFor(() => expect(document.querySelector(".process-peek__dialog")).toBeNull());
  });

  it("keeps an open row and its armed Stop across an unrelated refresh", async () => {
    let sessions = [item()];
    const command = vi.fn(async (name: string) => {
      if (name === "background_process_list") return { sessions };
      throw new Error(`unexpected command ${name}`);
    });
    const commands = { command } as unknown as Commands;
    const view = render(() => {
      const list = createProcessList(commands, () => ({ computer: "p1" }));
      return (
        <>
          <button type="button" class="list-refresh" onClick={list.refresh}>
            refresh
          </button>
          <BackgroundProcessPeek
            items={list.items()}
            commands={commands}
            onChanged={list.refresh}
            computer="p1"
            computerName="pluto"
            stateLabel="Online"
            online
          />
        </>
      );
    });
    await waitFor(() => expect(view.container.querySelector(".process-peek")).not.toBeNull());
    const { dialog } = await openPeek(view);
    const cancel = await armStop(dialog, "session-1");

    // Another process starting on this Computer is not this session: the
    // open row, its confirmation, and its focus all stay.
    sessions = [item({ session_id: "session-0", label: "Watch" }), item()];
    fireEvent.click(element<HTMLButtonElement>(view.container, ".list-refresh"));
    await waitFor(() => expect(dialog.querySelectorAll(".process-peek-row")).toHaveLength(2));
    expect(document.contains(cancel)).toBe(true);
    expect(document.activeElement).toBe(cancel);
    expect(dialog.querySelector(".process-confirm-stop")).not.toBeNull();
    expect(command).not.toHaveBeenCalledWith("background_process_inspect", expect.anything());
  });
});

describe("BackgroundProcessPeek conversation entry", () => {
  it("offers the conversation on a running and an ended coding agent row", async () => {
    const commands = quietCommands();
    const view = render(() => (
      <BackgroundProcessPeek
        {...peekProps({
          commands,
          items: [
            item({
              session_id: "agent-running",
              label: "Fix preview",
              command: "dsh --profile headless",
            }),
            item({
              session_id: "agent-ended",
              label: "Fix preview",
              command: "node run-agent.mjs",
              agent_tool: "claude",
              status: "exited",
              exit_code: 0,
              can_stop: false,
            }),
            item({ session_id: "dev-server", label: "Dev server", command: "bun dev --port 4000" }),
            item({
              session_id: "redacted",
              label: "Another user's process",
              command: "claude --resume secret",
              can_inspect: false,
            }),
          ],
        })}
      />
    ));
    const { dialog } = await openPeek(view);
    const runningChild = await openRow(dialog, "agent-running");
    const entry = element<HTMLButtonElement>(runningChild, ".process-actions .coding-conv-entry");
    expect(entry.textContent).toBe("Coding chat");

    // The ended row folds under its count while a process still runs.
    fireEvent.click(element<HTMLButtonElement>(dialog, ".process-peek__fold"));
    const endedChild = await openRow(dialog, "agent-ended");
    expect(element<HTMLButtonElement>(endedChild, ".coding-conv-entry").textContent).toBe(
      "Coding chat",
    );

    // A plain process has no conversation to open, and a row the reader may
    // not inspect is a static resource line with no disclosure at all.
    const plainChild = await openRow(dialog, "dev-server");
    expect(plainChild.querySelector(".coding-conv-entry")).toBeNull();
    const redacted = element<HTMLElement>(dialog, "[data-session='redacted']");
    expect(within(redacted).queryByText("Coding chat")).toBeNull();
    expect(within(redacted).queryByRole("button", { name: "Another user's process" })).toBeNull();
    // Offering the entry is a reader's action, never a background read.
    expect(commands.command).not.toHaveBeenCalled();
  });

  it("opens the conversation over the card and steps back to its row", async () => {
    const commands = conversationCommands();
    const view = render(() => (
      <BackgroundProcessPeek
        {...peekProps({
          commands,
          items: [
            item({
              session_id: "agent-1",
              label: "Fix preview",
              command: "dsh --profile headless",
            }),
          ],
        })}
      />
    ));
    const { dialog } = await openPeek(view);
    const { entry, conversation } = await openConversationFrom(dialog, "agent-1");

    expect(commands.command).toHaveBeenCalledWith("background_process_inspect", {
      computer: "p1",
      session_id: "agent-1",
      view: "conversation",
    });
    // The card stays under the conversation it opened.
    expect(document.querySelector(".process-peek__dialog")).toBe(dialog);

    fireEvent.click(element<HTMLButtonElement>(conversation, ".coding-conv__back"));
    await waitFor(() => expect(document.querySelector(".coding-conv")).toBeNull());
    expect(document.querySelector(".process-peek__dialog")).toBe(dialog);
    expect(dialog.querySelector("[data-session='agent-1'] .process-peek__child")).not.toBeNull();
    // The keyboard returns to the button that asked for the conversation.
    await waitFor(() => expect(document.activeElement).toBe(entry));
  });

  it("closes the card under the conversation from its Close", async () => {
    const commands = conversationCommands();
    const view = render(() => (
      <BackgroundProcessPeek
        {...peekProps({
          commands,
          items: [
            item({
              session_id: "agent-1",
              label: "Fix preview",
              command: "dsh --profile headless",
            }),
          ],
        })}
      />
    ));
    const { dialog } = await openPeek(view);
    const { conversation } = await openConversationFrom(dialog, "agent-1");

    fireEvent.click(element<HTMLButtonElement>(conversation, ".dialog__close"));
    await waitFor(() => expect(document.querySelector(".coding-conv")).toBeNull());
    await waitFor(() => expect(document.querySelector(".process-peek__dialog")).toBeNull());
  });

  it("gives Escape to the conversation before the card", async () => {
    const commands = conversationCommands();
    const view = render(() => (
      <BackgroundProcessPeek
        {...peekProps({
          commands,
          items: [
            item({
              session_id: "agent-1",
              label: "Fix preview",
              command: "dsh --profile headless",
            }),
          ],
        })}
      />
    ));
    const { dialog } = await openPeek(view);
    await openConversationFrom(dialog, "agent-1");

    // The first Escape gives up the conversation; the card keeps its step.
    closeShortcutLayer();
    await waitFor(() => expect(document.querySelector(".coding-conv")).toBeNull());
    expect(document.querySelector(".process-peek__dialog")).toBe(dialog);

    // The next one closes the card.
    closeShortcutLayer();
    await waitFor(() => expect(document.querySelector(".process-peek__dialog")).toBeNull());
  });

  it("does not bring a conversation back after the list empties under it", async () => {
    const commands = conversationCommands();
    const agent = item({
      session_id: "agent-1",
      label: "Fix preview",
      command: "dsh --profile headless",
    });
    const [items, setItems] = createSignal<Item[]>([agent]);
    // Explicit props, not a spread object: a spread re-creates the props on
    // every parent run and would reset the card through the Computer effect
    // instead of exercising the reopen path this case is about.
    const view = render(() => (
      <BackgroundProcessPeek
        items={items()}
        commands={commands}
        onChanged={() => {}}
        computer="p1"
        computerName="pluto"
        stateLabel="Online"
        online
      />
    ));
    const { dialog } = await openPeek(view);
    await openConversationFrom(dialog, "agent-1");

    // The list empties under the open conversation, which closes the card.
    setItems([]);
    await waitFor(() => expect(document.querySelector(".process-peek__dialog")).toBeNull());
    expect(document.querySelector(".coding-conv")).toBeNull();

    // The conversation was closed with the card. A card opened again starts
    // from its own overview, never the conversation it was closed under.
    setItems([agent]);
    await waitFor(() => expect(view.container.querySelector(".process-peek")).toBeTruthy());
    expect(document.querySelector(".coding-conv")).toBeNull();
    await openPeek(view);
    expect(document.querySelector(".coding-conv")).toBeNull();
  });
});

describe("BackgroundProcessPeek on a phone", () => {
  useView();

  it("gives the card one history step and lets Back undo the Stop first", async () => {
    mobile();
    const commands = quietCommands();
    const view = render(() => (
      <BackgroundProcessPeek {...peekProps({ commands, items: [item()] })} />
    ));
    const { dialog } = await openPeek(view);
    expect(history.state).toMatchObject({ nehaDialog: true, nehaProcessPeek: true });
    await armStop(dialog, "session-1");

    // The first Back belongs to the confirmation: the card keeps its step.
    history.back();
    await waitFor(() => expect(dialog.querySelector(".process-cancel")).toBeNull());
    expect(document.querySelector(".process-peek__dialog")).toBe(dialog);
    await waitFor(() => expect(history.state).toMatchObject({ nehaProcessPeek: true }));

    history.back();
    await waitFor(() => expect(document.querySelector(".process-peek__dialog")).toBeNull());
  });

  it("gives the conversation the first Back and the card the second", async () => {
    mobile();
    const commands = conversationCommands();
    const view = render(() => (
      <BackgroundProcessPeek
        {...peekProps({
          commands,
          items: [
            item({
              session_id: "agent-1",
              label: "Fix preview",
              command: "dsh --profile headless",
            }),
          ],
        })}
      />
    ));
    const { dialog } = await openPeek(view);
    await openConversationFrom(dialog, "agent-1");

    // The conversation is a step inside the card: the first Back returns to
    // the list and puts the card's own step back.
    history.back();
    await waitFor(() => expect(document.querySelector(".coding-conv")).toBeNull());
    expect(document.querySelector(".process-peek__dialog")).toBe(dialog);
    await waitFor(() => expect(history.state).toMatchObject({ nehaProcessPeek: true }));

    history.back();
    await waitFor(() => expect(document.querySelector(".process-peek__dialog")).toBeNull());
  });
});
