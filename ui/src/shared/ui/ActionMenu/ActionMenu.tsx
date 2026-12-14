import type { JSX } from "@solidjs/web";
import { createEffect, createSignal, createUniqueId, For, Show } from "solid-js";
import Icon, { type IconName } from "@/shared/ui/Icon";
import Popover from "@/shared/ui/Popover";

export interface ActionMenuItem {
  label: string;
  ariaLabel?: string;
  icon?: IconName;
  danger?: boolean;
  disabled?: boolean;
  onSelect: () => void;
}

// One quiet trigger opens a keyboard-navigable list over its row. The trigger
// stays mounted when a choice opens an inline confirmation, so Cancel can put
// focus back on the same persistent control.
export default function ActionMenu(props: {
  label: string;
  items: ActionMenuItem[];
  header?: JSX.Element;
  disabled?: boolean;
  actionClass?: string;
  triggerIcon?: IconName;
  onTrigger?: (trigger: HTMLButtonElement) => void;
}) {
  const [open, setOpen] = createSignal(false);
  const id = createUniqueId();
  let trigger: HTMLButtonElement | undefined;
  let list: HTMLDivElement | undefined;

  function close(restore = false) {
    if (!open()) return;
    setOpen(false);
    if (restore && trigger?.isConnected) trigger.focus();
  }

  function enabledItems(): HTMLButtonElement[] {
    return Array.from(
      list?.querySelectorAll<HTMLButtonElement>("[role='menuitem']:not(:disabled)") ?? [],
    );
  }

  function focusItem(index: number) {
    enabledItems()[index]?.focus();
  }

  // Escape is the popover's layer; this handler only walks the menu and lets
  // Tab leave it.
  function onKeyDown(event: KeyboardEvent) {
    if (!open()) return;
    const items = enabledItems();
    const current = items.indexOf(document.activeElement as HTMLButtonElement);
    if (items.length === 0) return;
    if (event.key === "ArrowDown" || event.key === "ArrowUp") {
      event.preventDefault();
      const step = event.key === "ArrowDown" ? 1 : -1;
      if (current < 0) {
        focusItem(step > 0 ? 0 : items.length - 1);
      } else {
        focusItem((current + step + items.length) % items.length);
      }
    } else if (event.key === "Home" || event.key === "End") {
      event.preventDefault();
      focusItem(event.key === "Home" ? 0 : items.length - 1);
    } else if (event.key === "Tab") {
      close();
    }
  }

  createEffect(
    () => open(),
    (opened) => {
      if (!opened) return;
      // The menu takes the keyboard on open, so a row action is one press and
      // then one arrow or Enter away.
      queueMicrotask(() => {
        const items = enabledItems();
        (items[0] ?? trigger)?.focus();
      });
    },
  );

  return (
    <>
      <button
        ref={(element) => {
          trigger = element;
          props.onTrigger?.(element);
        }}
        class={props.actionClass ?? "icon-btn"}
        type="button"
        aria-label={props.label}
        title={props.label}
        aria-haspopup="menu"
        aria-expanded={open() ? "true" : "false"}
        aria-controls={open() ? id : undefined}
        disabled={props.disabled}
        onKeyDown={onKeyDown}
        onClick={() => {
          if (open()) close(true);
          else setOpen(true);
        }}
      >
        <Icon name={props.triggerIcon ?? "more"} size="sm" />
      </button>
      <Popover
        anchor={trigger}
        open={open()}
        onClose={() => close(true)}
        align="end"
        minWidth={180}
        maxWidth={280}
        class="action-menu"
      >
        <div ref={list} id={id} role="menu" aria-label={props.label} onKeyDown={onKeyDown}>
          <Show when={props.header}>
            <div class="action-menu__head">{props.header}</div>
          </Show>
          <For each={props.items}>
            {(item) => (
              <button
                class={`action-menu__item${item.danger ? " action-menu__item--danger" : ""}`}
                type="button"
                role="menuitem"
                aria-label={item.ariaLabel}
                disabled={item.disabled}
                onClick={() => {
                  close(true);
                  item.onSelect();
                }}
              >
                <Show when={item.icon}>{(icon) => <Icon name={icon()} size="sm" />}</Show>
                {item.label}
              </button>
            )}
          </For>
        </div>
      </Popover>
    </>
  );
}
