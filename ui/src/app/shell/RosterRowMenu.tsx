// The Roster's row menus: one panel for the open Bot, Group, or Board row. The
// roster owns the open-menu state and the actions; this file renders the menu
// panels so a row keeps only its button and press triggers.
import { createEffect, For, Show } from "solid-js";
import { BotAvatar, MemberPictures } from "@/entities/bot";
import { type BoardMenuAction, boardMenuItems } from "@/pages/boards";
import type { BoardView, Bot, Chat, Group, NotificationScope } from "@/shared/api";
import { t } from "@/shared/i18n";
import { canManageGroup } from "@/shared/lib/domain";
import Icon from "@/shared/ui/Icon";
import { type MenuCloseReason, MenuItem, MenuPanel, MenuSeparator } from "@/shared/ui/Menu";
import type { PopoverPoint } from "@/shared/ui/Popover";
import type { RosterActionsPort, RosterChromePort, RosterDataPort } from "./rosterPorts";

export interface RosterBotMenuProps {
  data: RosterDataPort;
  actions: RosterActionsPort;
  chrome: RosterChromePort;
  open: boolean;
  anchor?: HTMLElement;
  point: PopoverPoint | null;
  menuId: string | null;
  bot: Bot | null;
  chat: Chat | null;
  error: string | null;
  panelRef: (element: HTMLDivElement) => void;
  onClose: (reason: MenuCloseReason) => void;
  onCloseMenu: () => void;
  onToggleMute: (bot: Bot) => void;
}

export function RosterBotMenu(props: RosterBotMenuProps) {
  let panel: HTMLDivElement | undefined;
  const bindPanel = (element: HTMLDivElement) => {
    panel = element;
    props.panelRef(element);
  };
  createEffect(
    () => ({ open: props.open, id: props.menuId }),
    ({ open, id }) => {
      if (!panel) return;
      if (open && id !== null) {
        panel.id = `bot-menu-${id}`;
        panel.dataset.botMenu = id;
        panel.dataset.botMenuPanel = id;
      } else {
        panel.id = "";
        delete panel.dataset.botMenu;
        delete panel.dataset.botMenuPanel;
      }
    },
  );
  const chat = () => props.chat;
  const unread = () => {
    const known = chat();
    return known !== null && props.data.unread()[known.id] === true;
  };
  return (
    <MenuPanel
      anchor={props.anchor}
      point={props.point}
      open={props.open}
      sheet={props.chrome.mobile()}
      onClose={props.onClose}
      retainFocusOnSelect
      align="start"
      minWidth={200}
      maxWidth={248}
      label={t("notify.rowMenu", { name: props.bot?.name ?? "" })}
      class={props.chrome.mobile() ? "roster-sheet" : undefined}
      panelRef={bindPanel}
    >
      <Show when={props.bot}>
        {(bot) => (
          <>
            <Show when={props.chrome.mobile()}>
              <span class="roster-sheet__head" role="presentation">
                <BotAvatar name={bot().name} size="sm" picture={bot().picture} />
                <span class="roster-sheet__name">{bot().name}</span>
              </span>
            </Show>
            <MenuItem
              icon="gear"
              label={t(
                bot().owner === props.chrome.account().id
                  ? "roster.menu.details"
                  : "roster.menu.viewDetails",
              )}
              ariaLabel={t(
                bot().owner === props.chrome.account().id
                  ? "roster.menu.detailsFor"
                  : "roster.menu.detailsFor",
                { name: bot().name },
              )}
              onSelect={() => {
                props.onCloseMenu();
                props.actions.onDetails(bot());
              }}
            />
            <Show when={chat() !== null && props.actions.onMarkUnread !== undefined}>
              <MenuItem
                icon="message"
                label={unread() ? t("roster.menu.markRead") : t("roster.menu.markUnread")}
                data-unread-action={bot().id}
                onSelect={() => {
                  const target = chat();
                  if (!target) return;
                  props.actions.onMarkUnread?.(target.id, props.data.unread()[target.id] !== true);
                  props.onCloseMenu();
                }}
              />
            </Show>
            <MenuItem
              icon="bell"
              label={
                props.chrome.notifications.muted({ kind: "bot", bot: bot().id })
                  ? t("notify.bot.unmute", { name: bot().name })
                  : t("notify.bot.mute", { name: bot().name })
              }
              data-mute-action={bot().id}
              ariaDisabled={props.chrome.notifications.busy({
                kind: "bot",
                bot: bot().id,
              })}
              onSelect={() => {
                if (props.chrome.notifications.busy({ kind: "bot", bot: bot().id })) return;
                void props.onToggleMute(bot());
              }}
            />
            <Show when={props.error}>
              <p class="field__error" role="alert">
                {props.error}
              </p>
            </Show>
            <Show when={bot().owner === props.chrome.account().id && bot().primary !== true}>
              <MenuSeparator />
              <MenuItem
                icon="trash"
                danger
                label={t("roster.menu.delete", { name: bot().name })}
                data-delete-action={bot().id}
                onSelect={() => {
                  props.onCloseMenu();
                  props.actions.onDelete(bot());
                }}
              />
            </Show>
          </>
        )}
      </Show>
    </MenuPanel>
  );
}

