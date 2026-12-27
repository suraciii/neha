import { isContextMenuKey, shouldYieldToNativeContextMenu } from "@/shared/lib/interaction";
import type { PopoverPoint } from "@/shared/ui/Popover";

export const LONG_PRESS_MS = 500;
export const LONG_PRESS_MOVE_PX = 10;

export interface RowPressHandlers {
  onClick: (event: MouseEvent & { currentTarget: HTMLButtonElement }) => void;
  onMouseDown: (event: MouseEvent & { currentTarget: HTMLButtonElement }) => void;
  onPointerDown: (event: PointerEvent & { currentTarget: HTMLButtonElement }) => void;
  onPointerMove: (event: PointerEvent) => void;
  onPointerUp: () => void;
  onPointerCancel: () => void;
  onPointerLeave: () => void;
  onContextMenu: (event: MouseEvent & { currentTarget: HTMLButtonElement }) => void;
  onKeyDown: (event: KeyboardEvent & { currentTarget: HTMLButtonElement }) => void;
}

export interface RowPressOptions {
  enabled?: () => boolean;
  onActivate: () => void;
  onOpenMenu: (anchor: HTMLButtonElement, point: PopoverPoint | null) => void;
}

export interface RowPressBinding {
  cancel: () => void;
  handlers: RowPressHandlers;
}

export interface RowPressScope {
  row: (options: RowPressOptions) => RowPressBinding;
  dispose: () => void;
}

