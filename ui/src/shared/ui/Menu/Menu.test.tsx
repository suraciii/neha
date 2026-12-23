import { cleanup, fireEvent, render } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";

import { closeShortcutLayer, forgetShortcutLayers } from "@/shared/lib/interaction";
import { type MenuCloseReason, MenuItem, MenuPanel, MenuSeparator } from "@/shared/ui/Menu";

afterEach(() => {
  forgetShortcutLayers();
  // A portaled panel outlives the render container, so clear the body after
  // the library's own unmount.
  cleanup();
  document.body.replaceChildren();
});

// Let the panel's post-mount focus microtask run without a wall-clock wait.
async function settle(): Promise<void> {
  await Promise.resolve();
  await Promise.resolve();
}

function activeLabel(): string | undefined {
  return document.activeElement?.textContent?.trim();
}

// A menu that starts open over its own trigger, with one refused item, one
// link, and one ordinary action to choose. The trigger records what the menu
// looked like when the keyboard came back to it.
function openMenu(options: { refuseAll?: boolean } = {}) {
  const chosen = vi.fn();
  const closed = vi.fn<(reason: MenuCloseReason) => void>();
  const [anchor, setAnchor] = createSignal<HTMLButtonElement>();
  const [open, setOpen] = createSignal(true);
  let menuOpenOnFocus: boolean | null = null;
  let menuPresentOnFocus: boolean | null = null;

  const view = render(() => (
    <div>
      <button
        ref={setAnchor}
        type="button"
        aria-expanded={open() ? "true" : "false"}
        onClick={() => setOpen(!open())}
        onFocus={() => {
          menuOpenOnFocus = open();
          menuPresentOnFocus = document.querySelector("[role='menuitem']") !== null;
        }}
      >
        More
      </button>
      <button type="button">Other</button>
      <MenuPanel
        anchor={anchor()}
        open={open()}
        label="Actions"
        onClose={(reason) => {
          closed(reason);
          setOpen(false);
        }}
      >
        <MenuItem label="Rename" disabled={options.refuseAll} onSelect={chosen} />
        <MenuItem label="Disabled" disabled />
        <MenuItem label="Docs" href="/docs" disabled={options.refuseAll} />
      </MenuPanel>
    </div>
  ));
  const trigger = view.getByText("More") as HTMLButtonElement;
  return {
    trigger,
    chosen,
    closed,
    focusSeen: () => ({ open: menuOpenOnFocus, present: menuPresentOnFocus }),
  };
}

