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
  createEffect(
    () => props.id,
    () => {
      actionGeneration += 1;
      setNotice(null);
      setBusy(false);
    },
  );
  const imageSrc = () =>
    props.src ?? (props.id === null ? "" : `/api/files/${encodeURIComponent(props.id)}?inline=1`);

  // The same contract the File card keeps: a refused open or save says what
  // went wrong, and a dismissed save dialog leaves the viewer as it was.
  async function openFile(id: string) {
    if (!desktopFiles() || busy()) return;
    const generation = ++actionGeneration;
    setBusy(true);
    setNotice(null);
    try {
      const answer = await openSpaceFileInDesktop(id, props.name);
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
      const answer = await saveSpaceFileAsInDesktop(id, props.name);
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
                  <Button
                    class="file-lightbox__download"
                    href={`/api/files/${encodeURIComponent(id())}`}
                    download={props.name}
                  >
                    <Icon name="download" size="sm" />
                    <span class="file-lightbox__download-name">
                      {t("chat.file.download", { name: props.name })}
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
                  ariaLabel={t("file.openNamed", { name: props.name })}
                  disabled={busy()}
                  onClick={() => void openFile(id())}
                >
                  {t("file.open")}
                </Button>
                <Button
                  variant="quiet"
                  size="sm"
                  icon="download"
                  ariaLabel={t("file.saveAsNamed", { name: props.name })}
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
        <img class="file-lightbox__image" src={imageSrc()} alt={props.name} decoding="async" />
      </div>
    </DialogShell>
  );
}
