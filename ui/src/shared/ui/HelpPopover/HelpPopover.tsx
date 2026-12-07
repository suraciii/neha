import { type JSX, Portal } from "@solidjs/web";
import { createEffect, createSignal, createUniqueId, For, Show } from "solid-js";
import Icon from "@/shared/ui/Icon";
import "./HelpPopover.css";

export interface HelpEntry {
  term: string;
  detail: string;
}

export interface HelpPopoverProps {
  label: string;
  title: string;
  entries: HelpEntry[];
  class?: string;
  closeLabel: string;
}

const OPEN_GAP = 6;
const VIEWPORT_GUTTER = 8;

// A quiet icon trigger opens a short reference on demand. The popover is
// non-modal: it never covers the form, Escape or a pointer elsewhere dismisses
// it, and focus returns to the trigger when the reader leaves it by keyboard.
export default function HelpPopover(props: HelpPopoverProps): JSX.Element {
  const [open, setOpen] = createSignal(false);
  const id = createUniqueId();
  let trigger: HTMLButtonElement | undefined;
  let panel: HTMLDivElement | undefined;
  let closeButton: HTMLButtonElement | undefined;

  // Below the trigger when the viewport has room, above it otherwise. The
  // horizontal edge clamps to the viewport so a trigger near the right side
  // never pushes the panel off screen.
  function place() {
    if (!trigger || !panel) return;
    const anchor = trigger.getBoundingClientRect();
    const bounds = panel.getBoundingClientRect();
    let top = anchor.bottom + OPEN_GAP;
    if (top + bounds.height > window.innerHeight - VIEWPORT_GUTTER) {
      const above = anchor.top - bounds.height - OPEN_GAP;
      top =
        above >= VIEWPORT_GUTTER
          ? above
          : Math.min(top, window.innerHeight - bounds.height - VIEWPORT_GUTTER);
    }
    const left = Math.min(
      Math.max(VIEWPORT_GUTTER, anchor.left),
      Math.max(VIEWPORT_GUTTER, window.innerWidth - bounds.width - VIEWPORT_GUTTER),
    );
    panel.style.top = `${Math.max(VIEWPORT_GUTTER, top)}px`;
    panel.style.left = `${left}px`;
  }

  function close(restore = false) {
    if (!open()) return;
    setOpen(false);
    if (restore && trigger?.isConnected) trigger.focus();
  }

  // Escape dismisses the help. Tab leaves it: the reader is not trapped in a
  // non-modal note, so the trigger takes focus back and the browser continues
  // from there.
  function handleOpenKeys(event: KeyboardEvent) {
    if (event.key === "Escape") {
      event.preventDefault();
      event.stopPropagation();
      close(true);
    } else if (event.key === "Tab" && panel?.contains(document.activeElement)) {
      close(true);
    }
  }

  createEffect(
    () => open(),
    (opened) => {
      if (!opened) return;
      place();
      // The close button is the popover's one tab stop, so focusing it makes
      // the content reachable without trapping the reader inside a help note.
      queueMicrotask(() => closeButton?.focus());

      const dismiss = (event: PointerEvent) => {
        if (panel?.contains(event.target as Node) || trigger?.contains(event.target as Node))
          return;
        close();
      };
      const dismissOnViewportChange = (event: Event) => {
        if (event.target instanceof Node && panel?.contains(event.target)) return;
        const focused = document.activeElement;
        close(focused instanceof Node && panel?.contains(focused) === true);
      };
      document.addEventListener("pointerdown", dismiss);
      document.addEventListener("keydown", handleOpenKeys, true);
      window.addEventListener("scroll", dismissOnViewportChange, true);
      window.addEventListener("resize", dismissOnViewportChange);
      return () => {
        document.removeEventListener("pointerdown", dismiss);
        document.removeEventListener("keydown", handleOpenKeys, true);
        window.removeEventListener("scroll", dismissOnViewportChange, true);
        window.removeEventListener("resize", dismissOnViewportChange);
      };
    },
  );

  return (
    <>
      <button
        ref={trigger}
        class={`help-popover__trigger${props.class ? ` ${props.class}` : ""}`}
        type="button"
        aria-label={props.label}
        title={props.label}
        aria-haspopup="dialog"
        aria-expanded={open() ? "true" : "false"}
        aria-controls={open() ? id : undefined}
        onClick={() => {
          if (open()) close(true);
          else setOpen(true);
        }}
      >
        <Icon name="info" />
      </button>
      <Show when={open()}>
        <Portal mount={trigger?.closest<HTMLElement>(".dialog") ?? document.body}>
          <div ref={panel} class="help-popover" id={id} role="dialog" aria-label={props.title}>
            <div class="help-popover__head">
              <h2 class="help-popover__title">{props.title}</h2>
              <button
                ref={closeButton}
                class="help-popover__close"
                type="button"
                aria-label={props.closeLabel}
                onClick={() => close(true)}
              >
                <Icon name="x" size="sm" />
              </button>
            </div>
            <dl class="help-popover__list">
              <For each={props.entries}>
                {(entry) => (
                  <div class="help-popover__entry">
                    <dt class="help-popover__term">{entry.term}</dt>
                    <dd class="help-popover__detail">{entry.detail}</dd>
                  </div>
                )}
              </For>
            </dl>
          </div>
        </Portal>
      </Show>
    </>
  );
}
