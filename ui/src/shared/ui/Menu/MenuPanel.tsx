import type { JSX } from "@solidjs/web";
import { createContext, createEffect, createSignal, untrack, useContext } from "solid-js";

import { moveFocusFrom } from "@/shared/lib/interaction";
import Popover, { type PopoverPoint } from "@/shared/ui/Popover";
import "./Menu.css";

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

const ENABLED =
  "[role='menuitem']:not(:disabled):not([aria-disabled='true']), " +
  "[role='menuitemradio']:not(:disabled):not([aria-disabled='true']), " +
  "[role='menuitemcheckbox']:not(:disabled):not([aria-disabled='true'])";

function enabledItems(panel: HTMLElement | undefined): HTMLElement[] {
  return Array.from(panel?.querySelectorAll<HTMLElement>(ENABLED) ?? []);
}

export interface MenuPanelProps {
  anchor?: HTMLElement;
  /** Where the pointer opened the menu. Absent keeps the menu beside its anchor. */
  point?: PopoverPoint | null;
  open: boolean;
  /** Id of the menu panel, for a trigger's aria-controls while open. */
  id?: string;
  /** Names the list for a reader; also its aria-label. */
  label: string;
  onClose: (reason: MenuCloseReason) => void;
  /** Keep the keyboard on the chosen item when the owner handles the choice
   * itself (a menu that stays open on a refused save, for example). */
  retainFocusOnSelect?: boolean;
  /** Handle Escape before the menu closes (a submenu page returning to its
   * parent). Returning true means the owner consumed the press. */
  onEscape?: () => boolean | void;
  /** Render as a bottom-docked sheet over a scrim instead of anchoring beside a trigger. */
  sheet?: boolean;
  /** Catch outside taps behind an anchored menu on a transparent scrim. */
  backdrop?: "transparent";
  /** Keep Tab inside the panel (the touch Sheet's rows and actions). */
  trapTab?: boolean;
  align?: "start" | "end";
  minWidth?: number;
  maxWidth?: number;
  placement?: "below" | "above";
  boundary?: () => Element | null;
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

  function restoreFocus(anchor: HTMLElement | undefined): void {
    if (anchor?.isConnected) anchor.focus({ preventScroll: true });
  }

  // The trigger is captured before the close runs: a caller may drop its own
  // anchor while closing (the roster clears the row it opened from), and the
  // keyboard still has to land on the control that opened the menu.
  function currentAnchor(): HTMLElement | undefined {
    return untrack(() => props.anchor);
  }

  function choose(action: () => void): void {
    const anchor = currentAnchor();
    props.onClose("select");
    // An owner that keeps its menu open on a choice it refuses leaves the
    // keyboard on the chosen item, so the menu's own arrows keep working. A
    // menu that closes hands the keyboard back to its trigger first.
    if (!props.retainFocusOnSelect) restoreFocus(anchor);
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
    if (event.key === "Escape" && props.onEscape) {
      if (props.onEscape() === true) {
        event.preventDefault();
        event.stopPropagation();
      }
      return;
    }
    if (event.key === "Tab") {
      if (props.trapTab) {
        const items = enabledItems(panel());
        if (items.length === 0) return;
        event.preventDefault();
        const at = items.indexOf(document.activeElement as HTMLElement);
        const next = event.shiftKey
          ? at <= 0
            ? items.length - 1
            : at - 1
          : at < 0 || at === items.length - 1
            ? 0
            : at + 1;
        items[next]?.focus();
        return;
      }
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
        point={props.point}
        open={props.open}
        id={props.id}
        sheet={props.sheet}
        backdrop={props.backdrop}
        onClose={(why) => {
          // A press outside already moved the keyboard to the control the
          // reader chose; taking it back would undo that choice.
          if (why === "escape") {
            const anchor = currentAnchor();
            afterClose = () => restoreFocus(anchor);
          }
          props.onClose(why ?? "outside");
        }}
        align={props.align}
        minWidth={props.minWidth}
        maxWidth={props.maxWidth}
        placement={props.placement}
        boundary={props.boundary}
        role="menu"
        label={props.label}
        class={["action-menu", props.class ?? ""].filter(Boolean).join(" ")}
        panelRef={(element) => {
          element.tabIndex = -1;
          setPanel(element);
          props.panelRef?.(element);
        }}
        onKeyDown={onKeyDown}
        onFocusOut={(event) => {
          // A keyboard that moves on has left the menu the way a press
          // elsewhere does: close without touching where it landed.
          const next = event.relatedTarget;
          if (!(next instanceof Node) || panel()?.contains(next)) return;
          // Pressing an anchor-placed trigger focuses it before click toggles
          // the menu; treating that as "left the menu" would close and reopen
          // it in one press. Pointer-placed menus have no toggle trigger.
          const pointerPlaced = untrack(() => props.point ?? null) !== null;
          if (!pointerPlaced && props.anchor?.contains(next)) return;
          props.onClose("outside");
        }}
      >
        {props.header}
        {props.children}
      </Popover>
    </MenuContext>
  );
}
