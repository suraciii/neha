import { describe, expect, it, vi } from "vitest";
import {
  type CopyImageDeps,
  canCopyImage,
  copyImageToClipboard,
  MAX_COPY_PIXELS,
} from "./copyImage";

function fakeClipboard() {
  const write = vi.fn(async () => undefined);
  return { write };
}

function fakeCanvas(blob: Blob | null = new Blob(["png"], { type: "image/png" })) {
  const drawImage = vi.fn();
  const canvas = {
    width: 0,
    height: 0,
    getContext: vi.fn(() => ({ drawImage })),
    toBlob: vi.fn((callback: BlobCallback) => callback(blob)),
  };
  return { canvas: canvas as unknown as HTMLCanvasElement, drawImage, raw: canvas };
}

function fakeClipboardItem() {
  return class FakeClipboardItem {
    static instances: FakeClipboardItem[] = [];
    readonly items: Record<string, string | Blob | PromiseLike<string | Blob>>;
    constructor(items: Record<string, string | Blob | PromiseLike<string | Blob>>) {
      this.items = items;
      FakeClipboardItem.instances.push(this);
    }
  };
}

function imageOf(width: number, height: number): HTMLImageElement {
  return {
    complete: true,
    naturalWidth: width,
    naturalHeight: height,
    width,
    height,
  } as unknown as HTMLImageElement;
}

describe("copyImage", () => {
  it("reports capability only when both the async clipboard and ClipboardItem exist", () => {
    const clipboard = fakeClipboard();
    const ClipboardItemCtor = fakeClipboardItem();
    expect(canCopyImage({ clipboard, ClipboardItem: ClipboardItemCtor })).toBe(true);
    expect(canCopyImage({ clipboard: null, ClipboardItem: ClipboardItemCtor })).toBe(false);
    expect(canCopyImage({ clipboard, ClipboardItem: null })).toBe(false);
    expect(
      canCopyImage({
        clipboard: { write: undefined } as unknown as Pick<Clipboard, "write">,
        ClipboardItem: ClipboardItemCtor,
      }),
    ).toBe(false);
  });

  it("returns false without capability and never draws a canvas", async () => {
    const createCanvas = vi.fn();
    await expect(
      copyImageToClipboard(
        { src: "/api/files/f1?inline=1", element: imageOf(100, 100) },
        { clipboard: null, ClipboardItem: null, createCanvas },
      ),
    ).resolves.toBe(false);
    expect(createCanvas).not.toHaveBeenCalled();
  });

  it("rejects pictures over 16 megapixels before touching the canvas", async () => {
    const clipboard = fakeClipboard();
    const ClipboardItemCtor = fakeClipboardItem();
    const createCanvas = vi.fn();
    await expect(
      copyImageToClipboard(
        { src: "/big.png", element: imageOf(4001, 4000) },
        { clipboard, ClipboardItem: ClipboardItemCtor, createCanvas },
      ),
    ).resolves.toBe(false);
    expect(createCanvas).not.toHaveBeenCalled();
    expect(clipboard.write).not.toHaveBeenCalled();
    expect(4001 * 4000).toBeGreaterThan(MAX_COPY_PIXELS);
  });

  it("draws the full image to a PNG canvas and writes it through ClipboardItem", async () => {
    const clipboard = fakeClipboard();
    const ClipboardItemCtor = fakeClipboardItem();
    const { canvas, drawImage } = fakeCanvas();
    const element = imageOf(1200, 800);
    await expect(
      copyImageToClipboard(
        { src: "/api/files/f1?inline=1", element },
        {
          clipboard,
          ClipboardItem: ClipboardItemCtor,
          createCanvas: () => canvas,
        },
      ),
    ).resolves.toBe(true);
    expect(drawImage).toHaveBeenCalledWith(element, 0, 0, 1200, 800);
    expect(clipboard.write).toHaveBeenCalledTimes(1);
    const item = ClipboardItemCtor.instances[0];
    expect(item?.items["image/png"]).toBeInstanceOf(Blob);
  });

  it("loads the source when no decoded element is available", async () => {
    const clipboard = fakeClipboard();
    const ClipboardItemCtor = fakeClipboardItem();
    const { canvas } = fakeCanvas();
    const loaded = imageOf(640, 480);
    const loadImage = vi.fn(async () => loaded);
    await expect(
      copyImageToClipboard(
        { src: "/api/files/f1?inline=1" },
        {
          clipboard,
          ClipboardItem: ClipboardItemCtor,
          createCanvas: () => canvas,
          loadImage,
        },
      ),
    ).resolves.toBe(true);
    expect(loadImage).toHaveBeenCalledWith("/api/files/f1?inline=1");
  });

  it("returns false quietly when drawing, encoding, loading, or writing fails", async () => {
    const ClipboardItemCtor = fakeClipboardItem();
    const clipboard = fakeClipboard();
    const { canvas } = fakeCanvas();
    await expect(
      copyImageToClipboard(
        { src: "/x.png", element: imageOf(10, 10) },
        {
          clipboard: { write: vi.fn(async () => Promise.reject(new Error("denied"))) },
          ClipboardItem: ClipboardItemCtor,
          createCanvas: () => canvas,
        },
      ),
    ).resolves.toBe(false);

    const noBlob = fakeCanvas(null);
    await expect(
      copyImageToClipboard(
        { src: "/x.png", element: imageOf(10, 10) },
        { clipboard, ClipboardItem: ClipboardItemCtor, createCanvas: () => noBlob.canvas },
      ),
    ).resolves.toBe(false);

    const noContext = {
      width: 0,
      height: 0,
      getContext: vi.fn(() => null),
      toBlob: vi.fn(),
    } as unknown as HTMLCanvasElement;
    await expect(
      copyImageToClipboard(
        { src: "/x.png", element: imageOf(10, 10) },
        { clipboard, ClipboardItem: ClipboardItemCtor, createCanvas: () => noContext },
      ),
    ).resolves.toBe(false);

    const deps: CopyImageDeps = {
      clipboard,
      ClipboardItem: ClipboardItemCtor,
      createCanvas: () => canvas,
      loadImage: vi.fn(async () => Promise.reject(new Error("offline"))),
    };
    await expect(copyImageToClipboard({ src: "/x.png" }, deps)).resolves.toBe(false);
  });
});
