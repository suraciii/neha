import {
  createEffect,
  createMemo,
  createSignal,
  createStore,
  createTrackedEffect,
  For,
  onCleanup,
  onSettled,
  Show,
  untrack,
} from "solid-js";

import AuthView from "./components/AuthView";
import BotPanel from "./components/BotPanel";
import ChatView from "./components/ChatView";
import ComputerPanel, { COMPUTER_PANEL_MEDIA } from "./components/ComputerPanel";
import Icon from "./components/Icon";
import IntegrationsView from "./components/IntegrationsView";
import PackageDetailView from "./components/PackageDetailView";
import PluginBrowseView from "./components/PluginBrowseView";
import Roster, { type ShellView } from "./components/Roster";
import SearchDialog, { type SearchFilters } from "./components/SearchDialog";
import SettingsDialog, { type SettingsSection } from "./components/SettingsDialog";
import SetupView from "./components/SetupView";
import SkillsView from "./components/SkillsView";
import { t } from "./i18n";
import { ApiError, api } from "./lib/api";
import { isWaitingApproval, knownCautions, legacyCautions } from "./lib/approvals";
import { attentionId } from "./lib/attention";
import { readCard } from "./lib/cards";
import { messageFor } from "./lib/errors";
import { indexFiles, MAX_FILE_BYTES, MAX_FILE_LABEL, mediaTypeFor } from "./lib/files";
import { planProgress } from "./lib/run";
import {
  closeShortcutLayer,
  forgetShortcutLayers,
  openShortcutLayer,
  type ShortcutMatch,
  shortcutFor,
} from "./lib/shortcuts";
import { spacePageBridge } from "./lib/spaces";
import { watchSystemTheme } from "./lib/theme";
import { sameVaultBots } from "./lib/vault";
import { watchViewportHeight } from "./lib/viewport";
import { Commands, ProtocolError } from "./lib/ws";
import type {
  Account,
  Approval,
  ApprovalScope,
  AttentionEntry,
  Bot,
  BotAccess,
  BotCreateResult,
  BotResult,
  Card,
  CatalogRefreshResult,
  CatalogStatus,
  CatalogVendor,
  Chat,
  ChatOpenResult,
  ChatStatus,
  Computer,
  CreatedInvitation,
  Decision,
  FileSummary,
  IndexEntryView,
  InstalledPackage,
  Invitation,
  McpServer,
  McpSignInState,
  MemoryList,
  Message,
  Model,
  PackageBrowseView,
  PackageView,
  PlanEntry,
  PlanProgress,
  PlanRead,
  Preview,
  Provider,
  RecordEvent,
  Rule,
  RunActivity,
  RunProgress,
  RunStopResult,
  RunView,
  RunWait,
  SearchKind,
  SearchResult,
  SearchResults,
  SendOutcome,
  SendResult,
  Session,
  Skill,
  TakeoverDecision,
  ThinkingLevel,
  ToolAction,
  User,
  VaultDeclineResult,
  VaultEntry,
  VaultList,
  VaultReplaceResult,
  VaultRequest,
  VaultSubmitResult,
  VaultUpdate,
  VaultUpdateResult,
} from "./types";

type AuthMode = "join" | "login" | "missing-invite";

// What one step of a phone's history says the screen showed. A phone shows one
// surface at a time, so its system Back walks the same steps the page's own Back
// does: out of a detail, out of a surface, out of a Chat. An entry names the
// screen rather than only that something is open, so Back and Forward both land
// on a screen instead of on a guess.
interface Screen {
  // The Chat on screen, or null when no Chat is.
  chat: string | null;
  // The surface the main area shows beside the roster.
  view: ShellView;
  // Whether the Settings dialog is open over the client.
  settings: boolean;
  // Whether the search surface is open over the client.
  search: boolean;
  // The Settings section open in the dialog, or null for its list.
  section: SettingsSection | null;
  // The Bot whose details panel is open, or null for the Chat behind it.
  bot: string | null;
}

// The answer a full-access switch carries: the version of the risk the owner
// agreed to. A client that names an older one cannot widen a Bot's access.
const FULL_ACCESS_CONSENT = 1;

// Where the followed Run is: in the queue, working, or waiting for an approval.
type RunStep = "queued" | "running" | "waiting";

// How far a Run has come. It only moves up, until a decision lets it work again.
function rank(step: RunStep): number {
  return step === "queued" ? 0 : step === "running" ? 1 : 2;
}

// How the followed Run ended: whether it failed or was stopped, and why it
// failed.
interface RunOutcome {
  failed: boolean;
  stopped: boolean;
  error: string | null;
}

// What the page knows about the Runs of one Chat: the Runs that still hold it
// (queued, running, or waiting for an approval) and how the latest Run to end
// ended. Every run and approval event merges into this one projection, so a
// sibling Run that ends never takes the Chat's state with it.
interface ChatRuns {
  active: Record<string, RunStep>;
  last: "succeeded" | "failed" | "stopped" | null;
}

function outcomeOf(status: RunView["status"], error: string | null): RunOutcome {
  return {
    failed: status === "failed",
    stopped: status === "cancelled",
    error: status === "failed" ? error : null,
  };
}

// How the record says a Run ended, from the events that name it.
function outcomeFrom(data: Record<string, unknown>): RunOutcome {
  const error = typeof data.error === "string" ? data.error : null;
  return {
    failed: data.status === "failed",
    stopped: data.status === "cancelled",
    error: data.status === "failed" ? error : null,
  };
}

// How the record says one action ended. An action that ran past its time limit
// failed; one whose result never returned is unknown.
function actionStatusOf(status: unknown): ToolAction["status"] {
  if (status === "succeeded") return "succeeded";
  if (status === "failed" || status === "timed_out") return "failed";
  if (status === "unknown") return "unknown";
  return "unknown";
}

// The plan entries a `neha.run.planned` event carries. The record writes the
// whole list each time, so the caller replaces what it held; each entry the page
// cannot read is left out rather than guessed at.
function planEntriesOf(data: Record<string, unknown>): PlanEntry[] | null {
  if (!Array.isArray(data.entries)) return null;
  const entries: PlanEntry[] = [];
  for (const entry of data.entries) {
    if (typeof entry !== "object" || entry === null) continue;
    const row = entry as Record<string, unknown>;
    if (typeof row.title !== "string") continue;
    if (row.state !== "pending" && row.state !== "doing" && row.state !== "done") continue;
    entries.push({ title: row.title, state: row.state });
  }
  return entries;
}

// Whether an action's status says it is over, so a later word may replace it.
function ended(status: ToolAction["status"]): boolean {
  return status === "succeeded" || status === "failed";
}

// The step an event names, when it names one.
function stepOf(data: Record<string, unknown>): number {
  return typeof data.step === "number" ? data.step : 0;
}

// The action an event names, when it names one.
function actionOf(data: Record<string, unknown>): string {
  return typeof data.action === "string" ? data.action : "";
}

// The tool an event names, when it names one.
function toolOf(data: Record<string, unknown>): string {
  return typeof data.tool === "string" ? data.tool : "";
}

// The failed Run's activity: what it did, the plan it held, and why it failed.
function failActivity(
  current: RunActivity | null,
  run: string,
  error: string | null,
  plan: PlanEntry[] = [],
): RunActivity {
  const mine = current && current.run === run ? current : null;
  return {
    run,
    step: mine?.step ?? 0,
    actions: mine ? mine.actions.map((action) => ({ ...action })) : [],
    plan: (mine ? mine.plan : plan).map((entry) => ({ ...entry })),
    files: mine ? [...mine.files] : [],
    error,
  };
}

// A stopped Run keeps one quiet row in the stream, so its end is visible and
// never a silent reset. It has no error: nothing failed.
function stopActivity(
  current: RunActivity | null,
  run: string,
  plan: PlanEntry[] = [],
): RunActivity {
  const mine = current && current.run === run ? current : null;
  return {
    run,
    step: mine?.step ?? 0,
    actions: mine ? mine.actions.map((action) => ({ ...action })) : [],
    plan: (mine ? mine.plan : plan).map((entry) => ({ ...entry })),
    files: mine ? [...mine.files] : [],
    error: null,
    stopped: true,
  };
}

// A Bot's memory before a page reads one: no entry, and no room to show. A page
// reads the entries and the limits together, so it never renders this.
function emptyMemories(): MemoryList {
  return { entries: [], used: { rule: 0, note: 0 }, limits: { rule: 0, note: 0 } };
}

// Whether a failure says the Space no longer accepts this client's session.
function refusedSession(reason: unknown): boolean {
  return reason instanceof ProtocolError && reason.code === "unauthorized";
}

interface State {
  account: Account | null;
  providers: Provider[];
  models: Model[];
  bots: Bot[];
  chats: Chat[];
  previews: Record<string, Preview>;
  activeChat: Chat | null;
  messages: Message[];
  files: Record<string, FileSummary>;
  // The active Chat's approval cards, oldest first: those still waiting and
  // the ones answered on this page.
  approvals: Approval[];
  // The active Chat's credential request cards, oldest first: those still
  // waiting and the ones answered on this page.
  credentials: VaultRequest[];
  activeBot: Bot | null;
  activeComputer: Computer | null;
  // A command (upload or send) is in flight; the composer waits for it.
  submitting: boolean;
  // The followed Run's stop is on its way to the Space.
  stopping: boolean;
  // The followed Run waits; the Chat shows the place it holds.
  queue: RunProgress | null;
  // What each Chat is doing, from the Space's projection and the record's
  // live events. A Chat the record has not touched is idle.
  runs: Record<string, ChatRuns>;
  // The Chats that received a Bot Message while another Chat was on screen.
  unread: Record<string, boolean>;
  // The composer's draft for each Chat, by Chat. A draft is the client's own
  // state: the Space record holds no draft, and a File picked in the composer
  // belongs to none.
  drafts: Record<string, string>;
  // How many edits the User made to each Chat's draft. A send that sent nothing
  // puts its text back only while this count has not moved, so text the User
  // wrote since is never overwritten.
  draftEdits: Record<string, number>;
  // The approvals that still wait for the User, by approval. Each one is its
  // own entry, so a Chat with two of them needs two answers.
  pending: Record<string, Approval>;
  // The credential requests that still wait for the User, by request. Each one
  // is its own entry, so a Chat with two of them needs two answers.
  requests: Record<string, VaultRequest>;
  // The approval whose answer is on its way to the Space.
  deciding: string | null;
  // The credential request whose answer is on its way to the Space.
  answering: string | null;
  // Why a Run waits for the User's screen, by Run: its screen is held, or it
  // asked the User to take control. The record names each wait, so the page
  // can say why a Chat waits without reading it again.
  waits: Record<string, RunWait>;
  // The takeover request whose answer is on its way to the Space.
  takeover: string | null;
  busy: boolean;
  error: unknown | null;
  // The Bot details panel: the Bot on screen, the Computer it works on, the
  // Computers it may move to, the rules that hold it, the memory it keeps, and
  // the Users, skills, and MCP servers the panel names.
  pageBot: Bot | null;
  pageComputer: Computer | null;
  computers: Computer[];
  rules: Rule[];
  memories: MemoryList;
  pageUsers: User[];
  pageSkills: Skill[];
  pageMcps: McpServer[];
  // The Settings surface: every vendor the catalog knows, the cache state, and
  // the Vault entries the signed-in User holds.
  vendors: CatalogVendor[];
  catalog: CatalogStatus | null;
  vault: VaultEntry[];
  // The People section: every User who signed in, and the one invitation that
  // still admits a User. A Member reads the Users and no invitation.
  users: User[];
  invitation: Invitation | null;
  // The Account section: the clients signed in as this User.
  sessions: Session[];
  // A management read or write is in flight.
  managing: boolean;
  // What the last failed management command said.
  manageError: unknown | null;
}

// The state a page starts from. Each page builds its own, so the containers one
// page writes never belong to another.
function emptyState(): State {
  return {
    account: null,
    providers: [],
    models: [],
    bots: [],
    chats: [],
    previews: {},
    activeChat: null,
    messages: [],
    files: {},
    approvals: [],
    credentials: [],
    activeBot: null,
    activeComputer: null,
    submitting: false,
    stopping: false,
    queue: null,
    runs: {},
    unread: {},
    drafts: {},
    draftEdits: {},
    pending: {},
    requests: {},
    deciding: null,
    answering: null,
    waits: {},
    takeover: null,
    busy: false,
    error: null,
    pageBot: null,
    pageComputer: null,
    computers: [],
    rules: [],
    memories: emptyMemories(),
    pageUsers: [],
    pageSkills: [],
    pageMcps: [],
    vendors: [],
    catalog: null,
    vault: [],
    users: [],
    invitation: null,
    sessions: [],
    managing: false,
    manageError: null,
  };
}

// What a ChatView renders. Most of it is the page's own state, which moves on
// to the next Chat as soon as the reader switches; a Chat that leaves keeps the
// values it showed, so its view — and the apps' frames inside it — is frozen
// rather than remounted while they answer the host's teardown request.
interface FrozenChat {
  bot: Bot | null;
  computer: Computer | null;
  messages: Message[];
  files: Record<string, FileSummary>;
  approvals: Approval[];
  credentials: VaultRequest[];
  submitting: boolean;
  stopping: boolean;
  status: ChatStatus;
  queue: RunProgress | null;
  busy: boolean;
  canStop: boolean;
  activity: RunActivity | null;
  stopped: RunActivity | null;
  deciding: string | null;
  answering: string | null;
  expired: Record<string, boolean>;
  waiting: RunWait | null;
  waitingRun: string | null;
  takeoverPending: boolean;
  error: string | null;
}

// One ChatView the page renders. The entry keeps its identity for as long as its
// view is mounted: a Chat that leaves is the same entry, so <For> freezes its
// view instead of remounting it.
interface ChatPane {
  id: string;
}

// How long a waiting Approval's offer stands on this page. The record holds no
// time, so the page keeps the moment it first saw a card; past the period the
// Space allows an unattended request by default, the page closes the offer and
// offers no answer for it.
const APPROVAL_EXPIRY_MS = 30 * 60 * 1_000;
// How often the page looks at the cards it holds, so one that ran out of time
// closes without anything else happening.
const EXPIRY_TICK_MS = 30 * 1_000;

// How often the page asks what became of a started browser sign-in, and how
// long it keeps asking: the Space forgets a sign-in after five minutes.
const SIGN_IN_POLL_MS = 1_000;
const SIGN_IN_WINDOW_MS = 5 * 60 * 1_000;
// Starting a sign-in discovers the provider's OAuth metadata, which may take
// longer than an ordinary command may wait.
const SIGN_IN_START_TIMEOUT_MS = 60_000;
// A browse reads every configured index and a preview fetches one index entry's
// archive; the Space gives each fetch a 30 second wait of its own, so the
// command's wait covers more than an ordinary command's.
const BROWSE_TIMEOUT_MS = 90_000;
const INDEX_PACKAGE_TIMEOUT_MS = 120_000;

// The SKILL.md document the Skills view's Add form describes: the two required
// frontmatter fields, then the instructions as the body.
function skillDocument(name: string, description: string, body: string): string {
  const instructions = body.trim();
  const suffix = instructions === "" ? "" : `\n${instructions}\n`;
  return `---\nname: ${JSON.stringify(name)}\ndescription: ${JSON.stringify(description)}\n---\n${suffix}`;
}

// Whether an event changed what a library view lists, or who may use it.
function isLibraryEvent(kind: string): boolean {
  return (
    kind.startsWith("neha.mcp.") ||
    kind.startsWith("neha.skill.") ||
    kind.startsWith("neha.plugin.") ||
    kind.startsWith("neha.bot.")
  );
}

// How many live Messages and Cards a page keeps for reads still on their way,
// and how many Chats it may keep them for. The newest events are the only ones
// a read in flight can miss; older ones would only grow a map no answer
// retires.
const LIVE_MESSAGE_LIMIT = 100;
const LIVE_CARD_LIMIT = 100;
const LIVE_CHAT_LIMIT = 16;

// How long a Chat the reader left may keep its view — and the apps' frames
// inside it — alive while its cards answer the host's teardown request. A
// document that never answers must not hold the view forever.
const CHAT_HANDOFF_MS = 600;

// What the newest page still keeps for a read on its way. A test hook: the test
// that proves a settled read retires what it merged reads this, because the
// view shows the same row whether or not the copy is still held.
export const liveRetained = { messages: 0, chats: 0 };

// Whether two record values are the same JSON. A Message is plain data from the
// Space, so comparing its shape is how a refresh tells an unchanged row from a
// changed one.
function sameJson(left: unknown, right: unknown): boolean {
  if (left === right) return true;
  if (typeof left !== "object" || typeof right !== "object") return false;
  if (left === null || right === null) return false;
  if (Array.isArray(left) !== Array.isArray(right)) return false;
  if (Array.isArray(left) && Array.isArray(right)) {
    return (
      left.length === right.length && left.every((value, index) => sameJson(value, right[index]))
    );
  }
  const leftRecord = left as Record<string, unknown>;
  const rightRecord = right as Record<string, unknown>;
  const keys = Object.keys(leftRecord);
  if (keys.length !== Object.keys(rightRecord).length) return false;
  return keys.every(
    (key) => Object.hasOwn(rightRecord, key) && sameJson(leftRecord[key], rightRecord[key]),
  );
}

// Keeps the row identity of every Message a read did not change. Solid's <For>
// keys rows by object identity, so a refresh that rebuilt equal Messages would
// remount each row — and an open app's frame would lose its state. Only a row
// whose content changed gets a new object.
function preserveMessages(previous: Message[], next: Message[]): Message[] {
  if (previous.length === 0) return next;
  const known = new Map(previous.map((message) => [message.id, message]));
  return next.map((message) => {
    const old = known.get(message.id);
    return old && sameJson(old, message) ? old : message;
  });
}

