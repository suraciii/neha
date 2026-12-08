import type { JSX } from "@solidjs/web";
import { createEffect, createSignal, createUniqueId, For } from "solid-js";
import Icon from "@/shared/ui/Icon";
import Popover from "@/shared/ui/Popover";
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

// A quiet icon trigger opens a short reference on demand. The popover is
// non-modal: it never covers the form, Escape or a pointer elsewhere dismisses
// it, and focus returns to the trigger when the reader leaves it by keyboard.
export default function HelpPopover(props: HelpPopoverProps): JSX.Element {
  const [open, setOpen] = createSignal(false);
  const id = createUniqueId();
  let trigger: HTMLButtonElement | undefined;
  let closeButton: HTMLButtonElement | undefined;

  function close(restore = false) {
    if (!open()) return;
    setOpen(false);
    if (restore && trigger?.isConnected) trigger.focus();
  }

  // The note is non-modal: Tab leaves it, and the close control is its one tab
  // stop. Escape is the popover's own layer now.
  function handleOpenKeys(event: KeyboardEvent) {
    if (event.key === "Tab") close(true);
  }

  createEffect(
    () => open(),
    (opened) => {
      if (opened) queueMicrotask(() => closeButton?.focus());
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
      <Popover
        anchor={trigger}
        open={open()}
        onClose={() => close(true)}
        maxWidth={320}
        class="help-popover"
      >
        <div id={id} role="dialog" aria-label={props.title} onKeyDown={handleOpenKeys}>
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
      </Popover>
    </>
  );
}
