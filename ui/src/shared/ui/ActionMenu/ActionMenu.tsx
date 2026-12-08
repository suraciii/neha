import { Portal } from "@solidjs/web";
import { createEffect, createSignal, createUniqueId, For, onCleanup, Show } from "solid-js";
import Icon, { type IconName } from "@/shared/ui/Icon";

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
  disabled?: boolean;
  actionClass?: string;
  onTrigger?: (trigger: HTMLButtonElement) => void;
}) {
  const [open, setOpen] = createSignal(false);
  const id = createUniqueId();
  let trigger: HTMLButtonElement | undefined;
  let panel: HTMLDivElement | undefined;

  function place() {
    if (!trigger || !panel) return;
    const anchor = trigger.getBoundingClientRect();
    const bounds = panel.getBoundingClientRect();
    const gutter = 8;
    const left = Math.min(
      Math.max(gutter, anchor.right - bounds.width),
      Math.max(gutter, window.innerWidth - bounds.width - gutter),
    );
    const above = anchor.top - bounds.height - 4;
    const top =
      above >= gutter
        ? above
        : Math.min(anchor.bottom + 4, window.innerHeight - bounds.height - gutter);
    panel.style.left = `${left}px`;
    panel.style.top = `${Math.max(gutter, top)}px`;
  }

  function close(restore = false) {
    if (!open()) return;
    setOpen(false);
    if (restore && trigger?.isConnected) trigger.focus();
  }

  function enabledItems(): HTMLButtonElement[] {
    return Array.from(
      panel?.querySelectorAll<HTMLButtonElement>("[role='menuitem']:not(:disabled)") ?? [],
    );
  }

  function focusItem(index: number) {
    enabledItems()[index]?.focus();
  }

  function onKeyDown(event: KeyboardEvent) {
    if (!open()) return;
    const items = enabledItems();
    const current = items.indexOf(document.activeElement as HTMLButtonElement);
    if (event.key === "Escape") {
      event.preventDefault();
      event.stopPropagation();
      close(true);
      return;
    }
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
      place();
      queueMicrotask(() => {
        if (enabledItems().length > 0) focusItem(0);
        else trigger?.focus();
      });
      const dismiss = (event: PointerEvent) => {
        if (panel?.contains(event.target as Node) || trigger?.contains(event.target as Node))
          return;
        close();
      };
      document.addEventListener("pointerdown", dismiss);
      window.addEventListener("resize", place);
      return () => {
        document.removeEventListener("pointerdown", dismiss);
        window.removeEventListener("resize", place);
      };
    },
  );

  onCleanup(() => close());

  return (
    <>
      <button
        ref={(element) => {
          trigger = element;
          props.onTrigger?.(element);
        }}
        class={props.actionClass ?? "btn btn--quiet"}
        type="button"
        aria-label={props.label}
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
        <Icon name="more" size="sm" />
      </button>
      <Show when={open()}>
        <Portal mount={trigger?.closest<HTMLElement>(".dialog") ?? document.body}>
          <div
            ref={panel}
            class="action-menu"
            id={id}
            role="menu"
            aria-label={props.label}
            onKeyDown={onKeyDown}
          >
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
        </Portal>
      </Show>
    </>
  );
}
