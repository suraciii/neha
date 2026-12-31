import type { JSX } from "@solidjs/web";
import {
  createEffect,
  createMemo,
  createSignal,
  createUniqueId,
  For,
  onCleanup,
  Show,
} from "solid-js";
import {
  DICTATION_WAVE_BAR_FACTORS,
  dictationBarScale,
  setVoiceMicDeviceId,
  type VoiceSessionMode,
  voiceMicDeviceId,
} from "@/shared/dictation";
import { type MessageKey, t } from "@/shared/i18n";
import Button from "@/shared/ui/Button";
import Icon from "@/shared/ui/Icon";
import { MenuItem, MenuPanel } from "@/shared/ui/Menu";
import Spinner from "@/shared/ui/Spinner";
import { TooltipPopover, useTooltip } from "@/shared/ui/Tooltip";
import {
  listMicrophones,
  type MicrophoneDevice,
  type VoiceSession,
  type VoiceSessionEngine,
  type VoiceSessionFailure,
  type VoiceSessionFailureKind,
  type VoiceSessionLevel,
  type VoiceSessionPhase,
  type VoiceSessionWait,
  type VoiceSessionWaitKind,
  watchMicrophones,
} from "@/shared/voice";
import "./VoiceDock.css";

// The voice session surface the dock drives. A View passes its live session;
// tests pass a stand-in with the same methods.
export type VoiceDockSession = Pick<
  VoiceSession,
  | "pressStart"
  | "pressEnd"
  | "setMode"
  | "setMuted"
  | "setInputDevice"
  | "hangUp"
  | "stopWork"
  | "releaseScreenControl"
>;

export interface VoiceDockProps {
  session: VoiceDockSession;
  // The Bot the conversation is with, named by the live state labels.
  botName: string;
  phase: VoiceSessionPhase;
  mode: VoiceSessionMode;
  // The engine the Space negotiated; omitted or cascade hides the native tag.
  engine?: VoiceSessionEngine;
  // Whether the User holds the Bot's Screen through this live call.
  screenControlled?: boolean;
  // Whether the Bot's Screen is already open beside the Chat.
  screenOpen?: boolean;
  // Opens the Bot's Screen when the controlled prompt offers "Open screen".
  onOpenScreen?: () => void;
  muted: boolean;
  level: VoiceSessionLevel;
  waiting: VoiceSessionWait | null;
  error: VoiceSessionFailure | null;
  // The unfinished utterance heard so far, shown as a quiet preview line when
  // the Space reports a partial transcript. Cleared by the Composer on a
  // final transcript, a close, or a reset.
  transcript?: string | null;
  // Whether this browser's echo reference is active; false means hands-free
  // speech may hear the Bot, so the Dock suggests headphones or hold-to-talk.
  aecActive?: boolean;
  // Whether a waiting Question is the only pending wait, so a spoken answer
  // can be accepted; otherwise the Card is the only answer.
  canAnswerAloud?: boolean;
  // Whether the pending Card for this wait kind is currently in view.
  waitInView?: (kind: VoiceSessionWaitKind) => boolean;
  // Whether a Card for this wait kind exists to jump to.
  canJumpToWait?: (kind?: VoiceSessionWaitKind) => boolean;
  // Moves focus to the waiting Card through the Chat's own scoped locate.
  onJumpToWait?: (kind?: VoiceSessionWaitKind) => void;
  // Opens Settings → Models so a reader missing a speech Model can add one.
  onOpenModelsSettings?: () => void;
  // Starts a fresh session after a connection or permission failure.
  onRetry?: () => void;
  // The dock asks the Composer to return to the ordinary pill.
  onExit: (reason: "keyboard" | "hangup") => void;
}

const WAITING_HINT_KEYS: Record<Exclude<VoiceSessionWaitKind, "question">, MessageKey> = {
  approval: "chatActions.voiceDock.waitingApproval",
  credential: "chatActions.voiceDock.waitingCredential",
  control_request: "chatActions.voiceDock.waitingControlRequest",
};

function waitingHint(wait: VoiceSessionWait): string {
  if (wait.kind === "question") return t("chatActions.voiceDock.answerAloudHint");
  return t(WAITING_HINT_KEYS[wait.kind]);
}

