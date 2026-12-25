import { cleanup, fireEvent, render, screen, waitFor } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { locateDocumentRow, revealDocumentFile } from "@/pages/chat/ui/chat/fileGroups";
import type { FileSummary } from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import { createFoldController } from "@/shared/lib/chat";
import { closeShortcutLayer, forgetShortcutLayers, shortcutFor } from "@/shared/lib/interaction";
import MessageFiles from "./MessageFiles";

function fileOf(id: string, name: string, mediaType: string, size = 2048): FileSummary {
  return {
    id,
    chat: "h1",
    name,
    media_type: mediaType,
    size,
    sha256: "ab".repeat(32),
    author: { kind: "user", id: "u1" },
    at: "2026-01-01T00:00:00.000Z",
    seq: "1",
  };
}

function image(id: string, name = `${id}.png`): FileSummary {
  return fileOf(id, name, "image/png");
}

function pdf(id: string, name: string, size = 2048): FileSummary {
  return fileOf(id, name, "application/pdf", size);
}

function text(id: string, name: string): FileSummary {
  return fileOf(id, name, "text/plain", 512);
}

function records(...files: FileSummary[]): Record<string, FileSummary> {
  return Object.fromEntries(files.map((file) => [file.id, file]));
}

// The app shell owns one document keydown listener that closes the top
// shortcut layer on Escape. Keep that real path in tests of DialogShell.
function useEscapeShortcuts() {
  const onKeyDown = (event: KeyboardEvent) => {
    const press = shortcutFor(event);
    if (press?.id !== "escape" || event.defaultPrevented) return;
    if (closeShortcutLayer()) event.preventDefault();
  };
  document.addEventListener("keydown", onKeyDown);
  return () => document.removeEventListener("keydown", onKeyDown);
}

beforeEach(() => setLocale("en-US"));

afterEach(() => {
  cleanup();
  forgetShortcutLayers();
  document.body.replaceChildren();
  Reflect.deleteProperty(window, "nehaDesktop");
});

describe("a Message's images", () => {
  it("keeps one image natural, grids two to four in two columns, and five to ten in three", () => {
    const one = render(() => <MessageFiles ids={["i1"]} files={records(image("i1"))} />);
    expect(one.container.querySelector('.message-images[data-layout="single"]')).toBeTruthy();
    one.unmount();

    const three = render(() => (
      <MessageFiles
        ids={["i1", "i2", "i3"]}
        files={records(image("i1"), image("i2"), image("i3"))}
      />
    ));
    expect(three.container.querySelector('.message-images[data-layout="two"]')).toBeTruthy();
    three.unmount();

    const ids = ["i1", "i2", "i3", "i4", "i5"];
    const five = render(() => (
      <MessageFiles ids={ids} files={records(...ids.map((id) => image(id)))} />
    ));
    expect(five.container.querySelector('.message-images[data-layout="three"]')).toBeTruthy();
  });

  it("opens the message's images in one lightbox and steps with the arrow keys", async () => {
    const removeShortcut = useEscapeShortcuts();
    try {
      const view = render(() => (
        <MessageFiles
          ids={["i1", "i2", "i3"]}
          files={records(image("i1"), image("i2"), image("i3"))}
        />
      ));
      const triggers = view.container.querySelectorAll<HTMLButtonElement>(".message-image");
      expect(triggers).toHaveLength(3);
      flush(() => fireEvent.click(triggers[0]!, { detail: 1 }));
      const dialog = await waitFor(() => screen.getByRole("dialog"));
      expect(dialog.querySelector("img")?.getAttribute("src")).toBe("/api/files/i1?inline=1");
      expect(dialog.querySelector(".file-lightbox__counter")?.textContent).toBe("1 of 3");

      flush(() => fireEvent.keyDown(document, { key: "ArrowRight" }));
      expect(dialog.querySelector("img")?.getAttribute("src")).toBe("/api/files/i2?inline=1");
      expect(dialog.querySelector(".file-lightbox__counter")?.textContent).toBe("2 of 3");
      flush(() => fireEvent.keyDown(document, { key: "ArrowLeft" }));
      expect(dialog.querySelector("img")?.getAttribute("src")).toBe("/api/files/i1?inline=1");

      flush(() => fireEvent.keyDown(document, { key: "Escape" }));
      await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
      await waitFor(() => expect(document.activeElement).toBe(triggers[0]));
    } finally {
      removeShortcut();
    }
  });

  it("falls back to the download card when an image cannot paint", () => {
    const view = render(() => (
      <MessageFiles ids={["i1"]} files={records(image("i1", "broken.png"))} />
    ));
    const preview = view.container.querySelector<HTMLImageElement>(".message-image__img");
    expect(preview).toBeTruthy();
    flush(() => fireEvent.error(preview!));
    expect(view.container.querySelector(".message-image")).toBeNull();
    const card = view.container.querySelector<HTMLAnchorElement>(".file-card");
    expect(card?.getAttribute("href")).toBe("/api/files/i1");
    expect(card?.download).toBe("broken.png");
  });
});

