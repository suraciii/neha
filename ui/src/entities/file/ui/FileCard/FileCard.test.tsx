import { cleanup, fireEvent, render, screen, waitFor, within } from "@solidjs/testing-library";
import type { JSX } from "@solidjs/web";
import { createSignal, flush, onCleanup } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { FileSummary } from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import { closeShortcutLayer, forgetShortcutLayers, shortcutFor } from "@/shared/lib/interaction";
import { declValue, findFlatRules } from "@/test/cssAudit";
import {
  blobUrls,
  convertedPdf,
  forgetBlobUrls,
  spaceConvertsDocuments,
} from "@/test/documentPreview";
import { fileOf } from "@/test/fakeSpace";
import FileCard from "./FileCard";

function image(mediaType = "image/png"): FileSummary {
  return fileOf({ name: "photo.png", media_type: mediaType, size: 2048 });
}

const docx = "application/vnd.openxmlformats-officedocument.wordprocessingml.document";

// The Space answers the Office preview with the converted PDF and no
// substituted font, so the cases reach the frame.
function officePreview() {
  return {
    fetch: vi.spyOn(globalThis, "fetch").mockResolvedValue(convertedPdf()),
    blobs: blobUrls(),
  };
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

// The Blob URL functions and the Space's document capability are module
// state; every case leaves them as it found them.
afterEach(() => {
  forgetBlobUrls();
  spaceConvertsDocuments(undefined);
});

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

  it.each(["image/svg+xml", "image/pngx", "image/jpeg2000"])(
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

  it("opens a PDF from its card and closes the isolated preview", async () => {
    const view = renderCard(fileOf({ name: "report.pdf", media_type: "application/pdf" }));
    expect(view.container.querySelector("img")).toBeNull();
    const trigger = element<HTMLButtonElement>(view.container, ".file-card__open");
    expect(trigger.getAttribute("aria-label")).toBe("View PDF report.pdf");
    fireEvent.click(trigger, { detail: 1 });
    const dialog = await waitFor(() => screen.getByRole("dialog"));
    const frame = element<HTMLIFrameElement>(dialog, "iframe");
    expect(frame.getAttribute("src")).toBe("/api/files/f1?inline=1");
    expect(frame.getAttribute("title")).toBe("report.pdf");
    const download = element<HTMLAnchorElement>(dialog, "a[download]");
    expect(download.getAttribute("href")).toBe("/api/files/f1");
    expect(download.download).toBe("report.pdf");

    flush(() => fireEvent.keyDown(document, { key: "Escape" }));
    await waitFor(() => expect(view.baseElement.querySelector('[role="dialog"]')).toBeNull());
    await waitFor(() => expect(document.activeElement).toBe(trigger));
  });

  it("offers the download fallback when a PDF preview fails", async () => {
    const view = renderCard(fileOf({ name: "report.pdf", media_type: "application/pdf" }));
    fireEvent.click(element<HTMLButtonElement>(view.container, ".file-card__open"), { detail: 1 });
    const dialog = await waitFor(() => screen.getByRole("dialog"));
    flush(() => fireEvent.error(element<HTMLIFrameElement>(dialog, "iframe")));
    expect(dialog.textContent).toContain("This preview cannot be shown");
    expect(element<HTMLAnchorElement>(dialog, "a[download]").getAttribute("href")).toBe(
      "/api/files/f1",
    );
  });

  it.each([
    ["application/octet-stream", "budget.XLSX"],
    ["APPLICATION/VND.MS-EXCEL; charset=binary", "ledger"],
  ])("opens %s %s through the converted-document preview", async (mediaType, name) => {
    const { blobs } = officePreview();
    const view = renderCard(fileOf({ name, media_type: mediaType, size: 2048 }));
    expect(view.container.querySelector("img")).toBeNull();
    const trigger = element<HTMLButtonElement>(view.container, ".file-card__open");
    expect(trigger.getAttribute("aria-label")).toBe(`View document ${name}`);
    fireEvent.click(trigger, { detail: 1 });
    const dialog = await waitFor(() => screen.getByRole("dialog"));
    await waitFor(() =>
      expect(element<HTMLIFrameElement>(dialog, "iframe").getAttribute("src")).toBe("blob:1"),
    );
    expect(dialog.querySelector(".pdf-preview__fonts")).toBeNull();
    // The converted preview never replaces the File's own download.
    expect(element<HTMLAnchorElement>(view.container, "a[download]").download).toBe(name);
    expect(blobs.create).toHaveBeenCalledTimes(1);
  });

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
    expect(download.getAttribute("aria-label")).toBe("Download photo.png");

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

describe("FileCard on the desktop shell", () => {
  afterEach(() => {
    cleanup();
    forgetShortcutLayers();
    Reflect.deleteProperty(window, "nehaDesktop");
  });

  // The shell stub answers the way the main process does: `{ ok: true }`
  // unless the case needs a reveal, a refusal, or a dismissal.
  function desktopShell(answers: { open?: unknown; save?: unknown } = {}) {
    const shell = {
      openSpaces: () => {},
      openSpaceFile: vi.fn(async () => answers.open ?? { ok: true }),
      saveSpaceFileAs: vi.fn(async () => answers.save ?? { ok: true }),
    };
    Object.defineProperty(window, "nehaDesktop", { configurable: true, value: shell });
    return shell;
  }

  it("trades the download link for open and save actions", async () => {
    const shell = desktopShell();
    const view = renderCard(fileOf({ name: "report.pdf", media_type: "application/pdf" }));
    expect(view.container.querySelector("a[download]")).toBeNull();
    fireEvent.click(view.getByRole("button", { name: "Open report.pdf" }));
    await waitFor(() => expect(shell.openSpaceFile).toHaveBeenCalledWith("f1", "report.pdf"));
    expect(view.container.querySelector('[role="status"]')).toBeNull();

    const save = view.getByRole("button", { name: "Save report.pdf as…" }) as HTMLButtonElement;
    // The open action's busy lock must lift before the side control takes a
    // press, so the case waits for the controls to rest again.
    await waitFor(() => expect(save.disabled).toBe(false));
    fireEvent.click(save);
    await waitFor(() => expect(shell.saveSpaceFileAs).toHaveBeenCalledWith("f1", "report.pdf"));
  });

  it("says so quietly when the shell revealed an executable instead", async () => {
    desktopShell({ open: { ok: true, revealed: true } });
    const view = renderCard(fileOf({ name: "tool.sh", media_type: "application/x-sh" }));
    fireEvent.click(view.getByRole("button", { name: "Open tool.sh" }));
    await waitFor(() =>
      expect(view.container.textContent).toContain("Showed the file in the file manager"),
    );
    expect(view.container.querySelector('[role="status"]')).not.toBeNull();
  });

  it("says what a refused open ran into", async () => {
    desktopShell({ open: { ok: false, error: "the disk is not connected" } });
    const view = renderCard(fileOf({ name: "tool.sh", media_type: "application/x-sh" }));
    fireEvent.click(view.getByRole("button", { name: "Open tool.sh" }));
    await waitFor(() =>
      expect(view.container.textContent).toContain(
        "Couldn't open this file: the disk is not connected",
      ),
    );
    expect(view.container.querySelector('[role="status"]')).not.toBeNull();
  });

  it("keeps a dismissed save dialog quiet", async () => {
    const shell = desktopShell({ save: { ok: true, canceled: true } });
    const view = renderCard(fileOf({ name: "report.pdf", media_type: "application/pdf" }));
    fireEvent.click(view.getByRole("button", { name: "Save report.pdf as…" }));
    await waitFor(() => expect(shell.saveSpaceFileAs).toHaveBeenCalledTimes(1));
    expect(view.container.querySelector('[role="status"]')).toBeNull();
  });

  it("a late answer from the previous File cannot unlock or speak for the next one", async () => {
    let releaseOld: (() => void) | undefined;
    let releaseNext: (() => void) | undefined;
    const shell = {
      openSpaces: () => {},
      openSpaceFile: vi
        .fn()
        .mockImplementationOnce(
          () =>
            new Promise((resolve) => {
              releaseOld = () => resolve({ ok: false, error: "the old file failed" });
            }),
        )
        .mockImplementationOnce(
          () =>
            new Promise((resolve) => {
              releaseNext = () => resolve({ ok: true });
            }),
        ),
      saveSpaceFileAs: vi.fn(async () => ({ ok: true })),
    };
    Object.defineProperty(window, "nehaDesktop", { configurable: true, value: shell });
    const first = fileOf({ id: "f1", name: "tool.sh", media_type: "application/x-sh" });
    const second = fileOf({ id: "f2", name: "next.pdf", media_type: "application/pdf" });
    const [shown, setShown] = createSignal(first);
    const view = render(() => <FileCard id={shown().id} file={shown()} />);

    fireEvent.click(view.getByRole("button", { name: "Open tool.sh" }));
    await waitFor(() =>
      expect(
        (view.getByRole("button", { name: "Open tool.sh" }) as HTMLButtonElement).disabled,
      ).toBe(true),
    );
    setShown(second);
    const next = () => view.getByRole("button", { name: "Open next.pdf" }) as HTMLButtonElement;
    await waitFor(() => expect(next().disabled).toBe(false));
    fireEvent.click(next());
    await waitFor(() => expect(next().disabled).toBe(true));

    releaseOld?.();
    await flush();
    expect(next().disabled, "the old answer must not unlock the next action").toBe(true);
    expect(view.container.textContent).not.toContain("the old file failed");

    releaseNext?.();
    await waitFor(() => expect(next().disabled).toBe(false));
    expect(view.container.querySelector('[role="status"]')).toBeNull();
  });

  it("a late answer from the previous File cannot unlock the lightbox's next File", async () => {
    let releaseOld: (() => void) | undefined;
    let releaseNext: (() => void) | undefined;
    const shell = {
      openSpaces: () => {},
      openSpaceFile: vi
        .fn()
        .mockImplementationOnce(
          () =>
            new Promise((resolve) => {
              releaseOld = () => resolve({ ok: false, error: "the old lightbox failed" });
            }),
        )
        .mockImplementationOnce(
          () =>
            new Promise((resolve) => {
              releaseNext = () => resolve({ ok: true });
            }),
        ),
      saveSpaceFileAs: vi.fn(async () => ({ ok: true })),
    };
    Object.defineProperty(window, "nehaDesktop", { configurable: true, value: shell });
    const first = image();
    const second = fileOf({ id: "f2", name: "next.png", media_type: "image/png", size: 100 });
    const [shown, setShown] = createSignal(first);
    const view = render(() => <FileCard id={shown().id} file={shown()} />);
    openLightbox(view);
    const dialog = await waitFor(() => screen.getByRole("dialog"));
    fireEvent.click(within(dialog).getByRole("button", { name: "Open photo.png" }));
    await waitFor(() =>
      expect(
        (within(dialog).getByRole("button", { name: "Open photo.png" }) as HTMLButtonElement)
          .disabled,
      ).toBe(true),
    );
    setShown(second);
    const next = () =>
      within(screen.getByRole("dialog")).getByRole("button", {
        name: "Open next.png",
      }) as HTMLButtonElement;
    await waitFor(() => expect(next().disabled).toBe(false));
    fireEvent.click(next());
    await waitFor(() => expect(next().disabled).toBe(true));

    releaseOld?.();
    await flush();
    expect(next().disabled, "the old lightbox answer must not unlock the next action").toBe(true);
    expect(screen.getByRole("dialog").textContent).not.toContain("the old lightbox failed");

    releaseNext?.();
    await waitFor(() => expect(next().disabled).toBe(false));
    expect(screen.getByRole("dialog").textContent).not.toContain("the old lightbox failed");
  });

  it("a second press while the shell works cannot stack a second action", async () => {
    let release: (() => void) | undefined;
    const shell = desktopShell({
      open: new Promise<unknown>((resolve) => {
        release = () => resolve({ ok: true });
      }),
    });
    const view = renderCard(fileOf({ name: "tool.sh", media_type: "application/x-sh" }));
    const open = view.getByRole("button", { name: "Open tool.sh" }) as HTMLButtonElement;
    fireEvent.click(open);
    await waitFor(() => expect(open.disabled).toBe(true));
    fireEvent.click(open);
    release?.();
    await waitFor(() => expect(open.disabled).toBe(false));
    expect(shell.openSpaceFile).toHaveBeenCalledTimes(1);
  });

  it("keeps the preview and adds the actions to the image card", async () => {
    desktopShell({ save: { ok: true, canceled: true } });
    const view = renderCard(image());
    expect(element<HTMLImageElement>(view.container, "img").getAttribute("src")).toBe(
      "/api/files/f1?inline=1",
    );
    expect(view.container.querySelector("a[download]")).toBeNull();
    fireEvent.click(view.getByRole("button", { name: "Save photo.png as…" }));
    await waitFor(() => expect(view.container.textContent).toContain("photo.png"));
    expect(view.container.querySelector('[role="status"]')).toBeNull();

    // The lightbox keeps the same actions in its footer.
    openLightbox(view);
    const dialog = await waitFor(() => screen.getByRole("dialog"));
    expect(dialog.querySelector("a[download]")).toBeNull();
    fireEvent.click(within(dialog).getByRole("button", { name: "Open photo.png" }));
    await waitFor(() =>
      expect(within(dialog).getByRole("button", { name: "Save photo.png as…" })).toBeTruthy(),
    );
    // A plain open leaves no note; only a revealed executable does.
    expect(dialog.textContent).not.toContain("Showed the file");
  });

  it("keeps the desktop card's head on one line and the note below it", async () => {
    // The head row holds the icon, the name, and the actions together: a long
    // file name ellipsizes inside its own block instead of pushing the
    // actions off the line, and the note takes a full row underneath.
    desktopShell({ open: { ok: true, revealed: true } });
    // A non-preview, non-PDF File keeps the general desktop card; a PDF has
    // its own document card with a preview button.
    const view = renderCard(
      fileOf({ name: "quarterly-report-2026-final.zip", media_type: "application/zip" }),
    );
    const head = view.container.querySelector<HTMLElement>(".file-card__head");
    expect(head).not.toBeNull();
    expect(head?.querySelector(".file-card__icon")).not.toBeNull();
    expect(head?.querySelector(".file-card__text .file-card__name")).not.toBeNull();
    expect(head?.querySelector(".file-card__actions")).not.toBeNull();

    const card = view.container.querySelector<HTMLElement>(".file-card");
    expect(card?.contains(head)).toBe(true);

    // The note (a revealed executable, here) sits beside the head, never
    // inside it: it owns a full row of its own below the actions.
    fireEvent.click(view.getByRole("button", { name: "Open quarterly-report-2026-final.zip" }));
    await waitFor(() =>
      expect(view.container.textContent).toContain("Showed the file in the file manager"),
    );
    const note = card?.querySelector<HTMLElement>(".file-card__notice");
    expect(note).not.toBeNull();
    expect(note?.closest(".file-card__head")).toBeNull();

    // The browser's link card keeps its flat structure without a head row.
    cleanup();
    Reflect.deleteProperty(window, "nehaDesktop");
    const browser = renderCard(fileOf({ name: "notes.txt", media_type: "text/plain" }));
    expect(browser.container.querySelector(".file-card__head")).toBeNull();
    expect(browser.container.querySelector(".file-card__name")).not.toBeNull();
  });

  it("styles the head as a shrinking single-line row", () => {
    const head = findFlatRules(".file-card__head", {
      path: "entities/file/ui/FileCard/FileCard.css",
    });
    const rule = head.find((entry) => entry.layer === "primitives");
    if (!rule) throw new Error("no .file-card__head rule in the primitives layer");
    expect(declValue(rule.rule, "display")).toBe("flex");
    expect(declValue(rule.rule, "min-width")).toBe("0");
    const text = findFlatRules(".file-card__head .file-card__text", {
      path: "entities/file/ui/FileCard/FileCard.css",
    });
    expect(
      text.some((entry) => declValue(entry.rule, "flex")?.split(" ")[1] === "1"),
      "the name block may shrink inside the head",
    ).toBe(true);
  });

  it("the desktop viewport hands the hidden actions a press", () => {
    // The floating details panel ignores the pointer until the card is
    // hovered or keyed into; the rule must name the desktop actions, not just
    // the browser's download link, or every press falls through to the
    // preview underneath and opens the lightbox instead.
    const rules = findFlatRules(/\.file-card__actions$/, {
      path: "widgets/page-viewer/ui/PageViewer.css",
      media: /hover: hover/,
    });
    for (const arm of [":hover", ":focus-within"]) {
      const rule = rules.find((entry) => entry.selectors.some((one) => one.includes(arm)));
      expect(rule).toBeTruthy();
      expect(
        rule?.declarations.some(
          (declaration) => declaration.prop === "pointer-events" && declaration.value === "auto",
        ),
        `${arm} grants pointer-events: auto`,
      ).toBe(true);
    }
  });
});

describe("FileCard document rows", () => {
  afterEach(() => {
    cleanup();
    forgetShortcutLayers();
    Reflect.deleteProperty(window, "nehaDesktop");
    vi.restoreAllMocks();
  });

  it("keeps one browser download, shows the short label, and keeps the full name for verification", () => {
    const view = render(() => (
      <FileCard
        id="d1"
        file={fileOf({ id: "d1", name: "西湖晨读 · 学生版.pdf", media_type: "application/pdf" })}
        variant="document-row"
        shortName="学生版"
      />
    ));
    const name = element<HTMLElement>(view.container, ".file-card-doc__name");
    expect(name.textContent).toBe("学生版");
    expect(name.getAttribute("title")).toBe("西湖晨读 · 学生版.pdf");
    expect(view.container.querySelectorAll("a[download]")).toHaveLength(1);
    const download = element<HTMLAnchorElement>(view.container, "a[download]");
    expect(download.getAttribute("href")).toBe("/api/files/d1");
    expect(download.download).toBe("西湖晨读 · 学生版.pdf");
    expect(download.getAttribute("aria-label")).toBe("Download 西湖晨读 · 学生版.pdf");
    expect(view.container.querySelector(".file-card-doc__meta")?.textContent).toContain("PDF");
    const preview = element<HTMLButtonElement>(view.container, ".file-card-doc__open");
    expect(preview.getAttribute("aria-label")).toBe("View PDF 西湖晨读 · 学生版.pdf");
  });

  it("opens an Office document from its row into the converted-document preview", async () => {
    officePreview();
    const view = render(() => (
      <FileCard
        id="d2"
        file={fileOf({
          id: "d2",
          name: "西湖晨读 · 学生版.docx",
          media_type: docx,
        })}
        variant="document-row"
        shortName="学生版"
      />
    ));
    const preview = element<HTMLButtonElement>(view.container, ".file-card-doc__open");
    expect(preview.getAttribute("aria-label")).toBe("View document 西湖晨读 · 学生版.docx");
    expect(view.container.querySelector("iframe")).toBeNull();
    const download = element<HTMLAnchorElement>(view.container, "a[download]");
    expect(download.getAttribute("href")).toBe("/api/files/d2");
    expect(download.download).toBe("西湖晨读 · 学生版.docx");
    expect(view.container.querySelectorAll("a[download]")).toHaveLength(1);

    fireEvent.click(preview, { detail: 1 });
    const dialog = await waitFor(() => screen.getByRole("dialog"));
    await waitFor(() =>
      expect(element<HTMLIFrameElement>(dialog, "iframe").getAttribute("src")).toBe("blob:1"),
    );
    expect(dialog.querySelector(".pdf-preview__fonts")).toBeNull();
  });

  it("keeps Open, Save as…, cancellation, failure, and PDF preview on the desktop shell", async () => {
    const shell = {
      openSpaces: () => {},
      openSpaceFile: vi
        .fn()
        .mockResolvedValueOnce({ ok: false, error: "the disk is not connected" })
        .mockResolvedValueOnce({ ok: true, revealed: true }),
      saveSpaceFileAs: vi.fn(async () => ({ ok: false, canceled: true })),
    };
    Object.defineProperty(window, "nehaDesktop", { configurable: true, value: shell });
    const view = render(() => (
      <FileCard
        id="d3"
        file={fileOf({ id: "d3", name: "tool.sh", media_type: "application/x-sh" })}
        variant="document-row"
        shortName="tool"
      />
    ));
    expect(view.container.querySelector("a[download]")).toBeNull();
    // The script is not a made-up preview; its real Open and Save as actions stay.
    expect(view.container.querySelector(".file-card-doc__open")).toBeNull();
    const open = view.getByRole("button", { name: "Open tool.sh" }) as HTMLButtonElement;
    fireEvent.click(open);
    await waitFor(() =>
      expect(view.container.textContent).toContain(
        "Couldn't open this file: the disk is not connected",
      ),
    );
    await waitFor(() => expect(open.disabled).toBe(false));
    fireEvent.click(open);
    await waitFor(() =>
      expect(view.container.querySelector('[role="status"]')?.textContent).toContain(
        "Showed the file in the file manager",
      ),
    );
    const save = view.getByRole("button", { name: "Save tool.sh as…" });
    fireEvent.click(save);
    await waitFor(() => expect(shell.saveSpaceFileAs).toHaveBeenCalledWith("d3", "tool.sh"));
    // Dismissing the save dialog changes nothing and leaves no failure note.
    await waitFor(() => expect(view.container.querySelector('[role="status"]')).toBeNull());
  });
});

describe("FileCard on a Space without a document engine", () => {
  afterEach(() => {
    cleanup();
    forgetShortcutLayers();
    Reflect.deleteProperty(window, "nehaDesktop");
  });

  const word = () => fileOf({ id: "f1", name: "plan.docx", media_type: docx, size: 2048 });

  it("offers the download instead of a preview that must fail, on the card and the row", () => {
    spaceConvertsDocuments(false);
    const card = render(() => <FileCard id="f1" file={word()} />);
    expect(card.container.querySelector(".file-card__open")).toBeNull();
    const download = element<HTMLAnchorElement>(card.container, "a.file-card");
    expect(download.getAttribute("href")).toBe("/api/files/f1");
    expect(download.download).toBe("plan.docx");
    expect(download.getAttribute("aria-label")).toBe("Download plan.docx");
    cleanup();

    const row = render(() => <FileCard id="f1" file={word()} variant="document-row" />);
    expect(row.container.querySelector(".file-card-doc__open")).toBeNull();
    const rowDownload = element<HTMLAnchorElement>(row.container, "a[download]");
    expect(rowDownload.getAttribute("href")).toBe("/api/files/f1");
    expect(rowDownload.download).toBe("plan.docx");
    expect(element(row.container, ".file-card-doc__name").textContent).toBe("plan.docx");
  });

  it("keeps the desktop shell's Open and Save as, and offers no preview in the menu", async () => {
    spaceConvertsDocuments(false);
    const shell = {
      openSpaces: () => {},
      openSpaceFile: vi.fn(async () => ({ ok: true })),
      saveSpaceFileAs: vi.fn(async () => ({ ok: true })),
    };
    Object.defineProperty(window, "nehaDesktop", { configurable: true, value: shell });
    const view = render(() => <FileCard id="f1" file={word()} variant="row" />);
    const open = element<HTMLButtonElement>(view.container, ".file-card-row__open--file");
    expect(open.getAttribute("aria-label")).toBe("Open plan.docx");
    expect(view.container.querySelector(".file-card-row__hint")).toBeNull();

    fireEvent.click(open);
    await waitFor(() => expect(shell.openSpaceFile).toHaveBeenCalledWith("f1", "plan.docx"));

    flush(() =>
      open.dispatchEvent(
        new MouseEvent("contextmenu", { bubbles: true, cancelable: true, button: 2 }),
      ),
    );
    await waitFor(() => expect(document.querySelector('[role="menu"]')).toBeTruthy());
    const actions = [...document.querySelectorAll<HTMLElement>("[data-file-menu-action]")].map(
      (item) => item.dataset.fileMenuAction,
    );
    expect(actions).toEqual(["open", "save"]);
  });

  it("still opens a PDF, and follows the Space's answer for an Office document", () => {
    spaceConvertsDocuments(false);
    const pdf = render(() => (
      <FileCard
        id="f1"
        file={fileOf({ id: "f1", name: "report.pdf", media_type: "application/pdf" })}
      />
    ));
    expect(element(pdf.container, ".file-card__open").getAttribute("aria-label")).toBe(
      "View PDF report.pdf",
    );
    cleanup();

    const view = render(() => <FileCard id="f1" file={word()} />);
    expect(view.container.querySelector(".file-card__open")).toBeNull();
    // A Space that predates the field keeps the reader; so does one with an engine.
    flush(() => spaceConvertsDocuments(undefined));
    expect(element(view.container, ".file-card__open").getAttribute("aria-label")).toBe(
      "View document plan.docx",
    );
    flush(() => spaceConvertsDocuments(true));
    expect(element(view.container, ".file-card__open").getAttribute("aria-label")).toBe(
      "View document plan.docx",
    );
  });
});

describe("FileCard context menus", () => {
  afterEach(() => {
    cleanup();
    forgetShortcutLayers();
    Reflect.deleteProperty(window, "nehaDesktop");
    document.body.replaceChildren();
    window.getSelection()?.removeAllRanges();
    vi.restoreAllMocks();
  });

  function desktopShell(answers: { open?: unknown; save?: unknown } = {}) {
    const shell = {
      openSpaces: () => {},
      openSpaceFile: vi.fn(async () => answers.open ?? { ok: true }),
      saveSpaceFileAs: vi.fn(async () => answers.save ?? { ok: true }),
    };
    Object.defineProperty(window, "nehaDesktop", { configurable: true, value: shell });
    return shell;
  }

  function renderFile(node: () => JSX.Element) {
    const onKeyDown = (event: KeyboardEvent) => {
      const press = shortcutFor(event);
      if (press?.id !== "escape" || event.defaultPrevented) return;
      if (closeShortcutLayer()) event.preventDefault();
    };
    document.addEventListener("keydown", onKeyDown);
    return render(() => {
      onCleanup(() => document.removeEventListener("keydown", onKeyDown));
      return node();
    });
  }

  function rightClick(target: Element, init: MouseEventInit = {}): MouseEvent {
    const event = new MouseEvent("contextmenu", {
      bubbles: true,
      cancelable: true,
      button: 2,
      clientX: 40,
      clientY: 30,
      ...init,
    });
    target.dispatchEvent(event);
    return event;
  }

  function menuActions(): string[] {
    return [...document.querySelectorAll<HTMLElement>("[data-file-menu-action]")].map(
      (item) => item.dataset.fileMenuAction ?? "",
    );
  }

  function menuItem(id: string): HTMLButtonElement {
    const item = document.querySelector<HTMLButtonElement>(`[data-file-menu-action="${id}"]`);
    if (!item) throw new Error(`no menu item ${id}`);
    return item;
  }

  async function openMenu(target: Element): Promise<void> {
    flush(() => rightClick(target));
    await waitFor(() => expect(document.querySelector('[role="menu"]')).toBeTruthy());
  }

  const pdf = () => fileOf({ id: "f1", name: "report.pdf", media_type: "application/pdf" });
  const zip = () => fileOf({ id: "f1", name: "bundle.zip", media_type: "application/zip" });

  it("shapes the menu from the File's kind and the platform", async () => {
    const browser = renderFile(() => <FileCard id="f1" file={pdf()} variant="row" />);
    await openMenu(element(browser.container, ".file-card-row__open"));
    expect(menuActions()).toEqual(["preview", "download"]);
    expect(menuItem("preview").textContent?.trim()).toBe("Preview");
    expect(menuItem("preview").getAttribute("aria-label")).toBe("View PDF report.pdf");
    expect(menuItem("download").textContent?.trim()).toBe("Download");
    cleanup();
    forgetShortcutLayers();

    const documentRow = renderFile(() => <FileCard id="f1" file={pdf()} variant="document-row" />);
    await openMenu(element(documentRow.container, ".file-card-doc__name"));
    expect(menuActions()).toEqual(["preview", "download"]);
    cleanup();
    forgetShortcutLayers();

    desktopShell();
    const row = renderFile(() => <FileCard id="f1" file={pdf()} variant="row" />);
    await openMenu(element(row.container, ".file-card-row__open"));
    expect(menuActions()).toEqual(["preview", "open", "save"]);
    expect(document.querySelector('[role="menu"]')?.textContent).toContain("Save as…");
    cleanup();
    forgetShortcutLayers();

    const imageCard = renderFile(() => <FileCard id="f1" file={image()} />);
    await openMenu(element(imageCard.container, ".file-card__preview"));
    expect(menuActions()).toEqual(["preview", "open", "save"]);
    cleanup();
    forgetShortcutLayers();

    const other = renderFile(() => <FileCard id="f1" file={zip()} />);
    await openMenu(element(other.container, ".file-card__actions button"));
    expect(menuActions()).toEqual(["open", "save"]);
    cleanup();
    forgetShortcutLayers();

    // A hosting surface's own actions follow the File's, with Remove last and
    // set apart from the quiet actions above it.
    const actions = { locate: vi.fn(), pin: vi.fn(), remove: vi.fn() };
    const board = renderFile(() => (
      <FileCard
        id="f1"
        file={pdf()}
        variant="row"
        menu={{
          locate: { label: "Show report.pdf in conversation", onSelect: actions.locate },
          pin: { label: "Pin report.pdf", onToggle: actions.pin },
          remove: { label: "Remove", onSelect: actions.remove },
        }}
      />
    ));
    await openMenu(element(board.container, ".file-card-row__open"));
    expect(menuActions()).toEqual(["preview", "open", "save", "locate", "pin", "remove"]);
    expect(menuItem("remove").classList.contains("action-menu__item--danger")).toBe(true);
    expect(menuItem("remove").previousElementSibling?.tagName).toBe("HR");
    flush(() => fireEvent.click(menuItem("pin")));
    expect(actions.pin).toHaveBeenCalledTimes(1);
  });

  it("names an Office document's menu preview after the document reader", async () => {
    officePreview();
    const sheet = fileOf({
      id: "f1",
      name: "plan.pptx",
      media_type: "application/vnd.openxmlformats-officedocument.presentationml.presentation",
    });
    const view = renderFile(() => <FileCard id="f1" file={sheet} variant="row" />);
    await openMenu(element(view.container, ".file-card-row__open"));
    expect(menuActions()).toEqual(["preview", "download"]);
    expect(menuItem("preview").textContent?.trim()).toBe("Preview");
    expect(menuItem("preview").getAttribute("aria-label")).toBe("View document plan.pptx");
    flush(() => fireEvent.click(menuItem("preview")));
    const dialog = await waitFor(() => screen.getByRole("dialog"));
    await waitFor(() =>
      expect(element<HTMLIFrameElement>(dialog, "iframe").getAttribute("src")).toBe("blob:1"),
    );
  });

  it("leaves the browser's own menu on an image or a single-action File", async () => {
    const imageCard = renderFile(() => <FileCard id="f1" file={image()} />);
    const imageCardEvent = rightClick(element(imageCard.container, ".file-card--preview"));
    expect(imageCardEvent.defaultPrevented).toBe(false);
    expect(document.querySelector('[role="menu"]')).toBeNull();
    cleanup();

    const imageRow = renderFile(() => <FileCard id="f1" file={image()} variant="row" />);
    const imageRowEvent = rightClick(element(imageRow.container, ".file-card-row__preview"));
    expect(imageRowEvent.defaultPrevented).toBe(false);
    expect(document.querySelector('[role="menu"]')).toBeNull();
    // Clicking the filename text area (no rendered <img>) still offers the File menu.
    await openMenu(element(imageRow.container, ".file-card-row__open--named"));
    expect(menuActions()).toEqual(["preview", "download"]);
    cleanup();
    forgetShortcutLayers();

    const zipCard = renderFile(() => <FileCard id="f1" file={zip()} />);
    const zipCardEvent = rightClick(element(zipCard.container, ".file-card"));
    expect(zipCardEvent.defaultPrevented).toBe(false);
    expect(document.querySelector('[role="menu"]')).toBeNull();
    cleanup();

    const zipRow = renderFile(() => <FileCard id="f1" file={zip()} variant="row" />);
    const zipRowEvent = rightClick(element(zipRow.container, ".file-card-row__name"));
    expect(zipRowEvent.defaultPrevented).toBe(false);
    expect(document.querySelector('[role="menu"]')).toBeNull();
  });

  it("previews a PDF row and an image row from the name, and returns focus", async () => {
    const view = renderFile(() => <FileCard id="f1" file={pdf()} variant="row" />);
    const open = element<HTMLButtonElement>(view.container, ".file-card-row__open");
    expect(open.getAttribute("aria-label")).toBe("View PDF report.pdf");
    flush(() => fireEvent.click(open, { detail: 1 }));
    const dialog = await waitFor(() => screen.getByRole("dialog"));
    expect(element<HTMLIFrameElement>(dialog, "iframe").getAttribute("src")).toBe(
      "/api/files/f1?inline=1",
    );
    flush(() => fireEvent.keyDown(document, { key: "Escape" }));
    await waitFor(() => expect(document.activeElement).toBe(open));
    cleanup();
    forgetShortcutLayers();

    const imageRow = renderFile(() => <FileCard id="f1" file={image()} variant="row" />);
    const named = element<HTMLButtonElement>(imageRow.container, ".file-card-row__open--named");
    expect(named.getAttribute("aria-label")).toBe("View image photo.png");
    flush(() => fireEvent.click(named, { detail: 1 }));
    await waitFor(() => expect(document.querySelector(".file-lightbox__image")).toBeTruthy());
    flush(() => fireEvent.keyDown(document, { key: "Escape" }));
    await waitFor(() => expect(document.activeElement).toBe(named));
    cleanup();
    forgetShortcutLayers();

    // Non-previewable row bodies are clickable too, and desktop Open/Save
    // notices still appear on row variants.
    desktopShell({ open: { ok: true, revealed: true } });
    const shellRow = renderFile(() => (
      <FileCard
        id="f1"
        file={fileOf({ name: "tool.sh", media_type: "application/x-sh" })}
        variant="row"
      />
    ));
    const openFileButton = element<HTMLButtonElement>(
      shellRow.container,
      ".file-card-row__open--file",
    );
    flush(() => fireEvent.click(openFileButton));
    await waitFor(() =>
      expect(shellRow.container.textContent).toContain("Showed the file in the file manager"),
    );
    expect(shellRow.container.querySelector('[role="status"]')).not.toBeNull();
  });

  it("runs preview, open, save, and download through the visible controls' handlers", async () => {
    const shell = desktopShell();
    const view = renderFile(() => <FileCard id="f1" file={pdf()} />);
    const trigger = element<HTMLButtonElement>(view.container, ".file-card__open");
    await openMenu(trigger);
    flush(() => fireEvent.click(menuItem("preview")));
    const dialog = await waitFor(() => screen.getByRole("dialog"));
    expect(element<HTMLIFrameElement>(dialog, "iframe").getAttribute("src")).toBe(
      "/api/files/f1?inline=1",
    );
    flush(() => fireEvent.click(element<HTMLButtonElement>(dialog, ".dialog__close")));
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());

    await openMenu(trigger);
    flush(() => fireEvent.click(menuItem("open")));
    await waitFor(() => expect(shell.openSpaceFile).toHaveBeenCalledWith("f1", "report.pdf"));
    await waitFor(() =>
      expect(
        (view.getByRole("button", { name: "Open report.pdf" }) as HTMLButtonElement).disabled,
      ).toBe(false),
    );
    await openMenu(trigger);
    flush(() => fireEvent.click(menuItem("save")));
    await waitFor(() => expect(shell.saveSpaceFileAs).toHaveBeenCalledWith("f1", "report.pdf"));
    cleanup();
    forgetShortcutLayers();
    Reflect.deleteProperty(window, "nehaDesktop");

    // A browser's menu download hands the browser the same route the visible
    // link names, which stays the card's one download control.
    const saved: Array<{ href: string; name: string }> = [];
    vi.spyOn(HTMLAnchorElement.prototype, "click").mockImplementation(function (
      this: HTMLAnchorElement,
    ) {
      saved.push({ href: this.href, name: this.download });
    });
    const browser = renderFile(() => <FileCard id="f1" file={pdf()} />);
    await openMenu(element<HTMLButtonElement>(browser.container, ".file-card__open"));
    flush(() => fireEvent.click(menuItem("download")));
    expect(saved).toHaveLength(1);
    expect(new URL(saved[0]?.href ?? "").pathname).toBe("/api/files/f1");
    expect(saved[0]?.name).toBe("report.pdf");
    expect(browser.container.querySelectorAll("a[download]")).toHaveLength(1);
  });

  it("opens from the keyboard, returns focus on Escape, and yields over a selection or a link", async () => {
    desktopShell();
    const view = renderFile(() => <FileCard id="f1" file={pdf()} />);
    const trigger = element<HTMLButtonElement>(view.container, ".file-card__open");
    flush(() => trigger.focus());
    flush(() => fireEvent.keyDown(trigger, { key: "F10", shiftKey: true }));
    await waitFor(() => expect(document.querySelector('[role="menu"]')).toBeTruthy());
    expect(document.activeElement?.textContent?.trim()).toBe("Preview");
    expect(document.activeElement?.getAttribute("aria-label")).toBe("View PDF report.pdf");
    flush(() => fireEvent.keyDown(document, { key: "Escape" }));
    await waitFor(() => expect(document.querySelector('[role="menu"]')).toBeNull());
    await waitFor(() => expect(document.activeElement).toBe(trigger));
    cleanup();
    forgetShortcutLayers();
    Reflect.deleteProperty(window, "nehaDesktop");

    // Text selected in a row hands the menu back to the browser, even when
    // the row has enough actions for its own menu.
    const selected = renderFile(() => (
      <FileCard
        id="f1"
        file={pdf()}
        variant="row"
        menu={{ pin: { label: "Pin report.pdf", onToggle: vi.fn() } }}
      />
    ));
    const name = element<HTMLElement>(selected.container, ".file-card-row__name");
    const range = document.createRange();
    range.selectNodeContents(name);
    const selection = window.getSelection()!;
    selection.removeAllRanges();
    selection.addRange(range);
    const selectionEvent = rightClick(name);
    expect(selectionEvent.defaultPrevented).toBe(false);
    expect(document.querySelector('[role="menu"]')).toBeNull();
    selection.removeAllRanges();
    cleanup();

    // A download link inside the row keeps the browser's link menu.
    const linked = renderFile(() => (
      <FileCard
        id="f1"
        file={zip()}
        variant="row"
        menu={{ pin: { label: "Pin bundle.zip", onToggle: vi.fn() } }}
      />
    ));
    const linkEvent = rightClick(element(linked.container, "a[download]"));
    expect(linkEvent.defaultPrevented).toBe(false);
    expect(document.querySelector('[role="menu"]')).toBeNull();
  });
});
