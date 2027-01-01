import type { JSX } from "@solidjs/web";
import { createEffect, createSignal, For, Show } from "solid-js";
import { t } from "@/shared/i18n";
import { type MenuCloseReason, MenuItem, MenuPanel } from "@/shared/ui/Menu";
import type { MessageActionItem } from "./messageActions";

export interface MessageSheetModel {
  author: string;
  avatar: JSX.Element;
  time: string;
  timeAt?: string;
  excerpt: string;
  quick: MessageActionItem[];
  // Present only when this Message has body text to select.
  selectText?: () => void;
  // Secondary page items (copy code, Markdown, Run details).
  more: MessageActionItem[];
}

export interface MessageBubbleMenuProps {
  messageId: string;
  open: boolean;
  anchor?: HTMLElement;
  point: { x: number; y: number } | null;
  items: MessageActionItem[];
  sheet?: boolean;
  // The one-to-one and Group main streams share the rich Sheet. A Thread's
  // tap Sheet still uses the flat `items` list.
  sheetModel?: MessageSheetModel;
  // A continuation row's desktop menu names its author and send time above
  // the full action set; the Sheet carries the same facts in its own header.
  menuContext?: { author: string; time: string; timeAt?: string };
  onClose: (reason: MenuCloseReason) => void;
}

function SelectTextIcon() {
  return (
    <svg
      class="icon icon--sm message-sheet__select-icon"
      viewBox="0 0 24 24"
      aria-hidden="true"
      fill="none"
      stroke="currentColor"
      stroke-width="1.7"
      stroke-linecap="round"
      stroke-linejoin="round"
    >
      <path d="M7 3h3q2 0 2 2v14q0 2-2 2H7M17 3h-3q-2 0-2 2m5 16h-3q-2 0-2-2M9 12h6" />
    </svg>
  );
}

// One Message bubble's context menu and action sheet. It shares the message's
// action controller with the hover controls, so every item runs the same
// handler and reads the same copy, speech, and Run state.
export default function MessageBubbleMenu(props: MessageBubbleMenuProps) {
  const [page, setPage] = createSignal<"main" | "more">("main");
  let panelEl: HTMLDivElement | undefined;
  const model = () => (props.sheet === true ? props.sheetModel : undefined);

  createEffect(
    () => [props.open, props.messageId] as const,
    () => {
      setPage("main");
    },
  );

  function focusInPanel(selector: string): void {
    queueMicrotask(() => {
      if (!panelEl?.isConnected || page() === "more") return;
      panelEl.querySelector<HTMLElement>(selector)?.focus({ preventScroll: true });
    });
  }

  function openMore(): void {
    setPage("more");
    queueMicrotask(() => {
      if (!panelEl?.isConnected) return;
      const first = panelEl.querySelector<HTMLElement>(
        '.message-sheet__more-list [role="menuitem"]:not(:disabled):not([aria-disabled="true"])',
      );
      first?.focus({ preventScroll: true });
    });
  }

  function backToMain(): void {
    setPage("main");
    focusInPanel('[data-message-menu-submenu="more"]');
  }

  return (
    <MenuPanel
      anchor={props.anchor}
      point={props.point}
      open={props.open}
      sheet={props.sheet}
      trapTab={model() !== undefined}
      label={
        model() && page() === "more"
          ? t("chat.message.moreActionsSheet")
          : t("chat.message.actions")
      }
      onClose={props.onClose}
      onEscape={() => {
        if (model() && page() === "more") {
          backToMain();
          return true;
        }
        return false;
      }}
      align="start"
      minWidth={180}
      maxWidth={280}
      class={
        props.sheet ? (model() ? "message-sheet message-sheet--dm" : "message-sheet") : undefined
      }
      header={
        !model() && props.menuContext !== undefined ? (
          <div class="action-menu__head chat__menu-context" data-message-menu-context="true">
            <b>{props.menuContext.author}</b>
            <Show when={props.menuContext.time}>
              <time datetime={props.menuContext.timeAt}>{props.menuContext.time}</time>
            </Show>
          </div>
        ) : undefined
      }
      panelRef={(element) => {
        panelEl = element;
        element.dataset.messageMenu = props.messageId;
      }}
    >
      <Show
        when={model()}
        fallback={
          <For each={props.items}>
            {(item) => (
              <MenuItem
                label={item.label}
                ariaLabel={item.ariaLabel}
                icon={item.icon}
                iconEnd={item.iconEnd}
                ariaHasPopup={item.ariaHasPopup}
                disabled={item.disabled}
                data-message-menu-action={item.action}
                onSelect={item.onSelect}
              />
            )}
          </For>
        }
      >
        {(sheetModel) => (
          <>
            <div class="message-sheet__context">
              <span class="message-sheet__avatar" aria-hidden="true">
                {sheetModel().avatar}
              </span>
              <div class="message-sheet__whom">
                <div class="message-sheet__meta">
                  <b>{sheetModel().author}</b>
                  <Show when={sheetModel().time}>
                    {(time) => <time datetime={sheetModel().timeAt}>{time()}</time>}
                  </Show>
                </div>
                <div class="message-sheet__excerpt">{sheetModel().excerpt}</div>
              </div>
            </div>
            <Show when={page() === "main"}>
              <Show when={sheetModel().quick.length > 0}>
                <div class="message-sheet__quick">
                  <For each={sheetModel().quick}>
                    {(item) => (
                      <MenuItem
                        class="message-sheet__quick-item"
                        label={item.label}
                        ariaLabel={item.ariaLabel}
                        icon={item.icon}
                        disabled={item.disabled}
                        data-message-menu-action={item.action}
                        onSelect={item.onSelect}
                      />
                    )}
                  </For>
                </div>
              </Show>
              <Show when={sheetModel().selectText}>
                {(selectText) => (
                  <MenuItem
                    class="message-sheet__select"
                    label={t("chat.message.selectText")}
                    start={<SelectTextIcon />}
                    data-message-menu-action="selectText"
                    onSelect={selectText()}
                  />
                )}
              </Show>
              <Show when={sheetModel().more.length > 0}>
                <MenuItem
                  class="message-sheet__more"
                  label={t("chat.message.moreActions")}
                  icon="more"
                  iconEnd="chevron-right"
                  ariaHasPopup="menu"
                  submenu
                  data-message-menu-submenu="more"
                  onSelect={openMore}
                />
              </Show>
              <MenuItem
                class="message-sheet__cancel"
                label={t("common.cancel")}
                data-message-menu-cancel="true"
                onSelect={() => {}}
              />
            </Show>
            <Show when={page() === "more"}>
              <div class="message-sheet__more-list">
                <For each={sheetModel().more}>
                  {(item) => (
                    <MenuItem
                      label={item.label}
                      ariaLabel={item.ariaLabel}
                      icon={item.icon}
                      iconEnd={item.iconEnd}
                      ariaHasPopup={item.ariaHasPopup}
                      disabled={item.disabled}
                      data-message-menu-action={item.action}
                      onSelect={item.onSelect}
                    />
                  )}
                </For>
              </div>
              <MenuItem
                class="message-sheet__cancel message-sheet__back"
                label={t("chat.message.back")}
                keepOpen
                data-message-menu-back="true"
                onSelect={backToMain}
              />
            </Show>
          </>
        )}
      </Show>
    </MenuPanel>
  );
}
