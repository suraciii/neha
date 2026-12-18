import { createSignal, Show } from "solid-js";
import {
  openSpaceFileInDesktop,
  saveSpaceFileAsInDesktop,
  spacePageBridge,
} from "@/shared/desktop";
import { t } from "@/shared/i18n";
import Button from "@/shared/ui/Button";
import DialogShell from "@/shared/ui/DialogShell";
import Icon from "@/shared/ui/Icon";
import "./PdfPreview.css";

// Whether this window's desktop shell opens and saves Space files itself. A
// browser keeps its download link in the footer.
function desktopFiles(): boolean {
  const bridge = spacePageBridge();
  return (
    typeof bridge?.openSpaceFile === "function" && typeof bridge?.saveSpaceFileAs === "function"
  );
}

// The isolated PDF reader: the browser paints the File's inline response with
// the Space's own sandbox CSP, so an untrusted document never shares this
// client's origin or scripts. Download and desktop open/save stay one press
// away when the browser cannot paint the document at all.
export default function PdfPreview(props: { id: string; name: string; onClose: () => void }) {
  let closeButton: HTMLButtonElement | undefined;
  const [revealed, setRevealed] = createSignal(false);
  const [failed, setFailed] = createSignal(false);

  async function openFile() {
    if (!desktopFiles()) return;
    setRevealed(false);
    const answer = await openSpaceFileInDesktop(props.id, props.name);
    if (answer.revealed) setRevealed(true);
  }

  async function saveFileAs() {
    if (!desktopFiles()) return;
    setRevealed(false);
    await saveSpaceFileAsInDesktop(props.id, props.name);
  }

  return (
    <DialogShell
      title={props.name}
      closeLabel={t("chat.file.closePreview")}
      size="lg"
      layerClass="pdf-preview"
      class="pdf-preview__dialog"
      rawBody
      closeRef={(element) => {
        closeButton = element;
      }}
      initialFocus={() => closeButton}
      onClose={props.onClose}
      customFooter={
        <footer class="pdf-preview__actions">
          <Show when={revealed()}>
            <p class="pdf-preview__revealed" role="status">
              {t("file.revealed")}
            </p>
          </Show>
          <Show
            when={desktopFiles()}
            fallback={
              <Button
                class="pdf-preview__download"
                href={`/api/files/${encodeURIComponent(props.id)}`}
                download={props.name}
              >
                <Icon name="download" size="sm" />
                <span class="pdf-preview__download-name">
                  {t("chat.file.download", { name: props.name })}
                </span>
              </Button>
            }
          >
            <Button variant="quiet" size="sm" icon="external" onClick={() => void openFile()}>
              {t("file.open")}
            </Button>
            <Button variant="quiet" size="sm" icon="download" onClick={() => void saveFileAs()}>
              {t("file.saveAs")}
            </Button>
          </Show>
        </footer>
      }
    >
      <div class="pdf-preview__body">
        <Show
          when={!failed()}
          fallback={
            <div class="pdf-preview__failed" role="status">
              <Icon name="alert" size="sm" />
              <span>{t("chat.file.previewUnavailable")}</span>
            </div>
          }
        >
          <iframe
            class="pdf-preview__frame"
            src={`/api/files/${encodeURIComponent(props.id)}?inline=1`}
            title={props.name}
            onError={() => setFailed(true)}
          />
        </Show>
      </div>
    </DialogShell>
  );
}
