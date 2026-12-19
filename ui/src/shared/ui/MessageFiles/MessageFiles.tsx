import { createMemo, createSignal, For, Show } from "solid-js";
import type { FileSummary } from "@/shared/api";
import { t } from "@/shared/i18n";
import AudioPlayer, { isAudioMediaType } from "@/shared/ui/AudioPlayer";
import FileCard, { isSafeRasterImage } from "@/shared/ui/FileCard";
import FileLightbox from "@/shared/ui/FileLightbox";
import "./MessageFiles.css";

interface MessageFilesProps {
  ids: string[];
  files: Record<string, FileSummary>;
}

type FileEntry = {
  kind: "image" | "audio" | "file";
  id: string;
  file: FileSummary | null;
};

type EntryGroup = { kind: "images"; items: FileEntry[] } | { kind: "single"; entry: FileEntry };

function safeRaster(mediaType: string | null | undefined): boolean {
  return isSafeRasterImage(mediaType);
}

// A Message's Files in their recorded order. Consecutive images share one
// grid (one natural image, 2–4 in two columns, 5–10 in three); audio plays
// inline; PDFs open the isolated reader through the File card; every other
// type keeps the download card. An image that cannot paint falls back to the
// download card with the one failed id remembered.
export default function MessageFiles(props: MessageFilesProps) {
  const [failedImages, setFailedImages] = createSignal<Record<string, boolean>>({});
  const [pointerReturnId, setPointerReturnId] = createSignal<string | null>(null);
  const [lightbox, setLightbox] = createSignal<{ index: number } | null>(null);
  const triggers = new Map<string, HTMLButtonElement>();

  const entries = createMemo<FileEntry[]>(() =>
    props.ids.map((id) => {
      const file = props.files[id] ?? null;
      const mediaType = file?.media_type;
      const kind: FileEntry["kind"] =
        safeRaster(mediaType) && !failedImages()[id]
          ? "image"
          : isAudioMediaType(mediaType)
            ? "audio"
            : "file";
      return { kind, id, file };
    }),
  );

  const groups = createMemo<EntryGroup[]>(() => {
    const result: EntryGroup[] = [];
    for (const entry of entries()) {
      if (entry.kind !== "image") {
        result.push({ kind: "single", entry });
        continue;
      }
      const last = result[result.length - 1];
      if (last?.kind === "images") last.items.push(entry);
      else result.push({ kind: "images", items: [entry] });
    }
    return result;
  });

  const imageEntries = createMemo(() => entries().filter((entry) => entry.kind === "image"));

  function markFailed(id: string) {
    setFailedImages((current) => ({ ...current, [id]: true }));
  }

  function openImage(event: MouseEvent, id: string) {
    const trigger = triggers.get(id);
    trigger?.focus();
    setPointerReturnId(event.detail > 0 ? id : null);
    const index = imageEntries().findIndex((entry) => entry.id === id);
    setLightbox({ index: Math.max(0, index) });
  }

  function closeImage() {
    setLightbox(null);
  }

  function imageGroupLayout(count: number): "single" | "two" | "three" {
    if (count <= 1) return "single";
    return count <= 4 ? "two" : "three";
  }

  return (
    <Show when={props.ids.length > 0}>
      <div class="message-files">
        <For each={groups()}>
          {(group) => (
            <Show
              when={group.kind === "images"}
              fallback={
                <Show when={group.kind === "single" ? group.entry : null}>
                  {(entry) => (
                    <Show
                      when={entry().kind === "audio"}
                      fallback={
                        <FileCard
                          id={entry().id}
                          file={entry().file}
                          preview={
                            !(failedImages()[entry().id] && safeRaster(entry().file?.media_type))
                          }
                        />
                      }
                    >
                      <AudioPlayer id={entry().id} file={entry().file} />
                    </Show>
                  )}
                </Show>
              }
            >
              <div
                class="message-images"
                data-layout={imageGroupLayout(group.kind === "images" ? group.items.length : 0)}
              >
                <For each={group.kind === "images" ? group.items : []}>
                  {(entry) => (
                    <button
                      class="message-image"
                      type="button"
                      ref={(element) => {
                        triggers.set(entry.id, element);
                      }}
                      aria-label={t("chat.file.view", {
                        name: entry.file?.name ?? entry.id,
                      })}
                      data-pointer-return={pointerReturnId() === entry.id ? "true" : undefined}
                      onBlur={() => {
                        if (lightbox() === null && pointerReturnId() === entry.id) {
                          setPointerReturnId(null);
                        }
                      }}
                      onKeyDown={() => {
                        if (pointerReturnId() === entry.id) setPointerReturnId(null);
                      }}
                      onClick={(event) => openImage(event, entry.id)}
                    >
                      <img
                        class="message-image__img"
                        src={`/api/files/${encodeURIComponent(entry.id)}?inline=1`}
                        alt={entry.file?.name ?? entry.id}
                        loading="lazy"
                        decoding="async"
                        onError={() => markFailed(entry.id)}
                      />
                    </button>
                  )}
                </For>
              </div>
            </Show>
          )}
        </For>
        <Show when={lightbox()}>
          {(current) => (
            <FileLightbox
              images={imageEntries().map((entry) => ({
                id: entry.id,
                name: entry.file?.name ?? entry.id,
              }))}
              index={current().index}
              onClose={closeImage}
            />
          )}
        </Show>
      </div>
    </Show>
  );
}
