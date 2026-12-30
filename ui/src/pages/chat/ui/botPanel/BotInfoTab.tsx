// The Bot settings home: who the Bot is, its working instructions, how it thinks
// and sounds, who may use it, and the links to its other pages. The home owns
// its own form drafts; the page shell owns the route, the Share sheet, and the
// draft the Computer and Rules pages also edit.
import type { JSX } from "@solidjs/web";
import type { Accessor } from "solid-js";
import {
  createEffect,
  createMemo,
  createSignal,
  createTrackedEffect,
  For,
  onCleanup,
  Show,
  untrack,
} from "solid-js";
import { BotAvatar, describePicture } from "@/entities/bot";
import type { Bot, BotAccess, ResponseMode, ThinkingLevel, User } from "@/shared/api";
import {
  botVoiceChoice,
  SPEECH_VOICES,
  setBotVoiceChoice,
  speechVoiceChoice,
  speechVoiceChoiceRevision,
} from "@/shared/dictation";
import { t } from "@/shared/i18n";
import type { WriteOutcome } from "@/shared/lib/errors";
import { modelSourceLabel } from "@/shared/lib/models";
import Avatar from "@/shared/ui/Avatar";
import Banner from "@/shared/ui/Banner";
import Button from "@/shared/ui/Button";
import { Field, Input, Select, Textarea } from "@/shared/ui/Field";
import Icon from "@/shared/ui/Icon";
import IconButton from "@/shared/ui/IconButton";
import InlineConfirm from "@/shared/ui/InlineConfirm";
import SegmentedControl from "@/shared/ui/SegmentedControl";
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
import {
  accepted,
  botVoiceValue,
  homeComputerUnpaired,
  inUse,
  nearestLevel,
  SPEECH_VOICE_ID_PATTERN,
} from "../../model/botPanel";
import {
  botTemplateRevoke,
  templateLinkIsActive,
  templateLinkIsRevoked,
} from "../../model/botTemplate";
import { createNotificationMuteToggle } from "../../model/notifications";
import BotModelPicker from "../BotModelPicker";
import BotTemplateLink from "../BotTemplateLink";
import { refusedAccessMessage, specificAccessError } from "./accessError";
import { computerKindLabel } from "./ComputerTab";
import type {
  BotInfoHomePort,
  BotPanelActionsPort,
  BotPanelBotPort,
  BotPanelNavPort,
  BotPanelNotificationsPort,
  BotPanelWorkspacePort,
} from "./ports";
import { cloneAccess, namedMembers, sameAccess } from "./shareAccess";

interface BotInfoTabProps {
  bot: BotPanelBotPort;
  workspace: BotPanelWorkspacePort;
  actions: BotPanelActionsPort;
  nav: BotPanelNavPort;
  notifications: BotPanelNotificationsPort;
  // The panel's Show callback: the Bot whose home this is.
  current: Accessor<Bot>;
  home: BotInfoHomePort;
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

export default function BotInfoTab(props: BotInfoTabProps) {
  const bot = () => props.current();
  const isOwner = () => {
    const known = props.bot.bot();
    return known !== null && known.owner === props.workspace.account().id;
  };
  let infoRoot: HTMLDivElement | undefined;
  let nameInput: HTMLInputElement | undefined;

  const [thinkingPreference, setThinkingPreference] = createSignal<ThinkingLevel | null>(null);
  const [defaultThinking, setDefaultThinking] = createSignal<ThinkingLevel | null>(null);

  const CUSTOM_VOICE = "__custom__";
  const panelVoiceConfig = () => props.bot.voiceConfig() ?? currentVoiceConfig();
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
    untrack(() => {
      const known = props.bot.bot();
      return known === null ? "" : sanitizedStoredVoice(known.id, ttsApi());
    }),
  );
  const [voiceCustom, setVoiceCustom] = createSignal(false);
  const [voiceDraft, setVoiceDraft] = createSignal("");
  // The shell normally loads the shared VoiceConfig; a panel in another shell
  // may start the same cached read when the Space advertises read-aloud.
  createEffect(
    () => {
      if (props.bot.voiceConfig() != null) return false;
      const commands = props.workspace.commands;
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
    () => ({ botId: props.bot.bot()?.id ?? "", api: ttsApi() }),
    ({ botId, api }) => {
      setVoice(botId === "" ? "" : sanitizedStoredVoice(botId, api));
      setVoiceCustom(false);
      setVoiceDraft("");
    },
  );
  // Changing the selected TTS Model changes the API. A voice saved for the
  // previous API is cleared so an old OpenAI name is never sent to Cartesia.
  createEffect(
    () => ({ botId: props.bot.bot()?.id ?? "", api: ttsApi() }),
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
    const botId = props.bot.bot()?.id;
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
    const botId = props.bot.bot()?.id;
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
    muted: () => {
      const known = props.bot.bot();
      return known !== null && props.notifications.muted({ kind: "bot", bot: known.id });
    },
    busy: () => {
      const known = props.bot.bot();
      return known !== null && props.notifications.busy({ kind: "bot", bot: known.id });
    },
    change: (muted) => {
      const known = props.bot.bot();
      return known === null
        ? Promise.resolve(false)
        : props.notifications.change({ kind: "bot", bot: known.id }, muted);
    },
  });