function failureMessageKey(kind: VoiceSessionFailureKind): MessageKey {
  switch (kind) {
    case "no-model":
      return "chatActions.voiceDock.noModel";
    case "no-tts":
      return "chatActions.voiceDock.noTts";
    case "no-speech":
      return "chatActions.voiceDock.noSpeech";
    case "permission":
      return "chatActions.voiceDock.permissionDenied";
    case "unsupported":
      return "chatActions.voiceDock.unsupported";
    case "rate-limited":
      return "chatActions.voiceDock.rateLimited";
    case "quota":
      return "chatActions.voiceDock.quota";
    case "realtime-failed":
      return "chatActions.voiceDock.realtimeFailed";
    case "realtime-unavailable":
      return "chatActions.voiceDock.realtimeUnavailable";
    case "voice-delegation-blocked":
      return "chatActions.voiceDock.voiceDelegationBlocked";
    case "screen-controlled":
      return "chatActions.voiceDock.screenControlledError";
    default:
      return "chatActions.voiceDock.sessionFailed";
  }
}

// Model and browser refusals end the session on their own; a transient service
// error is a quiet status line the conversation continues past.
function failureIsFinal(phase: VoiceSessionPhase, kind: VoiceSessionFailureKind): boolean {
  if (phase === "failed") return true;
  return (
    kind === "no-model" ||
    kind === "no-tts" ||
    kind === "permission" ||
    kind === "unsupported" ||
    kind === "network" ||
    kind === "timeout" ||
    kind === "recording"
  );
}

function failureNeedsModels(kind: VoiceSessionFailureKind): boolean {
  return kind === "no-model" || kind === "no-tts";
}

function failureCanRetry(kind: VoiceSessionFailureKind): boolean {
  return kind === "permission" || kind === "recording" || kind === "network" || kind === "timeout";
}

// A live switch reports the device it actually opened (a stale saved device
// may fall back to the system default). Stand-in sessions in tests may still
// resolve bare success/failure booleans, so accept both shapes.
function microphoneSwitchResult(
  result: unknown,
  requested: string | null,
  fallback: string | null,
): { ok: boolean; deviceId: string | null } {
  if (result === undefined) return { ok: true, deviceId: requested };
  if (typeof result === "boolean") return { ok: result, deviceId: result ? requested : fallback };
  if (typeof result !== "object" || result === null) {
    return { ok: false, deviceId: fallback };
  }
  const value = result as { ok?: unknown; deviceId?: unknown };
  if (value.ok !== true) {
    return {
      ok: false,
      deviceId:
        typeof value.deviceId === "string"
          ? value.deviceId
          : value.deviceId === null
            ? null
            : fallback,
    };
  }
  return { ok: true, deviceId: typeof value.deviceId === "string" ? value.deviceId : null };
}

