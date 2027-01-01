import { createEffect, createMemo, createSignal, onCleanup, onSettled, Show } from "solid-js";
import {
  BotAvatar,
  type BotAvatarChatCue,
  type BotState as BotAvatarState,
  MemberPictures,
} from "@/entities/bot";
import { t } from "@/shared/i18n";
import { createProcessList, type ProcessList } from "@/shared/lib/computers";
import { canManageGroup } from "@/shared/lib/domain";
import type { AudioPlaybackController, AudioPlaybackInstance } from "@/shared/lib/interaction";
import {
  createMediaQuery,
  createNarrowViewport,
  openShortcutLayer,
} from "@/shared/lib/interaction";
import Icon from "@/shared/ui/Icon";
import IconButton from "@/shared/ui/IconButton";
import LocaleSwitch from "@/shared/ui/LocaleSwitch";
import { MenuItem, MenuPanel, useMenu } from "@/shared/ui/Menu";
import SegmentedControl from "@/shared/ui/SegmentedControl";
import StatePill from "@/shared/ui/StatePill";
import { TooltipPopover, useTooltip } from "@/shared/ui/Tooltip";
import { BackgroundProcessPill } from "@/widgets/background-processes";
import { computerCanControl } from "../../model/computer";
import { type GroupMainView, type GroupView, showGroupViewSwitch } from "../../model/groupView";
import type { createNotificationMuteToggle } from "../../model/notifications";
import type { GroupAction } from "../GroupActionDialog";
import { preloadScreenPanel, screenAvailable } from "../preloadScreenPanel";
import { useChatView } from "./context";
import type { DmInteractionController } from "./dmInteraction";
import { groupViewItems } from "./groupViewTabs";
import type { ChatStatusView } from "./status";
import { WaitJumpButton, type WaitJumpSummary } from "./WaitJump";
import "./ChatHeader.css";

function HeaderScreenButton(props: {
  open: boolean;
  ariaLabel: string;
  label: string;
  onWarm: () => void;
  onClick?: () => void;
}) {
  const [anchor, setAnchor] = createSignal<HTMLButtonElement>();
  const tip = useTooltip({
    content: () => props.ariaLabel,
    anchor,
    describe: () => false,
    keyboardFocusOnly: true,
  });

  return (
    <>
      <button
        ref={setAnchor}
        class={props.open ? "chat__screen chat__screen--open" : "chat__screen"}
        type="button"
        onClick={props.onClick}
        onPointerEnter={props.onWarm}
        onMouseEnter={tip.onMouseEnter}
        onMouseLeave={tip.onMouseLeave}
        onPointerDown={tip.onPointerDown}
        onFocus={() => {
          props.onWarm();
          tip.onFocusIn();
        }}
        onBlur={tip.onFocusOut}
        aria-pressed={props.open ? "true" : "false"}
        aria-label={props.ariaLabel}
      >
        <Icon name="monitor" size="sm" />
        <span class="sr-only">{props.label}</span>
      </button>
      <TooltipPopover
        anchor={anchor()}
        open={tip.open()}
        tooltipId={tip.tooltipId}
        content={props.ariaLabel}
        onClose={tip.hide}
      />
    </>
  );
}

// The Group More sheet needs the full localized running count ("4 running")
// beside the Coding chat entry. The shared MenuItem renders a numeric count
// only, so keep the same menu row grammar here without changing that primitive.
function CodingMenuItem(props: { label: string; count: number | null; onSelect: () => void }) {
  const menu = useMenu();
  return (
    <button
      type="button"
      role="menuitem"
      class="action-menu__item chat__coding-item"
      data-phone-action="coding"
      onClick={() => menu.choose(props.onSelect)}
    >
      <Icon name="coding" size="sm" />
      <span class="chat__coding-label">{props.label}</span>
      <Show when={props.count !== null}>
        <span class="action-menu__count">
          {t("chat.coding.count", { count: props.count ?? 0 })}
        </span>
      </Show>
    </button>
  );
}

