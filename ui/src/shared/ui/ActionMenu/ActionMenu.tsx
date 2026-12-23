import type { JSX } from "@solidjs/web";
import { createSignal, createUniqueId, For, Show } from "solid-js";
import type { IconName } from "@/shared/ui/Icon";
import IconButton, { type IconButtonProps } from "@/shared/ui/IconButton";
import { MenuItem, MenuPanel, MenuSeparator } from "@/shared/ui/Menu";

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
  /** Trigger shape/variant/size/tone; defaults to the quiet square icon-btn. */
  actionShape?: IconButtonProps["shape"];
  actionVariant?: IconButtonProps["variant"];
  actionSize?: IconButtonProps["size"];
  actionTone?: IconButtonProps["tone"];
  /** Extra page-level class for the trigger, never a raw `icon-btn--*` token. */
  actionClass?: string;
  triggerIcon?: IconName;
  onTrigger?: (trigger: HTMLButtonElement) => void;
}) {
  const [open, setOpen] = createSignal(false);
  const id = createUniqueId();
  let trigger: HTMLButtonElement | undefined;
  const dangerSplitIndex = () => {
    const index = props.items.findIndex((item) => item.danger);
    return index > 0 ? index : -1;
  };

  return (
    <>
      <IconButton
        ref={(element) => {
          trigger = element;
          props.onTrigger?.(element);
        }}
        icon={props.triggerIcon ?? "more"}
        label={props.label}
        shape={props.actionShape}
        variant={props.actionVariant}
        size={props.actionSize}
        tone={props.actionTone}
        class={props.actionClass}
        ariaHasPopup="menu"
        ariaExpanded={open()}
        ariaControls={open() ? id : undefined}
        disabled={props.disabled}
        onClick={() => setOpen(!open())}
      />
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
          {(item, index) => (
            <>
              <Show when={index() === dangerSplitIndex()}>
                <MenuSeparator />
              </Show>
              <MenuItem
                label={item.label}
                ariaLabel={item.ariaLabel}
                icon={item.icon}
                danger={item.danger}
                disabled={item.disabled}
                onSelect={item.onSelect}
              />
            </>
          )}
        </For>
      </MenuPanel>
    </>
  );
}
