import qrcode from "qrcode-generator";
import { createMemo, Show } from "solid-js";
import { isAndroidWebView, isDesktopShell } from "@/shared/lib/browser";
import Button from "@/shared/ui/Button";

// The invitation, Authenticator, and connection dialogs show a one-time value a
// phone scans. Each draws the code's own module grid, with a light ground and
// the quiet zone a scanner expects, so the modules stay crisp at any size.
export interface QrCodeSave {
  // The action's words, in the reader's language.
  label: string;
  // The PNG the browser writes into the download folder.
  fileName: string;
}

// The link lives only for the click: a download that stays in the document
// would be a second control on the page.
function clickSaveLink(url: string, fileName: string) {
  const link = document.createElement("a");
  link.href = url;
  link.download = fileName;
  document.body.append(link);
  link.click();
  link.remove();
}

export default function QrCode(props: { value: string; label: string; save?: QrCodeSave }) {
  const code = createMemo(() => {
    const qr = qrcode(0, "M");
    qr.addData(props.value);
    qr.make();
    const count = qr.getModuleCount();
    const quiet = 4;
    const modules: string[] = [];
    for (let row = 0; row < count; row += 1) {
      for (let col = 0; col < count; col += 1) {
        if (qr.isDark(row, col)) modules.push(`M${col + quiet} ${row + quiet}h1v1h-1z`);
      }
    }
    return { size: count + quiet * 2, path: modules.join("") };
  });

  // A phone cannot long-press an inline SVG into its photo library, so a code
  // that must be saved to WeChat's scanner offers the same module grid as a PNG.
  // The colors are fixed like the SVG's: black on white, independent of theme.
  function savePng() {
    const save = props.save;
    if (!save) return;
    const qr = qrcode(0, "M");
    qr.addData(props.value);
    qr.make();
    const count = qr.getModuleCount();
    const quiet = 4;
    const scale = 10;
    const canvas = document.createElement("canvas");
    canvas.width = (count + quiet * 2) * scale;
    canvas.height = canvas.width;
    const context = canvas.getContext("2d");
    if (!context) return;
    context.fillStyle = "#ffffff";
    context.fillRect(0, 0, canvas.width, canvas.height);
    context.fillStyle = "#000000";
    for (let row = 0; row < count; row += 1) {
      for (let col = 0; col < count; col += 1) {
        if (qr.isDark(row, col)) {
          context.fillRect((col + quiet) * scale, (row + quiet) * scale, scale, scale);
        }
      }
    }
    // Android's WebView hands downloads to the native shell, which cannot read
    // a blob: URL from this page; a data: URL carries the PNG itself. Desktop
    // and ordinary browsers keep the Blob URL path.
    if (isAndroidWebView(navigator.userAgent) && !isDesktopShell()) {
      clickSaveLink(canvas.toDataURL("image/png"), save.fileName);
      return;
    }
    canvas.toBlob((blob) => {
      if (!blob) return;
      const url = URL.createObjectURL(blob);
      clickSaveLink(url, save.fileName);
      // Give the browser a turn to start the download before its blob URL
      // disappears; an immediate revoke can cancel it in some browsers.
      setTimeout(() => URL.revokeObjectURL(url), 0);
    }, "image/png");
  }

  return (
    <>
      <svg
        class="invite__qr"
        role="img"
        aria-label={props.label}
        viewBox={`0 0 ${code().size} ${code().size}`}
        width="200"
        height="200"
        shape-rendering="crispEdges"
      >
        <rect class="invite__qr-ground" width={code().size} height={code().size} />
        <path class="invite__qr-modules" d={code().path} />
      </svg>
      <Show when={props.save}>
        {(save) => (
          <Button variant="quiet" class="invite__qr-save" onClick={savePng}>
            {save().label}
          </Button>
        )}
      </Show>
    </>
  );
}
