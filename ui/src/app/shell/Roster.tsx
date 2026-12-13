import type { JSX } from "@solidjs/web";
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
import { computerIsOwnMachine, computerLabel } from "@/pages/chat";
import type {
  Account,
  AttentionEntry,
  BoardView,
  Bot,
  BotPicture,
  Chat,
  ChatStatus,
  Computer,
  Group,
  Model,
  NotificationScope,
  PlanProgress,
  Preview,
  Provider,
  User,
} from "@/shared/api";
import { isGroup } from "@/shared/api";
import { spaceInitial, spacePageBridge } from "@/shared/desktop";
import { locale, t } from "@/shared/i18n";
import { botStateOf } from "@/shared/lib/botState";
import { isCurrentComputer } from "@/shared/lib/computerIdentity";
import { compareBotIds } from "@/shared/lib/domain";
import { plainPreview, timeOfDay } from "@/shared/lib/format";
import { botModelReadiness } from "@/shared/lib/modelPresentation";
import { openShortcutLayer } from "@/shared/lib/shortcuts";
import Avatar from "@/shared/ui/Avatar";
import BotAvatar, {
  type AvatarChangeMeta,
  type BotState as BotAvatarState,
  BotPictureEditor,
  botColour,
  loadPreferredEngine,
  randomPicture,
  savePreferredEngine,
} from "@/shared/ui/BotAvatar";
import DialogShell from "@/shared/ui/DialogShell";
import { Field, Select, Textarea } from "@/shared/ui/Field";
import Icon from "@/shared/ui/Icon";
import Popover from "@/shared/ui/Popover";
import { GroupRow, NewGroupSheet } from "./Groups";
import HostedSpaceChip from "./HostedSpaceChip";
import "./Roster.css";

// The views beside the roster. Settings opens over the current view.
export type ShellView =
  | "chats"
  | "bot-overview"
  | "bots"
  | "plugins"
  | "boards"
  | "board"
  | "all-tasks"
  | "automations";

const LONG_PRESS_MS = 500;
const LONG_PRESS_MOVE_PX = 10;
// Hovering the Primary Bot while another Chat is open reveals its preview after
// a settle, and leaving it keeps the preview reachable for a moment so the
// pointer can cross the gap into it.
const PEEK_DELAY_MS = 260;
const PEEK_HIDE_MS = 110;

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
  // A shell-owned note above the list, such as the home-screen hint a phone
  // gets after its first browser connect.
  homeBanner?: JSX.Element;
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
  // The readable Boards, so the roster lists them beside Chats and Groups.
  boards?: BoardView[];
  archivedBoards?: BoardView[];
  // Per-Board working state and open Task count for Roster rows.
  boardSummaries?: Record<string, { working: boolean; openCount: number }>;
  // The Board on screen, so its row reads as the one open.
  activeBoardId?: string | null;
  boardsOpen?: boolean;
  onCreateBoard?: () => void;
  allTasksOpen?: boolean;
  automationsOpen?: boolean;
  // The Computers a new Bot may work on.
  computers: Computer[];
  // The Space's Models and Providers once the workspace read has landed, so a
  // row whose Bot has no usable Model shows a quiet readiness line instead of a
  // normal preview. Omitted while the workspace is still opening.
  models?: Model[];
  providers?: Provider[];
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
    picture?: BotPicture,
    instructions?: string,
  ) => Promise<string | null>;
  // Opens the Chat a row's Bot names.
  onChat: (chat: Chat, waiting?: AttentionEntry) => void;
  onGroup?: (group: Group, waiting?: AttentionEntry) => void;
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
  onBoard?: (board: BoardView) => void;
  onAllTasks?: () => void;
  onAutomations?: () => void;
  onSettings: () => void;
  // The Hosted Space this browser serves, when its deployment gave the client
  // a Your Spaces page. Absent in the desktop shell, which reads its own list,
  // and in a Local Space, which has no deployment.
  hostedSpace?: { name: string | null; yourSpacesUrl: string } | null;
  // Opens Settings on this Space's Space group, from the Hosted chip.
  onSpaceSettings?: () => void;
  // Admin Console URL for Hosted Deployment Operators (absent for Local or non-Operators).
  adminUrl?: string | null;
  onSignOut: () => void;
  notificationBusy: (scope: NotificationScope) => boolean;
  notificationMuted: (scope: NotificationScope) => boolean;
  onNotificationMute: (scope: NotificationScope, muted: boolean) => Promise<boolean>;
}

