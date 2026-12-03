import { createSignal, createTrackedEffect, For, onSettled, Show, untrack } from "solid-js";
import type {
  Account,
  Bot,
  BotAccess,
  ChatStatus,
  Commands,
  Computer,
  McpServer,
  MemoryEntry,
  MemoryKind,
  MemoryList,
  MemoryScope,
  Model,
  NotificationScope,
  Provider,
  ResponseMode,
  Rule,
  RunActivity,
  Skill,
  StandingWorkView,
  ThinkingLevel,
  User,
} from "@/shared/api";
import { formatBytes } from "@/shared/api";
import { type MessageKey, t } from "@/shared/i18n";
import { dateTimeLabel } from "@/shared/lib/format";
import { hasUsage } from "@/shared/lib/usage";
import BotAvatar from "@/shared/ui/BotAvatar";
import Icon from "@/shared/ui/Icon";
import UsageCounts from "@/shared/ui/UsageCounts";
import { computerKind, computerSharing } from "../model/computer";
import { createNotificationMuteToggle } from "../model/notifications";
import type { StandingWorkState } from "../model/standing";
import BotLibrary from "./BotLibrary";
import BotModelPicker from "./BotModelPicker";
import BotStandingWork from "./BotStandingWork";
import DeleteBotDialog from "./DeleteBotDialog";
import PageViewer from "./PageViewer";

// The sections of the Bot's details, in the order the tabs show them.
// Activity says what it is doing, Computer where it works and what it may do
// there, Info who and what it is, and Rules & memory the rules and memory it
// holds. Library is what the Bot made: its Pages and the Files it delivered.
// Standing work is the schedules and Watchers the current protocol adds.
const BASE_TABS = ["activity", "computer", "info", "rules", "library"] as const;
type Tab = (typeof BASE_TABS)[number] | "standing";

// How much thought a Model can give, cheapest first.
const LEVELS: ThinkingLevel[] = ["off", "minimal", "low", "medium", "high", "max"];

// The levels a Model offered before `off` existed. A Space that sends no
// mapping keeps reading them, and only such a Space refuses `off`.
const LEGACY_LEVELS: ThinkingLevel[] = ["minimal", "low", "medium", "high", "max"];

// The tools every Bot has. A rule names one of these, so the panel offers the
// set the execution side runs rather than a name it would refuse.
const TOOLS = ["shell", "read_file", "write_file", "list_files"];

// The kinds of memory entry, in the order the panel groups them: the lasting
// rules first, then the notes the Bot keeps for itself.
const KINDS: MemoryKind[] = ["rule", "note"];

// The scopes a memory entry applies in, in the order the panel groups them: the
// owner's Chats, one User's Chat, and the Group where it was learned.
const SCOPES: MemoryScope[] = ["owner", "user", "group"];

// The Bot's Usage groups, in the contract's order. Each keeps all five counters,
// including zeroes, so an empty week is not mistaken for a missing row.
const USAGE_GROUPS: { key: "total" | "last_7_days" | "last_30_days"; label: MessageKey }[] = [
  { key: "total", label: "bot.activity.usage.total" },
  { key: "last_7_days", label: "bot.activity.usage.last7" },
  { key: "last_30_days", label: "bot.activity.usage.last30" },
];

function hasBotUsage(usage: Bot["usage"]): boolean {
  return (
    usage.since !== null &&
    (hasUsage(usage.total) || hasUsage(usage.last_7_days) || hasUsage(usage.last_30_days))
  );
}

// What the panel holds while the User works on it. A draft only clears when
// another Bot is opened, so a refresh never takes what the User typed.
interface Draft {
  name: string;
  // The Model the Bot uses; empty means the Space's default.
  model: string;
  thinking: string;
  grant: string;
  // The Computer a move would send the Bot to.
  target: string;
  effect: Rule["effect"];
  tool: string;
  command: string;
  path: string;
  // The destructive action the User armed with a first press.
  armedReset: boolean;
  armedMove: boolean;
  // The access the owner is editing toward.
  access: BotAccess;
  // How the Bot answers unaddressed Group Messages.
  responseMode: ResponseMode;
  // The risk is on screen and waits for the User's answer.
  armedFull: boolean;
  // What the full access switch shows while its write is on its way, or null
  // when it shows what the Space holds.
  fullWanted: boolean | null;
}

// The Model the Space uses by default, when the catalog names one.
function defaultModel(models: Model[]): Model | undefined {
  return models.find((model) => model.is_default);
}

// The thinking levels a Model accepts, cheapest first.
//
// A Model with a mapping accepts exactly the levels it lists, so `off` is
// offered only where the mapping includes it. A Space written before mappings
// sends a level list instead, or an empty one for every level.
function accepted(model: Model | undefined): ThinkingLevel[] {
  if (!model?.thinks) return [];
  if (model.thinking !== undefined && model.thinking !== null) {
    return model.thinking.levels.map((option) => option.level);
  }
  return model.thinking_levels.length === 0 ? LEGACY_LEVELS : model.thinking_levels;
}

// The level a Model accepts that sits closest to the one the Bot already holds,
// so a Model that thinks less keeps working near where the User left it. A level
// the Model accepts outright stays as it is.
function nearestLevel(levels: ThinkingLevel[], want: string): ThinkingLevel | undefined {
  const held = levels.find((level) => level === want);
  if (held !== undefined) return held;
  const at = LEVELS.indexOf(want as ThinkingLevel);
  if (at < 0) return levels[0];
  let best: ThinkingLevel | undefined;
  let gap = Number.POSITIVE_INFINITY;
  for (const level of levels) {
    const next = Math.abs(LEVELS.indexOf(level) - at);
    if (next < gap) {
      best = level;
      gap = next;
    }
  }
  return best;
}

