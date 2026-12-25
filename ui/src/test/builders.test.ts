import { describe, expect, it, vi } from "vitest";

import {
  accountOf,
  boardOf,
  botOf,
  chatOf,
  commandsOf,
  deploymentConfigOf,
  hostAccountOf,
  messageOf,
  modelOf,
} from "./builders";
import { account, bot } from "./fakeSpace/fixtures";

describe("shared domain builders", () => {
  it("aligns defaults with fakeSpace fixtures and isolates mutable collections per call", () => {
    expect(accountOf()).toEqual(account);
    expect(botOf({ mcps: ["s1"], skills: ["k1"] })).toEqual(bot);
    expect(hostAccountOf().username).toBe("ada");
    expect(deploymentConfigOf().root_origin).toBe("https://neha.test");
    expect(chatOf().status).toBe("idle");
    expect(modelOf().name).toBe("Atlas");
    expect(messageOf().author).toEqual({ kind: "user", id: "u1" });

    const firstBot = botOf();
    firstBot.grants.push("/tmp");
    firstBot.skills.push("k9");
    expect(botOf().grants).toEqual([]);
    expect(botOf().skills).toEqual([]);

    const firstBoard = boardOf();
    firstBoard.tags.push("release");
    expect(boardOf().tags).toEqual([]);
  });

  it("builds fail-closed Commands stubs and preserves caller spies and capability overrides", async () => {
    const strict = commandsOf();
    expect(() => strict.command("unknown_cmd")).toThrow("unexpected command unknown_cmd");

    const custom = commandsOf(async (name, args) => ({ name, args }));
    await expect(custom.command("page_show", { page: "pg1" })).resolves.toEqual({
      name: "page_show",
      args: { page: "pg1" },
    });
    expect(custom.command).toHaveBeenCalledWith("page_show", { page: "pg1" });
    await expect(custom.commandWith("page_show", { page: "pg2" })).resolves.toEqual({
      name: "page_show",
      args: { page: "pg2" },
    });
    expect(custom.command).toHaveBeenLastCalledWith("page_show", { page: "pg2" });

    const existingSpy = vi.fn(async () => "ok");
    const withOverrides = commandsOf({
      command: existingSpy,
      supportsVoiceSpeech: () => true,
    });
    expect(withOverrides.command).toBe(existingSpy);
    expect(withOverrides.supportsVoiceSpeech()).toBe(true);
    await expect(withOverrides.command("bot_list")).resolves.toBe("ok");
  });
});
