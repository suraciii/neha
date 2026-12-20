// The roster's one Workspace entry: the button in the account row opens a
// single-column menu for Boards, All Tasks, Automations, and Plugins. Every
// test that visits one of those surfaces goes through the menu the reader
// uses, so no test clicks a menu item the reader cannot see.
import { fireEvent, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";

import type { View } from "./view";

// The Workspace menu's trigger in the roster's account row.
export function workspaceTrigger(view: View): HTMLButtonElement {
  const found =
    view.container.querySelector<HTMLButtonElement>(".roster__apps") ??
    view.baseElement.querySelector<HTMLButtonElement>(".roster__apps");
  if (!found) throw new Error("no Workspace trigger in the roster");
  return found;
}

// Opens the Workspace menu and waits for it to hold its destinations.
export async function openWorkspace(view: View): Promise<HTMLDivElement> {
  const trigger = await waitFor(() => workspaceTrigger(view));
  if (trigger.getAttribute("aria-expanded") !== "true") {
    flush(() => fireEvent.click(trigger));
  }
  return waitFor(() => {
    const panel = view.baseElement.querySelector<HTMLDivElement>(".roster__launcher");
    if (!panel) throw new Error("no Workspace menu in the view");
    if (panel.querySelectorAll('[role="menuitem"]').length === 0) {
      throw new Error("the Workspace menu holds no destinations");
    }
    return panel;
  });
}

// The menu item the test names, by what it says. The menu must be open.
export function workspaceItem(view: View, label: string): HTMLButtonElement {
  const panel = view.baseElement.querySelector<HTMLElement>(".roster__launcher");
  if (!panel) throw new Error("the Workspace menu is closed");
  const found = [...panel.querySelectorAll<HTMLButtonElement>('[role="menuitem"]')].find(
    (known) => known.textContent?.trim() === label,
  );
  if (!found) throw new Error(`no ${label} Workspace destination`);
  return found;
}

// Opens the Workspace menu and chooses one surface, exactly as a reader would.
export async function chooseWorkspace(view: View, label: string): Promise<void> {
  await openWorkspace(view);
  flush(() => fireEvent.click(workspaceItem(view, label)));
}
