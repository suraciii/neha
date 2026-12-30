import {
  type Accessor,
  createEffect,
  createMemo,
  createSignal,
  createUniqueId,
  For,
  onCleanup,
  onSettled,
  Show,
} from "solid-js";
import {
  BotAvatar,
  type BotAvatarChatCue,
  type BotState as BotAvatarState,
  MemberPictures,
} from "@/entities/bot";
import type { ChatStatus, Commands, RunStatus } from "@/shared/api";
import { locale, t } from "@/shared/i18n";
import { botStateOf } from "@/shared/lib/bots";
import { createProcessList, type ProcessList } from "@/shared/lib/computers";
import { canManageGroup } from "@/shared/lib/domain";
import { localizedFailureText } from "@/shared/lib/errors";
import { dateTimeLabel } from "@/shared/lib/format";
import type { AudioPlaybackController, AudioPlaybackInstance } from "@/shared/lib/interaction";
import { createMediaQuery, createNarrowViewport } from "@/shared/lib/interaction";
import Button from "@/shared/ui/Button";
import Icon from "@/shared/ui/Icon";
import IconButton from "@/shared/ui/IconButton";
import LocaleSwitch from "@/shared/ui/LocaleSwitch";
import { MenuItem, MenuPanel } from "@/shared/ui/Menu";
import Popover from "@/shared/ui/Popover";
import SegmentedControl from "@/shared/ui/SegmentedControl";
import StatePill from "@/shared/ui/StatePill";
import { TooltipPopover, useTooltip } from "@/shared/ui/Tooltip";
import { BackgroundProcessPill } from "@/widgets/background-processes";
import { computerCanControl } from "../../model/computer";
import { type GroupMainView, type GroupView, showGroupViewSwitch } from "../../model/groupView";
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
import { useChatView } from "./context";
import { groupViewItems } from "./groupViewTabs";
import type { ChatStatusView } from "./status";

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

interface ChatHeaderProps {
  status: ChatStatusView;
  groupNotifications: ReturnType<typeof createNotificationMuteToggle>;
  onJumpToWait: () => void;
  canJumpToWait: () => boolean;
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
}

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
              <Button onClick={() => void load()}>{t("boot.retry")}</Button>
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
                        <p>{localizedFailureText(error(), locale(), { subagent: true })}</p>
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
      <SubagentSurface
        anchor={trigger}
        open={open()}
        onClose={close}
        id={panelId}
        items={props.items}
        commands={props.commands}
        accountId={props.accountId}
        onChanged={props.onChanged}
      />
    </div>
  );
}

// The portaled Subagent list under whichever control opened it: the header's
// own pill on desktop, or a phone's overflow menu trigger.
function SubagentSurface(props: {
  anchor?: HTMLElement;
  open: boolean;
  onClose: () => void;
  id: string;
  items: SubagentItem[];
  commands: Commands;
  accountId: string;
  onChanged?: () => void;
}) {
  return (
    <Popover
      anchor={props.anchor}
      open={props.open}
      onClose={props.onClose}
      align="end"
      minWidth={180}
      maxWidth={280}
      role="dialog"
      label={t("chat.subagent.title")}
      id={props.id}
      class="chat__background-panel"
    >
      <SubagentList
        items={props.items}
        commands={props.commands}
        accountId={props.accountId}
        onChanged={props.onChanged}
      />
    </Popover>
  );
}

