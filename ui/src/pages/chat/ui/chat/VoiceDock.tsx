import { createEffect, createSignal, For, onCleanup, Show } from "solid-js";
import {
  DICTATION_WAVE_BAR_FACTORS,
  dictationBarHeight,
  type VoiceSession,
  type VoiceSessionFailure,
  type VoiceSessionFailureKind,
  type VoiceSessionLevel,
  type VoiceSessionMode,
  type VoiceSessionPhase,
  type VoiceSessionWait,
  type VoiceSessionWaitKind,
} from "@/shared/audio";
import { type MessageKey, t } from "@/shared/i18n";
import Button from "@/shared/ui/Button";
import Icon from "@/shared/ui/Icon";
import "./VoiceDock.css";

// The voice session surface the dock drives. A View passes its live session;
// tests pass a stand-in with the same five methods.
export type VoiceDockSession = Pick<
  VoiceSession,
  "pressStart" | "pressEnd" | "setMode" | "setMuted" | "hangUp"
>;

export interface VoiceDockProps {
  session: VoiceDockSession;
  phase: VoiceSessionPhase;
  mode: VoiceSessionMode;
  muted: boolean;
  level: VoiceSessionLevel;
  waiting: VoiceSessionWait | null;
  error: VoiceSessionFailure | null;
  // Opens Settings → Models so a reader missing a speech Model can add one.
  onOpenModelsSettings?: () => void;
  // Starts a fresh session after a connection or permission failure.
  onRetry?: () => void;
  // The dock asks the Composer to return to the ordinary pill.
  onExit: (reason: "keyboard" | "hangup") => void;
}

function stateLabelKey(phase: VoiceSessionPhase): MessageKey {
  switch (phase) {
    case "connecting":
      return "chatActions.voiceDock.connecting";
    case "thinking":
      return "chatActions.voiceDock.thinking";
    case "speaking":
      return "chatActions.voiceDock.speaking";
    case "working":
      return "chatActions.voiceDock.working";
    case "waiting":
      return "chatActions.voiceDock.waiting";
    case "failed":
    case "closed":
      return "chatActions.voiceDock.ended";
    default:
      return "chatActions.voiceDock.listening";
  }
}

const WAITING_HINT_KEYS: Record<Exclude<VoiceSessionWaitKind, "question">, MessageKey> = {
  approval: "chatActions.voiceDock.waitingApproval",
  credential: "chatActions.voiceDock.waitingCredential",
  takeover: "chatActions.voiceDock.waitingTakeover",
};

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

// The Inline Voice Dock: the Composer pill in place, speaking the live state of
// one voice conversation and holding its controls. Approvals, credentials, and
// screen control are briefed here but can only be answered on screen; only an
// ordinary Question accepts a spoken answer.
export default function VoiceDock(props: VoiceDockProps) {
  const [holding, setHolding] = createSignal(false);
  let dock: HTMLDivElement | undefined;
  let talkButton: HTMLButtonElement | undefined;

  const controlsDisabled = () => props.phase === "failed" || props.phase === "closed";
  const talkDisabled = () =>
    props.muted ||
    props.phase === "connecting" ||
    props.phase === "failed" ||
    props.phase === "closed" ||
    (props.waiting !== null && props.waiting.kind !== "question");
  const nextMode = (): VoiceSessionMode =>
    props.mode === "hands_free" ? "push_to_talk" : "hands_free";
  const modeActionKey = (): MessageKey =>
    props.mode === "hands_free"
      ? "chatActions.voiceDock.switchToPushToTalk"
      : "chatActions.voiceDock.switchToHandsFree";
  const modeCurrentKey = (): MessageKey =>
    props.mode === "hands_free"
      ? "chatActions.voiceDock.handsFree"
      : "chatActions.voiceDock.pushToTalk";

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
    if (props.mode === "push_to_talk" && talkButton && !talkButton.disabled) {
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
        if (document.activeElement === dock && talkButton && !talkButton.disabled) {
          talkButton.focus();
        }
      });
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
    <div class="voice-dock" data-phase={props.phase} ref={bindDock} tabindex="-1">
      <div class="voice-dock__row">
        <p class="voice-dock__state" role="status" aria-live="polite">
          {t(stateLabelKey(props.phase))}
        </p>
        <span class="voice-dock__level" aria-hidden="true">
          <For each={DICTATION_WAVE_BAR_FACTORS}>
            {(factor) => (
              <span
                class="voice-dock__bar"
                style={{ height: dictationBarHeight(props.level.rms, factor) }}
              />
            )}
          </For>
        </span>
        <div class="voice-dock__controls">
          <button
            class="voice-dock__control voice-dock__mode"
            type="button"
            aria-label={`${t(modeCurrentKey())} · ${t(modeActionKey())}`}
            title={t(modeActionKey())}
            data-mode={props.mode}
            disabled={controlsDisabled()}
            onClick={toggleMode}
          >
            <Icon name={props.mode === "hands_free" ? "mic" : "voice"} size="sm" />
            <span class="voice-dock__label">{t(modeCurrentKey())}</span>
          </button>
          <Show when={props.mode === "push_to_talk"}>
            <button
              ref={talkButton}
              class="voice-dock__control voice-dock__talk"
              type="button"
              aria-label={
                holding()
                  ? t("chatActions.voiceDock.releaseToSend")
                  : t("chatActions.voiceDock.holdToTalk")
              }
              title={
                holding()
                  ? t("chatActions.voiceDock.releaseToSend")
                  : t("chatActions.voiceDock.holdToTalk")
              }
              aria-pressed={holding() ? "true" : "false"}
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
            </button>
          </Show>
          <button
            class="voice-dock__control voice-dock__mute"
            type="button"
            aria-label={t(
              props.muted ? "chatActions.voiceDock.unmute" : "chatActions.voiceDock.mute",
            )}
            title={t(props.muted ? "chatActions.voiceDock.unmute" : "chatActions.voiceDock.mute")}
            aria-pressed={props.muted ? "true" : "false"}
            disabled={controlsDisabled()}
            onClick={() => props.session.setMuted(!props.muted)}
          >
            <Icon name={props.muted ? "volume-off" : "volume"} size="sm" />
          </button>
          <button
            class="voice-dock__control voice-dock__keyboard"
            type="button"
            aria-label={t("chatActions.voiceDock.switchToKeyboard")}
            title={t("chatActions.voiceDock.switchToKeyboard")}
            onClick={() => leave("keyboard")}
          >
            <Icon name="keyboard" size="sm" />
          </button>
          <button
            class="voice-dock__control voice-dock__hangup"
            type="button"
            aria-label={t("chatActions.voiceDock.hangup")}
            title={t("chatActions.voiceDock.hangup")}
            onClick={() => leave("hangup")}
          >
            <Icon name="phone-off" size="sm" />
          </button>
        </div>
      </div>
      <Show when={props.waiting}>
        {(waiting) => (
          <div class="voice-dock__note voice-dock__waiting" role="status">
            <Show when={waiting().summary !== ""}>
              <p class="voice-dock__note-text">{waiting().summary}</p>
            </Show>
            <p class="voice-dock__note-hint">
              {waiting().kind === "question"
                ? `${t("chatActions.voiceDock.answerQuestion")} ${t(
                    "chatActions.voiceDock.tapToAnswer",
                  )}`
                : t(WAITING_HINT_KEYS[waiting().kind as Exclude<VoiceSessionWaitKind, "question">])}
            </p>
          </div>
        )}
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
