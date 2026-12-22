import { For, Show } from "solid-js";
import { type MenuCloseReason, MenuItem, MenuPanel, MenuSeparator } from "@/shared/ui/Menu";
import type { FileMenuAction } from "../../model/fileMenu";

export interface FileMenuProps {
  open: boolean;
  anchor?: HTMLElement;
  point?: { x: number; y: number } | null;
  // Names the menu for a reader; the row's own actions.
  label: string;
  actions: FileMenuAction[];
  onClose: (reason: MenuCloseReason) => void;
}

// One File's quick actions as a portalled menu. The panel owns the keyboard
// and focus return; this component only paints the actions the surface
// supplied, in order, with the destructive one last and set apart.
export default function FileMenu(props: FileMenuProps) {
  return (
    <MenuPanel
      open={props.open}
      anchor={props.anchor}
      point={props.point ?? null}
      label={props.label}
      onClose={props.onClose}
      align="start"
      minWidth={200}
      maxWidth={280}
    >
      <For each={props.actions}>
        {(action) => (
          <>
            <Show when={action.separatorBefore === true}>
              <MenuSeparator />
            </Show>
            <MenuItem
              label={action.label}
              ariaLabel={action.ariaLabel}
              icon={action.icon}
              danger={action.danger}
              disabled={action.disabled}
              data-file-menu-action={action.id}
              onSelect={action.onSelect}
            />
          </>
        )}
      </For>
    </MenuPanel>
  );
}
