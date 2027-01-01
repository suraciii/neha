// The Roster's Group rows: the active/archived filter, each Group's row, and
// the retained archived list. The roster owns the shared row menu and press
// scope; the rows read them through the controller.

import type { Accessor } from "solid-js";
import { createEffect, createMemo, createSignal, For, onCleanup, Show } from "solid-js";
import type { AttentionEntry, NotificationScope } from "@/shared/api";
import { t } from "@/shared/i18n";
import { conversationWaitingForMe, type GroupWaiting } from "@/shared/lib/domain";
import IconButton from "@/shared/ui/IconButton";
import type { PopoverPoint } from "@/shared/ui/Popover";
import SegmentedControl from "@/shared/ui/SegmentedControl";
import { GroupRow } from "./Groups";
import type {
  RosterActionsPort,
  RosterChromePort,
  RosterDataPort,
  RosterSelectionPort,
} from "./rosterPorts";
import type { RowPressBinding } from "./rowPress";

export interface RosterGroupsRows {
  attentionByConversation: Accessor<Map<string, AttentionEntry>>;
  groupWaitingByConversation: Accessor<Map<string, GroupWaiting>>;
  chatSurfaceActive: Accessor<boolean>;
  rowPressHandlers: (kind: "group", id: () => string, activate: () => void) => RowPressBinding;
  rowMenuFor: (
    kind: "group",
    id: string,
  ) => { anchor: HTMLElement; point: PopoverPoint | null } | null;
  openRowMenu: (kind: "group", id: string, anchor: HTMLElement, point: PopoverPoint | null) => void;
  closeRowMenu: (returnFocus?: boolean) => void;
  draftOf: (conversationId: string | null) => string;
}

interface RosterGroupsSectionProps {
  data: RosterDataPort;
  selection: RosterSelectionPort;
  actions: RosterActionsPort;
  chrome: RosterChromePort;
  rows: RosterGroupsRows;
}

export default function RosterGroupsSection(props: RosterGroupsSectionProps) {
  // Which Group list the roster shows: active Groups by default, archived ones
  // on request when any exist.
  const [showArchivedGroups, setShowArchivedGroups] = createSignal(false);
  const activeGroups = createMemo(() =>
    (props.data.groups() ?? []).filter((group) => group.archived !== true),
  );
  const archivedGroups = createMemo(() =>
    (props.data.groups() ?? []).filter((group) => group.archived === true),
  );
  const hasArchivedGroups = () => archivedGroups().length > 0;
  const visibleGroups = createMemo(() =>
    showArchivedGroups() && hasArchivedGroups() ? archivedGroups() : activeGroups(),
  );
  createEffect(
    () => hasArchivedGroups(),
    (archived) => {
      if (!archived) setShowArchivedGroups(false);
    },
  );

  return (
    <Show when={(props.data.groups() ?? []).length > 0}>
      <Show when={props.data.bots().length > 0 || hasArchivedGroups()}>
        <div class="roster__groups-head">
          <h2 class="roster__group-heading">{t("roster.groups")}</h2>
          <Show when={hasArchivedGroups() && !props.chrome.collapsed()}>
            <SegmentedControl<"active" | "archived">
              label={t("roster.groups")}
              value={showArchivedGroups() ? "archived" : "active"}
              items={[
                { value: "active", label: t("boards.active") },
                { value: "archived", label: t("boards.archived") },
              ]}
              onChange={(next) => setShowArchivedGroups(next === "archived")}
            />
          </Show>
        </div>
      </Show>
      <Show
        when={visibleGroups().length > 0}
        fallback={
          <Show when={!props.chrome.collapsed() && hasArchivedGroups() && !showArchivedGroups()}>
            <p class="roster__boards-empty">{t("group.archived.activeEmpty")}</p>
          </Show>
        }
      >
        <For each={visibleGroups()}>
          {(group) => {
            const waiting = () => props.rows.groupWaitingByConversation().get(group.id) ?? null;
            const waitingSummary = () =>
              conversationWaitingForMe(
                group.id,
                props.data.attention(),
                props.data.attentionSummons?.() ?? [],
                props.data.attentionTaskRequests?.() ?? [],
              );
            const entry = () =>
              waiting()?.targetEntry ?? props.rows.attentionByConversation().get(group.id);
            const press = props.rows.rowPressHandlers(
              "group",
              () => group.id,
              () => props.actions.onGroup?.(group, entry()),
            );
            onCleanup(press.cancel);
            const menu = () => props.rows.rowMenuFor("group", group.id);
            const scope = (): NotificationScope => ({ kind: "group", group: group.id });
            return (
              <div class="roster__item" data-group-item={group.id}>
                <GroupRow
                  group={group}
                  connectionUncertain={props.data.connectionUncertain?.() === true}
                  collapsed={props.chrome.collapsed()}
                  account={props.chrome.account()}
                  soloLocal={props.data.soloLocal()}
                  bots={props.data.bots()}
                  users={props.data.users() ?? []}
                  active={
                    props.rows.chatSurfaceActive() && props.selection.activeGroup()?.id === group.id
                  }
                  status={props.data.groupStatuses()?.[group.id] ?? "idle"}
                  progress={props.data.groupProgress()?.[group.id]}
                  preview={props.data.previews()[group.id]}
                  relevantPreview={props.data.relevantPreviews()?.[group.id]}
                  hasMention={props.data.mentionUnread()?.[group.id] === true}
                  muted={
                    props.chrome.notifications.muted({ kind: "space" }) ||
                    props.chrome.notifications.muted(scope())
                  }
                  unread={props.data.unread()[group.id] === true}
                  waiting={waiting()}
                  waitingSummary={waitingSummary()}
                  onOpen={() => props.actions.onGroup?.(group, entry())}
                  triggers={press.handlers}
                  mobile={props.chrome.mobile()}
                  draft={group.archived === true ? "" : props.rows.draftOf(group.id)}
                />
                <IconButton
                  icon="more"
                  label={t("group.more", { name: group.name })}
                  size="xs"
                  class="roster__row-more"
                  data-group-menu={group.id}
                  ariaHasPopup="menu"
                  ariaExpanded={menu() !== null}
                  onClick={(event) => {
                    if (menu() !== null) {
                      props.rows.closeRowMenu();
                      return;
                    }
                    props.rows.openRowMenu("group", group.id, event.currentTarget, null);
                  }}
                />
              </div>
            );
          }}
        </For>
      </Show>
    </Show>
  );
}