  // The home's own identity, description, and instructions drafts. They live
  // with the tab so the page shell never carries a form's text; the reset
  // effect below reloads them when another Bot opens.
  const [name, setName] = createSignal(untrack(() => props.bot.bot()?.name ?? ""));
  const [description, setDescription] = createSignal(
    untrack(() => props.bot.bot()?.description ?? ""),
  );
  const [instructions, setInstructions] = createSignal(
    untrack(() => props.bot.bot()?.instructions ?? ""),
  );
  let nameBaseline = untrack(() => props.bot.bot()?.name ?? "");
  let descriptionBaseline = untrack(() => props.bot.bot()?.description ?? "");
  // The instructions save themselves when the editor loses focus, so the home
  // shows the result instead of a button. `instructionSaved` is the value the
  // Space last accepted, `instructionUndo` the value before that save; the two
  // swap when the owner presses Undo, so the press can be taken back again.
  const [instructionSaved, setInstructionSaved] = createSignal(
    untrack(() => props.bot.bot()?.instructions ?? ""),
  );
  const [instructionUndo, setInstructionUndo] = createSignal<string | null>(null);
  // Whether the undo control now puts back the words the last press removed.
  const [instructionRedo, setInstructionRedo] = createSignal(false);
  const [instructionFlash, setInstructionFlash] = createSignal(false);
  const [instructionError, setInstructionError] = createSignal(false);
  const [descriptionError, setDescriptionError] = createSignal(false);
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

