import {
  createEffect,
  createMemo,
  createSignal,
  createUniqueId,
  For,
  getOwner,
  isDisposed,
  Loading,
  lazy,
  onCleanup,
  Show,
  untrack,
} from "solid-js";
import { BotAvatar } from "@/entities/bot";
import type { AccountCreditSummary, Bot, ThinkingLevel } from "@/shared/api";
import {
  notifyCompanionStartControllerReady,
  preflightDesktopVoiceStart,
  registerCompanionStartController,
  releaseDesktopVoiceStart,
} from "@/shared/desktop";
import {
  applyDictationRestore,
  botVoiceChoice,
  DICTATION_WAVE_BAR_FACTORS,
  dictationBarHeight,
  dictationPolishEnabled,
  dictationVoiceChoice,
  formatDictationTime,
  insertDictationText,
  SILENCE_PEAK_THRESHOLD,
  speechVoiceChoice,
  type VoiceSessionMode,
  voiceSessionMode,
} from "@/shared/dictation";
import { locale, type MessageKey, t } from "@/shared/i18n";
import {
  listenForVoiceCallStop,
  notifyVoiceCallEnded,
  notifyVoiceCallStarted,
} from "@/shared/lib/browser";
import { modelFieldSource } from "@/shared/lib/domain";
import { isFeatureEnabled } from "@/shared/lib/flags";
import { createMediaQuery, createNarrowViewport, useComposerFit } from "@/shared/lib/interaction";
import { isVoiceOnlyModel } from "@/shared/lib/models";
import Avatar from "@/shared/ui/Avatar";
import Button from "@/shared/ui/Button";
import Icon, { type IconName } from "@/shared/ui/Icon";
import IconButton from "@/shared/ui/IconButton";
import Kbd from "@/shared/ui/Kbd";
import { MenuItem, MenuPanel } from "@/shared/ui/Menu";
import Spinner from "@/shared/ui/Spinner";
import { TooltipPopover, useTooltip } from "@/shared/ui/Tooltip";
import {
  clearVoiceCallFailure,
  createDictation,
  currentTtsApi,
  type DictationFailure,
  dictationFailureMessageKey,
  dictationNoticeMessageKey,
  openVoiceSession,
  resolveVoiceForApi,
  stopSpeak,
  stopVoiceSession,
  type VoiceSession,
  type VoiceSessionEngine,
  type VoiceSessionFailure,
  type VoiceSessionLevel,
  type VoiceSessionPhase,
  type VoiceSessionWait,
  type VoiceSessionWaitKind,
} from "@/shared/voice";
import type { ChatQuote } from "../../model/chatQuote";
import { canPostGroup } from "../../model/groupAuthority";
import type { NextPromptController } from "../../model/nextPrompt";
import ActiveQueueRow from "../active/ActiveQueueRow";
import type { ModelPickerHandle } from "../BotModelPicker";
import ChatModelValue from "../ChatModelValue";
import ComposerAttachments from "./ComposerAttachments";
import ComposerQuote from "./ComposerQuote";
import { useChatView } from "./context";
import { hasMentionToken } from "./groupMentions";
import type { ChatIdentity } from "./identity";
import type { ChatStatusView } from "./status";
import { type ComposerController, type ComposerModelChoice, isImageFile } from "./useComposer";
import "./Composer.group.css";
import "./Composer.css";

const VoiceDock = lazy(() => import("./VoiceDock"));

// The composer's own props. Shared Conversation, workspace, Group, and chrome
// state comes from the page-private Chat context; only the composer's
// controller and the view-specific overrides are passed in.
interface ComposerProps {
  identity: ChatIdentity;
  status: ChatStatusView;
  composer: ComposerController;
  // The Chat's send-in-flight state. The view reads it from the session port;
  // a Group Thread passes its own busy-submitting value.
  submitting: boolean;
  placeholder?: string;
  // A one-time quiet hint shown in the empty field's placeholder; cleared on
  // focus or when the reader opens the guide / Sheet.
  holdHint?: string;
  onHoldHintShown?: () => void;
  onHoldHintDismiss?: () => void;
  // When set, the Bot has no usable Model yet: the composer stays visible in
  // place but locked with this calm placeholder until a Model is ready.
  modelBlockedPlaceholder?: string;
  // Account Deployment credit status for the Model chooser beside the draft.
  deploymentCredit?: AccountCreditSummary | null;
  // The Space's resolved default thinking level, when the Chat's Bot follows
  // the default Model.
  defaultThinking?: ThinkingLevel | null;
  // The Space's own thinking preference, which a fixed thinking Model resolves
  // against its own levels.
  defaultThinkingPreference?: ThinkingLevel | null;
  // Lets the Chat view open the composer's Model chooser from its own prompt.
  modelPicker?: ModelPickerHandle;
  // The Bot's Model cannot run but another can be chosen: the draft stays
  // editable and pressing send opens the chooser without sending anything.
  modelChoice?: ComposerModelChoice;
  // Whether a Personal Model may be chosen here. The view resolves the Space
  // policy and its own fallback; a Thread passes the page's raw policy.
  allowPersonalProviders?: boolean;
  // The single Chat's scoped wait target, so the Dock can move focus to the
  // Card that waits and know whether that Card is already in view.
  onJumpToWait?: (kind?: VoiceSessionWaitKind) => void;
  canJumpToWait?: (kind?: VoiceSessionWaitKind) => boolean;
  waitInView?: (kind: VoiceSessionWaitKind) => boolean;
  // Tells the Chat when the live conversation has replaced the composer, so
  // the jobline and status rows never repeat what the Dock already says.
  onVoiceActiveChange?: (active: boolean) => void;
  // Names the wait kind the live conversation is paused on, so the timeline
  // observes only that pending Card for the Dock's jump affordance.
  onVoiceWaitChange?: (kind: VoiceSessionWaitKind | null) => void;
  // Locates the quoted source without moving focus out of the draft field.
  onLocateQuote?: (quote: ChatQuote) => void;
  // Whether a waiting Question is the Chat's only pending wait.
  canAnswerAloud?: boolean;
  // Tells the Chat whether the composer's end control owns Stop in this state,
  // so the single-Chat jobline shows its own Stop only while this is false.
  onComposerStopChange?: (active: boolean) => void;
  /** Reports IME composition state so empty-chat motion waits for committed text. */
  onComposingChange?: (composing: boolean) => void;
  /** The after-reply next-message suggestion controller for this Conversation. */
  nextPrompt?: NextPromptController;
}

interface DictationRestore {
  // The inserted transcript's span in `value`.
  start: number;
  end: number;
  inserted: string;
  rawText: string;
  // The whole draft after insertion; any other draft change retires the offer.
  value: string;
}

interface DictationPress {
  pointerId: number;
  startY: number;
  holding: boolean;
  locked: boolean;
  timer?: ReturnType<typeof setTimeout>;
}

// Touch gestures: a 350ms hold reads as walkie-talkie talk; a shorter press is
// a tap that toggles a longer recording. Slide up to cancel, further to lock.
const HOLD_MS = 350;
const CANCEL_SLIDE_PX = 48;
const LOCK_SLIDE_PX = 132;

