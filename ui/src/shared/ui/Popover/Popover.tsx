import type { JSX } from "@solidjs/web";
import { Portal } from "@solidjs/web";
import { createEffect, createSignal, Show } from "solid-js";

import { openShortcutLayer } from "@/shared/lib/shortcuts";

// One portaled surface under an anchor. It opens below the anchor with a 6px
// gap, flips above when the bottom is too tight, clamps 12px inside the
// viewport on both axes, and follows scroll and resize. Escape and an outside
// press close it; the panel carries no border, only the popover shadow.
export default function Popover(props: {
  anchor?: HTMLElement;
  open: boolean;
  onClose: () => void;
  align?: "start" | "end";
  minWidth?: number;
  maxWidth?: number;
  role?: "dialog" | "menu" | "listbox";
  label?: string;
  id?: string;
  class?: string;
  children?: JSX.Element;
}) {
  const [panel, setPanel] = createSignal<HTMLDivElement>();
  const gutter = 12;
  const gap = 6;

  function place(): void {
    const element = panel();
    const anchor = props.anchor;
    if (!element || !anchor) return;
    const box = anchor.getBoundingClientRect();
    // Apply the viewport cap before measuring: a first-frame wider panel would
    // otherwise flash at the wrong place and re-wrap one frame later.
    element.style.maxWidth = `${Math.min(
      props.maxWidth ?? Number.POSITIVE_INFINITY,
      window.innerWidth - gutter * 2,
    )}px`;
    const rect = element.getBoundingClientRect();
    const width = rect.width;
    const lift = props.align === "end" ? box.right - width : box.left;
    const left = Math.min(
      Math.max(gutter, lift),
      Math.max(gutter, window.innerWidth - width - gutter),
    );
    const below = box.bottom + gap;
    const above = box.top - gap - rect.height;
    const fitsBelow = below + rect.height <= window.innerHeight - gutter;
    const fitsAbove = above >= gutter;
    let top: number;
    if (fitsBelow) {
      top = below;
    } else if (fitsAbove) {
      top = above;
    } else if (rect.height >= window.innerHeight - gutter * 2) {
      // Taller than the viewport: pin to the top and let the panel scroll.
      top = gutter;
    } else {
      // Neither side fits whole; the side with more room wins, clamped.
      top = box.top > window.innerHeight - box.bottom ? above : below;
    }
    // The portal records the modal whose anchor opened it, so that modal's
    // focus trap can accept the popover's controls and no other surface's.
    const owner = props.anchor?.closest<HTMLElement>("[data-focus-owner]");
    if (owner?.dataset.focusOwner) element.dataset.focusOwner = owner.dataset.focusOwner;
    else delete element.dataset.focusOwner;
    element.style.left = `${left}px`;
    element.style.top = `${Math.max(gutter, Math.min(top, window.innerHeight - rect.height - gutter))}px`;
  }

  createEffect(
    () => (props.open ? props.anchor : undefined),
    (anchor) => {
      if (!anchor) return;
      // Claim the owner and size before a consumer's own focus microtask can
      // fire, then measure again once the content has laid out.
      place();
      queueMicrotask(place);
      requestAnimationFrame(place);
      // A filtered list can grow after it was placed; the observer keeps the
      // panel inside the viewport without waiting for a scroll or resize.
      const observer =
        typeof ResizeObserver === "function" ? new ResizeObserver(() => place()) : null;
      if (observer && panel()) observer.observe(panel() as Element);
      const dismiss = (event: PointerEvent) => {
        const target = event.target as Node | null;
        if (target && (panel()?.contains(target) || anchor.contains(target))) return;
        props.onClose();
      };
      const dismissFromIframe = () => {
        if (document.activeElement?.tagName === "IFRAME") props.onClose();
      };
      document.addEventListener("pointerdown", dismiss, true);
      window.addEventListener("blur", dismissFromIframe);
      window.addEventListener("resize", place);
      window.addEventListener("scroll", place, { capture: true, passive: true });
      const release = openShortcutLayer({ id: "popover", close: props.onClose });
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
        <div
          ref={setPanel}
          id={props.id}
          class={["popover", props.class ?? ""].filter(Boolean).join(" ")}
          role={props.role}
          aria-label={props.label}
          style={{
            "min-width": props.minWidth ? `${props.minWidth}px` : undefined,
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
