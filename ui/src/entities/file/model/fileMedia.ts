// What a File is, by its media type: the safe raster set that previews inside
// the client (and keeps the browser's own menu on an image), and the kinds
// that open the isolated reader: a PDF paints the File's own inline response,
// while an Office document paints the PDF the Space converts it into.
import { spaceEndpoints } from "@/generated/endpoints";
import { documentPreviewEnabled } from "@/shared/lib/domain";

const SAFE_RASTER_MEDIA_TYPES = new Set(["image/png", "image/jpeg", "image/webp", "image/gif"]);

// Word, Excel, and PowerPoint in their legacy and Open XML formats, the six
// kinds the Space converts to PDF for the in-app preview.
const OFFICE_MEDIA_TYPES = new Set([
  "application/msword",
  "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
  "application/vnd.ms-excel",
  "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
  "application/vnd.ms-powerpoint",
  "application/vnd.openxmlformats-officedocument.presentationml.presentation",
]);
const OFFICE_EXTENSIONS = new Set(["doc", "docx", "xls", "xlsx", "ppt", "pptx"]);

function normalizedMediaType(mediaType: string | null | undefined): string | undefined {
  return mediaType?.split(";")[0]?.trim().toLowerCase();
}

// The extension a File's name records, in either letter case. A dot that only
// marks a hidden file names none.
function recordedExtension(name: string): string | undefined {
  const dot = name.lastIndexOf(".");
  if (dot <= Math.max(name.lastIndexOf("/"), name.lastIndexOf("\\")) + 1) return undefined;
  return name.slice(dot + 1).toLowerCase();
}

export type FileThumbTier = "sm" | "md";

export function fileDownloadUrl(id: string): string {
  return spaceEndpoints.filesById(id);
}

export function fileInlineUrl(id: string): string {
  return `${fileDownloadUrl(id)}?inline=1`;
}

export function fileThumbUrl(id: string, tier: FileThumbTier): string {
  return `${fileDownloadUrl(id)}?inline=1&thumb=${tier}`;
}

export function isSafeRasterImage(mediaType: string | null | undefined): boolean {
  const normalized = normalizedMediaType(mediaType);
  return normalized !== undefined && SAFE_RASTER_MEDIA_TYPES.has(normalized);
}

export function isPdfFile(mediaType: string | null | undefined): boolean {
  return normalizedMediaType(mediaType) === "application/pdf";
}

// Whether an Office document can open the in-app preview. The Office media
// type decides first; a recorded extension also stands in when the media type
// is absent or names something else.
export function isPreviewableDocument(
  mediaType: string | null | undefined,
  name: string | null | undefined = "",
): boolean {
  const normalized = normalizedMediaType(mediaType);
  if (normalized !== undefined && OFFICE_MEDIA_TYPES.has(normalized)) return true;
  const extension = recordedExtension(name ?? "");
  return extension !== undefined && OFFICE_EXTENSIONS.has(extension);
}

// Which reader a File opens on this Space, if any: a PDF keeps its own inline
// response and an Office document reads the Space's converted PDF. The media
// type settles a File that is both, so a PDF never detours through the
// conversion. A Space without a conversion engine (a Hosted one) offers no
// document reader: its Office Files keep the download or desktop open that
// work, instead of a preview that must fail.
export function fileReaderKind(
  mediaType: string | null | undefined,
  name: string | null | undefined = "",
): "pdf" | "document" | null {
  if (isPdfFile(mediaType)) return "pdf";
  return isPreviewableDocument(mediaType, name) && documentPreviewEnabled() ? "document" : null;
}
