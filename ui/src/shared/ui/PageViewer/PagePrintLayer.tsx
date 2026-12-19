// The Page as a printout. A layer over the viewer loads the Space's print
// document for the Page in one frame: the Page's whole document under the
// viewer's strict policy, with the one controlled trigger that opens the
// browser's print dialog once the document has loaded. Because the document
// prints at its own top level, a long Page prints to its end, and the Page's
// HTML never enters the client's own document.
//
// The frame shares no origin with the client, so the print document itself
// tells the layer when it is ready to print and when its print dialog ended.
// The layer accepts only messages whose source is this frame: the sandbox
// origin is opaque, so the source window is the identity. Escape and the
// close control end the layer at any time.

import { createEffect, createSignal, onSettled, Show } from "solid-js";
import { t } from "@/shared/i18n";
import { openShortcutLayer } from "@/shared/lib/interaction";
import { type PrintDocument, pagePrintUrl } from "@/shared/lib/navigation";
import IconButton from "@/shared/ui/IconButton";

// How long the print document may take to load before the viewer says
// printing could not start: a route that never answers must not leave the
// layer up with nothing to print.
const PRINT_LOAD_TIMEOUT_MS = 15_000;
const PRINT_READY_MESSAGE = "neha.page-print.ready";
const PRINT_DONE_MESSAGE = "neha.page-print.done";

export interface PagePrintLayerProps extends PrintDocument {
  onClose: () => void;
  // The print document never arrived. The message is the viewer's to show.
  onFailure: (message: string) => void;
}

export default function PagePrintLayer(props: PagePrintLayerProps) {
  let close: HTMLButtonElement | undefined;
  let frame: HTMLIFrameElement | undefined;
  // An iframe's `load` also fires for an HTTP error document, so it cannot
  // prove that the printable Page arrived. Ask the same-origin route first,
  // then mount the sandbox only after a successful response.
  const [source, setSource] = createSignal<string | null>(null);
  const [loaded, setLoaded] = createSignal(false);
  let loadTimeout: number | undefined;

  createEffect(
    () => ({ page: props.page, version: props.version }),
    ({ page, version }) => {
      const url = pagePrintUrl(page, version);
      const controller = new AbortController();
      let active = true;
      let finished = false;
      setSource(null);
      setLoaded(false);
      const fail = () => {
        if (!active || finished) return;
        finished = true;
        window.clearTimeout(loadTimeout);
        props.onFailure(t("page.export.print.failed"));
      };
      loadTimeout = window.setTimeout(fail, PRINT_LOAD_TIMEOUT_MS);
      void fetch(url, { credentials: "same-origin", signal: controller.signal })
        .then(async (response) => {
          if (!active || finished) return;
          if (!response.ok) {
            fail();
            return;
          }
          // The frame makes its own request; the preflight only validates the
          // route and does not need to retain the response body.
          try {
            await response.body?.cancel();
          } catch {
            // A closed body is already released.
          }
          if (!active || finished) return;
          setSource(url);
        })
        .catch((error: unknown) => {
          if (!active || finished) return;
          if (controller.signal.aborted) return;
          if (error instanceof DOMException && error.name === "AbortError") return;
          fail();
        });
      return () => {
        active = false;
        window.clearTimeout(loadTimeout);
        controller.abort();
      };
    },
  );

  onSettled(() => {
    const removeLayer = openShortcutLayer({ id: "page-print", close: () => props.onClose() });
    const dismiss = () => props.onClose();
    const onMessage = (event: MessageEvent) => {
      const proxy = frame?.contentWindow;
      if (!proxy || event.source !== proxy || event.origin !== "null") return;
      const data: unknown = event.data;
      if (data === null || typeof data !== "object") return;
      const type = (data as { type?: unknown }).type;
      if (type === PRINT_READY_MESSAGE) {
        window.clearTimeout(loadTimeout);
        setLoaded(true);
      } else if (type === PRINT_DONE_MESSAGE && loaded()) {
        dismiss();
      }
    };
    window.addEventListener("message", onMessage);
    close?.focus();
    return () => {
      window.removeEventListener("message", onMessage);
      removeLayer();
    };
  });

  return (
    <div class="page-print" role="dialog" aria-label={t("page.export.print")}>
      <div class="page-print__bar">
        <span class="page-print__status" role="status">
          {t("page.export.print.preparing")}
        </span>
        <IconButton
          ref={(element) => {
            close = element;
          }}
          icon="x"
          label={t("common.close")}
          onClick={() => props.onClose()}
        />
      </div>
      {/* The document carries the Page and the Space's own print trigger; the
          frame keeps the viewer's sandbox and adds only the modals the
          trigger needs. */}
      <Show when={source()}>
        {(url) => (
          <iframe
            ref={(element) => {
              frame = element;
            }}
            class="page-print__frame"
            src={url()}
            sandbox="allow-scripts allow-modals"
            referrerpolicy="no-referrer"
            title={props.title}
          />
        )}
      </Show>
    </div>
  );
}
