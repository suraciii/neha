import { createEffect, createSignal, Show } from "solid-js";
import type { FileSummary } from "@/shared/api";
import { openSpaceFileInDesktop, saveSpaceFileAsInDesktop } from "@/shared/desktop";
import { t } from "@/shared/i18n";
import { documentTypeLabel } from "@/shared/lib/chat";
import { formatBytes } from "@/shared/lib/format";
import { isContextMenuKey, shouldYieldToNativeContextMenu } from "@/shared/lib/interaction";
import Icon from "@/shared/ui/Icon";
import IconButton from "@/shared/ui/IconButton";
import { TooltipPopover, useTooltip } from "@/shared/ui/Tooltip";
import {
  fileDownloadUrl,
  fileReaderKind,
  fileThumbUrl,
  isSafeRasterImage,
} from "../../model/fileMedia";
import {
  contextMenuAnchor,
  desktopFiles,
  downloadFileInBrowser,
  type FileMenuAction,
  fileKeepsNativeMenu,
  fileMenuActions,
  fileMenuAvailable,
  previewLabelKey,
  targetKeepsNativeImageMenu,
} from "../../model/fileMenu";
import FileLightbox, { type FileLightboxImage } from "../FileLightbox";
import FileMenu from "./FileMenu";
import "./FileCard.css";
import PdfPreview from "./PdfPreview";

export { isSafeRasterImage };

// The hosting surface's own actions, added beside the File's preview, open,
// save or download, and locate. The Library supplies the visible controls'
// same handlers and permission decisions, so the menu never offers more than
// the row itself can do.
export interface FileCardMenuExtras {
  locate?: { label: string; ariaLabel?: string; onSelect: () => void };
  pin?: { label: string; ariaLabel?: string; disabled?: boolean; onToggle: () => void };
  remove?: { label: string; ariaLabel?: string; disabled?: boolean; onSelect: () => void };
}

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
  // The actions a hosting surface (the Board Library) adds to this File's
  // menu. The menu's own actions share the surface's visible controls.
  menu?: FileCardMenuExtras;
  // The current visible image list for stepping across a Library's pictures.
  images?: readonly FileLightboxImage[];
}