describe("a Message's audio", () => {
  afterEach(() => vi.restoreAllMocks());

  it("plays, seeks, changes speed, and falls back to the File card on a decode error", async () => {
    const play = vi
      .spyOn(HTMLMediaElement.prototype, "play")
      .mockImplementation(() => Promise.resolve());
    const pause = vi.spyOn(HTMLMediaElement.prototype, "pause").mockImplementation(() => {});
    const audioFile = fileOf("a1", "voice.mp3", "audio/mpeg", 4096);
    const view = render(() => <MessageFiles ids={["a1"]} files={records(audioFile)} />);
    const audio = view.container.querySelector<HTMLAudioElement>("audio");
    expect(audio?.getAttribute("src")).toBe("/api/files/a1?inline=1");
    expect(audio?.getAttribute("preload")).toBe("metadata");

    Object.defineProperty(audio!, "duration", { configurable: true, value: 125 });
    flush(() => fireEvent(audio!, new Event("loadedmetadata")));
    expect(view.container.querySelector(".audio-player__times")?.textContent).toBe("0:002:05");

    const seek = view.container.querySelector<HTMLInputElement>(".audio-player__seek");
    expect(seek?.getAttribute("aria-label")).toBe("Seek voice.mp3");
    flush(() => fireEvent.input(seek!, { target: { value: "30" } }));
    expect(seek?.getAttribute("aria-valuetext")).toBe("0:30 / 2:05");

    flush(() => fireEvent.click(screen.getByRole("button", { name: "1.5x" })));
    expect(audio!.playbackRate).toBe(1.5);

    const toggle = view.container.querySelector<HTMLButtonElement>(".audio-player__toggle");
    flush(() => fireEvent.click(toggle!));
    expect(play).toHaveBeenCalledTimes(1);
    expect(toggle?.getAttribute("aria-label")).toBe("Play voice.mp3");
    pause.mockClear();

    flush(() => fireEvent.error(audio!));
    expect(view.container.querySelector(".audio-player")).toBeNull();
    const card = view.container.querySelector<HTMLAnchorElement>(".file-card");
    expect(card?.getAttribute("href")).toBe("/api/files/a1");
    expect(card?.download).toBe("voice.mp3");
  });
});

describe("a Message's other Files", () => {
  it("opens and closes an isolated PDF preview", async () => {
    const pdf = fileOf("p1", "report.pdf", "application/pdf");
    const view = render(() => <MessageFiles ids={["p1"]} files={records(pdf)} />);
    const trigger = view.container.querySelector<HTMLButtonElement>(".file-card__open");
    expect(trigger?.getAttribute("aria-label")).toBe("View PDF report.pdf");
    flush(() => fireEvent.click(trigger!, { detail: 1 }));
    const dialog = await waitFor(() => screen.getByRole("dialog"));
    expect(dialog.querySelector("iframe")?.getAttribute("src")).toBe("/api/files/p1?inline=1");
    flush(() => fireEvent.click(screen.getByRole("button", { name: "Close preview" })));
    await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
  });

  it("keeps a non-whitelist type as a download card", () => {
    const html = fileOf("h1", "page.html", "text/html");
    const view = render(() => <MessageFiles ids={["h1"]} files={records(html)} />);
    expect(view.container.querySelector(".message-image")).toBeNull();
    expect(view.container.querySelector("iframe")).toBeNull();
    const card = view.container.querySelector<HTMLAnchorElement>(".file-card");
    expect(card?.getAttribute("href")).toBe("/api/files/h1");
    expect(card?.download).toBe("page.html");
  });
});

