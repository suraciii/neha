import { cleanup, fireEvent, render, screen, waitFor, within } from "@solidjs/testing-library";
import { createSignal, flush, Show } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { setLocale } from "@/shared/i18n";
import { forgetShortcutLayers } from "@/shared/lib/interaction";
import { blobUrls, convertedPdf, forgetBlobUrls, unreadablePdf } from "@/test/documentPreview";
import PdfPreview from "./PdfPreview";

function element<T extends Element>(container: ParentNode, selector: string): T {
  const found = container.querySelector<T>(selector);
  if (!found) throw new Error(`no ${selector} in the view`);
  return found;
}

function desktopShell(answers: { open?: unknown; save?: unknown } = {}) {
  const shell = {
    openSpaces: () => {},
    openSpaceFile: vi.fn(async () => answers.open ?? { ok: true }),
    saveSpaceFileAs: vi.fn(async () => answers.save ?? { ok: true }),
  };
  Object.defineProperty(window, "nehaDesktop", { configurable: true, value: shell });
  return shell;
}

// The Space's answers to the preview request, served in call order: each
// entry is a response, or a thrown error for a network fault.
function previewAnswers(...answers: Array<Response | Error>) {
  return vi.spyOn(globalThis, "fetch").mockImplementation(async () => {
    const next = answers.shift();
    if (next === undefined) throw new Error("the test expected no further preview request");
    if (next instanceof Error) throw next;
    return next;
  });
}

// A preview request the Space has not answered yet. The case releases it,
// and reads the signal the client handed the request.
function pendingPreview() {
  const signals: AbortSignal[] = [];
  let answer: ((response: Response) => void) | undefined;
  const fetch = vi.spyOn(globalThis, "fetch").mockImplementationOnce((_input, init) => {
    signals.push(init?.signal as AbortSignal);
    return new Promise<Response>((resolve) => {
      answer = resolve;
    });
  });
  return { fetch, signals, answer: (response: Response) => answer?.(response) };
}

const previewCall = {
  signal: expect.any(AbortSignal),
  credentials: "same-origin",
  headers: { accept: "application/pdf" },
};

function frame(dialog: HTMLElement): HTMLIFrameElement {
  return element<HTMLIFrameElement>(dialog, ".pdf-preview__frame");
}

function downloadHref(dialog: HTMLElement): string | null {
  return element<HTMLAnchorElement>(dialog, ".pdf-preview__download").getAttribute("href");
}

beforeEach(() => setLocale("en-US"));

afterEach(() => {
  cleanup();
  forgetShortcutLayers();
  vi.restoreAllMocks();
  Reflect.deleteProperty(window, "nehaDesktop");
  forgetBlobUrls();
});

