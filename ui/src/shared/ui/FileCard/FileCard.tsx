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
import FileLightbox from "@/shared/ui/FileLightbox";
import Icon from "@/shared/ui/Icon";
import "./FileCard.css";

interface FileCardProps {
  id: string;
  file: FileSummary | null;
  // "card" is the raised File a Message or Page carries. "row" is the compact
  // hairline row a surface uses when it lists many Files, such as a Library.
  variant?: "card" | "row";
}

const SAFE_RASTER_MEDIA_TYPES = new Set(["image/png", "image/jpeg", "image/webp", "image/gif"]);

function isSafeRasterImage(mediaType: string | null | undefined): boolean {
  const normalized = mediaType?.split(";")[0]?.trim().toLowerCase();
  return normalized !== undefined && SAFE_RASTER_MEDIA_TYPES.has(normalized);
}

// Whether this window's desktop shell opens and saves Space files itself. A
// browser has no shell, so it keeps its plain download links.
function desktopFiles(): boolean {
  const bridge = spacePageBridge();
  return (
    typeof bridge?.openSpaceFile === "function" && typeof bridge?.saveSpaceFileAs === "function"
  );
}

// A File a Message carries, or a row in a surface's File list. Safe raster
// images preview through the original lightbox; a browser keeps exactly one
// download control of its own, while the desktop shell offers open and save
// instead of handing out links.
export default function FileCard(props: FileCardProps) {
  const name = () => props.file?.name ?? props.id;
  const downloadUrl = () => `/api/files/${encodeURIComponent(props.id)}`;
  const previewUrl = () => `${downloadUrl()}?inline=1`;
  const [failedPreviewId, setFailedPreviewId] = createSignal<string | null>(null);
  const [lightboxOpen, setLightboxOpen] = createSignal(false);
  const [pointerReturn, setPointerReturn] = createSignal(false);
  // The shell's answer when it showed an executable in the file manager
  // instead of opening it. One quiet line, replaced by the next action.
  const [revealed, setRevealed] = createSignal(false);
  let previewButton: HTMLButtonElement | undefined;
  // Another File takes the card over, so it also takes over the note.
  createEffect(
    () => props.id,
    () => {
      setRevealed(false);
    },
  );
  const canPreview = () =>
    failedPreviewId() !== props.id && isSafeRasterImage(props.file?.media_type);

  function openLightbox(event: MouseEvent) {
    // The dialog remembers this control and returns focus to it on close.
    previewButton?.focus();
    // Escape can make a restored pointer click look like keyboard navigation.
    // Keyboard and assistive activations have a click count of zero.
    setPointerReturn(event.detail > 0);
    setLightboxOpen(true);
  }

  // The shell opens the File, or reveals an executable kind in the file
  // manager instead of running it. A refused open (a pulled disk, a denied
  // read) stays quiet: the card keeps whatever the reader was looking at.
  async function openFile() {
    if (!desktopFiles()) return;
    setRevealed(false);
    const answer = await openSpaceFileInDesktop(props.id, name());
    if (answer.revealed) setRevealed(true);
  }

  // The save dialog's dismissal is the User changing their mind, not a
  // failure, so neither answer leaves a note behind.
  async function saveFileAs() {
    if (!desktopFiles()) return;
    setRevealed(false);
    await saveSpaceFileAsInDesktop(props.id, name());
  }

  const revealedNote = () => (
    <Show when={revealed()}>
      <p class="file-card__notice" role="status">
        {t("file.revealed")}
      </p>
    </Show>
  );

  const openSaveActions = () => (
    <div class="file-card__actions">
      <Button variant="quiet" size="sm" icon="external" onClick={() => void openFile()}>
        {t("file.open")}
      </Button>
      <Button variant="quiet" size="sm" icon="download" onClick={() => void saveFileAs()}>
        {t("file.saveAs")}
      </Button>
    </div>
  );

  return (
    <Show
      when={props.variant === "row"}
      fallback={
        <Show
          when={canPreview()}
          fallback={
            <Show
              when={desktopFiles()}
              fallback={
                <a
                  class="file-card"
                  href={downloadUrl()}
                  download={name()}
                  aria-label={t("chat.file.download", { name: name() })}
                >
                  <span class="file-card__icon">
                    <Icon name="file" size="sm" />
                  </span>
                  <span class="file-card__text">
                    <span class="file-card__name">{name()}</span>
                    <Show when={props.file}>
                      {(file) => <span class="file-card__size">{formatBytes(file().size)}</span>}
                    </Show>
                  </span>
                  <Icon name="download" size="sm" class="file-card__action" />
                </a>
              }
            >
              <div class="file-card">
                <span class="file-card__icon">
                  <Icon name="file" size="sm" />
                </span>
                <span class="file-card__text">
                  <span class="file-card__name">{name()}</span>
                  <Show when={props.file}>
                    {(file) => <span class="file-card__size">{formatBytes(file().size)}</span>}
                  </Show>
                </span>
                {openSaveActions()}
                {revealedNote()}
              </div>
            </Show>
          }
        >
          <div class="file-card file-card--preview">
            <button
              class="file-card__preview"
              type="button"
              ref={previewButton}
              aria-label={t("chat.file.view", { name: name() })}
              data-pointer-return={pointerReturn() || undefined}
              onBlur={() => {
                if (!lightboxOpen()) setPointerReturn(false);
              }}
              onKeyDown={() => setPointerReturn(false)}
              onClick={openLightbox}
            >
              <img
                class="file-card__image"
                src={previewUrl()}
                alt={name()}
                loading="lazy"
                decoding="async"
                onError={() => setFailedPreviewId(props.id)}
              />
            </button>
            <div class="file-card__details">
              <span class="file-card__text">
                <span class="file-card__name">{name()}</span>
                <Show when={props.file}>
                  {(file) => <span class="file-card__size">{formatBytes(file().size)}</span>}
                </Show>
              </span>
              <Show
                when={desktopFiles()}
                fallback={
                  <a
                    class="file-card__download"
                    href={downloadUrl()}
                    download={name()}
                    aria-label={t("chat.file.download", { name: name() })}
                  >
                    <Icon name="download" size="sm" />
                  </a>
                }
              >
                {openSaveActions()}
              </Show>
            </div>
            {revealedNote()}
            <Show when={lightboxOpen()}>
              <FileLightbox id={props.id} name={name()} onClose={() => setLightboxOpen(false)} />
            </Show>
          </div>
        </Show>
      }
    >
      <Show
        when={desktopFiles()}
        fallback={
          <div class="file-card-row">
            <Show
              when={canPreview()}
              fallback={
                <span class="file-card-row__icon">
                  <Icon name="file" size="sm" />
                </span>
              }
            >
              <button
                class="file-card-row__preview"
                type="button"
                ref={previewButton}
                aria-label={t("chat.file.view", { name: name() })}
                data-pointer-return={pointerReturn() || undefined}
                onBlur={() => {
                  if (!lightboxOpen()) setPointerReturn(false);
                }}
                onKeyDown={() => setPointerReturn(false)}
                onClick={openLightbox}
              >
                <img
                  class="file-card-row__image"
                  src={previewUrl()}
                  alt={name()}
                  loading="lazy"
                  decoding="async"
                  onError={() => setFailedPreviewId(props.id)}
                />
              </button>
            </Show>
            <span class="file-card-row__text">
              <span class="file-card-row__name">{name()}</span>
              <Show when={props.file}>
                {(file) => <span class="file-card-row__size">{formatBytes(file().size)}</span>}
              </Show>
            </span>
            <a
              class="file-card-row__download"
              href={downloadUrl()}
              download={name()}
              aria-label={t("chat.file.download", { name: name() })}
            >
              <Icon name="download" size="sm" />
              <span class="file-card-row__download-label">{t("boards.library.download")}</span>
            </a>
            <Show when={lightboxOpen()}>
              <FileLightbox id={props.id} name={name()} onClose={() => setLightboxOpen(false)} />
            </Show>
          </div>
        }
      >
        <div class="file-card-row">
          <Show
            when={canPreview()}
            fallback={
              <span class="file-card-row__icon">
                <Icon name="file" size="sm" />
              </span>
            }
          >
            <button
              class="file-card-row__preview"
              type="button"
              ref={previewButton}
              aria-label={t("chat.file.view", { name: name() })}
              data-pointer-return={pointerReturn() || undefined}
              onBlur={() => {
                if (!lightboxOpen()) setPointerReturn(false);
              }}
              onKeyDown={() => setPointerReturn(false)}
              onClick={openLightbox}
            >
              <img
                class="file-card-row__image"
                src={previewUrl()}
                alt={name()}
                loading="lazy"
                decoding="async"
                onError={() => setFailedPreviewId(props.id)}
              />
            </button>
          </Show>
          <span class="file-card-row__text">
            <span class="file-card-row__name">{name()}</span>
            <Show when={props.file}>
              {(file) => <span class="file-card-row__size">{formatBytes(file().size)}</span>}
            </Show>
          </span>
          {openSaveActions()}
          <Show when={lightboxOpen()}>
            <FileLightbox id={props.id} name={name()} onClose={() => setLightboxOpen(false)} />
          </Show>
        </div>
        {revealedNote()}
      </Show>
    </Show>
  );
}
