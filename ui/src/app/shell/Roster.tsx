import { Portal } from "@solidjs/web";
import {
  createEffect,
  createSignal,
  createTrackedEffect,
  createUniqueId,
  For,
  onCleanup,
  onSettled,
  Show,
} from "solid-js";
import { computerLabel } from "@/pages/chat";
import type {
  Account,
  AttentionEntry,
  Bot,
  Chat,
  ChatStatus,
  Computer,
  Group,
  NotificationScope,
  PlanProgress,
  Preview,
  User,
} from "@/shared/api";
import { spaceInitial, spacePageBridge } from "@/shared/desktop";
import { t } from "@/shared/i18n";
import { rollD20 } from "@/shared/lib/d20";
import { compareBotIds } from "@/shared/lib/domain";
import { holdFocusIn } from "@/shared/lib/focusTrap";
import { timeOfDay } from "@/shared/lib/format";
import { openShortcutLayer, type ShortcutLayer } from "@/shared/lib/shortcuts";
import Avatar from "@/shared/ui/Avatar";
import BotAvatar, {
  type BotColour,
  type BotShape,
  type BotState,
  botColour,
  botShape,
} from "@/shared/ui/BotAvatar";
import BotColourPicker from "@/shared/ui/BotColourPicker";
import Icon from "@/shared/ui/Icon";
import { GroupRow, NewGroupSheet } from "./Groups";
import HostedSpaceChip from "./HostedSpaceChip";
import "./Roster.css";

// What the main area shows beside the roster: Chats, a Bot's details panel, the
// unified Plugins page, or the task boards. Settings is a surface of its own.
export type ShellView = "chats" | "bots" | "plugins" | "boards" | "all-tasks";

// What one roster row says about its Chat, from the record and this page's own
// memory of it. Waiting comes before Working, and Working before Unread.
type RowState = "waiting" | "working" | "unread" | null;

const LONG_PRESS_MS = 500;
const LONG_PRESS_MOVE_PX = 10;

interface RosterProps {
  account: Account;
  // Every Bot the User owns or may use, in record order.
  bots: Bot[];
  // The Space's Users, so a row names the owner of a Bot this User does not
  // own. A Space can be read by a User who does not read the People list, so an
  // unknown owner keeps a plain shared mark. A page that hands none in still
  // draws the shared mark.
  users?: User[];
  // The Chats this page knows, one per Bot at most.
  chats: Chat[];
  groups?: Group[];
  // The Chat on screen, so its row reads as the one open.
  activeChat: Chat | null;
  activeGroup?: Group | null;
  // What each Chat's latest Message says, and when it landed.
  previews: Record<string, Preview>;
  // What each Chat is doing right now, from the Space and the record's events.
  statuses: Record<string, ChatStatus>;
  // How many entries of each working Chat's plan are done, when the page knows
  // the plan.
  progress: Record<string, PlanProgress>;
  groupStatuses?: Record<string, ChatStatus>;
  groupProgress?: Record<string, PlanProgress>;
  groupWaitingOn?: (group: Group) => string | null | undefined;
  // The Chats that received a Bot Message while another Chat was on screen.
  unread: Record<string, boolean>;
  // Every approval and credential request that waits for the User. A row whose
  // Chat holds one says what waits.
  attention: AttentionEntry[];
  // Whether the workspace's lists read at all, so an empty roster never claims
  // the Space has no Bots.
  workspaceFailed: boolean;
  // Whether the last workspace read failed after an earlier one succeeded.
  readFailed: boolean;
  // Reads the workspace again.
  onRetryWorkspace: () => void;
  // The Plugins row reads as the one open while a library view is on screen.
  libraryOpen: boolean;
  boardsOpen?: boolean;
  allTasksOpen?: boolean;
  // The Computers a new Bot may work on.
  computers: Computer[];
  // Whether the Space has a Provider to work with: the client creates no Bot
  // before one exists.
  canCreateBot: boolean;
  // Whether the viewport shows one surface at a time, so the New Bot form
  // rises from the bottom as a sheet.
  mobile: boolean;
  // Makes a Bot the caller's Primary Bot.
  onPrimaryBot?: (bot: string) => Promise<boolean>;
  // Opens the Bot's Chat and then its details panel.
  onDetails: (bot: Bot) => void;
  // Asks the App to confirm deletion of this Bot.
  onDelete: (bot: Bot) => void;
  // Creates a Bot, and answers what the Space said when it made none.
  onCreateBot: (
    name: string,
    computer?: string,
    picture?: { shape: BotShape; colour: BotColour; value: number },
    instructions?: string,
  ) => Promise<string | null>;
  // Opens the Chat a row's Bot names.
  onChat: (chat: Chat) => void;
  onGroup?: (group: Group) => void;
  onCreateGroup?: (
    name: string,
    users: string[],
    bots: string[],
    isPublic: boolean,
  ) => Promise<string | null>;
  // Opens the Chat a Bot names when this page has not read it yet.
  onStart: (bot: Bot) => void;
  // Reads the Computers a new Bot may work on, before the form offers them.
  onNameBot: () => void;
  // Opens the search surface over the client.
  onSearch: () => void;
  // Whether the search surface is open, so the entry reads as the one open.
  searchOpen: boolean;
  // How many times the New Bot shortcut asked for the form. The roster owns
  // the form, so the shortcut only counts requests.
  newBotRequest: number;
  onPlugins: () => void;
  onBoards?: () => void;
  onAllTasks?: () => void;
  onSettings: () => void;
  // The Hosted Space this browser serves, when its deployment gave the client
  // a Your Spaces page. Absent in the desktop shell, which reads its own list,
  // and in a Local Space, which has no deployment.
  hostedSpace?: { name: string | null; yourSpacesUrl: string } | null;
  // Opens Settings on this Space's Space group, from the Hosted chip.
  onSpaceSettings?: () => void;
  onSignOut: () => void;
  notificationBusy: (scope: NotificationScope) => boolean;
  notificationMuted: (scope: NotificationScope) => boolean;
  onNotificationMute: (scope: NotificationScope, muted: boolean) => Promise<boolean>;
}