describe("the single-Chat document list", () => {
  const themed = [
    pdf("d1", "西湖晨读 · 学生版.pdf"),
    pdf("d2", "西湖晨读 · 教师版.pdf"),
    pdf("d3", "西湖晨读 · 听力练习.pdf"),
    pdf("d4", "西湖晨读 · 写作自评表.pdf"),
  ];

  it("folds four document rows under a shared topic and expands in place", () => {
    const view = render(() => (
      <MessageFiles
        enhanced
        messageId="m1"
        chatId="c1"
        ids={["d1", "d2", "d3", "d4"]}
        files={records(...themed)}
      />
    ));
    const sheet = view.container.querySelector<HTMLElement>(".message-docs");
    expect(sheet?.dataset.docGroup).toBe("doc:c1:m1:d1");
    expect(sheet?.dataset.foldable).toBe("true");
    const head = view.container.querySelector<HTMLButtonElement>(".message-docs__head");
    expect(head?.getAttribute("aria-expanded")).toBe("false");
    expect(head?.textContent).toContain("西湖晨读");
    expect(head?.textContent).toContain("View all 4 files");

    const rows = Array.from(view.container.querySelectorAll<HTMLElement>("[data-file]"));
    expect(rows.map((row) => row.dataset.file)).toEqual(["d1", "d2", "d3", "d4"]);
    expect(rows[0]?.hidden).toBe(false);
    expect(rows[1]?.hidden).toBe(false);
    expect(rows[2]?.hidden).toBe(true);
    expect(rows[3]?.hidden).toBe(true);

    // A themed row shows its short label while the full name stays on the
    // title, accessible name, and download name; type and size stay readable.
    const firstName = rows[0]?.querySelector<HTMLElement>(".file-card-doc__name");
    expect(firstName?.textContent).toBe("学生版");
    expect(firstName?.getAttribute("title")).toBeNull();
    vi.useFakeTimers();
    try {
      fireEvent.mouseEnter(firstName as HTMLElement);
      vi.advanceTimersByTime(400);
      flush();
      expect(document.querySelector('[role="tooltip"]')?.textContent).toBe("西湖晨读 · 学生版.pdf");
      fireEvent.mouseLeave(firstName as HTMLElement);
      flush();
    } finally {
      vi.useRealTimers();
    }
    const firstDownload = rows[0]?.querySelector<HTMLAnchorElement>(".file-card__download");
    expect(firstDownload?.getAttribute("href")).toBe("/api/files/d1");
    expect(firstDownload?.download).toBe("西湖晨读 · 学生版.pdf");
    expect(firstDownload?.getAttribute("aria-label")).toBe("Download 西湖晨读 · 学生版.pdf");
    expect(rows[0]?.querySelector(".file-card-doc__meta")?.textContent).toContain("PDF");
    expect(rows[0]?.querySelector(".file-card-doc__meta")?.textContent).toContain("2.0 KiB");
    // One download control per row; the PDF main area is the preview button.
    expect(rows[0]?.querySelectorAll("a[download]")).toHaveLength(1);
    const preview = rows[0]?.querySelector<HTMLButtonElement>(".file-card-doc__open");
    expect(preview?.getAttribute("aria-label")).toBe("View PDF 西湖晨读 · 学生版.pdf");

    flush(() => fireEvent.click(head!, { detail: 1 }));
    expect(head?.getAttribute("aria-expanded")).toBe("true");
    expect(head?.textContent).toContain("Collapse");
    expect(rows.every((row) => row.hidden === false)).toBe(true);

    flush(() => fireEvent.click(head!, { detail: 1 }));
    expect(head?.getAttribute("aria-expanded")).toBe("false");
    expect(rows[2]?.hidden).toBe(true);
    expect(rows[3]?.hidden).toBe(true);
  });

  it("lists one to three documents without a folder header and keeps full names", () => {
    const view = render(() => (
      <MessageFiles
        enhanced
        messageId="m1"
        chatId="c1"
        ids={["d1", "d2", "d3"]}
        files={records(themed[0]!, themed[1]!, themed[2]!)}
      />
    ));
    expect(view.container.querySelector(".message-docs__head")).toBeNull();
    const rows = Array.from(view.container.querySelectorAll<HTMLElement>(".message-docs__row"));
    expect(rows).toHaveLength(3);
    expect(rows.every((row) => row.hidden === false)).toBe(true);
    expect(rows[0]?.querySelector(".file-card-doc__name")?.textContent).toBe(
      "西湖晨读 · 学生版.pdf",
    );
    expect(rows[0]?.querySelectorAll("a[download]")).toHaveLength(1);
  });

  it("uses the plain Files title when four documents share no topic", () => {
    const files = [
      pdf("d1", "课堂流程.pdf"),
      text("d2", "英文原文.txt"),
      pdf("d3", "听力练习.pdf"),
      text("d4", "词汇表.csv"),
    ];
    const view = render(() => (
      <MessageFiles
        enhanced
        messageId="m1"
        chatId="c1"
        ids={["d1", "d2", "d3", "d4"]}
        files={records(...files)}
      />
    ));
    const head = view.container.querySelector(".message-docs__head");
    expect(head?.textContent).toContain("Files");
    expect(head?.textContent).toContain("View all 4 files");
    const rows = Array.from(view.container.querySelectorAll<HTMLElement>("[data-file]"));
    expect(rows[0]?.querySelector(".file-card-doc__name")?.textContent).toBe("课堂流程.pdf");
    expect(rows[1]?.querySelector(".file-card-doc__name")?.textContent).toBe("英文原文.txt");
  });

  it("keeps unknown, missing-metadata, and failed-preview Files standalone and safe", () => {
    const html = fileOf("h1", "page.html", "text/html");
    const view = render(() => (
      <MessageFiles
        enhanced
        messageId="m1"
        chatId="c1"
        ids={["d1", "h1", "missing"]}
        files={records(themed[0]!, html)}
      />
    ));
    // One ordinary document is a row; the unknown and metadata-pending ones
    // stay outside the document list.
    expect(view.container.querySelectorAll(".message-docs__row")).toHaveLength(1);
    const htmlRow = view.container.querySelector<HTMLElement>('[data-file="h1"]');
    expect(htmlRow?.querySelector<HTMLAnchorElement>("a.file-card")?.getAttribute("href")).toBe(
      "/api/files/h1",
    );
    expect(htmlRow?.querySelector("iframe")).toBeNull();
    const missingRow = view.container.querySelector<HTMLElement>('[data-file="missing"]');
    expect(missingRow?.textContent).toContain("File");
    expect(missingRow?.textContent).not.toContain("missing");
    expect(missingRow?.querySelector<HTMLAnchorElement>("a[download]")?.getAttribute("href")).toBe(
      "/api/files/missing",
    );
  });

  it("opens the isolated PDF preview from a document row and returns focus on close", async () => {
    const removeShortcut = useEscapeShortcuts();
    try {
      const view = render(() => (
        <MessageFiles
          enhanced
          messageId="m1"
          chatId="c1"
          ids={["d1", "d2"]}
          files={records(themed[0]!, themed[1]!)}
        />
      ));
      const trigger = view.container.querySelector<HTMLButtonElement>(".file-card-doc__open");
      flush(() => fireEvent.click(trigger!, { detail: 1 }));
      const dialog = await waitFor(() => screen.getByRole("dialog"));
      expect(dialog.querySelector("iframe")?.getAttribute("src")).toBe("/api/files/d1?inline=1");
      flush(() => fireEvent.keyDown(document, { key: "Escape" }));
      await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
      await waitFor(() => expect(document.activeElement).toBe(trigger));
    } finally {
      removeShortcut();
    }
  });

  it("keeps a fourth arriving File from hiding the row the reader is working in", async () => {
    const [ids, setIds] = createSignal(["d1", "d2", "d3"]);
    const view = render(() => (
      <MessageFiles enhanced messageId="m1" chatId="c1" ids={ids()} files={records(...themed)} />
    ));
    expect(view.container.querySelector(".message-docs__head")).toBeNull();
    const thirdRow = view.container.querySelector<HTMLElement>('[data-file="d3"]');
    const thirdControl = thirdRow?.querySelector<HTMLButtonElement>(".file-card-doc__open");
    flush(() => thirdControl!.focus());
    expect(document.activeElement).toBe(thirdControl);

    flush(() => setIds(["d1", "d2", "d3", "d4"]));
    await waitFor(() =>
      expect(
        view.container.querySelector(".message-docs__head")?.getAttribute("aria-expanded"),
      ).toBe("true"),
    );
    expect(thirdRow?.hidden).toBe(false);
    expect(thirdRow?.querySelector<HTMLButtonElement>(".file-card-doc__open")).toBe(
      document.activeElement,
    );
  });

  it("keeps a row visible while its PDF preview is open and a fourth File arrives", async () => {
    const removeShortcut = useEscapeShortcuts();
    try {
      const [ids, setIds] = createSignal(["d1", "d2", "d3"]);
      const view = render(() => (
        <MessageFiles enhanced messageId="m1" chatId="c1" ids={ids()} files={records(...themed)} />
      ));
      const thirdRow = view.container.querySelector<HTMLElement>('[data-file="d3"]');
      const trigger = thirdRow?.querySelector<HTMLButtonElement>(".file-card-doc__open");
      flush(() => trigger!.focus());
      flush(() => fireEvent.click(trigger!, { detail: 1 }));
      await waitFor(() => screen.getByRole("dialog"));

      flush(() => setIds(["d1", "d2", "d3", "d4"]));
      await waitFor(() =>
        expect(
          view.container.querySelector(".message-docs__head")?.getAttribute("aria-expanded"),
        ).toBe("true"),
      );
      expect(thirdRow?.hidden).toBe(false);
      expect(screen.getByRole("dialog")).toBeTruthy();

      flush(() => fireEvent.keyDown(document, { key: "Escape" }));
      await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
      await waitFor(() => expect(document.activeElement).toBe(trigger));
    } finally {
      removeShortcut();
    }
  });

  it("exposes a stable locate and auto-expand contract for A2", () => {
    const controller = createFoldController();
    const view = render(() => (
      <article data-message="m1">
        <MessageFiles
          enhanced
          messageId="m1"
          chatId="c1"
          fold={controller}
          ids={["d1", "d2", "d3", "d4"]}
          files={records(...themed)}
        />
      </article>
    ));
    const row = locateDocumentRow(view.container, "m1", "d3");
    expect(row?.dataset.file).toBe("d3");
    expect(row?.hidden).toBe(true);
    expect(locateDocumentRow(view.container, "m1", "missing")).toBeNull();
    const head = view.container.querySelector<HTMLButtonElement>(".message-docs__head");

    let revealed: ReturnType<typeof revealDocumentFile> | undefined;
    flush(() => {
      revealed = revealDocumentFile({
        root: view.container,
        messageId: "m1",
        fileId: "d3",
        controller,
      });
    });
    expect(revealed?.groupKey).toBe("doc:c1:m1:d1");
    expect(revealed?.foldable).toBe(true);
    expect(revealed?.autoExpanded).toBe(true);
    expect(controller.isAutoExpanded("doc:c1:m1:d1")).toBe(true);
    expect(row?.hidden).toBe(false);
    expect(head?.getAttribute("aria-expanded")).toBe("true");

    // A reader's own toggle clears the automatic marker; returning only folds
    // groups the reader never touched.
    flush(() => fireEvent.click(head!, { detail: 1 }));
    expect(controller.isAutoExpanded("doc:c1:m1:d1")).toBe(false);
    expect(controller.collapseAuto("doc:c1:m1:d1")).toBe(false);
    expect(row?.hidden).toBe(true);
  });
});

