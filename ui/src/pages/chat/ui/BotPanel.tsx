import type { JSX } from "@solidjs/web";
import {
  createEffect,
  createMemo,
  createSignal,
  createTrackedEffect,
  For,
  Loading,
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
  AccountCreditSummary,
  AutomationView,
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
  InstalledPlugin,
  McpServer,
  MemoryList,
  Model,
  NotificationScope,
  Provider,
  ResponseMode,
  Rule,
  RunActivity,
  Skill,
  ThinkingLevel,
  User,
  VoiceConfig,
} from "@/shared/api";
import {
  botVoiceChoice,
  SPEECH_VOICES,
  setBotVoiceChoice,
  speechVoiceChoice,
  speechVoiceChoiceRevision,
} from "@/shared/dictation";
import { api } from "@/shared/http";
import { t } from "@/shared/i18n";
import {
  computerDisplayName,
  supportsComputerMcp as computerSupportsMcp,
  mcpConfigErrorText,
  mcpStateKey,
  mcpToolsLabel,
} from "@/shared/lib/computers";
import type { WriteOutcome } from "@/shared/lib/errors";
import { openShortcutLayer } from "@/shared/lib/interaction";
import { modelSourceLabel } from "@/shared/lib/models";
import ActionMenu, { type ActionMenuItem } from "@/shared/ui/ActionMenu";
import Avatar from "@/shared/ui/Avatar";
import Banner from "@/shared/ui/Banner";
import Button from "@/shared/ui/Button";
import Row from "@/shared/ui/DetailRow";
import EmptyState from "@/shared/ui/EmptyState";
import FaultBoundary from "@/shared/ui/FaultBoundary";
import { Field, Input, Select, Textarea } from "@/shared/ui/Field";
import Icon from "@/shared/ui/Icon";
import IconButton from "@/shared/ui/IconButton";
import InlineConfirm from "@/shared/ui/InlineConfirm";
import PageHeader from "@/shared/ui/PageHeader";
import SegmentedControl from "@/shared/ui/SegmentedControl";
import StatePill from "@/shared/ui/StatePill";
import SwitchControl from "@/shared/ui/Switch";
import { TooltipPopover, useTooltip } from "@/shared/ui/Tooltip";
import {
  CARTESIA_DEFAULT_VOICE,
  CARTESIA_VOICES,
  type CartesiaVoice,
  currentVoiceConfig,
  loadVoiceConfig,
  ttsApiForConfig,
  voiceCompatibleWithApi,
} from "@/shared/voice";
import type { AutomationState } from "../model/automation";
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
import { createNotificationMuteToggle } from "../model/notifications";
import type { BotPanelEntry, BotPanelIntent } from "../model/panels";
import BotAutomations from "./BotAutomations";
import BotModelPicker from "./BotModelPicker";
import BotTemplateLink from "./BotTemplateLink";
import ActivityTab from "./botPanel/ActivityTab";
import { refusedAccessMessage, specificAccessError } from "./botPanel/accessError";
import BotShare from "./botPanel/BotShare";
import ComputerTab, { computerKindLabel, moveTargets } from "./botPanel/ComputerTab";
import RulesTab from "./botPanel/RulesTab";
import { cloneAccess, namedMembers, sameAccess } from "./botPanel/shareAccess";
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
  "automations",
] as const;
type Section = (typeof SECTIONS)[number];

// The sections the home folds behind Advanced settings, and the entry a caller
// may deep-link to. `info` is the home; `activity` is the usage and runs page.
export type { BotPanelEntry, BotPanelIntent };

const ADVANCED = new Set<Section>(["computer", "tools", "rules"]);

// The page a deep link names, keeping the home for an entry the Space cannot
// show (an older Space has no Automations to link to).
function entrySection(
  entry: BotPanelEntry | "share" | undefined,
  automationSupported: boolean,
  soloLocal: boolean,
  primary: boolean,
  owner: boolean,
): Section {
  const requested = entry ?? "info";
  if (requested === "automations" && !automationSupported) return "info";
  // The owner's access editor is the Share sheet, so only a reader who is not
  // the owner still reaches the old read-only page by a deep link. A personal
  // Local Deployment hides it and the Primary Bot is always the owner's own.
  if (requested === "share" && (soloLocal || primary || owner)) return "info";
  return requested;
}

function BotPictureButton(props: {
  name: string;
  picture?: Bot["picture"];
  label: string;
  editing?: boolean;
  disabled?: boolean;
  onClick: () => void;
}) {
  const [anchor, setAnchor] = createSignal<HTMLButtonElement>();
  const tip = useTooltip({
    content: () => props.label,
    anchor,
    disabled: () => Boolean(props.disabled),
    describe: () => false,
    keyboardFocusOnly: true,
  });

  return (
    <>
      <button
        ref={setAnchor}
        class={`bot-settings__avatar-button${
          props.editing ? " bot-settings__avatar-button--editing" : ""
        }`}
        type="button"
        data-bot-picture
        aria-label={props.label}
        disabled={props.disabled}
        onMouseEnter={tip.onMouseEnter}
        onMouseLeave={tip.onMouseLeave}
        onPointerDown={tip.onPointerDown}
        onFocus={tip.onFocusIn}
        onBlur={tip.onFocusOut}
        onClick={props.onClick}
      >
        <BotAvatar
          name={props.name}
          size="xl"
          picture={props.picture}
          class="bot-settings__avatar"
        />
        <span class="bot-settings__avatar-veil" aria-hidden="true">
          <Icon name="edit" size="sm" />
        </span>
      </button>
      <TooltipPopover
        anchor={anchor()}
        open={tip.open()}
        tooltipId={tip.tooltipId}
        content={props.label}
        onClose={tip.hide}
      />
    </>
  );
}

function ShareButton(props: {
  class: string;
  ariaLabel: string;
  tooltip: string;
  disabled?: boolean;
  onClick: () => void;
  children: JSX.Element;
}) {
  const [anchor, setAnchor] = createSignal<HTMLButtonElement>();
  const tip = useTooltip({
    content: () => props.tooltip,
    anchor,
    disabled: () => Boolean(props.disabled),
    describe: () => false,
    keyboardFocusOnly: true,
  });

  return (
    <>
      <button
        ref={setAnchor}
        class={props.class}
        type="button"
        data-bot-share
        aria-haspopup="dialog"
        aria-label={props.ariaLabel}
        disabled={props.disabled}
        onMouseEnter={tip.onMouseEnter}
        onMouseLeave={tip.onMouseLeave}
        onPointerDown={tip.onPointerDown}
        onFocus={tip.onFocusIn}
        onBlur={tip.onFocusOut}
        onClick={props.onClick}
      >
        {props.children}
      </button>
      <TooltipPopover
        anchor={anchor()}
        open={tip.open()}
        tooltipId={tip.tooltipId}
        content={props.tooltip}
        onClose={tip.hide}
      />
    </>
  );
}