// The Inline Voice Dock: the Composer pill in place, naming the live state of
// one voice conversation beside its controls. Approvals, credentials, and
// screen control stay on their original Cards; only an ordinary Question
// accepts a spoken answer. The Dock only moves focus to the Card that waits.
function VoiceDockButton(props: {
  buttonRef?: (element: HTMLButtonElement) => void;
  class: string;
  ariaLabel: string;
  tooltip: string;
  ariaPressed?: boolean;
  ariaHasPopup?: JSX.AriaAttributes["aria-haspopup"];
  ariaExpanded?: boolean;
  ariaControls?: string;
  "data-mode"?: VoiceSessionMode;
  disabled?: boolean;
  onPointerDown?: (event: PointerEvent & { currentTarget: HTMLButtonElement }) => void;
  onPointerUp?: (event: PointerEvent & { currentTarget: HTMLButtonElement }) => void;
  onPointerCancel?: (event: PointerEvent & { currentTarget: HTMLButtonElement }) => void;
  onLostPointerCapture?: () => void;
  onKeyDown?: (event: KeyboardEvent & { currentTarget: HTMLButtonElement }) => void;
  onKeyUp?: (event: KeyboardEvent & { currentTarget: HTMLButtonElement }) => void;
  onBlur?: () => void;
  onClick?: () => void;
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
        ref={(element) => {
          setAnchor(element);
          props.buttonRef?.(element);
        }}
        class={props.class}
        type="button"
        aria-label={props.ariaLabel}
        aria-pressed={
          props.ariaPressed === undefined ? undefined : props.ariaPressed ? "true" : "false"
        }
        aria-haspopup={props.ariaHasPopup}
        aria-expanded={
          props.ariaExpanded === undefined ? undefined : props.ariaExpanded ? "true" : "false"
        }
        aria-controls={props.ariaControls}
        data-mode={props["data-mode"]}
        disabled={props.disabled}
        onMouseEnter={tip.onMouseEnter}
        onMouseLeave={tip.onMouseLeave}
        onPointerDown={(event) => {
          tip.onPointerDown();
          props.onPointerDown?.(event);
        }}
        onPointerUp={props.onPointerUp}
        onPointerCancel={props.onPointerCancel}
        onLostPointerCapture={props.onLostPointerCapture}
        onKeyDown={props.onKeyDown}
        onKeyUp={props.onKeyUp}
        onFocus={tip.onFocusIn}
        onBlur={() => {
          tip.onFocusOut();
          props.onBlur?.();
        }}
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

export default function VoiceDock(props: VoiceDockProps) {
  const [holding, setHolding] = createSignal(false);
  let dock: HTMLDivElement | undefined;
  let talkButton: HTMLButtonElement | undefined;
  let micTrigger: HTMLButtonElement | undefined;
  const micMenuId = createUniqueId();
  const [microphones, setMicrophones] = createSignal<MicrophoneDevice[]>([]);
  const [micMenuOpen, setMicMenuOpen] = createSignal(false);
  const [selectedMic, setSelectedMic] = createSignal<string | null>(voiceMicDeviceId());
  const stopMicrophoneWatch = watchMicrophones(setMicrophones);
  onCleanup(stopMicrophoneWatch);
  let microphoneSwitch = 0;

  const ended = () => props.phase === "failed" || props.phase === "closed";
  const connecting = () => props.phase === "connecting";
  const liveVoice = () => props.engine === "native" && !ended();
  const screenControl = () => props.screenControlled === true && !ended();
  const showOpenScreen = () =>
    screenControl() && props.screenOpen !== true && props.onOpenScreen !== undefined;
  const pausedWait = () => props.waiting !== null && props.waiting.kind !== "question";
  const questionWait = () => props.waiting?.kind === "question";
  const controlsDisabled = () => ended();
  const stopWorkVisible = () =>
    !ended() && (props.phase === "thinking" || props.phase === "working");
  const answerAloud = () => questionWait() && props.canAnswerAloud !== false;
  const talkDisabled = () =>
    props.muted ||
    props.phase === "connecting" ||
    ended() ||
    (props.waiting !== null && (props.waiting.kind !== "question" || !answerAloud()));
  const nextMode = (): VoiceSessionMode =>
    props.mode === "hands_free" ? "push_to_talk" : "hands_free";
  const modeActionKey = (): MessageKey =>
    props.mode === "hands_free"
      ? "chatActions.voiceDock.switchToPushToTalk"
      : "chatActions.voiceDock.switchToHandsFree";
  // Active states wear the monochrome wave; a paused or muted conversation
  // wears the microphone-off glyph so it never reads as listening.
  const showWave = () =>
    !connecting() && !ended() && !pausedWait() && (props.phase === "speaking" || !props.muted);
  const showMicOff = () =>
    !connecting() && !ended() && (pausedWait() || (props.muted && props.phase !== "speaking"));
  // Only a non-blank unfinished transcript takes the reserved preview line;
  // the slot itself is always there so appearing and clearing never shifts
  // the Dock or the Message stream below it.
  const previewText = () => {
    const text = props.transcript ?? "";
    return text.trim() === "" ? null : text;
  };
  const showMicMenu = () => !ended() && !connecting() && microphones().length > 1;
  const selectableMics = () => (showMicMenu() ? microphones() : []);
  const activeMic = () => {
    const selected = selectedMic();
    return selected !== null && microphones().some((device) => device.deviceId === selected)
      ? selected
      : null;
  };

  // Permission can be granted by the conversation's own microphone open, so
  // re-read the inputs once the session is past connecting. Memoizing the
  // boolean keeps later turn phase transitions from re-enumerating devices.
  const canReadMicrophones = createMemo(() => {
    const phase = props.phase;
    return phase !== "connecting" && phase !== "failed" && phase !== "closed";
  });
  createEffect(canReadMicrophones, (active) => {
    if (!active) return;
    let cancelled = false;
    void listMicrophones()
      .then((devices) => {
        if (!cancelled) setMicrophones(devices);
      })
      .catch(() => undefined);
    return () => {
      cancelled = true;
    };
  });

  createEffect(
    () => showMicMenu(),
    (visible) => {
      if (!visible) setMicMenuOpen(false);
    },
  );

  async function chooseMicrophone(deviceId: string | null) {
    const previous = selectedMic();
    const request = ++microphoneSwitch;
    let result: unknown;
    try {
      result = await props.session.setInputDevice(deviceId);
    } catch {
      result = null;
    }
    if (request !== microphoneSwitch) return;
    const applied = microphoneSwitchResult(result, deviceId, previous);
    if (!applied.ok) {
      // The old capture is still live: put the checked mark and saved choice
      // back on the device the session is actually using.
      setVoiceMicDeviceId(applied.deviceId);
      setSelectedMic(applied.deviceId);
      return;
    }
    setVoiceMicDeviceId(applied.deviceId);
    setSelectedMic(applied.deviceId);
  }

  function stateText(): string {
    if (ended()) return t("chatActions.voiceDock.ended");
    if (connecting()) return t("chatActions.voiceDock.connecting");
    if (pausedWait()) return t("chatActions.voiceDock.inputPaused");
    if (questionWait()) return t("chatActions.voiceDock.yourTurn");
    if (props.phase === "waiting") return t("chatActions.voiceDock.waiting");
    if (props.phase === "speaking") {
      return t("chatActions.voiceDock.speaking", { name: props.botName });
    }
    if (props.muted) return t("chatActions.voiceDock.muted");
    if (props.phase === "thinking") {
      return t("chatActions.voiceDock.thinking", { name: props.botName });
    }
    if (props.phase === "working") {
      return t("chatActions.voiceDock.working", { name: props.botName });
    }
    if (props.mode === "push_to_talk") {
      return holding()
        ? t("chatActions.voiceDock.listening", { name: props.botName })
        : t("chatActions.voiceDock.holdReady");
    }
    return t("chatActions.voiceDock.listening", { name: props.botName });
  }

  function hintText(): string | null {
    if (ended() || connecting()) return null;
    if (pausedWait() && props.waiting !== null) return waitingHint(props.waiting);
    if (questionWait()) {
      if (!answerAloud()) return t("chatActions.voiceDock.answerSoleHint");
      return props.muted
        ? t("chatActions.voiceDock.mutedAnswerHint")
        : t("chatActions.voiceDock.answerAloudHint");
    }
    if (props.phase === "waiting") return null;
    if (props.phase === "speaking") {
      return props.muted
        ? t("chatActions.voiceDock.mutedHint")
        : t("chatActions.voiceDock.interruptHint");
    }
    if (props.muted) return t("chatActions.voiceDock.mutedHint");
    if (props.phase === "thinking" || props.phase === "working") {
      return t("chatActions.voiceDock.interruptHint");
    }
    if (props.mode === "push_to_talk") {
      return holding()
        ? t("chatActions.voiceDock.releaseToSend")
        : t("chatActions.voiceDock.holdHint");
    }
    // No higher-priority state is speaking: a hands-free conversation without
    // an echo reference says so here, where the listening hint would sit.
    if (props.aecActive === false) return t("chatActions.voiceDock.aecUnavailable");
    return t("chatActions.voiceDock.listeningHint");
  }

  // The Card to reveal is the one of this wait kind, and the jump appears only
  // while that Card's actions are out of the stream view.
  function jumpKind(): VoiceSessionWaitKind | null {
    const wait = props.waiting;
    if (wait === null || props.onJumpToWait === undefined) return null;
    if (props.canJumpToWait !== undefined && !props.canJumpToWait(wait.kind)) return null;
    if (props.waitInView?.(wait.kind) === true) return null;
    return wait.kind;
  }

  function jumpToCard() {
    const kind = jumpKind();
    if (kind !== null) props.onJumpToWait?.(kind);
  }

  function toggleMode() {
    if (controlsDisabled()) return;
    props.session.setMode(nextMode());
  }

  function startHold() {
    if (holding() || talkDisabled()) return;
    setHolding(true);
    props.session.pressStart();
  }

  function endHold() {
    if (!holding()) return;
    setHolding(false);
    props.session.pressEnd();
  }

  function leave(reason: "keyboard" | "hangup") {
    endHold();
    props.session.hangUp();
    props.onExit(reason);
  }

  // Moving focus into the Dock keeps keyboard and screen-reader users on the
  // controls after the voice entry unmounts. The hold-to-talk control is the
  // primary action when it is available; otherwise the Dock itself takes focus
  // so opening it never starts a hold.
  function focusPrimary() {
    if (
      props.mode === "push_to_talk" &&
      talkButton &&
      talkButton.isConnected &&
      !talkButton.disabled
    ) {
      talkButton.focus();
      return;
    }
    dock?.focus();
  }

  let focusQueued = false;
  function bindDock(element: HTMLDivElement) {
    dock = element;
    element.addEventListener("keydown", onDockKeyDown);
    if (focusQueued) return;
    focusQueued = true;
    queueMicrotask(() => {
      if (dock?.isConnected) focusPrimary();
    });
  }

  createEffect(
    () => props.mode === "push_to_talk" && !talkDisabled(),
    (talkReady) => {
      if (!talkReady || document.activeElement !== dock) return;
      queueMicrotask(() => {
        if (
          document.activeElement === dock &&
          talkButton &&
          talkButton.isConnected &&
          !talkButton.disabled
        ) {
          talkButton.focus();
        }
      });
    },
  );

  // A wait may retire the focused controls, and a scroll or remote decision
  // may retire View card. Don't steal focus from a successful Card jump.
  let lastFocused: Element | undefined;
  createEffect(
    () => ({ paused: pausedWait() || ended(), jump: jumpKind() }),
    () => {
      queueMicrotask(() => {
        if (!lastFocused || lastFocused.isConnected || !dock?.isConnected) return;
        if (document.activeElement === document.body) dock.focus({ preventScroll: true });
        lastFocused = undefined;
      });
    },
  );

  // Muting, changing mode or losing the ability to answer a Question can
  // disable the button before the browser sends its normal release event.
  createEffect(
    () => holding() && (talkDisabled() || props.mode !== "push_to_talk"),
    (release) => {
      if (!release) return;
      setHolding(false);
      props.session.pressEnd();
    },
  );

  function onDockKeyDown(event: KeyboardEvent) {
    if (event.key !== "Escape" || event.defaultPrevented) return;
    event.preventDefault();
    event.stopPropagation();
    leave("hangup");
  }

  function onTalkPointerDown(event: PointerEvent) {
    if (typeof event.button === "number" && event.button !== 0) return;
    if (talkDisabled()) return;
    event.preventDefault();
    startHold();
    const target = event.currentTarget as HTMLButtonElement | null;
    try {
      target?.setPointerCapture?.(event.pointerId);
    } catch {
      // Camera-less test environments have no pointer capture to set.
    }
  }

  function onTalkPointerUp(event: PointerEvent) {
    event.preventDefault();
    endHold();
  }

  function onTalkKeyDown(event: KeyboardEvent) {
    if (event.key !== " " && event.key !== "Enter") return;
    if (event.repeat) return;
    event.preventDefault();
    startHold();
  }

  function onTalkKeyUp(event: KeyboardEvent) {
    if (event.key !== " " && event.key !== "Enter") return;
    event.preventDefault();
    endHold();
  }

  // Leaving the dock for any reason releases the microphone. This runs after
  // an explicit hangUp too; the session ignores the repeat call.
  onCleanup(() => {
    dock?.removeEventListener("keydown", onDockKeyDown);
    if (holding()) {
      setHolding(false);
      props.session.pressEnd();
    }
    props.session.hangUp();
  });

  return (
    <div
      class="voice-dock"
      data-phase={props.phase}
      data-wait={pausedWait() ? "paused" : questionWait() ? "question" : undefined}
      ref={bindDock}
      tabindex="-1"
      onFocusIn={(event) => {
        lastFocused = event.target;
      }}
    >
      <div class="voice-dock__preview-slot" data-voice-preview-slot>
        <Show when={previewText()}>
          {(text) => (
            <p class="voice-dock__preview" aria-live="off">
              {text()}
            </p>
          )}
        </Show>
      </div>
      <div class="voice-dock__row">
        <span class="voice-dock__indicator" aria-hidden="true">
          <Show when={connecting()}>
            <Spinner size="sm" class="voice-dock__spin" />
          </Show>
          <Show when={ended()}>
            <Icon name="alert" size="sm" />
          </Show>
          <Show when={showWave()}>
            <span class="voice-dock__wave">
              <For each={DICTATION_WAVE_BAR_FACTORS}>
                {(factor) => (
                  <span
                    class="voice-dock__bar"
                    style={{ transform: `scaleY(${dictationBarScale(props.level.rms, factor)})` }}
                  />
                )}
              </For>
            </span>
          </Show>
          <Show when={showMicOff()}>
            <Icon name="mic-off" size="sm" />
          </Show>
        </span>
        <div class="voice-dock__caption">
          <Show when={liveVoice()}>
            <span class="voice-dock__engine">{t("chatActions.voiceDock.liveVoice")}</span>
          </Show>
          <div class="voice-dock__status" role="status" aria-live="polite">
            <p class="voice-dock__state">{stateText()}</p>
            <Show when={hintText()}>{(hint) => <p class="voice-dock__hint">{hint()}</p>}</Show>
          </div>
          <Show when={jumpKind() !== null}>
            <Button variant="link" size="sm" class="voice-dock__jump" onClick={jumpToCard}>
              {t("chatActions.voiceDock.goToCard")}
            </Button>
          </Show>
        </div>
        <div class="voice-dock__controls">
          <Show when={!ended() && !pausedWait()}>
            <VoiceDockButton
              class="voice-dock__control voice-dock__mode"
              ariaLabel={
                props.mode === "hands_free"
                  ? `${t("chatActions.voiceDock.handsFree")} · ${t(
                      "chatActions.voiceDock.switchToPushToTalk",
                    )}`
                  : t("chatActions.voiceDock.switchToHandsFree")
              }
              tooltip={t(modeActionKey())}
              ariaPressed={props.mode === "hands_free"}
              data-mode={props.mode}
              disabled={controlsDisabled()}
              onClick={toggleMode}
            >
              <Icon name={props.mode === "hands_free" ? "voice" : "mic"} size="sm" />
              <span class="voice-dock__label">{t("chatActions.voiceDock.handsFree")}</span>
            </VoiceDockButton>
            <Show when={props.mode === "push_to_talk"}>
              <VoiceDockButton
                buttonRef={(element) => {
                  talkButton = element;
                }}
                class="voice-dock__control voice-dock__talk"
                ariaLabel={
                  holding()
                    ? t("chatActions.voiceDock.releaseToSend")
                    : t("chatActions.voiceDock.holdToTalk")
                }
                tooltip={
                  holding()
                    ? t("chatActions.voiceDock.releaseToSend")
                    : t("chatActions.voiceDock.holdToTalk")
                }
                ariaPressed={holding()}
                disabled={talkDisabled()}
                onPointerDown={onTalkPointerDown}
                onPointerUp={onTalkPointerUp}
                onPointerCancel={onTalkPointerUp}
                onLostPointerCapture={endHold}
                onKeyDown={onTalkKeyDown}
                onKeyUp={onTalkKeyUp}
                onBlur={endHold}
              >
                <Icon name="mic" size="sm" />
                <span class="voice-dock__label">
                  {holding()
                    ? t("chatActions.voiceDock.releaseToSend")
                    : t("chatActions.voiceDock.holdToTalk")}
                </span>
              </VoiceDockButton>
            </Show>
            <VoiceDockButton
              class="voice-dock__control voice-dock__mute"
              ariaLabel={t(
                props.muted ? "chatActions.voiceDock.unmute" : "chatActions.voiceDock.mute",
              )}
              tooltip={t(
                props.muted ? "chatActions.voiceDock.unmute" : "chatActions.voiceDock.mute",
              )}
              ariaPressed={props.muted}
              disabled={controlsDisabled()}
              onClick={() => props.session.setMuted(!props.muted)}
            >
              <Icon name={props.muted ? "mic-off" : "mic"} size="sm" />
            </VoiceDockButton>
          </Show>
          <Show when={showMicMenu()}>
            <VoiceDockButton
              buttonRef={(element) => {
                micTrigger = element;
              }}
              class="voice-dock__control voice-dock__mic"
              ariaLabel={t("chatActions.voiceDock.microphone")}
              tooltip={t("chatActions.voiceDock.microphone")}
              ariaHasPopup="menu"
              ariaExpanded={micMenuOpen()}
              ariaControls={micMenuOpen() ? micMenuId : undefined}
              onClick={() => setMicMenuOpen((open) => !open)}
            >
              <Icon name="mic" size="sm" />
            </VoiceDockButton>
            <MenuPanel
              anchor={micTrigger}
              open={micMenuOpen()}
              label={t("chatActions.voiceDock.microphone")}
              onClose={() => setMicMenuOpen(false)}
              align="end"
              minWidth={200}
              maxWidth={280}
              panelRef={(element) => {
                element.id = micMenuId;
              }}
            >
              <MenuItem
                label={t("chatActions.voiceDock.defaultMicrophone")}
                checked={activeMic() === null}
                onSelect={() => void chooseMicrophone(null)}
              />
              <For each={selectableMics()}>
                {(device) => (
                  <MenuItem
                    label={device.label}
                    checked={activeMic() === device.deviceId}
                    onSelect={() => void chooseMicrophone(device.deviceId)}
                  />
                )}
              </For>
            </MenuPanel>
          </Show>
          <Show when={stopWorkVisible()}>
            <Button
              variant="quiet"
              size="sm"
              class="voice-dock__stop"
              onClick={() => props.session.stopWork()}
            >
              {t("chatActions.voiceDock.stop")}
            </Button>
          </Show>
          <VoiceDockButton
            class="voice-dock__control voice-dock__keyboard"
            ariaLabel={t("chatActions.voiceDock.switchToKeyboard")}
            tooltip={t("chatActions.voiceDock.switchToKeyboard")}
            onClick={() => leave("keyboard")}
          >
            <Icon name="keyboard" size="sm" />
          </VoiceDockButton>
          <VoiceDockButton
            class="voice-dock__control voice-dock__hangup"
            ariaLabel={t("chatActions.voiceDock.hangup")}
            tooltip={t("chatActions.voiceDock.hangup")}
            onClick={() => leave("hangup")}
          >
            <Icon name="phone-off" size="sm" />
          </VoiceDockButton>
        </div>
      </div>
      <Show when={screenControl()}>
        <div class="voice-dock__note voice-dock__screen">
          <p class="voice-dock__note-text" aria-live="polite">
            {t("chatActions.voiceDock.screenControlled")}
          </p>
          <Button
            variant="quiet"
            size="sm"
            class="voice-dock__screen-done"
            ariaLabel={t("screen.done")}
            onClick={() => props.session.releaseScreenControl?.()}
          >
            {t("screen.done")}
          </Button>
          <Show when={showOpenScreen()}>
            <Button
              variant="link"
              size="sm"
              class="voice-dock__link"
              ariaLabel={t("chatActions.voiceDock.openScreen")}
              onClick={() => props.onOpenScreen?.()}
            >
              {t("chatActions.voiceDock.openScreen")}
            </Button>
          </Show>
        </div>
      </Show>
      <Show when={props.error}>
        {(failure) => (
          <div
            class="voice-dock__note voice-dock__failure"
            role={failureIsFinal(props.phase, failure().kind) ? "alert" : "status"}
          >
            <p class="voice-dock__note-text voice-dock__failure-text">
              <Icon name="alert" size="sm" />
              <span>{t(failureMessageKey(failure().kind))}</span>
            </p>
            <Show when={failureNeedsModels(failure().kind) && props.onOpenModelsSettings}>
              <Button
                variant="link"
                size="sm"
                class="voice-dock__link"
                onClick={() => props.onOpenModelsSettings?.()}
              >
                {t("chatActions.voiceDock.openModels")}
              </Button>
            </Show>
            <Show when={failureCanRetry(failure().kind) && props.onRetry}>
              <Button
                variant="ghost"
                size="sm"
                class="voice-dock__retry"
                onClick={() => props.onRetry?.()}
              >
                {t("chatActions.voiceDock.retry")}
              </Button>
            </Show>
          </div>
        )}
      </Show>
    </div>
  );
}