export interface RosterGroupMenuProps {
  data: RosterDataPort;
  actions: RosterActionsPort;
  chrome: RosterChromePort;
  open: boolean;
  anchor?: HTMLElement;
  point: PopoverPoint | null;
  menuId: string | null;
  group: Group | null;
  error: string | null;
  restoring: boolean;
  panelRef: (element: HTMLDivElement) => void;
  onClose: (reason: MenuCloseReason) => void;
  onCloseMenu: () => void;
  onToggleMute: (group: Group) => void;
  onRestore: (group: Group) => void;
}

export function RosterGroupMenu(props: RosterGroupMenuProps) {
  let panel: HTMLDivElement | undefined;
  const bindPanel = (element: HTMLDivElement) => {
    panel = element;
    props.panelRef(element);
  };
  createEffect(
    () => ({ open: props.open, id: props.menuId }),
    ({ open, id }) => {
      if (!panel) return;
      if (open && id !== null) {
        panel.dataset.groupMenu = id;
        panel.dataset.groupMenuPanel = id;
      } else {
        delete panel.dataset.groupMenu;
        delete panel.dataset.groupMenuPanel;
      }
    },
  );
  return (
    <MenuPanel
      anchor={props.anchor}
      point={props.point}
      open={props.open}
      sheet={props.chrome.mobile()}
      onClose={props.onClose}
      retainFocusOnSelect
      align="start"
      minWidth={200}
      maxWidth={248}
      label={t("group.more", { name: props.group?.name ?? "" })}
      class={props.chrome.mobile() ? "roster-sheet" : undefined}
      panelRef={bindPanel}
    >
      <Show when={props.group}>
        {(group) => {
          const scope = (): NotificationScope => ({ kind: "group", group: group().id });
          return (
            <>
              <Show when={props.chrome.mobile()}>
                <span class="roster-sheet__head" role="presentation">
                  <MemberPictures
                    group={group()}
                    bots={props.data.bots()}
                    users={props.data.users() ?? []}
                    size="sm"
                  />
                  <span class="roster-sheet__name">{group().name}</span>
                </span>
              </Show>
              <Show when={canManageGroup(group(), props.chrome.account())}>
                <MenuItem
                  icon="gear"
                  label={t("group.settings.open")}
                  data-group-settings={group().id}
                  onSelect={() => {
                    props.onCloseMenu();
                    props.actions.onGroupSettings?.(group());
                  }}
                />
                <MenuItem
                  icon={group().archived === true ? "repeat" : "inbox"}
                  label={
                    group().archived === true
                      ? t("group.archived.restore")
                      : t("group.archive.action")
                  }
                  data-group-archive={group().id}
                  ariaDisabled={props.restoring}
                  onSelect={() => {
                    if (group().archived === true) {
                      void props.onRestore(group());
                    } else {
                      props.onCloseMenu();
                      props.actions.onGroupAction?.(group(), "archive");
                    }
                  }}
                />
              </Show>
              <Show when={props.actions.onMarkUnread !== undefined}>
                <MenuItem
                  icon="message"
                  label={
                    props.data.unread()[group().id] === true
                      ? t("roster.menu.markRead")
                      : t("roster.menu.markUnread")
                  }
                  data-group-unread={group().id}
                  onSelect={() => {
                    props.actions.onMarkUnread?.(
                      group().id,
                      props.data.unread()[group().id] !== true,
                    );
                    props.onCloseMenu();
                  }}
                />
              </Show>
              <MenuItem
                icon="bell"
                label={
                  props.chrome.notifications.muted(scope())
                    ? t("notify.group.unmute", { name: group().name })
                    : t("notify.group.mute", { name: group().name })
                }
                data-group-mute={group().id}
                ariaDisabled={props.chrome.notifications.busy(scope())}
                onSelect={() => void props.onToggleMute(group())}
              />
              <Show when={props.error}>
                <p class="field__error" role="alert">
                  {props.error}
                </p>
              </Show>
              <Show
                when={group().owner === props.chrome.account().id || group().everyone === undefined}
              >
                <MenuSeparator />
                <Show when={group().owner === props.chrome.account().id}>
                  <MenuItem
                    icon="trash"
                    danger
                    label={t("group.delete.action")}
                    data-group-delete={group().id}
                    onSelect={() => {
                      props.onCloseMenu();
                      props.actions.onGroupAction?.(group(), "delete");
                    }}
                  />
                </Show>
                <Show when={group().owner !== props.chrome.account().id}>
                  <MenuItem
                    icon="arrow-right"
                    danger
                    label={t("group.leave.action")}
                    data-group-leave={group().id}
                    onSelect={() => {
                      props.onCloseMenu();
                      props.actions.onGroupAction?.(group(), "leave");
                    }}
                  />
                </Show>
              </Show>
            </>
          );
        }}
      </Show>
    </MenuPanel>
  );
}