// The Model the Bot works with: its own, else the Space's default.
function inUse(models: Model[], model: string): Model | undefined {
  if (model !== "") return models.find((known) => known.id === model);
  return defaultModel(models);
}

// Two Computers can share a default name. Only then does the target carry its
// full id, which is unique; a unique name stays as it is.
function targetLabel(computer: Computer, targets: Computer[]): string {
  const sameName = targets.filter((known) => known.name === computer.name).length;
  return sameName > 1 ? `${computer.name} · ${computer.id}` : computer.name;
}

// How one plan entry stands, in the reader's language.
function planStateOf(state: RunActivity["plan"][number]["state"]): string {
  if (state === "done") return t("chat.activity.plan.done");
  if (state === "doing") return t("chat.activity.plan.doing");
  return t("chat.activity.plan.pending");
}

// How one tool action ended, in the reader's language.
function actionStateOf(status: RunActivity["actions"][number]["status"]): string {
  if (status === "running") return t("chat.activity.running");
  if (status === "succeeded") return t("chat.activity.succeeded");
  if (status === "failed") return t("chat.activity.failed");
  return t("chat.activity.unknown");
}

function draftOf(bot: Bot | null): Draft {
  const model = bot?.model ?? "";
  // A Bot that names no level follows the Space's, so the draft holds none too:
  // filling it in here would name a level the Bot never chose.
  const thinking = bot?.thinking ?? "";
  return {
    name: bot?.name ?? "",
    model,
    thinking,
    grant: "",
    target: "",
    effect: "ask",
    tool: "",
    command: "",
    path: "",
    access: bot?.access ?? { kind: "owner_only" },
    responseMode: bot?.response_mode ?? "mentions",
    armedReset: false,
    armedMove: false,
    armedFull: false,
    fullWanted: null,
  };
}

// One row of the details: a label, the explanation the User reads once, and the
// value or control the row is about. The panel never puts a card in a card, so
// a row is a hairline-separated line rather than a raised block.
function Row(props: { label: string; note?: string; children: unknown }) {
  return (
    <div class="detail-row">
      <div class="detail-row__head">
        <span class="detail-row__label">{props.label}</span>
        <Show when={props.note}>
          <span class="detail-row__note">{props.note}</span>
        </Show>
      </div>
      <div class="detail-row__value">{props.children as never}</div>
    </div>
  );
}

