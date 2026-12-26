import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { CommandResultMap, Commands } from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import { createProcessList, type ProcessListFilter } from "@/shared/lib/computers";
import {
  BackgroundProcessesPill,
  BackgroundProcessPill,
  BackgroundProcessSection,
} from "./BackgroundProcesses";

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

  it("lists running and ended processes without terminal preview controls or inspect calls", () => {
    vi.useFakeTimers({ toFake: ["Date"], now: new Date("2026-05-01T12:00:00.000Z") });
    try {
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
      expect(rows[0]?.querySelector(".process-stop")).not.toBeNull();
      // Ended row is named by its command, reports its exit code, and has no empty action bar.
      expect(rows[1]?.querySelector(".process-name")?.textContent).toBe("npm test");
      expect(rows[1]?.querySelector(".process-meta")?.textContent).toContain("Exited");
      expect(rows[1]?.querySelector(".process-meta")?.textContent).toContain("Exit code 3");
      expect(rows[1]?.querySelector(".process-icon")).toBeNull();
      expect(rows[1]?.querySelector(".process-actions")).toBeNull();
      // No inline terminal preview or wide dialog controls exist, and inspect is never called.
      expect(view.container.querySelector(".process-expand")).toBeNull();
      expect(view.container.querySelector(".process-dialog-open")).toBeNull();
      expect(commands.command).not.toHaveBeenCalled();
    } finally {
      vi.useRealTimers();
    }
  });

  it("shows another User's redacted row without inspect fields while preserving Stop", () => {
    const commands = commandOf(() => {
      throw new Error("unexpected command");
    });
    const view = render(() => (
      <BackgroundProcessSection
        items={[
          item({
            label: "Secret task",
            command: "agy --resume secret-id",
            cwd: "/workspace/secret",
            pty: true,
            can_inspect: false,
          }),
        ]}
        commands={commands}
        onChanged={vi.fn()}
      />
    ));
    const row = element<HTMLElement>(view.container, ".process-row");
    expect(row.querySelector(".process-name")?.textContent).toBe("Another user's process");
    expect(row.querySelector(".process-icon")).toBeNull();
    expect(row.querySelector(".badge")).toBeNull();
    expect(row.querySelector(".process-cwd-row")).toBeNull();
    expect(row.querySelector(".process-ref-row")).toBeNull();
    expect(row.querySelector(".process-copy")).toBeNull();
    // The Computer's owner may still stop it, which is the whole resource line.
    expect(row.querySelector(".process-stop")).not.toBeNull();
  });

  it("leaves out the action row when a process cannot be stopped or has ended", () => {
    const commands = commandOf(() => {
      throw new Error("unexpected command");
    });
    const view = render(() => (
      <BackgroundProcessSection
        items={[
          item({ session_id: "ended", status: "exited", exit_code: 0, can_stop: true }),
          item({ session_id: "denied", status: "running", can_stop: false }),
          item({
            session_id: "redacted-ended",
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
    for (const id of ["ended", "denied", "redacted-ended"]) {
      const row = element<HTMLElement>(view.container, `[data-session='${id}']`);
      expect(row.querySelector(".process-actions"), id).toBeNull();
    }
  });

  it("stops a process only after two-step confirmation", async () => {
    const onChanged = vi.fn();
    const commands = commandOf((name, args) => {
      if (name === "background_process_stop") {
        return { session_id: args?.session_id, stopped: true };
      }
      throw new Error(`unexpected command ${name}`);
    });
    const view = render(() => (
      <BackgroundProcessSection items={[item()]} commands={commands} onChanged={onChanged} />
    ));

    // The panel arms Stop first: the list stays open beside the process.
    fireEvent.click(element<HTMLButtonElement>(view.container, ".process-stop"));
    expect(commands.command).not.toHaveBeenCalledWith("background_process_stop", expect.anything());
    const confirm = await waitFor(() => {
      const found = view.container.querySelector<HTMLButtonElement>(".process-confirm-stop");
      if (!found) throw new Error("the stop control did not arm");
      return found;
    });
    fireEvent.click(confirm);
    await waitFor(() =>
      expect(commands.command).toHaveBeenCalledWith("background_process_stop", {
        computer: "p1",
        session_id: "session-1",
      }),
    );
    expect(onChanged).toHaveBeenCalled();
    expect(commands.command).not.toHaveBeenCalledWith(
      "background_process_inspect",
      expect.anything(),
    );
  });

  it("shows Notifies on exit only for running processes without a silence watch", () => {
    const commands = commandOf(() => {
      throw new Error("unexpected command");
    });
    const view = render(() => (
      <BackgroundProcessSection
        items={[
          item({
            session_id: "exit-only",
            label: "Long coding run",
            status: "running",
            watch_armed: false,
            notify_on_exit: true,
          }),
          item({
            session_id: "watched",
            label: "Watched run",
            status: "running",
            watch_armed: true,
            notify_on_exit: true,
          }),
          item({
            session_id: "detached",
            label: "Detached daemon",
            status: "running",
            watch_armed: false,
            notify_on_exit: false,
          }),
          item({
            session_id: "finished",
            label: "Finished run",
            status: "exited",
            exit_code: 0,
            watch_armed: false,
            notify_on_exit: true,
          }),
        ]}
        commands={commands}
        onChanged={vi.fn()}
      />
    ));
    expect(view.getAllByText("Notifies on exit")).toHaveLength(1);
    expect(view.getByText("Long coding run")).toBeTruthy();
  });
});

describe("BackgroundProcessSection refreshes", () => {
  function listCalls(command: ReturnType<typeof vi.fn>) {
    return command.mock.calls.filter(([name]) => name === "background_process_list").length;
  }

  it("keeps an armed Stop and its focus across a refresh", async () => {
    let sessions = [item()];
    const command = vi.fn(async (name: string) => {
      if (name === "background_process_list") return { sessions };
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

    sessions = [item({ label: "Dev server (renamed)" })];
    fireEvent.click(element<HTMLButtonElement>(view.container, ".list-refresh"));
    await waitFor(() => expect(listCalls(command)).toBe(2));

    // The same confirmation control is still in the document, focused, and the
    // row is still armed: a remount would drop both.
    expect(view.container.querySelector(".process-name")?.textContent).toBe("Dev server (renamed)");
    expect(document.contains(cancel)).toBe(true);
    expect(document.activeElement).toBe(cancel);
    expect(view.container.querySelector(".process-confirm-stop")).not.toBeNull();
  });

  it("updates a row in place on a live exit wake without inspecting output", async () => {
    let sessions = [item()];
    const command = vi.fn(async (name: string) => {
      if (name === "background_process_list") return { sessions };
      throw new Error(`unexpected command ${name}`);
    });
    const commands = { command } as unknown as Commands;
    const view = render(() => (
      <ActivityHarness commands={commands} filter={() => ({ computer: "p1" })} />
    ));

    await waitFor(() => expect(view.container.querySelector(".process-stop")).not.toBeNull());

    vi.useFakeTimers();
    try {
      sessions = [item({ status: "exited", exit_code: 0 })];
      commands.onBackgroundProcessesChanged?.("p1");
      await vi.advanceTimersByTimeAsync(200);
      flush();
    } finally {
      vi.useRealTimers();
    }
    expect(view.container.querySelector(".process-meta")?.textContent).toContain("Exited");
    expect(view.container.querySelector(".process-meta")?.textContent).toContain("Exit code 0");
    expect(view.container.querySelector(".process-stop")).toBeNull();
    expect(view.container.querySelector(".process-actions")).toBeNull();
    expect(command).not.toHaveBeenCalledWith("background_process_inspect", expect.anything());
  });

  it("drops inspect fields in place when inspect permission is revoked on refresh", async () => {
    let sessions = [
      item({
        label: undefined,
        command: "dsh --profile headless --session-id session-abc",
      }),
    ];
    const command = vi.fn(async (name: string) => {
      if (name === "background_process_list") return { sessions };
      throw new Error(`unexpected command ${name}`);
    });
    const commands = { command } as unknown as Commands;
    const view = render(() => (
      <ActivityHarness commands={commands} filter={() => ({ computer: "p1" })} />
    ));
    const row = await waitFor(() =>
      element<HTMLElement>(view.container, "[data-session='session-1']"),
    );
    expect(row.querySelector(".badge")?.textContent).toBe("dsh");
    expect(row.querySelector(".process-ref-row .process-copy")).not.toBeNull();

    // Revoked in place with stale inspect fields still attached: nothing
    // beyond the resource line and Stop may remain.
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
    await waitFor(() =>
      expect(row.querySelector(".process-name")?.textContent).toBe("Another user's process"),
    );
    expect(row.querySelector(".process-icon")).toBeNull();
    expect(row.querySelector(".badge")).toBeNull();
    expect(row.querySelector(".process-cwd-row")).toBeNull();
    expect(row.querySelector(".process-ref-row")).toBeNull();
    expect(row.querySelector(".process-copy")).toBeNull();
    expect(row.querySelector(".process-stop")).not.toBeNull();
  });

  it("coalesces a batch of wakes and ignores another Computer's", async () => {
    const command = vi.fn(async (name: string) => {
      if (name === "background_process_list") return { sessions: [item()] };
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
      if (name === "background_process_stop") {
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
    expect(panel.querySelector(".process-expand")).toBeNull();
    expect(panel.querySelector(".process-dialog-open")).toBeNull();

    // The quick list arms Stop first, like every other surface, so a phone
    // press cannot end a long-running process by accident.
    fireEvent.click(element<HTMLButtonElement>(panel, ".process-stop"));
    expect(commands.command).not.toHaveBeenCalledWith("background_process_stop", expect.anything());
    const confirm = await waitFor(() => {
      const found = panel.querySelector<HTMLButtonElement>(".process-confirm-stop");
      if (!found) throw new Error("the stop control did not arm");
      return found;
    });
    fireEvent.click(confirm);
    await waitFor(() =>
      expect(commands.command).toHaveBeenCalledWith("background_process_stop", {
        computer: "p1",
        session_id: "session-1",
      }),
    );
    expect(onChanged).toHaveBeenCalled();
    expect(commands.command).not.toHaveBeenCalledWith(
      "background_process_inspect",
      expect.anything(),
    );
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
    expect(panel.querySelector(".process-actions")).toBeNull();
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
    expect(panel.querySelector(".process-actions")).toBeNull();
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

  it("closes the open popover when resetKey changes", async () => {
    const [resetKey, setResetKey] = createSignal("chat-a");
    const commands = commandOf(() => {
      throw new Error("unexpected command");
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
    await waitFor(() => expect(document.querySelector(".chat__processes-panel")).not.toBeNull());

    setResetKey("chat-b");
    await waitFor(() => expect(document.querySelector(".chat__processes-panel")).toBeNull());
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
    expect(commands.command).not.toHaveBeenCalledWith("background_process_stop", expect.anything());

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
    expect(commands.command).not.toHaveBeenCalledWith("background_process_stop", expect.anything());
  });
});

describe("coding agent rows and copy actions", () => {
  it("shows the tool badge and copies the directory, session ID, and resume commands", async () => {
    const writeText = vi.fn(async () => {});
    setClipboard(writeText);
    const commands = commandOf(() => {
      throw new Error("unexpected command");
    });
    const view = render(() => (
      <BackgroundProcessSection
        items={[
          item({
            session_id: "session-dsh",
            label: undefined,
            command: "dsh --profile headless --session-id session-abc",
          }),
          item({
            session_id: "session-agy",
            label: undefined,
            command: 'agy --resume conv-42 -p "fix tests"',
          }),
          item({
            session_id: "session-oc",
            label: undefined,
            command: 'opencode run --standalone --format json --auto -s ses_fix_auth "task"',
          }),
        ]}
        commands={commands}
        onChanged={vi.fn()}
      />
    ));

    const dshRow = element<HTMLElement>(view.container, "[data-session='session-dsh']");
    expect(dshRow.querySelector(".process-head .badge")?.textContent).toBe("dsh");
    expect(dshRow.querySelector(".process-ref")?.textContent).toBe("Session session-abc");
    expect(dshRow.querySelector(".process-ref-row .process-copy")?.getAttribute("aria-label")).toBe(
      "Copy session ID",
    );

    fireEvent.click(element<HTMLButtonElement>(dshRow, ".process-cwd-row .process-copy"));
    await waitFor(() => expect(writeText).toHaveBeenCalledWith("/workspace/neha/ui"));
    fireEvent.click(element<HTMLButtonElement>(dshRow, ".process-ref-row .process-copy"));
    await waitFor(() => expect(writeText).toHaveBeenLastCalledWith("session-abc"));

    const agyRow = element<HTMLElement>(view.container, "[data-session='session-agy']");
    expect(agyRow.querySelector(".process-head .badge")?.textContent).toBe("Antigravity");
    expect(agyRow.querySelector(".process-ref")?.textContent).toBe("Session conv-42");
    expect(agyRow.querySelector(".process-ref-row .process-copy")?.getAttribute("aria-label")).toBe(
      "Copy resume command",
    );
    fireEvent.click(element<HTMLButtonElement>(agyRow, ".process-ref-row .process-copy"));
    await waitFor(() => expect(writeText).toHaveBeenLastCalledWith("agy --resume conv-42"));

    const ocRow = element<HTMLElement>(view.container, "[data-session='session-oc']");
    expect(ocRow.querySelector(".process-head .badge")?.textContent).toBe("OpenCode");
    expect(ocRow.querySelector(".process-ref")?.textContent).toBe("Session ses_fix_auth");
    fireEvent.click(element<HTMLButtonElement>(ocRow, ".process-ref-row .process-copy"));
    await waitFor(() => expect(writeText).toHaveBeenLastCalledWith("opencode -s ses_fix_auth"));
  });

  it("prefers the backend's tool and session over the command line", () => {
    const commands = commandOf(() => {
      throw new Error("unexpected command");
    });
    const view = render(() => (
      <BackgroundProcessSection
        items={[
          item({
            session_id: "session-wrapped",
            label: undefined,
            // The starter passed the whole prompt through a wrapper: the
            // command line names no tool, but the Space recognized one.
            command: "node run-agent.mjs --task-file /tmp/task.txt",
            agent_tool: "codex",
            agent_session_id: "thread-from-stream",
          }),
        ]}
        commands={commands}
        onChanged={vi.fn()}
      />
    ));
    const row = element<HTMLElement>(view.container, "[data-session='session-wrapped']");
    expect(row.querySelector(".process-head .badge")?.textContent).toBe("Codex");
    expect(row.querySelector(".process-ref")?.textContent).toBe("Session thread-from-stream");
    expect(row.querySelector(".process-ref-row .process-copy")?.getAttribute("aria-label")).toBe(
      "Copy resume command",
    );
  });

  it("names copied and failed copy actions on the copy button", async () => {
    const writeText = vi.fn(async () => {});
    setClipboard(writeText);
    const commands = commandOf(() => {
      throw new Error("unexpected command");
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
    expect(cwdCopy.getAttribute("title")).toBeNull();
    fireEvent.click(cwdCopy);
    await waitFor(() => expect(cwdCopy.getAttribute("aria-label")).toBe("Copied"));
    expect(cwdCopy.getAttribute("title")).toBeNull();
    expect(cwdCopy.getAttribute("data-state")).toBe("copied");

    writeText.mockRejectedValueOnce(new Error("clipboard denied"));
    fireEvent.click(cwdCopy);
    await waitFor(() => expect(cwdCopy.getAttribute("aria-label")).toBe("Copy failed"));
    expect(cwdCopy.getAttribute("title")).toBeNull();
    expect(cwdCopy.getAttribute("data-state")).toBe("failed");
  });
});

describe("ProcessStop safeguards", () => {
  it("keeps an in-flight stop armed when Escape is pressed", async () => {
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
      <BackgroundProcessSection items={[item()]} commands={commands} onChanged={vi.fn()} />
    ));
    fireEvent.click(element<HTMLButtonElement>(view.container, ".process-stop"));
    const confirm = await waitFor(() =>
      element<HTMLButtonElement>(view.container, ".process-confirm-stop"),
    );
    fireEvent.click(confirm);
    await waitFor(() =>
      expect(commands.command).toHaveBeenCalledWith("background_process_stop", {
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
      if (name === "background_process_stop") {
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
      if (name === "background_process_stop") throw new Error("stop failed");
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

  it("scopes Escape to the armed Stop so outside focus keeps its own Escape", async () => {
    const commands = commandOf(() => {
      throw new Error("unexpected command");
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
    const cancel = await waitFor(() =>
      element<HTMLButtonElement>(view.container, ".process-cancel"),
    );
    await waitFor(() => expect(document.activeElement).toBe(cancel));

    const elsewhere = element<HTMLButtonElement>(view.container, ".elsewhere");
    elsewhere.focus();
    const outer = vi.fn();
    document.addEventListener("keydown", outer);
    try {
      const event = new KeyboardEvent("keydown", {
        key: "Escape",
        bubbles: true,
        cancelable: true,
      });
      elsewhere.dispatchEvent(event);
      expect(event.defaultPrevented).toBe(false);
      expect(outer).toHaveBeenCalled();
    } finally {
      document.removeEventListener("keydown", outer);
    }
    expect(view.container.querySelector(".process-confirm-stop")).not.toBeNull();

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

describe("conversation entries", () => {
  const snapshot = (session: string) => ({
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
  });

  it("offers the conversation only on an inspectable coding agent row", () => {
    const commands = commandOf(() => {
      throw new Error("unexpected command");
    });
    const view = render(() => (
      <BackgroundProcessSection
        items={[
          item({ session_id: "agent-dsh", command: "dsh --profile headless" }),
          item({
            session_id: "agent-backend",
            label: undefined,
            command: "node run-agent.mjs",
            agent_tool: "claude",
          }),
          item({
            session_id: "agent-ended",
            command: "codex resume thread-1",
            status: "exited",
            exit_code: 0,
            can_stop: false,
          }),
          item({ session_id: "ordinary", label: "Dev server", command: "bun dev" }),
          item({
            session_id: "redacted",
            can_inspect: false,
            can_stop: false,
            command: "claude --resume secret",
          }),
        ]}
        commands={commands}
        onChanged={vi.fn()}
      />
    ));
    for (const id of ["agent-dsh", "agent-backend", "agent-ended"]) {
      const row = element<HTMLElement>(view.container, `[data-session='${id}']`);
      const entry = row.querySelector(".process-actions .coding-conv-entry");
      expect(entry?.textContent, id).toBe("Coding chat");
      expect(entry?.querySelector("use")?.getAttribute("href"), id).toBe("/sprite.svg#i-coding");
      // The row itself is never a nested button around its own controls.
      expect(row.querySelector("button > button"), id).toBeNull();
    }
    for (const id of ["ordinary", "redacted"]) {
      const row = element<HTMLElement>(view.container, `[data-session='${id}']`);
      expect(row.querySelector(".coding-conv-entry"), id).toBeNull();
    }
    // Opening the view is a reader's action, never a background read.
    expect(commands.command).not.toHaveBeenCalled();
  });

  it("opens the conversation from a row without any inspect request of its own", async () => {
    const commands = commandOf((name) => {
      if (name === "background_process_inspect") return snapshot("agent-dsh");
      throw new Error(`unexpected command ${name}`);
    });
    const view = render(() => (
      <BackgroundProcessSection
        items={[item({ session_id: "agent-dsh", command: "dsh --profile headless" })]}
        commands={commands}
        onChanged={vi.fn()}
      />
    ));
    fireEvent.click(
      element<HTMLButtonElement>(view.container, ".process-actions .coding-conv-entry"),
    );
    const dialog = await waitFor(() => element<HTMLElement>(document, ".coding-conv"));
    expect(dialog).toBeTruthy();
    await waitFor(() =>
      expect(commands.command).toHaveBeenCalledWith("background_process_inspect", {
        computer: "p1",
        session_id: "agent-dsh",
        view: "conversation",
      }),
    );
  });

  it("closes the quick list before the conversation opens, and returns focus to the pill", async () => {
    const commands = commandOf((name) => {
      if (name === "background_process_inspect") return snapshot("agent-dsh");
      throw new Error(`unexpected command ${name}`);
    });
    const view = render(() => (
      <BackgroundProcessPill
        items={[item({ session_id: "agent-dsh", command: "dsh --profile headless" })]}
        commands={commands}
        onOpen={vi.fn()}
        onChanged={vi.fn()}
      />
    ));
    const trigger = element<HTMLButtonElement>(view.container, ".chat__processes");
    fireEvent.click(trigger);
    const panel = await waitFor(() => element<HTMLElement>(document, ".chat__processes-panel"));
    fireEvent.click(element<HTMLButtonElement>(panel, ".coding-conv-entry"));
    // The quick list closes in the same press that opens the reading dialog.
    flush();
    expect(document.querySelector(".chat__processes-panel")).toBeNull();
    const dialog = await waitFor(() => element<HTMLElement>(document.body, ".coding-conv"));
    expect(dialog).toBeTruthy();

    fireEvent.click(element<HTMLButtonElement>(dialog, ".dialog__close"));
    await waitFor(() => expect(document.querySelector(".coding-conv")).toBeNull());
    // The keyboard comes back to the control that opened the quick list.
    await waitFor(() => expect(document.activeElement).toBe(trigger));
  });

  it("closes an open conversation when the quick list moves to another Chat", async () => {
    const commands = commandOf((name) => {
      if (name === "background_process_inspect") return snapshot("agent-dsh");
      throw new Error(`unexpected command ${name}`);
    });
    const [resetKey, setResetKey] = createSignal("chat-1");
    const view = render(() => (
      <BackgroundProcessPill
        items={[item({ session_id: "agent-dsh", command: "dsh --profile headless" })]}
        commands={commands}
        onOpen={vi.fn()}
        onChanged={vi.fn()}
        resetKey={resetKey()}
      />
    ));
    fireEvent.click(element<HTMLButtonElement>(view.container, ".chat__processes"));
    const panel = await waitFor(() => element<HTMLElement>(document, ".chat__processes-panel"));
    fireEvent.click(element<HTMLButtonElement>(panel, ".coding-conv-entry"));
    await waitFor(() => expect(document.querySelector(".coding-conv")).toBeTruthy());

    // The next Chat's pill must not show the conversation of the list it
    // replaced.
    setResetKey("chat-2");
    await waitFor(() => expect(document.querySelector(".coding-conv")).toBeNull());
  });
});
