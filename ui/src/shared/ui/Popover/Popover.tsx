import type { JSX } from "@solidjs/web";
import { Portal } from "@solidjs/web";
import { createEffect, createSignal, Show, untrack } from "solid-js";
import { dataAttrs, openShortcutLayer } from "@/shared/lib/interaction";
import "./Popover.css";

export interface PopoverProps {
  anchor?: HTMLElement;
  open: boolean;
  onClose: (reason?: "escape" | "outside") => void;
  align?: "start" | "end";
  /**
   * The side the panel prefers to open on. Below is the menu default; the
   * composer's Model chooser asks for above so it sits over the draft rather
   * than covering it.
   */
  placement?: "below" | "above";
  /** Space between the anchor and the panel in pixels (default 6). */
  gap?: number;
  minWidth?: number;
  maxWidth?: number;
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
  const gutter = 12;

  function place(): void {
    const element = untrack(panel);
    const anchor = untrack(() => props.anchor);
    if (!element || !anchor) return;
    const box = anchor.getBoundingClientRect();
    const gap = untrack(() => props.gap ?? 6);
    const placement = untrack(() => props.placement ?? "below");
    // Apply the viewport caps before measuring: a first-frame wider panel
    // would otherwise flash at the wrong place and re-wrap one frame later.
    // A caller's min-width yields to the viewport, or the panel would spill
    // past the gutter on a phone.
    const available = Math.max(0, window.innerWidth - gutter * 2);
    if (props.minWidth) element.style.minWidth = `${Math.min(props.minWidth, available)}px`;
    else element.style.removeProperty("min-width");
    element.style.maxWidth = `${Math.min(props.maxWidth ?? Number.POSITIVE_INFINITY, available)}px`;
    const belowSpace = Math.max(0, window.innerHeight - box.bottom - gap - gutter);
    const aboveSpace = Math.max(0, box.top - gap - gutter);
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
    const left = Math.min(
      Math.max(gutter, lift),
      Math.max(gutter, window.innerWidth - width - gutter),
    );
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
      if (fitsBelow) {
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
    // The portal records the modal whose anchor opened it, so that modal's
    // focus trap can accept the popover's controls and no other surface's.
    const owner = anchor.closest<HTMLElement>("[data-focus-owner]");
    if (owner?.dataset.focusOwner) element.dataset.focusOwner = owner.dataset.focusOwner;
    else delete element.dataset.focusOwner;
    if (maxHeight !== null) {
      element.style.maxHeight = `${maxHeight}px`;
      element.style.overflowY = "auto";
    } else {
      element.style.removeProperty("max-height");
      element.style.removeProperty("overflow-y");
    }
    const clampedHeight = maxHeight !== null ? Math.min(height, maxHeight) : height;
    element.style.left = `${left}px`;
    element.style.top = `${Math.max(gutter, Math.min(top, window.innerHeight - clampedHeight - gutter))}px`;
  }

  createEffect(
    () => [props.open ? props.anchor : undefined, panel(), props.escapeLayer] as const,
    ([anchor, currentPanel, escapeLayer]) => {
      if (!anchor || !currentPanel) return;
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
      const dismiss = (event: PointerEvent) => {
        const target = event.target as Node | null;
        if (target && (currentPanel.contains(target) || anchor.contains(target))) return;
        props.onClose("outside");
      };
      const dismissFromIframe = () => {
        if (document.activeElement?.tagName === "IFRAME") props.onClose("outside");
      };
      document.addEventListener("pointerdown", dismiss, true);
      window.addEventListener("blur", dismissFromIframe);
      window.addEventListener("resize", place);
      window.addEventListener("scroll", place, { capture: true, passive: true });
      const release =
        escapeLayer === false
          ? () => {}
          : openShortcutLayer({ id: "popover", close: () => props.onClose("escape") });
      return () => {
        observer?.disconnect();
        document.removeEventListener("pointerdown", dismiss, true);
        window.removeEventListener("blur", dismissFromIframe);
        window.removeEventListener("resize", place);
        window.removeEventListener("scroll", place, { capture: true });
        release();
      };
    },
  );

  return (
    <Show when={props.open}>
      <Portal>
        {/* biome-ignore lint/a11y/useAriaPropsSupportedByRole: the caller always supplies a role that supports aria-label (dialog, menu, or listbox). */}
        {/* biome-ignore lint/a11y/noStaticElementInteractions: keyboard navigation belongs to the role="menu" / role="dialog" / role="listbox" container supplied by the caller. */}
        <div
          {...dataAttrs(props)}
          ref={(element) => {
            setPanel(element);
            props.panelRef?.(element);
          }}
          id={props.id}
          class={["popover", props.class ?? ""].filter(Boolean).join(" ")}
          role={props.role}
          aria-label={props.label}
          onKeyDown={props.onKeyDown}
          onFocusOut={props.onFocusOut}
          style={{
            "min-width": props.minWidth
              ? `${Math.min(
                  props.minWidth,
                  typeof window === "undefined"
                    ? props.minWidth
                    : Math.max(0, window.innerWidth - gutter * 2),
                )}px`
              : undefined,
            "max-width": `${Math.min(
              props.maxWidth ?? Number.POSITIVE_INFINITY,
              typeof window === "undefined"
                ? Number.POSITIVE_INFINITY
                : window.innerWidth - gutter * 2,
            )}px`,
          }}
        >
          {props.children}
        </div>
      </Portal>
    </Show>
  );
}
