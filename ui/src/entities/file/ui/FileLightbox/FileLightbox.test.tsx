import { cleanup, fireEvent, render, screen, waitFor, within } from "@solidjs/testing-library";
import { createSignal, flush, Show } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";
import {
  closeShortcutLayer,
  forgetShortcutLayers,
  modalStackDepth,
} from "@/shared/lib/interaction";
import DialogShell from "@/shared/ui/DialogShell";
import { stubMatchMedia } from "@/test/browserEnv";
import FileLightbox from "./FileLightbox";

afterEach(() => {
  cleanup();
  forgetShortcutLayers();
});

function previewImage(dialog: HTMLElement): HTMLImageElement | null {
  return dialog.querySelector<HTMLImageElement>('img[aria-hidden="true"]');
}

function spinnerMark(dialog: HTMLElement): Element | null {
  return dialog.querySelector('span[aria-hidden="true"]');
}

describe("FileLightbox progressive loading", () => {
  it("registers one modal layer while mounted and releases it on unmount", () => {
    const view = render(() => <FileLightbox id="f1" name="photo.png" onClose={vi.fn()} />);
    expect(modalStackDepth()).toBe(1);
    view.unmount();
    flush();
    expect(modalStackDepth()).toBe(0);
  });

  it("shows the cached thumbnail under the full image and removes it once the full image loads", () => {
    render(() => <FileLightbox id="f1" name="photo.png" onClose={vi.fn()} />);

    const dialog = screen.getByRole("dialog");
    const full = within(dialog).getByRole("img", { name: "photo.png" });
    const preview = previewImage(dialog);

    // Primary full-res image remains first in DOM order while loading.
    expect(dialog.querySelector("img")).toBe(full);
    expect(full.getAttribute("src")).toBe("/api/files/f1?inline=1");
    expect(full.getAttribute("data-loading")).toBe("true");
    expect(full.getAttribute("draggable")).toBe("false");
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

  it("waits for image.decode before revealing the full image and drops a stale decode", async () => {
    const resolvers: Array<() => void> = [];
    Object.defineProperty(HTMLImageElement.prototype, "decode", {
      configurable: true,
      value: vi.fn(
        () =>
          new Promise<void>((resolve) => {
            resolvers.push(resolve);
          }),
      ),
    });
    try {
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
      expect(previewImage(dialog)?.getAttribute("src")).toBe("/api/files/i1?inline=1&thumb=md");
      flush(() => fireEvent.load(first));
      expect(resolvers).toHaveLength(1);
      expect(first.getAttribute("data-loading")).toBe("true");
      expect(previewImage(dialog)).not.toBeNull();

      // Moving to the next slide invalidates the pending decode of the first.
      flush(() => fireEvent.keyDown(document, { key: "ArrowRight" }));
      const second = within(dialog).getByRole("img", { name: "two.png" });
      resolvers[0]?.();
      await Promise.resolve();
      await Promise.resolve();
      flush();
      expect(second.getAttribute("data-loading")).toBe("true");
      expect(previewImage(dialog)?.getAttribute("src")).toBe("/api/files/i2?inline=1&thumb=md");

      flush(() => fireEvent.load(second));
      expect(resolvers).toHaveLength(2);
      resolvers[1]?.();
      await waitFor(() => expect(second.hasAttribute("data-loading")).toBe(false));
      expect(previewImage(dialog)).toBeNull();
    } finally {
      Reflect.deleteProperty(HTMLImageElement.prototype, "decode");
    }
  });

  it("stacks above another modal, yields the keyboard back, and closes first on Escape", async () => {
    const [underOpen, setUnderOpen] = createSignal(true);
    const [lightboxOpen, setLightboxOpen] = createSignal(false);
    const onUnderClose = vi.fn();
    render(() => (
      <>
        <Show when={underOpen()}>
          <DialogShell
            title="Task"
            closeLabel="Close task"
            inertSiblings
            onClose={() => {
              onUnderClose();
              setUnderOpen(false);
            }}
          >
            <button type="button" onClick={() => setLightboxOpen(true)}>
              Open file
            </button>
          </DialogShell>
        </Show>
        <Show when={lightboxOpen()}>
          <FileLightbox id="f1" name="photo.png" onClose={() => setLightboxOpen(false)} />
        </Show>
      </>
    ));

    const openButton = screen.getByRole<HTMLButtonElement>("button", { name: "Open file" });
    openButton.focus();
    flush(() => fireEvent.click(openButton));
    await waitFor(() => expect(document.querySelectorAll('[role="dialog"]')).toHaveLength(2));
    const dialogs = [...document.querySelectorAll<HTMLElement>('[role="dialog"]')];
    const taskDialog = dialogs[0];
    const lightboxDialog = dialogs[1];
    const taskLayer = taskDialog?.parentElement;
    const lightboxLayer = lightboxDialog?.parentElement;
    if (!taskDialog || !lightboxDialog || !taskLayer || !lightboxLayer) {
      throw new Error("expected both dialog layers");
    }
    expect(taskLayer.inert).toBe(true);
    expect(lightboxLayer.inert).not.toBe(true);

    const close = within(lightboxDialog).getByRole<HTMLButtonElement>("button", {
      name: "Close image",
    });
    const download = within(lightboxDialog).getByRole<HTMLElement>("link");
    await waitFor(() => expect(document.activeElement).toBe(close));
    download.focus();
    flush(() => fireEvent.keyDown(download, { key: "Tab" }));
    expect(document.activeElement).toBe(close);
    expect(taskLayer.contains(document.activeElement)).toBe(false);

    // Escape closes the lightbox alone and gives the keyboard back to the
    // dialog underneath, whose layer is usable again.
    flush(() => expect(closeShortcutLayer()).toBe(true));
    await waitFor(() => expect(lightboxLayer.isConnected).toBe(false));
    expect(taskLayer.inert).toBe(false);
    expect(taskDialog.isConnected).toBe(true);
    expect(document.activeElement).toBe(openButton);

    flush(() => expect(closeShortcutLayer()).toBe(true));
    expect(onUnderClose).toHaveBeenCalledTimes(1);
  });
});

describe("FileLightbox v2 viewer", () => {
  it("offers only Remove in draft mode and steps before removing the current index", async () => {
    const onRemove = vi.fn();
    const onClose = vi.fn();
    render(() => (
      <FileLightbox
        mode="draft"
        images={[
          { id: "d1", name: "one.png", src: "blob:one" },
          { id: "d2", name: "two.png", src: "blob:two" },
          { id: "d3", name: "three.png", src: "blob:three" },
        ]}
        index={0}
        onRemove={onRemove}
        onClose={onClose}
      />
    ));
    const dialog = screen.getByRole("dialog");
    expect(within(dialog).queryByRole("link")).toBeNull();
    expect(within(dialog).queryByRole("button", { name: "Copy image" })).toBeNull();
    flush(() => fireEvent.keyDown(document, { key: "ArrowRight" }));
    expect(within(dialog).getByText("2 of 3")).toBeTruthy();
    flush(() => fireEvent.click(within(dialog).getByRole("button", { name: "Remove" })));
    expect(onRemove).toHaveBeenCalledWith(1);
    expect(onClose).not.toHaveBeenCalled();
  });

  it("shows a caption and keeps the preview when the full image fails, with retry", async () => {
    render(() => (
      <FileLightbox
        images={[
          { id: "f1", name: "photo.png", caption: "North shore at dawn" },
          { id: "f2", name: "other.png" },
        ]}
        index={0}
        onClose={vi.fn()}
      />
    ));
    const dialog = screen.getByRole("dialog");
    expect(within(dialog).getByText("North shore at dawn")).toBeTruthy();
    const full = within(dialog).getByRole("img", { name: "photo.png" });
    flush(() => fireEvent.error(full));
    expect(previewImage(dialog)?.getAttribute("src")).toBe("/api/files/f1?inline=1&thumb=md");
    const note = within(dialog).getByRole("status");
    expect(note.textContent).toContain("Full image failed to load. Showing preview.");
    const retry = within(note).getByRole("button", { name: "Retry" });
    flush(() => fireEvent.click(retry));
    expect(within(dialog).queryByRole("status")).toBeNull();
    const remounted = within(dialog).getByRole("img", { name: "photo.png" });
    expect(remounted).not.toBe(full);

    // Both fail: a centered message, retry, and the download stay available.
    flush(() => {
      fireEvent.error(within(dialog).getByRole("img", { name: "photo.png" }));
      const preview = previewImage(dialog);
      if (preview) fireEvent.error(preview);
    });
    const broken = within(dialog).getByRole("status");
    expect(broken.textContent).toContain("Could not load image.");
    expect(within(dialog).getByRole("button", { name: "Retry" })).toBeTruthy();
    expect(within(dialog).getByRole("link")).toBeTruthy();
    expect(within(dialog).queryByRole("img", { name: "photo.png" })).toBeNull();
    expect(previewImage(dialog)).toBeNull();
    flush(() => fireEvent.click(within(dialog).getByRole("button", { name: "Retry" })));
    expect(within(dialog).getByRole("img", { name: "photo.png" })).toBeTruthy();
  });

  it("shows the quiet spinner only after 400ms while the preview waits for the full image", () => {
    vi.useFakeTimers();
    try {
      render(() => <FileLightbox id="f1" name="photo.png" onClose={vi.fn()} />);
      const dialog = screen.getByRole("dialog");
      expect(spinnerMark(dialog)).toBeNull();
      flush(() => vi.advanceTimersByTime(399));
      expect(spinnerMark(dialog)).toBeNull();
      flush(() => vi.advanceTimersByTime(1));
      expect(spinnerMark(dialog)).toBeTruthy();
      const full = within(dialog).getByRole("img", { name: "photo.png" });
      flush(() => fireEvent.load(full));
      expect(spinnerMark(dialog)).toBeNull();
    } finally {
      vi.useRealTimers();
    }
  });

  it("handles keyboard zoom, fit, actual size, and gallery stepping", () => {
    const widthSpy = vi
      .spyOn(HTMLImageElement.prototype, "naturalWidth", "get")
      .mockReturnValue(1600);
    const heightSpy = vi
      .spyOn(HTMLImageElement.prototype, "naturalHeight", "get")
      .mockReturnValue(1000);
    try {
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
      const full = within(dialog).getByRole("img", { name: "one.png" });
      flush(() => fireEvent.load(full));
      const level = () =>
        within(dialog).getByRole<HTMLButtonElement>("button", {
          name: /size|Fit to screen/,
        });
      expect(level().textContent).toBe("100%");
      flush(() => fireEvent.keyDown(document, { key: "+" }));
      expect(level().textContent).toBe("135%");
      flush(() => fireEvent.keyDown(document, { key: "0" }));
      expect(level().textContent).toBe("100%");
      flush(() => fireEvent.keyDown(document, { key: "1" }));
      expect(level().textContent).toBe("220%");
      flush(() => fireEvent.keyDown(document, { key: "1" }));
      expect(level().textContent).toBe("100%");
      flush(() => fireEvent.keyDown(document, { key: "ArrowRight" }));
      expect(within(dialog).getByText("2 of 2")).toBeTruthy();
      flush(() => fireEvent.keyDown(document, { key: "[" }));
      expect(within(dialog).getByText("1 of 2")).toBeTruthy();
    } finally {
      widthSpy.mockRestore();
      heightSpy.mockRestore();
    }
  });

  it("pushes one history step on a phone and swaps the filmstrip for the reset pill when zoomed", async () => {
    stubMatchMedia({ width: 390 });
    history.replaceState({ chat: "h1" }, "");
    const push = vi.spyOn(history, "pushState");
    const onClose = vi.fn();
    const widthSpy = vi
      .spyOn(HTMLImageElement.prototype, "naturalWidth", "get")
      .mockReturnValue(1600);
    const heightSpy = vi
      .spyOn(HTMLImageElement.prototype, "naturalHeight", "get")
      .mockReturnValue(1000);
    try {
      render(() => (
        <FileLightbox
          images={[
            { id: "i1", name: "one.png" },
            { id: "i2", name: "two.png" },
          ]}
          index={0}
          onClose={onClose}
        />
      ));
      const dialog = screen.getByRole("dialog");
      flush(() => fireEvent.load(within(dialog).getByRole("img", { name: "one.png" })));
      await waitFor(() => expect(history.state?.nehaFileLightbox).toBe(true));
      expect(push).toHaveBeenCalledTimes(1);
      expect(within(dialog).queryByRole("button", { name: "Zoom in" })).toBeNull();
      const root = screen.getByRole("dialog").parentElement;
      expect(root?.classList.contains("file-lightbox--zoomed")).toBe(false);
      flush(() => fireEvent.keyDown(document, { key: "+" }));
      expect(root?.classList.contains("file-lightbox--zoomed")).toBe(true);
      const reset = within(dialog).getByRole("button", { name: "Fit to screen" });
      expect(reset.textContent).toBe("1.4× · Reset");
      flush(() => fireEvent.click(reset));
      expect(root?.classList.contains("file-lightbox--zoomed")).toBe(false);
      flush(() => expect(closeShortcutLayer()).toBe(true));
      await waitFor(() => expect(onClose).toHaveBeenCalledTimes(1));
      await waitFor(() => expect(history.state?.nehaFileLightbox).toBeUndefined());
      expect(history.state).toEqual({ chat: "h1" });
    } finally {
      push.mockRestore();
      widthSpy.mockRestore();
      heightSpy.mockRestore();
    }
  });

  it("keeps the desktop image context menu native and suppresses it on a phone", () => {
    render(() => <FileLightbox id="f1" name="photo.png" onClose={vi.fn()} />);
    const desktopDialog = screen.getByRole("dialog");
    const desktopImage = within(desktopDialog).getByRole("img", { name: "photo.png" });
    const desktopMenu = new MouseEvent("contextmenu", {
      bubbles: true,
      cancelable: true,
      button: 2,
    });
    flush(() => desktopImage.dispatchEvent(desktopMenu));
    expect(desktopMenu.defaultPrevented).toBe(false);

    cleanup();
    forgetShortcutLayers();
    stubMatchMedia({ width: 390 });
    render(() => <FileLightbox id="f1" name="photo.png" onClose={vi.fn()} />);
    const phoneDialog = screen.getByRole("dialog");
    const phoneImage = within(phoneDialog).getByRole("img", { name: "photo.png" });
    const phoneMenu = new MouseEvent("contextmenu", {
      bubbles: true,
      cancelable: true,
      button: 2,
    });
    flush(() => phoneImage.dispatchEvent(phoneMenu));
    expect(phoneMenu.defaultPrevented).toBe(true);
  });

  it("does not push its own history step when the caller owns the File overlay step", () => {
    stubMatchMedia({ width: 390 });
    history.replaceState({ chat: "h1" }, "");
    const push = vi.spyOn(history, "pushState");
    try {
      render(() => <FileLightbox id="f1" name="photo.png" ownHistory={false} onClose={vi.fn()} />);
      expect(screen.getByRole("dialog")).toBeTruthy();
      expect(push).not.toHaveBeenCalled();
      expect(history.state).toEqual({ chat: "h1" });
    } finally {
      push.mockRestore();
    }
  });

  it("copies the image and shows a check for two seconds, or a quiet footer failure", async () => {
    const widthSpy = vi
      .spyOn(HTMLImageElement.prototype, "naturalWidth", "get")
      .mockReturnValue(100);
    const heightSpy = vi
      .spyOn(HTMLImageElement.prototype, "naturalHeight", "get")
      .mockReturnValue(100);
    const drawImage = vi.fn();
    const contextSpy = vi
      .spyOn(HTMLCanvasElement.prototype, "getContext")
      .mockReturnValue({ drawImage } as unknown as CanvasRenderingContext2D);
    const blobSpy = vi
      .spyOn(HTMLCanvasElement.prototype, "toBlob")
      .mockImplementation((callback: BlobCallback) =>
        callback(new Blob(["png"], { type: "image/png" })),
      );
    const previousClipboard = Object.getOwnPropertyDescriptor(navigator, "clipboard");
    const previousItem = Object.getOwnPropertyDescriptor(globalThis, "ClipboardItem");
    const write = vi.fn(async () => undefined);
    class FakeClipboardItem {
      constructor(readonly items: Record<string, Blob>) {}
    }
    Object.defineProperty(navigator, "clipboard", {
      configurable: true,
      value: { write },
    });
    Object.defineProperty(globalThis, "ClipboardItem", {
      configurable: true,
      value: FakeClipboardItem,
    });
    try {
      render(() => <FileLightbox id="f1" name="photo.png" onClose={vi.fn()} />);
      const dialog = screen.getByRole("dialog");
      flush(() => fireEvent.load(within(dialog).getByRole("img", { name: "photo.png" })));
      const copy = within(dialog).getByRole("button", { name: "Copy image" });
      flush(() => fireEvent.click(copy));
      await waitFor(() => expect(write).toHaveBeenCalledTimes(1));
      await waitFor(() =>
        expect(within(dialog).getByRole("button", { name: "Copied" })).toBeTruthy(),
      );
      expect(drawImage).toHaveBeenCalled();
      expect(within(dialog).queryByText("Could not copy image")).toBeNull();
    } finally {
      contextSpy.mockRestore();
      blobSpy.mockRestore();
      widthSpy.mockRestore();
      heightSpy.mockRestore();
      if (previousClipboard) Object.defineProperty(navigator, "clipboard", previousClipboard);
      else Reflect.deleteProperty(navigator, "clipboard");
      if (previousItem) Object.defineProperty(globalThis, "ClipboardItem", previousItem);
      else Reflect.deleteProperty(globalThis, "ClipboardItem");
    }
  });

  it("reports a quiet footer failure when copying is refused and hides copy without capability", async () => {
    const widthSpy = vi
      .spyOn(HTMLImageElement.prototype, "naturalWidth", "get")
      .mockReturnValue(100);
    const heightSpy = vi
      .spyOn(HTMLImageElement.prototype, "naturalHeight", "get")
      .mockReturnValue(100);
    const previousClipboard = Object.getOwnPropertyDescriptor(navigator, "clipboard");
    const previousItem = Object.getOwnPropertyDescriptor(globalThis, "ClipboardItem");
    class FakeClipboardItem {
      constructor(readonly items: Record<string, Blob>) {}
    }
    Object.defineProperty(navigator, "clipboard", {
      configurable: true,
      value: { write: vi.fn(async () => Promise.reject(new Error("denied"))) },
    });
    Object.defineProperty(globalThis, "ClipboardItem", {
      configurable: true,
      value: FakeClipboardItem,
    });
    try {
      render(() => <FileLightbox id="f1" name="photo.png" onClose={vi.fn()} />);
      const dialog = screen.getByRole("dialog");
      flush(() => fireEvent.load(within(dialog).getByRole("img", { name: "photo.png" })));
      flush(() => fireEvent.click(within(dialog).getByRole("button", { name: "Copy image" })));
      await waitFor(() =>
        expect(within(dialog).getByRole("status").textContent).toBe("Could not copy image"),
      );
      expect(within(dialog).getByRole("button", { name: "Copy image" })).toBeTruthy();

      cleanup();
      forgetShortcutLayers();
      Object.defineProperty(navigator, "clipboard", { configurable: true, value: undefined });
      render(() => <FileLightbox id="f1" name="photo.png" onClose={vi.fn()} />);
      expect(screen.queryByRole("button", { name: "Copy image" })).toBeNull();
    } finally {
      widthSpy.mockRestore();
      heightSpy.mockRestore();
      if (previousClipboard) Object.defineProperty(navigator, "clipboard", previousClipboard);
      else Reflect.deleteProperty(navigator, "clipboard");
      if (previousItem) Object.defineProperty(globalThis, "ClipboardItem", previousItem);
      else Reflect.deleteProperty(globalThis, "ClipboardItem");
    }
  });
});
