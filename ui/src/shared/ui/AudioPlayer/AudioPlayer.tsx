import { createEffect, createSignal, Show } from "solid-js";
import type { FileSummary } from "@/shared/api";
import { formatBytes } from "@/shared/api";
import {
  openSpaceFileInDesktop,
  saveSpaceFileAsInDesktop,
  spacePageBridge,
} from "@/shared/desktop";
import { t } from "@/shared/i18n";
import Button from "@/shared/ui/Button";
import FileCard from "@/shared/ui/FileCard";
import Icon from "@/shared/ui/Icon";
import IconButton from "@/shared/ui/IconButton";
import SegmentedControl from "@/shared/ui/SegmentedControl";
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
export default function AudioPlayer(props: { id: string; file: FileSummary | null }) {
  let audio: HTMLAudioElement | undefined;
  const [playing, setPlaying] = createSignal(false);
  const [current, setCurrent] = createSignal(0);
  const [duration, setDuration] = createSignal(0);
  const [speed, setSpeed] = createSignal<AudioSpeed>("1.0");
  const [failed, setFailed] = createSignal(false);
  const [revealed, setRevealed] = createSignal(false);
  const name = () => props.file?.name ?? props.id;
  const src = () => `/api/files/${encodeURIComponent(props.id)}?inline=1`;

  createEffect(
    () => props.id,
    () => {
      setPlaying(false);
      setCurrent(0);
      setDuration(0);
      setFailed(false);
      setRevealed(false);
    },
  );

  createEffect(
    () => speed(),
    (value) => {
      if (audio) audio.playbackRate = Number(value);
    },
  );

  function toggle() {
    if (!audio || failed()) return;
    if (audio.paused) {
      void audio.play().catch(() => setFailed(true));
    } else {
      audio.pause();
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
    if (!desktopFiles()) return;
    setRevealed(false);
    const answer = await openSpaceFileInDesktop(props.id, name());
    if (answer.revealed) setRevealed(true);
  }

  async function saveFileAs() {
    if (!desktopFiles()) return;
    setRevealed(false);
    await saveSpaceFileAsInDesktop(props.id, name());
  }

  return (
    <Show when={!failed()} fallback={<FileCard id={props.id} file={props.file} />}>
      <div class="audio-player">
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
            max={duration() > 0 ? duration() : 0}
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
          <Show when={revealed()}>
            <p class="audio-player__revealed" role="status">
              {t("file.revealed")}
            </p>
          </Show>
          <Show
            when={desktopFiles()}
            fallback={
              <Button
                variant="quiet"
                size="sm"
                icon="download"
                href={`/api/files/${encodeURIComponent(props.id)}`}
                download={name()}
                ariaLabel={t("chat.file.download", { name: name() })}
              >
                <span class="audio-player__download-label">{t("chat.file.downloadShort")}</span>
              </Button>
            }
          >
            <Button variant="quiet" size="sm" icon="external" onClick={() => void openFile()}>
              {t("file.open")}
            </Button>
            <Button variant="quiet" size="sm" icon="download" onClick={() => void saveFileAs()}>
              {t("file.saveAs")}
            </Button>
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
          onPause={() => setPlaying(false)}
          onEnded={() => {
            setPlaying(false);
            setCurrent(0);
          }}
          onTimeUpdate={(event) => {
            const value = event.currentTarget.currentTime;
            if (Number.isFinite(value)) setCurrent(value);
          }}
          onError={() => setFailed(true)}
        />
      </div>
    </Show>
  );
}
