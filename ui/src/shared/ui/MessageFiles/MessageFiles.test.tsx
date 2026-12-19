import { cleanup, fireEvent, render, screen, waitFor } from "@solidjs/testing-library";
import { flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { FileSummary } from "@/shared/api";
import { setLocale } from "@/shared/i18n";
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