describe("the single-Chat image group", () => {
  it("folds two images behind a stack and expands only when asked", () => {
    const view = render(() => (
      <MessageFiles
        enhanced
        messageId="m1"
        chatId="c1"
        ids={["i1", "i2"]}
        files={records(image("i1", "a.png"), image("i2", "b.png"))}
      />
    ));
    const group = view.container.querySelector<HTMLElement>(".message-images");
    expect(group?.dataset.enhanced).toBe("true");
    expect(group?.dataset.layout).toBe("two");
    expect(group?.dataset.open).toBe("false");
    expect(group?.querySelectorAll(".message-images__stack-img")).toHaveLength(2);
    expect(group?.querySelectorAll(".message-image")).toHaveLength(2);
    const stack = group?.querySelector<HTMLButtonElement>(".message-images__stack");
    expect(stack?.getAttribute("aria-label")).toBe("Compare the two images");
    const toggle = group?.querySelector<HTMLButtonElement>(".message-images__toggle");
    expect(toggle?.getAttribute("aria-expanded")).toBe("false");
    expect(toggle?.textContent).toContain("Compare side by side");
    // The stacked previews are decorative; only the stack control represents
    // them in the tab order while folded.
    expect(
      Array.from(group?.querySelectorAll(".message-images__stack-img") ?? []).every(
        (preview) =>
          preview.getAttribute("alt") === "" && preview.getAttribute("aria-hidden") === "true",
      ),
    ).toBe(true);

    flush(() => fireEvent.click(stack!, { detail: 1 }));
    expect(group?.dataset.open).toBe("true");
    expect(toggle?.getAttribute("aria-expanded")).toBe("true");
    expect(toggle?.textContent).toContain("Collapse");
    expect(screen.queryByRole("dialog")).toBeNull();

    flush(() => fireEvent.click(toggle!, { detail: 1 }));
    expect(group?.dataset.open).toBe("false");
    expect(toggle?.getAttribute("aria-expanded")).toBe("false");
  });

  it("labels three to ten images with the total count and labels every expanded image with name and number", () => {
    const ids = ["i1", "i2", "i3", "i4", "i5", "i6"];
    const view = render(() => (
      <MessageFiles
        enhanced
        messageId="m1"
        chatId="c1"
        ids={ids}
        files={records(...ids.map((id, index) => image(id, `湖${index + 1}.png`)))}
      />
    ));
    const group = view.container.querySelector<HTMLElement>(".message-images");
    expect(group?.dataset.layout).toBe("three");
    expect(group?.querySelectorAll(".message-images__stack-img")).toHaveLength(3);
    const toggle = group?.querySelector<HTMLButtonElement>(".message-images__toggle");
    expect(toggle?.textContent).toContain("View all 6 images");
    const stack = group?.querySelector<HTMLButtonElement>(".message-images__stack");
    expect(stack?.getAttribute("aria-label")).toBe("Show 6 images");
    const prints = Array.from(group?.querySelectorAll<HTMLButtonElement>(".message-image") ?? []);
    expect(prints.map((print) => print.getAttribute("aria-label"))).toEqual([
      "View image 1 of 6: 湖1.png",
      "View image 2 of 6: 湖2.png",
      "View image 3 of 6: 湖3.png",
      "View image 4 of 6: 湖4.png",
      "View image 5 of 6: 湖5.png",
      "View image 6 of 6: 湖6.png",
    ]);
    expect(prints.map((print) => print.dataset.file)).toEqual(ids);
  });

  it("keeps one image natural with no fold control", () => {
    const view = render(() => (
      <MessageFiles
        enhanced
        messageId="m1"
        chatId="c1"
        ids={["i1"]}
        files={records(image("i1", "solo.png"))}
      />
    ));
    const group = view.container.querySelector<HTMLElement>(".message-images");
    expect(group?.dataset.layout).toBe("single");
    expect(group?.querySelector(".message-images__stack")).toBeNull();
    expect(group?.querySelector(".message-images__toggle")).toBeNull();
    const trigger = group?.querySelector<HTMLButtonElement>(".message-image");
    expect(trigger?.getAttribute("aria-label")).toBe("View image solo.png");
  });

  it("steps across image segments within the same Message and returns to the trigger", async () => {
    const removeShortcut = useEscapeShortcuts();
    try {
      const view = render(() => (
        <MessageFiles
          enhanced
          messageId="m1"
          chatId="c1"
          ids={["i1", "i2", "p1", "i3"]}
          files={records(
            image("i1", "一.png"),
            image("i2", "二.png"),
            pdf("p1", "说明.pdf"),
            image("i3", "三.png"),
          )}
        />
      ));
      const groups = view.container.querySelectorAll<HTMLElement>(".message-images");
      expect(groups).toHaveLength(2);
      const trigger = groups[0]!.querySelectorAll<HTMLButtonElement>(".message-image")[1]!;
      flush(() => fireEvent.click(trigger, { detail: 1 }));
      const dialog = await waitFor(() => screen.getByRole("dialog"));
      expect(dialog.querySelector("img")?.getAttribute("src")).toBe("/api/files/i2?inline=1");
      expect(dialog.querySelector(".file-lightbox__counter")?.textContent).toBe("2 of 3");
      flush(() => fireEvent.keyDown(document, { key: "ArrowRight" }));
      expect(dialog.querySelector("img")?.getAttribute("src")).toBe("/api/files/i3?inline=1");
      expect(dialog.querySelector(".file-lightbox__counter")?.textContent).toBe("3 of 3");
      flush(() => fireEvent.keyDown(document, { key: "Escape" }));
      await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
      await waitFor(() => expect(document.activeElement).toBe(trigger));
    } finally {
      removeShortcut();
    }
  });

  it("falls back to the same Message's visible operation when the trigger degrades while open", async () => {
    const removeShortcut = useEscapeShortcuts();
    try {
      const view = render(() => (
        <MessageFiles
          enhanced
          messageId="m1"
          chatId="c1"
          ids={["i1", "i2", "i3"]}
          files={records(image("i1", "一.png"), image("i2", "二.png"), image("i3", "三.png"))}
        />
      ));
      const trigger = view.container.querySelector<HTMLButtonElement>(
        '.message-image[data-file="i2"]',
      );
      flush(() => fireEvent.click(trigger!, { detail: 1 }));
      await waitFor(() => screen.getByRole("dialog"));

      // The image fails while its original is open: the thumbnail leaves the
      // group and its fallback download card takes over that File's place.
      const thumbnail = trigger!.querySelector("img")!;
      flush(() => fireEvent.error(thumbnail));
      await waitFor(() =>
        expect(view.container.querySelector('[data-file="i2"] .file-card')).not.toBeNull(),
      );
      expect(
        view.container.querySelector('[data-file="i2"] a[download]')?.getAttribute("href"),
      ).toBe("/api/files/i2");

      flush(() => fireEvent.keyDown(document, { key: "Escape" }));
      await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
      const fallback = view.container.querySelector<HTMLAnchorElement>(
        '[data-file="i2"] a[download]',
      );
      await waitFor(() => expect(document.activeElement).toBe(fallback));
      expect(view.container.querySelector(".composer")).toBeNull();
    } finally {
      removeShortcut();
    }
  });

  it("splits an image group around a failed image and keeps the fallback's own actions", () => {
    const view = render(() => (
      <MessageFiles
        enhanced
        messageId="m1"
        chatId="c1"
        ids={["i1", "i2", "i3"]}
        files={records(image("i1", "一.png"), image("i2", "二.png"), image("i3", "三.png"))}
      />
    ));
    expect(view.container.querySelectorAll(".message-images")).toHaveLength(1);
    const broken = view.container.querySelector<HTMLImageElement>(
      '.message-image[data-file="i2"] img',
    );
    flush(() => fireEvent.error(broken!));
    expect(view.container.querySelectorAll(".message-images")).toHaveLength(2);
    const fallback = view.container.querySelector<HTMLElement>('[data-file="i2"] .file-card');
    expect(fallback?.getAttribute("href")).toBe("/api/files/i2");
    expect(fallback?.getAttribute("download")).toBe("二.png");
  });
});

