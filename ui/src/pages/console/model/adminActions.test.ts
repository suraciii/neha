import { flush } from "solid-js";
import { afterEach, beforeEach, describe, expect, it, vi } from "vitest";
import { setLocale, t } from "@/shared/i18n";
import { createAdminActions } from "./adminActions";

function jsonAnswer(body: unknown, status = 200): Response {
  return new Response(JSON.stringify(body), {
    status,
    headers: { "content-type": "application/json" },
  });
}

function controller(overrides: { setError?: (message: string | null) => void } = {}) {
  return createAdminActions({
    busy: () => false,
    withBusy: async (action) => action(),
    account: () => null,
    setSpaces: () => {},
    setNotice: () => {},
    setError: overrides.setError ?? (() => {}),
  });
}

beforeEach(() => setLocale("en-US"));
afterEach(() => vi.restoreAllMocks());

describe("admin loaders", () => {
  it("drops an Accounts response that arrives after sign-out", async () => {
    let release!: (response: Response) => void;
    const gate = new Promise<Response>((resolve) => {
      release = resolve;
    });
    vi.spyOn(globalThis, "fetch").mockImplementationOnce(() => gate);
    const admin = controller();

    const pending = admin.loadAdminAccounts();
    admin.resetAdminActions();
    release(jsonAnswer({ accounts: [{ id: "account-1" }] }));
    await pending;
    flush();

    expect(admin.adminAccounts()).toEqual([]);
  });

  it("drops a System read that arrives after sign-out", async () => {
    let release!: (response: Response) => void;
    const gate = new Promise<Response>((resolve) => {
      release = resolve;
    });
    vi.spyOn(globalThis, "fetch").mockImplementationOnce(() => gate);
    const errors: (string | null)[] = [];
    const admin = controller({ setError: (message) => errors.push(message) });

    const pending = admin.loadAdminSystem();
    admin.resetAdminActions();
    release(jsonAnswer({ platform: "linux" }));
    await pending;
    flush();

    expect(admin.adminSystem()).toBeNull();
    expect(admin.loadingSystem()).toBe(false);
    expect(errors).toEqual([]);
  });

  it("names a failed System read with the shared refusal copy", async () => {
    vi.spyOn(globalThis, "fetch").mockResolvedValue(
      jsonAnswer({ code: "email_unverified", message: "verify your email first" }, 403),
    );
    const errors: (string | null)[] = [];
    const admin = controller({ setError: (message) => errors.push(message) });

    await admin.loadAdminSystem();

    expect(errors).toEqual([t("error.emailUnverified")]);
    expect(admin.loadingSystem()).toBe(false);
  });

  it("does not let late Accounts or Spaces failures reach the next session", async () => {
    let releaseAccounts!: (response: Response) => void;
    let releaseSpaces!: (response: Response) => void;
    const accountsGate = new Promise<Response>((resolve) => {
      releaseAccounts = resolve;
    });
    const spacesGate = new Promise<Response>((resolve) => {
      releaseSpaces = resolve;
    });
    vi.spyOn(globalThis, "fetch")
      .mockImplementationOnce(() => accountsGate)
      .mockImplementationOnce(() => spacesGate);
    const errors: (string | null)[] = [];
    const admin = controller({ setError: (message) => errors.push(message) });

    const accounts = admin.loadAdminAccounts();
    const spaces = admin.loadAdminSpaces();
    admin.resetAdminActions();
    releaseAccounts(jsonAnswer({ code: "email_unverified", message: "verify first" }, 403));
    releaseSpaces(jsonAnswer({ code: "email_unverified", message: "verify first" }, 403));

    await expect(accounts).resolves.toBeUndefined();
    await expect(spaces).resolves.toBeUndefined();
    expect(errors).toEqual([]);
  });

  it("still rejects a current Accounts failure to its caller", async () => {
    vi.spyOn(globalThis, "fetch").mockResolvedValue(
      jsonAnswer({ code: "email_unverified", message: "verify your email first" }, 403),
    );
    const admin = controller();

    await expect(admin.loadAdminAccounts()).rejects.toThrow();
  });
});
