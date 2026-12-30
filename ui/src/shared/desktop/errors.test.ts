import { flush } from "solid-js";
import { afterEach, describe, expect, it } from "vitest";
import { setLocale, t } from "@/shared/i18n";
import { desktopErrorMessage, desktopWarningMessage } from "./errors";

afterEach(() => {
  flush(() => setLocale("en-US"));
});

describe("desktop error messages", () => {
  it("maps a known code to its localized copy", () => {
    expect(
      desktopErrorMessage({ code: "remote_access.port_invalid" }, "desktop.remoteAccess.failed"),
    ).toBe(t("desktop.remoteAccess.portError"));
    expect(desktopErrorMessage({ code: "spaces.add.browser_failed" }, "spaces.add.failed")).toBe(
      t("spaces.add.browserFailed"),
    );
    expect(
      desktopErrorMessage({ code: "remote_access.token_invalid" }, "desktop.remoteAccess.failed"),
    ).toBe(t("desktop.remoteAccess.relayTokenInvalid"));
    expect(
      desktopErrorMessage({ code: "remote_access.origin_invalid" }, "desktop.remoteAccess.failed"),
    ).toBe(t("desktop.remoteAccess.originError"));
    expect(
      desktopErrorMessage(
        { code: "remote_access.trusted_proxies_invalid" },
        "desktop.remoteAccess.failed",
      ),
    ).toBe(t("desktop.remoteAccess.proxiesError"));
  });

  it("uses the caller's fallback for an unknown code or an older shell", () => {
    expect(desktopErrorMessage({ code: "spaces.add.some_new_failure" }, "spaces.add.failed")).toBe(
      t("spaces.add.failed"),
    );
    expect(desktopErrorMessage({}, "desktop.remoteAccess.failed")).toBe(
      t("desktop.remoteAccess.failed"),
    );
    expect(desktopErrorMessage(null, "spaces.add.failed")).toBe(t("spaces.add.failed"));
  });

  it("leaves the context-dependent local start failure to the caller's copy", () => {
    expect(desktopErrorMessage({ code: "local.start_failed" }, "desktop.error.local")).toBe(
      t("desktop.error.local"),
    );
    expect(
      desktopErrorMessage({ code: "local.start_failed" }, "desktop.recovery.retryFailed"),
    ).toBe(t("desktop.recovery.retryFailed"));
    expect(
      desktopErrorMessage({ code: "local_recovery.install_pending" }, "desktop.recovery.failed"),
    ).toBe(t("desktop.recovery.installPending"));
  });

  it("treats prototype-member names as unknown codes on both sides", () => {
    for (const code of ["toString", "constructor", "__proto__", "hasOwnProperty"]) {
      expect(desktopErrorMessage({ code }, "spaces.add.failed")).toBe(t("spaces.add.failed"));
      expect(
        desktopWarningMessage(
          { warningCode: code, warning: "Raw shell warning." },
          "desktop.remoteAccess.startFailed",
        ),
      ).toBe(t("desktop.remoteAccess.startFailed"));
    }
  });

  it("never reads or repeats the shell's raw message", () => {
    const oldShell = {
      ok: false,
      get message(): string {
        throw new Error("the raw message must not be read");
      },
    };
    const localized = desktopErrorMessage(oldShell, "desktop.remoteAccess.failed");
    expect(localized).toBe(t("desktop.remoteAccess.failed"));
    expect(localized).not.toContain("HTTPS");

    const withCode = {
      ok: false,
      code: "remote_access.token_invalid",
      message: "The external origin must be HTTPS.",
    };
    const mapped = desktopErrorMessage(withCode, "desktop.remoteAccess.failed");
    expect(mapped).toBe(t("desktop.remoteAccess.relayTokenInvalid"));
    expect(mapped).not.toContain("HTTPS");
  });
});

describe("desktop warning messages", () => {
  it("maps a known warning code with its params", () => {
    const localized = desktopWarningMessage(
      {
        warningCode: "remote_access.start_warning_port_in_use",
        warningParams: { port: 7443 },
        warning: "Raw shell warning.",
      },
      "desktop.remoteAccess.startFailed",
    );
    expect(localized).toBe(t("desktop.remoteAccess.portInUse", { port: 7443 }));
    expect(localized).toContain("7443");
    expect(localized).not.toContain("Raw shell warning.");
  });

  it("maps the start-failure warning and falls back for unknown or missing codes", () => {
    expect(
      desktopWarningMessage(
        { warningCode: "remote_access.start_warning_failed" },
        "desktop.remoteAccess.startFailed",
      ),
    ).toBe(t("desktop.remoteAccess.startFailed"));
    expect(
      desktopWarningMessage(
        { warningCode: "remote_access.some_new_warning" },
        "desktop.remoteAccess.startFailed",
      ),
    ).toBe(t("desktop.remoteAccess.startFailed"));
    expect(
      desktopWarningMessage(
        { warning: "Saved, but the Local Space did not come back." },
        "desktop.remoteAccess.startFailed",
      ),
    ).toBe(t("desktop.remoteAccess.startFailed"));
  });

  it("never reads the shell's raw warning", () => {
    const oldShell = {
      ok: true,
      get warning(): string {
        throw new Error("the raw warning must not be read");
      },
    };
    expect(desktopWarningMessage(oldShell, "desktop.remoteAccess.startFailed")).toBe(
      t("desktop.remoteAccess.startFailed"),
    );
  });
});
