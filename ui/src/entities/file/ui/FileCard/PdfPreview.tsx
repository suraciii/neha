import { createEffect, createSignal, Show } from "solid-js";
import { spaceEndpoints } from "@/generated/endpoints";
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
  // its frame only once that PDF is in hand; a PDF paints the File's own
  // inline response at once.
  document?: boolean;
}

// The header the Space names the substituted fonts in on a converted preview.
const MISSING_FONTS_HEADER = "X-Neha-Missing-Fonts";

// The fonts the Space reports it substituted, carried in the preview
// response's header as a percent-encoded JSON list. A header that is absent,
// malformed, or not a list reads as no report rather than a broken line.
function missingFontsOf(response: Response): string[] {
  const header = response.headers.get(MISSING_FONTS_HEADER);
  if (header === null) return [];
  try {
    const answer: unknown = JSON.parse(decodeURIComponent(header));
    return Array.isArray(answer) ? answer.filter((font) => typeof font === "string") : [];
  } catch {
    return [];
  }
}

// The Space's converted preview of an Office document: the PDF it rendered as
// one Blob, and the fonts it substituted. A refused conversion (an
// unconvertible File or a Space without an engine) answers with a non-2xx
// status, and a network fault, a cancelled request, or an unreadable body
// rejects; each is the preview failing, never an error document reaching the
// frame.
async function loadConvertedPreview(
  id: string,
  signal: AbortSignal,
): Promise<{ blob: Blob; fonts: string[] }> {
  const response = await fetch(spaceEndpoints.filesByIdPreview(id), {
    signal,
    credentials: "same-origin",
    headers: { accept: "application/pdf" },
  });
  // A 2xx that carries anything but the document is still a refusal.
  if (!response.ok || response.headers.get("content-type")?.includes("json")) {
    throw new Error("preview-unavailable");
  }
  const blob = await response.blob();
  return { blob, fonts: missingFontsOf(response) };
}

// The isolated document reader: a PDF paints the Space's inline response
// directly; an Office conversion paints the fetched PDF Blob, which inherits
// this page's origin and CSP. The Space CSP permits blob content in this frame
// and the browser's PDF viewer, while the Blob keeps the response's
// `application/pdf` type. Download and desktop open/save stay one press away
// when the browser cannot paint the document at all.
export default function PdfPreview(props: PdfPreviewProps) {
  let closeButton: HTMLButtonElement | undefined;
  const [notice, setNotice] = createSignal<string | null>(null);
  const [busy, setBusy] = createSignal(false);
  const [failed, setFailed] = createSignal(false);
  // The fonts an Office document names that this device lacks, and the Blob
  // URL of the PDF the Space converted it into. A PDF's frame mounts at once;
  // an Office document's only once its conversion is in hand.
  const [missingFonts, setMissingFonts] = createSignal<string[]>([]);
  const [convertedUrl, setConvertedUrl] = createSignal<string | null>(null);
  // The frame's address: a PDF's own inline response, or the converted Blob
  // once it exists. Null means the conversion is still on its way.
  const frameSrc = () =>
    props.document === true ? convertedUrl() : `${spaceEndpoints.filesById(props.id)}?inline=1`;
  // Bumped by a retry, so the Space is asked again for a new Blob.
  const [attempt, setAttempt] = createSignal(0);
  // A late shell answer from the previous PDF can neither unlock nor speak
  // for the document now in the preview.
  let actionGeneration = 0;
  // The conversion whose answer may still write this preview. Switching
  // Files, retrying, and closing bump it, so a late refusal or PDF never
  // reaches the next document or a preview that has already closed.
  let previewGeneration = 0;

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
      const generation = ++previewGeneration;
      setMissingFonts([]);
      setConvertedUrl(null);
      if (!document) return;
      const controller = new AbortController();
      // The Blob URL of the conversion that reached the frame, revoked when
      // this preview gives way to the next File, a retry, or closing.
      let url: string | null = null;
      void loadConvertedPreview(id, controller.signal).then(
        ({ blob, fonts }) => {
          if (generation !== previewGeneration) return;
          url = URL.createObjectURL(blob);
          setMissingFonts(fonts);
          setConvertedUrl(url);
        },
        () => {
          if (generation !== previewGeneration) return;
          setFailed(true);
        },
      );
      return () => {
        previewGeneration += 1;
        controller.abort();
        if (url !== null) URL.revokeObjectURL(url);
      };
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
      inertSiblings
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
                href={spaceEndpoints.filesById(props.id)}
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
          <Show
            when={frameSrc()}
            fallback={
              <p class="pdf-preview__loading" role="status">
                {t("chat.loading")}
              </p>
            }
          >
            {(src) => (
              <>
                <Show when={missingFonts().length > 0}>
                  <p class="pdf-preview__fonts" role="status">
                    {t("chat.file.missingFonts", { fonts: missingFonts().join(", ") })}
                  </p>
                </Show>
                <iframe
                  class="pdf-preview__frame"
                  src={src()}
                  title={props.name}
                  onError={() => setFailed(true)}
                />
              </>
            )}
          </Show>
        </Show>
      </div>
    </DialogShell>
  );
}
