import type { JSX } from "@solidjs/web";
import { createSignal, createUniqueId, For } from "solid-js";
import Icon, { type IconName } from "@/shared/ui/Icon";
import { MenuItem, MenuPanel } from "@/shared/ui/Menu";

export interface ActionMenuItem {
  label: string;
  ariaLabel?: string;
  icon?: IconName;
  danger?: boolean;
  disabled?: boolean;
  onSelect: () => void;
}

// One quiet more-icon trigger opens a MenuPanel over its row. The panel owns
// the keyboard and the focus return; this preset only names the trigger shape
// and the flat item list most rows want.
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
        onClick={() => setOpen(!open())}
      >
        <Icon name={props.triggerIcon ?? "more"} size="sm" />
      </button>
      <MenuPanel
        anchor={trigger}
        open={open()}
        label={props.label}
        onClose={() => setOpen(false)}
        align="end"
        minWidth={180}
        maxWidth={280}
        panelRef={(element) => {
          element.id = id;
        }}
        header={
          props.header === undefined ? undefined : (
            <div class="action-menu__head">{props.header}</div>
          )
        }
      >
        <For each={props.items}>
          {(item) => (
            <MenuItem
              label={item.label}
              ariaLabel={item.ariaLabel}
              icon={item.icon}
              danger={item.danger}
              disabled={item.disabled}
              onSelect={item.onSelect}
            />
          )}
        </For>
      </MenuPanel>
    </>
  );
}