interface ChatHeaderProps {
  status: ChatStatusView;
  groupNotifications: ReturnType<typeof createNotificationMuteToggle>;
  waitJump?: WaitJumpSummary | null;
  onJumpToWait?: () => void;
  onOpenMembers: () => void;
  onGroupAction: (action: GroupAction) => void;
  onExportGroup?: () => void;
  exportBusy?: boolean;
  groupView: GroupView;
  onGroupView: (view: GroupView) => void;
  taskCount?: number;
  /** Whether the Group already has Threads or root Messages to list. */
  hasThreads?: boolean;
  unreadThreadCount?: number;
  hasWaitingThread?: boolean;
  canvasOpen: boolean;
  onCanvasToggle: () => void;
  // The mounted single Chat's audio registry. Only players registered here
  // can be paused from this header.
  audioPlayback?: AudioPlaybackController;
  // The empty first-run Chat is waiting for its first Model. A phone moves the
  // welcome card's language switch up here so the card keeps its room.
  firstRunWelcome?: boolean;
  narrowColumn?: boolean;
  /** The Chat page's shared process list; a standalone header reads its own. */
  processList?: ProcessList;
  /** Whether the scope has any readable coding conversation, running or ended. */
  codingAvailable?: boolean;
  /** Running coding conversations in the scope, for the Group header count. */
  codingRunning?: number;
  onOpenCoding?: () => void;
  /** Optional one-shot vermilion cue for an eligible active Primary Bot header. */
  headerAvatarCue?: BotAvatarChatCue | null;
  /** The Group's restore action from the header menu, when the page offers one. */
  onRestoreGroup?: () => Promise<string | null>;
  /** The single Chat's shared picking, text-selection, and hint controller. */
  messageInteraction?: DmInteractionController;
}

