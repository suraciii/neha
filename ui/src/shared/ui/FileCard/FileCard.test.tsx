import { cleanup, fireEvent, render, screen, waitFor } from "@solidjs/testing-library";
import { createSignal, flush, onCleanup } from "solid-js";
import { afterEach, beforeEach, describe, expect, it } from "vitest";
import type { FileSummary } from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import { closeShortcutLayer, forgetShortcutLayers, shortcutFor } from "@/shared/lib/shortcuts";
import { fileOf } from "@/test/fakeSpace";
import FileCard from "./FileCard";

function image(mediaType = "image/png"): FileSummary {
  return fileOf({ name: "photo.png", media_type: mediaType, size: 2048 });
}

function renderCard(file: FileSummary | null = image()) {
  // The shell owns one shortcut listener. Keep the same dispatch path so the
  // lightbox is tested against the client's real Escape layer.
  const onKeyDown = (event: KeyboardEvent) => {
    const press = shortcutFor(event);
    if (press?.id !== "escape" || event.defaultPrevented) return;
    if (closeShortcutLayer()) event.preventDefault();
  };
  document.addEventListener("keydown", onKeyDown);
  return render(() => {
    onCleanup(() => document.removeEventListener("keydown", onKeyDown));
    return <FileCard id="f1" file={file} />;
  });
}

function element<T extends Element>(container: HTMLElement, selector: string): T {
  const found = container.querySelector<T>(selector);
  if (!found) throw new Error(`no ${selector} in the view`);
  return found;
}

function openLightbox(view: ReturnType<typeof renderCard>, keyboard = false): HTMLButtonElement {
  const trigger = element<HTMLButtonElement>(view.container, ".file-card__preview");
  if (keyboard) {
    // Browsers turn Enter on a button into a click; jsdom leaves that native
    // default to the browser, so the test sends the resulting click itself.
    fireEvent.keyDown(trigger, { key: "Enter" });
    fireEvent.click(trigger, { detail: 0 });
  } else {
    fireEvent.click(trigger, { detail: 1 });
  }
  return trigger;
}

beforeEach(() => setLocale("en-US"));

afterEach(() => {
  cleanup();
  forgetShortcutLayers();
});

