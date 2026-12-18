import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { CommandResultMap, Commands } from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import { createProcessList, type ProcessListFilter } from "@/shared/lib/processes";
import {
  BackgroundProcessesPill,
  BackgroundProcessPill,
  BackgroundProcessSection,
} from "./BackgroundProcesses";

type Item = CommandResultMap["process_session_list"]["sessions"][number];
type Snapshot = CommandResultMap["process_session_inspect"];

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

function snapshot(overrides: Partial<Snapshot> = {}): Snapshot {
  return {
    session_id: "session-1",
    computer: "p1",
    bot: "b1",
    status: "running",
    pty: true,
    can_stop: true,
    label: "Dev server",
    command: "bun dev --port 4000",
    cwd: "/workspace/neha/ui",
    started_at: new Date().toISOString(),
    screen: {
      columns: 80,
      rows: 24,
      cursor_row: 1,
      cursor_col: 0,
      content: "$ bun dev\nready on :4000",
    },
    ...overrides,
  };
}

function commandOf(answer: (name: string, args?: Record<string, unknown>) => unknown) {
  return {
    command: vi.fn(async (name: string, args?: Record<string, unknown>) => answer(name, args)),
  } as unknown as Commands;
}

function element<T extends Element>(root: ParentNode, selector: string): T {
  const found = root.querySelector<T>(selector);
  if (!found) throw new Error(`no ${selector} in the view`);
  return found;
}

const clipboardDescriptor = Object.getOwnPropertyDescriptor(navigator, "clipboard");

function setClipboard(writeText: ReturnType<typeof vi.fn>) {
  Object.defineProperty(navigator, "clipboard", {
    configurable: true,
    value: { writeText },
  });
}

function inspectCalls(command: ReturnType<typeof vi.fn>) {
  return command.mock.calls.filter(([name]) => name === "process_session_inspect").length;
}

function inspectCallsFor(command: ReturnType<typeof vi.fn>, sessionId: string) {
  return command.mock.calls.filter(
    ([name, args]) =>
      name === "process_session_inspect" &&
      (args as { session_id?: string } | undefined)?.session_id === sessionId,
  ).length;
}

// The Activity panel owns no read: the Chat panel hands it one. This harness
// gives a test the same read the page owns, so a refresh and a live wake run
// through the real list rather than a prop the test rewrites by hand.
function ActivityHarness(props: { commands: Commands; filter: () => ProcessListFilter | null }) {
  const list = createProcessList(props.commands, props.filter);
  return (
    <>
      <button type="button" class="list-refresh" onClick={list.refresh}>
        refresh
      </button>
      <BackgroundProcessSection
        items={list.items()}
        commands={props.commands}
        onChanged={list.refresh}
      />
    </>
  );
}

afterEach(() => {
  cleanup();
  flush(() => setLocale("en-US"));
  if (clipboardDescriptor) Object.defineProperty(navigator, "clipboard", clipboardDescriptor);
  else Reflect.deleteProperty(navigator, "clipboard");
});

describe("BackgroundProcessSection", () => {
  it("hides the section when the Computer reports no process", () => {
    const commands = commandOf(() => {
      throw new Error("unexpected command");
    });
    const view = render(() => (
      <BackgroundProcessSection items={[]} commands={commands} onChanged={vi.fn()} />
    ));
    expect(view.container.querySelector(".computer__processes")).toBeNull();
  });

  it("lists running and ended processes with their state, directory, and terminal mark", () => {
    const commands = commandOf(() => {
      throw new Error("unexpected command");
    });
    const view = render(() => (
      <BackgroundProcessSection
        items={[
          item(),
          item({
            session_id: "session-2",
            label: undefined,
            command: "npm test",
            status: "exited",
            exit_code: 3,
            cwd: "/workspace/neha/api",
            pty: false,
          }),
        ]}
        commands={commands}
        onChanged={vi.fn()}
      />
    ));
    const rows = view.container.querySelectorAll<HTMLElement>(".process-row");
    expect(rows).toHaveLength(2);
    expect(rows[0]?.querySelector(".process-name")?.textContent).toBe("Dev server");
    expect(rows[0]?.querySelector(".process-meta")?.textContent).toContain("Running");
    expect(rows[0]?.querySelector(".process-meta")?.textContent).toContain("5m 0s");
    expect(rows[0]?.querySelector(".process-cwd")?.textContent).toBe("…/neha/ui");
    expect(rows[0]?.querySelector(".process-icon")).not.toBeNull();
    // The ended row is named by its command and reports its exit code.
    expect(rows[1]?.querySelector(".process-name")?.textContent).toBe("npm test");
    expect(rows[1]?.querySelector(".process-meta")?.textContent).toContain("Exited");
    expect(rows[1]?.querySelector(".process-meta")?.textContent).toContain("Exit code 3");
    expect(rows[1]?.querySelector(".process-icon")).toBeNull();
  });

  it("shows another User's redacted row without a terminal or directory", () => {
    const commands = commandOf(() => {
      throw new Error("unexpected command");
    });
    const view = render(() => (
      <BackgroundProcessSection
        items={[
          item({
            label: undefined,
            command: undefined,
            cwd: undefined,
            pty: undefined,
            can_inspect: false,
          }),
        ]}
        commands={commands}
        onChanged={vi.fn()}
      />
    ));
    const row = view.container.querySelector<HTMLElement>(".process-row");
    expect(row?.querySelector(".process-name")?.textContent).toBe("Another user's process");
    expect(row?.querySelector(".process-cwd")).toBeNull();
    expect(row?.querySelector(".process-expand")).toBeNull();
    // The Computer's owner may still stop it, which is the whole resource line.
    expect(row?.querySelector(".process-stop")).not.toBeNull();
  });

  it("leaves out an empty action row for an ended process it may not inspect", () => {
    const commands = commandOf(() => {
      throw new Error("unexpected command");
    });
    const view = render(() => (
      <BackgroundProcessSection
        items={[
          item({
            label: undefined,
            command: undefined,
            cwd: undefined,
            pty: undefined,
            status: "exited",
            exit_code: 0,
            can_inspect: false,
            can_stop: true,
          }),
        ]}
        commands={commands}
        onChanged={vi.fn()}
      />
    ));
    const row = element<HTMLElement>(view.container, ".process-row");
    expect(row.querySelector(".process-actions")).toBeNull();
  });

  it("reads the terminal on demand and stops a process after confirmation", async () => {
    const onChanged = vi.fn();
    const commands = commandOf((name, args) => {
      if (name === "process_session_inspect") return snapshot(args as Partial<Snapshot>);
      if (name === "process_session_stop") {
        return { session_id: args?.session_id, stopped: true };
      }
      throw new Error(`unexpected command ${name}`);
    });
    const view = render(() => (
      <BackgroundProcessSection items={[item()]} commands={commands} onChanged={onChanged} />
    ));

    fireEvent.click(element<HTMLButtonElement>(view.container, ".process-expand"));
    await waitFor(() =>
      expect(commands.command).toHaveBeenCalledWith("process_session_inspect", {
        computer: "p1",
        session_id: "session-1",
        view: "screen",
      }),
    );
    await waitFor(() =>
      expect(view.container.querySelector(".process-screen")?.textContent).toContain(
        "ready on :4000",
      ),
    );

    // The panel arms Stop first: the list stays open beside the process.
    fireEvent.click(element<HTMLButtonElement>(view.container, ".process-stop"));
    expect(commands.command).not.toHaveBeenCalledWith("process_session_stop", expect.anything());
    const confirm = await waitFor(() => {
      const found = view.container.querySelector<HTMLButtonElement>(".process-confirm-stop");
      if (!found) throw new Error("the stop control did not arm");
      return found;
    });
    fireEvent.click(confirm);
    await waitFor(() =>
      expect(commands.command).toHaveBeenCalledWith("process_session_stop", {
        computer: "p1",
        session_id: "session-1",
      }),
    );
    expect(onChanged).toHaveBeenCalled();
  });
});

describe("BackgroundProcessSection pipe sessions", () => {
  it("reads the retained stream when the process has no terminal", async () => {
    const commands = commandOf((name) => {
      if (name === "process_session_inspect") {
        return snapshot({
          pty: false,
          screen: undefined,
          stream: {
            text: "line one\nline two",
            stdout_cursor: 0,
            next_stdout_cursor: 17,
            lost_bytes: 0,
            at_end: true,
          },
        });
      }
      throw new Error(`unexpected ${name}`);
    });
    const view = render(() => (
      <BackgroundProcessSection
        items={[item({ pty: false })]}
        commands={commands}
        onChanged={vi.fn()}
      />
    ));
    fireEvent.click(
      [...view.container.querySelectorAll("button")].find(
        (button) => button.textContent === "Show output",
      )!,
    );
    await waitFor(() => {
      expect(element<HTMLElement>(view.container, ".process-screen").textContent).toBe(
        "line one\nline two",
      );
    });
    expect(commands.command).toHaveBeenCalledWith(
      "process_session_inspect",
      expect.objectContaining({ view: "stream", session_id: "session-1" }),
    );
  });
});