describe("PdfPreview", () => {
  it("offers the download fallback and retries the same inline URL after an iframe error", async () => {
    render(() => <PdfPreview id="f1" name="report.pdf" onClose={() => {}} />);
    const dialog = await screen.findByRole("dialog");
    const frame = element<HTMLIFrameElement>(dialog, ".pdf-preview__frame");
    expect(frame.getAttribute("src")).toBe("/api/files/f1?inline=1");

    flush(() => fireEvent.error(frame));

    expect(dialog.textContent).toContain("This preview cannot be shown");
    expect(dialog.querySelector("iframe")).toBeNull();
    expect(element<HTMLAnchorElement>(dialog, ".pdf-preview__download").getAttribute("href")).toBe(
      "/api/files/f1",
    );
    fireEvent.click(within(dialog).getByRole("button", { name: "Try again" }));
    const retried = await waitFor(() => element<HTMLIFrameElement>(dialog, ".pdf-preview__frame"));
    expect(retried.getAttribute("src")).toBe("/api/files/f1?inline=1");
  });

  it("clears a failed preview when the PDF changes", async () => {
    const [id, setId] = createSignal("f1");
    render(() => <PdfPreview id={id()} name="report.pdf" onClose={() => {}} />);
    const dialog = await screen.findByRole("dialog");
    flush(() => fireEvent.error(element<HTMLIFrameElement>(dialog, "iframe")));
    expect(dialog.querySelector("iframe")).toBeNull();

    flush(() => setId("f2"));

    const frame = await waitFor(() => element<HTMLIFrameElement>(dialog, "iframe"));
    expect(frame.getAttribute("src")).toBe("/api/files/f2?inline=1");
    expect(dialog.querySelector(".pdf-preview__failed")).toBeNull();
  });

  it("locks both desktop actions while one works and reports open failures and reveals", async () => {
    let release: ((value: unknown) => void) | undefined;
    const shell = desktopShell({
      open: new Promise((resolve) => {
        release = resolve;
      }),
    });
    render(() => <PdfPreview id="f1" name="report.pdf" onClose={() => {}} />);
    const dialog = await screen.findByRole("dialog");
    const open = within(dialog).getByRole("button", {
      name: "Open report.pdf",
    }) as HTMLButtonElement;
    const save = within(dialog).getByRole("button", {
      name: "Save report.pdf as…",
    }) as HTMLButtonElement;

    fireEvent.click(open);
    await waitFor(() => expect(open.disabled).toBe(true));
    expect(save.disabled).toBe(true);
    fireEvent.click(open);
    release?.({ ok: false, error: "the disk is not connected" });
    await waitFor(() => expect(open.disabled).toBe(false));
    expect(shell.openSpaceFile).toHaveBeenCalledTimes(1);
    expect(dialog.querySelector('[role="status"]')?.textContent).toBe(
      "Couldn't open this file: the disk is not connected",
    );

    shell.openSpaceFile.mockResolvedValueOnce({ ok: true, revealed: true });
    fireEvent.click(open);
    await waitFor(() =>
      expect(dialog.querySelector('[role="status"]')?.textContent).toBe(
        "Showed the file in the file manager",
      ),
    );
  });

  it("keeps a dismissed save quiet and reports a refused save", async () => {
    const shell = desktopShell({ save: { ok: true, canceled: true } });
    render(() => <PdfPreview id="f1" name="report.pdf" onClose={() => {}} />);
    const dialog = await screen.findByRole("dialog");
    const save = within(dialog).getByRole("button", {
      name: "Save report.pdf as…",
    }) as HTMLButtonElement;

    fireEvent.click(save);
    await waitFor(() => expect(shell.saveSpaceFileAs).toHaveBeenCalledTimes(1));
    await waitFor(() => expect(save.disabled).toBe(false));
    expect(dialog.querySelector('[role="status"]')).toBeNull();

    shell.saveSpaceFileAs.mockResolvedValueOnce({ ok: false, error: "the disk is full" });
    fireEvent.click(save);
    await waitFor(() =>
      expect(dialog.querySelector('[role="status"]')?.textContent).toBe(
        "Couldn't save this file: the disk is full",
      ),
    );
  });

  it("ignores a late answer from the previous PDF without unlocking the next action", async () => {
    let releaseOld: ((value: unknown) => void) | undefined;
    let releaseNext: ((value: unknown) => void) | undefined;
    const shell = {
      openSpaces: () => {},
      openSpaceFile: vi
        .fn()
        .mockImplementationOnce(
          () =>
            new Promise((resolve) => {
              releaseOld = resolve;
            }),
        )
        .mockImplementationOnce(
          () =>
            new Promise((resolve) => {
              releaseNext = resolve;
            }),
        ),
      saveSpaceFileAs: vi.fn(async () => ({ ok: true })),
    };
    Object.defineProperty(window, "nehaDesktop", { configurable: true, value: shell });
    const [id, setId] = createSignal("f1");
    render(() => (
      <PdfPreview id={id()} name={id() === "f1" ? "first.pdf" : "next.pdf"} onClose={() => {}} />
    ));
    const dialog = await screen.findByRole("dialog");

    fireEvent.click(within(dialog).getByRole("button", { name: "Open first.pdf" }));
    await waitFor(() =>
      expect(
        (within(dialog).getByRole("button", { name: "Open first.pdf" }) as HTMLButtonElement)
          .disabled,
      ).toBe(true),
    );
    flush(() => setId("f2"));
    const next = () =>
      within(screen.getByRole("dialog")).getByRole("button", {
        name: "Open next.pdf",
      }) as HTMLButtonElement;
    await waitFor(() => expect(next().disabled).toBe(false));
    fireEvent.click(next());
    await waitFor(() => expect(next().disabled).toBe(true));

    releaseOld?.({ ok: false, error: "the old file failed" });
    await flush();
    expect(next().disabled).toBe(true);
    expect(screen.getByRole("dialog").textContent).not.toContain("the old file failed");

    releaseNext?.({ ok: true });
    await waitFor(() => expect(next().disabled).toBe(false));
    expect(screen.getByRole("dialog").querySelector('[role="status"]')).toBeNull();
  });

  it("never asks the Space about a PDF", async () => {
    const fetch = vi.spyOn(globalThis, "fetch");
    render(() => <PdfPreview id="f1" name="report.pdf" onClose={() => {}} />);
    const dialog = await screen.findByRole("dialog");
    expect(frame(dialog).getAttribute("src")).toBe("/api/files/f1?inline=1");
    expect(fetch).not.toHaveBeenCalled();
  });
});

