import { flush } from "solid-js";
import { afterEach, describe, expect, it, vi } from "vitest";

import { type Approval, type Commands, ProtocolError } from "@/shared/api";
import { setLocale } from "@/shared/i18n";
import { requestComputerPermissionGuide } from "./computerPermission";

function approval(overrides: Partial<Approval> = {}): Approval {
  return {
    approval: "a1",
    run: "r1",
    bot: "b1",
    chat: "h1",
    action: "act1",
    step: 1,
    tool: "app_act",
    summary: "System permission needed",
    reason: "computer_permission",
    computer: "c2",
    ...overrides,
  };
}

afterEach(() => flush(() => setLocale("en-US")));

describe("requestComputerPermissionGuide", () => {
  it("asks the Computer to open the guide for the missing permission", async () => {
    const command = vi.fn(async () => ({ message: "  Guide opened  " }));
    const commands = { command } as unknown as Commands;
    const answer = await requestComputerPermissionGuide(
      commands,
      approval({ computer: " c2 " }),
      "accessibility",
    );
    expect(command).toHaveBeenCalledWith("computer_permission_request", {
      computer: "c2",
      permission: "accessibility",
      open_settings: false,
    });
    expect(answer).toBe("Guide opened");
  });

  it("returns null for an empty answer and refuses a missing Computer calmly", async () => {
    const command = vi.fn(async () => ({ message: "" }));
    const commands = { command } as unknown as Commands;
    await expect(
      requestComputerPermissionGuide(commands, approval(), "screen_recording"),
    ).resolves.toBeNull();

    flush(() => setLocale("zh-CN"));
    await expect(
      requestComputerPermissionGuide(commands, approval({ computer: null }), "accessibility"),
    ).rejects.toBeInstanceOf(ProtocolError);
    try {
      await requestComputerPermissionGuide(commands, approval({ computer: null }), "accessibility");
    } catch (error) {
      expect((error as Error).message).toBe("打不开权限引导。请更新这台电脑并保持在线后重试。");
    }
  });
});