describe("BackgroundProcessSection refreshes", () => {
  function listCalls(command: ReturnType<typeof vi.fn>) {
    return command.mock.calls.filter(([name]) => name === "process_session_list").length;
  }

  it("keeps an expanded terminal and its snapshot across a refresh", async () => {
    let sessions = [item()];
    const command = vi.fn(async (name: string) => {
      if (name === "process_session_list") return { sessions };
      if (name === "process_session_inspect") return snapshot();
      throw new Error(`unexpected command ${name}`);
    });
    const commands = { command } as unknown as Commands;
    const view = render(() => (
      <ActivityHarness commands={commands} filter={() => ({ computer: "p1" })} />
    ));

    await waitFor(() => expect(view.container.querySelector(".process-expand")).not.toBeNull());
    fireEvent.click(element<HTMLButtonElement>(view.container, ".process-expand"));
    await waitFor(() =>
      expect(view.container.querySelector(".process-screen")?.textContent).toContain(
        "ready on :4000",
      ),
    );

    // The refreshed answer carries the same session as a new object: a list
    // that rebuilt its rows would fold the terminal and lose its snapshot.
    sessions = [item({ label: "Dev server (renamed)" })];
    fireEvent.click(element<HTMLButtonElement>(view.container, ".list-refresh"));
    await waitFor(() =>
      expect(view.container.querySelector(".process-name")?.textContent).toBe(
        "Dev server (renamed)",
      ),
    );

    expect(view.container.querySelector(".process-screen")?.textContent).toContain(
      "ready on :4000",
    );
    expect(
      view.container
        .querySelector<HTMLButtonElement>(".process-expand")
        ?.getAttribute("aria-expanded"),
    ).toBe("true");
    expect(view.container.querySelector(".process-expand")?.textContent).toBe("Hide terminal");
    // The status did not change, so the open terminal was not read again.
    expect(command.mock.calls.filter(([name]) => name === "process_session_inspect")).toHaveLength(
      1,
    );
  });

  it("keeps an armed Stop and its focus across a refresh", async () => {
    let sessions = [item()];
    const command = vi.fn(async (name: string) => {
      if (name === "process_session_list") return { sessions };
      throw new Error(`unexpected command ${name}`);
    });
    const commands = { command } as unknown as Commands;
    const view = render(() => (
      <ActivityHarness commands={commands} filter={() => ({ computer: "p1" })} />
    ));

    fireEvent.click(
      await waitFor(() => element<HTMLButtonElement>(view.container, ".process-stop")),
    );
    const cancel = await waitFor(() =>
      element<HTMLButtonElement>(view.container, ".process-cancel"),
    );
    cancel.focus();
    expect(document.activeElement).toBe(cancel);

    sessions = [item()];
    fireEvent.click(element<HTMLButtonElement>(view.container, ".list-refresh"));
    await waitFor(() => expect(listCalls(command)).toBe(2));

    // The same confirmation control is still in the document, focused, and the
    // row is still armed: a remount would drop both.
    expect(document.contains(cancel)).toBe(true);
    expect(document.activeElement).toBe(cancel);
    expect(view.container.querySelector(".process-confirm-stop")).not.toBeNull();
  });

  it("follows a live exit without folding the open terminal", async () => {
    let status: "running" | "exited" = "running";
    let sessions = [item()];
    const command = vi.fn(async (name: string) => {
      if (name === "process_session_list") return { sessions };
      if (name === "process_session_inspect") {
        return status === "running"
          ? snapshot()
          : snapshot({
              status: "exited",
              screen: {
                columns: 80,
                rows: 24,
                cursor_row: 2,
                cursor_col: 0,
                content: "$ bun dev\nready on :4000\nbye",
              },
            });
      }
      throw new Error(`unexpected command ${name}`);
    });
    const commands = { command } as unknown as Commands;
    const view = render(() => (
      <ActivityHarness commands={commands} filter={() => ({ computer: "p1" })} />
    ));

    await waitFor(() => expect(view.container.querySelector(".process-expand")).not.toBeNull());
    fireEvent.click(element<HTMLButtonElement>(view.container, ".process-expand"));
    await waitFor(() =>
      expect(view.container.querySelector(".process-screen")?.textContent).toContain(
        "ready on :4000",
      ),
    );

    // The process exits while its terminal is open. The transport wake must
    // refresh the list and the row must stay open and pull the final screen.
    vi.useFakeTimers();
    try {
      status = "exited";
      sessions = [item({ status: "exited", exit_code: 0 })];
      commands.onBackgroundProcessesChanged?.("p1");
      await vi.advanceTimersByTimeAsync(200);
      flush();
      expect(
        command.mock.calls.filter(([name]) => name === "process_session_inspect"),
      ).toHaveLength(2);
      expect(view.container.querySelector(".process-screen")?.textContent).toContain("bye");
    } finally {
      vi.useRealTimers();
    }
    expect(
      view.container
        .querySelector<HTMLButtonElement>(".process-expand")
        ?.getAttribute("aria-expanded"),
    ).toBe("true");
    expect(view.container.querySelector(".process-stop")).toBeNull();
  });

  it("coalesces a batch of wakes and ignores another Computer's", async () => {
    const command = vi.fn(async (name: string) => {
      if (name === "process_session_list") return { sessions: [item()] };
      throw new Error(`unexpected command ${name}`);
    });
    const commands = { command } as unknown as Commands;
    render(() => <ActivityHarness commands={commands} filter={() => ({ computer: "p1" })} />);
    await waitFor(() => expect(listCalls(command)).toBe(1));

    // A Computer this surface is not watching cannot make it read.
    vi.useFakeTimers();
    try {
      commands.onBackgroundProcessesChanged?.("p2");
      await vi.advanceTimersByTimeAsync(150);
      expect(listCalls(command)).toBe(1);

      // Three wakes of one batch cost one read, the reconnect wake included.
      commands.onBackgroundProcessesChanged?.("p1");
      commands.onBackgroundProcessesChanged?.("p1");
      commands.onBackgroundProcessesChanged?.("");
      await vi.advanceTimersByTimeAsync(200);
      expect(listCalls(command)).toBe(2);
      await vi.advanceTimersByTimeAsync(150);
      expect(listCalls(command)).toBe(2);
    } finally {
      vi.useRealTimers();
    }
  });
});

describe("BackgroundProcessesPill", () => {
  it("asks nothing when the Space predates the process commands", async () => {
    vi.useFakeTimers();
    try {
      const command = vi.fn(async () => {
        throw new Error("unexpected command");
      });
      const commands = {
        command,
        supportsBackgroundProcesses: () => false,
      } as unknown as Commands;
      const view = render(() => <BackgroundProcessesPill commands={commands} chat="h1" />);
      await vi.advanceTimersByTimeAsync(150);
      expect(command).not.toHaveBeenCalled();
      expect(view.container.querySelector(".chat__processes")).toBeNull();
    } finally {
      vi.useRealTimers();
    }
  });
});

