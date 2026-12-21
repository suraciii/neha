import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import { t as copy } from "@/shared/i18n";
import RosterNewMenu from "./RosterNewMenu";

afterEach(() => {
  cleanup();
  document.body.replaceChildren();
});

describe("RosterNewMenu", () => {
  it("reports closed when the trigger is hidden", async () => {
    const [naming, setNaming] = createSignal(false);
    const onOpenChange = vi.fn();
    const view = render(() => (
      <RosterNewMenu
        canCreateBot
        naming={naming()}
        onNewBot={() => {}}
        onOpenChange={onOpenChange}
      />
    ));

    fireEvent.click(view.container.querySelector(".roster__new") as HTMLButtonElement);
    await waitFor(() => expect(onOpenChange).toHaveBeenLastCalledWith(true));

    setNaming(true);
    await waitFor(() => expect(onOpenChange).toHaveBeenLastCalledWith(false));

    view.unmount();
  });

  it("keeps New Bot as a disabled item with its reason and keeps the trigger visible", async () => {
    const onNewBot = vi.fn();
    const view = render(() => (
      <RosterNewMenu
        canCreateBot={false}
        modelsLoaded
        createBotBlockedReason="Set a Space default Model first"
        naming={false}
        onNewBot={onNewBot}
      />
    ));
    const trigger = view.container.querySelector<HTMLButtonElement>(".roster__new");
    if (!trigger) throw new Error("no New trigger");
    flush(() => fireEvent.click(trigger));
    const item = await waitFor(() => {
      const found = document.querySelector<HTMLButtonElement>('[role="menuitem"]');
      if (!found) throw new Error("no menu item");
      return found;
    });
    expect(item.getAttribute("aria-disabled")).toBe("true");
    expect(item.getAttribute("aria-keyshortcuts")).toBeNull();
    expect(item.textContent).toContain("New Bot");
    expect(item.textContent).toContain("Set a Space default Model first");
    flush(() => fireEvent.click(item));
    expect(onNewBot).not.toHaveBeenCalled();
    // A refused press keeps the menu open so the reason stays readable.
    expect(document.querySelector(".action-menu")).toBeTruthy();
  });

  it("does not name a reason while the workspace's Models are still loading", () => {
    const view = render(() => (
      <RosterNewMenu canCreateBot={false} naming={false} onNewBot={() => {}} />
    ));
    expect(view.container.querySelector(".roster__new")).toBeNull();
  });

  it("disables New Group and New Board with the same reason when no Bot can be created", async () => {
    const onNewBot = vi.fn();
    const onCreateGroup = vi.fn();
    const onCreateBoard = vi.fn();
    const view = render(() => (
      <RosterNewMenu
        canCreateBot={false}
        modelsLoaded
        createBotBlockedReason="Set a Space default Model first"
        onCreateGroup={onCreateGroup}
        onCreateBoard={onCreateBoard}
        naming={false}
        onNewBot={onNewBot}
      />
    ));
    const trigger = view.container.querySelector<HTMLButtonElement>(".roster__new");
    if (!trigger) throw new Error("no New trigger");
    flush(() => fireEvent.click(trigger));
    await waitFor(() => expect(document.querySelectorAll('[role="menuitem"]').length).toBe(3));
    const items = [...document.querySelectorAll<HTMLButtonElement>('[role="menuitem"]')];
    for (const name of ["New Group", "New Board"]) {
      const item = items.find((known) => known.textContent?.includes(name));
      if (!item) throw new Error(`no ${name} item`);
      expect(item.getAttribute("aria-disabled")).toBe("true");
      expect(item.textContent).toContain("Set a Space default Model first");
      flush(() => fireEvent.click(item));
    }
    expect(onNewBot).not.toHaveBeenCalled();
    expect(onCreateGroup).not.toHaveBeenCalled();
    expect(onCreateBoard).not.toHaveBeenCalled();
    // A refused press keeps the menu open so the reason stays readable.
    expect(document.querySelector(".action-menu")).toBeTruthy();
  });

  it("hides New Group and New Board until the workspace's Models have loaded", () => {
    const view = render(() => (
      <RosterNewMenu
        canCreateBot={false}
        onCreateGroup={() => {}}
        onCreateBoard={() => {}}
        naming={false}
        onNewBot={() => {}}
      />
    ));
    expect(view.container.querySelector(".roster__new")).toBeNull();
  });

  it("names what a Group and a Board are for while creation is available", async () => {
    const onNewBot = vi.fn();
    const onCreateGroup = vi.fn();
    const onCreateBoard = vi.fn();
    const view = render(() => (
      <RosterNewMenu
        canCreateBot
        modelsLoaded
        onCreateGroup={onCreateGroup}
        onCreateBoard={onCreateBoard}
        naming={false}
        onNewBot={onNewBot}
      />
    ));
    const trigger = view.container.querySelector<HTMLButtonElement>(".roster__new");
    if (!trigger) throw new Error("no New trigger");
    flush(() => fireEvent.click(trigger));
    await waitFor(() => expect(document.querySelectorAll('[role="menuitem"]').length).toBe(3));
    const items = [...document.querySelectorAll<HTMLButtonElement>('[role="menuitem"]')];
    const group = items.find((known) => known.textContent?.includes("New Group"));
    const board = items.find((known) => known.textContent?.includes("New Board"));
    if (!group || !board) throw new Error("no Group or Board item");
    expect(group.textContent).toContain(copy("roster.new.groupHint"));
    expect(board.textContent).toContain(copy("roster.new.boardHint"));
    flush(() => fireEvent.click(group));
    expect(onCreateGroup).toHaveBeenCalledTimes(1);
    flush(() => fireEvent.click(trigger));
    await waitFor(() => expect(document.querySelectorAll('[role="menuitem"]').length).toBe(3));
    const boardAgain = [...document.querySelectorAll<HTMLButtonElement>('[role="menuitem"]')].find(
      (known) => known.textContent?.includes("New Board"),
    );
    if (!boardAgain) throw new Error("no Board item after reopening");
    flush(() => fireEvent.click(boardAgain));
    expect(onCreateBoard).toHaveBeenCalledTimes(1);
  });
});
