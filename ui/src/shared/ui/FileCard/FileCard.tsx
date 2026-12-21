import { createEffect, createSignal, Show } from "solid-js";
import type { FileSummary } from "@/shared/api";
import { formatBytes } from "@/shared/api";
import {
  openSpaceFileInDesktop,
  saveSpaceFileAsInDesktop,
  spacePageBridge,
} from "@/shared/desktop";
import { t } from "@/shared/i18n";
import { documentTypeLabel } from "@/shared/lib/chat";
import Button from "@/shared/ui/Button";
import FileLightbox from "@/shared/ui/FileLightbox";
import Icon from "@/shared/ui/Icon";
import "./FileCard.css";
import PdfPreview from "./PdfPreview";

interface FileCardProps {
  id: string;
  file: FileSummary | null;
  // "card" is the raised File a Message or Page carries. "row" is the compact
  // hairline row a surface uses when it lists many Files, such as a Library.
  // "document-row" is the single-layer row a Message's document group reads:
  // the name wraps, the second line states type and size, and the right side
  // keeps the File's own actions.
  variant?: "card" | "row" | "document-row";
  // A message image already failed to paint inline; the fallback card keeps
  // only the download/open actions instead of retrying the same preview.
  preview?: boolean;
  // Safe visible label while File metadata is pending; existing callers keep
  // the File id as the label.
  placeholderName?: string;
  // The short label a themed document group shows. The full name stays the
  // title, the accessible name, and the download name.
  shortName?: string;
}

const SAFE_RASTER_MEDIA_TYPES = new Set(["image/png", "image/jpeg", "image/webp", "image/gif"]);

export function isSafeRasterImage(mediaType: string | null | undefined): boolean {
  const normalized = mediaType?.split(";")[0]?.trim().toLowerCase();
  return normalized !== undefined && SAFE_RASTER_MEDIA_TYPES.has(normalized);
}

