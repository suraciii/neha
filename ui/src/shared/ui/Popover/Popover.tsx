import type { JSX } from "@solidjs/web";
import { Portal } from "@solidjs/web";
import { createEffect, createSignal, Show, untrack } from "solid-js";
import { dataAttrs, openShortcutLayer } from "@/shared/lib/interaction";
import "./Popover.css";

export interface PopoverProps {
  anchor?: HTMLElement;
  /**
   * A pointer landing position for a context menu. It positions the panel the
   * way a zero-size rect at the pointer would; `anchor` still owns focus, the
   * modal's `data-focus-owner`, and keyboard return. While a pointer position
   * places the panel, scrolling closes it instead of letting it drift away.
   */
  point?: PopoverPoint | null;
  open: boolean;
  onClose: (reason?: "escape" | "outside") => void;
  /**
   * Present the popover as a bottom-docked sheet over a viewport scrim instead
   * of computing anchor/pointer coordinates. CSS (`.popover--sheet`) owns the
   * geometry so no inline coordinates or `!important` overrides are needed.
   */
  sheet?: boolean;
  /**
   * Catch outside presses behind an anchored panel with a full-viewport
   * transparent scrim. The scrim absorbs the pointer/click sequence so a tap
   * outside closes the panel without activating the page underneath.
   */
  backdrop?: "transparent";
  align?: "start" | "end";
  /**
   * The side the panel prefers to open on. Below is the menu default; the
   * composer's Model chooser asks for above so it sits over the draft rather
   * than covering it. A short hint can prefer above whenever it fits, even
   * when there is more space below.
   */
  placement?: "below" | "above" | "above-if-fits";
  /** Space between the anchor and the panel in pixels (default 6). */
  gap?: number;
  minWidth?: number;
  maxWidth?: number;
  /** Keeps the panel inside this owning surface with the same 12px gutter. */
  boundary?: () => Element | null;
  role?: "dialog" | "menu" | "listbox";
  label?: string;
  id?: string;
  class?: string;
  /** Register an Escape shortcut layer while open (default true). */
  escapeLayer?: boolean;
  panelRef?: (element: HTMLDivElement) => void;
  onKeyDown?: JSX.EventHandlerUnion<HTMLDivElement, KeyboardEvent>;
  onFocusOut?: JSX.EventHandlerUnion<HTMLDivElement, FocusEvent>;
  children?: JSX.Element;
  [key: `data-${string}`]: string | boolean | undefined;
}

export interface PopoverPoint {
  x: number;
  y: number;
}

