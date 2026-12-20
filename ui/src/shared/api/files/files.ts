import type { FileSummary } from "../wire";

// The largest File a Space accepts; the Space refuses anything larger.
export const MAX_FILE_LABEL = "32 MiB";

export const MAX_FILE_BYTES = 32 * 1024 * 1024;

const IMAGE_EXTENSIONS: Record<string, string> = {
  gif: "image/gif",
  jpeg: "image/jpeg",
  jpg: "image/jpeg",
  png: "image/png",
  webp: "image/webp",
};

// Reads the first bytes a browser's File carries and names the common image
// formats the browser left untyped. Unreadable bytes fall back to the suffix.
async function sniffImageType(file: File): Promise<string | null> {
  try {
    const bytes = new Uint8Array(await file.slice(0, 12).arrayBuffer());
    const png = [0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a];
    if (png.every((byte, index) => bytes[index] === byte)) return "image/png";
    if (bytes[0] === 0xff && bytes[1] === 0xd8 && bytes[2] === 0xff) return "image/jpeg";
    if (bytes[0] === 0x47 && bytes[1] === 0x49 && bytes[2] === 0x46 && bytes[3] === 0x38) {
      return "image/gif";
    }
    const riff = bytes[0] === 0x52 && bytes[1] === 0x49 && bytes[2] === 0x46 && bytes[3] === 0x46;
    const webp = bytes[8] === 0x57 && bytes[9] === 0x45 && bytes[10] === 0x42 && bytes[11] === 0x50;
    if (riff && webp) return "image/webp";
  } catch {
    // A File whose bytes cannot be read keeps its declared or suffix type.
  }
  return null;
}

function mediaTypeFromName(name: string): string | null {
  const dot = name.lastIndexOf(".");
  if (dot < 0) return null;
  return IMAGE_EXTENSIONS[name.slice(dot + 1).toLowerCase()] ?? null;
}

// The media type to send for a File.
//
// Browsers report `image/jpg` for some JPEGs and leave rare types empty or
// `application/octet-stream`; normalize the first and use the image suffix or
// magic bytes for the second so the Space and the vision path see one type.
export async function mediaTypeFor(file: File): Promise<string> {
  const declared = file.type.split(";")[0]?.trim().toLowerCase() ?? "";
  if (declared === "image/jpg") return "image/jpeg";
  if (declared !== "" && declared !== "application/octet-stream") return file.type;
  const sniffed = await sniffImageType(file);
  if (sniffed !== null) return sniffed;
  const byName = mediaTypeFromName(file.name);
  if (byName !== null) return byName;
  return file.type || "application/octet-stream";
}

// A size for a reader: 20 B, 1.5 KiB, 32 MiB.
export function formatBytes(size: number): string {
  if (size < 1024) return `${size} B`;
  const units = ["KiB", "MiB", "GiB"];
  let value = size / 1024;
  let unit = 0;
  while (value >= 1024 && unit < units.length - 1) {
    value /= 1024;
    unit += 1;
  }
  return `${value < 10 ? value.toFixed(1) : Math.round(value)} ${units[unit]}`;
}

// The Chat's Files, by identifier.
export function indexFiles(files: FileSummary[]): Record<string, FileSummary> {
  return Object.fromEntries(files.map((file) => [file.id, file]));
}