// One shared press/long-press/context-menu scope for a list of roster rows.
// Handles desktop mouse context menus, keyboard ContextMenu/Shift+F10, and
// touch/pen 500ms long-press sheets while preventing Android's synthetic
// contextmenu (before or right after 500ms) from double-opening, overwriting
// the sheet point, or letting the following click activate the row.
export function createRowPressScope(): RowPressScope {
  let pendingLongPress: { row: HTMLButtonElement; cancel: () => void } | null = null;
  let longPressTrigger: HTMLButtonElement | null = null;
  let longPressMouseDown: HTMLButtonElement | null = null;
  let longPressContextMenu: HTMLButtonElement | null = null;

  const cancelPending = () => {
    pendingLongPress?.cancel();
  };

  const cancelElsewhere = (event: PointerEvent) => {
    const target = event.target;
    if (
      longPressTrigger !== null &&
      (!(target instanceof Node) || !longPressTrigger.contains(target))
    ) {
      longPressTrigger = null;
    }
    if (
      longPressMouseDown !== null &&
      (!(target instanceof Node) || !longPressMouseDown.contains(target))
    ) {
      longPressMouseDown = null;
    }
    if (
      longPressContextMenu !== null &&
      (!(target instanceof Node) || !longPressContextMenu.contains(target))
    ) {
      longPressContextMenu = null;
    }
    if (
      pendingLongPress !== null &&
      (!(target instanceof Node) || !pendingLongPress.row.contains(target))
    ) {
      pendingLongPress.cancel();
    }
  };

  const hasDom = typeof document !== "undefined" && typeof window !== "undefined";
  if (hasDom) {
    document.addEventListener("pointerdown", cancelElsewhere, true);
    window.addEventListener("scroll", cancelPending, { capture: true, passive: true });
    window.addEventListener("blur", cancelPending);
  }

  function armSuppression(row: HTMLButtonElement) {
    longPressTrigger = row;
    longPressMouseDown = row;
    longPressContextMenu = row;
  }

  function clearSuppressionFor(row: HTMLButtonElement) {
    if (longPressTrigger === row) longPressTrigger = null;
    if (longPressMouseDown === row) longPressMouseDown = null;
    if (longPressContextMenu === row) longPressContextMenu = null;
  }

  function row(options: RowPressOptions): RowPressBinding {
    let longPress: ReturnType<typeof setTimeout> | undefined;
    let pressPoint: { x: number; y: number } | null = null;
    let pressPointer: number | null = null;
    let pressRow: HTMLButtonElement | null = null;

    const isEnabled = () => options.enabled?.() ?? true;

    function cancel() {
      if (longPress !== undefined) clearTimeout(longPress);
      longPress = undefined;
      pressPoint = null;
      pressPointer = null;
      pressRow = null;
      if (pendingLongPress?.cancel === cancel) pendingLongPress = null;
    }

    function startLongPress(event: PointerEvent & { currentTarget: HTMLButtonElement }) {
      if (!isEnabled()) return;
      if (event.pointerType !== "touch" && event.pointerType !== "pen") return;
      if (event.isPrimary === false) {
        cancel();
        return;
      }
      cancel();
      const targetRow = event.currentTarget;
      pressRow = targetRow;
      pressPointer = event.pointerId;
      pressPoint = { x: event.clientX, y: event.clientY };
      pendingLongPress = { row: targetRow, cancel };
      longPress = setTimeout(() => {
        longPress = undefined;
        pressPoint = null;
        pressPointer = null;
        pressRow = null;
        if (pendingLongPress?.cancel === cancel) pendingLongPress = null;
        armSuppression(targetRow);
        options.onOpenMenu(targetRow, null);
      }, LONG_PRESS_MS);
    }

    function moveLongPress(event: PointerEvent) {
      if (pressPoint === null) return;
      if (
        event.pointerId !== pressPointer ||
        Math.hypot(event.clientX - pressPoint.x, event.clientY - pressPoint.y) > LONG_PRESS_MOVE_PX
      ) {
        cancel();
      }
    }

    return {
      cancel,
      handlers: {
        onClick: (event) => {
          if (longPressTrigger === event.currentTarget) {
            clearSuppressionFor(event.currentTarget);
            event.preventDefault();
            event.stopPropagation();
            return;
          }
          options.onActivate();
        },
        onMouseDown: (event) => {
          if (longPressMouseDown !== event.currentTarget) return;
          longPressMouseDown = null;
          event.preventDefault();
          event.stopPropagation();
        },
        onPointerDown: (event) => {
          clearSuppressionFor(event.currentTarget);
          startLongPress(event);
        },
        onPointerMove: moveLongPress,
        onPointerUp: cancel,
        onPointerCancel: cancel,
        onPointerLeave: cancel,
        onContextMenu: (event) => {
          if (!isEnabled()) return;
          const targetRow = event.currentTarget;
          // Android Chrome may emit contextmenu before our 500ms timer fires:
          // claim the long press once with point: null and suppress the timer
          // and trailing click/mousedown.
          if (longPress !== undefined && pressRow === targetRow) {
            event.preventDefault();
            cancel();
            armSuppression(targetRow);
            options.onOpenMenu(targetRow, null);
            return;
          }
          // Android Chrome may also emit contextmenu right after our 500ms
          // timer already opened the sheet: swallow it so the menu is neither
          // reopened nor repositioned to a pointer coordinate.
          if (longPressContextMenu === targetRow) {
            longPressContextMenu = null;
            event.preventDefault();
            return;
          }
          if (shouldYieldToNativeContextMenu(event)) return;
          event.preventDefault();
          options.onOpenMenu(targetRow, { x: event.clientX, y: event.clientY });
        },
        onKeyDown: (event) => {
          if (!isEnabled() || !isContextMenuKey(event)) return;
          event.preventDefault();
          options.onOpenMenu(event.currentTarget, null);
        },
      },
    };
  }

  function dispose() {
    cancelPending();
    longPressTrigger = null;
    longPressMouseDown = null;
    longPressContextMenu = null;
    if (hasDom) {
      document.removeEventListener("pointerdown", cancelElsewhere, true);
      window.removeEventListener("scroll", cancelPending, { capture: true });
      window.removeEventListener("blur", cancelPending);
    }
  }

  return { row, dispose };
}
