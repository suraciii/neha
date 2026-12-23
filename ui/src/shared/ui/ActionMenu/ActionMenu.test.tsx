import { cleanup, fireEvent, render } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, describe, expect, it } from "vitest";

import { forgetShortcutLayers } from "@/shared/lib/interaction";
import ActionMenu, { type ActionMenuItem } from "./ActionMenu";

afterEach(() => {
  forgetShortcutLayers();
  cleanup();
  document.body.replaceChildren();
});

function openActionMenu(items: ActionMenuItem[]) {
  const view = render(() => <ActionMenu label="Row actions" items={items} />);
  const trigger = view.getByRole("button", { name: "Row actions" });
  fireEvent.click(trigger);
  flush();
  const panel = document.querySelector<HTMLElement>('[role="menu"]');
  if (!panel) throw new Error("no menu panel");
  return { view, panel };
}

describe("ActionMenu", () => {
  it("inserts one separator before the first danger item preceded by non-danger items", () => {
    const { panel } = openActionMenu([
      { label: "Rename", onSelect: () => undefined },
      { label: "Duplicate", onSelect: () => undefined },
      { label: "Archive", danger: true, onSelect: () => undefined },
      { label: "Delete", danger: true, onSelect: () => undefined },
    ]);

    const entries = [...panel.children].map((node) => ({
      role: node.getAttribute("role"),
      label: node.textContent?.trim() ?? "",
    }));
    expect(entries).toEqual([
      { role: "menuitem", label: "Rename" },
      { role: "menuitem", label: "Duplicate" },
      { role: "separator", label: "" },
      { role: "menuitem", label: "Archive" },
      { role: "menuitem", label: "Delete" },
    ]);
  });

  it("omits the separator when the first item is danger or no items are danger", () => {
    const dangerFirst = openActionMenu([
      { label: "Delete", danger: true, onSelect: () => undefined },
      { label: "Archive", danger: true, onSelect: () => undefined },
    ]);
    expect(dangerFirst.panel.querySelectorAll('[role="separator"]')).toHaveLength(0);
    cleanup();
    document.body.replaceChildren();

    const neutralOnly = openActionMenu([
      { label: "Rename", onSelect: () => undefined },
      { label: "Duplicate", onSelect: () => undefined },
    ]);
    expect(neutralOnly.panel.querySelectorAll('[role="separator"]')).toHaveLength(0);
  });
});