// One portaled surface under an anchor. It opens below the anchor with a 6px
// gap, flips above when the bottom is too tight, clamps 12px inside the
// viewport on both axes, and follows scroll and resize. Escape and an outside
// press close it; the panel carries no border, only the popover shadow.
//
// Placement measures the unclamped content height: the panel's own max-height
// is a viewport cap applied after the choice, so reading it back made a tight
// viewport flip between "fits" and "clamped" every time the observer fired.
// The observer watches the panel's content box when it has one, so a clamp on
// the outer box never schedules another placement, and the available height is
// published as `--popover-available-height` for a panel whose own scroll area
// should shrink instead of scrolling the whole menu.
export default function Popover(props: PopoverProps) {
  const [panel, setPanel] = createSignal<HTMLDivElement>();
  const [scrim, setScrim] = createSignal<HTMLDivElement>();
  const gutter = 12;

  function syncFocusOwner(element: HTMLDivElement, anchor: HTMLElement | undefined): void {
    // The portal records the modal whose anchor opened it, so that modal's
    // focus trap can accept the popover's controls and no other surface's.
    const owner = anchor?.closest<HTMLElement>("[data-focus-owner]");
    if (owner?.dataset.focusOwner) element.dataset.focusOwner = owner.dataset.focusOwner;
    else delete element.dataset.focusOwner;
  }

  function viewportBounds(): { left: number; top: number; width: number; height: number } {
    if (typeof window === "undefined") {
      return { left: 0, top: 0, width: Number.POSITIVE_INFINITY, height: Number.POSITIVE_INFINITY };
    }
    const vv = window.visualViewport;
    if (vv && vv.width > 0 && vv.height > 0) {
      return {
        left: vv.offsetLeft,
        top: vv.offsetTop,
        width: vv.width,
        height: vv.height,
      };
    }
    return {
      left: 0,
      top: 0,
      width: window.innerWidth,
      height: window.innerHeight,
    };
  }

  function place(): void {
    const element = untrack(panel);
    const point = untrack(() => props.point ?? null);
    const anchor = untrack(() => props.anchor);
    if (!element) return;
    if (untrack(() => props.sheet === true)) {
      syncFocusOwner(element, anchor);
      element.style.removeProperty("left");
      element.style.removeProperty("top");
      element.style.removeProperty("min-width");
      element.style.removeProperty("max-width");
      element.style.removeProperty("max-height");
      element.style.removeProperty("overflow-y");
      element.style.removeProperty("--popover-available-height");
      return;
    }
    if (!point && !anchor) return;
    const vp = viewportBounds();
    const boundaryElement = untrack(() => props.boundary?.() ?? null);
    const boundaryRect = boundaryElement?.getBoundingClientRect();
    const bounded =
      boundaryRect !== undefined && boundaryRect.width > 0 && boundaryRect.height > 0
        ? {
            left: Math.max(vp.left, boundaryRect.left),
            top: Math.max(vp.top, boundaryRect.top),
            right: Math.min(vp.left + vp.width, boundaryRect.right),
            bottom: Math.min(vp.top + vp.height, boundaryRect.bottom),
          }
        : {
            left: vp.left,
            top: vp.top,
            right: vp.left + vp.width,
            bottom: vp.top + vp.height,
          };
    const box = point
      ? {
          left: point.x,
          right: point.x,
          top: point.y,
          bottom: point.y,
          width: 0,
          height: 0,
        }
      : (anchor as HTMLElement).getBoundingClientRect();
    // A menu opened at the pointer sits just below it; an anchor-opened menu
    // keeps the caller's gap.
    const gap = point ? 2 : untrack(() => props.gap ?? 6);
    const placement = untrack(() => props.placement ?? "below");
    // Apply the viewport caps before measuring: a first-frame wider panel
    // would otherwise flash at the wrong place and re-wrap one frame later.
    // A caller's min-width yields to the viewport, or the panel would spill
    // past the gutter on a phone.
    const available = Math.max(0, bounded.right - bounded.left - gutter * 2);
    const minWidth = untrack(() => props.minWidth);
    const maxWidth = untrack(() => props.maxWidth ?? Number.POSITIVE_INFINITY);
    if (minWidth) element.style.minWidth = `${Math.min(minWidth, available)}px`;
    else element.style.removeProperty("min-width");
    element.style.maxWidth = `${Math.min(maxWidth, available)}px`;
    const vpBottom = bounded.bottom;
    const vpRight = bounded.right;
    const belowSpace = Math.max(0, vpBottom - box.bottom - gap - gutter);
    const aboveSpace = Math.max(0, box.top - bounded.top - gap - gutter);
    // An above-anchored panel stays on the side with the room: over the
    // composer there is normally only room above, while an anchor near the top
    // of the viewport falls back below. Its content can size its own scroll
    // area to this cap, so the fixed rows at the foot stay reachable.
    const aboveAnchored = placement === "above";
    const preferAbove = aboveAnchored && aboveSpace >= belowSpace;
    const room = aboveAnchored
      ? preferAbove
        ? aboveSpace
        : belowSpace
      : Math.max(belowSpace, aboveSpace);
    element.style.setProperty("--popover-available-height", `${room}px`);
    const rect = element.getBoundingClientRect();
    const width = rect.width || element.offsetWidth;
    // scrollHeight reports the content box even while the panel itself is
    // clamped (and in jsdom, where no layout exists, it is zero).
    const height = Math.max(element.scrollHeight || 0, rect.height || element.offsetHeight || 0);
    const lift = props.align === "end" ? box.right - width : box.left;
    const minLeft = bounded.left + gutter;
    const maxLeft = Math.max(minLeft, vpRight - width - gutter);
    const left = Math.min(Math.max(minLeft, lift), maxLeft);
    const below = box.bottom + gap;
    let top: number;
    let maxHeight: number | null = null;
    if (aboveAnchored) {
      if (preferAbove) {
        if (height <= aboveSpace) {
          top = box.top - gap - height;
        } else {
          maxHeight = aboveSpace;
          top = box.top - gap - Math.min(height, maxHeight);
        }
      } else if (height <= belowSpace) {
        top = below;
      } else {
        maxHeight = belowSpace;
        top = below;
      }
    } else {
      const fitsBelow = height <= belowSpace;
      const fitsAbove = height <= aboveSpace;
      if (fitsBelow && !(placement === "above-if-fits" && fitsAbove)) {
        top = below;
      } else if (fitsAbove) {
        top = box.top - gap - height;
      } else if (belowSpace >= aboveSpace) {
        maxHeight = belowSpace;
        top = below;
      } else {
        maxHeight = aboveSpace;
        top = box.top - gap - Math.min(height, maxHeight);
      }
    }
    syncFocusOwner(element, anchor);
    if (maxHeight !== null) {
      element.style.maxHeight = `${maxHeight}px`;
      element.style.overflowY = "auto";
    } else {
      element.style.removeProperty("max-height");
      element.style.removeProperty("overflow-y");
    }
    const clampedHeight = maxHeight !== null ? Math.min(height, maxHeight) : height;
    const minTop = bounded.top + gutter;
    const maxTop = Math.max(minTop, vpBottom - clampedHeight - gutter);
    element.style.left = `${left}px`;
    element.style.top = `${Math.max(minTop, Math.min(top, maxTop))}px`;
  }

  createEffect(
    () => {
      const open = props.open;
      const point = open ? (props.point ?? null) : undefined;
      return [
        open ? point : undefined,
        open ? (point?.x ?? null) : undefined,
        open ? (point?.y ?? null) : undefined,
        open ? props.anchor : undefined,
        open ? props.sheet === true : undefined,
        panel(),
        props.escapeLayer,
        props.boundary,
      ] as const;
    },
    ([point, , , anchor, sheet, currentPanel, escapeLayer]) => {
      if (
        !currentPanel ||
        (!sheet && anchor === undefined && (point === null || point === undefined))
      )
        return;
      // Claim the owner and size before a consumer's own focus microtask can
      // fire, then measure again once the content has laid out.
      place();
      queueMicrotask(place);
      requestAnimationFrame(place);
      // A filtered list can grow after it was placed; the observer keeps the
      // panel inside the viewport without waiting for a scroll or resize. The
      // panel is always watched so children that appear later still re-place
      // it; a single content child is watched as well, so content growth is
      // seen without the outer clamp feeding its own measurement back in.
      const observer =
        typeof ResizeObserver === "function" ? new ResizeObserver(() => place()) : null;
      const children = Array.from(currentPanel.children).filter(
        (child): child is HTMLElement => child instanceof HTMLElement,
      );
      if (observer) {
        observer.observe(currentPanel);
        if (children.length === 1 && children[0]) observer.observe(children[0]);
      }
      // A press outside dismisses the panel. Pointer events cover mouse, pen,
      // and modern touch; touchstart is the press-start fallback for embedded
      // touch stacks where pointerdown is unavailable. A sheet already owns
      // outside dismissal through its scrim, so it never registers document
      // listeners: a long press's trailing mousedown/click must reach the row
      // that opened the sheet, not close it.
      let pairedTouchStart = false;
      const dismiss = (event: Event) => {
        const touchStart = event.type === "touchstart";
        const paired = touchStart && pairedTouchStart;
        if (touchStart) pairedTouchStart = false;
        const target = event.target as Node | null;
        if (target && currentPanel.contains(target)) return;
        // Let the sheet scrim own its pointerdown + click sequence so the
        // scrim absorbs the trailing click before closing instead of letting
        // a tap pass through to whatever sits underneath.
        const currentScrim = untrack(scrim);
        if (target && currentScrim?.isConnected && currentScrim.contains(target)) return;
        // An anchor-placed menu exempts its trigger button so a click on that
        // button toggles the menu instead of closing and reopening it. A
        // pointer-placed context menu has no toggle trigger: pressing anywhere
        // outside the menu (including the row or card underneath it) dismisses
        // it before the click activates or opens a native menu.
        const pointerPlaced = untrack(() => props.point ?? null) !== null;
        if (
          !pointerPlaced &&
          !untrack(() => props.sheet === true) &&
          target &&
          anchor?.contains(target)
        )
          return;
        if (paired) return;
        // pointerdown and touchstart both fire for one touch press. Let the
        // pointer press close the surface and ignore its paired touchstart;
        // a touchstart without a pointerdown still dismisses.
        if (
          !touchStart &&
          "pointerType" in event &&
          (event as PointerEvent).pointerType === "touch"
        ) {
          pairedTouchStart = true;
        }
        props.onClose("outside");
      };
      const dismissFromIframe = () => {
        if (document.activeElement?.tagName === "IFRAME") props.onClose("outside");
      };
      // A pointer-placed menu is tied to the pointer, not to a document
      // position, so a page scroll closes it rather than leaving it floating.
      // Scrolling inside the panel itself (a tall menu) must not close it.
      const onScroll = (event: Event) => {
        if (untrack(() => props.sheet === true)) return;
        if (untrack(() => props.point ?? null) === null) {
          place();
          return;
        }
        const target = event.target;
        if (target instanceof Node && currentPanel.contains(target)) return;
        props.onClose("outside");
      };
      const vv = window.visualViewport;
      if (sheet !== true) {
        document.addEventListener("pointerdown", dismiss, true);
        document.addEventListener("touchstart", dismiss, true);
      }
      window.addEventListener("blur", dismissFromIframe);
      window.addEventListener("resize", place);
      window.addEventListener("scroll", onScroll, { capture: true, passive: true });
      vv?.addEventListener("resize", place);
      vv?.addEventListener("scroll", place);
      const release =
        escapeLayer === false
          ? () => {}
          : openShortcutLayer({ id: "popover", close: () => props.onClose("escape") });
      return () => {
        observer?.disconnect();
        if (sheet !== true) {
          document.removeEventListener("pointerdown", dismiss, true);
          document.removeEventListener("touchstart", dismiss, true);
        }
        window.removeEventListener("blur", dismissFromIframe);
        window.removeEventListener("resize", place);
        window.removeEventListener("scroll", onScroll, { capture: true });
        vv?.removeEventListener("resize", place);
        vv?.removeEventListener("scroll", place);
        release();
      };
    },
  );

  // Attach direct native listeners to the sheet scrim instead of delegated
  // JSX handlers so iOS Safari treats the backdrop as clickable and
  // stopPropagation runs at the scrim before bubbling to document.body.
  createEffect(
    () =>
      props.open && (props.sheet === true || props.backdrop === "transparent")
        ? scrim()
        : undefined,
    (currentScrim) => {
      if (!currentScrim) return;
      const onPointerDown = (event: PointerEvent) => {
        event.preventDefault();
        event.stopPropagation();
      };
      const onClick = (event: MouseEvent) => {
        event.stopPropagation();
        props.onClose("outside");
      };
      currentScrim.addEventListener("pointerdown", onPointerDown);
      currentScrim.addEventListener("click", onClick);
      return () => {
        currentScrim.removeEventListener("pointerdown", onPointerDown);
        currentScrim.removeEventListener("click", onClick);
      };
    },
  );

  return (
    <Show when={props.open}>
      <Portal>
        <Show when={props.sheet === true || props.backdrop === "transparent"}>
          <div
            ref={setScrim}
            class={[
              "popover-scrim",
              props.backdrop === "transparent" && props.sheet !== true
                ? "popover-scrim--transparent"
                : "",
            ]
              .filter(Boolean)
              .join(" ")}
            aria-hidden="true"
          />
        </Show>
        {/* biome-ignore lint/a11y/useAriaPropsSupportedByRole: the caller always supplies a role that supports aria-label (dialog, menu, or listbox). */}
        {/* biome-ignore lint/a11y/noStaticElementInteractions: keyboard navigation belongs to the role="menu" / role="dialog" / role="listbox" container supplied by the caller. */}
        <div
          {...dataAttrs(props)}
          ref={(element) => {
            setPanel(element);
            props.panelRef?.(element);
          }}
          id={props.id}
          class={["popover", props.sheet ? "popover--sheet" : "", props.class ?? ""]
            .filter(Boolean)
            .join(" ")}
          role={props.role}
          aria-label={props.label}
          onKeyDown={props.onKeyDown}
          onFocusOut={props.onFocusOut}
          style={
            props.sheet
              ? undefined
              : {
                  "min-width": props.minWidth
                    ? `${Math.min(
                        props.minWidth,
                        typeof window === "undefined"
                          ? props.minWidth
                          : Math.max(0, viewportBounds().width - gutter * 2),
                      )}px`
                    : undefined,
                  "max-width": `${Math.min(
                    props.maxWidth ?? Number.POSITIVE_INFINITY,
                    typeof window === "undefined"
                      ? Number.POSITIVE_INFINITY
                      : Math.max(0, viewportBounds().width - gutter * 2),
                  )}px`,
                }
          }
        >
          {props.children}
        </div>
      </Portal>
    </Show>
  );
}
