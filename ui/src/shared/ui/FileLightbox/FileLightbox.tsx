import { createEffect, createSignal, Show } from "solid-js";
import {
  openSpaceFileInDesktop,
  saveSpaceFileAsInDesktop,
  spacePageBridge,
} from "@/shared/desktop";
import { t } from "@/shared/i18n";
import Button from "@/shared/ui/Button";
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

// Whether this window's desktop shell opens and saves Space files itself. A
// browser keeps its download link in the footer.
function desktopFiles(): boolean {
  const bridge = spacePageBridge();
  return (
    typeof bridge?.openSpaceFile === "function" && typeof bridge?.saveSpaceFileAs === "function"
  );
}

// The original image stays in the client: the inline response is safe to paint,
// while the separate download control keeps the File's download behavior.
export default function FileLightbox(props: FileLightboxProps) {
  let closeButton: HTMLButtonElement | undefined;
  // The shell's answer when it showed an executable in the file manager
  // instead of opening it. One quiet line beside the actions.
  const [revealed, setRevealed] = createSignal(false);
  createEffect(
    () => props.id,
    () => {
      setRevealed(false);
    },
  );
  const imageSrc = () =>
    props.src ?? (props.id === null ? "" : `/api/files/${encodeURIComponent(props.id)}?inline=1`);

  // The same quiet contract the File card keeps: a refused open or a dismissed
  // save dialog leaves the viewer exactly as it was.
  async function openFile(id: string) {
    if (!desktopFiles()) return;
    setRevealed(false);
    const answer = await openSpaceFileInDesktop(id, props.name);
    if (answer.revealed) setRevealed(true);
  }

  async function saveFileAs(id: string) {
    if (!desktopFiles()) return;
    setRevealed(false);
    await saveSpaceFileAsInDesktop(id, props.name);
  }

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
              <Show
                when={desktopFiles()}
                fallback={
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
                }
              >
                <Show when={revealed()}>
                  <p class="file-lightbox__revealed" role="status">
                    {t("file.revealed")}
                  </p>
                </Show>
                <Button
                  variant="quiet"
                  size="sm"
                  icon="external"
                  onClick={() => void openFile(id())}
                >
                  {t("file.open")}
                </Button>
                <Button
                  variant="quiet"
                  size="sm"
                  icon="download"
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
        <img class="file-lightbox__image" src={imageSrc()} alt={props.name} decoding="async" />
      </div>
    </DialogShell>
  );
}