// The Chat header: one identity control, Group controls, the waiting pill, and
// the Run's stop, screen, and failed marks.
export default function ChatHeader(props: ChatHeaderProps) {
  const view = useChatView();
  const { status, groupNotifications } = props;
  const background = () => view.team.group()?.background ?? view.team.chat()?.background ?? [];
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
  // A split desktop Chat can be narrower than a tablet. Give background
  // work the same menu as on phones, without hiding a lone Screen button.
  const compactActions = () =>
    phoneViewport() ||
    (!view.team.group() &&
      props.narrowColumn === true &&
      (background().length > 0 ||
        runningProcessesHere().length > 0 ||
        props.codingAvailable === true));
  // The shell hands the Chat the whole viewport below this width, so the
  // welcome's language choice moves into this header through the same band.
  const narrowViewport = createNarrowViewport();
  const [moreMenu, setMoreMenu] = createSignal(false);
  const [moreMenuTrigger, setMoreMenuTrigger] = createSignal<HTMLButtonElement>();
  const [phoneSubagentsOpen, setPhoneSubagentsOpen] = createSignal(false);
  const [phoneProcessesOpen, setPhoneProcessesOpen] = createSignal(false);
  const phoneSubagentsPanelId = createUniqueId();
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
    status.controlRequest() !== null;
  const projection = (): ChatStatus =>
    status.failed() ? "failed" : pending() ? "waiting" : view.session.busy() ? "working" : "idle";
  const state = () =>
    botStateOf({
      status: projection(),
      waiting: status.failed() ? false : pending(),
    });
  const avatarState = (): BotAvatarState =>
    status.failed() ? "blocked" : pending() ? "waiting" : view.session.busy() ? "working" : "idle";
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
        ((available() && view.team.bot() && screenReady()) ||
          background().length > 0 ||
          runningProcessesHere().length > 0)));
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
      setPhoneSubagentsOpen(false);
      setPhoneProcessesOpen(false);
    },
  );
  createEffect(
    () => [background().length, runningProcessesHere().length] as const,
    ([backgroundCount, processCount]) => {
      if (backgroundCount === 0) setPhoneSubagentsOpen(false);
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
      setPhoneSubagentsOpen(false);
      setPhoneProcessesOpen(false);
    },
  );

  function closePhoneSubagents() {
    const panel = document.getElementById(phoneSubagentsPanelId);
    const restore = panel?.contains(document.activeElement) === true;
    setPhoneSubagentsOpen(false);
    if (restore) queueMicrotask(() => moreMenuTrigger()?.focus());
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
          view.team.group() && (props.unreadThreadCount ?? 0) > 0 ? (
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
        onClose={() => setMoreMenu(false)}
        align="end"
        minWidth={180}
        maxWidth={260}
        label={menuLabel()}
        class="chat__group-menu"
      >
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
        <Show when={compactActions() && background().length > 0}>
          <MenuItem
            icon="branch"
            label={t("chat.subagent.title")}
            count={background().length}
            data-phone-action="subagents"
            onSelect={() => setPhoneSubagentsOpen(true)}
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
          <MenuItem
            icon="coding"
            label={t("chat.coding.entry")}
            data-phone-action="coding"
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
      }`}
    >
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
                          pose="front"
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
            class="chat__group-switch"
            label={t("group.view.switch")}
            value={mainGroupView()}
            items={groupSwitchItems()}
            onChange={(next) => props.onGroupView(next)}
          />
        </Show>
        <Show when={!compactActions() && background().length > 0}>
          <SubagentPanel
            items={background()}
            commands={view.workspace.commands}
            accountId={view.workspace.account().id}
            conversationKey={() =>
              `${view.session.conversationId()}/${view.team.chat()?.id ?? ""}/${view.team.group()?.id ?? ""}/${view.team.threadRequest()?.thread ?? ""}/${view.team.threadRequest()?.request ?? ""}`
            }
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
        <Show when={compactActions() && background().length > 0}>
          <SubagentSurface
            anchor={moreMenuTrigger()}
            open={phoneSubagentsOpen()}
            onClose={closePhoneSubagents}
            id={phoneSubagentsPanelId}
            items={background()}
            commands={view.workspace.commands}
            accountId={view.workspace.account().id}
          />
        </Show>
        <Show when={available() && state().tone === "attention"}>
          {/* A single Chat names its wait once, on the jobline above the composer;
            its header pill stays as the compact jump-to-the-Card control. A
            Group has no jobline and keeps the full label in the header. */}
          <Show
            when={props.canJumpToWait()}
            fallback={
              <span class="chat__attention" role="status" aria-label={status.attention().long}>
                <Icon name="alert" size="sm" />
                <span class={`chat__attention-long${view.team.group() ? "" : " sr-only"}`}>
                  {status.attention().long}
                </span>
                <span class={`chat__attention-short${view.team.group() ? "" : " sr-only"}`}>
                  {status.attention().short}
                </span>
              </span>
            }
          >
            <Button
              class="chat__attention"
              variant="primary"
              size="sm"
              icon="alert"
              ariaLabel={status.attention().long}
              title={status.attention().long}
              onClick={props.onJumpToWait}
            >
              <span class={`chat__attention-long${view.team.group() ? "" : " sr-only"}`}>
                {status.attention().long}
              </span>
              <span class={`chat__attention-short${view.team.group() ? "" : " sr-only"}`}>
                {status.attention().short}
              </span>
            </Button>
          </Show>
        </Show>
        <Show
          when={
            view.team.group() &&
            groupPhone() &&
            (props.codingRunning ?? 0) > 0 &&
            props.onOpenCoding
          }
        >
          <button
            type="button"
            class="chat__head-coding"
            aria-label={t("chat.coding.count", { count: props.codingRunning ?? 0 })}
            onClick={() => props.onOpenCoding?.()}
          >
            <span class="thread-pulse" aria-hidden="true" />
            <Icon name="coding" size="sm" />
            <span class="chat__head-coding-count">{props.codingRunning ?? 0}</span>
          </button>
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
