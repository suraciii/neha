import { cleanup, fireEvent, render, waitFor } from "@solidjs/testing-library";
import { createSignal, flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import type { FileSummary } from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import { createAudioPlaybackController } from "@/shared/lib/interaction";
import { claimAudioChannel } from "@/shared/voice";
import { fileOf } from "@/test/builders";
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

    // A refused play released its file-player claim, so the next audio owner
    // does not pause an already-failed player.
    const pause = vi.mocked(HTMLMediaElement.prototype.pause);
    pause.mockClear();
    const release = claimAudioChannel("read-aloud", vi.fn());
    expect(pause).not.toHaveBeenCalled();
    release();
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

describe("AudioPlayer playback registration", () => {
  it("registers each mounted player under its own token and pauses the matching instance", async () => {
    const playback = createAudioPlaybackController();
    const first = audioFile({ id: "f1", name: "same.mp3" });
    const second = audioFile({ id: "f2", name: "same.mp3" });
    const view = render(() => (
      <>
        <AudioPlayer id={first.id} file={first} chatId="h1" playback={playback} />
        <AudioPlayer id={second.id} file={second} chatId="h1" playback={playback} />
      </>
    ));
    await waitFor(() => expect(playback.instances()).toHaveLength(2));
    const [left, right] = playback.instances();
    expect(left!.token).not.toBe(right!.token);
    expect(left!.conversation()).toBe("h1");
    expect(left!.name()).toBe("same.mp3");
    expect(left!.playing()).toBe(false);

    const audios = Array.from(view.container.querySelectorAll<HTMLAudioElement>("audio"));
    fireEvent.play(audios[0]!);
    await waitFor(() => expect(left!.playing()).toBe(true));
    expect(right!.playing()).toBe(false);
    const pause = vi.mocked(HTMLMediaElement.prototype.pause);
    pause.mockClear();
    left!.pause();
    expect(pause).toHaveBeenCalledTimes(1);
    expect(pause.mock.contexts[0]).toBe(audios[0]);
    fireEvent.pause(audios[0]!);
    await waitFor(() => expect(left!.playing()).toBe(false));
  });

  it("stops reporting playing on ended and error, and unregisters on unmount", async () => {
    const playback = createAudioPlaybackController();
    const [shown, setShown] = createSignal(audioFile());
    const view = render(() => (
      <AudioPlayer id={shown().id} file={shown()} chatId="h1" playback={playback} />
    ));
    await waitFor(() => expect(playback.instances()).toHaveLength(1));
    const audio = element<HTMLAudioElement>(view.container, "audio");
    fireEvent.play(audio);
    await waitFor(() => expect(playback.instances()[0]!.playing()).toBe(true));
    fireEvent.ended(audio);
    await waitFor(() => expect(playback.instances()[0]!.playing()).toBe(false));
    fireEvent.play(audio);
    await waitFor(() => expect(playback.instances()[0]!.playing()).toBe(true));
    fireEvent.error(audio);
    await waitFor(() => expect(playback.instances()[0]!.playing()).toBe(false));
    expect(view.container.querySelector(".audio-player")).toBeNull();

    // Changing the File keeps the mounted player's token.
    const token = playback.instances()[0]!.token;
    const next = audioFile({ id: "f2", name: "next.mp3" });
    flush(() => setShown(next));
    await waitFor(() => expect(playback.instances()[0]!.name()).toBe("next.mp3"));
    expect(playback.instances()[0]!.token).toBe(token);

    view.unmount();
    expect(playback.instances()).toHaveLength(0);
  });

  it("registers nothing without the single Chat registry", async () => {
    const playback = createAudioPlaybackController();
    const view = render(() => (
      <>
        <AudioPlayer id="f1" file={audioFile()} />
        <AudioPlayer id="f2" file={audioFile({ id: "f2" })} />
      </>
    ));
    await Promise.resolve();
    expect(playback.instances()).toHaveLength(0);
    view.unmount();
  });
});

describe("AudioPlayer audio channel exclusivity", () => {
  it("stops read-aloud and a live voice conversation when playback starts", async () => {
    const stopReadAloud = vi.fn();
    const releaseRead = claimAudioChannel("read-aloud", stopReadAloud);
    const view = render(() => <AudioPlayer id="f1" file={audioFile()} />);
    const pause = vi.mocked(HTMLMediaElement.prototype.pause);
    pause.mockClear();

    fireEvent.click(view.getByRole("button", { name: "Play voice memo.mp3" }));
    await waitFor(() => expect(HTMLMediaElement.prototype.play).toHaveBeenCalledTimes(1));
    expect(stopReadAloud).toHaveBeenCalledTimes(1);
    // Claiming the file channel never pauses this player's own playback.
    expect(pause).not.toHaveBeenCalled();
    releaseRead();
    view.unmount();

    const stopSession = vi.fn();
    const releaseSession = claimAudioChannel("voice-session", stopSession);
    const second = render(() => <AudioPlayer id="f1" file={audioFile()} />);
    pause.mockClear();
    fireEvent.click(second.getByRole("button", { name: "Play voice memo.mp3" }));
    await waitFor(() => expect(stopSession).toHaveBeenCalledTimes(1));
    expect(pause).not.toHaveBeenCalled();
    releaseSession();
    second.unmount();
  });

  it("pauses its element when another audio channel starts", async () => {
    const view = render(() => <AudioPlayer id="f1" file={audioFile()} />);
    fireEvent.click(view.getByRole("button", { name: "Play voice memo.mp3" }));
    await waitFor(() => expect(HTMLMediaElement.prototype.play).toHaveBeenCalledTimes(1));
    const pause = vi.mocked(HTMLMediaElement.prototype.pause);
    pause.mockClear();

    const release = claimAudioChannel("read-aloud", vi.fn());
    expect(pause).toHaveBeenCalledTimes(1);
    release();
    view.unmount();
  });
});
