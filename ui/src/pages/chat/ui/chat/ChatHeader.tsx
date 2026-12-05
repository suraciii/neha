import { Show } from "solid-js";
import { computerOffersScreen } from "@/shared/api";
import { t } from "@/shared/i18n";
import BotAvatar from "@/shared/ui/BotAvatar";
import Icon from "@/shared/ui/Icon";
import MemberPictures from "@/shared/ui/MemberPictures";
import { computerCanControl, localComputerCanWatch } from "../../model/computer";
import type { GroupView } from "../../model/groupView";
import type { createNotificationMuteToggle } from "../../model/notifications";
import type { GroupAction } from "../GroupActionDialog";
import type { ChatViewProps } from "./props";
import type { ChatStatusView } from "./status";

type ChatHeaderProps = Pick<
  ChatViewProps,
  | "account"
  | "users"
  | "bots"
  | "bot"
  | "chat"
  | "group"
  | "computer"
  | "localComputerId"
  | "busy"
  | "canStop"
  | "stopping"
  | "screenOpen"
  | "onStop"
  | "onScreenToggle"
  | "onBack"
  | "onBot"
> & {
  status: ChatStatusView;
  groupNotifications: ReturnType<typeof createNotificationMuteToggle>;
  onJumpToWait: () => void;
  onOpenMembers: () => void;
  onGroupAction: (action: GroupAction) => void;
  groupView: GroupView;
  onGroupView: (view: GroupView) => void;
};

