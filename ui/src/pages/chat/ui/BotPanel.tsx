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
import { BotAvatar, BotPictureDialog, describePicture } from "@/entities/bot";
import type {
  Account,
  BoardView,
  Bot,
  BotAccess,
  BotPicture,
  BotTemplateStatusResult,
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
import { botVoiceChoice, SPEECH_VOICES, setBotVoiceChoice } from "@/shared/audio";
import { type MessageKey, t } from "@/shared/i18n";
import {
  computerDisplayName,
  mcpConfigErrorText,
  mcpStateKey,
  mcpToolsLabel,
} from "@/shared/lib/computers";
import { messageFor, type WriteOutcome } from "@/shared/lib/errors";
import { openShortcutLayer } from "@/shared/lib/interaction";
import { modelSourceLabel } from "@/shared/lib/models";
import ActionMenu, { type ActionMenuItem } from "@/shared/ui/ActionMenu";
import Avatar from "@/shared/ui/Avatar";
import Banner from "@/shared/ui/Banner";
import Button from "@/shared/ui/Button";
import Checkbox from "@/shared/ui/Checkbox";
import Row from "@/shared/ui/DetailRow";
import DialogShell from "@/shared/ui/DialogShell";
import EmptyState from "@/shared/ui/EmptyState";
import { Field, Input, Select, Textarea } from "@/shared/ui/Field";
import Icon from "@/shared/ui/Icon";
import InlineConfirm from "@/shared/ui/InlineConfirm";
import PageHeader from "@/shared/ui/PageHeader";
import Radio from "@/shared/ui/Radio";
import SearchInput from "@/shared/ui/SearchInput";
import SegmentedControl from "@/shared/ui/SegmentedControl";
import SwitchControl from "@/shared/ui/Switch";
import type { MemorySave } from "../model/botPage";
import {
  accepted,
  botVoiceValue,
  type Draft,
  draftOf,
  homeComputerUnpaired,
  inUse,
  nearestLevel,
  ruleDefaultTarget,
  ruleTargetState,
  SPEECH_VOICE_ID_PATTERN,
} from "../model/botPanel";
import {
  botTemplateRevoke,
  templateLinkIsActive,
  templateLinkIsRevoked,
} from "../model/botTemplate";
import { computerIsOwnMachine } from "../model/computer";
import { createNotificationMuteToggle } from "../model/notifications";
import type { BotPanelEntry } from "../model/panels";
import type { StandingWorkState } from "../model/standing";
import BotModelPicker from "./BotModelPicker";
import BotStandingWork from "./BotStandingWork";
import BotTemplateLink from "./BotTemplateLink";
import ActivityTab from "./botPanel/ActivityTab";
import ComputerTab, { computerKindLabel, moveTargets } from "./botPanel/ComputerTab";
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
  { value: "owner_only", label: "bot.access.onlyYou" },
  { value: "everyone", label: "bot.access.everyone" },
  { value: "named", label: "bot.access.named" },
];

// A refusal keeps the Space's reader-facing reason. An unknown key or an
// implementation code is not a reason to show beside the sharing controls.
function specificAccessError(reason: unknown): string {
  const message = messageFor(reason).trim();
  if (
    message === "" ||
    message === "undefined" ||
    message === "null" ||
    message === t("error.generic") ||
    /^(?:Error:\s*)?[a-z][A-Za-z0-9]*(?:\.[A-Za-z][A-Za-z0-9]*)+$/i.test(message) ||
    /^(?:Error:\s*)?[A-Za-z][A-Za-z0-9]*(?:[_-][A-Za-z0-9]+)+$/i.test(message)
  ) {
    return "";
  }
  return message;
}

// One plain snapshot of an access, so a comparison in an effect never reads a
// reactive record. A named list is copied; the other kinds keep only the kind.
function cloneBotAccess(access: BotAccess): BotAccess {
  return access.kind === "named"
    ? { kind: "named", users: [...access.users] }
    : { kind: access.kind };
}

// One comparable form of an access: the owner is never named, ids are sorted,
// and duplicates collapse by account id — not by a display name two Users can
// share.
function canonicalBotAccess(
  access: BotAccess,
  owner: string | undefined,
  knownUsers?: ReadonlySet<string>,
): BotAccess {
  if (access.kind !== "named") return { kind: access.kind };
  return {
    kind: "named",
    users: [
      ...new Set(
        access.users.filter(
          (id) => id !== owner && (knownUsers === undefined || knownUsers.has(id)),
        ),
      ),
    ].sort(),
  };
}