interface BotPanelProps {
  account: Account;
  // The command transport and the record counters the Library reads through.
  commands: Commands;
  pageEvents: number;
  fileEvents: number;
  bot: Bot | null;
  computer: Computer | null;
  // The Computers this Space knows, which is where a Bot may move.
  computers: Computer[];
  models: Model[];
  // The Providers those Models belong to, so the Model chooser groups by them.
  providers: Provider[];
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
  onPrimaryBot: (bot: string | null) => Promise<boolean>;
  onManageBots: (on: boolean) => Promise<boolean>;
  // Changes who else may use the Bot. Only the owner's page offers it.
  onAccess: (access: BotAccess) => void | Promise<unknown>;
  onResponseMode: (mode: ResponseMode) => Promise<boolean>;
  onDelete: () => Promise<string | null>;
  onModel: (model: string | null, thinking: ThinkingLevel | null) => Promise<boolean>;
  onGrantAdd: (path: string) => void | Promise<void>;
  onGrantRemove: (path: string) => void | Promise<void>;
  onFullAccess: (on: boolean) => void | Promise<void>;
  onMove: (computer: string) => void | Promise<void>;
  onReset: () => void | Promise<void>;
  onRuleAdd: (rule: {
    effect: Rule["effect"];
    tool: string;
    command_prefix: string | null;
    path_prefix: string | null;
  }) => void | Promise<void>;
  onRuleRemove: (rule: string) => void | Promise<void>;
  onMemoryRemove: (memory: string) => void | Promise<void>;
  // The Standing work tab reads and changes the record through the runtime.
  standing: StandingWorkState;
  onStandingLoad: () => void;
  onStandingHistory: (work: string) => void;
  onStandingPause: (work: string, paused: boolean) => void;
  onStandingRun: (work: string) => void;
  onStandingRemove: (work: string) => void;
  onStandingEdit: (work: StandingWorkView, field: "schedule" | "prompt") => void;
  // The signed-in User's per-Bot notification mute, shared with every entry.
  notificationBusy: (scope: NotificationScope) => boolean;
  notificationMuted: (scope: NotificationScope) => boolean;
  onNotificationMute: (scope: NotificationScope, muted: boolean) => Promise<boolean>;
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
  const [confirmDelete, setConfirmDelete] = createSignal(false);
  const [settingsError, setSettingsError] = createSignal<"primary" | "manage" | null>(null);
  // The switch shows the User's answer until the Space's projection answers,
  // so a refused write returns to the value the Bot really has.
  const [pendingPrimary, setPendingPrimary] = createSignal<boolean | null>(null);
  const [pendingManage, setPendingManage] = createSignal<boolean | null>(null);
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
    setPendingPrimary(null);
    setPendingManage(null);
    if (!props.standing.supported) setTab("activity");
  });

  // The panel takes focus when it opens, so a keyboard reader lands in the
  // details rather than behind them; the Chat's name takes it back on close.
  let root: HTMLElement | undefined;
  onSettled(() => root?.focus());

  const patch = (write: Partial<Draft>) => setDraft((current) => ({ ...current, ...write }));
  // A Hosted Computer works only in its own Workspace, so it takes no grant and
  // no full access.
  const hosted = () => props.computer?.kind !== "local";
  // What this Computer's daemon allows. A Space that names no capability leaves
  // the control off: an unnamed capability is one the panel does not offer, so a
  // Windows Computer never opens a grant it would refuse.
  const grantsOpen = () => (props.computer?.supports_grants ?? false) === true;
  const fullOpen = () => (props.computer?.supports_full_access ?? false) === true;
  // The switch shows the Bot's own state, or what the User just asked for while
  // that write is on its way: a switch that snapped back would say the press did
  // nothing. The Space's answer puts it back on what the Space holds.
  const fullOn = () => draft().fullWanted ?? props.bot?.full_access ?? false;
  const renamed = () => {
    const name = draft().name.trim();
    return name !== "" && name !== (props.bot?.name ?? "");
  };
  const ruleReady = () => draft().tool !== "";
  // The other Computers this User owns, which is where a Bot may move. A move
  // works between Hosted and Local Computers in either direction, so the list
  // names every one of them.
  const targets = () => props.computers.filter((known) => known.id !== props.computer?.id);
  const chosen = () => inUse(props.models, draft().model);
  const levels = () => accepted(chosen());
  const hasDefault = () => props.models.some((model) => model.is_default);
  const modelGone = () =>
    draft().model !== "" && !props.models.some((known) => known.id === draft().model);
  const needsDefault = () => draft().model === "" && !hasDefault();

  function kindLabel(): string {
    if (props.computer === null) return t("common.loading");
    return computerKind(props.computer);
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

  async function setPrimary(on: boolean) {
    const known = props.bot;
    if (!known || props.busy) return;
    setSettingsError(null);
    setPendingPrimary(on);
    const saved = await props.onPrimaryBot(on ? known.id : null);
    setPendingPrimary(null);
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

  function responseChanged(): boolean {
    return draft().responseMode !== (props.bot?.response_mode ?? "mentions");
  }

  async function saveResponseMode() {
    if (props.busy || !responseChanged()) return;
    const wanted = draft().responseMode;
    const saved = await props.onResponseMode(wanted);
    if (!saved) patch({ responseMode: props.bot?.response_mode ?? "mentions" });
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

  // Sharing a Bot on a Local Computer tells the owner the machine risk: the
  // people who may use the Bot make it act on that machine and approve those
  // actions themselves.
  const sharingRisk = () =>
    isOwner() && props.computer?.kind === "local" && draft().access.kind !== "owner_only";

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
    if (model !== undefined) return model.name;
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
    return bot.thinking === null ? t("bot.model.default") : t(`level.${bot.thinking}`);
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

  // What the Chat shows the Bot doing: the Run's own word, and why it failed.
  const runStatus = (): string => {
    if (props.status === "working") return t("chat.working");
    if (props.status === "waiting") return t("roster.waiting");
    if (props.status === "failed") return t("chat.failed");
    return t("bot.activity.status.idle");
  };
  // The plan the Run holds, and how far it has come.
  const plan = () => props.activity?.plan ?? [];
  const done = () => plan().filter((entry) => entry.state === "done").length;
  // The tools the Run used, each named once, in the order it used them.
  const tools = () => {
    const names: string[] = [];
    for (const action of props.activity?.actions ?? []) {
      if (!names.includes(action.tool)) names.push(action.tool);
    }
    return names;
  };
  // Why the Run failed: its own reason, else the last action that failed.
  const failure = () => {
    if (props.activity?.error) return props.activity.error;
    const failed = (props.activity?.actions ?? []).filter((action) => action.status === "failed");
    return failed.length > 0 ? (failed[failed.length - 1]?.error ?? null) : null;
  };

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

  async function grant() {
    const path = draft().grant.trim();
    if (path === "" || props.busy) return;
    await props.onGrantAdd(path);
    patch({ grant: "" });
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

  async function addRule() {
    if (!ruleReady() || props.busy) return;
    await props.onRuleAdd({
      effect: draft().effect,
      tool: draft().tool.trim(),
      command_prefix: draft().command.trim() === "" ? null : draft().command.trim(),
      path_prefix: draft().path.trim() === "" ? null : draft().path.trim(),
    });
    patch({ tool: "", command: "", path: "" });
  }

  // The name behind the identifier a rule stores: the Space's read adds it,
  // and a rule whose skill or server left its library falls back to the
  // identifier rather than showing a name the panel made up.
  function skillName(rule: Rule): string {
    return rule.skill_name ?? rule.skill ?? "";
  }

  // What one rule covers, in the record's words. A rule that names a call the
  // Space answers says which skill or server it covers, so two rules for the
  // same tool are told apart.
  function scope(rule: Rule): string {
    const parts: string[] = [];
    if (rule.skill) parts.push(t("bot.rules.scope.skill", { skill: skillName(rule) }));
    if (rule.script) parts.push(t("bot.rules.scope.script", { script: rule.script }));
    if (rule.server) {
      parts.push(
        t("bot.rules.scope.server", {
          server: rule.server_name ?? rule.server,
          tool: rule.tool,
        }),
      );
    }
    if (rule.command_prefix) parts.push(t("approval.scope.shell", { prefix: rule.command_prefix }));
    if (rule.path_prefix) parts.push(t("approval.scope.files", { path: rule.path_prefix }));
    return parts.length === 0 ? t("bot.rules.scope.all", { tool: rule.tool }) : parts.join(" · ");
  }

  // What a rule's Remove control names. A rule that covers one skill's script
  // or one server's tool says which one, so its control is not one of two
  // alike.
  function removeLabel(rule: Rule): string {
    if (rule.skill) {
      return rule.script === undefined || rule.script === null
        ? t("bot.rules.remove", { tool: skillName(rule) })
        : t("bot.rules.remove.skill", { skill: skillName(rule), script: rule.script });
    }
    if (rule.server) {
      return t("bot.rules.remove.server", {
        server: rule.server_name ?? rule.server,
        tool: rule.tool,
      });
    }
    // A command or path rule is named by what it covers, not only by its tool:
    // two shell rules for different commands are two different rules.
    if (rule.command_prefix || rule.path_prefix)
      return t("bot.rules.remove", { tool: scope(rule) });
    return t("bot.rules.remove", { tool: rule.tool });
  }

  // The entries of one kind and scope, and the bytes that kind holds against
  // its limit: the limit belongs to the kind, not to a scope inside it.
  const scopedOf = (kind: MemoryKind, scope: MemoryScope) =>
    props.memories.entries.filter((entry) => entry.kind === kind && entry.scope === scope);
  const usedOf = (kind: MemoryKind) => props.memories.used[kind] ?? 0;
  const limitOf = (kind: MemoryKind) => props.memories.limits[kind] ?? 0;

  // Who wrote one entry: the Bot for a note, and the owner or another User
  // whose words gave a rule.
  function authorOf(entry: MemoryEntry): string {
    if (entry.author_bot) return t("bot.memory.author.bot");
    if (entry.author === props.bot?.owner) return t("bot.memory.author.owner");
    return t("bot.memory.author.user");
  }

  // What wrote one entry: the Message, run, or command the record names.
  function sourceOf(entry: MemoryEntry): string {
    return t(`bot.memory.source.${entry.source_kind}`, { source: entry.source });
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
          class="page__back"
          type="button"
          onClick={props.onClose}
          aria-label={t("common.back")}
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
                        <span class="chat__dot" />
                        <span
                          class={computer().online ? "state-text state-text--online" : "state-text"}
                        >
                          {computer().online ? t("chat.online") : t("chat.offline")}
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
                      class={`bot-panel__tab${tab() === name ? " is-active" : ""}`}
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
                      {t(`bot.tab.${name}`)}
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
                <section class="bot-section" aria-label={t("bot.activity.section.run")}>
                  <h2 class="bot-section__title">{t("bot.activity.section.run")}</h2>
                  <div class="detail-list">
                    <Row label={t("bot.activity.status")}>
                      <span class={`bot-status bot-status--${props.status}`}>{runStatus()}</span>
                    </Row>
                    <Row label={t("bot.activity.computer")}>
                      <span>{props.computer?.name ?? t("common.loading")}</span>
                    </Row>
                    <Show when={plan().length > 0}>
                      <Row label={t("bot.activity.plan")}>
                        <span>
                          {t("chat.activity.progress", { done: done(), total: plan().length })}
                        </span>
                      </Row>
                    </Show>
                    <Show when={failure()}>
                      {(reason) => (
                        <Row label={t("bot.activity.failure")}>
                          <span class="bot-status bot-status--failed">{reason()}</span>
                        </Row>
                      )}
                    </Show>
                  </div>
                </section>

                <Show when={plan().length > 0}>
                  <section class="bot-section" aria-label={t("bot.activity.plan")}>
                    <h2 class="bot-section__title">{t("bot.activity.plan")}</h2>
                    <ol class="bot-plan">
                      <For each={plan()}>
                        {(entry) => (
                          <li class={`bot-plan__entry bot-plan__entry--${entry.state}`}>
                            <span class="bot-plan__mark" aria-hidden="true">
                              <Show when={entry.state === "done"}>
                                <Icon name="check" size="sm" />
                              </Show>
                            </span>
                            <span class="bot-plan__title">{entry.title}</span>
                            <span class="bot-plan__state">{planStateOf(entry.state)}</span>
                          </li>
                        )}
                      </For>
                    </ol>
                  </section>
                </Show>

                <Show when={tools().length > 0}>
                  <section class="bot-section" aria-label={t("bot.activity.tools")}>
                    <h2 class="bot-section__title">{t("bot.activity.tools")}</h2>
                    <div class="detail-list">
                      <For each={props.activity?.actions ?? []}>
                        {(action) => (
                          <Row
                            label={action.tool}
                            note={t("chat.activity.step", { count: action.step })}
                          >
                            <span>{actionStateOf(action.status)}</span>
                          </Row>
                        )}
                      </For>
                    </div>
                  </section>
                </Show>

                <Show when={props.status === "idle" && plan().length === 0}>
                  <div class="side-empty bot-panel__empty">
                    <p class="side-empty__title">{t("bot.activity.empty.title")}</p>
                    <p class="side-empty__text">{t("bot.activity.empty.text")}</p>
                  </div>
                </Show>

                <section class="bot-section bot-usage" aria-label={t("usage.title")}>
                  <h2 class="bot-section__title">{t("usage.title")}</h2>
                  <Show when={bot().usage.since}>
                    {(since) => (
                      <p class="bot-section__note">
                        {t("bot.activity.usage.coverage", { time: dateTimeLabel(since()) })}
                      </p>
                    )}
                  </Show>
                  <Show
                    when={hasBotUsage(bot().usage)}
                    fallback={<p class="rows__empty">{t("bot.activity.usage.empty")}</p>}
                  >
                    <div class="bot-usage__groups">
                      <For each={USAGE_GROUPS}>
                        {(group) => (
                          <section
                            class="bot-usage__group"
                            aria-labelledby={`bot-usage-${group.key}`}
                          >
                            <h3 class="bot-section__sub" id={`bot-usage-${group.key}`}>
                              {t(group.label)}
                            </h3>
                            <UsageCounts usage={bot().usage[group.key]} />
                          </section>
                        )}
                      </For>
                    </div>
                  </Show>
                </section>
              </div>

              <div
                class="bot-tabpanel"
                role="tabpanel"
                id="bot-tabpanel-computer"
                aria-labelledby="bot-tab-computer"
                hidden={tab() !== "computer"}
              >
                <section class="bot-section" aria-label={t("bot.section.computer")}>
                  <h2 class="bot-section__title">{t("bot.section.computer")}</h2>
                  <div class="detail-list">
                    <Row label={t("bot.computer.name")}>
                      <span>{props.computer?.name ?? t("common.loading")}</span>
                    </Row>
                    <Row label={t("bot.computer.kind")}>
                      <span>{kindLabel()}</span>
                    </Row>
                    <Row label={t("bot.computer.sharing")}>
                      <span>
                        {props.computer === null
                          ? t("common.loading")
                          : computerSharing(props.computer.sharing)}
                      </span>
                    </Row>
                    <Row label={t("bot.computer.status")}>
                      <span>
                        {props.computer === null
                          ? t("common.loading")
                          : props.computer.online
                            ? t("chat.online")
                            : t("chat.offline")}
                      </span>
                    </Row>
                    <Show when={(props.computer?.workspace ?? "") !== ""}>
                      <Row label={t("bot.computer.workspace")}>
                        <span class="mono">{props.computer?.workspace}</span>
                      </Row>
                    </Show>
                    <Show when={props.computer?.space}>
                      <Row label={t("bot.computer.space")}>
                        <span>{t("bot.computer.space.yes")}</span>
                      </Row>
                    </Show>
                  </div>

                  <Show when={hosted()}>
                    <p class="bot-section__note">{t("bot.computer.hostedNote")}</p>
                  </Show>

                  {/* Only the owner moves the Bot or resets its Computer. */}
                  <Show when={isOwner()}>
                    <div class="detail-list">
                      <Row label={t("bot.computer.move")} note={t("bot.computer.move.hint")}>
                        <div class="field-row field-row--action">
                          <select
                            class="input"
                            name="move_target"
                            aria-label={t("bot.computer.move.choose")}
                            disabled={props.busy || targets().length === 0}
                            value={draft().target}
                            onChange={(event) =>
                              patch({ target: event.currentTarget.value, armedMove: false })
                            }
                          >
                            <option value="">{t("bot.computer.move.choose")}</option>
                            <For each={targets()}>
                              {(target) => (
                                <option value={target.id}>{targetLabel(target, targets())}</option>
                              )}
                            </For>
                          </select>
                          <button
                            class={`btn ${draft().armedMove ? "btn--danger" : "btn--quiet"}`}
                            type="button"
                            disabled={props.busy || draft().target === ""}
                            onClick={() => void move()}
                          >
                            <Icon name="repeat" size="sm" />
                            {draft().armedMove
                              ? t("bot.computer.move.armed")
                              : t("bot.computer.move")}
                          </button>
                        </div>
                        <Show when={targets().length === 0}>
                          <span class="field__hint">{t("bot.computer.move.none")}</span>
                        </Show>
                        <Show when={draft().armedMove}>
                          <span class="field__hint" role="status">
                            {t("bot.computer.move.armed")}
                          </span>
                        </Show>
                      </Row>
                      <Show when={hosted() && !props.computer?.space}>
                        <Row label={t("bot.computer.reset")} note={t("bot.computer.reset.hint")}>
                          <button
                            class={`btn ${draft().armedReset ? "btn--danger" : "btn--quiet"}`}
                            type="button"
                            disabled={props.busy}
                            onClick={() => void reset()}
                          >
                            <Icon name="repeat" size="sm" />
                            {draft().armedReset
                              ? t("bot.computer.reset.armed")
                              : t("bot.computer.reset")}
                          </button>
                        </Row>
                      </Show>
                    </div>
                  </Show>
                </section>

                {/* What the Bot may write is the owner's machine configuration:
                    a User it is shared with never reads or changes it. */}
                <Show when={isOwner()}>
                  <section class="bot-section" aria-label={t("bot.computer.what")}>
                    <h2 class="bot-section__title">{t("bot.computer.what")}</h2>

                    <Show
                      when={!hosted()}
                      fallback={<p class="bot-section__note">{t("bot.fullAccess.hosted")}</p>}
                    >
                      <div class="detail-list">
                        <Show when={fullOpen() || bot().full_access}>
                          <Row label={t("bot.fullAccess.label")} note={t("bot.fullAccess.note")}>
                            <label class="check">
                              <input
                                type="checkbox"
                                name="full_access"
                                checked={fullOn()}
                                disabled={props.busy}
                                onChange={(event) => {
                                  // Turning it on asks first, and only where this
                                  // Computer's daemon allows it. Turning it off never
                                  // asks: what is on can always go off.
                                  if (event.currentTarget.checked) {
                                    if (fullOpen()) patch({ armedFull: true, fullWanted: true });
                                  } else {
                                    void fullAccess(false);
                                  }
                                }}
                              />
                              <span>
                                {bot().full_access
                                  ? t("bot.fullAccess.on")
                                  : t("bot.fullAccess.off")}
                              </span>
                            </label>
                          </Row>
                        </Show>
                        <Show when={!fullOpen() && !bot().full_access}>
                          <Row label={t("bot.fullAccess.label")}>
                            <span class="bot-section__note">{t("bot.access.machine")}</span>
                          </Row>
                        </Show>
                      </div>

                      <Show when={draft().armedFull}>
                        <div class="risk">
                          <p class="risk__text">{t("bot.fullAccess.risk")}</p>
                          <div class="risk__actions">
                            <button
                              class="btn btn--primary"
                              type="button"
                              disabled={props.busy}
                              onClick={() => void fullAccess(true)}
                            >
                              {t("bot.fullAccess.confirm")}
                            </button>
                            <button
                              class="btn btn--quiet"
                              type="button"
                              onClick={() => patch({ armedFull: false, fullWanted: null })}
                            >
                              {t("common.cancel")}
                            </button>
                          </div>
                        </div>
                      </Show>

                      <h3 class="bot-section__sub">{t("bot.folders.title")}</h3>
                      <Show
                        when={bot().grants.length > 0}
                        fallback={<p class="rows__empty">{t("bot.folders.empty")}</p>}
                      >
                        <div class="rows">
                          <For each={bot().grants}>
                            {(path) => (
                              <div class="row">
                                <Icon name="folder" size="sm" />
                                <span class="row__text mono">{path}</span>
                                <button
                                  class="row__remove"
                                  type="button"
                                  aria-label={t("bot.folders.remove", { path })}
                                  title={t("bot.folders.remove", { path })}
                                  disabled={props.busy}
                                  onClick={() => void props.onGrantRemove(path)}
                                >
                                  <Icon name="x" size="sm" />
                                </button>
                              </div>
                            )}
                          </For>
                        </div>
                      </Show>
                      <Show
                        when={grantsOpen()}
                        fallback={<p class="bot-section__note">{t("bot.access.machine")}</p>}
                      >
                        <form
                          class="field"
                          onSubmit={(event) => {
                            event.preventDefault();
                            void grant();
                          }}
                        >
                          <span class="field__label">{t("bot.folders.add")}</span>
                          <div class="field-row">
                            <input
                              class="input mono"
                              name="grant_path"
                              aria-label={t("bot.folders.add")}
                              placeholder={t("bot.folders.placeholder")}
                              value={draft().grant}
                              onInput={(event) => patch({ grant: event.currentTarget.value })}
                            />
                            <button
                              class="btn btn--quiet"
                              type="submit"
                              disabled={props.busy || draft().grant.trim() === ""}
                            >
                              {props.busy ? t("bot.folders.adding") : t("common.add")}
                            </button>
                          </div>
                          <span class="field__hint">{t("bot.folders.hint")}</span>
                        </form>
                      </Show>
                    </Show>
                  </section>
                </Show>
              </div>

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
                    <Row label={t("bot.info.picture")} note={t("bot.info.picture.note")}>
                      <BotAvatar
                        name={bot().name}
                        size="sm"
                        shape={bot().picture?.shape}
                        colour={bot().picture?.colour}
                        value={bot().picture?.value ?? undefined}
                      />
                    </Row>
                    <Row label={t("bot.info.owner")} note={t("bot.info.owner.note")}>
                      <span>{ownerName()}</span>
                    </Row>
                    <Show when={isOwner()}>
                      <Row label={t("bot.primary.label")} note={t("bot.primary.note")}>
                        <label class="check">
                          <input
                            type="checkbox"
                            name="bot_primary"
                            aria-label={t("bot.primary.label")}
                            checked={pendingPrimary() ?? bot().primary === true}
                            disabled={props.busy}
                            onChange={(event) => void setPrimary(event.currentTarget.checked)}
                          />
                        </label>
                        <Show when={settingsError() === "primary"}>
                          <p class="field__error" role="alert">
                            {t("bot.primary.error")}
                          </p>
                        </Show>
                      </Row>
                      <Row label={t("bot.manage.label")} note={t("bot.manage.note")}>
                        <label class="check">
                          <input
                            type="checkbox"
                            name="bot_manage_bots"
                            aria-label={t("bot.manage.label")}
                            checked={pendingManage() ?? bot().manage_bots}
                            disabled={props.busy}
                            onChange={(event) => void setManageBots(event.currentTarget.checked)}
                          />
                        </label>
                        <Show when={settingsError() === "manage"}>
                          <p class="field__error" role="alert">
                            {t("bot.manage.error")}
                          </p>
                        </Show>
                      </Row>
                    </Show>
                    <Row label={t("notify.bot.label")} note={t("notify.bot.note")}>
                      <label class="check">
                        <input
                          type="checkbox"
                          name="bot_notifications"
                          aria-label={t("notify.bot.switch", { name: bot().name })}
                          checked={botNotifications.muted()}
                          disabled={botNotifications.busy()}
                          onChange={() => void botNotifications.toggle()}
                        />
                        <span>
                          {botNotifications.muted()
                            ? t("notify.scope.muted")
                            : t("notify.scope.on")}
                        </span>
                      </label>
                      <Show when={botNotifications.errorText()}>
                        {(message) => (
                          <p class="field__error" role="alert">
                            {message()}
                          </p>
                        )}
                      </Show>
                    </Row>
                  </div>
                </section>

                <section class="bot-section" aria-label={t("bot.section.model")}>
                  <div class="bot-section__model-line">
                    <h2 class="bot-section__title">{t("bot.section.model")}</h2>
                    <Show when={isOwner()} fallback={<span>{modelName(bot())}</span>}>
                      <BotModelPicker
                        models={props.models}
                        providers={props.providers}
                        model={draft().model}
                        modelName={props.bot?.model_name ?? undefined}
                        thinking={draft().thinking}
                        levels={levels()}
                        busy={props.busy}
                        onModel={(model) => void pickModel(model)}
                        onThinking={(thinking) => void pickThinking(thinking)}
                      />
                    </Show>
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

                <section class="bot-section" aria-label={t("bot.section.access")}>
                  <h2 class="bot-section__title">{t("bot.section.access")}</h2>
                  <div class="detail-list">
                    {/* The owner edits who may use the Bot; another User the
                          Bot is shared with reads the same answer as text. */}
                    <Show when={isOwner()} fallback={<span>{accessLabel(bot().access)}</span>}>
                      <div class="bot-form">
                        <Show when={draft().access.kind !== "owner_only"}>
                          <p class="detail-row__note">{t("bot.access.note")}</p>
                        </Show>
                        <label class="field">
                          <span class="field__label">{t("bot.access.mode")}</span>
                          <select
                            class="input"
                            name="bot_access"
                            aria-label={t("bot.access.mode")}
                            disabled={props.busy}
                            value={draft().access.kind}
                            onChange={(event) =>
                              setAccess(event.currentTarget.value as BotAccess["kind"])
                            }
                          >
                            <option value="owner_only">{t("bot.access.ownerOnly")}</option>
                            <option value="everyone">{t("bot.access.everyone")}</option>
                            <option value="named">{t("bot.access.named")}</option>
                          </select>
                        </label>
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
                    <Row label={t("bot.response.group")} note={t("bot.response.note")}>
                      <Show
                        when={isOwner()}
                        fallback={<span>{responseLabel(bot().response_mode ?? "mentions")}</span>}
                      >
                        <form
                          class="detail-row__form"
                          onSubmit={(event) => {
                            event.preventDefault();
                            void saveResponseMode();
                          }}
                        >
                          <select
                            class="input"
                            name="bot_response_mode"
                            aria-label={t("bot.response.group")}
                            disabled={props.busy}
                            value={draft().responseMode}
                            onChange={(event) =>
                              patch({ responseMode: event.currentTarget.value as ResponseMode })
                            }
                          >
                            <option value="mentions">{t("bot.response.mentions")}</option>
                            <option value="all">{t("bot.response.all")}</option>
                          </select>
                          <button
                            class="btn btn--primary"
                            type="submit"
                            disabled={props.busy || !responseChanged()}
                          >
                            {props.busy ? t("bot.response.saving") : t("bot.response.save")}
                          </button>
                        </form>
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
                    </Show>
                  </div>
                </section>
                <Show when={isOwner()}>
                  <section
                    class="bot-section bot-section--danger"
                    aria-label={t("bot.delete.section")}
                  >
                    <h2 class="bot-section__title">{t("bot.delete.section")}</h2>
                    <p class="bot-section__note">{t("bot.delete.note")}</p>
                    <button
                      class="btn btn--danger"
                      type="button"
                      disabled={props.busy}
                      onClick={() => setConfirmDelete(true)}
                    >
                      {t("bot.delete.action")}
                    </button>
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
                {/* The rules are the owner's: a User the Bot is shared with
                    sees no rules and adds none. Their memory entries stay
                    theirs, and the section below lists only those. */}
                <Show when={isOwner()}>
                  <section class="bot-section" aria-label={t("bot.section.rules")}>
                    <h2 class="bot-section__title">{t("bot.section.rules")}</h2>
                    <Show
                      when={props.rules.length > 0}
                      fallback={<p class="rows__empty">{t("bot.rules.empty")}</p>}
                    >
                      <div class="rows">
                        <For each={props.rules}>
                          {(rule) => (
                            <div class="row">
                              <span class={`chip chip--${rule.effect}`}>
                                {t(`bot.rules.effect.${rule.effect}`)}
                              </span>
                              <span class="row__text">
                                <span class="row__name mono">{rule.tool}</span>
                                <span class="row__meta">{scope(rule)}</span>
                              </span>
                              <button
                                class="row__remove"
                                type="button"
                                aria-label={removeLabel(rule)}
                                title={removeLabel(rule)}
                                disabled={props.busy}
                                onClick={() => void props.onRuleRemove(rule.rule)}
                              >
                                <Icon name="x" size="sm" />
                              </button>
                            </div>
                          )}
                        </For>
                      </div>
                    </Show>

                    {/* The form adds rules for actions the Bot's Computer runs, and
                          a Hosted Computer takes none of those: it says why instead.
                          A rule for a call the Space answers still applies on a
                          Hosted Bot, and the rows above list and remove it. */}
                    <Show
                      when={hosted()}
                      fallback={
                        <form
                          class="bot-form"
                          onSubmit={(event) => {
                            event.preventDefault();
                            void addRule();
                          }}
                        >
                          <div class="field-row">
                            <label class="field">
                              <span class="field__label">{t("bot.rules.effect")}</span>
                              <select
                                class="input"
                                name="rule_effect"
                                value={draft().effect}
                                onChange={(event) =>
                                  patch({ effect: event.currentTarget.value as Rule["effect"] })
                                }
                              >
                                <option value="ask">{t("bot.rules.effect.ask")}</option>
                                <option value="allow">{t("bot.rules.effect.allow")}</option>
                              </select>
                            </label>
                            <label class="field">
                              <span class="field__label">{t("bot.rules.tool")}</span>
                              <select
                                class="input mono"
                                name="rule_tool"
                                value={draft().tool}
                                onChange={(event) => patch({ tool: event.currentTarget.value })}
                              >
                                <option value="">{t("bot.rules.tool.choose")}</option>
                                <For each={TOOLS}>
                                  {(tool) => <option value={tool}>{tool}</option>}
                                </For>
                              </select>
                            </label>
                          </div>
                          <div class="field-row">
                            <label class="field">
                              <span class="field__label">{t("bot.rules.commandPrefix")}</span>
                              <input
                                class="input mono"
                                name="rule_command"
                                placeholder="git"
                                value={draft().command}
                                onInput={(event) => patch({ command: event.currentTarget.value })}
                              />
                            </label>
                            <label class="field">
                              <span class="field__label">{t("bot.rules.pathPrefix")}</span>
                              <input
                                class="input mono"
                                name="rule_path"
                                placeholder="/data"
                                value={draft().path}
                                onInput={(event) => patch({ path: event.currentTarget.value })}
                              />
                            </label>
                          </div>
                          <div class="bot-section__foot">
                            <button
                              class="btn btn--primary"
                              type="submit"
                              disabled={props.busy || !ruleReady()}
                            >
                              {props.busy ? t("bot.rules.adding") : t("bot.rules.add")}
                            </button>
                          </div>
                          <span class="field__hint">{t("bot.rules.hint")}</span>
                        </form>
                      }
                    >
                      <p class="bot-section__note">{t("bot.rules.hosted")}</p>
                    </Show>
                  </section>
                </Show>

                <section class="bot-section" aria-label={t("bot.section.memory")}>
                  <h2 class="bot-section__title">{t("bot.section.memory")}</h2>
                  {/* An empty memory still shows how much each kind may hold, so
                        the panel names the room before the Bot keeps anything. */}
                  <Show when={props.memories.entries.length === 0}>
                    <p class="rows__empty">{t("bot.memory.empty")}</p>
                  </Show>
                  <div class="memory">
                    <For each={KINDS}>
                      {(kind) => (
                        <div class="memory__group">
                          <div class="memory__head">
                            <h3 class="memory__kind">{t(`bot.memory.${kind}s`)}</h3>
                            <span class="memory__capacity">
                              {t("bot.memory.capacity", {
                                used: formatBytes(usedOf(kind)),
                                limit: formatBytes(limitOf(kind)),
                              })}
                            </span>
                          </div>
                          {/* One group per scope the kind holds entries in;
                                a scope with none stays off the panel. */}
                          <For each={SCOPES}>
                            {(scope) => (
                              <Show when={scopedOf(kind, scope).length > 0}>
                                <div class="memory__scope">
                                  <h4 class="memory__scope-title">
                                    {`${t(`bot.memory.${kind}s`)} · ${t(`bot.memory.scope.${scope}`)}`}
                                  </h4>
                                  <div class="rows">
                                    <For each={scopedOf(kind, scope)}>
                                      {(entry) => (
                                        <div class="row">
                                          <span class="chip">
                                            {t(`bot.memory.scope.${entry.scope}`)}
                                          </span>
                                          <span class="row__text">
                                            {/* A User who does not read an entry
                                                  sees its metadata only, the way
                                                  the Space answers it. */}
                                            <Show when={entry.readable}>
                                              <span class="row__name memory__text">
                                                {entry.text}
                                              </span>
                                            </Show>
                                            <span class="row__meta">
                                              {`${authorOf(entry)} · ${sourceOf(entry)} · ${formatBytes(entry.size)}`}
                                            </span>
                                          </span>
                                          <button
                                            class="row__remove"
                                            type="button"
                                            aria-label={t("bot.memory.remove")}
                                            title={t("bot.memory.remove")}
                                            disabled={props.busy}
                                            onClick={() => void props.onMemoryRemove(entry.memory)}
                                          >
                                            <Icon name="x" size="sm" />
                                          </button>
                                        </div>
                                      )}
                                    </For>
                                  </div>
                                </div>
                              </Show>
                            )}
                          </For>
                        </div>
                      )}
                    </For>
                  </div>
                </section>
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
      <Show when={confirmDelete() && props.bot}>
        {(known) => (
          <DeleteBotDialog
            botName={known().name}
            onConfirm={props.onDelete}
            onClose={() => setConfirmDelete(false)}
          />
        )}
      </Show>
    </section>
  );
}
