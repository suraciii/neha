// The Page as a printout. A layer over the viewer loads the Space's print
// document for the Page in one frame: the Page's whole document under the
// viewer's strict policy, with the one controlled trigger that opens the
// browser's print dialog once the document has loaded. Because the document
// prints at its own top level, a long Page prints to its end, and the Page's
// HTML never enters the client's own document.
//
// The frame shares no origin with the client, so the layer learns that
// printing ended from the browser itself: the window's own print event, or
// its focus coming back once the print dialog closes. Escape and the close
// control end the layer at any time.

import { onSettled } from "solid-js";
import { t } from "@/shared/i18n";
import { type PrintDocument, pagePrintUrl } from "@/shared/lib/pageExport";
import { openShortcutLayer } from "@/shared/lib/shortcuts";
import IconButton from "@/shared/ui/IconButton";

// How long the print document may take to load before the viewer says
// printing could not start: a route that never answers must not leave the
// layer up with nothing to print.
const PRINT_LOAD_TIMEOUT_MS = 15_000;

export interface PagePrintLayerProps extends PrintDocument {
  onClose: () => void;
  // The print document never arrived. The message is the viewer's to show.
  onFailure: (message: string) => void;
}

export default function PagePrintLayer(props: PagePrintLayerProps) {
  let frame: HTMLIFrameElement | undefined;
  let close: HTMLButtonElement | undefined;

  onSettled(() => {
    const element = frame;
    if (!element) return;
    let loaded = false;
    const removeLayer = openShortcutLayer({ id: "page-print", close: () => props.onClose() });
    const dismiss = () => props.onClose();
    // Only a document that has loaded may print, so only then does a print
    // event or a returning focus mean the dialog has closed.
    const afterPrint = () => {
      if (loaded) dismiss();
    };
    const focused = (event: FocusEvent) => {
      if (loaded && event.target === window) dismiss();
    };
    const timeout = window.setTimeout(() => {
      removeLayer();
      props.onFailure(t("page.export.print.failed"));
    }, PRINT_LOAD_TIMEOUT_MS);
    const ready = () => {
      loaded = true;
      window.clearTimeout(timeout);
    };
    element.addEventListener("load", ready, { once: true });
    window.addEventListener("afterprint", afterPrint);
    window.addEventListener("focus", focused);
    close?.focus();
    return () => {
      window.clearTimeout(timeout);
      element.removeEventListener("load", ready);
      window.removeEventListener("afterprint", afterPrint);
      window.removeEventListener("focus", focused);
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
      <iframe
        class="page-print__frame"
        ref={frame}
        src={pagePrintUrl(props.page, props.version)}
        sandbox="allow-scripts allow-modals"
        referrerpolicy="no-referrer"
        title={props.title}
      />
    </div>
  );
}
