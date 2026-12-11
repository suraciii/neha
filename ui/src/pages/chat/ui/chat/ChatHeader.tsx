import {
  type Accessor,
  createEffect,
  createSignal,
  createUniqueId,
  For,
  onCleanup,
  Show,
} from "solid-js";
import type { ChatStatus, Commands, RunStatus } from "@/shared/api";
import { t } from "@/shared/i18n";
import { botStateOf } from "@/shared/lib/botState";
import { dateTimeLabel } from "@/shared/lib/format";
import { openShortcutLayer } from "@/shared/lib/shortcuts";
import BotAvatar from "@/shared/ui/BotAvatar";
import Icon from "@/shared/ui/Icon";
import MemberPictures from "@/shared/ui/MemberPictures";
import Popover from "@/shared/ui/Popover";
import { computerCanControl } from "../../model/computer";
import type { GroupView } from "../../model/groupView";
import type { createNotificationMuteToggle } from "../../model/notifications";
import {
  readSubagent,
  type SubagentDetail,
  type SubagentItem,
  stopSubagent,
} from "../../model/runtime";
import type { GroupAction } from "../GroupActionDialog";
import { preloadScreenPanel, screenAvailable } from "../preloadScreenPanel";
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
  | "computerPanelOpen"
  | "onComputerPanelToggle"
  | "retiring"
  | "onStop"
  | "onScreenToggle"
  | "onBack"
  | "onBot"
