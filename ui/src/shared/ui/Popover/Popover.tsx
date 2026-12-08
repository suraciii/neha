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
    const top =
      fitsBelow || !fitsAbove
        ? Math.min(below, Math.max(gutter, window.innerHeight - rect.height - gutter))
        : above;
    element.style.left = `${left}px`;
    element.style.top = `${top}px`;
  }

  createEffect(
    () => (props.open ? props.anchor : undefined),
    (anchor) => {
      if (!anchor) return;
      // The panel is measured after it enters the DOM, then once more after its
      // own content has laid out.
      queueMicrotask(place);
      requestAnimationFrame(place);
      const dismiss = (event: PointerEvent) => {
        const target = event.target as Node | null;
        if (target && (panel()?.contains(target) || anchor.contains(target))) return;
        props.onClose();
      };
      document.addEventListener("pointerdown", dismiss);
      window.addEventListener("resize", place);
      window.addEventListener("scroll", place, true);
      const release = openShortcutLayer({ id: "popover", close: props.onClose });
      return () => {
        document.removeEventListener("pointerdown", dismiss);
        window.removeEventListener("resize", place);
        window.removeEventListener("scroll", place, true);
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
