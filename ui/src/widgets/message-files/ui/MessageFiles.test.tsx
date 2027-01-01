import { cleanup, fireEvent, render, screen, waitFor, within } from "@solidjs/testing-library";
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

  it("keeps a failed image in place with Retry and a download fallback", () => {
    const view = render(() => (
      <MessageFiles ids={["i1"]} files={records(image("i1", "broken.png"))} />
    ));
    const preview = view.container.querySelector<HTMLImageElement>("[data-image-thumb]");
    expect(preview).toBeTruthy();
    flush(() => fireEvent.error(preview!));
    expect(view.container.querySelector('[data-image-failed="true"]')).toBeTruthy();
    expect(view.container.querySelector("[data-image-failure-text]")?.textContent).toBe(
      "Image failed to load",
    );
    const retry = view.container.querySelector<HTMLButtonElement>("[data-image-retry]");
    expect(retry?.textContent).toBe("Retry");
    const download = view.container.querySelector<HTMLAnchorElement>("[data-image-download]");
    expect(download?.getAttribute("href")).toBe("/api/files/i1");
    expect(download?.download).toBe("broken.png");
    flush(() => fireEvent.click(retry!));
    expect(view.container.querySelector('[data-image-failed="true"]')).toBeNull();
    expect(
      view.container.querySelector<HTMLImageElement>("[data-image-thumb]")?.getAttribute("src"),
    ).toBe("/api/files/i1?inline=1&thumb=md&retry=1");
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
    expect(rows[0]?.querySelector(".file-card-doc__meta")?.textContent).toContain("2.0 KB");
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
  it("keeps two images in a square grid with no fold control", () => {
    const view = render(() => (
      <MessageFiles
        enhanced
        messageId="m1"
        chatId="c1"
        ids={["i1", "i2"]}
        files={records(image("i1", "a.png"), image("i2", "b.png"))}
      />
    ));
    const group = view.container.querySelector<HTMLElement>('[data-enhanced="true"]');
    expect(group?.dataset.layout).toBe("two");
    expect(group?.dataset.foldable).toBe("false");
    expect(group?.querySelector("[data-image-stack]")).toBeNull();
    expect(group?.querySelector("[data-image-toggle]")).toBeNull();
    expect(group?.querySelectorAll("[data-image-grid] [data-file]")).toHaveLength(2);
  });

  it("folds three to ten images into the v4 micro-fan and expands in place", async () => {
    const removeShortcut = useEscapeShortcuts();
    try {
      const ids = ["i1", "i2", "i3", "i4", "i5"];
      const view = render(() => (
        <MessageFiles
          enhanced
          messageId="m1"
          chatId="c1"
          ids={ids}
          files={records(...ids.map((id) => image(id)))}
        />
      ));
      const group = view.container.querySelector<HTMLElement>('[data-enhanced="true"]');
      expect(group?.dataset.layout).toBe("three");
      expect(group?.dataset.foldable).toBe("true");
      expect(group?.dataset.foldTier).toBe("5");
      expect(group?.dataset.open).toBe("false");
      const stack = group?.querySelector<HTMLButtonElement>("[data-image-stack]");
      expect(stack?.getAttribute("aria-label")).toBe("View image 1 of 5: i1.png");
      const leaves = Array.from(group?.querySelectorAll<HTMLElement>("[data-image-leaf]") ?? []);
      expect(leaves).toHaveLength(5);
      const angles = leaves
        .map((leaf) => Number.parseFloat(leaf.style.getPropertyValue("--fold-tilt")))
        .sort((left, right) => left - right);
      expect(angles).toEqual([-8, -4, 0, 4, 8]);
      expect(leaves.at(-1)?.dataset.cover).toBe("true");
      expect(leaves.at(-1)?.style.getPropertyValue("--fold-tilt")).toBe("0deg");
      expect(group?.querySelector("[data-image-count]")?.textContent).toBe("5");
      const toggle = group?.querySelector<HTMLButtonElement>("[data-image-toggle]");
      expect(toggle?.getAttribute("aria-expanded")).toBe("false");
      expect(toggle?.getAttribute("aria-controls")).toBe(
        group?.querySelector("[data-image-grid]")?.id,
      );
      expect(toggle?.textContent).toContain("Show all 5");

      // Clicking the stack opens the first image directly, not the grid.
      flush(() => fireEvent.click(stack!, { detail: 1 }));
      const dialog = await waitFor(() => screen.getByRole("dialog"));
      expect(within(dialog).getByText("1 of 5")).toBeTruthy();
      expect(dialog.querySelector("img")?.getAttribute("src")).toBe("/api/files/i1?inline=1");
      flush(() => fireEvent.keyDown(document, { key: "Escape" }));
      await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
      await waitFor(() => expect(document.activeElement).toBe(stack));

      flush(() => fireEvent.click(toggle!, { detail: 1 }));
      expect(group?.dataset.open).toBe("true");
      expect(toggle?.getAttribute("aria-expanded")).toBe("true");
      expect(toggle?.textContent).toContain("Collapse");
      expect(document.activeElement).toBe(toggle);
      expect(screen.queryByRole("dialog")).toBeNull();

      flush(() => fireEvent.click(toggle!, { detail: 1 }));
      expect(group?.dataset.open).toBe("false");
      expect(toggle?.getAttribute("aria-expanded")).toBe("false");
      expect(document.activeElement).toBe(toggle);
    } finally {
      removeShortcut();
    }
  });

  it("uses the 3/4/5-leaf angle tiers for the micro-fan", () => {
    const renderGroup = (count: number) => {
      const ids = Array.from({ length: count }, (_, index) => `i${index + 1}`);
      return render(() => (
        <MessageFiles
          enhanced
          messageId="m1"
          chatId="c1"
          ids={ids}
          files={records(...ids.map((id) => image(id)))}
        />
      ));
    };
    const expected = [
      { count: 3, tier: "3", angles: [-6, 0, 6] },
      { count: 4, tier: "4", angles: [-7, -3.5, 0, 7] },
      { count: 10, tier: "5", angles: [-8, -4, 0, 4, 8] },
    ];
    for (const entry of expected) {
      const view = renderGroup(entry.count);
      const group = view.container.querySelector<HTMLElement>('[data-enhanced="true"]');
      expect(group?.dataset.foldTier).toBe(entry.tier);
      const angles = Array.from(group?.querySelectorAll<HTMLElement>("[data-image-leaf]") ?? [])
        .map((leaf) => Number.parseFloat(leaf.style.getPropertyValue("--fold-tilt")))
        .sort((left, right) => left - right);
      expect(angles).toEqual(entry.angles);
      view.unmount();
    }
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
    const group = view.container.querySelector<HTMLElement>('[data-enhanced="true"]');
    expect(group?.dataset.layout).toBe("three");
    expect(group?.querySelectorAll("[data-image-leaf]")).toHaveLength(5);
    const toggle = group?.querySelector<HTMLButtonElement>("[data-image-toggle]");
    expect(toggle?.textContent).toContain("Show all 6");
    const stack = group?.querySelector<HTMLButtonElement>("[data-image-stack]");
    expect(stack?.getAttribute("aria-label")).toBe("View image 1 of 6: 湖1.png");
    const prints = Array.from(
      group?.querySelectorAll<HTMLButtonElement>("[data-image-grid] [data-file]") ?? [],
    );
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
    const group = view.container.querySelector<HTMLElement>('[data-enhanced="true"]');
    expect(group?.dataset.layout).toBe("single");
    expect(group?.querySelector("[data-image-stack]")).toBeNull();
    expect(group?.querySelector("[data-image-toggle]")).toBeNull();
    const trigger = group?.querySelector<HTMLButtonElement>('[data-file="i1"]');
    expect(trigger?.getAttribute("aria-label")).toBe("View image solo.png");
    expect(group?.dataset.imageShape).toBe("unknown");
    const img = group?.querySelector<HTMLImageElement>("[data-image-thumb]");
    if (!img) throw new Error("missing single image");
    Object.defineProperties(img, {
      naturalWidth: { configurable: true, value: 400 },
      naturalHeight: { configurable: true, value: 300 },
    });
    flush(() => fireEvent.load(img));
    expect(group?.dataset.imageShape).toBe("normal");
  });

  it("marks tall and wide single images and shows the Long badge", () => {
    const tall = render(() => (
      <MessageFiles
        enhanced
        messageId="m1"
        chatId="c1"
        ids={["t1"]}
        files={records(image("t1", "long.png"))}
      />
    ));
    const tallGroup = tall.container.querySelector<HTMLElement>('[data-enhanced="true"]');
    const tallImg = tall.container.querySelector<HTMLImageElement>("[data-image-thumb]");
    if (!tallImg) throw new Error("missing tall image");
    Object.defineProperties(tallImg, {
      naturalWidth: { configurable: true, value: 100 },
      naturalHeight: { configurable: true, value: 400 },
    });
    flush(() => fireEvent.load(tallImg));
    expect(tallGroup?.dataset.imageShape).toBe("tall");
    expect(tallGroup?.querySelector("[data-image-long-badge]")?.textContent).toBe("Long");
    tall.unmount();

    const wide = render(() => (
      <MessageFiles
        enhanced
        messageId="m1"
        chatId="c1"
        ids={["w1"]}
        files={records(image("w1", "wide.png"))}
      />
    ));
    const wideGroup = wide.container.querySelector<HTMLElement>('[data-enhanced="true"]');
    const wideImg = wide.container.querySelector<HTMLImageElement>("[data-image-thumb]");
    if (!wideImg) throw new Error("missing wide image");
    Object.defineProperties(wideImg, {
      naturalWidth: { configurable: true, value: 900 },
      naturalHeight: { configurable: true, value: 100 },
    });
    flush(() => fireEvent.load(wideImg));
    expect(wideGroup?.dataset.imageShape).toBe("wide");
    expect(wideGroup?.querySelector("[data-image-long-badge]")).toBeNull();
  });

  it("shows a Chinese stack count and Long badge when the locale is Chinese", () => {
    flush(() => setLocale("zh-CN"));
    try {
      const view = render(() => (
        <MessageFiles
          enhanced
          messageId="m1"
          chatId="c1"
          ids={["i1", "i2", "i3"]}
          files={records(image("i1"), image("i2"), image("i3"))}
        />
      ));
      expect(view.container.querySelector("[data-image-count]")?.textContent).toBe("3 张");
      expect(view.container.querySelector("[data-image-toggle]")?.textContent).toContain(
        "展开全部 3 张",
      );
    } finally {
      flush(() => setLocale("en-US"));
    }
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
      const groups = view.container.querySelectorAll<HTMLElement>('[data-enhanced="true"]');
      expect(groups).toHaveLength(2);
      const trigger = groups[0]!.querySelectorAll<HTMLButtonElement>("[data-file]")[1]!;
      flush(() => fireEvent.click(trigger, { detail: 1 }));
      const dialog = await waitFor(() => screen.getByRole("dialog"));
      expect(dialog.querySelector("img")?.getAttribute("src")).toBe("/api/files/i2?inline=1");
      expect(within(dialog).getByText("2 of 3")).toBeTruthy();
      flush(() => fireEvent.keyDown(document, { key: "ArrowRight" }));
      expect(dialog.querySelector("img")?.getAttribute("src")).toBe("/api/files/i3?inline=1");
      expect(within(dialog).getByText("3 of 3")).toBeTruthy();
      flush(() => fireEvent.keyDown(document, { key: "Escape" }));
      await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
      await waitFor(() => expect(document.activeElement).toBe(trigger));
    } finally {
      removeShortcut();
    }
  });

  it("keeps a failure in place while the viewer is open and returns focus to Retry", async () => {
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
      const trigger = view.container.querySelector<HTMLButtonElement>('[data-file="i2"]');
      flush(() => fireEvent.click(trigger!, { detail: 1 }));
      await waitFor(() => screen.getByRole("dialog"));

      // The image fails while its original is open: the cell becomes a calm
      // failure box in place and the viewer still closes back to its Retry.
      const thumbnail = trigger!.querySelector("img")!;
      flush(() => fireEvent.error(thumbnail));
      await waitFor(() =>
        expect(
          view.container.querySelector('[data-file="i2"] [data-image-failure]'),
        ).not.toBeNull(),
      );
      expect(
        view.container
          .querySelector('[data-file="i2"] [data-image-download]')
          ?.getAttribute("href"),
      ).toBe("/api/files/i2");

      flush(() => fireEvent.keyDown(document, { key: "Escape" }));
      await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
      const retry = view.container.querySelector<HTMLButtonElement>(
        '[data-file="i2"] [data-image-retry]',
      );
      await waitFor(() => expect(document.activeElement).toBe(retry));
      expect(view.container.querySelector(".composer")).toBeNull();
    } finally {
      removeShortcut();
    }
  });

  it("keeps an image group together when one image fails and retries in place", () => {
    const view = render(() => (
      <MessageFiles
        enhanced
        messageId="m1"
        chatId="c1"
        ids={["i1", "i2", "i3"]}
        files={records(image("i1", "一.png"), image("i2", "二.png"), image("i3", "三.png"))}
      />
    ));
    expect(view.container.querySelectorAll('[data-enhanced="true"]')).toHaveLength(1);
    const broken = view.container.querySelector<HTMLImageElement>('[data-file="i2"] img');
    flush(() => fireEvent.error(broken!));
    expect(view.container.querySelectorAll('[data-enhanced="true"]')).toHaveLength(1);
    const failure = view.container.querySelector<HTMLElement>(
      '[data-file="i2"] [data-image-failure]',
    );
    expect(failure?.textContent).toContain("Image failed to load");
    const download = view.container.querySelector<HTMLAnchorElement>(
      '[data-file="i2"] [data-image-download]',
    );
    expect(download?.getAttribute("href")).toBe("/api/files/i2");
    expect(download?.download).toBe("二.png");
    const retry = view.container.querySelector<HTMLButtonElement>(
      '[data-file="i2"] [data-image-retry]',
    );
    flush(() => fireEvent.click(retry!));
    expect(view.container.querySelector('[data-file="i2"] [data-image-failure]')).toBeNull();
    expect(
      view.container.querySelector<HTMLImageElement>('[data-file="i2"] img')?.getAttribute("src"),
    ).toBe("/api/files/i2?inline=1&thumb=md&retry=1");
  });

  it("shows nine grid cells with +1 on the ninth for ten images and opens the ninth", async () => {
    const removeShortcut = useEscapeShortcuts();
    try {
      const ids = Array.from({ length: 10 }, (_, index) => `i${index + 1}`);
      const view = render(() => (
        <MessageFiles
          enhanced
          messageId="m1"
          chatId="c1"
          ids={ids}
          files={records(...ids.map((id) => image(id)))}
        />
      ));
      const cells = view.container.querySelectorAll<HTMLButtonElement>(
        "[data-image-grid] [data-file]",
      );
      expect(cells).toHaveLength(9);
      expect(cells[8]?.querySelector("[data-image-more]")?.textContent).toBe("+1");
      flush(() => fireEvent.click(cells[8]!, { detail: 1 }));
      const dialog = await waitFor(() => screen.getByRole("dialog"));
      expect(within(dialog).getByText("9 of 10")).toBeTruthy();
      flush(() => fireEvent.keyDown(document, { key: "ArrowRight" }));
      expect(within(dialog).getByText("10 of 10")).toBeTruthy();
      flush(() => fireEvent.keyDown(document, { key: "Escape" }));
      await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
    } finally {
      removeShortcut();
    }
  });

  it("keeps the cover placeholder when the cover image fails in the fold", async () => {
    const removeShortcut = useEscapeShortcuts();
    try {
      const ids = ["i1", "i2", "i3", "i4", "i5"];
      const view = render(() => (
        <MessageFiles
          enhanced
          messageId="m1"
          chatId="c1"
          ids={ids}
          files={records(...ids.map((id) => image(id)))}
        />
      ));
      const cover = view.container.querySelector<HTMLElement>(
        '[data-image-leaf][data-cover="true"]',
      );
      const coverImg = cover?.querySelector<HTMLImageElement>("img");
      flush(() => fireEvent.error(coverImg!));
      expect(cover?.querySelector("[data-image-placeholder]")).toBeTruthy();
      expect(cover?.querySelector("[data-image-count]")?.textContent).toBe("5");
      const stack = view.container.querySelector<HTMLButtonElement>("[data-image-stack]");
      flush(() => fireEvent.click(stack!, { detail: 1 }));
      const dialog = await waitFor(() => screen.getByRole("dialog"));
      expect(within(dialog).getByText("1 of 5")).toBeTruthy();
      flush(() => fireEvent.keyDown(document, { key: "Escape" }));
      await waitFor(() => expect(screen.queryByRole("dialog")).toBeNull());
    } finally {
      removeShortcut();
    }
  });

  it("keeps the FoldController and imageGroupKey locate contract", async () => {
    const controller = createFoldController();
    const ids = ["i1", "i2", "i3", "i4", "i5"];
    const view = render(() => (
      <article data-message="m1">
        <MessageFiles
          enhanced
          messageId="m1"
          chatId="c1"
          fold={controller}
          ids={ids}
          files={records(...ids.map((id) => image(id)))}
        />
      </article>
    ));
    const group = view.container.querySelector<HTMLElement>('[data-enhanced="true"]');
    expect(group?.dataset.foldKey).toBe("img:c1:m1:i1");
    const located = revealDocumentFile({
      root: view.container,
      messageId: "m1",
      fileId: "i3",
      controller,
    });
    expect(located.groupKey).toBe("img:c1:m1:i1");
    expect(located.foldable).toBe(true);
    await located.ready;
    expect(group?.dataset.open).toBe("true");
    expect(controller.isAutoExpanded("img:c1:m1:i1")).toBe(true);
  });
});

describe("the original File list outside a single Chat", () => {
  it("keeps documents as cards while images share the unified group rules", () => {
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
    const group = images.container.querySelector<HTMLElement>('[data-enhanced="true"]');
    expect(group?.dataset.layout).toBe("two");
    expect(group?.dataset.foldable).toBe("false");
    expect(group?.querySelector("[data-image-stack]")).toBeNull();
    expect(group?.querySelector("[data-image-toggle]")).toBeNull();
    expect(images.container.querySelectorAll("[data-file]")).toHaveLength(2);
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