export interface RosterBoardMenuProps {
  data: RosterDataPort;
  chrome: RosterChromePort;
  open: boolean;
  anchor?: HTMLElement;
  point: PopoverPoint | null;
  menuId: string | null;
  board: BoardView | null;
  error: string | null;
  restoring: boolean;
  panelRef: (element: HTMLDivElement) => void;
  onClose: (reason: MenuCloseReason) => void;
  onAction: (board: BoardView, action: BoardMenuAction) => void;
}

export function RosterBoardMenu(props: RosterBoardMenuProps) {
  let panel: HTMLDivElement | undefined;
  const bindPanel = (element: HTMLDivElement) => {
    panel = element;
    props.panelRef(element);
  };
  createEffect(
    () => ({ open: props.open, id: props.menuId }),
    ({ open, id }) => {
      if (!panel) return;
      if (open && id !== null) {
        panel.dataset.boardMenu = id;
        panel.dataset.boardMenuPanel = id;
      } else {
        delete panel.dataset.boardMenu;
        delete panel.dataset.boardMenuPanel;
      }
    },
  );
  return (
    <MenuPanel
      anchor={props.anchor}
      point={props.point}
      open={props.open}
      sheet={props.chrome.mobile()}
      onClose={props.onClose}
      retainFocusOnSelect
      align="start"
      minWidth={200}
      maxWidth={248}
      label={t("boards.more", { name: props.board?.name ?? "" })}
      class={props.chrome.mobile() ? "roster-sheet" : undefined}
      panelRef={bindPanel}
    >
      <Show when={props.board}>
        {(board) => (
          <>
            <Show when={props.chrome.mobile()}>
              <span class="roster-sheet__head" role="presentation">
                <Icon name="columns" size="sm" />
                <span class="roster-sheet__name">{board().name}</span>
              </span>
            </Show>
            <For
              keyed={(item) => item.action}
              each={boardMenuItems({
                board: board(),
                account: props.chrome.account(),
                soloLocal: props.data.soloLocal(),
                muted: props.chrome.notifications.muted({ kind: "board", board: board().board }),
                muteBusy: props.chrome.notifications.busy({ kind: "board", board: board().board }),
                actionBusy: props.restoring,
              })}
            >
              {(item) => (
                <>
                  <Show when={item().separatorBefore}>
                    <MenuSeparator />
                  </Show>
                  <MenuItem
                    icon={item().icon}
                    label={item().label}
                    danger={item().danger}
                    ariaDisabled={item().disabled}
                    data-board-action={item().action}
                    onSelect={() => props.onAction(board(), item().action)}
                  />
                </>
              )}
            </For>
            <Show when={props.error}>
              <p class="field__error" role="alert">
                {props.error}
              </p>
            </Show>
          </>
        )}
      </Show>
    </MenuPanel>
  );
}