describe("the original File list outside a single Chat", () => {
  it("keeps Group, Thread, and TaskThread Files in their original cards and grids", () => {
    const docs = ["p1", "p2", "p3", "p4"].map((id, index) =>
      fileOf(id, `doc${index + 1}.pdf`, "application/pdf"),
    );
    const docView = render(() => (
      <MessageFiles ids={["p1", "p2", "p3", "p4"]} files={records(...docs)} />
    ));
    expect(docView.container.querySelector(".message-docs")).toBeNull();
    expect(docView.container.querySelector(".message-docs__head")).toBeNull();
    expect(docView.container.querySelectorAll(".file-card")).toHaveLength(4);
    docView.unmount();

    const images = render(() => (
      <MessageFiles
        ids={["i1", "i2"]}
        files={records(image("i1", "a.png"), image("i2", "b.png"))}
      />
    ));
    const group = images.container.querySelector<HTMLElement>(".message-images");
    expect(group?.dataset.layout).toBe("two");
    expect(group?.dataset.enhanced).toBeUndefined();
    expect(group?.querySelector(".message-images__stack")).toBeNull();
    expect(group?.querySelector(".message-images__toggle")).toBeNull();
    expect(images.container.querySelectorAll(".message-image")).toHaveLength(2);
  });
});