// Naming a Bot and rolling its d20 picture in the standard dialog.
// The form opens on a fresh roll and keeps that result through colour changes;
// Roll again replaces it. The form owns what it is doing: an empty name sends
// nothing, a refusal is the form's own to say, and a create that is on its way
// cannot be taken back.
//
// The wide viewport centres the dialog over the client. On a phone the same
// dialog rises from the bottom as a sheet: the fields scroll on their own, and
// Cancel and Create stay in reach under them.
function NewBotForm(props: {
  computers: Computer[];
  onCreate: (
    name: string,
    computer?: string,
    picture?: { shape: BotShape; colour: BotColour; value: number },
    instructions?: string,
  ) => Promise<string | null>;
  onCancel: () => void;
  onCreated: () => void;
}) {
  const [name, setName] = createSignal("");
  let nameInput: HTMLInputElement | undefined;
  let panel: HTMLFormElement | undefined;
  const [chosenColour, setChosenColour] = createSignal<BotColour | null>(null);
  const [roll, setRoll] = createSignal(rollD20());
  // A new Bot works on the owner's Space Computer unless the User gives it one
  // they already paired.
  const [computer, setComputer] = createSignal("");
  const [instructions, setInstructions] = createSignal("");
  const [sending, setSending] = createSignal(false);
  const [refused, setRefused] = createSignal<string | null>(null);
  const [nameError, setNameError] = createSignal<string | null>(null);
  const nameErrorId = createUniqueId();

  // The dialog holds the keyboard on every viewport. Escape and a focus that
  // strays come back to it, and a create on its way cannot be left.
  createTrackedEffect(() => {
    queueMicrotask(() => nameInput?.focus());
    // Escape is refused while a create is on its way, as Cancel and Close are.
    // The keyboard layer is spent when it answers, so a refusal registers it
    // again, and the cleanup removes whichever registration is current.
    let remove = () => {};
    const layer = (): ShortcutLayer => ({
      id: "new-bot",
      close: () => {
        if (sending()) remove = openShortcutLayer(layer());
        else props.onCancel();
      },
    });
    remove = openShortcutLayer(layer());
    const release = holdFocusIn({ panel: () => panel, fallback: () => nameInput });
    return () => {
      remove();
      release();
    };
  });

  // The form opens on a fresh d20 roll. Once a name is typed, an untouched
  // colour follows the trimmed name exactly as the roster and create payload
  // do; the roll stays until the User rolls again.
  const trimmedName = () => name().trim();
  const previewShape = () => (trimmedName() === "" ? "sparkle" : botShape(trimmedName()));
  const previewColour = () =>
    chosenColour() ?? (trimmedName() === "" ? "violet" : botColour(trimmedName()));
  const previewValue = () => roll();
  const locals = () => props.computers.filter((known) => known.kind === "local");
  const blank = () => name().trim() === "";

  function pickColour(colour: BotColour) {
    setChosenColour(colour);
  }

  function reroll() {
    setRoll(rollD20());
  }

  function cancel() {
    if (sending()) return;
    props.onCancel();
  }

  async function submit(event: SubmitEvent) {
    event.preventDefault();
    if (sending()) return;
    if (blank()) {
      setNameError(t("bots.new.nameRequired"));
      nameInput?.focus();
      return;
    }
    setNameError(null);
    const chosen = computer();
    setSending(true);
    setRefused(null);
    const said = await props.onCreate(
      name().trim(),
      chosen === "" ? undefined : chosen,
      {
        shape: previewShape(),
        colour: previewColour(),
        value: previewValue(),
      },
      instructions().trim() === "" ? undefined : instructions().trim(),
    );
    // A create the Space answered is done: the Bot is there, so the form closes
    // over a clean slate whatever the lists went on to say.
    setSending(false);
    if (said === null) {
      setName("");
      setComputer("");
      setInstructions("");
      setChosenColour(null);
      setRoll(rollD20());
      props.onCreated();
      return;
    }
    // A refusal keeps the name the User typed, and says what the Space said, so
    // the form is the one place to fix it.
    setRefused(said);
  }

  const refusedNote = () => (
    <Show when={refused()}>
      <p class="roster__form-error" role="alert">
        {refused()}
      </p>
    </Show>
  );

  const fields = () => (
    <>
      <div class="create-bot__identity">
        <div class="create-bot__preview">
          <BotAvatar
            name={name()}
            shape={previewShape()}
            colour={previewColour()}
            value={previewValue()}
            size="xl"
            pose="front"
          />
        </div>
        <label class="field">
          <span class="field__label">{t("setup.bot.name")}</span>
          <input
            class="input"
            ref={nameInput}
            name="bot_name"
            type="text"
            value={name()}
            placeholder={t("bots.new.nameHint")}
            aria-invalid={nameError() === null ? "false" : "true"}
            aria-describedby={nameError() === null ? undefined : nameErrorId}
            onInput={(event) => {
              setNameError(null);
              setName(event.currentTarget.value);
            }}
          />
          <Show when={nameError()}>
            <p class="field__error" id={nameErrorId} role="alert">
              {nameError()}
            </p>
          </Show>
        </label>
      </div>
      <label class="field">
        <span class="field__label">{t("bots.new.instructions")}</span>
        <textarea
          class="input"
          name="bot_instructions"
          rows={4}
          value={instructions()}
          disabled={sending()}
          onInput={(event) => setInstructions(event.currentTarget.value)}
        />
      </label>
      <div class="create-bot__roll">
        <span class="create-bot__legend" role="status" aria-live="polite">
          {t("bots.new.rolled", { value: previewValue() })}
        </span>
        <button
          class="btn btn--quiet create-bot__roll-button"
          type="button"
          disabled={sending()}
          onClick={reroll}
        >
          {t("bots.new.roll")}
        </button>
      </div>
      <BotColourPicker colour={previewColour()} disabled={sending()} onPick={pickColour} />
      <Show when={locals().length > 0}>
        <label class="field">
          <span class="field__label">{t("bots.new.computer")}</span>
          <select
            class="input"
            name="bot_computer"
            value={computer()}
            onChange={(event) => setComputer(event.currentTarget.value)}
          >
            <option value="">{t("computer.space")}</option>
            <For each={locals()}>
              {(known) => (
                <option value={known.id} disabled={!known.online}>
                  {computerLabel(known)}
                </option>
              )}
            </For>
          </select>
        </label>
        <Show when={locals().some((known) => !known.online)}>
          <span class="field__hint">{t("bots.new.computer.offline")}</span>
        </Show>
      </Show>
    </>
  );

  const actions = () => (
    <>
      <div class="roster__form-actions">
        <button class="btn btn--quiet" type="button" disabled={sending()} onClick={cancel}>
          {t("common.cancel")}
        </button>
        <button class="btn btn--primary" type="submit" disabled={sending()}>
          {t("setup.bot.create")}
        </button>
      </div>
    </>
  );

  return (
    <Portal>
      <div class="dialog-layer">
        <form
          class="dialog roster-create"
          ref={panel}
          role="dialog"
          aria-modal="true"
          aria-labelledby="roster-create-title"
          onSubmit={submit}
        >
          <header class="dialog__head">
            <h2 class="dialog__title" id="roster-create-title">
              {t("bots.new.title")}
            </h2>
            <button
              class="dialog__close"
              type="button"
              aria-label={t("bots.new.close")}
              disabled={sending()}
              onClick={cancel}
            >
              <Icon name="x" size="sm" />
            </button>
          </header>
          <div class="roster-create__body">{fields()}</div>
          <div class="roster-create__foot">
            {actions()}
            {refusedNote()}
          </div>
        </form>
      </div>
    </Portal>
  );
}