function isPdf(mediaType: string | null | undefined): boolean {
  const normalized = mediaType?.split(";")[0]?.trim().toLowerCase();
  return normalized === "application/pdf";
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
  const name = () => props.file?.name ?? props.placeholderName ?? props.id;
  const visibleName = () =>
    props.variant === "document-row" && props.shortName ? props.shortName : name();
  const downloadUrl = () => `/api/files/${encodeURIComponent(props.id)}`;
  const previewUrl = () => `${downloadUrl()}?inline=1`;
  const [failedPreviewId, setFailedPreviewId] = createSignal<string | null>(null);
  const [lightboxOpen, setLightboxOpen] = createSignal(false);
  const [pdfOpen, setPdfOpen] = createSignal(false);
  const [pointerReturn, setPointerReturn] = createSignal(false);
  // What the shell said about the last action on this card: a revealed
  // executable, or a failure it could explain. One quiet line, replaced by
  // the next action.
  const [notice, setNotice] = createSignal<string | null>(null);
  // A shell action in flight keeps both controls off, so a second press
  // cannot stack a second dialog on the first.
  const [busy, setBusy] = createSignal(false);
  let previewButton: HTMLButtonElement | undefined;
  // The action whose answer may still write this card. Switching Files bumps
  // it so a late answer can neither unlock nor speak for the new File.
  let actionGeneration = 0;
  // Another File takes the card over, so it also takes over the note.
  createEffect(
    () => props.id,
    () => {
      actionGeneration += 1;
      setNotice(null);
      setBusy(false);
    },
  );
  const canPreview = () =>
    props.preview !== false &&
    failedPreviewId() !== props.id &&
    isSafeRasterImage(props.file?.media_type);
  const canReadPdf = () => props.preview !== false && isPdf(props.file?.media_type);

  function openLightbox(event: MouseEvent) {
    // The dialog remembers this control and returns focus to it on close.
    previewButton?.focus();
    // Escape can make a restored pointer click look like keyboard navigation.
    // Keyboard and assistive activations have a click count of zero.
    setPointerReturn(event.detail > 0);
    setLightboxOpen(true);
  }

  function openPdf(event: MouseEvent) {
    previewButton?.focus();
    setPointerReturn(event.detail > 0);
    setPdfOpen(true);
  }

  // The shell opens the File, or reveals an executable kind in the file
  // manager instead of running it, saying so in one quiet line. A failure
  // says what went wrong in the shell's own words.
  async function openFile() {
    if (!desktopFiles() || busy()) return;
    const generation = ++actionGeneration;
    setBusy(true);
    setNotice(null);
    try {
      const answer = await openSpaceFileInDesktop(props.id, name());
      if (generation !== actionGeneration) return;
      if (answer.ok === false) {
        setNotice(
          answer.error ? t("file.openFailed", { error: answer.error }) : t("file.unavailable"),
        );
      } else if (answer.revealed) {
        setNotice(t("file.revealed"));
      }
    } finally {
      if (generation === actionGeneration) setBusy(false);
    }
  }

  // The save dialog's dismissal is the User changing their mind, not a
  // failure; a refused save says what went wrong.
  async function saveFileAs() {
    if (!desktopFiles() || busy()) return;
    const generation = ++actionGeneration;
    setBusy(true);
    setNotice(null);
    try {
      const answer = await saveSpaceFileAsInDesktop(props.id, name());
      if (generation !== actionGeneration) return;
      if (answer.ok === false && !answer.canceled) {
        setNotice(
          answer.error ? t("file.saveFailed", { error: answer.error }) : t("file.unavailable"),
        );
      }
    } finally {
      if (generation === actionGeneration) setBusy(false);
    }
  }

  const actionNote = () => (
    <Show when={notice()}>
      <p class="file-card__notice" role="status">
        {notice()}
      </p>
    </Show>
  );

  const openSaveActions = () => (
    <div class="file-card__actions">
      <Button
        variant="quiet"
        size="sm"
        icon="external"
        ariaLabel={t("file.openNamed", { name: name() })}
        disabled={busy()}
        onClick={() => void openFile()}
      >
        {t("file.open")}
      </Button>
      <Button
        variant="quiet"
        size="sm"
        icon="download"
        ariaLabel={t("file.saveAsNamed", { name: name() })}
        disabled={busy()}
        onClick={() => void saveFileAs()}
      >
        {t("file.saveAs")}
      </Button>
    </div>
  );

  const documentMeta = () => (
    <span class="file-card-doc__meta">
      <span>{documentTypeLabel(props.file)}</span>
      <span aria-hidden="true">·</span>
      <Show when={props.file}>{(file) => <span>{formatBytes(file().size)}</span>}</Show>
    </span>
  );

  const documentRow = () => (
    <div class="file-card-doc">
      <Show
        when={canReadPdf()}
        fallback={
          <div class="file-card-doc__main">
            <span class="file-card-doc__icon">
              <Icon name="file" size="sm" />
            </span>
            <span class="file-card-doc__text">
              <span class="file-card-doc__name" title={name()}>
                {visibleName()}
              </span>
              {documentMeta()}
            </span>
          </div>
        }
      >
        <button
          class="file-card-doc__main file-card-doc__open"
          type="button"
          ref={previewButton}
          aria-label={t("chat.file.viewPdf", { name: name() })}
          data-pointer-return={pointerReturn() || undefined}
          onBlur={() => {
            if (!pdfOpen()) setPointerReturn(false);
          }}
          onKeyDown={() => setPointerReturn(false)}
          onClick={openPdf}
        >
          <span class="file-card-doc__icon">
            <Icon name="file" size="sm" />
          </span>
          <span class="file-card-doc__text">
            <span class="file-card-doc__name" title={name()}>
              {visibleName()}
            </span>
            {documentMeta()}
          </span>
          <Icon name="eye" size="sm" class="file-card-doc__hint" />
        </button>
      </Show>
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
      {actionNote()}
      <Show when={pdfOpen()}>
        <PdfPreview id={props.id} name={name()} onClose={() => setPdfOpen(false)} />
      </Show>
    </div>
  );

  return (
    <Show
      when={props.variant === "row"}
      fallback={
        <Show
          when={props.variant === "document-row"}
          fallback={
            <Show
              when={canPreview()}
              fallback={
                <Show
                  when={canReadPdf()}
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
                              {(file) => (
                                <span class="file-card__size">{formatBytes(file().size)}</span>
                              )}
                            </Show>
                          </span>
                          <Icon name="download" size="sm" class="file-card__action" />
                        </a>
                      }
                    >
                      <div class="file-card">
                        {/* The head stays one line: the file name shrinks inside its
                        own ellipsis before the actions could ever leave it. */}
                        <div class="file-card__head">
                          <span class="file-card__icon">
                            <Icon name="file" size="sm" />
                          </span>
                          <span class="file-card__text">
                            <span class="file-card__name">{name()}</span>
                            <Show when={props.file}>
                              {(file) => (
                                <span class="file-card__size">{formatBytes(file().size)}</span>
                              )}
                            </Show>
                          </span>
                          {openSaveActions()}
                        </div>
                        {actionNote()}
                      </div>
                    </Show>
                  }
                >
                  <div class="file-card file-card--document">
                    <button
                      class="file-card__open"
                      type="button"
                      ref={previewButton}
                      aria-label={t("chat.file.viewPdf", { name: name() })}
                      data-pointer-return={pointerReturn() || undefined}
                      onBlur={() => {
                        if (!pdfOpen()) setPointerReturn(false);
                      }}
                      onKeyDown={() => setPointerReturn(false)}
                      onClick={openPdf}
                    >
                      <span class="file-card__icon">
                        <Icon name="file" size="sm" />
                      </span>
                      <span class="file-card__text">
                        <span class="file-card__name">{name()}</span>
                        <Show when={props.file}>
                          {(file) => (
                            <span class="file-card__size">{formatBytes(file().size)}</span>
                          )}
                        </Show>
                      </span>
                      <Icon name="eye" size="sm" class="file-card__action" />
                    </button>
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
                    {actionNote()}
                    <Show when={pdfOpen()}>
                      <PdfPreview id={props.id} name={name()} onClose={() => setPdfOpen(false)} />
                    </Show>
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
                {actionNote()}
                <Show when={lightboxOpen()}>
                  <FileLightbox
                    id={props.id}
                    name={name()}
                    onClose={() => setLightboxOpen(false)}
                  />
                </Show>
              </div>
            </Show>
          }
        >
          {documentRow()}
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
        {actionNote()}
      </Show>
    </Show>
  );
}