describe("the menu panel", () => {
  it("keeps focus on a chosen item when its owner keeps the menu open", async () => {
    const chosen = vi.fn();
    const [anchor, setAnchor] = createSignal<HTMLButtonElement>();
    render(() => (
      <div>
        <button ref={setAnchor} type="button">
          More
        </button>
        <MenuPanel
          anchor={anchor()}
          open={true}
          label="Actions"
          retainFocusOnSelect
          onClose={() => {
            // The owner refuses the close so the refusal can stay on screen.
          }}
        >
          <MenuItem label="Mute" onSelect={chosen} />
        </MenuPanel>
      </div>
    ));
    await settle();
    const item = document.querySelector<HTMLElement>("[role='menuitem']");
    if (!item) throw new Error("no menu item");
    expect(document.activeElement).toBe(item);

    flush(() => fireEvent.click(item));
    expect(chosen).toHaveBeenCalledTimes(1);
    expect(document.activeElement).toBe(item);
  });

  it("keeps focus on an item that turns unavailable while its request settles", async () => {
    const chosen = vi.fn();
    const [anchor, setAnchor] = createSignal<HTMLButtonElement>();
    const [busy, setBusy] = createSignal(false);
    render(() => (
      <div>
        <button ref={setAnchor} type="button">
          More
        </button>
        <MenuPanel anchor={anchor()} open={true} label="Actions" onClose={() => undefined}>
          <MenuItem label="Mute" ariaDisabled={busy()} onSelect={chosen} />
        </MenuPanel>
      </div>
    ));
    await settle();
    const item = document.querySelector<HTMLButtonElement>("[role='menuitem']");
    if (!item) throw new Error("no menu item");
    expect(document.activeElement).toBe(item);

    flush(() => setBusy(true));
    // A native disabled button would drop the keyboard to the document body
    // in a real browser; the busy guard keeps it on the item.
    expect(item.hasAttribute("disabled")).toBe(false);
    expect(item.getAttribute("aria-disabled")).toBe("true");
    expect(document.activeElement).toBe(item);
    flush(() => fireEvent.click(item));
    expect(chosen).not.toHaveBeenCalled();

    flush(() => setBusy(false));
    flush(() => fireEvent.click(item));
    expect(chosen).toHaveBeenCalledTimes(1);
  });

  it("opens on its first enabled item and walks the enabled items", async () => {
    openMenu();
    await settle();
    expect(activeLabel()).toBe("Rename");

    // The refused row is skipped rather than announced as a stop.
    fireEvent.keyDown(document.activeElement as Element, { key: "ArrowDown" });
    expect(activeLabel()).toBe("Docs");
    fireEvent.keyDown(document.activeElement as Element, { key: "ArrowDown" });
    expect(activeLabel()).toBe("Rename");
    fireEvent.keyDown(document.activeElement as Element, { key: "ArrowUp" });
    expect(activeLabel()).toBe("Docs");
    fireEvent.keyDown(document.activeElement as Element, { key: "Home" });
    expect(activeLabel()).toBe("Rename");
    fireEvent.keyDown(document.activeElement as Element, { key: "End" });
    expect(activeLabel()).toBe("Docs");
  });

  it("announces a checked choice as a radio menuitem and keeps ordinary items menuitems", async () => {
    const chosen = vi.fn();
    const [checked, setChecked] = createSignal(true);
    render(() => (
      <MenuPanel open={true} label="Roles" onClose={() => undefined}>
        <MenuItem
          label="Read"
          ariaLabel="Read access"
          checked={checked()}
          iconEnd="check"
          onSelect={chosen}
        />
        <MenuItem label="Post" checked={false} onSelect={chosen} />
        <MenuItem label="Rename" onSelect={chosen} />
      </MenuPanel>
    ));
    await settle();
    const items = [...document.querySelectorAll<HTMLElement>(".action-menu__item")];
    const read = items.find((item) => item.textContent === "Read");
    const post = items.find((item) => item.textContent === "Post");
    const rename = items.find((item) => item.textContent === "Rename");
    if (!read || !post || !rename) throw new Error("missing menu item");
    expect(read.getAttribute("role")).toBe("menuitemradio");
    expect(read.getAttribute("aria-checked")).toBe("true");
    expect(read.getAttribute("aria-label")).toBe("Read access");
    expect(read.querySelector("svg")?.getAttribute("aria-hidden")).toBe("true");
    expect(read.querySelector("svg use")?.getAttribute("href")).toBe("/sprite.svg#i-check");
    expect(post.getAttribute("role")).toBe("menuitemradio");
    expect(post.getAttribute("aria-checked")).toBe("false");
    expect(post.querySelector("svg use")).toBeNull();
    expect(rename.getAttribute("role")).toBe("menuitem");
    expect(rename.hasAttribute("aria-checked")).toBe(false);

    setChecked(false);
    flush();
    expect(read.getAttribute("role")).toBe("menuitemradio");
    expect(read.getAttribute("aria-checked")).toBe("false");

    // The keyboard opens on the first radio choice and selects it.
    expect(activeLabel()).toBe("Read");
    fireEvent.keyDown(document.activeElement as Element, { key: "ArrowDown" });
    expect(activeLabel()).toBe("Post");
    fireEvent.click(document.activeElement as Element);
    expect(chosen).toHaveBeenCalledTimes(1);
  });

  it("toggles a switch in place and keeps it in the keyboard walk", async () => {
    const toggled = vi.fn();
    const closed = vi.fn();
    const [checked, setChecked] = createSignal(false);
    const [busy, setBusy] = createSignal(false);
    render(() => (
      <MenuPanel open={true} label="Options" onClose={closed}>
        <MenuItem label="Rename" />
        <MenuItem
          label="Board notifications"
          toggle
          checked={checked()}
          ariaDisabled={busy()}
          onSelect={() => {
            setChecked(!checked());
            toggled();
          }}
        />
      </MenuPanel>
    ));
    await settle();
    const item = document.querySelector<HTMLButtonElement>("[role='menuitemcheckbox']");
    if (!item) throw new Error("no menu switch");
    expect(item.textContent).toBe("Board notifications");
    expect(item.getAttribute("aria-checked")).toBe("false");
    expect(item.querySelector(".action-menu__switch")?.getAttribute("aria-hidden")).toBe("true");
    expect(item.querySelector(".switch__track .switch__thumb")).toBeTruthy();
    expect(item.querySelector(".switch__track")?.getAttribute("data-state")).toBe("off");

    // Arrow keys reach the switch like any other enabled menu operation.
    expect(activeLabel()).toBe("Rename");
    fireEvent.keyDown(document.activeElement as Element, { key: "ArrowDown" });
    expect(document.activeElement).toBe(item);

    flush(() => fireEvent.click(item));
    expect(toggled).toHaveBeenCalledTimes(1);
    expect(closed).not.toHaveBeenCalled();
    expect(document.querySelector("[role='menu']")).toBeTruthy();
    expect(item.getAttribute("aria-checked")).toBe("true");
    expect(item.querySelector(".switch__track")?.getAttribute("data-state")).toBe("on");
    expect(document.activeElement).toBe(item);

    // A busy switch refuses its choice without dropping the keyboard.
    flush(() => setBusy(true));
    expect(item.getAttribute("aria-disabled")).toBe("true");
    expect(item.hasAttribute("disabled")).toBe(false);
    flush(() => fireEvent.click(item));
    expect(toggled).toHaveBeenCalledTimes(1);
    expect(document.activeElement).toBe(item);
  });

  it("walks enabled radio choices beside ordinary menu items", async () => {
    render(() => (
      <MenuPanel open={true} label="Roles" onClose={() => undefined}>
        <MenuItem label="Rename" />
        <MenuItem label="Read" checked />
        <MenuItem label="Locked" checked={false} disabled />
        <MenuItem label="Post" checked={false} />
        <MenuItem label="Delete" disabled />
      </MenuPanel>
    ));
    await settle();
    expect(activeLabel()).toBe("Rename");
    fireEvent.keyDown(document.activeElement as Element, { key: "ArrowDown" });
    expect(activeLabel()).toBe("Read");
    fireEvent.keyDown(document.activeElement as Element, { key: "ArrowDown" });
    expect(activeLabel()).toBe("Post");
    fireEvent.keyDown(document.activeElement as Element, { key: "ArrowDown" });
    expect(activeLabel()).toBe("Rename");
    fireEvent.keyDown(document.activeElement as Element, { key: "End" });
    expect(activeLabel()).toBe("Post");
    fireEvent.keyDown(document.activeElement as Element, { key: "Home" });
    expect(activeLabel()).toBe("Rename");
    fireEvent.keyDown(document.activeElement as Element, { key: "ArrowUp" });
    expect(activeLabel()).toBe("Post");
  });

  it("closes before it gives the keyboard back on Escape", async () => {
    const { trigger, closed, focusSeen } = openMenu();
    await settle();

    expect(closeShortcutLayer()).toBe(true);
    await settle();
    expect(closed).toHaveBeenCalledWith("escape");
    expect(document.activeElement).toBe(trigger);
    // The trigger hears the focus with the menu already shut.
    expect(focusSeen()).toEqual({ open: false, present: false });
  });

  it("stays open when its own trigger takes the keyboard, and closes on the press", async () => {
    const { trigger, closed } = openMenu();
    await settle();

    // A real press focuses the trigger before its click toggles the menu, so
    // the panel hears a focus-out whose relatedTarget is the trigger itself.
    // That is not the User leaving the menu: closing here would fight the
    // press that is about to close it.
    expect(document.activeElement?.getAttribute("role")).toBe("menuitem");
    trigger.focus();
    expect(closed).not.toHaveBeenCalled();
    expect(document.querySelector("[role='menuitem']")).toBeTruthy();

    fireEvent.click(trigger);
    await settle();
    expect(document.querySelector("[role='menuitem']")).toBeNull();
    expect(trigger.getAttribute("aria-expanded")).toBe("false");
  });

  it("keeps the keyboard on the control a press outside chose", async () => {
    const { closed } = openMenu();
    await settle();
    const other = document.querySelectorAll<HTMLElement>("button")[1];
    if (!other) throw new Error("no second control");
    other.focus();

    fireEvent.pointerDown(other);
    expect(closed).toHaveBeenCalledWith("outside");
    expect(document.activeElement).toBe(other);
  });

  it("moves Tab from the trigger, not from the portaled panel", async () => {
    openMenu();
    await settle();

    fireEvent.keyDown(document.activeElement as Element, { key: "Tab" });
    await settle();
    // The panel lives at the end of the body, so the browser's own Tab would
    // leave the trigger's neighbourhood; the panel walks the document instead.
    expect(document.activeElement).toBe(document.querySelectorAll<HTMLElement>("button")[1]);
  });

  it("closes before it acts and leaves the trigger as the opener", async () => {
    const { trigger, chosen, closed } = openMenu();
    await settle();
    let focusAtChoose: Element | null = null;

    chosen.mockImplementation(() => {
      focusAtChoose = document.activeElement;
    });
    fireEvent.click(document.activeElement as Element);

    expect(closed).toHaveBeenCalledWith("select");
    expect(chosen).toHaveBeenCalledTimes(1);
    expect(focusAtChoose).toBe(trigger);
    // The handler that closes the menu runs in the same event, so the panel's
    // own DOM settles right after it; the keyboard is already on the trigger.
    await settle();
    expect(document.querySelector("[role='menuitem']")).toBeNull();
    expect(document.activeElement).toBe(trigger);
  });

  it("takes the keyboard itself when every item is refused", async () => {
    const { closed } = openMenu({ refuseAll: true });
    await settle();
    expect(document.activeElement?.getAttribute("role")).toBe("menu");

    fireEvent.keyDown(document.activeElement as Element, { key: "Tab" });
    await settle();
    expect(closed).toHaveBeenCalledWith("tab");
    expect(activeLabel()).toBe("Other");
  });

  it("renders a link as a menu item without a button", async () => {
    openMenu();
    await settle();
    const link = document.querySelector<HTMLAnchorElement>('a[role="menuitem"][href="/docs"]');
    expect(link).toBeTruthy();
    expect(link?.getAttribute("href")).toBe("/docs");
  });

  it("updates a row's link, danger tone, class, and label as its props change", async () => {
    const [href, setHref] = createSignal<string | undefined>(undefined);
    const [danger, setDanger] = createSignal(false);
    const [className, setClassName] = createSignal("row-a");
    const [label, setLabel] = createSignal("Rename");
    render(() => (
      <MenuPanel open={true} label="Actions" onClose={() => undefined}>
        <MenuItem label={label()} href={href()} danger={danger()} class={className()} />
      </MenuPanel>
    ));
    await settle();
    const item = () => {
      const found = document.querySelector<HTMLElement>('[role="menuitem"]');
      if (!found) throw new Error("no menu item");
      return found;
    };
    expect(item().tagName).toBe("BUTTON");
    expect(item().className).toBe("action-menu__item row-a");
    expect(item().textContent).toBe("Rename");

    setHref("/docs");
    setDanger(true);
    setClassName("row-b");
    setLabel("Docs");
    flush();
    expect(item().tagName).toBe("A");
    expect(item().getAttribute("href")).toBe("/docs");
    expect(item().className).toBe("action-menu__item action-menu__item--danger row-b");
    expect(item().textContent).toBe("Docs");

    setHref(undefined);
    flush();
    expect(item().tagName).toBe("BUTTON");
    expect(item().className).toContain("action-menu__item--danger");
    expect(item().textContent).toBe("Docs");
  });

  it("renders a separator between menu groups without entering the item walk", async () => {
    render(() => (
      <MenuPanel open={true} label="Actions" onClose={() => undefined}>
        <MenuItem label="Rename" />
        <MenuSeparator />
        <MenuItem label="Delete" danger />
      </MenuPanel>
    ));
    await settle();
    const separator = document.querySelector<HTMLElement>('[role="separator"]');
    if (!separator) throw new Error("no separator");
    expect(separator.tagName).toBe("HR");
    expect(separator.className).toBe("action-menu__sep");
    // The keyboard walk moves from the first action straight to the last.
    expect(activeLabel()).toBe("Rename");
    fireEvent.keyDown(document.activeElement as Element, { key: "ArrowDown" });
    expect(activeLabel()).toBe("Delete");
  });

  it("opens at the pointer, keeps the modal owner, and returns focus to its anchor", async () => {
    const [anchor, setAnchor] = createSignal<HTMLButtonElement>();
    const [open, setOpen] = createSignal(true);
    const closed = vi.fn<(reason: MenuCloseReason) => void>();
    const view = render(() => (
      <div data-focus-owner="row-modal">
        <button ref={setAnchor} type="button">
          Row
        </button>
        <MenuPanel
          anchor={anchor()}
          point={{ x: 120, y: 240 }}
          open={open()}
          label="Row actions"
          onClose={(reason) => {
            closed(reason);
            setOpen(false);
          }}
        >
          <MenuItem label="Rename" />
        </MenuPanel>
      </div>
    ));
    await settle();
    const panel = document.querySelector<HTMLElement>(".popover");
    if (!panel) throw new Error("no menu panel");
    // The pointer place the panel 2px below the click, while the anchor still
    // tells a modal focus trap that the portaled menu belongs to it.
    expect(Number.parseFloat(panel.style.top)).toBe(242);
    expect(Number.parseFloat(panel.style.left)).toBe(120);
    expect(panel.dataset.focusOwner).toBe("row-modal");

    expect(closeShortcutLayer()).toBe(true);
    await settle();
    expect(closed).toHaveBeenCalledWith("escape");
    expect(document.activeElement).toBe(view.getByText("Row"));
  });

  it("closes a pointer-opened menu when the page scrolls", async () => {
    const [anchor, setAnchor] = createSignal<HTMLButtonElement>();
    const closed = vi.fn<(reason: MenuCloseReason) => void>();
    render(() => (
      <div>
        <button ref={setAnchor} type="button">
          Row
        </button>
        <MenuPanel
          anchor={anchor()}
          point={{ x: 80, y: 120 }}
          open={true}
          label="Row actions"
          onClose={closed}
        >
          <MenuItem label="Rename" />
        </MenuPanel>
      </div>
    ));
    await settle();
    window.dispatchEvent(new Event("scroll"));
    expect(closed).toHaveBeenCalledWith("outside");
  });
});
