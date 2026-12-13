import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import type { CommandResultMap, Commands } from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import { BackgroundProcessPill, BackgroundProcessSection } from "./BackgroundProcesses";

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

afterEach(() => {
  cleanup();
  flush(() => setLocale("en-US"));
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
        (button) => button.textContent === "Show terminal",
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

    // The header's quick list stops in one press: it is already the narrow,
    // deliberate surface for that process.
    fireEvent.click(element<HTMLButtonElement>(panel, ".process-stop"));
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
});
