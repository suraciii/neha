// Writes the full-resolution picture to the clipboard as a PNG when the host
// exposes the async Clipboard API. A capability the host lacks stays hidden;
// an oversized picture or a refused write returns false so the footer can say
// so quietly.

export const MAX_COPY_PIXELS = 16_000_000;

export interface CopyImageSource {
  src: string;
  /** The already-loaded full image, when the viewer has one. */
  element?: HTMLImageElement | null;
}

export type ClipboardItemConstructor = new (
  items: Record<string, string | Blob | PromiseLike<string | Blob>>,
) => unknown;

export interface CopyImageDeps {
  clipboard?: Pick<Clipboard, "write"> | null;
  ClipboardItem?: ClipboardItemConstructor | null;
  createCanvas?: () => HTMLCanvasElement;
  loadImage?: (src: string) => Promise<HTMLImageElement>;
}

function defaultClipboard(): Pick<Clipboard, "write"> | null {
  if (typeof navigator === "undefined") return null;
  const clipboard = navigator.clipboard;
  return clipboard && typeof clipboard.write === "function" ? clipboard : null;
}

function defaultClipboardItem(): ClipboardItemConstructor | null {
  return typeof ClipboardItem === "function"
    ? (ClipboardItem as unknown as ClipboardItemConstructor)
    : null;
}

/** Whether this host can copy a picture to the clipboard at all. */
export function canCopyImage(deps: CopyImageDeps = {}): boolean {
  const clipboard = deps.clipboard === undefined ? defaultClipboard() : deps.clipboard;
  const ClipboardItemCtor =
    deps.ClipboardItem === undefined ? defaultClipboardItem() : deps.ClipboardItem;
  return Boolean(clipboard && typeof clipboard.write === "function" && ClipboardItemCtor);
}

function loadImageElement(src: string): Promise<HTMLImageElement> {
  return new Promise((resolve, reject) => {
    const image = new Image();
    image.decoding = "async";
    image.onload = () => resolve(image);
    image.onerror = () => reject(new Error("image failed to load"));
    image.src = src;
  });
}

function imageDimensions(image: HTMLImageElement): { width: number; height: number } {
  const width = image.naturalWidth || image.width || 0;
  const height = image.naturalHeight || image.height || 0;
  return { width, height };
}

function canvasToPngBlob(canvas: HTMLCanvasElement): Promise<Blob | null> {
  return new Promise((resolve) => {
    canvas.toBlob((blob) => resolve(blob), "image/png");
  });
}

/**
 * Copies the full-resolution image to the clipboard as PNG. Returns false when
 * the host cannot write, the picture exceeds 16 MP, or the write is refused.
 */
export async function copyImageToClipboard(
  source: CopyImageSource,
  deps: CopyImageDeps = {},
): Promise<boolean> {
  if (!canCopyImage(deps)) return false;
  const clipboard = (deps.clipboard === undefined ? defaultClipboard() : deps.clipboard) as Pick<
    Clipboard,
    "write"
  >;
  const ClipboardItemCtor = (
    deps.ClipboardItem === undefined ? defaultClipboardItem() : deps.ClipboardItem
  ) as ClipboardItemConstructor;

  try {
    let image = source.element ?? null;
    if (!image || image.naturalWidth <= 0) {
      image = await (deps.loadImage ?? loadImageElement)(source.src);
    }
    const { width, height } = imageDimensions(image);
    if (width <= 0 || height <= 0 || width * height > MAX_COPY_PIXELS) return false;

    const canvas = deps.createCanvas ? deps.createCanvas() : document.createElement("canvas");
    canvas.width = width;
    canvas.height = height;
    const context = canvas.getContext("2d");
    if (!context) return false;
    context.drawImage(image, 0, 0, width, height);
    const blob = await canvasToPngBlob(canvas);
    if (!blob) return false;
    await clipboard.write([
      new ClipboardItemCtor({ "image/png": blob }) as unknown as ClipboardItem,
    ]);
    return true;
  } catch {
    return false;
  }
}
