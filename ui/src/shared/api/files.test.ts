import { describe, expect, it } from "vitest";

import { formatBytes, mediaTypeFor } from "./files";

describe("files", () => {
  it("formats a size the way a reader expects", () => {
    expect(formatBytes(0)).toBe("0 B");
    expect(formatBytes(20)).toBe("20 B");
    expect(formatBytes(1536)).toBe("1.5 KiB");
    expect(formatBytes(32 * 1024 * 1024)).toBe("32 MiB");
    expect(formatBytes(1.5 * 1024 * 1024 * 1024)).toBe("1.5 GiB");
  });

  it("keeps the browser's type and names the rest as opaque bytes", async () => {
    const typed = new File(["x"], "a.txt", { type: "text/plain" });
    const untyped = new File(["x"], "main.rs");
    expect(await mediaTypeFor(typed)).toBe("text/plain");
    expect(await mediaTypeFor(untyped)).toBe("application/octet-stream");
  });

  it("normalizes JPEG and identifies untyped images by suffix or magic bytes", async () => {
    expect(await mediaTypeFor(new File(["x"], "photo.jpg", { type: "image/jpg" }))).toBe(
      "image/jpeg",
    );
    expect(await mediaTypeFor(new File(["x"], "photo.png"))).toBe("image/png");
    expect(
      await mediaTypeFor(new File(["x"], "photo.JPEG", { type: "application/octet-stream" })),
    ).toBe("image/jpeg");

    const png = new Uint8Array([0x89, 0x50, 0x4e, 0x47, 0x0d, 0x0a, 0x1a, 0x0a, 0, 0, 0, 0]);
    const jpeg = new Uint8Array([0xff, 0xd8, 0xff, 0xe0, 0, 0, 0, 0, 0, 0, 0, 0]);
    const gif = new Uint8Array([0x47, 0x49, 0x46, 0x38, 0x39, 0x61, 0, 0, 0, 0, 0, 0]);
    const webp = new Uint8Array([0x52, 0x49, 0x46, 0x46, 0, 0, 0, 0, 0x57, 0x45, 0x42, 0x50]);
    expect(await mediaTypeFor(new File([png], "upload", { type: "" }))).toBe("image/png");
    expect(
      await mediaTypeFor(new File([jpeg], "upload.bin", { type: "application/octet-stream" })),
    ).toBe("image/jpeg");
    expect(await mediaTypeFor(new File([gif], "upload", { type: "" }))).toBe("image/gif");
    expect(
      await mediaTypeFor(new File([webp], "upload", { type: "application/octet-stream" })),
    ).toBe("image/webp");

    expect(await mediaTypeFor(new File(["plain"], "notes", { type: "" }))).toBe(
      "application/octet-stream",
    );
  });
});