describe("BackgroundProcessPill", () => {
  it("counts the running processes and stops one in the quick list", async () => {
    const onChanged = vi.fn();
    const commands = commandOf((name, args) => {
      if (name === "process_session_stop") {
        return { session_id: args?.session_id, stopped: true };
      }
      throw new Error(`unexpected command ${name}`);
    });
    const view = render(() => (
      <BackgroundProcessPill
        items={[item(), item({ session_id: "session-2", label: "Build" })]}
        commands={commands}
        onOpen={vi.fn()}
        onChanged={onChanged}
      />
    ));
    const trigger = element<HTMLButtonElement>(view.container, ".chat__processes");
    expect(trigger.getAttribute("aria-label")).toBe("2 background processes");
    expect(trigger.querySelector(".chat__processes-count")?.textContent).toBe("2");

    fireEvent.click(trigger);
    const panel = await waitFor(() => element<HTMLElement>(document, ".chat__processes-panel"));
    expect(panel.querySelectorAll(".process-row")).toHaveLength(2);
    expect(panel.textContent).toContain("Dev server");

    // The quick list arms Stop first, like every other surface, so a phone
    // press cannot end a long-running process by accident.
    fireEvent.click(element<HTMLButtonElement>(panel, ".process-stop"));
    expect(commands.command).not.toHaveBeenCalledWith("process_session_stop", expect.anything());
    const confirm = await waitFor(() => {
      const found = panel.querySelector<HTMLButtonElement>(".process-confirm-stop");
      if (!found) throw new Error("the stop control did not arm");
      return found;
    });
    fireEvent.click(confirm);
    await waitFor(() =>
      expect(commands.command).toHaveBeenCalledWith("process_session_stop", {
        computer: "p1",
        session_id: "session-1",
      }),
    );
    expect(onChanged).toHaveBeenCalled();
  });

  it("names a single process in the singular", () => {
    const commands = commandOf(() => {
      throw new Error("unexpected command");
    });
    const view = render(() => (
      <BackgroundProcessPill
        items={[item()]}
        commands={commands}
        onOpen={vi.fn()}
        onChanged={vi.fn()}
      />
    ));
    expect(view.container.querySelector(".chat__processes")?.getAttribute("aria-label")).toBe(
      "1 background process",
    );
  });

  it("reads a process's output from the quick list", async () => {
    const command = vi.fn(async (name: string) => {
      if (name === "process_session_inspect") return snapshot();
      throw new Error(`unexpected command ${name}`);
    });
    const commands = { command } as unknown as Commands;
    const view = render(() => (
      <BackgroundProcessPill
        items={[item()]}
        commands={commands}
        onOpen={vi.fn()}
        onChanged={vi.fn()}
      />
    ));
    fireEvent.click(element<HTMLButtonElement>(view.container, ".chat__processes"));
    const panel = await waitFor(() => element<HTMLElement>(document, ".chat__processes-panel"));
    fireEvent.click(element<HTMLButtonElement>(panel, ".process-expand"));
    await waitFor(() =>
      expect(command).toHaveBeenCalledWith("process_session_inspect", {
        computer: "p1",
        session_id: "session-1",
        view: "screen",
      }),
    );
    await waitFor(() =>
      expect(panel.querySelector(".process-screen")?.textContent).toContain("ready on :4000"),
    );
  });

  it("offers Stop only to a running process the reader may stop", async () => {
    const commands = commandOf(() => {
      throw new Error("unexpected command");
    });
    const ended = render(() => (
      <BackgroundProcessPill
        items={[item({ status: "exited", exit_code: 0 })]}
        commands={commands}
        onOpen={vi.fn()}
        onChanged={vi.fn()}
      />
    ));
    fireEvent.click(element<HTMLButtonElement>(ended.container, ".chat__processes"));
    let panel = await waitFor(() => element<HTMLElement>(document, ".chat__processes-panel"));
    expect(panel.querySelector(".process-stop")).toBeNull();
    cleanup();

    const denied = render(() => (
      <BackgroundProcessPill
        items={[item({ can_stop: false })]}
        commands={commands}
        onOpen={vi.fn()}
        onChanged={vi.fn()}
      />
    ));
    fireEvent.click(element<HTMLButtonElement>(denied.container, ".chat__processes"));
    panel = await waitFor(() => element<HTMLElement>(document, ".chat__processes-panel"));
    expect(panel.querySelector(".process-stop")).toBeNull();
  });

  it("says Show output for a pipe and reports dropped output", async () => {
    const command = vi.fn(async (name: string) => {
      if (name === "process_session_inspect") {
        return snapshot({
          pty: false,
          screen: undefined,
          stream: {
            text: "line one\nline two",
            stdout_cursor: 0,
            next_stdout_cursor: 17,
            lost_bytes: 4096,
            at_end: false,
          },
        });
      }
      throw new Error(`unexpected command ${name}`);
    });
    const commands = { command } as unknown as Commands;
    const view = render(() => (
      <BackgroundProcessPill
        items={[item({ pty: false })]}
        commands={commands}
        onOpen={vi.fn()}
        onChanged={vi.fn()}
      />
    ));
    fireEvent.click(element<HTMLButtonElement>(view.container, ".chat__processes"));
    const panel = await waitFor(() => element<HTMLElement>(document, ".chat__processes-panel"));
    const expand = element<HTMLButtonElement>(panel, ".process-expand");
    expect(expand.textContent).toBe("Show output");
    fireEvent.click(expand);
    await waitFor(() =>
      expect(panel.querySelector(".process-screen")?.textContent).toBe("line one\nline two"),
    );
    expect(panel.textContent).toContain("Earlier output is no longer retained.");
    expect(element<HTMLButtonElement>(panel, ".process-expand").textContent).toBe("Hide output");
  });

  it("runs the clock only while the quick list is open", async () => {
    vi.useFakeTimers();
    try {
      const commands = commandOf(() => {
        throw new Error("unexpected command");
      });
      const view = render(() => (
        <BackgroundProcessPill
          items={[item({ started_at: new Date().toISOString() })]}
          commands={commands}
          onOpen={vi.fn()}
          onChanged={vi.fn()}
        />
      ));
      flush();
      expect(vi.getTimerCount()).toBe(0);

      fireEvent.click(element<HTMLButtonElement>(view.container, ".chat__processes"));
      flush();
      expect(vi.getTimerCount()).toBeGreaterThan(0);

      fireEvent.click(element<HTMLButtonElement>(view.container, ".chat__processes"));
      flush();
      // Drain the popover placement frame; the 1s clock is no longer armed.
      await vi.advanceTimersByTimeAsync(20);
      expect(vi.getTimerCount()).toBe(0);
      await vi.advanceTimersByTimeAsync(1_000);
      expect(vi.getTimerCount()).toBe(0);
    } finally {
      vi.useRealTimers();
    }
  });

  it("folds the quick-list preview when the popover closes", async () => {
    const commands = commandOf((name) => {
      if (name === "process_session_inspect") return snapshot();
      throw new Error(`unexpected command ${name}`);
    });
    const view = render(() => (
      <BackgroundProcessPill
        items={[item()]}
        commands={commands}
        onOpen={vi.fn()}
        onChanged={vi.fn()}
      />
    ));
    fireEvent.click(element<HTMLButtonElement>(view.container, ".chat__processes"));
    let panel = await waitFor(() => element<HTMLElement>(document, ".chat__processes-panel"));
    fireEvent.click(element<HTMLButtonElement>(panel, ".process-expand"));
    await waitFor(() => expect(panel.querySelector(".process-screen")).not.toBeNull());
    fireEvent.click(element<HTMLButtonElement>(view.container, ".chat__processes"));
    await waitFor(() => expect(document.querySelector(".chat__processes-panel")).toBeNull());

    fireEvent.click(element<HTMLButtonElement>(view.container, ".chat__processes"));
    panel = await waitFor(() => element<HTMLElement>(document, ".chat__processes-panel"));
    expect(element<HTMLButtonElement>(panel, ".process-expand").getAttribute("aria-expanded")).toBe(
      "false",
    );
    expect(panel.querySelector(".process-screen")).toBeNull();
  });
});

describe("coding agent rows and copy actions", () => {
  it("shows the tool badge and copies the directory, session, and output", async () => {
    const writeText = vi.fn(async () => {});
    setClipboard(writeText);
    const commands = commandOf((name) => {
      if (name === "process_session_inspect") {
        return snapshot({
          screen: {
            columns: 80,
            rows: 24,
            cursor_row: 1,
            cursor_col: 0,
            content: "$ dsh\nworking",
          },
        });
      }
      throw new Error(`unexpected command ${name}`);
    });
    const view = render(() => (
      <BackgroundProcessSection
        items={[
          item({
            label: undefined,
            command: "dsh --profile headless --session-id session-abc",
          }),
        ]}
        commands={commands}
        onChanged={vi.fn()}
      />
    ));
    const row = element<HTMLElement>(view.container, "[data-session='session-1']");
    expect(row.querySelector(".process-head .badge")?.textContent).toBe("dsh");
    expect(row.querySelector(".process-ref")?.textContent).toBe("Session session-abc");
    expect(row.querySelector(".process-ref-row .process-copy")?.getAttribute("aria-label")).toBe(
      "Copy session ID",
    );

    fireEvent.click(element<HTMLButtonElement>(row, ".process-cwd-row .process-copy"));
    await waitFor(() => expect(writeText).toHaveBeenCalledWith("/workspace/neha/ui"));
    fireEvent.click(element<HTMLButtonElement>(row, ".process-ref-row .process-copy"));
    await waitFor(() => expect(writeText).toHaveBeenCalledWith("session-abc"));

    fireEvent.click(element<HTMLButtonElement>(row, ".process-expand"));
    await waitFor(() =>
      expect(row.querySelector(".process-screen")?.textContent).toContain("$ dsh"),
    );
    fireEvent.click(element<HTMLButtonElement>(row, ".process-terminal .process-copy"));
    await waitFor(() => expect(writeText).toHaveBeenLastCalledWith("$ dsh\nworking"));
    await waitFor(() =>
      expect(element<HTMLButtonElement>(row, ".process-terminal .process-copy").textContent).toBe(
        "Copied",
      ),
    );
  });

  it("names copied and failed copy actions and shows a failed output copy", async () => {
    const writeText = vi.fn(async () => {});
    setClipboard(writeText);
    const commands = commandOf((name) => {
      if (name === "process_session_inspect") return snapshot();
      throw new Error(`unexpected command ${name}`);
    });
    const view = render(() => (
      <BackgroundProcessSection
        items={[
          item({
            label: undefined,
            command: "dsh --profile headless --session-id session-abc",
          }),
        ]}
        commands={commands}
        onChanged={vi.fn()}
      />
    ));
    const row = element<HTMLElement>(view.container, ".process-row");
    const cwdCopy = element<HTMLButtonElement>(row, ".process-cwd-row .process-copy");
    expect(cwdCopy.getAttribute("aria-label")).toBe("Copy path");
    fireEvent.click(cwdCopy);
    await waitFor(() => expect(cwdCopy.getAttribute("aria-label")).toBe("Copied"));
    expect(cwdCopy.getAttribute("title")).toBe("Copied");
    expect(cwdCopy.getAttribute("data-state")).toBe("copied");

    writeText.mockRejectedValueOnce(new Error("clipboard denied"));
    fireEvent.click(cwdCopy);
    await waitFor(() => expect(cwdCopy.getAttribute("aria-label")).toBe("Copy failed"));
    expect(cwdCopy.getAttribute("title")).toBe("Copy failed");
    expect(cwdCopy.getAttribute("data-state")).toBe("failed");

    fireEvent.click(element<HTMLButtonElement>(row, ".process-expand"));
    await waitFor(() => expect(row.querySelector(".process-screen")).not.toBeNull());
    const outputCopy = element<HTMLButtonElement>(row, ".process-terminal .process-copy");
    writeText.mockRejectedValueOnce(new Error("clipboard denied"));
    fireEvent.click(outputCopy);
    await waitFor(() => expect(outputCopy.textContent).toBe("Copy failed"));
    expect(outputCopy.getAttribute("aria-label")).toBe("Copy failed");
  });
});

