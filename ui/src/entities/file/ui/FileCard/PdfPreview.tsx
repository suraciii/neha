import { createEffect, createSignal, onCleanup, Show } from "solid-js";
import { openSpaceFileInDesktop, saveSpaceFileAsInDesktop } from "@/shared/desktop";
import { t } from "@/shared/i18n";
import Button from "@/shared/ui/Button";
import DialogShell from "@/shared/ui/DialogShell";
import Icon from "@/shared/ui/Icon";
import IconButton from "@/shared/ui/IconButton";
import { desktopFiles } from "../../model/fileMenu";
import "./PdfPreview.css";

export interface PdfPreviewProps {
  id: string;
  name: string;
  onClose: () => void;
  // An Office document reads the PDF the Space converts it into, and mounts
  // its frame only after the Space says the conversion is ready; a PDF paints
  // the File's own inline response at once.
  document?: boolean;
}

// The Space's answer about a converted preview: the fonts the document names
// that this device lacks. A refused conversion (an unconvertible File or an
// idle engine) answers with a non-2xx status, and a network fault never
// answers at all; both are the preview failing, never a half-read answer.
async function loadPreviewMeta(id: string): Promise<string[]> {
  const response = await fetch(`/api/files/${encodeURIComponent(id)}/preview?meta=1`, {
    credentials: "same-origin",
    headers: { accept: "application/json" },
  });
  if (!response.ok) throw new Error("preview-unavailable");
  const answer: unknown = await response.json();
  const fonts = (answer as { missingFonts?: unknown } | null)?.missingFonts;
  return Array.isArray(fonts) ? fonts.filter((font) => typeof font === "string") : [];
}

// The isolated document reader: the browser paints the File's inline response
// (or the Space's converted PDF) with the Space's own sandbox CSP, so an
// untrusted document never shares this client's origin or scripts. Download
// and desktop open/save stay one press away when the browser cannot paint the
// document at all.
export default function PdfPreview(props: PdfPreviewProps) {
  let closeButton: HTMLButtonElement | undefined;
  const [notice, setNotice] = createSignal<string | null>(null);
  const [busy, setBusy] = createSignal(false);
  const [failed, setFailed] = createSignal(false);
  // The fonts an Office document names that this device lacks, and whether the
  // Space has answered for the Office document now in the preview. A PDF's
  // frame mounts at once; an Office document's only after that answer.
  const [missingFonts, setMissingFonts] = createSignal<string[]>([]);
  const [answered, setAnswered] = createSignal(false);
  const frameReady = () => props.document !== true || answered();
  // Bumped by a retry, so the Space is asked again before the frame remounts.
  const [attempt, setAttempt] = createSignal(0);
  // A late shell answer from the previous PDF can neither unlock nor speak
  // for the document now in the preview.
  let actionGeneration = 0;
  // The meta answer that may still write this preview. Switching Files bumps
  // it, so a late refusal or font list never reaches the next document or a
  // preview that has already closed.
  let metaGeneration = 0;
  onCleanup(() => {
    metaGeneration += 1;
  });

  createEffect(
    () => props.id,
    () => {
      actionGeneration += 1;
      setNotice(null);
      setBusy(false);
      setFailed(false);
    },
  );

  createEffect(
    () => [props.id, props.document === true, attempt()] as const,
    ([id, document]) => {
      const generation = ++metaGeneration;
      setMissingFonts([]);
      setAnswered(false);
      if (!document) return;
      void loadPreviewMeta(id).then(
        (fonts) => {
          if (generation !== metaGeneration) return;
          setMissingFonts(fonts);
          setAnswered(true);
        },
        () => {
          if (generation !== metaGeneration) return;
          setFailed(true);
        },
      );
    },
  );

  function retry() {
    setFailed(false);
    setAttempt((current) => current + 1);
  }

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
              <Button variant="quiet" size="sm" disabled={busy()} onClick={retry}>
                {t("common.retry")}
              </Button>
            </div>
          }
        >
          <Show when={props.document === true && !answered()}>
            <p class="pdf-preview__loading" role="status">
              {t("chat.loading")}
            </p>
          </Show>
          <Show when={missingFonts().length > 0}>
            <p class="pdf-preview__fonts" role="status">
              {t("chat.file.missingFonts", { fonts: missingFonts().join(", ") })}
            </p>
          </Show>
          <Show when={frameReady()}>
            <iframe
              class="pdf-preview__frame"
              src={
                props.document === true
                  ? `/api/files/${encodeURIComponent(props.id)}/preview`
                  : `/api/files/${encodeURIComponent(props.id)}?inline=1`
              }
              title={props.name}
              onError={() => setFailed(true)}
            />
          </Show>
        </Show>
      </div>
    </DialogShell>
  );
}
