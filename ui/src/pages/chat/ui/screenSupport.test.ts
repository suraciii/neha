// The Screen failure taxonomy: which Space codes can be retried, which can
// point to a stuck Hosted Computer, and the guarantee that an unknown backend
// message never reaches the reader verbatim.
import { flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it } from "vitest";

import type { Computer } from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import { classifyScreenFailure, errorText, isConnectionScreenErrorCode } from "./screenSupport";

beforeEach(() => setLocale("en-US"));

afterEach(() => {
  flush(() => setLocale("en-US"));
});

function computer(drainingReason: string | null): Pick<Computer, "draining_reason"> {
  return { draining_reason: drainingReason };
}

describe("Screen failure classification", () => {
  it("maps every retryable connection and desktop failure", () => {
    for (const [code, key] of [
      ["screen_disconnected", "screen.error.disconnected"],
      ["not_started", "screen.error.desktopFailed"],
      ["desktop_failed", "screen.error.desktopFailed"],
      ["refused", "screen.error.desktopFailed"],
    ] as const) {
      expect(classifyScreenFailure(code), code).toEqual({
        key,
        retryable: true,
        restartable: true,
      });
    }
    expect(classifyScreenFailure(null, "disconnected")).toEqual({
      key: "screen.error.disconnected",
      retryable: true,
      restartable: true,
    });
    expect(classifyScreenFailure(null, "refused")).toEqual({
      key: "screen.error.desktopFailed",
      retryable: true,
      restartable: true,
    });
  });

  it("keeps transient busy and offline failures retryable without offering a restart", () => {
    for (const [code, key] of [
      ["offline", "screen.error.offline"],
      ["not_taking_work", "screen.error.notTakingWork"],
      ["queue_exhausted", "screen.error.queueExhausted"],
      ["image_pull_failed", "screen.error.imagePullFailed"],
    ] as const) {
      expect(classifyScreenFailure(code), code).toEqual({
        key,
        retryable: true,
        restartable: false,
      });
    }
  });

  it("hides retry for reasons a retry cannot fix", () => {
    for (const [code, key] of [
      ["no_screen", "screen.error.noScreen"],
      ["moved", "screen.error.moved"],
      ["unauthorized", "screen.error.unauthorized"],
      ["quota_exceeded", "chat.quotaBanner.computeFilesKept"],
      ["credit_suspended", "chat.quotaBanner.computeFilesKept"],
      ["compute_paused", "computer.panel.computePaused"],
    ] as const) {
      expect(classifyScreenFailure(code), code).toEqual({
        key,
        retryable: false,
        restartable: false,
      });
    }
  });

  it("keeps the quota verification failure retryable but never restartable", () => {
    expect(classifyScreenFailure("unavailable")).toEqual({
      key: "chat.quotaBanner.computeUnavailable",
      retryable: true,
      restartable: false,
    });
  });

  it("falls back to the safe sentence for an unknown code or raw detail", () => {
    expect(classifyScreenFailure("future_code")).toEqual({
      key: "screen.note.failed",
      retryable: true,
      restartable: true,
    });
    expect(classifyScreenFailure(null, "Xvnc: Too many security failures")).toEqual({
      key: "screen.note.failed",
      retryable: true,
      restartable: true,
    });
    // An unknown explicit code is still more specific than the generic
    // disconnect that follows it.
    expect(classifyScreenFailure("future_code", "disconnected")).toEqual({
      key: "screen.note.failed",
      retryable: true,
      restartable: true,
    });
  });

  it("separates live local error codes from connection-level codes", () => {
    for (const code of [
      "invalid_input",
      "input_rejected",
      "text_unsupported",
      "taken",
      "read_only",
      "not_controlling",
      "vault_fill_failed",
    ]) {
      expect(isConnectionScreenErrorCode(code), code).toBe(false);
    }
    for (const code of [
      "moved",
      "no_screen",
      "unauthorized",
      "desktop_failed",
      "not_started",
      "refused",
      "screen_disconnected",
      "offline",
      "not_taking_work",
      "queue_exhausted",
      "image_pull_failed",
      "quota_exceeded",
      "credit_suspended",
      "compute_paused",
      "unavailable",
      "future_code",
    ]) {
      expect(isConnectionScreenErrorCode(code), code).toBe(true);
    }
    expect(isConnectionScreenErrorCode(undefined)).toBe(false);
    expect(isConnectionScreenErrorCode(null)).toBe(false);
    expect(isConnectionScreenErrorCode("")).toBe(false);
  });

  it("reads a draining Computer's reason when the Space code is generic or absent", () => {
    expect(
      classifyScreenFailure(
        "offline",
        null,
        computer("Hosted Computers are paused by the Deployment Operator"),
      ),
    ).toEqual({
      key: "computer.panel.computePaused",
      retryable: false,
      restartable: false,
    });
    expect(classifyScreenFailure(null, "disconnected", computer("Space credit exhausted"))).toEqual(
      {
        key: "chat.quotaBanner.computeFilesKept",
        retryable: false,
        restartable: false,
      },
    );
    expect(
      classifyScreenFailure(
        null,
        "disconnected",
        computer("cannot verify Hosted Compute spending quota right now; please try again"),
      ),
    ).toEqual({
      key: "chat.quotaBanner.computeUnavailable",
      retryable: true,
      restartable: false,
    });
    // An explicit terminal refusal stays authoritative over a drain record.
    expect(classifyScreenFailure("no_screen", null, computer("Space credit exhausted"))).toEqual({
      key: "screen.error.noScreen",
      retryable: false,
      restartable: false,
    });
  });
});

describe("Screen error text", () => {
  it("never echoes the Space's raw message", () => {
    const raw = "Xvnc: Broken pipe; blacklist threshold reached (RFB 003.003)";
    expect(errorText(raw, "future_code")).toBe("The screen could not be shown.");
    expect(errorText(raw)).toBe("The screen could not be shown.");
    expect(errorText(raw, "future_code")).not.toContain("Xvnc");
    expect(errorText("the screen did not start", "not_started")).toBe(
      "The screen could not start. Try again.",
    );
  });

  it("maps known codes in the reader's language", () => {
    expect(errorText("ignored", "no_screen")).toBe("This Computer has no screen.");
    expect(errorText("ignored", "unauthorized")).toBe(
      "Your sign-in expired. Refresh the page and try again.",
    );
    expect(errorText("ignored", "screen_disconnected")).toBe(
      "The screen connection was interrupted. Try again.",
    );
    expect(errorText("ignored", "compute_paused")).toBe(
      "Hosted Compute is paused. This Computer cannot wake until it resumes.",
    );
    flush(() => setLocale("zh-CN"));
    expect(errorText("ignored", "desktop_failed")).toBe("屏幕未能启动，请重试。");
    expect(errorText("ignored", "future_code")).toBe("无法显示这个屏幕。");
  });
});
