import { describe, expect, it, vi } from "vitest";
import type { Commands, VaultRequest } from "@/shared/api";
import { ProtocolError } from "@/shared/api";
import { emptyChatState } from "./store";
import { createVaultRuntime } from "./vaultRuntime";

function request(overrides: Partial<VaultRequest> = {}): VaultRequest {
  return {
    request: "v1",
    run: "r1",
    chat: "h1",
    bot: "b1",
    kind: "secret",
    name: "site-api-key",
    label: "Site API key",
    purpose: "Sign in to the site.",
    saved: false,
    declined: false,
    ...overrides,
  };
}

function runtime(command: (name: string, args?: unknown) => Promise<unknown>) {
  const updateShell = vi.fn();
  const updateChat = vi.fn();
  const chat = emptyChatState();
  chat.requests.v1 = request();
  const vault = createVaultRuntime({
    commands: { command } as unknown as Commands,
    epochs: { run: () => 1 } as never,
    chat,
    setChatState: ((update: (draft: typeof chat) => void) => update(chat)) as never,
    updateChat,
    updateShell,
    updateSettings: vi.fn(),
    adoptEntries: vi.fn(),
    chatOf: () => "h1",
    isSettled: () => false,
    isFollowing: () => false,
    holdChatRun: vi.fn(),
    resumeRun: vi.fn(),
  });
  return { vault, updateShell, updateChat, chat };
}

describe("vaultRuntime credential answers", () => {
  it("returns null on success and expiry while keeping the outer error fallback", async () => {
    const success = vi.fn(async (name: string) =>
      name === "vault_list"
        ? { entries: [], requests: [] }
        : { request: "v1", entry: "e1", run: "r1", user: "u1" },
    );
    const saved = runtime(success);
    await expect(
      saved.vault.saveCredential(request(), { value: "secret", ephemeral: false }),
    ).resolves.toBeNull();
    expect(saved.updateShell).not.toHaveBeenCalledWith({ error: expect.anything() });

    const expired = vi.fn(async (name: string) =>
      name === "vault_list"
        ? { entries: [], requests: [] }
        : { request: "v1", run: "r1", user: "u1", status: "expired" },
    );
    const expiredRuntime = runtime(expired);
    await expect(expiredRuntime.vault.grantCredential(request(), "e1", false)).resolves.toBeNull();
    await expect(expiredRuntime.vault.declineCredential(request())).resolves.toBeNull();
  });

  it("projects a replace save as granted to the replaced entry so the card shows Updated", async () => {
    const command = vi.fn(async (name: string) =>
      name === "vault_list"
        ? { entries: [], requests: [] }
        : { request: "v1", entry: "e1", run: "r1", user: "u1", granted: false },
    );
    const { vault, chat } = runtime(command);
    const replacing = request({ replace: "e1" });
    chat.requests.v1 = replacing;
    chat.credentials = [replacing];
    await expect(
      vault.saveCredential(replacing, {
        secrets: { password: "pw" },
        values: {},
        ephemeral: false,
      }),
    ).resolves.toBeNull();
    expect(chat.credentials[0]).toMatchObject({
      saved: false,
      declined: false,
      granted_entry: "e1",
    });
  });

  it("returns the reader-facing failure message and still records the outer shell error", async () => {
    const reason = new ProtocolError("conflict", "entry changed");
    const command = vi.fn(async (name: string) => {
      if (name === "vault_list") return { entries: [], requests: [] };
      throw reason;
    });
    const expected = "This item changed before your request finished. Refresh and try again.";
    const save = runtime(command);
    await expect(
      save.vault.saveCredential(request(), {
        secrets: { password: "pw" },
        values: {},
        ephemeral: false,
      }),
    ).resolves.toBe(expected);
    expect(save.updateShell).toHaveBeenCalledWith({ error: reason });

    const grant = runtime(command);
    await expect(grant.vault.grantCredential(request(), "e1", true)).resolves.toBe(expected);
    expect(grant.updateShell).toHaveBeenCalledWith({ error: reason });

    const decline = runtime(command);
    await expect(decline.vault.declineCredential(request())).resolves.toBe(expected);
    expect(decline.updateShell).toHaveBeenCalledWith({ error: reason });
  });
});
