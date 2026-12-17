import { Show } from "solid-js";
import { t } from "@/shared/i18n";
import DialogShell from "@/shared/ui/DialogShell";
import Icon from "@/shared/ui/Icon";
import "./FileLightbox.css";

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
  let closeButton: HTMLButtonElement | undefined;
  const imageSrc = () =>
    props.src ?? (props.id === null ? "" : `/api/files/${encodeURIComponent(props.id)}?inline=1`);

  return (
    <DialogShell
      title={props.name}
      closeLabel={t("chat.file.close")}
      size="lg"
      layerClass="file-lightbox"
      class="file-lightbox__dialog"
      rawBody
      closeRef={(element) => {
        closeButton = element;
      }}
      initialFocus={() => closeButton}
      onClose={props.onClose}
      customFooter={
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
      }
    >
      <div class="file-lightbox__body">
        <img class="file-lightbox__image" src={imageSrc()} alt={props.name} decoding="async" />
      </div>
    </DialogShell>
  );
}
