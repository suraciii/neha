import { createEffect, createSignal, onCleanup, onSettled, Show } from "solid-js";
import { FileCard } from "@/entities/file";
import { spaceEndpoints } from "@/generated/endpoints";
import type { FileSummary } from "@/shared/api";
import { formatBytes } from "@/shared/api";
import {
  openSpaceFileInDesktop,
  saveSpaceFileAsInDesktop,
  spacePageBridge,
} from "@/shared/desktop";
import { t } from "@/shared/i18n";
import { type AudioPlaybackController, audioPlaybackToken } from "@/shared/lib/interaction";
import IconButton from "@/shared/ui/IconButton";
import SegmentedControl from "@/shared/ui/SegmentedControl";
import { claimAudioChannel } from "@/shared/voice";
import "./AudioPlayer.css";

const AUDIO_MEDIA_TYPES = new Set([
  "audio/mpeg",
  "audio/mp3",
  "audio/mp4",
  "audio/x-m4a",
  "audio/m4a",
  "audio/wav",
  "audio/ogg",
  "audio/webm",
  "audio/aac",
]);

/** Whether a File's media type is one this reader plays inline. */
export function isAudioMediaType(mediaType: string | null | undefined): boolean {
  const normalized = mediaType?.split(";")[0]?.trim().toLowerCase();
  return normalized !== undefined && AUDIO_MEDIA_TYPES.has(normalized);
}

type AudioSpeed = "1.0" | "1.25" | "1.5";

function isAbortError(error: unknown): boolean {
  return (
    typeof error === "object" && error !== null && "name" in error && error.name === "AbortError"
  );
}

function desktopFiles(): boolean {
  const bridge = spacePageBridge();
  return (
    typeof bridge?.openSpaceFile === "function" && typeof bridge?.saveSpaceFileAs === "function"
  );
}

function formatTime(seconds: number): string {
  if (!Number.isFinite(seconds) || seconds < 0) return "0:00";
  const whole = Math.floor(seconds);
  const hours = Math.floor(whole / 3600);
  const minutes = Math.floor((whole % 3600) / 60);
  const remaining = whole % 60;
  return hours > 0
    ? `${hours}:${String(minutes).padStart(2, "0")}:${String(remaining).padStart(2, "0")}`
    : `${minutes}:${String(remaining).padStart(2, "0")}`;
}

