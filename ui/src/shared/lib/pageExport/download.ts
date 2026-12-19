import { pageContentUrl } from "@/shared/lib/pageUrl";
import { isAndroidWebView, isDesktopShell } from "@/shared/lib/push/push";

// Where one Page's current HTML downloads as an attachment for offline use.
// The route checks the reader's access on every request, like the content
// route; the client only names it.
export function pageDownloadUrl(page: string): string {
  return `/api/pages/${encodeURIComponent(page)}/download`;
}

// The longest title an offline copy's name keeps; the rest of a long title
// would be cut by the file system anyway.
const NAME_LENGTH = 80;

// The file name an offline copy of one Page carries: its title with the
// characters a file system refuses, and the dots that would hide the file or
// climb out of its folder, taken out. A title with nothing left still names
// the file.
export function pageDownloadName(title: string): string {
  const cleaned = Array.from(
    title
      .normalize("NFC")
      // Control characters and the separators and marks a name may not carry.
      .replace(/[\p{Cc}/\\:*?"<>|]/gu, " ")
      .replace(/\s+/g, " ")
      .trim()
      .replace(/^\.+/, "")
      .trim(),
  )
    .slice(0, NAME_LENGTH)
    .join("")
    .trim();
  return `${cleaned === "" ? "page" : cleaned}.html`;
}

// One Page's current HTML, as a response the caller can read. The download
// route answers an attachment; a Space from before that route serves the same
// bytes through the content route, so a refused download falls back to it
// before the reader hears of a failure.
export async function fetchPageHtml(
  page: string,
  version: number,
  fetcher: typeof fetch = fetch,
): Promise<Response> {
  const download = await fetcher(pageDownloadUrl(page), { credentials: "same-origin" });
  if (download.ok) return download;
  const content = await fetcher(pageContentUrl(page, version), {
    credentials: "same-origin",
  });
  if (content.ok) return content;
  throw new Error("the Page could not be downloaded");
}

// The link lives only for the click: a download that stays in the document
// would be a second control on the page. A Blob URL goes away once the browser
// has it; a direct HTTP download needs no object URL.
function saveLink(url: string, fileName?: string): void {
  const link = document.createElement("a");
  link.href = url;
  if (fileName !== undefined) link.download = fileName;
  link.hidden = true;
  document.body.append(link);
  link.click();
  link.remove();
}

// Hands a Blob to the browser as a named download.
export function saveBlob(blob: Blob, fileName: string): void {
  const url = URL.createObjectURL(blob);
  saveLink(url, fileName);
  // Give the browser a turn to start the download before its blob URL
  // disappears; an immediate revoke can cancel it in some browsers.
  setTimeout(() => URL.revokeObjectURL(url), 0);
}

// Android's WebView hands HTTP downloads to DownloadManager, which accepts only
// absolute http(s) URLs. The endpoint's own Content-Disposition names the file.
function directPageDownloadUrl(page: string): string {
  const url = new URL(pageDownloadUrl(page), window.location.href);
  if (url.protocol !== "http:" && url.protocol !== "https:") {
    throw new Error("the Page download needs an HTTP origin");
  }
  return url.href;
}

// Downloads one Page's current HTML as `<title>.html`. A reader who may open
// the Page may download it, whatever the Page's ownership history says.
export async function downloadPageHtml(
  page: string,
  version: number,
  title: string,
  fetcher: typeof fetch = fetch,
): Promise<void> {
  // A direct navigation cannot inspect a 404 and fall back to the content
  // route. Older Spaces without `/download` therefore need the browser/desktop
  // Blob path below; the Android shell must run a current Space.
  if (isAndroidWebView(navigator.userAgent) && !isDesktopShell()) {
    saveLink(directPageDownloadUrl(page));
    return;
  }
  const response = await fetchPageHtml(page, version, fetcher);
  saveBlob(await response.blob(), pageDownloadName(title));
}
