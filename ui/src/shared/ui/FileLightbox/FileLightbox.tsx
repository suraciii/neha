import { createEffect, createSignal, Show, untrack } from "solid-js";
import {
  openSpaceFileInDesktop,
  saveSpaceFileAsInDesktop,
  spacePageBridge,
} from "@/shared/desktop";
import { t } from "@/shared/i18n";
import Button from "@/shared/ui/Button";
import DialogShell from "@/shared/ui/DialogShell";
import Icon from "@/shared/ui/Icon";
import IconButton from "@/shared/ui/IconButton";
import "./FileLightbox.css";

export interface FileLightboxImage {
  id: string;
  name: string;
  /** Overrides the File store's inline route, for an authorized Run picture. */
  src?: string;
}

interface FileLightboxProps {
  // The original single-File API stays valid: a Run action keeps its picture
  // at the authorized Run route, and a File store card names its id and name.
  id?: string | null;
  src?: string;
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
    return [{ id: props.id ?? "", name: props.name ?? "", src: props.src }];
  };
  const [current, setCurrent] = createSignal(
    untrack(() => clamp(props.index ?? 0, items().length)),
  );
  const [failed, setFailed] = createSignal(false);
  const multiple = () => items().length > 1;
  const currentItem = () => items()[current()] ?? items()[0];
  // A legacy id-less Run picture has no download route of its own.
  const actionId = () => {
    const item = currentItem();
    if (!item) return null;
    if (props.images === undefined && (props.id === null || props.id === undefined)) return null;
    return item.id === "" ? null : item.id;
  };

  createEffect(
    () => currentItem()?.id,
    () => {
      actionGeneration += 1;
      setNotice(null);
      setBusy(false);
      setFailed(false);
    },
  );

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

  const imageSrc = (item: FileLightboxImage) =>
    item.src ?? (item.id === "" ? "" : `/api/files/${encodeURIComponent(item.id)}?inline=1`);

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
      size="lg"
      layerClass="file-lightbox"
      class="file-lightbox__dialog"
      rawBody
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
                  <Button
                    class="file-lightbox__download"
                    href={`/api/files/${encodeURIComponent(id())}`}
                    download={currentItem()?.name ?? props.name ?? ""}
                  >
                    <Icon name="download" size="sm" />
                    <span class="file-lightbox__download-name">
                      {t("chat.file.download", {
                        name: currentItem()?.name ?? props.name ?? "",
                      })}
                    </span>
                  </Button>
                }
              >
                <Show when={notice()}>
                  <p class="file-lightbox__note" role="status">
                    {notice()}
                  </p>
                </Show>
                <Button
                  variant="quiet"
                  size="sm"
                  icon="external"
                  ariaLabel={t("file.openNamed", {
                    name: currentItem()?.name ?? props.name ?? "",
                  })}
                  disabled={busy()}
                  onClick={() => void openFile(id())}
                >
                  {t("file.open")}
                </Button>
                <Button
                  variant="quiet"
                  size="sm"
                  icon="download"
                  ariaLabel={t("file.saveAsNamed", {
                    name: currentItem()?.name ?? props.name ?? "",
                  })}
                  disabled={busy()}
                  onClick={() => void saveFileAs(id())}
                >
                  {t("file.saveAs")}
                </Button>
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
          when={!failed()}
          fallback={
            <div class="file-lightbox__failed" role="status">
              <Icon name="alert" size="sm" />
              <span>{t("chat.file.previewUnavailable")}</span>
            </div>
          }
        >
          <img
            class="file-lightbox__image"
            src={imageSrc(currentItem() ?? { id: "", name: "" })}
            alt={currentItem()?.name ?? ""}
            decoding="async"
            onError={() => setFailed(true)}
          />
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
