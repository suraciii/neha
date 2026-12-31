import { createEffect, createSignal, Show, untrack } from "solid-js";
import {
  openSpaceFileInDesktop,
  saveSpaceFileAsInDesktop,
  spacePageBridge,
} from "@/shared/desktop";
import { t } from "@/shared/i18n";
import DialogShell from "@/shared/ui/DialogShell";
import Icon from "@/shared/ui/Icon";
import IconButton from "@/shared/ui/IconButton";
import { fileDownloadUrl, fileInlineUrl, fileThumbUrl } from "../../model/fileMedia";
import "./FileLightbox.css";

export interface FileLightboxImage {
  id: string;
  name: string;
  /** Overrides the File store's inline route, for an authorized Run picture. */
  src?: string;
  /** Instant cached thumbnail shown under the full image while it loads. */
  previewSrc?: string;
}

interface FileLightboxProps {
  // The original single-File API stays valid: a Run action keeps its picture
  // at the authorized Run route, and a File store card names its id and name.
  id?: string | null;
  src?: string;
  previewSrc?: string;
  name?: string;
  // A Message's images open as one set so the reader can step between them.
  images?: FileLightboxImage[];
  index?: number;
  // A caller whose trigger can leave the DOM (for example an image that fails
  // while its viewer is open) names the visible control focus returns to.
  restoreFocus?: HTMLElement | null | (() => HTMLElement | undefined);
  onClose: () => void;
}

// Whether this window's desktop shell opens and saves Space files itself. A
// browser keeps its download link in the footer.
function desktopFiles(): boolean {
  const bridge = spacePageBridge();
  return (
    typeof bridge?.openSpaceFile === "function" && typeof bridge?.saveSpaceFileAs === "function"
  );
}

function clamp(index: number, length: number): number {
  if (length <= 0) return 0;
  return Math.min(Math.max(index, 0), length - 1);
}