function channelName(kind: ChannelSummary["kind"]): string {
  if (kind === "weixin") return t("bot.settings.channels.weixin");
  if (kind === "telegram") return t("bot.settings.channels.telegram");
  return "";
}

function channelStateLabel(status: ChannelSummary["status"], channels: string): string {
  const named = channels === "" ? "" : ` · ${channels}`;
  switch (status) {
    case "reauth_required":
      return `${t("settings.channels.state.reauth")}${named}`;
    case "paused":
      return `${t("settings.channels.state.paused")}${named}`;
    case "disabled":
      return `${t("settings.channels.state.disabled")}${named}`;
    default:
      return t("bot.settings.channels.connected", { channels });
  }
}

interface BotPanelProps {
  // A caller may deep-link the access page by name even though the public
  // entries never include it; a personal Local Deployment sends it home.
  initialTab?: BotPanelEntry | "share";
  // A one-time request from the Bot's profile: expand the identity editor, or
  // open the picture chooser. It names its Bot, so a page that shows another
  // Bot never runs it.
  intent?: { bot: string; kind: BotPanelIntent } | null;
  onIntentHandled?: () => void;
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
  // The Account's Deployment credit status and Console Billing link, so the
  // Model chooser marks Free vs credit-blocked Deployment Models consistently.
  deploymentCredit?: AccountCreditSummary | null;
  billingUrl?: string | null;
  // Whether the Space policy allows Personal Models. A false policy removes
  // them from the Model chooser instead of letting a pick fail at the Space.
  allowPersonalProviders?: boolean;
  // The catalog vendors, so each group carries the name Readers know.
  vendors?: CatalogVendor[];
  // The Space's speech Models, read once by the shell. The listed TTS API
  // decides which voice list this device offers; absent lets the panel read it.
  voiceConfig?: VoiceConfig | null;
  rules: Rule[];
  // The entries the Bot keeps, and the room each kind has left.
  memories: MemoryList;
  // The Space's Users, so the owner row names the owner. A Space can be read by
  // a User who does not read the People list, so an unknown owner stays unnamed.
  users: User[];
  // The skills, MCP servers, and installed packages the Space lists, so Tools
  // lets the owner toggle them directly for this Bot.
  skills: Skill[];
  mcps: McpServer[];
  packages?: InstalledPlugin[];
  /** Whether this Space runs worker-backed Hosted Computers with a daemon. */
  computeSupported?: boolean;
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
  onToggleTools?: (serverIds: string[], skillIds: string[], enabled: boolean) => Promise<boolean>;
  onManagePlugins: (tab?: "discover" | "added") => void;
  onRequestDelete: () => void;
  // Opens the Bot's 1:1 Chat and asks it for a clean template to share. Owner
  // only, and absent for the Primary Bot.
  onShareAsTemplate?: (bot: Bot) => void;
  // Whether the Space serves public template links. A Local or non-serving
  // Space renders no link section, no Revoke, and no QR code.
  publicPagesEnabled?: boolean;
  // Whether 24-hour temporary Bot chat links are enabled for this Space.
  tempChatEnabled?: boolean;
  // The owner's shared public template link status for this Bot, or null when
  // no status was read (never published, another reader, or a failed read).
  templateLink?: BotTemplateStatusResult | null;
  // Re-reads the shared link status after this page revokes the link, so the
  // Chat card and this page agree.
  onTemplateLinkChanged?: (bot: string) => unknown;
  onModel: (model: string | null, thinking: ThinkingLevel | null) => Promise<boolean>;
  // True while Settings covers the Chat; closing it re-reads the channel row.
  settingsOpen?: boolean;
  // Whether this Deployment exposes WeChat or Telegram. The Primary Bot keeps
  // its discovery row even before a connection exists.
  channelsEnabled?: boolean;
  // Opens Settings → Channels. Absent where the shell has no Settings route.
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
  // Opens Settings → Computers in its Add flow when the Bot has no other
  // Computer to move to yet.
  onOpenComputers?: () => void;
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
  standing: AutomationState;
  onAutomationLoad: () => void;
  onAutomationHistory: (work: string) => void;
  onAutomationPause: (work: string, paused: boolean) => void;
  onAutomationRun: (work: string) => void;
  onAutomationRemove: (work: string) => Promise<void>;
  onAutomationEdit: (work: AutomationView, field: "schedule" | "prompt") => void;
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
    if (saved === "automations" && !props.standing.supported) return "info";
    if (saved === "share") {
      // The owner's old share link now opens the Share sheet; a reader who is
      // not the owner still has the read-only access page.
      if (props.bot.owner === props.account.id) return "info";
      if (props.soloLocal || props.bot.primary === true) return "info";
    }
    return saved;
  }
  const isOwnerOf = (bot: Bot | null): boolean => bot !== null && bot.owner === props.account.id;
  const entry = () =>
    recordedSection() ??
    entrySection(
      props.initialTab,
      props.standing.supported,
      props.soloLocal === true,
      props.bot?.primary === true,
      isOwnerOf(props.bot),
    );
  const entryValue = createMemo(entry);
  const [section, setSection] = createSignal<Section>(untrack(entryValue));
  // The Share sheet is the owner's one entry for access and copies. An old
  // share link (the panel entry or a recorded phone section) opens it directly
  // instead of the retired access page.
  const shareDeepLink = untrack(() => {
    const bot = props.bot;
    if (bot === null || bot.owner !== props.account.id || bot.primary === true) return false;
    if (props.soloLocal && props.onShareAsTemplate === undefined) return false;
    const recorded =
      props.mobile === true &&
      history.state?.view === "bots" &&
      history.state.bot === bot.id &&
      history.state.nehaBotSection === "share";
    return props.initialTab === "share" || recorded;
  });
  const [shareOpen, setShareOpen] = createSignal(shareDeepLink);
  function closeShare() {
    setShareOpen(false);
    if (
      props.mobile &&
      history.state?.view === "bots" &&
      history.state.bot === props.bot?.id &&
      history.state.nehaBotSection === "share"
    ) {
      history.replaceState({ ...history.state, nehaBotSection: "info" }, "");
    }
  }
  // The access page is unreachable in a personal Local Deployment and for the
  // Primary Bot, and only a reader who is not the owner reaches it at all,
  // including a section the panel was already showing when those changed.
  createEffect(
    () => [props.soloLocal, props.bot?.primary === true, isOwnerOf(props.bot), section()] as const,
    ([soloLocal, primary, owner, page]) => {
      if ((soloLocal || primary || owner) && page === "share") setSection("info");
    },
  );
  // A Bot that loses the owner's seat, becomes Primary, turns into a personal
  // Local Deployment with no copy to send, or leaves the panel closes the
  // Share sheet so a stale draft can never outlive the rights that opened it.
  createEffect(
    () => {
      if (!shareOpen()) return null;
      return {
        open: true,
        present: props.bot !== null,
        owner: isOwnerOf(props.bot),
        primary: props.bot?.primary === true,
        soloNoCopy: props.soloLocal === true && props.onShareAsTemplate === undefined,
      };
    },
    (state) => {
      if (state === null) return;
      if (!state.present || !state.owner || state.primary || state.soloNoCopy) {
        setShareOpen(false);
      }
    },
  );
  // Advanced settings start folded, so the home stays the short page the
  // everyday owner needs; opening another Bot folds them again.
  const [advanced, setAdvanced] = createSignal(false);
  // The identity rows read as words until the owner asks to change them: one
  // pencil expands the name and the description together, and one press folds
  // them again after the write in flight settles.
  const [identityOpen, setIdentityOpen] = createSignal(false);
  // The working instructions are a row of their own that opens in place; the
  // editor inside is the same one the page always had.
  const [instructionsOpen, setInstructionsOpen] = createSignal(false);
  let nameInput: HTMLInputElement | undefined;
  const [editingPicture, setEditingPicture] = createSignal(false);
  const [defaultThinking, setDefaultThinking] = createSignal<ThinkingLevel | null>(null);
  // Whether an external channel posts to this Bot. A quiet read follows the
  // home, which is the only place the rows show.
  const [channelState, setChannelState] = createSignal<ChannelSummary | null>(null);
  const [connectedChannels, setConnectedChannels] = createSignal<ChannelSummary[]>([]);
  let channelCheck = 0;
  onCleanup(() => {
    channelCheck += 1;
  });
  createEffect(
    () => ({
      page: section(),
      bot: props.bot?.id,
      primary: props.bot?.primary === true,
      settingsOpen: props.settingsOpen === true,
      enabled: props.channelsEnabled === true,
      canOpen: props.onOpenChannels !== undefined,
    }),
    ({ page, bot, primary, settingsOpen, enabled, canOpen }) => {
      channelCheck += 1;
      const check = channelCheck;
      setChannelState(null);
      setConnectedChannels([]);
      // The row needs the shell's route to Settings; a panel mounted without
      // that route shows no dead link and asks the Space for nothing.
      if (page !== "info" || settingsOpen || bot === undefined || !enabled || !canOpen) {
        return;
      }
      void api
        .channels()
        .then((answer) => {
          if (check !== channelCheck) return;
          const matching = answer.enabled
            ? answer.channels.filter(
                (channel) =>
                  channel.connected &&
                  (channel.target_bot_id === bot || (primary && channel.target_follows_primary)),
              )
            : [];
          const attention = matching.find(
            (channel) => channel.status === "reauth_required" || channel.status === "paused",
          );
          setChannelState(attention ?? matching[0] ?? null);
          setConnectedChannels(matching);
        })
        .catch(() => {
          if (check === channelCheck) {
            setChannelState(null);
            setConnectedChannels([]);
          }
        });
    },
  );
  const channelRowVisible = () =>
    props.channelsEnabled === true &&
    props.onOpenChannels !== undefined &&
    (props.bot?.primary === true || channelState() !== null);
  const channelRowText = () => {
    const current = channelState();
    if (current === null) return t("bot.settings.channels.connect");
    const names =
      current.status === "active"
        ? (["weixin", "telegram"] as const)
            .filter((kind) => connectedChannels().some((channel) => channel.kind === kind))
            .map(channelName)
            .join(" · ")
        : "";
    return channelStateLabel(current.status, names || channelName(current.kind));
  };
  const [thinkingPreference, setThinkingPreference] = createSignal<ThinkingLevel | null>(null);
  // The reading voice is a device preference, not a Bot field: any reader's
  // choice stays in this browser and never travels through bot_update. Which
  // list it offers follows the selected TTS Model's API from the Space rather
  // than guessing from Model names.
  const CUSTOM_VOICE = "__custom__";
  const panelVoiceConfig = () => props.voiceConfig ?? currentVoiceConfig();
  const ttsApi = createMemo(() => {
    speechVoiceChoiceRevision();
    return ttsApiForConfig(panelVoiceConfig(), speechVoiceChoice());
  });
  const cartesiaTts = () => ttsApi() === "cartesia";
  const sanitizedStoredVoice = (botId: string, api: ReturnType<typeof ttsApi>) => {
    const stored = botVoiceValue(botVoiceChoice(botId));
    return stored !== "" && voiceCompatibleWithApi(stored, api) ? stored : "";
  };
  const effectiveVoice = () => {
    const current = voice();
    return current !== "" && voiceCompatibleWithApi(current, ttsApi()) ? current : "";
  };
  const [voice, setVoice] = createSignal(
    untrack(() => (props.bot === null ? "" : sanitizedStoredVoice(props.bot.id, ttsApi()))),
  );
  const [voiceCustom, setVoiceCustom] = createSignal(false);
  const [voiceDraft, setVoiceDraft] = createSignal("");
  // The shell normally loads the shared VoiceConfig; a panel in another shell
  // may start the same cached read when the Space advertises read-aloud.
  createEffect(
    () => {
      if (props.voiceConfig != null) return false;
      const commands = props.commands;
      if (commands && typeof commands.connectionRevision === "function") {
        commands.connectionRevision();
      }
      return typeof commands?.supportsVoiceSpeech === "function" && commands.supportsVoiceSpeech();
    },
    (shouldLoad) => {
      if (!shouldLoad) return;
      void loadVoiceConfig().catch(() => undefined);
    },
  );
  createEffect(
    () => ({ botId: props.bot?.id ?? "", api: ttsApi() }),
    ({ botId, api }) => {
      setVoice(botId === "" ? "" : sanitizedStoredVoice(botId, api));
      setVoiceCustom(false);
      setVoiceDraft("");
    },
  );
  // Changing the selected TTS Model changes the API. A voice saved for the
  // previous API is cleared so an old OpenAI name is never sent to Cartesia.
  createEffect(
    () => ({ botId: props.bot?.id ?? "", api: ttsApi() }),
    ({ botId, api }) => {
      if (botId === "" || api === null) return;
      const stored = botVoiceValue(botVoiceChoice(botId));
      if (stored === "" || voiceCompatibleWithApi(stored, api)) return;
      setBotVoiceChoice(botId, null);
      setVoice("");
      setVoiceCustom(false);
      setVoiceDraft("");
    },
  );
  const voiceSelectValue = () => {
    if (voiceCustom()) return CUSTOM_VOICE;
    const current = effectiveVoice();
    return cartesiaTts() && current === "" ? CARTESIA_DEFAULT_VOICE : current;
  };
  const extraVoiceOption = () => {
    const current = effectiveVoice();
    if (current === "") return "";
    if (cartesiaTts()) {
      return CARTESIA_VOICES.some((entry) => entry.id === current) ? "" : current;
    }
    return SPEECH_VOICES.includes(current) ? "" : current;
  };
  function cartesiaVoiceLabel(entry: CartesiaVoice): string {
    return entry.default === true
      ? t("bot.settings.voice.cartesiaDefault", { voice: entry.name })
      : entry.name;
  }
  function chooseVoice(value: string) {
    const botId = props.bot?.id;
    if (botId === undefined) return;
    if (value === CUSTOM_VOICE) {
      setVoiceCustom(true);
      setVoiceDraft(effectiveVoice());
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
    const candidate = botVoiceValue(value);
    const next = candidate !== "" && voiceCompatibleWithApi(candidate, ttsApi()) ? candidate : "";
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
  // External busy states (moving, resetting, deleting) disable secondary
  // controls, whereas an in-flight inline field save lets a click on Share or
  // the picture wait in `afterSave` instead of swallowing the click on blur.
  const externalBusy = () => props.busy && saving() === null;
  let nameBaseline = untrack(() => props.bot?.name ?? "");
  let descriptionBaseline = untrack(() => props.bot?.description ?? "");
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
  // The one profile request this page already honoured, by identity. The same
  // request never reopens an editor the reader closed; a reset for a fresh Bot
  // forgets it, so that Bot's own request can still land.
  let honouredProfileRequest: object | null = null;
  // The Group reply mode the page last read or saved. The draft may run ahead
  // of it while its own write is on the way; a fresh read that still matches
  // this mark follows the Space.
  let responseBaseline: ResponseMode = untrack(
    () => props.bot?.response_mode ?? ("mentions" as ResponseMode),
  );
  // Answers that outlive the Bot they were asked for cannot write to the page
  // the User opened since.
  let accessRequest = 0;
  let responseRequest = 0;
  // The reader-facing reason for the Primary Bot's last refused withdrawal.
  // An empty string asks for the calm fallback; only null means there is no
  // error. The Share sheet keeps its own beside its Save.
  const [accessError, setAccessError] = createSignal<string | null>(null);
  const [accessPending, setAccessPending] = createSignal(false);
  // Suppress only the stale range just withdrawn, never a newer sharing.
  const [withdrawn, setWithdrawn] = createSignal<BotAccess | null>(null);
  const [responsePending, setResponsePending] = createSignal(false);
  // The public template link's confirm state: the two-step Revoke stays on the
  // row until confirmed or cancelled, and a failed write keeps it there with
  // the reason beside it.
  const [revokeArmed, setRevokeArmed] = createSignal(false);
  const [revoking, setRevoking] = createSignal(false);
  const [revokeError, setRevokeError] = createSignal<string | null>(null);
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
    setShareOpen(false);
    setAccessError(null);
    setWithdrawn(null);
    setRevokeArmed(false);
    setRevoking(false);
    setRevokeError(null);
    responseBaseline = props.bot?.response_mode ?? "mentions";
    nameBaseline = props.bot?.name ?? "";
    descriptionBaseline = props.bot?.description ?? "";
    setDraft(draftOf(props.bot));
    setSection(untrack(entryValue));
    setAdvanced(false);
    setIdentityOpen(false);
    setInstructionsOpen(false);
    setEditingPicture(false);
    setInstructionSaved(props.bot?.instructions ?? "");
    setInstructionUndo(null);
    setInstructionRedo(false);
    setInstructionFlash(false);
    setInstructionError(false);
    setDescriptionError(false);
    botNotifications.resetError();
    stopSavedTimer();
    honouredProfileRequest = null;
    // The page has just reset for this Bot, so a profile request that names it
    // is applied here, in the same run: an effect that fired earlier in the
    // same flush would be undone by this reset. The request is read untracked,
    // so spending it never re-runs this reset.
    untrack(applyProfileRequest);
  });

  // A profile entry's one-time request, applied only where it belongs: the
  // Bot it names, while the reader owns it, on the settings home. A request for
  // another Bot, or one the reader no longer owns, is spent instead of being
  // carried to whichever Bot opens next.
  function applyProfileRequest(): void {
    const request = props.intent ?? null;
    const bot = props.bot;
    // The page has read no Bot yet: the request waits for that same read.
    if (request === null || bot === null) return;
    // A read for a Bot this page has not reset for yet: the reset runs at the
    // end of its own branch and applies the request there, so applying it now
    // would be undone by that reset in the same flush.
    if (bot.id !== shown) return;
    if (honouredProfileRequest === request) return;
    const ready = bot.id === request.bot && bot.owner === props.account.id && section() === "info";
    if (!ready) {
      props.onIntentHandled?.();
      return;
    }
    honouredProfileRequest = request;
    props.onIntentHandled?.();
    if (request.kind === "picture") {
      setEditingPicture(true);
      return;
    }
    if (request.kind === "instructions") {
      setInstructionsOpen(true);
      queueMicrotask(() =>
        root?.querySelector<HTMLTextAreaElement>(".bot-settings__instructions")?.focus(),
      );
      return;
    }
    setIdentityOpen(true);
    queueMicrotask(() => {
      nameInput?.focus();
      nameInput?.select();
    });
  }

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
  // never be written back over a newer name, description, or instructions on a
  // later blur.
  createEffect(
    () => ({
      id: props.bot?.id,
      name: props.bot?.name ?? "",
      description: props.bot?.description ?? "",
      text: props.bot?.instructions ?? "",
    }),
    ({ id, name, description, text }) => {
      if (!id || id !== shown) return;
      const current = untrack(draft);
      const saved = untrack(instructionSaved);
      if (current.name === nameBaseline && name !== current.name) patch({ name });
      nameBaseline = name;
      if (current.description === descriptionBaseline && description !== current.description) {
        patch({ description });
      }
      descriptionBaseline = description;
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

  // A request that arrives while this page already shows its Bot (another
  // surface handing one over) is applied here. This effect is created after
  // the reset above, so a read that lands with a request applies it after the
  // reset rather than before it.
  createEffect(
    () => ({
      intent: props.intent ?? null,
      bot: props.bot?.id ?? null,
      owner: isOwner(),
      page: section(),
    }),
    () => untrack(applyProfileRequest),
  );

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

  // The saved named people behind the home's Share badge: current Members the
  // Space still lists, never a departed or unknown id.
  function sharedBadgeMembers(): User[] {
    const access = props.bot?.access;
    if (access === undefined) return [];
    return namedMembers(access, props.bot?.owner, props.users);
  }

  // The named Users the Space holds and this page can still name. A shared
  // reader keeps their own row even when the People list is unavailable, but a
  // departed Member's bare identifier is not shown as if it were a name.
  function effectiveNamedIds(access: BotAccess): string[] {
    if (access.kind !== "named") return [];
    const owner = props.bot?.owner;
    const known = new Set(props.users.map((user) => user.id));
    return [
      ...new Set(
        access.users.filter((id) => id !== owner && (id === props.account.id || known.has(id))),
      ),
    ];
  }

  // What the Space holds is the authority for the Group reply mode. A draft
  // that still matched the old server state follows the new one; a choice the
  // owner already changed stays theirs to save or discard.
  createEffect(
    () => ({
      id: props.bot?.id,
      responseMode: props.bot?.response_mode ?? ("mentions" as ResponseMode),
    }),
    ({ id, responseMode }) => {
      if (!id || id !== shown) return;
      if (responseMode !== responseBaseline) {
        const previous = responseBaseline;
        responseBaseline = responseMode;
        if (untrack(() => draft().responseMode) === previous) patch({ responseMode });
      }
    },
  );

  // Takes the owner from the Share sheet to the Model picker on the settings
  // home, where the Personal Model can be switched.
  function switchModelFromShare() {
    closeShare();
    if (section() !== "info") openSection("info");
    queueMicrotask(() => {
      const trigger = root?.querySelector<HTMLButtonElement>(
        ".bot-settings__model .bot-model__trigger",
      );
      trigger?.scrollIntoView?.({ block: "center" });
      trigger?.focus();
    });
  }

  function openMemoryFromShare() {
    closeShare();
    openSection("memory");
  }

  // The Primary Bot has no Share sheet and no access draft to edit. Its
  // one-press withdrawal keeps a refusal here, beside its control: the write's
  // result is separate from every later read, and a retry leaves the old
  // reason visible until it succeeds or replaces it.
  async function reclaimPrimary() {
    const bot = props.bot;
    if (!bot?.primary || !isOwner() || props.busy || accessPending()) return;
    const before = cloneAccess(bot.access);
    const request = ++accessRequest;
    setAccessPending(true);
    let outcome: WriteOutcome;
    try {
      outcome = await props.onAccess({ kind: "owner_only" });
    } catch (error) {
      outcome = { ok: false, error };
    }
    if (request !== accessRequest) return;
    setAccessPending(false);
    if (props.bot?.id !== bot.id || !props.bot.primary || props.bot.access.kind === "owner_only")
      return;
    if (outcome?.ok !== true) {
      setAccessError(specificAccessError(outcome?.error));
      return;
    }
    setAccessError(null);
    if (sameAccess(before, props.bot.access, bot.owner)) setWithdrawn(before);
  }

  // The refusal names the range the Space really holds now, in the owner's
  // words, so the owner never reads a stale scope as current.
  function accessErrorMessage(): string {
    return refusedAccessMessage(
      accessError(),
      props.bot?.access ?? { kind: "owner_only" },
      props.bot?.owner,
      props.users,
    );
  }

  // A successful withdrawal remains effective if the follow-up read fails.
  // A later, different range supersedes it, even if the Bot id is unchanged.
  createEffect(
    () => (props.bot?.primary ? cloneAccess(props.bot.access) : null),
    (held) => {
      if (!held || held.kind === "owner_only") setAccessError(null);
      const stale = untrack(withdrawn);
      if (stale && (!held || !props.bot || !sameAccess(stale, held, props.bot.owner))) {
        setWithdrawn(null);
      }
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
  const supportsComputerMcp = () => {
    const current = props.computer;
    if (current === null || !isOwner() || current.owner !== props.account.id) return false;
    return computerSupportsMcp(current, props.computeSupported === true);
  };
  const showComputerMcp = () =>
    props.computer !== null &&
    (hasComputerMcp() || (supportsComputerMcp() && props.onOpenComputerSettings !== undefined));

  const installedPackages = () => props.packages ?? [];
  const standaloneMcps = () => props.mcps.filter((server) => server.plugin == null);
  const standaloneSkills = () =>
    props.skills.filter(
      (skill) => skill.plugin == null && (skill.library === "space" || skill.bot === props.bot?.id),
    );
  const hasToggleableTools = () =>
    installedPackages().length > 0 || standaloneMcps().length > 0 || standaloneSkills().length > 0;

  function packageServerIdsOf(pkg: InstalledPlugin): string[] {
    return pkg.servers.map((entry) => entry.server);
  }
  function packageSkillIdsOf(pkg: InstalledPlugin): string[] {
    return pkg.skills.map((entry) => entry.skill);
  }
  function botUsesPackage(bot: Bot, pkg: InstalledPlugin): boolean {
    const servers = packageServerIdsOf(pkg);
    const skills = packageSkillIdsOf(pkg);
    if (servers.length === 0 && skills.length === 0) return false;
    return (
      servers.every((id) => bot.mcps.includes(id)) && skills.every((id) => bot.skills.includes(id))
    );
  }
  function packageSummaryOf(pkg: InstalledPlugin): string {
    const serverNames = pkg.servers.map(
      (entry) => props.mcps.find((known) => known.server === entry.server)?.name ?? entry.name,
    );
    const skillNamesInPkg = pkg.skills.map(
      (entry) => props.skills.find((known) => known.id === entry.skill)?.name ?? entry.name,
    );
    return [...serverNames, ...skillNamesInPkg].join(", ");
  }
  function packageConnectionIssue(
    pkg: InstalledPlugin,
  ): "auth_required" | "failed" | "not_connected" | null {
    const ids = new Set(packageServerIdsOf(pkg));
    let sawFailed = false;
    let sawNotConnected = false;
    for (const server of props.mcps) {
      if (!ids.has(server.server) || server.connected) continue;
      if (server.reason === "auth_required") return "auth_required";
      if (server.reason === "failed" || server.reason === "unreachable") sawFailed = true;
      else sawNotConnected = true;
    }
    if (sawFailed) return "failed";
    return sawNotConnected ? "not_connected" : null;
  }

  // Choosing a Model saves at once. The level stays one the new Model accepts:
  // the nearest one it offers to what the panel holds, or the Space's default
  // when the Bot follows it. Choosing a Model never names a level the Bot did
  // not choose.
  async function pickModel(model: string): Promise<boolean> {
    if (props.busy) return false;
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
    return saved;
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

  // The identity editor opens on the name, so the owner can type at once. It
  // folds again only once the write it started has been answered: a refusal
  // keeps the editor open on the refused words.
  function toggleIdentity() {
    if (identityOpen()) {
      afterSave(() => setIdentityOpen(false));
      return;
    }
    setIdentityOpen(true);
    queueMicrotask(() => {
      nameInput?.focus();
      nameInput?.select();
    });
  }

  // The instructions row opens the editor that was already there; it folds
  // only after the save it started has landed.
  function toggleInstructions() {
    if (instructionsOpen()) {
      afterSave(() => setInstructionsOpen(false));
      return;
    }
    setInstructionsOpen(true);
    queueMicrotask(() =>
      root
        ?.querySelector<HTMLTextAreaElement>(".bot-settings__instructions")
        ?.focus({ preventScroll: true }),
    );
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
    descriptionBaseline = text;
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
        onSelect: () => props.onManagePlugins("added"),
      });
    }
    if (channelRowVisible()) {
      items.push({
        label: `${t("bot.settings.channel")} · ${channelRowText()}`,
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

  // The public template link belongs to the Bot's owner on a Space that serves
  // public links, outside the Primary Bot. A never-published Bot shows no link
  // section; the Share sheet stays the way in.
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
                actionVariant="quiet"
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
                  {/* Who the Bot is: picture, name, the one pencil that opens
                      the name and description, and the Share entry at the end
                      of the row. A reader shared the Bot sees the same words
                      without the controls. */}
                  <div class="bot-settings__who" data-bot-identity>
                    <div class="bot-settings__photo">
                      <Show
                        when={isOwner()}
                        fallback={
                          <BotAvatar
                            name={bot().name}
                            size="xl"
                            picture={bot().picture}
                            class="bot-settings__avatar"
                          />
                        }
                      >
                        <BotPictureButton
                          name={bot().name}
                          picture={bot().picture}
                          label={t("bot.settings.picture")}
                          editing={identityOpen()}
                          disabled={externalBusy()}
                          onClick={() => afterSave(() => setEditingPicture(true))}
                        />
                      </Show>
                      <span class="sr-only" role="status" data-bot-picture-status>
                        {describePicture(bot().picture, bot().name)}
                      </span>
                    </div>
                    <div class="bot-settings__identity">
                      <h2 class="bot-settings__name-text">{bot().name}</h2>
                      <Show when={isOwner()}>
                        <IconButton
                          icon={identityOpen() ? "chevron-up" : "edit"}
                          size="lg"
                          class="bot-settings__identity-toggle"
                          label={
                            identityOpen()
                              ? t("bot.settings.identity.done")
                              : t("bot.settings.identity.edit")
                          }
                          ariaExpanded={identityOpen()}
                          ariaControls="bot-identity-fields"
                          data-bot-identity-edit
                          onClick={toggleIdentity}
                        />
                      </Show>
                    </div>
                    <Show
                      when={
                        isOwner() &&
                        bot().primary !== true &&
                        (!props.soloLocal || props.onShareAsTemplate !== undefined)
                      }
                    >
                      <ShareButton
                        class={`bot-settings__share${
                          bot().access.kind === "owner_only" ? "" : " bot-settings__share--badged"
                        }`}
                        ariaLabel={t("bot.share.action.aria", { name: bot().name })}
                        tooltip={t("bot.share.action")}
                        disabled={externalBusy()}
                        onClick={() => afterSave(() => setShareOpen(true))}
                      >
                        <Icon name="share" size="sm" />
                        <Show when={bot().access.kind === "everyone"}>
                          <span class="bot-settings__share-badge" aria-hidden="true">
                            <Icon name="users" size="sm" />
                          </span>
                        </Show>
                        <Show
                          when={bot().access.kind === "named" && sharedBadgeMembers().length > 0}
                        >
                          <span
                            class="bot-settings__share-badge bot-settings__share-badge--faces"
                            aria-hidden="true"
                          >
                            <For each={sharedBadgeMembers().slice(0, 2)}>
                              {(known) => (
                                <Avatar
                                  name={known.display_name}
                                  class="bot-settings__share-face"
                                />
                              )}
                            </For>
                            <Show when={sharedBadgeMembers().length > 2}>
                              <span class="bot-settings__share-more">
                                +{sharedBadgeMembers().length - 2}
                              </span>
                            </Show>
                          </span>
                        </Show>
                      </ShareButton>
                    </Show>
                  </div>

                  {/* The pencil opens the one editor the name and the
                      description share; leaving a field saves it, and a
                      refusal stays beside the field it belongs to. */}
                  <Show when={isOwner() && identityOpen()}>
                    <div
                      class="bot-settings__identity-fields"
                      id="bot-identity-fields"
                      data-bot-identity-fields
                    >
                      <Field label={t("bot.section.name")}>
                        <Input
                          ref={(element) => {
                            nameInput = element;
                          }}
                          class="bot-settings__name"
                          name="bot_name"
                          type="text"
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
                      </Field>
                      <Show when={draft().name.trim() === ""}>
                        <span class="field__hint field__hint--warn">{t("bot.name.required")}</span>
                      </Show>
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
                            if (draft().description.trim() !== descriptionBaseline) {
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
                              setDescriptionError(false);
                              patch({ description: descriptionBaseline });
                              event.currentTarget.blur();
                            }
                          }}
                        />
                      </Field>
                      <Show when={descriptionError()}>
                        <p class="field__error" role="alert" data-bot-description-error>
                          {t("bot.settings.description.error")}
                        </p>
                      </Show>
                    </div>
                  </Show>

                  {/* The reading state shows the description only when it has
                      words of its own; an empty one adds no blank note. */}
                  <Show when={!(isOwner() && identityOpen()) && (bot().description ?? "") !== ""}>
                    <p class="bot-settings__about-read" data-bot-description>
                      {bot().description}
                    </p>
                  </Show>

                  <Show when={props.bot?.primary === true}>
                    <p class="bot-settings__primary-note" data-bot-primary-note>
                      {t("bot.primary.note")}
                    </p>
                  </Show>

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

                  {/* The everyday settings: the instructions open in place,
                      Memory and Automations are the pages they always were. */}
                  <div class="bot-settings__group">
                    <button
                      class="bot-settings__row bot-settings__row--fold"
                      type="button"
                      data-bot-row="instructions"
                      data-bot-instructions
                      aria-expanded={instructionsOpen() ? "true" : "false"}
                      aria-controls="bot-instructions-panel"
                      onClick={toggleInstructions}
                    >
                      <Icon name="clipboard" size="md" />
                      <span class="bot-settings__row-label">{t("bot.settings.instructions")}</span>
                      <Icon name="chevron-down" class="bot-settings__chevron" />
                    </button>
                    <Show when={instructionsOpen()}>
                      <div
                        class="bot-settings__note"
                        id="bot-instructions-panel"
                        data-bot-instructions-panel
                      >
                        <div class="bot-settings__note-head">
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
                    </Show>
                    <button
                      class="bot-settings__row"
                      type="button"
                      data-bot-tab="memory"
                      onClick={() => openSection("memory")}
                    >
                      <Icon name="book" size="md" />
                      <span class="bot-settings__row-label">{t("bot.section.memory")}</span>
                      <span class="bot-settings__row-value">{memoryValue()}</span>
                      <Icon name="chevron-right" class="bot-settings__chevron" />
                    </button>
                    <Show when={props.standing.supported}>
                      <button
                        class="bot-settings__row"
                        type="button"
                        data-bot-tab="automations"
                        onClick={() => openSection("automations")}
                      >
                        <Icon name="repeat" size="md" />
                        <span class="bot-settings__row-label">{t("bot.tab.automations")}</span>
                        <Icon name="chevron-right" class="bot-settings__chevron" />
                      </button>
                    </Show>
                  </div>

                  {/* How the Bot thinks and how its replies sound on this
                      device. The voice choice stays once, beside the Model,
                      and never travels to the Space. */}
                  <div class="bot-settings__group">
                    <div class="bot-settings__row" data-bot-row="model">
                      <Icon name="cpu" size="md" />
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
                            deploymentCredit={props.deploymentCredit}
                            billingUrl={props.billingUrl}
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
                    <div class="bot-settings__row" data-bot-row="voice">
                      <Icon name="volume" size="md" />
                      <label class="bot-settings__row-label" for="bot-voice">
                        {t("bot.settings.voice")}
                      </label>
                      <div class="bot-settings__row-value bot-settings__voice">
                        <Select
                          id="bot-voice"
                          name="bot_voice"
                          size="sm"
                          inline
                          ariaLabel={t("bot.settings.voice")}
                          value={voiceSelectValue()}
                          onChange={(event) => chooseVoice(event.currentTarget.value)}
                        >
                          <Show when={!cartesiaTts()}>
                            <option value="">{t("bot.settings.voice.default")}</option>
                          </Show>
                          <Show
                            when={cartesiaTts()}
                            fallback={
                              <For each={SPEECH_VOICES}>
                                {(option) => <option value={option}>{option}</option>}
                              </For>
                            }
                          >
                            <For each={CARTESIA_VOICES}>
                              {(entry) => (
                                <option value={entry.id}>{cartesiaVoiceLabel(entry)}</option>
                              )}
                            </For>
                          </Show>
                          <Show when={extraVoiceOption() !== ""}>
                            <option value={extraVoiceOption()}>{extraVoiceOption()}</option>
                          </Show>
                          <option value={CUSTOM_VOICE}>{t("bot.settings.voice.custom")}</option>
                        </Select>
                      </div>
                    </div>
                    <Show when={voiceCustom()}>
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

                  {/* What reaches the Bot, and what the reader hears about it.
                      A reader who is not the owner has no Share sheet, so the
                      access summary stays a row they can open. */}
                  <div class="bot-settings__group">
                    <Show when={!isOwner() && !props.soloLocal && bot().primary !== true}>
                      <button
                        class="bot-settings__row"
                        type="button"
                        data-bot-tab="share"
                        onClick={() => openSection("share")}
                      >
                        <Icon name="users" size="md" />
                        <span class="bot-settings__row-label">{t("bot.settings.access")}</span>
                        <span class="bot-settings__row-value">{accessRowLabel()}</span>
                        <Icon name="chevron-right" class="bot-settings__chevron" />
                      </button>
                    </Show>
                    <Show when={channelRowVisible()}>
                      <button
                        class="bot-settings__row bot-settings__row--stack"
                        type="button"
                        data-bot-row="channels"
                        onClick={() => props.onOpenChannels?.()}
                      >
                        <Icon name="message" size="md" />
                        <span class="bot-settings__stack">
                          <span class="bot-settings__row-label">
                            {t("settings.section.channels")}
                          </span>
                          <span class="bot-settings__row-help">{channelRowText()}</span>
                        </span>
                        <Icon name="chevron-right" class="bot-settings__chevron" />
                      </button>
                    </Show>
                    <div class="bot-settings__row bot-settings__row--switch">
                      <Icon name="bell" size="md" />
                      <label class="bot-settings__row-label" for="bot-notifications">
                        {t("bot.settings.notifications", { name: bot().name })}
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
                      <Icon name="users" size="md" />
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
                  </div>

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
                              <Icon name="link" size="md" />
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
                                <Show when={props.onShareAsTemplate}>
                                  <div class="bot-template-link-panel__actions">
                                    <Button
                                      variant="quiet"
                                      size="sm"
                                      icon="share"
                                      disabled={props.busy}
                                      onClick={() => props.onShareAsTemplate?.(bot())}
                                    >
                                      {t("bot.template.link.prepareNew")}
                                    </Button>
                                  </div>
                                </Show>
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
                              <Icon name="link" size="md" />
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

                  {/* A Primary Bot shared before the built-in rule stays usable
                      as its owner's own: one gentle note and one press makes it
                      private again. */}
                  <Show
                    when={
                      isOwner() &&
                      bot().primary === true &&
                      bot().access.kind !== "owner_only" &&
                      !withdrawn()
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
                          onClick={() => void reclaimPrimary()}
                        >
                          {t("bot.access.primary.reclaim")}
                        </Button>
                      </div>
                      <Show when={accessError() !== null}>
                        <p
                          class="field__error bot-settings__error"
                          role="alert"
                          data-bot-access-error
                        >
                          {accessErrorMessage()}
                        </p>
                      </Show>
                    </div>
                  </Show>

                  {/* The low-frequency controls fold away by default: the
                      Computer it runs on, the tools it may use, its approval
                      rules. Usage & runs stays a row of its own. */}
                  <div class="bot-settings__group">
                    <button
                      class="bot-settings__row bot-settings__row--fold"
                      type="button"
                      data-bot-advanced
                      aria-expanded={advanced() ? "true" : "false"}
                      aria-controls="bot-advanced"
                      onClick={() => setAdvanced(!advanced())}
                    >
                      <Icon name="wrench" size="md" />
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
                      <Icon name="chart" size="md" />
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

                  <Match
                    when={
                      section() === "share" && props.bot?.primary !== true && isOwner() === false
                    }
                  >
                    <section class="bot-section" aria-label={t("bot.settings.access")}>
                      <h2 class="bot-section__title">{t("bot.settings.access")}</h2>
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
                    </section>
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
                      onOpenComputers={props.onOpenComputers}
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
                        <Show
                          when={props.onToggleTools !== undefined && hasToggleableTools()}
                          fallback={
                            <Show
                              when={props.onToggleTools === undefined}
                              fallback={<p class="bot-section__note">{t("bot.tools.empty")}</p>}
                            >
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
                            </Show>
                          }
                        >
                          <ul class="bot-tools__list" data-bot-tools-list="">
                            <For each={installedPackages()}>
                              {(pkg) => {
                                const servers = () => packageServerIdsOf(pkg);
                                const skills = () => packageSkillIdsOf(pkg);
                                const enabled = () => botUsesPackage(bot(), pkg);
                                const issue = () =>
                                  pkg.enabled ? packageConnectionIssue(pkg) : null;
                                const hasComponents = () =>
                                  servers().length > 0 || skills().length > 0;
                                return (
                                  <li class="bot-tools__row" data-bot-tool-package={pkg.plugin}>
                                    <div class="bot-tools__copy">
                                      <span class="bot-tools__name">{pkg.name}</span>
                                      <Show when={packageSummaryOf(pkg) !== ""}>
                                        <span class="bot-tools__meta">{packageSummaryOf(pkg)}</span>
                                      </Show>
                                      <Show when={!pkg.enabled}>
                                        <StatePill state="idle" label={t("plugin.disabled")} />
                                      </Show>
                                      <Show when={issue() !== null}>
                                        <StatePill
                                          state={
                                            issue() === "auth_required"
                                              ? "attention"
                                              : issue() === "failed"
                                                ? "failed"
                                                : "idle"
                                          }
                                          label={
                                            issue() === "auth_required"
                                              ? t("plugins.connection.authRequired")
                                              : issue() === "failed"
                                                ? t("plugins.connection.failed")
                                                : t("plugins.connection.notConnected")
                                          }
                                        />
                                      </Show>
                                    </div>
                                    <Show when={hasComponents()}>
                                      <SwitchControl
                                        checked={enabled()}
                                        disabled={props.busy || !pkg.enabled}
                                        ariaLabel={pkg.name}
                                        onChange={(next) =>
                                          void props.onToggleTools?.(servers(), skills(), next)
                                        }
                                      />
                                    </Show>
                                  </li>
                                );
                              }}
                            </For>
                            <For each={standaloneMcps()}>
                              {(server) => {
                                const enabled = () => bot().mcps.includes(server.server);
                                return (
                                  <li class="bot-tools__row" data-bot-tool-server={server.server}>
                                    <div class="bot-tools__copy">
                                      <span class="bot-tools__name">{server.name}</span>
                                      <Show when={!server.connected}>
                                        <StatePill
                                          state={
                                            server.reason === "auth_required"
                                              ? "attention"
                                              : server.reason === "failed" ||
                                                  server.reason === "unreachable"
                                                ? "failed"
                                                : "idle"
                                          }
                                          label={
                                            server.reason === "auth_required"
                                              ? t("plugins.connection.authRequired")
                                              : server.reason === "failed" ||
                                                  server.reason === "unreachable"
                                                ? t("plugins.connection.failed")
                                                : t("plugins.connection.notConnected")
                                          }
                                        />
                                      </Show>
                                    </div>
                                    <SwitchControl
                                      checked={enabled()}
                                      disabled={props.busy}
                                      ariaLabel={server.name}
                                      onChange={(next) =>
                                        void props.onToggleTools?.([server.server], [], next)
                                      }
                                    />
                                  </li>
                                );
                              }}
                            </For>
                            <For each={standaloneSkills()}>
                              {(skill) => {
                                const enabled = () => bot().skills.includes(skill.id);
                                return (
                                  <li class="bot-tools__row" data-bot-tool-skill={skill.id}>
                                    <div class="bot-tools__copy">
                                      <span class="bot-tools__name">{skill.name}</span>
                                    </div>
                                    <SwitchControl
                                      checked={enabled()}
                                      disabled={props.busy}
                                      ariaLabel={skill.name}
                                      onChange={(next) =>
                                        void props.onToggleTools?.([], [skill.id], next)
                                      }
                                    />
                                  </li>
                                );
                              }}
                            </For>
                          </ul>
                        </Show>
                        <Button
                          variant="link"
                          onClick={() =>
                            props.onManagePlugins(hasToggleableTools() ? "added" : "discover")
                          }
                        >
                          {t("plugins.managePlugins")}
                        </Button>
                      </Show>
                      <Show when={showComputerMcp() && props.computer}>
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
                            <Show
                              when={computerMcpServers().length > 0}
                              fallback={
                                <Show when={computerMcpError() === null}>
                                  <p class="bot-section__note">
                                    {t("bot.tools.computer.empty", {
                                      computer: computerMcpName(),
                                    })}
                                  </p>
                                </Show>
                              }
                            >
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

                  <Match when={section() === "automations"}>
                    <BotAutomations
                      bot={bot()}
                      soloLocal={props.soloLocal}
                      standing={props.standing}
                      onLoad={props.onAutomationLoad}
                      onManage={props.onOpenAutomations}
                    />
                  </Match>
                </Switch>
              </div>
            </Show>

            <Show when={editingPicture() && isOwner()}>
              <FaultBoundary modal onClose={() => setEditingPicture(false)}>
                <Loading fallback={null}>
                  <BotPictureDialog
                    name={bot().name}
                    initial={bot().picture}
                    busy={props.busy}
                    onClose={() => setEditingPicture(false)}
                    onSave={(next) => props.onPicture(next)}
                  />
                </Loading>
              </FaultBoundary>
            </Show>
          </div>
        )}
      </Show>
      <Show when={shareOpen() ? props.bot : null}>
        {(shown) => (
          <BotShare
            bot={shown()}
            account={props.account}
            users={props.users}
            computer={props.computer}
            models={props.models}
            providers={props.providers}
            deploymentCredit={props.deploymentCredit}
            commands={props.commands}
            busy={props.busy}
            soloLocal={props.soloLocal === true}
            canSendCopy={props.onShareAsTemplate !== undefined}
            onAccess={props.onAccess}
            onPrepareCopy={() => props.onShareAsTemplate?.(shown())}
            onOpenMemory={openMemoryFromShare}
            onSwitchModel={switchModelFromShare}
            onUseDefaultModel={() => pickModel("")}
            publicPagesEnabled={props.publicPagesEnabled}
            tempChatEnabled={props.tempChatEnabled}
            templateLink={props.templateLink}
            onTemplateLinkChanged={props.onTemplateLinkChanged}
            onClose={closeShare}
          />
        )}
      </Show>
    </section>
  );
}
