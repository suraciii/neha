import { describe, expect, it } from "vitest";
import { commandFrame, UNIT_COMMANDS } from "./ws";

const id = "01890a5d-ac96-774b-bcce-b302099a8057";

describe("commandFrame", () => {
  it("leaves args off a unit command, as the Space's decoder reads it", () => {
    expect(commandFrame(id, "provider_list")).toStrictEqual({
      type: "command",
      id,
      command: { name: "provider_list" },
    });
    expect(commandFrame(id, "chat_list")).toStrictEqual({
      type: "command",
      id,
      command: { name: "chat_list" },
    });
    expect(commandFrame(id, "notification_list")).toStrictEqual({
      type: "command",
      id,
      command: { name: "notification_list" },
    });
  });

  it("states the args object of an argument command", () => {
    expect(commandFrame(id, "chat_read", { chat: id })).toStrictEqual({
      type: "command",
      id,
      command: { name: "chat_read", args: { chat: id } },
    });
    expect(commandFrame(id, "user_set_role", { user: id, role: "admin" })).toStrictEqual({
      type: "command",
      id,
      command: { name: "user_set_role", args: { user: id, role: "admin" } },
    });
    expect(commandFrame(id, "computer_add", { code: "ABCD-2345" })).toStrictEqual({
      type: "command",
      id,
      command: { name: "computer_add", args: { code: "ABCD-2345" } },
    });
    expect(commandFrame(id, "user_transfer", { user: id })).toStrictEqual({
      type: "command",
      id,
      command: { name: "user_transfer", args: { user: id } },
    });
    expect(
      commandFrame(id, "computer_app_grant_revoke", {
        computer: "c1",
        app_id: "com.apple.Safari",
      }),
    ).toStrictEqual({
      type: "command",
      id,
      command: {
        name: "computer_app_grant_revoke",
        args: { computer: "c1", app_id: "com.apple.Safari" },
      },
    });
    expect(
      commandFrame(id, "computer_app_foreground_policy_set", {
        computer: "c1",
        require_foreground_consent: false,
      }),
    ).toStrictEqual({
      type: "command",
      id,
      command: {
        name: "computer_app_foreground_policy_set",
        args: { computer: "c1", require_foreground_consent: false },
      },
    });
  });

  it("states an empty args object for a command whose fields are all optional", () => {
    expect(commandFrame(id, "skill_list", {})).toStrictEqual({
      type: "command",
      id,
      command: { name: "skill_list", args: {} },
    });
  });

  it("classifies notification mutes and presence reports as argument commands", () => {
    expect(
      commandFrame(id, "notification_mute", { scope: { kind: "space" }, muted: true }),
    ).toEqual({
      type: "command",
      id,
      command: { name: "notification_mute", args: { scope: { kind: "space" }, muted: true } },
    });
    expect(commandFrame(id, "presence_report", { active: true, conversation: id })).toEqual({
      type: "command",
      id,
      command: { name: "presence_report", args: { active: true, conversation: id } },
    });
  });

  it("refuses args on a unit command", () => {
    expect(() => commandFrame(id, "mcp_list", {})).toThrow(/carries no args/);
  });

  it("refuses an argument command that names no args object", () => {
    expect(() => commandFrame(id, "skill_list")).toThrow(/requires an args object/);
    expect(() => commandFrame(id, "skill_list", null)).toThrow(/requires an args object/);
  });

  it("refuses a name the Space does not know instead of guessing its shape", () => {
    expect(() => commandFrame(id, "run_watch")).toThrow(/knows no command/);
  });

  it("classifies every unit command exactly as a frame without args", () => {
    for (const name of UNIT_COMMANDS) {
      expect(commandFrame(id, name)).toStrictEqual({
        type: "command",
        id,
        command: { name },
      });
    }
  });
});