// The Chat header: one identity control, Group controls, the waiting pill, and
// the Run's stop, screen, and failed marks.
export default function ChatHeader(props: ChatHeaderProps) {
  const view = useChatView();
  const { status, groupNotifications } = props;
  // The Conversation's own background processes, read through the Chat filter
  // so a computer owner's redacted rows of other conversations never reach
  // this header. Only a running one earns the pill. The Chat header is not the
  // Group Thread surface (the Thread draws its own head), so this stays the
  // Conversation-level read.
  const processList =
    props.processList ??
    createProcessList(view.workspace.commands, () => ({ chat: view.session.conversationId() }));
  const runningProcessesHere = processList.running;

  const phoneViewport = createMediaQuery("(max-width: 560px)");
  const groupPhone = createMediaQuery("(max-width: 900px)");
  const touchLayout = createMediaQuery("(max-width: 900px), (hover: none), (pointer: coarse)");
  const dm = () => (view.team.group() ? undefined : props.messageInteraction);
  // A split desktop Chat can be narrower than a tablet. Give the secondary
  // controls the same menu as on phones, without hiding a lone Screen button.
  const compactActions = () =>
    phoneViewport() ||
    (!view.team.group() &&
      props.narrowColumn === true &&
      (runningProcessesHere().length > 0 || props.codingAvailable === true));
  // The shell hands the Chat the whole viewport below this width, so the
  // welcome's language choice moves into this header through the same band.
  const narrowViewport = createNarrowViewport();
  const [moreMenu, setMoreMenu] = createSignal(false);
  const [moreMenuTrigger, setMoreMenuTrigger] = createSignal<HTMLButtonElement>();
  let pickCancelButton: HTMLButtonElement | undefined;
  let pickingReturn: HTMLButtonElement | undefined;
  const [phoneProcessesOpen, setPhoneProcessesOpen] = createSignal(false);
  let headStartEl: HTMLDivElement | undefined;
  let headEndEl: HTMLDivElement | undefined;
  const [sideWidth, setSideWidth] = createSignal(0);
  // Mirror the wider controls on both sides. The grid handles the remaining
  // width, so only changes to the controls themselves need measurement.
  onSettled(() => {
    const start = headStartEl;
    const end = headEndEl;
    if (!start || !end || typeof ResizeObserver !== "function") return;
    const observer = new ResizeObserver(() =>
      setSideWidth(Math.max(start.offsetWidth, end.offsetWidth)),
    );
    observer.observe(start);
    observer.observe(end);
    return () => observer.disconnect();
  });
  const available = () => view.team.chat()?.bot_usable !== false;
  // A player the reader scrolled out of the stream's own view, while it is
  // actually playing. Only a playing player is watched, against the stream
  // that holds it, by its own IntersectionObserver; paused players and the
  // rest of the stream cost nothing, and the header reads no geometry. A
  // player partially on screen intersects and does not qualify.
  const [offscreenTokens, setOffscreenTokens] = createSignal<ReadonlySet<string>>(new Set());
  const watchedAudio = new Map<
    string,
    { observer: IntersectionObserver; element: HTMLElement; stream: HTMLElement }
  >();
  function markAudioOffscreen(token: string, offscreen: boolean) {
    setOffscreenTokens((current) => {
      if (current.has(token) === offscreen) return current;
      const next = new Set(current);
      if (offscreen) next.add(token);
      else next.delete(token);
      return next;
    });
  }
  createEffect(
    () => {
      const playback = props.audioPlayback;
      const conversation = view.session.conversationId();
      const active = view.team.group() == null && view.chrome.retiring() !== true;
      const wanted = new Map<string, { element: HTMLElement; stream: HTMLElement }>();
      if (playback && active && typeof IntersectionObserver === "function") {
        for (const instance of playback.instances()) {
          if (instance.conversation() !== conversation || !instance.playing()) continue;
          const element = instance.element();
          const stream = element?.closest<HTMLElement>(".chat__stream");
          if (!element || !element.isConnected || !stream) continue;
          wanted.set(instance.token, { element, stream });
        }
      }
      return wanted;
    },
    (wanted) => {
      for (const [token, entry] of watchedAudio) {
        const target = wanted.get(token);
        if (target?.element === entry.element && target.stream === entry.stream) continue;
        entry.observer.disconnect();
        watchedAudio.delete(token);
        markAudioOffscreen(token, false);
      }
      for (const [token, target] of wanted) {
        if (watchedAudio.has(token)) continue;
        const observer = new IntersectionObserver(
          (entries) => {
            const entry = entries.at(-1);
            if (!entry || watchedAudio.get(token)?.observer !== observer) return;
            const root = entry.rootBounds;
            // A hidden stream or player is not a place the reader scrolled
            // away from.
            const measurable =
              (root === null || (root.width > 0 && root.height > 0)) &&
              (entry.boundingClientRect.width > 0 || entry.boundingClientRect.height > 0);
            markAudioOffscreen(token, measurable && !entry.isIntersecting);
          },
          { root: target.stream, threshold: 0 },
        );
        observer.observe(target.element);
        watchedAudio.set(token, { observer, element: target.element, stream: target.stream });
      }
    },
  );
  onCleanup(() => {
    for (const entry of watchedAudio.values()) entry.observer.disconnect();
    watchedAudio.clear();
  });
  function offscreenPlaying(): AudioPlaybackInstance[] {
    const playback = props.audioPlayback;
    if (!playback || view.team.group() || view.chrome.retiring() === true) return [];
    const offscreen = offscreenTokens();
    return playback.instances().filter((instance) => {
      const element = instance.element();
      return (
        instance.playing() &&
        instance.conversation() === view.session.conversationId() &&
        element?.isConnected === true &&
        offscreen.has(instance.token)
      );
    });
  }
  const pauseTargets = createMemo(offscreenPlaying);
  const pauseLabel = () => {
    const targets = pauseTargets();
    if (targets.length === 1) {
      return t("chat.audio.pause", { name: targets[0]!.name() });
    }
    return t("chat.audio.topPauseMany", { count: targets.length });
  };
  // One header entry pauses every playing instance that is out of the stream
  // view at the press: the same sentence names how many it pauses, and a
  // single instance names its own File. A player still on screen stays as it
  // is, so the top bar never pauses audio the reader can see and reach.
  function pauseOffscreen() {
    for (const instance of pauseTargets()) instance.pause();
  }
  const pending = () =>
    status.waitingForAnswer() ||
    status.waiting().length > 0 ||
    status.questionWaiting() ||
    status.credentialWaiting() ||
    status.controlRequest() !== null;
  const avatarState = (): BotAvatarState =>
    status.failed() ? "blocked" : pending() ? "waiting" : view.session.busy() ? "working" : "idle";
  // Small identity portraits stay still: cats never run their looping working
  // preview in the Chat header. Vermilion's one-shot cue still needs `front`.
  const avatarPose = (): "still" | "front" => {
    const engine = view.team.bot()?.picture?.engine;
    return engine === "cat_coats" || engine === "cat_ears" ? "still" : "front";
  };
  const screenReady = () =>
    screenAvailable(
      view.session.computer(),
      view.team.bot(),
      view.workspace.account().id,
      view.session.localComputerId(),
    );
  const readOnly = () =>
    !computerCanControl(
      view.session.computer(),
      view.team.bot(),
      view.workspace.account().id,
      view.session.localComputerId(),
    );
  // A pointer or keyboard on the Screen control is about to open the panel:
  // warm its chunk while the press is still coming. The local-here Computer
  // shows no such control, so its screen stays on this device.
  const warmScreen = () => {
    if (screenReady()) preloadScreenPanel();
  };
  const screenLabel = () => {
    if (view.chrome.screenOpen())
      return readOnly() ? t("chat.screen.hideReadOnly") : t("chat.screen.hide");
    return readOnly() ? t("chat.screen.watch") : t("chat.screen");
  };
  const screenAria = () => {
    if (view.chrome.screenOpen()) {
      return readOnly()
        ? t("chat.screen.hideReadOnlyAria", { name: status.title() })
        : t("chat.screen.hide");
    }
    return readOnly() ? t("chat.screen.watchAria", { name: status.title() }) : t("chat.screen");
  };
  const singleHasSecondary = () =>
    !view.team.group() &&
    ((props.codingAvailable === true && props.onOpenCoding !== undefined) ||
      (compactActions() &&
        ((available() && view.team.bot() && screenReady()) || runningProcessesHere().length > 0)) ||
      (props.messageInteraction !== undefined && touchLayout()));
  const menuLabel = () => {
    const group = view.team.group();
    return group ? t("group.more", { name: group.name }) : t("chat.more");
  };
  const mainGroupView = (): GroupMainView =>
    props.groupView === "board" || props.groupView === "threads" ? props.groupView : "stream";
  const hasThreads = () =>
    props.hasThreads ??
    view.session
      .messages()
      .some((message) => !message.thread_id || message.thread_id === message.id);
  const hasTasks = () => (props.taskCount ?? 0) > 0;
  const groupSwitchVisible = () =>
    view.team.group() != null &&
    showGroupViewSwitch({
      hasThreads: hasThreads(),
      hasTasks: hasTasks(),
      groupView: mainGroupView(),
    });
  const groupSwitchShowsBoard = () =>
    groupSwitchVisible() && (hasTasks() || mainGroupView() === "board");
  const groupSwitchItems = () =>
    groupViewItems({
      hasTasks: hasTasks(),
      groupView: mainGroupView(),
      hasWaitingThread: props.hasWaitingThread === true,
      unreadThreadCount: props.unreadThreadCount ?? 0,
    });

  // Close secondary popovers only when leaving the compact layout. A Group
  // refresh (for example, a mute change) doesn't remove its menu trigger.
  createEffect(
    () => compactActions(),
    (compact, previous) => {
      if (compact || !previous) return;
      setMoreMenu(false);
      setPhoneProcessesOpen(false);
    },
  );
  createEffect(
    () => runningProcessesHere().length,
    (processCount) => {
      if (processCount === 0) setPhoneProcessesOpen(false);
    },
  );
  createEffect(
    () => !view.team.group() && !singleHasSecondary(),
    (hidden) => {
      if (hidden) setMoreMenu(false);
    },
  );
  createEffect(
    () => view.session.conversationId(),
    (key, previous) => {
      if (previous === undefined || key === previous) return;
      setMoreMenu(false);
      setPhoneProcessesOpen(false);
    },
  );
  createEffect(
    () => dm()?.picking() === true,
    (picking) => {
      if (!picking) return;
      queueMicrotask(() => {
        if (pickCancelButton?.isConnected) pickCancelButton.focus({ preventScroll: true });
      });
      return openShortcutLayer({
        id: "dm-picking",
        close: () => {
          dm()?.cancelPicking();
          const target = pickingReturn?.isConnected ? pickingReturn : moreMenuTrigger();
          queueMicrotask(() => target?.focus({ preventScroll: true }));
        },
      });
    },
  );
  function cycleSelectionBar(event: KeyboardEvent) {
    if (event.key !== "Tab") return;
    const bar = event.currentTarget instanceof HTMLElement ? event.currentTarget : null;
    if (!bar) return;
    const buttons = Array.from(bar.querySelectorAll<HTMLButtonElement>("button:not(:disabled)"));
    if (buttons.length === 0) return;
    event.preventDefault();
    const at = buttons.indexOf(document.activeElement as HTMLButtonElement);
    const next = event.shiftKey
      ? at <= 0
        ? buttons.length - 1
        : at - 1
      : (at + 1) % buttons.length;
    buttons[next]?.focus();
  }

  // On a phone the same overflow control carries the Group actions on a
  // Group, and the secondary actions a single Chat would otherwise show as
  // more unlabeled header circles. Desktop keeps the Group menu unchanged.
  const overflowMenu = (wrapClass: string) => (
    <div class={wrapClass}>
      <IconButton
        class={view.team.group() ? "chat__group-more" : "chat__more"}
        icon="more"
        label={menuLabel()}
        ref={(element) => setMoreMenuTrigger(element)}
        size="sm"
        shape="circle"
        variant={view.team.group() ? "quiet" : "ghost"}
        ariaHasPopup="menu"
        ariaExpanded={moreMenu()}
        badge={
          view.team.group() && (props.hasWaitingThread || (props.unreadThreadCount ?? 0) > 0) ? (
            <span
              class={`chat__group-view-dot${props.hasWaitingThread ? " chat__group-view-dot--waiting" : ""}`}
              aria-hidden="true"
            />
          ) : undefined
        }
        onClick={() => setMoreMenu((open) => !open)}
      />
      <MenuPanel
        anchor={moreMenuTrigger()}
        open={moreMenu()}
        sheet={groupPhone() && view.team.group() != null}
        onClose={() => setMoreMenu(false)}
        align="end"
        minWidth={180}
        maxWidth={260}
        label={menuLabel()}
        class="chat__group-menu"
      >
        <Show when={!view.team.group() && props.messageInteraction && touchLayout()}>
          <MenuItem
            icon="copy"
            label={t("chat.message.pickGuide")}
            hint={t("chat.message.pickGuideHint")}
            data-phone-action="pick-message"
            onSelect={() => {
              pickingReturn = moreMenuTrigger();
              props.messageInteraction?.startPicking();
            }}
          />
        </Show>
        <Show when={view.team.group()}>
          {(_group) => (
            <>
              <Show when={!groupSwitchVisible()}>
                <MenuItem
                  icon="message"
                  label={t("group.menu.threads")}
                  hint={
                    (props.unreadThreadCount ?? 0) > 0 ? t("group.threads.newReplies") : undefined
                  }
                  data-group-action="threads"
                  data-unread={(props.unreadThreadCount ?? 0) > 0 ? "true" : undefined}
                  onSelect={() => props.onGroupView("threads")}
                />
              </Show>
              <Show when={mainGroupView() !== "board" && !groupSwitchShowsBoard()}>
                <MenuItem
                  icon="kanban"
                  label={t("group.menu.board")}
                  data-group-action="board"
                  onSelect={() => props.onGroupView("board")}
                />
              </Show>
              <Show when={compactActions() && available()}>
                <MenuItem
                  icon="book"
                  label={t("group.view.canvas")}
                  data-phone-action="canvas"
                  onSelect={props.onCanvasToggle}
                />
              </Show>
            </>
          )}
        </Show>
        <Show when={compactActions() && available() && view.team.bot() && screenReady()}>
          <MenuItem
            icon="monitor"
            label={screenLabel()}
            data-phone-action="screen"
            onSelect={() => {
              warmScreen();
              view.chrome.onScreenToggle();
            }}
          />
        </Show>
        <Show when={compactActions() && runningProcessesHere().length > 0}>
          <MenuItem
            icon="terminal"
            label={t("chat.processes.title")}
            count={runningProcessesHere().length}
            data-phone-action="processes"
            onSelect={() => {
              processList.refresh();
              setPhoneProcessesOpen(true);
            }}
          />
        </Show>
        <Show when={props.codingAvailable === true && props.onOpenCoding}>
          <CodingMenuItem
            label={t("chat.coding.entry")}
            count={
              view.team.group() &&
              groupPhone() &&
              props.codingRunning !== undefined &&
              props.codingRunning > 0
                ? props.codingRunning
                : null
            }
            onSelect={() => {
              setMoreMenu(false);
              props.onOpenCoding?.();
            }}
          />
        </Show>
        <Show when={view.team.group()}>
          {(group) => (
            <>
              <MenuItem
                icon="bell"
                label={
                  groupNotifications.muted()
                    ? t("notify.group.unmute", { name: group().name })
                    : t("notify.group.mute", { name: group().name })
                }
                data-group-action="mute"
                disabled={groupNotifications.busy()}
                onSelect={() => void groupNotifications.toggle()}
              />
              <Show when={props.onExportGroup}>
                <MenuItem
                  icon="download"
                  label={t("chat.export.action")}
                  data-group-action="export"
                  disabled={props.exportBusy}
                  onSelect={() => {
                    setMoreMenu(false);
                    props.onExportGroup?.();
                  }}
                />
              </Show>
              <Show
                when={
                  canManageGroup(group(), view.workspace.account()) && view.team.onGroupSettings
                }
              >
                <MenuItem
                  icon="gear"
                  label={t("group.settings.open")}
                  data-group-action="settings"
                  onSelect={() => view.team.onGroupSettings?.(group())}
                />
              </Show>
              <Show when={canManageGroup(group(), view.workspace.account())}>
                <MenuItem
                  icon={group().archived === true ? "repeat" : "inbox"}
                  label={
                    group().archived === true
                      ? t("group.archived.restore")
                      : t("group.archive.action")
                  }
                  data-group-action={group().archived === true ? "restore" : "archive"}
                  onSelect={() => {
                    if (group().archived === true) void props.onRestoreGroup?.();
                    else props.onGroupAction("archive");
                  }}
                />
              </Show>
              <Show
                when={
                  group().owner === view.workspace.account().id || group().everyone === undefined
                }
              >
                <MenuItem
                  icon={group().owner === view.workspace.account().id ? "trash" : "arrow-right"}
                  danger
                  label={
                    group().owner === view.workspace.account().id
                      ? t("group.delete.action")
                      : t("group.leave.action")
                  }
                  data-group-action={
                    group().owner === view.workspace.account().id ? "delete" : "leave"
                  }
                  onSelect={() =>
                    props.onGroupAction(
                      group().owner === view.workspace.account().id ? "delete" : "leave",
                    )
                  }
                />
              </Show>
            </>
          )}
        </Show>
      </MenuPanel>
    </div>
  );

  return (
    <header
      style={view.team.group() ? undefined : `--chat-head-side: ${sideWidth()}px`}
      class={`chat__head${view.team.group() ? " chat__head--group" : ""}${
        view.team.group() && view.session.canStop() ? " chat__head--stoppable" : ""
      }${!view.team.group() && dm()?.picking() ? " chat__head--picking" : ""}${
        !view.team.group() && dm()?.selection.active() ? " chat__head--selecting" : ""
      }`}
    >
      <Show when={!view.team.group() && dm()?.picking()}>
        <div class="chat__pick-head">
          <span class="chat__pick-title">{t("chat.message.pickingTitle")}</span>
          <span class="sr-only" role="status" aria-live="polite">
            {t("chat.message.pickingAnnounce")}
          </span>
          <button
            ref={(element) => {
              pickCancelButton = element;
            }}
            type="button"
            class="chat__pick-cancel"
            onClick={() => {
              dm()?.cancelPicking();
              const target = pickingReturn?.isConnected ? pickingReturn : moreMenuTrigger();
              queueMicrotask(() => target?.focus({ preventScroll: true }));
            }}
          >
            {t("common.cancel")}
          </button>
        </div>
      </Show>
      <Show when={!view.team.group() && dm()?.selection.active()}>
        <fieldset
          class="chat__selection-bar"
          data-selection-bar="true"
          onKeyDown={cycleSelectionBar}
        >
          <legend class="sr-only">{t("chat.selection.group")}</legend>
          <button
            type="button"
            class="chat__selection-btn"
            data-selection-action="done"
            onClick={() => dm()?.selection.end()}
          >
            {t("chat.selection.done")}
          </button>
          <button
            type="button"
            class="chat__selection-btn"
            data-selection-action="adjust"
            aria-pressed={dm()?.selection.adjustPressed() ? "true" : "false"}
            onClick={() => dm()?.selection.toggleAdjust()}
          >
            {dm()?.selection.adjustLabel()}
          </button>
          <button
            type="button"
            class="chat__selection-btn chat__selection-btn--copy"
            data-selection-action="copy"
            disabled={!dm()?.selection.canCopy()}
            onClick={() => void dm()?.selection.copySelected()}
          >
            {dm()?.selection.copyLabel()}
          </button>
        </fieldset>
      </Show>
      <div
        class="chat__head-start"
        ref={(element) => {
          headStartEl = element;
        }}
      >
        <IconButton
          class="chat__back"
          icon="chevron-left"
          label={t("chat.back")}
          size="md"
          shape="circle"
          variant={phoneViewport() && !view.team.group() ? "ghost" : "quiet"}
          onClick={view.actions.onBack}
        />
      </div>
      {/* The picture and name open the Bot's details as one focus target. */}
      <div class="chat__identity">
        <Show
          when={view.team.group()}
          fallback={
            <Show
              when={available() && view.team.bot()}
              fallback={
                <div class="chat__name--static">
                  <span class="chat__avatar">
                    <BotAvatar
                      name={status.title()}
                      size="sm"
                      picture={view.team.chat()?.bot_picture}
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
                      aria-label={
                        view.chrome.sidebarOpen()
                          ? t("chat.sidebar.close")
                          : t("chat.openBot", { name: status.title() })
                      }
                      aria-expanded={view.chrome.sidebarOpen() ? "true" : "false"}
                      onClick={view.actions.onBot}
                    >
                      <span class="chat__avatar">
                        <BotAvatar
                          name={status.title()}
                          size="sm"
                          state={avatarState()}
                          pose={avatarPose()}
                          chatCue={props.headerAvatarCue ?? null}
                          showDot={false}
                          picture={bot().picture}
                        />
                      </span>
                      <span class="chat__name-text">{status.title()}</span>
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
                    bots={view.team.bots() ?? []}
                    users={view.workspace.users()}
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
      <div
        class="chat__head-end"
        ref={(element) => {
          headEndEl = element;
        }}
      >
        <Show when={groupSwitchVisible() && !groupPhone()}>
          <SegmentedControl<GroupMainView>
            class="chat__group-switch segmented--group"
            label={t("group.view.switch")}
            value={mainGroupView()}
            items={groupSwitchItems()}
            onChange={(next) => props.onGroupView(next)}
          />
        </Show>
        {/* The pill hides its trigger and popover when no process is running,
          while the phone overflow menu item is gated by the running list
          above. */}
        <Show when={!compactActions()}>
          <BackgroundProcessPill
            items={runningProcessesHere()}
            resetKey={view.session.conversationId()}
            commands={view.workspace.commands}
            onOpen={processList.refresh}
            onChanged={processList.refresh}
          />
        </Show>
        <Show when={compactActions()}>
          <BackgroundProcessPill
            hideTrigger
            anchor={moreMenuTrigger()}
            open={phoneProcessesOpen()}
            onOpenChange={(open) => setPhoneProcessesOpen(open)}
            items={runningProcessesHere()}
            resetKey={view.session.conversationId()}
            commands={view.workspace.commands}
            onOpen={processList.refresh}
            onChanged={processList.refresh}
          />
        </Show>
        <Show
          when={
            available() &&
            props.waitJump &&
            props.waitJump.offscreen > 0 &&
            (view.team.group() || !status.failed())
              ? props.waitJump
              : null
          }
        >
          {(summary) => (
            <WaitJumpButton
              summary={summary()}
              compact={!view.team.group()}
              onJump={() => props.onJumpToWait?.()}
            />
          )}
        </Show>
        <div class="chat__tools">
          <Show
            when={
              !view.team.group() && view.chrome.retiring() !== true && pauseTargets().length > 0
            }
          >
            <IconButton
              class="chat__audio-pause"
              icon="pause"
              label={pauseLabel()}
              title={pauseLabel()}
              size="sm"
              shape="circle"
              variant="primary"
              data-audio-topbar-pause="true"
              onClick={pauseOffscreen}
            />
          </Show>
          <Show when={available() && view.team.group() && !compactActions()}>
            <IconButton
              class={`chat__canvas-entry${props.canvasOpen ? " chat__canvas-entry--open" : ""}`}
              id="group-view-canvas"
              variant="quiet"
              size="sm"
              shape="circle"
              icon="book"
              ariaHasPopup="dialog"
              ariaExpanded={props.canvasOpen}
              label={t("group.view.canvas")}
              badge={
                view.team.group()?.canvas_present === true ||
                (view.team.group()?.canvas?.content.trim() ?? "") !== "" ? (
                  <span class="chat__group-view-dot" aria-hidden="true" />
                ) : undefined
              }
              onClick={props.onCanvasToggle}
            />
          </Show>
          <Show when={available() && view.team.bot() && screenReady() && !compactActions()}>
            <HeaderScreenButton
              open={view.chrome.screenOpen() === true}
              ariaLabel={screenAria()}
              label={screenLabel()}
              onWarm={warmScreen}
              onClick={view.chrome.onScreenToggle}
            />
          </Show>
          {/* A single Chat keeps its Stop on the jobline above the composer,
            where the work it ends is named. A Group keeps the header control:
            its own composer is shared by several Bots' Runs. */}
          <Show when={available() && view.team.group() && view.session.canStop()}>
            <IconButton
              class="chat__stop"
              variant="quiet"
              size="sm"
              icon="stop"
              label={
                view.session.stopping()
                  ? t("chat.stopping")
                  : t("chat.stop.aria", { name: status.title() })
              }
              title={view.session.stopping() ? t("chat.stopping") : t("chat.stop")}
              loading={view.session.stopping()}
              disabled={view.session.stopping()}
              onClick={view.session.onStop}
            />
          </Show>
          <Show when={view.team.group()}>{overflowMenu("chat__group-menu-wrap")}</Show>
          <Show when={singleHasSecondary()}>{overflowMenu("chat__more-wrap")}</Show>
        </div>
        <Show when={available() && status.failed()}>
          <span class="chat__state-wrap" role="status" aria-label={t("chat.failed")}>
            <StatePill
              class="chat__state chat__state--failed"
              state="failed"
              label={t("chat.failed")}
            />
          </span>
        </Show>
        <Show when={props.firstRunWelcome === true && narrowViewport()}>
          <LocaleSwitch iconOnly />
        </Show>
      </div>
    </header>
  );
}
