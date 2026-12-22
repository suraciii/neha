import { cleanup, fireEvent, render, screen, waitFor, within } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { setLocale } from "@/shared/i18n";
import { forgetShortcutLayers } from "@/shared/lib/interaction";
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

beforeEach(() => setLocale("en-US"));

afterEach(() => {
  cleanup();
  forgetShortcutLayers();
  vi.restoreAllMocks();
  Reflect.deleteProperty(window, "nehaDesktop");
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
});