// A Message's audio File plays inline with the browser's own media element:
// seeking depends on the Space's HTTP Range support, and the download control
// keeps the original File. A File the browser cannot decode falls back to the
// File card rather than leaving a broken player behind.
export default function AudioPlayer(props: {
  id: string;
  file: FileSummary | null;
  // The single Chat's playback registry. A player outside that Chat (a Group,
  // a Thread, or a Task dialog) registers nothing.
  playback?: AudioPlaybackController;
  // The Conversation this player belongs to, so the header never pauses an
  // instance from another Chat.
  chatId?: string;
}) {
  let audio: HTMLAudioElement | undefined;
  const [root, setRoot] = createSignal<HTMLElement | undefined>();
  const [playing, setPlaying] = createSignal(false);
  const [current, setCurrent] = createSignal(0);
  const [duration, setDuration] = createSignal(0);
  const [speed, setSpeed] = createSignal<AudioSpeed>("1.0");
  const [failed, setFailed] = createSignal(false);
  const [notice, setNotice] = createSignal<string | null>(null);
  const [busy, setBusy] = createSignal(false);
  const name = () => props.file?.name ?? props.id;
  const src = () => `${spaceEndpoints.filesById(props.id)}?inline=1`;
  // The action whose answer may still write this player. Another File takes
  // over the lock and the note, and an older answer can touch neither.
  let actionGeneration = 0;
  // The inline player's claim on the page-wide audio channel; replacing or
  // releasing it is idempotent and only clears this player's own claim.
  let releaseChannel: (() => void) | null = null;

  function releaseAudioChannel(): void {
    releaseChannel?.();
    releaseChannel = null;
  }

  // Stable per mounted player: a newer player stops this one, while this
  // player re-claiming its own channel never pauses itself.
  function pauseForChannel(): void {
    audio?.pause();
  }

  function claimAudioChannelForPlayer(): void {
    releaseAudioChannel();
    releaseChannel = claimAudioChannel("file-player", pauseForChannel);
  }

  createEffect(
    () => props.id,
    () => {
      actionGeneration += 1;
      audio?.pause();
      releaseAudioChannel();
      setPlaying(false);
      setCurrent(0);
      setDuration(0);
      setFailed(false);
      setNotice(null);
      setBusy(false);
    },
  );

  onCleanup(() => {
    audio?.pause();
    releaseAudioChannel();
  });

  // The top bar pauses this player's own media element while it plays out of
  // the stream's view. The token belongs to this mounted player; the accessors
  // follow the File it currently holds.
  onSettled(() => {
    const playback = props.playback;
    if (!playback) return;
    return playback.register({
      token: audioPlaybackToken(),
      conversation: () => props.chatId ?? "",
      name: () => name(),
      playing: () => playing(),
      element: () => root(),
      pause: () => audio?.pause(),
    });
  });

  createEffect(
    () => speed(),
    (value) => {
      if (audio) audio.playbackRate = Number(value);
    },
  );

  function toggle() {
    if (!audio || failed()) return;
    if (audio.paused) {
      claimAudioChannelForPlayer();
      const id = props.id;
      void audio.play().catch((error: unknown) => {
        // A refused play never became an audio channel owner; release it so a
        // later reader or dictation does not pause an already-failed player.
        releaseAudioChannel();
        // Changing File or leaving the player can abort a pending play. That
        // is the expected cancellation, not an undecodable audio File.
        if (id === props.id && !isAbortError(error)) setFailed(true);
      });
    } else {
      audio.pause();
      releaseAudioChannel();
    }
  }

  function seek(event: Event) {
    const input = event.currentTarget as HTMLInputElement;
    const next = Number(input.value);
    if (!audio || !Number.isFinite(next)) return;
    audio.currentTime = next;
    setCurrent(next);
  }

  function chooseSpeed(value: AudioSpeed) {
    setSpeed(value);
  }

  async function openFile() {
    if (!desktopFiles() || busy()) return;
    const generation = ++actionGeneration;
    const id = props.id;
    const fileName = name();
    setBusy(true);
    setNotice(null);
    try {
      const answer = await openSpaceFileInDesktop(id, fileName);
      if (generation !== actionGeneration || id !== props.id) return;
      if (answer.ok === false) {
        setNotice(
          answer.error ? t("file.openFailed", { error: answer.error }) : t("file.unavailable"),
        );
      } else if (answer.revealed) {
        setNotice(t("file.revealed"));
      }
    } catch {
      if (generation === actionGeneration && id === props.id) setNotice(t("file.unavailable"));
    } finally {
      if (generation === actionGeneration) setBusy(false);
    }
  }

  async function saveFileAs() {
    if (!desktopFiles() || busy()) return;
    const generation = ++actionGeneration;
    const id = props.id;
    const fileName = name();
    setBusy(true);
    setNotice(null);
    try {
      const answer = await saveSpaceFileAsInDesktop(id, fileName);
      if (generation !== actionGeneration || id !== props.id) return;
      if (answer.ok === false && !answer.canceled) {
        setNotice(
          answer.error ? t("file.saveFailed", { error: answer.error }) : t("file.unavailable"),
        );
      }
    } catch {
      if (generation === actionGeneration && id === props.id) setNotice(t("file.unavailable"));
    } finally {
      if (generation === actionGeneration) setBusy(false);
    }
  }

  return (
    <Show when={!failed()} fallback={<FileCard id={props.id} file={props.file} />}>
      <div class="audio-player" ref={setRoot}>
        <IconButton
          class="audio-player__toggle"
          icon={playing() ? "pause" : "play"}
          label={
            playing()
              ? t("chat.audio.pause", { name: name() })
              : t("chat.audio.play", { name: name() })
          }
          onClick={toggle}
        />
        <div class="audio-player__track">
          <div class="audio-player__meta">
            <span class="audio-player__name">{name()}</span>
            <Show when={props.file}>
              {(file) => <span class="audio-player__size">{formatBytes(file().size)}</span>}
            </Show>
          </div>
          <input
            class="audio-player__seek"
            type="range"
            min="0"
            max={Math.max(0, duration())}
            step="0.1"
            value={current()}
            disabled={duration() <= 0}
            aria-label={t("chat.audio.seek", { name: name() })}
            aria-valuetext={`${formatTime(current())} / ${formatTime(duration())}`}
            onInput={seek}
          />
          <div class="audio-player__times" aria-hidden="true">
            <span>{formatTime(current())}</span>
            <span>{formatTime(duration())}</span>
          </div>
        </div>
        <SegmentedControl
          class="audio-player__speed"
          label={t("chat.audio.speed")}
          ariaLabel={t("chat.audio.speed")}
          items={[
            { value: "1.0" as AudioSpeed, label: "1.0x" },
            { value: "1.25" as AudioSpeed, label: "1.25x" },
            { value: "1.5" as AudioSpeed, label: "1.5x" },
          ]}
          value={speed()}
          onChange={chooseSpeed}
        />
        <div class="audio-player__actions">
          <Show when={notice()}>
            {(message) => (
              <p class="audio-player__revealed" role="status">
                {message()}
              </p>
            )}
          </Show>
          <Show
            when={desktopFiles()}
            fallback={
              <IconButton
                variant="quiet"
                size="sm"
                icon="download"
                href={spaceEndpoints.filesById(props.id)}
                download={name()}
                label={t("chat.file.download", { name: name() })}
                title={t("chat.file.downloadShort")}
              />
            }
          >
            <IconButton
              variant="quiet"
              size="sm"
              icon="external"
              label={t("file.openNamed", { name: name() })}
              title={t("file.open")}
              disabled={busy()}
              onClick={() => void openFile()}
            />
            <IconButton
              variant="quiet"
              size="sm"
              icon="download"
              label={t("file.saveAsNamed", { name: name() })}
              title={t("file.saveAs")}
              disabled={busy()}
              onClick={() => void saveFileAs()}
            />
          </Show>
        </div>
        {/* biome-ignore lint/a11y/useMediaCaption: the File is arbitrary recorded audio with no transcript; its name and download stay available. */}
        <audio
          ref={audio}
          class="audio-player__element"
          src={src()}
          preload="metadata"
          onLoadedMetadata={(event) => {
            const value = event.currentTarget.duration;
            setDuration(Number.isFinite(value) ? value : 0);
            if (audio) audio.playbackRate = Number(speed());
          }}
          onPlay={() => setPlaying(true)}
          onPause={() => {
            setPlaying(false);
            releaseAudioChannel();
          }}
          onEnded={() => {
            setPlaying(false);
            setCurrent(0);
            releaseAudioChannel();
          }}
          onTimeUpdate={(event) => {
            const value = event.currentTarget.currentTime;
            if (Number.isFinite(value)) setCurrent(value);
          }}
          onError={() => {
            setPlaying(false);
            setFailed(true);
            releaseAudioChannel();
          }}
        />
      </div>
    </Show>
  );
}