describe("single-row expansion", () => {
  it("collapses the previous row when another row opens", async () => {
    const commands = commandOf((name) => {
      if (name === "process_session_inspect") return snapshot();
      throw new Error(`unexpected command ${name}`);
    });
    const view = render(() => (
      <BackgroundProcessSection
        items={[item(), item({ session_id: "session-2", label: "Build", command: "bun build" })]}
        commands={commands}
        onChanged={vi.fn()}
      />
    ));
    const first = element<HTMLElement>(view.container, "[data-session='session-1']");
    const second = element<HTMLElement>(view.container, "[data-session='session-2']");
    fireEvent.click(element<HTMLButtonElement>(first, ".process-expand"));
    await waitFor(() => expect(first.querySelector(".process-screen")).not.toBeNull());

    fireEvent.click(element<HTMLButtonElement>(second, ".process-expand"));
    await waitFor(() => expect(second.querySelector(".process-screen")).not.toBeNull());
    expect(first.querySelector(".process-screen")).toBeNull();
    expect(element<HTMLButtonElement>(first, ".process-expand").getAttribute("aria-expanded")).toBe(
      "false",
    );
    expect(
      element<HTMLButtonElement>(second, ".process-expand").getAttribute("aria-expanded"),
    ).toBe("true");
  });
});

describe("live terminal refresh", () => {
  async function settle() {
    flush();
    await vi.advanceTimersByTimeAsync(0);
    flush();
    await vi.advanceTimersByTimeAsync(0);
    flush();
  }

  it("refreshes an expanded running terminal every 2.5s and stops when hidden or folded", async () => {
    vi.useFakeTimers();
    try {
      let frames = 0;
      const command = vi.fn(async (name: string) => {
        if (name === "process_session_list") return { sessions: [item()] };
        if (name === "process_session_inspect") {
          frames += 1;
          return snapshot({
            screen: {
              columns: 80,
              rows: 24,
              cursor_row: 0,
              cursor_col: 0,
              content: `frame ${frames}`,
            },
          });
        }
        throw new Error(`unexpected command ${name}`);
      });
      const commands = { command } as unknown as Commands;
      const view = render(() => (
        <ActivityHarness commands={commands} filter={() => ({ computer: "p1" })} />
      ));
      await settle();
      const expand = element<HTMLButtonElement>(view.container, ".process-expand");
      fireEvent.click(expand);
      await settle();
      expect(inspectCalls(command)).toBe(1);
      expect(view.container.querySelector(".process-screen")?.textContent).toBe("frame 1");

      await vi.advanceTimersByTimeAsync(2_500);
      await settle();
      expect(inspectCalls(command)).toBe(2);
      expect(view.container.querySelector(".process-screen")?.textContent).toBe("frame 2");

      Object.defineProperty(document, "visibilityState", { configurable: true, value: "hidden" });
      await vi.advanceTimersByTimeAsync(7_500);
      await settle();
      expect(inspectCalls(command)).toBe(2);
      Reflect.deleteProperty(document, "visibilityState");

      fireEvent.click(expand);
      await settle();
      await vi.advanceTimersByTimeAsync(7_500);
      await settle();
      expect(inspectCalls(command)).toBe(2);
    } finally {
      Reflect.deleteProperty(document, "visibilityState");
      vi.useRealTimers();
    }
  });

  it("reads one final frame when the process exits and then stops polling", async () => {
    vi.useFakeTimers();
    try {
      let status: "running" | "exited" = "running";
      let sessions = [item()];
      let frames = 0;
      const command = vi.fn(async (name: string) => {
        if (name === "process_session_list") return { sessions };
        if (name === "process_session_inspect") {
          frames += 1;
          return snapshot({
            status,
            screen: {
              columns: 80,
              rows: 24,
              cursor_row: 0,
              cursor_col: 0,
              content: status === "running" ? `running ${frames}` : "final frame",
            },
          });
        }
        throw new Error(`unexpected command ${name}`);
      });
      const commands = { command } as unknown as Commands;
      const view = render(() => (
        <ActivityHarness commands={commands} filter={() => ({ computer: "p1" })} />
      ));
      await settle();
      fireEvent.click(element<HTMLButtonElement>(view.container, ".process-expand"));
      await settle();
      expect(inspectCalls(command)).toBe(1);
      await vi.advanceTimersByTimeAsync(2_500);
      await settle();
      expect(inspectCalls(command)).toBe(2);

      status = "exited";
      sessions = [item({ status: "exited", exit_code: 0 })];
      fireEvent.click(element<HTMLButtonElement>(view.container, ".list-refresh"));
      await settle();
      await settle();
      expect(inspectCalls(command)).toBe(3);
      expect(view.container.querySelector(".process-screen")?.textContent).toBe("final frame");
      await vi.advanceTimersByTimeAsync(10_000);
      await settle();
      expect(inspectCalls(command)).toBe(3);
    } finally {
      vi.useRealTimers();
    }
  });

  it("pauses the inline poll while the wide dialog watches the same process", async () => {
    vi.useFakeTimers();
    try {
      const command = vi.fn(async (name: string) => {
        if (name === "process_session_list") return { sessions: [item()] };
        if (name === "process_session_inspect") return snapshot();
        throw new Error(`unexpected command ${name}`);
      });
      const commands = { command } as unknown as Commands;
      const view = render(() => (
        <ActivityHarness commands={commands} filter={() => ({ computer: "p1" })} />
      ));
      await settle();
      fireEvent.click(element<HTMLButtonElement>(view.container, ".process-expand"));
      await settle();
      expect(inspectCalls(command)).toBe(1);

      fireEvent.click(element<HTMLButtonElement>(view.container, ".process-dialog-open"));
      await settle();
      expect(document.querySelector(".dialog")).not.toBeNull();
      expect(inspectCalls(command)).toBe(2);
      await vi.advanceTimersByTimeAsync(2_500);
      await settle();
      // Only the dialog polled; the covered inline preview stayed asleep.
      expect(inspectCalls(command)).toBe(3);

      fireEvent.click(element<HTMLButtonElement>(document, ".dialog__close"));
      await settle();
      expect(document.querySelector(".dialog")).toBeNull();
      expect(inspectCalls(command)).toBe(4);
      await vi.advanceTimersByTimeAsync(2_500);
      await settle();
      expect(inspectCalls(command)).toBe(5);
    } finally {
      vi.useRealTimers();
    }
  });

  it("does not re-read an expanded row when another row's dialog opens and closes", async () => {
    vi.useFakeTimers();
    try {
      const command = vi.fn(async (name: string, args?: Record<string, unknown>) => {
        if (name === "process_session_inspect") {
          return snapshot({ session_id: String(args?.session_id) });
        }
        throw new Error(`unexpected command ${name}`);
      });
      const commands = { command } as unknown as Commands;
      const view = render(() => (
        <BackgroundProcessSection
          items={[item(), item({ session_id: "session-2", label: "Build", command: "bun build" })]}
          commands={commands}
          onChanged={vi.fn()}
        />
      ));
      const first = element<HTMLElement>(view.container, "[data-session='session-1']");
      const second = element<HTMLElement>(view.container, "[data-session='session-2']");
      fireEvent.click(element<HTMLButtonElement>(first, ".process-expand"));
      await settle();
      expect(inspectCallsFor(command, "session-1")).toBe(1);

      fireEvent.click(element<HTMLButtonElement>(second, ".process-dialog-open"));
      await settle();
      expect(document.querySelector(".dialog")).not.toBeNull();
      expect(inspectCallsFor(command, "session-2")).toBe(1);
      expect(inspectCallsFor(command, "session-1")).toBe(1);

      fireEvent.click(element<HTMLButtonElement>(document, ".dialog__close"));
      await settle();
      expect(document.querySelector(".dialog")).toBeNull();
      expect(inspectCallsFor(command, "session-1")).toBe(1);
      expect(inspectCallsFor(command, "session-2")).toBe(1);
    } finally {
      vi.useRealTimers();
    }
  });

  it("pauses polling while hidden and catches up when the page becomes visible", async () => {
    vi.useFakeTimers();
    try {
      const command = vi.fn(async (name: string) => {
        if (name === "process_session_list") return { sessions: [item()] };
        if (name === "process_session_inspect") return snapshot();
        throw new Error(`unexpected command ${name}`);
      });
      const commands = { command } as unknown as Commands;
      const view = render(() => (
        <ActivityHarness commands={commands} filter={() => ({ computer: "p1" })} />
      ));
      await settle();
      fireEvent.click(element<HTMLButtonElement>(view.container, ".process-expand"));
      await settle();
      expect(inspectCalls(command)).toBe(1);

      Object.defineProperty(document, "visibilityState", { configurable: true, value: "hidden" });
      document.dispatchEvent(new Event("visibilitychange"));
      await settle();
      await vi.advanceTimersByTimeAsync(7_500);
      await settle();
      expect(inspectCalls(command)).toBe(1);

      Object.defineProperty(document, "visibilityState", { configurable: true, value: "visible" });
      document.dispatchEvent(new Event("visibilitychange"));
      await settle();
      expect(inspectCalls(command)).toBe(2);

      await vi.advanceTimersByTimeAsync(2_500);
      await settle();
      expect(inspectCalls(command)).toBe(3);

      // Folding stops the poll; becoming visible does not restart it.
      fireEvent.click(element<HTMLButtonElement>(view.container, ".process-expand"));
      await settle();
      document.dispatchEvent(new Event("visibilitychange"));
      await settle();
      expect(inspectCalls(command)).toBe(3);

      // Unmounting removes the listener as well as the timer.
      fireEvent.click(element<HTMLButtonElement>(view.container, ".process-expand"));
      await settle();
      expect(inspectCalls(command)).toBe(4);
      view.unmount();
      document.dispatchEvent(new Event("visibilitychange"));
      await settle();
      await vi.advanceTimersByTimeAsync(7_500);
      await settle();
      expect(inspectCalls(command)).toBe(4);
    } finally {
      Reflect.deleteProperty(document, "visibilityState");
      vi.useRealTimers();
    }
  });
});