function ComposerTooltipButton(props: {
  class: string;
  icon: IconName;
  label: string;
  tooltip: string;
  disabled?: boolean;
  ariaHasPopup?: "listbox" | "menu";
  ariaExpanded?: boolean;
  ariaControls?: string;
  ref?: (element: HTMLButtonElement) => void;
  onPointerDown?: (event: PointerEvent & { currentTarget: HTMLButtonElement }) => void;
  onClick: (event: MouseEvent) => void;
}) {
  const [anchor, setAnchor] = createSignal<HTMLButtonElement>();
  const tip = useTooltip({
    content: () => props.tooltip,
    anchor,
    disabled: () => Boolean(props.disabled || props.ariaExpanded),
    describe: () => false,
    keyboardFocusOnly: true,
  });

  return (
    <>
      <button
        ref={(element) => {
          setAnchor(element);
          props.ref?.(element);
        }}
        class={props.class}
        type="button"
        aria-label={props.label}
        aria-haspopup={props.ariaHasPopup}
        aria-expanded={
          props.ariaExpanded === undefined ? undefined : props.ariaExpanded ? "true" : "false"
        }
        aria-controls={props.ariaControls}
        disabled={props.disabled}
        onMouseEnter={tip.onMouseEnter}
        onMouseLeave={tip.onMouseLeave}
        onPointerDown={(event) => {
          tip.onPointerDown();
          props.onPointerDown?.(event);
        }}
        onFocus={tip.onFocusIn}
        onBlur={tip.onFocusOut}
        onClick={props.onClick}
      >
        <Icon name={props.icon} size="sm" />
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

// The Chat's one Message composer: draft field, File attachment, Group mention
// picker and reply target, queue/send captions, and send control. The page
// owns the draft; the composer controller owns everything local to this visit.
export default function Composer(props: ComposerProps) {
  const view = useChatView();
  const uploadLabelId = createUniqueId();
  const sendNoteId = createUniqueId();
  const nextPromptHintId = createUniqueId();
  const narrow = createNarrowViewport();
  function describedBy(): string {
    const ids = [composer.hintId];
    if (nextPromptHintVisible()) ids.push(nextPromptHintId);
    if (composer.sendNote()) ids.push(sendNoteId);
    return ids.join(" ");
  }
  const [modelError, setModelError] = createSignal<string | null>(null);
  const modelBlocked = () => Boolean(props.modelBlockedPlaceholder);
  const canPost = () =>
    !modelBlocked() &&
    (!view.team.group() || canPostGroup(view.team.group(), view.workspace.account()));
  const { composer, identity, status } = props;
  // The main Group composer keeps its own composed row; a single Chat and a
  // Group Thread share the A5 phone layout. The media query is viewport-only,
  // so a narrow desktop split pane never activates the phone draft.
  const phoneLayout = createMediaQuery("(max-width: 560px)");
  const groupMain = () =>
    view.team.group() != null && view.session.conversationId() === view.team.group()?.id;
  const a5Composer = () => phoneLayout() && !groupMain();
  const [toolsOpen, setToolsOpen] = createSignal(false);
  const [toolsAnchor, setToolsAnchor] = createSignal<HTMLButtonElement>();
  const [expandedAttachment, setExpandedAttachment] = createSignal<string | null>(null);
  const expandedAttachmentFile = () => {
    const id = expandedAttachment();
    if (id === null) return null;
    return composer.attachments().find((attachment) => attachment.id === id) ?? null;
  };
  createEffect(
    () => ({
      id: expandedAttachment(),
      uploading: composer.uploading(),
      attachments: composer.attachments(),
    }),
    ({ id, uploading, attachments }) => {
      if (id !== null && (uploading || !attachments.some((attachment) => attachment.id === id))) {
        setExpandedAttachment(null);
      }
    },
  );
  const [fitForm, setFitForm] = createSignal<HTMLFormElement>();
  const [fitInput, setFitInput] = createSignal<HTMLTextAreaElement>();
  let inputEl: HTMLTextAreaElement | undefined;
  let inputTouched = false;
  let pendingSelection: { start: number; end: number } | undefined;
  const [composing, setComposing] = createSignal(false, { ownedWrite: true });
  onCleanup(() => {
    if (composing()) {
      setComposing(false);
      queueMicrotask(() => props.onComposingChange?.(false));
    }
  });
  let pressed: { action: "send" | "stop" | "composing"; pointer: boolean } | null = null;
  let stopPressed = false;
  const setInput = (element: HTMLTextAreaElement | undefined) => {
    inputEl = element;
    composer.setComposer(element);
    setFitInput(element);
  };
  // The phone pill stays one compact row until the draft truly wraps.
  const draftMultiline = useComposerFit({
    draft: () => view.session.draft(),
    form: fitForm,
    input: fitInput,
    scope: () => (groupMain() ? "group" : "chat"),
  });
  const [restore, setRestore] = createSignal<DictationRestore | null>(null);
  const [pressActive, setPressActive] = createSignal(false);
  const [pressZone, setPressZone] = createSignal<"none" | "cancel" | "lock">("none");
  const [voiceOpen, setVoiceOpen] = createSignal(false);
  const [voiceSession, setVoiceSession] = createSignal<VoiceSession | null>(null);
  const [voicePhase, setVoicePhase] = createSignal<VoiceSessionPhase>("idle");
  const [voiceEngine, setVoiceEngine] = createSignal<VoiceSessionEngine | null>(null);
  // The Space reports when the User holds the Bot's Screen; the Dock keeps the
  // microphone live and offers the I'm done release.
  const [voiceScreenControlled, setVoiceScreenControlled] = createSignal(false);
  const [voiceMode, setVoiceMode] = createSignal<VoiceSessionMode>(voiceSessionMode());
  const [voiceMuted, setVoiceMuted] = createSignal(false);
  const [voiceWaiting, setVoiceWaiting] = createSignal<VoiceSessionWait | null>(null);
  const [voiceError, setVoiceError] = createSignal<VoiceSessionFailure | null>(null);
  const [voiceLevel, setVoiceLevel] = createSignal<VoiceSessionLevel>({ rms: 0, peak: 0 });
  // The unfinished utterance, shown as one quiet preview line above the Dock;
  // the Space commits it as a final transcript, and the preview clears then.
  const [voiceTranscript, setVoiceTranscript] = createSignal<string | null>(null);
  // Unknown until the session reports the loopback result: only a definite
  // `false` should suggest headphones, not the short negotiation window.
  const [voiceAecActive, setVoiceAecActive] = createSignal<boolean | null>(null);
  // Callbacks from a session may land while this Composer is being torn down
  // (a child unmounts before its parent). Writing signals then is a Solid
  // diagnostic, so late callbacks stop at the door.
  const owner = getOwner();
  const gone = () => owner !== null && isDisposed(owner);
  // A server open_screen request is one open, not a toggle: remember it until
  // control ends so a retried frame cannot close the Screen again.
  let screenOpenRequested = false;
  let press: DictationPress | null = null;
  // A Cmd/Ctrl+D press is held until the D key comes up; releasing it ends
  // the same recording, so one press never leaves the microphone running.
  let dictationHold = false;
  let dictationHeardSpeech = false;
  let suppressClick = false;
  let suppressClickTimer: ReturnType<typeof setTimeout> | undefined;

  // An older Space that predates voice_input never shows the microphone nor
  // answers the shortcut; the check is tolerant of lightweight command mocks.
  const voiceSupported = () => {
    const commands = view.workspace.commands;
    if (commands && typeof commands.connectionRevision === "function") {
      commands.connectionRevision();
    }
    return typeof commands?.supportsVoiceInput === "function" && commands.supportsVoiceInput();
  };

  // A live voice conversation needs this Space's `voice_session` capability,
  // a 1:1 Chat, and a loaded Chat so the session has a conversation to join.
  const voiceSessionSupported = () => {
    const commands = view.workspace.commands;
    if (commands && typeof commands.connectionRevision === "function") {
      commands.connectionRevision();
    }
    return typeof commands?.supportsVoiceSession === "function" && commands.supportsVoiceSession();
  };

  const voiceSessionAvailable = () =>
    !view.team.group() &&
    Boolean(view.team.bot()) &&
    Boolean(view.team.chat()) &&
    voiceSessionSupported() &&
    isFeatureEnabled(view.workspace.featureFlags() ?? {}, "voice_realtime");

  // The native engine is opt-in behind its own Labs flag. Turning it off keeps
  // the call alive and only retires the quiet native tag; the Space falls back
  // to cascade for the next turn. Turning voice_realtime off still hangs up.
  const voiceLiveTalker = () =>
    isFeatureEnabled(view.workspace.featureFlags() ?? {}, "voice_live_talker");
  const voiceDockEngine = (): VoiceSessionEngine =>
    voiceLiveTalker() && voiceEngine() === "native" ? "native" : "cascade";

  // The voice entry takes the disabled send position only while the composer
  // is empty and idle: text, an attachment, a busy Run, or an open Question
  // keeps the ordinary controls.
  const voiceEntryVisible = () =>
    voiceSessionAvailable() &&
    view.session.draft() === "" &&
    composer.attachments().length === 0 &&
    canPost() &&
    !modelBlocked() &&
    !props.submitting &&
    !composer.uploading() &&
    !view.session.busy() &&
    !status.waitingForAnswer() &&
    !status.myQuestionWaiting() &&
    !dictating();

  createEffect(
    () => ({ open: voiceOpen(), onChange: props.onVoiceActiveChange }),
    ({ open, onChange }) => {
      onChange?.(open);
    },
  );

  createEffect(
    () => ({
      kind: voiceOpen() ? (voiceWaiting()?.kind ?? null) : null,
      onChange: props.onVoiceWaitChange,
    }),
    ({ kind, onChange }) => {
      onChange?.(kind);
    },
  );

  function resetVoiceView() {
    setVoicePhase("idle");
    setVoiceEngine(null);
    setVoiceScreenControlled(false);
    screenOpenRequested = false;
    setVoiceMuted(false);
    setVoiceWaiting(null);
    setVoiceError(null);
    setVoiceLevel({ rms: 0, peak: 0 });
    setVoiceTranscript(null);
    setVoiceAecActive(null);
  }

  function closeVoiceDock() {
    setVoiceOpen(false);
    setVoiceSession(null);
    resetVoiceView();
    clearVoiceCallFailure();
  }

  // The Android shell keeps the app alive for a live conversation once it is
  // told the conversation opened, and ends it itself through a stop event
  // from the notification's Hang up action. No-op outside the Android app.
  let detachVoiceCallStop: (() => void) | null = null;
  const stopListeningForVoiceCallStop = () => {
    detachVoiceCallStop?.();
    detachVoiceCallStop = null;
  };

  function stopVoiceDock() {
    const session = voiceSession();
    if (session === null && !voiceOpen()) return;
    untrack(() => {
      if (session !== null) session.hangUp();
      closeVoiceDock();
    });
  }

  function openVoiceDock() {
    if (!voiceSessionAvailable()) return;
    if (voiceSession() !== null) {
      const phase = voicePhase();
      if (phase === "failed" || phase === "closed") retryVoiceDock();
      return;
    }
    startVoiceDock();
  }

  function startVoiceDock() {
    if (!voiceSessionAvailable()) return;
    const chatId = view.team.chat()?.id ?? view.team.bot()?.chat;
    if (!chatId) return;
    const botId = view.team.bot()?.id ?? view.team.chat()?.bot ?? "";
    const begin = () => {
      const currentChat = view.team.chat()?.id ?? view.team.bot()?.chat;
      const currentBot = view.team.bot()?.id ?? view.team.chat()?.bot ?? "";
      if (gone() || !voiceSessionAvailable() || currentChat !== chatId || currentBot !== botId) {
        releaseDesktopVoiceStart();
        return;
      }
      // Read-aloud and a live voice conversation never play together; opening
      // the dock silences the reader first.
      stopSpeak();
      const initialMode = voiceSessionMode();
      setVoiceMode(initialMode);
      setVoiceEngine(null);
      setVoiceScreenControlled(false);
      screenOpenRequested = false;
      setVoiceMuted(false);
      setVoiceWaiting(null);
      setVoiceError(null);
      setVoiceLevel({ rms: 0, peak: 0 });
      setVoiceTranscript(null);
      setVoiceAecActive(null);
      setVoicePhase("connecting");
      const stt = dictationVoiceChoice();
      const tts = speechVoiceChoice();
      const savedVoice = botId === "" ? null : botVoiceChoice(botId);
      const voice =
        savedVoice === null ? null : resolveVoiceForApi(savedVoice, currentTtsApi()) || null;
      const session = openVoiceSession({
        chatId,
        mode: initialMode,
        locale: locale(),
        ...(stt === null ? {} : { sttProviderId: stt.providerId, sttModelId: stt.modelId }),
        ...(tts === null ? {} : { ttsProviderId: tts.providerId, ttsModelId: tts.modelId }),
        ...(voice === null ? {} : { voice }),
        callbacks: {
          onPhase: (phase) => {
            if (gone()) return;
            untrack(() => {
              setVoicePhase(phase);
              if (phase === "failed" || phase === "closed") {
                setVoiceTranscript(null);
                setVoiceAecActive(null);
                setVoiceScreenControlled(false);
                screenOpenRequested = false;
              }
              // A transient failure notice clears as soon as the conversation is
              // live again; terminal failures stay until the reader leaves.
              if (phase !== "failed" && phase !== "closed") {
                setVoiceError((current) => (current?.recoverable ? null : current));
              }
            });
          },
          onTranscript: (transcript) => {
            if (gone()) return;
            untrack(() => {
              // Only the unfinished utterance is a preview; a final transcript is
              // about to be sent as a Message and leaves the line empty.
              setVoiceTranscript(transcript.kind === "partial" ? transcript.text : null);
            });
          },
          onTranscriptClear: () => {
            if (gone()) return;
            untrack(() => setVoiceTranscript(null));
          },
          onAec: (active) => {
            if (gone()) return;
            untrack(() => setVoiceAecActive(active));
          },
          onWaiting: (waiting) => {
            if (gone()) return;
            untrack(() => setVoiceWaiting(waiting));
          },
          onError: (failure) => {
            if (gone()) return;
            untrack(() => setVoiceError(failure));
          },
          onLevel: (level) => {
            if (gone()) return;
            untrack(() => setVoiceLevel(level));
          },
          onMode: (mode) => {
            if (gone()) return;
            untrack(() => setVoiceMode(mode));
          },
          onReady: (ready) => {
            if (gone()) return;
            untrack(() => setVoiceEngine(ready.engine));
          },
          onEngineChanged: (change) => {
            if (gone()) return;
            untrack(() => setVoiceEngine(change.engine));
          },
          onScreenControl: (control) => {
            if (gone()) return;
            untrack(() => {
              setVoiceScreenControlled(control.controlled);
              if (!control.controlled) {
                screenOpenRequested = false;
                return;
              }
              // The Space asked for the Screen when Take control paused the Run;
              // never toggle an already-open Screen closed, and issue one open
              // request even if the Space repeats the frame.
              if (
                control.openScreen &&
                !screenOpenRequested &&
                view.chrome.screenOpen() !== true &&
                view.chrome.onScreenToggle
              ) {
                screenOpenRequested = true;
                view.chrome.onScreenToggle();
              }
            });
          },
          onMute: (muted) => {
            if (gone()) return;
            untrack(() => setVoiceMuted(muted));
          },
          onClose: (close) => {
            // Every end of the conversation passes here, including one the
            // shell asked for or a Composer being torn down; the shell's
            // keep-alive ends with it before anything else.
            stopListeningForVoiceCallStop();
            notifyVoiceCallEnded();
            if (gone()) return;
            untrack(() => {
              setVoiceTranscript(null);
              setVoiceAecActive(null);
              setVoiceScreenControlled(false);
              screenOpenRequested = false;
              if (close.reason === "hangup") {
                closeVoiceDock();
                return;
              }
              // A failed or unexpectedly closed session stays on screen with its
              // calm explanation and a way back to the keyboard.
              setVoicePhase("failed");
              if (close.failure) setVoiceError(close.failure);
            });
          },
        },
      });
      setVoiceSession(session);
      setVoiceOpen(true);
      detachVoiceCallStop = listenForVoiceCallStop(stopVoiceSession);
      notifyVoiceCallStarted();
      void session.start();
    };
    // In the Desktop shell the main process settles call ownership (stopping
    // another Space's call) before this page opens the microphone. A browser
    // tab has no shell and starts directly.
    const pending = preflightDesktopVoiceStart(botId);
    if (pending === null) {
      begin();
      return;
    }
    void pending.then((allowed) => {
      if (allowed && voiceSession() === null) begin();
    });
  }

  function exitVoiceDock(_reason: "keyboard" | "hangup") {
    stopVoiceDock();
    // Switching to the keyboard or hanging up both return the reader to the
    // composer field once the pill has remounted.
    queueMicrotask(() => inputEl?.focus());
  }

  function retryVoiceDock() {
    stopVoiceDock();
    startVoiceDock();
  }

  const openModelSettings = (): (() => void) | undefined => {
    if (view.actions.onOpenModelsSettings) return () => view.actions.onOpenModelsSettings?.();
    if (view.actions.onOpenPersonalModelsSettings) {
      return () => view.actions.onOpenPersonalModelsSettings?.();
    }
    return undefined;
  };

  function insertDictated(text: string, info: { rawText: string; polished: boolean }) {
    const selection = pendingSelection;
    pendingSelection = undefined;
    const insertion = insertDictationText(
      view.session.draft(),
      text,
      selection?.start,
      selection?.end,
    );
    composer.edit(insertion.value);
    if (info.polished && info.rawText !== text) {
      setRestore({
        start: insertion.start,
        end: insertion.start + text.length,
        inserted: text,
        rawText: info.rawText,
        value: insertion.value,
      });
    } else {
      setRestore(null);
    }
    queueMicrotask(() => {
      if (!inputEl) return;
      inputEl.focus();
      inputEl.setSelectionRange(insertion.caret, insertion.caret);
    });
  }

  function restoreDictation(): boolean {
    const info = restore();
    if (info === null) return false;
    setRestore(null);
    const restored = applyDictationRestore(view.session.draft(), info);
    if (restored === null) return false;
    composer.edit(restored.value);
    queueMicrotask(() => {
      if (!inputEl) return;
      inputEl.focus();
      inputEl.setSelectionRange(restored.caret, restored.caret);
    });
    return true;
  }

  const dictation = createDictation({
    voiceSupported,
    polishEnabled: () => dictationPolishEnabled(),
    chatId: () => view.team.chat()?.id ?? view.team.bot()?.chat ?? undefined,
    onInsert: insertDictated,
  });

  createEffect(
    () => ({ phase: dictation.phase(), level: dictation.level() }),
    ({ phase, level }) => {
      if (phase === "idle" || phase === "failed" || phase === "starting") {
        dictationHeardSpeech = false;
        return;
      }
      if (phase === "recording" && level >= SILENCE_PEAK_THRESHOLD) {
        dictationHeardSpeech = true;
      }
    },
  );

  const dictating = () => {
    const current = dictation.phase();
    return current === "starting" || current === "recording" || current === "transcribing";
  };
  const dictationPartial = () => (dictation.phase() === "recording" ? dictation.partial() : "");
  const quoting = () => !dictating() && !voiceOpen() && composer.quote() !== null;
  const dictationNotice = (): DictationFailure | null => {
    const current = dictation.failure();
    return current !== null && dictation.phase() !== "failed" ? current : null;
  };
  const dictationFailure = (): DictationFailure | null => {
    const current = dictation.failure();
    return current !== null && dictation.phase() === "failed" ? current : null;
  };
  const dictationHint = (): MessageKey | null => {
    if (pressActive()) {
      if (pressZone() === "lock") return "chatActions.dictation.releaseLock";
      if (pressZone() === "cancel") return "chatActions.dictation.releaseCancel";
      if (dictation.locked()) return "chatActions.dictation.lockedHint";
      return "chatActions.dictation.holdHint";
    }
    if (dictation.locked() && dictation.phase() === "recording") {
      return "chatActions.dictation.lockedHint";
    }
    if (dictating()) {
      return "chatActions.dictation.draftOnly";
    }
    return null;
  };

  const micDisabled = () =>
    props.submitting ||
    composer.uploading() ||
    !canPost() ||
    (!view.team.bot() && !view.team.group());

  function beginDictation() {
    if (!voiceSupported() || micDisabled()) return;
    // Read the caret while the field is still mounted; the recording strip
    // replaces it and a remounted field would start at position zero.
    pendingSelection =
      inputTouched && inputEl
        ? { start: inputEl.selectionStart, end: inputEl.selectionEnd }
        : undefined;
    setRestore(null);
    void dictation.toggle();
  }

  function detachPressListeners() {
    window.removeEventListener("pointermove", onPressMove);
    window.removeEventListener("pointerup", onPressUp);
    window.removeEventListener("pointercancel", onPressCancel);
  }

  function clearPress() {
    if (press?.timer !== undefined) clearTimeout(press.timer);
    press = null;
    detachPressListeners();
    setPressActive(false);
    setPressZone("none");
  }

  function onPressMove(event: PointerEvent) {
    if (press === null || event.pointerId !== press.pointerId) return;
    if (press.locked) {
      setPressZone("lock");
      return;
    }
    const travel = press.startY - event.clientY;
    const zone = travel >= LOCK_SLIDE_PX ? "lock" : travel >= CANCEL_SLIDE_PX ? "cancel" : "none";
    setPressZone(zone);
    if (zone === "lock") {
      press.locked = true;
      dictation.lock();
    }
  }

  function onPressUp(event: PointerEvent) {
    if (press === null || event.pointerId !== press.pointerId) return;
    const state = press;
    const zone = pressZone();
    if (state.timer !== undefined) clearTimeout(state.timer);
    press = null;
    detachPressListeners();
    setPressActive(false);
    setPressZone("none");
    // A click synthesized after this touch pointerup belongs to the gesture
    // already handled here and must not toggle a second time.
    suppressClick = true;
    if (suppressClickTimer !== undefined) clearTimeout(suppressClickTimer);
    suppressClickTimer = setTimeout(() => {
      suppressClick = false;
      suppressClickTimer = undefined;
    }, 400);
    if (state.locked || zone === "lock") {
      dictation.lock();
      return;
    }
    if (zone === "cancel") {
      void dictation.cancel();
      return;
    }
    if (state.holding) {
      const current = dictation.phase();
      if (current === "recording") void dictation.stop();
      else if (current === "starting") void dictation.cancel();
    }
    // A quick tap leaves the recording on until Done or another press.
  }

  function onPressCancel(event: PointerEvent) {
    if (press === null || event.pointerId !== press.pointerId) return;
    clearPress();
    void dictation.cancel();
  }

  function onMicPointerDown(event: PointerEvent) {
    // Only touch and pen carry hold-to-talk; a mouse click toggles on click.
    if (event.pointerType !== "touch" && event.pointerType !== "pen") return;
    if (micDisabled() || !voiceSupported()) return;
    const current = dictation.phase();
    if (current !== "idle" && current !== "failed") return;
    if (event.cancelable) event.preventDefault();
    clearPress();
    press = {
      pointerId: event.pointerId,
      startY: event.clientY,
      holding: false,
      locked: false,
    };
    press.timer = setTimeout(() => {
      if (press !== null) press.holding = true;
    }, HOLD_MS);
    setPressActive(true);
    setPressZone("none");
    window.addEventListener("pointermove", onPressMove);
    window.addEventListener("pointerup", onPressUp);
    window.addEventListener("pointercancel", onPressCancel);
    beginDictation();
  }

  function onMicClick(event: MouseEvent) {
    if (suppressClick) {
      suppressClick = false;
      event.preventDefault();
      return;
    }
    if (press !== null || micDisabled()) return;
    beginDictation();
  }

  function endDictationHold(): void {
    if (!dictationHold) return;
    dictationHold = false;
    // A failed start (no Model, permission) already left its calm notice in
    // the idle/failed phase: releasing the key only ends the hold and never
    // cancels that notice away.
    const current = dictation.phase();
    if (current === "recording") void dictation.stop();
    else if (current === "starting") void dictation.cancel();
  }

  function onShortcutKeyUp(event: KeyboardEvent) {
    if (!dictationHold) return;
    if (event.key.toLowerCase() !== "d" && event.key !== "Meta" && event.key !== "Control") return;
    endDictationHold();
  }

  function onShortcutKeyDown(event: KeyboardEvent) {
    if (!dictationHold) return;
    if ((event.metaKey || event.ctrlKey) && event.key.toLowerCase() === "d") {
      event.preventDefault();
    }
  }

  function onShortcutBlur() {
    if (!dictationHold) return;
    dictationHold = false;
    clearPress();
    const current = dictation.phase();
    if (current === "transcribing") return;
    if (current === "recording" && (dictationHeardSpeech || dictation.partial().trim() !== "")) {
      // The reader already said something before focus moved: finish and
      // submit the take instead of discarding it.
      void dictation.stop();
    } else {
      void dictation.cancel();
    }
  }

  function fillNextPrompt(text: string) {
    setRestore(null);
    composer.edit(text);
    const input = composer.inputElement();
    input?.focus();
    queueMicrotask(() => {
      if (!gone() && composer.inputElement() === input) composer.focus(true);
    });
  }

  function onInputKeyDown(event: KeyboardEvent & { currentTarget: HTMLTextAreaElement }) {
    if (event.isComposing || event.keyCode === 229) {
      composer.onKeyDown(event);
      return;
    }
    if (
      props.nextPrompt &&
      (event.key === "Tab" || event.key === "ArrowRight") &&
      !event.metaKey &&
      !event.ctrlKey &&
      !event.altKey &&
      !event.shiftKey &&
      !event.repeat &&
      view.session.draft() === "" &&
      !composer.mentionOpen() &&
      !dictating() &&
      !voiceOpen() &&
      (nextGhostText() !== null || nextPromptQueuedVisible())
    ) {
      const accepted = props.nextPrompt.accept();
      if (accepted.handled) {
        event.preventDefault();
        if (accepted.text !== null) {
          props.nextPrompt.clearAccepted();
          fillNextPrompt(accepted.text);
        }
        return;
      }
    }
    if (event.key === "Enter" && !event.shiftKey && !composer.mentionOpen() && composer.canSend()) {
      props.nextPrompt?.onSend();
    }
    const mod = event.metaKey || event.ctrlKey;
    if (mod && !event.shiftKey && !event.altKey) {
      const key = event.key.toLowerCase();
      if (key === "z" && restore() !== null) {
        if (restoreDictation()) {
          event.preventDefault();
          return;
        }
      }
      if (key === "d" && view.session.draft() === "" && voiceSupported() && !micDisabled()) {
        const current = dictation.phase();
        if (dictationHold) {
          event.preventDefault();
          return;
        }
        if (!event.repeat && (current === "idle" || current === "failed")) {
          event.preventDefault();
          dictationHold = true;
          beginDictation();
          return;
        }
      }
    }
    composer.onKeyDown(event);
  }

  function onFormKeyDown(event: KeyboardEvent) {
    if (event.key !== "Escape" || event.defaultPrevented) return;
    if (dictating()) {
      event.preventDefault();
      dictationHold = false;
      clearPress();
      void dictation.cancel();
      return;
    }
    if (props.nextPrompt && (nextGhostText() !== null || nextChipText() !== null)) {
      event.preventDefault();
      props.nextPrompt.dismiss();
    }
  }

  const onWindowHidden = () => {
    dictationHold = false;
    clearPress();
    void dictation.cancel();
  };
  const onVisibilityChange = () => {
    if (document.hidden) onWindowHidden();
  };
  document.addEventListener("visibilitychange", onVisibilityChange);
  window.addEventListener("neha:window-hidden", onWindowHidden);
  window.addEventListener("keydown", onShortcutKeyDown);
  window.addEventListener("keyup", onShortcutKeyUp);
  window.addEventListener("blur", onShortcutBlur);

  // Any other draft change (a send, a suggestion, a restored failure) retires
  // the one-shot Restore offer; a matching insertion keeps it.
  createEffect(
    () => {
      const info = restore();
      return info === null ? null : ([info, view.session.draft()] as const);
    },
    (current) => {
      if (current === null) return;
      const [info, draft] = current;
      if (draft !== info.value) setRestore(null);
    },
  );
  // Switching Chat, Group, or Thread starts a fresh visit-local dictation.
  let conversationKey: string | undefined;
  createEffect(
    () =>
      `${view.team.bot()?.id ?? ""}|${view.team.group()?.id ?? ""}|${view.team.chat()?.id ?? ""}`,
    (next) => {
      if (conversationKey === undefined) {
        conversationKey = next;
        return;
      }
      if (next === conversationKey) return;
      conversationKey = next;
      untrack(() => {
        dictationHold = false;
        clearPress();
        pendingSelection = undefined;
        setRestore(null);
        releaseDesktopVoiceStart();
        void dictation.cancel();
        stopVoiceDock();
      });
    },
  );
  // Closing the experimental feature while a live voice conversation is open
  // hangs up immediately so microphone capture and the socket do not linger.
  createEffect(
    () => voiceSessionAvailable(),
    (available) => {
      if (!available) {
        untrack(() => {
          releaseDesktopVoiceStart();
          stopVoiceDock();
        });
      }
    },
  );
  let wasRetiring: boolean | undefined;
  createEffect(
    () => view.chrome.retiring() === true,
    (retiring) => {
      if (wasRetiring === undefined) {
        wasRetiring = retiring;
        return;
      }
      if (retiring === wasRetiring) return;
      wasRetiring = retiring;
      if (!retiring) return;
      untrack(() => {
        dictationHold = false;
        clearPress();
        pendingSelection = undefined;
        setRestore(null);
        releaseDesktopVoiceStart();
        void dictation.cancel();
        stopVoiceDock();
      });
    },
  );
  // Register after conversationKey/retiring reset effects so switching from
  // Bot A to Bot B cleans up Bot A's voice/dictation before delivering a
  // queued Companion start for Bot B, and so mount-time registration runs in
  // the effect flush rather than mid-render before cleanup is installed.
  const companionController = {
    botId: () => untrack(() => view.team.bot()?.id),
    startVoice: () => untrack(() => openVoiceDock()),
    startDictation: () =>
      untrack(() => {
        if (!micDisabled() && voiceSupported() && !dictating()) {
          void dictation.start();
        }
      }),
  };
  let unregisterCompanionController: (() => void) | null = null;
  createEffect(
    () => view.team.bot()?.id,
    () => {
      if (unregisterCompanionController === null) {
        unregisterCompanionController = registerCompanionStartController(companionController);
        return;
      }
      // Wait one microtask so signal writes queued by conversationKey's
      // stopVoiceDock() / dictation.cancel() commit before delivering a
      // pending start for the newly selected Bot.
      queueMicrotask(() => {
        if (!gone()) notifyCompanionStartControllerReady(companionController);
      });
    },
  );
  onCleanup(() => {
    releaseDesktopVoiceStart();
    document.removeEventListener("visibilitychange", onVisibilityChange);
    window.removeEventListener("neha:window-hidden", onWindowHidden);
    window.removeEventListener("keydown", onShortcutKeyDown);
    window.removeEventListener("keyup", onShortcutKeyUp);
    window.removeEventListener("blur", onShortcutBlur);
    unregisterCompanionController?.();
    unregisterCompanionController = null;
    dictationHold = false;
    detachPressListeners();
    if (press?.timer !== undefined) clearTimeout(press.timer);
    if (suppressClickTimer !== undefined) clearTimeout(suppressClickTimer);
    press = null;
    dictation.dispose();
    // Disposal releases the microphone and socket without writing reactive
    // state; the session's callbacks see the disposed owner and stand down.
    const session = voiceSession();
    if (session !== null) session.hangUp();
    props.nextPrompt?.cancel();
  });
  // The Chat's Model value sits inside the composer, beside the field it
  // affects. Its one stable pair of inputs lets the element below mount once:
  // a Bot or Model read-back updates it in place and never remounts the
  // chooser the reader has open. Only reacting with no Bot, no Models, or no
  // write path at all (a Group, an unread Space) hides it.
  const modelValue = createMemo(() => {
    const bot = view.team.bot();
    const models = view.workspace.models();
    const onModel = view.session.onBotModel;
    if (view.team.group() || !bot || !models || models.length === 0 || !onModel) return undefined;
    return { bot, models, onModel };
  });
  // A Personal Model is usable only from a Bot no Group can reach.
  const privateBot = () =>
    view.team.bot()?.access.kind === "owner_only" &&
    !(view.workspace.groups() ?? []).some((group) =>
      group.members.some(
        (member) => member.member.kind === "bot" && member.member.id === view.team.bot()?.id,
      ),
    );
  // The visible placeholder is the field's name too, stated explicitly so the
  // control never relies on a placeholder for its accessible name.
  // Only a failure whose draft and Files are still in this visit's composer
  // can be retried here; an older upload error with a newer draft falls back
  // to the shared Banner path without offering a Retry that would send it.
  const uploadFailure = () => !view.team.group() && composer.sendFailure() === "upload";
  const attachmentFailure = () =>
    composer.attachmentError() ??
    (composer.sendFailure() === "file_too_large" ? (view.workspace.error() ?? null) : null);
  // The waits that keep their own sentence: takeover, screen control, and a
  // credential request never read as an ordinary Question answer.
  const specialWait = () =>
    status.controlRequest() !== null ||
    status.waitingReason() === "control_request" ||
    status.waitingReason() === "control" ||
    (status.waitingForAnswer() && status.credentialWaiting());
  // The send control's word follows the work the draft would join, and the
  // recorded Sending preference, never a per-Message mode of its own.
  const isThreadComposer = () => view.team.group() != null && !groupMain();
  const sendMode = (): "join" | "queue" | "answer" | "retry" | null => {
    if (groupMain() || modelBlocked() || props.modelChoice?.needs()) return null;
    if (composer.sendFailure() !== null && composer.sendFailure() !== "file_too_large") {
      return "retry";
    }
    if (status.myQuestionWaiting() && !isThreadComposer()) return "answer";
    // A Group Thread's QuestionDock owns the answer; the ordinary Thread
    // composer keeps its draft editable without promising to settle the Card.
    if (isThreadComposer() && status.questionWaiting()) return null;
    if (status.waitingForAnswer() && status.chatApprovalsWaiting().length > 0) {
      return "queue";
    }
    if (specialWait()) return null;
    if (view.session.busy() || status.waitingForAnswer()) {
      // A followed queued Run has no working work to join: the next send
      // queues behind it even when the steering preference names join.
      if (status.queueLabel() !== null) return "queue";
      return view.session.inFlightMode() === "steer" &&
        view.session.canStop() &&
        !status.waitingForAnswer()
        ? "join"
        : "queue";
    }
    return null;
  };
  // Stop and Send are independent capabilities: work the reader can stop stays
  // available while a valid draft is being written, and a send action never
  // pretends to approve a waiting Card. A connection the page cannot confirm
  // or a missing permission hides Stop instead of promising a false control.
  const connectionUncertain = () => view.session.connectionUncertain?.() === true;
  const mergedStop = () =>
    sendMode() === "join" && !connectionUncertain() && !dictating() && !voiceOpen();
  const busyWork = () => view.session.busy() || status.waitingForAnswer();
  const canStopNow = () =>
    busyWork() &&
    (view.session.canStop() || view.session.canStopWork?.() === true) &&
    !connectionUncertain() &&
    !dictating() &&
    !voiceOpen();
  const sendWord = (): string | null => {
    const mode = sendMode();
    if (mode === "retry") return t("chat.composer.retry");
    if (mode === "answer") return t("chat.composer.answer");
    if (mode === "queue") return t("chat.composer.queue");
    return null;
  };
  const stopWorkOwned = () => !view.session.canStop() && view.session.canStopWork?.() === true;
  const stoppingNow = () =>
    view.session.stopping() || (stopWorkOwned() && view.session.workStopping?.() === true);
  const stopNow = () => {
    if (stopWorkOwned()) view.session.onStopWork?.();
    else view.session.onStop?.();
  };
  const showStop = () => !isThreadComposer() && mergedStop() && !composer.hasDraft();
  const splitRow = () => a5Composer() && canStopNow() && composer.hasDraft();
  const showSendA5 = () =>
    a5Composer() && (composer.hasDraft() || (!canStopNow() && sendWord() !== null));
  const stopAria = () =>
    stoppingNow()
      ? t("chat.stopping")
      : t(isThreadComposer() ? "chat.work.stopThreadAria" : "chat.work.stopChatAria");
  // The composer owns the single Stop control only while it actually draws
  // one. Desktop Thread keeps its jobline; desktop single Chat with a draft
  // hands Stop back to the jobline while the composer draws Send.
  const composerStopOwned = () =>
    a5Composer() ? canStopNow() : !isThreadComposer() && mergedStop() && !composer.hasDraft();
  createEffect(
    () => ({ active: composerStopOwned(), onChange: props.onComposerStopChange }),
    ({ active, onChange }) => {
      if (!active) pressed = null;
      onChange?.(active);
    },
  );
  function rememberPress(pointer: boolean) {
    pressed = { action: composing() ? "composing" : showStop() ? "stop" : "send", pointer };
  }
  function onStopClick(event: MouseEvent) {
    event.preventDefault();
    const pointerClick = event.detail > 0;
    const pressedStop = stopPressed;
    stopPressed = false;
    if (composing() || event.detail > 1 || (pointerClick && !pressedStop)) return;
    if (stoppingNow() || props.submitting) return;
    stopNow();
  }
  function onPrimaryClick(event: MouseEvent) {
    const action = showStop() ? "stop" : "send";
    // A keyboard or assistive click (detail 0) is not the release of a
    // pointer that was dragged away without a click.
    const changed = pressed?.pointer === event.detail > 0 && pressed.action !== action;
    pressed = null;
    // Never reinterpret a held press or the second half of a double click as
    // Stop. A new click or keyboard activation works immediately after Send.
    if (changed || composing() || event.detail > 1) {
      event.preventDefault();
      return;
    }
    if (action === "stop") {
      event.preventDefault();
      if (!stoppingNow() && !props.submitting) stopNow();
    }
  }
  const singleSubscribedGroupBot = () => {
    const group = view.team.group();
    if (!group) return null;
    const bots = group.members.filter((entry) => entry.member.kind === "bot");
    if (bots.length !== 1 || bots[0]?.subscription !== "new_threads") return null;
    const id = bots[0].member.id;
    return view.team.bots()?.find((bot) => bot.id === id)?.name ?? null;
  };
  const emptyEditableField = () =>
    view.session.draft() === "" &&
    composer.attachments().length === 0 &&
    !composer.mentionOpen() &&
    !composing() &&
    !dictating() &&
    !voiceOpen() &&
    canPost();
  // Only the main Group stream shares the lesson. It keeps its own field
  // layout: `idlePrompt` also controls the single Chat's phone clipping.
  const holdHintState = () => {
    if (!props.holdHint) return null;
    if (!groupMain()) return idlePrompt() && view.session.draft() === "" ? "shown" : null;
    const idle =
      !props.placeholder &&
      !props.submitting &&
      view.session.status() === "idle" &&
      !view.session.busy() &&
      !specialWait() &&
      !status.myQuestionWaiting() &&
      status.queueLabel() === null &&
      !composer.uploading() &&
      emptyEditableField();
    return idle ? "shown" : "blocked";
  };
  createEffect(holdHintState, (state) => {
    if (state === "shown") props.onHoldHintShown?.();
    // A scroll during a wait must not spend the lesson when the wait ends.
    if (state === "blocked") props.onHoldHintDismiss?.();
  });
  const fieldLabel = () => {
    if (props.modelBlockedPlaceholder) return props.modelBlockedPlaceholder;
    if (props.placeholder) return props.placeholder;
    if (view.team.group()) {
      const botName = singleSubscribedGroupBot();
      return botName
        ? t("group.composer.newThreadBot", { name: botName })
        : t("group.composer.newThread");
    }
    const bot = view.team.bot();
    if (!bot)
      return t(view.chrome.mobile() ? "chat.placeholder.ask.empty" : "chat.placeholder.empty");
    if (status.myQuestionWaiting()) return t("chat.placeholder.question", { name: bot.name });
    if (status.waitingForAnswer() && status.chatApprovalsWaiting().length > 0) {
      return t("chat.placeholder.approval");
    }
    if (!uploadFailure() && !specialWait() && (view.session.busy() || status.waitingForAnswer())) {
      if (status.queueLabel() !== null) return t("chat.placeholder.queue");
      return view.session.inFlightMode() === "steer" &&
        view.session.canStop() &&
        !status.waitingForAnswer()
        ? t("chat.placeholder.steer")
        : t("chat.placeholder.queue");
    }
    return t(view.chrome.mobile() ? "chat.placeholder.ask" : "chat.placeholder", {
      name: bot.name,
    });
  };
  const nextPromptAllowed = () =>
    emptyEditableField() &&
    (view.team.group() != null || view.team.bot() != null) &&
    holdHintState() !== "shown";
  const nextPromptVisible = () => props.nextPrompt?.suggestion() != null && nextPromptAllowed();
  const nextPromptQueuedVisible = () =>
    !narrow() &&
    props.nextPrompt?.pending() === true &&
    props.nextPrompt.focused() &&
    nextPromptAllowed();
  const nextGhostText = () =>
    nextPromptVisible() && !narrow() ? (props.nextPrompt?.suggestion() ?? null) : null;
  const nextChipText = () =>
    nextPromptVisible() && narrow() && !(props.nextPrompt?.focused() ?? false)
      ? (props.nextPrompt?.suggestion() ?? null)
      : null;
  function nextPromptHintVisible(): boolean {
    return nextGhostText() !== null;
  }
  const inputPlaceholder = () =>
    nextGhostText() !== null ? "" : holdHintState() === "shown" ? props.holdHint : fieldLabel();
  createEffect(
    () => props.nextPrompt?.acceptedText() ?? null,
    (text) =>
      untrack(() => {
        if (text === null) return;
        props.nextPrompt?.clearAccepted();
        fillNextPrompt(text);
      }),
  );
  // A Group's header names the wait and its Question wording names the Group,
  // not the Bot, so the Chat-only notice stays out of a Group composer.
  // Only the ordinary ask/message prompt may clip to one line on a phone;
  // blocked, waiting, and queued sentences keep their wrapping.
  const idlePrompt = () =>
    !view.team.group() &&
    !props.placeholder &&
    !props.modelBlockedPlaceholder &&
    view.team.bot() !== null &&
    !view.session.busy() &&
    !status.myQuestionWaiting() &&
    !status.waitingForAnswer() &&
    !specialWait() &&
    !uploadFailure();
  const notice = () => (view.team.group() || status.queueLabel() ? null : status.sendNotice());
  const approvalNotice = () => (view.team.group() ? null : status.approvalNotice());
  const statusLine = () => {
    if (!view.session.busy() && approvalNotice() === null) return false;
    return status.queueLabel() !== null || notice() !== null || approvalNotice() !== null;
  };
  const deliveryText = () => {
    const pending = composer.unconfirmed();
    if (!pending) return "";
    if (pending.checking) return t("chat.composer.unknown.checking");
    if (pending.checked) {
      return t(
        pending.delivered ? "chat.composer.unknown.delivered" : "chat.composer.unknown.pending",
      );
    }
    return t("chat.composer.unknown");
  };
  const modelOf = (bot: Bot | null) => {
    const models = view.workspace.models();
    if (!bot || !models) return undefined;
    return bot.model === null
      ? models.find((model) => model.is_default)
      : models.find((model) => model.id === bot.model);
  };
  const currentModel = () => modelOf(view.team.bot());
  const hasImageAttachment = () =>
    composer.attachments().some((attachment) => isImageFile(attachment.file));
  const currentModelProvider = () => {
    const model = currentModel();
    return model
      ? view.workspace.providers()?.find((entry) => entry.id === model.provider)
      : undefined;
  };
  const imagesUnknownMetadata = () => {
    const model = currentModel();
    return (
      model !== undefined &&
      modelFieldSource(model, currentModelProvider()?.vendor, "reads_images") === "fallback"
    );
  };
  const canConfigureCurrentModel = () => {
    const model = currentModel();
    if (!model || !view.actions.onOpenModelsSettings) return false;
    if (model.scope === "deployment") return false;
    if (model.scope === "personal") return Boolean(props.allowPersonalProviders);
    return view.workspace.account().is_admin;
  };
  // In a 1:1 Chat we check the Chat's Bot; in a Group or Group Thread we check
  // any explicitly @-mentioned Bot (or all Bots on `@all` / when there is only
  // one or every Bot in the Group uses a text-only Model).
  const imageWarningText = (): string | null => {
    if (!hasImageAttachment()) return null;
    if (!view.team.group() && view.team.bot()) {
      if (currentModel()?.reads_images !== false) return null;
      return imagesUnknownMetadata()
        ? t("chat.attachments.imagesIgnoredUnknown")
        : t("chat.attachments.imagesIgnored");
    }
    const group = view.team.group();
    const bots = view.team.bots();
    if (!group || !bots || !view.workspace.models()) return null;
    const memberBots = group.members
      .filter((member) => member.member.kind === "bot")
      .map((member) => bots.find((entry) => entry.id === member.member.id))
      .filter((entry): entry is NonNullable<typeof entry> => entry !== undefined);
    if (memberBots.length === 0) return null;
    const mentionsAll = hasMentionToken(view.session.draft(), "all");
    const mentioned = mentionsAll
      ? memberBots
      : memberBots.filter((entry) => hasMentionToken(view.session.draft(), entry.name));
    const targets = mentioned.length > 0 ? mentioned : memberBots;
    const textOnly = targets.filter((entry) => modelOf(entry)?.reads_images === false);
    if (textOnly.length === 0) return null;
    if (mentioned.length === 0 && memberBots.length > 1 && textOnly.length < memberBots.length) {
      return null;
    }
    const sole = textOnly[0];
    if (textOnly.length === 1 && sole) {
      return t("chat.attachments.imagesIgnoredBot", { name: sole.name });
    }
    return t("chat.attachments.imagesIgnored");
  };
  const hasVisionModel = () => {
    const providerById = new Map(
      (view.workspace.providers() ?? []).map((provider) => [provider.id, provider]),
    );
    return (view.workspace.models() ?? []).some((model) => {
      if (isVoiceOnlyModel(model) || !model.reads_images) return false;
      if (model.overrides?.enabled === false) return false;
      if (model.tools === false) return false;
      const provider = providerById.get(model.provider);
      if (provider && provider.enabled === false) return false;
      if ((model.scope ?? "space") === "personal") {
        if (props.allowPersonalProviders === false || !privateBot()) return false;
        if (provider?.owner != null && provider.owner !== view.workspace.account().id) return false;
      }
      return true;
    });
  };
  // A reader who cannot use the Model chooser gets the note without a button
  // that would do nothing: only the Bot's owner can change its Model, and only
  // while the view hands the composer a chooser to open.
  const canSwitchModel = () =>
    view.team.bot()?.owner === view.workspace.account().id &&
    modelValue() !== undefined &&
    props.modelPicker !== undefined;
  const canAddVisionModel = () => {
    const bot = view.team.bot();
    if (!bot || bot.owner !== view.workspace.account().id || hasVisionModel()) return false;
    if (view.workspace.account().is_admin && view.actions.onOpenModelsSettings) return true;
    return (
      props.allowPersonalProviders === true &&
      privateBot() &&
      view.actions.onOpenPersonalModelsSettings !== undefined
    );
  };
  const openVisionModelSettings = () => {
    if (view.workspace.account().is_admin && view.actions.onOpenModelsSettings) {
      view.actions.onOpenModelsSettings();
    } else {
      view.actions.onOpenPersonalModelsSettings?.();
    }
  };
  // The main Group composer is the one mounted for the Group itself: ChatView
  // gives it the Group's own Conversation id, while a Group Thread gives its
  // composer the Thread-scoped id. A direct Chat or Task never sets `group`.
  const mainGroup = () => {
    const group = view.team.group();
    return group != null && view.session.conversationId() === group.id;
  };
  // A Group draft moves its text above the controls; an idle or attachment-only
  // composer stays one pill. Dictation replaces the field, so its strip keeps
  // the base row.
  // The phone Group composer swaps the microphone for the send arrow in
  // place, hides the idle disabled arrow, and keeps the draft on the same
  // pill until it wraps (useComposerFit). Desktop and one-to-one Chats keep
  // the controls they always had.
  const groupPhone = createMediaQuery("(max-width: 900px)");
  const phoneGroup = () => view.team.group() != null && groupPhone();
  const composedGroup = () =>
    mainGroup() &&
    view.session.draft().trim() !== "" &&
    !dictating() &&
    (!groupPhone() || draftMultiline());
  const micInline = () =>
    voiceSupported() &&
    (a5Composer() ? !composer.hasDraft() && !canStopNow() : !phoneGroup() || !composer.hasDraft());
  const voiceInline = () => voiceEntryVisible() && (!a5Composer() || !voiceSupported());
  const a5BusyAnnounce = () => a5Composer() && canStopNow() && !dictating() && !voiceOpen();
  const modelReturnFocus = () => {
    if (!a5Composer()) return undefined;
    return toolsAnchor() ?? inputEl;
  };
  createEffect(
    () => ({ a5: a5Composer(), dictating: dictating(), voice: voiceOpen() }),
    (state) => {
      if (!state.a5 || state.dictating || state.voice) setToolsOpen(false);
    },
  );

  return (
    <form
      ref={(element) => {
        composer.setForm(element);
        setFitForm(element);
      }}
      class={[
        "composer",
        {
          "composer--dragging": composer.dragging(),
          "composer--blocked": modelBlocked(),
          "composer--idle": idlePrompt(),
          "composer--group": mainGroup(),
          "composer--composed": composedGroup(),
          "composer--a5": a5Composer(),
          "composer--split": splitRow(),
          "composer--multiline": draftMultiline() && !dictating() && !voiceOpen(),
          "composer--quoting": quoting(),
          "composer--has-attachments":
            composer.attachments().length > 0 ||
            composer.uploading() ||
            composer.uploadingAttachments().length > 0,
          "composer--uploading": composer.uploading(),
          "composer--upload-progress": composer.uploading() && composer.uploadProgress() !== null,
        },
      ]}
      onPointerDown={(event) => {
        const target = event.target instanceof Element ? event.target : null;
        if (target?.closest(".composer__primary")) rememberPress(true);
        if (!target?.closest(".composer__stop")) stopPressed = false;
      }}
      onPointerCancel={() => {
        pressed = null;
        stopPressed = false;
      }}
      onFocusOut={(event) => {
        if (pressed?.pointer === false && event.target.matches(".composer__primary"))
          pressed = null;
      }}
      onSubmit={(event) => {
        if (dictating() || voiceOpen() || composing() || composer.uploading()) {
          event.preventDefault();
          return;
        }
        setRestore(null);
        if (dictation.failure() !== null) dictation.dismiss();
        if (composer.canSend()) props.nextPrompt?.onSend();
        void composer.send(event);
      }}
      onKeyDown={onFormKeyDown}
      onDragOver={(event) => {
        if (canPost()) composer.onDragOver(event);
      }}
      onDragLeave={composer.onDragLeave}
      onDrop={(event) => {
        if (canPost()) composer.onDrop(event);
      }}
    >
      <Show when={composer.reply()}>
        {(message) => (
          <div class="composer__reply">
            <span>{t("group.reply.to", { name: identity.authorName(message()) })}</span>
            <IconButton
              class="attachment__remove"
              icon="x"
              size="xs"
              shape="circle"
              label={t("group.reply.cancel")}
              onClick={() => composer.setReply(null)}
            />
          </div>
        )}
      </Show>
      <Show when={composer.attachmentNotice()}>
        {(text) => (
          <div class="composer__status">
            <p class="composer__pending" role="status">
              {text()}
            </p>
          </div>
        )}
      </Show>
      <Show when={imageWarningText()}>
        {(warning) => (
          <div class="composer__image-warning" role="status">
            <p class="composer__image-warning-text">
              <Icon name="info" size="sm" />
              <span>{warning()}</span>
            </p>
            <Show
              when={!view.team.group() && imagesUnknownMetadata() && canConfigureCurrentModel()}
            >
              <Button
                variant="link"
                size="sm"
                class="composer__switch-model"
                onClick={() =>
                  view.actions.onOpenModelsSettings?.(currentModel()?.id, currentModel()?.scope)
                }
              >
                {t("chat.attachments.enableImages")}
              </Button>
            </Show>
            <Show
              when={
                canAddVisionModel() &&
                !(!view.team.group() && imagesUnknownMetadata() && canConfigureCurrentModel())
              }
              fallback={
                <Show when={canSwitchModel()}>
                  <Button
                    variant="link"
                    size="sm"
                    class="composer__switch-model"
                    onClick={() => props.modelPicker?.open?.()}
                  >
                    {t("chat.attachments.switchModel")}
                  </Button>
                </Show>
              }
            >
              <Button
                variant="link"
                size="sm"
                class="composer__switch-model"
                onClick={openVisionModelSettings}
              >
                {t("chat.attachments.addVisionModel")}
              </Button>
            </Show>
          </div>
        )}
      </Show>
      <Show when={dictationNotice() !== null || restore() !== null}>
        <div class="composer__status">
          <Show when={dictationNotice()}>
            {(item) => (
              <>
                <p class="composer__pending" role="status">
                  {t(dictationNoticeMessageKey(item()))}
                </p>
                <Show when={item().kind === "no-model" && openModelSettings() !== undefined}>
                  <Button
                    variant="link"
                    size="sm"
                    class="composer__switch-model"
                    onClick={() => openModelSettings()?.()}
                  >
                    {t("chatActions.dictation.openModels")}
                  </Button>
                </Show>
              </>
            )}
          </Show>
          <Show when={restore()}>
            <p class="composer__pending" role="status">
              {t("chatActions.dictation.polished")}
            </p>
            <Button
              variant="link"
              size="sm"
              class="composer__restore"
              onClick={() => restoreDictation()}
            >
              {t("chatActions.dictation.restore")}
            </Button>
          </Show>
        </div>
      </Show>
      <Show when={voiceOpen() ? null : (view.team.templateShareHint() ?? null)}>
        {(hint) => (
          <div class="composer__status" data-template-share-hint>
            <p class="composer__pending" role="status">
              {hint()}
            </p>
            <Show when={view.team.onDismissTemplateShareHint}>
              <Button
                variant="link"
                size="sm"
                class="composer__switch-model"
                onClick={() => view.team.onDismissTemplateShareHint?.()}
              >
                {t("bot.template.shareBlocked.dismiss")}
              </Button>
            </Show>
          </div>
        )}
      </Show>
      <Show when={statusLine() && !voiceOpen()}>
        <div class="composer__status">
          <Show when={view.session.queue()}>
            <ActiveQueueRow
              queue={view.session.queue}
              botName={() => view.team.bot()?.name ?? view.session.queueBot?.()?.name ?? null}
              multiBot={() => Boolean(view.team.group())}
              uncertain={connectionUncertain}
              activeWork={() => view.session.activeWork?.() ?? null}
              onOpen={(trigger) =>
                view.session.onOpenActiveWork?.(
                  trigger,
                  view.session.queueBot?.()?.id ?? view.team.bot()?.id,
                )
              }
            />
          </Show>
          <Show when={approvalNotice()}>
            {(text) => (
              <p class="composer__pending" role="status">
                {text()}
              </p>
            )}
          </Show>
          <Show when={notice()}>
            {(notice) => (
              <p class="composer__pending" role="status">
                {notice()}
              </p>
            )}
          </Show>
        </div>
      </Show>
      <Show when={!view.team.group() && composer.unconfirmed()}>
        {(pending) => (
          <div class="composer__delivery" role="status">
            <p class="composer__delivery-text">{deliveryText()}</p>
            <Show when={view.session.onRefreshConversation && !pending().delivered}>
              <Button
                variant="ghost"
                size="sm"
                class="composer__check"
                loading={pending().checking}
                disabled={pending().checking}
                onClick={() => void composer.checkDelivery()}
              >
                {t("chat.composer.checkStatus")}
              </Button>
            </Show>
          </div>
        )}
      </Show>
      <Show when={attachmentFailure()}>
        {(message) => (
          <div class="composer__failure">
            <p class="composer__failure-text" role="alert">
              <Icon name="alert" size="sm" />
              <span>{message()}</span>
            </p>
            <IconButton
              class="composer__failure-dismiss"
              icon="x"
              size="xs"
              shape="circle"
              label={t("chat.composer.dismissError")}
              onClick={() => composer.dismissAttachmentError()}
            />
          </div>
        )}
      </Show>
      <Show when={uploadFailure()}>
        <div class="composer__failure">
          <p class="composer__failure-text" role="alert">
            <Icon name="alert" size="sm" />
            <span>{t("error.upload")}</span>
          </p>
          <Show when={composer.attachments().length > 0}>
            <Button
              variant="ghost"
              size="sm"
              class="composer__retry"
              disabled={!composer.canSend()}
              onClick={() => void composer.send()}
            >
              {t("fault.retry")}
            </Button>
          </Show>
          <IconButton
            class="composer__failure-dismiss"
            icon="x"
            size="xs"
            shape="circle"
            label={t("chat.composer.dismissError")}
            onClick={() => composer.dismissSendFailure()}
          />
        </div>
      </Show>
      <Show when={dictationFailure()}>
        {(item) => (
          <div class="composer__failure">
            <p class="composer__failure-text" role="alert">
              <Icon name="alert" size="sm" />
              <span>{t(dictationFailureMessageKey(item()))}</span>
            </p>
            <Show when={dictation.retryPending()}>
              <Button
                variant="ghost"
                size="sm"
                class="composer__retry"
                disabled={dictation.phase() === "transcribing"}
                onClick={() => void dictation.retry()}
              >
                {t("chatActions.dictation.retry")}
              </Button>
            </Show>
          </div>
        )}
      </Show>
      <Show when={modelError()}>
        {(message) => (
          <p class="chat-model__error" role="alert">
            <Icon name="alert" size="sm" />
            <span>{message()}</span>
          </p>
        )}
      </Show>
      <Show when={composer.dragging() && composer.desktopDragFileHint()}>
        <p class="composer__pending" role="status" data-composer-drag-hint>
          {t("chat.composer.dropLocalHint")}
        </p>
      </Show>
      <Show
        when={!(composer.dragging() && composer.desktopDragFileHint()) && composer.dropNotice()}
      >
        {(text) => (
          <p class="composer__pending" role="status">
            {text()}
          </p>
        )}
      </Show>
      <Show when={dictationHint()}>
        {(hint) => (
          <p class="composer__dictation-hint" role="status">
            {t(hint())}
          </p>
        )}
      </Show>
      <Show when={composer.sendNote()}>
        <p class="composer__send-note" id={sendNoteId} role="status">
          {t("chat.send.offline")}
        </p>
      </Show>
      <Show when={expandedAttachmentFile()}>
        {(attachment) => (
          <div class="composer__attachment-full">
            <Icon name="file" size="sm" />
            <span class="attachment__full" dir="auto">
              {attachment().file.name}
            </span>
            <IconButton
              class="composer__failure-dismiss"
              icon="x"
              size="xs"
              shape="circle"
              label={t("common.close")}
              onClick={() => setExpandedAttachment(null)}
            />
          </div>
        )}
      </Show>
      <Show when={nextChipText()}>
        {(text) => (
          <button
            type="button"
            class="composer__next-suggestion"
            aria-label={t("chat.nextPrompt.chipAria", { text: text() })}
            onClick={() => {
              const accepted = props.nextPrompt?.accept();
              if (accepted?.handled && accepted.text !== null) {
                props.nextPrompt?.clearAccepted();
                fillNextPrompt(accepted.text);
              }
            }}
          >
            <span class="composer__next-suggestion-text">{text()}</span>
            <span class="composer__next-suggestion-action">{t("chat.nextPrompt.insert")}</span>
          </button>
        )}
      </Show>
      <div
        class="composer__pill"
        data-drop={t("chat.attachments.dropHere")}
        aria-busy={composer.uploading() ? "true" : undefined}
      >
        <Show
          when={voiceSession()}
          keyed
          fallback={
            <Show
              when={!dictating()}
              fallback={
                <div class="composer__dictation">
                  <ComposerTooltipButton
                    class="composer__dictation-cancel"
                    icon="x"
                    label={t("chatActions.dictation.cancel")}
                    tooltip={t("chatActions.dictation.cancel")}
                    onClick={() => {
                      clearPress();
                      void dictation.cancel();
                    }}
                  />
                  <div class="composer__dictation-body">
                    <Show
                      when={dictation.phase() === "transcribing"}
                      fallback={
                        <>
                          <Show when={dictation.phase() === "recording"}>
                            <Show
                              when={dictationPartial().trim() !== ""}
                              fallback={
                                <span class="composer__dictation-label">
                                  {t("chatActions.dictation.recording")}
                                </span>
                              }
                            >
                              <p class="composer__dictation-partial" aria-live="off">
                                {dictationPartial()}
                              </p>
                            </Show>
                          </Show>
                          <span class="composer__dictation-level" aria-hidden="true">
                            <For each={DICTATION_WAVE_BAR_FACTORS}>
                              {(factor) => (
                                <span
                                  class="composer__dictation-bar"
                                  style={{ height: dictationBarHeight(dictation.level(), factor) }}
                                />
                              )}
                            </For>
                          </span>
                          <Show when={dictation.phase() === "starting"}>
                            <span class="composer__dictation-text" role="status">
                              {t("chatActions.dictation.preparing")}
                            </span>
                          </Show>
                          <span class="composer__dictation-time">
                            {formatDictationTime(dictation.elapsedMs())}
                          </span>
                          <Show when={dictation.locked()}>
                            <span class="composer__dictation-lock" role="status">
                              <Icon name="lock" size="sm" />
                              <span>{t("chatActions.dictation.locked")}</span>
                            </span>
                          </Show>
                        </>
                      }
                    >
                      <span class="composer__dictation-text" role="status">
                        {t("chatActions.dictation.transcribing")}
                      </span>
                    </Show>
                  </div>
                  <Show when={dictation.phase() === "recording"}>
                    <ComposerTooltipButton
                      class="composer__dictation-done"
                      icon="check"
                      label={t("chatActions.dictation.done")}
                      tooltip={t("chatActions.dictation.done")}
                      onClick={() => {
                        clearPress();
                        void dictation.stop();
                      }}
                    />
                  </Show>
                </div>
              }
            >
              <Show when={composer.quote()}>
                {(quote) => (
                  <ComposerQuote
                    quote={quote()}
                    canUndo={composer.quoteUndo() !== null}
                    onOpen={props.onLocateQuote}
                    onClear={composer.clearQuote}
                    onUndo={composer.restoreQuote}
                  />
                )}
              </Show>
              <ComposerAttachments
                composer={composer}
                expandedId={expandedAttachment()}
                onToggleName={setExpandedAttachment}
              />
              <ComposerTooltipButton
                ref={setToolsAnchor}
                class={`composer__attach${a5Composer() ? " composer__tools" : ""}`}
                icon="plus"
                label={a5Composer() ? t("chat.composer.tools") : t("chat.attach")}
                tooltip={a5Composer() ? t("chat.composer.tools") : t("chat.attach")}
                ariaHasPopup={a5Composer() ? "menu" : undefined}
                ariaExpanded={a5Composer() ? toolsOpen() : undefined}
                disabled={
                  a5Composer()
                    ? false
                    : (!view.team.bot() && !view.team.group()) ||
                      props.submitting ||
                      composer.uploading() ||
                      !canPost()
                }
                onClick={() => {
                  if (a5Composer()) setToolsOpen((open) => !open);
                  else composer.attach();
                }}
              />
              {/* On a phone the field and the `+` share one pill, as the reference
              draws them; the wide composer keeps the same one pill, so the
              wrapper generates no box there. */}
              <div class="composer__field">
                <div class="composer__draft-layer">
                  <Show
                    when={view.team.group()}
                    fallback={
                      <textarea
                        ref={setInput}
                        class="composer__input"
                        name="message"
                        rows={1}
                        placeholder={inputPlaceholder()}
                        aria-label={fieldLabel()}
                        value={view.session.draft()}
                        disabled={!view.team.bot() || !canPost()}
                        readonly={composer.uploading()}
                        aria-describedby={describedBy()}
                        onFocus={() => {
                          inputTouched = true;
                          props.onHoldHintDismiss?.();
                          props.nextPrompt?.focus();
                        }}
                        onBlur={() => props.nextPrompt?.blur()}
                        onCompositionStart={() => {
                          setComposing(true);
                          props.onComposingChange?.(true);
                          props.nextPrompt?.onCompositionStart();
                        }}
                        onCompositionEnd={() => {
                          setComposing(false);
                          props.onComposingChange?.(false);
                          props.nextPrompt?.onCompositionEnd();
                        }}
                        onInput={(event) => {
                          inputTouched = true;
                          setRestore(null);
                          props.nextPrompt?.onInput();
                          composer.edit(event.currentTarget.value);
                        }}
                        onKeyDown={onInputKeyDown}
                        onPaste={(event) => {
                          if (canPost()) composer.onPaste(event);
                          if ((event.clipboardData?.files?.length ?? 0) > 0) {
                            props.nextPrompt?.onPasteAttachment();
                          }
                        }}
                      />
                    }
                  >
                    <textarea
                      ref={setInput}
                      class="composer__input"
                      name="message"
                      rows={1}
                      placeholder={inputPlaceholder()}
                      aria-label={fieldLabel()}
                      value={view.session.draft()}
                      disabled={!canPost()}
                      readonly={composer.uploading()}
                      aria-describedby={describedBy()}
                      role="combobox"
                      aria-autocomplete="list"
                      aria-expanded={composer.mentionOpen() ? "true" : "false"}
                      aria-controls={composer.mentionOpen() ? composer.mentionId : undefined}
                      aria-activedescendant={composer.activeMentionOptionId()}
                      onFocus={() => {
                        inputTouched = true;
                        props.onHoldHintDismiss?.();
                        props.nextPrompt?.focus();
                      }}
                      onBlur={() => props.nextPrompt?.blur()}
                      onCompositionStart={() => {
                        setComposing(true);
                        props.onComposingChange?.(true);
                        props.nextPrompt?.onCompositionStart();
                      }}
                      onCompositionEnd={() => {
                        setComposing(false);
                        props.onComposingChange?.(false);
                        props.nextPrompt?.onCompositionEnd();
                      }}
                      onInput={(event) => {
                        inputTouched = true;
                        setRestore(null);
                        props.nextPrompt?.onInput();
                        composer.edit(event.currentTarget.value);
                      }}
                      onKeyDown={onInputKeyDown}
                      onPaste={(event) => {
                        if (canPost()) composer.onPaste(event);
                        if ((event.clipboardData?.files?.length ?? 0) > 0) {
                          props.nextPrompt?.onPasteAttachment();
                        }
                      }}
                    />
                  </Show>
                  <Show when={nextGhostText()}>
                    {(text) => (
                      <div class="composer__ghost" data-next-prompt="ghost" aria-hidden="true">
                        <span class="composer__ghost-text">{text()}</span>
                        <span class="composer__ghost-hint">
                          <Kbd size="sm" ariaHidden>
                            {t("chat.nextPrompt.hintKey")}
                          </Kbd>
                          <span>{t("chat.nextPrompt.insert")}</span>
                        </span>
                      </div>
                    )}
                  </Show>
                </div>
                {/* The hint is for assistive tech only: the pill shows the field
                and its controls, as the reference does. */}
                <span class="composer__hint sr-only" id={composer.hintId}>
                  {t("chat.hint")}
                </span>
                <Show when={nextPromptHintVisible()}>
                  <span class="composer__hint sr-only" id={nextPromptHintId}>
                    {t("chat.nextPrompt.srHint")}
                  </span>
                </Show>
                <Show when={modelValue()}>
                  {(value) => (
                    <ChatModelValue
                      account={view.workspace.account()}
                      bot={value().bot}
                      models={value().models}
                      providers={view.workspace.providers() ?? []}
                      vendors={view.workspace.vendors() ?? []}
                      deploymentCredit={props.deploymentCredit}
                      billingUrl={view.workspace.billingUrl()}
                      privateBot={privateBot()}
                      allowPersonalProviders={props.allowPersonalProviders !== false}
                      defaultThinking={props.defaultThinking}
                      defaultThinkingPreference={props.defaultThinkingPreference}
                      busy={props.submitting || composer.uploading()}
                      onModel={value().onModel}
                      modelPicker={props.modelPicker}
                      onError={setModelError}
                      onOpenModelsSettings={view.actions.onOpenModelsSettings}
                      onOpenPersonalModelsSettings={view.actions.onOpenPersonalModelsSettings}
                      returnFocus={modelReturnFocus}
                    />
                  )}
                </Show>
                <Show when={micInline()}>
                  <ComposerTooltipButton
                    class="composer__mic"
                    icon="mic"
                    label={t("chatActions.dictation.start")}
                    tooltip={t("chatActions.dictation.startTitle")}
                    disabled={micDisabled()}
                    onPointerDown={onMicPointerDown}
                    onClick={onMicClick}
                  />
                </Show>
                <Show when={a5Composer()}>
                  <Show when={canStopNow()}>
                    <button
                      type="button"
                      class={`composer__stop${splitRow() ? " composer__stop--split" : ""}`}
                      aria-label={stopAria()}
                      aria-busy={stoppingNow() ? "true" : undefined}
                      disabled={stoppingNow() || props.submitting}
                      onPointerDown={(event) => {
                        if (event.isPrimary !== false) stopPressed = true;
                      }}
                      onKeyDown={(event) => {
                        if (event.key === "Enter" || event.key === " ") stopPressed = true;
                      }}
                      onClick={onStopClick}
                    >
                      <span class="composer__orbit" aria-hidden="true">
                        <Spinner class="composer__orbit-spinner" />
                        <Icon name="stop" size="md" class="composer__orbit-stop" />
                      </span>
                      <span class="composer__stop-label" aria-hidden="true">
                        {t("chat.working")}
                      </span>
                    </button>
                  </Show>
                  <Show when={showSendA5()}>
                    <Button
                      variant="primary"
                      type="submit"
                      class={`composer__send${sendWord() ? " composer__send--word" : ""}`}
                      ariaLabel={sendWord() ?? t("chat.send")}
                      disabled={!composer.canSubmit() || !canPost()}
                      icon={sendWord() ? undefined : "arrow-up"}
                      iconEnd={sendWord() ? "arrow-up" : undefined}
                    >
                      <Show when={sendWord()}>
                        {(word) => <span class="composer__send-word">{word()}</span>}
                      </Show>
                    </Button>
                  </Show>
                  <Show when={voiceInline()}>
                    <ComposerTooltipButton
                      class="composer__voice"
                      icon="voice"
                      label={t("chatActions.voiceDock.open")}
                      tooltip={t("chatActions.voiceDock.openTitle")}
                      onClick={openVoiceDock}
                    />
                  </Show>
                  <Show when={a5BusyAnnounce()}>
                    <span class="sr-only" role="status" aria-live="polite">
                      {t("chat.working")}
                    </span>
                  </Show>
                </Show>
                <Show when={!a5Composer()}>
                  <Show
                    when={voiceInline()}
                    fallback={
                      <Show
                        when={mergedStop()}
                        fallback={
                          <Show when={!phoneGroup() || composer.hasDraft() || sendWord() !== null}>
                            <Button
                              variant="primary"
                              type="submit"
                              class={`composer__send${sendWord() ? " composer__send--word" : ""}`}
                              ariaLabel={sendWord() ?? t("chat.send")}
                              disabled={!composer.canSubmit() || !canPost()}
                              icon={sendWord() ? undefined : "arrow-up"}
                              iconEnd={sendWord() ? "arrow-up" : undefined}
                            >
                              <Show when={sendWord()}>
                                {(word) => <span class="composer__send-word">{word()}</span>}
                              </Show>
                            </Button>
                          </Show>
                        }
                      >
                        <Button
                          variant="primary"
                          type={showStop() ? "button" : "submit"}
                          class={`composer__send composer__primary${showStop() ? " composer__stop" : ""}`}
                          title={showStop() ? t("chat.stop") : undefined}
                          ariaLabel={
                            showStop()
                              ? view.session.stopping()
                                ? t("chat.stopping")
                                : t("chat.stop.aria", { name: status.title() })
                              : t("chat.send")
                          }
                          ariaBusy={showStop() && view.session.stopping()}
                          disabled={
                            showStop()
                              ? view.session.stopping() || props.submitting
                              : !composer.canSubmit() || !canPost()
                          }
                          onKeyDown={(event) => {
                            if (event.key !== "Enter" && event.key !== " ") return;
                            if (event.repeat) event.preventDefault();
                            else rememberPress(false);
                          }}
                          onClick={onPrimaryClick}
                        >
                          <Icon name="stop" class="composer__stop-icon" />
                          <Icon name="arrow-up" class="composer__send-icon" />
                        </Button>
                      </Show>
                    }
                  >
                    <ComposerTooltipButton
                      class="composer__voice"
                      icon="voice"
                      label={t("chatActions.voiceDock.open")}
                      tooltip={t("chatActions.voiceDock.openTitle")}
                      onClick={openVoiceDock}
                    />
                  </Show>
                </Show>
              </div>
              <Show when={composer.uploading() ? composer.uploadProgress() : null}>
                {(progress) => (
                  <div class="composer__upload-row">
                    <p class="composer__upload-text" id={uploadLabelId} role="status">
                      {t("chat.attachments.uploadingShort", {
                        current: progress().index,
                        total: progress().total,
                        percent: progress().percent,
                      })}
                    </p>
                    <Button
                      variant="ghost"
                      size="sm"
                      class="composer__upload-cancel"
                      onClick={() => composer.cancelUpload()}
                    >
                      {t("chat.composer.cancelUpload")}
                    </Button>
                  </div>
                )}
              </Show>
            </Show>
          }
        >
          {(session) => (
            <Loading fallback={null}>
              <VoiceDock
                session={session}
                botName={view.team.bot()?.name ?? view.team.chat()?.bot_name ?? t("chat.title")}
                phase={voicePhase()}
                mode={voiceMode()}
                engine={voiceDockEngine()}
                screenControlled={voiceScreenControlled()}
                screenOpen={view.chrome.screenOpen() === true}
                onOpenScreen={view.chrome.onScreenToggle}
                muted={voiceMuted()}
                level={voiceLevel()}
                waiting={voiceWaiting()}
                error={voiceError()}
                transcript={voiceTranscript()}
                aecActive={voiceAecActive() ?? undefined}
                canAnswerAloud={props.canAnswerAloud ?? true}
                waitInView={props.waitInView}
                canJumpToWait={props.canJumpToWait}
                onJumpToWait={props.onJumpToWait}
                onOpenModelsSettings={openModelSettings()}
                onRetry={retryVoiceDock}
                onExit={exitVoiceDock}
              />
            </Loading>
          )}
        </Show>
      </div>
      <Show when={a5Composer()}>
        <MenuPanel
          anchor={toolsAnchor()}
          open={toolsOpen()}
          sheet={true}
          onClose={() => setToolsOpen(false)}
          align="start"
          label={t("chat.composer.tools")}
          class="composer-tools"
          header={
            <div class="action-menu__head">
              <span class="action-menu__name">{t("chat.composer.tools")}</span>
            </div>
          }
        >
          <MenuItem
            icon="plus"
            label={t("chat.attach")}
            data-composer-tool="attach"
            disabled={
              (!view.team.bot() && !view.team.group()) ||
              props.submitting ||
              composer.uploading() ||
              !canPost()
            }
            onSelect={composer.attach}
          />
          <Show when={voiceSupported() && !micInline()}>
            <MenuItem
              icon="mic"
              label={t("chatActions.dictation.start")}
              data-composer-tool="dictation"
              disabled={micDisabled()}
              onSelect={beginDictation}
            />
          </Show>
          <Show when={modelValue() && (canSwitchModel() || props.modelChoice?.needs())}>
            <MenuItem
              icon="cpu"
              label={t("chat.attachments.switchModel")}
              data-composer-tool="model"
              disabled={props.submitting || composer.uploading()}
              onSelect={() => {
                if (props.modelPicker?.open?.() !== true) props.modelChoice?.open?.();
              }}
            />
          </Show>
          <Show when={voiceEntryVisible() && !voiceInline()}>
            <MenuItem
              icon="voice"
              label={t("chat.composer.voice")}
              data-composer-tool="voice"
              onSelect={openVoiceDock}
            />
          </Show>
          <MenuItem
            icon="x"
            label={t("common.close")}
            data-composer-tool="close"
            onSelect={() => setToolsOpen(false)}
          />
        </MenuPanel>
      </Show>
      <Show when={view.team.group() && composer.mentionOpen()}>
        <div
          class="mention"
          id={composer.mentionId}
          role="listbox"
          aria-label={t("group.mention.title")}
        >
          <Show
            when={composer.mentionMatches().length > 0}
            fallback={<p class="mention__empty">{t("group.mention.empty")}</p>}
          >
            <For each={composer.mentionMatches()}>
              {(member, index) => (
                <button
                  id={`${composer.mentionId}-${index()}`}
                  class="mention__row"
                  type="button"
                  role="option"
                  tabindex={-1}
                  aria-selected={composer.mentionActive() === index() ? "true" : "false"}
                  onClick={() => composer.chooseMention(member)}
                >
                  <Show
                    when={member.kind === "bot" && identity.botOf(member.id)}
                    keyed
                    fallback={<Avatar name={member.name} small />}
                  >
                    {(bot) => <BotAvatar name={bot.name} picture={bot.picture} />}
                  </Show>
                  <span>{member.name}</span>
                </button>
              )}
            </For>
          </Show>
          <button
            id={`${composer.mentionId}-all`}
            class="mention__row mention__row--all"
            type="button"
            role="option"
            tabindex={-1}
            aria-selected={
              composer.mentionActive() >= composer.mentionMatches().length ? "true" : "false"
            }
            onClick={composer.chooseAllBots}
          >
            <Icon name="at" size="sm" />
            <span>{t("group.mention.all")}</span>
          </button>
        </div>
      </Show>
      <input
        ref={composer.setPicker}
        type="file"
        multiple
        hidden
        disabled={
          (!view.team.bot() && !view.team.group()) ||
          props.submitting ||
          composer.uploading() ||
          !canPost()
        }
        onChange={composer.pick}
      />
    </form>
  );
}