export default function App() {
  const [state, setState] = createStore<State>(emptyState());
  // Writes the fields the caller names, or lets the caller write the store.
  function update(patch: Partial<State> | ((draft: State) => void)) {
    setState((draft) => {
      if (typeof patch === "function") patch(draft);
      else Object.assign(draft, patch);
    });
  }
  // Writes the composer's draft for one Chat. The page keeps one per Chat, so a
  // Chat the User leaves and returns to shows the text they left in it. An edit
  // is the User's own: the count it moves is what a send that sent nothing reads
  // to know the text moved on.
  function setDraft(chatId: string, text: string, edited = false) {
    setState((draft) => {
      draft.drafts[chatId] = text;
      if (edited) draft.draftEdits[chatId] = (draft.draftEdits[chatId] ?? 0) + 1;
    });
  }
  function setPreview(chatId: string, next: Preview) {
    setState((draft) => {
      const current = draft.previews[chatId];
      if (current === next) return;
      if (current && next && "text" in current && "text" in next) {
        // A Card-only Message has no text to show, so the preview keeps its
        // card flag: the roster names the app instead of drawing a blank line.
        const card = next.card === true;
        if (
          current.text === next.text &&
          current.file === next.file &&
          (current.card === true) === card &&
          current.at === next.at
        )
          return;
        draft.previews[chatId] = { text: next.text, file: next.file, card, at: next.at };
        return;
      }
      if (current && next && "error" in current && "error" in next) return;
      draft.previews[chatId] = next;
    });
  }
  const [ready, setReady] = createSignal(false);
  const [offline, setOffline] = createSignal(false);
  const [authMode, setAuthMode] = createSignal<AuthMode>("login");
  const [authSecret, setAuthSecret] = createSignal("");
  const [isMobile, setIsMobile] = createSignal(false);
  // Whether the viewport is wide enough for the Chat's Computer panel, the
  // third column beside the roster and the conversation. Below it the panel is
  // absent and the conversation keeps the whole main area.
  const [isWide, setIsWide] = createSignal(false);
  // What the main area shows beside the roster: the Chats, a Bot's details, or
  // one of the two libraries the Plugins row reaches.
  const [view, setView] = createSignal<ShellView>("chats");
  // Whether the Settings dialog is open over the client.
  const [settingsOpen, setSettingsOpen] = createSignal(false);
  // Whether the search surface is open over the client.
  const [searchOpen, setSearchOpen] = createSignal(false);
  // The control that opened the search surface, which takes the focus back
  // when the surface closes. A chosen result moves the User somewhere else, so
  // it clears the wish first.
  let searchReturnFocus: HTMLElement | null = null;
  // How many times the New Bot shortcut asked the roster for its form. The
  // roster owns the form's state, so the shortcut only counts requests.
  const [newBotRequest, setNewBotRequest] = createSignal(0);
  // The section the dialog shows, or null until the User chooses one. The
  // choice is remembered for the life of the page.
  const [settingsSection, setSettingsSection] = createSignal<SettingsSection | null>(null);
  // The Bot whose details panel is open, so a read that lands late can tell.
  const [pageBotId, setPageBotId] = createSignal<string | null>(null);
  // Which opening of a Bot page the User is on. A write that lands after they
  // opened another Bot belongs to the page they left, so every answer checks
  // this before it writes: the User may have moved on while it was on its way.
  // It counts openings rather than naming a Bot, so opening the same Bot again
  // drops what the first opening asked for. Nothing renders from it, so it is a
  // plain count rather than a signal.
  let pageGen = 0;
  // The newest memory read a Bot page asked for, and the newest answer it has
  // shown. Reads overlap — the page-opening read beside an event's read, or a
  // write's read beside either — and the record answers them in any order, so a
  // read a later one replaced is dropped: it speaks about an older record.
  let memoryReads = 0;
  let memoryShown = 0;
  // A memory change may be newer than the answer the page holds. A read that
  // starts after the change clears this; a read already on its way sees it set
  // again and asks once more.
  let memoryStale = false;
  // A memory read is on its way, so a change waits for it and lets it read once
  // more when it lands rather than racing it with a second read.
  let memoryReading = false;
  // The Card the User asked to see, an approval or a credential request, so its
  // Chat scrolls to it and gives it focus.
  const [focus, setFocus] = createSignal<string | null>(null);
  // The moment each waiting Approval first reached this page, and the clock the
  // page reads, so a card that outlives the period closes itself. The record
  // holds no time, so the page keeps the moment it saw the card; the Space never
  // hears about it.
  const approvalSeen = new Map<string, number>();
  const [expiryClock, setExpiryClock] = createSignal(Date.now());
  const expiryTimer = window.setInterval(() => setExpiryClock(Date.now()), EXPIRY_TICK_MS);
  onCleanup(() => window.clearInterval(expiryTimer));

  // The Bot's screen, open beside the Messages of the Chat on screen.
  const [screenOpen, setScreenOpen] = createSignal(false);
  // The User accepted a takeover request: the panel claims the screen once its
  // picture is live, and the page forgets the request once it holds it.
  const [takeoverClaim, setTakeoverClaim] = createSignal(false);
  // A screen belongs to one Bot on one Computer: another Chat, or the same Chat
  // moved to another Computer, closes the panel rather than showing a desktop
  // the Bot no longer works on.
  createEffect(
    () => `${state.activeChat?.id ?? ""}/${state.activeComputer?.id ?? ""}`,
    () => {
      setScreenOpen(false);
      setTakeoverClaim(false);
    },
  );
  // The Message a notification named, in the Chat it opened.
  const [focusMessage, setFocusMessage] = createSignal<string | null>(null);
  // What the Integrations and Skills views list. Each list is read when its
  // view is first opened, and again when the record says it changed.
  const [integrations, setIntegrations] = createSignal<McpServer[]>([]);
  const [packages, setPackages] = createSignal<InstalledPackage[]>([]);
  // The package page the Admin opened from the list, or null when the list is
  // on screen.
  const [packageDetail, setPackageDetail] = createSignal<PackageView | null>(null);
  // Which opening of the package page the reader is on. Every detail answer
  // carries the opening that asked for it, so one that lands after the reader
  // closed the page, left the view, or lost the role is dropped instead of
  // reopening what they left.
  let packageDetailToken = 0;
  // The package list the open page's answer was read beside. A page read is
  // newer than the list that was on screen when it was asked for, so its state
  // stands until the list reads itself again.
  let packageDetailList: InstalledPackage[] | null = null;
  // What the Integrations page shows: the list of installed packages, or the
  // Admin's Browse tab of the packages the Space's indexes offer. The default
  // stays the installed list, which every account reads.
  const [integrationsTab, setIntegrationsTab] = createSignal<"installed" | "browse">("installed");
  // The packages the indexes offered, or null before the tab's first read.
  const [browseView, setBrowseView] = createSignal<PackageBrowseView | null>(null);
  // The Browse tab's own wait and refusal. They stay apart from the installed
  // list's `libraryError`, so a refresh on one tab never reads as the other's.
  const [browseLoading, setBrowseLoading] = createSignal(false);
  const [browseError, setBrowseError] = createSignal<string | null>(null);
  // One browse entry's page, read before the install: the entry the Admin chose
  // and the package the preview answered with. Null while Browse is on screen.
  const [browsePreview, setBrowsePreview] = createSignal<{
    entry: IndexEntryView;
    view: PackageView;
  } | null>(null);
  // Which opening of the browse preview the reader is on, read the way
  // `packageDetailToken` is: an answer that lands after they left Browse, left
  // the view, or lost the role is dropped instead of reopening what they left.
  let browsePreviewToken = 0;
  // The browse list was read once, so selecting the tab again shows what the
  // record kept current until a Refresh reads it again.
  let browseLoaded = false;
  const [skills, setSkills] = createSignal<Skill[]>([]);
  // One library command or read is in flight.
  const [libraryBusy, setLibraryBusy] = createSignal(false);
  // What the Space refused, in the User's words: the views show it as one line.
  const [libraryError, setLibraryError] = createSignal<string | null>(null);
  // The URL of a sign-in whose window the browser would not open, so the view
  // can offer it as a link while the page keeps polling.
  const [signInFallback, setSignInFallback] = createSignal<string | null>(null);
  const commands = new Commands();
  let runGeneration = 0;
  // How many library reads and commands are in flight, so one answer does not
  // reopen the controls another answer still holds.
  let libraryWork = 0;
  let libraryRefreshTimer: number | null = null;
  let libraryRefreshInFlight = false;
  let libraryRefreshAgain = false;
  // The lists this page has read once. A view opens its lists the first time,
  // and later opens show what the record's events kept current.
  let integrationsLoaded = false;
  let packagesLoaded = false;
  let skillsLoaded = false;
  // A read of a list is already on its way, so opening the view again adds no
  // second read.
  let integrationsLoading = false;
  let skillsLoading = false;
  // The browser sign-ins this page polls while the Space has not settled them,
  // with the URL each was opened at and the window it was opened in.
  interface SignInWatch {
    timer: number;
    url: string;
    popup: Window | null;
  }
  const signInWatches = new Map<string, SignInWatch>();
  const signInAsking = new Set<string>();
  let following = false;
  let refreshTimer: number | null = null;
  let refreshAgain = false;
  let calibrating = false;
  let calibrateAgain = false;
  let previewLoad = 0;
  let mediaQuery: MediaQueryList | null = null;
  let onMediaChange: ((event: MediaQueryListEvent) => void) | null = null;
  let wideQuery: MediaQueryList | null = null;
  let onWideChange: ((event: MediaQueryListEvent) => void) | null = null;
  let onPopState: (() => void) | null = null;
  let onKeydown: ((event: KeyboardEvent) => void) | null = null;
  let stopViewport: (() => void) | null = null;
  let stopTheme: (() => void) | null = null;

  // The Run this page follows: the newest one it submitted, or the one its Chat
  // was already running when it opened. It only moves forward, queued → running,
  // and back to running once an approval it waited for is granted.
  let followed: { run: string; step: RunStep } | null = null;
  // The Run the page expects to follow, from the last word it has about the
  // Chat: the Space's, or a live event's. It is set before a read is sent, so a
  // read that is still on its way can tell that the page moved on.
  let expectedRun: string | null = null;
  // How many times the Run the page expects to follow changed. A read that is
  // still on its way carries the version it was sent with, and an answer that
  // arrives after the page moved on is dropped.
  let followVersion = 0;
  // Runs the record already reported finished: a late command result or answer
  // must not revive them.
  const settledRuns = new Set<string>();
  // The credential requests this page watched being answered. A read the Space
  // sent before the answer describes the record as it was then, so an answer
  // that lists one again must not put it back.
  const answeredRequests = new Set<string>();
  // The Chat each Run this page heard about works in, from the events that name
  // both. A Run's end names no Chat, so the page remembers it here.
  const runChats = new Map<string, string>();
  // The Cards the record named as it added Messages, by Message id, with the
  // Chat each belongs to. A read of the Chat may answer with a record older
  // than an event already heard, so a Card the page was told about survives
  // that answer.
  const liveCards = new Map<string, { chat: string; card: Card }>();
  // The Messages the record added live, by Message id. A read sent before the
  // record wrote one may answer without it, so the page keeps the Message whole
  // rather than only annotating the rows a read happens to return. Only the
  // open Chat's Messages are kept: no read of another Chat is on its way, and a
  // Message the page can never show again must not hold memory.
  const liveMessages = new Map<string, Message>();
  // The Chats whose Runs the page learned from a snapshot rather than from an
  // event. When such a Run ends, the Space's word is read once more.
  const seeded = new Set<string>();
  // The events that landed while a calibration read was in flight, so they can
  // be replayed over the answer the read gives.
  let calibrateEvents: RecordEvent[] | null = null;
  // The followed Run's tool activity, while it has any.
  const [activity, setActivity] = createSignal<RunActivity | null>(null);
  // The stopped Run's quiet row, when the Chat on screen has one. It outlives
  // the follow: the end it shows is the only trace the stream keeps of the
  // work, and a new Run may take the live row beside it.
  const [stoppedActivity, setStoppedActivity] = createSignal<RunActivity | null>(null);
  // The newest plan the record named for each Run, by Run. A plan belongs to one
  // Run and a Chat's row shows how much of its plan is done, so the page keeps
  // it for every Run it hears about, not only the one it follows.
  const [plans, setPlans] = createSignal<Record<string, PlanEntry[]>>({});

  // The ChatViews the page renders: the Chat on screen, and the one it just left
  // while its apps answer the host's teardown request. Entries are kept by
  // identity, so a view that stays mounted is never remounted — a remount would
  // replace every app's frame and lose the document that must answer.
  const [panes, setPanes] = createSignal<ChatPane[]>([]);
  // What the Chat the reader left showed, while its apps close. The page never
  // reads its own state through this: it is only what the leaving view renders.
  const [leavingChat, setLeavingChat] = createSignal<{ id: string; frozen: FrozenChat } | null>(
    null,
  );
  // The bounded wait for a leaving view whose apps never answer.
  let handoffTimer: number | null = null;

  // The values the Chat on screen shows now, kept for its view once the reader
  // leaves. The fields are replaced by the page, never mutated, so the view sees
  // exactly what it showed a moment ago.
  function leavingValues(): FrozenChat {
    return {
      bot: state.activeBot,
      computer: state.activeComputer,
      messages: [...state.messages],
      // The same File index object: replacing its identity would tell every
      // Card's own effect that its File changed, and a Card would reset the
      // state it is closing.
      files: state.files,
      approvals: [...state.approvals],
      credentials: [...state.credentials],
      submitting: state.submitting,
      stopping: state.stopping,
      status: chatStatus(),
      queue: state.queue,
      busy: busyChat(),
      canStop: canStop(),
      activity: shownActivity(),
      stopped: stoppedActivity(),
      deciding: state.deciding,
      answering: state.answering,
      expired: expiredApprovals(),
      waiting: waitingOf(),
      waitingRun: waitingRunOf(),
      takeoverPending: state.takeover !== null,
      error: errorText(),
    };
  }

  // Whether a Chat carries an app whose document must answer the host's teardown
  // request before the Chat's view may leave.
  function hasApp(messages: Message[]): boolean {
    return messages.some((message) => message.card?.kind === "app");
  }

  // Stops the bounded wait and forgets the view that was leaving.
  function endHandoff() {
    if (handoffTimer !== null) {
      window.clearTimeout(handoffTimer);
      handoffTimer = null;
    }
    setLeavingChat(null);
  }

  // The view of a Chat that left has nothing more to wait for: its apps all
  // answered, or the bounded wait ended. Only now may the view — and its frames
  // — leave.
  function dropChatPane(id: string) {
    endHandoff();
    setPanes((current) => current.filter((pane) => pane.id !== id));
  }

  // The page rendered for a leaving Chat stops waiting once its last app closed.
  // It runs from the view's effect phase, so it reads the current leaving view
  // rather than tracking it.
  function finishChatRetire(id: string) {
    const leaving = untrack(leavingChat);
    if (leaving === null || leaving.id !== id) return;
    dropChatPane(id);
  }

  // Starts the bounded wait: a document that never answers the host's teardown
  // request must not hold the view forever.
  function armHandoff(id: string) {
    if (handoffTimer !== null) window.clearTimeout(handoffTimer);
    handoffTimer = window.setTimeout(() => {
      handoffTimer = null;
      setLeavingChat(null);
      setPanes((current) => current.filter((pane) => pane.id !== id));
    }, CHAT_HANDOFF_MS);
  }

  // The reader moved to another Chat, or back to the list. The view of the Chat
  // they left stays mounted — hidden — while its apps answer the host's teardown
  // request: a frame removed before its document answers is gone for good. A
  // Chat with no app card has nothing to keep, so the switch is immediate.
  function handOffChat(next: string | null) {
    const known = panes();
    const current = state.activeChat;
    if (current !== null && current.id === next) {
      // Re-opening the Chat already on screen changes no view.
      if (!known.some((pane) => pane.id === next)) setPanes([...known, { id: next }]);
      return;
    }
    const frozen = current !== null && hasApp(state.messages) ? leavingValues() : null;
    const target = next === null ? undefined : known.find((pane) => pane.id === next);
    const left = current === null ? undefined : known.find((pane) => pane.id === current.id);
    const stale = leavingChat();
    const nextPanes: ChatPane[] = [];
    for (const pane of known) {
      if (pane === target) {
        // The reader came back to a Chat that had not finished leaving: it takes
        // the screen again, in the place it already held.
        nextPanes.push(pane);
        continue;
      }
      if (pane === left) {
        if (frozen !== null) nextPanes.push(pane);
        continue;
      }
      // Only the Chat the reader just left keeps a view: one already leaving is
      // dropped, so the page never stacks transitions.
      if (stale !== null && pane.id === stale.id) continue;
      nextPanes.push(pane);
    }
    if (next !== null && !nextPanes.some((pane) => pane.id === next)) {
      nextPanes.push({ id: next });
    }
    setPanes(nextPanes);
    if (frozen !== null && left !== undefined) {
      setLeavingChat({ id: left.id, frozen });
      armHandoff(left.id);
    } else {
      endHandoff();
    }
  }

  function noteRun(run: string, chat: string) {
    if (!runChats.has(run)) runChats.set(run, chat);
  }

  // Counts what the live maps still keep, for the test hook below.
  function noteLiveRetention() {
    liveRetained.messages = liveMessages.size;
    liveRetained.chats = new Set([...liveMessages.values()].map((message) => message.chat)).size;
  }

  // Keeps the live maps within a bound: a read that never answers must not grow
  // them forever. The oldest event goes first, and an old Chat's Messages go
  // with it, because only the newest events can still be missing from a read
  // that is on its way.
  function trimLive() {
    while (liveMessages.size > LIVE_MESSAGE_LIMIT) {
      const oldest = liveMessages.keys().next().value as string | undefined;
      if (oldest === undefined) break;
      liveMessages.delete(oldest);
      liveCards.delete(oldest);
    }
    while (liveCards.size > LIVE_CARD_LIMIT) {
      const oldest = liveCards.keys().next().value as string | undefined;
      if (oldest === undefined) break;
      liveCards.delete(oldest);
    }
    const chats = new Set([...liveMessages.values()].map((message) => message.chat));
    if (chats.size > LIVE_CHAT_LIMIT) {
      const [oldestChat] = chats;
      for (const [id, message] of liveMessages) {
        if (message.chat === oldestChat) liveMessages.delete(id);
      }
      for (const [id, entry] of liveCards) {
        if (entry.chat === oldestChat) liveCards.delete(id);
      }
    }
    noteLiveRetention();
  }

  // Keeps one Message a read may still be missing.
  function keepLiveMessage(message: Message) {
    liveMessages.set(message.id, message);
    trimLive();
  }

  // Keeps one Card a read may still be missing for a Message it already has.
  function keepLiveCard(id: string, chat: string, card: Card) {
    liveCards.set(id, { chat, card });
    trimLive();
  }

  // The reader left a Chat, so no read of it is on its way: what the page kept
  // live for it retires with it.
  function forgetLiveChat(chat: string) {
    for (const [id, message] of liveMessages) {
      if (message.chat === chat) liveMessages.delete(id);
    }
    for (const [id, entry] of liveCards) {
      if (entry.chat === chat) liveCards.delete(id);
    }
    noteLiveRetention();
  }

  // Takes the Messages a read answered with, attaches the Cards the record
  // named, and appends the live Messages the answer predates. A stale read
  // therefore hides neither a Card nor a Message the page was already told
  // about: both arrive through the same live merge. A Message the answer now
  // carries needs no live copy, so that copy retires with this read.
  function withCards(chat: string, messages: Message[]): Message[] {
    const rows = new Map(messages.map((message) => [message.id, message]));
    const live = [...liveMessages.values()].filter(
      (message) => message.chat === chat && !rows.has(message.id),
    );
    const shown = live.length === 0 ? messages : [...messages, ...live];
    for (const id of rows.keys()) {
      liveMessages.delete(id);
      // A read that already names the Card no longer needs the event's copy.
      if (rows.get(id)?.card) liveCards.delete(id);
    }
    noteLiveRetention();
    if (liveCards.size === 0) return shown;
    return shown.map((message) => {
      if (message.card) return message;
      const kept = liveCards.get(message.id);
      return kept ? { ...message, card: kept.card } : message;
    });
  }

  // Writes the File index a read answered with, touching only the Files whose
  // content changed. A whole new record would tell the reader of one File that
  // every File moved, and a Card that shows one File would load it again — its
  // frame would be replaced and its app state lost — though nothing changed.
  function mergeFiles(files: FileSummary[]) {
    const next = indexFiles(files);
    setState((draft) => {
      for (const id of Object.keys(draft.files)) {
        if (!(id in next)) delete draft.files[id];
      }
      for (const [id, file] of Object.entries(next)) {
        const known = draft.files[id];
        if (known && sameJson(known, file)) continue;
        draft.files[id] = file;
      }
    });
  }

  // The Run moved to a new step, so the card counts the newest one.
  function noteStep(run: string, step: number) {
    setActivity((current) => {
      if (!current || current.run !== run) return current;
      return { ...current, step: Math.max(current.step, step) };
    });
  }

  // The plan the page knows for one Run, when it knows one.
  function planOf(run: string): PlanEntry[] {
    return plans()[run] ?? [];
  }

  // The Run replaced its plan. The record writes the whole list, so the newest
  // word replaces what the page held; an empty list is a plan the Bot cleared.
  function notePlan(run: string, entries: PlanEntry[]) {
    planWords[run] = (planWords[run] ?? 0) + 1;
    setPlans((current) => (current[run] === entries ? current : { ...current, [run]: entries }));
    // The card shows the plan of the Run the page follows.
    setActivity((current) =>
      current && current.run === run ? { ...current, plan: entries } : current,
    );
  }

  // How many plan words the record gave one Run, and the newest read the page
  // sent about it. A read's answer adopts its plan only when no newer word and
  // no newer read landed while it was on its way, so a list the record already
  // replaced never comes back.
  const planWords: Record<string, number> = {};
  const planReads: Record<string, number> = {};

  // Marks the start of one read about a Run's plan.
  function beginPlanRead(run: string): PlanRead {
    const read = (planReads[run] ?? 0) + 1;
    planReads[run] = read;
    return { run, read, word: planWords[run] ?? 0 };
  }

  // Takes a read's plan unless a newer word or read has landed since the read
  // was sent.
  function applyPlanRead(entries: PlanEntry[], sent: PlanRead) {
    if (planReads[sent.run] !== sent.read) return;
    if ((planWords[sent.run] ?? 0) !== sent.word) return;
    setPlans((current) => ({ ...current, [sent.run]: entries }));
  }

  // A Run that ended takes its plan with it, so the map holds only Runs the page
  // can still show.
  function forgetPlan(run: string) {
    delete planWords[run];
    delete planReads[run];
    setPlans((current) => {
      if (!(run in current)) return current;
      const next = { ...current };
      delete next[run];
      return next;
    });
  }

  // The Run asked a tool to do something.
  function startAction(run: string, step: number, action: string, tool: string) {
    setActivity((current) => {
      if (!current || current.run !== run) return current;
      const known = current.actions.find((entry) => entry.action === action);
      if (known) return { ...current, step: Math.max(current.step, step) };
      return {
        ...current,
        step: Math.max(current.step, step),
        actions: [
          ...current.actions,
          { action, step, tool, status: "running", error: null, image: null },
        ],
      };
    });
  }

  // The tool's action ended, one way or another. An action the page only heard
  // the end of still belongs to the card.
  function finishAction(
    run: string,
    step: number,
    action: string,
    status: ToolAction["status"],
    error: string | null,
    image: string | null,
  ) {
    setActivity((current) => {
      if (!current || current.run !== run) return current;
      const known = current.actions.find((entry) => entry.action === action);
      const done = {
        ...(known ?? { action, step, tool: "", status: "running", error: null, image: null }),
        status,
        error: status === "failed" ? error : null,
        image: image ?? known?.image ?? null,
      };
      const actions = known
        ? current.actions.map((entry) => (entry.action === action ? done : entry))
        : [...current.actions, done];
      return { ...current, step: Math.max(current.step, step), actions };
    });
  }

  // The Run produced a File, so the card can show it beside the actions.
  function noteFile(run: string, id: string) {
    setActivity((current) => {
      if (!current || current.run !== run || current.files.includes(id)) return current;
      return { ...current, files: [...current.files, id] };
    });
  }

  // A Run the page heard about holds its Chat from now on.
  function holdRun(chat: string, run: string, step: RunStep) {
    setState((draft) => {
      const runs = draft.runs[chat] ?? { active: {}, last: null };
      draft.runs[chat] = runs;
      runs.active[run] = step;
    });
  }

  // The Space's word about a Run the page never saw an event for. It fills the
  // projection in and never moves a Run the record already placed: a snapshot
  // answer can be older than the events that landed since it was sent.
  function seedRun(chat: string, run: string, step: RunStep) {
    setState((draft) => {
      const runs = draft.runs[chat] ?? { active: {}, last: null };
      draft.runs[chat] = runs;
      if (runs.active[run] === undefined) runs.active[run] = step;
    });
  }

  // Remembers why a Run waits for the User's screen, or forgets the wait once
  // it is over. Every wait is recorded, so the page reads one rather than
  // guessing one from a Run's state.
  function setWait(run: string, waiting: RunWait | null) {
    setState((draft) => {
      if (waiting === null) delete draft.waits[run];
      else draft.waits[run] = waiting;
    });
  }

  // The Bot that owns the Chat a Run belongs to, when the page knows the Chat.
  function botOfChat(chat: string): string | null {
    if (state.activeChat?.id === chat && state.activeBot) return state.activeBot.id;
    return state.chats.find((known) => known.id === chat)?.bot ?? null;
  }

  // A Run that stood aside for a User's screen works again: the wait is over
  // and the Run holds its place in the Chat's projection while it works.
  function resumeScreenWait(run: string) {
    setWait(run, null);
    const owner = runChats.get(run) ?? state.activeChat?.id ?? null;
    if (owner === null) return;
    if (isFollowing(run)) {
      resumeRun(run);
      return;
    }
    holdRun(owner, run, "running");
  }

  // A Run the record shows working has no wait. A control release can land
  // between the Bot's yield check and the record of its wait, and the Space
  // resumes the Run without writing another wait event; the next word about
  // the Run settles what the page kept.
  function settleRacedWait(run: string) {
    if (state.waits[run] === undefined) return;
    setWait(run, null);
    const owner = runChats.get(run) ?? null;
    if (owner === null) return;
    if (followed?.run === run && followed.step === "waiting") {
      resumeRun(run);
      return;
    }
    holdRun(owner, run, "running");
  }

  // A Run the page heard about ended. The Chat keeps whatever else holds it:
  // a Run still waiting or working outranks one that ended.
  function endRun(chat: string | undefined, run: string, outcome: RunOutcome) {
    if (!chat) return;
    setWait(run, null);
    setState((draft) => {
      const runs = draft.runs[chat] ?? { active: {}, last: null };
      draft.runs[chat] = runs;
      delete runs.active[run];
      runs.last = outcome.failed ? "failed" : outcome.stopped ? "stopped" : "succeeded";
    });
    // A snapshot names one Run for a Chat. Now that it ended, the Space's word
    // is read once more before the page decides the Chat has nothing left. The
    // write above is staged, not committed, so the page reads the projection
    // with this Run already taken out of it.
    const held = Object.keys(state.runs[chat]?.active ?? {}).some((id) => id !== run);
    if (seeded.has(chat) && !held) {
      seeded.delete(chat);
      queueCalibrate();
    }
  }

  // The merged projection of the Runs the page heard about in one Chat, when it
  // has heard of any. A Run that waits for an approval outranks one that works,
  // and a Run that works outranks the latest one that ended.
  function projectRuns(chatId: string): ChatStatus | null {
    const runs = state.runs[chatId];
    if (!runs) return null;
    const active = Object.values(runs.active);
    if (active.includes("waiting")) return "waiting";
    if (active.length > 0) return "working";
    if (runs.last === "failed") return "failed";
    if (runs.last === "stopped" || runs.last === "succeeded") return "idle";
    return null;
  }

  // What a Chat is doing: the merged projection of its Runs, else the Space's
  // snapshot, else idle.
  function statusOf(chat: Chat): ChatStatus {
    return projectRuns(chat.id) ?? chat.status ?? "idle";
  }

  // Whether the Chat on screen still belongs to this piece of work.
  function isCurrentChat(chat: Chat, generation: number): boolean {
    return generation === runGeneration && state.activeChat?.id === chat.id;
  }

  // The newest User request in a Chat. A Bot reply names its Run too, so only a
  // User Message may start following a Run.
  function newestRequestRun(messages: Message[]): string | null {
    return (
      [...messages].reverse().find((message) => message.author.kind === "user" && message.run)
        ?.run ?? null
    );
  }

  // The Run a Chat's record points at when the Space names none. A Chat that
  // failed shows the Run that failed: the last reply in the record carries its
  // run, and a reply is the end of a Run — the one the User turned down, not
  // the newest request that happens to sit above it. A Chat whose record holds
  // no reply yet falls back to the request it shows no answer for, which is the
  // one a Chat that follows no Run failed on. A Chat whose every request was
  // answered has only the newest one to show.
  function historyRun(messages: Message[], failed: boolean): string | null {
    if (failed) {
      const ended = [...messages]
        .reverse()
        .find((message) => message.author.kind === "bot" && message.run);
      if (ended?.run) return ended.run;
    }
    const answered = new Set(
      messages
        .filter((message) => message.author.kind === "bot" && message.run)
        .map((message) => message.run),
    );
    const waiting = [...messages]
      .reverse()
      .find(
        (message) => message.author.kind === "user" && message.run && !answered.has(message.run),
      );
    return waiting?.run ?? newestRequestRun(messages);
  }

  function isFollowing(run: string): boolean {
    return followed?.run === run;
  }

  // Follows one Run and shows the furthest state the page knows for it.
  function followRun(run: string, step: RunStep, position?: number) {
    if (settledRuns.has(run)) return;
    expectRun(run);
    followed = { run, step };
    update((draft) => {
      draft.queue = step === "queued" ? { status: "queued", position } : null;
    });
    // The Chat works on this Run now, whatever else it holds.
    const chat = state.activeChat;
    if (chat) holdRun(chat.id, run, step);
    // A plan the page already heard about belongs to the card from its first
    // render, so reopening a Run on screen does not flash an empty plan.
    const plan = planOf(run);
    setActivity((current) =>
      current?.run === run ? current : { run, step: 0, actions: [], plan, files: [], error: null },
    );
  }

  // Moves the followed Run forward: queued, then running, then waiting. An
  // answer older than the record cannot move it back, and a better place for
  // the same wait still shows.
  function advanceRun(run: string, step: RunStep, position?: number) {
    if (settledRuns.has(run)) return;
    const current = followed;
    if (!current) {
      followRun(run, step, position);
      return;
    }
    if (current.run !== run || rank(current.step) > rank(step)) return;
    if (current.step === step) {
      // The same wait, a better place.
      if (step === "queued") update({ queue: { status: "queued", position } });
      return;
    }
    followRun(run, step, position);
  }

  // Lets a waiting Run work again once its approval was granted. Only a
  // decision does this; a late answer about the record cannot.
  function resumeRun(run: string) {
    if (settledRuns.has(run) || followed?.run !== run || followed.step !== "waiting") return;
    followRun(run, "running");
  }

  function clearFollowed() {
    followed = null;
    expectRun(null);
    setActivity(null);
    update({ queue: null });
  }

  // The Run the page expects to follow changed. Every change counts, so a read
  // that is still on its way can tell from its answer that the page moved on.
  function expectRun(run: string | null) {
    if (expectedRun === run) return;
    expectedRun = run;
    followVersion += 1;
  }

  // The Space names a Run other than the one the page follows: the page follows
  // the one it names. The old follow goes, and with it the card that showed its
  // work and the place the page held in the queue. The Run itself keeps its
  // place in the Chat's projection: it still works, and the Chat stays busy
  // until it ends or the Space says the Chat is idle. A Chat the Space names no
  // Run for keeps whatever it holds: the page reads its history, and its status
  // is the Space's word.
  function followNamed(run: string | null | undefined) {
    const named = run ?? null;
    if (!named || expectedRun === named) return;
    expectRun(named);
    followed = null;
    update({ queue: null });
    setActivity(null);
  }

  // The Space says a Chat holds no Run and is idle: the page lets go of the Runs
  // it still holds for it, so a Run that works while the page follows another
  // does not keep the Chat busy after the Space says the Chat is free.
  function releaseRuns(chat: string) {
    setState((draft) => {
      const runs = draft.runs[chat];
      if (runs) runs.active = {};
    });
  }

  // The record says this Run ended. Only the Run still followed may settle the
  // Chat: a late answer about an earlier Run must not drop a newer one.
  function finishFollowing(
    run: string,
    outcome: RunOutcome = { failed: false, stopped: false, error: null },
  ) {
    settledRuns.add(run);
    const wasFollowing = isFollowing(run);
    if (wasFollowing) {
      followed = null;
      // The Run the page expected is over, so it expects none.
      expectRun(null);
    }
    const chat = state.activeChat;
    endRun(chat?.id, run, outcome);
    forgetRunAttention(run);
    // The plan belongs to the Run and goes with it. A failed card keeps the copy
    // it already showed, so the page reads the map's last word before forgetting
    // the entry.
    const plan = planOf(run);
    forgetPlan(run);
    if (!wasFollowing) return;
    update({ queue: null });
    const current = activity();
    // A failed Run keeps one line in the stream, with its reason behind it; a
    // stopped Run keeps a quiet line that says so; a Run that answered leaves
    // its reply Message in place.
    if (outcome.failed) {
      setActivity(failActivity(current, run, outcome.error, plan));
    } else if (outcome.stopped) {
      setStoppedActivity(stopActivity(current, run, plan));
      setActivity(null);
    } else {
      setActivity(null);
    }
  }

  function isUnfinished(status: RunView["status"]): status is RunStep {
    return status === "queued" || status === "running" || status === "waiting";
  }

  // Applies one record answer about the followed Run. The caller always asks
  // about that Run, so a finished answer settles the Chat.
  function applyRunView(view: RunView, sent?: PlanRead) {
    if (view.status === "queued") advanceRun(view.id, "queued", view.position);
    else if (view.status === "running") advanceRun(view.id, "running");
    else if (view.status === "waiting") advanceRun(view.id, "waiting");
    else finishFollowing(view.id, outcomeOf(view.status, view.error));
    // A reopened Chat shows what the Run already did: its recorded steps and
    // actions, which the events of a Run the page never saw cannot tell. A Run
    // that answered leaves its reply in the stream instead.
    if (view.status !== "succeeded")
      restoreActivity(view, view.status === "failed" ? (view.error ?? null) : null, sent);
  }

  // Puts the recorded steps, actions, and plan of one Run into its activity card.
  function restoreActivity(view: RunView, error: string | null = null, sent?: PlanRead) {
    const steps = view.steps ?? [];
    const actions = (view.actions ?? []).map((action) => ({
      action: action.id,
      step: action.step,
      tool: action.tool,
      status: actionStatusOf(action.status),
      error: action.error ?? null,
      image: action.image ?? null,
    }));
    // An unfinished Run's plan also fills the Chat list badge, so its read
    // adopts the list unless a newer word or read landed in the meantime. A
    // finished Run's card reads this answer itself.
    if (sent && isUnfinished(view.status)) applyPlanRead(view.plan ?? [], sent);
    const plan = plans()[view.id] ?? view.plan ?? [];
    // A Run that failed before its first step has no steps and no actions to
    // restore, but it still has its plan and its reason to show. A stopped Run
    // shows its row even when it did nothing at all.
    const stopped = view.status === "cancelled";
    if (steps.length === 0 && actions.length === 0 && !error && plan.length === 0 && !stopped) {
      return;
    }
    const restore = (current: RunActivity | null): RunActivity => {
      const mine = current?.run === view.id ? current : null;
      // Each action keeps its own place in the card, so a newer word about one
      // replaces it there: the card names an action once.
      const merged = mine ? mine.actions.map((entry) => ({ ...entry })) : [];
      for (const action of actions) {
        const known = merged.find((entry) => entry.action === action.action);
        // A newer word about an action wins, but only a finished one: a Run the
        // Space compacted can name an action unknown, and an answer that reads
        // older than the record must not put a finished action back to work.
        if (!known) merged.push(action);
        else if (ended(action.status)) merged[merged.indexOf(known)] = action;
      }
      return {
        run: view.id,
        step: steps.reduce((highest, step) => Math.max(highest, step.index), mine?.step ?? 0),
        actions: merged,
        plan: plan.map((entry) => ({ ...entry })),
        files: mine ? mine.files : [],
        error: error ?? mine?.error ?? null,
        stopped,
      };
    };
    if (stopped) setStoppedActivity(restore(null));
    else setActivity(restore);
  }

  onSettled(() => {
    mediaQuery = window.matchMedia("(max-width: 900px)");
    setIsMobile(mediaQuery.matches);
    onMediaChange = (event) => {
      setIsMobile(event.matches);
      // A Chat chosen while the window was wide still needs its Back entry.
      if (event.matches && state.activeChat) remember(screen(), true);
    };
    mediaQuery.addEventListener("change", onMediaChange);
    // The Chat's Computer panel needs a third column's room. The page renders
    // it only above the breakpoint, so the conversation keeps its full width
    // below it.
    wideQuery = window.matchMedia(COMPUTER_PANEL_MEDIA);
    setIsWide(wideQuery.matches);
    onWideChange = (event) => setIsWide(event.matches);
    wideQuery.addEventListener("change", onWideChange);
    stopViewport = watchViewportHeight();
    // A device preference change reaches the open page while System is chosen.
    stopTheme = watchSystemTheme();

    onKeydown = (event: KeyboardEvent) => {
      const press = shortcutFor(event);
      if (press === null) return;
      if (!ready() || state.account === null) return;
      // A surface that already answered the press owns it.
      if (event.defaultPrevented) return;
      if (press.id === "escape") {
        if (closeShortcutLayer()) event.preventDefault();
        return;
      }
      // A dialog holds the keyboard: Escape closes it, and no other shortcut
      // reaches the client behind it.
      if (searchOpen() || settingsOpen()) return;
      event.preventDefault();
      runShortcut(press);
    };
    document.addEventListener("keydown", onKeydown);

    onPopState = () => {
      if (!isMobile()) return;
      // The entry the User landed on names the screen it showed, so a Back or a
      // Forward restores that screen: out of a detail, out of a surface, out of
      // a Chat, in that order.
      void showScreen(screenOf(history.state));
    };
    window.addEventListener("popstate", onPopState);

    const secret = location.hash.replace(/^#/, "");
    if (location.pathname === "/invite") {
      // The invitation page joins a new User, so it wins over the account this
      // browser already has: opening a link never hides it behind the
      // signed-in workspace.
      setAuthSecret(secret);
      setAuthMode(secret ? "join" : "missing-invite");
      setReady(true);

      return;
    }
    setAuthMode("login");

    void boot();
  });

  onCleanup(() => {
    if (refreshTimer !== null) {
      window.clearTimeout(refreshTimer);
      refreshTimer = null;
    }
    if (mediaQuery && onMediaChange) mediaQuery.removeEventListener("change", onMediaChange);
    if (wideQuery && onWideChange) wideQuery.removeEventListener("change", onWideChange);
    if (onPopState) window.removeEventListener("popstate", onPopState);
    if (onKeydown) document.removeEventListener("keydown", onKeydown);
    if (stopViewport) stopViewport();
    if (stopTheme) stopTheme();
    if (handoffTimer !== null) {
      window.clearTimeout(handoffTimer);
      handoffTimer = null;
    }
    if (libraryRefreshTimer !== null) {
      window.clearTimeout(libraryRefreshTimer);
      libraryRefreshTimer = null;
    }
    for (const watch of signInWatches.values()) window.clearInterval(watch.timer);
    signInWatches.clear();
    signInAsking.clear();
    setSignInFallback(null);
    void commands.close();
  });

  async function startFollowing() {
    if (following) return;
    following = true;
    try {
      await commands.subscribe(
        {
          // A page that asked to continue reads the events it missed: the gap
          // is bounded, and the page was gone for it. A page that asked for no
          // cursor has nothing to catch up on, so it takes the Space's word
          // instead of reading the whole record.
          onSnapshot: (events, cursor, resumed) => {
            saveCursor(cursor);
            if (resumed) {
              for (const event of events ?? []) {
                saveCursor(event.seq);
                handleRecordEvent(event);
              }
            }
            queueCalibrate();
          },
          onEvent: (event) => {
            saveCursor(event.seq);
            handleRecordEvent(event);
          },
          onCursor: saveCursor,
          onError: (reason) => update({ error: reason }),
        },
        { cursor: readCursor() },
      );
    } catch (reason) {
      following = false;
      update({ error: reason });
    }
  }

  // Reads the Space's word again after a snapshot: what every Chat is doing,
  // and every approval and credential request that still waits. This calibrates
  // the whole attention list, not only the Chat on screen, because the events a
  // page missed can leave an answer waiting in any Chat.
  async function calibrate() {
    // The events that land while these reads run are replayed over the answer,
    // in order: the answer describes the record as it was when the reads were
    // sent, and the events since are the newer word about it.
    const during: RecordEvent[] = [];
    calibrateEvents = during;
    try {
      let chats: Chat[];
      try {
        chats = await commands.command<Chat[]>("chat_list");
      } catch {
        // A read that failed leaves the replayed events as the answer.
        return;
      }
      update({ chats: [...chats].sort((left, right) => left.id.localeCompare(right.id)) });
      let approvals: Approval[];
      try {
        // One read names every approval that waits for this User, in every
        // Chat, so a late answer cannot bring an answered one back.
        approvals = await commands.command<Approval[]>("approval_list", {});
      } catch {
        // Without the Space's word the page keeps what its events tell it.
        approvals = [];
        if (state.activeChat) await refreshActive(state.activeChat, runGeneration);
        return;
      }
      // The Space's word about each Chat becomes part of the page's own
      // projection of Runs, so a Run the page never saw an event for still
      // counts: its Chat waits while it waits, and its end lands on the Chat it
      // belongs to. A Run the page already heard end is not put back to work:
      // an answer about the record as it was does not unmake the User's news.
      for (const chat of chats) {
        const run = chat.active_run;
        if (!run || settledRuns.has(run)) continue;
        noteRun(run, chat.id);
        // The Space's answer about a screen wait is the authority for a Chat
        // the page has not read: it names the Run and why it waits, and a Run
        // it no longer says waits keeps none.
        setWait(run, chat.waiting ?? null);
        if (chat.status !== "working" && chat.status !== "waiting") continue;
        seedRun(chat.id, run, chat.status === "waiting" ? "waiting" : "running");
        seeded.add(chat.id);
      }
      for (const approval of approvals) {
        if (settledRuns.has(approval.run)) continue;
        noteRun(approval.run, approval.chat);
        seedRun(approval.chat, approval.run, "waiting");
        seeded.add(approval.chat);
      }
      // The Vault read names the entries the Settings section lists and the
      // credential requests that still wait. A failed read leaves the page to
      // its events, as a failed approvals read does.
      const vault = await readVault();
      if (vault) {
        for (const request of vault.requests) {
          if (settledRuns.has(request.run)) continue;
          noteRun(request.run, request.chat);
          seedRun(request.chat, request.run, "waiting");
          seeded.add(request.chat);
        }
      }
      setState((draft) => {
        // The Space's answer is the authority: an approval it no longer lists
        // is answered, wherever the page last heard about it.
        for (const [id] of Object.entries(draft.pending)) {
          if (!approvals.some((known) => known.approval === id)) delete draft.pending[id];
        }
        for (const approval of approvals) draft.pending[approval.approval] = approval;
      });
      if (vault) {
        adoptVault(vault);
        // The Space's answer is the authority: a request it no longer lists is
        // answered. What landed while the reads ran is replayed over it, so an
        // ask the page already showed stays shown.
        setState((draft) => {
          const waiting = new Set(vault.requests.map((request) => request.request));
          for (const [id] of Object.entries(draft.requests)) {
            if (!waiting.has(id)) delete draft.requests[id];
          }
        });
      }
      // The Chat on screen takes the Space's word about itself over the copy it
      // holds: the header, the badge and the composer read the same projection,
      // and the page follows the Run the Space names for it — the one that
      // works, not the one that queued behind it. The write is staged while the
      // answer is read back, so the answer itself is what answers.
      const answered = state.activeChat
        ? { ...state.activeChat, ...chats.find((chat) => chat.id === state.activeChat?.id) }
        : null;
      if (answered) {
        // The Space's word is the authority: when it names a Run other than the
        // one the page follows, the page follows the one it names — the Run the
        // User let work while the page was away, not the one it last heard
        // about.
        followNamed(answered.active_run);
        // A Chat the Space says holds no Run and is idle keeps nothing: the page
        // lets go of the follow, the place it held in the queue and the Runs it
        // still holds, so the composer opens again — and a read that is still on
        // its way about a Run the Space no longer names is dropped when it
        // lands, because the version it was sent with is no longer the page's.
        if (answered.active_run === null && answered.status === "idle") {
          clearFollowed();
          releaseRuns(answered.id);
        }
        update({ activeChat: answered });
        await refreshActive(answered, runGeneration);
      }
    } finally {
      const landed = [...during];
      if (calibrateEvents === during) calibrateEvents = null;
      // What landed while the reads ran is replayed over the answer, so an
      // answer the User has already given stays given.
      for (const event of landed) handleRecordEvent(event);
    }
  }

  // Coalesces the calibrations a burst of snapshot frames asks for: the page
  // takes the Space's word now, and once more after the last frame has landed.
  function queueCalibrate() {
    if (calibrating) {
      calibrateAgain = true;
      return;
    }
    calibrating = true;
    void calibrate().finally(() => {
      calibrating = false;
      if (calibrateAgain) {
        calibrateAgain = false;
        queueCalibrate();
      }
    });
  }

  function handleRecordEvent(event: RecordEvent) {
    // A calibration read in flight answers about the record as it was when the
    // read was sent, so what lands now is replayed over that answer later.
    calibrateEvents?.push(event);
    const data = event.data ?? {};
    const chat = typeof data.chat === "string" ? data.chat : null;
    if (
      event.kind === "neha.bot.created" ||
      event.kind === "neha.chat.created" ||
      event.kind === "neha.computer.created" ||
      event.kind === "neha.provider.added"
    ) {
      void loadWorkspace();
      // A Computer another client paired or created is one the Settings
      // surface lists.
      if (event.kind === "neha.computer.created") void refreshComputers();
      return;
    }
    // A User joined or a role moved: the People section reads the Users again,
    // and the signed-in account takes its own role from the same answer.
    if (
      event.kind === "neha.user.joined" ||
      event.kind === "neha.user.updated" ||
      event.kind === "neha.user.transferred"
    ) {
      void refreshPeople();
      return;
    }
    // Another Admin made, rotated, or revoked the pending invitation: the
    // People section reads it again, so a stale link leaves the screen.
    if (event.kind === "neha.invitation.changed") {
      void refreshPeople();
      return;
    }
    // Another client changed who may use a Computer: the Settings list and an
    // open Bot's page both show its sharing.
    if (event.kind === "neha.computer.updated") {
      void refreshComputers();
      const opened = pageBotId();
      if (opened) void reloadPageBot(opened);
      return;
    }
    // A Bot's page reads its own Bot, its Computers, and its rules again, so a
    // change another client made shows without a reload.
    if (
      event.kind === "neha.bot.updated" ||
      event.kind === "neha.bot.moved" ||
      event.kind === "neha.bot.renamed" ||
      event.kind === "neha.bot.access.changed"
    ) {
      void refreshBots();
      const opened = pageBotId();
      if (opened) void reloadPageBot(opened);
      // A rename renames the Chat on screen too: its header names the Bot, so
      // it shows the new name without waiting for a read.
      const name = typeof data.name === "string" ? data.name : null;
      const bot = typeof data.bot === "string" ? data.bot : null;
      if (bot !== null && name !== null && state.activeBot?.id === bot) {
        update({ activeBot: { ...state.activeBot, name } });
      }
      return;
    }
    if (event.kind === "neha.rule.added" || event.kind === "neha.rule.removed") {
      void refreshRules();
      return;
    }
    if (event.kind === "neha.memory.added" || event.kind === "neha.memory.removed") {
      // A memory event names its Bot only when it adds an entry; a removal
      // belongs to the Bot whose page is open, so any open page reads again. A
      // page that is still opening reads once more after its first answer,
      // because that answer may predate the event.
      const changed = typeof data.bot === "string" ? data.bot : null;
      const opened = pageBotId();
      if (opened === null || changed === null || changed === opened) {
        memoryStale = true;
        if (opened !== null) void refreshMemories();
      }
      return;
    }
    if (event.kind === "neha.provider.models_updated") {
      void refreshProviders();
      return;
    }
    // An event that changed what a library holds or who may use it: the views
    // read the lists it touched again. Every other event leaves them alone.
    if (isLibraryEvent(event.kind)) queueLibraryRefresh();
    const run = typeof data.run === "string" ? data.run : null;
    if (event.kind === "neha.message.added" && chat) {
      const text = typeof data.text === "string" ? data.text : "";
      const carried = typeof data.file === "string" ? data.file : null;
      // A tool's Card arrives with the Message that carries it; keep it for the
      // read that follows, which may answer with the record as it was before.
      const card = readCard(data.card);
      const id = typeof data.message === "string" ? data.message : null;
      // Only the open Chat may keep a live copy: the page reads no other Chat,
      // so no read of it is on its way that could answer without this Message,
      // and a copy no read retires would hold memory forever. A Message or Card
      // the view already holds needs no copy either.
      const shown = chat === state.activeChat?.id;
      const known = shown ? state.messages.find((message) => message.id === id) : undefined;
      if (shown && card && id && !known?.card) keepLiveCard(id, chat, card);
      // The read that follows may predate the record's write of this Message,
      // so the live event keeps the whole Message, not only its Card.
      if (shown && id && !known) {
        keepLiveMessage({
          id,
          chat,
          author: event.author,
          acting: event.acting ?? null,
          text,
          at: event.at,
          seq: event.seq,
          run,
          file: carried,
          ...(card ? { card } : {}),
        });
      }
      // A Card-only Message has no text, so the preview names the app instead.
      // The event's own time keeps the row's clock current without a read.
      setPreview(chat, { text, file: carried !== null, card: card !== null, at: event.at });
      // A Bot reply names its Run, which is how the page learns which Chat a
      // Run belongs to: the events that end a Run name no Chat.
      if (run) noteRun(run, chat);
      // A reply that carries a File names the Run that made it, so the File
      // belongs to that Run's work: only a Bot reply does. A File the User
      // uploaded is theirs, and a File another Run of the same Bot made is
      // that Run's.
      if (event.author.kind === "bot" && carried && run && readsChat(chat) && isFollowing(run)) {
        noteFile(run, carried);
      }
      if (event.author.kind === "bot" && !readsChat(chat)) markUnread(chat);
    }
    if (event.kind === "neha.chat.compacted") {
      // A compaction moves the boundary Message the Chat marks, and only a read
      // of the record answers with the new mark; the summary the event carries
      // is the Model's, never the stream's. The open Chat reads its record
      // again, and a read that lands after the reader moved on is dropped.
      if (chat && state.activeChat?.id === chat) queueRefresh();
      return;
    }
    if (event.kind === "neha.run.queued") {
      if (run && chat) {
        noteRun(run, chat);
        holdRun(chat, run, "queued");
        // The command result may hold an older place than the record does.
        if (state.activeChat?.id === chat && isFollowing(run)) void refreshRunPlace(run);
      }
      return;
    }
    if (event.kind === "neha.run.started") {
      if (!run || !chat) return;
      noteRun(run, chat);
      setWait(run, null);
      holdRun(chat, run, "running");
      if (state.activeChat?.id !== chat) return;
      if (isFollowing(run)) {
        advanceRun(run, "running");
      } else if (followed) {
        // Another Run of this Bot left the queue; read the place we hold now.
        if (followed.step === "queued") void refreshRunPlace(followed.run);
      } else {
        // Another client started this Run; follow it from the record.
        followRun(run, "running");
      }
      return;
    }
    // A word about a Run's work means it is not waiting: a wait that raced a
    // released screen was settled by the Space without another event.
    if (
      run &&
      (event.kind === "neha.run.step" ||
        event.kind === "neha.run.planned" ||
        event.kind === "neha.action.started")
    ) {
      settleRacedWait(run);
    }
    if (event.kind === "neha.run.step" && run && isFollowing(run)) {
      noteStep(run, typeof data.step === "number" ? data.step : 0);
    }
    if (event.kind === "neha.run.planned") {
      // The event names no Chat: the page keys the plan by Run, and a Chat's row
      // reads it from the Run that Chat works on.
      if (!run) return;
      const entries = planEntriesOf(data);
      if (!entries) return;
      notePlan(run, entries);
      return;
    }
    if (event.kind === "neha.action.started" && run && isFollowing(run)) {
      startAction(run, stepOf(data), actionOf(data), toolOf(data));
    }
    if (event.kind === "neha.action.finished" && run && isFollowing(run)) {
      const error = typeof data.error === "string" ? data.error : null;
      const image = typeof data.image === "string" ? data.image : null;
      finishAction(run, stepOf(data), actionOf(data), actionStatusOf(data.status), error, image);
    }
    if (event.kind === "neha.run.finished") {
      // RunFinished carries no Chat, so the page looks up the Chat it remembered
      // for the Run. Only the followed Run may settle the Chat on screen.
      if (!run) return;
      const outcome = outcomeFrom(data);
      if (isFollowing(run)) {
        finishFollowing(run, outcome);
        queueRefresh();
        return;
      }
      settledRuns.add(run);
      settleChat(runChats.get(run), run, outcome);
      // The Run's plan belongs to it and does not outlive it.
      forgetPlan(run);
      // A Run of this Bot ahead of ours may have ended and left a better place.
      if (followed?.step === "queued") void refreshRunPlace(followed.run);
      else if (run === newestRequestRun(state.messages)) queueRefresh();
      return;
    }
    if (event.kind === "neha.approval.requested") {
      const approval = approvalRequested(event);
      if (!approval) return;
      noteRun(approval.run, approval.chat);
      holdRun(approval.chat, approval.run, "waiting");
      // Every approval that waits is its own entry, wherever it runs.
      rememberAttention(approval);
      if (approval.chat !== state.activeChat?.id) return;
      showApproval(approval);
      // The Run stops here until the User answers, and no longer holds a place.
      if (isFollowing(approval.run)) advanceRun(approval.run, "waiting");
      else if (!followed) followRun(approval.run, "waiting");
      else if (followed.step === "queued") void refreshRunPlace(followed.run);
    }
    if (event.kind === "neha.approval.decided") {
      const approval = typeof data.approval === "string" ? data.approval : null;
      if (approval && run) applyDecision(approval, run, data.allow === true);
      // A granted approval lets its Run work again, wherever it runs; a denied
      // one ends it. Either way the approval no longer waits for the User.
      if (run) {
        const owner = runChats.get(run);
        if (owner) {
          if (data.allow === true) holdRun(owner, run, "running");
          else endRun(owner, run, { failed: true, stopped: false, error: null });
        }
      }
      forgetAttention(approval);
      return;
    }
    // A wait ended and its Run works again: a User gave the screen back, or
    // answered the takeover request. The record names why, and the page does
    // not need the screen's own event to clear the Card.
    if (event.kind === "neha.run.resumed") {
      if (!run) return;
      resumeScreenWait(run);
      return;
    }
    // A Run stood aside for the User's screen, or its User answered the wait:
    // the page keeps the wait the record names and moves the Run's place with
    // it, so the Chat's mark and the takeover Card follow without a read.
    if (event.kind === "neha.run.waiting") {
      if (!run) return;
      // The wait names no Chat, so only a Run the page already places, or the
      // Run it follows, has a Chat to show the wait in.
      const owner = runChats.get(run) ?? (isFollowing(run) ? (state.activeChat?.id ?? null) : null);
      if (owner === null) return;
      noteRun(run, owner);
      const reason =
        data.reason === "control" ? "control" : data.reason === "takeover" ? "takeover" : null;
      if (reason === null) return;
      if (data.answer === "not_now") {
        // The User declined: the Run continues without them.
        resumeScreenWait(run);
        return;
      }
      const text = typeof data.text === "string" ? data.text : null;
      const request = typeof data.request === "string" ? data.request : null;
      const answer = data.answer === "take_control" ? "take_control" : null;
      // A wait for control that an accepted takeover became carries its
      // answer; a takeover request stays shown until its claim succeeds.
      const wait: RunWait =
        reason === "control"
          ? { reason: "control", text: null, answer, request }
          : { reason: "takeover", text, answer, request };
      setWait(run, wait);
      holdRun(owner, run, "waiting");
      if (state.activeChat?.id === owner) {
        const current = state.activeChat;
        if (current.active_run !== run) update({ activeChat: { ...current, active_run: run } });
        // A followed Run that stands aside moves to its wait; a page that
        // followed nothing starts following the Run that stopped.
        if (followed?.run === run) advanceRun(run, "waiting");
        else if (!followed) followRun(run, "waiting");
      }
      return;
    }

    // A screen changed hands. When its User is done, every Run of that Bot
    // that stood aside for the screen works again; a wait for an Approval
    // names no screen and keeps its Card.
    if (event.kind === "neha.computer.control") {
      const action = typeof data.action === "string" ? data.action : "";
      const bot = typeof data.bot === "string" ? data.bot : null;
      if (action === "released" || action === "expired" || action === "moved") {
        for (const [waitingRun, wait] of Object.entries(state.waits)) {
          if (wait.reason !== "control") continue;
          const owner = runChats.get(waitingRun) ?? null;
          if (owner === null || (bot !== null && botOfChat(owner) !== bot)) continue;
          resumeScreenWait(waitingRun);
        }
      }
      return;
    }

    if (event.kind === "neha.vault.requested") {
      const request = vaultRequested(event);
      if (!request) return;
      noteRun(request.run, request.chat);
      holdRun(request.chat, request.run, "waiting");
      // Every credential request that waits is its own entry, wherever it runs.
      rememberRequest(request);
      if (request.chat !== state.activeChat?.id) return;
      showCredential(request);
      // The Run stops here until the User answers, and no longer holds a place.
      if (isFollowing(request.run)) advanceRun(request.run, "waiting");
      else if (!followed) followRun(request.run, "waiting");
      else if (followed.step === "queued") void refreshRunPlace(followed.run);
      return;
    }
    if (event.kind === "neha.vault.saved") {
      const request = typeof data.request === "string" ? data.request : null;
      if (request === null) {
        // An entry saved from the CLI answers no Card; the Settings list reads
        // the entry it added.
        void refreshVault();
        return;
      }
      applyCredentialAnswer(request, "saved");
      void refreshVault();
      return;
    }
    if (event.kind === "neha.vault.declined") {
      const request = typeof data.request === "string" ? data.request : null;
      if (request === null) return;
      applyCredentialAnswer(request, "declined", typeof data.run === "string" ? data.run : null);
      return;
    }
    if (event.kind === "neha.vault.removed") {
      // A removal, from this page or another client, changes the entries the
      // Settings section lists.
      void refreshVault();
      return;
    }
    if (event.kind === "neha.vault.updated") {
      // A change to an entry, from this page or another client, reaches the
      // dialog the same way a removal does.
      void refreshVault();
      return;
    }
    if (event.kind === "neha.vault.used") {
      // A delivery is what the Settings row reports, so it refreshes the list
      // while the dialog is open; a closed dialog reads the list when it opens.
      if (settingsOpen()) void refreshVault();
      return;
    }
    if (chat && state.activeChat?.id === chat) {
      queueRefresh();
    }
  }

  // A Chat the User is reading. A management surface leaves the Chat open, but
  // the User is not reading it there, so its new activity is still new.
  const readsChat = (chat: string) =>
    !settingsOpen() && view() === "chats" && state.activeChat?.id === chat;

  // A Bot Message that arrived while another Chat was on screen is new activity
  // for that Chat. Opening it answers the mark.
  function markUnread(chat: string) {
    setState((draft) => {
      draft.unread[chat] = true;
    });
  }

  // An approval that waits for the User, so the attention list can name it.
  // Opening its Chat does not clear it: only the User's answer does.
  function rememberAttention(approval: Approval) {
    setState((draft) => {
      draft.pending[approval.approval] = approval;
    });
  }

  // An approval that was answered no longer needs attention.
  function forgetAttention(approval: string | null) {
    if (!approval) return;
    setState((draft) => {
      delete draft.pending[approval];
    });
  }

  // Every approval and credential request one Run waited for ends with it: a
  // request ends when its run does, so its Card takes no answer.
  function forgetRunAttention(run: string) {
    setState((draft) => {
      for (const [id, waiting] of Object.entries(draft.pending)) {
        if (waiting.run === run) delete draft.pending[id];
      }
      draft.approvals = draft.approvals.filter(
        (card) => card.run !== run || card.decided !== undefined,
      );
      draft.credentials = draft.credentials.filter(
        (card) => card.run !== run || isRequestAnswered(card),
      );
      for (const [id, request] of Object.entries(draft.requests)) {
        if (request.run === run) delete draft.requests[id];
      }
    });
  }

  // A Run the page heard about ended: its Chat keeps whatever else holds it,
  // and the approvals it waited for no longer need attention.
  function settleChat(chat: string | undefined, run: string, outcome: RunOutcome) {
    if (!chat) return;
    endRun(chat, run, outcome);
    forgetRunAttention(run);
    // A Chat on screen keeps a stopped Run's quiet row even when the page
    // follows the Run that replaced it: a redirect may answer before its
    // predecessor's end arrives, and the end is the only trace of the work.
    if (state.activeChat?.id !== chat) return;
    if (outcome.stopped) {
      setStoppedActivity(stopActivity(activity(), run, planOf(run)));
      return;
    }
    // A failure stays in the header and as one line in the stream, but only
    // once nothing else holds the Chat: a sibling Run that still works
    // outranks the one that ended.
    if (!followed && outcome.failed && projectRuns(chat) === "failed") {
      setActivity((current) => failActivity(current, run, outcome.error, planOf(run)));
    }
  }

  // Keeps one moment per card the page shows: a card that still waits keeps
  // the moment it first arrived, and one that left the page is forgotten. The
  // compute phase reads the cards within tracking; the effect phase keeps the
  // plain identifiers and the clock.
  createEffect(
    () => state.approvals.map((card) => card.approval),
    (ids) => {
      const shown = new Set(ids);
      for (const id of ids) if (!approvalSeen.has(id)) approvalSeen.set(id, Date.now());
      for (const id of [...approvalSeen.keys()]) if (!shown.has(id)) approvalSeen.delete(id);
    },
  );

  // The approvals whose offer ended without an answer. The page waited the
  // period and no answer came, so the stream shows the outcome in place of the
  // actions and takes none. The header still reads the record: the Space keeps
  // the Run waiting until it answers for the request itself.
  function expiredApprovals(): Record<string, boolean> {
    const now = expiryClock();
    const expired: Record<string, boolean> = {};
    for (const card of state.approvals) {
      if (!isWaitingApproval(card)) continue;
      const seen = approvalSeen.get(card.approval);
      if (seen !== undefined && now - seen >= APPROVAL_EXPIRY_MS) expired[card.approval] = true;
    }
    return expired;
  }

  // Puts a new approval card in the Chat, in the order the approvals arrived.
  function showApproval(approval: Approval) {
    setState((draft) => {
      if (draft.approvals.some((known) => known.approval === approval.approval)) return;
      draft.approvals.push(approval);
      draft.approvals.sort(byApproval);
    });
  }

  // Records the User's answer on its card.
  function answerApproval(approval: string, allow: boolean) {
    setState((draft) => {
      const known = draft.approvals.find((card) => card.approval === approval);
      if (known) known.decided = allow;
    });
  }

  // Applies a decision the page heard about. A granted approval lets the Run
  // work again; a denied one is over for this page, and the record finishes it.
  function applyDecision(approval: string, run: string, allowed: boolean) {
    answerApproval(approval, allowed);
    if (!isFollowing(run)) return;
    if (allowed) resumeRun(run);
    else clearFollowed();
  }

  // Answers one approval. The card waits for the Space and keeps the verdict.
  async function decideApproval(approval: Approval, allow: boolean, lasting: boolean) {
    if (state.deciding) return;
    const generation = runGeneration;
    update({ deciding: approval.approval, error: null });
    try {
      const decision = await commands.command<Decision>("approval_decide", {
        approval: approval.approval,
        allow,
        lasting,
      });
      if (generation !== runGeneration) return;
      applyDecision(decision.approval, decision.run, decision.status === "allowed");
    } catch (reason) {
      if (generation === runGeneration) update({ error: reason });
    } finally {
      if (generation === runGeneration) update({ deciding: null });
    }
  }

  // Stops the followed Run. The record ends the Run as cancelled and settles
  // the command that started it; a stop is never an approval answer, so it goes
  // through its own command.
  async function stopRun() {
    const run = followed?.run;
    if (!run || state.stopping) return;
    const step = followedStep();
    if (step !== "running" && step !== "waiting") return;
    const generation = runGeneration;
    update({ stopping: true, error: null });
    try {
      await commands.command<RunStopResult>("run_stop", { run });
      if (generation !== runGeneration || settledRuns.has(run)) return;
      // The event that carries the end may land after this answer; settling the
      // Run here keeps the row visible either way.
      finishFollowing(run, { failed: false, stopped: true, error: null });
      queueRefresh();
    } catch (reason) {
      if (generation === runGeneration) {
        update({ error: reason });
        queueRefresh();
      }
    } finally {
      if (generation === runGeneration) update({ stopping: false });
    }
  }

  // Reads the caller's Vault: the entries the Settings section lists and the
  // credential requests that still wait for the reader. A failed read answers
  // null, so the page keeps what its events told it.
  async function readVault(): Promise<VaultList | null> {
    try {
      return await commands.command<VaultList>("vault_list", {});
    } catch {
      return null;
    }
  }

  // Reads one Chat's credential request Cards, answered ones included, so a
  // verdict outlives the visit that gave it. A failed read answers null.
  async function readChatVault(chat: string): Promise<VaultList | null> {
    try {
      return await commands.command<VaultList>("vault_list", { chat });
    } catch {
      return null;
    }
  }

  // Takes the Space's word about the Vault: the entries, and the credential
  // requests that still wait. The read says nothing about a request this page
  // already watched being answered, so that one stays away; the Cards of the
  // Chat on screen are read on their own, with their answers.
  function adoptVault(list: VaultList) {
    const waiting = list.requests.filter(
      (request) => !isRequestAnswered(request) && !answeredRequests.has(request.request),
    );
    setState((draft) => {
      draft.vault = mergeEntries(list.entries, draft.vault);
      for (const request of waiting) draft.requests[request.request] = { ...request };
    });
  }

  // Takes the Cards of the Chat on screen: what the Space lists for it, answered
  // ones included, and the ones this page answered after the read was sent.
  function adoptChatCredentials(requests: VaultRequest[]) {
    setState((draft) => {
      draft.credentials = mergeCredentials(requests, draft.credentials);
    });
  }

  // Reads the Vault again after the record says an entry or a request changed.
  async function refreshVault() {
    const list = await readVault();
    if (list) adoptVault(list);
  }

  // A credential request that waits for the User, so the attention list can
  // name it. Opening its Chat does not clear it: only the User's answer does.
  function rememberRequest(request: VaultRequest) {
    setState((draft) => {
      draft.requests[request.request] = request;
    });
  }

  // Puts a new credential request card in the Chat, in the order the requests
  // arrived.
  function showCredential(request: VaultRequest) {
    setState((draft) => {
      if (draft.credentials.some((known) => known.request === request.request)) return;
      draft.credentials.push(request);
      draft.credentials.sort(byRequest);
    });
  }

  // Applies an answer this page sent or heard about: the Card keeps the verdict,
  // the request stops waiting, and the Run it held either works again or ends.
  function applyCredentialAnswer(
    request: string,
    answer: "saved" | "declined",
    run?: string | null,
  ) {
    const known = state.requests[request];
    answeredRequests.add(request);
    setState((draft) => {
      delete draft.requests[request];
      const card = draft.credentials.find((candidate) => candidate.request === request);
      if (!card) return;
      card.saved = answer === "saved";
      card.declined = answer === "declined";
    });
    const held = run ?? known?.run ?? null;
    if (!held) return;
    if (answer === "saved") {
      // The User answered, so the Run works again; the record writes the rest.
      if (isFollowing(held)) resumeRun(held);
      return;
    }
    // A declined request ends its Run, and the record writes the failure.
    const chat = runChats.get(held) ?? known?.chat;
    if (chat) endRun(chat, held, { failed: true, stopped: false, error: null });
    if (isFollowing(held)) clearFollowed();
  }

  // Answers one credential request with the value the User typed. The value
  // leaves with the command and is never kept on this page.
  async function saveCredential(request: VaultRequest, value: string) {
    if (state.answering) return;
    const generation = runGeneration;
    update({ answering: request.request, error: null });
    try {
      const answer = await commands.command<VaultSubmitResult>("vault_submit", {
        request: request.request,
        value,
      });
      if (generation !== runGeneration) return;
      applyCredentialAnswer(answer.request, "saved", answer.run);
      void refreshVault();
    } catch (reason) {
      if (generation === runGeneration) update({ error: reason });
    } finally {
      if (generation === runGeneration) update({ answering: null });
    }
  }

  // Declines one credential request, so its Run ends.
  async function declineCredential(request: VaultRequest) {
    if (state.answering) return;
    const generation = runGeneration;
    update({ answering: request.request, error: null });
    try {
      const answer = await commands.command<VaultDeclineResult>("vault_decline", {
        request: request.request,
      });
      if (generation !== runGeneration) return;
      applyCredentialAnswer(answer.request, "declined", answer.run);
    } catch (reason) {
      if (generation === runGeneration) update({ error: reason });
    } finally {
      if (generation === runGeneration) update({ answering: null });
    }
  }

  // Answers every card that still waits, one answer after another: the page
  // sends one decision at a time, and each card takes its own outcome.
  async function allowAllApprovals(cards: Approval[]) {
    for (const approval of cards) await decideApproval(approval, true, false);
  }

  // Applies the state a takeover answer leaves. The answer may have been
  // stale, so the page reads the wait the Space returns instead of applying
  // the button the User pressed.
  function applyTakeoverState(run: string, decision: TakeoverDecision) {
    const waiting = decision.waiting ?? null;
    if (waiting === null) {
      // The request is over and the Run works again.
      resumeScreenWait(run);
      return;
    }
    setWait(run, waiting);
    const owner = runChats.get(run) ?? state.activeChat?.id ?? null;
    if (owner !== null) holdRun(owner, run, "waiting");
  }

  // Answers one takeover request. The answer names the request it answers, so
  // a delayed press cannot answer a later Card. Take control also opens the
  // Bot's screen and claims it once its picture is live, so the User can start
  // on it; the Run resumes when the screen is given back.
  async function decideTakeover(run: string, takeControl: boolean) {
    if (state.takeover) return;
    const request = state.waits[run]?.request ?? null;
    if (!request) {
      // A record written before a request had an identity cannot be answered
      // from this page; reloading the Chat reads a request it can name.
      update({ error: new Error(t("chat.takeover.stale")) });
      return;
    }
    const generation = runGeneration;
    const chat = state.activeChat;
    update({ takeover: run, error: null });
    try {
      const decision = await commands.command<TakeoverDecision>("takeover_decide", {
        run,
        request,
        take_control: takeControl,
      });
      if (generation !== runGeneration) return;
      applyTakeoverState(run, decision);
      // Claim the screen only for the answer the User pressed on a request
      // that is still taking control.
      if (takeControl && decision.status === "taking_control") {
        if (chat && state.activeChat?.id === chat.id) {
          setTakeoverClaim(true);
          setScreenOpen(true);
        }
      }
    } catch (reason) {
      if (generation === runGeneration) update({ error: reason });
    } finally {
      if (generation === runGeneration) update({ takeover: null });
    }
  }

  // Reads the place of the Run this page follows, once, from the record.
  async function refreshRunPlace(run: string) {
    if (!isFollowing(run) || settledRuns.has(run)) return;
    const generation = runGeneration;
    const sent = beginPlanRead(run);
    try {
      const view = await commands.command<RunView>("run_show", { run }, 10_000);
      if (generation !== runGeneration || !isFollowing(run)) return;
      applyRunView(view, sent);
      if (view.status !== "queued" && view.status !== "running") queueRefresh();
    } catch {
      // A Run that is gone leaves the finish event to settle the Chat.
    }
  }

  // Coalesces the record reads a burst of events asks for.
  function queueRefresh() {
    if (refreshTimer !== null) {
      refreshAgain = true;
      return;
    }
    refreshTimer = window.setTimeout(() => {
      refreshTimer = null;
      const chat = state.activeChat;
      const refresh = chat ? refreshActive(chat, runGeneration) : Promise.resolve();
      void refresh.finally(() => {
        if (refreshAgain) {
          refreshAgain = false;
          queueRefresh();
        }
      });
    }, 50);
  }

  // Puts one view on screen. A library view reads what it lists the first time
  // it opens; later opens show what the record kept current.
  function showView(next: ShellView) {
    setView(next);
    if (next !== "integrations" && next !== "skills") return;
    // A refusal from an earlier visit does not belong to the list being opened.
    setLibraryError(null);
    if (next === "integrations") void loadIntegrations();
    else void loadSkills();
  }

  // Opens a view from the roster or a library's own Back. On a phone a surface
  // the shell selects is a step of its own, so the history gets an entry for
  // it: the system Back then leaves the library for the surface before it
  // rather than skipping it.
  function selectView(next: ShellView) {
    remember({
      chat: state.activeChat?.id ?? null,
      view: next,
      settings: false,
      search: false,
      section: null,
      bot: null,
    });
    showView(next);
  }

  function isAdmin(): boolean {
    return state.account?.is_admin === true;
  }

  function beginLibraryWork() {
    libraryWork += 1;
    setLibraryBusy(true);
  }

  function endLibraryWork() {
    libraryWork = Math.max(0, libraryWork - 1);
    if (libraryWork === 0) setLibraryBusy(false);
  }

  // The Space's MCP servers and, for the Admin, the packages it installed. A
  // non-Admin never asks for the packages: the Space refuses that read. The
  // view still groups the servers a package brought, under a neutral name.
  async function loadIntegrations(): Promise<void> {
    if (integrationsLoaded && (packagesLoaded || !isAdmin())) return;
    if (integrationsLoading) return;
    integrationsLoading = true;
    beginLibraryWork();
    setLibraryError(null);
    try {
      if (!integrationsLoaded) {
        const servers = await commands.command<McpServer[]>("mcp_list");
        setIntegrations(servers);
        integrationsLoaded = true;
      }
      if (isAdmin() && !packagesLoaded) {
        const installed = await commands.command<InstalledPackage[]>("plugin_list");
        setPackages(installed);
        packagesLoaded = true;
      }
    } catch (reason) {
      setLibraryError(messageFor(reason));
    } finally {
      integrationsLoading = false;
      endLibraryWork();
    }
  }

  // The skills the Space and the reader's Bots hold. The packages an Admin may
  // read come with them, so a skill a package brought can name it.
  async function loadSkills(): Promise<void> {
    if (skillsLoaded && (packagesLoaded || !isAdmin())) return;
    if (skillsLoading) return;
    skillsLoading = true;
    beginLibraryWork();
    setLibraryError(null);
    try {
      if (!skillsLoaded) {
        const listed = await commands.command<Skill[]>("skill_list", {});
        setSkills(listed);
        skillsLoaded = true;
      }
      if (isAdmin() && !packagesLoaded) {
        const installed = await commands.command<InstalledPackage[]>("plugin_list");
        setPackages(installed);
        packagesLoaded = true;
      }
    } catch (reason) {
      setLibraryError(messageFor(reason));
    } finally {
      skillsLoading = false;
      endLibraryWork();
    }
  }

  // Reads the packages the Space's indexes offer. The tab reads them once, when
  // the Admin first selects it, and a Refresh reads them again; the answer keeps
  // its own wait and refusal, so neither lands on the installed list's.
  async function loadBrowse(refresh: boolean): Promise<void> {
    if (!isAdmin()) return;
    if (!refresh && browseLoaded) return;
    if (browseLoading()) return;
    setBrowseLoading(true);
    setBrowseError(null);
    beginLibraryWork();
    try {
      const view = await commands.command<PackageBrowseView>(
        "plugin_browse",
        { refresh },
        BROWSE_TIMEOUT_MS,
      );
      // A read that lands after the reader lost the role speaks for an Admin
      // the reader is not any more; the browse lists are the Admin's.
      if (!isAdmin()) return;
      setBrowseView(view);
      browseLoaded = true;
    } catch (reason) {
      if (isAdmin()) setBrowseError(messageFor(reason));
    } finally {
      setBrowseLoading(false);
      endLibraryWork();
    }
  }

  // Selects one tab of the Integrations page. Browse reads its view the first
  // time it opens; the installed list reads when the view opens, as before.
  function selectIntegrationsTab(next: "installed" | "browse") {
    setIntegrationsTab(next);
    if (next === "browse") void loadBrowse(false);
  }

  // Reads the lists the views already hold: a list a User never opened is left
  // alone, so an event for it changes nothing until its view opens.
  async function refreshLibraries(): Promise<void> {
    if (!integrationsLoaded && !skillsLoaded) return;
    beginLibraryWork();
    try {
      const reads: Promise<void>[] = [];
      if (integrationsLoaded) {
        reads.push(
          commands.command<McpServer[]>("mcp_list").then((servers) => {
            setIntegrations(servers);
          }),
        );
        if (isAdmin()) {
          reads.push(
            commands.command<InstalledPackage[]>("plugin_list").then((installed) => {
              setPackages(installed);
              packagesLoaded = true;
            }),
          );
        }
      }
      if (skillsLoaded) {
        reads.push(
          commands.command<Skill[]>("skill_list", {}).then((listed) => {
            setSkills(listed);
          }),
        );
      }
      // Both views name Bots and toggle their servers and skills, so the Bots
      // are read with them. Each one is copied: a row keyed by its object must
      // see the server and skill lists the read replaced.
      reads.push(
        commands.command<Bot[]>("bot_list").then((listed) => {
          update({
            bots: listed
              .map((bot) => ({ ...bot }))
              .sort((left, right) => left.id.localeCompare(right.id)),
          });
        }),
      );
      await Promise.all(reads);
    } catch (reason) {
      setLibraryError(messageFor(reason));
    } finally {
      endLibraryWork();
    }
  }

  // Coalesces the reads a burst of library events and command answers asks
  // for, so an event about a command the page just ran is one read, not two.
  // A request that lands while a read runs asks for one more read: its change
  // arrived after the answer the read was sent with.
  function queueLibraryRefresh(): void {
    if (libraryRefreshInFlight) {
      libraryRefreshAgain = true;
      return;
    }
    if (libraryRefreshTimer !== null) window.clearTimeout(libraryRefreshTimer);
    libraryRefreshTimer = window.setTimeout(() => {
      libraryRefreshTimer = null;
      libraryRefreshInFlight = true;
      void refreshLibraries().finally(() => {
        libraryRefreshInFlight = false;
        if (libraryRefreshAgain) {
          libraryRefreshAgain = false;
          queueLibraryRefresh();
        }
      });
    }, 50);
  }

  // Runs one library command. The views wait while it is in flight, a refusal
  // shows above the list it would have changed, and an accepted change is read
  // back from the Space after the record's own event has landed.
  async function libraryCommand(run: () => Promise<unknown>): Promise<void> {
    if (libraryBusy()) return;
    beginLibraryWork();
    setLibraryError(null);
    let accepted = false;
    try {
      await run();
      accepted = true;
    } catch (reason) {
      setLibraryError(messageFor(reason));
    } finally {
      endLibraryWork();
    }
    if (accepted) queueLibraryRefresh();
  }

  // Connects an MCP server. The token lives only in this call and the frame it
  // sends: it never enters a signal, a log, or the page after the answer.
  function addIntegration(input: {
    name: string;
    url: string;
    scope: "space" | "user";
    token: string;
  }): Promise<void> {
    const args: Record<string, unknown> = { name: input.name, url: input.url, scope: input.scope };
    if (input.token !== "") args.credential = input.token;
    return libraryCommand(() => commands.command("mcp_add", args));
  }

  function connectIntegration(server: string, token: string): Promise<void> {
    return libraryCommand(() => commands.command("mcp_connect", { server, credential: token }));
  }

  function removeIntegration(server: string): Promise<void> {
    return libraryCommand(() => commands.command("mcp_remove", { server }));
  }

  function setBotIntegration(bot: string, server: string, enabled: boolean): Promise<void> {
    return libraryCommand(() =>
      commands.command(enabled ? "bot_mcp_enable" : "bot_mcp_disable", { bot, server }),
    );
  }

  async function setPackageEnabled(plugin: string, enabled: boolean): Promise<void> {
    await libraryCommand(() =>
      commands.command(enabled ? "plugin_enable" : "plugin_disable", { plugin }),
    );
    // A refusal keeps its line; a package page open on this package reads the
    // state its own command just changed.
    if (libraryError() !== null) return;
    if (packageDetail()?.plugin === plugin) await openPackageDetail(plugin);
  }

  // Whether a detail answer still speaks about the page the reader is on: the
  // opening that asked for it is the current one, and the view and the Admin
  // role that made it a page both still stand.
  function packagePageCurrent(token: number): boolean {
    return token === packageDetailToken && view() === "integrations" && isAdmin();
  }

  // Opens one installed package's own page. The page re-reads the package when
  // it opens, so its facts are the ones the record and the pinned bytes hold
  // now.
  async function openPackageDetail(plugin: string): Promise<void> {
    if (libraryBusy()) return;
    const token = ++packageDetailToken;
    const listed = packages();
    beginLibraryWork();
    setLibraryError(null);
    try {
      const detail = await commands.command<PackageView>("plugin_detail", { plugin });
      if (!packagePageCurrent(token)) return;
      packageDetailList = listed;
      setPackageDetail(detail);
    } catch (reason) {
      if (packagePageCurrent(token)) setLibraryError(messageFor(reason));
    } finally {
      endLibraryWork();
    }
  }

  // Leaving the page drops a detail read still on its way: its answer speaks
  // about a page the reader is gone from.
  function closePackageDetail() {
    packageDetailToken += 1;
    setPackageDetail(null);
    setLibraryError(null);
  }

  // The page is the Admin's and belongs to the Integrations view: losing the
  // role or leaving the view closes it, and a detail read still on its way is
  // dropped rather than reopening what the reader left.
  createEffect(
    () => view() === "integrations" && isAdmin(),
    (onPage) => {
      if (onPage) return;
      packageDetailToken += 1;
      setPackageDetail(null);
    },
  );

  // The library views follow the record's events by reading their lists again;
  // an open page follows the list the same way instead of asking for itself
  // again: a package the list no longer holds closes it, and a state another
  // client changed shows on it. The rest of the page stays as the read gave it.
  createEffect(
    () => {
      const page = packageDetail();
      if (page === null) return null;
      const listed = packages();
      return {
        page,
        listed: listed.find((known) => known.plugin === page.plugin) ?? null,
        fresh: listed === packageDetailList,
      };
    },
    (followed) => {
      if (followed === null) return;
      if (followed.listed === null) {
        closePackageDetail();
        return;
      }
      // The page's own read is newer than the list beside it; the page keeps
      // what that read gave until the list reads itself again.
      if (followed.fresh) return;
      if (followed.listed.enabled !== followed.page.enabled) {
        setPackageDetail({ ...followed.page, enabled: followed.listed.enabled });
      }
    },
  );

  // The configured base URL an entry names. A browse answer states its index by
  // position, while the Space's commands name the URL the operator configured.
  function browseBase(entry: IndexEntryView): string | null {
    return browseView()?.indexes[entry.index]?.url ?? null;
  }

  // Whether a preview answer still speaks about the page the reader is on: the
  // opening that asked for it is the current one, and the view, the tab, and
  // the Admin role that made it a page all still stand.
  function browsePreviewCurrent(token: number): boolean {
    return (
      token === browsePreviewToken &&
      view() === "integrations" &&
      integrationsTab() === "browse" &&
      isAdmin()
    );
  }

  // Opens one browse entry's page. The page re-reads the package from its index,
  // so the Admin reads what the install would bring and from which index before
  // deciding.
  async function openBrowsePreview(entry: IndexEntryView): Promise<void> {
    if (libraryBusy()) return;
    const base = browseBase(entry);
    // An entry the current answer no longer names an index for cannot be read:
    // the list is stale, and the next Refresh reconciles it.
    if (base === null) return;
    const token = ++browsePreviewToken;
    beginLibraryWork();
    setBrowseError(null);
    try {
      const page = await commands.command<PackageView>(
        "plugin_preview_index",
        { index: base, name: entry.name },
        INDEX_PACKAGE_TIMEOUT_MS,
      );
      if (!browsePreviewCurrent(token)) return;
      setBrowsePreview({ entry, view: page });
    } catch (reason) {
      // The refusal lands on the page that asked for the read; a read whose
      // opening the reader left is dropped with it.
      if (browsePreviewCurrent(token)) setBrowseError(messageFor(reason));
    } finally {
      endLibraryWork();
    }
  }

  // Leaving the preview drops a read still on its way: its answer speaks about
  // a page the reader is gone from.
  function closeBrowsePreview() {
    browsePreviewToken += 1;
    setBrowsePreview(null);
    setBrowseError(null);
  }

  // What the preview page says about a refused install. A package whose bytes
  // or source changed since the preview is the one refusal whose own words name
  // the Admin's next step, so the page keeps their meaning; every other code
  // keeps the client's copy.
  function installRefusal(reason: unknown): string {
    if (
      reason instanceof ProtocolError &&
      reason.code === "invalid_argument" &&
      reason.message.includes("changed since it was previewed")
    ) {
      return t("package.install.changed");
    }
    return messageFor(reason);
  }

  // Installs the package the preview page shows, pinning the content digest and
  // source that page stated, so the Space installs exactly what the Admin read.
  // A stated refusal stays on the page; an answer the client never heard is
  // reconciled against the lists, because the Space may have finished the
  // install after the client stopped waiting.
  async function installBrowsePreview(): Promise<void> {
    const preview = browsePreview();
    if (preview === null || libraryBusy()) return;
    const base = browseBase(preview.entry);
    if (base === null) return;
    // Whether the Space held this exact package before the command: an already
    // installed copy must never be read as this install's success. The source
    // is part of what the preview pinned, so identical bytes from another index
    // are another package.
    const digest = preview.view.digest;
    const source = preview.view.source;
    const wasInstalled = packages().some(
      (known) =>
        known.name === preview.entry.name && known.digest === digest && known.source === source,
    );
    const token = browsePreviewToken;
    beginLibraryWork();
    setBrowseError(null);
    let failure: unknown = null;
    try {
      await commands.command(
        "plugin_install_index",
        {
          index: base,
          name: preview.entry.name,
          expected_digest: digest,
          expected_source: source,
        },
        INDEX_PACKAGE_TIMEOUT_MS,
      );
    } catch (reason) {
      failure = reason;
    } finally {
      endLibraryWork();
    }
    if (failure === null) {
      // The package is the Space's now: the preview page has nothing left to
      // say, the installed list gains the package, and Browse marks it as held.
      browsePreviewToken += 1;
      setBrowsePreview(null);
      await Promise.all([refreshLibraries(), loadBrowse(true)]);
      return;
    }
    // A refusal the Space stated is the whole answer: the page shows it, and
    // the lists are not read back into an install the Space did not report. An
    // older copy under the same name and digest may match.
    const uncertain = failure instanceof ProtocolError && failure.certain === false;
    if (!uncertain) {
      if (browsePreviewCurrent(token)) setBrowseError(installRefusal(failure));
      return;
    }
    // The outcome is unknown: read what the Space holds, and count the package
    // as installed only when it was not the Space's before the command and is
    // now, with the digest and source the preview pinned.
    await Promise.all([refreshLibraries(), loadBrowse(true)]);
    const installed = packages().some(
      (known) =>
        known.name === preview.entry.name && known.digest === digest && known.source === source,
    );
    if (!wasInstalled && installed) {
      browsePreviewToken += 1;
      setBrowsePreview(null);
      return;
    }
    // The install may still run, or it failed before recording anything: the
    // page keeps the Admin's preview and states what the client could not learn.
    if (browsePreviewCurrent(token)) setBrowseError(messageFor(failure));
  }

  // The preview page is the Admin's and belongs to Browse: losing the role, or
  // leaving Browse or the Integrations view, closes it, and a preview read still
  // on its way is dropped rather than reopening what the reader left.
  createEffect(
    () => view() === "integrations" && isAdmin() && integrationsTab() === "browse",
    (onBrowse) => {
      if (onBrowse) return;
      browsePreviewToken += 1;
      setBrowsePreview(null);
    },
  );

  // Adds a skill to the library the Add form names. The Space reads one
  // SKILL.md document, so the form's fields become its frontmatter and body.
  function addSkill(input: {
    name: string;
    description: string;
    body: string;
    bot: string | null;
    scripts: { name: string; content: string }[];
  }): Promise<void> {
    const document = skillDocument(input.name, input.description, input.body);
    const args =
      input.bot === null
        ? { library: "space", document, scripts: input.scripts }
        : { library: "bot", bot: input.bot, document, scripts: input.scripts };
    return libraryCommand(() => commands.command("skill_add", args));
  }

  function removeSkill(skill: string): Promise<void> {
    return libraryCommand(() => commands.command("skill_remove", { skill }));
  }

  function setBotSkill(bot: string, skill: string, enabled: boolean): Promise<void> {
    return libraryCommand(() =>
      commands.command(enabled ? "bot_skill_enable" : "bot_skill_disable", { bot, skill }),
    );
  }

  // Opens the blank window a browser sign-in will use. The click that starts
  // the sign-in is the browser's permission to open a window; that permission
  // is gone by the time the command's answer arrives, so the window is opened
  // before the command is sent.
  function openSignInWindow(): Window | null {
    try {
      const opened = window.open("about:blank", "_blank");
      if (opened) {
        // The page this window reaches later has no way back into this one.
        try {
          opened.opener = null;
        } catch {
          // A window that already navigated keeps its opener; nothing here can.
        }
      }
      return opened ?? null;
    } catch {
      return null;
    }
  }

  function closeSignInWindow(popup: Window | null): void {
    try {
      if (popup && !popup.closed) popup.close();
    } catch {
      // A window the browser already closed needs no second close.
    }
  }

  // Sends the sign-in's window where the Space said it goes, or keeps the URL
  // for the view when the window is blocked or already closed.
  function deliverSignInUrl(url: string, popup: Window | null): void {
    if (popup && !popup.closed) {
      try {
        popup.location.href = url;
        return;
      } catch {
        // A window this page cannot steer is one the view has to offer.
      }
    }
    setSignInFallback(url);
  }

  // Starts a browser sign-in, opens the URL the Space answers with, and polls
  // until the Space says what became of it. The answer's URL is the Space's own
  // bind address, which sets the Space's cookie and redirects to the provider:
  // the browser opens it as it is.
  function startSignIn(input: {
    name: string;
    url: string;
    scope: "space" | "user";
  }): Promise<void> {
    if (libraryBusy()) return Promise.resolve();
    // Opened before the answer, while the click still counts as permission.
    const popup = openSignInWindow();
    setSignInFallback(null);
    // An existing server keeps the name and address the Space connected; the
    // sign-in attaches a credential to it. A new server enters the record when
    // the sign-in finishes. Either way the scope is the one the form named,
    // and the Space refuses a scope this caller may not use.
    const existing = integrations().find(
      (server) => server.name === input.name && server.url === input.url,
    );
    const args = existing
      ? { server: existing.server, scope: input.scope }
      : { name: input.name, url: input.url, scope: input.scope };
    beginLibraryWork();
    setLibraryError(null);
    return (async () => {
      try {
        const started = await commands.command<{ sign_in: string; url: string }>(
          "mcp_sign_in_start",
          args,
          SIGN_IN_START_TIMEOUT_MS,
        );
        deliverSignInUrl(started.url, popup);
        watchSignIn(started.sign_in, started.url, popup);
      } catch (reason) {
        closeSignInWindow(popup);
        setLibraryError(messageFor(reason));
      } finally {
        endLibraryWork();
      }
    })();
  }

  // Polls one sign-in while the Space holds it pending. The Space forgets a
  // sign-in after five minutes, so the page stops asking then.
  function watchSignIn(signIn: string, url: string, popup: Window | null): void {
    stopSignIn(signIn);
    const deadline = Date.now() + SIGN_IN_WINDOW_MS;
    const timer = window.setInterval(() => {
      // A window the reader closed before the Space settled the sign-in leaves
      // the URL reachable from the list, and polling goes on.
      if (popup?.closed && signInFallback() !== url) setSignInFallback(url);
      if (signInAsking.has(signIn)) return;
      signInAsking.add(signIn);
      void (async () => {
        try {
          const status = await commands.command<McpSignInState>(
            "mcp_sign_in_status",
            { sign_in: signIn },
            10_000,
          );
          if (status.state === "pending") {
            if (Date.now() >= deadline) {
              settleSignIn(signIn, url);
              setLibraryError(t("error.generic"));
            }
            return;
          }
          settleSignIn(signIn, url);
          // The Space's reason is one of its own fixed sentences, never the
          // provider's text.
          if (status.state === "failed") setLibraryError(status.reason ?? t("error.generic"));
          queueLibraryRefresh();
        } catch (reason) {
          settleSignIn(signIn, url);
          setLibraryError(messageFor(reason));
        } finally {
          signInAsking.delete(signIn);
        }
      })();
    }, SIGN_IN_POLL_MS);
    signInWatches.set(signIn, { timer, url, popup });
  }

  // Stops polling one sign-in, and drops its fallback link when it is the one
  // on the page.
  function settleSignIn(signIn: string, url: string): void {
    stopSignIn(signIn);
    if (signInFallback() === url) setSignInFallback(null);
  }

  function stopSignIn(signIn: string) {
    const watch = signInWatches.get(signIn);
    if (!watch) return;
    window.clearInterval(watch.timer);
    signInWatches.delete(signIn);
  }

  async function boot() {
    setOffline(false);
    setReady(false);
    try {
      const account = await api.me();
      await enter(account);
    } catch (reason) {
      if (reason instanceof ApiError && reason.status === 401) {
        // The Space is there and this browser is signed out.
        setReady(true);
        return;
      }
      // The installed client keeps its shell and lets the User retry; an
      // unreachable Space is not the same as a signed-out browser.
      setOffline(true);
      setReady(true);
    }
  }

  async function enter(account: Account) {
    update({ account });
    setReady(true);
    void startFollowing();
    await loadWorkspace();
    if (isMobile()) await restoreScreen();
  }

  // A session is one account's, so every list the page read for it goes too:
  // the next sign-in may be another User, who may read other Bots, skills,
  // servers, or packages.
  function resetAccountReads(): void {
    integrationsLoaded = false;
    packagesLoaded = false;
    skillsLoaded = false;
    integrationsLoading = false;
    skillsLoading = false;
    libraryWork = 0;
    libraryRefreshInFlight = false;
    libraryRefreshAgain = false;
    if (libraryRefreshTimer !== null) {
      window.clearTimeout(libraryRefreshTimer);
      libraryRefreshTimer = null;
    }
    for (const watch of signInWatches.values()) {
      window.clearTimeout(watch.timer);
    }
    signInWatches.clear();
    setIntegrations([]);
    setPackages([]);
    setSkills([]);
    setLibraryError(null);
    setLibraryBusy(false);
    setSignInFallback(null);
    // The browse answer and the preview page are this account's reads as well:
    // the next User may browse other indexes, or no indexes at all.
    browseLoaded = false;
    browsePreviewToken += 1;
    setIntegrationsTab("installed");
    setBrowseView(null);
    setBrowseLoading(false);
    setBrowseError(null);
    setBrowsePreview(null);
  }

  // Leaves the signed-in workspace for the sign-in screen, dropping everything
  // the page read as this account. A session the Space refused lands the page
  // here too: a refused session cannot be resumed.
  function leaveSession(): void {
    if (state.account === null) return;
    // The surfaces unmount with the session; their Escape registrations must
    // not outlive them.
    forgetShortcutLayers();
    resetAccountReads();
    following = false;
    pageGen += 1;
    runGeneration += 1;
    followed = null;
    update(emptyState());
    setView("chats");
    setSettingsOpen(false);
    setSettingsSection(null);
    setPageBotId(null);
    setAuthMode("login");
    void commands.close();
  }

  // A live frame that says the session is gone leaves the workspace at once;
  // the connection stops reconnecting once it hears it.
  commands.onUnauthorized = () => leaveSession();

  // A command or subscription error that says the session is gone lands the
  // page on sign-in, whichever surface asked.
  createEffect(
    () => [state.manageError, state.error] as const,
    ([manageError, error]) => {
      if (refusedSession(manageError) || refusedSession(error)) leaveSession();
    },
  );

  // Puts the screen the phone's history entry names on the screen, which is how
  // a reload lands where the User was: on the Chat, the surface, and what was
  // open inside it rather than on the list behind them. The restore takes no
  // step of its own — the entry the browser kept is the one the User was on —
  // so the stack keeps its length and its Back returns to the screen before.
  async function restoreScreen() {
    const shown = screenOf(history.state);
    setPackageDetail(null);
    // An entry that names a Chat the Space no longer has keeps the rest of its
    // screen, so a Back never lands on a Chat that cannot open.
    if (shown.chat !== null && !state.chats.some((chat) => chat.id === shown.chat)) {
      history.replaceState({ ...shown, chat: null }, "");
    }
    await showScreen(shown);
  }

  async function loadWorkspace() {
    update({ busy: true });
    update({ error: null });
    try {
      const [providers, models, bots, chats, users] = await Promise.all([
        commands.command<Provider[]>("provider_list"),
        commands.command<Model[]>("model_list"),
        commands.command<Bot[]>("bot_list"),
        commands.command<Chat[]>("chat_list"),
        // The Space's Users name the owner of a Bot this User does not own, so
        // the roster reads them with the Bots it lists.
        commands.command<User[]>("user_list"),
      ]);
      update({
        providers,
        models,
        bots: [...bots].sort((left, right) => left.id.localeCompare(right.id)),
        chats: [...chats].sort((left, right) => left.id.localeCompare(right.id)),
        users,
      });
      await loadPreviews(chats);
      const query = new URLSearchParams(location.search);
      const requested = query.get("chat");
      const requestedApproval = query.get("approval");
      const requestedMessage = query.get("message");
      const requestedCredential = query.get("credential");
      if (requested || requestedApproval || requestedMessage || requestedCredential) {
        history.replaceState(history.state, "", `${location.pathname}${location.hash}`);
      }
      const active = state.activeChat
        ? chats.find((chat) => chat.id === state.activeChat?.id)
        : undefined;
      // A refresh reads the Chat that is open again, and a wide window opens the
      // newest Chat. What a phone reloads into is its history entry's screen,
      // which enter() restores once the workspace is read, and a link that names
      // a Chat is the screen the User asked for.
      const target =
        active ??
        (requested ? chats.find((chat) => chat.id === requested) : undefined) ??
        (!isMobile() ? chats[0] : undefined);
      // The Chat a link names is a step of its own the way choosing one is, so
      // the entry it landed on records it before it opens: the restore that
      // follows reads it there rather than closing the Chat the link opened.
      if (requested && target) {
        remember({
          chat: target.id,
          view: "chats",
          settings: false,
          search: false,
          section: null,
          bot: null,
        });
      }
      // A notification names the Card it is about: an Approval or a credential
      // request. Both are Cards in the stream, so the Chat's focus path takes
      // either identifier.
      if (target) {
        await selectChat(target, requestedApproval ?? requestedCredential, requestedMessage);
      }
    } catch (reason) {
      update({ error: reason });
    } finally {
      update({ busy: false });
    }
  }

  async function loadPreviews(chats: Chat[]) {
    const generation = ++previewLoad;
    if (chats.length === 0) {
      if (generation === previewLoad) update({ previews: {} });
      return;
    }
    const before = new Map(chats.map((chat) => [chat.id, state.previews[chat.id]]));
    const previews: Record<string, Preview> = {};
    for (const chat of chats) {
      try {
        const messages = await commands.command<Message[]>("chat_read", { chat: chat.id });
        const last = messages.at(-1);
        previews[chat.id] = last ? previewOf(last) : null;
      } catch {
        previews[chat.id] = { error: true };
      }
    }
    if (generation !== previewLoad) return;
    setState((draft) => {
      for (const chat of chats) {
        // A live event may have written a newer preview while this read ran.
        const next = previews[chat.id];
        if (next !== undefined && draft.previews[chat.id] === before.get(chat.id)) {
          draft.previews[chat.id] = next;
        }
      }
    });
  }

  // Opens the User's Chat with a Bot. The Chat is the caller's own: a Bot the
  // Space shares names the caller's Chat with `chat_open`, and the Bot's own
  // `chat` is the owner's, so it is never used to open someone else's Chat. A
  // Chat this page already holds opens by its identifier; otherwise the Space
  // creates the caller's Chat on first open and answers it, so the roster holds
  // it from then on.
  async function openBotChat(bot: Bot) {
    const known = state.chats.find((chat) => chat.bot === bot.id);
    setView("chats");
    if (known !== undefined) {
      // Choosing a Chat is a step of its own: the phone's history gets an entry,
      // so its system Back closes the Chat the way the page's own Back does.
      remember({
        chat: known.id,
        view: "chats",
        settings: false,
        search: false,
        section: null,
        bot: null,
      });
      await selectChat(known);
      return;
    }
    try {
      const opened = await commands.command<ChatOpenResult>("chat_open", { bot: bot.id });
      const chat = opened.chat;
      if (!state.chats.some((held) => held.id === chat.id)) {
        update({
          chats: [...state.chats, chat].sort((left, right) => left.id.localeCompare(right.id)),
        });
      }
      remember({
        chat: chat.id,
        view: "chats",
        settings: false,
        search: false,
        section: null,
        bot: null,
      });
      await selectChat(chat);
    } catch (reason) {
      // A Bot the Space no longer allows shows its refusal where the Chat would
      // have been; reading the Bot list again takes the row off the roster, so
      // a stale row cannot be pressed twice.
      update({ error: reason });
      void refreshBots();
    }
  }

  async function selectChat(chat: Chat, focus?: string | null, message?: string | null) {
    // The Chat on screen keeps its view (and its apps' frames) until they close.
    handOffChat(chat.id);
    const generation = ++runGeneration;
    followed = null;
    setActivity(null);
    setStoppedActivity(null);
    // The reader left the Chat that was open: no read of it is on its way, so
    // what the page kept live for it retires before the new Chat's read lands.
    if (state.activeChat) forgetLiveChat(state.activeChat.id);
    update({
      activeChat: chat,
      messages: [],
      files: {},
      approvals: [],
      credentials: [],
      activeBot: null,
      activeComputer: null,
      submitting: false,
      queue: null,
      deciding: null,
      answering: null,
      error: null,
    });
    setFocus(focus ?? null);
    setFocusMessage(message ?? null);
    // Opening a Chat answers its new activity.
    setState((draft) => {
      draft.unread[chat.id] = false;
    });
    try {
      const [messages, files, approvals, bot, vault] = await Promise.all([
        commands.command<Message[]>("chat_read", { chat: chat.id }),
        commands.command<FileSummary[]>("file_list", { chat: chat.id }),
        commands.command<Approval[]>("approval_list", { chat: chat.id }),
        commands.command<BotResult>("bot_show", { bot: chat.bot }),
        readChatVault(chat.id),
      ]);
      if (generation !== runGeneration) return;
      // The answer about the Bot names its Chat too, and it is the newest word
      // about what that Chat does: the page takes it over the list's copy, so
      // the header, the badge and the composer all read the same projection.
      const answered: Chat = bot.chat ? { ...chat, ...bot.chat } : chat;
      const shown = withCards(chat.id, messages);
      update({
        activeChat: answered,
        messages: shown,
        approvals: mergeApprovals(approvals, state.approvals),
        activeBot: bot.bot,
        activeComputer: bot.computer,
      });
      if (vault) adoptChatCredentials(vault.requests);
      // The Cards are mounted now. A focus a link or notification named was set
      // before this Chat's reads answered, so ask for it again while the Cards
      // are here: a Card that was not in the stream at the first ask still
      // takes the focus the notification promised.
      if (focus) {
        setFocus(null);
        setFocus(focus);
      }
      // The Space's word about why this Chat waits for its screen, when it
      // names a Run and a wait: the page renders the Card from the record and
      // answers it against that Run. A Chat that no longer waits forgets one.
      if (answered.active_run !== null) {
        noteRun(answered.active_run, answered.id);
        setWait(answered.active_run, answered.waiting ?? null);
      }
      mergeFiles(files);
      await restoreRun(answered, shown, generation);
    } catch (reason) {
      if (isCurrentChat(chat, generation)) update({ error: reason });
    }
  }

  async function restoreRun(chat: Chat, messages: Message[], generation: number) {
    // The Run the Chat works on, in the Space's words. The page never guesses
    // which Run is the newest: a Chat that waits follows the Run that waits,
    // even when a later Run already works.
    const named = chat.active_run;
    // A Chat the Space names no Run for keeps the state it was given: a failed
    // Chat stays failed. The Run the page reads there is history, and it only
    // fills that Chat's card. A Space that names no Run at all, an older one,
    // leaves the page to the newest request in the record.
    const run =
      named ??
      (named === null
        ? historyRun(messages, chat.status === "failed")
        : newestRequestRun(messages));
    if (!run || !isCurrentChat(chat, generation)) return;
    // Only a Run the Space named may write the Chat's state back.
    const holds = named !== null;
    // The page expects the Run it is about to read, so an answer about a Run
    // the Space no longer names is dropped: a Run the page only reads for its
    // history still fills its card, and a late answer about a Run the page
    // moved on from does not.
    expectRun(run);
    const sent = followVersion;
    const planRead = beginPlanRead(run);
    try {
      const view = await commands.command<RunView>("run_show", { run }, 10_000);
      if (!isCurrentChat(chat, generation)) return;
      // The page moved on to another Run while the answer was on its way.
      if (followVersion !== sent) return;
      if (expectedRun !== run) return;
      if (followed && followed.run !== run) return;
      if (holds) applyRunView(view, planRead);
      else restoreActivity(view, view.status === "failed" ? (view.error ?? null) : null, planRead);
      // A Run that answered is over: the Chat reads the record again for the
      // reply and the Files it produced.
      if (!isUnfinished(view.status)) await refreshActive(chat, generation);
    } catch {
      // A Run that is already gone leaves the recorded Messages in place.
    }
  }

  async function reconcileRun(chat: Chat, messages: Message[], generation: number) {
    if (!isCurrentChat(chat, generation)) return;
    // The followed Run owns the Chat. A Chat that follows none takes the Run
    // the Space names for it, and a Chat the Space names no Run for keeps the
    // state it was given, so the page discovers nothing new in it: an older
    // Run's answer only fills its card.
    const named = chat.active_run;
    const run = followed?.run ?? (named === null ? null : (named ?? newestRequestRun(messages)));
    if (!run || settledRuns.has(run)) return;
    // The page expects the Run it is about to read.
    expectRun(run);
    const sent = followVersion;
    const planRead = beginPlanRead(run);
    try {
      const view = await commands.command<RunView>("run_show", { run }, 10_000);
      if (!isCurrentChat(chat, generation)) return;
      // The page moved on to another Run while the answer was on its way.
      if (followVersion !== sent) return;
      if (expectedRun !== run) return;
      if (followed && followed.run !== run) return;
      applyRunView(view, planRead);
    } catch {
      // A late answer for a Chat the reader left must not touch the new one.
      if (!isCurrentChat(chat, generation)) return;
      if (isFollowing(run)) clearFollowed();
    }
  }

  async function refreshActive(chat: Chat, generation: number) {
    if (!isCurrentChat(chat, generation)) return;
    try {
      const [messages, files, approvals, vault] = await Promise.all([
        commands.command<Message[]>("chat_read", { chat: chat.id }),
        commands.command<FileSummary[]>("file_list", { chat: chat.id }),
        commands.command<Approval[]>("approval_list", { chat: chat.id }),
        readChatVault(chat.id),
      ]);
      if (!isCurrentChat(chat, generation)) return;
      if (vault) adoptChatCredentials(vault.requests);
      const shown = withCards(chat.id, messages);
      // A refresh that answers with the same record must not remount its rows:
      // the rows keep their identity, and an open app's frame keeps its state.
      update({
        messages: preserveMessages(state.messages, shown),
        approvals: mergeApprovals(approvals, state.approvals),
      });
      mergeFiles(files);
      const last = shown.at(-1);
      if (last) setPreview(chat.id, previewOf(last));
      await reconcileRun(chat, shown, generation);
    } catch (reason) {
      if (isCurrentChat(chat, generation)) update({ error: reason });
    }
  }

  // What a send left behind, so the composer knows whether to take its Message
  // back. A refusal, an upload that failed, and a reader who moved on before the
  // Message left are all definite: nothing was sent. A lost acknowledgement is
  // not, so the draft stays where the User left it.
  async function sendMessage(text: string, file: File | null): Promise<SendOutcome> {
    const chat = state.activeChat;
    const bot = state.activeBot;
    if (!chat || !bot || state.submitting) return "failed";
    if (!text && !file) return "failed";
    const generation = runGeneration;

    update({ submitting: true, error: null });
    let uploaded: FileSummary | null = null;
    if (file) {
      uploaded = await upload(chat, file, generation);
      // The reader moved on before the Message left: the File the Space took
      // belongs to no Message, and nothing was sent, so the composer of the Chat
      // the reader left takes its text back.
      if (!isCurrentChat(chat, generation)) return "failed";
      if (!uploaded) {
        update({ submitting: false });
        return "failed";
      }
      const saved = uploaded;
      setState((draft) => {
        draft.files[saved.id] = saved;
      });
    }

    const optimistic: Message = {
      id: `optimistic-${Date.now()}`,
      chat: chat.id,
      author: { kind: "user", id: state.account?.id ?? "" },
      acting: null,
      text,
      at: new Date().toISOString(),
      seq: "optimistic",
      run: null,
      file: uploaded?.id ?? null,
    };
    setState((draft) => {
      draft.messages.push(optimistic);
    });
    setPreview(chat.id, previewOf(optimistic));
    try {
      const result = await commands.command<SendResult>(
        "message_send",
        uploaded ? { chat: chat.id, text, file: uploaded.id } : { chat: chat.id, text },
      );
      // The Space accepted the Message into its Bot's queue. The Chat now works
      // on it, and a second Message redirects that Run in progress.
      if (!isCurrentChat(chat, generation)) return "sent";
      if (settledRuns.has(result.run)) {
        // The record already reported this Run finished before the answer came.
        queueRefresh();
      } else if (isFollowing(result.run)) {
        // An event already moved this Run; the result can only add its place.
        advanceRun(result.run, "queued", result.position);
      } else {
        followRun(result.run, "queued", result.position);
      }
      queueRefresh();
    } catch (reason) {
      // The Space refused the Message, so nothing was sent and the composer
      // takes its text back — in the Chat the reader is in, or the one they left
      // for, whose draft the page still holds. A lost acknowledgement is not a
      // refusal: the command may have reached the Space, so the draft stays where
      // the User left it, and the refresh is what tells them what happened.
      if (isCurrentChat(chat, generation)) {
        update({ error: reason });
        await refreshActive(chat, generation);
      }
      return lostAcknowledgement(reason) ? "unknown" : "failed";
    } finally {
      if (isCurrentChat(chat, generation)) update({ submitting: false });
    }

    return "sent";
  }

  // Whether a command's acknowledgement was lost rather than answered. The
  // transport states whether it knows the outcome: a command that never left the
  // client or that the Space refused is certain, while a command that was sent
  // and never answered may have been recorded all the same.
  function lostAcknowledgement(reason: unknown): boolean {
    return reason instanceof ProtocolError && !reason.certain;
  }

  // Uploads one File, or shows why that failed and resolves null.
  async function upload(chat: Chat, file: File, generation: number): Promise<FileSummary | null> {
    const tooLarge = () => ({
      key: "error.fileTooLarge",
      params: { name: file.name, limit: MAX_FILE_LABEL },
    });
    if (file.size > MAX_FILE_BYTES) {
      update({ error: tooLarge() });
      return null;
    }
    try {
      return await api.uploadFile(chat.id, file, file.name, mediaTypeFor(file));
    } catch (reason) {
      if (!isCurrentChat(chat, generation)) return null;
      update({
        error:
          reason instanceof ApiError && reason.status === 413 ? tooLarge() : uploadFailure(reason),
      });
      return null;
    }
  }

  async function connectProvider(input: {
    baseUrl: string;
    apiKey: string;
    model: string;
    contextLimit: number;
    maxOutput: number;
  }) {
    update({ busy: true, error: null });
    try {
      await commands.command<unknown>("provider_add", {
        protocol: "chat_completions",
        base_url: input.baseUrl,
        api_key: input.apiKey,
        models: [
          {
            name: input.model,
            context_limit: input.contextLimit,
            max_output: input.maxOutput,
            reads_images: false,
          },
        ],
        default_model: input.model,
      });
      const [providers, models] = await Promise.all([
        commands.command<Provider[]>("provider_list"),
        commands.command<Model[]>("model_list"),
      ]);
      update({ providers, models });
    } catch (reason) {
      update({ error: reason });
    } finally {
      update({ busy: false });
    }
  }

  // Creates a Bot, which answers with the Bot, its Computer, and the Chat the
  // Space opened between them, so the new Bot's Chat is the one that opens. The
  // create is the one step that cannot be taken twice: once the Space has
  // answered it the Bot is there, so everything after only reads, and a read
  // that fails is never a reason to make another one. It answers what the Space
  // said when it made no Bot, so the form that asked can say it in its own
  // words, and nothing when the Bot is there.
  async function createBot(name: string, computer?: string): Promise<string | null> {
    // A Space with no Provider has no Model for a Bot to work with, so the
    // client makes none.
    if (state.providers.length === 0) return t("bots.new.noProvider");
    update({ busy: true, error: null });
    let created: BotCreateResult;
    try {
      created = await commands.command<BotCreateResult>("bot_create", {
        name,
        ...(computer === undefined ? {} : { computer }),
      });
    } catch (reason) {
      // The Space never confirmed the Bot, so the form may ask again.
      update({ busy: false, error: reason });
      return messageFor(reason);
    }
    // The answer names the Chat by identity: the Space had not projected it
    // yet, so all the page holds of it is its name, and the Bot's own answer —
    // read when the Chat opens — and the events the create appended are what
    // project it.
    const opened = created.chat as Chat;
    // The Bot is there from here on, and the create's own answer carries it and
    // its Chat, so the page reads them from the answer rather than from the
    // lists: a list that cannot be read leaves the Bot on the screen.
    update({
      bots: [...state.bots, created.bot].sort((left, right) => left.id.localeCompare(right.id)),
      chats: [...state.chats, opened].sort((left, right) => left.id.localeCompare(right.id)),
      busy: false,
    });
    await loadPreviews([opened]);
    // The Chat the Space opened with the Bot is the one that opens, the way the
    // first run's own create leaves the User in it, from wherever the create was
    // asked for.
    setView("chats");
    // Opening that Chat is a step of its own the way choosing it is, so the
    // phone's history records the screen it lands on: a reload after a create
    // stays in the new Bot's Chat, and Back returns to the list it was made
    // from rather than to an entry that still names that list.
    remember({
      chat: opened.id,
      view: "chats",
      settings: false,
      search: false,
      section: null,
      bot: null,
    });
    await selectChat(opened);
    return null;
  }

  function backToList() {
    // Leaving to the list is a switch too: the Chat's apps close before its view
    // leaves, exactly as when another Chat takes the screen.
    handOffChat(null);
    runGeneration += 1;
    followed = null;
    setActivity(null);
    setStoppedActivity(null);
    if (state.activeChat) forgetLiveChat(state.activeChat.id);
    update({
      activeChat: null,
      messages: [],
      files: {},
      approvals: [],
      credentials: [],
      activeBot: null,
      activeComputer: null,
      submitting: false,
      queue: null,
      deciding: null,
      answering: null,
      error: null,
    });
  }

  // The screen the User is on, as one history entry.
  function screen(): Screen {
    return {
      chat: state.activeChat?.id ?? null,
      view: view(),
      settings: settingsOpen(),
      search: searchOpen(),
      section: settingsOpen() ? settingsSection() : null,
      bot: pageBotId(),
    };
  }

  // The screen one history entry names. An entry the client before this one
  // wrote names only its Chat, so it is read the same way: that Chat, on the
  // list of Chats. An entry this client did not write at all reads as the list
  // of Chats rather than as nothing.
  function screenOf(written: unknown): Screen {
    const entry = (written ?? {}) as Partial<Omit<Screen, "view">> & { nehaChat?: unknown };
    const named = typeof entry.chat === "string" ? entry.chat : entry.nehaChat;
    const view = (entry as { view?: unknown }).view;
    // A client before this dialog wrote its Settings as a surface of its own.
    // The same dialog is open over whatever the rest of the entry names.
    const settings = entry.settings === true || view === "settings";
    const search = entry.search === true;
    const bot = typeof entry.bot === "string" ? entry.bot : null;
    // The Bots view is a Bot's details panel, never a list of Bots: an entry
    // that names it without a Bot to show (another client's step, or a panel
    // whose Bot is gone) lands on the Chats the panel was opened from, so the
    // main area is never left empty.
    const surface =
      view === "bots" && bot === null
        ? "chats"
        : view === "bots" || view === "integrations" || view === "skills"
          ? view
          : "chats";
    return {
      chat: typeof named === "string" ? named : null,
      view: surface,
      settings,
      search,
      section: typeof entry.section === "string" ? (entry.section as SettingsSection) : null,
      bot,
    };
  }

  // Whether two entries name the same screen.
  function sameScreen(left: Screen, right: Screen): boolean {
    return (
      left.chat === right.chat &&
      left.view === right.view &&
      left.settings === right.settings &&
      left.search === right.search &&
      left.section === right.section &&
      left.bot === right.bot
    );
  }

  // Whether the phone's history holds the step the screen is on, so its system
  // Back can take the step the page's own Back would. A window narrowed after a
  // surface opened leaves no step for it, and the trail does the work instead.
  function onPhoneStep(): boolean {
    const entry = screenOf(history.state);
    return (entry.view === "bots" || entry.settings || entry.search) && sameScreen(entry, screen());
  }

  // Gives the phone's history one entry for the screen. A step the User takes
  // writes one; restoring a screen from an entry writes none, because the entry
  // the browser kept is already the one on the stack. Moving between Chats
  // replaces the entry rather than stacking one per Chat, because the Chats are
  // one surface. A screen the entry already names writes nothing either.
  function remember(next: Screen, force = false) {
    if (!force && !isMobile()) return;
    const entry = screenOf(history.state);
    if (sameScreen(entry, next)) return;
    // Moving between Chats replaces the entry rather than stacking one per Chat:
    // the Chats are one surface. A dialog or a details panel over the Chat is a
    // step of its own, so it pushes.
    const swapping =
      entry.view === "chats" &&
      entry.chat !== null &&
      next.view === "chats" &&
      !entry.settings &&
      !next.settings &&
      !entry.search &&
      !next.search &&
      entry.bot === null &&
      next.bot === null;
    if (swapping) history.replaceState(next, "");
    else history.pushState(next, "");
  }

  // Puts the screen a history entry names on the screen. It takes the steps the
  // User's own Back and Forward would, so a phone's system Back lands on the
  // screen it left rather than on an empty shell.
  async function showScreen(shown: Screen) {
    if (shown.bot === null) {
      if (pageBotId() !== null) {
        pageGen += 1;
        setPageBotId(null);
        update({
          pageBot: null,
          pageComputer: null,
          rules: [],
          memories: emptyMemories(),
          manageError: null,
        });
      }
    } else if (shown.bot !== pageBotId()) {
      const bot = state.bots.find((known) => known.id === shown.bot);
      if (bot) await selectPageBot(bot);
    }
    // A library view reads the list it shows, the way opening it from the
    // Plugins row does; every other surface is just the view it names.
    if (shown.view === "integrations" || shown.view === "skills") showView(shown.view);
    else setView(shown.view);
    // The Settings dialog reads what it connects from when an entry opens it,
    // the way opening the dialog does.
    setSettingsOpen(shown.settings);
    if (shown.settings) {
      setSettingsSection(shown.section);
      void loadSettings();
    }
    // The search surface is a step of the phone's history too: Back and
    // Forward land on it the way they land on a dialog.
    setSearchOpen(shown.search);
    // The Bot details panel reads the Computers a move would offer, the way
    // opening it does.
    if (shown.view === "bots") void refreshComputers();
    if (shown.chat === null) {
      if (state.activeChat !== null) backToList();
    } else if (state.activeChat?.id !== shown.chat) {
      const chat = state.chats.find((known) => known.id === shown.chat);
      if (chat) await selectChat(chat);
    }
  }

  function closeChat() {
    if (isMobile() && screenOf(history.state).chat !== null) {
      history.back();
      return;
    }
    backToList();
  }

  // Reads the Bot list again, so a rename or a move shows in the roster.
  async function refreshBots() {
    try {
      const bots = await commands.command<Bot[]>("bot_list");
      update({ bots: [...bots].sort((left, right) => left.id.localeCompare(right.id)) });
      const reading = state.activeChat;
      if (reading !== null && !bots.some((bot) => bot.id === reading.bot)) {
        // The Bot left this User's view, so its Chat goes with it: a User whose
        // access was taken away stops reading and sending at once, rather than
        // pressing a Chat whose every read the Space now refuses.
        setScreenOpen(false);
        backToList();
      }
      // Another client may have moved the Bot whose Chat is open: the Chat's
      // Computer follows the Bot, so its screen panel ends instead of showing
      // the desktop the Bot left. The panel closes on the Computer's id, so a
      // Computer this page has not read yet still ends the old watch.
      const open = state.activeChat?.bot ?? null;
      const moved = open === null ? null : (bots.find((bot) => bot.id === open) ?? null);
      if (moved !== null && moved.computer !== state.activeComputer?.id) {
        setScreenOpen(false);
        const computer = state.computers.find((known) => known.id === moved.computer) ?? null;
        if (computer !== null) update({ activeComputer: computer });
      }
    } catch {
      // A failed read keeps the list the page already shows.
    }
  }

  // Opens one Bot's page: the Bot, its Computer, the Computers it may move to,
  // its Models, and its rules.
  async function selectPageBot(bot: Bot) {
    pageGen += 1;
    setPageBotId(bot.id);
    update({
      pageBot: null,
      pageComputer: null,
      rules: [],
      memories: emptyMemories(),
      manageError: null,
      managing: true,
    });
    await reloadPageBot(bot.id);
  }

  // Applies one memory answer when it is newer than the one the page shows. A
  // read that lost the race answers about an older record, so its answer is
  // dropped and the newer one stays.
  function showMemories(read: number, memories: MemoryList) {
    if (read <= memoryShown) return;
    memoryShown = read;
    update({ memories });
  }

  // Everything one Bot's page shows, read together so the Bot, its Computer,
  // its rules, its Models, and its memory are one answer rather than reads that
  // can disagree with each other. The memory answer takes its place in the
  // order memory answers land in, so an event's read that leaves later can land
  // first without being overwritten.
  //
  // A User the Bot is shared with reads a read-only page: the teams that list
  // its rules, skills, MCP servers, and the Computers it may move to answer
  // their owner alone, so those reads are made only for the Bot's owner. The
  // memory read answers for every User the Bot allows, with their own entries.
  async function readBotPage(id: string) {
    const memoryRead = ++memoryReads;
    // The Bot's own answer names its owner, and that decides the reads below.
    const shown = await commands.command<BotResult>("bot_show", { bot: id });
    const owner = shown.bot.owner === state.account?.id;
    const [computers, models, rules, memories, users, skills, mcps] = await Promise.all([
      owner ? commands.command<Computer[]>("computer_list") : Promise.resolve([] as Computer[]),
      owner ? commands.command<Model[]>("model_list") : Promise.resolve([] as Model[]),
      owner ? commands.command<Rule[]>("rule_list", { bot: id }) : Promise.resolve([] as Rule[]),
      commands.command<MemoryList>("memory_list", { bot: id }),
      commands.command<User[]>("user_list"),
      owner ? commands.command<Skill[]>("skill_list", {}) : Promise.resolve([] as Skill[]),
      owner ? commands.command<McpServer[]>("mcp_list") : Promise.resolve([] as McpServer[]),
    ]);
    return {
      page: {
        pageBot: shown.bot,
        pageComputer: shown.computer,
        computers,
        models,
        rules,
        pageUsers: users,
        pageSkills: skills,
        pageMcps: mcps,
      },
      memoryRead,
      memories,
    };
  }

  // Reads the Bot page again from the Space. A read that lands after the User
  // opened another Bot is dropped.
  async function reloadPageBot(id: string) {
    const gen = pageGen;
    update({ managing: true });
    try {
      const { page, memoryRead, memories } = await readBotPage(id);
      if (gen !== pageGen) return;
      update({ ...page, managing: false });
      showMemories(memoryRead, memories);
      // A memory change that landed while this read was on its way is newer
      // than its answer, so the page reads memory once more.
      if (memoryStale) void refreshMemories();
    } catch (reason) {
      if (gen !== pageGen) return;
      update({ manageError: reason, managing: false });
    }
  }

  // Sends one Bot change and reads the Bot again, so the page shows what the
  // Space holds. It answers whether the Space accepted the change.
  async function updateBot(patch: Record<string, unknown>): Promise<boolean> {
    const id = state.pageBot?.id;
    if (!id) return false;
    const gen = pageGen;
    update({ managing: true, manageError: null });
    try {
      await commands.command("bot_update", { bot: id, ...patch });
      // A write that lands after the User opened another Bot is dropped: the
      // page it would write belongs to a Bot the User is no longer reading. The
      // answer is checked again before the page is written, because the User
      // may have moved on while the second read was on its way.
      if (gen !== pageGen) return false;
      const { page, memoryRead, memories } = await readBotPage(id);
      if (gen !== pageGen) return false;
      update({ ...page, managing: false });
      showMemories(memoryRead, memories);
      if (memoryStale) void refreshMemories();
      await refreshBots();
      return true;
    } catch (reason) {
      if (gen !== pageGen) return false;
      update({ manageError: reason, managing: false });
      return false;
    }
  }

  async function renameBot(name: string) {
    await updateBot({ name });
  }

  // Changes who else may use the Bot. Only the owner's page offers this, and
  // the Space answers with the Bot as its owner sees it, so the page reads the
  // Bot and the roster again.
  async function updateBotAccess(access: BotAccess): Promise<boolean> {
    const id = state.pageBot?.id;
    if (!id) return false;
    const gen = pageGen;
    update({ managing: true, manageError: null });
    try {
      await commands.command("bot_sharing", { bot: id, access });
      if (gen !== pageGen) return false;
      const { page, memoryRead, memories } = await readBotPage(id);
      if (gen !== pageGen) return false;
      update({ ...page, managing: false });
      showMemories(memoryRead, memories);
      if (memoryStale) void refreshMemories();
      await refreshBots();
      return true;
    } catch (reason) {
      if (gen !== pageGen) return false;
      update({ manageError: reason, managing: false });
      return false;
    }
  }

  // Sends only what changed: a Bot without its own Model or level follows the
  // Space's default, and an absent field leaves the Bot's own choice alone.
  // Going back to the default is a field of its own, because an absent Model or
  // level leaves the choice alone.
  async function saveBotModel(model: string | null, thinking: ThinkingLevel | null) {
    const patch: Record<string, unknown> = {};
    if (model !== (state.pageBot?.model ?? null)) {
      if (model === null) patch.reset_model = true;
      else patch.model = model;
    }
    if (thinking !== (state.pageBot?.thinking ?? null)) {
      if (thinking === null) patch.reset_thinking = true;
      else patch.thinking = thinking;
    }
    if (Object.keys(patch).length === 0) return;
    await updateBot(patch);
  }

  async function grantFolder(path: string) {
    await updateBot({ grant_add: path });
  }

  async function dropGrant(path: string) {
    await updateBot({ grant_remove: path });
  }

  // Widening a Bot's access carries the owner's answer at the current consent
  // version; an older client cannot turn full access on without it.
  async function setFullAccess(on: boolean) {
    const consent = on
      ? { full_access: true, full_access_consent: FULL_ACCESS_CONSENT }
      : { full_access: false };
    await updateBot(consent);
  }

  async function moveBotTo(computer: string) {
    const id = state.pageBot?.id;
    if (!id) return;
    const gen = pageGen;
    update({ managing: true, manageError: null });
    try {
      await commands.command("bot_move", { bot: id, computer });
      if (gen !== pageGen) return;
      const { page, memoryRead, memories } = await readBotPage(id);
      if (gen !== pageGen) return;
      update({ ...page, managing: false });
      showMemories(memoryRead, memories);
      if (memoryStale) void refreshMemories();
      await refreshBots();
    } catch (reason) {
      if (gen !== pageGen) return;
      update({ manageError: reason, managing: false });
    }
  }

  async function resetWorkspace() {
    // The Bot on screen names its Computer, which is the one the reset clears.
    // Reading it from the page's own Bot keeps the reset on the Computer the
    // User asked about, whichever Bot they have opened since.
    const computer = state.pageBot?.computer;
    if (!computer) return;
    update({ managing: true, manageError: null });
    try {
      await commands.command("computer_reset", { computer });
      await refreshComputers();
      update({ managing: false });
    } catch (reason) {
      update({ manageError: reason, managing: false });
    }
  }

  // Reads the Computers this Space can use, which the Settings surface lists and
  // a Bot page moves between.
  async function refreshComputers() {
    try {
      const computers = await commands.command<Computer[]>("computer_list");
      update({ computers });
    } catch {
      // A failed read keeps the Computers the page already shows.
    }
  }

  // Clears a Hosted Computer's Workspace from the Computers list, which is
  // where an Admin finds one before they know which Bot works on it.
  async function resetComputer(computer: string): Promise<boolean> {
    update({ managing: true, manageError: null });
    try {
      await commands.command("computer_reset", { computer });
      await refreshComputers();
      update({ managing: false });
      return true;
    } catch (reason) {
      update({ manageError: reason, managing: false });
      return false;
    }
  }

  // Creates a Hosted Computer from the Computers list. Its owner names it and
  // chooses whether it takes any of their Bots or a single one.
  async function createComputer(input: {
    name: string;
    sharing: Computer["sharing"];
  }): Promise<boolean> {
    update({ managing: true, manageError: null });
    try {
      await commands.command<Computer>("computer_create", input);
      await refreshComputers();
      update({ managing: false });
      return true;
    } catch (reason) {
      update({ manageError: reason, managing: false });
      return false;
    }
  }

  // Makes an exclusive Hosted Computer shared, so another of its owner's Bots
  // may use it.
  async function shareComputer(computer: string): Promise<boolean> {
    update({ managing: true, manageError: null });
    try {
      await commands.command<Computer>("computer_update", {
        computer,
        sharing: "shared",
      });
      await refreshComputers();
      update({ managing: false });
      return true;
    } catch (reason) {
      update({ manageError: reason, managing: false });
      return false;
    }
  }

  // Adds a Local Computer whose machine printed a pairing code. The code is
  // entered on any signed-in client; the machine keeps polling until this
  // answer records its Computer.
  async function addComputer(code: string): Promise<boolean> {
    update({ managing: true, manageError: null });
    try {
      await commands.command<Computer>("computer_add", { code });
      await refreshComputers();
      update({ managing: false });
      return true;
    } catch (reason) {
      update({ manageError: reason, managing: false });
      return false;
    }
  }

  // Approves a terminal's device code, signing it in as this account.
  async function approveDevice(code: string): Promise<boolean> {
    update({ managing: true, manageError: null });
    try {
      await commands.command("device_approve", { code });
      update({ managing: false });
      return true;
    } catch (reason) {
      update({ manageError: reason, managing: false });
      return false;
    }
  }

  // Revokes a Local Computer's credential. The machine's daemon stops on its
  // Revokes a Local Computer's credential. The machine's daemon stops on its
  // next answer, and the record stays listed offline until it pairs again.
  async function revokeComputer(computer: string): Promise<boolean> {
    update({ managing: true, manageError: null });
    try {
      await commands.command("computer_revoke", { computer });
      await refreshComputers();
      update({ managing: false });
      return true;
    } catch (reason) {
      update({ manageError: reason, managing: false });
      return false;
    }
  }

  // Removes one Vault entry the reader owns. The value is never read: the entry
  // leaves the list and the Space discards what it sealed.
  async function removeVaultEntry(entry: string): Promise<boolean> {
    update({ managing: true, manageError: null });
    try {
      await commands.command("vault_remove", { entry });
      await refreshVault();
      update({ managing: false });
      return true;
    } catch (reason) {
      update({ manageError: reason, managing: false });
      return false;
    }
  }

  // Changes the fields of one Vault entry the User owns. Only the fields the
  // User changed travel; the Space keeps the rest. The entry list is read again
  // so the row shows what the record holds.
  async function updateVaultEntry(input: VaultUpdate): Promise<boolean> {
    update({ managing: true, manageError: null });
    try {
      await commands.command<VaultUpdateResult>("vault_update", input);
      await refreshVault();
      update({ managing: false });
      return true;
    } catch (reason) {
      update({ manageError: reason, managing: false });
      return false;
    }
  }

  // Replaces one Vault entry's value. The value leaves with the command and is
  // never kept on this page, read back, or shown again.
  async function replaceVaultValue(entry: string, value: string): Promise<boolean> {
    update({ managing: true, manageError: null });
    try {
      await commands.command<VaultReplaceResult>("vault_replace", { entry, value });
      await refreshVault();
      update({ managing: false });
      return true;
    } catch (reason) {
      update({ manageError: reason, managing: false });
      return false;
    }
  }

  // Opens one Bot's details panel from its Chat header. The panel is a surface
  // of the main area, so closing it returns to the Chat whose name opened it.
  function openBotPanel(bot: Bot) {
    // The phone's history gets the panel as a step of its own, so its system
    // Back returns to the Chat the way the panel's own Back does.
    remember({
      chat: state.activeChat?.id ?? null,
      view: "bots",
      settings: false,
      search: false,
      section: null,
      bot: bot.id,
    });
    void selectPageBot(bot);
    setView("bots");
  }

  // Reads one Bot's rules again, so a change shows without a page reload. A
  // read that lands after the User opened another Bot is dropped.
  async function refreshRules() {
    const id = state.pageBot?.id;
    if (!id) return;
    const gen = pageGen;
    try {
      const rules = await commands.command<Rule[]>("rule_list", { bot: id });
      if (gen !== pageGen) return;
      update({ rules });
    } catch {
      // A failed read keeps the rules the page already shows.
    }
  }

  // Sends one rule change and reads the Bot's rules again, so a change shows
  // without a page reload. A write that lands after the User opened another Bot
  // is dropped: the rules it would write belong to a Bot the User is not
  // reading, and they may have moved on while the second read was on its way.
  async function writeRule(
    id: string,
    name: "rule_add" | "rule_remove",
    args: Record<string, unknown>,
  ) {
    const gen = pageGen;
    update({ managing: true, manageError: null });
    try {
      await commands.command(name, args);
      if (gen !== pageGen) return;
      const rules = await commands.command<Rule[]>("rule_list", { bot: id });
      if (gen !== pageGen) return;
      update({ rules, managing: false });
    } catch (reason) {
      if (gen !== pageGen) return;
      update({ manageError: reason, managing: false });
    }
  }

  async function addRule(rule: {
    effect: Rule["effect"];
    tool: string;
    command_prefix: string | null;
    path_prefix: string | null;
  }) {
    const id = state.pageBot?.id;
    if (!id) return;
    await writeRule(id, "rule_add", { bot: id, ...rule });
  }

  async function removeRule(rule: string) {
    const id = state.pageBot?.id;
    if (!id) return;
    await writeRule(id, "rule_remove", { rule });
  }

  // Reads one Bot's memory again, so a change shows without a page reload. It
  // targets the Bot the page names even before the page has its first answer,
  // and keeps reading while changes land: the page applies only the newest
  // answer, whichever read lands last. A read that lands after the User opened
  // another Bot is dropped.
  async function refreshMemories() {
    const id = pageBotId();
    if (!id) return;
    if (memoryReading) {
      // The read on its way may predate this change, so it reads once more when
      // it lands rather than letting a second read race it.
      memoryStale = true;
      return;
    }
    memoryReading = true;
    const gen = pageGen;
    try {
      do {
        // This read starts after every change seen so far, so it answers about
        // all of them.
        memoryStale = false;
        const read = ++memoryReads;
        try {
          const memories = await commands.command<MemoryList>("memory_list", { bot: id });
          if (gen !== pageGen) return;
          showMemories(read, memories);
        } catch {
          // A failed read keeps the memory the page already shows.
        }
      } while (memoryStale && gen === pageGen);
    } finally {
      memoryReading = false;
      // A change waited for this read while the page moved on, so the page the
      // change belongs to reads now rather than waiting for another event.
      if (memoryStale) void refreshMemories();
    }
  }

  // Clears one memory entry and reads the Bot's memory again, so the list and
  // the room each kind has left follow. A write that lands after the User
  // opened another Bot is dropped: the entry it would clear belongs to a Bot
  // the User is no longer reading.
  async function removeMemory(memory: string) {
    const id = state.pageBot?.id;
    if (!id) return;
    const gen = pageGen;
    update({ managing: true, manageError: null });
    try {
      await commands.command("memory_remove", { bot: id, memory });
      if (gen !== pageGen) return;
      // The removal's read takes its place behind any read already on its way,
      // so an older answer cannot bring the entry back.
      const read = ++memoryReads;
      const memories = await commands.command<MemoryList>("memory_list", { bot: id });
      if (gen !== pageGen) return;
      showMemories(read, memories);
      update({ managing: false });
    } catch (reason) {
      if (gen !== pageGen) return;
      update({ manageError: reason, managing: false });
    }
  }

  // Reads the catalog's vendors and its cache state, which is what the Settings
  // surface connects from and shows, and the People section's Users and pending
  // invitation.
  async function loadSettings() {
    update({ managing: true, manageError: null });
    try {
      const [vendors, catalog, computers, users] = await Promise.all([
        commands.command<CatalogVendor[]>("catalog_list"),
        commands.command<CatalogStatus>("catalog_status"),
        commands.command<Computer[]>("computer_list"),
        commands.command<User[]>("user_list"),
      ]);
      // The directory decides whether this account still administers the
      // Space; an invitation read belongs to the Space Owner and the Admins.
      adoptUsers(users);
      update({ vendors, catalog, computers, managing: false });
      // The Vault read is the section's own: the rest of the surface never
      // waits for it, and the Vault fills in when the answer lands.
      void refreshVault();
      if (state.account?.is_admin) {
        try {
          const invitations = await commands.command<Invitation[]>("invitation_list");
          update({ invitation: invitations[0] ?? null });
        } catch {
          // A role that changed between the two reads leaves no invitation to
          // show; the directory answer above still stands.
        }
      } else {
        update({ invitation: null });
      }
    } catch (reason) {
      update({ manageError: reason, managing: false });
    }
  }

  // Takes the Space's Users as the record lists them. The signed-in account
  // takes its own role from the same answer, because the Space Owner may have
  // changed it while this client was open.
  function adoptUsers(users: User[]): void {
    const me = state.account;
    const self = me ? users.find((known) => known.id === me.id) : undefined;
    if (me && self && (me.role !== self.role || me.is_admin !== (self.role !== "member"))) {
      update({
        account: {
          ...me,
          role: self.role,
          is_admin: self.role === "owner" || self.role === "admin",
        },
      });
    }
    update({ users });
  }

  // Reads the People the Settings surface shows again, after the record says
  // they changed. A Member reads the Users list alone.
  async function refreshPeople(): Promise<void> {
    try {
      const users = await commands.command<User[]>("user_list");
      adoptUsers(users);
      // The account's own role may have just changed, so the invitation read
      // follows the role the Users list gave.
      if (state.account?.is_admin) {
        const invitations = await commands.command<Invitation[]>("invitation_list");
        update({ invitation: invitations[0] ?? null });
      } else {
        update({ invitation: null });
      }
    } catch {
      // A failed read keeps the list the page already shows.
    }
  }

  // Reads the clients signed in as this User again. Every session command
  // changes the list, so it reads the list rather than guessing what it holds.
  async function refreshSessions(): Promise<void> {
    try {
      const sessions = await commands.command<Session[]>("session_list");
      update({ sessions });
    } catch (reason) {
      // A failed read keeps the list the page already shows. A refused session
      // leaves the workspace through the page's own check.
      update({ manageError: reason });
    }
  }

  // Reads the Providers and their Models again after a change to either.
  async function refreshProviders() {
    try {
      const [providers, models] = await Promise.all([
        commands.command<Provider[]>("provider_list"),
        commands.command<Model[]>("model_list"),
      ]);
      update({ providers, models });
    } catch {
      // A failed read keeps the lists the page already shows.
    }
  }

  async function connectVendor(input: {
    vendor: string;
    apiKey: string;
    baseUrl: string | null;
    protocol: string | null;
    thinking: ThinkingLevel | null;
  }): Promise<boolean> {
    update({ managing: true, manageError: null });
    try {
      const args: Record<string, unknown> = { vendor: input.vendor, api_key: input.apiKey };
      if (input.baseUrl) args.base_url = input.baseUrl;
      if (input.protocol) args.protocol = input.protocol;
      if (input.thinking) args.thinking = input.thinking;
      await commands.command<unknown>("provider_connect", args);
      await refreshProviders();
      update({ managing: false });
      return true;
    } catch (reason) {
      update({ manageError: reason, managing: false });
      return false;
    }
  }

  async function refreshProviderModels(provider: string): Promise<boolean> {
    update({ managing: true, manageError: null });
    try {
      await commands.command("provider_refresh", { provider });
      await refreshProviders();
      update({ managing: false });
      return true;
    } catch (reason) {
      update({ manageError: reason, managing: false });
      return false;
    }
  }

  async function makeDefaultModel(model: string): Promise<boolean> {
    update({ managing: true, manageError: null });
    try {
      await commands.command("model_default", { model });
      await refreshProviders();
      update({ managing: false });
      return true;
    } catch (reason) {
      update({ manageError: reason, managing: false });
      return false;
    }
  }

  // Replaces the values a manual Model sends for its thinking levels. The
  // Space records the Provider's whole Model list again, so the client reads
  // the Providers and Models back rather than patching one row.
  async function setModelThinking(
    model: string,
    levels: { level: ThinkingLevel; api: string | null }[] | null,
  ): Promise<boolean> {
    update({ managing: true, manageError: null });
    try {
      const args: Record<string, unknown> = { model };
      if (levels !== null) {
        // An enabled level with no value travels as null: the Space records
        // the level as offered while sending no reasoning control for it.
        args.levels = levels.map(({ level, api }) => ({ level, api }));
      }
      await commands.command("model_thinking_set", args);
      await refreshProviders();
      update({ managing: false });
      return true;
    } catch (reason) {
      update({ manageError: reason, managing: false });
      return false;
    }
  }

  async function refreshCatalog(): Promise<boolean> {
    update({ managing: true, manageError: null });
    try {
      const answer = await commands.command<CatalogRefreshResult>("catalog_refresh");
      update({ catalog: answer.status, managing: false });
      return true;
    } catch (reason) {
      update({ manageError: reason, managing: false });
      return false;
    }
  }

  // A People command the Space refuses says what the reader can do instead. The
  // generic permission line does not tell a former Owner why a role change
  // failed, or a stale Member which role an invitation needs.
  function peopleRefusal(reason: unknown, what: "role" | "invitation"): unknown {
    if (reason instanceof ProtocolError && reason.code === "forbidden") {
      return {
        key: what === "role" ? "settings.people.error.role" : "settings.people.error.invitation",
      };
    }
    return reason;
  }

  // Makes an invitation and answers it once, so its panel can show the link and
  // its QR code. The Space keeps only a hash of the secret afterwards.
  async function createInvitation(): Promise<CreatedInvitation | null> {
    update({ managing: true, manageError: null });
    try {
      const answer = await commands.command<CreatedInvitation>("invitation_create");
      update({ invitation: answer.invitation, managing: false });
      return answer;
    } catch (reason) {
      update({ manageError: peopleRefusal(reason, "invitation"), managing: false });
      return null;
    }
  }

  async function revokeInvitation(invitation: string): Promise<boolean> {
    update({ managing: true, manageError: null });
    try {
      await commands.command("invitation_revoke", { invitation });
      update({ invitation: null, managing: false });
      return true;
    } catch (reason) {
      update({ manageError: peopleRefusal(reason, "invitation"), managing: false });
      return false;
    }
  }

  // Changes another User's role. The answer carries the Users in their new
  // order, so the list moves with the Space's word.
  async function setUserRole(user: string, role: "admin" | "member"): Promise<boolean> {
    update({ managing: true, manageError: null });
    try {
      const answer = await commands.command<{ user: string; users: User[] }>("user_set_role", {
        user,
        role,
      });
      adoptUsers(answer.users);
      update({ managing: false });
      return true;
    } catch (reason) {
      update({ manageError: peopleRefusal(reason, "role"), managing: false });
      return false;
    }
  }

  // Gives the Space to another User. The outgoing Owner becomes an Admin, so
  // the answer's Users also move the signed-in account's own role.
  async function transferSpace(user: string): Promise<boolean> {
    update({ managing: true, manageError: null });
    try {
      const answer = await commands.command<{ user: string; users: User[] }>("user_transfer", {
        user,
      });
      adoptUsers(answer.users);
      update({ managing: false });
      return true;
    } catch (reason) {
      update({ manageError: peopleRefusal(reason, "role"), managing: false });
      return false;
    }
  }

  // Ends one of the account's other sessions, then reads the list again.
  async function revokeSession(session: string): Promise<boolean> {
    update({ managing: true, manageError: null });
    try {
      await commands.command("session_revoke", { session });
      await refreshSessions();
      update({ managing: false });
      return true;
    } catch (reason) {
      update({ manageError: reason, managing: false });
      return false;
    }
  }

  // Leaves every session of this account signed out. The Space's sign-out route
  // ends them and clears the cookie. A Space that already ended this session
  // answers 401, which still signs the page out; a Space that cannot be reached
  // leaves the page signed in and says why, instead of pretending it is out.
  async function signOutEverywhere(): Promise<boolean> {
    update({ managing: true, manageError: null });
    try {
      await api.logout(true);
    } catch (reason) {
      if (!(reason instanceof ApiError) || reason.status !== 401) {
        update({ manageError: reason, managing: false });
        return false;
      }
    }
    leaveSession();
    return true;
  }

  // Leaves this client signed out, keeping the account's other sessions.
  function signOut(): void {
    if (state.account === null) return;
    update({ managing: true, manageError: null });
    void (async () => {
      try {
        await api.logout(false);
      } catch (reason) {
        if (!(reason instanceof ApiError) || reason.status !== 401) {
          update({ manageError: reason, managing: false });
          return;
        }
      }
      leaveSession();
    })();
  }

  // Changes the password, which the Space applies to every future sign-in and
  // answers with the other sessions it ended, so the Account list reads again.
  async function changePassword(current: string, next: string): Promise<boolean> {
    update({ managing: true, manageError: null });
    try {
      await commands.command("password_change", { current, new: next });
      await refreshSessions();
      update({ managing: false });
      return true;
    } catch (reason) {
      update({ manageError: reason, managing: false });
      return false;
    }
  }

  // The Account section reads the clients signed in as this User when it opens:
  // the list is about sessions, not about the Space's configuration, and it
  // changes whenever another client signs in or out.
  createEffect(
    () => (settingsOpen() ? (settingsSection() ?? "providers") : null),
    (shown) => {
      if (shown === "account") void refreshSessions();
    },
  );

  // The Chat header's name asks for the focus back once the Bot panel closes.
  // The Chat remounts as the panel leaves, so the focus is placed after the
  // render that puts the Chat back rather than while it is still gone.
  let chatNameWanted = false;

  // Opens the Settings dialog, reading what it lists before it appears. The
  // dialog remembers the section the User chose last, so reopening it lands
  // where they left it. A narrow sheet opens on its list instead: the list is
  // the way into every section, and a pane's Back expects the list behind it.
  function openSettings() {
    if (isMobile()) setSettingsSection(null);
    setSettingsOpen(true);
    update({ manageError: null });
    // The phone's history gets the dialog, so its system Back closes it the way
    // its Close button does.
    remember({
      chat: state.activeChat?.id ?? null,
      view: view(),
      settings: true,
      search: false,
      section: settingsSection(),
      bot: pageBotId(),
    });
    void loadSettings();
  }

  // Closes the Settings dialog and gives focus back to the account menu that
  // opened it.
  function closeSettings() {
    accountWanted = true;
    // A phone's system Back closes the dialog the same way its Close button
    // does, so the Close button asks the history for the step back rather than
    // taking one of its own: the two must land on the same screen.
    if (isMobile() && onPhoneStep()) {
      history.back();
      return;
    }
    setSettingsOpen(false);
  }

  // Opens the search surface over the client. The control that opened it takes
  // the focus back when the surface closes.
  function openSearch() {
    if (searchOpen()) return;
    searchReturnFocus =
      document.activeElement instanceof HTMLElement ? document.activeElement : null;
    // The phone's history gets the surface as a step of its own, so its system
    // Back closes it the way its Close control does.
    if (isMobile()) remember({ ...screen(), search: true });
    setSearchOpen(true);
  }

  // Closes the search surface, giving the focus back to the control that
  // opened it.
  function closeSearch() {
    if (!searchOpen()) return;
    if (isMobile() && onPhoneStep()) {
      history.back();
      return;
    }
    setSearchOpen(false);
  }

  // Runs one search for the surface. The Space groups the matches by kind and
  // reads only what this account can read.
  async function runSearch(query: string, filters: SearchFilters): Promise<SearchResults> {
    const arguments_: Record<string, unknown> = { query };
    if (filters.bot !== null) arguments_.bot = filters.bot;
    if (filters.file) arguments_.file = true;
    if (filters.since !== null) arguments_.since = filters.since;
    if (filters.older) arguments_.older = true;

    return commands.command<SearchResults>("search", arguments_);
  }

  // Opens one search result at its place. A result whose place this page cannot
  // open leaves the surface on screen rather than dropping the User nowhere.
  function openSearchResult(kind: SearchKind, result: SearchResult): boolean {
    // A Group opens when the record holds Groups; this client's record does
    // not, so nothing opens it yet.
    if (kind === "group") return false;
    if (view() === "bots") closeBotPanel();
    // A chosen result moves the User to the place it names; the surface's
    // opener no longer owns the focus once it closes.
    searchReturnFocus = null;
    if (kind === "bot") {
      const bot = state.bots.find((known) => known.id === result.id);
      if (bot === undefined) return false;
      void openBotChat(bot);

      return true;
    }
    const chat = state.chats.find((known) => known.id === result.place);
    if (chat === undefined) return false;
    // Choosing a result consumes the surface's history step: a phone's Back
    // from the opened place returns to the screen before the search rather
    // than to a search that no longer holds its words.
    if (isMobile()) {
      history.replaceState(
        { chat: chat.id, view: "chats", settings: false, search: false, section: null, bot: null },
        "",
      );
    }
    void selectChat(chat, null, result.message);

    return true;
  }

  // Runs one shortcut the keyboard layer names. Every shortcut has a visible
  // effect: the capability its name states.
  function runShortcut(press: ShortcutMatch) {
    if (press.id === "search") {
      openSearch();
      return;
    }
    if (press.id === "new-bot") {
      // A Space with no Provider creates no Bot, so it offers no such action.
      if (canCreateBot()) setNewBotRequest((count) => count + 1);
      return;
    }
    if (press.id === "roster-row") {
      const row = state.bots[(press.row ?? 0) - 1];
      if (row !== undefined) void openBotChat(row);
      return;
    }
    // Alt+↑ and Alt+↓ walk the Chats in the roster's order. No open Chat starts
    // the walk at the end it moves toward.
    if (press.id === "previous-chat" || press.id === "next-chat") {
      const step = press.id === "next-chat" ? 1 : -1;
      const at = state.bots.findIndex((bot) => bot.id === state.activeChat?.bot);
      const start = at === -1 ? (step === 1 ? -1 : state.bots.length) : at;
      const row = state.bots[start + step];
      if (row !== undefined) void openBotChat(row);
    }
  }

  // Chooses the section the dialog shows. The dialog is one step of the
  // phone's history, so a pane is a state of that step rather than a screen of
  // its own: choosing one rewrites the step, and the phone's Back closes the
  // sheet from any pane exactly as its Close control does.
  function chooseSettingsSection(next: SettingsSection | null) {
    setSettingsSection(next);
    // The step names the pane this choice shows rather than reading the
    // signal back: a signal write inside the press lands with the render, and
    // the history entry must agree with the pane the User chose.
    if (isMobile()) {
      history.replaceState(
        {
          chat: state.activeChat?.id ?? null,
          view: view(),
          settings: true,
          section: next,
          bot: pageBotId(),
        },
        "",
      );
    }
  }

  // Leaves the Bot details panel for the Chat whose header opened it, with the
  // header's name taking focus back.
  function closeBotPanel() {
    // The panel is closing, so a read it asked for belongs to a panel that is
    // gone: the count moves on, and the answer is dropped when it lands.
    pageGen += 1;
    chatNameWanted = true;
    // A phone's system Back leaves the panel the same way the panel's Back does.
    if (isMobile() && onPhoneStep()) {
      history.back();
      return;
    }
    setView("chats");
    setPageBotId(null);
    update({ pageBot: null, pageComputer: null, manageError: null });
  }

  // The Settings dialog and the Bot details panel are surfaces the Escape
  // shortcut closes. Each registers while it covers the client, so one Escape
  // closes the surface that covers the others; the surface's own close path
  // gives the focus back.
  createTrackedEffect(() => {
    if (!settingsOpen()) return;
    return openShortcutLayer({ id: "settings", close: () => closeSettings() });
  });
  createTrackedEffect(() => {
    if (view() !== "bots") return;
    return openShortcutLayer({ id: "bot-panel", close: () => closeBotPanel() });
  });

  // The Chat whose header opened the panel takes the keyboard again when the
  // panel closes. The Chat is on screen by the time this effect runs, because a
  // view change renders before its effects do.
  createTrackedEffect(() => {
    if (view() !== "chats" || !chatNameWanted) return;
    chatNameWanted = false;
    document.querySelector<HTMLElement>(".chat__name")?.focus();
  });

  // The account menu takes the keyboard likewise, after the dialog has left the
  // screen: a phone's system Back closes the dialog the same way its Close
  // control does, and both owe the same focus.
  let accountWanted = false;
  createTrackedEffect(() => {
    if (settingsOpen() || !accountWanted) return;
    accountWanted = false;
    document.querySelector<HTMLElement>(".roster__account")?.focus();
  });

  // The search surface gives the focus back to the control that opened it once
  // it has left the screen.
  createTrackedEffect(() => {
    if (searchOpen() || searchReturnFocus === null) return;
    const wanted = searchReturnFocus;
    searchReturnFocus = null;
    wanted.focus();
  });

  const errorText = () => (state.error ? messageFor(state.error) : null);
  // What a failed management command says, in the User's words.
  const manageErrorText = () => (state.manageError ? messageFor(state.manageError) : null);
  const needsSetup = () => state.providers.length === 0 || state.chats.length === 0;
  // A Space with no Provider has no Model to work with, and the client creates
  // no Bot before one exists.
  const canCreateBot = () => state.providers.length > 0;
  const showChat = () => state.activeChat !== null && !needsSetup() && state.bots.length > 0;
  // A Bot's details panel fills the main area once it has something to show, so
  // a narrow viewport shows one surface at a time with a Back action.
  const showManage = () => view() === "bots";
  // The Bot details panel is a surface of its own; the Chat behind it is the
  // screen it was opened from.
  // The panel is the surface while the view is the Bot's, its own read or not:
  // a phone shows it alone, loading state included.
  const showPage = () => view() === "bots";
  // The main area holds a surface of its own rather than the roster: on a narrow
  // viewport that is the one surface on screen and the roster is the one hidden.
  // Which of the two is on screen follows the view, not what is open behind it:
  // a Chat left open must not hide the surface the User just opened.
  const showDetail = () => (showManage() ? showPage() : showChat());
  // The setup view fills the main area too, so the roster is the one hidden.
  const showSetup = () => needsSetup() && !showManage();
  // The two library views the Plugins row reaches, and the account they render
  // with.
  const libraryView = () => view() === "integrations" || view() === "skills";
  // The Chat surface on screen: the conversation, and on a wide viewport its
  // Computer panel beside it. A Bot's details panel and the libraries take the
  // main area instead, so the Chat is not the surface there.
  const chatSurface = () => showChat() && !showManage() && !libraryView();
  const viewAccount = () => ({
    id: state.account?.id ?? "",
    displayName: state.account?.display_name ?? "",
    isAdmin: state.account?.is_admin === true,
  });
  // The shell's classes: the detail and setup surfaces main's layout gives the
  // main area, plus the library shell a narrow viewport fills with the view and
  // the Chat's own row the Computer panel joins.
  const shellClass = () => {
    const library = libraryView();
    const detail = showDetail() ? " app--detail" : "";
    const setup = showSetup() && !library ? " app--setup" : "";
    const chat = chatSurface() ? " app--chat" : "";
    return `app${detail}${setup}${library ? " app--library" : ""}${chat}`;
  };

  // What each Chat is doing, for the roster row that names it.
  const chatStates = createMemo<Record<string, ChatStatus>>(() => {
    const states: Record<string, ChatStatus> = {};
    for (const chat of state.chats) {
      // The Chat on screen carries the Bot's own word about it, which is newer
      // than the list's, so its mark reads the same as its header.
      const shown = state.activeChat?.id === chat.id ? state.activeChat : chat;
      states[chat.id] = statusOf(shown);
    }
    return states;
  });

  // How far the plan of each Chat's working Run has come, for the list's Working
  // badge. The page keeps plans for every Run it hears about, so a Chat it is not
  // reading still names the done count; a Run with no plan the page knows leaves
  // the mark as it was.
  const chatProgress = createMemo<Record<string, PlanProgress>>(() => {
    const known = plans();
    const progress: Record<string, PlanProgress> = {};
    for (const chat of state.chats) {
      const runs = state.runs[chat.id];
      if (!runs) continue;
      const working = Object.keys(runs.active).find((run) => runs.active[run] === "running");
      if (working === undefined) continue;
      // The record's own words are newer than the Space's cold answer; a Chat
      // the page never opened takes the progress its list answer carries.
      const plan = known[working];
      if (plan !== undefined) {
        // The record named this Run's plan: a cleared one carries no count,
        // whatever the cold answer said before.
        if (plan.length === 0) continue;
        // The roster badge and the Chat's plan bar read one count rule.
        progress[chat.id] = planProgress(plan);
      } else if (chat.active_run === working && chat.plan) {
        // The saved count names the run the Chat follows, so it stays with that
        // run even when the saved status is older than the live one.
        progress[chat.id] = { done: chat.plan.done, total: chat.plan.total };
      }
    }
    return progress;
  });

  // Every approval, credential request, and takeover request that waits for the
  // User, one entry each. Opening its Chat does not answer it, so a Chat the
  // User is reading stays listed until its answer is sent; a takeover leaves
  // when it is answered or the claim takes the screen.
  const attentionEntries = createMemo<AttentionEntry[]>(() => {
    const approvals: AttentionEntry[] = Object.values(state.pending)
      .sort((left, right) => left.approval.localeCompare(right.approval))
      .flatMap((approval): AttentionEntry[] => {
        const chat = state.chats.find((known) => known.id === approval.chat);
        if (!chat) return [];
        return [
          {
            kind: "approval",
            approval,
            chat,
            botName: state.bots.find((bot) => bot.id === chat.bot)?.name ?? "Bot",
            detail: `${approval.tool} · ${approval.summary}`,
          },
        ];
      });
    const requests: AttentionEntry[] = Object.values(state.requests)
      .filter((request) => !isRequestAnswered(request))
      .flatMap((request): AttentionEntry[] => {
        const chat = state.chats.find((known) => known.id === request.chat);
        if (!chat) return [];
        return [
          {
            kind: "credential",
            request,
            chat,
            botName: state.bots.find((bot) => bot.id === chat.bot)?.name ?? "Bot",
            detail: request.label,
          },
        ];
      });
    // A takeover request in a Chat the User is not reading is still theirs to
    // answer: the roster names it by the request's identity, so it leaves only
    // when the User answers or the claim takes the screen. A claim turns the
    // wait into a wait for control, which is no request to answer.
    const takeovers: AttentionEntry[] = Object.entries(state.waits)
      .filter(([, wait]) => wait.reason === "takeover" && wait.answer !== "not_now")
      .sort(([left], [right]) => left.localeCompare(right))
      .flatMap(([run, wait]) => {
        const chat = state.chats.find((known) => known.id === runChats.get(run));
        if (!chat) return [];
        return [
          {
            kind: "takeover" as const,
            run,
            wait,
            chat,
            botName: state.bots.find((bot) => bot.id === chat.bot)?.name ?? "Bot",
            detail: t("attention.takeover.detail"),
          },
        ];
      });
    return [...approvals, ...requests, ...takeovers].sort((left, right) =>
      attentionId(left).localeCompare(attentionId(right)),
    );
  });

  // How many Bots wait on the User: one Bot with an approval and a credential
  // request is one Bot waiting, not two requests. An entry the page cannot
  // place in a Chat still counts once, because a Bot is behind it.
  const waitingBots = createMemo(() => {
    const bots = new Set<string>();
    let unplaced = 0;
    for (const entry of attentionEntries()) {
      const chat: Chat | undefined = entry.chat;
      if (chat === undefined) unplaced += 1;
      else bots.add(chat.bot);
    }
    return bots.size + unplaced;
  });

  // The window's title names the Space it shows, with the count of the Bots that
  // wait for the User there, in the one shape the desktop shell parses. The
  // count comes from the attention list above, not a second copy of it. A Space
  // page's bridge names the User's own label; the browser client has only the
  // hostname.
  const [spaceName, setSpaceName] = createSignal<string | null>(null);
  onSettled(() => {
    const spaces = spacePageBridge();
    if (!spaces) return;
    void spaces
      .getSpaceLabel()
      .then((label) => {
        if (label !== "") setSpaceName(label);
      })
      .catch(() => {});
    // A rename reaches the title the same way a wait does.
    return spaces.onSpaceAttention((attention) => {
      if (attention.label !== undefined && attention.label !== "") {
        setSpaceName(attention.label);
      }
    });
  });
  createEffect(
    () => {
      const label = spaceName() ?? location.hostname;
      const waiting = waitingBots();
      // The title's words, read in the tracked phase so a locale change reaches
      // the window too.
      return waiting > 0
        ? t("title.space.waiting", { count: waiting, label })
        : t("title.space", { label });
    },
    (title) => {
      document.title = title;
    },
  );

  // What the Chat on screen is doing, from the merged projection of its Runs.
  // Every mark the Chat shows, and its composer, read this one word: a Run the
  // page does not follow still shows in the Chat.
  const chatStatus = (): ChatStatus => (state.activeChat ? statusOf(state.activeChat) : "idle");
  const holdsChat = (status: ChatStatus) => status === "working" || status === "waiting";
  // The Run the Chat on screen waits for its screen in: the one the Space names
  // as the Chat's, and whose wait the record named.
  const waitingRunOf = (): string | null => state.activeChat?.active_run ?? null;
  const waitingOf = (): RunWait | null => {
    const run = waitingRunOf();
    return run === null ? null : (state.waits[run] ?? null);
  };

  // What the activity card shows: the followed Run's activity while it works,
  // and one line with the reason once it failed. A Run waiting in the queue has
  // done nothing yet, and a Run waiting for an approval shows its card instead.
  // The step the followed Run holds, as the projection of its Chat's Runs has
  // it: the record gave it that word, so it is what the page renders from.
  const followedStep = () => {
    const run = followed?.run;
    if (!run) return null;
    const chat = state.activeChat?.id ?? runChats.get(run);
    return (chat !== undefined ? state.runs[chat]?.active[run] : undefined) ?? null;
  };
  const shownActivity = () => {
    // Read first, so the render follows the Run's activity whichever way the
    // Run it follows is holding.
    const shown = activity();
    if (!followed) return chatStatus() === "failed" ? shown : null;
    return followedStep() === "running" ? shown : null;
  };

  // The Chat on screen works or waits for an approval: a Message sent now
  // redirects that Run instead of waiting for it.
  const busyChat = () => holdsChat(chatStatus()) || state.queue !== null;

  // A Run can be stopped while it works or waits. A queued Run has done nothing
  // to stop, and a Run that ended has nothing left; neither shows a Stop.
  const canStop = () => {
    // Read a signal first: the followed Run lives outside one, so a control
    // that only read it would never hear the Run arrive. The Chat's projection
    // and the live card move whenever the follow does.
    const runs = state.activeChat ? state.runs[state.activeChat.id] : undefined;
    const live = activity();
    const step = followedStep();
    return !!runs && !!live && (step === "running" || step === "waiting");
  };

  return (
    <Show when={ready()} fallback={<Boot />}>
      <Show when={!offline()} fallback={<Offline onRetry={() => void boot()} />}>
        <Show
          when={state.account}
          fallback={
            <AuthView
              mode={authMode()}
              secret={authSecret()}
              onAuthed={(account) => void enter(account)}
            />
          }
        >
          {(account) => (
            <div class={shellClass()}>
              <Roster
                account={account()}
                bots={state.bots}
                users={state.users}
                chats={state.chats}
                activeChat={state.activeChat}
                previews={state.previews}
                statuses={chatStates()}
                progress={chatProgress()}
                unread={state.unread}
                attention={attentionEntries()}
                libraryOpen={libraryView()}
                computers={state.computers}
                canCreateBot={canCreateBot()}
                onCreateBot={(name, computer) => createBot(name, computer)}
                onChat={(chat) => {
                  setView("chats");
                  // Choosing a Chat is a step of its own: the phone's history gets
                  // an entry, so its system Back closes the Chat the way the
                  // page's own Back does.
                  remember({
                    chat: chat.id,
                    view: "chats",
                    settings: false,
                    search: false,
                    section: null,
                    bot: null,
                  });
                  void selectChat(chat);
                }}
                onStart={(bot) => void openBotChat(bot)}
                onNameBot={() => void refreshComputers()}
                onSearch={() => openSearch()}
                searchOpen={searchOpen()}
                newBotRequest={newBotRequest()}
                onPlugins={() => selectView("integrations")}
                onSettings={() => openSettings()}
                onSignOut={() => signOut()}
              />
              <main class="main">
                {/* A library view fills the main area, so it carries its own
                    way back to the roster. */}
                <Show when={libraryView() && packageDetail() === null && browsePreview() === null}>
                  <div class="library__back">
                    <button
                      class="btn btn--quiet"
                      type="button"
                      aria-label={t("chat.back")}
                      onClick={() => selectView("chats")}
                    >
                      <Icon name="chevron-left" size="sm" />
                      {t("chat.back")}
                    </button>
                  </div>
                </Show>
                <Show when={view() === "integrations"}>
                  <Show
                    when={isAdmin() ? packageDetail() : null}
                    fallback={
                      <Show
                        when={isAdmin() ? browsePreview() : null}
                        fallback={
                          <div class="library">
                            <h1>{t("integrations.title")}</h1>
                            <div class="library__switch">
                              <button
                                class="chip chip--button"
                                type="button"
                                onClick={() => selectView("skills")}
                              >
                                <Icon name="book" size="sm" />
                                {t("skills.title")}
                              </button>
                            </div>
                            <Show when={isAdmin()}>
                              {/* The installed list and the packages the indexes
                                  offer are two views of one page; the second is
                                  the Admin's, because only the Admin browses and
                                  installs. */}
                              {/* biome-ignore lint/a11y/useSemanticElements: the buttons are chips, not a form fieldset. */}
                              <div
                                class="library__tabs"
                                role="group"
                                aria-label={t("integrations.tabs")}
                              >
                                <button
                                  class={`chip chip--button${integrationsTab() === "installed" ? " is-active" : ""}`}
                                  type="button"
                                  aria-pressed={
                                    integrationsTab() === "installed" ? "true" : "false"
                                  }
                                  onClick={() => selectIntegrationsTab("installed")}
                                >
                                  {t("integrations.tab.installed")}
                                </button>
                                <button
                                  class={`chip chip--button${integrationsTab() === "browse" ? " is-active" : ""}`}
                                  type="button"
                                  aria-pressed={integrationsTab() === "browse" ? "true" : "false"}
                                  onClick={() => selectIntegrationsTab("browse")}
                                >
                                  {t("integrations.tab.browse")}
                                </button>
                              </div>
                            </Show>
                            <Show
                              when={isAdmin() && integrationsTab() === "browse"}
                              fallback={
                                <IntegrationsView
                                  account={viewAccount()}
                                  bots={state.bots}
                                  servers={integrations()}
                                  packages={packages()}
                                  busy={libraryBusy()}
                                  error={libraryError()}
                                  signInUrl={signInFallback()}
                                  onScopeChange={() => setLibraryError(null)}
                                  onAdd={addIntegration}
                                  onConnect={connectIntegration}
                                  onSignIn={startSignIn}
                                  onRemove={removeIntegration}
                                  onBot={setBotIntegration}
                                  onPackageEnabled={setPackageEnabled}
                                  onPackageOpen={openPackageDetail}
                                />
                              }
                            >
                              <PluginBrowseView
                                data={browseView()}
                                loading={browseLoading()}
                                busy={libraryBusy()}
                                error={browseError()}
                                onRefresh={() => loadBrowse(true)}
                                onDetails={openBrowsePreview}
                              />
                            </Show>
                          </div>
                        }
                      >
                        {(preview) => (
                          <PackageDetailView
                            package={preview().view}
                            busy={libraryBusy()}
                            error={browseError()}
                            onBack={closeBrowsePreview}
                            backLabel={t("browse.back")}
                            onInstall={installBrowsePreview}
                            installBusy={libraryBusy()}
                          />
                        )}
                      </Show>
                    }
                  >
                    {(detail) => (
                      <PackageDetailView
                        package={detail()}
                        busy={libraryBusy()}
                        error={libraryError()}
                        onBack={closePackageDetail}
                        onEnabled={(enabled) => {
                          const plugin = detail().plugin;
                          return plugin === null
                            ? Promise.resolve()
                            : setPackageEnabled(plugin, enabled);
                        }}
                      />
                    )}
                  </Show>
                </Show>
                <Show when={view() === "skills"}>
                  <SkillsView
                    account={viewAccount()}
                    bots={state.bots}
                    skills={skills()}
                    packages={packages()}
                    busy={libraryBusy()}
                    error={libraryError()}
                    onAdd={addSkill}
                    onRemove={removeSkill}
                    onBot={setBotSkill}
                    onPlugins={() => selectView("integrations")}
                  />
                </Show>
                <Show when={showManage()}>
                  <BotPanel
                    account={account()}
                    bot={state.pageBot}
                    computer={state.pageComputer}
                    computers={state.computers}
                    models={state.models}
                    rules={state.rules}
                    memories={state.memories}
                    users={state.pageUsers}
                    skills={state.pageSkills}
                    mcps={state.pageMcps}
                    status={state.activeChat?.bot === state.pageBot?.id ? chatStatus() : "idle"}
                    activity={
                      state.activeChat?.bot === state.pageBot?.id ? (activity() ?? null) : null
                    }
                    busy={state.managing}
                    error={manageErrorText()}
                    onClose={closeBotPanel}
                    onRename={(name) => renameBot(name)}
                    onAccess={(access) => updateBotAccess(access)}
                    onModel={(model, thinking) => saveBotModel(model, thinking)}
                    onGrantAdd={(path) => grantFolder(path)}
                    onGrantRemove={(path) => dropGrant(path)}
                    onFullAccess={(on) => setFullAccess(on)}
                    onMove={(computer) => moveBotTo(computer)}
                    onReset={() => resetWorkspace()}
                    onRuleAdd={(rule) => addRule(rule)}
                    onRuleRemove={(rule) => removeRule(rule)}
                    onMemoryRemove={(memory) => removeMemory(memory)}
                  />
                </Show>
                <Show when={!showManage() && !libraryView()}>
                  <For each={panes()}>
                    {(pane) => {
                      // The values a view renders while it is leaving. The page's
                      // own fields have already moved to the Chat on screen, so
                      // the leaving view must read only what it showed before.
                      const frozen = () => {
                        const leaving = leavingChat();
                        return leaving !== null && leaving.id === pane.id ? leaving.frozen : null;
                      };
                      const retiring = () => frozen() !== null;
                      // One value the view renders: the page's live state while
                      // the Chat is on screen, the frozen copy once it leaves.
                      const shown = <T,>(
                        live: () => T,
                        fromFrozen: (values: FrozenChat) => T,
                      ): (() => T) => {
                        return () => {
                          const values = frozen();
                          return values === null ? live() : fromFrozen(values);
                        };
                      };
                      const bot = shown(
                        () => state.activeBot,
                        (values) => values.bot,
                      );
                      const computer = shown(
                        () => state.activeComputer,
                        (values) => values.computer,
                      );
                      const messages = shown(
                        () => state.messages,
                        (values) => values.messages,
                      );
                      const files = shown(
                        () => state.files,
                        (values) => values.files,
                      );
                      const approvals = shown(
                        () => state.approvals,
                        (values) => values.approvals,
                      );
                      const credentials = shown(
                        () => state.credentials,
                        (values) => values.credentials,
                      );
                      const submitting = shown(
                        () => state.submitting,
                        (values) => values.submitting,
                      );
                      const stopping = shown(
                        () => state.stopping,
                        (values) => values.stopping,
                      );
                      const stoppable = shown(
                        () => canStop(),
                        (values) => values.canStop,
                      );
                      const status = shown(
                        () => chatStatus(),
                        (values) => values.status,
                      );
                      const queue = shown(
                        () => state.queue,
                        (values) => values.queue,
                      );
                      const busy = shown(
                        () => busyChat(),
                        (values) => values.busy,
                      );
                      const activity = shown(
                        () => shownActivity(),
                        (values) => values.activity,
                      );
                      const stopped = shown(
                        () => stoppedActivity(),
                        (values) => values.stopped,
                      );
                      const deciding = shown(
                        () => state.deciding,
                        (values) => values.deciding,
                      );
                      const answering = shown(
                        () => state.answering,
                        (values) => values.answering,
                      );
                      const expired = shown(
                        () => expiredApprovals(),
                        (values) => values.expired,
                      );
                      const waiting = shown(
                        () => waitingOf(),
                        (values) => values.waiting,
                      );
                      const waitingRun = shown(
                        () => waitingRunOf(),
                        (values) => values.waitingRun,
                      );
                      const takeoverPending = shown(
                        () => state.takeover !== null,
                        (values) => values.takeoverPending,
                      );
                      const error = shown(
                        () => errorText(),
                        (values) => values.error,
                      );
                      const paneFocus = shown(
                        () => focus(),
                        () => null,
                      );
                      const paneMessage = shown(
                        () => focusMessage(),
                        () => null,
                      );
                      return (
                        <div
                          class={retiring() ? "chat-pane chat-pane--retiring" : "chat-pane"}
                          aria-hidden={retiring() ? "true" : undefined}
                        >
                          <ChatView
                            account={account()}
                            bot={bot()}
                            computer={computer()}
                            messages={messages()}
                            files={files()}
                            approvals={approvals()}
                            credentials={credentials()}
                            expired={expired()}
                            submitting={submitting()}
                            stopping={stopping()}
                            status={status()}
                            queue={queue()}
                            busy={busy()}
                            canStop={stoppable()}
                            onStop={() => {
                              if (!retiring()) void stopRun();
                            }}
                            activity={activity()}
                            stopped={stopped()}
                            focus={paneFocus()}
                            focusMessage={paneMessage()}
                            onFocused={() => {
                              if (retiring()) return;
                              setFocus(null);
                              setFocusMessage(null);
                            }}
                            deciding={deciding()}
                            answering={answering()}
                            error={error()}
                            draft={state.drafts[pane.id] ?? ""}
                            edits={state.draftEdits[pane.id] ?? 0}
                            onDraft={(text) => setDraft(pane.id, text)}
                            onEdit={(text) => setDraft(pane.id, text, true)}
                            onSend={(text, file) =>
                              retiring() ? Promise.resolve("failed") : sendMessage(text, file)
                            }
                            onDecide={(approval, allow, lasting) => {
                              if (!retiring()) decideApproval(approval, allow, lasting);
                            }}
                            onSaveCredential={(request, value) => {
                              if (!retiring()) void saveCredential(request, value);
                            }}
                            onDeclineCredential={(request) => {
                              if (!retiring()) void declineCredential(request);
                            }}
                            onAllowAll={(cards) => {
                              if (!retiring()) void allowAllApprovals(cards);
                            }}
                            waiting={waiting()}
                            waitingRun={waitingRun()}
                            takeoverPending={takeoverPending()}
                            onTakeover={(run, takeControl) => {
                              if (!retiring()) decideTakeover(run, takeControl);
                            }}
                            screenOpen={screenOpen()}
                            claim={takeoverClaim()}
                            onClaimed={() => setTakeoverClaim(false)}
                            onScreenToggle={() => {
                              setScreenOpen(!screenOpen());
                              setTakeoverClaim(false);
                            }}
                            onBack={() => {
                              if (!retiring()) closeChat();
                            }}
                            onBot={() => {
                              const shown = bot();
                              if (!retiring() && shown !== null) openBotPanel(shown);
                            }}
                            retiring={retiring()}
                            onRetired={() => finishChatRetire(pane.id)}
                            mobile={isMobile()}
                          />
                        </div>
                      );
                    }}
                  </For>
                  {/* The Chat's Computer panel: the third column a wide
                      viewport adds beside the roster and the conversation. It
                      shows the visible Chat's Computer and work, and its
                      placeholder says what the client does not show yet. */}
                  <Show when={chatSurface() && isWide()}>
                    <ComputerPanel
                      bot={state.activeBot}
                      computer={state.activeComputer}
                      status={chatStatus()}
                      activity={activity()}
                    />
                  </Show>
                  <Show when={!showChat()}>
                    <Show
                      when={needsSetup()}
                      fallback={
                        <div class="select-chat">
                          <h2>{t("select.title")}</h2>
                        </div>
                      }
                    >
                      <SetupView
                        account={account()}
                        providers={state.providers}
                        models={state.models}
                        bots={state.bots}
                        busy={state.busy}
                        error={errorText()}
                        onProvider={(input) => void connectProvider(input)}
                        onBot={(name) => void createBot(name)}
                      />
                    </Show>
                  </Show>
                </Show>
              </main>
              <Show when={searchOpen()}>
                <SearchDialog
                  account={account()}
                  bots={state.bots}
                  onSearch={(query, filters) => runSearch(query, filters)}
                  onOpen={(kind, result) => openSearchResult(kind, result)}
                  onClose={() => closeSearch()}
                />
              </Show>
              <Show when={settingsOpen()}>
                <SettingsDialog
                  account={account()}
                  providers={state.providers}
                  models={state.models}
                  computers={state.computers}
                  bots={state.bots}
                  vendors={state.vendors}
                  catalog={state.catalog}
                  users={state.users}
                  invitation={state.invitation}
                  sessions={state.sessions}
                  vault={state.vault}
                  section={settingsSection()}
                  mobile={isMobile()}
                  busy={state.managing}
                  error={manageErrorText()}
                  onSection={(next) => chooseSettingsSection(next)}
                  onClose={closeSettings}
                  onCreate={(input) => createComputer(input)}
                  onShare={(computer) => shareComputer(computer)}
                  onReset={(computer) => resetComputer(computer)}
                  onAdd={(code) => addComputer(code)}
                  onRevoke={(computer) => revokeComputer(computer)}
                  onApproveDevice={(code) => approveDevice(code)}
                  onConnect={(input) => connectVendor(input)}
                  onRefresh={(provider) => refreshProviderModels(provider)}
                  onDefault={(model) => makeDefaultModel(model)}
                  onThinking={(model, levels) => setModelThinking(model, levels)}
                  onCatalog={() => refreshCatalog()}
                  onInvite={() => createInvitation()}
                  onRevokeInvitation={(invitation) => revokeInvitation(invitation)}
                  onSetRole={(user, role) => setUserRole(user, role)}
                  onTransfer={(user) => transferSpace(user)}
                  onRevokeSession={(session) => revokeSession(session)}
                  onSignOut={() => signOut()}
                  onSignOutEverywhere={() => signOutEverywhere()}
                  onChangePassword={(current, next) => changePassword(current, next)}
                  onVaultRemove={(entry) => removeVaultEntry(entry)}
                  onVaultUpdate={(input) => updateVaultEntry(input)}
                  onVaultReplace={(entry, value) => replaceVaultValue(entry, value)}
                />
              </Show>
            </div>
          )}
        </Show>
      </Show>
    </Show>
  );
}

function Offline(props: { onRetry: () => void }) {
  return (
    <div class="offline" role="alert">
      <span class="boot__mark">
        <svg viewBox="0 0 32 32" aria-hidden="true">
          <path d="M16 4.5 27 16 16 27.5 5 16Z" />
          <path d="M16 11.4 20.6 16 16 20.6 11.4 16Z" />
        </svg>
      </span>
      <h1 class="offline__title">{t("boot.offline.title")}</h1>
      <p class="offline__text">{t("boot.offline.text")}</p>
      <button class="btn btn--quiet" type="button" onClick={props.onRetry}>
        {t("boot.retry")}
      </button>
    </div>
  );
}

function Boot() {
  return (
    <div class="boot">
      <span class="boot__mark">
        <svg viewBox="0 0 32 32" aria-hidden="true">
          <path d="M16 4.5 27 16 16 27.5 5 16Z" />
          <path d="M16 11.4 20.6 16 16 20.6 11.4 16Z" />
        </svg>
      </span>
      <span>{t("boot.opening")}</span>
    </div>
  );
}

// What the roster shows for a Chat's last Message.
function previewOf(message: Message): Preview {
  return {
    text: message.text,
    file: message.file !== null,
    card: message.card != null,
    at: message.at,
  };
}

// Approvals arrive in order of their identifiers, which carry the time.
function byApproval(left: Approval, right: Approval): number {
  return left.approval.localeCompare(right.approval);
}

// The cards a refresh keeps: what the Space still lists, and the ones this
// page answered, which the Space no longer lists.
function mergeApprovals(listed: Approval[], shown: Approval[]): Approval[] {
  const merged = new Map<string, Approval>();
  for (const approval of shown) {
    if (!isWaitingApproval(approval)) merged.set(approval.approval, approval);
  }
  for (const approval of listed) {
    if (!merged.has(approval.approval)) merged.set(approval.approval, approval);
  }
  return [...merged.values()].sort(byApproval);
}

// Whether the User answered this credential request.
function isRequestAnswered(request: VaultRequest): boolean {
  return request.saved === true || request.declined === true;
}

// Credential requests arrive in order of their identifiers, which carry the
// time.
function byRequest(left: VaultRequest, right: VaultRequest): number {
  return left.request.localeCompare(right.request);
}

// The entries a Vault read keeps: the ones the page already shows, as long as
// the read says the same about them. The Settings rows are index-keyed, so a
// changed entry updates its row in place and an editor open on it keeps its
// draft; an unchanged entry keeps its object, and so needs no update.
// Whether two listings name the same last use. A Space written before the field
// answers no use at all, which is not the same as "never used".
function sameLastUse(left: VaultEntry["last_used"], right: VaultEntry["last_used"]): boolean {
  // Only like compares equal: an absent field is not a recorded null, and
  // neither is the same as a use that names a time.
  if (left === undefined || right === undefined) return left === right;
  if (left === null || right === null) return left === right;
  return left.at === right.at && left.bot === right.bot && left.bot_name === right.bot_name;
}

function mergeEntries(listed: VaultEntry[], shown: VaultEntry[]): VaultEntry[] {
  const known = new Map(shown.map((entry) => [entry.entry, entry]));
  return listed.map((entry) => {
    const current = known.get(entry.entry);
    if (!current) return entry;
    const same =
      current.kind === entry.kind &&
      current.name === entry.name &&
      current.label === entry.label &&
      current.hint === entry.hint &&
      current.readable === entry.readable &&
      sameLastUse(current.last_used, entry.last_used) &&
      current.owner === entry.owner &&
      sameVaultBots(current.bots, entry.bots);
    return same ? current : entry;
  });
}

// The Cards one Chat's read keeps: what the Space lists, and the ones this page
// already holds. A read sent before an answer describes the record as it was
// then, so a verdict the page watched land wins over the listed Card. A Card the
// read answers the same way it was already known keeps its object, so the view
// keeps its element: a re-read must not refocus the User away from the Card a
// notification brought them to.
function mergeCredentials(listed: VaultRequest[], shown: VaultRequest[]): VaultRequest[] {
  const merged = new Map<string, VaultRequest>();
  for (const request of shown) merged.set(request.request, request);
  for (const request of listed) {
    const current = merged.get(request.request);
    if (!current) {
      merged.set(request.request, request);
      continue;
    }
    // The answer this page watched is newer than the read's.
    if (isRequestAnswered(current) && !isRequestAnswered(request)) continue;
    // The Card answers the same way: keep the object the element is keyed by.
    if (current.saved === request.saved && current.declined === request.declined) continue;
    merged.set(request.request, request);
  }
  return [...merged.values()].sort(byRequest);
}

// The approval a `neha.approval.requested` event carries, when it is whole.
// The event's optional fields keep their three states: a string, null, or absent.
function approvalRequested(event: RecordEvent): Approval | null {
  const data = event.data;
  const text = (key: string): string | null => {
    const value = data[key];
    return typeof value === "string" ? value : null;
  };
  const approval = text("approval");
  const run = text("run");
  const bot = text("bot");
  const chat = text("chat");
  const action = text("action");
  const tool = text("tool");
  const summary = text("summary");
  const reason = data.reason;
  if (!approval || !run || !bot || !chat || !action || !tool || !summary) return null;
  if (
    reason !== "first_use_local" &&
    reason !== "first_screen_use" &&
    reason !== "first_script_run" &&
    reason !== "first_mcp_call" &&
    reason !== "rule" &&
    reason !== "grant"
  )
    return null;
  const card: Approval = {
    approval,
    run,
    bot,
    chat,
    action,
    step: typeof data.step === "number" ? data.step : 0,
    tool,
    summary,
    reason,
    ambiguous: data.ambiguous === true,
    rule: text("rule"),
  };
  const arguments_ = data.arguments;
  if (arguments_ !== null && typeof arguments_ === "object" && !Array.isArray(arguments_)) {
    card.arguments = arguments_ as Record<string, unknown>;
  }
  // The cautions the Space named. A record written before the cautions list
  // carried `undoable` instead, and a catch-up replay can still send one: the
  // old `no` is the not-undoable caution and `unknown` names none. A caution
  // this client does not know is dropped.
  const cautions = knownCautions(data.cautions);
  card.cautions = cautions.length > 0 ? cautions : legacyCautions(data.undoable);
  card.cwd = text("cwd");
  // The Space names the server by identifier; a card treats a tool as the
  // server's when the record says so, whatever the tool is called.
  card.server = text("server");
  // A null here is the Space saying that no lasting rule can come from the
  // action. It must not read as silence, or the page would offer what the
  // Space refuses. The named range is data, so the card words it.
  if (data.lasting_scope === null) card.lasting_scope = null;
  else if (typeof data.lasting_scope === "string") card.lasting_scope = data.lasting_scope;
  else if (typeof data.lasting_scope === "object")
    card.lasting_scope = data.lasting_scope as ApprovalScope;
  card.computer = text("computer");
  card.acting = text("acting");
  card.call = text("call");
  card.index = typeof data.index === "number" ? data.index : null;

  return card;
}

// The credential request a `neha.vault.requested` event carries, when it is
// whole. The kind is passed through: only the Space decides which kind it asks
// for, and a kind the record does not hold is no request at all.
function vaultRequested(event: RecordEvent): VaultRequest | null {
  const data = event.data;
  const text = (key: string): string | null => {
    const value = data[key];
    return typeof value === "string" ? value : null;
  };
  const request = text("request");
  const run = text("run");
  const chat = text("chat");
  const bot = text("bot");
  const name = text("name");
  const label = text("label");
  const purpose = text("purpose");
  const kind = data.kind;
  if (!request || !run || !chat || !bot || !name || !label || !purpose) return null;
  if (
    kind !== "key" &&
    kind !== "login" &&
    kind !== "card" &&
    kind !== "contact" &&
    kind !== "secret"
  )
    return null;
  const card: VaultRequest = {
    request,
    run,
    chat,
    bot,
    kind,
    name,
    label,
    purpose,
    saved: false,
    declined: false,
  };
  // A null here is the Space saying that no entry is replaced, which is not the
  // same as saying nothing.
  if ("replace" in data) card.replace = text("replace");
  return card;
}

// Names an upload failure the Space or the network reported.
function uploadFailure(reason: unknown): unknown {
  if (reason instanceof ApiError && reason.code !== "unauthorized" && reason.code !== "not_found") {
    return { key: "error.upload" };
  }
  return reason;
}

const CURSOR_KEY = "neha.record.cursor";
const MAX_CURSOR = "9223372036854775807";

function isCursor(value: string | null): value is string {
  if (!value || !/^(0|[1-9][0-9]*)$/.test(value)) return false;
  return (
    value.length < MAX_CURSOR.length || (value.length === MAX_CURSOR.length && value <= MAX_CURSOR)
  );
}

function readCursor(): string | null {
  try {
    const value = localStorage.getItem(CURSOR_KEY);
    return isCursor(value) ? value : null;
  } catch {
    return null;
  }
}

function saveCursor(cursor: string) {
  if (!isCursor(cursor)) return;
  try {
    localStorage.setItem(CURSOR_KEY, cursor);
  } catch {
    // A browser that blocks storage still follows events for this page.
  }
}