describe("ProcessTerminalDialog", () => {
  it("closes the popover, opens the wide dialog, and keeps it through a stop and exit", async () => {
    const writeText = vi.fn(async () => {});
    setClipboard(writeText);
    const [items, setItems] = createSignal([item()]);
    const [allItems, setAllItems] = createSignal([item()]);
    let gone = false;
    const commands = commandOf((name, args) => {
      if (name === "process_session_stop") {
        return { session_id: args?.session_id, stopped: true };
      }
      if (name === "process_session_inspect") {
        if (gone) throw Object.assign(new Error("gone"), { code: "not_found" });
        return snapshot();
      }
      throw new Error(`unexpected command ${name}`);
    });
    const onChanged = vi.fn();
    const view = render(() => (
      <BackgroundProcessPill
        items={items()}
        allItems={allItems()}
        commands={commands}
        onOpen={vi.fn()}
        onChanged={onChanged}
      />
    ));
    fireEvent.click(element<HTMLButtonElement>(view.container, ".chat__processes"));
    const panel = await waitFor(() => element<HTMLElement>(document, ".chat__processes-panel"));
    fireEvent.click(element<HTMLButtonElement>(panel, ".process-dialog-open"));
    await waitFor(() => expect(document.querySelector(".chat__processes-panel")).toBeNull());
    const dialog = await waitFor(() => {
      const found = document.querySelector<HTMLElement>(".dialog");
      if (!found) throw new Error("the wide terminal did not open");
      return found;
    });
    expect(dialog.querySelector(".dialog__title")?.textContent).toBe("Dev server");
    await waitFor(() =>
      expect(dialog.querySelector(".process-dialog__screen")?.textContent).toBe(
        "$ bun dev\nready on :4000",
      ),
    );
    fireEvent.click(element<HTMLButtonElement>(dialog, 'button[aria-label="Copy output"]'));
    await waitFor(() => expect(writeText).toHaveBeenCalledWith("$ bun dev\nready on :4000"));

    fireEvent.click(element<HTMLButtonElement>(dialog, ".process-stop"));
    expect(commands.command).not.toHaveBeenCalledWith("process_session_stop", expect.anything());
    const confirm = await waitFor(() =>
      element<HTMLButtonElement>(dialog, ".process-confirm-stop"),
    );
    fireEvent.click(confirm);
    await waitFor(() =>
      expect(commands.command).toHaveBeenCalledWith("process_session_stop", {
        computer: "p1",
        session_id: "session-1",
      }),
    );
    expect(onChanged).toHaveBeenCalled();

    // The process ends while the dialog is open: the list reports its exited
    // row and the Computer no longer retains its output.
    gone = true;
    const ended = item({ status: "exited", exit_code: 0 });
    setItems([]);
    setAllItems([ended]);
    await waitFor(() =>
      expect(dialog.querySelector(".process-meta")?.textContent).toContain("Exited"),
    );
    await waitFor(() =>
      expect(dialog.querySelector(".process-note")?.textContent).toContain(
        "Output is no longer kept for this process.",
      ),
    );
    // The dialog is still mounted, its last frame and copy action remain, and
    // it shows the neutral note instead of an error or a useless Retry.
    expect(document.querySelector(".dialog")).toBe(dialog);
    expect(dialog.querySelector(".process-dialog__screen")?.textContent).toBe(
      "$ bun dev\nready on :4000",
    );
    expect(dialog.querySelector(".process-dialog__summary .process-copy")).not.toBeNull();
    expect(dialog.querySelector(".process-error")).toBeNull();
    expect(dialog.textContent).not.toContain("Try again");
    // The trigger is gone once nothing runs, but the dialog is not.
    expect(view.container.querySelector(".chat__processes")).toBeNull();
  });

  it("returns focus to the pill trigger when the wide dialog closes", async () => {
    const commands = commandOf((name) => {
      if (name === "process_session_inspect") return snapshot();
      throw new Error(`unexpected command ${name}`);
    });
    const view = render(() => (
      <BackgroundProcessPill
        items={[item()]}
        commands={commands}
        onOpen={vi.fn()}
        onChanged={vi.fn()}
      />
    ));
    fireEvent.click(element<HTMLButtonElement>(view.container, ".chat__processes"));
    const panel = await waitFor(() => element<HTMLElement>(document, ".chat__processes-panel"));
    fireEvent.click(element<HTMLButtonElement>(panel, ".process-dialog-open"));
    const close = await waitFor(() => element<HTMLButtonElement>(document, ".dialog__close"));
    close.focus();
    fireEvent.click(close);
    await waitFor(() => expect(document.querySelector(".dialog")).toBeNull());
    const trigger = element<HTMLButtonElement>(view.container, ".chat__processes");
    await waitFor(() => expect(document.activeElement).toBe(trigger));
  });

  it("returns focus to the header when the last process removed the pill", async () => {
    const [items, setItems] = createSignal([item()]);
    const [allItems, setAllItems] = createSignal([item()]);
    const commands = commandOf((name) => {
      if (name === "process_session_inspect") return snapshot();
      throw new Error(`unexpected command ${name}`);
    });
    const view = render(() => (
      <header>
        <svg aria-hidden="true">
          <use href="/sprite.svg#i-chevron-left" />
        </svg>
        <div style={{ display: "none" }}>
          <button class="hidden-header-control" type="button">
            Hidden
          </button>
        </div>
        <button class="chat__name" type="button">
          Report Scout
        </button>
        <BackgroundProcessPill
          items={items()}
          allItems={allItems()}
          commands={commands}
          onOpen={vi.fn()}
          onChanged={vi.fn()}
        />
      </header>
    ));
    fireEvent.click(element<HTMLButtonElement>(view.container, ".chat__processes"));
    const panel = await waitFor(() => element<HTMLElement>(document, ".chat__processes-panel"));
    fireEvent.click(element<HTMLButtonElement>(panel, ".process-dialog-open"));
    const dialog = await waitFor(() => {
      const found = document.querySelector<HTMLElement>(".dialog");
      if (!found) throw new Error("the wide terminal did not open");
      return found;
    });

    // The process ends while the dialog is open: the pill unmounts, but the
    // dialog stays until the reader closes it.
    const ended = item({ status: "exited", exit_code: 0 });
    setItems([]);
    setAllItems([ended]);
    await waitFor(() =>
      expect(dialog.querySelector(".process-meta")?.textContent).toContain("Exited"),
    );
    expect(view.container.querySelector(".chat__processes")).toBeNull();
    fireEvent.click(element<HTMLButtonElement>(document, ".dialog__close"));
    await waitFor(() => expect(document.querySelector(".dialog")).toBeNull());
    const header = element<HTMLButtonElement>(view.container, ".chat__name");
    await waitFor(() => expect(document.activeElement).toBe(header));
  });

  it("closes the dialog and restores header focus when its row leaves every list", async () => {
    vi.useFakeTimers();
    try {
      const settle = async () => {
        flush();
        await vi.advanceTimersByTimeAsync(0);
        flush();
        await vi.advanceTimersByTimeAsync(0);
        flush();
      };
      const [items, setItems] = createSignal([item()]);
      const [allItems, setAllItems] = createSignal([item()]);
      const command = vi.fn(async (name: string) => {
        if (name === "process_session_inspect") return snapshot();
        throw new Error(`unexpected command ${name}`);
      });
      const commands = { command } as unknown as Commands;
      const view = render(() => (
        <header>
          <button class="chat__name" type="button">
            Report Scout
          </button>
          <BackgroundProcessPill
            items={items()}
            allItems={allItems()}
            commands={commands}
            onOpen={vi.fn()}
            onChanged={vi.fn()}
          />
        </header>
      ));
      fireEvent.click(element<HTMLButtonElement>(view.container, ".chat__processes"));
      await settle();
      const panel = element<HTMLElement>(document, ".chat__processes-panel");
      fireEvent.click(element<HTMLButtonElement>(panel, ".process-dialog-open"));
      await settle();
      const dialog = element<HTMLElement>(document, ".dialog");
      expect(dialog.querySelector(".process-dialog__screen")?.textContent).toContain(
        "ready on :4000",
      );
      expect(dialog.querySelector(".process-dialog__field .process-copy")).not.toBeNull();
      const before = inspectCalls(command);

      // The row leaves the pill and the full list: no stale dialog, screen,
      // copies, or polling may remain; the keyboard returns to the header.
      setItems([]);
      setAllItems([]);
      await settle();
      expect(document.querySelector(".dialog")).toBeNull();
      expect(document.querySelector(".process-dialog__screen")).toBeNull();
      expect(document.querySelector(".process-dialog__body .process-copy")).toBeNull();
      expect(view.container.querySelector(".chat__processes")).toBeNull();
      const header = element<HTMLButtonElement>(view.container, ".chat__name");
      await settle();
      expect(document.activeElement).toBe(header);
      await vi.advanceTimersByTimeAsync(7_500);
      await settle();
      expect(inspectCalls(command)).toBe(before);

      // The same session reappearing must not reopen the dialog from its old
      // state; only a fresh explicit press opens it.
      setItems([item()]);
      setAllItems([item()]);
      await settle();
      expect(view.container.querySelector(".chat__processes")).not.toBeNull();
      expect(document.querySelector(".dialog")).toBeNull();
      expect(inspectCalls(command)).toBe(before);
      fireEvent.click(element<HTMLButtonElement>(view.container, ".chat__processes"));
      await settle();
      const reopened = element<HTMLElement>(document, ".chat__processes-panel");
      fireEvent.click(element<HTMLButtonElement>(reopened, ".process-dialog-open"));
      await settle();
      expect(document.querySelector(".dialog")).not.toBeNull();
      expect(inspectCalls(command)).toBe(before + 1);
    } finally {
      vi.useRealTimers();
    }
  });

  it("follows the tail of the wide screen only while the reader is near it", async () => {
    vi.useFakeTimers();
    try {
      const settle = async () => {
        flush();
        await vi.advanceTimersByTimeAsync(0);
        flush();
        await vi.advanceTimersByTimeAsync(0);
        flush();
      };
      let frames = 0;
      const command = vi.fn(async (name: string) => {
        if (name === "process_session_list") return { sessions: [item()] };
        if (name === "process_session_inspect") {
          frames += 1;
          return snapshot({
            screen: {
              columns: 120,
              rows: 24,
              cursor_row: 0,
              cursor_col: 0,
              content: `frame ${frames}`,
            },
          });
        }
        throw new Error(`unexpected command ${name}`);
      });
      const commands = { command } as unknown as Commands;
      const view = render(() => (
        <ActivityHarness commands={commands} filter={() => ({ computer: "p1" })} />
      ));
      await settle();
      fireEvent.click(element<HTMLButtonElement>(view.container, ".process-dialog-open"));
      await settle();
      const screen = element<HTMLPreElement>(document, ".process-dialog__screen");
      expect(screen.textContent).toBe("frame 1");
      let scrollTop = 0;
      let scrollHeight = 1000;
      Object.defineProperty(screen, "scrollTop", {
        configurable: true,
        get: () => scrollTop,
        set: (value: number) => {
          scrollTop = value;
        },
      });
      Object.defineProperty(screen, "scrollHeight", {
        configurable: true,
        get: () => scrollHeight,
      });
      Object.defineProperty(screen, "clientHeight", {
        configurable: true,
        get: () => 200,
      });

      // At the bottom, a new frame keeps the reader at the bottom.
      await vi.advanceTimersByTimeAsync(2_500);
      await settle();
      expect(screen.textContent).toBe("frame 2");
      expect(scrollTop).toBe(1000);

      // Scrolled back into history, refresh leaves the position alone.
      scrollTop = 0;
      scrollHeight = 1200;
      screen.dispatchEvent(new Event("scroll"));
      await vi.advanceTimersByTimeAsync(2_500);
      await settle();
      expect(screen.textContent).toBe("frame 3");
      expect(scrollTop).toBe(0);

      // Back near the bottom, following resumes on the next frame.
      scrollTop = 1200 - 200 - 10;
      screen.dispatchEvent(new Event("scroll"));
      scrollHeight = 1400;
      await vi.advanceTimersByTimeAsync(2_500);
      await settle();
      expect(screen.textContent).toBe("frame 4");
      expect(scrollTop).toBe(1400);
    } finally {
      vi.useRealTimers();
    }
  });

  it("keeps the scroll position when a poll repeats the same screen text", async () => {
    vi.useFakeTimers();
    try {
      const settle = async () => {
        flush();
        await vi.advanceTimersByTimeAsync(0);
        flush();
        await vi.advanceTimersByTimeAsync(0);
        flush();
      };
      let content = "line 1\nline 2";
      const command = vi.fn(async (name: string) => {
        if (name === "process_session_inspect") {
          return snapshot({
            screen: {
              columns: 120,
              rows: 24,
              cursor_row: 0,
              cursor_col: 0,
              content,
            },
          });
        }
        throw new Error(`unexpected command ${name}`);
      });
      const commands = { command } as unknown as Commands;
      const view = render(() => (
        <BackgroundProcessSection items={[item()]} commands={commands} onChanged={vi.fn()} />
      ));
      fireEvent.click(element<HTMLButtonElement>(view.container, ".process-dialog-open"));
      await settle();
      const screen = element<HTMLPreElement>(document, ".process-dialog__screen");
      expect(screen.textContent).toBe("line 1\nline 2");
      let scrollTop = 0;
      let scrollHeight = 1000;
      Object.defineProperty(screen, "scrollTop", {
        configurable: true,
        get: () => scrollTop,
        set: (value: number) => {
          scrollTop = value;
        },
      });
      Object.defineProperty(screen, "scrollHeight", {
        configurable: true,
        get: () => scrollHeight,
      });
      Object.defineProperty(screen, "clientHeight", {
        configurable: true,
        get: () => 200,
      });

      // Ten pixels above the bottom counts as following; the next poll carries
      // the same text, so the reader stays exactly where they were.
      scrollTop = scrollHeight - 200 - 10;
      screen.dispatchEvent(new Event("scroll"));
      await vi.advanceTimersByTimeAsync(2_500);
      await settle();
      expect(inspectCalls(command)).toBe(2);
      expect(screen.textContent).toBe("line 1\nline 2");
      expect(scrollTop).toBe(790);

      // New text still follows the bottom because the reader was already near it.
      content = "line 1\nline 2\nline 3";
      scrollHeight = 1200;
      await vi.advanceTimersByTimeAsync(2_500);
      await settle();
      expect(screen.textContent).toBe("line 1\nline 2\nline 3");
      expect(scrollTop).toBe(1200);
    } finally {
      vi.useRealTimers();
    }
  });

  it("disarms Stop on Escape without closing the popover", async () => {
    const commands = commandOf((name) => {
      throw new Error(`unexpected command ${name}`);
    });
    const view = render(() => (
      <BackgroundProcessPill
        items={[item()]}
        commands={commands}
        onOpen={vi.fn()}
        onChanged={vi.fn()}
      />
    ));
    fireEvent.click(element<HTMLButtonElement>(view.container, ".chat__processes"));
    const panel = await waitFor(() => element<HTMLElement>(document, ".chat__processes-panel"));
    fireEvent.click(element<HTMLButtonElement>(panel, ".process-stop"));
    const confirm = await waitFor(() => element<HTMLButtonElement>(panel, ".process-confirm-stop"));
    expect(commands.command).not.toHaveBeenCalledWith("process_session_stop", expect.anything());

    const escaped = vi.fn();
    document.addEventListener("keydown", escaped);
    try {
      const event = new KeyboardEvent("keydown", {
        key: "Escape",
        bubbles: true,
        cancelable: true,
      });
      confirm.dispatchEvent(event);
      expect(event.defaultPrevented).toBe(true);
      expect(escaped).not.toHaveBeenCalled();
    } finally {
      document.removeEventListener("keydown", escaped);
    }
    await waitFor(() => expect(panel.querySelector(".process-confirm-stop")).toBeNull());
    expect(panel.querySelector(".process-stop")).not.toBeNull();
    expect(document.querySelector(".chat__processes-panel")).toBe(panel);
    expect(commands.command).not.toHaveBeenCalledWith("process_session_stop", expect.anything());
  });

  it("scopes Escape to the armed Stop so the wide dialog keeps its own Escape", async () => {
    const command = vi.fn(async (name: string) => {
      if (name === "process_session_list") return { sessions: [item()] };
      if (name === "process_session_inspect") return snapshot();
      throw new Error(`unexpected command ${name}`);
    });
    const commands = { command } as unknown as Commands;
    const view = render(() => (
      <ActivityHarness commands={commands} filter={() => ({ computer: "p1" })} />
    ));
    await waitFor(() => expect(view.container.querySelector(".process-expand")).not.toBeNull());
    fireEvent.click(element<HTMLButtonElement>(view.container, ".process-stop"));
    const cancel = await waitFor(() =>
      element<HTMLButtonElement>(view.container, ".process-cancel"),
    );
    await waitFor(() => expect(document.activeElement).toBe(cancel));

    // The armed inline Stop stays mounted while the same process opens in the
    // wide dialog.
    fireEvent.click(element<HTMLButtonElement>(view.container, ".process-dialog-open"));
    const dialog = await waitFor(() => {
      const found = document.querySelector<HTMLElement>(".dialog");
      if (!found) throw new Error("the wide terminal did not open");
      return found;
    });
    const close = element<HTMLButtonElement>(dialog, ".dialog__close");
    close.focus();
    const outer = vi.fn();
    document.addEventListener("keydown", outer);
    try {
      const event = new KeyboardEvent("keydown", {
        key: "Escape",
        bubbles: true,
        cancelable: true,
      });
      close.dispatchEvent(event);
      expect(event.defaultPrevented).toBe(false);
      expect(outer).toHaveBeenCalled();
    } finally {
      document.removeEventListener("keydown", outer);
    }
    expect(document.querySelector(".dialog")).not.toBeNull();
    expect(view.container.querySelector(".process-confirm-stop")).not.toBeNull();
    fireEvent.click(close);
    await waitFor(() => expect(document.querySelector(".dialog")).toBeNull());

    // Escape on the inline confirmation itself disarms only that control and
    // returns focus to the Stop button.
    cancel.focus();
    const inner = vi.fn();
    document.addEventListener("keydown", inner);
    try {
      const event = new KeyboardEvent("keydown", {
        key: "Escape",
        bubbles: true,
        cancelable: true,
      });
      cancel.dispatchEvent(event);
      expect(event.defaultPrevented).toBe(true);
      expect(inner).not.toHaveBeenCalled();
    } finally {
      document.removeEventListener("keydown", inner);
    }
    await waitFor(() => expect(view.container.querySelector(".process-confirm-stop")).toBeNull());
    const stop = element<HTMLButtonElement>(view.container, ".process-stop");
    await waitFor(() => expect(document.activeElement).toBe(stop));
  });
});