> & {
  status: ChatStatusView;
  groupNotifications: ReturnType<typeof createNotificationMuteToggle>;
  onJumpToWait: () => void;
  canJumpToWait: () => boolean;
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
  onChanged?: () => void;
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
      props.onChanged?.();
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
          <span class="chat__agent-status">{subagentStatus(props.item.status)}</span>
        </button>
        <Show
          when={
            (detail()?.can_stop ?? props.item.can_stop) === true &&
            activeSubagent(props.item.status)
          }
        >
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
  onChanged?: () => void;
}) {
  return (
    <div class="chat__agents">
      <For each={props.items}>
        {(item) => (
          <SubagentRow
            item={item}
            commands={props.commands}
            accountId={props.accountId}
            onChanged={props.onChanged}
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
  conversationKey: Accessor<string>;
  onChanged?: () => void;
}) {
  const panelId = createUniqueId();
  const [open, setOpen] = createSignal(false);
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

  // The Popover owns the placement, Escape, and the outside press. Closing
  // gives the keyboard back to the trigger only while the panel holds it, so
  // a press on another control keeps the focus that control just took.
  function close() {
    const panel = document.getElementById(panelId);
    const restore = panel?.contains(document.activeElement) === true;
    setOpen(false);
    if (restore) queueMicrotask(() => trigger?.focus());
  }

  return (
    <div class="chat__background-wrap">
      <button
        class="chat__background"
        type="button"
        ref={trigger}
        aria-expanded={open() ? "true" : "false"}
        aria-controls={panelId}
        onClick={() => setOpen((shown) => !shown)}
      >
        {/* A phone has room for a glyph and the count, not for the sentence:
            the label below the 560px band is visually hidden but still names
            the control for assistive technology. The glyph and the badge are
            decoration for the same words. */}
        <span class="chat__background-glyph" aria-hidden="true">
          <Icon name="branch" size="sm" />
        </span>
        <span class="chat__background-summary" aria-live="polite">
          <span class="chat__background-label">{count()}</span>
          <Show when={props.items.at(-1)}>
            {(item) => <span class="chat__background-item">{backgroundItem(item())}</span>}
          </Show>
        </span>
        <span class="chat__background-count" aria-hidden="true">
          {props.items.length}
        </span>
      </button>
      <Popover
        anchor={trigger}
        open={open()}
        onClose={close}
        align="end"
        minWidth={180}
        maxWidth={280}
        role="dialog"
        label={t("chat.subagent.title")}
        id={panelId}
        class="chat__background-panel"
      >
        <SubagentList
          items={props.items}
          commands={props.commands}
          accountId={props.accountId}
          onChanged={props.onChanged}
        />
      </Popover>
    </div>
  );
}

// The Chat header: one identity control, Group controls, the waiting pill, and
// the Run's working, stop, screen, and failed marks.
export default function ChatHeader(props: ChatHeaderProps) {
  const { status, groupNotifications } = props;
  const background = () => props.group?.background ?? props.chat?.background ?? [];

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
      const onIframeBlur = () => {
        if (document.activeElement?.tagName === "IFRAME") close(false);
      };
      const onKey = (event: KeyboardEvent) => {
        if (event.key === "Escape" && !event.defaultPrevented) {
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
      const releaseLayer = openShortcutLayer({ id: "group-menu", close: () => close(true) });
      document.addEventListener("pointerdown", onPointer, true);
      window.addEventListener("blur", onIframeBlur);
      document.addEventListener("keydown", onKey);
      queueMicrotask(() =>
        groupMenuWrap
          ?.querySelector<HTMLButtonElement>('[role="menuitem"]:not([disabled])')
          ?.focus(),
      );
      return () => {
        releaseLayer();
        document.removeEventListener("pointerdown", onPointer, true);
        window.removeEventListener("blur", onIframeBlur);
        document.removeEventListener("keydown", onKey);
      };
    },
  );
  const groupViews: readonly GroupView[] = ["stream", "threads", "board", "canvas"];
  let groupTabList: HTMLDivElement | undefined;
  function onGroupTabKey(event: KeyboardEvent, index: number) {
    let next = -1;
    if (event.key === "ArrowRight") next = (index + 1) % groupViews.length;
    if (event.key === "ArrowLeft") next = (index - 1 + groupViews.length) % groupViews.length;
    if (event.key === "Home") next = 0;
    if (event.key === "End") next = groupViews.length - 1;
    if (next < 0) return;
    event.preventDefault();
    const target = groupViews[next];
    if (target) props.onGroupView(target);
    const tabs = groupTabList?.querySelectorAll<HTMLButtonElement>('[role="tab"]');
    tabs?.[next]?.focus();
  }
  const tabId = (view: GroupView) => (props.retiring ? undefined : `group-view-${view}`);
  const panelIdFor = (view: GroupView) =>
    props.retiring || props.groupView !== view ? undefined : `group-${view}-panel`;

  const available = () => props.chat?.bot_usable !== false;
  // The Space's projection of the Chat's Run state. A failed Run keeps its own
  // terminal pill, so it never reads as work in progress here.
  // Waiting is a state of its own: a pending Card, Question, Credential, or a
  // takeover. A failed Run outranks it. The label is always shown; it is a
  // button only when the stream holds the card it would jump to.
  const pending = () =>
    status.waitingForAnswer() ||
    status.waiting().length > 0 ||
    status.questionWaiting() ||
    status.credentialWaiting() ||
    status.takeover() !== null;
  const projection = (): ChatStatus =>
    status.failed() ? "failed" : pending() ? "waiting" : props.busy ? "working" : "idle";
  const state = () =>
    botStateOf({
      status: projection(),
      waiting: status.failed() ? false : pending(),
    });
  const screenReady = () =>
    screenAvailable(props.computer, props.bot, props.account.id, props.localComputerId);
  const readOnly = () =>
    !computerCanControl(props.computer, props.bot, props.account.id, props.localComputerId);
  // A pointer or keyboard on the Screen control is about to open the panel:
  // warm its chunk while the press is still coming. The local-here Computer
  // shows no such control, so its screen stays on this device.
  const warmScreen = () => {
    if (screenReady()) preloadScreenPanel();
  };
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
    <header
      class={`chat__head${props.group ? " chat__head--group" : ""}${
        props.canStop ? " chat__head--stoppable" : ""
      }`}
    >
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
                <div class="chat__name--static">
                  <span class="chat__avatar">
                    <BotAvatar
                      name={status.title()}
                      size="sm"
                      shape={props.chat?.bot_picture?.shape}
                      colour={props.chat?.bot_picture?.colour}
                      value={props.chat?.bot_picture?.value ?? undefined}
                    />
                  </span>
                  <div class="chat__titles">
                    <h1>
                      <span class="chat__name-static-text">{status.title()}</span>
                    </h1>
                  </div>
                </div>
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
          conversationKey={() =>
            `${props.conversationId}/${props.chat?.id ?? ""}/${props.group?.id ?? ""}/${props.threadRequest?.thread ?? ""}/${props.threadRequest?.request ?? ""}`
          }
        />
      </Show>
      <Show when={props.group}>
        <div
          class="chat__group-view"
          role="tablist"
          aria-label={t("group.view.label")}
          ref={groupTabList}
        >
          <button
            id={tabId("stream")}
            class="chat__group-view-button"
            type="button"
            role="tab"
            tabindex={props.groupView === "stream" ? 0 : -1}
            aria-selected={props.groupView === "stream" ? "true" : "false"}
            aria-controls={panelIdFor("stream")}
            onKeyDown={(event) => onGroupTabKey(event, 0)}
            onClick={() => props.onGroupView("stream")}
          >
            {t("group.view.stream")}
          </button>
          <button
            id={tabId("threads")}
            class="chat__group-view-button"
            type="button"
            role="tab"
            tabindex={props.groupView === "threads" ? 0 : -1}
            aria-selected={props.groupView === "threads" ? "true" : "false"}
            aria-controls={panelIdFor("threads")}
            onKeyDown={(event) => onGroupTabKey(event, 1)}
            onClick={() => props.onGroupView("threads")}
          >
            {t("group.view.threads")}
          </button>
          <button
            id={tabId("board")}
            class="chat__group-view-button"
            type="button"
            role="tab"
            tabindex={props.groupView === "board" ? 0 : -1}
            aria-selected={props.groupView === "board" ? "true" : "false"}
            aria-controls={panelIdFor("board")}
            onKeyDown={(event) => onGroupTabKey(event, 2)}
            onClick={() => props.onGroupView("board")}
          >
            {t("group.view.board")}
          </button>
          <button
            id={tabId("canvas")}
            class="chat__group-view-button"
            type="button"
            role="tab"
            tabindex={props.groupView === "canvas" ? 0 : -1}
            aria-selected={props.groupView === "canvas" ? "true" : "false"}
            aria-controls={panelIdFor("canvas")}
            onKeyDown={(event) => onGroupTabKey(event, 3)}
            onClick={() => props.onGroupView("canvas")}
          >
            {t("group.view.canvas")}
            {/* A list names presence, not the body; a live group may hold the
                body itself before its list entry catches up. */}
            <Show
              when={
                props.group?.canvas_present === true ||
                (props.group?.canvas?.content.trim() ?? "") !== ""
              }
            >
              <span class="chat__group-view-dot" aria-hidden="true" />
            </Show>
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
      <Show when={available() && state().tone === "attention"}>
        <Show
          when={props.canJumpToWait()}
          fallback={
            <span class="chat__attention" role="status" aria-label={status.attention().long}>
              <Icon name="alert" size="sm" />
              <span class="chat__attention-long">{status.attention().long}</span>
              <span class="chat__attention-short">{status.attention().short}</span>
            </span>
          }
        >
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
      </Show>
      <Show when={available() && props.bot && screenReady()}>
        <button
          class={props.screenOpen ? "chat__screen chat__screen--open" : "chat__screen"}
          type="button"
          onClick={props.onScreenToggle}
          onPointerEnter={warmScreen}
          onFocus={warmScreen}
          aria-pressed={props.screenOpen ? "true" : "false"}
          aria-label={screenAria()}
          title={screenAria()}
        >
          <Icon name="monitor" size="sm" />
          <span class="chat__screen-long">{screenLabel()}</span>
        </button>
      </Show>
      <Show when={available() && props.onComputerPanelToggle && !props.computerPanelOpen}>
        <button
          class="chat__panel-toggle"
          type="button"
          onClick={() => props.onComputerPanelToggle?.()}
          aria-label={t("computer.panel.open")}
          title={t("computer.panel.open")}
          aria-expanded="false"
        >
          <Icon name="columns" size="sm" />
        </button>
      </Show>
      <Show when={available() && state().tone === "running"}>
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
