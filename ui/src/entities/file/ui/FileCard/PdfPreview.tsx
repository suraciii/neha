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
import IconButton from "@/shared/ui/IconButton";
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
  const [notice, setNotice] = createSignal<string | null>(null);
  const [busy, setBusy] = createSignal(false);
  const [failed, setFailed] = createSignal(false);
  // A late shell answer from the previous PDF can neither unlock nor speak
  // for the document now in the preview.
  let actionGeneration = 0;

  createEffect(
    () => props.id,
    () => {
      actionGeneration += 1;
      setNotice(null);
      setBusy(false);
      setFailed(false);
    },
  );

  async function openFile() {
    if (!desktopFiles() || busy()) return;
    const generation = ++actionGeneration;
    const id = props.id;
    const fileName = props.name;
    setBusy(true);
    setNotice(null);
    try {
      const answer = await openSpaceFileInDesktop(id, fileName);
      if (generation !== actionGeneration || id !== props.id) return;
      if (answer.ok === false) {
        setNotice(
          answer.error ? t("file.openFailed", { error: answer.error }) : t("file.unavailable"),
        );
      } else if (answer.revealed) {
        setNotice(t("file.revealed"));
      }
    } catch {
      if (generation === actionGeneration && id === props.id) setNotice(t("file.unavailable"));
    } finally {
      if (generation === actionGeneration) setBusy(false);
    }
  }

  async function saveFileAs() {
    if (!desktopFiles() || busy()) return;
    const generation = ++actionGeneration;
    const id = props.id;
    const fileName = props.name;
    setBusy(true);
    setNotice(null);
    try {
      const answer = await saveSpaceFileAsInDesktop(id, fileName);
      if (generation !== actionGeneration || id !== props.id) return;
      if (answer.ok === false && !answer.canceled) {
        setNotice(
          answer.error ? t("file.saveFailed", { error: answer.error }) : t("file.unavailable"),
        );
      }
    } catch {
      if (generation === actionGeneration && id === props.id) setNotice(t("file.unavailable"));
    } finally {
      if (generation === actionGeneration) setBusy(false);
    }
  }

  return (
    <DialogShell
      title={props.name}
      closeLabel={t("chat.file.closePreview")}
      size="wide"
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
          <Show when={notice()}>
            {(message) => (
              <p class="pdf-preview__revealed" role="status">
                {message()}
              </p>
            )}
          </Show>
          <Show
            when={desktopFiles()}
            fallback={
              <IconButton
                class="pdf-preview__download"
                variant="quiet"
                icon="download"
                href={`/api/files/${encodeURIComponent(props.id)}`}
                download={props.name}
                label={t("chat.file.download", { name: props.name })}
                title={t("chat.file.downloadShort")}
              />
            }
          >
            <IconButton
              variant="quiet"
              icon="external"
              label={t("file.openNamed", { name: props.name })}
              title={t("file.open")}
              disabled={busy()}
              onClick={() => void openFile()}
            />
            <IconButton
              variant="quiet"
              icon="download"
              label={t("file.saveAsNamed", { name: props.name })}
              title={t("file.saveAs")}
              disabled={busy()}
              onClick={() => void saveFileAs()}
            />
          </Show>
        </footer>
      }
    >
      <div class="pdf-preview__body">
        <Show
          when={!failed()}
          fallback={
            <div class="pdf-preview__failed">
              <Icon name="alert" size="sm" />
              <span role="status">{t("chat.file.previewUnavailable")}</span>
              <Button variant="quiet" size="sm" disabled={busy()} onClick={() => setFailed(false)}>
                {t("common.retry")}
              </Button>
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