describe("ProcessStop safeguards", () => {
  it("keeps an in-flight stop armed when Escape is pressed", async () => {
    let release: (() => void) | undefined;
    const commands = commandOf((name) => {
      if (name === "process_session_stop") {
        return new Promise((resolve) => {
          release = () => resolve({ session_id: "session-1", stopped: true });
        });
      }
      throw new Error(`unexpected command ${name}`);
    });
    const view = render(() => (
      <BackgroundProcessSection items={[item()]} commands={commands} onChanged={vi.fn()} />
    ));
    fireEvent.click(element<HTMLButtonElement>(view.container, ".process-stop"));
    const confirm = await waitFor(() =>
      element<HTMLButtonElement>(view.container, ".process-confirm-stop"),
    );
    fireEvent.click(confirm);
    await waitFor(() =>
      expect(commands.command).toHaveBeenCalledWith("process_session_stop", {
        computer: "p1",
        session_id: "session-1",
      }),
    );
    const escaped = vi.fn();
    document.addEventListener("keydown", escaped);
    try {
      const event = new KeyboardEvent("keydown", {
        key: "Escape",
        bubbles: true,
        cancelable: true,
      });
      confirm.dispatchEvent(event);
      expect(event.defaultPrevented).toBe(true);
      expect(escaped).not.toHaveBeenCalled();
    } finally {
      document.removeEventListener("keydown", escaped);
    }
    expect(view.container.querySelector(".process-confirm-stop")).toBe(confirm);
    expect(confirm.disabled).toBe(true);
    release?.();
    await waitFor(() => expect(view.container.querySelector(".process-stop")).not.toBeNull());
  });

  it("keeps focus where the reader moved it when an in-flight stop completes", async () => {
    let release: (() => void) | undefined;
    const commands = commandOf((name) => {
      if (name === "process_session_stop") {
        return new Promise((resolve) => {
          release = () => resolve({ session_id: "session-1", stopped: true });
        });
      }
      throw new Error(`unexpected command ${name}`);
    });
    const view = render(() => (
      <>
        <BackgroundProcessSection items={[item()]} commands={commands} onChanged={vi.fn()} />
        <button class="elsewhere" type="button">
          Elsewhere
        </button>
      </>
    ));
    fireEvent.click(element<HTMLButtonElement>(view.container, ".process-stop"));
    const confirm = await waitFor(() =>
      element<HTMLButtonElement>(view.container, ".process-confirm-stop"),
    );
    fireEvent.click(confirm);
    await waitFor(() => expect(commands.command).toHaveBeenCalled());
    const elsewhere = element<HTMLButtonElement>(view.container, ".elsewhere");
    elsewhere.focus();
    expect(document.activeElement).toBe(elsewhere);
    release?.();
    await waitFor(() => expect(view.container.querySelector(".process-stop")).not.toBeNull());
    await Promise.resolve();
    expect(document.activeElement).toBe(elsewhere);
  });

  it("clears the failed-stop message when the confirmation is cancelled", async () => {
    const commands = commandOf((name) => {
      if (name === "process_session_stop") throw new Error("stop failed");
      throw new Error(`unexpected command ${name}`);
    });
    const view = render(() => (
      <BackgroundProcessSection items={[item()]} commands={commands} onChanged={vi.fn()} />
    ));
    fireEvent.click(element<HTMLButtonElement>(view.container, ".process-stop"));
    const confirm = await waitFor(() =>
      element<HTMLButtonElement>(view.container, ".process-confirm-stop"),
    );
    fireEvent.click(confirm);
    await waitFor(() =>
      expect(element(view.container, ".process-error").textContent).toContain(
        "This process could not be stopped.",
      ),
    );
    expect(view.container.querySelector(".process-confirm-stop")).not.toBeNull();
    fireEvent.click(element<HTMLButtonElement>(view.container, ".process-cancel"));
    await waitFor(() => expect(view.container.querySelector(".process-error")).toBeNull());
    expect(view.container.querySelector(".process-stop")).not.toBeNull();
  });
});

