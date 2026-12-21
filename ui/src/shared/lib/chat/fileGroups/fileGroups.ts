// A Message's Files classified for reading. An ordinary document is an inert
// document type the client can list as a File row: a PDF opens the isolated
// preview and the rest download, while HTML, SVG, scripts, archives, and
// unknown types stay standalone download cards rather than joining a group.
export const ORDINARY_DOCUMENT_MEDIA_TYPES: ReadonlySet<string> = new Set([
  "application/pdf",
  "application/msword",
  "application/vnd.openxmlformats-officedocument.wordprocessingml.document",
  "application/vnd.ms-excel",
  "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet",
  "application/vnd.ms-powerpoint",
  "application/vnd.openxmlformats-officedocument.presentationml.presentation",
  "application/rtf",
  "text/rtf",
  "text/plain",
  "text/markdown",
  "text/csv",
  "text/tab-separated-values",
  "application/json",
  "application/vnd.oasis.opendocument.text",
  "application/vnd.oasis.opendocument.spreadsheet",
  "application/vnd.oasis.opendocument.presentation",
]);

export function normalizedMediaType(mediaType: string | null | undefined): string {
  return mediaType?.split(";")[0]?.trim().toLowerCase() ?? "";
}

export function isOrdinaryDocumentMediaType(mediaType: string | null | undefined): boolean {
  return ORDINARY_DOCUMENT_MEDIA_TYPES.has(normalizedMediaType(mediaType));
}

// One Message's contiguous contribution to a folded document group, in the
// order that Message carries its Files. `startIndex` is the first row's index
// inside the whole group, so a hidden row is decided by its group position
// even when two Messages carry the same File id.
export interface DocumentGroupPart {
  messageId: string;
  fileIds: string[];
  startIndex: number;
}

// What the single-Chat timeline hands the Message Files view for one folded
// document group. The key is stable across refreshes, appended Files, and
// forwarded pages because it names the Conversation, the first Message, and
// the first File rather than an index or a count.
export interface MessageDocumentGroup {
  key: string;
  chatId: string;
  firstMessageId: string;
  total: number;
  foldable: boolean;
  topic: string;
  fileIds: string[];
  parts: DocumentGroupPart[];
}

// Strictly reads a shared folder-like prefix from names shaped
// `topic · detail.ext`: every name splits on the spaced middle dot, shares one
// non-empty first segment no longer than 8 characters, and keeps a non-empty
// second segment after trimming. Anything else has no title; a common word
// stem is never cut into a fake title.
export function sharedTitle(names: readonly string[]): string {
  if (names.length < 2) return "";
  const firstParts = names.map((name) => name.split(" · "));
  const first = firstParts[0]?.[0] ?? "";
  if (first === "" || Array.from(first).length > 8) return "";
  const everyMatches = firstParts.every(
    (parts) => parts.length > 1 && parts[0] === first && (parts[1] ?? "").trim() !== "",
  );
  return everyMatches ? first : "";
}

export function stripDocumentExtension(name: string): string {
  const slash = Math.max(name.lastIndexOf("/"), name.lastIndexOf("\\"));
  const dot = name.lastIndexOf(".");
  if (dot <= slash + 1 || dot >= name.length - 1) return name;
  const extension = name.slice(dot + 1);
  if (!/^[A-Za-z0-9]{1,8}$/.test(extension)) return name;
  return name.slice(0, dot);
}

// The short label a themed document group shows: the topic prefix and file
// extension leave the visible label while the full name stays on the title,
// accessible name, and download attribute.
export function documentRowTitle(name: string, topic: string): string {
  if (topic === "" || !name.startsWith(`${topic} · `)) return name;
  const rest = name.slice(topic.length + 3);
  const short = stripDocumentExtension(rest);
  return short === "" ? name : short;
}

// The clear type label a File row reads beside its size: the recorded
// extension, then the ordinary document media type, then the media subtype.
export function documentTypeLabel(
  file: { name: string; media_type?: string | null } | null | undefined,
): string {
  const name = file?.name ?? "";
  const slash = Math.max(name.lastIndexOf("/"), name.lastIndexOf("\\"));
  const dot = name.lastIndexOf(".");
  if (dot > slash) {
    const extension = name.slice(dot + 1);
    if (/^[A-Za-z0-9]{1,8}$/.test(extension)) return extension.toUpperCase();
  }
  const type = normalizedMediaType(file?.media_type);
  switch (type) {
    case "application/pdf":
      return "PDF";
    case "application/msword":
      return "DOC";
    case "application/vnd.openxmlformats-officedocument.wordprocessingml.document":
      return "DOCX";
    case "application/vnd.ms-excel":
      return "XLS";
    case "application/vnd.openxmlformats-officedocument.spreadsheetml.sheet":
      return "XLSX";
    case "application/vnd.ms-powerpoint":
      return "PPT";
    case "application/vnd.openxmlformats-officedocument.presentationml.presentation":
      return "PPTX";
    case "application/rtf":
    case "text/rtf":
      return "RTF";
    case "text/plain":
      return "TXT";
    case "text/markdown":
      return "MD";
    case "text/csv":
      return "CSV";
    case "text/tab-separated-values":
      return "TSV";
    case "application/json":
      return "JSON";
    default: {
      const subtype = type.split("/")[1] ?? "";
      return subtype === "" ? "FILE" : subtype.toUpperCase();
    }
  }
}
