// What a File is, by its media type: the safe raster set that previews inside
// the client (and keeps the browser's own menu on an image), and the PDF kind
// that opens the isolated reader.

const SAFE_RASTER_MEDIA_TYPES = new Set(["image/png", "image/jpeg", "image/webp", "image/gif"]);

function normalizedMediaType(mediaType: string | null | undefined): string | undefined {
  return mediaType?.split(";")[0]?.trim().toLowerCase();
}

export function isSafeRasterImage(mediaType: string | null | undefined): boolean {
  const normalized = normalizedMediaType(mediaType);
  return normalized !== undefined && SAFE_RASTER_MEDIA_TYPES.has(normalized);
}

export function isPdfFile(mediaType: string | null | undefined): boolean {
  return normalizedMediaType(mediaType) === "application/pdf";
}
