// The Roster's Bot rows: each Bot's state, preview, Primary Bot peek, and the
// retained rows of Chats whose Bot is no longer usable. The roster owns the
// shared row menu and peek state; the rows read them through the controller.

import type { Accessor } from "solid-js";
import { createSignal, For, onCleanup, onSettled, Show, untrack } from "solid-js";
import { BotAvatar } from "@/entities/bot";
import type { AttentionEntry, Bot, Chat, SummonAttentionItem } from "@/shared/api";
import { t } from "@/shared/i18n";
import type { botStateOf } from "@/shared/lib/bots";
import { summonActionLabel } from "@/shared/lib/domain";
import type { BotModelReadiness } from "@/shared/lib/models";
import Badge from "@/shared/ui/Badge";
import Button from "@/shared/ui/Button";
import EmptyState from "@/shared/ui/EmptyState";
import Icon from "@/shared/ui/Icon";
import IconButton from "@/shared/ui/IconButton";
import type { PopoverPoint } from "@/shared/ui/Popover";
import Popover from "@/shared/ui/Popover";
import { TooltipPopover, useTooltip } from "@/shared/ui/Tooltip";
import type {
  RosterActionsPort,
  RosterChromePort,
  RosterDataPort,
  RosterNavPort,
  RosterSelectionPort,
} from "./rosterPorts";
import type { RowPressBinding } from "./rowPress";

type RowState = ReturnType<typeof botStateOf>;

type SoloStageState =
  | { kind: "waiting"; mark: "waiting"; text: string; description: string }
  | { kind: "draft"; mark: "idle"; text: string; description: string }
  | { kind: "running"; mark: "working" | "unread"; text: string; description: string }
  | { kind: "unread"; mark: "unread"; text: string; time: string | null; description: string }
  | { kind: "model"; mark: "waiting"; text: string; description: string }
  | { kind: "offline"; mark: "idle"; text: string; description: string }
  | {
      kind: "idle";
      mark: "idle";
      text: string;
      time: string | null;
      greeting: boolean;
      description: string;
    };

function soloWaitingText(entry: AttentionEntry): string {
  switch (entry.kind) {
    case "approval":
      return t("chat.waiting");
    case "question":
      return t("chat.waiting.question");
    case "credential":
      return t("chat.waiting.credential");
    case "control_request":
      return t("chat.waiting.controlRequest");
  }
}

// What a Bot row and its retained Chat rows read from the roster: the shared
// row menu/peek state and the helpers that name a row's state and preview.
export interface RosterBotsRows {
  attentionByConversation: Accessor<Map<string, AttentionEntry>>;
  unavailableChats: Accessor<Chat[]>;
  chatOf: (bot: Bot) => Chat | null;
  ownerOf: (bot: Bot) => string | null;
  stateOf: (
    bot: Bot,
    chat: Chat | null,
    entry: AttentionEntry | undefined,
    summon?: SummonAttentionItem,
  ) => RowState;
  modelReadinessOf: (bot: Bot, chat: Chat | null) => BotModelReadiness | null;
  previewOf: (bot: Bot, chat: Chat | null) => string;
  draftOf: (conversationId: string | null) => string;
  timeOf: (chat: Chat | null) => string | null;
  chatBotName: (chat: Chat) => string;
  backgroundLabel: (chat: Chat | null) => string;
  chatSurfaceActive: Accessor<boolean>;
  open: (bot: Bot, chat: Chat | null, waiting?: AttentionEntry) => void;
  rowPressHandlers: (kind: "bot", id: () => string, activate: () => void) => RowPressBinding;
  rowMenuFor: (
    kind: "bot",
    id: string,
  ) => { anchor: HTMLElement; point: PopoverPoint | null } | null;
  openRowMenu: (kind: "bot", id: string, anchor: HTMLElement, point: PopoverPoint | null) => void;
  closeRowMenu: (returnFocus?: boolean) => void;
  peek: Accessor<HTMLButtonElement | null>;
  openPeek: (row: HTMLButtonElement) => void;
  closePeek: () => void;
  hidePeekSoon: () => void;
  cancelPeekHide: () => void;
  focusQuiet: (element: HTMLElement | null | undefined) => void;
  peekPanel: Accessor<HTMLDivElement | undefined>;
  setPeekPanel: (element: HTMLDivElement | undefined) => void;
  suppressPeekFocus: Accessor<boolean>;
  clearPeekTimers: () => void;
  schedulePeek: (run: () => void) => void;
}