// The original image stays in the client: the inline response is safe to paint,
// while the separate download control keeps the File's download behavior. A
// Message's multiple images share this one stage with arrow navigation.
export default function FileLightbox(props: FileLightboxProps) {
  let closeButton: HTMLButtonElement | undefined;
  let fullImage: HTMLImageElement | undefined;
  // What the shell said about the last action in this footer: a revealed
  // executable, or a failure it could explain. One quiet line beside the
  // actions, replaced by the next one.
  const [notice, setNotice] = createSignal<string | null>(null);
  // A shell action in flight keeps both controls off, so a second press
  // cannot stack a second dialog on the first.
  const [busy, setBusy] = createSignal(false);
  // A late answer from the previous File can neither unlock nor speak for the
  // File now in the lightbox.
  let actionGeneration = 0;
  const items = (): FileLightboxImage[] => {
    if (props.images && props.images.length > 0) return props.images;
    return [
      {
        id: props.id ?? "",
        name: props.name ?? "",
        src: props.src,
        previewSrc: props.previewSrc,
      },
    ];
  };
  const [current, setCurrent] = createSignal(
    untrack(() => clamp(props.index ?? 0, items().length)),
  );
  const [failed, setFailed] = createSignal(false);
  const [fullLoaded, setFullLoaded] = createSignal(false);
  const [previewFailed, setPreviewFailed] = createSignal(false);
  const multiple = () => items().length > 1;
  const currentItem = () => items()[current()] ?? items()[0];
  // A legacy id-less Run picture has no download route of its own.
  const actionId = () => {
    const item = currentItem();
    if (!item) return null;
    if (props.images === undefined && (props.id === null || props.id === undefined)) return null;
    return item.id === "" ? null : item.id;
  };

  const imageSrc = (item: FileLightboxImage) =>
    item.src ?? (item.id === "" ? "" : fileInlineUrl(item.id));

  const currentSrc = () => {
    const item = currentItem();
    return item ? imageSrc(item) : "";
  };

  const slideKey = () => `${current()}\0${currentSrc()}`;
  const stageKey = () => (failed() ? null : slideKey());

  createEffect(slideKey, () => {
    actionGeneration += 1;
    setNotice(null);
    setBusy(false);
    setFailed(false);
    setFullLoaded(false);
    setPreviewFailed(false);
  });

  // If the full-resolution image is already synchronously available from
  // browser memory cache (for example revisiting a slide or reopening the
  // lightbox), mark it loaded immediately so it never stays hidden behind the
  // lower-resolution preview waiting for a load event that will not fire.
  createEffect(stageKey, (key) => {
    if (key && fullImage?.isConnected && fullImage.complete && fullImage.naturalWidth > 0) {
      setFullLoaded(true);
    }
  });

  createEffect(
    () => [props.index, items().length] as const,
    ([index, length]) => {
      if (index !== undefined) setCurrent(clamp(index, length));
    },
  );

  function move(delta: number) {
    if (!multiple()) return;
    const length = items().length;
    setCurrent((value) => (value + delta + length) % length);
  }

  createEffect(
    () => props.images,
    () => {
      const onKeyDown = (event: KeyboardEvent) => {
        if (event.defaultPrevented || event.isComposing) return;
        if (event.key === "ArrowLeft") {
          event.preventDefault();
          move(-1);
        } else if (event.key === "ArrowRight") {
          event.preventDefault();
          move(1);
        }
      };
      document.addEventListener("keydown", onKeyDown);
      return () => document.removeEventListener("keydown", onKeyDown);
    },
  );

  const previewSrc = (item: FileLightboxImage): string | undefined => {
    if (item.previewSrc) return item.previewSrc;
    // Only Space Files have a cached thumbnail tier; custom Run routes skip it.
    if (item.src !== undefined || item.id === "") return undefined;
    return fileThumbUrl(item.id, "md");
  };

  const activePreviewSrc = () => {
    const item = currentItem();
    if (!item || fullLoaded() || previewFailed()) return undefined;
    return previewSrc(item);
  };

  // The same contract the File card keeps: a refused open or save says what
  // went wrong, and a dismissed save dialog leaves the viewer as it was.
  async function openFile(id: string) {
    if (!desktopFiles() || busy()) return;
    const generation = ++actionGeneration;
    setBusy(true);
    setNotice(null);
    try {
      const answer = await openSpaceFileInDesktop(id, currentItem()?.name ?? props.name ?? "");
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

  async function saveFileAs(id: string) {
    if (!desktopFiles() || busy()) return;
    const generation = ++actionGeneration;
    setBusy(true);
    setNotice(null);
    try {
      const answer = await saveSpaceFileAsInDesktop(id, currentItem()?.name ?? props.name ?? "");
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

  return (
    <DialogShell
      title={currentItem()?.name ?? props.name ?? ""}
      closeLabel={t("chat.file.close")}
      size="wide"
      layerClass="file-lightbox"
      class="file-lightbox__dialog"
      rawBody
      inertSiblings
      closeRef={(element) => {
        closeButton = element;
      }}
      initialFocus={() => closeButton}
      restoreFocus={props.restoreFocus}
      onClose={props.onClose}
      headerActions={
        <Show when={multiple()}>
          <span class="file-lightbox__counter" aria-live="polite">
            {t("chat.file.counter", {
              index: current() + 1,
              count: items().length,
            })}
          </span>
        </Show>
      }
      customFooter={
        <Show when={actionId()}>
          {(id) => (
            <footer class="file-lightbox__actions">
              <Show
                when={desktopFiles()}
                fallback={
                  <IconButton
                    class="file-lightbox__download"
                    variant="quiet"
                    icon="download"
                    href={fileDownloadUrl(id())}
                    download={currentItem()?.name ?? props.name ?? ""}
                    label={t("chat.file.download", {
                      name: currentItem()?.name ?? props.name ?? "",
                    })}
                    title={t("chat.file.downloadShort")}
                  />
                }
              >
                <Show when={notice()}>
                  <p class="file-lightbox__note" role="status">
                    {notice()}
                  </p>
                </Show>
                <IconButton
                  variant="quiet"
                  icon="external"
                  label={t("file.openNamed", {
                    name: currentItem()?.name ?? props.name ?? "",
                  })}
                  title={t("file.open")}
                  disabled={busy()}
                  onClick={() => void openFile(id())}
                />
                <IconButton
                  variant="quiet"
                  icon="download"
                  label={t("file.saveAsNamed", {
                    name: currentItem()?.name ?? props.name ?? "",
                  })}
                  title={t("file.saveAs")}
                  disabled={busy()}
                  onClick={() => void saveFileAs(id())}
                />
              </Show>
            </footer>
          )}
        </Show>
      }
    >
      <div class="file-lightbox__body">
        <Show when={multiple()}>
          <IconButton
            class="file-lightbox__nav file-lightbox__nav--prev"
            icon="chevron-left"
            label={t("chat.file.previous")}
            onClick={() => move(-1)}
          />
        </Show>
        <Show
          when={stageKey()}
          keyed
          fallback={
            <div class="file-lightbox__failed" role="status">
              <Icon name="alert" size="sm" />
              <span>{t("chat.file.previewUnavailable")}</span>
            </div>
          }
        >
          {(key) => (
            <>
              <img
                ref={fullImage}
                class="file-lightbox__image"
                src={currentSrc()}
                alt={currentItem()?.name ?? ""}
                decoding="async"
                data-loading={activePreviewSrc() ? "true" : undefined}
                onLoad={() => {
                  if (key === stageKey()) setFullLoaded(true);
                }}
                onError={() => {
                  if (key === stageKey()) setFailed(true);
                }}
              />
              <Show when={activePreviewSrc()} keyed>
                {(src) => (
                  <img
                    class="file-lightbox__preview"
                    src={src}
                    alt=""
                    aria-hidden="true"
                    decoding="async"
                    onError={() => {
                      if (key === stageKey() && src === activePreviewSrc()) {
                        setPreviewFailed(true);
                      }
                    }}
                  />
                )}
              </Show>
            </>
          )}
        </Show>
        <Show when={multiple()}>
          <IconButton
            class="file-lightbox__nav file-lightbox__nav--next"
            icon="chevron-right"
            label={t("chat.file.next")}
            onClick={() => move(1)}
          />
        </Show>
      </div>
    </DialogShell>
  );
}
