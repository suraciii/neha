// The roster's one Workspace entry: the app button in the account row opens a
// 2×2 launcher for Boards, All Tasks, Automations, and Plugins. Every test that
// visits one of those surfaces goes through the launcher the reader uses, so no
// test clicks a menu item the reader cannot see.
import { fireEvent, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";

import type { View } from "./view";

// The launcher's trigger in the roster's account row.
export function workspaceTrigger(view: View): HTMLButtonElement {
  const found =
    view.container.querySelector<HTMLButtonElement>(".roster__apps") ??
    view.baseElement.querySelector<HTMLButtonElement>(".roster__apps");
  if (!found) throw new Error("no Workspace trigger in the roster");
  return found;
}

// Opens the launcher and waits for the 2×2 menu to hold its items.
export async function openWorkspace(view: View): Promise<HTMLDivElement> {
  const trigger = await waitFor(() => workspaceTrigger(view));
  if (trigger.getAttribute("aria-expanded") !== "true") {
    flush(() => fireEvent.click(trigger));
  }
  return waitFor(() => {
    const panel = view.baseElement.querySelector<HTMLDivElement>(".roster__launcher");
    if (!panel) throw new Error("no Workspace launcher in the view");
    if (panel.querySelectorAll('[role="menuitem"]').length === 0) {
      throw new Error("the Workspace launcher holds no actions");
    }
    return panel;
  });
}

// The launcher item the test names, by what it says. The launcher must be open.
export function workspaceItem(view: View, label: string): HTMLButtonElement {
  const panel = view.baseElement.querySelector<HTMLElement>(".roster__launcher");
  if (!panel) throw new Error("the Workspace launcher is closed");
  const found = [...panel.querySelectorAll<HTMLButtonElement>('[role="menuitem"]')].find(
    (known) => known.textContent?.trim() === label,
  );
  if (!found) throw new Error(`no ${label} Workspace item`);
  return found;
}

// Opens the launcher and chooses one surface, exactly as a reader would.
export async function chooseWorkspace(view: View, label: string): Promise<void> {
  await openWorkspace(view);
  flush(() => fireEvent.click(workspaceItem(view, label)));
}
