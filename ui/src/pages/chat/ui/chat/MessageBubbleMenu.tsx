import { For } from "solid-js";
import { t } from "@/shared/i18n";
import { type MenuCloseReason, MenuItem, MenuPanel } from "@/shared/ui/Menu";
import type { MessageActionItem } from "./messageActions";

export interface MessageBubbleMenuProps {
  // The Message whose bubble opened the menu, for the test and e2e hook.
  messageId: string;
  open: boolean;
  // The message's own focusable action control. The bubble is a plain div, so
  // the menu's focus owner and keyboard return land on a real control inside
  // the same Message (and the same Modal, when one is open).
  anchor?: HTMLElement;
  point: { x: number; y: number } | null;
  items: MessageActionItem[];
  sheet?: boolean;
  onClose: (reason: MenuCloseReason) => void;
}

// One Message bubble's context menu. It shares the message's action
// controller with the hover controls, so every item runs the same handler and
// reads the same copy, speech, and Run state.
export default function MessageBubbleMenu(props: MessageBubbleMenuProps) {
  return (
    <MenuPanel
      anchor={props.anchor}
      point={props.point}
      open={props.open}
      sheet={props.sheet}
      label={t("chat.message.actions")}
      onClose={props.onClose}
      align="start"
      minWidth={180}
      maxWidth={280}
      class={props.sheet ? "message-sheet" : undefined}
      panelRef={(element) => {
        element.dataset.messageMenu = props.messageId;
      }}
    >
      <For each={props.items}>
        {(item) => (
          <MenuItem
            label={item.label}
            ariaLabel={item.ariaLabel}
            icon={item.icon}
            disabled={item.disabled}
            data-message-menu-action={item.action}
            onSelect={item.onSelect}
          />
        )}
      </For>
    </MenuPanel>
  );
}