export default function Roster(props: RosterProps) {
  // Naming a new Bot, which the + New Bot row holds the action for. The form
  // replaces the list rather than sitting under it: a list that long scrolls
  // away from the name being typed.
  const [naming, setNaming] = createSignal(false);
  const [newGroupOpen, setNewGroupOpen] = createSignal(false);
  let newButton: HTMLButtonElement | undefined;
  // The plus opens the New menu: New Bot and New Group are the two things a
  // User makes from the roster, and one entry keeps the list's top to Search.
  const [newMenuOpen, setNewMenuOpen] = createSignal(false);
  let newWrap: HTMLDivElement | undefined;
  let newMenu: HTMLDivElement | undefined;
  let list: HTMLDivElement | undefined;
  const [menuOpen, setMenuOpen] = createSignal(false);
  const [botMenu, setBotMenu] = createSignal<string | null>(null);
  const [botMenuAt, setBotMenuAt] = createSignal({
    top: 0,
    left: 0,
    maxHeight: window.innerHeight - 16,
  });
  const [botMuteError, setBotMuteError] = createSignal(false);
  const [botPrimaryError, setBotPrimaryError] = createSignal(false);
  let botMenuTrigger: HTMLElement | undefined;
  let pendingLongPress: { row: HTMLElement; cancel: () => void } | null = null;
  let longPressTrigger: HTMLElement | null = null;
  let longPressMouseDown: HTMLElement | null = null;

  // Chats and Groups share one scrolling list. Whichever Conversation a link,
  // search result, or creation opened is the row the reader needs to see.
  createEffect(
    () => {
      const groupId = props.activeGroup?.id;
      const chatId = props.activeChat?.id;
      const id = groupId ?? chatId;
      const listed = groupId
        ? (props.groups ?? []).some((group) => group.id === groupId)
        : chatId !== null && chatId !== undefined
          ? props.bots.length > 0 || unavailableChats().length > 0
          : false;
      return listed ? id : null;
    },
    (id) => {
      if (id === null || id === undefined) return;
      queueMicrotask(() => {
        list?.querySelector<HTMLElement>(".roster__row.is-active")?.scrollIntoView?.({
          block: "nearest",
        });
      });
    },
  );

  // The desktop shell gives a Space page its own name and a count of the waits
  // in the other Spaces, never the list itself. Its chip shares the identity
  // row with the account. The browser client reaches only one Space.
  const spaces = spacePageBridge();
  const [spaceLabel, setSpaceLabel] = createSignal<string | null>(null);
  const [otherWaiting, setOtherWaiting] = createSignal(0);
  const [spacesOpen, setSpacesOpen] = createSignal(false);
  let spaceChip: HTMLButtonElement | undefined;
  // The label the shell names, or the host until its answer lands.
  const spaceName = () => spaceLabel() ?? location.hostname;

  onSettled(() => {
    if (!spaces) return;
    void spaces
      .getSpaceLabel()
      .then((label) => {
        if (label !== "") setSpaceLabel(label);
      })
      .catch(() => {});
    // The shell tells the page when the waits in the other Spaces change; the
    // count comes from that one place, so a page does not ask for the list. A
    // rename reaches the chip the same way: the payload carries the new label.
    const stopAttention = spaces.onSpaceAttention((attention) => {
      setOtherWaiting(attention.waiting);
      if (attention.label !== undefined && attention.label !== "") {
        setSpaceLabel(attention.label);
      }
    });
    // The chip opens a view of the shell's own. The page cannot see when it
    // closes, so the word comes back with the window's focus.
    const closeChip = () => setSpacesOpen(false);
    window.addEventListener("focus", closeChip);
    return () => {
      stopAttention();
      window.removeEventListener("focus", closeChip);
    };
  });

  // The chip names the picker's place on the page in CSS pixels; the shell puts
  // the picker there.
  function openSpaces() {
    if (!spaces) return;
    const rect = spaceChip?.getBoundingClientRect();
    if (!rect) return;
    spaces.openSpaces({ x: rect.x, y: rect.y, width: rect.width, height: rect.height });
    setSpacesOpen(true);
  }

  // The role the account holds, in the User's words.
  const roleLabel = () =>
    t(
      props.account.role === "owner"
        ? "roster.role.owner"
        : props.account.role === "admin"
          ? "roster.role.admin"
          : "roster.role.member",
    );

  // The Chat this page holds for one Bot. A Bot's Chat exists for as long as
  // the Bot does, so a Chat the page has not read yet is still named by it.
  function chatOf(bot: Bot): Chat | null {
    return (
      props.chats.find((chat) => chat.bot === bot.id) ??
      (props.activeChat?.bot === bot.id ? props.activeChat : null)
    );
  }

  // The owner of a Bot this User does not own, by the name the Space lists. An
  // owner the page cannot name keeps a plain shared mark rather than a made-up
  // name.
  function ownerOf(bot: Bot): string | null {
    if (bot.owner === props.account.id) return null;
    return (
      (props.users ?? []).find((known) => known.id === bot.owner)?.display_name ??
      t("roster.shared")
    );
  }

  // The one state a row shows, in the precedence the Chat specification sets:
  // Waiting over Working, and both over Unread. A waiting approval or credential
  // request in the notification list makes its Chat wait even when the Space's
  // own projection has not caught up yet.
  function stateOf(chat: Chat | null, entry: AttentionEntry | undefined): RowState {
    if (chat === null) return null;
    const background = chat.background ?? [];
    if (
      entry !== undefined ||
      props.statuses[chat.id] === "waiting" ||
      background.some((item) => item.status === "waiting")
    ) {
      return "waiting";
    }
    if (props.statuses[chat.id] === "working") return "working";
    return props.unread[chat.id] === true ? "unread" : null;
  }

  function backgroundLabel(chat: Chat | null): string {
    const count = chat?.background?.length ?? 0;
    if (count === 0) return "";
    return t(count === 1 ? "chat.background.count.one" : "chat.background.count.other", {
      count,
    });
  }

  // The state a row says, in the User's words.
  function stateLabelOf(state: RowState, entry: AttentionEntry | undefined): string | null {
    if (state === "waiting")
      return entry ? t("roster.waiting.reason", { reason: entry.detail }) : t("roster.waiting");
    if (state === "unread") return t("roster.unread");
    return null;
  }

  // The working label carries the plan's done count, so the row keeps one mark.
  function workingLabel(chat: Chat): string {
    const progress = props.progress[chat.id];
    return progress
      ? t("chat.working.plan", { done: progress.done, total: progress.total })
      : t("chat.working");
  }

  // What the row says under the Bot's name when no state applies: the latest
  // Message, or what the Chat would say once it holds one.
  function previewOf(bot: Bot, chat: Chat | null): string {
    if (chat === null) return t("roster.start");
    const recorded = props.previews[chat.id];
    if (recorded && "text" in recorded) {
      if (recorded.text) return recorded.text;
      if (recorded.card) return t("roster.app");
      return recorded.file ? t("roster.file") : t("roster.startChat", { name: bot.name });
    }
    if (recorded && "error" in recorded) return t("roster.openChat");
    return t("roster.startChat", { name: bot.name });
  }

  // When the latest Message landed, as the record wrote the time.
  function timeOf(chat: Chat | null): string | null {
    if (chat === null) return null;
    const recorded = props.previews[chat.id];
    if (!recorded || !("text" in recorded) || recorded.at === undefined) return null;
    return timeOfDay(recorded.at);
  }

  // A Chat whose Bot is no longer usable keeps its place after the Bot rows.
  // The identifier order is the same ordinal order the Bot rows use.
  const unavailableChats = () =>
    props.chats
      .filter((chat) => chat.bot_usable === false)
      .sort((left, right) => compareBotIds(left.id, right.id));

  // A Chat or Group row names the selected row only while the Chat surface is
  // the one on screen: Plugins, Boards, and All Tasks replace the main area, so
  // their own entry carries the one selected mark.
  const chatSurfaceActive = () => !props.libraryOpen && !props.boardsOpen && !props.allTasksOpen;

  function chatBotName(chat: Chat): string {
    return chat.bot_name ?? props.bots.find((bot) => bot.id === chat.bot)?.name ?? t("chat.title");
  }

  function rowStateLabel(chat: Chat | null, entry: AttentionEntry | undefined): string {
    const state = stateOf(chat, entry);
    if (state === "working" && chat !== null) return workingLabel(chat);
    return stateLabelOf(state, entry) ?? "";
  }

  function open(bot: Bot, chat: Chat | null) {
    if (chat === null) props.onStart(bot);
    else props.onChat(chat);
  }

  function openBotMenu(bot: Bot, row: HTMLElement) {
    botMenuTrigger = row;
    const rect = row.getBoundingClientRect();
    const width = Math.min(240, window.innerWidth - 16);
    setBotMenuAt({
      top: rect.bottom + 4,
      left: Math.max(8, Math.min(rect.left, window.innerWidth - width - 8)),
      maxHeight: window.innerHeight - 16,
    });
    setBotMuteError(false);
    setBotMenu(bot.id);
    queueMicrotask(() => {
      const panel = document.querySelector<HTMLElement>(`[data-bot-menu-panel="${bot.id}"]`);
      if (!panel) return;
      const placed = row.getBoundingClientRect();
      const owner = bot.owner === props.account.id;
      const primary = owner && bot.primary !== true && props.onPrimaryBot;
      const items = 2 + (primary ? 1 : 0) + (owner ? 1 : 0);
      const measured = panel.offsetHeight || 12 + items * 40 + (owner ? 11 : 0);
      const margin = 8;
      const gap = 4;
      const belowSpace = window.innerHeight - placed.bottom - gap - margin;
      const aboveSpace = placed.top - gap - margin;
      const below = belowSpace >= aboveSpace;
      const available = below ? belowSpace : aboveSpace;
      const height = Math.min(measured, available);
      const top = below ? placed.bottom + gap : placed.top - gap - height;
      const panelWidth = panel.offsetWidth || width;
      setBotMenuAt({
        top,
        left: Math.max(8, Math.min(placed.left, window.innerWidth - panelWidth - 8)),
        maxHeight: Math.max(0, available),
      });
    });
  }

  function closeBotMenu() {
    const id = botMenu();
    setBotMenu(null);
    if (id !== null) {
      const trigger = botMenuTrigger;
      botMenuTrigger = undefined;
      (trigger ?? list?.querySelector<HTMLElement>(`[data-bot-row="${id}"]`))?.focus();
    }
  }

  async function setPrimary(bot: Bot) {
    setBotPrimaryError(false);
    const saved = await props.onPrimaryBot?.(bot.id);
    if (saved === false) setBotPrimaryError(true);
  }

  async function toggleBotMute(bot: Bot) {
    const scope: NotificationScope = { kind: "bot", bot: bot.id };
    if (props.notificationBusy(scope)) return;
    setBotMuteError(false);
    const saved = await props.onNotificationMute(scope, !props.notificationMuted(scope));
    if (saved) closeBotMenu();
    else setBotMuteError(true);
  }

  function nameBot() {
    props.onNameBot();
    setNaming(true);
  }

  function focusNewBotTrigger() {
    queueMicrotask(() => {
      // A shortcut can open the dialog over a Chat on a phone, where the
      // roster's plus is not visible. Return focus to the surface that opened
      // it instead of leaving the keyboard on the body.
      if (newButton?.checkVisibility && !newButton.checkVisibility()) {
        document.querySelector<HTMLElement>(".chat__name, .page__back")?.focus();
      } else {
        newButton?.focus();
      }
    });
  }

  function openNewGroup() {
    setNewGroupOpen(true);
  }

  function closeNewGroup() {
    setNewGroupOpen(false);
    queueMicrotask(() => newButton?.focus());
  }

  // Whether the plus has anything to offer: a Space without a Provider offers
  // no New Bot, and one that cannot make Groups offers no New Group.
  const newActions = () => (props.canCreateBot ? 1 : 0) + (props.onCreateGroup ? 1 : 0);

  function closeNewMenu() {
    setNewMenuOpen(false);
    newButton?.focus();
  }

  function chooseNew(action: () => void) {
    setNewMenuOpen(false);
    action();
  }

  // The New menu is the account menu's kind of surface: Escape closes it and
  // gives the focus back to the plus.
  createTrackedEffect(() => {
    if (!newMenuOpen()) return;
    return openShortcutLayer({ id: "new-menu", close: closeNewMenu });
  });
  createEffect(
    () => newMenuOpen(),
    (open) => {
      if (!open) return;
      queueMicrotask(() => newMenu?.querySelector<HTMLElement>('[role="menuitem"]')?.focus());
    },
  );

  // The New Bot shortcut asks the roster for the form it owns.
  let requestedNewBot = 0;
  createTrackedEffect(() => {
    const request = props.newBotRequest;
    if (request === requestedNewBot) return;
    requestedNewBot = request;
    if (!props.canCreateBot || naming()) return;
    nameBot();
  });

  // The account menu is a surface the Escape shortcut closes: it registers
  // while open, so one Escape closes the menu and gives the focus back to the
  // button that opened it.
  createTrackedEffect(() => {
    if (!menuOpen()) return;
    return openShortcutLayer({ id: "account-menu", close: () => closeMenu() });
  });

  createTrackedEffect(() => {
    if (botMenu() === null) return;
    return openShortcutLayer({ id: "bot-menu", close: closeBotMenu });
  });

  createEffect(
    () => botMenu(),
    (id) => {
      if (id === null) return;
      queueMicrotask(() => {
        document
          .querySelector<HTMLElement>(`[data-bot-menu-panel="${id}"] [role="menuitem"]`)
          ?.focus();
      });
    },
  );

  function chooseMenu(action: () => void) {
    setMenuOpen(false);
    action();
  }

  // The account menu closes on a press outside it, or on Escape: a menu that
  // stayed open over the roster would hide the Bots it leads away from. Opening
  // it puts focus on its first item, Escape gives focus back to the button, and
  // the arrow keys move between the items.
  let account: HTMLDivElement | undefined;
  let accountButton: HTMLButtonElement | undefined;
  let menu: HTMLDivElement | undefined;
  createEffect(
    () => menuOpen(),
    (open) => {
      if (open) menu?.querySelector<HTMLElement>('[role="menuitem"]')?.focus();
    },
  );
  function closeMenu() {
    setMenuOpen(false);
    accountButton?.focus();
  }
  function onMenuKeydown(event: KeyboardEvent & { currentTarget: HTMLDivElement }) {
    const items = [
      ...(event.currentTarget.querySelectorAll<HTMLElement>('[role="menuitem"]:not([disabled])') ??
        []),
    ];
    if (items.length === 0) return;
    const at = items.indexOf(document.activeElement as HTMLElement);
    if (event.key === "ArrowDown" || event.key === "ArrowUp") {
      event.preventDefault();
      const next =
        event.key === "ArrowDown"
          ? (at + 1) % items.length
          : (at - 1 + items.length) % items.length;
      items[next]?.focus();
    } else if (event.key === "Home" || event.key === "End") {
      event.preventDefault();
      items[event.key === "Home" ? 0 : items.length - 1]?.focus();
    }
  }
  onSettled(() => {
    const cancelLongPressElsewhere = (event: PointerEvent) => {
      const target = event.target;
      if (
        longPressTrigger !== null &&
        (!(target instanceof Node) || !longPressTrigger.contains(target))
      ) {
        longPressTrigger = null;
      }
      if (
        longPressMouseDown !== null &&
        (!(target instanceof Node) || !longPressMouseDown.contains(target))
      ) {
        longPressMouseDown = null;
      }
      if (
        pendingLongPress !== null &&
        (!(target instanceof Node) || !pendingLongPress.row.contains(target))
      ) {
        pendingLongPress.cancel();
      }
    };
    document.addEventListener("pointerdown", cancelLongPressElsewhere, true);
    const dismiss = (event: MouseEvent) => {
      if (
        botMenu() !== null &&
        event.target instanceof Element &&
        !event.target.closest("[data-bot-menu]")
      ) {
        setBotMenu(null);
      }
      if (
        newMenuOpen() &&
        newWrap &&
        event.target instanceof Node &&
        !newWrap.contains(event.target)
      ) {
        setNewMenuOpen(false);
      }
      if (
        menuOpen() &&
        account &&
        event.target instanceof Node &&
        !account.contains(event.target)
      ) {
        setMenuOpen(false);
      }
    };
    document.addEventListener("mousedown", dismiss);
    return () => {
      document.removeEventListener("pointerdown", cancelLongPressElsewhere, true);
      document.removeEventListener("mousedown", dismiss);
    };
  });

  return (
    <aside class="roster" aria-label={t("roster.list")}>
      <header class="roster__head">
        <div
          class="roster__account-wrap"
          ref={account}
          onFocusOut={(event) => {
            const next = event.relatedTarget;
            if (!(next instanceof Node) || !event.currentTarget.contains(next)) setMenuOpen(false);
          }}
        >
          <button
            class="roster__account"
            type="button"
            ref={accountButton}
            aria-haspopup="menu"
            aria-expanded={menuOpen() ? "true" : "false"}
            aria-label={t("roster.accountFor", { name: props.account.display_name })}
            title={t("roster.accountFor", { name: props.account.display_name })}
            onClick={() => setMenuOpen(!menuOpen())}
          >
            <Avatar name={props.account.display_name} small />
          </button>
          <Show when={menuOpen()}>
            <div
              class="roster__menu"
              role="menu"
              aria-label={t("roster.account")}
              ref={menu}
              onKeyDown={onMenuKeydown}
            >
              <div class="roster__menu-head">
                <span class="roster__menu-name">{props.account.display_name}</span>
                <span class="roster__menu-role">{roleLabel()}</span>
              </div>
              <button
                class="roster__menu-item"
                type="button"
                role="menuitem"
                onClick={() => chooseMenu(props.onSettings)}
              >
                <Icon name="settings" size="sm" />
                {t("roster.settings")}
              </button>
              <button
                class="roster__menu-item"
                type="button"
                role="menuitem"
                onClick={() => chooseMenu(props.onSignOut)}
              >
                <Icon name="arrow-right" size="sm" />
                {t("roster.signOut")}
              </button>
            </div>
          </Show>
        </div>
        <Show when={spaces}>
          <button
            class="spacechip"
            type="button"
            ref={spaceChip}
            aria-haspopup="menu"
            aria-expanded={spacesOpen() ? "true" : "false"}
            aria-label={t("spaces.chip.aria", {
              label: spaceName(),
              count: otherWaiting(),
            })}
            onClick={openSpaces}
          >
            <span class="spacemark spacemark--current" aria-hidden="true">
              {spaceInitial(spaceName())}
            </span>
            <span class="spacechip__label">{spaceName()}</span>
            <Icon name="chevron-down" size="sm" class="spacechip__caret" />
            <Show when={otherWaiting() > 0}>
              <span class="spacechip__count">{otherWaiting()}</span>
            </Show>
          </button>
        </Show>
        <Show when={!spaces && props.hostedSpace}>
          {(hosted) => (
            <HostedSpaceChip
              name={hosted().name}
              yourSpacesUrl={hosted().yourSpacesUrl}
              role={roleLabel()}
              onSettings={() => props.onSpaceSettings?.()}
            />
          )}
        </Show>
        <Show when={newActions() > 0 && !naming()}>
          <div
            class="roster__account-wrap roster__new-wrap"
            ref={newWrap}
            onFocusOut={(event) => {
              const next = event.relatedTarget;
              if (!(next instanceof Node) || !event.currentTarget.contains(next))
                setNewMenuOpen(false);
            }}
          >
            <button
              class="roster__new"
              type="button"
              ref={newButton}
              aria-haspopup="menu"
              aria-expanded={newMenuOpen() ? "true" : "false"}
              aria-label={t("roster.new")}
              title={t("roster.new")}
              onClick={() => setNewMenuOpen(!newMenuOpen())}
            >
              <Icon name="plus" />
            </button>
            <Show when={newMenuOpen()}>
              <div
                class="roster__menu roster__menu--end"
                role="menu"
                aria-label={t("roster.new")}
                ref={newMenu}
                onKeyDown={onMenuKeydown}
              >
                <Show when={props.canCreateBot}>
                  <button
                    class="roster__menu-item"
                    type="button"
                    role="menuitem"
                    aria-keyshortcuts="Meta+Alt+N Control+Alt+N"
                    onClick={() => chooseNew(nameBot)}
                  >
                    <Icon name="plus" size="sm" />
                    {t("bots.new")}
                  </button>
                </Show>
                <Show when={props.onCreateGroup}>
                  <button
                    class="roster__menu-item"
                    type="button"
                    role="menuitem"
                    onClick={() => chooseNew(openNewGroup)}
                  >
                    <Icon name="users" size="sm" />
                    {t("group.new")}
                  </button>
                </Show>
              </div>
            </Show>
          </div>
        </Show>
      </header>

      <button
        class="roster__search"
        type="button"
        aria-haspopup="dialog"
        aria-expanded={props.searchOpen ? "true" : "false"}
        aria-keyshortcuts="Meta+K Control+K"
        onClick={props.onSearch}
      >
        <Icon name="search" size="sm" />
        <span class="roster__search-text">{t("search.open")}</span>
      </button>

      <nav class="roster__nav" aria-label={t("roster.nav")}>
        <div class="roster__list" ref={list}>
          <Show
            when={
              props.readFailed &&
              !props.workspaceFailed &&
              (props.bots.length > 0 || (props.groups ?? []).length > 0) &&
              props.activeChat === null &&
              (props.activeGroup ?? null) === null
            }
          >
            <div class="side-empty" role="alert">
              <p class="side-empty__text">{t("roster.readFailed")}</p>
              <button class="side-empty__retry" type="button" onClick={props.onRetryWorkspace}>
                {t("boot.retry")}
              </button>
            </div>
          </Show>
          <Show when={naming()}>
            <NewBotForm
              computers={props.computers}
              onCreate={(name, computer, picture, instructions) =>
                props.onCreateBot(name, computer, picture, instructions)
              }
              onCancel={() => {
                setNaming(false);
                focusNewBotTrigger();
              }}
              onCreated={() => setNaming(false)}
            />
          </Show>
          <div class="roster__entries">
            <Show
              when={props.bots.length > 0}
              fallback={
                (props.groups ?? []).length === 0 && unavailableChats().length === 0 ? (
                  <div
                    class="side-empty"
                    role={props.workspaceFailed || props.readFailed ? "alert" : undefined}
                  >
                    <p class="side-empty__title">
                      {props.workspaceFailed || props.readFailed
                        ? t("roster.failed.title")
                        : t("roster.empty.title")}
                    </p>
                    <p class="side-empty__text">
                      {props.workspaceFailed || props.readFailed
                        ? t("roster.failed.text")
                        : t("roster.empty.text")}
                    </p>
                    <Show when={props.workspaceFailed || props.readFailed}>
                      <button
                        class="side-empty__retry"
                        type="button"
                        onClick={props.onRetryWorkspace}
                      >
                        {t("boot.retry")}
                      </button>
                    </Show>
                  </div>
                ) : null
              }
            >
              <For each={props.bots}>
                {(bot) => {
                  const chat = () => chatOf(bot);
                  const entry = () => {
                    const known = chat();
                    return known
                      ? props.attention.find((candidate) => candidate.chat.id === known.id)
                      : undefined;
                  };
                  const state = () => stateOf(chat(), entry());
                  const stateLabel = () => rowStateLabel(chat(), entry());
                  const active = () =>
                    chatSurfaceActive() && chat() !== null && props.activeChat?.id === chat()?.id;
                  const preview = () => previewOf(bot, chat());
                  const time = () => timeOf(chat());
                  const avatarState = (): BotState =>
                    state() === "waiting"
                      ? "waiting"
                      : state() === "working"
                        ? "working"
                        : state() === "unread"
                          ? "unread"
                          : "idle";
                  let longPress: ReturnType<typeof setTimeout> | undefined;
                  let pressPoint: { x: number; y: number } | null = null;
                  let pressPointer: number | null = null;
                  function cancelLongPress() {
                    if (longPress !== undefined) clearTimeout(longPress);
                    longPress = undefined;
                    pressPoint = null;
                    pressPointer = null;
                    if (pendingLongPress?.cancel === cancelLongPress) pendingLongPress = null;
                  }
                  function startLongPress(
                    event: PointerEvent & { currentTarget: HTMLButtonElement },
                  ) {
                    if (event.pointerType !== "touch" && event.pointerType !== "pen") return;
                    if (event.isPrimary === false) {
                      cancelLongPress();
                      return;
                    }
                    cancelLongPress();
                    const row = event.currentTarget;
                    pressPointer = event.pointerId;
                    pressPoint = { x: event.clientX, y: event.clientY };
                    pendingLongPress = { row, cancel: cancelLongPress };
                    longPress = setTimeout(() => {
                      longPress = undefined;
                      pressPoint = null;
                      pressPointer = null;
                      if (pendingLongPress?.cancel === cancelLongPress) pendingLongPress = null;
                      longPressTrigger = row;
                      longPressMouseDown = row;
                      openBotMenu(bot, row);
                    }, LONG_PRESS_MS);
                  }
                  function moveLongPress(event: PointerEvent) {
                    if (pressPoint === null) return;
                    if (
                      event.pointerId !== pressPointer ||
                      Math.hypot(event.clientX - pressPoint.x, event.clientY - pressPoint.y) >
                        LONG_PRESS_MOVE_PX
                    ) {
                      cancelLongPress();
                    }
                  }
                  onCleanup(cancelLongPress);
                  return (
                    <div class="roster__item" data-bot-item={bot.id}>
                      <button
                        class={`roster__row${active() ? " is-active" : ""}`}
                        type="button"
                        aria-current={active() ? "page" : undefined}
                        aria-keyshortcuts="ContextMenu Shift+F10"
                        title={t("notify.rowMenu", { name: bot.name })}
                        data-bot-row={bot.id}
                        onClick={(event) => {
                          if (longPressTrigger === event.currentTarget) {
                            longPressTrigger = null;
                            longPressMouseDown = null;
                            event.preventDefault();
                            event.stopPropagation();
                            return;
                          }
                          open(bot, chat());
                        }}
                        onMouseDown={(event) => {
                          if (longPressMouseDown !== event.currentTarget) return;
                          longPressMouseDown = null;
                          event.preventDefault();
                          event.stopPropagation();
                        }}
                        onPointerDown={(event) => {
                          if (longPressTrigger === event.currentTarget) {
                            longPressTrigger = null;
                            longPressMouseDown = null;
                          }
                          startLongPress(event);
                        }}
                        onPointerMove={moveLongPress}
                        onPointerUp={cancelLongPress}
                        onPointerCancel={cancelLongPress}
                        onPointerLeave={cancelLongPress}
                        onContextMenu={(event) => {
                          event.preventDefault();
                          openBotMenu(bot, event.currentTarget);
                        }}
                        onKeyDown={(event) => {
                          if (
                            event.key !== "ContextMenu" &&
                            !(event.shiftKey && event.key === "F10")
                          )
                            return;
                          event.preventDefault();
                          openBotMenu(bot, event.currentTarget);
                        }}
                      >
                        <span class="roster__avatar">
                          <BotAvatar
                            name={bot.name}
                            state={avatarState()}
                            shape={bot.picture?.shape}
                            colour={bot.picture?.colour}
                            value={bot.picture?.value ?? undefined}
                          />
                        </span>
                        <span class="roster__text">
                          <span class="roster__top">
                            <span class="roster__name">{bot.name}</span>
                            {/* A Bot the reader does not own names its owner, so a
                                shared Bot is not mistaken for one of theirs. The
                                badge stands beside the ellipsised name rather
                                than inside it, so a long name still truncates. */}
                            <Show when={ownerOf(bot)}>
                              {(owner) => (
                                <span
                                  class="roster__badge"
                                  role="img"
                                  title={t("roster.sharedBy", { name: owner() })}
                                  aria-label={t("roster.sharedBy", { name: owner() })}
                                >
                                  {owner()}
                                </span>
                              )}
                            </Show>
                            <Show when={bot.primary === true && bot.owner === props.account.id}>
                              <span
                                class="roster__badge"
                                data-primary-bot={bot.id}
                                role="img"
                                title={t("roster.primary")}
                                aria-label={t("roster.primary")}
                              >
                                {t("roster.primary")}
                              </span>
                            </Show>
                            <Show when={time()}>
                              {(at) => <span class="roster__time">{at()}</span>}
                            </Show>
                          </span>
                          <Show
                            when={state() !== null}
                            fallback={
                              backgroundLabel(chat()) ? (
                                <span class="roster__preview">{backgroundLabel(chat())}</span>
                              ) : (
                                <span class="roster__preview">{preview()}</span>
                              )
                            }
                          >
                            <span class={`roster__state roster__state--${state()}`}>
                              {stateLabel()}
                            </span>
                          </Show>
                        </span>
                      </button>
                      <Show when={!props.mobile}>
                        <button
                          class="roster__row-more"
                          type="button"
                          aria-label={t("notify.rowMenu", { name: bot.name })}
                          aria-haspopup="menu"
                          aria-expanded={botMenu() === bot.id ? "true" : "false"}
                          onClick={(event) => openBotMenu(bot, event.currentTarget)}
                        >
                          <Icon name="more" />
                        </button>
                      </Show>
                      <Show when={botMenu() === bot.id}>
                        <div
                          class="roster__row-menu-panel"
                          id={`bot-menu-${bot.id}`}
                          role="menu"
                          aria-label={t("notify.rowMenu", { name: bot.name })}
                          data-bot-menu={bot.id}
                          data-bot-menu-panel={bot.id}
                          style={`top: ${botMenuAt().top}px; left: ${botMenuAt().left}px; max-height: ${botMenuAt().maxHeight}px; overflow-y: auto;`}
                          onKeyDown={onMenuKeydown}
                        >
                          <button
                            class="roster__menu-item"
                            type="button"
                            role="menuitem"
                            aria-label={t("roster.menu.detailsFor", { name: bot.name })}
                            onClick={() => {
                              closeBotMenu();
                              props.onDetails(bot);
                            }}
                          >
                            <Icon name="info" size="sm" />
                            {t("roster.menu.details")}
                          </button>
                          <button
                            class="roster__menu-item"
                            type="button"
                            role="menuitem"
                            data-mute-action={bot.id}
                            disabled={props.notificationBusy({ kind: "bot", bot: bot.id })}
                            onClick={() => void toggleBotMute(bot)}
                          >
                            <Icon name="bell" size="sm" />
                            {props.notificationMuted({ kind: "bot", bot: bot.id })
                              ? t("notify.bot.unmute", { name: bot.name })
                              : t("notify.bot.mute", { name: bot.name })}
                          </button>
                          <Show when={botMuteError()}>
                            <p class="field__error" role="alert">
                              {t("notify.error")}
                            </p>
                          </Show>
                          <Show
                            when={
                              bot.owner === props.account.id &&
                              bot.primary !== true &&
                              props.onPrimaryBot
                            }
                          >
                            <button
                              class="roster__menu-item"
                              type="button"
                              role="menuitem"
                              data-primary-action={bot.id}
                              aria-label={t("roster.primary.setFor", { name: bot.name })}
                              onClick={() => void setPrimary(bot)}
                            >
                              <Icon name="arrow-up" size="sm" />
                              {t("roster.primary.set", { name: bot.name })}
                            </button>
                            <Show when={botPrimaryError()}>
                              <p class="field__error" role="alert">
                                {t("roster.primary.error")}
                              </p>
                            </Show>
                          </Show>
                          <Show when={bot.owner === props.account.id}>
                            <hr class="roster__menu-sep" />
                            <button
                              class="roster__menu-item roster__menu-item--danger"
                              type="button"
                              role="menuitem"
                              data-delete-action={bot.id}
                              onClick={() => {
                                closeBotMenu();
                                props.onDelete(bot);
                              }}
                            >
                              <Icon name="trash" size="sm" />
                              {t("roster.menu.delete", { name: bot.name })}
                            </button>
                          </Show>
                        </div>
                      </Show>
                    </div>
                  );
                }}
              </For>
            </Show>
            <For each={unavailableChats()}>
              {(chat) => {
                const active = () => chatSurfaceActive() && props.activeChat?.id === chat.id;
                const name = () => chatBotName(chat);
                return (
                  <div class="roster__item" data-chat-item={chat.id}>
                    <button
                      class={`roster__row${active() ? " is-active" : ""}`}
                      type="button"
                      aria-current={active() ? "page" : undefined}
                      data-chat-row={chat.id}
                      onClick={() => props.onChat(chat)}
                    >
                      <span class="roster__avatar">
                        <BotAvatar
                          name={name()}
                          shape={chat.bot_picture?.shape}
                          colour={chat.bot_picture?.colour}
                          value={chat.bot_picture?.value ?? undefined}
                        />
                      </span>
                      <span class="roster__text">
                        <span class="roster__top">
                          <span class="roster__name">{name()}</span>
                          <Show when={timeOf(chat)}>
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
            <Show when={(props.groups ?? []).length > 0}>
              <Show when={props.bots.length > 0 && (props.groups ?? []).length > 0}>
                <h2 class="roster__group-heading">{t("roster.groups")}</h2>
              </Show>
              <For each={props.groups ?? []}>
                {(group) => (
                  <GroupRow
                    group={group}
                    account={props.account}
                    bots={props.bots}
                    users={props.users ?? []}
                    active={chatSurfaceActive() && props.activeGroup?.id === group.id}
                    status={props.groupStatuses?.[group.id] ?? "idle"}
                    progress={props.groupProgress?.[group.id]}
                    preview={props.previews[group.id]}
                    unread={props.unread[group.id] === true}
                    waitingOn={props.groupWaitingOn?.(group)}
                    onOpen={() => props.onGroup?.(group)}
                  />
                )}
              </For>
            </Show>
          </div>
        </div>
      </nav>

      <footer class="roster__foot">
        <button
          class={`roster__work${props.boardsOpen ? " is-active" : ""}`}
          type="button"
          aria-current={props.boardsOpen ? "page" : undefined}
          disabled={!props.onBoards}
          onClick={props.onBoards}
        >
          <Icon name="columns" size="sm" />
          {t("boards.title")}
        </button>
        <button
          class={`roster__work${props.allTasksOpen ? " is-active" : ""}`}
          type="button"
          aria-current={props.allTasksOpen ? "page" : undefined}
          disabled={!props.onAllTasks}
          onClick={props.onAllTasks}
        >
          <Icon name="check" size="sm" />
          {t("all.title")}
        </button>
        <button
          class={`roster__plugins${props.libraryOpen ? " is-active" : ""}`}
          type="button"
          aria-current={props.libraryOpen ? "page" : undefined}
          onClick={props.onPlugins}
        >
          <Icon name="server" size="sm" />
          {t("roster.plugins")}
        </button>
      </footer>
      <Show when={newGroupOpen()}>
        <NewGroupSheet
          account={props.account}
          users={props.users ?? []}
          bots={props.bots}
          onCreate={(name, users, bots, isPublic) =>
            props.onCreateGroup?.(name, users, bots, isPublic) ??
            Promise.resolve(t("error.generic"))
          }
          onClose={closeNewGroup}
        />
      </Show>
    </aside>
  );
}
