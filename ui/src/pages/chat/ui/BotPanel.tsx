import {
  createEffect,
  createMemo,
  createSignal,
  createTrackedEffect,
  For,
  onCleanup,
  onSettled,
  Show,
  untrack,
} from "solid-js";
import type {
  Account,
  Bot,
  BotAccess,
  BotPicture,
  CatalogVendor,
  ChannelSummary,
  ChatStatus,
  Commands,
  Computer,
  McpServer,
  MemoryList,
  Model,
  NotificationScope,
  Provider,
  ResponseMode,
  Rule,
  RunActivity,
  Skill,
  SpaceSettings,
  StandingWorkView,
  ThinkingLevel,
  User,
} from "@/shared/api";
import { api } from "@/shared/api";
import { type MessageKey, t } from "@/shared/i18n";
import { rollD20 } from "@/shared/lib/d20";
import BotAvatar, { botColour, botShape, botValue } from "@/shared/ui/BotAvatar";
import BotColourPicker from "@/shared/ui/BotColourPicker";
import CheckRow from "@/shared/ui/CheckRow";
import Icon from "@/shared/ui/Icon";
import SegmentedControl from "@/shared/ui/SegmentedControl";
import type { MemorySave } from "../model/botPage";
import { accepted, type Draft, draftOf, inUse, nearestLevel } from "../model/botPanel";
import { computerIsOwnMachine, sshState } from "../model/computer";
import { createNotificationMuteToggle } from "../model/notifications";
import type { StandingWorkState } from "../model/standing";
import BotLibrary from "./BotLibrary";
import BotModelPicker from "./BotModelPicker";
import BotStandingWork from "./BotStandingWork";
import ActivityTab from "./botPanel/ActivityTab";
import ComputerTab, {
  computerKindLabel,
  isHostedComputer,
  moveTargets,
} from "./botPanel/ComputerTab";
import Row from "./botPanel/Row";
import RulesTab from "./botPanel/RulesTab";
import VaultTab from "./botPanel/VaultTab";
import PageViewer from "./PageViewer";
import "./BotPanel.css";

// The sections of the Bot's details, in the order the tabs show them.
// Activity says what it is doing, Computer where it works and what it may do
// there, Vault the credentials it may use, Info who and what it is, and Rules &
// memory the rules and memory it holds. Library is what the Bot made: its Pages
// and the Files it delivered. Standing work is the schedules and Watchers the
// current protocol adds.
const BASE_TABS = ["activity", "computer", "vault", "info", "rules", "library"] as const;
type Tab = (typeof BASE_TABS)[number] | "standing";
// What each tab is called. Vault keeps the name the rest of the client uses for
// the credentials surface; the catalog holds no Bot-tab key for it yet.
const TAB_LABELS: Record<Tab, MessageKey> = {
  activity: "bot.tab.activity",
  computer: "bot.tab.computer",
  vault: "vault.title",
  info: "bot.tab.info",
  rules: "bot.tab.rules",
  library: "bot.tab.library",
  standing: "bot.tab.standing",
};

const ACCESS_CHOICES: readonly { value: BotAccess["kind"]; label: MessageKey }[] = [
  { value: "owner_only", label: "bot.access.ownerOnly" },
  { value: "everyone", label: "bot.access.everyone" },
  { value: "named", label: "bot.access.named" },
];

function channelStateLabel(status: ChannelSummary["status"]): string {
  switch (status) {
    case "reauth_required":
      return t("settings.channels.state.reauth");
    case "paused":
      return t("settings.channels.state.paused");
    case "disabled":
      return t("settings.channels.state.disabled");
    default:
      return t("bot.info.channel.connected");
  }
}

interface BotPanelProps {
  account: Account;
  // The command transport and the record counters the Library reads through.
  commands: Commands;
  pageEvents: number;
  fileEvents: number;
  // How many Vault changes the page has heard, when it counts them: the Vault
  // tab re-reads its list as they arrive, so a grant made in the Vault
  // workspace reaches this Bot's page without closing it. A page that supplies
  // none leaves the tab to its opening read and its own writes.
  vaultEvents?: number;
  bot: Bot | null;
  computer: Computer | null;
  // The Computers this Space knows, which is where a Bot may move.
  computers: Computer[];
  models: Model[];
  // The Providers those Models belong to, so the Model chooser groups by them.
  providers: Provider[];
  // The catalog vendors, so each group carries the name Readers know.
  vendors?: CatalogVendor[];
  rules: Rule[];
  // The entries the Bot keeps, and the room each kind has left.
  memories: MemoryList;
  // The Space's Users, so the owner row names the owner. A Space can be read by
  // a User who does not read the People list, so an unknown owner stays unnamed.
  users: User[];
  // The skills and MCP servers the Space lists, so the Info tab names the ones
  // this Bot has enabled.
  skills: Skill[];
  mcps: McpServer[];
  // What the Bot's Chat is doing now, and the Run the page follows.
  status: ChatStatus;
  activity: RunActivity | null;
  // A write is on its way to the Space.
  busy: boolean;
  error: string | null;
  onClose: () => void;
  onRename: (name: string) => void | Promise<void>;
  onInstructions: (text: string) => Promise<boolean>;
  onPicture: (picture: BotPicture) => Promise<boolean>;
  onPrimaryBot: (bot: string) => Promise<boolean>;
  onManageBots: (on: boolean) => Promise<boolean>;
  // Changes who else may use the Bot. Only the owner's page offers it.
  onAccess: (access: BotAccess) => void | Promise<unknown>;
  onResponseMode: (mode: ResponseMode) => Promise<boolean>;
  onManagePlugins: () => void;
  onRequestDelete: () => void;
  onModel: (model: string | null, thinking: ThinkingLevel | null) => Promise<boolean>;
  // True while Settings covers the Chat; closing it re-reads the channel row.
  settingsOpen?: boolean;
  // Opens Settings → Personal → Channels when this Bot is the WeChat
  // connection's target. Absent where the shell has no Settings route.
  onOpenChannels?: () => void;
  onGrantAdd: (path: string) => void | Promise<void>;
  onGrantRemove: (path: string) => void | Promise<void>;
  // Read-only grants: the folder is readable by the Bot's shell but never
  // writable, and a lasting answer stores it in the Bot's read_grants.
  onReadGrantAdd: (path: string) => void | Promise<void>;
  onReadGrantRemove: (path: string) => void | Promise<void>;
  onFullAccess: (on: boolean) => void | Promise<void>;
  onMove: (computer: string) => void | Promise<void>;
  onReset: () => void | Promise<void>;
  onRuleAdd: (rule: {
    effect: Rule["effect"];
    tool: string;
    command_prefix: string | null;
    path_prefix: string | null;
    computer?: string | null;
  }) => void | Promise<void>;
  onRuleRemove: (rule: string) => void | Promise<void>;
  onMemoryRemove: (memory: string) => void | Promise<void>;
  // Saves one memory entry, and answers whether the Space accepted it.
  onMemorySave: (write: MemorySave) => Promise<boolean>;
  // The Standing work tab reads and changes the record through the runtime.
  standing: StandingWorkState;
  onStandingLoad: () => void;
  onStandingHistory: (work: string) => void;
  onStandingPause: (work: string, paused: boolean) => void;
  onStandingRun: (work: string) => void;
  onStandingRemove: (work: string) => Promise<void>;
  onStandingEdit: (work: StandingWorkView, field: "schedule" | "prompt") => void;
  // The signed-in User's per-Bot notification mute, shared with every entry.
  notificationBusy: (scope: NotificationScope) => boolean;
  notificationMuted: (scope: NotificationScope) => boolean;
  onNotificationMute: (scope: NotificationScope, muted: boolean) => Promise<boolean>;
  // The Group ids distinguish a Group Run from a private Chat in Recent runs.
  groupIds: string[];
  // Whether this Bot currently belongs to any Group (disables Personal Models).
  inGroup?: boolean;
  onOpenRun?: (run: string, trigger: HTMLElement) => void;
}

