// The approval rule form and the command it writes.
import { waitFor } from "@solidjs/testing-library";
import { describe, expect, it, vi } from "vitest";
import { space } from "@/test/fakeSpace";
import { button, openBotTab, useView } from "@/test/view";
import { choose, openBots, press, type } from "./App.manage.testkit";

vi.mock("@/shared/api", async (importOriginal) => ({
  ...(await importOriginal<typeof import("@/shared/api")>()),
  Commands: (await import("@/test/fakeSpace")).FakeCommands,
}));

describe("Approval rule commands", () => {
  useView();

  it("sends the Computer the form binds with the rule", async () => {
    space.bot.granted_computers = ["p9"];
    const view = await openBots();
    await openBotTab(view, "rules");

    choose(view, "rule_computer", "p9");
    choose(view, "rule_tool", "write_file");
    type(view, "rule_path", "/data");
    await waitFor(() => expect(button(view, "Add rule").disabled).toBe(false));
    press(view, "Add rule");

    await waitFor(() => expect(space.ruleAdds).toHaveLength(1));
    expect(space.ruleAdds[0]).toEqual({
      bot: "b1",
      effect: "ask",
      tool: "write_file",
      command_prefix: null,
      path_prefix: "/data",
      computer: "p9",
    });
  });
});
