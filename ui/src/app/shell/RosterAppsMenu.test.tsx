import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";

import { forgetShortcutLayers } from "@/shared/lib/interaction";
import RosterAppsMenu from "./RosterAppsMenu";

afterEach(() => {
  forgetShortcutLayers();
  // A portaled panel outlives the render container, so clear the body after
  // the library's own unmount.
  cleanup();
  document.body.replaceChildren();
});

// Opens the Workspace menu and returns its rows, in the order the reader sees.
async function openMenu(view: ReturnType<typeof render>): Promise<HTMLButtonElement[]> {
  const trigger = view.container.querySelector<HTMLButtonElement>(".roster__apps");
  if (!trigger) throw new Error("no Workspace trigger");
  flush(() => fireEvent.click(trigger));
  const panel = await waitFor(() => {
    const found = document.querySelector<HTMLElement>(".roster__launcher");
    if (!found) throw new Error("the Workspace menu did not open");
    return found;
  });
  return [...panel.querySelectorAll<HTMLButtonElement>('[role="menuitem"]')];
}

describe("RosterAppsMenu", () => {
  it("keeps a destination the roster cannot reach as a disabled row the keyboard skips", async () => {
    const onAllTasks = vi.fn();
    const onPlugins = vi.fn();
    const onOpenChange = vi.fn();
    const view = render(() => (
      <RosterAppsMenu
        boardsOpen={false}
        allTasksOpen={false}
        automationsOpen={false}
        libraryOpen={false}
        onAllTasks={onAllTasks}
        onPlugins={onPlugins}
        onOpenChange={onOpenChange}
      />
    ));
    const trigger = view.container.querySelector<HTMLButtonElement>(".roster__apps");
    if (!trigger) throw new Error("no Workspace trigger");

    // Boards and Automations name no way forward, so their rows stay in place
    // as disabled rows rather than disappearing from the column.
    const rows = await openMenu(view);
    expect(rows.map((row) => row.textContent?.trim())).toEqual([
      "Boards",
      "All Tasks",
      "Automations",
      "Plugins",
    ]);
    expect(rows.map((row) => row.disabled)).toEqual([true, false, true, false]);
    expect(rows[0]?.getAttribute("aria-current")).toBeNull();
    await waitFor(() => expect(onOpenChange).toHaveBeenLastCalledWith(true));
    expect(trigger.getAttribute("aria-expanded")).toBe("true");

    // Opening lands on the first reachable row, and the arrows walk past the
    // disabled ones in both directions.
    await waitFor(() => expect(document.activeElement).toBe(rows[1]));
    flush(() => fireEvent.keyDown(rows[1] as HTMLElement, { key: "ArrowDown" }));
    expect(document.activeElement).toBe(rows[3]);
    flush(() => fireEvent.keyDown(document.activeElement as HTMLElement, { key: "ArrowDown" }));
    expect(document.activeElement).toBe(rows[1]);
    flush(() => fireEvent.keyDown(document.activeElement as HTMLElement, { key: "ArrowUp" }));
    expect(document.activeElement).toBe(rows[3]);

    // A chosen row closes the menu, hands the keyboard back to the trigger,
    // and runs its own action alone.
    flush(() => fireEvent.click(rows[3] as HTMLElement));
    expect(onPlugins).toHaveBeenCalledTimes(1);
    expect(onAllTasks).not.toHaveBeenCalled();
    await waitFor(() => expect(document.querySelector(".roster__launcher")).toBeNull());
    expect(trigger.getAttribute("aria-expanded")).toBe("false");
    expect(document.activeElement).toBe(trigger);
    await waitFor(() => expect(onOpenChange).toHaveBeenLastCalledWith(false));
  });

  it("marks the view on screen on its row and on the entry", async () => {
    const view = render(() => (
      <RosterAppsMenu
        boardsOpen={false}
        allTasksOpen
        automationsOpen={false}
        libraryOpen={false}
        onPlugins={() => {}}
      />
    ));
    const trigger = view.container.querySelector<HTMLButtonElement>(".roster__apps");
    // The entry carries the selected mark while one of its views is on screen.
    expect(trigger?.getAttribute("aria-current")).toBe("page");
    expect(trigger?.classList.contains("is-active")).toBe(true);

    const rows = await openMenu(view);
    expect(rows.map((row) => row.getAttribute("aria-current"))).toEqual([null, "page", null, null]);
    expect(rows.map((row) => row.classList.contains("is-active"))).toEqual([
      false,
      true,
      false,
      false,
    ]);
    // Each row names its destination for the surface that reads it.
    expect(rows.map((row) => row.getAttribute("data-workspace-item"))).toEqual([
      "boards",
      "all-tasks",
      "automations",
      "plugins",
    ]);
  });
});