interface RosterBotsSectionProps {
  data: RosterDataPort;
  selection: RosterSelectionPort;
  actions: RosterActionsPort;
  nav: RosterNavPort;
  chrome: RosterChromePort;
  rows: RosterBotsRows;
  // The solo home's centered stage, only when the roster is in 1a or 1b.
  solo?: boolean;
}

export default function RosterBotsSection(props: RosterBotsSectionProps) {
  return (
    <>
      <Show
        when={props.data.bots().length > 0}
        fallback={
          (props.data.groups() ?? []).length === 0 && props.rows.unavailableChats().length === 0 ? (
            <EmptyState
              size="sm"
              align="start"
              live={Boolean(props.data.workspaceFailed() || props.data.readFailed())}
              class="roster__empty"
              title={
                props.data.workspaceFailed() || props.data.readFailed()
                  ? t("roster.failed.title")
                  : t("roster.empty.title")
              }
              description={
                props.data.workspaceFailed() || props.data.readFailed()
                  ? t("roster.failed.text")
                  : t("roster.empty.text")
              }
              action={
                props.data.workspaceFailed() || props.data.readFailed() ? (
                  <Button size="sm" onClick={props.actions.onRetryWorkspace}>
                    {t("boot.retry")}
                  </Button>
                ) : props.nav.onOpenComputers ? (
                  <Button
                    size="sm"
                    variant="primary"
                    data-open-computers
                    onClick={() => props.nav.onOpenComputers?.()}
                  >
                    {t("chat.pairing.action")}
                  </Button>
                ) : undefined
              }
            />
          ) : null
        }
      >
        <For each={props.data.bots()}>
          {(bot) => {
            const chat = () => props.rows.chatOf(bot);
            const unread = () => {
              const known = chat();
              return known !== null && props.data.unread()[known.id] === true;
            };
            const entry = () => {
              const known = chat();
              // A Bot row only ever marks its own private Chat. A Group or
              // Board request lights that container's row, never this 1:1 row.
              return known ? props.rows.attentionByConversation().get(known.id) : undefined;
            };
            const ownSummon = () => {
              const known = chat();
              if (known === null) return undefined;
              return (props.data.attentionSummons?.() ?? []).find(
                (item) => item.conversation_kind === "chat" && item.conversation === known.id,
              );
            };
            const state = () => props.rows.stateOf(bot, chat(), entry(), ownSummon());
            const muted = () =>
              props.chrome.notifications.muted({ kind: "space" }) ||
              props.chrome.notifications.muted({ kind: "bot", bot: bot.id });
            // A working Bot's answer can also be unread; the row still
            // reads as working and keeps its running pulse.
            const stateKey = () => (state().tone === "running" ? "working" : state().mark);
            const active = () =>
              props.rows.chatSurfaceActive() &&
              chat() !== null &&
              props.selection.activeChat()?.id === chat()?.id;
            const preview = () => props.rows.previewOf(bot, chat());
            const draft = () => props.rows.draftOf(chat()?.id ?? null);
            const time = () => props.rows.timeOf(chat());
            const trailDot = () =>
              muted()
                ? null
                : state().mark === "waiting"
                  ? "waiting"
                  : state().mark === "unread"
                    ? "unread"
                    : null;
            const press = props.rows.rowPressHandlers(
              "bot",
              () => bot.id,
              () => props.rows.open(bot, chat(), entry()),
            );
            onCleanup(press.cancel);
            const isPrimary = () => bot.primary === true && bot.owner === props.chrome.account().id;
            // Only the owner's Primary Bot on the open home roster asks for
            // the gentle working motion; the row state still comes from the
            // running tone, never from its display text.
            const rosterMotion = () =>
              isPrimary() && state().tone === "running" && !props.chrome.collapsed()
                ? "roster-work"
                : undefined;
            const soloState = (): SoloStageState | null => {
              if (!props.solo || !isPrimary()) return null;
              const knownChat = chat();
              const waitingEntry = entry();
              if (waitingEntry !== undefined) {
                const reason = soloWaitingText(waitingEntry);
                return {
                  kind: "waiting",
                  mark: "waiting",
                  text: reason,
                  description: reason,
                };
              }
              const waitingSummon = ownSummon();
              if (waitingSummon !== undefined) {
                const reason = waitingSummon.reason.trim() || summonActionLabel(waitingSummon.kind);
                return {
                  kind: "waiting",
                  mark: "waiting",
                  text: reason,
                  description: reason,
                };
              }
              if (draft() !== "") {
                return {
                  kind: "draft",
                  mark: "idle",
                  text: draft(),
                  description: `${t("roster.draftPrefix")}${draft()}`,
                };
              }
              const uncertain = props.data.connectionUncertain?.() === true;
              const recorded = knownChat ? (props.data.statuses()[knownChat.id] ?? null) : null;
              const status = uncertain && recorded === "working" ? null : recorded;
              const background = props.rows.backgroundLabel(knownChat);
              if (status === "working" || background !== "") {
                const progress =
                  status === "working" && knownChat
                    ? props.data.progress()[knownChat.id]
                    : undefined;
                const trusted =
                  progress !== undefined &&
                  progress.total > 0 &&
                  progress.done > 0 &&
                  progress.done <= progress.total;
                const text = trusted
                  ? t(
                      progress.total === 1
                        ? "roster.solo.workingSteps.one"
                        : "roster.solo.workingSteps",
                      { done: progress.done, total: progress.total },
                    )
                  : t("group.directory.working");
                return {
                  kind: "running",
                  mark: unread() ? "unread" : "working",
                  text,
                  description: text,
                };
              }
              if (unread()) {
                const text = preview();
                const at = time();
                return {
                  kind: "unread",
                  mark: "unread",
                  text,
                  time: at,
                  description: `${t("group.directory.unread")} · ${text}${at ? ` ${at}` : ""}`,
                };
              }
              const readiness = props.rows.modelReadinessOf(bot, knownChat);
              if (readiness === "needs_setup" || readiness === "model_unavailable") {
                const text = t("chat.onboarding.resumeTitle");
                return { kind: "model", mark: "waiting", text, description: text };
              }
              const computer = props.data.computers().find((known) => known.id === bot.computer);
              if (
                !uncertain &&
                computer !== undefined &&
                computer.kind === "local" &&
                computer.online === false
              ) {
                const text = t("roster.solo.localComputerOffline");
                return { kind: "offline", mark: "idle", text, description: text };
              }
              const previewRecord = knownChat ? props.data.previews()[knownChat.id] : undefined;
              if (
                knownChat !== null &&
                !props.data.readFailed() &&
                !props.data.workspaceFailed() &&
                previewRecord === null
              ) {
                const text = t("chat.empty.greeting");
                return {
                  kind: "idle",
                  mark: "idle",
                  text,
                  time: null,
                  greeting: true,
                  description: text,
                };
              }
              const text = preview();
              const at = time();
              return {
                kind: "idle",
                mark: "idle",
                text,
                time: at,
                greeting: false,
                description: `${text}${at ? ` ${at}` : ""}`,
              };
            };
            const soloStage = () => (props.solo && isPrimary() ? soloState() : null);
            const rowMark = () => soloStage()?.mark ?? state().mark;
            const rowUnread = () => {
              const stage = soloStage();
              return stage !== null
                ? stage.mark === "unread"
                : unread() && state().mark !== "waiting";
            };
            const previewHidden = () =>
              isPrimary() &&
              !(props.chrome.mobile() && (state().mark === "unread" || draft() !== ""));
            let primaryRow: HTMLButtonElement | undefined;
            const [rowEl, setRowEl] = createSignal<HTMLButtonElement>();
            const peeked = () => isPrimary() && props.rows.peek() === primaryRow;
            const collapsedLabel = () =>
              props.chrome.collapsed()
                ? `${bot.name}${props.rows.ownerOf(bot) ? ` · ${props.rows.ownerOf(bot)}` : ""}${
                    state().text ? ` · ${state().text}` : ""
                  }`
                : undefined;
            const rowTip = useTooltip({
              content: collapsedLabel,
              anchor: rowEl,
              disabled: () => !props.chrome.collapsed() || peeked(),
              describe: () => false,
              keyboardFocusOnly: true,
            });
            const peekFocusable = () => [
              ...(props.rows
                .peekPanel()
                ?.querySelectorAll<HTMLElement>(
                  "button:not([disabled]), a[href], input:not([disabled]), select:not([disabled]), textarea:not([disabled])",
                ) ?? []),
            ];
            const previewPrimary = () => {
              if (primaryRow && isPrimary() && !active()) props.rows.openPeek(primaryRow);
            };
            const renderSoloStatus = () => {
              const current = soloStage();
              if (current === null) return null;
              switch (current.kind) {
                case "waiting":
                  return (
                    <span
                      class="roster__state roster__state--waiting roster__solo-status roster__solo-status--waiting"
                      data-roster-state="waiting"
                      data-solo-state="waiting"
                    >
                      {current.text}
                    </span>
                  );
                case "draft":
                  return (
                    <span
                      class="roster__preview roster__solo-status roster__solo-status--draft"
                      data-solo-state="draft"
                    >
                      <span class="roster__solo-clip">
                        <span class="roster__draft-prefix" data-roster-draft>
                          {t("roster.draftPrefix")}
                        </span>
                        {current.text}
                      </span>
                    </span>
                  );
                case "running":
                  return (
                    <span
                      class="roster__state roster__state--working roster__solo-status roster__solo-status--running"
                      data-roster-state="working"
                      data-solo-state="running"
                    >
                      <span class="roster__solo-clip">{current.text}</span>
                    </span>
                  );
                case "unread":
                  return (
                    <span
                      class="roster__preview roster__solo-status roster__solo-status--unread"
                      data-solo-state="unread"
                    >
                      {current.text}
                      <Show when={current.time}>
                        {(at) => <span class="roster__time">{at()}</span>}
                      </Show>
                    </span>
                  );
                case "model":
                  return (
                    <span
                      class="roster__state roster__state--waiting roster__solo-status roster__solo-status--model"
                      data-solo-state="model"
                    >
                      {current.text}
                    </span>
                  );
                case "offline":
                  return (
                    <span
                      class="roster__state roster__solo-status roster__solo-status--offline"
                      data-solo-state="offline"
                    >
                      <Icon name="monitor" size="sm" />
                      <span class="roster__solo-clip">{current.text}</span>
                    </span>
                  );
                case "idle":
                  return (
                    <span
                      class="roster__preview roster__solo-status roster__solo-status--idle"
                      data-solo-state="idle"
                      data-solo-greeting={current.greeting ? "true" : undefined}
                    >
                      <Show
                        when={current.time}
                        fallback={<span class="roster__solo-clip">{current.text}</span>}
                      >
                        {(at) => (
                          <>
                            <span class="roster__solo-clip">{current.text}</span>
                            <span class="roster__time">{at()}</span>
                          </>
                        )}
                      </Show>
                    </span>
                  );
              }
            };
            onSettled(() => () => {
              if (primaryRow && untrack(props.rows.peek) === primaryRow) props.rows.closePeek();
            });
            return (
              <div
                class={`roster__item${isPrimary() ? " roster__item--primary" : ""}${peeked() ? " is-peeking" : ""}`}
                data-bot-item={bot.id}
                onPointerEnter={(event) => {
                  if (!isPrimary() || props.chrome.mobile()) return;
                  if (event.pointerType === "touch" || event.pointerType === "pen") return;
                  props.rows.clearPeekTimers();
                  if (!peeked()) props.rows.schedulePeek(previewPrimary);
                }}
                onPointerLeave={() => {
                  if (isPrimary()) props.rows.hidePeekSoon();
                }}
                onFocusIn={(event) => {
                  // A reverse Tab can land on More first. Do not replace
                  // that button with the preview while it owns focus.
                  if (
                    event.target === primaryRow &&
                    !props.rows.suppressPeekFocus() &&
                    primaryRow?.matches(":focus-visible")
                  )
                    previewPrimary();
                }}
                onFocusOut={(event) => {
                  if (!isPrimary()) return;
                  const next = event.relatedTarget;
                  if (
                    next instanceof Node &&
                    (event.currentTarget.contains(next) || props.rows.peekPanel()?.contains(next))
                  )
                    return;
                  props.rows.closePeek();
                }}
              >
                <button
                  class={`roster__row${isPrimary() ? " roster__row--primary" : ""}${active() ? " is-active" : ""}${rowUnread() ? " is-unread" : ""}${muted() ? " is-muted" : ""}`}
                  type="button"
                  ref={(element) => {
                    primaryRow = element;
                    setRowEl(element);
                  }}
                  aria-current={active() ? "page" : undefined}
                  aria-keyshortcuts="ContextMenu Shift+F10"
                  aria-label={
                    soloStage() !== null ? `${t("roster.openChat")} · ${bot.name}` : undefined
                  }
                  aria-description={soloStage()?.description}
                  data-bot-row={bot.id}
                  data-unread={unread() ? "true" : undefined}
                  onMouseEnter={rowTip.onMouseEnter}
                  onMouseLeave={rowTip.onMouseLeave}
                  onFocus={rowTip.onFocusIn}
                  onBlur={rowTip.onFocusOut}
                  onClick={press.handlers.onClick}
                  onMouseDown={press.handlers.onMouseDown}
                  onPointerDown={(event) => {
                    rowTip.onPointerDown();
                    press.handlers.onPointerDown(event);
                  }}
                  onPointerMove={press.handlers.onPointerMove}
                  onPointerUp={press.handlers.onPointerUp}
                  onPointerCancel={press.handlers.onPointerCancel}
                  onPointerLeave={press.handlers.onPointerLeave}
                  onContextMenu={press.handlers.onContextMenu}
                  onKeyDown={(event) => {
                    // The preview is portaled to the end of the body, so
                    // Tab from the row steps into it instead of skipping
                    // past the controls only a pointer could otherwise
                    // reach.
                    if (
                      event.key === "Tab" &&
                      !event.shiftKey &&
                      peeked() &&
                      event.target === event.currentTarget
                    ) {
                      const first = peekFocusable()[0];
                      if (first) {
                        event.preventDefault();
                        first.focus();
                        return;
                      }
                    }
                    press.handlers.onKeyDown(event);
                  }}
                >
                  <span class="roster__avatar">
                    <BotAvatar
                      name={bot.name}
                      size={isPrimary() ? "lg" : "md"}
                      state={rowMark()}
                      motion={rosterMotion()}
                      showDot={!muted() && (isPrimary() || !props.chrome.mobile())}
                      picture={bot.picture}
                    />
                    <Show when={isPrimary()}>
                      <span class="sr-only" data-primary-bot={bot.id}>
                        {t("roster.primary")}
                      </span>
                    </Show>
                  </span>
                  <span class={`roster__text${soloStage() !== null ? " roster__solo-text" : ""}`}>
                    <span class="roster__top">
                      <span class="roster__name">{bot.name}</span>
                      <Show when={muted()}>
                        <span
                          class="roster__muted-icon"
                          role="img"
                          aria-label={t("roster.mutedLabel")}
                        >
                          <Icon name="bell-off" size="xs" />
                        </span>
                      </Show>
                      {/* A Bot the reader does not own names its owner, so a
                        shared Bot is not mistaken for one of theirs. The
                        badge stands beside the ellipsised name rather
                        than inside it, so a long name still truncates. */}
                      <Show when={props.rows.ownerOf(bot)}>
                        {(owner) => (
                          <Badge
                            class="roster__badge"
                            note
                            ariaLabel={t("roster.sharedBy", { name: owner() })}
                          >
                            {owner()}
                          </Badge>
                        )}
                      </Show>
                      <Show when={!props.chrome.mobile() && !props.solo}>
                        <Show when={time()}>
                          {(at) => <span class="roster__time">{at()}</span>}
                        </Show>
                      </Show>
                    </span>
                    <Show
                      when={soloStage() !== null}
                      fallback={
                        <Show
                          when={state().mark === "waiting"}
                          fallback={
                            <Show
                              when={draft() !== ""}
                              fallback={
                                <Show
                                  when={state().text !== null}
                                  fallback={
                                    props.rows.backgroundLabel(chat()) ? (
                                      <span class="roster__preview">
                                        {props.rows.backgroundLabel(chat())}
                                      </span>
                                    ) : (
                                      <span
                                        class={
                                          previewHidden()
                                            ? "roster__preview sr-only"
                                            : "roster__preview"
                                        }
                                      >
                                        {preview()}
                                      </span>
                                    )
                                  }
                                >
                                  <span
                                    class={`roster__state roster__state--${stateKey()}`}
                                    data-roster-state={stateKey()}
                                  >
                                    {state().text}
                                  </span>
                                </Show>
                              }
                            >
                              <span
                                class={
                                  previewHidden() ? "roster__preview sr-only" : "roster__preview"
                                }
                              >
                                <span class="roster__draft-prefix" data-roster-draft>
                                  {t("roster.draftPrefix")}
                                </span>
                                {draft()}
                              </span>
                            </Show>
                          }
                        >
                          <span
                            class="roster__state roster__state--waiting"
                            data-roster-state="waiting"
                          >
                            {state().text}
                          </span>
                        </Show>
                      }
                    >
                      {renderSoloStatus()}
                    </Show>
                  </span>
                  <Show when={props.chrome.mobile() && !isPrimary()}>
                    <Show when={time() || trailDot()}>
                      <span class="roster__trail" data-roster-trail>
                        <Show when={time()}>
                          {(at) => <span class="roster__time">{at()}</span>}
                        </Show>
                        <Show when={trailDot()}>
                          {(kind) => (
                            <span
                              class={`roster__dot roster__dot--trail roster__dot--${kind()}`}
                              data-roster-dot={kind()}
                              aria-hidden="true"
                            />
                          )}
                        </Show>
                      </span>
                    </Show>
                  </Show>
                </button>
                <Popover
                  anchor={primaryRow}
                  open={peeked()}
                  onClose={(reason) => {
                    if (
                      reason === "escape" &&
                      props.rows.peekPanel()?.contains(document.activeElement)
                    ) {
                      props.rows.focusQuiet(primaryRow);
                    }
                    props.rows.closePeek();
                  }}
                  align="start"
                  minWidth={274}
                  maxWidth={274}
                  role="dialog"
                  label={bot.name}
                  class="roster__peek"
                  panelRef={(element) => {
                    props.rows.setPeekPanel(element);
                  }}
                  onKeyDown={(event) => {
                    if (event.key !== "Tab") return;
                    const controls = peekFocusable();
                    const first = controls[0];
                    const last = controls[controls.length - 1];
                    const active = document.activeElement;
                    if (event.shiftKey && active === first) {
                      event.preventDefault();
                      props.rows.focusQuiet(primaryRow);
                      return;
                    }
                    if (!event.shiftKey && active === last) {
                      event.preventDefault();
                      props.rows.closePeek();
                      props.rows.focusQuiet(primaryRow);
                    }
                  }}
                >
                  <div
                    class="roster__peek-inner"
                    onPointerEnter={() => props.rows.cancelPeekHide()}
                    onPointerLeave={() => props.rows.hidePeekSoon()}
                  >
                    <button
                      class="roster__peek-body"
                      type="button"
                      aria-label={t("chat.createdBot.open", { name: bot.name })}
                      onClick={() => {
                        props.rows.closePeek();
                        // The preview opens the Bot's private Chat.
                        props.rows.open(bot, chat());
                      }}
                    >
                      <span class="roster__peek-head">
                        <span class="roster__peek-avatar">
                          <BotAvatar
                            name={bot.name}
                            size="sm"
                            state={state().mark}
                            showDot={!muted()}
                            picture={bot.picture}
                          />
                        </span>
                        <span class="roster__peek-name">{bot.name}</span>
                        <Show when={time()}>
                          {(at) => <span class="roster__peek-time">{at()}</span>}
                        </Show>
                      </span>
                      <span class="roster__peek-text">{preview()}</span>
                    </button>
                    <IconButton
                      icon="more"
                      label={t("notify.rowMenu", { name: bot.name })}
                      size="xs"
                      class="roster__row-more roster__peek-more"
                      data-bot-menu={bot.id}
                      ariaHasPopup="menu"
                      ariaExpanded={props.rows.rowMenuFor("bot", bot.id) !== null}
                      onClick={() => {
                        const row = primaryRow;
                        if (row) props.rows.openRowMenu("bot", bot.id, row, null);
                      }}
                    />
                  </div>
                </Popover>
                <Show when={!peeked()}>
                  <IconButton
                    icon="more"
                    label={t("notify.rowMenu", { name: bot.name })}
                    size="xs"
                    class="roster__row-more"
                    data-bot-menu={bot.id}
                    ariaHasPopup="menu"
                    ariaExpanded={props.rows.rowMenuFor("bot", bot.id) !== null}
                    onClick={(event) => {
                      if (props.rows.rowMenuFor("bot", bot.id) !== null) {
                        props.rows.closeRowMenu();
                        return;
                      }
                      props.rows.openRowMenu("bot", bot.id, event.currentTarget, null);
                    }}
                  />
                </Show>
                <TooltipPopover
                  anchor={rowEl()}
                  open={rowTip.open()}
                  tooltipId={rowTip.tooltipId}
                  content={collapsedLabel()}
                  onClose={rowTip.hide}
                />
              </div>
            );
          }}
        </For>
      </Show>
      <For each={props.rows.unavailableChats()}>
        {(chat) => {
          const active = () =>
            props.rows.chatSurfaceActive() && props.selection.activeChat()?.id === chat.id;
          const name = () => props.rows.chatBotName(chat);
          return (
            <div class="roster__item" data-chat-item={chat.id}>
              <button
                class={`roster__row${active() ? " is-active" : ""}`}
                type="button"
                aria-current={active() ? "page" : undefined}
                data-chat-row={chat.id}
                onClick={() => props.actions.onChat(chat)}
              >
                <span class="roster__avatar">
                  <BotAvatar name={name()} picture={chat.bot_picture} />
                </span>
                <span class="roster__text">
                  <span class="roster__top">
                    <span class="roster__name">{name()}</span>
                    <Show when={props.rows.timeOf(chat)}>
                      {(at) => <span class="roster__time">{at()}</span>}
                    </Show>
                  </span>
                  <span class="roster__state">{t("roster.noLongerAvailable")}</span>
                </span>
              </button>
            </div>
          );
        }}
      </For>
    </>
  );
}