describe("FileCard", () => {
  it.each(["image/png", "IMAGE/JPEG; charset=binary", " image/webp ; q=1", "image/gif; foo=bar"])(
    "previews the safe raster media type %s",
    (mediaType) => {
      const view = renderCard(image(mediaType));
      const preview = element<HTMLImageElement>(view.container, "img");
      expect(preview.getAttribute("src")).toBe("/api/files/f1?inline=1");
      expect(preview.alt).toBe("photo.png");
      expect(preview.getAttribute("loading")).toBe("lazy");
      expect(preview.getAttribute("decoding")).toBe("async");

      const download = element<HTMLAnchorElement>(view.container, "a[download]");
      expect(download.getAttribute("href")).toBe("/api/files/f1");
      expect(download.download).toBe("photo.png");
      expect(download.getAttribute("aria-label")).toBe("Download photo.png");
      expect(view.container.textContent).toContain("photo.png");
      expect(view.container.textContent).toContain("2.0 KiB");
    },
  );

  it.each(["image/svg+xml", "application/pdf", "image/pngx", "image/jpeg2000"])(
    "keeps %s as a download-only card",
    (mediaType) => {
      const view = renderCard(fileOf({ name: "report.pdf", media_type: mediaType, size: 2048 }));
      expect(view.container.querySelector("img")).toBeNull();
      const card = element<HTMLAnchorElement>(view.container, ".file-card");
      expect(card.getAttribute("href")).toBe("/api/files/f1");
      expect(card.download).toBe("report.pdf");
      expect(card.textContent).toContain("report.pdf");
      expect(card.textContent).toContain("2.0 KiB");
    },
  );

  it("keeps a download-only card while the File metadata is pending", () => {
    const view = renderCard(null);
    expect(view.container.querySelector("img")).toBeNull();
    const card = element<HTMLAnchorElement>(view.container, ".file-card");
    expect(card.getAttribute("href")).toBe("/api/files/f1");
    expect(card.download).toBe("f1");
    expect(card.getAttribute("aria-label")).toBe("Download f1");
    expect(card.textContent).toContain("f1");
    expect(card.textContent).not.toContain("2.0 KiB");
  });

  it("falls back to the download card when the preview cannot load", () => {
    const view = renderCard(image());
    const preview = element<HTMLImageElement>(view.container, "img");
    flush(() => fireEvent.error(preview));
    expect(view.container.querySelector("img")).toBeNull();
    const card = element<HTMLAnchorElement>(view.container, ".file-card");
    expect(card.getAttribute("href")).toBe("/api/files/f1");
    expect(card.textContent).toContain("photo.png");
    expect(card.textContent).toContain("2.0 KiB");
  });

  it("shows the preview again when the card switches to another File id", () => {
    const [id, setId] = createSignal("f1");
    const view = render(() => <FileCard id={id()} file={image()} />);
    const first = element<HTMLImageElement>(view.container, "img");
    flush(() => fireEvent.error(first));
    expect(view.container.querySelector("img")).toBeNull();

    flush(() => setId("f2"));
    const next = element<HTMLImageElement>(view.container, "img");
    expect(next.getAttribute("src")).toBe("/api/files/f2?inline=1");
  });

  it.each([
    ["pointer", false],
    ["keyboard", true],
  ] as const)("opens the original image from the %s", async (_input, keyboard) => {
    const view = renderCard(image());
    const trigger = openLightbox(view, keyboard);
    await waitFor(() =>
      expect(document.activeElement).toBe(element(view.baseElement, ".dialog__close")),
    );

    const dialog = screen.getByRole("dialog");
    expect(dialog.getAttribute("aria-modal")).toBe("true");
    const original = element<HTMLImageElement>(dialog, "img");
    expect(original.getAttribute("src")).toBe("/api/files/f1?inline=1");
    expect(original.alt).toBe("photo.png");
    const download = element<HTMLAnchorElement>(dialog, "a[download]");
    expect(download.getAttribute("href")).toBe("/api/files/f1");
    expect(download.download).toBe("photo.png");
    expect(download.textContent).toContain("Download photo.png");

    fireEvent.pointerDown(dialog);
    expect(view.baseElement.querySelector('[role="dialog"]')).not.toBeNull();
    expect(trigger.isConnected).toBe(true);

    flush(() => fireEvent.keyDown(document, { key: "Escape" }));
    await waitFor(() => expect(document.activeElement).toBe(trigger));
    // Only the first focus return after a pointer click suppresses the ring.
    expect(trigger.hasAttribute("data-pointer-return")).toBe(!keyboard);
    flush(() => element<HTMLAnchorElement>(view.container, "a[download]").focus());
    flush(() => trigger.focus());
    expect(trigger.hasAttribute("data-pointer-return")).toBe(false);
  });

  it("traps Tab and closes on Escape with focus back on the preview", async () => {
    const view = renderCard(image());
    const trigger = openLightbox(view);
    await waitFor(() =>
      expect(document.activeElement).toBe(element(view.baseElement, ".dialog__close")),
    );
    const close = element<HTMLButtonElement>(view.baseElement, ".dialog__close");
    const download = element<HTMLAnchorElement>(view.baseElement, ".file-lightbox__download");

    download.focus();
    flush(() => fireEvent.keyDown(download, { key: "Tab" }));
    expect(document.activeElement).toBe(close);
    close.focus();
    flush(() => fireEvent.keyDown(close, { key: "Tab", shiftKey: true }));
    expect(document.activeElement).toBe(download);

    flush(() => fireEvent.keyDown(document, { key: "Escape" }));
    await waitFor(() => expect(view.baseElement.querySelector('[role="dialog"]')).toBeNull());
    await waitFor(() => expect(document.activeElement).toBe(trigger));
  });

  it("closes from Close and from a press on the scrim", async () => {
    const view = renderCard(image());
    const firstTrigger = openLightbox(view);
    await waitFor(() =>
      expect(document.activeElement).toBe(element(view.baseElement, ".dialog__close")),
    );
    fireEvent.click(element(view.baseElement, ".dialog__close"));
    await waitFor(() => expect(view.baseElement.querySelector('[role="dialog"]')).toBeNull());
    await waitFor(() => expect(document.activeElement).toBe(firstTrigger));

    const secondTrigger = openLightbox(view);
    await waitFor(() =>
      expect(document.activeElement).toBe(element(view.baseElement, ".dialog__close")),
    );
    fireEvent.pointerDown(element(view.baseElement, ".dialog-layer"));
    await waitFor(() => expect(view.baseElement.querySelector('[role="dialog"]')).toBeNull());
    await waitFor(() => expect(document.activeElement).toBe(secondTrigger));
  });
});