describe("PdfPreview of an Office document", () => {
  const MISSING =
    "Some document fonts are not installed on this device and were substituted: SimSun, KaiTi. Layout may differ slightly from Microsoft Office.";

  it("asks the Space once, says it is loading until the answer, and mounts the converted PDF as a Blob", async () => {
    const pending = pendingPreview();
    const blobs = blobUrls();
    render(() => <PdfPreview id="f1" name="report.docx" document onClose={() => {}} />);
    const dialog = await screen.findByRole("dialog");
    expect(pending.fetch).toHaveBeenCalledTimes(1);
    expect(pending.fetch).toHaveBeenCalledWith("/api/files/f1/preview", previewCall);
    // The frame waits for the conversion rather than painting a blank stage.
    expect(dialog.querySelector("iframe")).toBeNull();
    expect(element<HTMLElement>(dialog, ".pdf-preview__loading").textContent).toBe("Loading…");
    expect(blobs.create).not.toHaveBeenCalled();

    pending.answer(convertedPdf());
    await waitFor(() => expect(frame(dialog).getAttribute("src")).toBe("blob:1"));
    expect(frame(dialog).getAttribute("title")).toBe("report.docx");
    expect(blobs.create).toHaveBeenCalledTimes(1);
    // The frame's Blob is the Space's converted PDF, not an error answer.
    const mounted = blobs.create.mock.calls[0]?.[0];
    expect(mounted?.type).toBe("application/pdf");
    expect(await mounted?.text()).toBe("%PDF-1.7");
    expect(dialog.querySelector(".pdf-preview__loading")).toBeNull();
    expect(dialog.querySelector(".pdf-preview__fonts")).toBeNull();
    expect(pending.fetch).toHaveBeenCalledTimes(1);
    // The download fallback still hands out the File itself, not the conversion.
    expect(downloadHref(dialog)).toBe("/api/files/f1");
  });

  it("names the substituted fonts in one quiet line above the document", async () => {
    previewAnswers(convertedPdf(["SimSun", "KaiTi"]));
    blobUrls();
    render(() => <PdfPreview id="f1" name="report.docx" document onClose={() => {}} />);
    const dialog = await screen.findByRole("dialog");
    const fonts = await waitFor(() => element<HTMLElement>(dialog, ".pdf-preview__fonts"));
    expect(fonts.getAttribute("role")).toBe("status");
    expect(fonts.textContent).toBe(MISSING);
    expect(fonts.nextElementSibling).toBe(frame(dialog));
  });

  it.each([
    ["an empty list", "[]"],
    ["a list of other values", "%5B1%2Cnull%5D"],
    ["a JSON object", "%7B%22fonts%22%3A%5B%22SimSun%22%5D%7D"],
    ["a value that is not JSON", "SimSun, KaiTi"],
    ["a broken escape", "%E0%A4%A"],
  ])(
    "reads %s in the font header as no substituted font and still mounts the document",
    async (_case, header) => {
      previewAnswers(
        new Response(new Blob(["%PDF-1.7"]), {
          headers: { "content-type": "application/pdf", "X-Neha-Missing-Fonts": header },
        }),
      );
      blobUrls();
      render(() => <PdfPreview id="f1" name="report.docx" document onClose={() => {}} />);
      const dialog = await screen.findByRole("dialog");
      await waitFor(() => expect(frame(dialog).getAttribute("src")).toBe("blob:1"));
      expect(dialog.querySelector(".pdf-preview__fonts")).toBeNull();
    },
  );

  it("keeps the frame unmounted and offers the fallback when the Space refuses the conversion, then asks again on retry", async () => {
    const fetch = previewAnswers(
      new Response("the engine is unavailable", { status: 503 }),
      convertedPdf(),
    );
    const blobs = blobUrls();
    render(() => <PdfPreview id="f1" name="report.docx" document onClose={() => {}} />);
    const dialog = await screen.findByRole("dialog");
    await waitFor(() => expect(dialog.textContent).toContain("This preview cannot be shown"));
    expect(dialog.querySelector("iframe")).toBeNull();
    expect(blobs.create).not.toHaveBeenCalled();
    expect(downloadHref(dialog)).toBe("/api/files/f1");

    const firstSignal = fetch.mock.calls[0]?.[1]?.signal;
    expect(firstSignal).toBeInstanceOf(AbortSignal);
    fireEvent.click(within(dialog).getByRole("button", { name: "Try again" }));
    await waitFor(() => expect(fetch).toHaveBeenCalledTimes(2));
    expect(fetch).toHaveBeenLastCalledWith("/api/files/f1/preview", previewCall);
    // The refused request is released; the retry goes out on its own signal.
    expect(firstSignal?.aborted).toBe(true);
    const retrySignal = fetch.mock.calls[1]?.[1]?.signal;
    expect(retrySignal).not.toBe(firstSignal);
    expect(retrySignal?.aborted).toBe(false);
    await waitFor(() => expect(frame(dialog).getAttribute("src")).toBe("blob:1"));
    expect(dialog.querySelector(".pdf-preview__failed")).toBeNull();
  });

  it.each([
    ["a network fault", new TypeError("Failed to fetch")],
    ["a body that breaks off", unreadablePdf()],
    ["an error document with a 2xx status", Response.json({ missingFonts: [] })],
  ])("treats %s as a failed preview and never mounts it", async (_case, answer) => {
    previewAnswers(answer);
    const blobs = blobUrls();
    render(() => <PdfPreview id="f1" name="report.docx" document onClose={() => {}} />);
    const dialog = await screen.findByRole("dialog");
    await waitFor(() => expect(dialog.textContent).toContain("This preview cannot be shown"));
    expect(dialog.querySelector("iframe")).toBeNull();
    expect(blobs.create).not.toHaveBeenCalled();
    expect(downloadHref(dialog)).toBe("/api/files/f1");
  });

  it("aborts the conversion when the preview closes and ignores its late answer", async () => {
    const pending = pendingPreview();
    const blobs = blobUrls();
    const [open, setOpen] = createSignal(true);
    render(() => (
      <Show when={open()}>
        <PdfPreview id="f1" name="report.docx" document onClose={() => {}} />
      </Show>
    ));
    await screen.findByRole("dialog");
    expect(pending.signals).toHaveLength(1);
    expect(pending.signals[0]?.aborted).toBe(false);

    flush(() => setOpen(false));
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
    expect(pending.signals[0]?.aborted).toBe(true);

    pending.answer(convertedPdf(["SimSun"]));
    await flush();
    expect(screen.queryByRole("dialog")).toBeNull();
    expect(blobs.create).not.toHaveBeenCalled();
  });

  it("revokes the mounted Blob when the preview closes", async () => {
    previewAnswers(convertedPdf());
    const blobs = blobUrls();
    const [open, setOpen] = createSignal(true);
    render(() => (
      <Show when={open()}>
        <PdfPreview id="f1" name="report.docx" document onClose={() => {}} />
      </Show>
    ));
    const dialog = await screen.findByRole("dialog");
    await waitFor(() => expect(frame(dialog).getAttribute("src")).toBe("blob:1"));
    expect(blobs.revoke).not.toHaveBeenCalled();

    flush(() => setOpen(false));
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
    expect(blobs.revoke).toHaveBeenCalledExactlyOnceWith("blob:1");
  });

  it.each([
    ["a refusal", new Response("unavailable", { status: 503 })],
    ["a converted PDF", convertedPdf(["SimSun"])],
  ])(
    "aborts the previous conversion when the document changes and ignores its late %s",
    async (_case, late) => {
      const pending = pendingPreview();
      pending.fetch.mockResolvedValueOnce(convertedPdf());
      const blobs = blobUrls();
      const [id, setId] = createSignal("f1");
      render(() => (
        <PdfPreview
          id={id()}
          name={id() === "f1" ? "first.docx" : "next.docx"}
          document
          onClose={() => {}}
        />
      ));
      const dialog = await screen.findByRole("dialog");
      expect(pending.fetch).toHaveBeenCalledTimes(1);
      expect(pending.signals[0]?.aborted).toBe(false);

      flush(() => setId("f2"));
      await waitFor(() => expect(frame(dialog).getAttribute("src")).toBe("blob:1"));
      expect(frame(dialog).getAttribute("title")).toBe("next.docx");
      expect(pending.fetch).toHaveBeenCalledTimes(2);
      expect(pending.fetch).toHaveBeenLastCalledWith("/api/files/f2/preview", previewCall);
      expect(pending.signals[0]?.aborted).toBe(true);

      pending.answer(late);
      await flush();
      expect(dialog.querySelector(".pdf-preview__failed")).toBeNull();
      expect(dialog.querySelector(".pdf-preview__fonts")).toBeNull();
      expect(frame(dialog).getAttribute("src")).toBe("blob:1");
      expect(blobs.create).toHaveBeenCalledTimes(1);
    },
  );

  it("revokes the previous Blob when the document changes", async () => {
    previewAnswers(convertedPdf(), convertedPdf());
    const blobs = blobUrls();
    const [id, setId] = createSignal("f1");
    render(() => (
      <PdfPreview
        id={id()}
        name={id() === "f1" ? "first.docx" : "next.docx"}
        document
        onClose={() => {}}
      />
    ));
    const dialog = await screen.findByRole("dialog");
    await waitFor(() => expect(frame(dialog).getAttribute("src")).toBe("blob:1"));
    expect(blobs.revoke).not.toHaveBeenCalled();

    flush(() => setId("f2"));
    await waitFor(() => expect(frame(dialog).getAttribute("src")).toBe("blob:2"));
    expect(blobs.revoke).toHaveBeenCalledExactlyOnceWith("blob:1");
  });

  it("revokes the mounted Blob and asks again when a mounted preview fails and is retried", async () => {
    const fetch = previewAnswers(convertedPdf(), convertedPdf());
    const blobs = blobUrls();
    render(() => <PdfPreview id="f1" name="report.docx" document onClose={() => {}} />);
    const dialog = await screen.findByRole("dialog");
    await waitFor(() => expect(frame(dialog).getAttribute("src")).toBe("blob:1"));

    flush(() => fireEvent.error(frame(dialog)));
    expect(dialog.textContent).toContain("This preview cannot be shown");
    expect(dialog.querySelector("iframe")).toBeNull();

    fireEvent.click(within(dialog).getByRole("button", { name: "Try again" }));
    await waitFor(() => expect(frame(dialog).getAttribute("src")).toBe("blob:2"));
    expect(fetch).toHaveBeenCalledTimes(2);
    expect(blobs.revoke).toHaveBeenCalledExactlyOnceWith("blob:1");
  });
});
