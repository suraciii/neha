import type { JSX } from "@solidjs/web";
import { createEffect, createSignal, createUniqueId, onCleanup } from "solid-js";

import Popover from "@/shared/ui/Popover";
import "./Tooltip.css";

const DEFAULT_DELAY_MS = 350;
const FOCUSABLE = "button, a[href], input, select, textarea, [tabindex]";

export interface TooltipProps {
  /** The short note the tooltip shows and describes its trigger with. */
  content: string;
  /** The single trigger control the tooltip belongs to. */
  children: JSX.Element;
  /** Hover delay in milliseconds (default 350); keyboard focus opens at once. */
  delay?: number;
  disabled?: boolean;
  class?: string;
}

// A quiet descriptive tooltip: hover opens it after a short delay while
// keyboard focus opens it at once, Escape closes it, and it never takes focus
// from its trigger. The trigger points at the tooltip with aria-describedby
// while the tooltip is in the document, and the portaled surface floats above
// the page without animating, so reduced-motion readers see the same calm
// result. The tooltip's own content is not interactive.
export default function Tooltip(props: TooltipProps) {
  const tooltipId = `tooltip-${createUniqueId()}`;
  const [open, setOpen] = createSignal(false);
  const [wrapper, setWrapper] = createSignal<HTMLSpanElement>();
  // The trigger is resolved after mount, so its ref has received its children.
  const trigger = () => wrapper()?.querySelector<HTMLElement>(FOCUSABLE) ?? wrapper();
  let timer: ReturnType<typeof setTimeout> | undefined;
  let focused = false;

  function clearTimer(): void {
    if (timer !== undefined) {
      clearTimeout(timer);
      timer = undefined;
    }
  }

  function show(): void {
    if (props.disabled) return;
    clearTimer();
    setOpen(true);
  }

  function showAfterDelay(): void {
    if (props.disabled) return;
    clearTimer();
    const wait = props.delay ?? DEFAULT_DELAY_MS;
    if (wait <= 0) {
      setOpen(true);
      return;
    }
    timer = setTimeout(() => {
      timer = undefined;
      if (!props.disabled) setOpen(true);
    }, wait);
  }

  function hide(): void {
    clearTimer();
    setOpen(false);
  }

  function onLeave(): void {
    clearTimer();
    if (!focused) setOpen(false);
  }

  // Turning the tooltip off dismisses a surface that is already open; the
  // timer and aria-describedby link follow the same close path.
  createEffect(
    () => props.disabled,
    (disabled) => {
      if (disabled) hide();
    },
  );

  onCleanup(clearTimer);

  // The description belongs on the focusable trigger, not on this wrapper.
  // Existing descriptions (a Field hint or error, for example) stay in place:
  // the tooltip appends its id on open and removes only its own id on close.
  createEffect(
    () => (open() ? trigger() : undefined),
    (target) => {
      if (!target) return;
      const tokens = (target.getAttribute("aria-describedby") ?? "")
        .split(/\s+/)
        .filter((token) => token.length > 0);
      const describedBy = tokens.includes(tooltipId) ? tokens : [...tokens, tooltipId];
      target.setAttribute("aria-describedby", describedBy.join(" "));
      return () => {
        const current = target.getAttribute("aria-describedby");
        if (current === null) return;
        const kept = current
          .split(/\s+/)
          .filter((token) => token.length > 0 && token !== tooltipId);
        if (kept.length > 0) target.setAttribute("aria-describedby", kept.join(" "));
        else target.removeAttribute("aria-describedby");
      };
    },
  );

  // Escape dismisses the tooltip wherever the keyboard is, including a hover
  // tooltip whose trigger never took focus. It runs in the capture phase so
  // the press closes this note instead of the surface underneath it, and the
  // tooltip never registers a shortcut layer that would hold the keyboard.
  createEffect(
    () => open(),
    (isOpen) => {
      if (!isOpen) return;
      const onKeyDown = (event: KeyboardEvent): void => {
        if (event.key !== "Escape" || event.defaultPrevented) return;
        event.preventDefault();
        event.stopPropagation();
        hide();
      };
      document.addEventListener("keydown", onKeyDown, true);
      return () => document.removeEventListener("keydown", onKeyDown, true);
    },
  );

  return (
    <>
      {/* biome-ignore lint/a11y/noStaticElementInteractions: the wrapper only listens for hover and focus bubbling from its trigger; the trigger itself is the interactive control. */}
      <span
        ref={setWrapper}
        class={["tooltip-anchor", props.class ?? ""].filter(Boolean).join(" ")}
        onMouseEnter={showAfterDelay}
        onMouseLeave={onLeave}
        onFocusIn={() => {
          focused = true;
          show();
        }}
        onFocusOut={() => {
          focused = false;
          hide();
        }}
      >
        {props.children}
      </span>
      <Popover
        anchor={trigger()}
        open={open()}
        onClose={hide}
        escapeLayer={false}
        align="start"
        maxWidth={280}
        class="tooltip-popover"
      >
        <div role="tooltip" id={tooltipId} class="tooltip">
          {props.content}
        </div>
      </Popover>
    </>
  );
}
