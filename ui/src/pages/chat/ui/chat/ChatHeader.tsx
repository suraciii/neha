import {
  type Accessor,
  createEffect,
  createSignal,
  createUniqueId,
  For,
  onCleanup,
  Show,
} from "solid-js";
import { type Commands, computerOffersScreen, type RunStatus } from "@/shared/api";
import { t } from "@/shared/i18n";
import { dateTimeLabel } from "@/shared/lib/format";
import BotAvatar from "@/shared/ui/BotAvatar";
import Icon from "@/shared/ui/Icon";
import MemberPictures from "@/shared/ui/MemberPictures";
import { computerCanControl, localComputerCanWatch } from "../../model/computer";
import type { GroupView } from "../../model/groupView";
import type { createNotificationMuteToggle } from "../../model/notifications";
import {
  readSubagent,
  type SubagentDetail,
  type SubagentItem,
  stopSubagent,
} from "../../model/runtime";
import type { GroupAction } from "../GroupActionDialog";
import { backgroundItem, backgroundStatus } from "./background";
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
  | "messages"
  | "commands"
  | "threadRequest"
  | "conversationId"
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

function subagentStatus(status: RunStatus): string {
  if (status === "queued" || status === "waiting" || status === "running") {
    return backgroundStatus(status);
  }
  if (status === "succeeded") return t("chat.activity.succeeded");
  if (status === "failed") return t("chat.activity.failed");
  if (status === "cancelled") return t("chat.stopped");
  return t("chat.activity.unknown");
}

function activeSubagent(status: RunStatus): boolean {
  return status === "queued" || status === "running" || status === "waiting";
}

function SubagentRow(props: {
  item: SubagentItem;
  commands: Commands;
  accountId: string;
  canStop: boolean;
}) {
  const panelId = createUniqueId();
  const [expanded, setExpanded] = createSignal(false);
  const [detail, setDetail] = createSignal<SubagentDetail | null>(null);
  const [loading, setLoading] = createSignal(false);
  const [failed, setFailed] = createSignal(false);
  const [stopping, setStopping] = createSignal(false);
  const [stopFailed, setStopFailed] = createSignal<string | null>(null);
  let request = 0;
  const title = () => props.item.title || t("chat.subagent.label");

  async function load() {
    const current = ++request;
    setLoading(true);
    setFailed(false);
    setDetail(null);
    try {
      const answer = await readSubagent(props.commands, props.item.subagent);
      if (current !== request) return;
      setDetail(answer);
    } catch {
      if (current === request) setFailed(true);
    } finally {
      if (current === request) setLoading(false);
    }
  }

  createEffect(
    () =>
      expanded() ? `${props.item.subagent}/${props.item.run ?? ""}/${props.item.status}` : null,
    (key) => {
      if (key !== null) void load();
    },
  );
  onCleanup(() => {
    request += 1;
  });

  async function stop() {
    if (stopping()) return;
    setStopping(true);
    setStopFailed(null);
    try {
      await stopSubagent(props.commands, props.item.subagent);
      setExpanded(false);
    } catch {
      setStopFailed(t("chat.subagent.stopFailed"));
    } finally {
      setStopping(false);
    }
  }

  return (
    <div class="chat__agent" data-subagent={props.item.subagent}>
      <div class="chat__agent-row">
        <button
          class="chat__agent-summary"
          type="button"
          aria-expanded={expanded() ? "true" : "false"}
          aria-controls={panelId}
          onClick={() => setExpanded((open) => !open)}
        >
          <span class="chat__agent-title">{title()}</span>{" "}
          <span class="chat__agent-status">· {subagentStatus(props.item.status)}</span>
        </button>
        <Show when={props.canStop && activeSubagent(props.item.status)}>
          <button
            class="chat__agent-stop"
            type="button"
            aria-label={t("chat.subagent.stopAria", { title: title() })}
            disabled={stopping()}
            onClick={() => void stop()}
          >
            {stopping() ? t("chat.subagent.stopping") : t("chat.subagent.stop")}
          </button>
        </Show>
      </div>
      <Show when={stopFailed()}>
        <p class="chat__agent-error" role="alert">
          {stopFailed()}
        </p>
      </Show>
      <Show when={expanded()}>
        <div class="chat__agent-detail" id={panelId}>
          <Show when={loading()}>
            <p class="chat__agent-note" role="status">
              {t("chat.subagent.loading")}
            </p>
          </Show>
          <Show when={failed()}>
            <div class="chat__agent-error" role="alert">
              <p>{t("chat.subagent.loadFailed")}</p>
              <button class="btn btn--quiet" type="button" onClick={() => void load()}>
                {t("boot.retry")}
              </button>
            </div>
          </Show>
          <Show when={detail()}>
            {(known) => (
              <>
                <div class="chat__agent-heading">
                  <strong>{known().title || t("chat.subagent.label")}</strong>
                  <span>{subagentStatus(known().status)}</span>
                </div>
                <Show when={known().acting === props.accountId}>
                  <dl class="chat__agent-facts">
                    <div>
                      <dt>{t("chat.subagent.run")}</dt>
                      <dd class="mono">{known().run}</dd>
                    </div>
                    <Show when={known().started_at}>
                      {(started) => (
                        <div>
                          <dt>{t("chat.subagent.started")}</dt>
                          <dd>{dateTimeLabel(started())}</dd>
                        </div>
                      )}
                    </Show>
                    <div>
                      <dt>{t("chat.subagent.steps")}</dt>
                      <dd>{known().steps}</dd>
                    </div>
                    <div>
                      <dt>{t("chat.subagent.plan")}</dt>
                      <dd>{known().plan}</dd>
                    </div>
                  </dl>
                  <Show when={known().output}>
                    {(output) => (
                      <section class="chat__agent-output">
                        <h4>{t("chat.subagent.output")}</h4>
                        <p>{output()}</p>
                      </section>
                    )}
                  </Show>
                  <Show when={known().error}>
                    {(error) => (
                      <section class="chat__agent-output chat__agent-output--error">
                        <h4>{t("chat.subagent.error")}</h4>
                        <p>{error()}</p>
                      </section>
                    )}
                  </Show>
                </Show>
              </>
            )}
          </Show>
        </div>
      </Show>
    </div>
  );
}