// A File a Message carries, or a row in a surface's File list. Safe raster
// images preview through the original lightbox, a PDF or an Office document
// opens the isolated reader, and the same actions are reachable from the row's
// menu. A browser keeps its own download link and its native menu on an
// image, while the desktop shell offers open and save instead of handing out
// links.
export default function FileCard(props: FileCardProps) {
  const name = () => props.file?.name ?? props.placeholderName ?? props.id;
  const visibleName = () =>
    props.variant === "document-row" && props.shortName ? props.shortName : name();
  const downloadUrl = () => fileDownloadUrl(props.id);
  const previewUrl = () => fileThumbUrl(props.id, props.variant === "row" ? "sm" : "md");
  const lightboxImages = (): FileLightboxImage[] => {
    const images = props.images;
    if (images && images.length > 0) {
      const index = images.findIndex((image) => image.id === props.id);
      if (index >= 0) return [...images];
    }
    return [{ id: props.id, name: name(), previewSrc: previewUrl() }];
  };
  const lightboxIndex = (): number => {
    const images = props.images;
    if (!images) return 0;
    const index = images.findIndex((image) => image.id === props.id);
    return index >= 0 ? index : 0;
  };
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
  // The row or card menu, anchored to a stable control in this File.
  const [menuOpen, setMenuOpen] = createSignal(false);
  const [menuAnchor, setMenuAnchor] = createSignal<HTMLElement>();
  const [menuPoint, setMenuPoint] = createSignal<{ x: number; y: number } | null>(null);
  let previewButton: HTMLButtonElement | undefined;
  // The action whose answer may still write this card. Switching Files bumps
  // it so a late answer can neither unlock nor speak for the new File.
  let actionGeneration = 0;
  // Another File takes the card over, so it also takes over the note and
  // closes a menu that named the previous File.
  createEffect(
    () => props.id,
    () => {
      actionGeneration += 1;
      setNotice(null);
      setBusy(false);
      setMenuOpen(false);
    },
  );
  const canPreview = () =>
    props.preview !== false &&
    failedPreviewId() !== props.id &&
    isSafeRasterImage(props.file?.media_type);
  // Which reader opens for this File, when a message image has not already
  // failed to paint inline: the PDF reader for a PDF, the converted-document
  // reader for an Office document, none for anything else.
  const readerKind = () =>
    props.preview === false ? null : fileReaderKind(props.file?.media_type, name());
  const canRead = () => readerKind() !== null;
  // The control's accessible name names the reader it opens. Only a readable
  // File draws the control, so the fallback kind never reaches the reader.
  const readerLabel = () => {
    const kind = readerKind();
    return t(previewLabelKey(kind ?? "pdf"), { name: name() });
  };

  function openLightbox(pointer: boolean, trigger?: HTMLElement) {
    setMenuOpen(false);
    // The dialog remembers this control and returns focus to it on close.
    const control = trigger ?? previewButton;
    control?.focus();
    // Escape can make a restored pointer click look like keyboard navigation.
    // Keyboard and assistive activations have a click count of zero.
    setPointerReturn(pointer);
    setLightboxOpen(true);
  }

  function openReader(pointer: boolean, trigger?: HTMLElement) {
    setMenuOpen(false);
    const control = trigger ?? previewButton;
    control?.focus();
    setPointerReturn(pointer);
    setPdfOpen(true);
  }

  // The one reader dialog the row, the card, and the menu open; an Office
  // document asks it for the Space's converted PDF.
  const readerPreview = () => (
    <PdfPreview
      id={props.id}
      name={name()}
      document={readerKind() === "document"}
      onClose={() => setPdfOpen(false)}
    />
  );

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

  // The menu's actions are the visible controls' own handlers: preview opens
  // the same reader, open and save share the shell busy lock and notice, and
  // the browser's download uses the same route the link names.
  const menuActions = (): FileMenuAction[] => {
    const desktop = desktopFiles();
    const reader = readerKind();
    return fileMenuActions({
      name: name(),
      desktop,
      busy: busy(),
      preview: canPreview()
        ? { kind: "image", onSelect: () => openLightbox(false, menuAnchor()) }
        : reader !== null
          ? { kind: reader, onSelect: () => openReader(false, menuAnchor()) }
          : null,
      open: desktop ? () => void openFile() : null,
      save: desktop ? () => void saveFileAs() : null,
      download: desktop ? null : () => downloadFileInBrowser(props.id, name()),
      locate: props.menu?.locate ?? null,
      pin: props.menu?.pin ?? null,
      remove: props.menu?.remove ?? null,
    });
  };

  const menuAvailable = () =>
    fileMenuAvailable({
      mediaType: props.file?.media_type,
      desktop: desktopFiles(),
      actionCount: menuActions().length,
      imageSurfaceOnly: props.variant !== "row",
    });

  const previewKeepsNativeMenu = () => fileKeepsNativeMenu(props.file?.media_type, desktopFiles());

  function openCardMenu(
    root: HTMLElement,
    target: EventTarget | null,
    point: { x: number; y: number } | null,
  ): boolean {
    if (!menuAvailable()) return false;
    if (targetKeepsNativeImageMenu(target, props.file?.media_type, desktopFiles())) return false;
    setMenuAnchor(contextMenuAnchor(root, target));
    setMenuPoint(point);
    setMenuOpen(true);
    return true;
  }

  // A right-click or the keyboard menu key is only an accelerator: the native
  // menu stays in charge over a selection, a link, or an editable field, and
  // the row's own menu stays out of the way when it cannot offer two actions.
  function cardContextMenu(event: MouseEvent) {
    const root = event.currentTarget;
    if (!(root instanceof HTMLElement)) return;
    if (!menuAvailable()) return;
    if (targetKeepsNativeImageMenu(event.target, props.file?.media_type, desktopFiles())) return;
    if (
      shouldYieldToNativeContextMenu(event, {
        allowInsideLink: root.matches("a[href]"),
      })
    ) {
      return;
    }
    if (!openCardMenu(root, event.target, { x: event.clientX, y: event.clientY })) return;
    event.stopPropagation();
    event.preventDefault();
  }

  function cardKeyDown(event: KeyboardEvent) {
    const root = event.currentTarget;
    if (!(root instanceof HTMLElement)) return;
    if (!isContextMenuKey(event)) return;
    if (!openCardMenu(root, event.target, null)) return;
    event.stopPropagation();
    event.preventDefault();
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
    </div>
  );

  const downloadAction = (className = "file-card__download") => (
    <IconButton
      class={className}
      icon="download"
      href={downloadUrl()}
      download={name()}
      label={t("chat.file.download", { name: name() })}
      title={t("chat.file.downloadShort")}
    />
  );

  const documentMeta = () => (
    <span class="file-card-doc__meta">
      <span>{documentTypeLabel(props.file)}</span>
      <span aria-hidden="true">·</span>
      <Show when={props.file}>{(file) => <span>{formatBytes(file().size)}</span>}</Show>
    </span>
  );

  const [docNameEl, setDocNameEl] = createSignal<HTMLSpanElement>();
  const docNameTip = useTooltip({
    content: () => name(),
    anchor: docNameEl,
    describe: () => false,
  });

  const documentRow = () => (
    // biome-ignore lint/a11y/noStaticElementInteractions: the row's own buttons hold focus and keyboard access; the container only catches the right-click and menu key as an accelerator.
    <div class="file-card-doc" onContextMenu={cardContextMenu} onKeyDown={cardKeyDown}>
      <Show
        when={canRead()}
        fallback={
          <div class="file-card-doc__main">
            <span class="file-card-doc__icon">
              <Icon name="file" size="sm" />
            </span>
            <span class="file-card-doc__text">
              {/* biome-ignore lint/a11y/noStaticElementInteractions: hover-only tooltip revealing the full filename when truncated or shortened. */}
              <span
                ref={setDocNameEl}
                class="file-card-doc__name"
                onMouseEnter={docNameTip.onMouseEnter}
                onMouseLeave={docNameTip.onMouseLeave}
                onPointerDown={docNameTip.onPointerDown}
              >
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
          aria-label={readerLabel()}
          aria-keyshortcuts={menuAvailable() ? "ContextMenu Shift+F10" : undefined}
          data-pointer-return={pointerReturn() || undefined}
          onBlur={() => {
            if (!pdfOpen()) setPointerReturn(false);
          }}
          onKeyDown={() => setPointerReturn(false)}
          onClick={(event) => openReader(event.detail > 0, event.currentTarget)}
        >
          <span class="file-card-doc__icon">
            <Icon name="file" size="sm" />
          </span>
          <span class="file-card-doc__text">
            {/* biome-ignore lint/a11y/noStaticElementInteractions: hover-only tooltip revealing the full filename when truncated or shortened. */}
            <span
              ref={setDocNameEl}
              class="file-card-doc__name"
              onMouseEnter={docNameTip.onMouseEnter}
              onMouseLeave={docNameTip.onMouseLeave}
              onPointerDown={docNameTip.onPointerDown}
            >
              {visibleName()}
            </span>
            {documentMeta()}
          </span>
          <Icon name="eye" size="sm" class="file-card-doc__hint" />
        </button>
      </Show>
      <TooltipPopover
        anchor={docNameEl()}
        open={docNameTip.open()}
        tooltipId={docNameTip.tooltipId}
        content={name()}
        onClose={docNameTip.hide}
      />
      <Show when={desktopFiles()} fallback={downloadAction()}>
        {openSaveActions()}
      </Show>
      {actionNote()}
      <Show when={pdfOpen()}>{readerPreview()}</Show>
    </div>
  );

  const rowText = () => (
    <>
      <span class="file-card-row__name">{name()}</span>
      <Show when={props.file}>
        {(file) => <span class="file-card-row__size">{formatBytes(file().size)}</span>}
      </Show>
    </>
  );

  // The Library row: an image keeps its thumbnail, a PDF leads with the name,
  // an Office document does the same, and other files open or download from
  // the row itself. The download or open/save controls stay their own buttons
  // at the end.
  const rowView = () => (
    // biome-ignore lint/a11y/noStaticElementInteractions: the row's own buttons hold focus and keyboard access; the container only catches the right-click and menu key as an accelerator.
    <div class="file-card-row" onContextMenu={cardContextMenu} onKeyDown={cardKeyDown}>
      <Show
        when={canPreview()}
        fallback={
          <Show
            when={canRead()}
            fallback={
              <button
                class="file-card-row__open file-card-row__open--file"
                type="button"
                aria-label={
                  desktopFiles()
                    ? t("file.openNamed", { name: name() })
                    : t("chat.file.download", { name: name() })
                }
                aria-keyshortcuts={menuAvailable() ? "ContextMenu Shift+F10" : undefined}
                disabled={desktopFiles() ? busy() : undefined}
                onClick={() => {
                  setMenuOpen(false);
                  if (desktopFiles()) void openFile();
                  else downloadFileInBrowser(props.id, name());
                }}
              >
                <span class="file-card-row__icon">
                  <Icon name="file" size="sm" />
                </span>
                <span class="file-card-row__text">{rowText()}</span>
              </button>
            }
          >
            <button
              class="file-card-row__open"
              type="button"
              ref={previewButton}
              aria-label={readerLabel()}
              aria-keyshortcuts={menuAvailable() ? "ContextMenu Shift+F10" : undefined}
              data-pointer-return={pointerReturn() || undefined}
              onBlur={() => {
                if (!pdfOpen()) setPointerReturn(false);
              }}
              onKeyDown={() => setPointerReturn(false)}
              onClick={(event) => {
                setMenuOpen(false);
                openReader(event.detail > 0, event.currentTarget);
              }}
            >
              <span class="file-card-row__icon">
                <Icon name="file" size="sm" />
              </span>
              <span class="file-card-row__text">{rowText()}</span>
              <Icon name="eye" size="sm" class="file-card-row__hint" />
            </button>
          </Show>
        }
      >
        <button
          class="file-card-row__preview"
          type="button"
          ref={previewButton}
          aria-label={t("chat.file.view", { name: name() })}
          aria-keyshortcuts={
            !previewKeepsNativeMenu() && menuAvailable() ? "ContextMenu Shift+F10" : undefined
          }
          data-pointer-return={pointerReturn() || undefined}
          onBlur={() => {
            if (!lightboxOpen()) setPointerReturn(false);
          }}
          onKeyDown={() => setPointerReturn(false)}
          onClick={(event) => {
            setMenuOpen(false);
            openLightbox(event.detail > 0, event.currentTarget);
          }}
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
      <Show when={canPreview()}>
        <button
          class="file-card-row__open file-card-row__open--named"
          type="button"
          aria-label={t("chat.file.view", { name: name() })}
          aria-keyshortcuts={menuAvailable() ? "ContextMenu Shift+F10" : undefined}
          data-pointer-return={pointerReturn() || undefined}
          onBlur={() => {
            if (!lightboxOpen()) setPointerReturn(false);
          }}
          onKeyDown={() => setPointerReturn(false)}
          onClick={(event) => {
            setMenuOpen(false);
            openLightbox(event.detail > 0, event.currentTarget);
          }}
        >
          <span class="file-card-row__text">{rowText()}</span>
          <Icon name="eye" size="sm" class="file-card-row__hint" />
        </button>
      </Show>
      <Show when={desktopFiles()} fallback={downloadAction("file-card-row__download")}>
        {openSaveActions()}
      </Show>
      {actionNote()}
      <Show when={lightboxOpen()}>
        <FileLightbox
          images={lightboxImages()}
          index={lightboxIndex()}
          onClose={() => setLightboxOpen(false)}
        />
      </Show>
      <Show when={pdfOpen()}>{readerPreview()}</Show>
    </div>
  );

  return (
    <>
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
                    when={canRead()}
                    fallback={
                      <Show
                        when={desktopFiles()}
                        fallback={
                          <a
                            class="file-card"
                            href={downloadUrl()}
                            download={name()}
                            aria-label={t("chat.file.download", { name: name() })}
                            aria-keyshortcuts={
                              menuAvailable() ? "ContextMenu Shift+F10" : undefined
                            }
                            onContextMenu={cardContextMenu}
                            onKeyDown={cardKeyDown}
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
                        {/* biome-ignore lint/a11y/noStaticElementInteractions: the card's buttons hold focus and keyboard access; the container only catches the right-click and menu key as an accelerator. */}
                        <div
                          class="file-card"
                          onContextMenu={cardContextMenu}
                          onKeyDown={cardKeyDown}
                        >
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
                    {/* biome-ignore lint/a11y/noStaticElementInteractions: the card's preview button holds focus and keyboard access; the container only catches the right-click and menu key as an accelerator. */}
                    <div
                      class="file-card file-card--document"
                      onContextMenu={cardContextMenu}
                      onKeyDown={cardKeyDown}
                    >
                      <button
                        class="file-card__open"
                        type="button"
                        ref={previewButton}
                        aria-label={readerLabel()}
                        aria-keyshortcuts={menuAvailable() ? "ContextMenu Shift+F10" : undefined}
                        data-pointer-return={pointerReturn() || undefined}
                        onBlur={() => {
                          if (!pdfOpen()) setPointerReturn(false);
                        }}
                        onKeyDown={() => setPointerReturn(false)}
                        onClick={(event) => openReader(event.detail > 0, event.currentTarget)}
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
                      <Show when={desktopFiles()} fallback={downloadAction()}>
                        {openSaveActions()}
                      </Show>
                      {actionNote()}
                      <Show when={pdfOpen()}>{readerPreview()}</Show>
                    </div>
                  </Show>
                }
              >
                {/* biome-ignore lint/a11y/noStaticElementInteractions: the card's preview button holds focus and keyboard access; the container only catches the right-click and menu key as an accelerator. */}
                <div
                  class="file-card file-card--preview"
                  onContextMenu={cardContextMenu}
                  onKeyDown={cardKeyDown}
                >
                  <button
                    class="file-card__preview"
                    type="button"
                    ref={previewButton}
                    aria-label={t("chat.file.view", { name: name() })}
                    aria-keyshortcuts={menuAvailable() ? "ContextMenu Shift+F10" : undefined}
                    data-pointer-return={pointerReturn() || undefined}
                    onBlur={() => {
                      if (!lightboxOpen()) setPointerReturn(false);
                    }}
                    onKeyDown={() => setPointerReturn(false)}
                    onClick={(event) => openLightbox(event.detail > 0, event.currentTarget)}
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
                    <Show when={desktopFiles()} fallback={downloadAction()}>
                      {openSaveActions()}
                    </Show>
                  </div>
                  {actionNote()}
                  <Show when={lightboxOpen()}>
                    <FileLightbox
                      images={lightboxImages()}
                      index={lightboxIndex()}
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
        {rowView()}
      </Show>
      <FileMenu
        open={menuOpen()}
        anchor={menuAnchor()}
        point={menuPoint() ?? null}
        label={t("notify.rowMenu", { name: name() })}
        actions={menuActions()}
        onClose={() => setMenuOpen(false)}
      />
    </>
  );
}
