import {
  createEffect,
  createMemo,
  createSignal,
  createTrackedEffect,
  For,
  Match,
  onCleanup,
  onSettled,
  Show,
  Switch,
  untrack,
} from "solid-js";
import type {
  Account,
  BoardView,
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
  StandingWorkView,
  ThinkingLevel,
  User,
} from "@/shared/api";
import { api } from "@/shared/api";
import { type MessageKey, t } from "@/shared/i18n";
import { openShortcutLayer } from "@/shared/lib/interaction";
import { modelSourceLabel } from "@/shared/lib/models";
import ActionMenu, { type ActionMenuItem } from "@/shared/ui/ActionMenu";
import Banner from "@/shared/ui/Banner";
import BotAvatar, { BotPictureDialog, describePicture } from "@/shared/ui/BotAvatar";
import Button from "@/shared/ui/Button";
import Checkbox from "@/shared/ui/Checkbox";
import Row from "@/shared/ui/DetailRow";
import Icon from "@/shared/ui/Icon";
import PageHeader from "@/shared/ui/PageHeader";
import Radio from "@/shared/ui/Radio";
import SegmentedControl from "@/shared/ui/SegmentedControl";
import SwitchControl from "@/shared/ui/Switch";
import type { MemorySave } from "../model/botPage";
import {
  accepted,
  type Draft,
  draftOf,
  homeComputerUnpaired,
  inUse,
  nearestLevel,
  type RuleTargetState,
  ruleDefaultTarget,
  ruleTargetState,
} from "../model/botPanel";
import { computerIsOwnMachine } from "../model/computer";
import { createNotificationMuteToggle } from "../model/notifications";
import type { BotPanelEntry } from "../model/panels";
import type { StandingWorkState } from "../model/standing";
import BotModelPicker from "./BotModelPicker";
import BotStandingWork from "./BotStandingWork";
import ActivityTab from "./botPanel/ActivityTab";
import ComputerTab, {
  computerKindLabel,
  isHostedComputer,
  moveTargets,
} from "./botPanel/ComputerTab";
import RulesTab from "./botPanel/RulesTab";
import VaultTab from "./botPanel/VaultTab";
import "./BotPanel.css";

// One page of the Bot's settings. `info` is the settings home: identity,
// working instructions, and the links to everything else. A detail page states
// one thing the owner changes, with Back returning to the home.
const SECTIONS = [
  "info",
  "memory",
  "share",
  "computer",
  "tools",
  "activity",
  "rules",
  "standing",
] as const;
type Section = (typeof SECTIONS)[number];

// The sections the home folds behind Advanced settings, and the entry a caller
// may deep-link to. `info` is the home; `activity` is the usage and runs page.
export type { BotPanelEntry };

const ADVANCED = new Set<Section>(["computer", "tools", "rules"]);

const ACCESS_CHOICES: readonly { value: BotAccess["kind"]; label: MessageKey }[] = [
  { value: "owner_only", label: "bot.access.ownerOnly" },
  { value: "everyone", label: "bot.access.everyone" },
  { value: "named", label: "bot.access.named" },
];

