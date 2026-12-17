import type { JSX } from "@solidjs/web";
import { createEffect, createSignal, createUniqueId, For } from "solid-js";
import IconButton from "@/shared/ui/IconButton";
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
    if (event.key === "Tab") {
      // The trigger takes the keyboard back before the browser can move it on
      // from the panel that is about to disappear.
      event.preventDefault();
      close(true);
    }
  }

  createEffect(
    () => open(),
    (opened) => {
      if (opened) queueMicrotask(() => closeButton?.focus());
    },
  );

  return (
    <>
      <IconButton
        ref={(element) => {
          trigger = element;
        }}
        icon="info"
        label={props.label}
        class={`help-popover__trigger${props.class ? ` ${props.class}` : ""}`}
        ariaHasPopup="dialog"
        ariaExpanded={open()}
        ariaControls={open() ? id : undefined}
        onClick={() => {
          if (open()) close(true);
          else setOpen(true);
        }}
      />
      <Popover
        anchor={trigger}
        open={open()}
        onClose={(reason) => close(reason === "escape")}
        maxWidth={320}
        role="dialog"
        label={props.title}
        id={id}
        class="help-popover"
        onKeyDown={handleOpenKeys}
      >
        <div class="help-popover__head">
          <h2 class="help-popover__title">{props.title}</h2>
          <IconButton
            ref={(element) => {
              closeButton = element;
            }}
            icon="x"
            label={props.closeLabel}
            class="help-popover__close"
            onClick={() => close(true)}
          />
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
      </Popover>
    </>
  );
}