describe("live refresh safeguards", () => {
  async function settle() {
    flush();
    await vi.advanceTimersByTimeAsync(0);
    flush();
    await vi.advanceTimersByTimeAsync(0);
    flush();
  }

  it("keeps the last frame when a silent refresh fails", async () => {
    vi.useFakeTimers();
    try {
      let inspectCalls = 0;
      const command = vi.fn(async (name: string) => {
        if (name === "process_session_list") return { sessions: [item()] };
        if (name === "process_session_inspect") {
          inspectCalls += 1;
          if (inspectCalls === 2) throw new Error("temporary network failure");
          return snapshot({
            screen: {
              columns: 80,
              rows: 24,
              cursor_row: 0,
              cursor_col: 0,
              content: `frame ${inspectCalls}`,
            },
          });
        }
        throw new Error(`unexpected command ${name}`);
      });
      const commands = { command } as unknown as Commands;
      const view = render(() => (
        <ActivityHarness commands={commands} filter={() => ({ computer: "p1" })} />
      ));
      await settle();
      fireEvent.click(element<HTMLButtonElement>(view.container, ".process-expand"));
      await settle();
      expect(view.container.querySelector(".process-screen")?.textContent).toBe("frame 1");

      await vi.advanceTimersByTimeAsync(2_500);
      await settle();
      expect(inspectCalls).toBe(2);
      expect(view.container.querySelector(".process-screen")?.textContent).toBe("frame 1");
      expect(view.container.querySelector(".process-error")).toBeNull();

      await vi.advanceTimersByTimeAsync(2_500);
      await settle();
      expect(inspectCalls).toBe(3);
      expect(view.container.querySelector(".process-screen")?.textContent).toBe("frame 3");
    } finally {
      vi.useRealTimers();
    }
  });

  it("keeps one inspect request in flight at a time", async () => {
    vi.useFakeTimers();
    try {
      let inspectCalls = 0;
      let release: ((value: Snapshot) => void) | undefined;
      const command = vi.fn(async (name: string) => {
        if (name === "process_session_list") return { sessions: [item()] };
        if (name === "process_session_inspect") {
          inspectCalls += 1;
          if (inspectCalls === 1) {
            return await new Promise<Snapshot>((resolve) => {
              release = resolve;
            });
          }
          return snapshot();
        }
        throw new Error(`unexpected command ${name}`);
      });
      const commands = { command } as unknown as Commands;
      const view = render(() => (
        <ActivityHarness commands={commands} filter={() => ({ computer: "p1" })} />
      ));
      await settle();
      fireEvent.click(element<HTMLButtonElement>(view.container, ".process-expand"));
      await settle();
      expect(inspectCalls).toBe(1);

      // Five seconds of polling passes while the first answer is still out.
      await vi.advanceTimersByTimeAsync(5_000);
      await settle();
      expect(inspectCalls).toBe(1);

      release?.(snapshot());
      await settle();
      expect(view.container.querySelector(".process-screen")?.textContent).toContain(
        "ready on :4000",
      );
      await vi.advanceTimersByTimeAsync(2_500);
      await settle();
      expect(inspectCalls).toBe(2);
    } finally {
      vi.useRealTimers();
    }
  });

  it("closes the open popover and dialog when resetKey changes", async () => {
    const [resetKey, setResetKey] = createSignal("chat-a");
    const commands = commandOf((name) => {
      if (name === "process_session_inspect") return snapshot();
      throw new Error(`unexpected command ${name}`);
    });
    const view = render(() => (
      <BackgroundProcessPill
        items={[item()]}
        commands={commands}
        onOpen={vi.fn()}
        onChanged={vi.fn()}
        resetKey={resetKey()}
      />
    ));
    fireEvent.click(element<HTMLButtonElement>(view.container, ".chat__processes"));
    let panel = await waitFor(() => element<HTMLElement>(document, ".chat__processes-panel"));
    fireEvent.click(element<HTMLButtonElement>(panel, ".process-dialog-open"));
    await waitFor(() => expect(document.querySelector(".dialog")).not.toBeNull());

    setResetKey("chat-b");
    await waitFor(() => expect(document.querySelector(".dialog")).toBeNull());
    expect(document.querySelector(".chat__processes-panel")).toBeNull();
    fireEvent.click(element<HTMLButtonElement>(view.container, ".chat__processes"));
    panel = await waitFor(() => element<HTMLElement>(document, ".chat__processes-panel"));
    expect(panel).not.toBeNull();
  });

  it("closes the section dialog and folds the row when resetKey changes", async () => {
    vi.useFakeTimers();
    try {
      const [resetKey, setResetKey] = createSignal("computer-p1");
      let frames = 0;
      const command = vi.fn(async (name: string) => {
        if (name === "process_session_inspect") {
          frames += 1;
          return snapshot({
            screen: {
              columns: 80,
              rows: 24,
              cursor_row: 0,
              cursor_col: 0,
              content: `frame ${frames}`,
            },
          });
        }
        throw new Error(`unexpected command ${name}`);
      });
      const commands = { command } as unknown as Commands;
      const view = render(() => (
        <BackgroundProcessSection
          items={[item()]}
          commands={commands}
          onChanged={vi.fn()}
          resetKey={resetKey()}
        />
      ));
      fireEvent.click(element<HTMLButtonElement>(view.container, ".process-expand"));
      await settle();
      expect(view.container.querySelector(".process-screen")).not.toBeNull();

      fireEvent.click(element<HTMLButtonElement>(view.container, ".process-dialog-open"));
      await settle();
      expect(document.querySelector(".dialog")).not.toBeNull();
      const before = frames;

      setResetKey("computer-p2");
      await settle();
      expect(document.querySelector(".dialog")).toBeNull();
      expect(view.container.querySelector(".process-terminal")).toBeNull();
      expect(view.container.querySelector(".process-screen")).toBeNull();
      expect(
        element<HTMLButtonElement>(view.container, ".process-expand").getAttribute("aria-expanded"),
      ).toBe("false");
      const stopped = frames;
      expect(stopped).toBeGreaterThanOrEqual(before);
      await vi.advanceTimersByTimeAsync(7_500);
      await settle();
      expect(frames).toBe(stopped);
    } finally {
      vi.useRealTimers();
    }
  });

  it("hides the dialog output and directory while the shown row is redacted, then reloads on reauthorization", async () => {
    vi.useFakeTimers();
    try {
      const command = vi.fn(async (name: string) => {
        if (name === "process_session_inspect") return snapshot();
        throw new Error(`unexpected command ${name}`);
      });
      const commands = { command } as unknown as Commands;
      const [items, setItems] = createSignal([
        item({ label: undefined, command: "dsh --session-id session-abc" }),
      ]);
      const view = render(() => (
        <BackgroundProcessPill
          items={items()}
          allItems={items()}
          commands={commands}
          onOpen={vi.fn()}
          onChanged={vi.fn()}
        />
      ));
      fireEvent.click(element<HTMLButtonElement>(view.container, ".chat__processes"));
      await settle();
      const panel = element<HTMLElement>(document, ".chat__processes-panel");
      fireEvent.click(element<HTMLButtonElement>(panel, ".process-dialog-open"));
      await settle();
      const dialog = element<HTMLElement>(document, ".dialog");
      expect(dialog.querySelector(".process-dialog__screen")?.textContent).toContain(
        "ready on :4000",
      );
      expect(dialog.querySelector(".process-dialog__path")?.textContent).toContain(
        "/workspace/neha/ui",
      );
      expect(dialog.querySelector(".process-dialog__field")).not.toBeNull();
      expect(dialog.querySelector(".process-copy")).not.toBeNull();

      // The same row becomes another User's redacted process with stale inspect
      // fields still attached: the dialog must drop its output, copies, badge,
      // directory, and session, and stop polling.
      setItems([
        item({
          can_inspect: false,
          cwd: "/workspace/secret",
          label: "Secret task",
          command: "dsh --session-id session-abc",
          pty: true,
          can_stop: true,
        }),
      ]);
      await settle();
      expect(dialog.querySelector(".dialog__title")?.textContent).toBe("Another user's process");
      expect(dialog.querySelector(".process-dialog__screen")).toBeNull();
      expect(dialog.querySelector(".process-dialog__body .process-note")).toBeNull();
      expect(dialog.querySelector(".process-copy")).toBeNull();
      expect(dialog.querySelector(".process-dialog__path")).toBeNull();
      expect(dialog.querySelector(".process-dialog__field")).toBeNull();
      expect(dialog.querySelector(".badge")).toBeNull();
      expect(dialog.querySelector(".process-stop")).not.toBeNull();
      const stopped = inspectCalls(command);
      await vi.advanceTimersByTimeAsync(7_500);
      await settle();
      expect(inspectCalls(command)).toBe(stopped);

      // Restoring inspect authority reloads the terminal and resumes polling.
      setItems([item()]);
      await settle();
      expect(dialog.querySelector(".process-dialog__screen")?.textContent).toContain(
        "ready on :4000",
      );
      expect(inspectCalls(command)).toBe(stopped + 1);
      await vi.advanceTimersByTimeAsync(2_500);
      await settle();
      expect(inspectCalls(command)).toBe(stopped + 2);
    } finally {
      vi.useRealTimers();
    }
  });

  it("hides the inline terminal and stops polling when inspect permission is revoked", async () => {
    vi.useFakeTimers();
    try {
      let sessions = [
        item({
          label: undefined,
          command: "dsh --profile headless --session-id session-abc",
        }),
      ];
      const command = vi.fn(async (name: string) => {
        if (name === "process_session_list") return { sessions };
        if (name === "process_session_inspect") return snapshot();
        throw new Error(`unexpected command ${name}`);
      });
      const commands = { command } as unknown as Commands;
      const view = render(() => (
        <ActivityHarness commands={commands} filter={() => ({ computer: "p1" })} />
      ));
      await settle();
      fireEvent.click(element<HTMLButtonElement>(view.container, ".process-expand"));
      await settle();
      const row = element<HTMLElement>(view.container, "[data-session='session-1']");
      expect(row.querySelector(".process-screen")?.textContent).toContain("ready on :4000");
      expect(row.querySelector(".badge")?.textContent).toBe("dsh");
      expect(row.querySelector(".process-ref-row .process-copy")).not.toBeNull();

      // Revoked in place with stale inspect fields still on the item: nothing
      // from the old view or copies may remain, and the poll must stop.
      sessions = [
        item({
          can_inspect: false,
          label: "Secret task",
          command: "dsh --profile headless --session-id session-abc",
          cwd: "/workspace/secret",
          pty: true,
          can_stop: true,
        }),
      ];
      fireEvent.click(element<HTMLButtonElement>(view.container, ".list-refresh"));
      await settle();
      expect(row.querySelector(".process-name")?.textContent).toBe("Another user's process");
      expect(row.querySelector(".process-icon")).toBeNull();
      expect(row.querySelector(".badge")).toBeNull();
      expect(row.querySelector(".process-cwd-row")).toBeNull();
      expect(row.querySelector(".process-ref-row")).toBeNull();
      expect(row.querySelector(".process-copy")).toBeNull();
      expect(row.querySelector(".process-terminal")).toBeNull();
      expect(row.querySelector(".process-screen")).toBeNull();
      expect(row.querySelector(".process-expand")).toBeNull();
      expect(row.querySelector(".process-dialog-open")).toBeNull();
      // Ownership still allows stopping its resource line.
      expect(row.querySelector(".process-stop")).not.toBeNull();
      const stopped = inspectCalls(command);
      await vi.advanceTimersByTimeAsync(7_500);
      await settle();
      expect(inspectCalls(command)).toBe(stopped);

      // Restoring inspect authority reloads the terminal and resumes polling.
      sessions = [item()];
      fireEvent.click(element<HTMLButtonElement>(view.container, ".list-refresh"));
      await settle();
      expect(inspectCalls(command)).toBe(stopped + 1);
      expect(row.querySelector(".process-screen")?.textContent).toContain("ready on :4000");
      await vi.advanceTimersByTimeAsync(2_500);
      await settle();
      expect(inspectCalls(command)).toBe(stopped + 2);
    } finally {
      vi.useRealTimers();
    }
  });

  it("closes the section dialog and stops polling when its row leaves the list", async () => {
    vi.useFakeTimers();
    try {
      const [items, setItems] = createSignal([item()]);
      const command = vi.fn(async (name: string) => {
        if (name === "process_session_inspect") return snapshot();
        throw new Error(`unexpected command ${name}`);
      });
      const commands = { command } as unknown as Commands;
      const view = render(() => (
        <BackgroundProcessSection items={items()} commands={commands} onChanged={vi.fn()} />
      ));
      fireEvent.click(element<HTMLButtonElement>(view.container, ".process-dialog-open"));
      await settle();
      expect(document.querySelector(".process-dialog__screen")).not.toBeNull();
      expect(document.querySelector(".process-copy")).not.toBeNull();
      const before = inspectCalls(command);

      setItems([]);
      await settle();
      expect(document.querySelector(".dialog")).toBeNull();
      expect(document.querySelector(".process-dialog__screen")).toBeNull();
      expect(document.querySelector(".process-copy")).toBeNull();
      expect(view.container.querySelector(".computer__processes")).toBeNull();
      await vi.advanceTimersByTimeAsync(7_500);
      await settle();
      expect(inspectCalls(command)).toBe(before);
    } finally {
      vi.useRealTimers();
    }
  });

  it("keeps only one row expanded in the header popover", async () => {
    const commands = commandOf((name) => {
      if (name === "process_session_inspect") return snapshot();
      throw new Error(`unexpected command ${name}`);
    });
    const view = render(() => (
      <BackgroundProcessPill
        items={[item(), item({ session_id: "session-2", label: "Build", command: "bun build" })]}
        commands={commands}
        onOpen={vi.fn()}
        onChanged={vi.fn()}
      />
    ));
    fireEvent.click(element<HTMLButtonElement>(view.container, ".chat__processes"));
    const panel = await waitFor(() => element<HTMLElement>(document, ".chat__processes-panel"));
    const first = element<HTMLElement>(panel, "[data-session='session-1']");
    const second = element<HTMLElement>(panel, "[data-session='session-2']");
    fireEvent.click(element<HTMLButtonElement>(first, ".process-expand"));
    await waitFor(() => expect(first.querySelector(".process-screen")).not.toBeNull());
    fireEvent.click(element<HTMLButtonElement>(second, ".process-expand"));
    await waitFor(() => expect(second.querySelector(".process-screen")).not.toBeNull());
    expect(first.querySelector(".process-screen")).toBeNull();
  });
});
