import { cleanup, fireEvent, render, screen, within } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import { forgetShortcutLayers } from "@/shared/lib/interaction";
import FileLightbox from "./FileLightbox";

afterEach(() => {
  cleanup();
  forgetShortcutLayers();
});

function previewImage(dialog: HTMLElement): HTMLImageElement | null {
  return dialog.querySelector<HTMLImageElement>('img[aria-hidden="true"]');
}

describe("FileLightbox progressive loading", () => {
  it("shows the cached thumbnail under the full image and removes it once the full image loads", () => {
    render(() => <FileLightbox id="f1" name="photo.png" onClose={vi.fn()} />);

    const dialog = screen.getByRole("dialog");
    const full = within(dialog).getByRole("img", { name: "photo.png" });
    const preview = previewImage(dialog);

    // Primary full-res image remains first in DOM order while loading.
    expect(dialog.querySelector("img")).toBe(full);
    expect(full.getAttribute("src")).toBe("/api/files/f1?inline=1");
    expect(full.getAttribute("data-loading")).toBe("true");
    expect(preview?.getAttribute("src")).toBe("/api/files/f1?inline=1&thumb=md");

    flush(() => fireEvent.load(full));
    expect(previewImage(dialog)).toBeNull();
    expect(full.hasAttribute("data-loading")).toBe(false);
  });

  it("resets progressive preview state when stepping across gallery images", () => {
    render(() => (
      <FileLightbox
        images={[
          { id: "i1", name: "one.png" },
          { id: "i2", name: "two.png" },
        ]}
        index={0}
        onClose={vi.fn()}
      />
    ));

    const dialog = screen.getByRole("dialog");
    const first = within(dialog).getByRole("img", { name: "one.png" });
    flush(() => fireEvent.load(first));
    expect(previewImage(dialog)).toBeNull();

    flush(() => fireEvent.keyDown(document, { key: "ArrowRight" }));
    const second = within(dialog).getByRole("img", { name: "two.png" });
    expect(second.getAttribute("src")).toBe("/api/files/i2?inline=1");
    expect(previewImage(dialog)?.getAttribute("src")).toBe("/api/files/i2?inline=1&thumb=md");
    expect(second.getAttribute("data-loading")).toBe("true");
  });

  it("omits the thumbnail placeholder for custom src routes and reveals the full image if preview fails", () => {
    render(() => (
      <FileLightbox src="/api/runs/r1/actions/a1/image" name="screen.jpg" onClose={vi.fn()} />
    ));
    let dialog = screen.getByRole("dialog");
    let full = within(dialog).getByRole("img", { name: "screen.jpg" });
    expect(previewImage(dialog)).toBeNull();
    expect(full.hasAttribute("data-loading")).toBe(false);

    cleanup();
    forgetShortcutLayers();

    render(() => (
      <FileLightbox
        id="f2"
        name="photo.png"
        previewSrc="/api/files/f2?inline=1&thumb=sm"
        onClose={vi.fn()}
      />
    ));
    dialog = screen.getByRole("dialog");
    full = within(dialog).getByRole("img", { name: "photo.png" });
    const preview = previewImage(dialog);
    if (!preview) throw new Error("expected thumbnail preview image");
    expect(preview.getAttribute("src")).toBe("/api/files/f2?inline=1&thumb=sm");
    flush(() => fireEvent.error(preview));
    expect(previewImage(dialog)).toBeNull();
    expect(full.hasAttribute("data-loading")).toBe(false);
  });

  it("skips the thumbnail placeholder when the full image is already complete in cache", () => {
    const completeSpy = vi
      .spyOn(HTMLImageElement.prototype, "complete", "get")
      .mockReturnValue(true);
    const widthSpy = vi
      .spyOn(HTMLImageElement.prototype, "naturalWidth", "get")
      .mockReturnValue(1600);
    try {
      render(() => <FileLightbox id="f-cached" name="cached.png" onClose={vi.fn()} />);

      const dialog = screen.getByRole("dialog");
      const full = within(dialog).getByRole("img", { name: "cached.png" });
      expect(full.getAttribute("src")).toBe("/api/files/f-cached?inline=1");
      expect(full.hasAttribute("data-loading")).toBe(false);
      expect(previewImage(dialog)).toBeNull();
    } finally {
      completeSpy.mockRestore();
      widthSpy.mockRestore();
    }
  });

  it("remounts a fresh img when stepping from a cached slide and ignores stale events", () => {
    const completeSpy = vi
      .spyOn(HTMLImageElement.prototype, "complete", "get")
      .mockImplementation(function (this: HTMLImageElement) {
        return this.getAttribute("src") === "/api/files/cached-1?inline=1";
      });
    const widthSpy = vi
      .spyOn(HTMLImageElement.prototype, "naturalWidth", "get")
      .mockImplementation(function (this: HTMLImageElement) {
        return this.getAttribute("src") === "/api/files/cached-1?inline=1" ? 1600 : 0;
      });
    try {
      render(() => (
        <FileLightbox
          images={[
            { id: "cached-1", name: "one.png" },
            { id: "uncached-2", name: "two.png" },
          ]}
          index={0}
          onClose={vi.fn()}
        />
      ));

      const dialog = screen.getByRole("dialog");
      const first = within(dialog).getByRole("img", { name: "one.png" });
      expect(first.hasAttribute("data-loading")).toBe(false);
      expect(previewImage(dialog)).toBeNull();

      flush(() => fireEvent.keyDown(document, { key: "ArrowRight" }));

      const second = within(dialog).getByRole("img", { name: "two.png" });
      expect(second).not.toBe(first);
      expect(dialog.querySelector("img")).toBe(second);
      expect(second.getAttribute("src")).toBe("/api/files/uncached-2?inline=1");
      expect(second.getAttribute("data-loading")).toBe("true");
      expect(previewImage(dialog)?.getAttribute("src")).toBe(
        "/api/files/uncached-2?inline=1&thumb=md",
      );

      // Late load or error events from Slide 1's unmounted img must be ignored.
      flush(() => {
        fireEvent.load(first);
        fireEvent.error(first);
      });
      expect(within(dialog).getByRole("img", { name: "two.png" })).toBe(second);
      expect(second.getAttribute("data-loading")).toBe("true");
      expect(previewImage(dialog)?.getAttribute("src")).toBe(
        "/api/files/uncached-2?inline=1&thumb=md",
      );

      flush(() => fireEvent.load(second));
      expect(second.hasAttribute("data-loading")).toBe(false);
      expect(previewImage(dialog)).toBeNull();
    } finally {
      completeSpy.mockRestore();
      widthSpy.mockRestore();
    }
  });
});