export function SubagentList(props: {
  items: SubagentItem[];
  commands: Commands;
  accountId: string;
  canStop: boolean;
}) {
  return (
    <div class="chat__agents">
      <For each={props.items}>
        {(item) => (
          <SubagentRow
            item={item}
            commands={props.commands}
            accountId={props.accountId}
            canStop={props.canStop}
          />
        )}
      </For>
    </div>
  );
}

export function SubagentPanel(props: {
  items: SubagentItem[];
  commands: Commands;
  accountId: string;
  canStop: boolean;
  conversationKey: Accessor<string>;
}) {
  const panelId = createUniqueId();
  const [open, setOpen] = createSignal(false);
  let wrap: HTMLDivElement | undefined;
  let trigger: HTMLButtonElement | undefined;
  let conversationKey: string | undefined;
  const count = () =>
    t(props.items.length === 1 ? "chat.background.count.one" : "chat.background.count.other", {
      count: props.items.length,
    });

  createEffect(
    () => props.conversationKey(),
    (key) => {
      if (conversationKey === undefined) {
        conversationKey = key;
        return;
      }
      if (key === conversationKey) return;
      conversationKey = key;
      setOpen(false);
    },
  );
  createEffect(
    () => props.items.length,
    (length) => {
      if (length === 0) setOpen(false);
    },
  );
  createEffect(
    () => open(),
    (shown) => {
      if (!shown) return;
      const close = (returnFocus: boolean) => {
        setOpen(false);
        if (returnFocus) queueMicrotask(() => trigger?.focus());
      };
      const onPointer = (event: PointerEvent) => {
        if (wrap !== undefined && !wrap.contains(event.target as Node)) close(false);
      };
      const onKey = (event: KeyboardEvent) => {
        if (event.key !== "Escape") return;
        event.preventDefault();
        close(true);
      };
      document.addEventListener("pointerdown", onPointer, true);
      document.addEventListener("keydown", onKey);
      return () => {
        document.removeEventListener("pointerdown", onPointer, true);
        document.removeEventListener("keydown", onKey);
      };
    },
  );

  return (
    <div class="chat__background-wrap" ref={wrap}>
      <button
        class="chat__background"
        type="button"
        ref={trigger}
        aria-expanded={open() ? "true" : "false"}
        aria-controls={panelId}
        onClick={() => setOpen((shown) => !shown)}
      >
        <span class="chat__background-summary" aria-live="polite">
          <span class="chat__background-label">{count()}</span>
          <Show when={props.items.at(-1)}>
            {(item) => <span class="chat__background-item">{backgroundItem(item())}</span>}
          </Show>
        </span>
      </button>
      <Show when={open()}>
        <section class="chat__background-panel" id={panelId} aria-label={t("chat.subagent.title")}>
          <SubagentList
            items={props.items}
            commands={props.commands}
            accountId={props.accountId}
            canStop={props.canStop}
          />
        </section>
      </Show>
    </div>
  );
}

