import { afterEach, describe, expect, it, vi } from "vitest";
import {
  COMPANION_START_TIMEOUT_MS,
  cancelCompanionStartRequest,
  notifyCompanionStartControllerReady,
  registerCompanionStartController,
  requestCompanionStart,
} from "./companionStart";

describe("companionStart controller registration", () => {
  afterEach(() => {
    cancelCompanionStartRequest("voice");
    cancelCompanionStartRequest("dictation");
    vi.useRealTimers();
  });

  it("fires immediately and synchronously when a matching controller is already registered", () => {
    const startVoice = vi.fn();
    const startDictation = vi.fn();
    const onHandled = vi.fn();
    const unregister = registerCompanionStartController({
      botId: () => "b1",
      startVoice,
      startDictation,
    });
    try {
      requestCompanionStart("voice", "b1", { onHandled });
      expect(startVoice).toHaveBeenCalledTimes(1);
      expect(startDictation).not.toHaveBeenCalled();
      expect(onHandled).toHaveBeenCalledTimes(1);
    } finally {
      unregister();
    }
  });

  it("delivers a pending request synchronously when the matching controller mounts within the timeout", () => {
    vi.useFakeTimers();
    const startVoice = vi.fn();
    const startDictation = vi.fn();
    const onHandled = vi.fn();

    requestCompanionStart("voice", "b1", { onHandled });
    expect(startVoice).not.toHaveBeenCalled();

    vi.advanceTimersByTime(100);
    const unregister = registerCompanionStartController({
      botId: () => "b1",
      startVoice,
      startDictation,
    });
    try {
      expect(startVoice).toHaveBeenCalledTimes(1);
      expect(onHandled).toHaveBeenCalledTimes(1);
    } finally {
      unregister();
    }
  });

  it("delivers a pending request when an already-mounted controller switches to the requested bot", () => {
    let activeBot = "b2";
    const startDictation = vi.fn();
    const controller = {
      botId: () => activeBot,
      startVoice: vi.fn(),
      startDictation,
    };
    const unregister = registerCompanionStartController(controller);
    try {
      requestCompanionStart("dictation", "b1");
      expect(startDictation).not.toHaveBeenCalled();

      activeBot = "b1";
      notifyCompanionStartControllerReady(controller);
      expect(startDictation).toHaveBeenCalledTimes(1);
    } finally {
      unregister();
    }
  });

  it("expires an unhandled request after the bounded timeout without polling", () => {
    vi.useFakeTimers();
    const startVoice = vi.fn();

    requestCompanionStart("voice", "b1");
    expect(vi.getTimerCount()).toBe(1);

    vi.advanceTimersByTime(COMPANION_START_TIMEOUT_MS);
    expect(vi.getTimerCount()).toBe(0);

    const unregister = registerCompanionStartController({
      botId: () => "b1",
      startVoice,
      startDictation: vi.fn(),
    });
    try {
      expect(startVoice).not.toHaveBeenCalled();
    } finally {
      unregister();
    }
  });

  it("cancels a pending request and supersedes an older request of the same kind", () => {
    vi.useFakeTimers();
    const b1Voice = vi.fn();
    const b2Voice = vi.fn();

    const cancel = requestCompanionStart("voice", "b1");
    cancel();
    const unreg1 = registerCompanionStartController({
      botId: () => "b1",
      startVoice: b1Voice,
      startDictation: vi.fn(),
    });
    expect(b1Voice).not.toHaveBeenCalled();
    unreg1();

    requestCompanionStart("voice", "b1");
    requestCompanionStart("voice", "b2");
    const unreg1b = registerCompanionStartController({
      botId: () => "b1",
      startVoice: b1Voice,
      startDictation: vi.fn(),
    });
    const unreg2 = registerCompanionStartController({
      botId: () => "b2",
      startVoice: b2Voice,
      startDictation: vi.fn(),
    });
    try {
      expect(b1Voice).not.toHaveBeenCalled();
      expect(b2Voice).toHaveBeenCalledTimes(1);
    } finally {
      unreg1b();
      unreg2();
    }
  });
});
