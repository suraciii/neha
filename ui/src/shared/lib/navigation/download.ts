import { isAndroidWebView, isDesktopShell } from "@/shared/lib/browser";

declare global {
  interface Window {
    nehaExportDownload?: { postMessage(message: string): void };
  }
}

export function saveLink(url: string, filename?: string): void {
  const link = document.createElement("a");
  link.href = url;
  if (filename !== undefined) link.download = filename;
  link.hidden = true;
  document.body.append(link);
  link.click();
  link.remove();
}

export function saveBlob(blob: Blob, filename: string): void {
  const url = URL.createObjectURL(blob);
  saveLink(url, filename);
  // Revoking immediately can cancel a download before the browser starts it.
  setTimeout(() => URL.revokeObjectURL(url), 0);
}

export class ClientDownloadTooLarge extends Error {
  readonly key = "error.downloadTooLarge";
}

// Android's DownloadManager cannot read a renderer's blob: URL. Use the
// write-only export channel for generated files, never for server downloads.
export async function downloadClientFile(
  blob: Blob,
  filename: string,
  mimeType = blob.type,
): Promise<void> {
  const normalizedMime = mimeType.split(";")[0]?.trim().toLowerCase() || "application/octet-stream";
  const channel = window.nehaExportDownload;
  const native = typeof channel?.postMessage === "function";
  if (!native && (!isAndroidWebView(navigator.userAgent) || isDesktopShell())) {
    saveBlob(blob, filename);
    return;
  }
  // Leave room for base64 expansion below Chromium's 2 MiB URL limit.
  if (blob.size > (native ? 2 * 1024 * 1024 : 1_400_000)) throw new ClientDownloadTooLarge();
  const base64 = await new Promise<string>((resolve, reject) => {
    const reader = new FileReader();
    reader.onload = () => {
      const data = String(reader.result);
      resolve(data.slice(data.indexOf(",") + 1));
    };
    reader.onerror = () => reject(reader.error);
    reader.readAsDataURL(blob);
  });
  if (native) {
    channel.postMessage(JSON.stringify({ filename, mimeType: normalizedMime, base64 }));
  } else {
    saveLink(
      `data:${normalizedMime};name=${encodeURIComponent(filename)};base64,${base64}`,
      filename,
    );
  }
}
