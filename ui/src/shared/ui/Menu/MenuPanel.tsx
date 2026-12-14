import type { JSX } from "@solidjs/web";
import { createContext, createEffect, createSignal, untrack, useContext } from "solid-js";

import { moveFocusFrom } from "@/shared/lib/focusTrap";
import Popover from "@/shared/ui/Popover";

// Why a menu closed. Escape and a chosen item hand the keyboard back to the
// trigger; a press elsewhere or Tab leaves the keyboard where the User put it.
export type MenuCloseReason = "escape" | "outside" | "tab" | "select";

interface MenuContextValue {
  choose: (action: () => void) => void;
}

const MenuContext = createContext<MenuContextValue | null>(null);

/** The menu an item belongs to. A menu item outside a panel is a mistake. */
export function useMenu(): MenuContextValue {
  const menu = useContext(MenuContext);
  if (menu === null) throw new Error("a MenuItem belongs inside a MenuPanel");
  return menu;
}

const ENABLED = "[role='menuitem']:not(:disabled):not([aria-disabled='true'])";

function enabledItems(panel: HTMLElement | undefined): HTMLElement[] {
  return Array.from(panel?.querySelectorAll<HTMLElement>(ENABLED) ?? []);
}

export interface MenuPanelProps {
  anchor?: HTMLElement;
  open: boolean;
  /** Names the list for a reader; also its aria-label. */
  label: string;
  onClose: (reason: MenuCloseReason) => void;
  align?: "start" | "end";
  minWidth?: number;
  maxWidth?: number;
  class?: string;
  header?: JSX.Element;
  panelRef?: (element: HTMLDivElement) => void;
  children?: JSX.Element;
}

// One portaled menu over its anchor: the arrow keys, Home, and End walk the
// enabled items; Escape, Tab, and a press elsewhere close it. The panel owns
// the keyboard and the focus return, never the menu's contents or its trigger.
export default function MenuPanel(props: MenuPanelProps) {
  const [panel, setPanel] = createSignal<HTMLDivElement>();
  // The keyboard work a close defers until the panel is gone: restoring the
  // trigger on Escape, or walking on from it on Tab.
  let afterClose: (() => void) | null = null;

  createEffect(
    () => props.open,
    (open) => {
      if (open) return;
      const run = afterClose;
      afterClose = null;
      run?.();
    },
  );

  function restoreFocus(): void {
    // The trigger is read where the effect runs, not as a tracked source.
    const anchor = untrack(() => props.anchor);
    if (anchor?.isConnected) anchor.focus({ preventScroll: true });
  }

  function choose(action: () => void): void {
    props.onClose("select");
    restoreFocus();
    action();
  }

  // Opening lands on the first enabled item, as every menu in the client does.
  // The panel mounts in a portal after this frame, so the focus waits for it.
  createEffect(
    () => props.open,
    (open) => {
      if (!open) return;
      queueMicrotask(() => {
        const list = panel();
        if (!list?.isConnected) return;
        // A menu whose items are all refused still takes the keyboard, so Tab
        // leaves from a known place instead of the page body.
        (enabledItems(list)[0] ?? list).focus();
      });
    },
  );

  function onKeyDown(event: KeyboardEvent): void {
    if (event.key === "Tab") {
      // The panel is portaled to the end of the body, so the browser's own Tab
      // would leave the trigger's neighbourhood. Close first, then walk the
      // document's own stop list from the trigger once the panel is gone.
      event.preventDefault();
      const from = props.anchor;
      const backwards = event.shiftKey;
      afterClose = () => {
        if (from?.isConnected) moveFocusFrom(from, backwards);
      };
      props.onClose("tab");
      return;
    }
    const items = enabledItems(panel());
    if (items.length === 0) return;
    const at = items.indexOf(document.activeElement as HTMLElement);
    let next = -1;
    if (event.key === "ArrowDown") next = at < 0 ? 0 : (at + 1) % items.length;
    else if (event.key === "ArrowUp") {
      next = at < 0 ? items.length - 1 : (at - 1 + items.length) % items.length;
    } else if (event.key === "Home") next = 0;
    else if (event.key === "End") next = items.length - 1;
    if (next < 0) return;
    event.preventDefault();
    items[next]?.focus();
  }

  return (
    <MenuContext value={{ choose }}>
      <Popover
        anchor={props.anchor}
        open={props.open}
        onClose={(why) => {
          // A press outside already moved the keyboard to the control the
          // reader chose; taking it back would undo that choice.
          if (why === "escape") afterClose = restoreFocus;
          props.onClose(why ?? "outside");
        }}
        align={props.align}
        minWidth={props.minWidth}
        maxWidth={props.maxWidth}
        role="menu"
        label={props.label}
        class={["action-menu", props.class ?? ""].filter(Boolean).join(" ")}
        panelRef={(element) => {
          element.tabIndex = -1;
          setPanel(element);
          props.panelRef?.(element);
        }}
        onKeyDown={onKeyDown}
      >
        {props.header}
        {props.children}
      </Popover>
    </MenuContext>
  );
}