// The page a deep link names, keeping the home for an entry the Space cannot
// show (an older Space has no Automations to link to).
function entrySection(
  entry: BotPanelEntry | "share" | undefined,
  standingSupported: boolean,
  soloLocal: boolean,
  primary: boolean,
): Section {
  const requested = entry ?? "info";
  if (requested === "standing" && !standingSupported) return "info";
  // A personal Local Deployment hides who may use the Bot, and the built-in
  // Primary Bot is always the owner's own, so a deep link to that page lands
  // on the settings home instead.
  if (requested === "share" && (soloLocal || primary)) return "info";
  return requested;
}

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
  // A caller may deep-link the access page by name even though the public
  // entries never include it; a personal Local Deployment sends it home.
  initialTab?: BotPanelEntry | "share";
  // A one-person Local Deployment drops who-may-use-it and keeps the Group
  // response mode on the settings home instead of a hidden access page.
  soloLocal?: boolean;
  mobile?: boolean;
  account: Account;
  // The Boards the reader can see, so a Page shared through a Board names it.
  boards: BoardView[];
  commands: Commands;
  // How many Vault changes the page has heard, when it counts them: the Vault
  // page re-reads its list as they arrive, so a grant made in the Vault
  // workspace reaches this Bot's page without closing it. A page that supplies
  // none leaves the page to its opening read and its own writes.
  vaultEvents?: number;
  bot: Bot | null;
  computer: Computer | null;
  // The Computers this Space knows, which is where a Bot may move.
  computers: Computer[];
  models: Model[];
  // The Providers those Models belong to, so the Model chooser groups by them.
  providers: Provider[];
  // Whether the Space policy allows Personal Models. A false policy removes
  // them from the Model chooser instead of letting a pick fail at the Space.
  allowPersonalProviders?: boolean;
  // The catalog vendors, so each group carries the name Readers know.
  vendors?: CatalogVendor[];
  rules: Rule[];
  // The entries the Bot keeps, and the room each kind has left.
  memories: MemoryList;
  // The Space's Users, so the owner row names the owner. A Space can be read by
  // a User who does not read the People list, so an unknown owner stays unnamed.
  users: User[];
  // The skills and MCP servers the Space lists, so Tools names the ones this
  // Bot has enabled.
  skills: Skill[];
  mcps: McpServer[];
  // What the Bot's Chat is doing now, and the Run the page follows.
  status: ChatStatus;
  activity: RunActivity | null;
  // A write is on its way to the Space.
  busy: boolean;
  error: string | null;
  onClose: () => void;
  onRename: (name: string) => Promise<boolean>;
  // Saves the one-line description; an empty text clears it.
  onDescription: (text: string) => Promise<boolean>;
  onInstructions: (text: string) => Promise<boolean>;
  onPicture: (picture: BotPicture) => Promise<boolean>;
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
  // Opens Settings → Models from an empty Model chooser.
  onOpenModelsSettings?: () => void;
  // Opens Settings → Personal Models from an empty Model chooser.
  onOpenPersonalModelsSettings?: () => void;
  onGrantAdd: (path: string) => void | Promise<void>;
  onGrantRemove: (path: string) => void | Promise<void>;
  // Read-only grants: the folder is readable by the Bot's shell but never
  // writable, and a lasting answer stores it in the Bot's read_grants.
  onReadGrantAdd: (path: string) => void | Promise<void>;
  onReadGrantRemove: (path: string) => void | Promise<void>;
  // Opens Settings → Approvals from the Bot's Computer page.
  onOpenApprovals?: () => void;
  onFullAccess: (on: boolean) => void | Promise<void>;
  onMove: (computer: string) => void | Promise<void>;
  onReset: () => void | Promise<void>;
  onRuleAdd: (rule: {
    effect: Rule["effect"];
    tool: string;
    command_prefix: string | null;
    path_prefix: string | null;
    computer?: string | null;
  }) => boolean | void | Promise<boolean | void>;
  onRulesRemove: (rules: string[]) => unknown;
  onMemoryRemove: (memory: string) => void | Promise<void>;
  // Saves one memory entry, and answers whether the Space accepted it.
  onMemorySave: (write: MemorySave) => Promise<boolean>;
  // The Automations page reads and changes the record through the runtime.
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
  // The panel opens on what the Space says about this Bot. Reading it untracked
  // marks it a one-time snapshot: the effect below is what follows the Bot.
  const [draft, setDraft] = createSignal(untrack(() => draftOf(props.bot)));
  // Only a settings entry for this Bot can restore a nested page. The shell
  // keeps the underlying Chat and the Bot step; this page owns the drill-down.
  function recordedSection(): Section | undefined {
    if (!props.mobile || !props.bot) return undefined;
    const state = history.state;
    if (state?.view !== "bots" || state.bot !== props.bot.id) return undefined;
    const saved = SECTIONS.find((page) => page === state.nehaBotSection);
    if (saved === "rules" && props.bot.owner !== props.account.id) return "info";
    if (saved === "standing" && !props.standing.supported) return "info";
    if (saved === "share" && (props.soloLocal || props.bot.primary === true)) return "info";
    return saved;
  }
  const entry = () =>
    recordedSection() ??
    entrySection(
      props.initialTab,
      props.standing.supported,
      props.soloLocal === true,
      props.bot?.primary === true,
    );
  const [section, setSection] = createSignal<Section>(untrack(entry));
  // The access page is unreachable in a personal Local Deployment and for the
  // Primary Bot, including a section the panel was already showing when the
  // Deployment or the Bot's Primary state changed.
  createEffect(
    () => [props.soloLocal, props.bot?.primary === true, section()] as const,
    ([soloLocal, primary, page]) => {
      if ((soloLocal || primary) && page === "share") setSection("info");
    },
  );
  // Advanced settings start folded, so the home stays the short page the
  // everyday owner needs; opening another Bot folds them again.
  const [advanced, setAdvanced] = createSignal(false);
  const [editingPicture, setEditingPicture] = createSignal(false);
  const [defaultThinking, setDefaultThinking] = createSignal<ThinkingLevel | null>(null);
  // Whether the WeChat channel posts to this Bot. A quiet read follows the
  // home, which is the only place the row shows.
  const [channelState, setChannelState] = createSignal<ChannelSummary | null>(null);
  let channelCheck = 0;
  onCleanup(() => {
    channelCheck += 1;
  });
  createEffect(
    () => ({ page: section(), bot: props.bot?.id, settingsOpen: props.settingsOpen === true }),
    ({ page, bot, settingsOpen }) => {
      channelCheck += 1;
      const check = channelCheck;
      // The row needs the shell's route to Settings; a panel mounted without
      // that route shows no dead link and asks the Space for nothing.
      if (
        page !== "info" ||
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

  // The instructions save themselves when the editor loses focus, so the home
  // shows the result instead of a button. `instructionSaved` is the value the
  // Space last accepted, `instructionUndo` the value before that save; the two
  // swap when the owner presses Undo, so the press can be taken back again.
  const [instructionSaved, setInstructionSaved] = createSignal(
    untrack(() => props.bot?.instructions ?? ""),
  );
  const [instructionUndo, setInstructionUndo] = createSignal<string | null>(null);
  // Whether the undo control now puts back the words the last press removed.
  const [instructionRedo, setInstructionRedo] = createSignal(false);
  const [instructionFlash, setInstructionFlash] = createSignal(false);
  const [instructionError, setInstructionError] = createSignal(false);
  const [descriptionError, setDescriptionError] = createSignal(false);
  const [saving, setSaving] = createSignal<Promise<boolean> | null>(null);
  const editingBusy = () => props.busy || saving() !== null;
  let nameBaseline = untrack(() => props.bot?.name ?? "");
  let savedTimer: ReturnType<typeof setTimeout> | undefined;
  const stopSavedTimer = () => {
    if (savedTimer !== undefined) {
      clearTimeout(savedTimer);
      savedTimer = undefined;
    }
  };
  onCleanup(stopSavedTimer);
  function flashSaved() {
    setInstructionFlash(true);
    stopSavedTimer();
    savedTimer = setTimeout(() => {
      setInstructionFlash(false);
      savedTimer = undefined;
    }, 1800);
  }

  // Another Bot was opened, so the panel starts from what the Space says. Only
  // the Bot's own id moves the draft and the page: a Bot the Space read again
  // keeps what the User has typed since.
  let shown = untrack(() => props.bot?.id ?? null);
  createTrackedEffect(() => {
    const id = props.bot?.id ?? null;
    if (id === shown) return;
    shown = id;
    setSaving(null);
    nameBaseline = props.bot?.name ?? "";
    setDraft(draftOf(props.bot));
    setSection(untrack(entry));
    setAdvanced(false);
    setEditingPicture(false);
    setInstructionSaved(props.bot?.instructions ?? "");
    setInstructionUndo(null);
    setInstructionRedo(false);
    setInstructionFlash(false);
    setInstructionError(false);
    setDescriptionError(false);
    stopSavedTimer();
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
  // A projection from another client updates clean fields. Untouched text must
  // never be written back over a newer name or instructions on a later blur.
  createEffect(
    () => ({ id: props.bot?.id, name: props.bot?.name ?? "", text: props.bot?.instructions ?? "" }),
    ({ id, name, text }) => {
      if (!id || id !== shown) return;
      const current = untrack(draft);
      const saved = untrack(instructionSaved);
      if (current.name === nameBaseline && name !== current.name) patch({ name });
      nameBaseline = name;
      if (current.instructions === saved && text !== saved) {
        patch({ instructions: text });
        setInstructionSaved(text);
        setInstructionUndo(null);
        setInstructionFlash(false);
      }
    },
  );
  // A Hosted Computer works only in its own Workspace, so it takes no grant and
  // no full access. An SSH Computer takes no full access either, but it does
  // take Ask and Allow rules: the Space still answers its actions.
  const hosted = () => isHostedComputer(props.computer);
  // A Bot whose Local Home lost its pairing cannot run computer actions. The
  // home warns at once and links to the Computer page, where the existing move
  // flow repairs it.
  const unpairedHome = () => homeComputerUnpaired(props.computer, props.computers);
  // The draft target's current state. An unanswered list is loading, not a
  // reason to disable the form forever or to call an authorization revoked.
  const ruleTargetReadiness = (): RuleTargetState => {
    if (!props.bot) return "loading";
    return ruleTargetState(props.bot, draft().ruleComputer, props.computers);
  };
  const ruleReady = () =>
    draft().tool !== "" &&
    draft().ruleComputer !== "" &&
    !draft().ruleComputerStale &&
    ruleTargetReadiness() === "ready";
  // The owner picked a Computer for the drafted rule. That is the one explicit
  // confirmation a restored grant needs, and it is also what says a Home move
  // is understood.
  function chooseRuleTarget(computer: string) {
    if (!props.bot || computer === "") return;
    patch({ ruleComputer: computer, ruleHome: props.bot.computer, ruleComputerStale: false });
  }
  // The other Computers this User owns, which is where a Bot may move. A move
  // works between Hosted and Local Computers in either direction, so the list
  // names every one of them.
  const targets = () => moveTargets(props.computer, props.computers);
  // A fresh draft binds one concrete Computer as soon as the owner's list
  // answers. A Hosted Home runs Computer tools only on its grants, so it names
  // the first of those instead; a Local or SSH Home stays bound even while it
  // is unpaired, so the form can say why it cannot add a rule.
  createEffect(
    () => {
      const bot = props.bot;
      const computers = props.computers;
      const bound = draft().ruleComputer !== "";
      // Read every value the effect acts on in this compute, so the callback
      // reads no reactive Computer or Home again.
      const bind =
        bot !== null && !bound && computers.length > 0 ? ruleDefaultTarget(bot, computers) : "";
      return { bound, bind, home: bot?.computer ?? "" };
    },
    ({ bound, bind, home }) => {
      if (bound || bind === "") return;
      patch({ ruleComputer: bind, ruleHome: home });
    },
  );
  // A grant removed, a bound Computer gone or unpaired, or a Home moved away
  // from the bound Computer asks the owner to choose again. The mark is never
  // cleared here: a restored grant still needs the explicit choice, so adding
  // cannot silently retry an authorization the owner has not confirmed.
  createEffect(
    () => {
      const bot = props.bot;
      const computers = props.computers;
      const target = draft().ruleComputer;
      const ruleHome = draft().ruleHome;
      const stale = draft().ruleComputerStale;
      if (bot === null || target === "" || stale || computers.length === 0) {
        return { mark: false };
      }
      const movedHome = ruleHome !== "" && ruleHome !== bot.computer && target === ruleHome;
      const lost = ruleTargetState(bot, target, computers) === "stale";
      return { mark: movedHome || lost };
    },
    ({ mark }) => {
      if (mark) patch({ ruleComputerStale: true });
    },
  );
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
  // the Bot is shared with reads the same page read-only.
  const isOwner = () => props.bot !== null && props.bot.owner === props.account.id;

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

  // The access the home row summarises. Naming every member would crowd one
  // line, so a named access says how it is scoped and the detail page names them.
  function accessRowLabel(): string {
    const access = props.bot?.access;
    if (access === undefined) return "";
    return access.kind === "named" ? t("bot.access.named") : accessLabel(access);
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

  const personalModelInUse = () => {
    const selectedId = draft().model;
    if (selectedId === "") {
      return props.bot?.model === null && props.bot?.uses_personal_model === true;
    }
    const model = props.models.find((known) => known.id === selectedId);
    if (model === undefined) {
      return selectedId === props.bot?.model && props.bot?.uses_personal_model === true;
    }
    const provider = props.providers.find((known) => known.id === model.provider);
    return (model.scope ?? provider?.scope ?? "space") === "personal";
  };
  // Only an access that actually reaches another person shares the Bot;
  // choosing "Named Users" alone does not.
  const willShare = () => {
    const access = draft().access;
    return (
      access.kind === "everyone" ||
      (access.kind === "named" && access.users.some((id) => id !== props.bot?.owner))
    );
  };
  const personalModelConflict = () => isOwner() && willShare() && personalModelInUse();
  // A dedicated Bot keeps its owner's saved memories when it replies to other
  // people. The owner reads the count; other readers learn neither the count
  // nor the entries.
  const sharedMemoryCount = () => {
    if (!isOwner() || props.bot?.primary === true) return 0;
    return props.bot?.owner_memory_count ?? 0;
  };

  // Takes the owner from the sharing warning to the Model picker on the
  // settings home, where the Personal Model can be switched.
  function switchModel() {
    openSection("info");
    queueMicrotask(() => {
      const trigger = root?.querySelector<HTMLButtonElement>(
        ".bot-settings__model .bot-model__trigger",
      );
      trigger?.scrollIntoView?.({ block: "center" });
      trigger?.focus();
    });
  }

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
    if (props.busy || !accessChanged() || personalModelConflict()) return;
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
    if (model !== undefined) {
      return modelSourceLabel(model, props.models, props.providers, props.vendors ?? []);
    }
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
    if (!effective) return t("bot.model.thinking.follow");
    const runs = t("bot.model.thinking.runsAt", { level: t(`level.${effective}`) });
    return bot.model === null ? `${t("bot.model.thinking.follow")} · ${runs}` : runs;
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

  // A click on Back first blurs the field. Wait for that same write before
  // navigating, so a delayed rejection leaves the reader with the error.
  function saveInline(save: () => Promise<boolean>) {
    if (editingBusy() || !isOwner()) return;
    const request = save();
    setSaving(request);
    void request.finally(() => {
      setSaving((current) => (current === request ? null : current));
    });
  }

  function afterSave(move: () => void) {
    const request = saving();
    if (!request) return move();
    const id = props.bot?.id;
    void request.then((saved) => {
      if (saved && root?.isConnected && props.bot?.id === id) move();
    });
  }

  async function saveName() {
    const name = draft().name.trim();
    const known = props.bot?.id;
    const saved = await props.onRename(name);
    if (known !== props.bot?.id) return false;
    if (!saved && draft().name.trim() === name) patch({ name: props.bot?.name ?? "" });
    return saved;
  }

  // Leaving the description field saves what it holds, the way the name does.
  // An empty field clears the description; a refusal keeps the text and says so.
  async function saveDescription() {
    const known = props.bot?.id;
    const text = draft().description.trim();
    const saved = await props.onDescription(text);
    if (props.bot?.id !== known) return false;
    if (!saved) {
      setDescriptionError(true);
      return false;
    }
    setDescriptionError(false);
    patch({ description: text });
    return true;
  }

  // Saving the instructions is what leaving the field means. A press that adds
  // no words saves nothing, and a refused write keeps the text and says so.
  async function commitInstructions() {
    const bot = props.bot?.id;
    const text = draft().instructions;
    const before = instructionSaved();
    const saved = await props.onInstructions(text);
    if (props.bot?.id !== bot) return false;
    if (!saved) {
      setInstructionError(true);
      return false;
    }
    setInstructionError(false);
    setInstructionUndo(before);
    setInstructionRedo(false);
    setInstructionSaved(text);
    flashSaved();
    return true;
  }

  // Undo puts back the value the Bot held before the last save; the same
  // control then reads Redo and puts the newer words back, so a mistaken Undo
  // is one press away.
  async function undoInstructions() {
    const bot = props.bot?.id;
    const target = instructionUndo();
    if (target === null) return false;
    const current = draft().instructions;
    setInstructionError(false);
    patch({ instructions: target });
    const saved = await props.onInstructions(target);
    if (props.bot?.id !== bot) return false;
    if (!saved) {
      patch({ instructions: current });
      setInstructionError(true);
      return false;
    }
    setInstructionSaved(target);
    setInstructionUndo(current);
    setInstructionRedo(!instructionRedo());
    flashSaved();
    return true;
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

  async function addRule() {
    if (!ruleReady() || props.busy) return;
    const bot = props.bot?.id ?? null;
    const tool = draft().tool.trim();
    // Only the scope the tool's rule reads travels: a draft keeps what the
    // owner typed for another tool, but switching tools never submits the
    // hidden prefix the Space would refuse.
    const command = tool === "shell" ? draft().command.trim() : "";
    const files = tool === "read_file" || tool === "write_file" || tool === "list_files";
    const path = files ? draft().path.trim() : "";
    const submitted = { tool: draft().tool, command: draft().command, path: draft().path };
    let saved: boolean | void;
    try {
      saved = await props.onRuleAdd({
        effect: draft().effect,
        tool,
        command_prefix: command === "" ? null : command,
        path_prefix: path === "" ? null : path,
        // A rule always names the concrete Computer the owner saw, the Home
        // included, so a later grant or Home change cannot retarget it.
        computer: draft().ruleComputer,
      });
    } catch {
      return;
    }
    // A refused write, or a page that moved to another Bot while its answer was
    // on its way, keeps the draft so the owner can correct it and try again.
    if (saved === false || props.bot?.id !== bot) return;
    // A field the owner changed while the write was in flight is newer than the
    // value the Space accepted, so only an untouched field clears.
    if (
      draft().tool === submitted.tool &&
      draft().command === submitted.command &&
      draft().path === submitted.path
    ) {
      patch({ tool: "", command: "", path: "" });
    }
  }

  // Moving between pages puts the keyboard on the Back control the new page
  // starts with, and Back returns it to the row that opened the page.
  let homeScroll = 0;
  function openSection(next: Section) {
    if (section() === next) return;
    afterSave(() => {
      if (props.mobile && history.state?.view === "bots" && history.state.bot === props.bot?.id) {
        history.pushState({ ...history.state, nehaBotSection: next }, "");
      }
      showDetail(next);
    });
  }

  function showDetail(next: Section) {
    const body = root?.querySelector<HTMLElement>(".page__body");
    homeScroll = body?.scrollTop ?? 0;
    if (body) body.scrollTop = 0;
    setSection(next);
    queueMicrotask(() => root?.querySelector<HTMLElement>("[data-bot-back]")?.focus());
  }

  function backToHome() {
    const from = section();
    if (from === "info") return;
    setSection("info");
    if (ADVANCED.has(from)) setAdvanced(true);
    queueMicrotask(() => {
      const body = root?.querySelector<HTMLElement>(".page__body");
      if (body) body.scrollTop = homeScroll;
      root?.querySelector<HTMLElement>(`[data-bot-tab="${from}"]`)?.focus();
    });
  }

  onSettled(() => {
    function restore() {
      if (
        !props.mobile ||
        history.state?.view !== "bots" ||
        history.state.bot !== props.bot?.id ||
        history.state.settings ||
        history.state.search
      )
        return;
      const next = recordedSection() ?? "info";
      if (next === section()) return;
      if (next === "info") backToHome();
      else showDetail(next);
    }
    window.addEventListener("popstate", restore);
    return () => window.removeEventListener("popstate", restore);
  });

  function back() {
    if (section() === "info") afterSave(props.onClose);
    else if (recordedSection() === section()) history.back();
    else backToHome();
  }

  // Escape steps a detail page back to the home. The home itself is closed by
  // the shell's own layer, so this one exists only while a detail covers it and
  // never answers for the whole panel.
  createTrackedEffect(() => {
    if (section() === "info") return;
    return openShortcutLayer({ id: "bot-section", close: back });
  });

  const memoryValue = () => {
    const count = props.memories.entries.length;
    if (count === 0) return t("bot.settings.memory.empty");
    if (count === 1) return t("bot.settings.memory.one");
    return t("bot.settings.memory.count", { count });
  };

  const moreItems = (): ActionMenuItem[] => {
    const known = props.bot;
    if (known === null) return [];
    const items: ActionMenuItem[] = [];
    if (isOwner()) {
      items.push({
        label: t("plugins.managePlugins"),
        icon: "grid",
        onSelect: props.onManagePlugins,
      });
    }
    const channel = channelState();
    if (channel !== null && props.onOpenChannels) {
      items.push({
        label: `${t("bot.settings.channel")} · ${channelStateLabel(channel.status)}`,
        icon: "message",
        onSelect: () => props.onOpenChannels?.(),
      });
    }
    if (isOwner() && known.primary !== true) {
      items.push({
        label: t("bot.delete.action"),
        icon: "trash",
        danger: true,
        disabled: props.busy,
        onSelect: props.onRequestDelete,
      });
    }
    return items;
  };

  // How the Bot answers in a Group. A personal Local Deployment hides the
  // access page, so its settings home carries this one setting instead: its
  // multi-Bot Groups still choose between mentions and every message.
  const groupResponseSection = () => (
    <section class="bot-section" aria-label={t("bot.response.group")}>
      <h2 class="bot-section__title">{t("bot.response.group")}</h2>
      <Show
        when={isOwner()}
        fallback={
          <p class="bot-section__note">{responseLabel(props.bot?.response_mode ?? "mentions")}</p>
        }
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
        <p class="bot-section__note">{t("bot.response.note")}</p>
      </Show>
    </section>
  );

  return (
    <section
      class="page bot-panel"
      aria-label={t("bot.panel.aria", { name: props.bot?.name ?? t("bot.loading") })}
      aria-busy={props.bot === null ? "true" : "false"}
      data-bot-section={section()}
      ref={root}
      tabindex="-1"
    >
      <PageHeader
        class="bot-panel__head"
        measure="full"
        backClass="bot-panel__back"
        backDataAttr="data-bot-back"
        backLabel={section() === "info" ? t("common.back") : t("bot.settings.backHome")}
        onBack={back}
        title={
          section() === "info" ? t("bot.settings.title") : (props.bot?.name ?? t("bot.loading"))
        }
        actions={
          <Show when={section() === "info" && moreItems().length > 0}>
            <div class="bot-panel__more" data-bot-more>
              <ActionMenu
                label={t("bot.settings.more")}
                items={moreItems()}
                actionShape="circle"
                actionVariant="outline"
              />
            </div>
          </Show>
        }
      />

      <Show when={props.error}>
        <Banner tone="error" class="page__error">
          {props.error}
        </Banner>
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
          <div class="page__body">
            <Show
              when={section() !== "info"}
              fallback={
                <div class="bot-settings" data-bot-home>
                  <div class="bot-settings__who">
                    <div class="bot-settings__photo">
                      <BotAvatar
                        name={bot().name}
                        size="xl"
                        picture={bot().picture}
                        class="bot-settings__avatar"
                      />
                      <span class="sr-only" role="status" data-bot-picture-status>
                        {describePicture(bot().picture, bot().name)}
                      </span>
                      <Show when={isOwner()}>
                        <button
                          class="bot-settings__edit-picture"
                          type="button"
                          data-bot-picture
                          aria-label={t("bot.settings.picture")}
                          title={t("bot.settings.picture")}
                          disabled={props.busy}
                          onClick={() => setEditingPicture(true)}
                        >
                          <Icon name="edit" size="sm" />
                        </button>
                      </Show>
                    </div>
                    <Show
                      when={isOwner()}
                      fallback={<h2 class="bot-settings__name-text">{bot().name}</h2>}
                    >
                      <input
                        class="bot-settings__name"
                        name="bot_name"
                        type="text"
                        aria-label={t("bot.section.name")}
                        aria-invalid={draft().name.trim() === "" ? "true" : undefined}
                        maxlength={64}
                        autocomplete="off"
                        value={draft().name}
                        onInput={(event) => patch({ name: event.currentTarget.value })}
                        disabled={editingBusy()}
                        onBlur={() => {
                          const name = draft().name.trim();
                          if (name && name !== nameBaseline) saveInline(saveName);
                        }}
                        onKeyDown={(event) => {
                          if (event.isComposing || event.keyCode === 229) return;
                          if (event.key === "Enter") {
                            event.preventDefault();
                            event.currentTarget.blur();
                          } else if (event.key === "Escape") {
                            event.preventDefault();
                            patch({ name: bot().name });
                            event.currentTarget.blur();
                          }
                        }}
                      />
                    </Show>
                    <Show when={isOwner() && draft().name.trim() === ""}>
                      <span class="field__hint field__hint--warn">{t("bot.name.required")}</span>
                    </Show>
                  </div>

                  <Show when={unpairedHome()}>
                    <Banner
                      tone="warning"
                      class="bot-settings__warning"
                      data-bot-unpaired
                      action={
                        <Show when={isOwner()}>
                          <Button
                            variant="ghost"
                            size="sm"
                            data-bot-unpaired-move
                            onClick={() => openSection("computer")}
                          >
                            {t("bot.computer.unpaired.action")}
                          </Button>
                        </Show>
                      }
                    >
                      {t("bot.computer.unpaired")}
                    </Banner>
                  </Show>

                  <Show when={props.bot?.primary === true}>
                    <p class="panel__note" data-bot-primary-note>
                      {t("bot.primary.note")}
                    </p>
                  </Show>

                  <div class="bot-settings__about">
                    <Show
                      when={isOwner()}
                      fallback={
                        <Show when={bot().description}>
                          {(description) => (
                            <p class="bot-settings__about-read" data-bot-description>
                              {description()}
                            </p>
                          )}
                        </Show>
                      }
                    >
                      <label class="field">
                        <span class="field__label">{t("bot.settings.description")}</span>
                        <input
                          class="input"
                          name="bot_description"
                          type="text"
                          maxlength={280}
                          autocomplete="off"
                          value={draft().description}
                          placeholder={t("bot.settings.description.placeholder")}
                          disabled={editingBusy()}
                          onInput={(event) => {
                            patch({ description: event.currentTarget.value });
                            setDescriptionError(false);
                          }}
                          onBlur={() => {
                            if (draft().description.trim() !== (bot().description ?? "")) {
                              saveInline(saveDescription);
                            }
                          }}
                          onKeyDown={(event) => {
                            if (event.isComposing || event.keyCode === 229) return;
                            if (event.key === "Enter") {
                              event.preventDefault();
                              event.currentTarget.blur();
                            } else if (event.key === "Escape") {
                              event.preventDefault();
                              patch({ description: bot().description ?? "" });
                              event.currentTarget.blur();
                            }
                          }}
                        />
                      </label>
                    </Show>
                    <Show when={descriptionError()}>
                      <p class="field__error" role="alert" data-bot-description-error>
                        {t("bot.settings.description.error")}
                      </p>
                    </Show>
                  </div>

                  <div class="bot-settings__note">
                    <div class="bot-settings__note-head">
                      <label class="bot-settings__label" for="bot-instructions">
                        {t("bot.settings.instructions")}
                      </label>
                      <span class="bot-settings__feedback">
                        <span
                          class="bot-settings__saved"
                          role="status"
                          aria-live="polite"
                          data-bot-instructions-saved
                        >
                          <Show when={instructionFlash()}>
                            <Icon name="check" size="sm" />
                            {t("bot.settings.instructions.saved")}
                          </Show>
                          <Show when={instructionError()}>
                            <span class="field__error" role="alert" data-bot-instructions-error>
                              {t("bot.settings.instructions.error")}
                            </span>
                          </Show>
                        </span>
                        <Show when={instructionUndo() !== null}>
                          <button
                            class="bot-settings__undo"
                            type="button"
                            data-bot-instructions-undo
                            disabled={editingBusy()}
                            onClick={() => saveInline(undoInstructions)}
                          >
                            {instructionRedo()
                              ? t("bot.settings.instructions.redo")
                              : t("bot.settings.instructions.undo")}
                          </button>
                        </Show>
                      </span>
                    </div>
                    <Show
                      when={isOwner()}
                      fallback={
                        <Show
                          when={bot().instructions}
                          fallback={
                            <p class="bot-settings__read">{t("bot.info.instructions.none")}</p>
                          }
                        >
                          {(instructions) => <div class="bot-settings__read">{instructions()}</div>}
                        </Show>
                      }
                    >
                      <div class="bot-settings__edit-note">
                        <textarea
                          class="bot-settings__instructions"
                          id="bot-instructions"
                          name="bot_instructions"
                          aria-label={t("bot.settings.instructions")}
                          placeholder={t("bot.settings.instructions.placeholder")}
                          rows={2}
                          value={draft().instructions}
                          disabled={editingBusy()}
                          onInput={(event) => {
                            patch({ instructions: event.currentTarget.value });
                            setInstructionFlash(false);
                            setInstructionError(false);
                          }}
                          onBlur={() => {
                            if (draft().instructions.trim() !== instructionSaved().trim())
                              saveInline(commitInstructions);
                          }}
                          onKeyDown={(event) => {
                            if (event.isComposing || event.keyCode === 229) return;
                            if (event.key === "Escape") {
                              event.preventDefault();
                              event.currentTarget.blur();
                            }
                          }}
                        />
                        <label
                          class="bot-settings__pencil"
                          for="bot-instructions"
                          aria-hidden="true"
                        >
                          <Icon name="edit" size="sm" />
                        </label>
                      </div>
                    </Show>
                  </div>

                  <div class="bot-settings__group">
                    <button
                      class="bot-settings__row"
                      type="button"
                      data-bot-tab="memory"
                      onClick={() => openSection("memory")}
                    >
                      <Icon name="book" size="sm" />
                      <span class="bot-settings__row-label">{t("bot.section.memory")}</span>
                      <span class="bot-settings__row-value">{memoryValue()}</span>
                      <Icon name="chevron-right" size="sm" class="bot-settings__chevron" />
                    </button>
                    <div class="bot-settings__row" data-bot-row="model">
                      <Icon name="cpu" size="sm" />
                      <span class="bot-settings__row-label">{t("bot.section.model")}</span>
                      <div class="bot-settings__row-value bot-settings__model">
                        <Show
                          when={isOwner()}
                          fallback={
                            <span class="bot-settings__model-text">
                              <span>{modelName(bot())}</span>
                              <span class="bot-settings__row-note">{thinkingName(bot())}</span>
                            </span>
                          }
                        >
                          <BotModelPicker
                            models={props.models}
                            providers={props.providers}
                            vendors={props.vendors}
                            allowPersonalProviders={props.allowPersonalProviders}
                            privateBot={bot().access.kind === "owner_only" && !props.inGroup}
                            model={draft().model}
                            modelName={props.bot?.model_name ?? undefined}
                            thinking={draft().thinking}
                            defaultThinking={effectiveThinkingFor(draft().model)}
                            levels={levels()}
                            busy={props.busy}
                            onModel={(model) => void pickModel(model)}
                            onThinking={(thinking) => void pickThinking(thinking)}
                            isAdmin={props.account.is_admin}
                            onOpenModelsSettings={props.onOpenModelsSettings}
                            onOpenPersonalModelsSettings={props.onOpenPersonalModelsSettings}
                          />
                        </Show>
                      </div>
                    </div>
                    <Show when={props.standing.supported}>
                      <button
                        class="bot-settings__row"
                        type="button"
                        data-bot-tab="standing"
                        onClick={() => openSection("standing")}
                      >
                        <Icon name="repeat" size="sm" />
                        <span class="bot-settings__row-label">{t("bot.tab.standing")}</span>
                        <Icon name="chevron-right" size="sm" class="bot-settings__chevron" />
                      </button>
                    </Show>
                  </div>
                  <Show when={isOwner() && props.models.length === 0}>
                    <p class="field__hint field__hint--warn bot-settings__hint">
                      {t("bot.model.empty")}
                    </p>
                  </Show>
                  <Show when={isOwner() && modelGone()}>
                    <p class="field__hint field__hint--warn bot-settings__hint">
                      {t("bot.model.unavailable.hint")}
                    </p>
                  </Show>
                  <Show when={isOwner() && props.models.length > 0 && needsDefault()}>
                    <p class="field__hint field__hint--warn bot-settings__hint">
                      {t("bot.model.noDefault.hint")}
                    </p>
                  </Show>
                  <Show when={thinkingGap()}>
                    {(gap) => (
                      <p class="field__hint field__hint--warn bot-settings__hint">
                        {t("bot.model.thinking.unavailable", {
                          level: t(`level.${gap().wanted as ThinkingLevel}`),
                          nearest: t(`level.${gap().nearest}`),
                        })}
                      </p>
                    )}
                  </Show>

                  <Show when={!props.soloLocal && bot().primary !== true}>
                    <div class="bot-settings__group">
                      <button
                        class="bot-settings__row"
                        type="button"
                        data-bot-tab="share"
                        onClick={() => openSection("share")}
                      >
                        <Icon name="users" size="sm" />
                        <span class="bot-settings__row-label">{t("bot.settings.access")}</span>
                        <span class="bot-settings__row-value">{accessRowLabel()}</span>
                        <Icon name="chevron-right" size="sm" class="bot-settings__chevron" />
                      </button>
                    </div>
                  </Show>

                  <div class="bot-settings__group">
                    <div class="bot-settings__row bot-settings__row--switch">
                      <Icon name="bell" size="sm" />
                      <label class="bot-settings__row-label" for="bot-notifications">
                        {t("bot.settings.notifications")}
                      </label>
                      <SwitchControl
                        embedded
                        id="bot-notifications"
                        name="bot_notifications"
                        ariaLabel={t("notify.bot.switch", { name: bot().name })}
                        checked={!botNotifications.muted()}
                        disabled={botNotifications.busy()}
                        onChange={() => void botNotifications.toggle()}
                      />
                    </div>
                    <Show when={botNotifications.errorText()}>
                      {(message) => (
                        <p class="field__error bot-settings__error" role="alert">
                          {message()}
                        </p>
                      )}
                    </Show>
                  </div>

                  {/* A Primary Bot shared before the built-in rule stays usable
                      as its owner's own: one gentle note and one press makes it
                      private again. */}
                  <Show
                    when={isOwner() && bot().primary === true && bot().access.kind !== "owner_only"}
                  >
                    <div class="bot-settings__group" data-bot-primary-shared>
                      <div class="bot-settings__row">
                        <span class="bot-settings__row-note">
                          {t("bot.access.primary.shared.note")}
                        </span>
                        <Button
                          size="sm"
                          variant="soft"
                          disabled={props.busy}
                          onClick={() => void props.onAccess({ kind: "owner_only" })}
                        >
                          {t("bot.access.primary.reclaim")}
                        </Button>
                      </div>
                    </div>
                  </Show>

                  <Show when={props.soloLocal}>
                    <div class="bot-settings__group">{groupResponseSection()}</div>
                  </Show>

                  <button
                    class="bot-settings__disclose"
                    type="button"
                    data-bot-advanced
                    aria-expanded={advanced() ? "true" : "false"}
                    aria-controls="bot-advanced"
                    onClick={() => setAdvanced(!advanced())}
                  >
                    {t("bot.settings.advanced")}
                    <Icon name="chevron-down" size="sm" />
                  </button>

                  <Show when={advanced()}>
                    <div id="bot-advanced" class="bot-settings__group" data-bot-advanced-panel>
                      <button
                        class="bot-settings__row"
                        type="button"
                        data-bot-tab="computer"
                        onClick={() => openSection("computer")}
                      >
                        <Icon name="monitor" size="sm" />
                        <span class="bot-settings__row-label">{t("bot.settings.computer")}</span>
                        <span class="bot-settings__row-value">
                          {unpairedHome() ? t("settings.computers.status.notPaired") : kindLabel()}
                        </span>
                        <Icon name="chevron-right" size="sm" class="bot-settings__chevron" />
                      </button>
                      <button
                        class="bot-settings__row"
                        type="button"
                        data-bot-tab="tools"
                        onClick={() => openSection("tools")}
                      >
                        <Icon name="key" size="sm" />
                        <span class="bot-settings__row-label">{t("bot.settings.tools")}</span>
                        <Icon name="chevron-right" size="sm" class="bot-settings__chevron" />
                      </button>
                      <Show when={isOwner()}>
                        <button
                          class="bot-settings__row"
                          type="button"
                          data-bot-tab="rules"
                          onClick={() => openSection("rules")}
                        >
                          <Icon name="shield" size="sm" />
                          <span class="bot-settings__row-label">{t("bot.section.rules")}</span>
                          <Icon name="chevron-right" size="sm" class="bot-settings__chevron" />
                        </button>
                      </Show>
                    </div>
                  </Show>
                  <div class="bot-settings__group">
                    <button
                      class="bot-settings__row"
                      type="button"
                      data-bot-tab="activity"
                      onClick={() => openSection("activity")}
                    >
                      <Icon name="chart" size="sm" />
                      <span class="bot-settings__row-label">{t("bot.settings.usage")}</span>
                      <Icon name="chevron-right" size="sm" class="bot-settings__chevron" />
                    </button>
                  </div>
                </div>
              }
            >
              <div class="bot-settings bot-settings--detail" data-bot-page={section()}>
                <Switch>
                  <Match when={section() === "memory"}>
                    <RulesTab
                      bot={bot}
                      computers={() => props.computers}
                      boards={() => props.boards}
                      isOwner={isOwner}
                      rules={() => props.rules}
                      memories={() => props.memories}
                      hosted={hosted}
                      busy={() => props.busy}
                      effect={() => draft().effect}
                      tool={() => draft().tool}
                      command={() => draft().command}
                      path={() => draft().path}
                      ruleComputer={() => draft().ruleComputer}
                      ruleComputerStale={() => draft().ruleComputerStale}
                      ruleTargetState={ruleTargetReadiness}
                      chooseRuleTarget={chooseRuleTarget}
                      patch={patch}
                      addRule={addRule}
                      onRulesRemove={props.onRulesRemove}
                      onMemorySave={props.onMemorySave}
                      onMemoryRemove={props.onMemoryRemove}
                      parts="memory"
                      memoryNote={t("bot.settings.memory.note", { name: bot().name })}
                    />
                  </Match>

                  <Match when={section() === "share" && props.bot?.primary !== true}>
                    <section class="bot-section" aria-label={t("bot.settings.access")}>
                      <h2 class="bot-section__title">{t("bot.settings.access")}</h2>
                      <Show
                        when={isOwner()}
                        fallback={
                          <div class="detail-list">
                            <Row label={t("bot.access.mode")}>
                              <span>{accessLabel(bot().access)}</span>
                            </Row>
                            <Row label={t("bot.info.owner")} note={t("bot.info.owner.note")}>
                              <span>{ownerName()}</span>
                            </Row>
                          </div>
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
                                  <Radio
                                    class="bot-access__choice"
                                    name="bot_access"
                                    value={choice.value}
                                    checked={draft().access.kind === choice.value}
                                    disabled={props.busy}
                                    onChange={() => setAccess(choice.value)}
                                  >
                                    <span class="bot-access__label">{t(choice.label)}</span>
                                  </Radio>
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
                                      <Checkbox
                                        name={`access_user_${user.id}`}
                                        checked={namedUsers().includes(user.id)}
                                        disabled={props.busy}
                                        onChange={() => toggleNamed(user.id)}
                                      >
                                        <span>{user.display_name}</span>
                                      </Checkbox>
                                    )}
                                  </For>
                                </div>
                              </Show>
                            </div>
                          </Show>
                          <Show when={personalModelConflict()}>
                            <div class="bot-settings__risk" role="note" data-personal-model-note>
                              <p class="bot-section__note">
                                {t("bot.access.personalModelWarning")}
                              </p>
                              <Button variant="link" onClick={switchModel}>
                                {t("bot.share.switchModel")}
                              </Button>
                            </div>
                          </Show>
                          <Show when={willShare() && sharedMemoryCount() > 0}>
                            <div class="bot-settings__risk" role="note" data-shared-memory-note>
                              <p class="bot-section__note">
                                {t("bot.share.memoryNote", { count: sharedMemoryCount() })}
                              </p>
                              <Button variant="link" onClick={() => openSection("memory")}>
                                {t("bot.share.memoryAction")}
                              </Button>
                            </div>
                          </Show>
                          {/* W96: opening a Bot on a Local Computer to other
                              Users carries the machine risk, and the record
                              cannot limit what they make it do there. */}
                          <Show when={sharingRisk()}>
                            <div class="bot-settings__risk" role="note">
                              <p class="bot-section__note">
                                {t("bot.access.risk", { owner: props.account.display_name })}
                              </p>
                              <Show when={props.computer?.kind === "local"}>
                                <p class="bot-section__note">{t("bot.access.collaboration")}</p>
                              </Show>
                            </div>
                          </Show>
                          <div class="bot-section__foot">
                            <Button
                              variant="primary"
                              disabled={
                                props.busy ||
                                !accessChanged() ||
                                personalModelConflict() ||
                                (draft().access.kind === "named" && namedUsers().length === 0)
                              }
                              onClick={() => void saveAccess()}
                            >
                              {props.busy ? t("bot.access.saving") : t("bot.access.save")}
                            </Button>
                          </div>
                          <Row label={t("bot.info.owner")} note={t("bot.info.owner.note")}>
                            <span>{ownerName()}</span>
                          </Row>
                        </div>
                      </Show>
                    </section>
                    {groupResponseSection()}
                  </Match>

                  <Match when={section() === "computer"}>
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
                      onOpenApprovals={props.onOpenApprovals}
                    />
                  </Match>

                  <Match when={section() === "tools"}>
                    <section class="bot-section" aria-label={t("bot.settings.tools")}>
                      <h2 class="bot-section__title">{t("bot.settings.tools")}</h2>
                      <p class="bot-section__note">
                        {t("bot.settings.tools.note", { name: bot().name })}
                      </p>
                      {/* The skills and MCP servers are the owner's library
                          reads, so another User sees no rows that would say
                          nothing. */}
                      <Show when={isOwner()}>
                        <h3 class="bot-section__sub">{t("bot.info.tools")}</h3>
                        <div class="detail-list">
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
                        </div>
                        <Button variant="link" onClick={props.onManagePlugins}>
                          {t("plugins.managePlugins")}
                        </Button>
                      </Show>
                    </section>
                    {/* The Vault is read when the page opens, so a page the
                        reader is not looking at asks the Space for nothing. It
                        follows Vault changes while it stays open. */}
                    <VaultTab
                      commands={props.commands}
                      bot={bot}
                      computers={props.computers}
                      vaultEvents={() => props.vaultEvents}
                    />
                  </Match>

                  <Match when={section() === "activity"}>
                    <ActivityTab
                      commands={props.commands}
                      status={() => props.status}
                      computer={() => props.computer}
                      activity={() => props.activity}
                      usage={() => bot().usage}
                      active={section() === "activity"}
                      botId={() => bot().id}
                      groupIds={props.groupIds}
                      onOpenRun={props.onOpenRun}
                    />
                  </Match>

                  <Match when={section() === "rules"}>
                    <RulesTab
                      bot={bot}
                      computers={() => props.computers}
                      boards={() => props.boards}
                      isOwner={isOwner}
                      rules={() => props.rules}
                      memories={() => props.memories}
                      hosted={hosted}
                      busy={() => props.busy}
                      effect={() => draft().effect}
                      tool={() => draft().tool}
                      command={() => draft().command}
                      path={() => draft().path}
                      ruleComputer={() => draft().ruleComputer}
                      ruleComputerStale={() => draft().ruleComputerStale}
                      ruleTargetState={ruleTargetReadiness}
                      chooseRuleTarget={chooseRuleTarget}
                      patch={patch}
                      addRule={addRule}
                      onRulesRemove={props.onRulesRemove}
                      onMemorySave={props.onMemorySave}
                      onMemoryRemove={props.onMemoryRemove}
                      parts={isOwner() ? "rules" : "memory"}
                      memoryNote={
                        isOwner() ? undefined : t("bot.settings.memory.note", { name: bot().name })
                      }
                    />
                  </Match>

                  <Match when={section() === "standing"}>
                    <BotStandingWork
                      bot={bot()}
                      account={props.account}
                      soloLocal={props.soloLocal}
                      users={props.users}
                      standing={props.standing}
                      onLoad={props.onStandingLoad}
                      onHistory={props.onStandingHistory}
                      onPause={props.onStandingPause}
                      onRun={props.onStandingRun}
                      onRemove={props.onStandingRemove}
                      onEdit={props.onStandingEdit}
                    />
                  </Match>
                </Switch>
              </div>
            </Show>

            <Show when={editingPicture() && isOwner()}>
              <BotPictureDialog
                name={bot().name}
                initial={bot().picture}
                busy={props.busy}
                onClose={() => setEditingPicture(false)}
                onSave={(next) => props.onPicture(next)}
              />
            </Show>
          </div>
        )}
      </Show>
    </section>
  );
}