// The Chat header: one identity control, Group controls, the waiting pill, and
// the Run's working, stop, screen, and failed marks.
export default function ChatHeader(props: ChatHeaderProps) {
  const { status, groupNotifications } = props;
  const background = () => props.group?.background ?? props.chat?.background ?? [];
  const canStopSubagent = () => {
    if (props.chat?.owner === props.account.id || props.bot?.owner === props.account.id) {
      return true;
    }
    if (props.messages.some((message) => message.acting === props.account.id)) return true;
    const groupBots = new Set(
      (props.group?.members ?? [])
        .filter((member) => member.member.kind === "bot")
        .map((member) => member.member.id),
    );
    return (props.bots ?? []).some(
      (bot) => bot.owner === props.account.id && groupBots.has(bot.id),
    );
  };
  const [groupMenu, setGroupMenu] = createSignal(false);
  let groupMenuWrap: HTMLDivElement | undefined;
  let groupMenuTrigger: HTMLButtonElement | undefined;
  // The overflow closes where it opened: a press outside, or Escape, which
  // also puts the keyboard back on the trigger.
  createEffect(
    () => groupMenu(),
    (open) => {
      if (!open) return;
      const close = (returnFocus: boolean) => {
        setGroupMenu(false);
        if (returnFocus) queueMicrotask(() => groupMenuTrigger?.focus());
      };
      const onPointer = (event: PointerEvent) => {
        if (groupMenuWrap !== undefined && !groupMenuWrap.contains(event.target as Node)) {
          close(false);
        }
      };
      const onKey = (event: KeyboardEvent) => {
        if (event.key === "Escape") {
          event.preventDefault();
          close(true);
          return;
        }
        if (groupMenuWrap === undefined || !groupMenuWrap.contains(document.activeElement)) {
          return;
        }
        const items = [
          ...groupMenuWrap.querySelectorAll<HTMLButtonElement>('[role="menuitem"]:not([disabled])'),
        ];
        if (items.length === 0) return;
        const current = items.indexOf(document.activeElement as HTMLButtonElement);
        let next = -1;
        if (event.key === "ArrowDown") next = current < 0 ? 0 : (current + 1) % items.length;
        if (event.key === "ArrowUp") {
          next = current < 0 ? items.length - 1 : (current - 1 + items.length) % items.length;
        }
        if (event.key === "Home") next = 0;
        if (event.key === "End") next = items.length - 1;
        if (next < 0) return;
        event.preventDefault();
        items[next]?.focus();
      };
      document.addEventListener("pointerdown", onPointer, true);
      document.addEventListener("keydown", onKey);
      queueMicrotask(() =>
        groupMenuWrap
          ?.querySelector<HTMLButtonElement>('[role="menuitem"]:not([disabled])')
          ?.focus(),
      );
      onCleanup(() => {
        document.removeEventListener("pointerdown", onPointer, true);
        document.removeEventListener("keydown", onKey);
      });
    },
  );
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
      <Show when={background().length > 0}>
        <SubagentPanel
          items={background()}
          commands={props.commands}
          accountId={props.account.id}
          canStop={canStopSubagent()}
          conversationKey={() =>
            `${props.conversationId}/${props.chat?.id ?? ""}/${props.group?.id ?? ""}/${props.threadRequest?.thread ?? ""}/${props.threadRequest?.request ?? ""}`
          }
        />
      </Show>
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
          <div class="chat__group-menu-wrap" ref={groupMenuWrap}>
            <button
              class="chat__group-more"
              type="button"
              ref={groupMenuTrigger}
              aria-label={t("group.more", { name: group().name })}
              aria-haspopup="menu"
              aria-expanded={groupMenu() ? "true" : "false"}
              onClick={() => setGroupMenu((open) => !open)}
            >
              <Icon name="more" size="sm" />
            </button>
            <Show when={groupMenu()}>
              <div
                class="roster__menu chat__group-menu"
                role="menu"
                aria-label={t("group.more", { name: group().name })}
              >
                <button
                  class="roster__menu-item"
                  type="button"
                  role="menuitem"
                  data-group-action="mute"
                  disabled={groupNotifications.busy()}
                  onClick={() => {
                    setGroupMenu(false);
                    groupMenuTrigger?.focus();
                    void groupNotifications.toggle();
                  }}
                >
                  <Icon name="bell" size="sm" />
                  {groupNotifications.muted()
                    ? t("notify.group.unmute", { name: group().name })
                    : t("notify.group.mute", { name: group().name })}
                </button>
                <Show when={group().owner === props.account.id || group().everyone === undefined}>
                  <button
                    class="roster__menu-item roster__menu-item--danger"
                    type="button"
                    role="menuitem"
                    data-group-action={group().owner === props.account.id ? "delete" : "leave"}
                    onClick={() => {
                      setGroupMenu(false);
                      groupMenuTrigger?.focus();
                      props.onGroupAction(group().owner === props.account.id ? "delete" : "leave");
                    }}
                  >
                    <Icon
                      name={group().owner === props.account.id ? "x" : "arrow-right"}
                      size="sm"
                    />
                    {group().owner === props.account.id
                      ? t("group.delete.action")
                      : t("group.leave.action")}
                  </button>
                </Show>
              </div>
            </Show>
          </div>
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