describe("a Message's File menus", () => {
  function rightClick(target: Element): MouseEvent {
    const event = new MouseEvent("contextmenu", {
      bubbles: true,
      cancelable: true,
      button: 2,
      clientX: 40,
      clientY: 30,
    });
    target.dispatchEvent(event);
    return event;
  }

  it("leaves the browser's own menu on a Message image", () => {
    const enhanced = render(() => (
      <MessageFiles
        enhanced
        messageId="m1"
        chatId="c1"
        ids={["i1"]}
        files={records(image("i1", "solo.png"))}
      />
    ));
    const enhancedEvent = rightClick(
      enhanced.container.querySelector<HTMLElement>(".message-image")!,
    );
    expect(enhancedEvent.defaultPrevented).toBe(false);
    expect(document.querySelector('[role="menu"]')).toBeNull();
    enhanced.unmount();

    const plain = render(() => (
      <MessageFiles ids={["i1"]} files={records(image("i1", "solo.png"))} />
    ));
    const plainEvent = rightClick(plain.container.querySelector<HTMLElement>(".message-image")!);
    expect(plainEvent.defaultPrevented).toBe(false);
    expect(document.querySelector('[role="menu"]')).toBeNull();
  });

  it("gives an ordinary File card the shared menu and opens its PDF reader", async () => {
    const view = render(() => (
      <MessageFiles ids={["p1"]} files={records(pdf("p1", "report.pdf"))} />
    ));
    const card = view.container.querySelector<HTMLElement>(".file-card--document");
    if (!card) throw new Error("no PDF File card");
    const event = rightClick(card);
    expect(event.defaultPrevented).toBe(true);
    await waitFor(() => expect(document.querySelector('[role="menu"]')).toBeTruthy());
    expect(
      [...document.querySelectorAll<HTMLElement>("[data-file-menu-action]")].map(
        (item) => item.dataset.fileMenuAction,
      ),
    ).toEqual(["preview", "download"]);
    flush(() => {
      const preview = document.querySelector<HTMLButtonElement>(
        '[data-file-menu-action="preview"]',
      );
      if (!preview) throw new Error("no preview item");
      fireEvent.click(preview);
    });
    const dialog = await waitFor(() => screen.getByRole("dialog"));
    expect(dialog.querySelector("iframe")?.getAttribute("src")).toBe("/api/files/p1?inline=1");
  });
});