function sameBotAccess(
  left: BotAccess,
  right: BotAccess,
  owner: string | undefined,
  knownUsers?: ReadonlySet<string>,
): boolean {
  const a = canonicalBotAccess(left, owner, knownUsers);
  const b = canonicalBotAccess(right, owner, knownUsers);
  if (a.kind !== b.kind) return false;
  if (a.kind !== "named" || b.kind !== "named") return true;
  return a.users.length === b.users.length && a.users.every((id, at) => id === b.users[at]);
}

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
  // Changes who else may use the Bot. Only the owner's page offers it. A
  // refusal keeps its reason for the inline sharing error.
  onAccess: (access: BotAccess) => WriteOutcome | Promise<WriteOutcome>;
  onResponseMode: (mode: ResponseMode) => Promise<boolean>;
  onManagePlugins: () => void;
  onRequestDelete: () => void;
  // Opens the Bot's 1:1 Chat and asks it for a clean template to share. Owner
  // only, and absent for the Primary Bot.
  onShareAsTemplate?: (bot: Bot) => void;
  // Whether the Space serves public template links. A Local or non-serving
  // Space renders no link section, no Revoke, and no QR code.
  publicPagesEnabled?: boolean;
  // The owner's shared public template link status for this Bot, or null when
  // no status was read (never published, another reader, or a failed read).
  templateLink?: BotTemplateStatusResult | null;
  // Re-reads the shared link status after this page revokes the link, so the
  // Chat card and this page agree.
  onTemplateLinkChanged?: (bot: string) => unknown;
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
  // Opens Settings → Personal Computers at the detail page of this Bot's
  // Computer. Absent where the shell has no Settings route.
  onOpenComputerSettings?: (computer: string) => void;
  // Opens the Automations page, the one place an Automation is managed.
  onOpenAutomations?: () => void;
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
          const matching = answer.enabled
            ? answer.channels.filter(
                (channel) => channel.connected && channel.target_bot_id === bot,
              )
            : [];
          const attention = matching.find(
            (channel) => channel.status === "reauth_required" || channel.status === "paused",
          );
          setChannelState(attention ?? matching[0] ?? null);
        })
        .catch(() => {
          if (check === channelCheck) setChannelState(null);
        });
    },
  );
  const [thinkingPreference, setThinkingPreference] = createSignal<ThinkingLevel | null>(null);
  // The reading voice is a device preference, not a Bot field: the owner's
  // choice stays in this browser and never travels through bot_update.
  const CUSTOM_VOICE = "__custom__";
  const [voice, setVoice] = createSignal(
    untrack(() => (props.bot === null ? "" : botVoiceValue(botVoiceChoice(props.bot.id)))),
  );
  const [voiceCustom, setVoiceCustom] = createSignal(false);
  const [voiceDraft, setVoiceDraft] = createSignal("");
  createEffect(
    () => props.bot?.id ?? "",
    (botId) => {
      setVoice(botId === "" ? "" : botVoiceValue(botVoiceChoice(botId)));
      setVoiceCustom(false);
      setVoiceDraft("");
    },
  );
  function chooseVoice(value: string) {
    const botId = props.bot?.id;
    if (botId === undefined) return;
    if (value === CUSTOM_VOICE) {
      setVoiceCustom(true);
      setVoiceDraft(voice());
      return;
    }
    const next = botVoiceValue(value === "" ? null : value);
    setBotVoiceChoice(botId, next === "" ? null : next);
    setVoice(next);
    setVoiceCustom(false);
    setVoiceDraft("");
  }
  function editCustomVoice(value: string) {
    setVoiceDraft(value);
    const botId = props.bot?.id;
    if (botId === undefined) return;
    const next = botVoiceValue(value);
    if (next !== "") {
      setBotVoiceChoice(botId, next);
      setVoice(next);
    } else if (value.trim() === "") {
      setBotVoiceChoice(botId, null);
      setVoice("");
    }
  }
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
  // What the Space last confirmed (or this page's last accepted save) for this
  // Bot. The draft may run ahead of it; these marks are what a fresh read is
  // compared against, so a server change (a revoke, another client's save, a
  // reload) moves a clean draft while a selection the owner has changed stays
  // theirs.
  let accessBaseline: BotAccess = untrack(() =>
    cloneBotAccess(props.bot?.access ?? { kind: "owner_only" as const }),
  );
  let responseBaseline: ResponseMode = untrack(
    () => props.bot?.response_mode ?? ("mentions" as ResponseMode),
  );
  // The selection the owner last left on the Specific members radio, kept while
  // another scope is chosen so returning to it does not lose the pick.
  let lastNamedUsers: string[] | null = null;
  // Answers that outlive the Bot they were asked for cannot write to the page
  // the User opened since.
  let accessRequest = 0;
  let responseRequest = 0;
  // The reader-facing reason for the last refused access write. An empty
  // string asks for the calm fallback; only null means there is no error.
  const [accessError, setAccessError] = createSignal<string | null>(null);
  const [accessPending, setAccessPending] = createSignal(false);
  // The range the Space accepted from this page's last save. The write is the
  // save result; the page read that follows may lose to an event or fail, and
  // the owner still saved. Cleared by a new save, another Bot, or a Space range
  // that moved elsewhere.
  const [savedAccess, setSavedAccess] = createSignal<BotAccess | null>(null);
  const [responsePending, setResponsePending] = createSignal(false);
  const [pickerOpen, setPickerOpen] = createSignal(false);
  const [pickerQuery, setPickerQuery] = createSignal("");
  const [pickerSelected, setPickerSelected] = createSignal<string[]>([]);
  // The public template link's confirm state: the two-step Revoke stays on the
  // row until confirmed or cancelled, and a failed write keeps it there with
  // the reason beside it.
  const [revokeArmed, setRevokeArmed] = createSignal(false);
  const [revoking, setRevoking] = createSignal(false);
  const [revokeError, setRevokeError] = createSignal<string | null>(null);
  // The authoritative range the open picker started from. Done may only commit
  // while that range is still current; a read that landed first invalidates the
  // old choice instead of letting it overwrite the Space's newer answer.
  let pickerAccess: BotAccess | null = null;
  let pickerBotId: string | null = null;
  // A named draft that predates an authoritative range change is kept, but the
  // owner reopens the picker and presses Done before it can replace that range.
  const [namedAccessStale, setNamedAccessStale] = createSignal(false);
  let pickerSearch: HTMLInputElement | undefined;
  onCleanup(() => {
    accessRequest += 1;
    responseRequest += 1;
  });
  createTrackedEffect(() => {
    const id = props.bot?.id ?? null;
    if (id === shown) return;
    shown = id;
    setSaving(null);
    accessRequest += 1;
    responseRequest += 1;
    setAccessPending(false);
    setResponsePending(false);
    setAccessError(null);
    setSavedAccess(null);
    setPickerOpen(false);
    setPickerQuery("");
    setPickerSelected([]);
    pickerAccess = null;
    pickerBotId = null;
    setNamedAccessStale(false);
    setRevokeArmed(false);
    setRevoking(false);
    setRevokeError(null);
    lastNamedUsers = null;
    accessBaseline = cloneBotAccess(props.bot?.access ?? { kind: "owner_only" });
    responseBaseline = props.bot?.response_mode ?? "mentions";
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
  // A Bot whose Local Home lost its pairing cannot run computer actions. The
  // home warns at once and links to the Computer page, where the existing move
  // flow repairs it.
  const unpairedHome = () => homeComputerUnpaired(props.computer, props.computers);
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

  // The name the Space gives one User. The signed-in Account still names itself
  // when the People list is unavailable; only another unknown User falls back
  // to an identifier.
  function userName(id: string): string {
    return (
      props.users.find((known) => known.id === id)?.display_name ??
      (id === props.account.id ? props.account.display_name : id)
    );
  }

  // The bare scope of an access, for a row whose sibling names the Members.
  function accessScopeLabel(access: BotAccess): string {
    if (access.kind === "owner_only") {
      return t(isOwner() ? "bot.access.onlyYou" : "bot.access.ownerOnly");
    }
    if (access.kind === "everyone") return t("bot.access.everyone");
    return t("bot.access.named");
  }

  // Who may use this Bot, in the reader's words. A named User the Space no
  // longer lists keeps the identifier rather than vanishing, and one account
  // never appears twice in the list.
  function accessLabel(access: BotAccess): string {
    if (access.kind !== "named") return accessScopeLabel(access);
    const names = [...new Set(access.users)].map(userName);
    return t("bot.access.namedUsers", { names: names.join(", ") });
  }

  // The access the home row summarises. Naming every member would crowd one
  // line, so a named access says how it is scoped and the detail page names them.
  function accessRowLabel(): string {
    const access = props.bot?.access;
    if (access === undefined) return "";
    return accessScopeLabel(access);
  }

  function responseLabel(mode: ResponseMode): string {
    return mode === "all" ? t("bot.response.all") : t("bot.response.mentions");
  }

  // The Group reply mode saves on its own and never touches the access draft.
  // A refused write puts the switch back on what the Space still holds, so the
  // owner can press the other choice again.
  async function chooseResponseMode(next: ResponseMode) {
    if (props.busy || responsePending() || next === draft().responseMode) return;
    const botId = props.bot?.id;
    const request = ++responseRequest;
    setResponsePending(true);
    patch({ responseMode: next });
    let saved = false;
    try {
      saved = (await props.onResponseMode(next)) !== false;
    } catch {
      saved = false;
    }
    if (request !== responseRequest) return;
    setResponsePending(false);
    if (!saved && props.bot?.id === botId) {
      patch({ responseMode: props.bot?.response_mode ?? responseBaseline });
    }
  }

  // The Users the owner may name: everyone in the Space but the owner, once per
  // account id. Two Users who share a display name are still two accounts.
  const nameable = createMemo(() => {
    const owner = props.bot?.owner;
    const seen = new Set<string>();
    const users: User[] = [];
    for (const known of props.users) {
      if (known.id === owner || seen.has(known.id)) continue;
      seen.add(known.id);
      users.push(known);
    }
    return users;
  });
  const nameableIds = createMemo(() => new Set(nameable().map((known) => known.id)));

  // The named Users the draft holds: deduped by account id, without the owner,
  // and kept only while the Space still lists them. A Member who has left drops
  // out so the list is recalculated instead of sent and refused.
  const namedUsers = (): string[] => {
    const access = draft().access;
    if (access.kind !== "named") return [];
    const owner = props.bot?.owner;
    const valid = nameableIds();
    const seen = new Set<string>();
    const users: string[] = [];
    for (const id of access.users) {
      if (id === owner || seen.has(id) || !valid.has(id)) continue;
      seen.add(id);
      users.push(id);
    }
    return users;
  };

  // The named Users the Space holds and this page can still name. A shared
  // reader keeps their own row even when the People list is unavailable, but a
  // departed Member's bare identifier is not shown as if it were a name.
  function effectiveNamedIds(access: BotAccess): string[] {
    if (access.kind !== "named") return [];
    const owner = props.bot?.owner;
    const valid = nameableIds();
    return [
      ...new Set(
        access.users.filter((id) => id !== owner && (id === props.account.id || valid.has(id))),
      ),
    ];
  }

  // The summary on the Specific members row: who is picked, or what to do when the
  // list is empty. A long list keeps its first two names and its total.
  function namedSummary(): string {
    const names = namedUsers().map(userName);
    if (names.length === 0) return t("bot.access.named.choose");
    if (names.length <= 2) return names.join(", ");
    return t("bot.access.named.more", {
      names: names.slice(0, 2).join(", "),
      count: names.length,
    });
  }

  // The access the draft would send: the owner is always allowed, so it is
  // never named, Members the Space no longer lists are left out, and the
  // chosen Users travel sorted and without duplicates.
  function chosenAccess(): BotAccess {
    const access = draft().access;
    if (access.kind !== "named") return access;
    return { kind: "named", users: [...namedUsers()].sort() };
  }

  // Whether the draft names a different access from the one the Space holds.
  function accessChanged(): boolean {
    const held = props.bot?.access ?? { kind: "owner_only" as const };
    return !sameBotAccess(chosenAccess(), held, props.bot?.owner, nameableIds());
  }

  // Whether the draft is still the range the Space accepted from this page and
  // the Space has not moved to another one since.
  function accessSavedShown(): boolean {
    const saved = savedAccess();
    if (saved === null) return false;
    return sameBotAccess(chosenAccess(), saved, props.bot?.owner);
  }

  // What the saved status says, in the range the Space accepted. The names are
  // the ones the owner picked, as the picker showed them.
  function accessSavedNotice(): string {
    const saved = savedAccess();
    if (saved === null) return "";
    if (saved.kind === "everyone") return t("bot.access.saved.everyone");
    if (saved.kind === "owner_only") return t("bot.access.saved.ownerOnly");
    return t("bot.access.saved.named", {
      names: saved.users.map(userName).join(", "),
    });
  }

  // A save request or a page read keeps the loading label until it lands.
  const accessSaving = () => props.busy || accessPending();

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
  // choosing "Specific members" alone does not.
  const willShare = () => {
    const access = draft().access;
    if (access.kind === "everyone") return true;
    return access.kind === "named" && namedUsers().length > 0;
  };
  // Sharing a Bot on a Local or SSH Computer tells the owner the machine risk:
  // the people who may use the Bot make it act on that machine and approve
  // those actions themselves. Here "this machine" is the run target, not a
  // one-person Local Deployment.
  const sharingRisk = () => isOwner() && computerIsOwnMachine(props.computer) && willShare();
  const personalModelConflict = () => isOwner() && willShare() && personalModelInUse();
  // A dedicated Bot keeps its owner's saved memories when it replies to other
  // people. The owner reads the count; other readers learn neither the count
  // nor the entries.
  const sharedMemoryCount = () => {
    if (!isOwner() || props.bot?.primary === true) return 0;
    return props.bot?.owner_memory_count ?? 0;
  };

  // The public template link belongs to the Bot's owner on a Space that serves
  // public links, outside the Primary Bot. A never-published Bot shows no link
  // section; the existing Share as template row stays the way in.
  const templateLink = () =>
    props.publicPagesEnabled === true && isOwner() && props.bot?.primary !== true
      ? (props.templateLink ?? null)
      : null;
  const activeTemplateLink = () => {
    const current = templateLink();
    return current !== null && templateLinkIsActive(current) ? current : null;
  };
  const revokedTemplateLink = () => {
    const current = templateLink();
    return current !== null && templateLinkIsRevoked(current) ? current : null;
  };
  const showTemplateLink = () => activeTemplateLink() !== null || revokedTemplateLink() !== null;

  // A link that vanished (revoked from another client or a fresh read) closes
  // an armed confirmation on this page instead of leaving it over nothing.
  createEffect(
    () => activeTemplateLink() === null,
    (gone) => {
      if (gone) {
        setRevokeArmed(false);
        setRevokeError(null);
      }
    },
  );

  // Revokes the public link, then re-reads the shared status so the Chat card
  // and this panel move to Revoked together. A failure stays on the row.
  async function revokeTemplateLink() {
    const known = props.bot;
    if (known === null || revoking()) return;
    setRevoking(true);
    setRevokeError(null);
    try {
      await botTemplateRevoke(props.commands, { bot: known.id });
    } catch {
      if (props.bot?.id === known.id) {
        setRevoking(false);
        setRevokeError(t("bot.template.link.revokeError"));
      }
      return;
    }
    try {
      await props.onTemplateLinkChanged?.(known.id);
    } catch {
      if (props.bot?.id === known.id) {
        setRevoking(false);
        setRevokeError(t("bot.template.link.revokeError"));
      }
      setRevokeArmed(false);
      return;
    }
    if (props.bot?.id === known.id) {
      setRevoking(false);
      setRevokeArmed(false);
    }
  }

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
    if (props.busy || kind === draft().access.kind) return;
    if (draft().access.kind === "named") {
      // A selection that predates an authoritative change is not a shortcut
      // back to Named. Switching scopes must not launder it past the fresh Done
      // confirmation that the newer range requires.
      lastNamedUsers = namedAccessStale() ? null : namedUsers();
    }
    if (kind === "named") {
      const held = props.bot?.access;
      const preferred =
        lastNamedUsers ??
        (held !== undefined && held.kind === "named" ? [...new Set(held.users)] : []);
      const valid = nameableIds();
      const owner = props.bot?.owner;
      const users = [...new Set(preferred.filter((id) => id !== owner && valid.has(id)))];
      patch({ access: { kind: "named", users } });
      return;
    }
    setNamedAccessStale(false);
    patch({ access: { kind } });
  }

  function openPicker() {
    if (props.busy) return;
    pickerAccess = cloneBotAccess(props.bot?.access ?? { kind: "owner_only" });
    pickerBotId = props.bot?.id ?? null;
    setPickerQuery("");
    setPickerSelected(namedUsers());
    setPickerOpen(true);
  }

  function closePicker() {
    pickerAccess = null;
    pickerBotId = null;
    setPickerOpen(false);
    setPickerQuery("");
    setPickerSelected([]);
  }

  const filteredNameable = () => {
    const needle = pickerQuery().trim().toLowerCase();
    if (needle === "") return nameable();
    return nameable().filter(
      (known) =>
        known.display_name.toLowerCase().includes(needle) ||
        known.id.toLowerCase().includes(needle),
    );
  };

  // The picker's checked ids: still current Members, once each, never the owner.
  const pickedIds = (): string[] => {
    const owner = props.bot?.owner;
    const valid = nameableIds();
    const seen = new Set<string>();
    const ids: string[] = [];
    for (const id of pickerSelected()) {
      if (id === owner || seen.has(id) || !valid.has(id)) continue;
      seen.add(id);
      ids.push(id);
    }
    return ids;
  };

  function togglePicker(id: string, checked: boolean) {
    if (id === props.bot?.owner || !nameableIds().has(id)) return;
    setPickerSelected((current) => {
      const without = current.filter((known) => known !== id);
      return checked ? [...without, id] : without;
    });
  }

  // Done writes the picker's choice into the draft only; saving the range is a
  // separate press. Closing or cancelling leaves the draft as it was.
  function commitPicker() {
    const held = props.bot?.access ?? { kind: "owner_only" as const };
    if (
      pickerAccess === null ||
      pickerBotId !== (props.bot?.id ?? null) ||
      !sameBotAccess(held, pickerAccess, props.bot?.owner)
    ) {
      closePicker();
      return;
    }
    const ids = pickedIds();
    if (ids.length === 0) return;
    setNamedAccessStale(false);
    patch({ access: { kind: "named", users: ids } });
    closePicker();
  }

  function accessErrorMessage(): string {
    const reason = accessError();
    if (reason === null) return "";
    return t(reason === "" ? "bot.access.save.error.fallback" : "bot.access.save.error", {
      reason,
      access: accessLabel(props.bot?.access ?? { kind: "owner_only" }),
    });
  }

  // Both the sharing page's Save and the Primary Bot's one-press withdrawal
  // keep a refusal here. The write's result is separate from every later read,
  // and a retry leaves the old reason visible until it succeeds or replaces it.
  async function writeAccess(access: BotAccess): Promise<boolean> {
    const botAtStart = props.bot;
    const botId = botAtStart?.id;
    if (!botId) return false;
    const owner = props.bot?.owner;
    const heldBefore = cloneBotAccess(props.bot?.access ?? { kind: "owner_only" as const });
    const request = ++accessRequest;
    setSavedAccess(null);
    setAccessPending(true);
    let outcome: WriteOutcome;
    try {
      outcome = await props.onAccess(access);
    } catch (error) {
      outcome = { ok: false, error };
    }
    if (request !== accessRequest) return outcome?.ok === true;
    setAccessPending(false);
    if (props.bot?.id !== botId) return outcome?.ok === true;
    if (!outcome?.ok) {
      setAccessError(specificAccessError(outcome?.error));
      return false;
    }
    setAccessError(null);
    // The Primary Bot has no access draft to edit. Keep its snapshot on the
    // accepted range even when the read after the write fails. That accepted
    // range, rather than a possibly stale Bot prop, hides the reclaim block.
    if (botAtStart.primary === true) {
      patch({ access: cloneBotAccess(access) });
      setSavedAccess(cloneBotAccess(access));
      return true;
    }
    // The write is the save result, but the page may already show another
    // range: an event read can have moved the Space while the save was on its
    // way. Only the range saved or a range the page knew before the save can
    // have the read that follows the write still on its way or failed.
    const held = props.bot?.access ?? { kind: "owner_only" as const };
    if (sameBotAccess(held, heldBefore, owner) && props.bot !== botAtStart) {
      // A fresh page answer arrived while the write was pending and still says
      // the old range. That is the Space's current word, not a failed read.
      setSavedAccess(null);
      return true;
    }
    if (!sameBotAccess(held, access, owner) && !sameBotAccess(held, heldBefore, owner)) {
      setSavedAccess(null);
      return true;
    }
    // The read after an accepted write may lose to an event or fail. Mark the
    // accepted range as confirmed so a later read of any earlier range is
    // recognized as the Space moving, rather than matching the baseline.
    accessBaseline = cloneBotAccess(access);
    setSavedAccess(cloneBotAccess(access));
    return true;
  }

  async function saveAccess() {
    if (
      props.busy ||
      accessPending() ||
      !accessChanged() ||
      accessSavedShown() ||
      namedAccessStale() ||
      personalModelConflict()
    ) {
      return;
    }
    const access = chosenAccess();
    // A named access that names nobody is the same as the owner alone, and the
    // Space refuses it: the control asks for a name instead.
    if (access.kind === "named" && access.users.length === 0) return;
    await writeAccess(access);
  }

  // A Member who leaves the Space, or a fresh Users read, recalculates a named
  // draft: ids the Space no longer lists drop out, duplicates collapse by
  // account id, and the owner is never named.
  createEffect(
    () => {
      if (!isOwner()) return null;
      const access = draft().access;
      if (access.kind !== "named") return null;
      return { current: [...access.users], valid: namedUsers() };
    },
    (state) => {
      if (state === null) return;
      const { current, valid } = state;
      if (current.length === valid.length && current.every((id, at) => id === valid[at])) {
        return;
      }
      patch({ access: { kind: "named", users: valid } });
    },
  );

  // While the picker is open, the same recalculation prunes its checked ids.
  createEffect(
    () => (pickerOpen() ? pickedIds() : null),
    (valid) => {
      if (valid === null) return;
      setPickerSelected((current) =>
        current.length === valid.length && current.every((id, at) => id === valid[at])
          ? current
          : valid,
      );
    },
  );

  // What the Space holds is the authority for access and the Group reply mode.
  // A draft that still matched the old server state follows the new one (a
  // revoke, another client's save, a reload); a selection the owner already
  // changed stays theirs to save or discard.
  createEffect(
    () => ({
      id: props.bot?.id,
      owner: props.bot?.owner,
      access: cloneBotAccess(props.bot?.access ?? { kind: "owner_only" as const }),
      responseMode: props.bot?.response_mode ?? ("mentions" as ResponseMode),
      draftAccess: cloneBotAccess(draft().access),
      validUsers: nameableIds(),
    }),
    ({ id, owner, access, responseMode, draftAccess, validUsers }) => {
      if (!id || id !== shown) return;
      if (!sameBotAccess(access, accessBaseline, owner)) {
        const previous = accessBaseline;
        const current = draftAccess;
        const valid = validUsers;
        const clean = sameBotAccess(current, previous, owner, valid);
        accessBaseline = cloneBotAccess(access);
        // An uncommitted pick belongs to the range the owner opened. A newer
        // authoritative answer closes it rather than letting Done write that
        // old selection over the Space.
        closePicker();
        if (clean) {
          patch({ access: cloneBotAccess(access) });
          setNamedAccessStale(false);
        } else {
          setNamedAccessStale(
            current.kind === "named" && !sameBotAccess(current, access, owner, valid),
          );
        }
        // A range the Space moved to elsewhere is no longer the saved one.
        const saved = untrack(savedAccess);
        if (saved !== null && !sameBotAccess(access, saved, owner)) setSavedAccess(null);
      }
      if (responseMode !== responseBaseline) {
        const previous = responseBaseline;
        responseBaseline = responseMode;
        if (untrack(() => draft().responseMode) === previous) patch({ responseMode });
      }
      // A Users read can prune the last departed id from a named draft. If that
      // leaves it matching the authoritative range again, no old pick remains
      // to confirm.
      if (
        untrack(namedAccessStale) &&
        (draftAccess.kind !== "named" || sameBotAccess(draftAccess, access, owner, validUsers))
      ) {
        setNamedAccessStale(false);
      }
    },
  );

  // A failed save stops being news once the draft matches what the Space holds
  // again. The Primary Bot has no draft: its refusal stays until the Space
  // reaches the private range, another Bot opens, or a retry succeeds.
  createEffect(
    () => {
      const primary = props.bot?.primary === true;
      const held = props.bot?.access ?? { kind: "owner_only" as const };
      return {
        error: accessError() !== null,
        changed: primary
          ? !sameBotAccess(held, { kind: "owner_only" }, props.bot?.owner)
          : accessChanged(),
        pending: accessPending(),
      };
    },
    ({ error, changed, pending }) => {
      if (error && !changed && !pending) setAccessError(null);
    },
  );

  // The picker belongs to the access page; leaving it discards an open choice.
  createEffect(
    () => section() !== "share",
    (away) => {
      if (away) closePicker();
    },
  );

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
  // The Computer's own local MCP servers, when its daemon reported any or
  // refused its configuration. The server rows stay on that machine; Tools
  // names them quietly beside the Space's own plugins and links to the machine.
  const computerMcpServers = () => props.computer?.mcp_servers ?? [];
  const computerMcpError = () => {
    const error = props.computer?.mcp_error;
    return error !== undefined && error !== "" ? mcpConfigErrorText(error) : null;
  };
  const computerMcpName = () =>
    props.computer === null ? "" : computerDisplayName(props.computer, props.computers);
  const hasComputerMcp = () =>
    props.computer !== null && (computerMcpServers().length > 0 || computerMcpError() !== null);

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

  // Keep the native thumb draggable, including when the pointer approaches
  // the edge before the first scroll. Moving away never interrupts scrolling.
  const [scrolling, setScrolling] = createSignal(false);
  const [nearEdge, setNearEdge] = createSignal(false);
  let scrollTimer: ReturnType<typeof setTimeout> | undefined;
  function showScrollThumb() {
    setScrolling(true);
    clearTimeout(scrollTimer);
    scrollTimer = setTimeout(() => setScrolling(false), 1000);
  }
  onCleanup(() => clearTimeout(scrollTimer));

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
      root?.querySelector<HTMLElement>(`[data-bot-tab="${from}"]`)?.focus({ preventScroll: true });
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
    if (isOwner() && known.primary !== true && props.onShareAsTemplate) {
      items.push({
        label: t("bot.template.share"),
        icon: "share",
        disabled: props.busy,
        onSelect: () => props.onShareAsTemplate?.(known),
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
  const responseModeControl = () => (
    <SegmentedControl<ResponseMode>
      label={t("bot.response.group")}
      value={draft().responseMode}
      disabled={props.busy || responsePending()}
      items={[
        { value: "mentions", label: t("bot.response.mentions") },
        { value: "all", label: t("bot.response.all") },
      ]}
      onChange={(next) => void chooseResponseMode(next)}
    />
  );

  const groupResponseSection = () => (
    <section class="bot-section bot-section--reply" aria-label={t("bot.response.group")}>
      <Show
        when={isOwner()}
        fallback={
          <div class="detail-list">
            <Row label={t("bot.response.group")}>
              <span>{responseLabel(props.bot?.response_mode ?? "mentions")}</span>
            </Row>
          </div>
        }
      >
        <h2 class="bot-section__title">{t("bot.response.group")}</h2>
        {responseModeControl()}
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
        fallback={<EmptyState live class="bot-panel__loading" title={t("bot.loading")} />}
      >
        {(bot) => (
          <div
            class="page__body"
            data-show-thumb={scrolling() || nearEdge() ? "true" : undefined}
            onScroll={showScrollThumb}
            onPointerMove={(event) => {
              if (event.pointerType !== "touch") {
                setNearEdge(event.currentTarget.getBoundingClientRect().right - event.clientX < 22);
              }
            }}
            onPointerLeave={() => setNearEdge(false)}
          >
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
                      <Input
                        class="bot-settings__name"
                        name="bot_name"
                        type="text"
                        ariaLabel={t("bot.section.name")}
                        ariaInvalid={draft().name.trim() === ""}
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
                    <Show when={props.bot?.primary === true}>
                      <p class="bot-settings__primary-note" data-bot-primary-note>
                        {t("bot.primary.note")}
                      </p>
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

                  <div class="bot-settings__form">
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
                        <Field label={t("bot.settings.description")}>
                          <Input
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
                        </Field>
                      </Show>
                      <Show when={descriptionError()}>
                        <p class="field__error" role="alert" data-bot-description-error>
                          {t("bot.settings.description.error")}
                        </p>
                      </Show>
                    </div>

                    <div class="bot-settings__note">
                      <div class="bot-settings__note-head">
                        <label class="field__label" for="bot-instructions">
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
                            {(instructions) => (
                              <div class="bot-settings__read">{instructions()}</div>
                            )}
                          </Show>
                        }
                      >
                        <div class="bot-settings__edit-note">
                          <Textarea
                            class="bot-settings__instructions"
                            id="bot-instructions"
                            name="bot_instructions"
                            ariaLabel={t("bot.settings.instructions")}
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
                              if (draft().instructions.trim() !== instructionSaved().trim()) {
                                saveInline(commitInstructions);
                              }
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
                  </div>

                  <div class="bot-settings__group">
                    <button
                      class="bot-settings__row"
                      type="button"
                      data-bot-tab="memory"
                      onClick={() => openSection("memory")}
                    >
                      <Icon name="book" size="lg" />
                      <span class="bot-settings__row-label">{t("bot.section.memory")}</span>
                      <span class="bot-settings__row-value">{memoryValue()}</span>
                      <Icon name="chevron-right" class="bot-settings__chevron" />
                    </button>
                    <div class="bot-settings__row" data-bot-row="model">
                      <Icon name="cpu" size="lg" />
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
                    <div
                      class="bot-settings__row bot-settings__row--stack bot-settings__row--voice"
                      data-bot-row="voice"
                    >
                      <Icon name="play" size="lg" />
                      <div class="bot-settings__stack">
                        <Show
                          when={isOwner()}
                          fallback={
                            <span class="bot-settings__row-label">{t("bot.settings.voice")}</span>
                          }
                        >
                          <label class="bot-settings__row-label" for="bot-voice">
                            {t("bot.settings.voice")}
                          </label>
                        </Show>
                        <p class="bot-settings__row-help" data-bot-voice-note>
                          {t("bot.settings.voice.note")}
                        </p>
                      </div>
                      <div class="bot-settings__row-value bot-settings__voice">
                        <Show
                          when={isOwner()}
                          fallback={
                            <span>
                              {voice() === "" ? t("bot.settings.voice.default") : voice()}
                            </span>
                          }
                        >
                          <Select
                            id="bot-voice"
                            name="bot_voice"
                            size="sm"
                            inline
                            ariaLabel={t("bot.settings.voice")}
                            value={voiceCustom() ? CUSTOM_VOICE : voice()}
                            onChange={(event) => chooseVoice(event.currentTarget.value)}
                          >
                            <option value="">{t("bot.settings.voice.default")}</option>
                            <For each={SPEECH_VOICES}>
                              {(option) => <option value={option}>{option}</option>}
                            </For>
                            <Show when={voice() !== "" && !SPEECH_VOICES.includes(voice())}>
                              <option value={voice()}>{voice()}</option>
                            </Show>
                            <option value={CUSTOM_VOICE}>{t("bot.settings.voice.custom")}</option>
                          </Select>
                        </Show>
                      </div>
                    </div>
                    <Show when={isOwner() && voiceCustom()}>
                      <div class="bot-settings__custom">
                        <Input
                          id="bot-voice-custom"
                          name="bot_voice_custom"
                          size="sm"
                          value={voiceDraft()}
                          maxlength={64}
                          pattern={SPEECH_VOICE_ID_PATTERN}
                          placeholder={t("bot.settings.voice.customPlaceholder")}
                          ariaLabel={t("bot.settings.voice.custom")}
                          onInput={(event) => editCustomVoice(event.currentTarget.value)}
                          onChange={(event) => editCustomVoice(event.currentTarget.value)}
                        />
                      </div>
                    </Show>
                    <Show when={props.standing.supported}>
                      <button
                        class="bot-settings__row"
                        type="button"
                        data-bot-tab="standing"
                        onClick={() => openSection("standing")}
                      >
                        <Icon name="repeat" size="lg" />
                        <span class="bot-settings__row-label">{t("bot.tab.standing")}</span>
                        <Icon name="chevron-right" class="bot-settings__chevron" />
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
                        <Icon name="users" size="lg" />
                        <span class="bot-settings__row-label">{t("bot.settings.access")}</span>
                        <span class="bot-settings__row-value">{accessRowLabel()}</span>
                        <Icon name="chevron-right" class="bot-settings__chevron" />
                      </button>
                    </div>
                  </Show>

                  {/* Sharing a static template is distinct from who may use
                      this live Bot: the owner creates a clean copy others
                      import as a new Bot, and the Primary Bot never offers it. */}
                  <Show when={isOwner() && bot().primary !== true && props.onShareAsTemplate}>
                    <div class="bot-settings__group">
                      <button
                        class="bot-settings__row"
                        type="button"
                        data-bot-share-template
                        disabled={props.busy}
                        onClick={() => props.onShareAsTemplate?.(bot())}
                      >
                        <Icon name="share" size="sm" />
                        <span class="bot-settings__row-label">
                          {t("bot.template.share")}
                          <span class="bot-settings__row-note">{t("bot.template.shareHint")}</span>
                        </span>
                        <Icon name="chevron-right" size="sm" class="bot-settings__chevron" />
                      </button>
                    </div>
                  </Show>

                  {/* The live public link of this Bot's template: the owner
                      copies it or shows its QR code, updates it through the
                      curation flow, or revokes it in two steps. A Local or
                      non-serving Space, another reader, and the Primary Bot
                      never see it. */}
                  <Show when={showTemplateLink()}>
                    <div
                      class="bot-settings__group bot-template-link-panel"
                      data-bot-template-link={activeTemplateLink() ? "active" : "revoked"}
                    >
                      <Show
                        when={activeTemplateLink()}
                        fallback={
                          <Show when={revokedTemplateLink()}>
                            <div
                              class="bot-template-link-panel__revoked"
                              data-template-link-status="revoked"
                            >
                              <Icon name="link" size="lg" />
                              <div class="bot-settings__stack">
                                <span class="bot-settings__row-label">
                                  {t("bot.template.link.title")}
                                </span>
                                <span class="bot-template-link-panel__status">
                                  {t("bot.template.link.revoked")}
                                </span>
                                <p class="bot-settings__row-help">
                                  {t("bot.template.link.revokedHint")}
                                </p>
                              </div>
                            </div>
                          </Show>
                        }
                      >
                        {(current) => (
                          <div
                            class="bot-template-link-panel__active"
                            data-template-link-status="active"
                          >
                            <div class="bot-template-link-panel__head">
                              <Icon name="link" size="lg" />
                              <div class="bot-settings__stack">
                                <span class="bot-settings__row-label">
                                  {t("bot.template.link.title")}
                                </span>
                                <p class="bot-settings__row-help">{t("bot.template.link.hint")}</p>
                              </div>
                            </div>
                            <div class="bot-template-link-panel__body">
                              <BotTemplateLink
                                url={current().url ?? ""}
                                publishedAt={current().published_at}
                              />
                              <div class="bot-template-link-panel__actions">
                                <Show when={props.onShareAsTemplate}>
                                  <Button
                                    variant="quiet"
                                    size="sm"
                                    icon="share"
                                    disabled={props.busy}
                                    onClick={() => props.onShareAsTemplate?.(bot())}
                                  >
                                    {t("bot.template.link.update")}
                                  </Button>
                                </Show>
                                <InlineConfirm
                                  class="bot-template-link-panel__revoke"
                                  armed={revokeArmed()}
                                  label={t("bot.template.link.revoke")}
                                  confirmLabel={t("bot.template.link.revokeConfirm")}
                                  hint={t("bot.template.link.revokeHint")}
                                  actionVariant="quiet"
                                  actionSize="sm"
                                  disabled={props.busy || revoking()}
                                  working={revoking()}
                                  onArm={() => setRevokeArmed(true)}
                                  onCancel={() => setRevokeArmed(false)}
                                  onConfirm={revokeTemplateLink}
                                  fallback={() => root}
                                />
                              </div>
                              <Show when={revokeError()}>
                                {(message) => (
                                  <p
                                    class="field__error bot-template-link-panel__error"
                                    role="alert"
                                    data-template-link-error
                                  >
                                    {message()}
                                  </p>
                                )}
                              </Show>
                            </div>
                          </div>
                        )}
                      </Show>
                    </div>
                  </Show>

                  <div class="bot-settings__group">
                    <div class="bot-settings__row bot-settings__row--switch">
                      <Icon name="bell" size="lg" />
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
                    <Show when={props.soloLocal}>
                      <div
                        class={[
                          "bot-settings__row",
                          {
                            "bot-settings__row--stack": isOwner(),
                            "bot-settings__row--response": isOwner(),
                          },
                        ]}
                        data-bot-row="response"
                      >
                        <Icon name="users" size="lg" />
                        <Show
                          when={isOwner()}
                          fallback={
                            <>
                              <span class="bot-settings__row-label">{t("bot.response.group")}</span>
                              <span class="bot-settings__row-value">
                                {responseLabel(props.bot?.response_mode ?? "mentions")}
                              </span>
                            </>
                          }
                        >
                          <div class="bot-settings__stack">
                            <span class="bot-settings__row-label">{t("bot.response.group")}</span>
                            <p class="bot-settings__row-help">{t("bot.response.note")}</p>
                          </div>
                          {responseModeControl()}
                        </Show>
                      </div>
                    </Show>
                  </div>

                  {/* A Primary Bot shared before the built-in rule stays usable
                      as its owner's own: one gentle note and one press makes it
                      private again. */}
                  <Show
                    when={
                      isOwner() &&
                      bot().primary === true &&
                      bot().access.kind !== "owner_only" &&
                      savedAccess()?.kind !== "owner_only"
                    }
                  >
                    <div class="bot-settings__group" data-bot-primary-shared>
                      <div class="bot-settings__row">
                        <span class="bot-settings__row-note">
                          {t("bot.access.primary.shared.note")}
                        </span>
                        <Button
                          size="sm"
                          variant="soft"
                          disabled={props.busy || accessPending()}
                          onClick={() => void writeAccess({ kind: "owner_only" })}
                        >
                          {t("bot.access.primary.reclaim")}
                        </Button>
                      </div>
                      <Show when={accessError() !== null}>
                        <p
                          class="field__error bot-access__error"
                          role="alert"
                          data-bot-access-error
                        >
                          {accessErrorMessage()}
                        </p>
                      </Show>
                    </div>
                  </Show>

                  <div class="bot-settings__group">
                    <button
                      class="bot-settings__row bot-settings__row--fold"
                      type="button"
                      data-bot-advanced
                      aria-expanded={advanced() ? "true" : "false"}
                      aria-controls="bot-advanced"
                      onClick={() => setAdvanced(!advanced())}
                    >
                      <Icon name="wrench" size="lg" />
                      <span class="bot-settings__row-label">{t("bot.settings.advanced")}</span>
                      <Icon name="chevron-down" class="bot-settings__chevron" />
                    </button>
                    <Show when={advanced()}>
                      <div id="bot-advanced" class="bot-settings__sub" data-bot-advanced-panel>
                        <button
                          class="bot-settings__row"
                          type="button"
                          data-bot-tab="computer"
                          onClick={() => openSection("computer")}
                        >
                          <Icon name="monitor" />
                          <span class="bot-settings__row-label">{t("bot.settings.computer")}</span>
                          <span class="bot-settings__row-value">
                            {unpairedHome()
                              ? t("settings.computers.status.notPaired")
                              : kindLabel()}
                          </span>
                          <Icon name="chevron-right" class="bot-settings__chevron" />
                        </button>
                        <button
                          class="bot-settings__row"
                          type="button"
                          data-bot-tab="tools"
                          onClick={() => openSection("tools")}
                        >
                          <Icon name="key" />
                          <span class="bot-settings__row-label">{t("bot.settings.tools")}</span>
                          <Icon name="chevron-right" class="bot-settings__chevron" />
                        </button>
                        <Show when={isOwner()}>
                          <button
                            class="bot-settings__row"
                            type="button"
                            data-bot-tab="rules"
                            onClick={() => openSection("rules")}
                          >
                            <Icon name="shield" />
                            <span class="bot-settings__row-label">{t("bot.section.rules")}</span>
                            <Icon name="chevron-right" class="bot-settings__chevron" />
                          </button>
                        </Show>
                      </div>
                    </Show>
                    <button
                      class="bot-settings__row"
                      type="button"
                      data-bot-tab="activity"
                      onClick={() => openSection("activity")}
                    >
                      <Icon name="chart" size="lg" />
                      <span class="bot-settings__row-label">{t("bot.settings.usage")}</span>
                      <Icon name="chevron-right" class="bot-settings__chevron" />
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
                      busy={() => props.busy}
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
                          <>
                            <div class="detail-list">
                              <Row label={t("bot.access.mode")}>
                                <span>{accessScopeLabel(bot().access)}</span>
                              </Row>
                              <Row label={t("bot.info.owner")} note={t("bot.info.owner.note")}>
                                <span>{ownerName()}</span>
                              </Row>
                            </div>
                            <Show when={bot().access.kind === "named"}>
                              <div class="bot-access__members" data-bot-access-members>
                                <h3 class="bot-access__members-title">
                                  {t("bot.access.named")}
                                  <span class="bot-access__members-count">
                                    {effectiveNamedIds(bot().access).length}
                                  </span>
                                </h3>
                                <ul class="bot-access__members-list">
                                  <For each={effectiveNamedIds(bot().access)}>
                                    {(id) => (
                                      <li class="bot-access__member" data-bot-access-member={id}>
                                        <Avatar name={userName(id)} small />
                                        <span class="bot-access__member-name">
                                          {id === props.account.id
                                            ? t("bot.access.member.you", { name: userName(id) })
                                            : userName(id)}
                                        </span>
                                      </li>
                                    )}
                                  </For>
                                </ul>
                              </div>
                            </Show>
                          </>
                        }
                      >
                        <Row label={t("bot.info.owner")} note={t("bot.info.owner.note")}>
                          <span>{ownerName()}</span>
                        </Row>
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
                            <button
                              class="bot-access__pick"
                              type="button"
                              data-bot-access-pick
                              title={t("bot.access.named.pick")}
                              disabled={props.busy}
                              onClick={openPicker}
                            >
                              <Icon name="users" size="sm" />
                              <span class="bot-access__pick-text">{namedSummary()}</span>
                              <Icon
                                name="chevron-right"
                                size="sm"
                                class="bot-access__pick-chevron"
                              />
                            </button>
                          </Show>
                          {/* W96: opening a Bot on a Local or SSH Computer to other
                              Users carries the machine risk, and the record
                              cannot limit what they make it do there. */}
                          <Show when={sharingRisk()}>
                            <div class="bot-settings__risk" role="note" data-sharing-risk-note>
                              <p class="bot-section__note">
                                {t("bot.access.risk", { owner: props.account.display_name })}
                              </p>
                              <Show when={props.computer?.kind === "local"}>
                                <p class="bot-section__note">{t("bot.access.collaboration")}</p>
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
                          <Show when={accessError() !== null}>
                            <p
                              class="field__error bot-access__error"
                              role="alert"
                              data-bot-access-error
                            >
                              {accessErrorMessage()}
                            </p>
                          </Show>
                          <Show when={accessSavedShown()}>
                            <p
                              class="bot-access__saved"
                              role="status"
                              aria-live="polite"
                              data-bot-access-saved
                            >
                              <Icon name="check" size="sm" />
                              {accessSavedNotice()}
                            </p>
                          </Show>
                          <div class="bot-section__foot">
                            <Button
                              variant="primary"
                              data-bot-access-save
                              icon={accessSavedShown() && !accessSaving() ? "check" : undefined}
                              disabled={
                                props.busy ||
                                accessPending() ||
                                !accessChanged() ||
                                accessSavedShown() ||
                                namedAccessStale() ||
                                personalModelConflict() ||
                                (draft().access.kind === "named" && namedUsers().length === 0)
                              }
                              onClick={() => void saveAccess()}
                            >
                              {accessSaving()
                                ? t("bot.access.saving")
                                : accessSavedShown()
                                  ? t("bot.access.saved")
                                  : accessError() !== null
                                    ? t("bot.access.save.retry")
                                    : t("bot.access.save")}
                            </Button>
                          </div>
                        </div>
                      </Show>
                    </section>
                    {groupResponseSection()}
                    <Show when={pickerOpen()}>
                      <DialogShell
                        title={t("bot.access.named.pick")}
                        closeLabel={t("common.close")}
                        size="sm"
                        class="bot-picker"
                        bodyClass="bot-picker__body"
                        onClose={closePicker}
                        initialFocus={() => pickerSearch}
                        customFooter={
                          <footer class="dialog__foot bot-picker__foot">
                            <p class="bot-picker__count" role="status" aria-live="polite">
                              {t("bot.access.picker.selected", { count: pickedIds().length })}
                            </p>
                            <div class="bot-picker__actions">
                              <Button variant="quiet" onClick={closePicker}>
                                {t("common.cancel")}
                              </Button>
                              <Button
                                variant="primary"
                                data-bot-picker-done
                                disabled={props.busy || pickedIds().length === 0}
                                onClick={commitPicker}
                              >
                                {t("bot.access.picker.done")}
                              </Button>
                            </div>
                          </footer>
                        }
                      >
                        <SearchInput
                          ref={(element) => {
                            pickerSearch = element;
                          }}
                          name="bot_access_member_search"
                          spellcheck={false}
                          value={pickerQuery()}
                          onInput={(value) => setPickerQuery(value)}
                          placeholder={t("bot.access.picker.search")}
                          ariaLabel={t("bot.access.picker.search")}
                          clearLabel={t("common.clearSearch")}
                        />
                        <Show
                          when={nameable().length > 0}
                          fallback={
                            <p class="rows__empty bot-picker__empty">
                              {t("bot.access.named.empty")}
                            </p>
                          }
                        >
                          <Show
                            when={filteredNameable().length > 0}
                            fallback={
                              <p class="rows__empty bot-picker__empty">
                                {t("bot.access.picker.noMatch")}
                              </p>
                            }
                          >
                            <div class="rows bot-picker__list">
                              <For each={filteredNameable()}>
                                {(known) => (
                                  <Checkbox
                                    class="bot-picker__row"
                                    name={`access_user_${known.id}`}
                                    checked={pickedIds().includes(known.id)}
                                    disabled={props.busy}
                                    onChange={(checked) => togglePicker(known.id, checked)}
                                  >
                                    <span class="bot-picker__who">
                                      <Avatar name={known.display_name} small />
                                      <span class="bot-picker__name">{known.display_name}</span>
                                    </span>
                                  </Checkbox>
                                )}
                              </For>
                            </div>
                          </Show>
                        </Show>
                      </DialogShell>
                    </Show>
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
                      <Show when={hasComputerMcp() && props.computer}>
                        {(computer) => (
                          <section
                            class="bot-tools-computer"
                            aria-label={t("bot.tools.computer.title", {
                              computer: computerMcpName(),
                            })}
                          >
                            <h3 class="bot-section__sub">
                              {t("bot.tools.computer.title", { computer: computerMcpName() })}
                            </h3>
                            <Show when={computerMcpServers().length > 0}>
                              <p class="bot-section__note">{t("bot.tools.computer.note")}</p>
                              <ul class="bot-tools-computer__list">
                                <For each={computerMcpServers()}>
                                  {(server) => (
                                    <li class="bot-tools-computer__row">
                                      <span class="bot-tools-computer__name">{server.name}</span>
                                      <span class={`bot-tools-computer__state is-${server.state}`}>
                                        {t(mcpStateKey(server.state))}
                                      </span>
                                      <span class="bot-tools-computer__tools">
                                        {mcpToolsLabel(server.tool_count)}
                                      </span>
                                    </li>
                                  )}
                                </For>
                              </ul>
                            </Show>
                            <Show when={computerMcpError()}>
                              {(error) => (
                                <p class="bot-tools-computer__error" role="alert">
                                  {error()}
                                </p>
                              )}
                            </Show>
                            <Show when={props.onOpenComputerSettings}>
                              {(open) => (
                                <Button
                                  variant="link"
                                  class="bot-tools-computer__open"
                                  onClick={() => open()(computer().id)}
                                >
                                  {t("bot.tools.computer.open", {
                                    computer: computerMcpName(),
                                  })}
                                </Button>
                              )}
                            </Show>
                          </section>
                        )}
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
                      busy={() => props.busy}
                      onRulesRemove={props.onRulesRemove}
                      onMemorySave={props.onMemorySave}
                      onMemoryRemove={props.onMemoryRemove}
                      onOpenApprovals={props.onOpenApprovals}
                      parts={isOwner() ? "rules" : "memory"}
                      memoryNote={
                        isOwner() ? undefined : t("bot.settings.memory.note", { name: bot().name })
                      }
                    />
                  </Match>

                  <Match when={section() === "standing"}>
                    <BotStandingWork
                      bot={bot()}
                      soloLocal={props.soloLocal}
                      standing={props.standing}
                      onLoad={props.onStandingLoad}
                      onManage={props.onOpenAutomations}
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