// Naming a Bot and choosing its picture in the standard dialog.
// The form opens on a fresh random picture from the user's preferred avatar
// engine and lets name edits derive an untouched coat colour; once the User
// picks a colour, subsequent name edits keep it. The form owns what it is
// doing: an empty name sends nothing, a refusal is the form's own to say, and
// a create that is on its way cannot be taken back.
//
// The wide viewport centres the dialog over the client. On a phone the same
// dialog rises from the bottom as a sheet: the fields scroll on their own, and
// Cancel and Create stay in reach under them.
function NewBotForm(props: {
  computers: Computer[];
  onCreate: (
    name: string,
    computer?: string,
    picture?: BotPicture,
    instructions?: string,
  ) => Promise<string | null>;
  onCancel: () => void;
  onCreated: () => void;
}) {
  const [name, setName] = createSignal("");
  let nameInput: HTMLInputElement | undefined;
  const freshPicture = () => randomPicture(loadPreferredEngine(), { colour: "violet" });
  const [draftPicture, setDraftPicture] = createSignal<BotPicture>(freshPicture());
  const [colourTouched, setColourTouched] = createSignal(false);
  const [previewState, setPreviewState] = createSignal<BotAvatarState>("idle");
  // A new Bot works on the owner's Space Computer unless the User gives it one
  // they already hold: a paired Local Computer or their own SSH Computer.
  const [computer, setComputer] = createSignal("");
  const [instructions, setInstructions] = createSignal("");
  const [sending, setSending] = createSignal(false);
  const [refused, setRefused] = createSignal<string | null>(null);
  const [nameError, setNameError] = createSignal<string | null>(null);
  const nameErrorId = createUniqueId();
  const computerId = createUniqueId();

  // The dialog opens on the name field; DialogShell keeps the keyboard in the
  // surface and refuses Escape while a create is on its way.
  createTrackedEffect(() => {
    queueMicrotask(() => nameInput?.focus());
  });

  // Once a name is typed, an untouched coat colour follows the trimmed name
  // while keeping the current engine parameters (such as the d20 roll).
  const trimmedName = () => name().trim();
  const previewPicture = (): BotPicture => {
    const base = draftPicture();
    if (colourTouched() || trimmedName() === "" || !("colour" in base)) return base;
    return { ...base, colour: botColour(trimmedName()) };
  };
  // A new Bot's Home may be any Computer its owner operates: Local or SSH.
  const machines = () =>
    props.computers.filter((known) => computerIsOwnMachine(known) && isCurrentComputer(known));
  const unavailable = () =>
    computer() !== "" && !machines().some((known) => known.id === computer() && known.online);
  const blank = () => name().trim() === "";

  function updatePicture(next: BotPicture, meta?: AvatarChangeMeta) {
    if (meta?.colourChanged) {
      setColourTouched(true);
    }
    setDraftPicture(next);
  }

  function cancel() {
    if (sending()) return;
    props.onCancel();
  }

  async function submit(event: SubmitEvent) {
    event.preventDefault();
    if (sending() || unavailable()) return;
    if (blank()) {
      setNameError(t("bots.new.nameRequired"));
      nameInput?.focus();
      return;
    }
    setNameError(null);
    const chosen = computer();
    const submittedPicture = previewPicture();
    setSending(true);
    setRefused(null);
    const said = await props.onCreate(
      name().trim(),
      chosen === "" ? undefined : chosen,
      submittedPicture,
      instructions().trim() === "" ? undefined : instructions().trim(),
    );
    // A create the Space answered is done: the Bot is there, so the form closes
    // over a clean slate whatever the lists went on to say.
    setSending(false);
    if (said === null) {
      savePreferredEngine(submittedPicture.engine);
      setName("");
      setComputer("");
      setInstructions("");
      setColourTouched(false);
      setPreviewState("idle");
      setDraftPicture(freshPicture());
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
            picture={previewPicture()}
            state={previewState()}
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
      <div class="field">
        <span class="field__label">{t("bots.new.instructions")}</span>
        <Textarea
          ariaLabel={t("bots.new.instructions")}
          name="bot_instructions"
          rows={4}
          value={instructions()}
          disabled={sending()}
          onInput={(event) => setInstructions(event.currentTarget.value)}
        />
      </div>
      <BotPictureEditor
        name={trimmedName()}
        picture={previewPicture()}
        disabled={sending()}
        previewState={previewState()}
        onPreviewState={setPreviewState}
        onChange={updatePicture}
      />
      <Show when={machines().length > 0 || unavailable()}>
        <Field forId={computerId} label={t("bots.new.computer")}>
          <Select
            id={computerId}
            name="bot_computer"
            disabled={sending()}
            value={computer()}
            onChange={(event) => setComputer(event.currentTarget.value)}
          >
            <option value="">{t("computer.space")}</option>
            <Show when={unavailable() && !machines().some((known) => known.id === computer())}>
              <option disabled value={computer()}>
                {t("settings.computers.status.notPaired")}
              </option>
            </Show>
            <For each={machines()}>
              {(known) => (
                <option value={known.id} disabled={!known.online}>
                  {computerLabel(known, props.computers)}
                </option>
              )}
            </For>
          </Select>
        </Field>
        <Show when={machines().some((known) => !known.online)}>
          <span class="field__hint">{t("bots.new.computer.offline")}</span>
        </Show>
      </Show>
    </>
  );

  return (
    <DialogShell
      title={t("bots.new.title")}
      closeLabel={t("bots.new.close")}
      size="md"
      class="roster-create"
      footerClass="roster-create__foot"
      busy={sending()}
      onClose={cancel}
      onSubmit={(event) => void submit(event)}
      footer={{
        cancel: { label: t("common.cancel"), onClick: cancel, disabled: sending() },
        confirm: { label: t("setup.bot.create"), disabled: sending() || unavailable() },
      }}
    >
      {fields()}
      {refusedNote()}
    </DialogShell>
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
  let newMenu: HTMLDivElement | undefined;
  // The account row's one Workspace entry opens a 2×2 launcher for the views
  // beside the Chat. It is the only way into those surfaces from the roster.
  const [appsOpen, setAppsOpen] = createSignal(false);
  let appsButton: HTMLButtonElement | undefined;
  let appsMenu: HTMLDivElement | undefined;
  // The Primary Bot's preview, shown while its Chat is not the one on screen.
  // It is a read-only look at the Chat's latest Message: opening it neither
  // switches the Chat nor clears its unread mark.
  const [peek, setPeek] = createSignal<HTMLButtonElement | null>(null);
  const [peekAt, setPeekAt] = createSignal<{ left: number; top: number } | null>(null);
  let peekCard: HTMLDivElement | undefined;
  let peekTimer: ReturnType<typeof setTimeout> | undefined;
  let peekHideTimer: ReturnType<typeof setTimeout> | undefined;
  let suppressPeekFocus = false;
  let list: HTMLDivElement | undefined;
  const [menuOpen, setMenuOpen] = createSignal(false);
  const [botMenu, setBotMenu] = createSignal<string | null>(null);
  const [botMenuAnchor, setBotMenuAnchor] = createSignal<HTMLElement | undefined>(undefined);
  const [botMuteError, setBotMuteError] = createSignal(false);
  const [botPrimaryError, setBotPrimaryError] = createSignal(false);
  // Which Board list the roster shows: the active Boards by default, the
  // archived ones on request. When no active Boards exist the primary nav hides
  // the section; archived Boards stay reachable from footer Boards and Search.
  const [showArchivedBoards, setShowArchivedBoards] = createSignal(false);
  const hasActiveBoards = () => (props.boards ?? []).length > 0;
  const hasArchivedBoards = () => (props.archivedBoards ?? []).length > 0;
  const boardRows = () =>
    showArchivedBoards() && hasArchivedBoards()
      ? (props.archivedBoards ?? [])
      : (props.boards ?? []);
  createEffect(
    () => hasArchivedBoards(),
    (archived) => {
      if (!archived) setShowArchivedBoards(false);
    },
  );
  // A Board is not a Chat or Group, so the attention entries keep no resolved
  // Conversation for it. The request they carry still names its Board, which is
  // enough to mark the row that waits.
  const boardConversation = (entry: AttentionEntry): string | null =>
    entry.conversationId ??
    (entry.kind === "question"
      ? entry.question.chat
      : entry.kind === "approval"
        ? "conversation" in entry.approval
          ? entry.approval.conversation
          : entry.approval.chat
        : entry.kind === "credential"
          ? entry.request.chat
          : (entry.conversation?.id ?? null));
  const boardWaiting = (id: string): boolean =>
    props.attention.some((entry) => boardConversation(entry) === id);
  const boardWorking = (id: string): boolean => props.boardSummaries?.[id]?.working === true;
  const boardSubline = (board: BoardView): string => {
    const open = props.boardSummaries?.[board.board]?.openCount ?? 0;
    if (open === 1) return t("boards.roster.openOne", { count: open });
    if (open > 1) return t("boards.roster.openMany", { count: open });
    if (board.tags.length > 0) return board.tags.join(" · ");
    return t("boards.roster.empty");
  };
  let botMenuTrigger: HTMLElement | undefined;
  let pendingLongPress: { row: HTMLElement; cancel: () => void } | null = null;
  let longPressTrigger: HTMLElement | null = null;
  let longPressMouseDown: HTMLElement | null = null;

  // Chats, Groups, and Boards share one scrolling list. Whichever row a link,
  // search result, or creation opened is the row the reader needs to see.
  createEffect(
    () => {
      const boardId = props.activeBoardId;
      if (boardId) {
        const listed = hasActiveBoards() && boardRows().some((known) => known.board === boardId);
        return listed ? `board:${boardId}` : null;
      }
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
  // in the other Spaces, never the list itself. The browser reaches one Space.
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
    spaces.openSpaces({ x: rect.x, y: rect.y, width: rect.width, height: rect.height }, locale());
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

  // The one state a row says, from the client's shared precedence: an unanswered
  // Approval or Question first, then a working Run, then the unread answer, then
  // a Bot that lacks a usable Model, and otherwise no state (the row shows the
  // preview). A waiting approval or credential request in the notification list
  // makes its Chat wait even when the Space's own projection has not caught up yet.
  function stateOf(bot: Bot, chat: Chat | null, entry: AttentionEntry | undefined) {
    const base = (() => {
      if (chat === null) {
        // A Bot with no private Chat can still wait in a Group: the authoritative
        // entry, not the Chat's own status, is what the row reads.
        return botStateOf(entry === undefined ? {} : { waiting: true, detail: entry.detail });
      }
      const status = props.statuses[chat.id] ?? null;
      return botStateOf({
        status,
        waiting:
          entry !== undefined ||
          status === "waiting" ||
          (chat.background ?? []).some((item) => item.status === "waiting"),
        unread: props.unread[chat.id] === true,
        detail: entry?.detail ?? null,
        progress: props.progress[chat.id] ?? null,
      });
    })();
    if (base.text !== null || props.models === undefined || chat?.bot_usable === false) {
      return base;
    }
    const readiness = botModelReadiness(bot, props.models, props.providers ?? []);
    if (readiness === "needs_setup") {
      return { tone: "attention" as const, mark: "waiting" as const, text: t("roster.needsModel") };
    }
    if (readiness === "model_unavailable") {
      return {
        tone: "attention" as const,
        mark: "waiting" as const,
        text: t("roster.modelUnavailable"),
      };
    }
    return base;
  }

  function backgroundLabel(chat: Chat | null): string {
    const count = chat?.background?.length ?? 0;
    if (count === 0) return "";
    return t(count === 1 ? "chat.background.count.one" : "chat.background.count.other", {
      count,
    });
  }

  // What the row says under the Bot's name when no state applies: the latest
  // Message, or what the Chat would say once it holds one.
  function previewOf(bot: Bot, chat: Chat | null): string {
    if (chat === null) return t("roster.start");
    const recorded = props.previews[chat.id];
    if (recorded && "text" in recorded) {
      if (recorded.text) return plainPreview(recorded.text);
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
  function unavailableChats() {
    return props.chats
      .filter((chat) => chat.bot_usable === false)
      .sort((left, right) => compareBotIds(left.id, right.id));
  }

  // A workspace view replaces the conversation and owns the selected mark.
  const chatSurfaceActive = () =>
    !props.libraryOpen &&
    !props.boardsOpen &&
    !props.activeBoardId &&
    !props.allTasksOpen &&
    !props.automationsOpen;

  // The account row's Workspace entry owns the selected mark while a Boards,
  // All Tasks, Automations, or Plugins surface is on screen.
  const workspaceOpen = () =>
    props.libraryOpen ||
    props.boardsOpen === true ||
    props.allTasksOpen === true ||
    props.automationsOpen === true;

  function closeApps(returnFocus: boolean) {
    setAppsOpen(false);
    if (returnFocus) queueMicrotask(() => appsButton?.focus());
  }

  function chooseApp(action: () => void) {
    // The launcher item is about to unmount with its surface: hand the keyboard
    // back to the Workspace trigger first, so a view that closes later has a
    // stable place to return to instead of the body.
    appsButton?.focus({ preventScroll: true });
    setAppsOpen(false);
    action();
  }

  // The launcher is one 2×2 grid: the arrows move by one cell left and right
  // and by one row up and down, wrapping at the edges.
  function onLauncherKeydown(event: KeyboardEvent & { currentTarget: HTMLDivElement }) {
    const items = [
      ...event.currentTarget.querySelectorAll<HTMLElement>('[role="menuitem"]:not([disabled])'),
    ];
    if (items.length === 0) return;
    const at = items.indexOf(document.activeElement as HTMLElement);
    if (at < 0) return;
    const step = (delta: number) => items[(at + delta + items.length) % items.length]?.focus();
    if (event.key === "ArrowRight") {
      event.preventDefault();
      step(1);
    } else if (event.key === "ArrowLeft") {
      event.preventDefault();
      step(-1);
    } else if (event.key === "ArrowDown") {
      event.preventDefault();
      step(2);
    } else if (event.key === "ArrowUp") {
      event.preventDefault();
      step(-2);
    } else if (event.key === "Home") {
      event.preventDefault();
      items[0]?.focus();
    } else if (event.key === "End") {
      event.preventDefault();
      items[items.length - 1]?.focus();
    } else if (event.key === "Tab") {
      // Tab leaves the launcher instead of trapping the keyboard in a menu that
      // is not modal. Closing a tick later lets the browser move focus first.
      queueMicrotask(() => setAppsOpen(false));
    }
  }

  createEffect(
    () => appsOpen(),
    (open) => {
      if (!open) return;
      queueMicrotask(() =>
        appsMenu?.querySelector<HTMLElement>('[role="menuitem"]:not([disabled])')?.focus(),
      );
    },
  );

  // Closing a Workspace surface returns the keyboard to the launcher's trigger
  // when the close left focus on the body, as removing the surface's own Back
  // control does. A close that landed on another control keeps that control.
  createEffect(
    () => workspaceOpen(),
    (open, previous) => {
      if (previous !== true || open) return;
      queueMicrotask(() => {
        const active = document.activeElement;
        if (active === null || active === document.body) {
          appsButton?.focus({ preventScroll: true });
        }
      });
    },
  );

  function clearPeekTimers() {
    clearTimeout(peekTimer);
    clearTimeout(peekHideTimer);
    peekTimer = undefined;
    peekHideTimer = undefined;
  }

  function closePeek() {
    clearPeekTimers();
    setPeekAt(null);
    setPeek(null);
  }

  // The preview is fixed to the viewport beside its card, so the scrolling
  // list never clips it. It is measured once rendered, then clamped inside the
  // window on both axes.
  function placePeek() {
    const row = peek();
    const card = peekCard;
    if (!row || !card) return;
    const box = row.getBoundingClientRect();
    const width = card.offsetWidth || 272;
    const height = card.offsetHeight || 96;
    setPeekAt({
      left: Math.min(Math.max(12, box.right + 10), Math.max(12, window.innerWidth - width - 12)),
      top: Math.max(
        12,
        Math.min(window.innerHeight - height - 12, box.top + (box.height - height) / 2),
      ),
    });
  }

  function openPeek(row: HTMLButtonElement) {
    if (props.mobile || peek() === row || !row.isConnected) return;
    // Another surface owns the keyboard or the screen; the preview waits.
    if (botMenu() !== null || menuOpen() || newMenuOpen() || appsOpen()) return;
    const box = row.getBoundingClientRect();
    if (box.top < 0 || box.bottom > window.innerHeight) return;
    clearPeekTimers();
    setPeekAt(null);
    setPeek(row);
  }

  function hidePeekSoon() {
    clearTimeout(peekTimer);
    peekTimer = undefined;
    clearTimeout(peekHideTimer);
    peekHideTimer = setTimeout(() => {
      peekHideTimer = undefined;
      if (peek() === null) return;
      if (!peek()?.parentElement?.contains(document.activeElement)) closePeek();
    }, PEEK_HIDE_MS);
  }

  // A programmatic focus (returning from a menu, or opening a Chat) is not a
  // request to preview: only a reader's own click or Tab is.
  function focusQuiet(element: HTMLElement | null | undefined) {
    if (!element) return;
    suppressPeekFocus = true;
    element.focus();
    queueMicrotask(() => {
      suppressPeekFocus = false;
    });
  }

  // Escape, a scroll, a resize, or a window that loses focus all put the
  // preview away; none of them touches the Chat underneath.
  createEffect(
    () => peek(),
    (row) => {
      if (!row) return;
      queueMicrotask(placePeek);
      const release = openShortcutLayer({
        id: "roster-peek",
        close: () => {
          if (peekCard?.contains(document.activeElement)) focusQuiet(row);
          closePeek();
        },
      });
      const onPointerDown = (event: PointerEvent) => {
        const target = event.target;
        if (!(target instanceof Node)) return;
        if (peekCard?.contains(target) || row.contains(target)) return;
        closePeek();
      };
      const onScroll = () => closePeek();
      document.addEventListener("pointerdown", onPointerDown, true);
      window.addEventListener("scroll", onScroll, true);
      window.addEventListener("resize", closePeek);
      window.addEventListener("blur", closePeek);
      return () => {
        release();
        document.removeEventListener("pointerdown", onPointerDown, true);
        window.removeEventListener("scroll", onScroll, true);
        window.removeEventListener("resize", closePeek);
        window.removeEventListener("blur", closePeek);
      };
    },
  );

  // Moving to another Chat, or leaving the Chat for a workspace surface, drops
  // the preview at once.
  createEffect(
    () =>
      [
        props.activeChat?.id,
        props.activeGroup?.id,
        workspaceOpen(),
        props.mobile,
        props.bots.find((bot) => bot.primary)?.id,
      ] as const,
    () => closePeek(),
  );

  function chatBotName(chat: Chat): string {
    return chat.bot_name ?? props.bots.find((bot) => bot.id === chat.bot)?.name ?? t("chat.title");
  }

  function open(bot: Bot, chat: Chat | null, waiting?: AttentionEntry) {
    // A Bot can be waiting for this reader in a Group even if they have never
    // opened a private Chat. Follow the row's request, not a new empty Chat.
    if (waiting?.conversation && isGroup(waiting.conversation) && props.onGroup) {
      props.onGroup(waiting.conversation, waiting);
    } else if (chat === null) props.onStart(bot);
    else props.onChat(chat, waiting);
  }

  function openBotMenu(bot: Bot, row: HTMLElement) {
    closePeek();
    botMenuTrigger = row;
    setBotMenuAnchor(row);
    setBotMuteError(false);
    setBotPrimaryError(false);
    setBotMenu(bot.id);
  }

  function closeBotMenu(returnFocus = true) {
    const id = botMenu();
    setBotMenu(null);
    setBotMenuAnchor(undefined);
    if (id !== null && returnFocus) {
      const trigger = botMenuTrigger;
      botMenuTrigger = undefined;
      focusQuiet(trigger ?? list?.querySelector<HTMLElement>(`[data-bot-row="${id}"]`));
    } else if (id !== null) {
      botMenuTrigger = undefined;
    }
  }

  async function setPrimary(bot: Bot) {
    setBotPrimaryError(false);
    const openedFor = botMenu();
    const saved = await props.onPrimaryBot?.(bot.id);
    // The menu may have moved to another Bot while the write was in flight:
    // only the menu that sent this request may show its refusal or close.
    if (openedFor === null || botMenu() !== openedFor) return;
    if (saved === false) {
      setBotPrimaryError(true);
      return;
    }
    closeBotMenu();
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
  const newActions = () =>
    (props.canCreateBot ? 1 : 0) + (props.onCreateGroup ? 1 : 0) + (props.onCreateBoard ? 1 : 0);

  function closeNewMenu() {
    setNewMenuOpen(false);
    newButton?.focus();
  }

  function chooseNew(action: () => void) {
    setNewMenuOpen(false);
    action();
  }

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

  // A row menu names one Chat. Leaving that Chat clears any refusal the menu
  // showed, so the next Bot's menu never opens on the previous Chat's error.
  createEffect(
    () => props.activeChat?.id ?? props.activeGroup?.id ?? null,
    () => {
      setBotMuteError(false);
      setBotPrimaryError(false);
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
  let accountButton: HTMLButtonElement | undefined;
  let menu: HTMLDivElement | undefined;
  createEffect(
    () => menuOpen(),
    (open) => {
      if (open)
        queueMicrotask(() => menu?.querySelector<HTMLElement>('[role="menuitem"]')?.focus());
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
    return () => {
      document.removeEventListener("pointerdown", cancelLongPressElsewhere, true);
    };
  });

  const accountMenu = () => (
    <div class="roster__account-wrap">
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
        <span class="roster__account-name">{props.account.display_name}</span>
        <Icon name="chevron-up" size="sm" />
      </button>
      <Popover
        anchor={accountButton}
        open={menuOpen()}
        onClose={(reason) => (reason === "escape" ? closeMenu() : setMenuOpen(false))}
        align="start"
        minWidth={212}
        maxWidth={260}
        role="menu"
        label={t("roster.account")}
        class="action-menu"
        panelRef={(element) => {
          menu = element;
        }}
        onKeyDown={onMenuKeydown}
        onFocusOut={(event) => {
          const next = event.relatedTarget;
          if (!(next instanceof Node)) return;
          if (!event.currentTarget.contains(next) && !accountButton?.contains(next)) {
            setMenuOpen(false);
          }
        }}
      >
        <div class="action-menu__head">
          <span class="action-menu__name">{props.account.display_name}</span>
          <span class="action-menu__role">{roleLabel()}</span>
        </div>
        <button
          class="action-menu__item"
          type="button"
          role="menuitem"
          onClick={() => chooseMenu(props.onSettings)}
        >
          <Icon name="settings" size="sm" />
          {t("roster.settings")}
        </button>
        <Show when={!props.hostedSpace && props.adminUrl}>
          {(url) => (
            <a
              class="action-menu__item"
              role="menuitem"
              href={url()}
              target="_blank"
              rel="noopener noreferrer"
              onClick={() => setMenuOpen(false)}
            >
              <Icon name="shield" size="sm" />
              {t("settings.adminConsole")}
              <Icon name="arrow-up-right" size="sm" />
            </a>
          )}
        </Show>
        <button
          class="action-menu__item"
          type="button"
          role="menuitem"
          onClick={() => chooseMenu(props.onSignOut)}
        >
          <Icon name="arrow-right" size="sm" />
          {t("roster.signOut")}
        </button>
      </Popover>
    </div>
  );

  return (
    <aside id="bot-roster" class="roster" aria-label={t("roster.list")}>
      <header class="roster__head">
        <Show when={spaces}>
          <button
            class="spacechip spacechip--compact"
            type="button"
            ref={spaceChip}
            aria-haspopup="menu"
            aria-expanded={spacesOpen() ? "true" : "false"}
            aria-label={t("spaces.chip.aria", {
              label: spaceName(),
              count: otherWaiting(),
            })}
            title={t("spaces.chip.aria", {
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
              adminUrl={props.adminUrl}
              onSettings={() => props.onSpaceSettings?.()}
            />
          )}
        </Show>
        <button
          class="roster__search"
          type="button"
          title={t("search.open")}
          aria-haspopup="dialog"
          aria-expanded={props.searchOpen ? "true" : "false"}
          aria-keyshortcuts="Meta+K Control+K"
          onClick={props.onSearch}
        >
          <Icon name="search" />
          <span class="sr-only">{t("search.open")}</span>
        </button>
        <Show when={newActions() > 0 && !naming()}>
          <div class="roster__new-wrap">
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
            <Popover
              anchor={newButton}
              open={newMenuOpen()}
              onClose={(reason) => (reason === "escape" ? closeNewMenu() : setNewMenuOpen(false))}
              align="end"
              minWidth={184}
              maxWidth={240}
              role="menu"
              label={t("roster.new")}
              class="action-menu"
              panelRef={(element) => {
                newMenu = element;
              }}
              onKeyDown={onMenuKeydown}
              onFocusOut={(event) => {
                const next = event.relatedTarget;
                if (!(next instanceof Node)) return;
                if (!event.currentTarget.contains(next) && !newButton?.contains(next)) {
                  setNewMenuOpen(false);
                }
              }}
            >
              <Show when={props.canCreateBot}>
                <button
                  class="action-menu__item"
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
                  class="action-menu__item"
                  type="button"
                  role="menuitem"
                  onClick={() => chooseNew(openNewGroup)}
                >
                  <Icon name="users" size="sm" />
                  {t("group.new")}
                </button>
              </Show>
              <Show when={props.onCreateBoard}>
                {(createBoard) => (
                  <button
                    class="action-menu__item"
                    type="button"
                    role="menuitem"
                    onClick={() => chooseNew(createBoard())}
                  >
                    <Icon name="columns" size="sm" />
                    {t("boards.new")}
                  </button>
                )}
              </Show>
            </Popover>
          </div>
        </Show>
      </header>

      {props.homeBanner}

      <nav class="roster__nav" aria-label={t("roster.nav")}>
        <div class="roster__list" ref={list} onScroll={closePeek}>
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
              <button
                class="btn btn--quiet btn--sm side-empty__retry"
                type="button"
                onClick={props.onRetryWorkspace}
              >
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
                        class="btn btn--quiet btn--sm side-empty__retry"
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
                    const own = known
                      ? props.attention.find((candidate) => candidate.conversation?.id === known.id)
                      : undefined;
                    if (own) return own;
                    // A request may wait in a Group this Bot works in. The
                    // authoritative entry's bot names the row, so a Group
                    // Question, credential request, or takeover still marks it.
                    return props.attention.find(
                      (candidate) =>
                        candidate.bot === bot.id &&
                        candidate.conversation !== null &&
                        isGroup(candidate.conversation),
                    );
                  };
                  const state = () => stateOf(bot, chat(), entry());
                  const active = () =>
                    chatSurfaceActive() && chat() !== null && props.activeChat?.id === chat()?.id;
                  const preview = () => previewOf(bot, chat());
                  const time = () => timeOf(chat());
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
                  const isPrimary = () => bot.primary === true && bot.owner === props.account.id;
                  let primaryRow: HTMLButtonElement | undefined;
                  const peeked = () => isPrimary() && peek() === primaryRow;
                  const previewPrimary = () => {
                    if (primaryRow && isPrimary() && !active()) openPeek(primaryRow);
                  };
                  onCleanup(() => {
                    if (primaryRow && peek() === primaryRow) closePeek();
                  });
                  return (
                    <div
                      class={`roster__item${isPrimary() ? " roster__item--primary" : ""}${peeked() ? " is-peeking" : ""}`}
                      data-bot-item={bot.id}
                      onPointerEnter={(event) => {
                        if (!isPrimary() || props.mobile) return;
                        if (event.pointerType === "touch" || event.pointerType === "pen") return;
                        clearPeekTimers();
                        if (!peeked()) peekTimer = setTimeout(previewPrimary, PEEK_DELAY_MS);
                      }}
                      onPointerLeave={() => {
                        if (isPrimary()) hidePeekSoon();
                      }}
                      onFocusIn={(event) => {
                        // A reverse Tab can land on More first. Do not replace
                        // that button with the preview while it owns focus.
                        if (
                          event.target === primaryRow &&
                          !suppressPeekFocus &&
                          primaryRow?.matches(":focus-visible")
                        )
                          previewPrimary();
                      }}
                      onFocusOut={(event) => {
                        if (!isPrimary()) return;
                        const next = event.relatedTarget;
                        if (next instanceof Node && event.currentTarget.contains(next)) return;
                        closePeek();
                      }}
                    >
                      <button
                        class={`roster__row${isPrimary() ? " roster__row--primary" : ""}${active() ? " is-active" : ""}`}
                        type="button"
                        ref={primaryRow}
                        aria-current={active() ? "page" : undefined}
                        aria-keyshortcuts="ContextMenu Shift+F10"
                        data-bot-row={bot.id}
                        onClick={(event) => {
                          if (longPressTrigger === event.currentTarget) {
                            longPressTrigger = null;
                            longPressMouseDown = null;
                            event.preventDefault();
                            event.stopPropagation();
                            return;
                          }
                          open(bot, chat(), entry());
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
                            size={isPrimary() ? "lg" : "md"}
                            state={state().mark}
                            picture={bot.picture}
                          />
                          <Show when={isPrimary()}>
                            <span class="roster__primary-mark" data-primary-bot={bot.id}>
                              <Icon name="star" size="sm" />
                              <span class="roster__sr">{t("roster.primary")}</span>
                            </span>
                          </Show>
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
                                  class="roster__badge badge"
                                  role="note"
                                  aria-label={t("roster.sharedBy", { name: owner() })}
                                >
                                  {owner()}
                                </span>
                              )}
                            </Show>
                            <Show when={time()}>
                              {(at) => <span class="roster__time">{at()}</span>}
                            </Show>
                          </span>
                          <Show
                            when={state().text !== null}
                            fallback={
                              backgroundLabel(chat()) ? (
                                <span class="roster__preview">{backgroundLabel(chat())}</span>
                              ) : (
                                <span
                                  class={
                                    isPrimary() && !props.mobile
                                      ? "roster__preview sr-only"
                                      : "roster__preview"
                                  }
                                >
                                  {preview()}
                                </span>
                              )
                            }
                          >
                            <span class={`roster__state roster__state--${state().mark}`}>
                              {state().text}
                            </span>
                          </Show>
                        </span>
                      </button>
                      <Show when={peeked()}>
                        <div
                          class="roster__peek"
                          ref={peekCard}
                          style={{
                            left: `${peekAt()?.left ?? 0}px`,
                            top: `${peekAt()?.top ?? 0}px`,
                            opacity: peekAt() ? "1" : "0",
                          }}
                        >
                          <button
                            class="roster__peek-body"
                            type="button"
                            aria-label={t("chat.createdBot.open", { name: bot.name })}
                            onClick={() => {
                              closePeek();
                              // The preview shows the private Chat, even when
                              // the row itself leads to a waiting Group card.
                              open(bot, chat());
                            }}
                          >
                            <span class="roster__peek-head">
                              <span class="roster__peek-avatar">
                                <BotAvatar
                                  name={bot.name}
                                  size="sm"
                                  state={state().mark}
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
                          <button
                            class="roster__row-more roster__peek-more"
                            type="button"
                            data-bot-menu={bot.id}
                            aria-label={t("notify.rowMenu", { name: bot.name })}
                            aria-haspopup="menu"
                            aria-expanded={botMenu() === bot.id ? "true" : "false"}
                            onClick={() => {
                              const row = primaryRow;
                              if (row) openBotMenu(bot, row);
                            }}
                          >
                            <Icon name="more" />
                          </button>
                        </div>
                      </Show>
                      <Show when={!peeked()}>
                        <button
                          class={`roster__row-more${props.mobile ? " roster__row-more--always" : ""}`}
                          type="button"
                          data-bot-menu={bot.id}
                          aria-label={t("notify.rowMenu", { name: bot.name })}
                          aria-haspopup="menu"
                          aria-expanded={botMenu() === bot.id ? "true" : "false"}
                          onClick={(event) => {
                            if (botMenu() === bot.id) {
                              closeBotMenu();
                              return;
                            }
                            openBotMenu(bot, event.currentTarget);
                          }}
                        >
                          <Icon name="more" />
                        </button>
                      </Show>
                      <Popover
                        anchor={botMenuAnchor()}
                        open={botMenu() === bot.id}
                        onClose={(reason) => closeBotMenu(reason === "escape")}
                        align="start"
                        minWidth={200}
                        maxWidth={248}
                        role="menu"
                        label={t("notify.rowMenu", { name: bot.name })}
                        id={`bot-menu-${bot.id}`}
                        class="action-menu"
                        data-bot-menu={bot.id}
                        data-bot-menu-panel={bot.id}
                        onKeyDown={onMenuKeydown}
                      >
                        <button
                          class="action-menu__item"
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
                          class="action-menu__item"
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
                            class="action-menu__item"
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
                          <hr class="action-menu__sep" />
                          <button
                            class="action-menu__item action-menu__item--danger"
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
                      </Popover>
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
                        <BotAvatar name={name()} picture={chat.bot_picture} />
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
                    onOpen={() =>
                      props.onGroup?.(
                        group,
                        props.attention.find((entry) => entry.conversation?.id === group.id),
                      )
                    }
                  />
                )}
              </For>
            </Show>
            <Show when={hasActiveBoards()}>
              <div class="roster__boards-head">
                <h2 class="roster__group-heading">{t("boards.title")}</h2>
                <Show when={hasArchivedBoards()}>
                  <fieldset class="roster__boards-filter" aria-label={t("boards.title")}>
                    <button
                      class={`roster__boards-toggle${showArchivedBoards() ? "" : " is-active"}`}
                      type="button"
                      aria-pressed={showArchivedBoards() ? "false" : "true"}
                      onClick={() => setShowArchivedBoards(false)}
                    >
                      {t("boards.active")}
                    </button>
                    <button
                      class={`roster__boards-toggle${showArchivedBoards() ? " is-active" : ""}`}
                      type="button"
                      aria-pressed={showArchivedBoards() ? "true" : "false"}
                      onClick={() => setShowArchivedBoards(true)}
                    >
                      {t("boards.archived")}
                    </button>
                  </fieldset>
                </Show>
              </div>
              <Show
                when={boardRows().length > 0}
                fallback={
                  <p class="roster__boards-empty">
                    {showArchivedBoards() ? t("boards.empty.archived") : t("boards.empty.read")}
                  </p>
                }
              >
                <For each={boardRows()}>
                  {(board) => {
                    const active = () =>
                      Boolean(props.activeBoardId) && props.activeBoardId === board.board;
                    return (
                      <button
                        class={`roster__row roster__row--board${active() ? " is-active" : ""}`}
                        type="button"
                        aria-current={active() ? "page" : undefined}
                        data-board-row={board.board}
                        onClick={() => props.onBoard?.(board)}
                      >
                        <span class="roster__avatar roster__board-avatar">
                          <Icon name="columns" size="sm" />
                        </span>
                        <span class="roster__text">
                          <span class="roster__top">
                            <span class="roster__name">{board.name}</span>
                          </span>
                          <Show
                            when={boardWaiting(board.board)}
                            fallback={
                              <Show
                                when={boardWorking(board.board)}
                                fallback={
                                  <span class="roster__preview">{boardSubline(board)}</span>
                                }
                              >
                                <span
                                  class="roster__state roster__state--working"
                                  data-board-working="true"
                                >
                                  {t("chat.working")}
                                </span>
                              </Show>
                            }
                          >
                            <span
                              class="roster__state roster__state--waiting"
                              data-board-waiting="true"
                            >
                              {t("roster.waiting")}
                            </span>
                          </Show>
                        </span>
                      </button>
                    );
                  }}
                </For>
              </Show>
            </Show>
          </div>
        </div>
      </nav>

      <footer class="roster__foot">
        {accountMenu()}
        <div class="roster__apps-wrap">
          <button
            class={`roster__apps${workspaceOpen() ? " is-active" : ""}`}
            type="button"
            ref={appsButton}
            aria-haspopup="menu"
            aria-expanded={appsOpen() ? "true" : "false"}
            aria-current={workspaceOpen() ? "page" : undefined}
            aria-label={t("roster.workspaceNav")}
            title={t("roster.workspaceNav")}
            onClick={() => setAppsOpen(!appsOpen())}
          >
            <Icon name="grid" />
          </button>
          <Popover
            anchor={appsButton}
            open={appsOpen()}
            onClose={(reason) => closeApps(reason === "escape")}
            align="end"
            minWidth={196}
            maxWidth={232}
            role="menu"
            label={t("roster.workspaceNav")}
            class="action-menu roster__launcher"
            panelRef={(element) => {
              appsMenu = element;
            }}
            onKeyDown={onLauncherKeydown}
          >
            <button
              class={`roster__work${props.boardsOpen ? " is-active" : ""}`}
              type="button"
              role="menuitem"
              data-workspace-item="boards"
              aria-current={props.boardsOpen ? "page" : undefined}
              disabled={!props.onBoards}
              onClick={() => {
                const action = props.onBoards;
                if (action) chooseApp(action);
              }}
            >
              <Icon name="columns" size="lg" />
              {t("boards.title")}
            </button>
            <button
              class={`roster__work${props.allTasksOpen ? " is-active" : ""}`}
              type="button"
              role="menuitem"
              data-workspace-item="all-tasks"
              aria-current={props.allTasksOpen ? "page" : undefined}
              disabled={!props.onAllTasks}
              onClick={() => {
                const action = props.onAllTasks;
                if (action) chooseApp(action);
              }}
            >
              <Icon name="check" size="lg" />
              {t("all.title")}
            </button>
            <button
              class={`roster__work${props.automationsOpen ? " is-active" : ""}`}
              type="button"
              role="menuitem"
              data-workspace-item="automations"
              aria-current={props.automationsOpen ? "page" : undefined}
              disabled={!props.onAutomations}
              onClick={() => {
                const action = props.onAutomations;
                if (action) chooseApp(action);
              }}
            >
              <Icon name="repeat" size="lg" />
              {t("automations.title")}
            </button>
            <button
              class={`roster__plugins${props.libraryOpen ? " is-active" : ""}`}
              type="button"
              role="menuitem"
              data-workspace-item="plugins"
              aria-current={props.libraryOpen ? "page" : undefined}
              onClick={() => chooseApp(props.onPlugins)}
            >
              <Icon name="grid" size="lg" />
              {t("roster.plugins")}
            </button>
          </Popover>
        </div>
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