  let shown = untrack(() => props.bot.bot()?.id ?? null);
  // The Group reply mode the page last read or saved. The draft may run ahead
  // of it while its own write is on the way; a fresh read that still matches
  // this mark follows the Space.
  let responseBaseline: ResponseMode = untrack(
    () => props.bot.bot()?.response_mode ?? ("mentions" as ResponseMode),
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
  // Another Bot was opened: the home's drafts and transient states start from
  // what the Space says. Only the Bot's own id resets them.
  createTrackedEffect(() => {
    const id = props.bot.bot()?.id ?? null;
    if (id === shown) return;
    shown = id;
    accessRequest += 1;
    responseRequest += 1;
    setAccessPending(false);
    setResponsePending(false);
    setAccessError(null);
    setWithdrawn(null);
    setRevokeArmed(false);
    setRevoking(false);
    setRevokeError(null);
    responseBaseline = props.bot.bot()?.response_mode ?? "mentions";
    nameBaseline = props.bot.bot()?.name ?? "";
    descriptionBaseline = props.bot.bot()?.description ?? "";
    setName(nameBaseline);
    setDescription(descriptionBaseline);
    setInstructions(props.bot.bot()?.instructions ?? "");
    setInstructionSaved(props.bot.bot()?.instructions ?? "");
    setInstructionUndo(null);
    setInstructionRedo(false);
    setInstructionFlash(false);
    setInstructionError(false);
    setDescriptionError(false);
    botNotifications.resetError();
    stopSavedTimer();
  });

  // A projection from another client updates clean fields. Untouched text must
  // never be written back over a newer name, description, or instructions on a
  // later blur.
  createEffect(
    () => ({
      id: props.bot.bot()?.id,
      name: props.bot.bot()?.name ?? "",
      description: props.bot.bot()?.description ?? "",
      text: props.bot.bot()?.instructions ?? "",
    }),
    ({ id, name: nextName, description: nextDescription, text }) => {
      if (!id || id !== shown) return;
      const currentName = untrack(name);
      const currentDescription = untrack(description);
      const saved = untrack(instructionSaved);
      const currentInstructions = untrack(instructions);
      if (currentName === nameBaseline && nextName !== currentName) setName(nextName);
      nameBaseline = nextName;
      if (currentDescription === descriptionBaseline && nextDescription !== currentDescription) {
        setDescription(nextDescription);
      }
      descriptionBaseline = nextDescription;
      if (currentInstructions === saved && text !== saved) {
        setInstructions(text);
        setInstructionSaved(text);
        setInstructionUndo(null);
        setInstructionFlash(false);
      }
    },
  );

  // The Space resolves the thinking level a following Bot actually uses. The
  // home reads it with the default Model so it can say "runs at Low" without
  // changing the Bot's own absent choice.
  let thinkingRequest = 0;
  createEffect(
    () =>
      `${props.workspace.models().find((model) => model.is_default)?.id ?? ""}:${props.home.draft().model}`,
    (_id) => {
      const request = ++thinkingRequest;
      void props.workspace.commands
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

  // The saved named people behind the home's Share badge: current Members the
  // Space still lists, never a departed or unknown id.
  function sharedBadgeMembers(): User[] {
    const access = props.bot.bot()?.access;
    if (access === undefined) return [];
    return namedMembers(access, props.bot.bot()?.owner, props.bot.users());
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
    const access = props.bot.bot()?.access;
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
    if (props.bot.busy() || responsePending() || next === props.home.draft().responseMode) return;
    const botId = props.bot.bot()?.id;
    const request = ++responseRequest;
    setResponsePending(true);
    props.home.patch({ responseMode: next });
    let saved = false;
    try {
      saved = (await props.actions.setResponseMode(next)) !== false;
    } catch {
      saved = false;
    }
    if (request !== responseRequest) return;
    setResponsePending(false);
    if (!saved && props.bot.bot()?.id === botId) {
      props.home.patch({
        responseMode: props.bot.bot()?.response_mode ?? responseBaseline,
      });
    }
  }

  // What the Space holds is the authority for the Group reply mode. A draft
  // that still matched the old server state follows the new one; a choice the
  // owner already changed stays theirs to save or discard.
  createEffect(
    () => ({
      id: props.bot.bot()?.id,
      responseMode: props.bot.bot()?.response_mode ?? ("mentions" as ResponseMode),
    }),
    ({ id, responseMode }) => {
      if (!id || id !== shown) return;
      if (responseMode !== responseBaseline) {
        const previous = responseBaseline;
        responseBaseline = responseMode;
        if (untrack(() => props.home.draft().responseMode) === previous) {
          props.home.patch({ responseMode });
        }
      }
    },
  );

  // The Primary Bot has no Share sheet and no access draft to edit. Its
  // one-press withdrawal keeps a refusal here, beside its control: the write's
  // result is separate from every later read, and a retry leaves the old
  // reason visible until it succeeds or replaces it.
  async function reclaimPrimary() {
    const known = props.bot.bot();
    if (!known?.primary || !isOwner() || props.bot.busy() || accessPending()) return;
    const before = cloneAccess(known.access);
    const request = ++accessRequest;
    setAccessPending(true);
    let outcome: WriteOutcome;
    try {
      outcome = await props.actions.updateBotAccess({ kind: "owner_only" });
    } catch (error) {
      outcome = { ok: false, error };
    }
    if (request !== accessRequest) return;
    setAccessPending(false);
    const current = props.bot.bot();
    if (current?.id !== known.id || !current.primary || current.access.kind === "owner_only")
      return;
    if (outcome?.ok !== true) {
      setAccessError(specificAccessError(outcome?.error));
      return;
    }
    setAccessError(null);
    if (sameAccess(before, current.access, known.owner)) setWithdrawn(before);
  }

  // The refusal names the range the Space really holds now, in the owner's
  // words, so the owner never reads a stale scope as current.
  function accessErrorMessage(): string {
    return refusedAccessMessage(
      accessError(),
      props.bot.bot()?.access ?? { kind: "owner_only" },
      props.bot.bot()?.owner,
      props.bot.users(),
    );
  }

  // A successful withdrawal remains effective if the follow-up read fails.
  // A later, different range supersedes it, even if the Bot id is unchanged.
  createEffect(
    () => {
      const known = props.bot.bot();
      return {
        held: known?.primary ? cloneAccess(known.access) : null,
        owner: known?.owner ?? "",
      };
    },
    ({ held, owner }) => {
      if (!held || held.kind === "owner_only") setAccessError(null);
      const stale = untrack(withdrawn);
      if (stale && (!held || !sameAccess(stale, held, owner))) {
        setWithdrawn(null);
      }
    },
  );

  // The Model and the thinking level the Bot uses, in the reader's words. A Bot
  // that follows the Space's default says so.
  function modelName(known: Bot): string {
    const model = inUse(props.workspace.models(), known.model ?? "");
    if (model !== undefined) {
      return modelSourceLabel(
        model,
        props.workspace.models(),
        props.workspace.providers(),
        props.workspace.vendors() ?? [],
      );
    }
    if (known.model !== null) {
      if (!isOwner()) return known.model_name ?? t("bot.model.selected");
      return known.model_name
        ? `${known.model_name} · ${t("bot.model.unavailable")}`
        : t("bot.model.unavailable");
    }
    if (!isOwner()) return t("bot.model.default");
    return hasDefault() ? t("bot.model.default") : t("bot.model.none");
  }

  function thinkingName(known: Bot): string {
    if (known.thinking !== null) return t(`level.${known.thinking}`);
    const effective = effectiveThinkingFor(known.model ?? "");
    if (!effective) return t("bot.model.thinking.follow");
    const runs = t("bot.model.thinking.runsAt", { level: t(`level.${effective}`) });
    return known.model === null ? `${t("bot.model.thinking.follow")} · ${runs}` : runs;
  }

  // The public template link belongs to the Bot's owner on a Space that serves
  // public links, outside the Primary Bot. A never-published Bot shows no link
  // section; the Share sheet stays the way in.
  const templateLink = () =>
    props.workspace.publicPagesEnabled() === true && isOwner() && bot().primary !== true
      ? (props.workspace.templateLink() ?? null)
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
    const known = props.bot.bot();
    if (known === null || revoking()) return;
    setRevoking(true);
    setRevokeError(null);
    try {
      await botTemplateRevoke(props.workspace.commands, { bot: known.id });
    } catch {
      if (props.bot.bot()?.id === known.id) {
        setRevoking(false);
        setRevokeError(t("bot.template.link.revokeError"));
      }
      return;
    }
    try {
      await props.nav.templateLinkChanged?.(known.id);
    } catch {
      if (props.bot.bot()?.id === known.id) {
        setRevoking(false);
        setRevokeError(t("bot.template.link.revokeError"));
      }
      setRevokeArmed(false);
      return;
    }
    if (props.bot.bot()?.id === known.id) {
      setRevoking(false);
      setRevokeArmed(false);
    }
  }

  const chosen = () => inUse(props.workspace.models(), props.home.draft().model);
  const levels = () => accepted(chosen());
  function effectiveThinkingFor(modelId: string): ThinkingLevel | null {
    if (modelId === "") return defaultThinking();
    const model = props.workspace.models().find((known) => known.id === modelId);
    if (!model?.thinks) return null;
    const available = (model.thinking?.levels ?? []).map((option) => option.level);
    if (available.length === 0) return null;
    const wanted = thinkingPreference() ?? defaultThinking();
    if (!wanted) return null;
    return available.includes(wanted) ? wanted : (nearestLevel(available, wanted) ?? null);
  }
  const hasDefault = () => props.workspace.models().some((model) => model.is_default);
  const modelGone = () =>
    props.home.draft().model !== "" &&
    !props.workspace.models().some((known) => known.id === props.home.draft().model);
  const needsDefault = () => props.home.draft().model === "" && !hasDefault();
  const thinkingGap = createMemo(() => {
    const wanted = (props.home.draft().thinking ||
      effectiveThinkingFor(props.home.draft().model)) as ThinkingLevel | null;
    if (!wanted || !chosen() || levels().includes(wanted)) return null;
    if (wanted === "off" && levels().length === 0) return null;
    if (levels().length === 0) return { wanted, nearest: "off" as ThinkingLevel };
    const nearest = nearestLevel(levels(), wanted);
    return nearest ? { wanted, nearest } : null;
  });

  const memoryValue = () => {
    const count = props.bot.memories().entries.length;
    if (count === 0) return t("bot.settings.memory.empty");
    if (count === 1) return t("bot.settings.memory.one");
    return t("bot.settings.memory.count", { count });
  };
  const unpairedHome = () => homeComputerUnpaired(props.bot.computer(), props.bot.computers());
  function kindLabel(): string {
    return computerKindLabel(props.bot.computer());
  }

  // The identity editor opens on the name, so the owner can type at once. It
  // folds again only once the write it started has been answered: a refusal
  // keeps the editor open on the refused words.
  function toggleIdentity() {
    if (props.home.identityOpen()) {
      props.home.afterSave(() => props.home.setIdentityOpen(false));
      return;
    }
    props.home.setIdentityOpen(true);
    queueMicrotask(() => {
      nameInput?.focus();
      nameInput?.select();
    });
  }

  // The instructions row opens the editor that was already there; it folds
  // only after the save it started has landed.
  function toggleInstructions() {
    if (props.home.instructionsOpen()) {
      props.home.afterSave(() => props.home.setInstructionsOpen(false));
      return;
    }
    props.home.setInstructionsOpen(true);
    queueMicrotask(() =>
      infoRoot
        ?.querySelector<HTMLTextAreaElement>(".bot-settings__instructions")
        ?.focus({ preventScroll: true }),
    );
  }

  async function saveName() {
    const next = name().trim();
    const known = props.bot.bot()?.id;
    const saved = await props.actions.renameBot(next);
    if (known !== props.bot.bot()?.id) return false;
    if (!saved && name().trim() === next) setName(props.bot.bot()?.name ?? "");
    return saved;
  }

  // Leaving the description field saves what it holds, the way the name does.
  // An empty field clears the description; a refusal keeps the text and says so.
  async function saveDescription() {
    const known = props.bot.bot()?.id;
    const text = description().trim();
    const saved = await props.actions.saveBotDescription(text);
    if (props.bot.bot()?.id !== known) return false;
    if (!saved) {
      setDescriptionError(true);
      return false;
    }
    setDescriptionError(false);
    descriptionBaseline = text;
    setDescription(text);
    return true;
  }

  // Saving the instructions is what leaving the field means. A press that adds
  // no words saves nothing, and a refused write keeps the text and says so.
  async function commitInstructions() {
    const known = props.bot.bot()?.id;
    const text = instructions();
    const before = instructionSaved();
    const saved = await props.actions.saveBotInstructions(text);
    if (props.bot.bot()?.id !== known) return false;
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
    const known = props.bot.bot()?.id;
    const target = instructionUndo();
    if (target === null) return false;
    const current = instructions();
    setInstructionError(false);
    setInstructions(target);
    const saved = await props.actions.saveBotInstructions(target);
    if (props.bot.bot()?.id !== known) return false;
    if (!saved) {
      setInstructions(current);
      setInstructionError(true);
      return false;
    }
    setInstructionSaved(target);
    setInstructionUndo(current);
    setInstructionRedo(!instructionRedo());
    flashSaved();
    return true;
  }

  // How the Bot answers in a Group. A personal Local Deployment hides the
  // access page, so its settings home carries this one setting instead: its
  // multi-Bot Groups still choose between mentions and every message.
  const responseModeControl = () => (
    <SegmentedControl<ResponseMode>
      label={t("bot.response.group")}
      value={props.home.draft().responseMode}
      disabled={props.bot.busy() || responsePending()}
      items={[
        { value: "mentions", label: t("bot.response.mentions") },
        { value: "all", label: t("bot.response.all") },
      ]}
      onChange={(next) => void chooseResponseMode(next)}
    />
  );

  return (
    <div class="bot-settings" data-bot-home ref={infoRoot}>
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
              editing={props.home.identityOpen()}
              disabled={props.home.externalBusy()}
              onClick={() => props.home.openPicture()}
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
              icon={props.home.identityOpen() ? "chevron-up" : "edit"}
              size="lg"
              class="bot-settings__identity-toggle"
              label={
                props.home.identityOpen()
                  ? t("bot.settings.identity.done")
                  : t("bot.settings.identity.edit")
              }
              ariaExpanded={props.home.identityOpen()}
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
            (!props.workspace.soloLocal() || props.nav.shareAsTemplate !== undefined)
          }
        >
          <ShareButton
            class={`bot-settings__share${
              bot().access.kind === "owner_only" ? "" : " bot-settings__share--badged"
            }`}
            ariaLabel={t("bot.share.action.aria", { name: bot().name })}
            tooltip={t("bot.share.action")}
            disabled={props.home.externalBusy()}
            onClick={() => props.home.openShare()}
          >
            <Icon name="share" size="sm" />
            <Show when={bot().access.kind === "everyone"}>
              <span class="bot-settings__share-badge" aria-hidden="true">
                <Icon name="users" size="sm" />
              </span>
            </Show>
            <Show when={bot().access.kind === "named" && sharedBadgeMembers().length > 0}>
              <span
                class="bot-settings__share-badge bot-settings__share-badge--faces"
                aria-hidden="true"
              >
                <For each={sharedBadgeMembers().slice(0, 2)}>
                  {(known) => <Avatar name={known.display_name} class="bot-settings__share-face" />}
                </For>
                <Show when={sharedBadgeMembers().length > 2}>
                  <span class="bot-settings__share-more">+{sharedBadgeMembers().length - 2}</span>
                </Show>
              </span>
            </Show>
          </ShareButton>
        </Show>
      </div>

      {/* The pencil opens the one editor the name and the
            description share; leaving a field saves it, and a
            refusal stays beside the field it belongs to. */}
      <Show when={isOwner() && props.home.identityOpen()}>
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
              ariaInvalid={name().trim() === ""}
              maxlength={64}
              autocomplete="off"
              value={name()}
              onInput={(event) => setName(event.currentTarget.value)}
              disabled={props.home.editingBusy()}
              onBlur={() => {
                const trimmed = name().trim();
                if (trimmed && trimmed !== nameBaseline) props.home.saveInline(saveName);
              }}
              onKeyDown={(event) => {
                if (event.isComposing || event.keyCode === 229) return;
                if (event.key === "Enter") {
                  event.preventDefault();
                  event.currentTarget.blur();
                } else if (event.key === "Escape") {
                  event.preventDefault();
                  setName(bot().name);
                  event.currentTarget.blur();
                }
              }}
            />
          </Field>
          <Show when={name().trim() === ""}>
            <span class="field__hint field__hint--warn">{t("bot.name.required")}</span>
          </Show>
          <Field label={t("bot.settings.description")}>
            <Input
              name="bot_description"
              type="text"
              maxlength={280}
              autocomplete="off"
              value={description()}
              placeholder={t("bot.settings.description.placeholder")}
              disabled={props.home.editingBusy()}
              onInput={(event) => {
                setDescription(event.currentTarget.value);
                setDescriptionError(false);
              }}
              onBlur={() => {
                if (description().trim() !== descriptionBaseline) {
                  props.home.saveInline(saveDescription);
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
                  setDescription(descriptionBaseline);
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
      <Show when={!(isOwner() && props.home.identityOpen()) && (bot().description ?? "") !== ""}>
        <p class="bot-settings__about-read" data-bot-description>
          {bot().description}
        </p>
      </Show>

      <Show when={bot().primary === true}>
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
                onClick={() => props.home.openSection("computer")}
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
          aria-expanded={props.home.instructionsOpen() ? "true" : "false"}
          aria-controls="bot-instructions-panel"
          onClick={toggleInstructions}
        >
          <Icon name="clipboard" size="md" />
          <span class="bot-settings__row-label">{t("bot.settings.instructions")}</span>
          <Icon name="chevron-down" class="bot-settings__chevron" />
        </button>
        <Show when={props.home.instructionsOpen()}>
          <div class="bot-settings__note" id="bot-instructions-panel" data-bot-instructions-panel>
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
                    disabled={props.home.editingBusy()}
                    onClick={() => props.home.saveInline(undoInstructions)}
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
                  fallback={<p class="bot-settings__read">{t("bot.info.instructions.none")}</p>}
                >
                  {(instructions) => <div class="bot-settings__read">{instructions()}</div>}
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
                  value={instructions()}
                  disabled={props.home.editingBusy()}
                  onInput={(event) => {
                    setInstructions(event.currentTarget.value);
                    setInstructionFlash(false);
                    setInstructionError(false);
                  }}
                  onBlur={() => {
                    if (instructions().trim() !== instructionSaved().trim()) {
                      props.home.saveInline(commitInstructions);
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
                <label class="bot-settings__pencil" for="bot-instructions" aria-hidden="true">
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
          onClick={() => props.home.openSection("memory")}
        >
          <Icon name="book" size="md" />
          <span class="bot-settings__row-label">{t("bot.section.memory")}</span>
          <span class="bot-settings__row-value">{memoryValue()}</span>
          <Icon name="chevron-right" class="bot-settings__chevron" />
        </button>
        <Show when={props.bot.standing().supported}>
          <button
            class="bot-settings__row"
            type="button"
            data-bot-tab="automations"
            onClick={() => props.home.openSection("automations")}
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
                models={props.workspace.models()}
                providers={props.workspace.providers()}
                vendors={props.workspace.vendors()}
                deploymentCredit={props.workspace.deploymentCredit()}
                billingUrl={props.workspace.billingUrl()}
                allowPersonalProviders={props.workspace.allowPersonalProviders()}
                privateBot={bot().access.kind === "owner_only" && !props.bot.inGroup()}
                model={props.home.draft().model}
                modelName={bot().model_name ?? undefined}
                thinking={props.home.draft().thinking}
                defaultThinking={effectiveThinkingFor(props.home.draft().model)}
                levels={levels()}
                busy={props.bot.busy()}
                onModel={(model) => void props.home.pickModel(model)}
                onThinking={(thinking) => void props.home.pickThinking(thinking)}
                isAdmin={props.workspace.account().is_admin}
                onOpenModelsSettings={props.nav.openModelsSettings}
                onOpenPersonalModelsSettings={props.nav.openPersonalModelsSettings}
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
                  {(entry) => <option value={entry.id}>{cartesiaVoiceLabel(entry)}</option>}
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
      <Show when={isOwner() && props.workspace.models().length === 0}>
        <p class="field__hint field__hint--warn bot-settings__hint">{t("bot.model.empty")}</p>
      </Show>
      <Show when={isOwner() && modelGone()}>
        <p class="field__hint field__hint--warn bot-settings__hint">
          {t("bot.model.unavailable.hint")}
        </p>
      </Show>
      <Show when={isOwner() && props.workspace.models().length > 0 && needsDefault()}>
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
        <Show when={!isOwner() && !props.workspace.soloLocal() && bot().primary !== true}>
          <button
            class="bot-settings__row"
            type="button"
            data-bot-tab="share"
            onClick={() => props.home.openSection("share")}
          >
            <Icon name="users" size="md" />
            <span class="bot-settings__row-label">{t("bot.settings.access")}</span>
            <span class="bot-settings__row-value">{accessRowLabel()}</span>
            <Icon name="chevron-right" class="bot-settings__chevron" />
          </button>
        </Show>
        <Show when={props.home.channelRowVisible()}>
          <button
            class="bot-settings__row bot-settings__row--stack"
            type="button"
            data-bot-row="channels"
            onClick={() => props.nav.openChannels?.()}
          >
            <Icon name="message" size="md" />
            <span class="bot-settings__stack">
              <span class="bot-settings__row-label">{t("settings.section.channels")}</span>
              <span class="bot-settings__row-help">{props.home.channelRowText()}</span>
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
                  {responseLabel(bot().response_mode ?? "mentions")}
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
                <div class="bot-template-link-panel__revoked" data-template-link-status="revoked">
                  <Icon name="link" size="md" />
                  <div class="bot-settings__stack">
                    <span class="bot-settings__row-label">{t("bot.template.link.title")}</span>
                    <span class="bot-template-link-panel__status">
                      {t("bot.template.link.revoked")}
                    </span>
                    <p class="bot-settings__row-help">{t("bot.template.link.revokedHint")}</p>
                    <Show when={props.nav.shareAsTemplate}>
                      <div class="bot-template-link-panel__actions">
                        <Button
                          variant="quiet"
                          size="sm"
                          icon="share"
                          disabled={props.bot.busy()}
                          onClick={() => props.nav.shareAsTemplate?.(bot())}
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
              <div class="bot-template-link-panel__active" data-template-link-status="active">
                <div class="bot-template-link-panel__head">
                  <Icon name="link" size="md" />
                  <div class="bot-settings__stack">
                    <span class="bot-settings__row-label">{t("bot.template.link.title")}</span>
                    <p class="bot-settings__row-help">{t("bot.template.link.hint")}</p>
                  </div>
                </div>
                <div class="bot-template-link-panel__body">
                  <BotTemplateLink url={current().url ?? ""} publishedAt={current().published_at} />
                  <div class="bot-template-link-panel__actions">
                    <Show when={props.nav.shareAsTemplate}>
                      <Button
                        variant="quiet"
                        size="sm"
                        icon="share"
                        disabled={props.bot.busy()}
                        onClick={() => props.nav.shareAsTemplate?.(bot())}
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
                      disabled={props.bot.busy() || revoking()}
                      working={revoking()}
                      onArm={() => setRevokeArmed(true)}
                      onCancel={() => setRevokeArmed(false)}
                      onConfirm={revokeTemplateLink}
                      fallback={() => props.home.panelFallback()}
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
          isOwner() && bot().primary === true && bot().access.kind !== "owner_only" && !withdrawn()
        }
      >
        <div class="bot-settings__group" data-bot-primary-shared>
          <div class="bot-settings__row">
            <span class="bot-settings__row-note">{t("bot.access.primary.shared.note")}</span>
            <Button
              size="sm"
              variant="soft"
              disabled={props.bot.busy() || accessPending()}
              onClick={() => void reclaimPrimary()}
            >
              {t("bot.access.primary.reclaim")}
            </Button>
          </div>
          <Show when={accessError() !== null}>
            <p class="field__error bot-settings__error" role="alert" data-bot-access-error>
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
          aria-expanded={props.home.advanced() ? "true" : "false"}
          aria-controls="bot-advanced"
          onClick={() => props.home.setAdvanced(!props.home.advanced())}
        >
          <Icon name="wrench" size="md" />
          <span class="bot-settings__row-label">{t("bot.settings.advanced")}</span>
          <Icon name="chevron-down" class="bot-settings__chevron" />
        </button>
        <Show when={props.home.advanced()}>
          <div id="bot-advanced" class="bot-settings__sub" data-bot-advanced-panel>
            <button
              class="bot-settings__row"
              type="button"
              data-bot-tab="computer"
              onClick={() => props.home.openSection("computer")}
            >
              <Icon name="monitor" />
              <span class="bot-settings__row-label">{t("bot.settings.computer")}</span>
              <span class="bot-settings__row-value">
                {unpairedHome() ? t("settings.computers.status.notPaired") : kindLabel()}
              </span>
              <Icon name="chevron-right" class="bot-settings__chevron" />
            </button>
            <button
              class="bot-settings__row"
              type="button"
              data-bot-tab="tools"
              onClick={() => props.home.openSection("tools")}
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
                onClick={() => props.home.openSection("rules")}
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
          onClick={() => props.home.openSection("activity")}
        >
          <Icon name="chart" size="md" />
          <span class="bot-settings__row-label">{t("bot.settings.usage")}</span>
          <Icon name="chevron-right" class="bot-settings__chevron" />
        </button>
      </div>
    </div>
  );
}
