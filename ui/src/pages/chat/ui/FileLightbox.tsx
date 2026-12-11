import { createUniqueId, onCleanup, onSettled, Show } from "solid-js";
import { t } from "@/shared/i18n";
import { holdFocusIn } from "@/shared/lib/focusTrap";
import { openShortcutLayer } from "@/shared/lib/shortcuts";
import Icon from "@/shared/ui/Icon";

interface FileLightboxProps {
  id: string | null;
  // A Run action keeps its picture at the authorized Run route rather than in
  // the File store. It has no independent File download.
  src?: string;
  name: string;
  onClose: () => void;
}

// The original image stays in the client: the inline response is safe to paint,
// while the separate download control keeps the File's download behavior.
export default function FileLightbox(props: FileLightboxProps) {
  const titleId = createUniqueId();
  const imageSrc = () =>
    props.src ?? (props.id === null ? "" : `/api/files/${encodeURIComponent(props.id)}?inline=1`);
  const restore = document.activeElement instanceof HTMLElement ? document.activeElement : null;
  let scrim: HTMLDivElement | undefined;
  let panel: HTMLDivElement | undefined;
  let closeButton: HTMLButtonElement | undefined;

  onSettled(() => {
    closeButton?.focus();
    const remove = openShortcutLayer({ id: "file-lightbox", close: props.onClose });
    const scrimElement = scrim;
    const closeOnScrim = (event: MouseEvent) => {
      if (event.target === scrimElement) props.onClose();
    };
    scrimElement?.addEventListener("click", closeOnScrim);
    return () => {
      remove();
      scrimElement?.removeEventListener("click", closeOnScrim);
    };
  });
  const releaseFocus = holdFocusIn({ panel: () => panel, fallback: () => closeButton });
  onCleanup(() => {
    releaseFocus();
    if (restore?.isConnected) restore.focus();
  });

  return (
    <div class="dialog-layer file-lightbox" ref={scrim}>
      <div
        class="dialog file-lightbox__dialog"
        ref={panel}
        role="dialog"
        aria-modal="true"
        aria-labelledby={titleId}
      >
        <header class="dialog__head">
          <h2 class="dialog__title" id={titleId}>
            {props.name}
          </h2>
          <button
            class="icon-btn dialog__close"
            type="button"
            ref={closeButton}
            aria-label={t("chat.file.close")}
            title={t("chat.file.close")}
            onClick={props.onClose}
          >
            <Icon name="x" size="sm" />
          </button>
        </header>
        <div class="file-lightbox__body">
          <img class="file-lightbox__image" src={imageSrc()} alt={props.name} decoding="async" />
        </div>
        <Show when={props.id === null ? undefined : props.id}>
          {(id) => (
            <footer class="file-lightbox__actions">
              <a
                class="btn btn--quiet file-lightbox__download"
                href={`/api/files/${encodeURIComponent(id())}`}
                download={props.name}
              >
                <Icon name="download" size="sm" />
                <span class="file-lightbox__download-name">
                  {t("chat.file.download", { name: props.name })}
                </span>
              </a>
            </footer>
          )}
        </Show>
      </div>
    </div>
  );
}