// The Chat header: one identity control, Group controls, the waiting pill, and
// the Run's working, stop, screen, and failed marks.
export default function ChatHeader(props: ChatHeaderProps) {
  const { status, groupNotifications } = props;
  const available = () => props.chat?.bot_usable !== false;
  const hosted = () => computerOffersScreen(props.computer);
  const localWatch = () =>
    localComputerCanWatch(props.computer, props.bot, props.account.id, props.localComputerId);
  const readOnly = () =>
    !computerCanControl(props.computer, props.bot, props.account.id, props.localComputerId);
  const screenLabel = () => {
    if (props.screenOpen) return readOnly() ? t("chat.screen.hideReadOnly") : t("chat.screen.hide");
    return readOnly() ? t("chat.screen.watch") : t("chat.screen");
  };
  const screenAria = () => {
    if (props.screenOpen) {
      return readOnly()
        ? t("chat.screen.hideReadOnlyAria", { name: status.title() })
        : t("chat.screen.hide");
    }
    return readOnly() ? t("chat.screen.watchAria", { name: status.title() }) : t("chat.screen");
  };

  return (
    <header class={`chat__head${props.group ? " chat__head--group" : ""}`}>
      <button class="chat__back" type="button" onClick={props.onBack} aria-label={t("chat.back")}>
        <Icon name="chevron-left" size="sm" />
      </button>
      {/* The Bot's identity is one control: the picture, the name, and a
          quiet chevron open its details panel, so the header offers a single
          focus target instead of a picture and a name that lead to the same
          place. On a phone the same control is the reference's floating name
          pill; the wrapper generates no box above the narrow breakpoint. */}
      <div class="chat__identity">
        <Show
          when={props.group}
          fallback={
            <Show
              when={available() && props.bot}
              fallback={
                <>
                  <BotAvatar
                    name={status.title()}
                    size="sm"
                    shape={props.chat?.bot_picture?.shape}
                    colour={props.chat?.bot_picture?.colour}
                    value={props.chat?.bot_picture?.value ?? undefined}
                  />
                  <div class="chat__titles">
                    <h1>{status.title()}</h1>
                  </div>
                </>
              }
            >
              {(bot) => (
                <div class="chat__titles">
                  <h1>
                    <button
                      class="chat__name"
                      type="button"
                      aria-label={t("chat.openBot", { name: status.title() })}
                      onClick={props.onBot}
                    >
                      <span class="chat__avatar">
                        <BotAvatar
                          name={status.title()}
                          size="sm"
                          shape={bot().picture?.shape}
                          colour={bot().picture?.colour}
                          value={bot().picture?.value ?? undefined}
                        />
                      </span>
                      <span class="chat__name-text">{status.title()}</span>
                      <Icon name="chevron-right" size="sm" class="chat__name-chev" />
                    </button>
                  </h1>
                </div>
              )}
            </Show>
          }
        >
          {(group) => (
            <div class="chat__titles">
              <h1>
                <button
                  class="chat__name chat__name--group"
                  type="button"
                  aria-label={t("group.members.open", { name: group().name })}
                  onClick={props.onOpenMembers}
                >
                  <MemberPictures
                    group={group()}
                    bots={props.bots ?? []}
                    users={props.users}
                    size="sm"
                  />
                  <span class="chat__name-text">{group().name}</span>
                  <Icon name="users" size="sm" class="chat__name-chev" />
                </button>
              </h1>
            </div>
          )}
        </Show>
      </div>
      <Show when={props.group}>
        <div class="chat__group-view" role="tablist" aria-label={t("group.view.label")}>
          <button
            id="group-view-stream"
            class="chat__group-view-button"
            type="button"
            role="tab"
            aria-selected={props.groupView === "stream" ? "true" : "false"}
            aria-controls="group-stream-panel"
            onClick={() => props.onGroupView("stream")}
          >
            {t("group.view.stream")}
          </button>
          <button
            id="group-view-threads"
            class="chat__group-view-button"
            type="button"
            role="tab"
            aria-selected={props.groupView === "threads" ? "true" : "false"}
            aria-controls="group-threads-panel"
            onClick={() => props.onGroupView("threads")}
          >
            {t("group.view.threads")}
          </button>
          <button
            id="group-view-board"
            class="chat__group-view-button"
            type="button"
            role="tab"
            aria-selected={props.groupView === "board" ? "true" : "false"}
            aria-controls="group-board-panel"
            onClick={() => props.onGroupView("board")}
          >
            {t("group.view.board")}
          </button>
        </div>
      </Show>
      <Show when={props.group}>
        {(group) => (
          <button
            class={`chat__group-mute${groupNotifications.muted() ? " is-muted" : ""}`}
            type="button"
            aria-label={
              groupNotifications.muted()
                ? t("notify.group.unmute", { name: group().name })
                : t("notify.group.mute", { name: group().name })
            }
            title={
              groupNotifications.muted()
                ? t("notify.group.unmute", { name: group().name })
                : t("notify.group.mute", { name: group().name })
            }
            aria-pressed={groupNotifications.muted() ? "true" : "false"}
            disabled={groupNotifications.busy()}
            onClick={() => void groupNotifications.toggle()}
          >
            <Icon name="bell" size="sm" />
          </button>
        )}
      </Show>
      <Show when={props.group}>
        {(group) => (
          <Show when={group().owner === props.account.id || group().everyone === undefined}>
            <button
              class={`chat__group-action${group().owner === props.account.id ? " chat__group-action--danger" : ""}`}
              type="button"
              aria-label={
                group().owner === props.account.id
                  ? t("group.delete.aria", { name: group().name })
                  : t("group.leave.aria", { name: group().name })
              }
              title={
                group().owner === props.account.id
                  ? t("group.delete.action")
                  : t("group.leave.action")
              }
              onClick={() =>
                props.onGroupAction(group().owner === props.account.id ? "delete" : "leave")
              }
            >
              <Icon name={group().owner === props.account.id ? "x" : "arrow-right"} size="sm" />
              <span class="chat__group-action-long">
                {group().owner === props.account.id
                  ? t("group.delete.action")
                  : t("group.leave.action")}
              </span>
            </button>
          </Show>
        )}
      </Show>
      <Show when={available() && status.waitingForAnswer()}>
        <button
          class="chat__attention"
          type="button"
          aria-label={status.attention().long}
          title={status.attention().long}
          onClick={props.onJumpToWait}
        >
          <Icon name="alert" size="sm" />
          <span class="chat__attention-long">{status.attention().long}</span>
          <span class="chat__attention-short">{status.attention().short}</span>
        </button>
      </Show>
      <Show when={available() && props.bot && (hosted() || localWatch())}>
        <button
          class={props.screenOpen ? "chat__screen chat__screen--open" : "chat__screen"}
          type="button"
          onClick={props.onScreenToggle}
          aria-label={screenAria()}
          title={screenAria()}
        >
          <Icon name="monitor" size="sm" />
          <span class="chat__screen-long">{screenLabel()}</span>
        </button>
      </Show>
      <Show when={available() && props.busy && !status.waitingForAnswer() && !status.failed()}>
        <span
          class="chat__state"
          role="status"
          aria-label={t("chat.working")}
          title={t("chat.working")}
        >
          <Icon name="clock" size="sm" />
          <span class="chat__state-long">{t("chat.working")}</span>
        </span>
      </Show>
      <Show when={available() && props.canStop}>
        <button
          class="chat__stop"
          type="button"
          aria-label={t("chat.stop.aria", { name: status.title() })}
          title={t("chat.stop")}
          disabled={props.stopping}
          onClick={props.onStop}
        >
          <Show when={props.stopping} fallback={<Icon name="stop" size="sm" />}>
            <Icon name="clock" size="sm" />
          </Show>
          <span class="chat__stop-label">
            {props.stopping ? t("chat.stopping") : t("chat.stop")}
          </span>
        </button>
      </Show>
      <Show when={available() && status.failed()}>
        <span
          class="chat__state chat__state--failed"
          role="status"
          aria-label={t("chat.failed")}
          title={t("chat.failed")}
        >
          <Icon name="alert" size="sm" />
          <span class="chat__state-long">{t("chat.failed")}</span>
        </span>
      </Show>
    </header>
  );
}
