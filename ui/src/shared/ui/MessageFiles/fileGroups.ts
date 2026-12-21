import type { FileSummary } from "@/shared/api";
import {
  documentRowTitle,
  documentTypeLabel,
  isOrdinaryDocumentMediaType,
  normalizedMediaType,
  sharedTitle,
} from "@/shared/lib/chat";
import { isAudioMediaType } from "@/shared/ui/AudioPlayer";
import { isSafeRasterImage } from "@/shared/ui/FileCard";

export { documentRowTitle, documentTypeLabel, sharedTitle };

export type MessageFileKind = "image" | "audio" | "document" | "other";

export interface FileEntry {
  id: string;
  file: FileSummary | null;
  kind: MessageFileKind;
  // An image that already failed to paint keeps its fallback card standalone.
  failedImage: boolean;
}

export type FileSegment =
  | { kind: "images"; entries: FileEntry[] }
  | { kind: "documents"; entries: FileEntry[] }
  | { kind: "audio"; entry: FileEntry }
  | { kind: "other"; entry: FileEntry };

export function isOrdinaryDocument(file: FileSummary | null | undefined): boolean {
  return file !== null && file !== undefined && isOrdinaryDocumentMediaType(file.media_type);
}

export function messageFileKind(
  file: FileSummary | null | undefined,
  failedImage = false,
): MessageFileKind {
  if (!file) return "other";
  if (isSafeRasterImage(file.media_type)) return failedImage ? "other" : "image";
  if (isAudioMediaType(file.media_type)) return "audio";
  if (isOrdinaryDocument(file)) return "document";
  return "other";
}

export function mediaTypeOf(file: FileSummary | null | undefined): string {
  return normalizedMediaType(file?.media_type);
}

// The identity a single Chat's image group folds under: the Conversation, the
// Message that owns the group, and its first image. The ImageGroup renders
// with this key, and locating a hidden image in the group reads the same key
// from the group's own data attribute — no positional or name-based lookup.
export function imageGroupKey(chatId: string, messageId: string, firstFileId: string): string {
  return `img:${chatId}:${messageId}:${firstFileId}`;
}

export function buildFileEntries(
  ids: readonly string[],
  files: Record<string, FileSummary>,
  failedImages: Readonly<Record<string, boolean>> = {},
): FileEntry[] {
  return ids.map((id) => {
    const file = files[id] ?? null;
    const failedImage = failedImages[id] === true;
    return { id, file, kind: messageFileKind(file, failedImage), failedImage };
  });
}

// Consecutive previewable images share one grid; consecutive ordinary
// documents share one list; audio and everything else stand alone. A failed
// image, an unknown/risky File, or a File whose metadata has not arrived yet
// is its own safe entry and breaks the run rather than joining a group.
export function segmentEntries(entries: readonly FileEntry[]): FileSegment[] {
  const segments: FileSegment[] = [];
  for (const entry of entries) {
    if (entry.kind === "image") {
      const last = segments[segments.length - 1];
      if (last?.kind === "images") last.entries.push(entry);
      else segments.push({ kind: "images", entries: [entry] });
      continue;
    }
    if (entry.kind === "document") {
      const last = segments[segments.length - 1];
      if (last?.kind === "documents") last.entries.push(entry);
      else segments.push({ kind: "documents", entries: [entry] });
      continue;
    }
    if (entry.kind === "audio") segments.push({ kind: "audio", entry });
    else segments.push({ kind: "other", entry });
  }
  return segments;
}

export function segmentMessageFiles(
  ids: readonly string[],
  files: Record<string, FileSummary>,
  failedImages: Readonly<Record<string, boolean>> = {},
): FileSegment[] {
  return segmentEntries(buildFileEntries(ids, files, failedImages));
}