export default function BotPanel(props: BotPanelProps) {
  const tabs = () => (props.standing.supported ? [...BASE_TABS, "standing" as const] : BASE_TABS);
  // The panel opens on what the Space says about this Bot. Reading it untracked
  // marks it a one-time snapshot: the effect below is what follows the Bot.
  const [draft, setDraft] = createSignal(untrack(() => draftOf(props.bot)));
  const [tab, setTab] = createSignal<Tab>("activity");
  // The Page the Library opened, shown full screen over the panel. Closing the
  // viewer returns to the Library it came from; the tab and its pins stay.
  const [openPage, setOpenPage] = createSignal<string | null>(null);
  const [settingsError, setSettingsError] = createSignal<"primary" | "manage" | null>(null);
  const [pictureError, setPictureError] = createSignal<string | null>(null);
  const [pictureSaving, setPictureSaving] = createSignal(false);
  // The action stays disabled until the Space's projection answers, so a
  // refused write leaves the Bot's real Primary state unchanged.
  const [pendingPrimary, setPendingPrimary] = createSignal(false);
  const [pendingManage, setPendingManage] = createSignal<boolean | null>(null);
  const [defaultThinking, setDefaultThinking] = createSignal<ThinkingLevel | null>(null);
  // Whether the WeChat channel posts to this Bot. A quiet read follows the Info
  // tab, which is the only place the row shows.
  const [channelState, setChannelState] = createSignal<ChannelSummary | null>(null);
  let channelCheck = 0;
  onCleanup(() => {
    channelCheck += 1;
  });
  createEffect(
    () => ({ tab: tab(), bot: props.bot?.id, settingsOpen: props.settingsOpen === true }),
    ({ tab: shown, bot, settingsOpen }) => {
      channelCheck += 1;
      const check = channelCheck;
      // The row needs the shell's route to Settings; a panel mounted without
      // that route shows no dead link and asks the Space for nothing.
      if (
        shown !== "info" ||
        settingsOpen ||
        bot === undefined ||
        !untrack(() => props.onOpenChannels)
      ) {
        setChannelState(null);
        return;
      }
      void api
        .channels()
        .then((answer) => {
          if (check !== channelCheck) return;
          setChannelState(
            answer.enabled
              ? (answer.channels.find(
                  (channel) =>
                    channel.connected && channel.kind === "weixin" && channel.target_bot_id === bot,
                ) ?? null)
              : null,
          );
        })
        .catch(() => {
          if (check === channelCheck) setChannelState(null);
        });
    },
  );
  const [thinkingPreference, setThinkingPreference] = createSignal<ThinkingLevel | null>(null);
  const botNotifications = createNotificationMuteToggle({
    muted: () => props.bot !== null && props.notificationMuted({ kind: "bot", bot: props.bot.id }),
    busy: () => props.bot !== null && props.notificationBusy({ kind: "bot", bot: props.bot.id }),
    change: (muted) =>
      props.bot === null
        ? Promise.resolve(false)
        : props.onNotificationMute({ kind: "bot", bot: props.bot.id }, muted),
  });
  // The Library row that opened the Page, so closing the viewer gives the
  // keyboard back to it.
  let pageTrigger: HTMLElement | null = null;
  let pictureRequest = 0;
  // Another Bot was opened, so the panel starts from what the Space says. Only
  // the Bot's own id moves the draft and the tab: a Bot the Space read again
  // keeps what the User has typed since.
  let shown = untrack(() => props.bot?.id ?? null);
  createTrackedEffect(() => {
    const id = props.bot?.id ?? null;
    if (id === shown) return;
    shown = id;
    setDraft(draftOf(props.bot));
    setTab("activity");
    setOpenPage(null);
    setSettingsError(null);
    setPictureError(null);
    setPictureSaving(false);
    pictureRequest += 1;
    setPendingPrimary(false);
    setPendingManage(null);
    if (!props.standing.supported) setTab("activity");
  });

  // The Space resolves the thinking level a following Bot actually uses. The
  // panel reads it with the default Model so it can say "runs at Low" without
  // changing the Bot's own absent choice.
  let thinkingRequest = 0;
  createEffect(
    () => `${props.models.find((model) => model.is_default)?.id ?? ""}:${draft().model}`,
    (_id) => {
      const request = ++thinkingRequest;
      void props.commands
        .command("space_settings")
        .then((answer) => {
          if (request === thinkingRequest) {
            setDefaultThinking(answer.default_thinking ?? null);
            setThinkingPreference(
              answer.default_thinking_preference ?? answer.default_thinking ?? null,
            );
          }
        })
        .catch(() => {
          // The Model choice still works when this optional display read fails.
        });
    },
  );
  onCleanup(() => {
    thinkingRequest += 1;
  });

  // The panel takes focus when it opens, so a keyboard reader lands in the
  // details rather than behind them; the Chat's name takes it back on close.
  let root: HTMLElement | undefined;
  onSettled(() => root?.focus());

  const patch = (write: Partial<Draft>) => setDraft((current) => ({ ...current, ...write }));
  // A Hosted Computer works only in its own Workspace, so it takes no grant and
  // no full access. An SSH Computer takes no full access either, but it does
  // take Ask and Allow rules: the Space still answers its actions.
  const hosted = () => isHostedComputer(props.computer);
  const renamed = () => {
    const name = draft().name.trim();
    return name !== "" && name !== (props.bot?.name ?? "");
  };
  const instructionsChanged = () =>
    draft().instructions.trim() !== (props.bot?.instructions ?? "").trim();
  const ruleReady = () => draft().tool !== "";
  // The other Computers this User owns, which is where a Bot may move. A move
  // works between Hosted and Local Computers in either direction, so the list
  // names every one of them.
  const targets = () => moveTargets(props.computer, props.computers);
  const chosen = () => inUse(props.models, draft().model);
  const levels = () => accepted(chosen());
  function effectiveThinkingFor(modelId: string): ThinkingLevel | null {
    if (modelId === "") return defaultThinking();
    const model = props.models.find((known) => known.id === modelId);
    if (!model?.thinks) return null;
    const available = (model.thinking?.levels ?? []).map((option) => option.level);
    if (available.length === 0) return null;
    const wanted = thinkingPreference() ?? defaultThinking();
    if (!wanted) return null;
    return available.includes(wanted) ? wanted : (nearestLevel(available, wanted) ?? null);
  }
  const hasDefault = () => props.models.some((model) => model.is_default);
  const modelGone = () =>
    draft().model !== "" && !props.models.some((known) => known.id === draft().model);
  const needsDefault = () => draft().model === "" && !hasDefault();
  const thinkingGap = createMemo(() => {
    const wanted = (draft().thinking ||
      effectiveThinkingFor(draft().model)) as ThinkingLevel | null;
    if (!wanted || !chosen() || levels().includes(wanted)) return null;
    if (wanted === "off" && levels().length === 0) return null;
    if (levels().length === 0) return { wanted, nearest: "off" as ThinkingLevel };
    const nearest = nearestLevel(levels(), wanted);
    return nearest ? { wanted, nearest } : null;
  });

  function kindLabel(): string {
    return computerKindLabel(props.computer);
  }

  // The owner's name, when the Space names it: the User reading the panel, or
  // another User the Space lists.
  function ownerName(): string {
    const owner = props.bot?.owner ?? "";
    if (owner === props.account.id) return t("bot.info.owner.you");
    return (
      props.users.find((known) => known.id === owner)?.display_name ?? t("bot.info.owner.unknown")
    );
  }

  // Whether the reader owns the Bot. Only the owner changes it; another User
  // the Bot is shared with reads the same panel read-only.
  const isOwner = () => props.bot !== null && props.bot.owner === props.account.id;
  const picture = () => (props.bot ? pictureOf(props.bot) : null);
  const pictureBusy = () => props.busy || pictureSaving();

  function pictureOf(bot: Bot): BotPicture {
    return {
      shape: bot.picture?.shape ?? botShape(bot.name),
      colour: bot.picture?.colour ?? botColour(bot.name),
      value: bot.picture?.value ?? botValue(bot.name),
    };
  }

  async function savePicture(colour?: BotPicture["colour"]) {
    const known = props.bot;
    if (!known || !isOwner() || props.busy || pictureSaving()) return;
    const request = ++pictureRequest;
    const current = pictureOf(known);
    const picture =
      colour === undefined ? { ...current, value: rollD20() } : { ...current, colour };
    setPictureError(null);
    setPictureSaving(true);
    const saved = await props.onPicture(picture);
    if (request !== pictureRequest) return;
    setPictureSaving(false);
    if (!saved) setPictureError(t("bot.info.picture.error"));
  }

  async function setPrimary() {
    const known = props.bot;
    if (!known || props.busy || pendingPrimary()) return;
    setSettingsError(null);
    setPendingPrimary(true);
    const saved = await props.onPrimaryBot(known.id);
    setPendingPrimary(false);
    if (!saved) setSettingsError("primary");
  }

  async function setManageBots(on: boolean) {
    if (props.busy) return;
    setSettingsError(null);
    setPendingManage(on);
    const saved = await props.onManageBots(on);
    setPendingManage(null);
    if (!saved) setSettingsError("manage");
  }

  // Who may use this Bot, in the reader's words. A named User the Space no
  // longer lists keeps the identifier rather than vanishing.
  function accessLabel(access: BotAccess): string {
    if (access.kind === "owner_only") return t("bot.access.ownerOnly");
    if (access.kind === "everyone") return t("bot.access.everyone");
    const names = access.users.map(
      (id) => props.users.find((known) => known.id === id)?.display_name ?? id,
    );
    return t("bot.access.namedUsers", { names: names.join(", ") });
  }

  function responseLabel(mode: ResponseMode): string {
    return mode === "all" ? t("bot.response.all") : t("bot.response.mentions");
  }

  async function chooseResponseMode(next: ResponseMode) {
    if (props.busy || next === draft().responseMode) return;
    const botId = props.bot?.id;
    patch({ responseMode: next });
    const saved = await props.onResponseMode(next);
    if (!saved && props.bot?.id === botId) {
      patch({ responseMode: props.bot?.response_mode ?? "mentions" });
    }
  }

  // The Users the owner may name: everyone in the Space but the owner, who may
  // always use the Bot.
  const nameable = () => props.users.filter((known) => known.id !== props.bot?.owner);
  const namedUsers = (): string[] => {
    const access = draft().access;
    return access.kind === "named" ? access.users : [];
  };

  // The access the draft would send: the owner is always allowed, so it is
  // never named, and the chosen Users travel sorted and without duplicates.
  function chosenAccess(): BotAccess {
    const access = draft().access;
    if (access.kind !== "named") return access;
    const users = [...new Set(access.users.filter((id) => id !== props.bot?.owner))].sort();
    return { kind: "named", users };
  }

  // Whether the draft names a different access from the one the Space holds.
  function accessChanged(): boolean {
    const held = props.bot?.access ?? { kind: "owner_only" as const };
    const want = chosenAccess();
    if (held.kind !== want.kind) return true;
    if (held.kind !== "named" || want.kind !== "named") return false;
    const before = [...held.users].sort();
    const after = [...want.users].sort();
    return before.length !== after.length || before.some((id, at) => id !== after[at]);
  }

  // Sharing a Bot on a Local or SSH Computer tells the owner the machine risk:
  // the people who may use the Bot make it act on that machine and approve
  // those actions themselves.
  const sharingRisk = () =>
    isOwner() && computerIsOwnMachine(props.computer) && draft().access.kind !== "owner_only";

  function setAccess(kind: BotAccess["kind"]) {
    if (kind === "named") {
      const held = props.bot?.access;
      const users = held !== undefined && held.kind === "named" ? held.users : [];
      patch({
        access: {
          kind: "named",
          users: users.filter((id) => id !== props.bot?.owner),
        },
      });
      return;
    }
    patch({ access: { kind } });
  }

  function toggleNamed(id: string) {
    const users = namedUsers();
    patch({
      access: {
        kind: "named",
        users: users.includes(id) ? users.filter((known) => known !== id) : [...users, id],
      },
    });
  }

  async function saveAccess() {
    if (props.busy || !accessChanged()) return;
    const access = chosenAccess();
    // A named access that names nobody is the same as the owner alone, and the
    // Space refuses it: the control asks for a name instead.
    if (access.kind === "named" && access.users.length === 0) return;
    await props.onAccess(access);
  }

  // The Model and the thinking level the Bot uses, in the reader's words. A Bot
  // that follows the Space's default says so.
  function modelName(bot: Bot): string {
    const model = inUse(props.models, bot.model ?? "");
    if (model !== undefined) return model.display_name ?? model.name;
    if (bot.model !== null) {
      if (!isOwner()) return bot.model_name ?? t("bot.model.selected");
      return bot.model_name
        ? `${bot.model_name} · ${t("bot.model.unavailable")}`
        : t("bot.model.unavailable");
    }
    if (!isOwner()) return t("bot.model.default");
    return hasDefault() ? t("bot.model.default") : t("bot.model.none");
  }

  function thinkingName(bot: Bot): string {
    if (bot.thinking !== null) return t(`level.${bot.thinking}`);
    const effective = effectiveThinkingFor(bot.model ?? "");
    if (!effective) return t("bot.model.default");
    const runs = t("bot.model.thinking.runsAt", { level: t(`level.${effective}`) });
    return bot.model === null ? `${t("bot.model.default")} · ${runs}` : runs;
  }

  // The skills and MCP servers the Bot has enabled, named by the Space's lists.
  // A name the Space no longer lists keeps its identifier rather than vanishing.
  const skillNames = () =>
    (props.bot?.skills ?? []).map(
      (id) => props.skills.find((known) => known.id === id)?.name ?? id,
    );
  const mcpNames = () =>
    (props.bot?.mcps ?? []).map(
      (id) => props.mcps.find((known) => known.server === id)?.name ?? id,
    );

  // Choosing a Model saves at once. The level stays one the new Model accepts:
  // the nearest one it offers to what the panel holds, or the Space's default
  // when the Bot follows it. Choosing a Model never names a level the Bot did
  // not choose.
  async function pickModel(model: string) {
    if (props.busy) return;
    const next = accepted(inUse(props.models, model));
    const held = draft().thinking;
    const thinking = held === "" ? "" : (nearestLevel(next, held) ?? "");
    patch({ model, thinking, armedMove: false });
    // An empty choice means the Space's default, which the Space holds as a
    // field of its own rather than as an absent Model. A refused write puts the
    // value the Bot still holds back: a row that kept the refused one would
    // say the Space took it.
    const saved = await props.onModel(
      model === "" ? null : model,
      thinking === "" ? null : thinking,
    );
    if (!saved) patch({ model: props.bot?.model ?? "", thinking: props.bot?.thinking ?? "" });
  }

  // A level is a choice of its own, saved without touching the Model the Bot
  // already names.
  async function pickThinking(thinking: string) {
    if (props.busy) return;
    patch({ thinking });
    const model = draft().model;
    const saved = await props.onModel(
      model === "" ? null : model,
      thinking === "" ? null : (thinking as ThinkingLevel),
    );
    if (!saved) patch({ model: props.bot?.model ?? "", thinking: props.bot?.thinking ?? "" });
  }

  async function saveName() {
    if (draft().name.trim() === "" || props.busy) return;
    await props.onRename(draft().name.trim());
  }

  async function saveInstructions() {
    if (!isOwner() || props.busy || !instructionsChanged()) return;
    await props.onInstructions(draft().instructions);
  }

  async function grant() {
    const path = draft().grant.trim();
    if (path === "" || props.busy) return;
    await props.onGrantAdd(path);
    patch({ grant: "" });
  }

  async function readGrant() {
    const path = draft().readGrant.trim();
    if (path === "" || props.busy) return;
    await props.onReadGrantAdd(path);
    patch({ readGrant: "" });
  }

  // Widening access asks for the owner's answer, so the switch only shows the
  // risk; taking it away needs no answer.
  async function fullAccess(on: boolean) {
    if (props.busy) return;
    patch({ armedFull: false, fullWanted: on });
    await props.onFullAccess(on);
    // The Space's word is what the switch shows again, so a write it refused
    // leaves the switch where the Bot really is.
    patch({ fullWanted: null });
  }

  async function reset() {
    if (props.busy) return;
    if (!draft().armedReset) {
      patch({ armedReset: true });
      return;
    }
    patch({ armedReset: false });
    await props.onReset();
  }

  async function move() {
    if (props.busy) return;
    const target = targets().find((known) => known.id === draft().target);
    if (!target) return;
    if (!draft().armedMove) {
      patch({ armedMove: true });
      return;
    }
    patch({ armedMove: false, target: "" });
    await props.onMove(target.id);
  }

  async function addRule(computer?: string | null) {
    if (!ruleReady() || props.busy) return;
    await props.onRuleAdd({
      effect: draft().effect,
      tool: draft().tool.trim(),
      command_prefix: draft().command.trim() === "" ? null : draft().command.trim(),
      path_prefix: draft().path.trim() === "" ? null : draft().path.trim(),
      ...(computer === undefined || computer === null || computer === "" ? {} : { computer }),
    });
    patch({ tool: "", command: "", path: "" });
  }

  // Moving between tabs with the keyboard is the tablist's own contract: the
  // arrows move along the tabs, and Home and End go to either end.
  function onTabKey(event: KeyboardEvent, at: number) {
    let next: number | null = null;
    const available = tabs();
    if (event.key === "ArrowRight") next = (at + 1) % available.length;
    else if (event.key === "ArrowLeft") next = (at + available.length - 1) % available.length;
    else if (event.key === "Home") next = 0;
    else if (event.key === "End") next = available.length - 1;
    if (next === null) return;
    const chosen = available[next];
    if (chosen === undefined) return;
    event.preventDefault();
    setTab(chosen);
    root?.querySelector<HTMLButtonElement>(`[data-bot-tab="${chosen}"]`)?.focus();
  }

  function openLibraryPage(page: string, trigger: HTMLElement) {
    // Safari does not focus a button on click, so the row passes its own node
    // rather than the browser's active element.
    pageTrigger = trigger;
    setOpenPage(page);
  }

  function closeLibraryPage() {
    setOpenPage(null);
    queueMicrotask(() => pageTrigger?.focus());
  }

  return (
    <section
      class="page bot-panel"
      aria-label={t("bot.panel.aria", { name: props.bot?.name ?? t("bot.loading") })}
      ref={root}
      tabindex="-1"
    >
      <header class="page__head">
        <button
          class="icon-btn page__back"
          type="button"
          onClick={props.onClose}
          aria-label={t("common.back")}
          title={t("common.back")}
        >
          <Icon name="chevron-left" size="sm" />
        </button>
        {/* The Bot's identity is one floating pill on a phone, as the Chat's
            header draws it; the wide head keeps the compact line it always
            drew, so the wrapper generates no box above the breakpoint. */}
        <Show when={props.bot}>
          {(bot) => (
            <div class="page__identity">
              <BotAvatar
                name={bot().name}
                size="lg"
                shape={bot().picture?.shape}
                colour={bot().picture?.colour}
                value={bot().picture?.value ?? undefined}
              />
              <div class="page__titles">
                <h1>{bot().name}</h1>
                <p class="page__sub">
                  <span>{kindLabel()}</span>
                  <Show when={props.computer}>
                    {(computer) => (
                      <>
                        <span class="bot-panel__dot" />
                        <span
                          class={computer().online ? "state-text state-text--online" : "state-text"}
                        >
                          {sshState(computer()) ??
                            (computer().online ? t("chat.online") : t("chat.offline"))}
                        </span>
                      </>
                    )}
                  </Show>
                </p>
              </div>
            </div>
          )}
        </Show>
      </header>

      <Show when={props.error}>
        <div class="banner banner--error page__error" role="alert">
          <Icon name="alert" size="sm" />
          {props.error}
        </div>
      </Show>

      <Show
        when={props.bot}
        fallback={
          <p class="page__empty" role="status">
            {t("bot.loading")}
          </p>
        }
      >
        {(bot) => (
          <>
            <div class="bot-panel__tabs-wrap">
              <div class="bot-panel__tabs" role="tablist" aria-label={t("bot.tabs")}>
                <For each={tabs()}>
                  {(name, index) => (
                    <button
                      class="tab-pill"
                      type="button"
                      role="tab"
                      id={`bot-tab-${name}`}
                      data-bot-tab={name}
                      aria-selected={tab() === name ? "true" : "false"}
                      aria-controls={`bot-tabpanel-${name}`}
                      tabindex={tab() === name ? 0 : -1}
                      onClick={() => setTab(name)}
                      onKeyDown={(event) => onTabKey(event, index())}
                    >
                      {t(TAB_LABELS[name])}
                    </button>
                  )}
                </For>
              </div>
            </div>

            <div class="page__body">
              <div
                class="bot-tabpanel"
                role="tabpanel"
                id="bot-tabpanel-activity"
                aria-labelledby="bot-tab-activity"
                hidden={tab() !== "activity"}
              >
                <ActivityTab
                  commands={props.commands}
                  status={() => props.status}
                  computer={() => props.computer}
                  activity={() => props.activity}
                  usage={() => bot().usage}
                  active={tab() === "activity"}
                  botId={() => bot().id}
                  groupIds={props.groupIds}
                  onOpenRun={props.onOpenRun}
                />
              </div>

              <div
                class="bot-tabpanel"
                role="tabpanel"
                id="bot-tabpanel-computer"
                aria-labelledby="bot-tab-computer"
                hidden={tab() !== "computer"}
              >
                <ComputerTab
                  computer={() => props.computer}
                  bot={bot}
                  commands={props.commands}
                  computers={() => props.computers}
                  isOwner={isOwner}
                  busy={() => props.busy}
                  target={() => draft().target}
                  armedMove={() => draft().armedMove}
                  armedReset={() => draft().armedReset}
                  armedFull={() => draft().armedFull}
                  fullWanted={() => draft().fullWanted}
                  grant={() => draft().grant}
                  readGrant={() => draft().readGrant}
                  patch={patch}
                  move={move}
                  reset={reset}
                  fullAccess={fullAccess}
                  addGrant={grant}
                  addReadGrant={readGrant}
                  onGrantRemove={props.onGrantRemove}
                  onReadGrantRemove={props.onReadGrantRemove}
                />
              </div>

              <div
                class="bot-tabpanel"
                role="tabpanel"
                id="bot-tabpanel-vault"
                aria-labelledby="bot-tab-vault"
                hidden={tab() !== "vault"}
              >
                {/* The Vault is read when the tab opens, so a panel the reader
                    is not looking at asks the Space for nothing. It follows
                    Vault changes while it stays open. */}
                <Show when={tab() === "vault"}>
                  <VaultTab
                    commands={props.commands}
                    bot={bot}
                    vaultEvents={() => props.vaultEvents}
                  />
                </Show>
              </div>

              {/* Info stays inline: its identity, Model, access, and Delete
                  controls share 28 inputs with the panel's own draft, pending,
                  error, and notification state. A component boundary would
                  only widen the interface without separating that state. */}
              <div
                class="bot-tabpanel"
                role="tabpanel"
                id="bot-tabpanel-info"
                aria-labelledby="bot-tab-info"
                hidden={tab() !== "info"}
              >
                <section class="bot-section" aria-label={t("bot.info.identity")}>
                  <h2 class="bot-section__title">{t("bot.info.identity")}</h2>
                  <div class="detail-list">
                    {/* Only the owner changes the Bot's name; a User it is
                        shared with reads the same row as text. */}
                    <Row label={t("bot.section.name")}>
                      <Show when={isOwner()} fallback={<span>{bot().name}</span>}>
                        <form
                          class="detail-row__form"
                          onSubmit={(event) => {
                            event.preventDefault();
                            void saveName();
                          }}
                        >
                          <input
                            class="input"
                            name="bot_name"
                            aria-label={t("bot.section.name")}
                            maxlength={64}
                            value={draft().name}
                            onInput={(event) => patch({ name: event.currentTarget.value })}
                          />
                          <button
                            class="btn btn--primary"
                            type="submit"
                            disabled={props.busy || !renamed()}
                          >
                            {props.busy ? t("bot.name.saving") : t("bot.name.save")}
                          </button>
                          <Show when={draft().name.trim() === ""}>
                            <span class="field__hint field__hint--warn">
                              {t("bot.name.required")}
                            </span>
                          </Show>
                        </form>
                      </Show>
                    </Row>
                    <Row label={t("bot.info.picture")}>
                      <Show
                        when={isOwner()}
                        fallback={
                          <BotAvatar
                            name={bot().name}
                            size="sm"
                            shape={bot().picture?.shape}
                            colour={bot().picture?.colour}
                            value={bot().picture?.value ?? undefined}
                            resultLabel={t("bots.new.rolled", {
                              value: picture()?.value ?? botValue(bot().name),
                            })}
                          />
                        }
                      >
                        <div class="detail-row__picture">
                          <BotAvatar
                            name={bot().name}
                            size="sm"
                            shape={picture()?.shape}
                            colour={picture()?.colour}
                            value={picture()?.value ?? undefined}
                            resultLabel={t("bots.new.rolled", {
                              value: picture()?.value ?? botValue(bot().name),
                            })}
                          />
                          <div class="detail-row__picture-tools">
                            <BotColourPicker
                              colour={picture()?.colour ?? botColour(bot().name)}
                              disabled={pictureBusy()}
                              onPick={(picked) => void savePicture(picked)}
                            />
                            <button
                              class="btn btn--quiet"
                              type="button"
                              disabled={pictureBusy()}
                              onClick={() => void savePicture()}
                            >
                              {t("bots.new.roll")}
                            </button>
                          </div>
                        </div>
                        <Show when={pictureError()}>
                          {(message) => (
                            <p class="field__error" role="alert">
                              {message()}
                            </p>
                          )}
                        </Show>
                      </Show>
                    </Row>
                    <Row label={t("bot.info.owner")} note={t("bot.info.owner.note")}>
                      <span>{ownerName()}</span>
                    </Row>
                    <Show when={channelState()}>
                      {(channel) => (
                        <Row label={t("bot.info.channel")}>
                          <div class="bot-info-channel">
                            <span>{channelStateLabel(channel().status)}</span>
                            <button
                              class="link-btn"
                              type="button"
                              onClick={() => props.onOpenChannels?.()}
                            >
                              {t("bot.info.channel.open")}
                            </button>
                          </div>
                        </Row>
                      )}
                    </Show>
                    <Show when={isOwner()}>
                      <Row label={t("bot.primary.label")} note={t("bot.primary.note")}>
                        <Show
                          when={bot().primary === true}
                          fallback={
                            <button
                              class="btn btn--quiet"
                              type="button"
                              data-primary-action={bot().id}
                              disabled={props.busy || pendingPrimary()}
                              onClick={() => void setPrimary()}
                            >
                              {t("bot.primary.set")}
                            </button>
                          }
                        >
                          <span>{t("roster.primary")}</span>
                        </Show>
                        <Show when={settingsError() === "primary"}>
                          <p class="field__error" role="alert">
                            {t("bot.primary.error")}
                          </p>
                        </Show>
                      </Row>
                      <CheckRow
                        label={t("bot.manage.label")}
                        note={t("bot.manage.note")}
                        name="bot_manage_bots"
                        checked={pendingManage() ?? bot().manage_bots}
                        status={
                          (pendingManage() ?? bot().manage_bots)
                            ? t("settings.general.state.on")
                            : t("settings.general.state.off")
                        }
                        disabled={props.busy}
                        onChange={(checked) => void setManageBots(checked)}
                      >
                        <Show when={settingsError() === "manage"}>
                          <p class="field__error" role="alert">
                            {t("bot.manage.error")}
                          </p>
                        </Show>
                      </CheckRow>
                    </Show>
                    <CheckRow
                      label={t("notify.bot.label")}
                      note={t("notify.bot.note")}
                      name="bot_notifications"
                      ariaLabel={t("notify.bot.switch", { name: bot().name })}
                      checked={!botNotifications.muted()}
                      status={
                        botNotifications.muted() ? t("notify.scope.muted") : t("notify.scope.on")
                      }
                      disabled={botNotifications.busy()}
                      onChange={() => void botNotifications.toggle()}
                    >
                      <Show when={botNotifications.errorText()}>
                        {(message) => (
                          <p class="field__error" role="alert">
                            {message()}
                          </p>
                        )}
                      </Show>
                    </CheckRow>
                  </div>
                </section>

                <section class="bot-section" aria-label={t("bot.section.model")}>
                  <div class="detail-list">
                    <Row label={t("bot.section.model")}>
                      <Show when={isOwner()} fallback={<span>{modelName(bot())}</span>}>
                        <BotModelPicker
                          models={props.models}
                          providers={props.providers}
                          vendors={props.vendors}
                          privateBot={bot().access.kind === "owner_only" && !props.inGroup}
                          model={draft().model}
                          modelName={props.bot?.model_name ?? undefined}
                          thinking={draft().thinking}
                          defaultThinking={effectiveThinkingFor(draft().model)}
                          levels={levels()}
                          busy={props.busy}
                          onModel={(model) => void pickModel(model)}
                          onThinking={(thinking) => void pickThinking(thinking)}
                        />
                      </Show>
                    </Row>
                  </div>
                  <Show when={isOwner() && props.models.length === 0}>
                    <p class="field__hint field__hint--warn">{t("bot.model.empty")}</p>
                  </Show>
                  <Show when={isOwner() && modelGone()}>
                    <p class="field__hint field__hint--warn">{t("bot.model.unavailable.hint")}</p>
                  </Show>
                  <Show when={isOwner() && props.models.length > 0 && needsDefault()}>
                    <p class="field__hint field__hint--warn">{t("bot.model.noDefault.hint")}</p>
                  </Show>
                  <Show when={thinkingGap()}>
                    {(gap) => (
                      <p class="field__hint field__hint--warn">
                        {t("bot.model.thinking.unavailable", {
                          level: t(`level.${gap().wanted as ThinkingLevel}`),
                          nearest: t(`level.${gap().nearest}`),
                        })}
                      </p>
                    )}
                  </Show>
                  <Show when={!isOwner()}>
                    <div class="detail-list">
                      <Row label={t("bot.model.thinking")} note={t("bot.model.thinking.hint")}>
                        <span>{thinkingName(bot())}</span>
                      </Row>
                      <Show when={chosen()}>
                        {(model) => (
                          <>
                            <Row label={t("bot.info.context")}>
                              <span>{model().context_limit.toLocaleString()}</span>
                            </Row>
                            <Row label={t("bot.info.output")}>
                              <span>{model().max_output.toLocaleString()}</span>
                            </Row>
                            <Row label={t("bot.info.images")}>
                              <span>
                                {model().reads_images
                                  ? t("bot.model.readsImages")
                                  : t("bot.model.noImages")}
                              </span>
                            </Row>
                            <Row label={t("bot.info.tools")}>
                              <span>
                                {model().tools ? t("bot.model.callsTools") : t("bot.model.noTools")}
                              </span>
                            </Row>
                          </>
                        )}
                      </Show>
                    </div>
                  </Show>
                </section>

                <section class="bot-section" aria-label={t("bot.info.instructions")}>
                  <h2 class="bot-section__title">{t("bot.info.instructions")}</h2>
                  <Show
                    when={isOwner()}
                    fallback={
                      <Show
                        when={bot().instructions}
                        fallback={
                          <p class="bot-section__note">{t("bot.info.instructions.none")}</p>
                        }
                      >
                        {(instructions) => (
                          <div class="bot-instructions__text">{instructions()}</div>
                        )}
                      </Show>
                    }
                  >
                    <form
                      class="detail-row__form bot-instructions"
                      onSubmit={(event) => {
                        event.preventDefault();
                        void saveInstructions();
                      }}
                    >
                      <textarea
                        class="input"
                        name="bot_instructions"
                        aria-label={t("bot.info.instructions")}
                        rows={4}
                        value={draft().instructions}
                        disabled={props.busy}
                        onInput={(event) => patch({ instructions: event.currentTarget.value })}
                      />
                      <button
                        class="btn btn--primary"
                        type="submit"
                        disabled={props.busy || !instructionsChanged()}
                      >
                        {props.busy
                          ? t("bot.info.instructions.saving")
                          : t("bot.info.instructions.save")}
                      </button>
                    </form>
                  </Show>
                </section>

                <section class="bot-section" aria-label={t("bot.section.access")}>
                  <h2 class="bot-section__title">{t("bot.section.access")}</h2>
                  <div class="detail-list">
                    {/* The owner edits who may use the Bot; another User the
                          Bot is shared with reads the same answer as text. */}
                    <Show
                      when={isOwner()}
                      fallback={
                        <Row label={t("bot.access.mode")}>
                          <span>{accessLabel(bot().access)}</span>
                        </Row>
                      }
                    >
                      <div class="bot-form">
                        <Show when={draft().access.kind !== "owner_only"}>
                          <p class="detail-row__note">{t("bot.access.note")}</p>
                        </Show>
                        <Row label={t("bot.access.mode")}>
                          <div
                            class="bot-access__radios"
                            role="radiogroup"
                            aria-label={t("bot.access.mode")}
                          >
                            <For each={ACCESS_CHOICES}>
                              {(choice) => (
                                <label class="bot-access__choice">
                                  <input
                                    type="radio"
                                    name="bot_access"
                                    value={choice.value}
                                    checked={draft().access.kind === choice.value}
                                    disabled={props.busy}
                                    onChange={() => setAccess(choice.value)}
                                  />
                                  <span class="bot-access__label">{t(choice.label)}</span>
                                </label>
                              )}
                            </For>
                          </div>
                        </Row>
                        <Show when={draft().access.kind === "named"}>
                          <div class="detail-list">
                            <span class="field__label">{t("bot.access.named.pick")}</span>
                            <Show
                              when={nameable().length > 0}
                              fallback={<p class="rows__empty">{t("bot.access.named.empty")}</p>}
                            >
                              <div class="rows">
                                <For each={nameable()}>
                                  {(user) => (
                                    <label class="check">
                                      <input
                                        type="checkbox"
                                        name={`access_user_${user.id}`}
                                        checked={namedUsers().includes(user.id)}
                                        disabled={props.busy}
                                        onChange={() => toggleNamed(user.id)}
                                      />
                                      <span>{user.display_name}</span>
                                    </label>
                                  )}
                                </For>
                              </div>
                            </Show>
                          </div>
                        </Show>
                        <div class="bot-section__foot">
                          <button
                            class="btn btn--primary"
                            type="button"
                            disabled={
                              props.busy ||
                              !accessChanged() ||
                              (draft().access.kind === "named" && namedUsers().length === 0)
                            }
                            onClick={() => void saveAccess()}
                          >
                            {props.busy ? t("bot.access.saving") : t("bot.access.save")}
                          </button>
                        </div>
                        {/* W96: opening a Bot on a Local Computer to other
                              Users carries the machine risk, and the record
                              cannot limit what they make it do there. */}
                        <Show when={sharingRisk()}>
                          <p class="bot-section__note">
                            {t("bot.access.risk", { owner: props.account.display_name })}
                          </p>
                        </Show>
                      </div>
                    </Show>
                    <Row
                      label={t("bot.response.group")}
                      note={t("bot.response.note")}
                      inline={isOwner()}
                    >
                      <Show
                        when={isOwner()}
                        fallback={<span>{responseLabel(bot().response_mode ?? "mentions")}</span>}
                      >
                        <SegmentedControl<ResponseMode>
                          label={t("bot.response.group")}
                          value={draft().responseMode}
                          disabled={props.busy}
                          items={[
                            { value: "mentions", label: t("bot.response.mentions") },
                            { value: "all", label: t("bot.response.all") },
                          ]}
                          onChange={(next) => void chooseResponseMode(next)}
                        />
                      </Show>
                    </Row>
                    {/* The skills and MCP servers are the owner's library reads,
                        so another User sees no rows that would say nothing. */}
                    <Show when={isOwner()}>
                      <Row label={t("bot.info.skills")}>
                        <Show
                          when={skillNames().length > 0}
                          fallback={<span>{t("bot.info.skills.none")}</span>}
                        >
                          <span>{skillNames().join(", ")}</span>
                        </Show>
                      </Row>
                      <Row label={t("bot.info.mcps")}>
                        <Show
                          when={mcpNames().length > 0}
                          fallback={<span>{t("bot.info.mcps.none")}</span>}
                        >
                          <span>{mcpNames().join(", ")}</span>
                        </Show>
                      </Row>
                      <button class="link-btn" type="button" onClick={props.onManagePlugins}>
                        {t("plugins.managePlugins")}
                      </button>
                    </Show>
                  </div>
                </section>
                <Show when={isOwner()}>
                  <section
                    class="bot-section bot-section--danger"
                    aria-label={t("bot.delete.section")}
                  >
                    <div class="detail-list">
                      <Row label={t("bot.delete.section")} note={t("bot.delete.note")}>
                        <button
                          class="btn btn--danger"
                          type="button"
                          disabled={props.busy}
                          onClick={props.onRequestDelete}
                        >
                          {t("bot.delete.action")}
                        </button>
                      </Row>
                    </div>
                  </section>
                </Show>
              </div>

              <div
                class="bot-tabpanel"
                role="tabpanel"
                id="bot-tabpanel-rules"
                aria-labelledby="bot-tab-rules"
                hidden={tab() !== "rules"}
              >
                <RulesTab
                  bot={bot}
                  computers={() => props.computers}
                  isOwner={isOwner}
                  rules={() => props.rules}
                  memories={() => props.memories}
                  hosted={hosted}
                  busy={() => props.busy}
                  effect={() => draft().effect}
                  tool={() => draft().tool}
                  command={() => draft().command}
                  path={() => draft().path}
                  patch={patch}
                  addRule={addRule}
                  onRuleRemove={props.onRuleRemove}
                  onMemorySave={props.onMemorySave}
                  onMemoryRemove={props.onMemoryRemove}
                />
              </div>

              <div
                class="bot-tabpanel"
                role="tabpanel"
                id="bot-tabpanel-library"
                aria-labelledby="bot-tab-library"
                hidden={tab() !== "library"}
              >
                {/* The Library is read when the tab opens, so a panel the
                    reader is not looking at asks the Space for nothing. */}
                <Show when={tab() === "library"}>
                  <BotLibrary
                    bot={bot()}
                    account={props.account}
                    commands={props.commands}
                    pageEvents={props.pageEvents}
                    fileEvents={props.fileEvents}
                    onOpenPage={openLibraryPage}
                  />
                </Show>
              </div>

              <Show when={props.standing.supported}>
                <div
                  class="bot-tabpanel"
                  role="tabpanel"
                  id="bot-tabpanel-standing"
                  aria-labelledby="bot-tab-standing"
                  hidden={tab() !== "standing"}
                >
                  <Show when={tab() === "standing"}>
                    <BotStandingWork
                      bot={bot()}
                      account={props.account}
                      users={props.users}
                      standing={props.standing}
                      onLoad={props.onStandingLoad}
                      onHistory={props.onStandingHistory}
                      onPause={props.onStandingPause}
                      onRun={props.onStandingRun}
                      onRemove={props.onStandingRemove}
                      onEdit={props.onStandingEdit}
                    />
                  </Show>
                </div>
              </Show>
            </div>
          </>
        )}
      </Show>

      {/* A Page opened from the Library keeps the viewer the Chat uses: full
          screen over the panel, closed back to the Library. */}
      <Show when={openPage()}>
        {(page) => (
          <PageViewer
            page={page()}
            commands={props.commands}
            account={props.account}
            users={props.users}
            pageEvents={props.pageEvents}
            onClose={closeLibraryPage}
          />
        )}
      </Show>
    </section>
  );
}
