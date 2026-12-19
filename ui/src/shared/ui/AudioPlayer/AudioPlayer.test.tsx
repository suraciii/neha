import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { FileSummary } from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import { fileOf } from "@/test/fakeSpace";
import AudioPlayer from "./AudioPlayer";

function audioFile(overrides: Partial<FileSummary> = {}): FileSummary {
  return fileOf({
    id: "f1",
    name: "voice memo.mp3",
    media_type: "audio/mpeg",
    size: 2048,
    ...overrides,
  });
}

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

beforeEach(() => {
  setLocale("en-US");
  vi.spyOn(HTMLMediaElement.prototype, "play").mockResolvedValue(undefined);
  vi.spyOn(HTMLMediaElement.prototype, "pause").mockImplementation(() => {});
});

afterEach(() => {
  cleanup();
  vi.restoreAllMocks();
  Reflect.deleteProperty(window, "nehaDesktop");
});

describe("AudioPlayer", () => {
  it("ignores an aborted play instead of falling back to a File card", async () => {
    vi.mocked(HTMLMediaElement.prototype.play).mockRejectedValueOnce(
      Object.assign(new Error("play canceled"), { name: "AbortError" }),
    );
    const view = render(() => <AudioPlayer id="f1" file={audioFile()} />);

    fireEvent.click(element<HTMLButtonElement>(view.container, ".audio-player__toggle"));
    await waitFor(() => expect(HTMLMediaElement.prototype.play).toHaveBeenCalledTimes(1));
    await Promise.resolve();

    expect(view.container.querySelector(".audio-player")).toBeTruthy();
    expect(view.container.querySelector(".file-card")).toBeNull();
  });

  it("still falls back when playback fails for a reason other than cancellation", async () => {
    vi.mocked(HTMLMediaElement.prototype.play).mockRejectedValueOnce(
      new DOMException("playback refused", "NotAllowedError"),
    );
    const view = render(() => <AudioPlayer id="f1" file={audioFile()} />);

    fireEvent.click(element<HTMLButtonElement>(view.container, ".audio-player__toggle"));

    await waitFor(() => expect(view.container.querySelector(".file-card")).toBeTruthy());
    expect(view.container.querySelector(".audio-player")).toBeNull();
  });

  it("pauses the media element when the player is cleaned up", () => {
    const pause = vi.mocked(HTMLMediaElement.prototype.pause);
    const view = render(() => <AudioPlayer id="f1" file={audioFile()} />);
    const audio = element<HTMLAudioElement>(view.container, "audio");
    pause.mockClear();

    view.unmount();

    expect(pause).toHaveBeenCalledTimes(1);
    expect(pause.mock.contexts[0]).toBe(audio);
  });

  it("locks both desktop actions while one works and reports a refused open", async () => {
    let release: ((value: unknown) => void) | undefined;
    const shell = desktopShell({
      open: new Promise((resolve) => {
        release = resolve;
      }),
    });
    const view = render(() => <AudioPlayer id="f1" file={audioFile()} />);
    const open = view.getByRole("button", { name: "Open voice memo.mp3" }) as HTMLButtonElement;
    const save = view.getByRole("button", { name: "Save voice memo.mp3 as…" }) as HTMLButtonElement;

    fireEvent.click(open);
    await waitFor(() => expect(open.disabled).toBe(true));
    expect(save.disabled).toBe(true);
    fireEvent.click(open);
    release?.({ ok: false, error: "the disk is not connected" });

    await waitFor(() => expect(open.disabled).toBe(false));
    expect(shell.openSpaceFile).toHaveBeenCalledTimes(1);
    expect(shell.openSpaceFile).toHaveBeenCalledWith("f1", "voice memo.mp3");
    expect(view.container.querySelector('[role="status"]')?.textContent).toBe(
      "Couldn't open this file: the disk is not connected",
    );
  });

  it("keeps a dismissed save quiet and reports a refused save", async () => {
    const shell = desktopShell({ save: { ok: true, canceled: true } });
    const view = render(() => <AudioPlayer id="f1" file={audioFile()} />);
    const save = view.getByRole("button", { name: "Save voice memo.mp3 as…" }) as HTMLButtonElement;
    fireEvent.click(save);
    await waitFor(() => expect(shell.saveSpaceFileAs).toHaveBeenCalledTimes(1));
    await waitFor(() => expect(save.disabled).toBe(false));
    expect(view.container.querySelector('[role="status"]')).toBeNull();

    shell.saveSpaceFileAs.mockResolvedValueOnce({ ok: false, error: "the disk is full" });
    fireEvent.click(save);
    await waitFor(() =>
      expect(view.container.querySelector('[role="status"]')?.textContent).toBe(
        "Couldn't save this file: the disk is full",
      ),
    );
  });

  it("says when the desktop shell revealed the file instead of opening it", async () => {
    desktopShell({ open: { ok: true, revealed: true } });
    const view = render(() => <AudioPlayer id="f1" file={audioFile()} />);

    fireEvent.click(view.getByRole("button", { name: "Open voice memo.mp3" }));

    await waitFor(() =>
      expect(view.container.querySelector('[role="status"]')?.textContent).toBe(
        "Showed the file in the file manager",
      ),
    );
  });

  it("ignores a late answer from the previous File without unlocking the next action", async () => {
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
    const first = audioFile();
    const second = audioFile({ id: "f2", name: "next memo.mp3" });
    const [shown, setShown] = createSignal(first);
    const view = render(() => <AudioPlayer id={shown().id} file={shown()} />);

    fireEvent.click(view.getByRole("button", { name: "Open voice memo.mp3" }));
    await waitFor(() =>
      expect(
        (view.getByRole("button", { name: "Open voice memo.mp3" }) as HTMLButtonElement).disabled,
      ).toBe(true),
    );
    flush(() => setShown(second));
    const next = () =>
      view.getByRole("button", { name: "Open next memo.mp3" }) as HTMLButtonElement;
    await waitFor(() => expect(next().disabled).toBe(false));
    fireEvent.click(next());
    await waitFor(() => expect(next().disabled).toBe(true));

    releaseOld?.({ ok: false, error: "the old file failed" });
    await flush();
    expect(next().disabled).toBe(true);
    expect(view.container.textContent).not.toContain("the old file failed");

    releaseNext?.({ ok: true });
    await waitFor(() => expect(next().disabled).toBe(false));
    expect(view.container.querySelector('[role="status"]')).toBeNull();
  });
});
